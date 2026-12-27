//! Hitches: a title frame much longer than the ones before it, said with
//! what happened over it (1.3.12, `LARP_HITCH_LOG`; default off since
//! 1.3.24, `1` on: a diagnostic for attributing 1% lows, not for play).
//!
//! The frame-rate line and the presents' percentiles are over seconds, so
//! they show that the 1% lows are bad but not what made a given frame long.
//! At each title frame's begin (`crate::frame`) this takes a snapshot of
//! counters the layer keeps anyway: the submissions' CPU and GPU-wait time,
//! host buffers and pipelines made, streamed textures placed, the mip store's
//! answers, and the card's use and budget. A frame longer than
//! [`FLOOR_MS`] and [`TIMES`] the running usual is a hitch: one line with the
//! differences over it, so the log says for each spike whether the card was
//! over its budget (and whether the system's budget had just dropped), the
//! CPU was preparing, the GPU was waited for, or the layer was making things.
//!
//! The counters behind the frame-rate line are emptied once a second; a
//! difference across that is the new value alone (an undercount there, never
//! an overcount). The first hitch is said at once; of those in the
//! [`SPACING`] after a line the worst is kept and said when it is over, the
//! others counted. A frame of [`ALWAYS_MS`] or more is said at once whatever
//! the spacing, up to [`ALWAYS_AT_MOST`] in [`ALWAYS_OVER`]; past that it is
//! kept like the others. (Before 1.3.58 what came within the spacing was
//! counted only: a run's freezes of 168 and 199 ms were in no line while
//! frames of 62 to 73 ms were.)
//!
//! Apart from that log, with the processor lines (`crate::cpuline`, on by
//! default): every five seconds how many of the title's frames took over
//! [`SMOOTH_MS`] and [`FELT_MS`], and the longest with what it held
//! ([`frames_line`]).

use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The shortest frame counted a hitch, whatever the usual. 1.3.13: 45 ms
/// (100 in 1.3.12), as the player asked: the 1.3.12 run's worst 1% windows
/// in play had frames of 74-98 ms that no line named, and shorter ones were
/// felt. With a usual of 37-42 ms in play roughly one frame in ten passes
/// this in heavy scenes (the 95th percentile was ~49 ms): the spacing keeps
/// the lines to one per [`SPACING`], a sample, and those not said are
/// counted.
const FLOOR_MS: f64 = 45.0;
/// How many times the usual frame a hitch takes at least. 1.3.13: 1.2 (2.5
/// in 1.3.12, which over a usual of 37 ms asked for 92 ms).
const TIMES: f64 = 1.2;
/// The least time between two lines.
const SPACING: Duration = Duration::from_secs(2);
/// A frame this long is said at once, whatever the spacing.
const ALWAYS_MS: f64 = 95.0;
/// So many of them at most in [`ALWAYS_OVER`]: a load can be one after another.
const ALWAYS_AT_MOST: usize = 8;
const ALWAYS_OVER: Duration = Duration::from_secs(10);

#[derive(Clone, Copy)]
struct Snap {
    submission_us: [u64; 2],
    /// `crate::submitzones`: each place's own time, and the preparing's waits.
    zones_us: [u64; crate::submitzones::PLACES],
    settled_us: u64,
    /// Registry textures made by drains (1.3.16).
    drain_made: u64,
    /// Mip copies left for a later submission by the cap (1.3.18).
    carried: u64,
    /// Textures placed past the budget's target, and in a heap of their own
    /// (`crate::texheap::texture`; 1.3.16: new heaps on the submit thread
    /// are what Epic found behind Unreal's streaming stalls near the budget).
    heaps: [u64; 2],
    made: [u64; 6],
    pipelines: [u64; 2],
    placed: u64,
    /// 1.3.23: host lists made so far (`crate::host::LISTS`).
    lists_made: u64,
    mips: [u64; 3],
    dropped: [u64; 2],
    used: u64,
    budget: u64,
    system: u64,
}

