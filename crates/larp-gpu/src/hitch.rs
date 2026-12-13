//! Hitches: a title frame much longer than the ones before it, said with
//! what happened over it (1.3.12, `LARP_HITCH_LOG`, default on; `0` off).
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

#[derive(Clone, Copy, Default)]
struct Snap {
    submission_us: [u64; 2],
    made: [u64; 6],
    pipelines: [u64; 2],
    placed: u64,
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
        made: std::array::from_fn(|i| crate::host::MADE[i].load(std::sync::atomic::Ordering::Relaxed)),
        pipelines: [p[3], p[4]],
        placed: count_now(PLACED),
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
    frames: u64,
    prev: Snap,
    said: Option<Instant>,
    unsaid: u64,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = !matches!(std::env::var("LARP_HITCH_LOG").map(|v| v.trim().to_ascii_lowercase()).as_deref(), Ok("0" | "off"));
        tracing::info!(on, "hitches: a title frame of {FLOOR_MS} ms and {TIMES} times the usual or more is said with what happened over it (LARP_HITCH_LOG)");
        on
    })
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
        *g = Some(State { last: now, usual_ms: 0.0, frames: 0, prev: s, said: None, unsaid: 0 });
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
    if !hitch {
        st.usual_ms = if st.usual_ms == 0.0 { ms } else { st.usual_ms + (ms - st.usual_ms) / 32.0 };
        return;
    }
    if st.said.is_some_and(|t| now.duration_since(t) < SPACING) {
        st.unsaid += 1;
        return;
    }
    st.said = Some(now);
    let unsaid = std::mem::take(&mut st.unsaid);
    let usual = st.usual_ms;
    drop(g);
    let mb = |b: u64| b >> 20;
    let signed = |new: u64, old: u64| (mb(new) as i64) - (mb(old) as i64);
    let over = s.budget > 0 && s.used > s.budget;
    tracing::info!(
        "hitch: a title frame of {ms:.0} ms (usual {usual:.1}): submissions {:.1} ms preparing, {:.1} ms waiting for the GPU; \
         the card's use {} MB of a budget of {} MB{} (the system's budget {:+} MB, the use {:+} MB over the frame); \
         made over it: {} host buffers ({} MB), {} pipelines ({} graphics, {} compute), {} streamed textures placed; \
         mip changes {} from kept textures, {} not kept ({} made again), {} kept textures dropped ({} MB); \
         texture pressure stage {}, streaming budget squeeze {}; {} hitches since the last line not said",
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
        d(s.mips[0], p.mips[0]),
        d(s.mips[1], p.mips[1]),
        d(s.mips[2], p.mips[2]),
        d(s.dropped[0], p.dropped[0]),
        mb(d(s.dropped[1], p.dropped[1])),
        crate::cardmem::pressure_stage(),
        crate::pager::squeeze_level(),
        unsaid,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hitch_is_long_against_the_usual_and_the_floor() {
        assert!(!is_hitch(44.0, 30.0), "under the floor");
        assert!(is_hitch(45.0, 37.0));
        assert!(is_hitch(78.9, 43.0));
        assert!(!is_hitch(52.0, 45.0), "not 1.2 times the usual");
        assert!(is_hitch(560.0, 42.0));
    }

    #[test]
    fn an_emptied_counter_counts_its_new_value() {
        assert_eq!(d(10, 4), 6);
        assert_eq!(d(3, 9), 3);
    }
}
