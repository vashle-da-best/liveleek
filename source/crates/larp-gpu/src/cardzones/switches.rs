//! How often the graphics queue changes between drawing and compute work, and
//! how often it is told to wait (`LARP_CARD_TIMES`).
//!
//! NVIDIA's guidance ("Advanced API Performance: Async Compute and Overlap",
//! "The Peak-Performance-Percentage Analysis Method") says that each change
//! between draws and dispatches on one queue makes the card wait until it is
//! idle, and that every batch of barriers may do so. Both keep a card busy
//! without using its shader units. Neither shows in the sums by what ran.
//!
//! The changes are read off the timestamps' order, in the order the queue ran
//! the lists. Stretches of neither class (list starts, copies, clears) change
//! nothing: what stands on both sides of them is compared. The barrier calls
//! are counted where they are recorded, so a list recorded and not sent
//! counts too. The layer's own few `ResourceBarrier` calls are not in them.

use super::Mark;
use super::beside::Class;
use crate::queues::GRAPHICS;
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use windows::Win32::Graphics::Direct3D12::{ID3D12GraphicsCommandList, ID3D12GraphicsCommandList7, ID3D12Resource};
use windows::core::Interface;

/// A run of compute work shorter than this between two draws is a short one.
const SHORT_US: u64 = 50;

#[derive(Default)]
struct Seen {
    /// The side (compute or not) and the name of the queue's last work.
    last: Option<(bool, String)>,
    /// Ticks of the compute run that is open.
    open: u64,
    to_compute: u64,
    to_draws: u64,
    /// Each closed compute run's ticks.
    runs: Vec<u64>,
    /// The changes by what stood on both sides.
    pairs: HashMap<(String, String), u64>,
}

static SEEN: Mutex<Option<Seen>> = Mutex::new(None);

impl Seen {
    fn work(&mut self, name: &str, ticks: u64) {
        let compute = match Class::of(name) {
            Class::Drawing => false,
            Class::Compute | Class::Builds | Class::Upscaler => true,
            Class::Other => return,
        };
        let changed = self.last.as_ref().is_some_and(|(was, _)| *was != compute);
        if changed {
            if compute {
                self.to_compute += 1;
            } else {
                self.to_draws += 1;
                self.runs.push(std::mem::take(&mut self.open));
            }
            let before = self.last.take().map(|(_, name)| name).unwrap_or_default();
            *self.pairs.entry((before, name.to_owned())).or_default() += 1;
        }
        if compute {
            self.open += ticks;
        }
        match &mut self.last {
            Some((was, last)) if *was == compute && last == name => {}
            last => *last = Some((compute, name.to_owned())),
        }
    }
}

/// A list landed on `queue`, with its timestamps `t`.
pub(super) fn landed(queue: usize, marks: &[Mark], t: &[u64]) {
    if queue != GRAPHICS {
        return;
    }
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let seen = seen.get_or_insert_with(Seen::default);
    for (k, mark) in marks.iter().enumerate() {
        seen.work(&mark.name, t[k + 1].saturating_sub(t[k]));
    }
}

/// What a recorded `Barrier` call holds, strongest first.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(usize)]
pub(crate) enum Wait {
    /// A global barrier behind all work.
    All,
    /// A global barrier behind some work.
    Global,
    /// Textures or buffers alone.
    Named,
}

const WAITS: [&str; 3] = ["global, behind all work", "global, behind some work", "named textures or buffers alone"];
static WAITED: [AtomicU64; WAITS.len()] = [const { AtomicU64::new(0) }; WAITS.len()];