fn snap() -> Snap {
    let p = crate::pipeline::kept_counts();
    let f = crate::cardmem::figures();
    use crate::cardmem::{KEPT_DROPPED, KEPT_DROPPED_BYTES, KEPT_FOUND, MADE_AGAIN, NOT_FOUND, PLACED, count_now};
    Snap {
        submission_us: crate::host::submission_us(),
        zones_us: crate::submitzones::times_us(),
        settled_us: crate::submitzones::settled_us(),
        drain_made: crate::texevents::made_by_drains(),
        carried: crate::mips::carried(),
        heaps: [count_now(crate::cardmem::PAST_TARGET), count_now(crate::cardmem::OWN_HEAP)],
        made: std::array::from_fn(|i| crate::host::MADE[i].load(std::sync::atomic::Ordering::Relaxed)),
        pipelines: [p[3], p[4]],
        placed: count_now(PLACED),
        lists_made: crate::host::LISTS[0].load(std::sync::atomic::Ordering::Relaxed),
        mips: [count_now(KEPT_FOUND), count_now(NOT_FOUND), count_now(MADE_AGAIN)],
        dropped: [count_now(KEPT_DROPPED), count_now(KEPT_DROPPED_BYTES)],
        used: f.map_or(0, |f| f.used),
        budget: f.map_or(0, |f| f.budget),
        system: f.map_or(0, |f| f.system),
    }
}

/// `new - old` for a counter that may have been emptied between (then `new`).
fn d(new: u64, old: u64) -> u64 {
    if new >= old { new - old } else { new }
}

struct State {
    last: Instant,
    usual_ms: f64,
    /// Each place's usual ms in a frame, as `usual_ms` (1.3.15).
    usual_zones: [f64; crate::submitzones::PLACES],
    frames: u64,
    prev: Snap,
    lines: Lines<Hitch>,
}

/// A hitch and what its line says of it, taken at the end of the frame.
struct Hitch {
    usual_ms: f64,
    /// The number of the title's frame that began when it ended.
    frame: u64,
    s: Snap,
    p: Snap,
    zones: [f64; crate::submitzones::PLACES],
    usual_zones: [f64; crate::submitzones::PLACES],
    lists_ready: usize,
    pressure: u8,
    squeeze: u8,
    /// The texture allocator's heap blocks.
    blocks: u64,
}

/// Why a hitch is said.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Why {
    /// The first after a quiet time.
    First,
    /// [`ALWAYS_MS`] or more.
    Long,
    /// The worst of those kept since the last line.
    Worst,
}

/// A hitch to say: its frame's ms, when that ended, what is kept of it, why,
/// and how many since the last line are in none.
struct Said<T> {
    ms: f64,
    at: Instant,
    what: T,
    why: Why,
    unsaid: u64,
}

/// Which hitches are said when (the module's comment).
struct Lines<T> {
    /// When the last line was, and the last [`ALWAYS_AT_MOST`] of [`Why::Long`].
    last: Option<Instant>,
    long: std::collections::VecDeque<Instant>,
    /// The worst since the last line, and how many there were with it.
    worst: Option<(f64, Instant, T)>,
    waiting: u64,
}

impl<T> Lines<T> {
    const fn new() -> Self {
        Lines { last: None, long: std::collections::VecDeque::new(), worst: None, waiting: 0 }
    }

