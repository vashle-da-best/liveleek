//! Which windows of other programs lie over the picture's window.
//!
//! PresentMon over a drive of 22 December 2026 (1.3.56) showed every
//! present of the run shown through the desktop compositor ("Composed:
//! Flip"), although the window covered its monitor and tearing was asked
//! for. Another program had always-on-top windows open on that monitor
//! when the desktop was looked at afterwards. Whether one lay over the
//! picture during the run is in no log. This module says it, so that the
//! next log answers that without a recording.
//!
//! Looked at every [`EVERY_TICKS`] ticks of the stall watcher's thread
//! (never a frame's thread), only while the picture's window is the
//! foreground window, and said when the programs over it change. The walk
//! goes up from our window with `GetWindow(GW_HWNDPREV)`, "the window above
//! the specified window in the Z order" (Microsoft, `GetWindow`), for a
//! bounded number of steps: the order can change under the walk, which
//! costs a wrong line that the next look puts right.
//!
//! `LARP_BORDERLESS_TOPMOST=1` (`crate::host`) puts a borderless picture
//! above such windows while it is the active one.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};

/// Ticks of the stall watcher (100 ms each) between two looks.
const EVERY_TICKS: u32 = 50;
/// The most windows above ours that one look visits.
const MAX_STEPS: u32 = 512;
/// The most lines of a run.
const MAX_LINES: u32 = 40;
/// The most windows one line names.
const NAMED: usize = 8;

/// A Win32 `RECT`.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

/// A window of another program over the picture.
#[derive(Clone, PartialEq, Eq, Debug)]
struct Over {
    /// Its program's file name, or `process <id>` when Windows does not
    /// give it.
    program: String,
    class: String,
    /// The part of the picture it lies over: its size, and where it starts
    /// from the picture's top left.
    width: i32,
    height: i32,
    x: i32,
    y: i32,
    topmost: bool,
    layered: bool,
    click_through: bool,
}

/// The part `a` and `b` share, if it has any area.
fn overlap(a: Rect, b: Rect) -> Option<Rect> {
    let shared = Rect {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    };
    (shared.right > shared.left && shared.bottom > shared.top).then_some(shared)
}

/// The file's name of a path: a log names no folder of the user's.
fn file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

