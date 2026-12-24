//! What limits a frame on the processor's side, said with the frame line
//! (`LARP_CPU_LINE`, default on; every five seconds, `host::Meter`): the
//! card's empty time split by what we did meanwhile, the largest stages of
//! the submissions (`crate::submitzones`), the waits for the card that the
//! frame line leaves out, the heap passes and the process's processor time.
//! The processor time by thread class follows from the runtime, which knows
//! the threads (`larp-hle`'s record side, [`on_cpu_report`]).
//!
//! How to read the lines:
//! - "card empty" is the card's clock (`host::CARD_CLOCK_US`): nothing on the
//!   graphics and compute queues. Frame generation's own queue
//!   (`Host::run_on_fg_queue`) has no clock, so the card may be generating
//!   a picture meanwhile.
//! - "before the title submitted" is the time in which no submission was
//!   being worked on. It holds the title's own work and also ours inside the
//!   title's recording calls: the thread figures tell more, not this one.
//! - A stage's time is wall time of every thread that was in it, its waits
//!   included. Not said: the lander's and the mip stream's (threads off the
//!   frame) and the frame-rate wait (a sleep).
//! - Frame generation's wait and the title's fence sleeps in most frames mean
//!   that the card is the limit, if it is hardly ever empty: the title also
//!   sleeps on a fence whose work is not submitted yet.
//! - Several threads prepare submissions (`queue::release_held`: the lander,
//!   a fence's signal, a value's watcher, the present), so the thread that
//!   prepared most is named with its own part, not the last one.
//! - Processor times come from the system's `GetThreadTimes` and
//!   `GetProcessTimes`, which move in steps of about 16 ms: over five
//!   seconds that is about 0.2 ms a frame, and nothing for one frame.
//!
//! - What follows the stages: the parts of the heap pass, the card's queues,
//!   the slots made and the waits in the title's calls ([`parts`]); the
//!   title's own frames and what the longest one held (`crate::hitch`); and
//!   what the runtime counts in the title's code ([`on_line`]).
//!
//! Everything here takes differences of counters that never go back to 0,
//! or sums the meter's seconds; nothing is done per draw.

use std::ffi::OsStr;
use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::submitzones::{PLACES, Place};

pub mod parts;

/// The words `LARP_CPU_LINE` takes.
const WORDS: [&str; 8] = ["0", "off", "false", "no", "1", "on", "true", "yes"];

/// `LARP_CPU_LINE`'s value: on unless an off word; a value that is no word
/// warns and is on.
fn parse_on(value: Option<&OsStr>) -> bool {
    !matches!(larp_core::switch::word_in("LARP_CPU_LINE", value, &WORDS), Some("0" | "off" | "false" | "no"))
}

/// Whether the processor lines are said (`LARP_CPU_LINE`).
pub fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = parse_on(std::env::var_os("LARP_CPU_LINE").as_deref());
        tracing::info!(on, "processor lines with the frame line (LARP_CPU_LINE)");
        on
    })
}

/// A kind of wait since the start: how many, and their microseconds.
struct Waits([AtomicU64; 2]);

impl Waits {
    const fn new() -> Self {
        Waits([const { AtomicU64::new(0) }; 2])
    }

    fn add(&self, waited: Duration) {
        self.0[0].fetch_add(1, Ordering::Relaxed);
        self.0[1].fetch_add(waited.as_micros() as u64, Ordering::Relaxed);
    }

    fn now(&self) -> [u64; 2] {
        self.0.each_ref().map(|n| n.load(Ordering::Relaxed))
    }
}

/// Frame generation's waits for its older frame on the present path.
static FG_WAITS: Waits = Waits::new();
/// The title's sleeps on its own fence.
static TITLE_FENCE: Waits = Waits::new();
/// Whether something counts [`TITLE_FENCE`]: without it 0 says nothing.
static TITLE_FENCE_COUNTED: AtomicBool = AtomicBool::new(false);
/// Who prepared submissions, and how long.
static PREPARED: Prepared = Prepared::new();

/// How many preparing threads are told apart.
const PREPARERS: usize = 16;

/// Per thread (its id; 0: a free place), the microseconds it has prepared
/// submissions since the start. A thread past the last place is not counted:
/// the share said is then smaller, never another thread's.
struct Prepared([(AtomicU32, AtomicU64); PREPARERS]);

impl Prepared {
    const fn new() -> Self {
        Prepared([const { (AtomicU32::new(0), AtomicU64::new(0)) }; PREPARERS])
    }