    /// A hitch of `ms` ended at `at`: said now, or kept if it is the worst
    /// (`what` is only made for one that is said or kept).
    fn hitch(&mut self, ms: f64, at: Instant, what: impl FnOnce() -> T) -> Option<Said<T>> {
        while self.long.front().is_some_and(|&t| at.saturating_duration_since(t) >= ALWAYS_OVER) {
            self.long.pop_front();
        }
        let why = if ms >= ALWAYS_MS && self.long.len() < ALWAYS_AT_MOST {
            self.long.push_back(at);
            Why::Long
        } else if self.worst.is_none() && self.last.is_none_or(|t| at.saturating_duration_since(t) >= SPACING) {
            Why::First
        } else {
            self.waiting += 1;
            if self.worst.as_ref().is_none_or(|w| ms > w.0) {
                self.worst = Some((ms, at, what()));
            }
            return None;
        };
        // One said for its length leaves the spacing and what is kept alone:
        // the worst of the others is said in its time.
        if why == Why::First {
            self.last = Some(at);
        }
        Some(Said { ms, at, what: what(), why, unsaid: if why == Why::First { std::mem::take(&mut self.waiting) } else { 0 } })
    }

    /// The worst one kept, once the spacing is over.
    fn due(&mut self, now: Instant) -> Option<Said<T>> {
        if self.worst.is_none() || self.last.is_some_and(|t| now.saturating_duration_since(t) < SPACING) {
            return None;
        }
        let (ms, at, what) = self.worst.take()?;
        self.last = Some(now);
        Some(Said { ms, at, what, why: Why::Worst, unsaid: std::mem::take(&mut self.waiting).saturating_sub(1) })
    }
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = enabled(std::env::var("LARP_HITCH_LOG").ok().as_deref());
        tracing::info!(on, "hitches: a title frame of {FLOOR_MS} ms and {TIMES} times the usual or more is said with what happened over it, the worst one in each {} s and each of {ALWAYS_MS} ms or more (LARP_HITCH_LOG)", SPACING.as_secs());
        on
    })
}

/// `LARP_HITCH_LOG`'s value: off unless set to `1`, `on`, `true` or `yes` (1.3.24; on by default before).
fn enabled(value: Option<&str>) -> bool {
    matches!(value.map(|v| v.trim().to_ascii_lowercase()).as_deref(), Some("1" | "on" | "true" | "yes"))
}

/// Whether a frame of `ms` is a hitch against a usual of `usual` ms.
fn is_hitch(ms: f64, usual: f64) -> bool {
    ms >= FLOOR_MS && ms >= usual * TIMES
}

/// The time of a frame at 30 a second.
const SMOOTH_MS: f64 = 33.4; // 30 a second exactly is 33.33
pub(crate) const FELT_MS: f64 = 50.0;
/// The shortest longest frame that is said with what it held.
const TOLD_MS: f64 = 90.0;

/// What the longest frame since the last line held.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Longest {
    ms: f64,
    /// The place a thread stayed in longest without a break, microseconds.
    stay: Option<(usize, u64)>,
    /// The longest `ExecuteCommandLists`, microseconds and lists.
    execute: Option<(u64, u64)>,
    /// Card memory the layer made and released (`crate::hostmem::on_card`),
    /// and how much more of the card the system says we use, bytes.
    card: [u64; 2],
    used: i64,
}

/// The title's frames since the last line.
#[derive(Default)]
struct Frames {
    /// The present frame's begin and the card's figures at it.
    begun: Option<(Instant, [u64; 2], u64)>,
    frames: u32,
    over: [u32; 2],
    longest: Longest,
}

static FRAMES: Mutex<Frames> =
    Mutex::new(Frames { begun: None, frames: 0, over: [0; 2], longest: Longest { ms: 0.0, stay: None, execute: None, card: [0; 2], used: 0 } });

impl Frames {
    fn frame(&mut self, f: Longest) {
        self.frames += 1;
        self.over[0] += u32::from(f.ms > SMOOTH_MS);
        self.over[1] += u32::from(f.ms > FELT_MS);
        if f.ms > self.longest.ms {
            self.longest = f;
        }
    }

