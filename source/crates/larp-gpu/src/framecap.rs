//! The layer's frame cap and frame pacing, both off by default.
//!
//! `LARP_FRAME_CAP`: `off`
//! (the default: the game's own frame rate setting alone), `auto` (just
//! under the refresh of the screen the picture is on, looked at again every
//! second (`crate::screen`), `refresh - refresh * refresh / 3600`: 240 Hz
//! 224, 144 Hz 138.24, 120 Hz 116, so a screen of variable refresh stays in
//! its range), or a number of pictures a second (30 to 360). The cap counts
//! what the screen shows: with frame generation the game's own frames are
//! held to the cap over the pictures shown for each, but never under
//! [`LEAST_GAME_FPS`] a second for that: a factor chosen during play, or a
//! window moved to a slower screen, goes over the cap instead ([`held_at`]),
//! and the log says so. The presents are held
//! to it here ([`pace`]): sleep to about 1.5 ms short of the time, then spin.
//!
//! `LARP_FRAME_PACING`: `cap` (the default: the cap alone)
//! or `smooth`: the game's frames are held to the time 90 of 100 of its last
//! 120 frames took (and 3 % more), so they come at one even rate it can hold
//! rather than alternately quick and slow, which frame generation spreads
//! over its pictures as judder. It costs average frame rate where the game's
//! frames are uneven. It works with a cap or without one. Smooth pacing
//! follows the frames the layer presents itself (no frame generation, or
//! Streamline's and Skodar's); with the layer's own frame generation (NGX,
//! FSR, MVFG) only the cap holds.
//!
//! From cuddlyblanket/larp-frontier (70710131f, 9eda4bcbe, 3e28436d7,
//! b5214a66d), by way of DropItLikeItsHot (larp-dilih 1.2.4.2). Here only
//! the variables choose (no settings.ini keys). Theirs gives the cap to Reflex's own limit where Reflex is
//! on; here the presents are always paced.
//! shortcut: no Reflex frame limit (it waits before the game's tick, no
//! latency added); give `frame_interval_us` to NVAPI/Streamline if the cap
//! leaves A/B tests with a latency cost.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// `refresh - refresh * (refresh / 3600)`.
fn under_refresh(refresh: f64) -> f64 {
    refresh - refresh * (refresh / 3600.0)
}

/// What a `frame_cap` text asks for: `None` off, `Some(None)` auto, else a
/// number of pictures a second; `Err` for a text it does not take.
fn parse_cap(text: &str) -> Result<Option<Option<f64>>, ()> {
    match text.trim().to_ascii_lowercase().as_str() {
        "" | "off" | "0" | "none" => Ok(None),
        "auto" => Ok(Some(None)),
        n => match n.parse::<f64>() {
            Ok(cap) if (30.0..=360.0).contains(&cap) => Ok(Some(Some(cap))),
            _ => Err(()),
        },
    }
}

/// What `LARP_FRAME_CAP` asks for, read once ([`parse_cap`]).
fn cap_asked() -> Option<Option<f64>> {
    static ASKED: OnceLock<Option<Option<f64>>> = OnceLock::new();
    *ASKED.get_or_init(|| {
        let asked = std::env::var("LARP_FRAME_CAP").unwrap_or_default();
        match parse_cap(&asked) {
            Ok(Some(Some(cap))) => {
                tracing::info!(cap, "frame cap: pictures shown a second");
                Some(Some(cap))
            }
            Ok(asked) => asked,
            Err(()) => {
                tracing::warn!(value = asked.trim(), "frame cap: off, auto or 30 to 360 (LARP_FRAME_CAP); no cap");
                None
            }
        }
    })
}

/// `auto`'s refresh rate as last looked at, Hz (0: not known, `u32::MAX`: not
/// looked at yet), and the cap it gives, an `f64`'s bits.
static AUTO_HZ: AtomicU32 = AtomicU32::new(u32::MAX);
static AUTO_CAP: AtomicU64 = AtomicU64::new(0);

/// With `auto`: the refresh of the screen the picture is on, looked at again
/// (`crate::screen::tick`).
pub(crate) fn look() {
    if cap_asked() != Some(None) {
        return;
    }
    let hz = crate::screen::refresh_hz();
    if AUTO_HZ.swap(hz, Relaxed) == hz {
        return;
    }
    let cap = if hz == 0 { 0.0 } else { under_refresh(f64::from(hz)) };
    AUTO_CAP.store(cap.to_bits(), Relaxed);
    if hz == 0 {
        tracing::warn!("frame cap: auto, but the screen's refresh is not known; no cap");
    } else {
        tracing::info!(
            refresh_hz = hz,
            cap = format_args!("{cap:.2}"),
            screen = crate::screen::name(crate::screen::current()),
            "frame cap: auto, just under the refresh of the screen the picture is on"
        );
    }
}

