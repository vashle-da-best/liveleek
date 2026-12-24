//! HDR10 presentation (`LARP_HDR=1`): queries the HDR luminance of the screen
//! the picture is on (`crate::screen`) via `IDXGIOutput6::GetDesc1` for
//! `XDisplayTryEnableHdrMode`, again when the window goes to another screen or
//! Windows says its screens changed ([`look`]), and configures
//! the swap chain color space (`DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020`).
//!
//! Ported from Darner (`host/hdr.rs`, GPL-3.0-or-later).

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
    DXGI_FORMAT, DXGI_FORMAT_R10G10B10A2_UNORM,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIFactory1, IDXGIOutput6, IDXGISwapChain3,
};
use windows::core::Interface;

static HDR_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Whether HDR10 output was opted in via `LARP_HDR=1`.
pub fn hdr_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("LARP_HDR").is_ok_and(|v| asked_on(&v))
            || std::env::var("DARNER_HDR").is_ok_and(|v| asked_on(&v))
    })
}

/// Whether a `LARP_HDR` value asks for HDR10: `1`, the spaces around it
/// left out (a cmd line's `set LARP_HDR=1 && ...` leaves `1 `, which kept
/// HDR off with nothing said), as `LARP_HDR_PAPER_WHITE` is read.
fn asked_on(value: &str) -> bool {
    value.trim() == "1"
}

#[cfg(test)]
mod tests {
    use super::*;

    const HDR: i32 = DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020.0;

    fn output(monitor: isize, colour_space: i32, max: f32) -> Output {
        Output { monitor, colour_space, nits: [0.01, max, max / 2.0] }
    }

    #[test]
    fn the_windows_own_screen_is_asked_not_the_first() {
        let both = [output(10, 0, 270.0), output(20, HDR, 1000.0)];
        assert_eq!(pick(&both, 20).and_then(|o| info_of(o, None)), Some([0.01, 1000.0, 500.0]));
        assert_eq!(pick(&both, 10).and_then(|o| info_of(o, None)), None, "the first screen is in SDR");
        assert_eq!(pick(&both, 30), None, "of two, neither is guessed");
        assert_eq!(pick(&both[1..], 30), Some(both[1]));
        assert_eq!(pick(&[], 30), None);
    }

    #[test]
    fn a_screens_nits_are_made_usable_and_the_peak_can_be_set() {
        assert_eq!(info_of(output(1, HDR, 0.0), None), Some([0.01, 1000.0, 1000.0]));
        let bad = Output { monitor: 1, colour_space: HDR, nits: [f32::NAN, f32::INFINITY, 400.0] };
        assert_eq!(info_of(bad, None), Some([0.001, 1000.0, 400.0]));
        assert_eq!(info_of(output(1, HDR, 1000.0), Some(400.0)), Some([0.01, 400.0, 400.0]));
    }

    #[test]
    fn a_change_the_title_does_not_know_of_is_told_once_a_picture_shows() {
        assert!(differs(true, false, true).unwrap().contains("still draws HDR"));
        assert!(differs(false, true, true).unwrap().contains("still draws SDR"));
        // A start asks the screen the launcher names, not the one last played on.
        for told in [true, false] {
            assert!(differs(told, !told, true).unwrap().contains("choose this screen as the display in the launcher"));
        }
        for (told, screen, shown) in [(true, true, true), (false, false, true), (false, true, false)] {
            assert_eq!(differs(told, screen, shown), None);
        }
    }

    /// Only questions to Windows, on whatever screens this machine has.
    #[test]
    fn the_screens_of_this_machine_are_listed_by_their_monitors() {
        // SAFETY: plain object creation.
        let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else { return };
        let all = outputs(&factory);
        for o in &all {
            println!("{} {o:?}", crate::screen::name(windows::Win32::Graphics::Gdi::HMONITOR(o.monitor as *mut _)));
        }
        let on = crate::screen::current().0 as isize;
        if !all.is_empty() {
            assert!(pick(&all, on).is_some(), "the screen a window would be on is among them");
        }
        assert!(display_info().is_none() || hdr_enabled());
    }

