//! `LARP_WARM`: what the warm at the menu makes (ported from the newer
//! source tree's `LARP_WARM=used`, `pipeline\make.rs` `warm`/`is_used`;
//! fitted to ours: the "used" set is our drawn list, `drawn-pipelines.txt`
//! of [`super::super::created`], and the rest is made later, outside the world, where
//! theirs leaves it to the first draw).
//!
//! - unset / `0`: today's warm: every listed and created pipeline is queued.
//! - `report`: nothing changes; the pipelines `used` would leave out of the
//!   warm are marked and counted, and the drawn list is kept and written
//!   (as `LARP_KEEP_DRAWN=report` does).
//! - `used`: the warm queues every compute pipeline and the graphics
//!   pipelines (quad mask variants by their own key) the drawn list names;
//!   the others are deferred and made later by the ordinary makers, only:
//!   - at the start, for up to `LARP_WARM_START_S` (default 0, 0 none, at
//!     most 1800) more seconds of the menu's hold once the warm's own queue
//!     is empty (the title still gets no input);
//!   - outside the world ([`Phase::Menu`]: the title's draws under
//!     [`WORLD_DRAWS`] a frame for [`OUT_OF_WORLD_S`] seconds running, a
//!     menu, pause or loading screen), `LARP_WARM_LATER`
//!     (default half the makers) handed at a time while the makers' queue
//!     is empty, no title thread waits and the title is not building its
//!     render phases;
//!   - in the world only by `LARP_WARM_LATER_IN_PLAY=<n per second>`
//!     (default 0: never).
//!   Flight Z8 (6 Dec) handed them over in play two at a time: worst 1% of
//!   frames 51.8 against 47.7 ms, 15 ms+ frame jumps 45.7 against 30.4 a
//!   minute; hence the phases.
//!   The deferred ones are handed most likely first: state siblings of a
//!   drawn pipeline (same shaders), then those sharing its pixel shader,
//!   then its geometry shaders, then the rest. A draw asking for a deferred
//!   one not made yet makes it at once as today (the urgent threads under
//!   `LARP_FIRST_DRAW=verify`, else the asking thread): counted by phase.
//! - `used_only`: as `used`, and the deferred ones are left to their first
//!   draw (the newer tree's behaviour).
//!
//! With no drawn list yet `used` and `used_only` warm as today and say so.
//! Deferred ones made later are released after their making as before
//! (`Pending::make`: blob on disk).

use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::Pending;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    Off,
    Report,
    Used,
    UsedOnly,
}

fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        if super::preload_asked(std::env::var("LARP_PRELOAD").ok().as_deref()) {
            return Mode::Off;
        }
        let asked = match std::env::var("LARP_WARM").as_deref().map(str::trim) {
            Err(_) | Ok("") | Ok("0") => Mode::Off,
            Ok("report") => Mode::Report,
            Ok("used") => Mode::Used,
            Ok("used_only") => Mode::UsedOnly,
            Ok(other) => {
                tracing::warn!("warm: LARP_WARM={other} is none of report, used and used_only; off");
                Mode::Off
            }
        };
        if asked == Mode::Off {
            return Mode::Off;
        }
        let drawn = previous().len();
        let mode = if effective_mode(asked, drawn) != asked {
            tracing::warn!(
                asked = ?asked,
                "warm (LARP_WARM): no drawn list from earlier runs (drawn-pipelines.txt empty or missing); this start \
                 warms every listed pipeline as today and writes the list (report)"
            );
            Mode::Report
        } else {
            asked
        };
        tracing::info!(
            mode = ?mode,
            drawn_listed = drawn,
            start_extra_s = start_s(),
            later_at_once_outside_world = later(),
            later_in_play_per_s = in_play_rate(),
            "warm (LARP_WARM): {}",
            match mode {
                Mode::Report => "report: what used would leave out of the warm is counted, nothing changes",
                Mode::Used => "compute and drawn pipelines warmed first; the rest made in the start's extra time and \
                               outside the world (menus, pauses, loading), in the world only at LARP_WARM_LATER_IN_PLAY",
                _ => "compute and drawn pipelines warmed, the rest made at their first draw",
            }
        );
        mode
    })
}