/// The cap in pictures shown a second (0: none).
fn cap_fps() -> f64 {
    match cap_asked() {
        None => 0.0,
        Some(Some(cap)) => cap,
        Some(None) => {
            if AUTO_HZ.load(Relaxed) == u32::MAX {
                look();
            }
            f64::from_bits(AUTO_CAP.load(Relaxed))
        }
    }
}

/// The cap over the pictures shown for each of the game's frames never holds
/// the game itself under this many a second.
const LEAST_GAME_FPS: f64 = 30.0;

/// The pictures a second the presents are really held to under `cap` (0:
/// none): more than the cap where that would leave the game too few frames.
fn held_at(cap: f64, shown_each: u32) -> f64 {
    if cap <= 0.0 { 0.0 } else { cap.max(LEAST_GAME_FPS * f64::from(shown_each.max(1))) }
}

/// The least time between the game's frames under `cap`, microseconds (0: none).
fn cap_interval_us(cap: f64, shown_each: u32) -> u32 {
    let held = held_at(cap, shown_each);
    if held <= 0.0 { 0 } else { (1_000_000.0 * f64::from(shown_each.max(1)) / held).round() as u32 }
}

/// Whether the cap is gone over by enough to say so (not a 119.88 Hz screen's
/// 120 at 4x, 29.97 frames of the game).
fn goes_over(cap: f64, shown_each: u32) -> bool {
    cap > 0.0 && held_at(cap, shown_each) > cap * 1.003
}

/// Says so, again when the count of pictures or the cap is another one.
fn say_where_it_goes_over(cap: f64, shown_each: u32) {
    static SAID: AtomicU64 = AtomicU64::new(0);
    if goes_over(cap, shown_each) {
        let this = u64::from(shown_each) << 32 | u64::from(cap.round() as u32);
        if SAID.swap(this, Relaxed) != this {
            tracing::warn!(
                "frame cap: {cap:.0} pictures a second with frame generation at {shown_each}x would leave the game {:.0} \
                 frames of its own a second; it is held to {LEAST_GAME_FPS:.0} instead, so up to {:.0} pictures are shown. \
                 A lower factor keeps the cap",
                cap / f64::from(shown_each.max(1)),
                held_at(cap, shown_each),
            );
        }
    }
}

/// Whether smooth pacing is asked for (`LARP_FRAME_PACING=smooth`, or the file's).
fn smooth_asked() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var("LARP_FRAME_PACING").is_ok_and(|v| v.trim().eq_ignore_ascii_case("smooth"));
        if on {
            tracing::info!("frame pacing: smooth, the game's frames held to the time they have lately taken");
        }
        on
    })
}

/// The pictures the screen shows for each of the game's frames now.
fn shown_each() -> u32 {
    if crate::dlssfg::running().is_some() { crate::dlssfg::generated_each() + 1 } else { 1 }
}

/// Smooth pacing's least time between the game's frames, microseconds (0: none yet).
static SMOOTH_US: AtomicU32 = AtomicU32::new(0);

/// The least time between the game's frames, microseconds (0: none).
fn frame_interval_us() -> u32 {
    cap_interval_us(cap_fps(), shown_each()).max(SMOOTH_US.load(Relaxed))
}

/// Smooth pacing's next limit, from the last limit `now` (0: none yet), the
/// 90th percentile `p90` of the recent frame times, and how many looks there
/// were: up at once when the frames are clearly slower (5 %), down 3 % every
/// fourth look while they keep to it; never slower than 20 frames a second.
fn smooth_next(now: u32, p90: u32, looks: u32) -> u32 {
    let next = if now == 0 || f64::from(p90) > f64::from(now) * 1.05 {
        (f64::from(p90) * 1.03) as u32
    } else if looks.is_multiple_of(4) && f64::from(p90) <= f64::from(now) * 1.01 {
        (f64::from(now) * 0.97) as u32
    } else {
        now
    };
    next.min(50_000)
}

/// A game frame took `gap` (between its presents): every 120 frames, the
/// last 120 (but loads and hitches over 250 ms) move the smooth limit.
fn frame_took(gap: Duration) {
    static RECENT: Mutex<(VecDeque<u32>, u32, u32)> = Mutex::new((VecDeque::new(), 0, 0));
    let us = gap.as_micros().min(u128::from(u32::MAX)) as u32;
    let mut recent = RECENT.lock().unwrap_or_else(|e| e.into_inner());
    if us <= 250_000 {
        if recent.0.len() == 120 {
            recent.0.pop_front();
        }
        recent.0.push_back(us);
    }
    recent.1 += 1;
    if recent.1 < 120 || recent.0.len() < 120 {
        return;
    }
    recent.1 = 0;
    recent.2 += 1;
    let looks = recent.2;
    let mut sorted: Vec<u32> = recent.0.iter().copied().collect();
    drop(recent);
    sorted.sort_unstable();
    let p90 = sorted[sorted.len() * 9 / 10];
    let now = SMOOTH_US.load(Relaxed);
    let next = smooth_next(now, p90, looks);
    if next != now {
        SMOOTH_US.store(next, Relaxed);
        tracing::debug!(interval_us = next, p90_us = p90, "frame pacing: the game's frames held to this");
    }
}

