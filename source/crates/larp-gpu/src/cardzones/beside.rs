//! What the graphics queue runs while frame generation runs beside it
//! (`LARP_CARD_TIMES`), from the timestamps of both queues.
//!
//! Frame generation's evaluation has a compute queue of its own
//! (`Host::run_on_fg_queue`), so it costs the title's frame only what it
//! takes from the passes that run meanwhile. Three things are said every
//! five seconds ([`report`]):
//!
//! - when an evaluation began and ended after the copies it reads, and what
//!   the graphics queue did in that time, by class of work ([`Class`]):
//!   work the rasteriser feeds leaves shader units free, a full compute pass
//!   does not;
//! - the kinds of work it stood beside most, and how long one stretch of
//!   such a kind takes beside it and apart from it. A kind whose stretches
//!   differ for other reasons (another view, another part of the frame) shows
//!   that difference too: it is a hint, not a cost;
//! - the graphics queue's work by its time after those copies, millisecond by
//!   millisecond: where in the next frame the drawing begins.
//!
//! The queues' clocks are brought together by the reading each gives beside
//! the processor's (`GetClockCalibration`).

use super::{Mark, PRESENT, FG};
use crate::queues::GRAPHICS;
use std::collections::HashMap;
use std::sync::Mutex;

/// What a kind of work leaves of the card for work beside it, by its name.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(usize)]
pub(super) enum Class {
    Drawing,
    Compute,
    Builds,
    Upscaler,
    Other,
}

const CLASSES: [&str; 5] = ["drawing", "compute", "ray-tracing builds", "the upscaler", "copies, clears and other work"];

impl Class {
    pub(super) fn of(name: &str) -> Class {
        if name.starts_with("draws") {
            Class::Drawing
        } else if name.contains("structure builds") {
            Class::Builds
        } else if name.contains("upscaling") {
            Class::Upscaler
        } else if name.starts_with("compute ") || name.starts_with("cs ") || name.contains("[cs ") || name.starts_with("dispatches") {
            Class::Compute
        } else {
            Class::Other
        }
    }
}

/// A stretch of one kind of work (a place in [`Seen::names`]), in its queue's
/// ticks.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Stretch {
    kind: u32,
    start: u64,
    end: u64,
}

/// The stretches landed and not reported yet, by queue (the graphics queue's,
/// frame generation's).
#[derive(Default)]
struct Seen {
    names: Vec<String>,
    places: HashMap<String, u32>,
    graphics: Vec<Stretch>,
    made: Vec<Stretch>,
}

static SEEN: Mutex<Option<Seen>> = Mutex::new(None);

/// More than this is not kept (a report that does not come).
const MOST: usize = 4_000_000;

/// A list landed on `queue`, with its timestamps `t`.
pub(super) fn landed(queue: usize, marks: &[Mark], t: &[u64]) {
    if queue == PRESENT || (queue != GRAPHICS && queue != FG) {
        return;
    }
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let seen = seen.get_or_insert_with(Seen::default);
    if seen.graphics.len() > MOST {
        seen.graphics.clear();
    }
    for (k, mark) in marks.iter().enumerate() {
        if t[k + 1] <= t[k] {
            continue;
        }
        let kind = match seen.places.get(mark.name.as_ref()) {
            Some(&kind) => kind,
            None => {
                let kind = seen.names.len() as u32;
                seen.names.push(mark.name.as_ref().to_owned());
                seen.places.insert(mark.name.as_ref().to_owned(), kind);
                kind
            }
        };
        let stretch = Stretch { kind, start: t[k], end: t[k + 1] };
        if queue == GRAPHICS { seen.graphics.push(stretch) } else { seen.made.push(stretch) }
    }
}

/// A queue's clock: what it and the processor's counter read together, and
/// the ticks a second of both.
#[derive(Clone, Copy)]
pub(crate) struct Clock {
    pub(crate) card: u64,
    pub(crate) ours: u64,
    pub(crate) hz: u64,
    pub(crate) ours_hz: u64,
}