    fn add(&self, thread: u32, us: u64) {
        for (id, sum) in &self.0 {
            let is = match id.load(Ordering::Relaxed) {
                0 => id.compare_exchange(0, thread, Ordering::Relaxed, Ordering::Relaxed).unwrap_or_else(|now| now),
                now => now,
            };
            if is == thread || is == 0 {
                sum.fetch_add(us, Ordering::Relaxed);
                return;
            }
        }
    }

    fn now(&self) -> [(u32, u64); PREPARERS] {
        self.0.each_ref().map(|(id, us)| (id.load(Ordering::Relaxed), us.load(Ordering::Relaxed)))
    }
}

/// The thread that prepared most between two readings, and its microseconds;
/// `None` when none did.
fn prepared_most(now: &[(u32, u64); PREPARERS], last: &[(u32, u64); PREPARERS]) -> Option<(u32, u64)> {
    now.iter()
        .zip(last)
        .map(|(now, last)| (now.0, now.1.saturating_sub(last.1)))
        .filter(|&(_, us)| us > 0)
        .max_by_key(|&(_, us)| us)
}

/// The present path waited `waited` for frame generation's older frame.
pub(crate) fn fg_waited(waited: Duration) {
    FG_WAITS.add(waited);
}

/// The title's fence wait is ours: its sleeps are counted from here on.
pub fn title_fence_counted() {
    TITLE_FENCE_COUNTED.store(true, Ordering::Relaxed);
}

/// The title slept `slept` until its fence was reached.
pub fn title_fence_slept(slept: Duration) {
    TITLE_FENCE.add(slept);
}

/// The calling thread prepared a submission in `us` microseconds, as the
/// frame line's "preparing" counts them.
pub(crate) fn prepared(us: u64) {
    if on() {
        // SAFETY: a plain query of the calling thread.
        PREPARED.add(unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }, us);
    }
}

/// The process's processor time so far, its ended threads' included, in
/// 100 ns; `None` when the system does not answer.
pub fn process_cpu() -> Option<u64> {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let mut times = [FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 }; 4];
    let [made, ended, kernel, user] = &mut times;
    // SAFETY: the process's own pseudo-handle and outputs of the right kind.
    let read = unsafe { GetProcessTimes(GetCurrentProcess(), made, ended, kernel, user) } != 0;
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
    read.then(|| ticks(times[2]) + ticks(times[3]))
}

/// What the runtime is told with each frame line, for its line of the
/// processor time by thread class.
#[derive(Clone, Copy, Debug)]
pub struct CpuReport {
    /// The frame line's ms a frame.
    pub frame_ms: f64,
    /// The frame line's ms preparing a frame (wall time).
    pub preparing_ms: f64,
    /// The thread that prepared most of it; 0: none did.
    pub preparing_thread: u32,
    /// Of [`CpuReport::preparing_ms`], that thread's.
    pub preparing_thread_ms: f64,
}

static ON_CPU_REPORT: OnceLock<fn(CpuReport)> = OnceLock::new();

/// Sets what the runtime does with each report. Called on the presenting
/// thread: it only hands the figures on.
pub fn on_cpu_report(report: fn(CpuReport)) {
    let _ = ON_CPU_REPORT.set(report);
}

static ON_LINES: Mutex<Vec<fn(f64) -> Option<String>>> = Mutex::new(Vec::new());

/// Adds a line of the runtime's to each report: `line` gets the frames since
/// the last one and is called on the presenting thread, every five seconds.
/// Never called with the lines off ([`on`]).
pub fn on_line(line: fn(f64) -> Option<String>) {
    ON_LINES.lock().unwrap_or_else(|e| e.into_inner()).push(line);
}

/// The counters as they were at the last report.
#[derive(Clone, Copy)]
struct Counts {
    stages: [u64; PLACES],
    fg: [u64; 2],
    fence: [u64; 2],
    prepared: [(u32, u64); PREPARERS],
    process: Option<u64>,
    parts: parts::Now,
    at: Instant,
}

impl Counts {
    fn now() -> Self {
        Counts {
            stages: crate::submitzones::times_us(),
            fg: FG_WAITS.now(),
            fence: TITLE_FENCE.now(),
            prepared: PREPARED.now(),
            process: process_cpu(),
            parts: parts::Now::read(),
            at: Instant::now(),
        }
    }
}