/// Before a present: waits until the cap (and smooth pacing) allows it.
/// `all_pictures`: the present is all of a game frame's pictures
/// (Streamline's or Skodar's swap chain with frame generation), else one
/// picture. `game_frame`: the present ends one of the game's frames (the
/// layer's own present of it, not a generated picture's).
pub(crate) fn pace(all_pictures: bool, game_frame: bool) {
    if cap_fps() <= 0.0 && !smooth_asked() {
        return;
    }
    let _zone = larp_tracy::zone!("frame cap: wait");
    static LAST_GAME: Mutex<Option<Instant>> = Mutex::new(None);
    if game_frame && smooth_asked() {
        let now = Instant::now();
        if let Some(last) = LAST_GAME.lock().unwrap_or_else(|e| e.into_inner()).replace(now) {
            frame_took(now - last);
        }
    }
    let frame = frame_interval_us();
    let interval = u64::from(if all_pictures { frame } else { frame / shown_each().max(1) });
    say_where_it_goes_over(cap_fps(), shown_each());
    if interval == 0 {
        return;
    }
    static NEXT: Mutex<Option<Instant>> = Mutex::new(None);
    let mut next = NEXT.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    let step = Duration::from_micros(interval);
    let due = match *next {
        // Behind by more than a step (a load, a hitch): start again from now.
        Some(due) if due + step > now => due,
        _ => now,
    };
    if due > now {
        let coarse = Duration::from_micros(1500);
        if due - now > coarse {
            std::thread::sleep(due - now - coarse);
        }
        while Instant::now() < due {
            std::hint::spin_loop();
        }
    }
    *next = Some(due + step);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_is_just_under_the_refresh() {
        assert!((under_refresh(240.0) - 224.0).abs() < 1e-9);
        assert!((under_refresh(144.0) - 138.24).abs() < 1e-9);
        assert!((under_refresh(120.0) - 116.0).abs() < 1e-9);
        assert!((under_refresh(60.0) - 59.0).abs() < 1e-9);
    }

    #[test]
    fn a_cap_never_holds_the_game_itself_under_30_frames() {
        // 60 with 4x picked in the menu, or `auto` after the window went from
        // a 165 Hz screen to a 60 Hz one: 15 frames of the game before.
        assert_eq!(held_at(60.0, 4), 120.0);
        assert_eq!(cap_interval_us(60.0, 4), 33_333);
        assert_eq!(cap_interval_us(under_refresh(60.0), 4), 33_333);
        assert!(goes_over(60.0, 4) && goes_over(118.0, 4));
        for cap in 30..=360 {
            for shown_each in 1..=6 {
                let us = cap_interval_us(f64::from(cap), shown_each);
                assert!((1..=33_333).contains(&us), "{cap} at {shown_each}x: {us}");
                // Where the game keeps 30, the cap is kept (to a microsecond).
                if cap >= 30 * shown_each {
                    let shown = 1e6 * f64::from(shown_each) / f64::from(us);
                    assert!((shown / f64::from(cap) - 1.0).abs() < 0.001, "{cap} at {shown_each}x shows {shown}");
                    assert!(!goes_over(f64::from(cap), shown_each));
                }
            }
        }
        // (29.97: a 119.88 Hz screen's 120.)
        assert!(!goes_over(119.88, 4));
        assert_eq!((cap_interval_us(0.0, 4), goes_over(0.0, 4)), (0, false));
    }

    #[test]
    fn cap_texts() {
        assert_eq!(parse_cap("off"), Ok(None));
        assert_eq!(parse_cap(""), Ok(None));
        assert_eq!(parse_cap(" Auto "), Ok(Some(None)));
        assert_eq!(parse_cap("141"), Ok(Some(Some(141.0))));
        assert_eq!(parse_cap("10"), Err(()));
        assert_eq!(parse_cap("fast"), Err(()));
    }

    #[test]
    fn smooth_limit_rises_at_once_and_falls_slowly() {
        // First look: the 90th percentile and 3 %.
        assert_eq!(smooth_next(0, 20_000, 1), 20_600);
        // Clearly slower frames: up at once.
        assert_eq!(smooth_next(20_000, 22_000, 2), 22_660);
        // Keeping to it: down 3 % only every fourth look.
        assert_eq!(smooth_next(20_000, 19_000, 3), 20_000);
        assert_eq!(smooth_next(20_000, 19_000, 4), 19_400);
        // Never slower than 20 frames a second.
        assert_eq!(smooth_next(0, 80_000, 1), 50_000);
    }
}