impl Clock {
    /// Milliseconds of `ticks` after the processor's counter read `base`.
    fn ms(&self, ticks: u64, base: u64) -> f64 {
        let since = |a: u64, b: u64| if a >= b { (a - b) as f64 } else { -((b - a) as f64) };
        since(ticks, self.card) * 1e3 / self.hz as f64 + since(self.ours, base) * 1e3 / self.ours_hz as f64
    }
}

/// How long one evaluation of a set of pictures is, at most: a longer gap
/// between two stretches of frame generation's queue is between two sets.
const APART_MS: f64 = 1.0;
/// The milliseconds after the copies that are said one by one.
const AFTER: usize = 16;

/// One kind beside frame generation and apart from it: milliseconds and
/// stretches, each by whether it lay in an evaluation wholly, partly or not.
#[derive(Default, Clone, Copy)]
struct Kind {
    beside_ms: f64,
    inside: (f64, u32),
    outside: (f64, u32),
}

/// What [`report`] says, from stretches in milliseconds of one clock.
struct Found {
    sets: usize,
    /// From the end of the copies to a set's start and to its end: sums, and
    /// the longest.
    start: (f64, f64),
    end: (f64, f64),
    /// The evaluations' length in all, and what the graphics queue did in
    /// it by class; the rest it ran nothing timed.
    length: f64,
    classes: [f64; CLASSES.len()],
    kinds: HashMap<u32, Kind>,
    /// Per millisecond after the copies: by class, and the heaviest kind.
    after: Vec<([f64; CLASSES.len()], HashMap<u32, f64>)>,
    copies: usize,
}

/// `graphics` and `made` by their starts, not overlapping within one queue;
/// `copies`: which kind the copies are.
fn found(graphics: &[(f64, f64, u32)], made: &[(f64, f64)], copies: u32, class: impl Fn(u32) -> Class) -> Found {
    // The sets: evaluations with no more than a short gap between.
    let mut sets: Vec<(f64, f64)> = Vec::new();
    for &(a, b) in made {
        match sets.last_mut() {
            Some(last) if a - last.1 < APART_MS => last.1 = last.1.max(b),
            _ => sets.push((a, b)),
        }
    }
    let mut out = Found {
        sets: sets.len(),
        start: (0.0, 0.0),
        end: (0.0, 0.0),
        length: sets.iter().map(|(a, b)| b - a).sum(),
        classes: [0.0; CLASSES.len()],
        kinds: HashMap::new(),
        after: (0..AFTER).map(|_| Default::default()).collect(),
        copies: 0,
    };
    let copied: Vec<f64> = graphics.iter().filter(|g| g.2 == copies).map(|g| g.1).collect();
    out.copies = copied.len();
    let mut timed = 0;
    for &(a, b) in &sets {
        let at = copied.partition_point(|&c| c <= a + 0.05);
        if let Some(&c) = at.checked_sub(1).and_then(|at| copied.get(at)) {
            timed += 1;
            out.start = (out.start.0 + (a - c), out.start.1.max(a - c));
            out.end = (out.end.0 + (b - c), out.end.1.max(b - c));
        }
    }
    if timed != 0 {
        out.start.0 /= f64::from(timed);
        out.end.0 /= f64::from(timed);
    }
    let mut set = 0;
    let mut next = 0;
    let mut since: Option<f64> = None;
    for &(a, b, kind) in graphics {
        while next < copied.len() && copied[next] <= a {
            since = Some(copied[next]);
            next += 1;
        }
        if let Some(c) = since {
            let mut from = a - c;
            while from < AFTER as f64 && from < b - c {
                let bin = from as usize;
                let to = (b - c).min((bin + 1) as f64);
                out.after[bin].0[class(kind) as usize] += to - from;
                *out.after[bin].1.entry(kind).or_default() += to - from;
                from = to.max(from + 1e-9);
            }
        }
        while set < sets.len() && sets[set].1 <= a {
            set += 1;
        }
        let beside: f64 = sets[set..].iter().take_while(|s| s.0 < b).map(|s| (b.min(s.1) - a.max(s.0)).max(0.0)).sum();
        let k = out.kinds.entry(kind).or_default();
        k.beside_ms += beside;
        out.classes[class(kind) as usize] += beside;
        if beside >= (b - a) * 0.999 {
            k.inside = (k.inside.0 + (b - a), k.inside.1 + 1);
        } else if beside == 0.0 {
            k.outside = (k.outside.0 + (b - a), k.outside.1 + 1);
        }
    }
    out
}