fn effective_mode(asked: Mode, previously_drawn: usize) -> Mode {
    if previously_drawn == 0 && matches!(asked, Mode::Used | Mode::UsedOnly) {
        Mode::Report
    } else {
        asked
    }
}

fn warm_first(compute: bool, previously_drawn: bool) -> bool {
    compute || previously_drawn
}

fn previous() -> &'static HashSet<String> {
    static HISTORY: OnceLock<HashSet<String>> = OnceLock::new();
    HISTORY.get_or_init(super::super::created::drawn)
}

fn env_u64(name: &str) -> Option<u64> {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
}

/// `LARP_WARM_START_S`: the start's extra seconds of hold.
fn start_s() -> u64 {
    static N: OnceLock<u64> = OnceLock::new();
    *N.get_or_init(|| env_u64("LARP_WARM_START_S").map_or(0, |n| n.min(1800)))
}

/// `LARP_WARM_LATER`: handed at once outside the world (default half the makers).
fn later() -> u64 {
    static N: OnceLock<Option<u64>> = OnceLock::new();
    N.get_or_init(|| env_u64("LARP_WARM_LATER").map(|n| n.min(32)))
        .unwrap_or_else(|| (super::WORKERS.load(Relaxed) / 2).max(2))
}

/// `LARP_WARM_LATER_IN_PLAY`: handed per second in the world (default 0).
fn in_play_rate() -> u64 {
    static N: OnceLock<u64> = OnceLock::new();
    *N.get_or_init(|| env_u64("LARP_WARM_LATER_IN_PLAY").map_or(0, |n| n.min(100)))
}

// --- phases ------------------------------------------------------------------

/// Where the title is, for the later makes and the counts.
#[derive(Clone, Copy, PartialEq, Debug)]
#[repr(u8)]
enum Phase {
    /// The menu's hold at the start (the title gets no input).
    Start = 0,
    /// Out of the world: a menu, pause or loading screen.
    Menu = 1,
    /// The world drawn.
    Play = 2,
}

const PHASES: [&str; 3] = ["start", "menu_loading", "play"];

/// Draws a frame from which the world is taken to be shown, as
/// `LARP_FIRST_DRAW`'s `arm_by_draws` and the drive bench's mark.
const WORLD_DRAWS: u64 = 500;
/// Seconds running under [`WORLD_DRAWS`] before the title is taken to be out
/// of the world (stalled frames never count toward this window).
const OUT_OF_WORLD_S: u32 = 3;

/// The world signal ([`sample_world`]): 1 in the world, 0 not.
static IN_WORLD: AtomicBool = AtomicBool::new(true);

fn phase() -> Phase {
    if super::HOLD.load(Relaxed) {
        Phase::Start
    } else if super::AT_PHASES.load(Relaxed) || !IN_WORLD.load(Relaxed) {
        Phase::Menu
    } else {
        Phase::Play
    }
}

/// Samples the title's draws a frame once a second (from the later
/// makes' thread): in the world at once at a second of [`WORLD_DRAWS`] or
/// more a frame; out of it after [`OUT_OF_WORLD_S`] seconds running under.
struct WorldSampler {
    at: Instant,
    frame: u64,
    drawn: u64,
    under: u32,
}

impl WorldSampler {
    fn new() -> Self {
        Self {
            at: Instant::now(),
            frame: crate::frame::current(),
            drawn: crate::draw::drawn(),
            under: 0,
        }
    }

