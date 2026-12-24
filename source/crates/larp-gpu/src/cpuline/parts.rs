//! The parts behind the processor lines' sums (`LARP_CPU_LINE`): the heap
//! pass step by step, the slots made by who asked, how the card's two queues
//! stood to each other, two waits inside the title's recording calls, and
//! the longest stay and the longest `ExecuteCommandLists` of a title frame
//! (`crate::hitch` says those for the longest frame).
//!
//! What it costs: relaxed atomics that never go back to 0 (readers take
//! differences) and one clock read at each boundary that is timed. A
//! boundary is a step of the heap pass (once a frame), a part of a
//! submission's slot work, a wait, or an `ExecuteCommandLists`: never a
//! draw. Of the heap pass's slots one in [`TIMED_EACH`] has its update timed
//! apart; the figure said is that one scaled up, so it is an estimate.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::{Waits, on, on_the_path, since};

/// What is counted; the names on `Ns` are nanoseconds.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(usize)]
pub(crate) enum Part {
    /// The passes over the heap's buffer views (`State::heap_buffers`).
    HeapPasses,
    /// Slots looked at, all of them; then by what named them.
    HeapSlots,
    HeapWritten,
    HeapReleased,
    HeapChanged,
    HeapWhole,
    /// Finding the slots to look at, with the wait for the picks' lock.
    HeapFindNs,
    /// The walk over them: the look (view mirrored, copy found) and the update.
    HeapWalkNs,
    /// Of the walk, the picks' updates (estimated, [`TIMED_EACH`]).
    HeapUpdateNs,
    HeapPublishNs,
    /// Published lists made anew, not handed out again.
    HeapPublishes,
    /// Holding the copies for the list, and refreshing those not held.
    HeapHoldNs,
    // Slots made on the submission thread, each with its time.
    Due,
    DueNs,
    Mirrors,
    MirrorsNs,
    Remakes,
    RemakesNs,
    Lingered,
    LingeredNs,
    Published,
    PublishedNs,
    Sent,
    SentNs,
    /// Waits put on the graphics queue for the copy and the mip stream's queues: the card's clock does not see how long it stood at one.
    CopyWaits,
}

pub(crate) const PARTS: usize = Part::CopyWaits as usize + 1;

/// One slot in so many has its update timed apart.
pub(crate) const TIMED_EACH: usize = 8;

static COUNTS: [AtomicU64; PARTS] = [const { AtomicU64::new(0) }; PARTS];
/// First binds of a shared table that found another thread in one.
static TABLE_WAITS: Waits = Waits::new();
/// Small textures read back from the card for the title, and the longest
/// since the last line, microseconds.
static CARD_READS: Waits = Waits::new();
static CARD_READ_LONGEST: AtomicU64 = AtomicU64::new(0);
/// The frame's longest stay in one place: microseconds and the place.
static STAY: AtomicU64 = AtomicU64::new(0);
/// The frame's longest `ExecuteCommandLists`: microseconds and the lists.
static EXECUTE: AtomicU64 = AtomicU64::new(0);

pub(crate) fn add(part: Part, n: u64) {
    if n > 0 {
        COUNTS[part as usize].fetch_add(n, Ordering::Relaxed);
    }
}

/// Times parts that follow one another, one clock read each; nothing with
/// the lines off.
pub(crate) struct Lap(Option<Instant>);

impl Lap {
    pub(crate) fn start() -> Self {
        Lap(on().then(Instant::now))
    }

    /// From a moment already read.
    pub(crate) fn since(began: Instant) -> Self {
        Lap(on().then_some(began))
    }

    pub(crate) fn timing(&self) -> bool {
        self.0.is_some()
    }

    /// What passed since the last part's end was `part`'s.
    pub(crate) fn end(&mut self, part: Part) {
        if let Some(began) = self.0 {
            let now = Instant::now();
            add(part, now.saturating_duration_since(began).as_nanos() as u64);
            self.0 = Some(now);
        }
    }

    /// The same, with the `n` slots it made.
    pub(crate) fn made(&mut self, slots: Part, time: Part, n: usize) {
        if self.timing() {
            add(slots, n as u64);
            self.end(time);
        }
    }
}

