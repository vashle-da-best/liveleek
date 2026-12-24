//! When frame generation's evaluation may start (`LARP_FG_WHEN`, `now` by
//! default).
//!
//! DLSS's evaluation has a compute queue of its own (`Host::run_on_fg_queue`)
//! and starts the moment the title's picture is copied, so it always runs
//! beside whatever the title's next frame begins with. NVIDIA's advice for
//! work on a compute queue is to put it beside work that leaves shader units
//! free (shadows, the G-buffer) and not beside other full compute passes.
//! `raster` waits until the graphics queue reaches the next frame's first
//! drawing into a depth target; `gap` until the graphics queue has nothing
//! left to run.
//!
//! How: the evaluation's queue waits for a fence more ([`Gates`]). The
//! graphics queue signals it ahead of the lists that begin with drawing
//! ([`drawing_begins`]), or the thread here ([`tend`]) does from the
//! processor's side. That thread also signals it once the latest start has
//! come ([`Clock::latest`]), whatever the title does: a title that stops
//! sending, or sends no drawing, holds nothing up. Whatever waits for the
//! evaluation to end (a resize, a setting changed, frame generation going
//! off) opens it first ([`open_on`]).
//!
//! Values cannot go back: the graphics queue signals a frame's value only
//! between that frame's copies and the next frame's, the thread only once
//! that frame's copies have run, and each of four frames in a row has a fence
//! of its own.
//!
//! When the pictures are shown: a start that moves from frame to frame would
//! move the pictures as much. So every set is shown at its copies' time plus
//! the latest start plus what an evaluation takes ([`Clock::plan`]), which is
//! as even as the title's frames were without this; the price is that much
//! delay, and it is said every five seconds with the sets that came later
//! than their time. Several late ones in a short while, and the evaluation
//! starts at once again for a while ([`Clock::holds`]).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Graphics::Direct3D12::{D3D12_FENCE_FLAG_NONE, ID3D12Device, ID3D12Fence};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

use super::held;

/// `LARP_FG_WHEN`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum When {
    Now,
    Raster,
    Gap,
}

/// The latest start unless `LARP_FG_LATEST` says another, in milliseconds
/// after the copies, and the most it may say.
const LATEST_MS: u64 = 4;
const LATEST_MOST_MS: u64 = 12;

fn parse_latest(value: Option<&str>) -> Duration {
    let ms = value.and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| v.is_finite()).unwrap_or(LATEST_MS as f64);
    Duration::from_secs_f64(ms.clamp(0.5, LATEST_MOST_MS as f64) / 1e3)
}

/// `LARP_FG_WHEN` and `LARP_FG_LATEST`, read once.
pub(super) fn asked() -> (When, Duration) {
    static ASKED: OnceLock<(When, Duration)> = OnceLock::new();
    *ASKED.get_or_init(|| {
        let when = match larp_core::switch::word("LARP_FG_WHEN", &["now", "raster", "gap"]) {
            Some("raster") => When::Raster,
            Some("gap") => When::Gap,
            _ => When::Now,
        };
        let latest = parse_latest(std::env::var("LARP_FG_LATEST").ok().as_deref());
        if when != When::Now {
            tracing::info!(
                "frame generation: DLSS's evaluation waits for {} before it starts (LARP_FG_WHEN), at most {:.1} ms after the \
                 title's picture was copied (LARP_FG_LATEST); every picture is shown that much later at most",
                if when == When::Raster { "the next frame's first drawing" } else { "the graphics queue to run dry" },
                latest.as_secs_f64() * 1e3
            );
        }
        (when, latest)
    })
}

/// Whether lists count what they begin with (`HostList::note_work`): only
/// where a start waits for drawing.
#[inline]
pub(crate) fn counts_drawing() -> bool {
    asked().0 == When::Raster
}

/// Who let an evaluation start.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub(super) enum By {
    /// The next frame's drawing began.
    Drawing = 1,
    /// The graphics queue had nothing left.
    Dry,
    /// The latest start had come.
    Latest,
    /// The next frame's copies, or something that waits for the evaluation.
    Other,
}