    fn tick(&mut self) {
        if self.at.elapsed() < Duration::from_secs(1) {
            return;
        }
        let (frame, drawn) = (crate::frame::current(), crate::draw::drawn());
        let frames = frame.saturating_sub(self.frame);
        let draws = drawn.saturating_sub(self.drawn);
        (self.at, self.frame, self.drawn) = (Instant::now(), frame, drawn);
        if frames == 0 {
            self.under = 0;
            return;
        }
        if draws / frames >= WORLD_DRAWS {
            self.under = 0;
            if !IN_WORLD.swap(true, Relaxed) {
                PHASE_CHANGES.fetch_add(1, Relaxed);
            }
        } else {
            self.under += 1;
            if self.under >= OUT_OF_WORLD_S && IN_WORLD.swap(false, Relaxed) {
                PHASE_CHANGES.fetch_add(1, Relaxed);
            }
        }
    }
}

// --- counts ------------------------------------------------------------------

/// Counts: graphics and compute pipelines the warm queued first; deferred
/// (or, in `report`, that would be); listed at the start; handed to the
/// makers by phase; made by the makers by phase and their microseconds;
/// asked for by a draw before made, by phase, with the microseconds it cost
/// the asking threads and the longest; world/out-of-world changes.
static FIRST_GRAPHICS: AtomicU64 = AtomicU64::new(0);
static FIRST_COMPUTE: AtomicU64 = AtomicU64::new(0);
static DEFERRED: AtomicU64 = AtomicU64::new(0);
static LISTED: AtomicU64 = AtomicU64::new(0);
static HANDED: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
static MADE: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
static MADE_US: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
static ASKED_EARLY: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
static ASKED_EARLY_US: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
static ASKED_EARLY_MOST_US: AtomicU64 = AtomicU64::new(0);
static PHASE_CHANGES: AtomicU64 = AtomicU64::new(0);

fn sum(a: &[AtomicU64; 3]) -> u64 {
    a.iter().map(|n| n.load(Relaxed)).sum()
}

fn by_phase(a: &[AtomicU64; 3], ms: bool) -> String {
    let v: Vec<String> = PHASES
        .iter()
        .zip(a)
        .map(|(p, n)| {
            let n = n.load(Relaxed);
            if ms {
                format!("{p} {:.1}", n as f64 / 1e3)
            } else {
                format!("{p} {n}")
            }
        })
        .collect();
    v.join(", ")
}

// --- the deferred, by likelihood ----------------------------------------------

/// Shader signatures of a pipeline: all its shaders, its geometry stages,
/// its pixel stage (0: none).
#[derive(Clone, Copy)]
struct Sig {
    full: u64,
    geometry: u64,
    pixel: u64,
}