/// `sampled` updates of `all` took `ns`: what all of them took.
pub(crate) fn scaled(ns: u64, sampled: usize, all: usize) -> u64 {
    if sampled == 0 { 0 } else { (u128::from(ns) * all as u128 / sampled as u128) as u64 }
}

/// A frame's first bind of a shared table waited for another thread's.
pub fn table_waited(waited: Duration) {
    TABLE_WAITS.add(waited);
}

/// The title's thread waited for a small texture read back from the card.
pub(crate) fn card_read(waited: Duration) {
    CARD_READS.add(waited);
    CARD_READ_LONGEST.fetch_max(waited.as_micros() as u64, Ordering::Relaxed);
}

/// `us` above `low` bits that say of what, so that the larger time wins.
fn packed(us: u64, low: u64, bits: u32) -> u64 {
    (us.min((1 << (64 - bits)) - 1) << bits) | low.min((1 << bits) - 1)
}

/// A thread was in `place` for `us` without a break (what it entered inside
/// is that place's). One load while the frame had a longer one.
#[inline]
pub(crate) fn stayed(place: usize, us: u64) {
    if us > STAY.load(Ordering::Relaxed) >> 8 && on_the_path(place) {
        STAY.fetch_max(packed(us, place as u64, 8), Ordering::Relaxed);
    }
}

/// An `ExecuteCommandLists` of `lists` lists took `took`.
pub(crate) fn executed(took: Duration, lists: usize) {
    EXECUTE.fetch_max(packed(took.as_micros() as u64, lists as u64, 16), Ordering::Relaxed);
}

/// The longest since the last call, which a title frame's begin makes: the
/// stay's place and microseconds, the execution's microseconds and lists.
pub(crate) fn take_longest() -> (Option<(usize, u64)>, Option<(u64, u64)>) {
    let stay = STAY.swap(0, Ordering::Relaxed);
    let execute = EXECUTE.swap(0, Ordering::Relaxed);
    ((stay != 0).then_some(((stay & 0xff) as usize, stay >> 8)), (execute != 0).then_some((execute >> 16, execute & 0xffff)))
}

/// Everything here at one report.
#[derive(Clone, Copy)]
pub(super) struct Now {
    counts: [u64; PARTS],
    tables: [u64; 2],
    reads: [u64; 2],
}

impl Now {
    pub(super) fn read() -> Self {
        Now {
            counts: COUNTS.each_ref().map(|c| c.load(Ordering::Relaxed)),
            tables: TABLE_WAITS.now(),
            reads: CARD_READS.now(),
        }
    }
}

/// The card's two queues over a window, ms summed over the frames the clock
/// counted: both running, graphics and compute standing at a wait.
#[derive(Clone, Copy, Default)]
pub(super) struct Queues {
    pub(super) frames: f64,
    pub(super) sums: [f64; 3],
}

/// The lines of what changed between two readings, over `frames` frames.
pub(super) fn lines(last: &Now, now: &Now, queues: &Queues, frames: f64) -> Vec<String> {
    let counts: [u64; PARTS] = std::array::from_fn(|i| now.counts[i].saturating_sub(last.counts[i]));
    let mut lines = Vec::new();
    lines.extend(heap_line(&counts, frames));
    lines.extend(queues_line(queues, counts[Part::CopyWaits as usize]));
    lines.extend(slots_line(&counts, frames));
    let longest = CARD_READ_LONGEST.swap(0, Ordering::Relaxed);
    lines.push(waits_line(since(now.tables, last.tables), since(now.reads, last.reads), longest));
    lines
}

fn heap_line(counts: &[u64; PARTS], frames: f64) -> Option<String> {
    let n = |part: Part| counts[part as usize];
    let each = |part: Part| n(part) as f64 / frames;
    let ms = |ns: u64| ns as f64 / 1e6 / frames;
    if n(Part::HeapPasses) == 0 {
        return None;
    }
    let update = n(Part::HeapUpdateNs).min(n(Part::HeapWalkNs));
    Some(format!(
        "  heap pass, ms/frame: finding the slots {:.2}, looking at them {:.2}, updating the picks {:.2} (1 slot in \
         {TIMED_EACH} timed), publishing {:.2} (made anew in {} of {} passes), holding and refreshing {:.2}; slots a frame \
         {:.0}: {:.0} written, {:.0} released, {:.0} whose copies changed, {:.0} in whole passes",
        ms(n(Part::HeapFindNs)),
        ms(n(Part::HeapWalkNs) - update),
        ms(update),
        ms(n(Part::HeapPublishNs)),
        n(Part::HeapPublishes),
        n(Part::HeapPasses),
        ms(n(Part::HeapHoldNs)),
        each(Part::HeapSlots),
        each(Part::HeapWritten),
        each(Part::HeapReleased),
        each(Part::HeapChanged),
        each(Part::HeapWhole),
    ))
}