    #[test]
    fn hdr_is_asked_for_by_1_with_spaces_around_it() {
        // `set LARP_HDR=1 && larp.exe ...` in cmd leaves `1 `.
        for v in ["1", "1 ", " 1", "\t1\r\n"] {
            assert!(asked_on(v), "{v:?} asks for HDR");
        }
        for v in ["", "0", " 0 ", "10", "on"] {
            assert!(!asked_on(v), "{v:?} does not");
        }
    }
}

/// Whether the swap chain is currently presenting in HDR10 (PQ / BT.2020).
pub fn hdr_active() -> bool {
    HDR_ACTIVE.load(Ordering::Relaxed)
}

/// SDR UI paper white brightness in nits on an HDR10 output (`LARP_HDR_PAPER_WHITE`, 80..=500, default 150).
pub fn paper_white() -> f32 {
    static NITS: OnceLock<f32> = OnceLock::new();
    *NITS.get_or_init(|| {
        std::env::var("LARP_HDR_PAPER_WHITE")
            .or_else(|_| std::env::var("DARNER_HDR_PAPER_WHITE"))
            .ok()
            .and_then(|s| s.trim().parse::<f32>().ok())
            .filter(|v| v.is_finite())
            .unwrap_or(150.0)
            .clamp(80.0, 500.0)
    })
}

/// What Windows says of a screen, as far as it matters here.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Output {
    /// Its `HMONITOR`.
    monitor: isize,
    colour_space: i32,
    /// Darkest, brightest, and brightest over the whole screen, nits.
    nits: [f32; 3],
}

/// The screens of every card, as Windows has them now.
fn outputs(factory: &IDXGIFactory1) -> Vec<Output> {
    let mut all = Vec::new();
    // SAFETY: plain queries of a live factory and what it lists.
    unsafe {
        for a in 0.. {
            let Ok(adapter) = factory.EnumAdapters1(a) else { break };
            for o in 0.. {
                let Ok(output) = adapter.EnumOutputs(o) else { break };
                let Ok(d) = output.cast::<IDXGIOutput6>().and_then(|o| o.GetDesc1()) else { continue };
                all.push(Output {
                    monitor: d.Monitor.0 as isize,
                    colour_space: d.ColorSpace.0,
                    nits: [d.MinLuminance, d.MaxLuminance, d.MaxFullFrameLuminance],
                });
            }
        }
    }
    all
}

/// The one of `outputs` that is `monitor`; the only one there is, if Windows
/// gave it another handle.
fn pick(outputs: &[Output], monitor: isize) -> Option<Output> {
    outputs.iter().find(|o| o.monitor == monitor).or(match outputs {
        [only] => Some(only),
        _ => None,
    }).copied()
}

/// The luminance the title is told for a screen, if it is in HDR;
/// `brightest`: `LARP_HDR_MAX_NITS`.
fn info_of(output: Output, brightest: Option<f32>) -> Option<[f32; 3]> {
    if output.colour_space != DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020.0 {
        return None;
    }
    let [min, max, max_full] = output.nits;
    let min = if min > 0.0 && min.is_finite() { min } else { 0.001 };
    let mut max = if max > 100.0 && max.is_finite() { max } else { 1000.0 };
    let mut max_full = if max_full > 100.0 && max_full.is_finite() { max_full } else { max };
    if let Some(m) = brightest {
        max = m;
        max_full = max_full.min(m);
    }
    Some([min, max, max_full])
}

fn brightest_asked() -> Option<f32> {
    std::env::var("LARP_HDR_MAX_NITS")
        .or_else(|_| std::env::var("DARNER_HDR_MAX_NITS"))
        .ok()
        .and_then(|v| v.trim().parse::<f32>().ok())
        .map(|n| n.clamp(200.0, 10_000.0))
}

/// The screen as last looked at: its `HMONITOR`, and [`info_of`] it.
static LAST: Mutex<Option<(isize, Option<[f32; 3]>)>> = Mutex::new(None);
/// Whether the title was last answered that HDR is on: what it draws, and so
/// what the swap chain's 10-bit picture holds, whatever the screen does later.
static TOLD: AtomicBool = AtomicBool::new(false);
/// The swap chain's colours are to be set again.
static AGAIN: AtomicBool = AtomicBool::new(false);