/// What the meter gathers between two reports.
pub(crate) struct Window {
    /// `None`: the lines are off.
    last: Option<Counts>,
    frames: f64,
    secs: f64,
    /// Over the seconds the card's clock counted: frames, ms empty, and of
    /// those ms while we were working.
    card: [f64; 3],
    queues: parts::Queues,
    heap_ms: f64,
}

impl Window {
    /// The first window: from here to the first report.
    pub(crate) fn new() -> Self {
        Window::from(on().then(Counts::now))
    }

    fn from(last: Option<Counts>) -> Self {
        Window { last, frames: 0.0, secs: 0.0, card: [0.0; 3], queues: parts::Queues::default(), heap_ms: 0.0 }
    }

    /// A second of `frames` frames, `secs` long: a frame's empty card time
    /// and the part of it while we were working (if the clock counted), and
    /// its heap passes' ms.
    pub(crate) fn second(&mut self, secs: f64, frames: f64, card: Option<(f64, f64)>, heap_ms: f64) {
        self.secs += secs;
        self.frames += frames;
        self.heap_ms += heap_ms * frames;
        if let Some((empty, working)) = card {
            for (sum, add) in self.card.iter_mut().zip([1.0, empty, working]) {
                *sum += add * frames;
            }
        }
    }

    /// The same second's card queues, ms a frame: both running, graphics and
    /// compute standing at a wait for the other.
    pub(crate) fn queues(&mut self, frames: f64, ms: [f64; 3]) {
        self.queues.frames += frames;
        for (sum, ms) in self.queues.sums.iter_mut().zip(ms) {
            *sum += ms * frames;
        }
    }

    /// The lines since the last report; `preparing_ms` is the frame line's.
    pub(crate) fn report(&mut self, preparing_ms: f64) {
        let Some(last) = self.last else { return };
        let now = Counts::now();
        let frames = self.frames.max(1.0);
        let [counted, empty, working] = self.card;
        let figures = Figures {
            card: (counted > 0.0).then(|| (empty / counted, working / counted)),
            heap_ms: self.heap_ms / frames,
            fg: since(now.fg, last.fg),
            fence: TITLE_FENCE_COUNTED.load(Ordering::Relaxed).then(|| since(now.fence, last.fence)),
            process: now.process.zip(last.process).map(|(now_cpu, before)| {
                let ms = now_cpu.saturating_sub(before) as f64 / 1e4;
                let wall = now.at.saturating_duration_since(last.at).as_secs_f64() * 1e3;
                (ms / frames, if wall > 0.0 { ms / wall } else { 0.0 })
            }),
        };
        let frame_ms = self.secs * 1e3 / frames;
        let line = figures.line(processors());
        tracing::info!("{line}");
        if let Some(line) = stages_line(&last.stages, &now.stages, frames) {
            tracing::info!("{line}");
        }
        let runtimes = ON_LINES.lock().unwrap_or_else(|e| e.into_inner()).clone();
        for line in parts::lines(&last.parts, &now.parts, &self.queues, frames)
            .into_iter()
            .chain(crate::hitch::frames_line())
            .chain(runtimes.iter().filter_map(|line| line(frames)))
        {
            tracing::info!("{line}");
        }
        *self = Window::from(Some(now));
        if let Some(report) = ON_CPU_REPORT.get() {
            let (preparing_thread, us) = prepared_most(&now.prepared, &last.prepared).unwrap_or((0, 0));
            report(CpuReport {
                frame_ms,
                preparing_ms,
                preparing_thread,
                // (The frame line's sum was taken a moment earlier.)
                preparing_thread_ms: (us as f64 / 1e3 / frames).min(preparing_ms),
            });
        }
    }
}

/// How many processors the process may run on.
fn processors() -> usize {
    static N: OnceLock<usize> = OnceLock::new();
    *N.get_or_init(|| std::thread::available_parallelism().map_or(0, |n| n.get()))
}

/// Waits between two readings: how many, and their ms.
fn since(now: [u64; 2], last: [u64; 2]) -> (u64, f64) {
    (now[0].saturating_sub(last[0]), now[1].saturating_sub(last[1]) as f64 / 1e3)
}

/// The first line's figures.
struct Figures {
    /// A frame's ms with the card empty, and of those while we were working.
    card: Option<(f64, f64)>,
    heap_ms: f64,
    fg: (u64, f64),
    /// `None`: nothing counts them.
    fence: Option<(u64, f64)>,
    /// ms a frame, and processors kept busy.
    process: Option<(f64, f64)>,
}