fn queues_line(queues: &Queues, copies: u64) -> Option<String> {
    if queues.frames <= 0.0 {
        return None;
    }
    let [both, graphics, compute] = queues.sums.map(|sum| sum / queues.frames);
    Some(format!(
        "  card queues, ms/frame: graphics and compute both running {both:.1}; standing at a wait for the other: graphics \
         {graphics:.1}, compute {compute:.1}; waits put on graphics for the copy queues since the last line, their time not \
         known: {copies}"
    ))
}

fn slots_line(counts: &[u64; PARTS], frames: f64) -> Option<String> {
    let of = [
        ("due", Part::Due, Part::DueNs),
        ("the drain's mirrors", Part::Mirrors, Part::MirrorsNs),
        ("its remakes", Part::Remakes, Part::RemakesNs),
        ("lingered", Part::Lingered, Part::LingeredNs),
        ("mips published", Part::Published, Part::PublishedNs),
        ("mips sent", Part::Sent, Part::SentNs),
    ];
    if of.iter().all(|o| counts[o.1 as usize] == 0 && counts[o.2 as usize] == 0) {
        return None;
    }
    let said: Vec<String> = of
        .iter()
        .map(|&(name, slots, time)| {
            format!(
                "{name} {:.1} ({:.2})",
                counts[slots as usize] as f64 / frames,
                counts[time as usize] as f64 / 1e6 / frames
            )
        })
        .collect();
    Some(format!("  slots made a frame, their ms/frame in brackets: {}", said.join(", ")))
}

fn waits_line(tables: (u64, f64), reads: (u64, f64), longest_us: u64) -> String {
    format!(
        "  waits in the title's calls since the last line: another thread's shared table {}, {:.1} ms; a texture read from \
         the card {}, {:.1} ms, the longest {:.1}",
        tables.0,
        tables.1,
        reads.0,
        reads.1,
        longest_us as f64 / 1e3
    )
}