/// When one set of pictures was let start, and what became of it.
#[derive(Default, Debug)]
pub(super) struct Start {
    /// Its latest start, after the copies.
    latest: Duration,
    copied: OnceLock<Instant>,
    opened: OnceLock<Instant>,
    /// The first picture that can be shown was made.
    made: OnceLock<Instant>,
    by: AtomicU8,
}

impl Start {
    fn note(&self, by: By) {
        let _ = self.by.compare_exchange(0, by as u8, Relaxed, Relaxed);
    }
}

/// The fences the evaluation's queue waits for: one for each of four sets in
/// a row.
pub(super) struct Gates([ID3D12Fence; 4]);

impl Gates {
    /// None where the start is not to wait, or its fences or its thread
    /// cannot be had: then the evaluation starts at once, as without this.
    pub(super) fn wanted(device: &ID3D12Device) -> Option<Gates> {
        if asked().0 == When::Now {
            return None;
        }
        let made = Gates::make(device).filter(|_| thread());
        if made.is_none() {
            tracing::warn!("frame generation: LARP_FG_WHEN has no fences or no thread; the evaluation starts at once");
        }
        made
    }

    pub(super) fn make(device: &ID3D12Device) -> Option<Gates> {
        // SAFETY: plain object creation.
        let fence = || unsafe { device.CreateFence::<ID3D12Fence>(0, D3D12_FENCE_FLAG_NONE) }.ok();
        Some(Gates([fence()?, fence()?, fence()?, fence()?]))
    }

    pub(super) fn of(&self, value: u64) -> &ID3D12Fence {
        &self.0[(value % 4) as usize]
    }
}

/// The set whose start waits and that the graphics queue may still let go.
struct Armed {
    gate: ID3D12Fence,
    value: u64,
    start: Arc<Start>,
}

static ARMED: Mutex<Option<Armed>> = Mutex::new(None);
/// Something is in [`ARMED`] that waits for drawing.
static DRAWING_AWAITED: AtomicBool = AtomicBool::new(false);

/// Whether a submission is to look for the list the drawing begins with.
#[inline]
pub(crate) fn waits_for_drawing() -> bool {
    DRAWING_AWAITED.load(Relaxed)
}

/// Lets the waiting set, if there is one, start where `signal` puts the
/// signal: on the graphics queue, behind that set's copies.
fn open(by: By, signal: impl FnOnce(&ID3D12Fence, u64) -> windows::core::Result<()>) {
    // (Held over the signal: the next set is armed only after it.)
    let mut armed = held(&ARMED);
    let Some(set) = armed.take() else { return };
    DRAWING_AWAITED.store(false, Relaxed);
    set.start.note(by);
    if let Err(e) = signal(&set.gate, set.value) {
        // (The thread lets it start at its latest.)
        tracing::warn!(error = %e, "frame generation: the graphics queue could not say that the evaluation may start");
    }
}

/// The next lists on `queue` (the graphics queue) begin with drawing.
pub(crate) fn drawing_begins(queue: &windows::Win32::Graphics::Direct3D12::ID3D12CommandQueue) {
    if waits_for_drawing() {
        // SAFETY: our queue and a fence of ours.
        open(By::Drawing, |fence, value| unsafe { queue.Signal(fence, value) });
    }
}

/// The waiting set starts now: before the next frame's copies, and wherever
/// the evaluation's end is waited for.
pub(super) fn open_on(signal: impl FnOnce(&ID3D12Fence, u64) -> windows::core::Result<()>) {
    open(By::Other, signal);
}

/// A set's copies are on the graphics queue; its evaluation will wait for the
/// fence `gate`, value `value`.
pub(super) struct Job {
    pub(super) value: u64,
    pub(super) copies: ID3D12Fence,
    pub(super) gate: ID3D12Fence,
    /// Reached once the first picture that can be shown is made.
    pub(super) made: (ID3D12Fence, u64),
    pub(super) when: When,
    pub(super) latest: Duration,
}

static JOBS: Mutex<VecDeque<(Job, Arc<Start>)>> = Mutex::new(VecDeque::new());
static JOB: Condvar = Condvar::new();