fn sig_of(p: &Pending) -> Sig {
    let fnv = |h: u64, s: &str| {
        s.bytes()
            .fold(h, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
    };
    const BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    let shaders = match &p.base {
        Some(base) => &base.shaders,
        None => &p.shaders,
    };
    let (mut full, mut geometry, mut pixel) = (BASIS, BASIS, 0);
    for s in shaders {
        full = fnv(fnv(full, s.stage), &s.hash);
        match s.stage {
            "pixel" => pixel = fnv(fnv(BASIS, s.stage), &s.hash),
            "compute" => {}
            _ => geometry = fnv(fnv(geometry, s.stage), &s.hash),
        }
    }
    Sig {
        full,
        geometry,
        pixel,
    }
}

/// The shader sets of the drawn pipelines (drawn list, and first asks).
#[derive(Default)]
struct Drawn {
    full: HashSet<u64>,
    geometry: HashSet<u64>,
    pixel: HashSet<u64>,
}

static DRAWN: Mutex<Option<Drawn>> = Mutex::new(None);

fn note_drawn(p: &Pending) {
    let s = sig_of(p);
    let mut d = DRAWN.lock().unwrap_or_else(|e| e.into_inner());
    let d = d.get_or_insert_with(Drawn::default);
    d.full.insert(s.full);
    d.geometry.insert(s.geometry);
    if s.pixel != 0 {
        d.pixel.insert(s.pixel);
    }
}

/// 0 state sibling of a drawn one, 1 shares its pixel shader, 2 its
/// geometry, 3 none.
fn class_of(p: &Pending, d: &Drawn) -> usize {
    let s = sig_of(p);
    if d.full.contains(&s.full) {
        0
    } else if s.pixel != 0 && d.pixel.contains(&s.pixel) {
        1
    } else if d.geometry.contains(&s.geometry) {
        2
    } else {
        3
    }
}

/// The deferred: newly deferred ones (not classed yet), and the classed
/// queues, most likely first.
struct Later {
    new: Vec<Arc<Pending>>,
    classed: [VecDeque<Arc<Pending>>; 4],
}

static LATER: Mutex<Later> = Mutex::new(Later {
    new: Vec::new(),
    classed: [const { VecDeque::new() }; 4],
});

impl Later {
    /// Classes the new ones (after the warm, when the drawn set is whole).
    fn class_new(&mut self) {
        if self.new.is_empty() {
            return;
        }
        let d = DRAWN.lock().unwrap_or_else(|e| e.into_inner());
        let empty = Drawn::default();
        let d = d.as_ref().unwrap_or(&empty);
        for p in self.new.drain(..) {
            let c = class_of(&p, d);
            CLASSED[c].fetch_add(1, Relaxed);
            self.classed[c].push_back(p);
        }
    }

    fn pop(&mut self) -> Option<Arc<Pending>> {
        self.classed.iter_mut().find_map(VecDeque::pop_front)
    }

    fn left(&self) -> usize {
        self.new.len() + self.classed.iter().map(VecDeque::len).sum::<usize>()
    }
}

/// Deferred ones by class at classing ([`class_of`]).
static CLASSED: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// The phase a deferred pipeline was handed in (`u8::MAX`: not handed).
fn handed_phase(p: &Pending) -> &AtomicU8 {
    &p.later_phase
}

// --- the hooks ---------------------------------------------------------------

/// When the warm began (the first creation) and whether it is over.
static BEGAN: OnceLock<Instant> = OnceLock::new();
static OVER: AtomicBool = AtomicBool::new(false);

/// The warm begins (`super::listed`).
pub(in crate::pipeline) fn began() {
    BEGAN.get_or_init(Instant::now);
}

/// The list of earlier runs has `n` pipelines.
pub(in crate::pipeline) fn listed(n: usize) {
    LISTED.store(n as u64, Relaxed);
}

/// Whether `p`, about to be queued (`super::queue`), is deferred: never
/// a compute pipeline, nor one the drawn list names.
pub(in crate::pipeline) fn defers(p: &Arc<Pending>) -> bool {
    let mode = mode();
    if mode == Mode::Off {
        return false;
    }
    let compute = p.computes();
    if warm_first(compute, !compute && previous().contains(&p.key)) {
        if !compute && !p.deferred.load(Relaxed) {
            note_drawn(p);
        }
        if super::HOLD.load(Relaxed)
            && p.queue_state.load(Relaxed) == super::NOT_QUEUED
            && p.made.get().is_none()
        {
            (if compute {
                &FIRST_COMPUTE
            } else {
                &FIRST_GRAPHICS
            })
            .fetch_add(1, Relaxed);
        }
        return false;
    }
    if !p.deferred.swap(true, Relaxed) {
        DEFERRED.fetch_add(1, Relaxed);
        if mode == Mode::Used {
            LATER
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .new
                .push(p.clone());
        }
    }
    matches!(mode, Mode::Used | Mode::UsedOnly)
}

/// At a draw's or dispatch's ask (`super::ready`): if `p` is a deferred one
/// not made yet, when the ask began. (Its making goes as any first ask's:
/// the urgent threads under `LARP_FIRST_DRAW=verify`, else this thread.)
pub(in crate::pipeline) fn ask_began(p: &Pending) -> Option<Instant> {
    if p.deferred.load(Relaxed) && mode() != Mode::Report && p.asked.load(Relaxed) == u64::MAX {
        // Drawn now: its siblings move up the queue at their classing.
        note_drawn(p);
    }
    (p.deferred.load(Relaxed) && p.made.get().is_none()).then(Instant::now)
}

/// The ask that [`ask_began`] timed is over.
pub(in crate::pipeline) fn ask_ended(began: Option<Instant>) {
    let Some(began) = began else { return };
    let us = began.elapsed().as_micros() as u64;
    let ph = phase() as usize;
    ASKED_EARLY[ph].fetch_add(1, Relaxed);
    ASKED_EARLY_US[ph].fetch_add(us, Relaxed);
    ASKED_EARLY_MOST_US.fetch_max(us, Relaxed);
}

/// A maker made `p` in `took` (`super::workers`): a deferred one handed
/// later is counted by the phase it is made in.
pub(in crate::pipeline) fn made_by_worker(p: &Pending, took: Duration) {
    if !p.deferred.load(Relaxed) || handed_phase(p).load(Relaxed) == u8::MAX {
        return;
    }
    let ph = phase() as usize;
    MADE[ph].fetch_add(1, Relaxed);
    MADE_US[ph].fetch_add(took.as_micros() as u64, Relaxed);
}

/// Hands up to `n` deferred ones to the makers in `phase`; how many.
fn hand(n: u64, ph: Phase) -> u64 {
    let mut handed = 0;
    let mut later = LATER.lock().unwrap_or_else(|e| e.into_inner());
    later.class_new();
    while handed < n {
        let Some(p) = later.pop() else { break };
        if p.made.get().is_some()
            || p.warmed.load(Relaxed)
            || p.queue_state.load(Relaxed) != super::NOT_QUEUED
            || super::super::skipped_shader(&p.shaders).is_some()
            || p.shaders.is_empty()
        {
            continue;
        }
        handed_phase(&p).store(ph as u8, Relaxed);
        super::start(&p, super::QUEUED);
        HANDED[ph as usize].fetch_add(1, Relaxed);
        handed += 1;
    }
    handed
}

/// The start's extra time (`LARP_WARM_START_S`), from `super::progress`
/// while the title is held: `ready` once the warm's own queue has been
/// empty long enough to end the hold. Keeps the makers' queue fed with
/// deferred ones for the extra seconds; whether the hold is to go on.
pub(in crate::pipeline) fn start_extra(ready: bool, waiting: u64) -> bool {
    static FROM: OnceLock<Instant> = OnceLock::new();
    static DONE: AtomicBool = AtomicBool::new(false);
    if mode() != Mode::Used || start_s() == 0 || DONE.load(Relaxed) {
        return false;
    }
    let from = match FROM.get() {
        Some(from) => *from,
        None if ready => *FROM.get_or_init(Instant::now),
        None => return false,
    };
    if from.elapsed() >= Duration::from_secs(start_s())
        || LATER.lock().unwrap_or_else(|e| e.into_inner()).left() == 0
    {
        DONE.store(true, Relaxed);
        tracing::info!(
            s = format_args!("{:.1}", from.elapsed().as_secs_f64()),
            handed = HANDED[Phase::Start as usize].load(Relaxed),
            "warm (LARP_WARM): the start's extra time is over"
        );
        return false;
    }
    let room = (super::WORKERS.load(Relaxed) * 2).saturating_sub(waiting);
    if room > 0 {
        hand(room, Phase::Start);
    }
    true
}

/// The hold is over (`super::progress`): the warm's line, and the later
/// makes start (`used`).
pub(in crate::pipeline) fn warm_over(made: u64) {
    if mode() == Mode::Off || OVER.swap(true, Relaxed) {
        return;
    }
    let s = BEGAN.get().map_or(0.0, |b| b.elapsed().as_secs_f64());
    line("warm over", Some((s, made)));
    if mode() == Mode::Used {
        let spawned = std::thread::Builder::new()
            .name("larp-pipelines-later".into())
            .spawn(later_makes);
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "warm (LARP_WARM): no thread for the deferred pipelines; made at their first draw");
        }
    }
}

