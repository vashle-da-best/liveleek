//! The screen the picture is on, for what depends on it: whether it is in HDR
//! (`crate::hdr`) and its refresh rate (`crate::framecap`'s `auto`).
//!
//! Once there is a swap chain that is the screen its window is on, or on for
//! the most part. The launcher moves the window to the screen chosen in it
//! only after the window has appeared, and the title asks about HDR before:
//! until then it is the screen `LARP_SCREEN` names (as Windows does,
//! `\\.\DISPLAY2`), else the one any window of ours is on, else the primary.
//!
//! The thread that watches for stalls looks once a second ([`tick`]), so that
//! a window moved to another screen, or a screen changed in Windows, is
//! noticed. Nothing is asked when neither HDR nor `auto` is on.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplayMonitors, EnumDisplaySettingsW, GetMonitorInfoW, HDC, HMONITOR,
    MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, MONITORINFOEXW, MonitorFromPoint, MonitorFromWindow,
};

/// Ticks of the stall watcher (100 ms each) between two looks.
const EVERY_TICKS: u32 = 10;

/// The name Windows gives a screen (`\\.\DISPLAY1`), ended by a zero.
fn device_of(monitor: HMONITOR) -> Option<[u16; 32]> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: a structure of the size it names.
    unsafe { GetMonitorInfoW(monitor, (&raw mut info).cast()) }.as_bool().then_some(info.szDevice)
}

/// A device name as text, up to its zero.
fn name_of(device: &[u16]) -> String {
    let end = device.iter().position(|&c| c == 0).unwrap_or(device.len());
    String::from_utf16_lossy(&device[..end])
}

/// Whether `asked` names the screen `device`: as Windows writes it, or without
/// the `\\.\` before it; in any case.
fn names(asked: &str, device: &str) -> bool {
    let bare = |s: &str| s.trim().trim_start_matches(r"\\.\").to_ascii_lowercase();
    !bare(asked).is_empty() && bare(asked) == bare(device)
}

/// The screen named `asked`, if there is one.
fn named(asked: &str) -> Option<HMONITOR> {
    unsafe extern "system" fn visit(monitor: HMONITOR, _: HDC, _: *mut RECT, all: LPARAM) -> windows::core::BOOL {
        // SAFETY: the list the call below hands in, which outlives it.
        unsafe { &mut *(all.0 as *mut Vec<HMONITOR>) }.push(monitor);
        true.into()
    }
    let mut all: Vec<HMONITOR> = Vec::new();
    // SAFETY: the callback only writes `all`, which outlives the call.
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(visit), LPARAM(&raw mut all as isize)) };
    all.into_iter().find(|&m| device_of(m).is_some_and(|d| names(asked, &name_of(&d))))
}

/// `LARP_SCREEN`, read once; none when unset or empty.
fn asked() -> Option<&'static str> {
    static ASKED: OnceLock<Option<String>> = OnceLock::new();
    ASKED
        .get_or_init(|| {
            let value = std::env::var("LARP_SCREEN").ok().map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())?;
            match named(&value) {
                Some(_) => tracing::info!(screen = value, "screen: until the window is shown, this one is asked (LARP_SCREEN)"),
                None => tracing::warn!(screen = value, "screen: none has this name (LARP_SCREEN)"),
            }
            Some(value)
        })
        .as_deref()
}

/// The screen the picture is on, or will be on.
pub(crate) fn current() -> HMONITOR {
    let on = |window: HWND| {
        // SAFETY: a plain query; any handle is taken.
        unsafe { MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST) }
    };
    let shown = crate::host::shown_window();
    if shown != 0 {
        return on(HWND(shown as *mut _));
    }
    if let Some(monitor) = asked().and_then(named) {
        return monitor;
    }
    match crate::host::title_window() {
        Some(window) => on(window),
        // SAFETY: a plain query.
        None => unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) },
    }
}

/// The name of a screen, for the log.
pub(crate) fn name(monitor: HMONITOR) -> String {
    device_of(monitor).map_or_else(|| "a screen without a name".into(), |d| name_of(&d))
}

/// The refresh rate of the screen the picture is on, Hz (0: not known).
pub(crate) fn refresh_hz() -> u32 {
    let device = device_of(current());
    let mut mode = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
    // No name: the primary screen's settings.
    let name = device.as_ref().map_or(windows::core::PCWSTR::null(), |d| windows::core::PCWSTR(d.as_ptr()));
    // SAFETY: a structure of the size it names; a name ended by a zero that
    // outlives the call, or none.
    let ok = unsafe { EnumDisplaySettingsW(name, ENUM_CURRENT_SETTINGS, &mut mode) };
    // (0 and 1 are "the hardware's default".)
    if ok.as_bool() && mode.dmDisplayFrequency > 1 { mode.dmDisplayFrequency } else { 0 }
}

/// From the thread that watches for stalls, every 100 ms.
pub(crate) fn tick() {
    static TICKS: AtomicU32 = AtomicU32::new(0);
    if TICKS.fetch_add(1, Relaxed) % EVERY_TICKS != EVERY_TICKS - 1 {
        return;
    }
    crate::hdr::look();
    crate::framecap::look();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_screen_is_named_as_windows_writes_it_or_without_the_prefix() {
        for asked in [r"\\.\DISPLAY2", " \\\\.\\display2 ", "DISPLAY2", "display2"] {
            assert!(names(asked, r"\\.\DISPLAY2"), "{asked}");
        }
        for asked in ["", r"\\.\", "Primary", "DISPLAY", r"\\.\DISPLAY21"] {
            assert!(!names(asked, r"\\.\DISPLAY2"), "{asked}");
        }
        let mut device = [0u16; 32];
        device[..12].copy_from_slice(&r"\\.\DISPLAY2".encode_utf16().collect::<Vec<_>>());
        assert_eq!(name_of(&device), r"\\.\DISPLAY2");
    }

    /// On this machine's own screens, if it has any: only questions.
    #[test]
    fn each_screen_of_this_machine_is_found_by_its_name() {
        // SAFETY: a plain query.
        let primary = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
        let Some(device) = device_of(primary) else { return };
        assert_eq!(named(&name_of(&device)), Some(primary));
        assert!(named("DISPLAY987").is_none());
        println!("{} at {} Hz", name(primary), refresh_hz());
    }
}