/// The thread that watches the starts, made at the first ask.
fn thread() -> bool {
    static MADE: OnceLock<bool> = OnceLock::new();
    *MADE.get_or_init(|| {
        // SAFETY: a plain event of the thread's own, kept for the run.
        let Ok(event) = (unsafe { CreateEventW(None, false, false, None) }) else { return false };
        let event = event.0 as usize;
        std::thread::Builder::new()
            .name("larp-fg-start".into())
            .spawn(move || {
                crate::host::set_thread_priority(2);
                let event = HANDLE(event as *mut _);
                loop {
                    let (job, start) = {
                        let mut jobs = held(&JOBS);
                        loop {
                            if let Some(job) = jobs.pop_front() {
                                break job;
                            }
                            jobs = JOB.wait(jobs).unwrap_or_else(|e| e.into_inner());
                        }
                    };
                    let next_copied = || {
                        let next = held(&JOBS).front().map(|(job, _)| (job.copies.clone(), job.value));
                        // SAFETY: a plain query.
                        next.is_some_and(|(copies, value)| unsafe { copies.GetCompletedValue() } >= value)
                    };
                    let sent = || crate::host::host_if_initialized().and_then(|h| h.graphics_sent());
                    tend(&job, &start, event, sent, next_copied);
                }
            })
            .is_ok()
    })
}

/// Arms the start of `job`'s set and gives it to the thread. Call once the
/// set's copies are on the graphics queue and before anything of the next
/// frame's copies is.
pub(super) fn arm(job: Job) -> Arc<Start> {
    let start = armed(&job);
    held(&JOBS).push_back((job, start.clone()));
    JOB.notify_one();
    start
}

fn armed(job: &Job) -> Arc<Start> {
    let start = Arc::new(Start { latest: job.latest, ..Default::default() });
    *held(&ARMED) = Some(Armed { gate: job.gate.clone(), value: job.value, start: start.clone() });
    DRAWING_AWAITED.store(job.when == When::Raster, Relaxed);
    start
}

/// Whether `fence` reaches `value` by `until` (`None`: whenever it does);
/// `None` where the device is gone.
fn reaches(fence: &ID3D12Fence, value: u64, until: Option<Instant>, event: HANDLE) -> Option<bool> {
    loop {
        // SAFETY: a plain query.
        let done = unsafe { fence.GetCompletedValue() };
        if done == u64::MAX {
            return None;
        }
        if done >= value {
            return Some(true);
        }
        let left = until.map_or(Duration::from_millis(100), |until| until.saturating_duration_since(Instant::now()));
        if left.is_zero() {
            return Some(false);
        }
        // Whole milliseconds are waited for, the rest is turned away.
        let ms = left.as_millis().min(100) as u32;
        if ms == 0 {
            std::thread::yield_now();
            continue;
        }
        // SAFETY: the fence and this thread's event. (A wake left over from an
        // earlier ask only makes the loop look again.)
        unsafe {
            if fence.SetEventOnCompletion(value, event).is_ok() {
                WaitForSingleObject(event, ms);
            } else {
                std::thread::sleep(Duration::from_micros(500));
            }
        }
    }
}