    /// The line, and from here on the next one's frames.
    fn line(&mut self) -> Option<String> {
        let (frames, over, longest) =
            (std::mem::take(&mut self.frames), std::mem::take(&mut self.over), std::mem::take(&mut self.longest));
        if frames == 0 {
            return None;
        }
        let share = |n: u32| 100.0 * f64::from(n) / f64::from(frames);
        let held = if longest.ms > TOLD_MS { held(&longest) } else { String::new() };
        Some(format!(
            "  title frames since the last line: {frames}, {:.0}% over {SMOOTH_MS} ms, {:.0}% over {FELT_MS:.0} ms, the longest \
             {:.1} ms{held}",
            share(over[0]),
            share(over[1]),
            longest.ms
        ))
    }
}

/// What the longest frame held. (A stay or a call that began in the frame
/// before counts to the frame it ended in.)
fn held(f: &Longest) -> String {
    let ms = |us: u64| us as f64 / 1e3;
    let mb = |bytes: u64| bytes >> 20;
    let stay = match f.stay {
        Some((place, us)) => format!("longest single stay {:.1} in {}", ms(us), crate::submitzones::name(place)),
        None => "no stage of ours timed".to_owned(),
    };
    let execute = match f.execute {
        Some((us, lists)) => format!("longest ExecuteCommandLists of any thread {:.1} ({lists} lists)", ms(us)),
        None => "no ExecuteCommandLists".to_owned(),
    };
    format!(
        ": in it, ms: {stay}, {execute}; card memory made {} MB, freed {} MB, the system's count of our use {:+} MB",
        mb(f.card[0]),
        mb(f.card[1]),
        f.used / (1 << 20)
    )
}

/// The line of the title's frames since the last one; `None` without any.
pub(crate) fn frames_line() -> Option<String> {
    FRAMES.lock().unwrap_or_else(|e| e.into_inner()).line()
}

/// A title frame begins at `now`: the one before it is counted. A lock that
/// only the line's reader takes too, once in five seconds.
fn count_frame(now: Instant) {
    let (stay, execute) = crate::cpuline::parts::take_longest();
    let card = crate::hostmem::on_card();
    // (The look of this frame, where the pressure's tick made one before us.)
    let used = crate::cardmem::last_used();
    let mut all = FRAMES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((began, card_then, used_then)) = all.begun.replace((now, card, used)) {
        let took = now.saturating_duration_since(began);
        let ms = took.as_secs_f64() * 1e3;
        all.frame(Longest {
            ms,
            stay,
            execute,
            card: [0, 1].map(|i| card[i].saturating_sub(card_then[i])),
            used: used as i64 - used_then as i64,
        });
        drop(all);
        if crate::smallwins::on(crate::smallwins::Win::FrameCause) {
            let frame = crate::framecause::Frame {
                took,
                stay: stay.map(|(place, us)| (crate::submitzones::name(place), Duration::from_micros(us))),
                execute: execute.map(|(us, lists)| (Duration::from_micros(us), lists)),
            };
            crate::framecause::frame(now, &frame, ms > FELT_MS);
        }
    }
}

