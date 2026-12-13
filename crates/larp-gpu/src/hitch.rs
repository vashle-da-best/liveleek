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
//! an overcount). At most one line per [`SPACING`]; the hitches not said are
//! counted into the next.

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
    said: Option<Instant>,
    unsaid: u64,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = enabled(std::env::var("LARP_HITCH_LOG").ok().as_deref());
        tracing::info!(on, "hitches: a title frame of {FLOOR_MS} ms and {TIMES} times the usual or more is said with what happened over it (LARP_HITCH_LOG)");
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

/// At a title frame's begin.
pub(crate) fn frame_begun() {
    if !on() {
        return;
    }
    let Ok(mut g) = STATE.try_lock() else { return };
    let now = Instant::now();
    let s = snap();
    let Some(st) = g.as_mut() else {
        *g = Some(State {
            last: now,
            usual_ms: 0.0,
            usual_zones: [0.0; crate::submitzones::PLACES],
            frames: 0,
            prev: s,
            said: None,
            unsaid: 0,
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
        return;
    }
    let usual_zones = st.usual_zones;
    if st.said.is_some_and(|t| now.duration_since(t) < SPACING) {
        st.unsaid += 1;
        return;
    }
    st.said = Some(now);
    let unsaid = std::mem::take(&mut st.unsaid);
    let usual = st.usual_ms;
    drop(g);
    // The allocator's blocks take its lock: read only for a line said.
    let blocks = {
        static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(u64::MAX);
        let now = crate::texheap::blocks().map_or(0, |b| b[0]);
        let last = LAST.swap(now, std::sync::atomic::Ordering::Relaxed);
        (now, if last == u64::MAX { 0 } else { now as i64 - last as i64 })
    };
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
         the texture allocator's heap blocks {} ({:+} since the last line))",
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
        crate::list::idle_count(),
        d(s.mips[0], p.mips[0]),
        d(s.mips[1], p.mips[1]),
        d(s.mips[2], p.mips[2]),
        d(s.dropped[0], p.dropped[0]),
        mb(d(s.dropped[1], p.dropped[1])),
        crate::cardmem::pressure_stage(),
        crate::pager::squeeze_level(),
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
    fn a_hitch_is_long_against_the_usual_and_the_floor() {
        assert!(!is_hitch(44.0, 30.0), "under the floor");
        assert!(is_hitch(45.0, 37.0));
        assert!(is_hitch(78.9, 43.0));
        assert!(!is_hitch(52.0, 45.0), "not 1.2 times the usual");
        assert!(is_hitch(560.0, 42.0));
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