/// Stretches of fewer than this many of a kind, beside or apart, are not
/// compared.
const FEW: u32 = 20;

/// The lines, over `frames` frames.
pub(super) fn report(frames: f64) {
    let Some(host) = crate::host::host_if_initialized() else { return };
    let (graphics, made, names) = {
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        let Some(seen) = seen.as_mut() else { return };
        // Frame generation's lists land a frame or two behind: the graphics
        // queue's stretches behind its last one stay for the next report.
        let made = std::mem::take(&mut seen.made);
        (std::mem::take(&mut seen.graphics), made, seen.names.clone())
    };
    if made.is_empty() {
        return;
    }
    let (Some(own), Some(theirs)) = (host.queue_clocks(GRAPHICS), host.queue_clocks(FG)) else { return };
    let base = own.ours;
    let mut made: Vec<(f64, f64)> = made.iter().map(|s| (theirs.ms(s.start, base), theirs.ms(s.end, base))).collect();
    made.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let last = made.last().map_or(0.0, |m| m.1);
    let mut kept = Vec::new();
    let mut timed: Vec<(f64, f64, u32)> = Vec::with_capacity(graphics.len());
    for s in graphics {
        let (a, b) = (own.ms(s.start, base), own.ms(s.end, base));
        if a > last { kept.push(s) } else { timed.push((a, b, s.kind)) }
    }
    if let Some(seen) = SEEN.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        seen.graphics.extend(kept);
    }
    timed.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let copies = names.iter().position(|n| n == crate::dlssfg::CARD_KEPT).map_or(u32::MAX, |at| at as u32);
    let found = found(&timed, &made, copies, |kind| Class::of(&names[kind as usize]));
    for line in said(&found, &names, frames) {
        tracing::info!("{line}");
    }
}