/// Looks at the screen the picture is on again if it is another one or Windows
/// says its screens changed (once a second, `crate::screen::tick`; asked for by
/// the title the first time). Nothing without `LARP_HDR=1`.
pub(crate) fn look() {
    if !hdr_enabled() {
        return;
    }
    thread_local! {
        /// A factory lists the screens as they were when it was made, and says
        /// whether that still holds.
        static FACTORY: RefCell<Option<IDXGIFactory1>> = const { RefCell::new(None) };
    }
    FACTORY.with_borrow_mut(|factory| {
        let monitor = crate::screen::current();
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: a live factory.
        let current = factory.as_ref().is_some_and(|f| unsafe { f.IsCurrent() }.as_bool());
        if current && last.is_some_and(|(seen, _)| seen == monitor.0 as isize) {
            return;
        }
        // SAFETY: plain object creation.
        *factory = unsafe { CreateDXGIFactory1() }.ok();
        let found = factory.as_ref().and_then(|f| pick(&outputs(f), monitor.0 as isize));
        let info = found.and_then(|o| info_of(o, brightest_asked()));
        let now = (monitor.0 as isize, info);
        if last.replace(now) == Some(now) {
            return;
        }
        drop(last);
        let screen = crate::screen::name(monitor);
        match (found, info) {
            (None, _) => tracing::warn!(screen, "HDR: Windows does not say what this screen shows; taken as SDR"),
            (Some(o), None) => {
                tracing::warn!(screen, color_space = o.colour_space, "HDR: the screen the picture is on is not in HDR mode; SDR");
            }
            (Some(_), Some([min, max, full])) => {
                tracing::info!(screen, min_nits = min, max_nits = max, max_full_nits = full, "HDR: the screen the picture is on is in HDR mode");
            }
        }
        if let Some(line) = differs(TOLD.load(Ordering::Relaxed), info.is_some(), crate::host::shown_window() != 0) {
            tracing::warn!("{line}");
        }
        AGAIN.store(true, Ordering::Release);
    });
}

/// What to say where the title draws other than the screen now shows; nothing
/// before a picture was shown.
fn differs(told: bool, screen: bool, shown: bool) -> Option<&'static str> {
    match (shown, told, screen) {
        (true, true, false) => Some(
            "HDR: the title still draws HDR and Windows brings it down to this screen; it draws SDR when it next asks. To make sure, choose this screen as the display in the launcher (LARP_SCREEN) and start again",
        ),
        (true, false, true) => Some("HDR: the title still draws SDR; it draws HDR when it next asks. To make sure, choose this screen as the display in the launcher (LARP_SCREEN) and start again"),
        _ => None,
    }
}

/// The answer to the title's question for HDR: the luminance
/// `[min, max, max_full_frame]` in nits of the screen the picture is on, when
/// `LARP_HDR=1` and that screen is in HDR mode.
pub fn display_info() -> Option<[f32; 3]> {
    let last = || LAST.lock().unwrap_or_else(|e| e.into_inner()).map(|(_, info)| info);
    let info = last().or_else(|| {
        look();
        last()
    });
    let info = info.flatten();
    if TOLD.swap(info.is_some(), Ordering::Relaxed) != info.is_some() {
        AGAIN.store(true, Ordering::Release);
    }
    info
}

/// Whether the swap chain's colours are to be set again ([`apply_swap_chain`]);
/// once for each time.
pub(crate) fn again() -> bool {
    AGAIN.load(Ordering::Relaxed) && AGAIN.swap(false, Ordering::AcqRel)
}

/// Configures the swap chain color space for HDR10 when the title was told HDR
/// is on ([`display_info`]) and the back buffer is 10-bit
/// (`DXGI_FORMAT_R10G10B10A2_UNORM`).
pub(crate) fn apply_swap_chain(swap_chain: &IDXGISwapChain3, format: DXGI_FORMAT) {
    let want_hdr = TOLD.load(Ordering::Relaxed) && format == DXGI_FORMAT_R10G10B10A2_UNORM;
    let cs = if want_hdr {
        DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020
    } else {
        DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709
    };
    let ok = unsafe { swap_chain.SetColorSpace1(cs) }.is_ok();
    HDR_ACTIVE.store(want_hdr && ok, Ordering::Relaxed);
    if want_hdr {
        if ok {
            tracing::info!("swap chain: HDR10 (DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020) active");
        } else {
            tracing::warn!("swap chain: SetColorSpace1(HDR10) failed; presenting SDR");
        }
    }
}