/// At a title frame's begin.
pub(crate) fn frame_begun() {
    let line = crate::cpuline::on() || crate::smallwins::on(crate::smallwins::Win::FrameCause);
    if !line && !on() {
        return;
    }
    let now = Instant::now();
    if line {
        count_frame(now);
    }
    if !on() {
        return;
    }
    let Ok(mut g) = STATE.try_lock() else { return };
    let s = snap();
    let Some(st) = g.as_mut() else {
        *g = Some(State {
            last: now,
            usual_ms: 0.0,
            usual_zones: [0.0; crate::submitzones::PLACES],
            frames: 0,
            prev: s,
            lines: Lines::new(),
        });
        return;
    };
    let ms = now.duration_since(st.last).as_secs_f64() * 1000.0;
    let p = st.prev;
    st.last = now;
    st.prev = s;
    st.frames += 1;
    // The usual: a running mean of the frames that were not hitches, after
    // the first few (loading screens and the start are long).
    let hitch = st.frames > 120 && st.usual_ms > 0.0 && is_hitch(ms, st.usual_ms);
    let zones: [f64; crate::submitzones::PLACES] =
        std::array::from_fn(|i| s.zones_us[i].saturating_sub(p.zones_us[i]) as f64 / 1000.0);
    if !hitch {
        let first = st.usual_ms == 0.0;
        st.usual_ms = if first { ms } else { st.usual_ms + (ms - st.usual_ms) / 32.0 };
        for (u, z) in st.usual_zones.iter_mut().zip(zones) {
            *u = if first { z } else { *u + (z - *u) / 32.0 };
        }
        let due = st.lines.due(now);
        drop(g);
        if let Some(due) = due {
            say(now, due);
        }
        return;
    }
    let (usual_ms, usual_zones) = (st.usual_ms, st.usual_zones);
    // (A long frame can end the spacing: the worst before it goes first.)
    let due = st.lines.due(now);
    let this = st.lines.hitch(ms, now, || Hitch {
        usual_ms,
        frame: crate::frame::current(),
        s,
        p,
        zones,
        usual_zones,
        lists_ready: crate::list::idle_count(),
        pressure: crate::cardmem::pressure_stage(),
        squeeze: crate::pager::squeeze_level(),
        // The allocator's blocks take its lock: read only for one said or kept.
        blocks: crate::texheap::blocks().map_or(0, |b| b[0]),
    });
    drop(g);
    for said in due.into_iter().chain(this) {
        say(now, said);
    }
}

/// One hitch's line.
fn say(now: Instant, said: Said<Hitch>) {
    let Said { ms, at, what, why, unsaid } = said;
    let Hitch { usual_ms: usual, frame, s, p, zones, usual_zones, lists_ready, pressure, squeeze, blocks } = what;
    let blocks = {
        static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(u64::MAX);
        let last = LAST.swap(blocks, std::sync::atomic::Ordering::Relaxed);
        (blocks, if last == u64::MAX { 0 } else { blocks as i64 - last as i64 })
    };
    let why = why_said(why, now.saturating_duration_since(at));
    let mb = |b: u64| b >> 20;
    let signed = |new: u64, old: u64| (mb(new) as i64) - (mb(old) as i64);
    let over = s.budget > 0 && s.used > s.budget;
    tracing::info!(
        "hitch: a title frame of {ms:.0} ms (usual {usual:.1}): submissions {:.1} ms preparing, {:.1} ms waiting for the GPU; \
         the card's use {} MB of a budget of {} MB{} (the system's budget {:+} MB, the use {:+} MB over the frame); \
         made over it: {} host buffers ({} MB), {} pipelines ({} graphics, {} compute), {} streamed textures placed, \
         {} host lists made ({} reset lists kept ready); \
         mip changes {} from kept textures, {} not kept ({} made again), {} kept textures dropped ({} MB); \
         texture pressure stage {}, streaming budget squeeze {}; {} hitches since the last line not said; \
         the layer's places over it, the most above their usual (ms, all threads): {} (of the preparing, {:.1} ms waiting for flights; {} textures made by drains; mip copies left for later submissions {}; textures placed past the budget's target {}, in a heap of their own {}; \
         the texture allocator's heap blocks {} ({:+} since the last line)); {why}, before the title's frame {frame}",
        d(s.submission_us[0], p.submission_us[0]) as f64 / 1000.0,
        d(s.submission_us[1], p.submission_us[1]) as f64 / 1000.0,
        mb(s.used),
        mb(s.budget),
        if over { ", OVER it" } else { "" },
        signed(s.system, p.system),
        signed(s.used, p.used),
        d(s.made[0], p.made[0]) + d(s.made[2], p.made[2]) + d(s.made[4], p.made[4]),
        mb(d(s.made[1], p.made[1]) + d(s.made[3], p.made[3]) + d(s.made[5], p.made[5])),
        d(s.pipelines[0], p.pipelines[0]) + d(s.pipelines[1], p.pipelines[1]),
        d(s.pipelines[0], p.pipelines[0]),
        d(s.pipelines[1], p.pipelines[1]),
        d(s.placed, p.placed),
        d(s.lists_made, p.lists_made),
        lists_ready,
        d(s.mips[0], p.mips[0]),
        d(s.mips[1], p.mips[1]),
        d(s.mips[2], p.mips[2]),
        d(s.dropped[0], p.dropped[0]),
        mb(d(s.dropped[1], p.dropped[1])),
        pressure,
        squeeze,
        unsaid,
        places(&zones, &usual_zones),
        s.settled_us.saturating_sub(p.settled_us) as f64 / 1000.0,
        s.drain_made.saturating_sub(p.drain_made),
        s.carried.saturating_sub(p.carried),
        d(s.heaps[0], p.heaps[0]),
        d(s.heaps[1], p.heaps[1]),
        blocks.0,
        blocks.1,
    );
}