impl Figures {
    fn line(&self, processors: usize) -> String {
        let card = match self.card {
            Some((empty, working)) => {
                // The two parts add up to the sum as printed.
                let tenths = |ms: f64| (ms * 10.0).round().max(0.0);
                let empty = tenths(empty);
                let working = tenths(working).min(empty);
                format!(
                    "card empty, frame generation's own queue not counted, {:.1} ms/frame ({:.1} while we were working, \
                     {:.1} before the title submitted)",
                    empty / 10.0,
                    working / 10.0,
                    (empty - working) / 10.0
                )
            }
            None => "card empty unknown (no card clock)".to_owned(),
        };
        let fence = match self.fence {
            Some((n, ms)) => format!("title's fence {n}, {ms:.0} ms"),
            None => "title's fence not counted".to_owned(),
        };
        let process = match self.process {
            Some((ms, busy)) => format!("process {ms:.1} ms/frame, {busy:.1} of {processors} processors"),
            None => "process unknown".to_owned(),
        };
        format!(
            "  cpu: {card}; heap passes {:.1} ms/frame; waits for the card since the last line: frame generation {}, \
             {:.0} ms, {fence}; {process}",
            self.heap_ms, self.fg.0, self.fg.1
        )
    }
}

/// How many stages the line names.
const STAGES: usize = 6;

/// Whether place `i` is a part of the frame's path that the line may name.
fn on_the_path(i: usize) -> bool {
    ![Place::Land, Place::StreamPlan, Place::StreamRecord, Place::StreamLock, Place::StreamSend, Place::FrameWait]
        .iter()
        .any(|&p| p as usize == i)
}