/// The `Barrier` calls by the place that asked for them: how many, and how
/// many of them with no work recorded into the list since the call before.
type Places = HashMap<(&'static str, u32), (u64, u64)>;
static PLACES: Mutex<Option<Places>> = Mutex::new(None);

thread_local! {
    /// The list this thread recorded its last `Barrier` call into, while no
    /// work followed it (0: none).
    static WAITING: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Counts a `Barrier` call into `list`. With the sums on only.
#[inline(always)]
#[track_caller]
pub(crate) fn waited(list: &ID3D12GraphicsCommandList7, what: impl FnOnce() -> Wait) {
    if super::times() {
        WAITED[what() as usize].fetch_add(1, Ordering::Relaxed);
        let list = list.as_raw() as usize;
        let again = WAITING.replace(list) == list;
        let at = std::panic::Location::caller();
        let mut places = PLACES.lock().unwrap_or_else(|e| e.into_inner());
        let n = places.get_or_insert_with(Default::default).entry((at.file(), at.line())).or_default();
        n.0 += 1;
        n.1 += u64::from(again);
    }
}

/// Work is recorded into `list` (`super::mark`).
#[inline(always)]
pub(super) fn worked(_list: &ID3D12GraphicsCommandList) {
    WAITING.set(0);
}

/// The textures given zeros: by size, mips, format and way, how many times
/// and their bytes (the whole range's, unpacked).
type Zeroed = HashMap<(u64, u32, u16, u16, i32, bool), (u64, u64)>;
static ZEROED: Mutex<Option<Zeroed>> = Mutex::new(None);

/// Counts the range `sub` of `texture` given zeros, by a copy or a clear.
/// With the sums on only.
pub(crate) fn zeroed(texture: &ID3D12Resource, sub: [u32; 6], copied: bool) {
    if !super::times() {
        return;
    }
    // SAFETY: a plain query on a live resource.
    let desc = unsafe { texture.GetDesc() };
    let bytes = crate::barriers::zeroed_bytes(&desc, sub);
    let key = (desc.Width, desc.Height, desc.DepthOrArraySize, desc.MipLevels, desc.Format.0, copied);
    let mut all = ZEROED.lock().unwrap_or_else(|e| e.into_inner());
    let n = all.get_or_insert_with(Default::default).entry(key).or_default();
    n.0 += 1;
    n.1 += bytes;
}

/// A table's constants about to be copied on the card
/// (`crate::draw`'s `table_constants`), and what kept them from being read
/// where they lie.
#[derive(Clone, Copy)]
pub(crate) struct CopyWhy {
    pub(crate) list: u64,
    pub(crate) address: u64,
    pub(crate) size: u32,
    /// Their GPU address past 256 bytes.
    pub(crate) low: u32,
    /// The bytes short of the view's room, and whether of its own size.
    pub(crate) short: u64,
    pub(crate) short_of_size: bool,
    pub(crate) flights: bool,
    pub(crate) piece: bool,
    pub(crate) object: bool,
    /// The start and length of the copy they lie in.
    pub(crate) copy: (u64, u64),
}

#[derive(Default)]
struct Copied {
    /// By reason: how many, and an example.
    why: HashMap<String, (u64, String)>,
    /// (list, address, size): how many times.
    same: HashMap<(u64, u64, u32), u32>,
    /// (address, size): how many times.
    places: HashMap<(u64, u32), u32>,
}
static COPIED: Mutex<Option<Copied>> = Mutex::new(None);

/// Counts one such copy. With the sums on only.
pub(crate) fn copied(why: impl FnOnce() -> CopyWhy) {
    if !super::times() {
        return;
    }
    let w = why();
    let low = match w.low {
        0 => "on 256",
        l if l % 16 == 0 => "on 16",
        l if l % 4 == 0 => "on 4",
        _ => "off 4",
    };
    let room = match (w.short, w.short_of_size) {
        (0, _) => "room",
        (_, false) => "room for its size alone",
        _ => "no room for its size",
    };
    let of = if w.flights { "flights write" } else { "owned" };
    let key = format!("{of}, {low}, {room}, piece {}, buffer object {}", w.piece, w.object);
    let mut all = COPIED.lock().unwrap_or_else(|e| e.into_inner());
    let all = all.get_or_insert_with(Default::default);
    let n = all.why.entry(key).or_insert_with(|| {
        (0, format!("{:#x} size {} in {:#x}+{:#x}, short {}", w.address, w.size, w.copy.0, w.copy.1, w.short))
    });
    n.0 += 1;
    *all.same.entry((w.list, w.address, w.size)).or_default() += 1;
    *all.places.entry((w.address, w.size)).or_default() += 1;
}

/// Vertex (0) and index (1) views left out for no room in their buffer
/// (`crate::draw`). With the sums on only.
static SKIPPED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

pub(crate) fn skipped(kind: usize) {
    if super::times() {
        SKIPPED[kind].fetch_add(1, Ordering::Relaxed);
    }
}

/// The line of [`copied`].
fn report_copied(frames: f64) {
    let [vertex, index] = [0, 1].map(|k| SKIPPED[k].swap(0, Ordering::Relaxed) as f64 / frames);
    tracing::info!(
        "vertex and index views left out for no room in their buffer (LARP_CARD_TIMES), a frame: {vertex:.1} and {index:.1}"
    );
    let Copied { why, same, places } = COPIED.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default();
    let all: u64 = why.values().map(|w| w.0).sum();
    let mut why: Vec<_> = why.into_iter().collect();
    why.sort_by(|a, b| b.1.0.cmp(&a.1.0).then_with(|| a.0.cmp(&b.0)));
    let why: Vec<String> =
        why.iter().take(12).map(|(k, (n, e))| format!("{k}: {:.1} (as {e})", *n as f64 / frames)).collect();
    let mut places: Vec<_> = places.into_iter().collect();
    places.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let first: Vec<String> =
        places.iter().take(12).map(|((a, s), n)| format!("{a:#x} size {s} {:.1}", f64::from(*n) / frames)).collect();
    tracing::info!(
        "tables' constants copied on the card (LARP_CARD_TIMES), a frame over {frames:.0} frames: {:.1}, {:.1} of them \
         other bytes for their list, {} places in all; {}; the commonest: {}",
        all as f64 / frames,
        same.len() as f64 / frames,
        places.len(),
        why.join("; "),
        first.join("; ")
    );
}

/// The lines of [`waited`] and [`zeroed`].
fn report_places(frames: f64) {
    report_copied(frames);
    let mut places: Vec<_> =
        PLACES.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default().into_iter().collect();
    places.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let said: Vec<String> = places
        .iter()
        .take(24)
        .map(|((file, line), (n, again))| {
            let file = file.rsplit(['/', '\\']).next().unwrap_or(file);
            format!("{file}:{line} {:.1} ({:.1})", *n as f64 / frames, *again as f64 / frames)
        })
        .collect();
    tracing::info!(
        "barrier calls by the place that asked for them (LARP_CARD_TIMES), a frame over {frames:.0} frames (of them right \
         behind another with no work between): {}",
        said.join("; ")
    );
    let mut zeroed: Vec<_> =
        ZEROED.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default().into_iter().collect();
    zeroed.sort_by(|a, b| b.1.1.cmp(&a.1.1).then_with(|| a.0.cmp(&b.0)));
    let mb = |bytes: u64| bytes as f64 / (1 << 20) as f64 / frames;
    let sum = |copied: bool| {
        let of = zeroed.iter().filter(|(key, _)| key.5 == copied);
        of.fold((0.0, 0.0), |(n, b), (_, (times, bytes))| (n + *times as f64 / frames, b + mb(*bytes)))
    };
    let said: Vec<String> = zeroed
        .iter()
        .take(30)
        .map(|((w, h, d, m, format, copied), (n, bytes))| {
            let way = if *copied { "copied" } else { "cleared" };
            format!("{w}x{h}x{d} {m} mips format {format} {way} {:.1} {:.2} MB", *n as f64 / frames, mb(*bytes))
        })
        .collect();
    let ((n, b), (cn, cb)) = (sum(false), sum(true));
    tracing::info!(
        "zeros for shared textures (LARP_CARD_TIMES), a frame over {frames:.0} frames: cleared {n:.1} with {b:.2} MB, copied \
         {cn:.1} with {cb:.2} MB; by size: {}",
        said.join("; ")
    );
}

/// The five seconds' line.
pub(super) fn report(frames: f64, hz: Option<u64>) {
    let Some(mut seen) = SEEN.lock().unwrap_or_else(|e| e.into_inner()).take() else {
        return;
    };
    let Some(hz) = hz else {
        return;
    };
    let us = |ticks: u64| ticks as f64 * 1e6 / hz as f64;
    seen.runs.sort_unstable();
    let short: Vec<f64> = seen.runs.iter().map(|&t| us(t)).filter(|&t| t < SHORT_US as f64).collect();
    let mut pairs: Vec<_> = seen.pairs.drain().collect();
    pairs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let named: Vec<String> =
        pairs.iter().take(16).map(|((a, b), n)| format!("{a} -> {b} {:.1}", *n as f64 / frames)).collect();
    let waits: Vec<String> = WAITS
        .iter()
        .zip(&WAITED)
        .map(|(name, n)| format!("{name} {:.1}", n.swap(0, Ordering::Relaxed) as f64 / frames))
        .collect();
    tracing::info!(
        "the graphics queue's changes between drawing and compute (LARP_CARD_TIMES), a frame over {frames:.0} frames: to \
         compute {:.1}, to drawing {:.1}; compute runs between draws {:.1}, half of them under {:.1} us, {:.1} under \
         {SHORT_US} us with {:.3} ms together; barrier calls recorded: {}; the commonest changes: {}",
        seen.to_compute as f64 / frames,
        seen.to_draws as f64 / frames,
        seen.runs.len() as f64 / frames,
        seen.runs.get(seen.runs.len() / 2).map_or(0.0, |&t| us(t)),
        short.len() as f64 / frames,
        short.iter().sum::<f64>() / 1e3 / frames,
        waits.join(", "),
        named.join("; "),
    );
    report_places(frames);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_are_counted_over_neutral_work() {
        let mut s = Seen::default();
        for (name, ticks) in [
            ("draws: mesh a + pixel b", 5),
            ("list start, before a draw or dispatch", 9),
            ("draws: mesh c + pixel d", 5),
            ("compute 915ed81ea580a276", 7),
            ("layer: copies back behind the lists", 9),
            ("compute 8bbcbda6008eaa37", 3),
            ("draws: mesh a + pixel b", 5),
            ("layer: DLSS upscaling", 4),
        ] {
            s.work(name, ticks);
        }
        assert_eq!((s.to_compute, s.to_draws), (2, 1));
        assert_eq!(s.runs, [10], "both dispatches are one run, the copies between them are not in it");
        assert_eq!(s.open, 4);
        assert_eq!(s.pairs[&("draws: mesh c + pixel d".to_owned(), "compute 915ed81ea580a276".to_owned())], 1);
        assert_eq!(s.pairs.len(), 3);
    }
}