/// How a line names the reason for it.
fn why_said(why: Why, ago: Duration) -> String {
    match why {
        Why::First => "said at once".into(),
        Why::Long => format!("said at once for its {ALWAYS_MS} ms or more"),
        Why::Worst => format!("the worst frame since the last such line, {:.1} s ago", ago.as_secs_f64()),
    }
}

/// The places that took most above their usual over a frame, the largest
/// first: at most [`PLACES_SAID`], each at least 0.5 ms above ("none" when
/// the time went outside the layer's places: the title's own work).
fn places(zones: &[f64], usual: &[f64]) -> String {
    let mut above: Vec<(usize, f64)> =
        zones.iter().zip(usual).enumerate().map(|(i, (z, u))| (i, z - u)).filter(|&(_, d)| d >= 0.5).collect();
    above.sort_by(|a, b| b.1.total_cmp(&a.1));
    if above.is_empty() {
        return "none".into();
    }
    above
        .iter()
        .take(PLACES_SAID)
        .map(|&(i, _)| format!("{} {:.1} (usual {:.1})", crate::submitzones::name(i), zones[i], usual[i]))
        .collect::<Vec<_>>()
        .join(", ")
}

/// How many places a hitch line names.
const PLACES_SAID: usize = 6;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hitch_log_is_off_unless_asked_for() {
        assert!(!enabled(None));
        for off in ["", "0", "off", "false", "no", "2", "maybe"] {
            assert!(!enabled(Some(off)), "{off:?}");
        }
        for on in ["1", "on", " ON ", "true", "yes"] {
            assert!(enabled(Some(on)), "{on:?}");
        }
    }

    #[test]
    fn the_titles_frames_are_counted_and_the_longest_said_with_what_it_held() {
        let mut all = Frames::default();
        assert_eq!(all.line(), None);
        for ms in [20.0, 33.33, 33.5, 41.0, 50.0, 50.1, 20.0, 20.0] {
            all.frame(Longest { ms, ..Longest::default() });
        }
        assert_eq!(
            all.line().as_deref(),
            Some("  title frames since the last line: 8, 50% over 33.4 ms, 12% over 50 ms, the longest 50.1 ms")
        );
        // The next line has its own frames only.
        assert_eq!(all.line(), None);
        let long = Longest {
            ms: 97.4,
            stay: Some((crate::submitzones::Place::MipPublish as usize, 34_100)),
            execute: Some((28_000, 14)),
            card: [210 << 20, 95 << 20],
            used: -(115 << 20),
        };
        all.frame(long);
        all.frame(Longest { ms: 20.0, stay: Some((0, 1)), ..Longest::default() });
        let line = all.line().unwrap();
        println!("{line}");
        assert_eq!(
            line,
            format!(
                "  title frames since the last line: 2, 50% over 33.4 ms, 50% over 50 ms, the longest 97.4 ms: in it, ms: \
                 longest single stay 34.1 in {}, longest ExecuteCommandLists of any thread 28.0 (14 lists); card memory made 210 MB, \
                 freed 95 MB, the system's count of our use -115 MB",
                crate::submitzones::name(crate::submitzones::Place::MipPublish as usize)
            )
        );
        all.frame(Longest { ms: 91.0, ..Longest::default() });
        assert!(all.line().unwrap().contains(": in it, ms: no stage of ours timed, no ExecuteCommandLists; card memory made 0 MB"));
    }

    #[test]
    fn a_hitch_is_long_against_the_usual_and_the_floor() {
        assert!(!is_hitch(44.0, 30.0), "under the floor");
        assert!(is_hitch(45.0, 37.0));
        assert!(is_hitch(78.9, 43.0));
        assert!(!is_hitch(52.0, 45.0), "not 1.2 times the usual");
        assert!(is_hitch(560.0, 42.0));
    }

    /// Feeds hitches of (seconds, ms), a frame begun every tenth of a second
    /// between them; what is said: (seconds, ms, why, unsaid).
    fn said_of(hitches: &[(f64, f64)], until: f64) -> Vec<(f64, f64, Why, u64)> {
        let start = Instant::now();
        let mut lines = Lines::new();
        let mut out = Vec::new();
        let mut next = hitches.iter().peekable();
        for tenth in 0..=(until * 10.0) as u32 {
            let second = f64::from(tenth) / 10.0;
            let now = start + Duration::from_millis(u64::from(tenth) * 100);
            let due = lines.due(now);
            let hitch = next.next_if(|h| h.0 <= second).and_then(|h| lines.hitch(h.1, now, || h.1));
            for said in due.into_iter().chain(hitch) {
                assert_eq!(said.what, said.ms, "the line has its own frame's figures");
                out.push((second, said.ms, said.why, said.unsaid));
            }
        }
        out
    }

    #[test]
    fn a_large_hitch_after_a_small_one_is_said() {
        // 62 ms, then 73 and 88 within the spacing: the 88 when it is over.
        let said = said_of(&[(1.0, 62.0), (1.5, 73.0), (2.0, 88.0), (2.5, 50.0)], 6.0);
        assert_eq!(said, [(1.0, 62.0, Why::First, 0), (3.0, 88.0, Why::Worst, 2)]);
        // 199 ms: at once, and the smaller ones around it keep their line.
        let said = said_of(&[(1.0, 62.0), (1.5, 73.0), (1.8, 199.0), (2.5, 70.0)], 6.0);
        assert_eq!(said, [(1.0, 62.0, Why::First, 0), (1.8, 199.0, Why::Long, 0), (3.0, 73.0, Why::Worst, 1)]);
    }

    #[test]
    fn frames_of_95_ms_are_always_said_but_not_without_end() {
        let load: Vec<_> = (0..60).map(|i| (1.0 + f64::from(i) * 0.1, 100.0 + f64::from(i))).collect();
        let said = said_of(&load, 12.0);
        println!("{said:?}");
        assert_eq!(said.iter().filter(|s| s.2 == Why::Long).count(), ALWAYS_AT_MOST);
        // Past the bound the worst of each spacing is still said, the last too.
        assert_eq!(said.last().map(|s| (s.1, s.2)), Some((159.0, Why::Worst)));
        assert!(said.len() <= ALWAYS_AT_MOST + 5, "{}", said.len());
        // Ten seconds on they are said at once again.
        let said = said_of(&[(1.0, 100.0), (12.0, 95.0), (12.1, 94.9)], 13.0);
        assert_eq!(said, [(1.0, 100.0, Why::Long, 0), (12.0, 95.0, Why::Long, 0), (12.1, 94.9, Why::First, 0)]);
    }

    #[test]
    fn hitches_far_apart_are_each_said_at_once() {
        let said = said_of(&[(1.0, 50.0), (4.0, 60.0), (8.0, 55.0)], 12.0);
        assert_eq!(said.iter().map(|s| (s.0, s.2)).collect::<Vec<_>>(), [(1.0, Why::First), (4.0, Why::First), (8.0, Why::First)]);
        assert_eq!(why_said(Why::Worst, Duration::from_millis(1_430)), "the worst frame since the last such line, 1.4 s ago");
    }

    #[test]
    fn the_places_said_are_those_most_above_their_usual() {
        let mut zones = vec![0.0; crate::submitzones::PLACES];
        let mut usual = vec![0.0; crate::submitzones::PLACES];
        zones[6] = 30.0; // steps
        usual[6] = 4.0;
        zones[22] = 9.0; // the title's present
        usual[22] = 8.8;
        zones[8] = 3.0; // flushes
        usual[8] = 1.0;
        let said = places(&zones, &usual);
        assert!(said.starts_with("steps (copies, refreshes, fills) 30.0 (usual 4.0), flushes 3.0"), "{said}");
        assert!(!said.contains("present"), "{said}");
        assert_eq!(places(&usual, &usual), "none");
    }

    #[test]
    fn every_place_has_a_name() {
        for i in 0..crate::submitzones::PLACES {
            assert_ne!(crate::submitzones::name(i), "?");
        }
        assert_eq!(crate::submitzones::name(crate::submitzones::Place::Steps as usize), "steps (copies, refreshes, fills)");
        assert_eq!(crate::submitzones::name(crate::submitzones::Place::FrameWait as usize), "the frame-rate wait");
        assert_eq!(crate::submitzones::name(crate::submitzones::Place::TexMake as usize), "texture send: textures made");
        assert_eq!(crate::submitzones::name(crate::submitzones::Place::MipRelease as usize), "mip uploads: releasing buffers");
        assert_eq!(crate::submitzones::name(crate::submitzones::Place::MipHelpers as usize), "mip uploads: waiting for helpers");
        assert_eq!(crate::submitzones::name(crate::submitzones::Place::SmallRetire as usize), "small send: retiring buffers");
        assert_eq!(crate::submitzones::name(crate::submitzones::Place::SmallHeap as usize), "small send: the fed heap's copies");
        assert_eq!(
            crate::submitzones::name(crate::submitzones::Place::StreamSend as usize),
            "mip stream (off the frame): sending on its own copy queue"
        );
        assert_eq!(crate::submitzones::name(crate::submitzones::Place::Wait as usize), "the title's queue Wait");
    }

    #[test]
    fn a_place_entered_inside_a_stage_is_timed_apart() {
        use crate::submitzones::{enter, submission, times_us_here, to, Place};
        let before = times_us_here();
        let start = std::time::Instant::now();
        {
            let _s = submission();
            to(Place::Steps);
            std::thread::sleep(Duration::from_millis(20));
            {
                let _p = enter(Place::Present);
                std::thread::sleep(Duration::from_millis(20));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let wall = start.elapsed().as_micros() as u64;
        let after = times_us_here();
        let steps = after[Place::Steps as usize] - before[Place::Steps as usize];
        let present = after[Place::Present as usize] - before[Place::Present as usize];
        // Lower bounds: each slept that long. Together no more than the time
        // that passed: the present's time inside the steps was not counted
        // to the steps as well. (This thread's counts alone, and against the
        // time that passed, not a fixed bound: sleeps overrun on a busy PC.)
        assert!(steps >= 24_000, "steps {steps} us");
        assert!(present >= 19_000, "present {present} us");
        assert!(steps + present <= wall, "steps {steps} + present {present} us over {wall} us that passed");
    }

    #[test]
    fn an_emptied_counter_counts_its_new_value() {
        assert_eq!(d(10, 4), 6);
        assert_eq!(d(3, 9), 3);
    }
}
