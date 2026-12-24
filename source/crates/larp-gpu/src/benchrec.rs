//! What a benchmark run (`LARP_BENCHMARK`, the runtime's `benchmark` module)
//! needs to know of every frame: when each of the title's frames was handed
//! over and each picture was presented, in ticks of `QueryPerformanceCounter`
//! (the clock the flight stamps its events with), and the frame line's
//! figures of each second.
//!
//! Off, each call site reads one relaxed atomic ([`on`]). On, a frame costs
//! one clock query and two atomic stores into memory taken at the start; no
//! lock is on the present path but the one taken once a second. Nothing is
//! written to disk here and no memory is taken later: the marks are rings
//! that write over their oldest, and a reader that asks for more than is left
//! is told so ([`Marks::whole`]).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// The marks kept: the longest part of the route (172 s) at 760 a second.
const FRAMES: usize = 1 << 17;
/// The same for pictures, of which there are several a frame.
const PICTURES: usize = 1 << 18;
/// The newest marks a reader does not end its search at.
const UNWRITTEN: u64 = 4;
/// The seconds kept: over an hour.
const SECONDS: usize = 4096;

static ON: AtomicBool = AtomicBool::new(false);
static FRAME_MARKS: OnceLock<Ring> = OnceLock::new();
static PICTURE_MARKS: OnceLock<Ring> = OnceLock::new();
static PER_SECOND: Mutex<VecDeque<Second>> = Mutex::new(VecDeque::new());
/// The card's own memory in use and its budget, MB, as last asked by the
/// frame line (every five seconds); 0 before the first.
static CARD_MB: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
/// Pictures were counted that Streamline presented for us: their moments are
/// not known, only their number.
static COUNTED_ONLY: AtomicBool = AtomicBool::new(false);

/// Moments, oldest written over first, from any thread that presents.
struct Ring {
    at: Box<[AtomicI64]>,
    /// Marks made since the start.
    made: AtomicU64,
}

/// The marks of a stretch of time, oldest first.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Marks {
    pub at: Vec<i64>,
    /// None of the stretch had been written over.
    pub whole: bool,
}

impl Ring {
    fn new(room: usize) -> Ring {
        Ring { at: (0..room).map(|_| AtomicI64::new(0)).collect(), made: AtomicU64::new(0) }
    }

    fn mark(&self, at: i64) {
        let n = self.made.fetch_add(1, Ordering::AcqRel);
        self.at[n as usize % self.at.len()].store(at, Ordering::Release);
    }

    /// The marks from `start` to `end`, both included.
    fn between(&self, start: i64, end: i64) -> Marks {
        let room = self.at.len() as u64;
        let made = self.made.load(Ordering::Acquire);
        let mut at = Vec::new();
        let mut n = made;
        // Newest first: what is asked for is what was made last.
        while n > 0 && made - n < room {
            let mark = self.at[(n - 1) as usize % self.at.len()].load(Ordering::Acquire);
            // One of the newest may be counted and not written yet: it still
            // reads as the old mark (or none) of its place.
            if mark < start && made - n >= UNWRITTEN {
                break;
            }
            if (start..=end).contains(&mark) {
                at.push(mark);
            }
            n -= 1;
        }
        // A mark before the stretch was still there, or there never was one;
        // and the writer has not come round to it while it was read.
        std::sync::atomic::fence(Ordering::Acquire);
        let now = self.made.load(Ordering::Relaxed);
        let whole = (n == 0 && made < room) || (n > 0 && made - n < room && now - n < room);
        // Two threads may have marked in the other order.
        at.sort_unstable();
        Marks { at, whole }
    }
}

/// The frame line's figures of one second.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Second {
    /// Its end, in ticks of the clock ([`ticks`]), and its length in seconds.
    pub at: i64,
    pub secs: f64,
    pub frames: f64,
    /// How busy the card was, percent, and the milliseconds a frame with
    /// nothing of ours on it; `None` without the card's clock.
    pub busy: Option<f64>,
    pub empty_ms: Option<f64>,
    /// Draws a frame, and draws let go for want of a host pipeline.
    pub draws: f64,
    pub dropped: f64,
    /// The card's own memory in use and its budget, MB; 0: not asked yet.
    pub card_mb: [u64; 2],
}

/// The clock's ticks now (`QueryPerformanceCounter`).
pub fn ticks() -> i64 {
    let mut count = 0;
    // SAFETY: a valid out pointer.
    unsafe { windows_sys::Win32::System::Performance::QueryPerformanceCounter(&mut count) };
    count
}

/// The clock's ticks a second.
pub fn ticks_a_second() -> i64 {
    let mut hz = 0;
    // SAFETY: a valid out pointer.
    unsafe { windows_sys::Win32::System::Performance::QueryPerformanceFrequency(&mut hz) };
    hz.max(1)
}

/// Records from now on, for the rest of the run.
pub fn start() {
    FRAME_MARKS.get_or_init(|| Ring::new(FRAMES));
    PICTURE_MARKS.get_or_init(|| Ring::new(PICTURES));
    PER_SECOND.lock().unwrap_or_else(|e| e.into_inner()).reserve_exact(SECONDS);
    ON.store(true, Ordering::Release);
}

/// Whether a benchmark records.
#[inline]
pub(crate) fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

/// One of the title's frames was handed over.
pub(crate) fn frame() {
    if on()
        && let Some(ring) = FRAME_MARKS.get()
    {
        ring.mark(ticks());
    }
}

/// A swap chain's Present returned well: one picture.
pub(crate) fn picture() {
    if on()
        && let Some(ring) = PICTURE_MARKS.get()
    {
        ring.mark(ticks());
    }
}