fn said(found: &Found, names: &[String], frames: f64) -> Vec<String> {
    let sets = found.sets.max(1) as f64;
    let classes: Vec<String> = CLASSES.iter().zip(found.classes).map(|(name, ms)| format!("{name} {:.2}", ms / sets)).collect();
    let nothing = (found.length - found.classes.iter().sum::<f64>()).max(0.0) / sets;
    let mut kinds: Vec<(&u32, &Kind)> = found.kinds.iter().filter(|(_, k)| k.beside_ms > 0.0).collect();
    kinds.sort_unstable_by(|a, b| b.1.beside_ms.total_cmp(&a.1.beside_ms));
    let beside: Vec<String> = kinds
        .iter()
        .take(25)
        .map(|(kind, k)| {
            let each = |(ms, n): (f64, u32)| ms / f64::from(n.max(1));
            let compared = if k.inside.1 >= FEW && k.outside.1 >= FEW {
                format!(" [{:.4} each beside, {:.4} apart]", each(k.inside), each(k.outside))
            } else {
                String::new()
            };
            format!("{} {:.3}{compared}", names[**kind as usize], k.beside_ms / frames)
        })
        .collect();
    let copies = found.copies.max(1) as f64;
    let after: Vec<String> = found
        .after
        .iter()
        .enumerate()
        .map(|(ms, (classes, kinds))| {
            let share = |c: Class| 100.0 * classes[c as usize] / copies;
            let heaviest = kinds.iter().max_by(|a, b| a.1.total_cmp(b.1)).map_or("nothing", |(kind, _)| names[*kind as usize].as_str());
            format!(
                "{ms}: {:.0} % drawing, {:.0} compute, {:.0} other ({heaviest})",
                share(Class::Drawing),
                share(Class::Compute),
                share(Class::Builds) + share(Class::Upscaler) + share(Class::Other),
            )
        })
        .collect();
    vec![
        format!(
            "frame generation beside the title (LARP_CARD_TIMES): {} sets of pictures over {frames:.0} frames; a set began \
             {:.2} ms after the copies it reads (longest {:.2}) and was made after {:.2} (longest {:.2}), {:.2} ms long; \
             meanwhile the graphics queue ran, in ms a set: {}; nothing timed {nothing:.2}",
            found.sets,
            found.start.0,
            found.start.1,
            found.end.0,
            found.end.1,
            found.length / sets,
            classes.join(", "),
        ),
        format!(
            "beside frame generation the graphics queue ran most, in ms a frame (and the length of a stretch beside it and \
             apart, which differs for other reasons too): {}",
            beside.join("; ")
        ),
        format!(
            "the graphics queue by milliseconds after frame generation's copies, the share of the time and the heaviest kind: {}",
            after.join("; ")
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_is_classed_by_its_name() {
        for (name, class) in [
            ("draws: vs 0a2e + ps 19ac", Class::Drawing),
            ("cs a53a11", Class::Compute),
            ("CS_Shade [cs a53a11]", Class::Compute),
            ("layer: DLSS upscaling", Class::Upscaler),
            ("layer: ray-tracing structure builds", Class::Builds),
            (super::super::START, Class::Other),
            (crate::dlssfg::CARD_KEPT, Class::Other),
        ] {
            assert_eq!(Class::of(name), class, "{name}");
        }
    }

    #[test]
    fn two_queues_clocks_are_brought_together() {
        // The same moment by a queue that counts from elsewhere, twice as fast.
        let a = Clock { card: 1_000, ours: 50_000, hz: 1_000_000, ours_hz: 10_000_000 };
        let b = Clock { card: 9_000_000, ours: 60_000, hz: 2_000_000, ours_hz: 10_000_000 };
        // `b` was read 1 ms later; 3 ms after `a`'s reading.
        assert!((a.ms(4_000, 50_000) - 3.0).abs() < 1e-9);
        assert!((b.ms(9_004_000, 50_000) - 3.0).abs() < 1e-9);
        assert!((b.ms(8_998_000, 50_000) - 0.0).abs() < 1e-9, "before the reading");
    }

    /// Copies (kind 0) end at 1; a set of two evaluations from 3 to 7; a
    /// compute pass (1) from 1 to 4 and drawing (2) from 4 to 9.
    #[test]
    fn the_work_beside_a_set_is_told_by_class_kind_and_millisecond() {
        let graphics = [(0.0, 1.0, 0), (1.0, 4.0, 1), (4.0, 6.0, 2), (6.0, 6.5, 2), (8.0, 9.0, 2)];
        let made = [(3.0, 5.0), (5.1, 7.0)];
        let class = |kind| [Class::Other, Class::Compute, Class::Drawing][kind as usize];
        let f = found(&graphics, &made, 0, class);
        assert_eq!((f.sets, f.copies), (1, 1));
        assert!((f.start.0 - 2.0).abs() < 1e-9 && (f.end.0 - 6.0).abs() < 1e-9);
        assert!((f.length - 4.0).abs() < 1e-9);
        assert!((f.classes[Class::Compute as usize] - 1.0).abs() < 1e-9);
        assert!((f.classes[Class::Drawing as usize] - 2.5).abs() < 1e-9);
        // Two drawing stretches wholly beside it, one apart; the compute pass
        // lies half beside it and is in neither.
        assert_eq!((f.kinds[&2].inside, f.kinds[&2].outside), ((2.5, 2), (1.0, 1)));
        assert_eq!((f.kinds[&1].inside.1, f.kinds[&1].outside.1), (0, 0));
        // After the copies: compute for three milliseconds, then drawing.
        assert!((f.after[2].0[Class::Compute as usize] - 1.0).abs() < 1e-9);
        assert!((f.after[3].0[Class::Drawing as usize] - 1.0).abs() < 1e-9);
        assert!((f.after[5].0[Class::Drawing as usize] - 0.5).abs() < 1e-9);
        let names = ["copies", "cs x", "draws: y"].map(str::to_owned);
        let lines = said(&f, &names, 1.0);
        assert!(lines[0].contains("a set began 2.00 ms after the copies") && lines[0].contains("nothing timed 0.50"), "{}", lines[0]);
        assert!(lines[2].contains("3: 100 % drawing, 0 compute, 0 other (draws: y)"), "{}", lines[2]);
    }
}