/// Hands the deferred pipelines to the makers outside the world, and in it
/// only at `LARP_WARM_LATER_IN_PLAY`; a line every 60 s while some are
/// left, and one when all are handed.
fn later_makes() {
    let mut world = WorldSampler::new();
    let mut said = Instant::now();
    let mut drained_said = false;
    // Hand-outs earned in play (`LARP_WARM_LATER_IN_PLAY`), in quarters.
    let mut tokens = 0u64;
    let rate = in_play_rate();
    loop {
        std::thread::sleep(Duration::from_millis(250));
        world.tick();
        let ph = phase();
        if ph == Phase::Play {
            tokens = (tokens + rate).min(4 * rate.max(1));
        }
        let quiet = super::WAITING.load(Relaxed) == 0
            && super::IN_WAIT.load(Relaxed) == 0
            && !super::AT_PHASES.load(Relaxed)
            && ph != Phase::Start;
        if quiet {
            let n = match ph {
                Phase::Play => tokens / 4,
                _ => later(),
            };
            let handed = if n > 0 { hand(n, ph) } else { 0 };
            if ph == Phase::Play {
                tokens -= handed * 4;
            }
            let left = LATER.lock().unwrap_or_else(|e| e.into_inner()).left();
            if left == 0 && !drained_said {
                drained_said = true;
                line("every deferred pipeline handed to the makers", None);
            } else if left > 0 {
                drained_said = false;
            }
        }
        if said.elapsed() >= Duration::from_secs(60) {
            said = Instant::now();
            if LATER.lock().unwrap_or_else(|e| e.into_inner()).left() > 0 {
                line("every 60 s while deferred pipelines are left", None);
            }
        }
    }
}