/// What stands for a set of windows when telling whether it changed: the
/// programs, their window classes and kinds, in any order. Not their
/// places, which a window that animates changes every look. Never
/// [`NEVER_SAID`].
fn signature(over: &[Over]) -> u64 {
    let mut keys: Vec<(&str, &str, bool, bool, bool)> = over
        .iter()
        .map(|o| (o.program.as_str(), o.class.as_str(), o.topmost, o.layered, o.click_through))
        .collect();
    keys.sort_unstable();
    keys.dedup();
    // FNV-1a over the keys' bytes.
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut eat = |bytes: &[u8]| {
        for &b in bytes {
            hash = (hash ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    for (program, class, topmost, layered, click_through) in keys {
        eat(program.as_bytes());
        eat(&[0]);
        eat(class.as_bytes());
        eat(&[0, u8::from(topmost), u8::from(layered), u8::from(click_through)]);
    }
    hash & (u64::MAX >> 1)
}

/// The line's text for the windows over the picture, in the order found: the
/// nearest above the picture first.
fn text(over: &[Over]) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    for (i, o) in over.iter().take(NAMED).enumerate() {
        if i > 0 {
            out.push_str("; ");
        }
        let _ = write!(out, "{} covers {}x{} at {},{}", o.program, o.width, o.height, o.x, o.y);
        let kinds: Vec<&str> = [
            (o.topmost, "always on top"),
            (o.layered, "layered"),
            (o.click_through, "click-through"),
        ]
        .into_iter()
        .filter_map(|(is, name)| is.then_some(name))
        .collect();
        let _ = write!(out, " ({}{}class {})", kinds.join(", "), if kinds.is_empty() { "" } else { "; " }, o.class);
    }
    if over.len() > NAMED {
        let _ = write!(out, "; and {} more", over.len() - NAMED);
    }
    out
}

#[link(name = "user32")]
unsafe extern "system" {
    fn GetForegroundWindow() -> isize;
    fn GetWindow(window: isize, command: u32) -> isize;
    fn IsWindowVisible(window: isize) -> i32;
    fn GetWindowRect(window: isize, rect: *mut Rect) -> i32;
    fn GetWindowLongPtrW(window: isize, index: i32) -> isize;
    fn GetWindowThreadProcessId(window: isize, process: *mut u32) -> u32;
    fn GetClassNameW(window: isize, name: *mut u16, max: i32) -> i32;
    fn SetThreadDpiAwarenessContext(context: isize) -> isize;
}

#[link(name = "dwmapi")]
unsafe extern "system" {
    fn DwmGetWindowAttribute(window: isize, attribute: u32, value: *mut std::ffi::c_void, size: u32) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn OpenProcess(access: u32, inherit: i32, process: u32) -> isize;
    fn QueryFullProcessImageNameW(process: isize, flags: u32, name: *mut u16, size: *mut u32) -> i32;
    fn CloseHandle(handle: isize) -> i32;
    fn GetCurrentProcessId() -> u32;
}

/// The file name of process `id`'s program.
fn program_of(id: u32) -> String {
    /// `PROCESS_QUERY_LIMITED_INFORMATION`.
    const QUERY_LIMITED: u32 = 0x1000;
    let mut name = [0u16; 520];
    let mut len = name.len() as u32;
    // SAFETY: a handle that only allows asking the process's name, closed
    // here; `name` and `len` are locals of the sizes given.
    let read = unsafe {
        let process = OpenProcess(QUERY_LIMITED, 0, id);
        if process == 0 {
            false
        } else {
            let read = QueryFullProcessImageNameW(process, 0, name.as_mut_ptr(), &mut len) != 0;
            CloseHandle(process);
            read
        }
    };
    if !read {
        return format!("process {id}");
    }
    let path = String::from_utf16_lossy(&name[..(len as usize).min(name.len())]);
    file_name(&path).to_owned()
}

/// `window` as a window over the picture at `picture`, if it is one:
/// visible, not cloaked, another process's, and over some of the picture.
fn over(window: isize, me: u32, picture: Rect) -> Option<Over> {
    /// `DWMWA_CLOAKED`.
    const CLOAKED: u32 = 14;
    /// `GWL_EXSTYLE`.
    const EX_STYLE: i32 = -20;
    const WS_EX_TOPMOST: isize = 0x8;
    const WS_EX_TRANSPARENT: isize = 0x20;
    const WS_EX_LAYERED: isize = 0x8_0000;
    // SAFETY: plain queries of a window that may be gone, which only fails
    // them; every out value is a local of the size given.
    unsafe {
        if IsWindowVisible(window) == 0 {
            return None;
        }
        let mut cloaked = 0u32;
        if DwmGetWindowAttribute(window, CLOAKED, (&raw mut cloaked).cast(), 4) >= 0 && cloaked != 0 {
            return None;
        }
        let mut process = 0u32;
        if GetWindowThreadProcessId(window, &mut process) == 0 || process == 0 || process == me {
            return None;
        }
        let mut rect = Rect::default();
        if GetWindowRect(window, &mut rect) == 0 {
            return None;
        }
        let shared = overlap(picture, rect)?;
        let ex_style = GetWindowLongPtrW(window, EX_STYLE);
        let mut class = [0u16; 96];
        let len = GetClassNameW(window, class.as_mut_ptr(), class.len() as i32).clamp(0, class.len() as i32);
        Some(Over {
            program: program_of(process),
            class: String::from_utf16_lossy(&class[..len as usize]),
            width: shared.right - shared.left,
            height: shared.bottom - shared.top,
            x: shared.left - picture.left,
            y: shared.top - picture.top,
            topmost: ex_style & WS_EX_TOPMOST != 0,
            layered: ex_style & WS_EX_LAYERED != 0,
            click_through: ex_style & WS_EX_TRANSPARENT != 0,
        })
    }
}

/// The windows of other programs over window `ours`, topmost last as the
/// walk finds them; `None` while `ours` is not the foreground window (any
/// window may be over one that is not in use) or its place is not known.
fn windows_over(ours: isize) -> Option<Vec<Over>> {
    /// `GW_HWNDPREV`.
    const ABOVE: u32 = 3;
    /// `DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2`.
    const PER_MONITOR: isize = -4;
    // SAFETY: plain queries; the thread's DPI context is put back as it was.
    unsafe {
        if GetForegroundWindow() != ours {
            return None;
        }
        // Every place in the monitor's own pixels, whatever the process
        // declared of itself.
        let was = SetThreadDpiAwarenessContext(PER_MONITOR);
        let mut picture = Rect::default();
        let known = GetWindowRect(ours, &mut picture) != 0;
        let mut found = Vec::new();
        if known {
            let me = GetCurrentProcessId();
            let mut window = GetWindow(ours, ABOVE);
            let mut steps = 0;
            while window != 0 && steps < MAX_STEPS {
                steps += 1;
                found.extend(over(window, me, picture));
                window = GetWindow(window, ABOVE);
            }
        }
        if was != 0 {
            SetThreadDpiAwarenessContext(was);
        }
        known.then_some(found)
    }
}

/// No set of windows said yet ([`signature`] never gives it).
const NEVER_SAID: u64 = u64::MAX;

/// One tick of the stall watcher's thread: every [`EVERY_TICKS`] of them,
/// looks at what lies over the picture and says it if it changed.
pub(crate) fn tick() {
    static TICKS: AtomicU32 = AtomicU32::new(0);
    static SAID: AtomicU64 = AtomicU64::new(NEVER_SAID);
    static LINES: AtomicU32 = AtomicU32::new(0);
    if TICKS.fetch_add(1, Relaxed) % EVERY_TICKS != EVERY_TICKS - 1 {
        return;
    }
    let ours = crate::host::shown_window();
    if ours == 0 {
        return;
    }
    let Some(found) = windows_over(ours as isize) else { return };
    let now = signature(&found);
    if SAID.swap(now, Relaxed) == now || LINES.fetch_add(1, Relaxed) >= MAX_LINES {
        return;
    }
    if found.is_empty() {
        tracing::info!(
            "windows over the picture: none of another program's (looked at every 5 s while the picture's window is in front; said when it changes)"
        );
    } else {
        tracing::info!(
            count = found.len(),
            "windows over the picture: {} (another program's window over the picture; LARP_BORDERLESS_TOPMOST=1 keeps a borderless picture above them while it is in front)",
            text(&found)
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{NEVER_SAID, Over, Rect, file_name, overlap, signature, text};

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> Rect {
        Rect { left, top, right, bottom }
    }

    fn strip() -> Over {
        Over {
            program: "Strip.exe".into(),
            class: "Strip.Overlay".into(),
            width: 3440,
            height: 137,
            x: 0,
            y: 1303,
            topmost: true,
            layered: true,
            click_through: true,
        }
    }

    #[test]
    fn only_a_shared_area_is_an_overlap() {
        let picture = rect(0, 0, 3440, 1440);
        assert_eq!(overlap(picture, rect(0, 1303, 3440, 1440)), Some(rect(0, 1303, 3440, 1440)));
        assert_eq!(overlap(picture, rect(-100, -100, 50, 60)), Some(rect(0, 0, 50, 60)));
        // Another monitor's window, one that only touches an edge, and one of no size.
        assert_eq!(overlap(picture, rect(3440, 195, 5360, 1275)), None);
        assert_eq!(overlap(picture, rect(0, 1440, 3440, 1500)), None);
        assert_eq!(overlap(picture, rect(10, 10, 10, 10)), None);
    }

    #[test]
    fn a_program_is_named_by_its_file_only() {
        assert_eq!(file_name(r"C:\Users\someone\AppData\Local\Strip\Strip.exe"), "Strip.exe");
        assert_eq!(file_name("Strip.exe"), "Strip.exe");
        assert_eq!(file_name("a/b/c.exe"), "c.exe");
    }

    #[test]
    fn the_signature_follows_programs_and_kinds_not_places_or_order() {
        let a = strip();
        let mut moved = a.clone();
        (moved.x, moved.y, moved.width, moved.height) = (1296, 0, 848, 378);
        let mut other = a.clone();
        other.program = "Other.exe".into();
        assert_eq!(signature(&[a.clone()]), signature(&[moved.clone()]));
        assert_eq!(signature(&[a.clone(), moved]), signature(&[a.clone()]));
        assert_eq!(signature(&[a.clone(), other.clone()]), signature(&[other.clone(), a.clone()]));
        assert_ne!(signature(&[a.clone()]), signature(&[other]));
        assert_ne!(signature(&[a.clone()]), signature(&[]));
        let mut plain = a.clone();
        plain.topmost = false;
        assert_ne!(signature(&[a]), signature(&[plain]));
        assert_ne!(signature(&[]), NEVER_SAID);
    }

    #[test]
    fn the_line_names_each_window_and_counts_the_rest() {
        assert_eq!(
            text(&[strip()]),
            "Strip.exe covers 3440x137 at 0,1303 (always on top, layered, click-through; class Strip.Overlay)"
        );
        let mut plain = strip();
        (plain.topmost, plain.layered, plain.click_through) = (false, false, false);
        assert_eq!(text(&[plain]), "Strip.exe covers 3440x137 at 0,1303 (class Strip.Overlay)");
        let many = vec![strip(); 10];
        assert!(text(&many).ends_with("; and 2 more"));
    }
}
