//! The process's DPI awareness, declared at the start.
//!
//! `larp.exe` carries no application manifest, so Windows took the process
//! for one that knows nothing of display scaling. On a display set to 125%
//! it was told a monitor of 2752x1152 for one of 3440x1440, and Windows
//! scaled its window. The host worked round that call by call (`larp-gpu`'s
//! `PerMonitorDpiAwareness`); the title's own window, the pointer positions
//! it is sent and what a mod asks Windows about the window stayed scaled.
//!
//! Microsoft, "Setting the default DPI awareness for a process": a process
//! should state its awareness. The manifest is the recommended way and
//! `SetProcessDpiAwarenessContext` the supported other, to be called before
//! any window is made and before any call that depends on the awareness.
//! It is the call here, first in `main`, and not the manifest, so that one
//! switch takes it back: `LARP_DPI_AWARE=0`.
//!
//! Why in 1.3.57: PresentMon over a drive of 22 December 2026 (1.3.56, a
//! 3440x1440 display at 125%) showed every present shown through the
//! desktop compositor ("Composed: Flip"), with tearing asked for and not in
//! effect. Whether the scaled window is the cause is not proven; this
//! removes it as one, and it is what Microsoft asks of a program either way.

/// What [`declare`] did.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Declared {
    /// Per-monitor aware (version 2) from here on.
    PerMonitor,
    /// Windows refused, with its error: the awareness was set before us (a
    /// compatibility setting on the program file).
    AlreadySet(u32),
    /// `LARP_DPI_AWARE=0`.
    SwitchedOff,
    /// Under Wine, where nothing was measured; `LARP_DPI_AWARE=1` declares
    /// it there too.
    Wine,
}

/// What `LARP_DPI_AWARE` asks for: `Some(true)` to declare, `Some(false)`
/// not to; `None` when unset or not understood.
fn asked(value: Option<&str>) -> Option<bool> {
    match value?.trim().to_ascii_lowercase().as_str() {
        "1" | "on" | "true" => Some(true),
        "0" | "off" | "false" => Some(false),
        _ => None,
    }
}

/// Why nothing is declared, if so: the switch says no, or we run under Wine
/// and the switch does not say yes.
fn left_alone(asked: Option<bool>, wine: bool) -> Option<Declared> {
    match asked {
        Some(false) => Some(Declared::SwitchedOff),
        Some(true) => None,
        None if wine => Some(Declared::Wine),
        None => None,
    }
}

/// Declares the process per-monitor DPI aware. Called first in `main`:
/// no window exists and nothing has asked Windows for a size yet.
#[cfg(windows)]
pub(crate) fn declare() -> Declared {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn SetProcessDpiAwarenessContext(context: isize) -> i32;
    }
    /// `DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2`.
    const PER_MONITOR_V2: isize = -4;
    let value = std::env::var("LARP_DPI_AWARE").ok();
    if let Some(why) = left_alone(asked(value.as_deref()), larp_gpu::on_wine()) {
        return why;
    }
    // SAFETY: a plain call that changes how Windows scales this process's
    // windows from here on; none exists yet.
    if unsafe { SetProcessDpiAwarenessContext(PER_MONITOR_V2) } != 0 {
        Declared::PerMonitor
    } else {
        // SAFETY: this thread's last error, set by the call above.
        Declared::AlreadySet(unsafe { windows_sys::Win32::Foundation::GetLastError() })
    }
}

#[cfg(not(windows))]
pub(crate) fn declare() -> Declared {
    Declared::SwitchedOff
}

/// The awareness this thread runs with: 0 none, 1 the system's DPI, 2 each
/// monitor's; -1 if Windows does not say.
#[cfg(windows)]
fn awareness_now() -> i32 {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetThreadDpiAwarenessContext() -> isize;
        fn GetAwarenessFromDpiAwarenessContext(context: isize) -> i32;
    }
    // SAFETY: plain queries of this thread.
    unsafe { GetAwarenessFromDpiAwarenessContext(GetThreadDpiAwarenessContext()) }
}

#[cfg(not(windows))]
fn awareness_now() -> i32 {
    -1
}

/// Says what [`declare`] did, once the log is open.
pub(crate) fn say(declared: Declared) {
    let awareness = awareness_now();
    match declared {
        Declared::PerMonitor => tracing::info!(
            awareness,
            "display scaling: the process declared itself aware of each monitor's DPI, so its windows are in the monitor's own pixels and Windows does not scale them (LARP_DPI_AWARE=0 leaves it undeclared, as before 1.3.57)"
        ),
        Declared::AlreadySet(error) => tracing::info!(
            awareness,
            error,
            "display scaling: the process's DPI awareness was set before its start (a compatibility setting on the program file); left as it is"
        ),
        Declared::SwitchedOff => tracing::info!(
            awareness,
            "display scaling: the process declares no DPI awareness (LARP_DPI_AWARE=0); on a scaled display Windows scales its windows"
        ),
        Declared::Wine => tracing::info!(
            awareness,
            "display scaling: under Wine the process declares no DPI awareness (LARP_DPI_AWARE=1 declares it)"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::{Declared, asked, left_alone};

    #[test]
    fn the_switch_reads_on_and_off_and_nothing_else() {
        assert_eq!(asked(None), None);
        assert_eq!(asked(Some("")), None);
        assert_eq!(asked(Some("auto")), None);
        for on in ["1", "on", "TRUE", " 1 "] {
            assert_eq!(asked(Some(on)), Some(true), "{on:?}");
        }
        for off in ["0", "off", "False", " 0 "] {
            assert_eq!(asked(Some(off)), Some(false), "{off:?}");
        }
    }

    #[test]
    fn declared_by_default_except_under_wine_or_when_switched_off() {
        assert_eq!(left_alone(None, false), None);
        assert_eq!(left_alone(None, true), Some(Declared::Wine));
        assert_eq!(left_alone(Some(true), true), None);
        assert_eq!(left_alone(Some(true), false), None);
        assert_eq!(left_alone(Some(false), false), Some(Declared::SwitchedOff));
        assert_eq!(left_alone(Some(false), true), Some(Declared::SwitchedOff));
    }
}