/// The largest stages between two readings of the places' times, ms a
/// frame by the clock (waits, for the card too, are in them); `None` when none was timed (`LARP_PREP_ZONES=0`).
fn stages_line(last: &[u64; PLACES], now: &[u64; PLACES], frames: f64) -> Option<String> {
    let mut took: Vec<(usize, u64)> = (0..PLACES)
        .filter(|&i| on_the_path(i))
        .map(|i| (i, now[i].saturating_sub(last[i])))
        .filter(|&(_, us)| us > 0)
        .collect();
    if took.is_empty() {
        return None;
    }
    let ms = |us: u64| us as f64 / 1e3 / frames;
    let all = ms(took.iter().map(|&(_, us)| us).sum());
    took.sort_by_key(|&(_, us)| std::cmp::Reverse(us));
    let largest: Vec<String> =
        took.iter().take(STAGES).map(|&(i, us)| format!("{} {:.1}", crate::submitzones::name(i), ms(us))).collect();
    Some(format!("  cpu stages, ms/frame by the clock, waits included: {}; all stages {all:.1}", largest.join("; ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_is_on_unless_an_off_word() {
        for off in ["0", "off", " OFF ", "false", "no"] {
            assert!(!parse_on(Some(OsStr::new(off))), "{off}");
        }
        assert!(parse_on(None));
        for on in ["", "1", "on", "yes", "what"] {
            assert!(parse_on(Some(OsStr::new(on))), "{on}");
        }
    }

    #[test]
    fn the_line_says_the_two_parts_of_the_empty_time_so_that_they_add_up() {
        let mut f = Figures {
            // 10.46 and 7.86 are said as 10.5 and 7.9, so the rest as 2.6.
            card: Some((10.46, 7.86)),
            heap_ms: 0.42,
            fg: (3, 41.2),
            fence: Some((12, 180.4)),
            process: Some((420.13, 8.21)),
        };
        assert_eq!(
            f.line(16),
            "  cpu: card empty, frame generation's own queue not counted, 10.5 ms/frame (7.9 while we were working, 2.6 \
             before the title submitted); heap passes 0.4 ms/frame; waits for the card since the last line: frame generation 3, 41 ms, title's fence 12, 180 ms; \
             process 420.1 ms/frame, 8.2 of 16 processors"
        );
        // The two clocks can differ by a hair: no part is below 0.
        f.card = Some((1.0, 1.2));
        assert!(f.line(16).contains("not counted, 1.0 ms/frame (1.0 while we were working, 0.0 before"));
        (f.card, f.fence, f.process) = (None, None, None);
        assert_eq!(
            f.line(16),
            "  cpu: card empty unknown (no card clock); heap passes 0.4 ms/frame; waits for the card since the last line: \
             frame generation 3, 41 ms, title's fence not counted; process unknown"
        );
    }

    #[test]
    fn the_stages_are_differences_a_frame_the_largest_first() {
        // What was counted before the last line stays out.
        let last = [1_000_000u64; PLACES];
        let mut now = last;
        assert_eq!(stages_line(&last, &now, 100.0), None);
        for (place, us) in [
            (Place::TexSlots, 150_000),
            (Place::Snapshots, 80_000),
            (Place::Execute, 70_000),
            (Place::SmallSend, 60_000),
            (Place::PiecesSend, 50_000),
            (Place::Present, 40_000),
            (Place::Plan, 30_000),
            // Off the frame, or asleep: not named and not in the sum.
            (Place::Land, 900_000),
            (Place::StreamRecord, 900_000),
            (Place::FrameWait, 900_000),
        ] {
            now[place as usize] += us;
        }
        assert_eq!(
            stages_line(&last, &now, 100.0).as_deref(),
            Some(
                "  cpu stages, ms/frame by the clock, waits included: texture send: slots 1.5; snapshots 0.8; execute and \
                 signal 0.7; small send 0.6; pieces send 0.5; the title's present 0.4; all stages 4.8"
            )
        );
        // A counter that went back is no time, and no huge one.
        assert_eq!(stages_line(&now, &last, 100.0), None);
    }

    #[test]
    fn the_thread_that_prepared_most_is_named_not_the_last() {
        let prepared = Prepared::new();
        prepared.add(7, 90_000);
        let last = prepared.now();
        assert_eq!(prepared_most(&last, &last), None);
        prepared.add(8, 28_000);
        prepared.add(7, 1_000);
        prepared.add(8, 1_000);
        // The last, a helper's: neither it nor what 7 did before counts.
        prepared.add(9, 500);
        assert_eq!(prepared_most(&prepared.now(), &last), Some((8, 29_000)));
        // More threads than places: the ones past them take nobody's place.
        for id in 100..200 {
            prepared.add(id, 1_000_000);
        }
        let full = prepared.now();
        assert_eq!(&full[..3], [(7, 91_000), (8, 29_000), (9, 500)]);
        assert!(full.iter().all(|p| p.1 <= 1_000_000));
    }

    #[test]
    fn waits_are_counted_between_two_readings() {
        let waits = Waits::new();
        waits.add(Duration::from_millis(5));
        let last = waits.now();
        assert_eq!(since(last, last), (0, 0.0));
        waits.add(Duration::from_millis(20));
        waits.add(Duration::from_micros(1_500));
        assert_eq!(since(waits.now(), last), (2, 21.5));
    }

    #[test]
    fn the_seconds_of_a_window_are_weighted_by_their_frames() {
        let mut w = Window::from(None);
        w.second(1.0, 10.0, None, 1.0);
        w.second(1.0, 30.0, Some((8.0, 2.0)), 3.0);
        // The second without the card's clock is not a card that never idled.
        assert_eq!(w.card, [30.0, 240.0, 60.0]);
        assert_eq!((w.frames, w.secs, w.heap_ms), (40.0, 2.0, 100.0));
        // Off: nothing is said, nothing breaks.
        w.report(1.0);
    }

    #[test]
    fn the_processs_time_grows_with_its_work() {
        let before = process_cpu().expect("the process's times");
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(200) {
            std::hint::spin_loop();
        }
        assert!(process_cpu().expect("the process's times") > before);
    }

    /// The best of many, so that a busy PC does not fail it; printed with
    /// `--nocapture`.
    #[test]
    fn a_report_and_a_stage_change_cost_little() {
        let _s = crate::submitzones::submission();
        let mut w = Window::from(Some(Counts::now()));
        let mut took: Vec<Duration> = (0..200)
            .map(|_| {
                crate::submitzones::to(Place::Steps);
                std::thread::sleep(Duration::from_micros(100));
                crate::submitzones::to(Place::Snapshots);
                w.second(5.0, 98.0, Some((10.0, 8.0)), 0.4);
                let start = Instant::now();
                w.report(5.8);
                start.elapsed()
            })
            .collect();
        took.sort_unstable();
        let stage = (0..50)
            .map(|_| {
                let start = Instant::now();
                for _ in 0..1000 {
                    crate::submitzones::to(Place::Steps);
                }
                start.elapsed() / 1000
            })
            .min()
            .unwrap();
        println!("a report on the presenting thread: best {:?}, median {:?}; a stage change {stage:?}", took[0], took[100]);
        assert!(took[0] < Duration::from_millis(2), "a report took {:?}", took[0]);
        assert!(stage < Duration::from_micros(5), "a stage change took {stage:?}");
    }
}