/// Whether `fence` reaches `value` within about two milliseconds: the fence
/// wakes this thread, nothing is turned away (it is of high priority, and the
/// title's threads need the processor). `None` as in [`reaches`].
fn wakes(fence: &ID3D12Fence, value: u64, event: HANDLE) -> Option<bool> {
    // SAFETY: plain queries; the fence and this thread's event.
    let done = unsafe {
        if fence.GetCompletedValue() < value {
            if fence.SetEventOnCompletion(value, event).is_ok() {
                WaitForSingleObject(event, 2);
            } else {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        fence.GetCompletedValue()
    };
    (done != u64::MAX).then_some(done >= value)
}

/// Sees one set through: its copies done, its start by the latest, and when
/// its first picture was made. `sent`: the fence behind the graphics queue's
/// work and its last value; `next_copied`: the next set's copies are done, so
/// it needs the thread.
fn tend(
    job: &Job,
    start: &Start,
    event: HANDLE,
    sent: impl Fn() -> Option<(ID3D12Fence, u64)>,
    next_copied: impl Fn() -> bool,
) {
    let Some(_) = reaches(&job.copies, job.value, None, event) else { return };
    let copied = Instant::now();
    let _ = start.copied.set(copied);
    let latest = copied + job.latest;
    let opened = match job.when {
        When::Gap => loop {
            match reaches(&job.gate, job.value, Some(Instant::now()), event) {
                Some(true) => break true,
                Some(false) => {}
                None => return,
            }
            let now = Instant::now();
            if now >= latest {
                break false;
            }
            let Some((fence, value)) = sent() else { break false };
            // (More may be sent meanwhile, and something else may let the set
            // start: looked at again every millisecond.)
            let until = latest.min(now + Duration::from_micros(1200));
            match reaches(&fence, value, Some(until), event) {
                Some(true) if sent().is_none_or(|(_, last)| last == value) => {
                    start.note(By::Dry);
                    break false;
                }
                Some(_) => {}
                None => return,
            }
        },
        When::Raster | When::Now => match reaches(&job.gate, job.value, Some(latest), event) {
            Some(opened) => opened,
            None => return,
        },
    };
    if !opened {
        let mut armed = held(&ARMED);
        if armed.as_ref().is_some_and(|set| set.value == job.value && set.gate == job.gate) {
            *armed = None;
            DRAWING_AWAITED.store(false, Relaxed);
        }
        // SAFETY: our fence; its set's copies have run.
        let let_go = unsafe {
            if job.gate.GetCompletedValue() < job.value { job.gate.Signal(job.value) } else { Ok(()) }
        };
        drop(armed);
        // (A queue's signal may be waiting behind the work ahead of it: then
        // it was noted there, but the start is this one.)
        if start.by.load(Relaxed) != By::Dry as u8 {
            start.by.store(By::Latest as u8, Relaxed);
        }
        if let Err(e) = let_go {
            tracing::error!(error = %e, "frame generation: a waiting evaluation could not be let start");
        }
    }
    let _ = start.opened.set(Instant::now());
    while !next_copied() {
        match wakes(&job.made.0, job.made.1, event) {
            Some(true) => {
                let _ = start.made.set(Instant::now());
                return;
            }
            Some(false) => {}
            None => return,
        }
    }
}

/// Whether a way of making the pictures that may bring them late is still
/// used: several late ones in a short while, and today's way takes over for a
/// while.
#[derive(Default)]
pub(super) struct Trust {
    /// Rises with each late one, sinks with each in time.
    late: u32,
    /// Sets left that are made today's way.
    rest: u32,
}

impl Trust {
    /// Whether the next set is made today's way. Asked once for each set.
    pub(super) fn rests(&mut self) -> bool {
        let rests = self.rest != 0;
        self.rest = self.rest.saturating_sub(1);
        rests
    }

    /// One was seen, `late` or in time. True: too many were.
    pub(super) fn seen(&mut self, late: bool) -> bool {
        self.late = if late { self.late + LATE_WEIGHS } else { self.late.saturating_sub(1) };
        let too_many = self.late > LATE_MOST;
        if too_many {
            (self.late, self.rest) = (0, REST);
        }
        too_many
    }
}

/// When sets may start at the latest and are shown.
pub(super) struct Clock {
    /// `LARP_FG_LATEST`.
    most: Duration,
    /// The latest start now: shorter where the starts come sooner, moved so
    /// slowly that nobody sees the pictures' time shift.
    hold: Duration,
    /// How long an evaluation takes from its start to its first picture that
    /// can be shown: near the longest lately.
    takes: Option<Duration>,
    recent: VecDeque<Duration>,
    trust: Trust,
    /// Since the last line.
    said: Said,
}

#[derive(Default)]
struct Said {
    sets: u32,
    at_once: u32,
    by: [u32; 5],
    started: Duration,
    took: Duration,
    left: Duration,
    least_left: Option<Duration>,
    delay: Duration,
    late: u32,
    latest: Duration,
    unwatched: u32,
    rests: u32,
}

/// Moves of [`Clock::hold`] a set.
const RISE: Duration = Duration::from_micros(100);
const SINK: Duration = Duration::from_micros(20);
/// Later than its time by less than this is in time.
const IN_TIME: Duration = Duration::from_micros(300);
/// How much a late set weighs against sets in time, how much of it makes the
/// evaluation start at once again, and for how many sets.
const LATE_WEIGHS: u32 = 10;
const LATE_MOST: u32 = 60;
const REST: u32 = 600;

impl Clock {
    pub(super) fn new(most: Duration) -> Clock {
        Clock {
            most,
            hold: most,
            takes: None,
            recent: VecDeque::new(),
            trust: Trust::default(),
            said: Said::default(),
        }
    }

    /// Whether the next set's start waits at all. Asked once for each set.
    pub(super) fn holds(&mut self) -> bool {
        let rests = self.trust.rests();
        self.said.at_once += u32::from(rests);
        !rests
    }

    /// The latest start of the next set after its copies, with the title's
    /// frames `interval` apart: no more than a quarter of that, the time
    /// between two pictures at 4x.
    pub(super) fn latest(&self, interval: Duration) -> Duration {
        self.hold.min(interval / 4)
    }

    /// `start`'s set has a picture to show, seen `now`: when that picture is
    /// shown. Told once for each set, in order.
    pub(super) fn plan(&mut self, start: &Start, now: Instant) -> Instant {
        let (Some(&copied), Some(&opened)) = (start.copied.get(), start.opened.get()) else {
            // (The thread did not get to it: shown as it is made.)
            self.said.unwatched += 1;
            return now;
        };
        let made = start.made.get().copied().unwrap_or(now).max(opened);
        let (started, took) = (opened.saturating_duration_since(copied), made - opened);
        let takes = self.takes.unwrap_or(took);
        let at = copied + start.latest + takes;
        self.takes = Some(if took > takes { takes + (took - takes) / 2 } else { takes - (takes - took) / 32 });
        let by = start.by.load(Relaxed);
        // The latest start follows the starts.
        if by == By::Latest as u8 {
            self.hold = (self.hold + RISE).min(self.most);
        } else {
            self.recent.push_back(started);
            if self.recent.len() > 120 {
                self.recent.pop_front();
            }
            let longest = self.recent.iter().max().copied().unwrap_or_default() + Duration::from_micros(300);
            if self.recent.len() >= 30 && longest < self.hold {
                self.hold = self.hold.saturating_sub(SINK).max(longest);
            }
        }
        let s = &mut self.said;
        s.sets += 1;
        s.by[usize::from(by).min(4)] += 1;
        s.started += started;
        s.took += took;
        let left = at.saturating_duration_since(made);
        s.left += left;
        s.least_left = Some(s.least_left.map_or(left, |least| least.min(left)));
        let behind = made.saturating_duration_since(at);
        // (Later than with a start at once and an evaluation as long.)
        s.delay += at.max(made).saturating_duration_since(made - started);
        let late = behind > IN_TIME;
        if late {
            s.late += 1;
            s.latest = s.latest.max(behind);
        }
        s.rests += u32::from(self.trust.seen(late));
        at.max(now)
    }

    /// What the starts did since the last line.
    pub(super) fn line(&mut self) -> Option<String> {
        let s = std::mem::take(&mut self.said);
        if s.sets + s.at_once + s.unwatched == 0 {
            return None;
        }
        let ms = |d: Duration| d.as_secs_f64() * 1e3;
        let each = |d: Duration| ms(d) / f64::from(s.sets.max(1));
        Some(format!(
            "frame generation's start (LARP_FG_WHEN): {} sets waited, let go by the next frame's drawing {}, by an empty graphics \
             queue {}, at the latest start {}, otherwise {}; started {:.2} ms after the copies on average (the latest start now \
             {:.2}), first picture {:.2} ms later, {:.2} ms before its time to be shown (least {:.2}); shown {:.2} ms later than \
             with a start at once; {} sets late, by up to {:.2} ms; {} sets started at once{}{}",
            s.sets,
            s.by[By::Drawing as usize],
            s.by[By::Dry as usize],
            s.by[By::Latest as usize],
            s.by[0] + s.by[By::Other as usize],
            each(s.started),
            ms(self.hold),
            each(s.took),
            each(s.left),
            ms(s.least_left.unwrap_or_default()),
            each(s.delay),
            s.late,
            ms(s.latest),
            s.at_once,
            if s.rests != 0 { " as too many were late" } else { "" },
            if s.unwatched != 0 { format!("; {} not watched", s.unwatched) } else { String::new() },
        ))
    }
}

#[cfg(test)]
#[path = "when_tests.rs"]
mod tests;