/// Streamline showed `shown` pictures for the present just made, which
/// [`picture`] counted as one.
pub(crate) fn pictures_of_one_present(shown: u32) {
    if on()
        && shown > 1
        && let Some(ring) = PICTURE_MARKS.get()
    {
        COUNTED_ONLY.store(true, Ordering::Relaxed);
        let now = ticks();
        (1..shown.min(16)).for_each(|_| ring.mark(now));
    }
}

/// The frame line's figures of the second just over ([`Second::at`] and
/// [`Second::card_mb`] are filled in here).
pub(crate) fn second(mut s: Second) {
    if !on() {
        return;
    }
    s.at = ticks();
    s.card_mb = CARD_MB.each_ref().map(|mb| mb.load(Ordering::Relaxed));
    let mut seconds = PER_SECOND.lock().unwrap_or_else(|e| e.into_inner());
    if seconds.len() >= SECONDS {
        seconds.pop_front();
    }
    seconds.push_back(s);
}

/// The card's own memory as the system counts it: its use and its budget.
pub(crate) fn card_memory(used: u64, budget: u64) {
    if on() {
        CARD_MB[0].store(used >> 20, Ordering::Relaxed);
        CARD_MB[1].store(budget >> 20, Ordering::Relaxed);
    }
}

/// When the title's frames from `start` to `end` were handed over.
pub fn frames_between(start: i64, end: i64) -> Marks {
    FRAME_MARKS.get().map(|r| r.between(start, end)).unwrap_or_default()
}

/// When the pictures from `start` to `end` were presented.
pub fn pictures_between(start: i64, end: i64) -> Marks {
    PICTURE_MARKS.get().map(|r| r.between(start, end)).unwrap_or_default()
}

/// Whether the times between pictures say something: not where Streamline
/// presents them, of which only the number is known.
pub fn pictures_spaced() -> bool {
    !COUNTED_ONLY.load(Ordering::Relaxed)
}

/// The seconds whose middle lies from `start` to `end`.
pub fn seconds_between(start: i64, end: i64) -> Vec<Second> {
    let half = ticks_a_second() as f64 / 2.0;
    let seconds = PER_SECOND.lock().unwrap_or_else(|e| e.into_inner());
    seconds.iter().filter(|s| (start..=end).contains(&(s.at - (s.secs * half) as i64))).copied().collect()
}

/// Host pipelines queued or being made now.
pub fn pipelines_making() -> u64 {
    crate::pipeline::making()
}

/// The upscaler that answers the title, as its last answer named it, and the
/// part of the output's size it renders at.
pub fn upscaler() -> (&'static str, f32) {
    crate::dlss::answering()
}

/// The frame generator that runs and the pictures shown for each of the
/// title's frames; `None` while none is generated.
pub fn generator() -> Option<(&'static str, u32)> {
    if crate::slfg::live() {
        let shown = crate::slfg::shown_per_frame();
        return (shown > 1).then_some(("DLSS (Streamline)", shown));
    }
    crate::dlssfg::running().map(|g| (g.name(), crate::dlssfg::generated_each() + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ring(room: usize, marks: std::ops::Range<i64>) -> Ring {
        let ring = Ring::new(room);
        marks.for_each(|at| ring.mark(at));
        ring
    }

    #[test]
    fn a_stretch_is_read_with_both_its_ends() {
        let ring = ring(16, 1..11);
        assert_eq!(ring.between(3, 6), Marks { at: vec![3, 4, 5, 6], whole: true });
        // From before the first mark: nothing is missing.
        assert_eq!(ring.between(-5, 2), Marks { at: vec![1, 2], whole: true });
        assert_eq!(ring.between(20, 30), Marks { at: vec![], whole: true });
        assert_eq!(Ring::new(4).between(0, 9), Marks { at: vec![], whole: true });
    }

    #[test]
    fn marks_written_over_are_told() {
        let ring = ring(8, 1..21);
        // 13 to 20 are left; a mark before 14 is still there to say that 14 is the first.
        assert_eq!(ring.between(14, 16), Marks { at: vec![14, 15, 16], whole: true });
        let cut = ring.between(5, 15);
        assert!(!cut.whole);
        assert_eq!(cut.at, [13, 14, 15]);
    }

    /// In one test, as the switch and the rings are the process's.
    #[test]
    fn nothing_is_kept_until_a_benchmark_starts() {
        frame();
        picture();
        card_memory(3 << 30, 8 << 30);
        assert_eq!(frames_between(0, i64::MAX), Marks::default());
        assert!(FRAME_MARKS.get().is_none() && PICTURE_MARKS.get().is_none());
        assert_eq!(CARD_MB[0].load(Ordering::Relaxed), 0);

        start();
        let begin = ticks();
        frame();
        picture();
        pictures_of_one_present(1);
        assert!(pictures_spaced());
        pictures_of_one_present(4);
        assert!(!pictures_spaced());
        card_memory(3 << 30, 8 << 30);
        let blank = Second { at: 0, secs: 0.0, frames: 60.0, busy: None, empty_ms: None, draws: 1.0, dropped: 0.0, card_mb: [0; 2] };
        second(blank);
        let end = ticks();
        assert_eq!(frames_between(begin, end).at.len(), 1);
        assert_eq!(pictures_between(begin, end).at.len(), 4);
        let seconds = seconds_between(begin, end);
        assert_eq!(seconds.len(), 1);
        assert_eq!(seconds[0].card_mb, [3072, 8192]);
        (0..SECONDS + 5).for_each(|_| second(blank));
        assert_eq!(PER_SECOND.lock().unwrap().len(), SECONDS);
        ON.store(false, Ordering::Release);
    }
}