/// Held by the tests that use [`STAY`] and [`EXECUTE`], which are the
/// process's.
#[cfg(test)]
pub(crate) static LONGEST_TEST: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;
    use crate::submitzones::Place;

    fn counts(set: &[(Part, u64)]) -> [u64; PARTS] {
        let mut counts = [0; PARTS];
        for &(part, n) in set {
            counts[part as usize] = n;
        }
        counts
    }

    #[test]
    fn the_heap_pass_is_said_step_by_step() {
        assert_eq!(heap_line(&[0; PARTS], 100.0), None);
        let c = counts(&[
            (Part::HeapPasses, 98),
            (Part::HeapSlots, 120_000),
            (Part::HeapWritten, 20_000),
            (Part::HeapReleased, 10_000),
            (Part::HeapChanged, 90_000),
            (Part::HeapFindNs, 21_000_000),
            (Part::HeapWalkNs, 340_000_000),
            (Part::HeapUpdateNs, 130_000_000),
            (Part::HeapPublishNs, 80_000_000),
            (Part::HeapPublishes, 35),
            (Part::HeapHoldNs, 30_000_000),
        ]);
        assert_eq!(
            heap_line(&c, 100.0).as_deref(),
            Some(
                "  heap pass, ms/frame: finding the slots 0.21, looking at them 2.10, updating the picks 1.30 (1 slot in 8 \
                 timed), publishing 0.80 (made anew in 35 of 98 passes), holding and refreshing 0.30; slots a frame 1200: \
                 200 written, 100 released, 900 whose copies changed, 0 in whole passes"
            )
        );
        // An estimate above the whole walk is no more than it.
        let c = counts(&[(Part::HeapPasses, 1), (Part::HeapWalkNs, 1_000_000), (Part::HeapUpdateNs, 3_000_000)]);
        assert!(heap_line(&c, 1.0).unwrap().contains("looking at them 0.00, updating the picks 1.00"));
    }

    #[test]
    fn a_sample_stands_for_all() {
        assert_eq!(scaled(1_000, 2, 16), 8_000);
        assert_eq!(scaled(1_000, 0, 16), 0);
        assert_eq!(scaled(u64::MAX / 2, 1, 1), u64::MAX / 2);
    }

    #[test]
    fn the_queues_are_a_mean_over_the_frames_counted() {
        assert_eq!(queues_line(&Queues::default(), 3), None);
        let q = Queues { frames: 50.0, sums: [155.0, 60.0, 200.0] };
        assert_eq!(
            queues_line(&q, 3).as_deref(),
            Some(
                "  card queues, ms/frame: graphics and compute both running 3.1; standing at a wait for the other: graphics \
                 1.2, compute 4.0; waits put on graphics for the copy queues since the last line, their time not known: 3"
            )
        );
    }

    #[test]
    fn the_slots_are_said_by_who_asked() {
        assert_eq!(slots_line(&[0; PARTS], 10.0), None);
        let c = counts(&[
            (Part::Due, 121),
            (Part::DueNs, 4_100_000),
            (Part::Mirrors, 30),
            (Part::MirrorsNs, 1_000_000),
            (Part::Published, 50),
            (Part::PublishedNs, 9_000_000),
        ]);
        assert_eq!(
            slots_line(&c, 10.0).as_deref(),
            Some(
                "  slots made a frame, their ms/frame in brackets: due 12.1 (0.41), the drain's mirrors 3.0 (0.10), its \
                 remakes 0.0 (0.00), lingered 0.0 (0.00), mips published 5.0 (0.90), mips sent 0.0 (0.00)"
            )
        );
    }

    #[test]
    fn the_waits_have_their_count_sum_and_longest() {
        assert_eq!(
            waits_line((12, 0.42), (3, 31.0), 14_200),
            "  waits in the title's calls since the last line: another thread's shared table 12, 0.4 ms; a texture read from \
             the card 3, 31.0 ms, the longest 14.2"
        );
    }

    #[test]
    fn a_lap_gives_each_part_its_own_time() {
        // (A part of its own that no other test adds to.)
        let mut lap = Lap(Some(Instant::now()));
        std::thread::sleep(Duration::from_millis(5));
        lap.end(Part::HeapHoldNs);
        let after = COUNTS[Part::HeapHoldNs as usize].load(Ordering::Relaxed);
        assert!(after >= 4_000_000, "{after}");
        let mut off = Lap(None);
        off.made(Part::Due, Part::DueNs, 1_000_000_000);
        assert!(COUNTS[Part::Due as usize].load(Ordering::Relaxed) < 1_000_000_000);
    }

    #[test]
    fn the_longest_wins_and_is_taken_once() {
        let _one = LONGEST_TEST.lock().unwrap_or_else(|e| e.into_inner());
        take_longest();
        // (Hours, so that no other test's stay is longer.)
        let hour = 3_600_000_000u64;
        stayed(Place::Snapshots as usize, 2 * hour);
        stayed(Place::Execute as usize, 3 * hour);
        stayed(Place::Steps as usize, hour);
        // Asleep to the frame rate, or a thread off the frame: no stage.
        stayed(Place::FrameWait as usize, 9 * hour);
        stayed(Place::Land as usize, 9 * hour);
        executed(Duration::from_micros(2 * hour), 14);
        executed(Duration::from_micros(hour), 90);
        let (stay, execute) = take_longest();
        assert_eq!(stay, Some((Place::Execute as usize, 3 * hour)));
        assert_eq!(execute, Some((2 * hour, 14)));
        let (stay, execute) = take_longest();
        assert!(stay.is_none_or(|s| s.1 < hour) && execute.is_none_or(|e| e.0 < hour));
        // More lists than there is room for do not spill into the time.
        assert_eq!(packed(7, 70_000, 16) >> 16, 7);
    }
}