/// The switch's line.
fn line(at: &str, warm: Option<(f64, u64)>) {
    let left = LATER.lock().unwrap_or_else(|e| e.into_inner()).left();
    let classed: Vec<String> = [
        "state_sibling",
        "shares_pixel",
        "shares_geometry",
        "unrelated",
    ]
    .iter()
    .zip(&CLASSED)
    .map(|(c, n)| format!("{c} {}", n.load(Relaxed)))
    .collect();
    tracing::info!(
        at,
        mode = ?mode(),
        phase = PHASES[phase() as usize],
        listed = LISTED.load(Relaxed),
        drawn_listed = previous().len(),
        warmed_first_graphics = FIRST_GRAPHICS.load(Relaxed),
        warmed_first_compute = FIRST_COMPUTE.load(Relaxed),
        deferred = DEFERRED.load(Relaxed),
        deferred_by_likelihood = %classed.join(", "),
        deferred_left = left,
        handed_by_phase = %by_phase(&HANDED, false),
        made_by_phase = %by_phase(&MADE, false),
        maker_ms_by_phase = %by_phase(&MADE_US, true),
        asked_before_made = sum(&ASKED_EARLY),
        asked_before_made_by_phase = %by_phase(&ASKED_EARLY, false),
        asked_before_made_ms_by_phase = %by_phase(&ASKED_EARLY_US, true),
        asked_before_made_longest_ms = format_args!("{:.1}", ASKED_EARLY_MOST_US.load(Relaxed) as f64 / 1e3),
        world_changes = PHASE_CHANGES.load(Relaxed),
        warm_s = format_args!("{:.1}", warm.map_or(0.0, |w| w.0)),
        made_in_warm = warm.map_or(0, |w| w.1),
        "warm (LARP_WARM): queued first, deferred (by likelihood), handed and made later by phase (start, menu or \
         loading, play; maker ms), deferred asked for by a draw before made by phase (and what it cost the asking \
         threads); handed play must stay 0 with LARP_WARM_LATER_IN_PLAY unset (made play only the few handed just before the world came back)"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cold_selective_warmup_only_reports() {
        assert_eq!(effective_mode(Mode::Used, 0), Mode::Report);
        assert_eq!(effective_mode(Mode::UsedOnly, 0), Mode::Report);
        assert_eq!(effective_mode(Mode::Off, 0), Mode::Off);
        assert_eq!(effective_mode(Mode::Used, 1), Mode::Used);
    }

    #[test]
    fn compute_and_prior_draws_stay_in_the_first_batch() {
        assert!(warm_first(true, false));
        assert!(warm_first(false, true));
        assert!(!warm_first(false, false));
    }
}
