//! The title's life cycle. A console title is never told it is closing:
//! quitting it or launching a new game first suspends it (its suspend
//! routines run, and it has a second to save) and then ends the process.
//! Closing the title's window does the same here; a new launch then starts
//! `larp` again, which waits for this process to be gone.
#![allow(non_snake_case)]
#![allow(clippy::not_unsafe_ptr_arg_deref)]
#![allow(clippy::too_many_arguments)]

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Condvar, LazyLock, Mutex};
use std::thread::ThreadId;
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, RECT, SetLastError, WPARAM,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
use windows_sys::Win32::UI::WindowsAndMessaging::{self as wm, HMENU};
use windows_sys::core::{PCSTR, PCWSTR};

use crate::{HleModule, hle_export};

type Routine = extern "system" fn(quiesced: u8, context: *mut c_void);

// Port of VIctory's constrained-before-quiesced delivery. A desktop host
// does not deliver the constrained notification on a title window close.
type Registration = (usize, Routine, usize);
struct Subscribers {
    entries: Vec<Registration>,
    running: Vec<(usize, ThreadId)>,
}
struct Notifications {
    subscribers: Mutex<Subscribers>,
    done: Condvar,
}
impl Notifications {
    const fn new() -> Self {
        Self { subscribers: Mutex::new(Subscribers { entries: Vec::new(), running: Vec::new() }), done: Condvar::new() }
    }

    fn register(&self, routine: Option<Routine>, context: *mut c_void, out: *mut usize) -> u32 {
        let Some(routine) = routine else { return ERROR_INVALID_PARAMETER };
        if out.is_null() { return ERROR_INVALID_PARAMETER; }
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let mut state = self.subscribers.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: the title provides room for its token; publish it before the callback can run.
        unsafe { out.write(id) };
        state.entries.push((id, routine, context as usize));
        0
    }

    fn unregister(&self, id: usize) {
        let me = std::thread::current().id();
        let mut state = self.subscribers.lock().unwrap_or_else(|e| e.into_inner());
        state.entries.retain(|entry| entry.0 != id);
        while state.running.iter().any(|t| t.0 == id && t.1 != me) {
            state = self.done.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn notify(&self) {
        let ids: Vec<_> = self.subscribers.lock().unwrap_or_else(|e| e.into_inner()).entries.iter().map(|e| e.0).collect();
        let me = std::thread::current().id();
        for id in ids {
            let mut state = self.subscribers.lock().unwrap_or_else(|e| e.into_inner());
            let Some((_, routine, context)) = state.entries.iter().find(|e| e.0 == id).copied() else { continue };
            state.running.push((id, me));
            drop(state);
            routine(1, context as *mut c_void);
            let mut state = self.subscribers.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(i) = state.running.iter().rposition(|v| *v == (id, me)) { state.running.swap_remove(i); }
            drop(state);
            self.done.notify_all();
        }
    }
}

static CONSTRAINED: Notifications = Notifications::new();
static ROUTINES: Notifications = Notifications::new();

fn constrain_then_suspend(constrained: &Notifications, suspend: &Notifications) {
    constrained.notify();
    suspend.notify();
}

#[cfg(test)]
mod suspend_tests {
    use super::*;

    #[test]
    fn constrain_precedes_quiesce_and_can_cancel_a_later_callback() {
        struct State { suspend: Notifications, cancel: usize, calls: Mutex<Vec<u8>> }
        extern "system" fn prepare(flag: u8, ctx: *mut c_void) {
            // SAFETY: these callbacks run on this test's thread while the state lives.
            let s = unsafe { &*ctx.cast::<State>() };
            s.calls.lock().unwrap().push(flag);
            s.suspend.unregister(s.cancel);
        }
        extern "system" fn save(flag: u8, ctx: *mut c_void) {
            // SAFETY: same caller-owned test context as `prepare`.
            unsafe { &*ctx.cast::<State>() }.calls.lock().unwrap().push(1 + flag);
        }
        let mut s = State { suspend: Notifications::new(), cancel: 0, calls: Default::default() };
        let ctx = std::ptr::from_mut(&mut s).cast();
        let constrained = Notifications::new();
        let mut id = 0;
        assert_eq!(constrained.register(Some(prepare), ctx, &mut id), 0);
        assert_eq!(s.suspend.register(Some(save), ctx, &mut s.cancel), 0);
        assert_eq!(s.suspend.register(Some(save), ctx, &mut id), 0);
        constrain_then_suspend(&constrained, &s.suspend);
        assert_eq!(*s.calls.lock().unwrap(), [1, 2]);
    }
}

/// How long the console lets suspend routines run before it ends the title.
const SUSPEND_DEADLINE: Duration = Duration::from_secs(1);

const ERROR_INVALID_PARAMETER: u32 = 87;

pub extern "system" fn RegisterAppStateChangeNotification(
    routine: Option<Routine>,
    context: *mut c_void,
    registration: *mut usize,
) -> u32 {
    ROUTINES.register(routine, context, registration)
}

pub extern "system" fn UnregisterAppStateChangeNotification(registration: usize) {
    ROUTINES.unregister(registration);
}

pub extern "system" fn RegisterAppConstrainedChangeNotification(
    routine: Option<Routine>, context: *mut c_void, registration: *mut usize,
) -> u32 {
    CONSTRAINED.register(routine, context, registration)
}

pub extern "system" fn UnregisterAppConstrainedChangeNotification(registration: usize) {
    CONSTRAINED.unregister(registration);
}

/// The window procedure each subclassed title window had before ours, keyed by
/// `hwnd as usize`. Kept in process-local storage rather than a Win32 window
/// property (`SetPropW`), because `SetPropW` allocates a global atom and fails
/// with `ERROR_NOT_ENOUGH_MEMORY` when the session's global atom table is
/// exhausted (#2155).
static TITLE_PROCS: LazyLock<Mutex<HashMap<usize, isize>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub extern "system" fn CreateWindowExW(
    ex_style: u32,
    class: PCWSTR,
    name: PCWSTR,
    style: u32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    parent: HWND,
    menu: HMENU,
    instance: HINSTANCE,
    param: *const c_void,
) -> HWND {
    let (x, y, width, height) = fit(parent, x, y, width, height);
    // A top-level window is named Liveleek, not the title's own name.
    let name = if top_level(parent, style) { LIVELEEK_WIDE.as_ptr() } else { name };
    let borderless = borderless_now(parent, style, ex_style);
    let made_style = if borderless { style & !wm::WS_VISIBLE } else { style };
    // SAFETY: the title's own arguments, forwarded (the size fitted, a
    // top-level window's name ours, which lives for the process; the main
    // window of a borderless start not shown until it is borderless).
    let hwnd = unsafe {
        wm::CreateWindowExW(
            ex_style, class, name, made_style, x, y, width, height, parent, menu, instance, param,
        )
    };
    hook(hwnd);
    if borderless {
        larp_gpu::borderless_at_creation(hwnd as _, style & wm::WS_VISIBLE != 0);
    }
    hwnd
}

/// Whether a window about to be made is the title's main window of a
/// borderless start (`LARP_DISPLAY_MODE`, [`larp_gpu::starts_borderless`]):
/// the first top-level window with a caption that is no tool window. It is
/// made hidden and shown borderless over its monitor
/// ([`larp_gpu::borderless_at_creation`]), so its frame never shows.
fn borderless_now(parent: HWND, style: u32, ex_style: u32) -> bool {
    static DONE: AtomicBool = AtomicBool::new(false);
    top_level(parent, style)
        && style & wm::WS_CAPTION == wm::WS_CAPTION
        && ex_style & wm::WS_EX_TOOLWINDOW == 0
        && larp_gpu::starts_borderless()
        && !DONE.swap(true, Ordering::AcqRel)
}

/// See [`CreateWindowExW`].
pub extern "system" fn CreateWindowExA(
    ex_style: u32,
    class: PCSTR,
    name: PCSTR,
    style: u32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    parent: HWND,
    menu: HMENU,
    instance: HINSTANCE,
    param: *const c_void,
) -> HWND {
    let (x, y, width, height) = fit(parent, x, y, width, height);
    // See [`CreateWindowExW`].
    let name = if top_level(parent, style) { LIVELEEK_ANSI.as_ptr() } else { name };
    let borderless = borderless_now(parent, style, ex_style);
    let made_style = if borderless { style & !wm::WS_VISIBLE } else { style };
    // SAFETY: as [`CreateWindowExW`].
    let hwnd = unsafe {
        wm::CreateWindowExA(
            ex_style, class, name, made_style, x, y, width, height, parent, menu, instance, param,
        )
    };
    hook(hwnd);
    if borderless {
        larp_gpu::borderless_at_creation(hwnd as _, style & wm::WS_VISIBLE != 0);
    }
    hwnd
}

/// The name the title's top-level windows show: "Liveleek" and the build
/// (`larp_gpu::build_name`), as the caption the presenter writes there every
/// second begins (`larp_gpu::host`'s "Liveleek <build> | fps"). The title's
/// own name ("Americas") showed until that first caption: in the taskbar
/// (NotchPixel's too) and in its window list.
static LIVELEEK_NAME: LazyLock<String> = LazyLock::new(|| format!("Liveleek {}", larp_gpu::build_name()));
static LIVELEEK_WIDE: LazyLock<Vec<u16>> =
    LazyLock::new(|| LIVELEEK_NAME.encode_utf16().chain([0]).collect());
static LIVELEEK_ANSI: LazyLock<Vec<u8>> =
    LazyLock::new(|| LIVELEEK_NAME.bytes().filter(|b| b.is_ascii() && *b != 0).chain([0]).collect());

/// A window with no parent that is no child: one the taskbar shows.
fn top_level(parent: HWND, style: u32) -> bool {
    parent.is_null() && style & wm::WS_CHILD == 0
}

/// Whether `hwnd` is a top-level window ([`top_level`]), by its style.
fn is_top_level(hwnd: HWND) -> bool {
    // SAFETY: any window handle; a gone window reads 0.
    let (style, parent) = unsafe { (wm::GetWindowLongPtrW(hwnd, wm::GWL_STYLE) as u32, wm::GetParent(hwnd)) };
    top_level(parent, style)
}

/// Whether the text a `WM_SETTEXT` carries (UTF-16, the procedure being a
/// Unicode one) begins "Liveleek": the presenter's caption, or our name.
fn says_liveleek(lparam: LPARAM) -> bool {
    if lparam == 0 {
        return false;
    }
    let text = lparam as *const u16;
    // SAFETY: a `WM_SETTEXT`'s NUL-terminated text: read up to its NUL, at
    // most as many units as "Liveleek".
    "Liveleek".encode_utf16().enumerate().all(|(i, want)| unsafe { *text.add(i) } == want)
}

/// The game's icon, compiled into larp.exe as resource 1 (`apps/larp/build.rs`),
/// at the system's large and small icon sizes; none in a build without it.
/// Loaded once and kept: windows and classes borrow icons.
fn liveleek_icons() -> Option<(isize, isize)> {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    static ICONS: LazyLock<Option<(isize, isize)>> = LazyLock::new(|| {
        // SAFETY: this program's module, resource 1 by number (MAKEINTRESOURCE);
        // a missing resource gives null.
        let load = |width, height| unsafe {
            let icon = wm::LoadImageW(
                GetModuleHandleW(std::ptr::null()),
                1 as PCWSTR,
                wm::IMAGE_ICON,
                wm::GetSystemMetrics(width),
                wm::GetSystemMetrics(height),
                wm::LR_DEFAULTCOLOR,
            );
            (!icon.is_null()).then_some(icon as isize)
        };
        Some((load(wm::SM_CXICON, wm::SM_CYICON)?, load(wm::SM_CXSMICON, wm::SM_CYSMICON)?))
    });
    *ICONS
}

/// Gives a top-level title window the game's icon ([`liveleek_icons`]): its
/// own (`WM_SETICON`) and its class's (`GCLP_HICON`), which taskbars that
/// draw their own (NotchPixel) may read instead. The presenter sets the
/// window's own icon again from `assets/Liveleek.ico` at its first caption.
fn brand(hwnd: HWND) {
    let Some((big, small)) = liveleek_icons() else {
        return;
    };
    // SAFETY: a window this thread just created; the icons live for the process.
    unsafe {
        wm::SendMessageW(hwnd, wm::WM_SETICON, wm::ICON_BIG as WPARAM, big);
        wm::SendMessageW(hwnd, wm::WM_SETICON, wm::ICON_SMALL as WPARAM, small);
        wm::SetClassLongPtrW(hwnd, wm::GCLP_HICON, big);
        wm::SetClassLongPtrW(hwnd, wm::GCLP_HICONSM, small);
    }
}

/// A console title sizes its window to its render target (
/// the title: 3840x2160 on a Series X), which can exceed the host's screen.
/// A top-level window larger than the work area is shrunk to fit, keeping
/// its proportions, and centred; what it shows is scaled to it (the swap
/// chain stretches).
fn fit(parent: HWND, x: i32, y: i32, width: i32, height: i32) -> (i32, i32, i32, i32) {
    let mut area = RECT::default();
    // SAFETY: `area` receives the primary monitor's work area.
    let known =
        unsafe { wm::SystemParametersInfoW(wm::SPI_GETWORKAREA, 0, (&raw mut area).cast(), 0) };
    let fitted = fit_into(&area, width, height);
    if !parent.is_null() || known == 0 || fitted == (width, height) {
        return (x, y, width, height);
    }
    tracing::debug!(width, height, to = ?fitted, "title window: fitted to the screen");
    let (w, h) = fitted;
    let left = area.left + (area.right - area.left - w) / 2;
    let top = area.top + (area.bottom - area.top - h) / 2;
    (left, top, w, h)
}

/// `width` x `height` scaled down to fit `area`, or unchanged if it fits
/// (or is `CW_USEDEFAULT`).
fn fit_into(area: &RECT, width: i32, height: i32) -> (i32, i32) {
    let (aw, ah) = (area.right - area.left, area.bottom - area.top);
    if width <= 0 || height <= 0 || aw <= 0 || ah <= 0 || (width <= aw && height <= ah) {
        return (width, height);
    }
    let scale = f64::min(
        f64::from(aw) / f64::from(width),
        f64::from(ah) / f64::from(height),
    );
    (
        (f64::from(width) * scale) as i32,
        (f64::from(height) * scale) as i32,
    )
}

/// Puts our procedure in front of the title's.
fn hook(hwnd: HWND) {
    #[cfg(windows)]
    {
        larp_gpu::on_presenter_message(Some(super::gameinput::mouse::handle_window_message));
    }
    if hwnd.is_null() {
        return;
    }
    let ours = window_proc as *const () as isize;
    // SAFETY: a window this thread just created. The title's procedure is
    // recorded before installing `window_proc`, so every forwarded message
    // reaches it without relying on Win32 window properties (`SetPropW`).
    unsafe {
        let previous = wm::GetWindowLongPtrW(hwnd, wm::GWLP_WNDPROC);
        if previous == 0 || previous == ours {
            return;
        }
        TITLE_PROCS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(hwnd as usize, previous);
        SetLastError(0);
        let replaced = wm::SetWindowLongPtrW(hwnd, wm::GWLP_WNDPROC, ours);
        if replaced == 0 && GetLastError() != 0 {
            TITLE_PROCS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&(hwnd as usize));
            tracing::warn!(
                hwnd = hwnd as usize,
                error = %std::io::Error::last_os_error(),
                "title window: failed to install window procedure; leaving original intact"
            );
            return;
        }
        if replaced != 0 && replaced != previous && replaced != ours {
            TITLE_PROCS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(hwnd as usize, replaced);
        }
    }
    super::theme::apply(hwnd);
    if is_top_level(hwnd) {
        brand(hwnd);
    }
    detach_ime(hwnd);
}

/// Detaches the Windows IME from `hwnd` so CJK input methods (MS Pinyin,
/// Sogou, etc.) never pop up candidate boxes or intercept WASD/Shift keys
/// during gameplay. Opt out with `LARP_IME_DETACH=0`.
fn detach_ime(hwnd: HWND) {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let enabled = *ENABLED.get_or_init(|| {
        std::env::var("LARP_IME_DETACH").ok().as_deref().map(str::trim) != Some("0")
    });
    if !enabled || hwnd.is_null() {
        return;
    }
    #[link(name = "imm32")]
    unsafe extern "system" {
        fn ImmAssociateContextEx(hwnd: HWND, himc: *mut c_void, flags: u32) -> i32;
    }
    // SAFETY: `hwnd` is a valid window handle on this thread; passing a null
    // HIMC with flags=0 detaches the IME only from this window.
    unsafe {
        let _ = ImmAssociateContextEx(hwnd, std::ptr::null_mut(), 0);
    }
}

extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // A user close (close button, Alt+F4, window or taskbar menu); a
    // console title never sees one, nor a WM_CLOSE from it.
    if message == wm::WM_SYSCOMMAND && wparam & 0xFFF0 == wm::SC_CLOSE as usize {
        end_title("window closed", Box::new(|| {}));
        return 0;
    }
    // A plain `WM_CLOSE` that no system command came before: what `taskkill`
    // without /F, Task Manager's first step, .NET's `CloseMainWindow` and
    // other programs' "close" send. The title's procedure leaves it to
    // `DefWindowProc`, which only destroys the window: the title then ran
    // on in the layer's own window, which nothing closed (22 December
    // 2026). The message is the signal that the application should end
    // (Microsoft's page for it), so the title is ended as for a user close,
    // and the window stays until the process goes.
    if message == wm::WM_CLOSE && close_message_ends() && shown_top_level(hwnd) {
        end_title("its window was asked to close", Box::new(|| {}));
        return 0;
    }
    // Alt or F10 puts a window into menu mode: the system runs a modal menu
    // loop on the thread that owns the window, which is the title's. The
    // title then stops (no frames, no input) until a key ends the loop, and
    // nothing shows it, since the window has no menu bar;
    // the title aborts itself about half a minute later. A console has no window
    // menu. The mouse still opens it from the title bar.
    if message == wm::WM_SYSCOMMAND && wparam & 0xFFF0 == wm::SC_KEYMENU as usize {
        return 0;
    }
    // Alt+Enter is the layer's (a console title has no such key): the
    // window the picture is shown in becomes a borderless one over its
    // monitor, or goes back.
    if message == wm::WM_SETTINGCHANGE {
        super::theme::apply_for_setting(hwnd, lparam);
    }
    if message == wm::WM_SETFOCUS {
        detach_ime(hwnd);
    }
    // The title naming its window again: it stays Liveleek ([`LIVELEEK_NAME`]);
    // the presenter's caption, which begins so, goes through.
    let lparam = if message == wm::WM_SETTEXT && !says_liveleek(lparam) && is_top_level(hwnd) {
        LIVELEEK_WIDE.as_ptr() as LPARAM
    } else {
        lparam
    };
    if larp_gpu::alt_enter(hwnd, message, wparam, lparam) {
        return 0;
    }
    if super::gameinput::mouse::handle_window_message(hwnd, message, wparam, lparam) {
        return 0;
    }
    let title = {
        let mut procs = TITLE_PROCS.lock().unwrap_or_else(|e| e.into_inner());
        if message == wm::WM_NCDESTROY {
            procs.remove(&(hwnd as usize))
        } else {
            procs.get(&(hwnd as usize)).copied()
        }
    };
    // SAFETY: `title` is the procedure or Win32 ANSI/Unicode call-proc token
    // saved by `hook`. Fall back to `DefWindowProcW` if absent rather than
    // calling `CallWindowProcW(NULL, ...)`.
    unsafe {
        match title.filter(|&p| p != 0) {
            Some(proc) => {
                let proc = std::mem::transmute::<isize, wm::WNDPROC>(proc);
                wm::CallWindowProcW(proc, hwnd, message, wparam, lparam)
            }
            None => wm::DefWindowProcW(hwnd, message, wparam, lparam),
        }
    }
}

/// Whether a value of `LARP_CLOSE_MESSAGE` leaves a plain `WM_CLOSE` to the
/// title's procedure, as before 1.3.58: `0`, `off` or `false`.
fn close_message_left(value: Option<&str>) -> bool {
    value.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false"))
}

/// Whether a plain `WM_CLOSE` to the title's window ends the title
/// (`LARP_CLOSE_MESSAGE`, read once).
fn close_message_ends() -> bool {
    static ENDS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENDS.get_or_init(|| !close_message_left(std::env::var("LARP_CLOSE_MESSAGE").ok().as_deref()))
}

/// Whether `hwnd` is a top-level window that is shown: the title's main
/// window, not a hidden helper of its own, which it may close as it likes.
fn shown_top_level(hwnd: HWND) -> bool {
    // SAFETY: any window handle; a gone window reads as not shown.
    is_top_level(hwnd) && unsafe { wm::IsWindowVisible(hwnd) } != 0
}

/// A close of the layer's own window (`larp_gpu::on_close`): the title ends
/// as for a close of its own.
pub(crate) fn own_window_closed() {
    end_title("the layer's own window was closed", Box::new(|| {}));
}

static ENDING: AtomicBool = AtomicBool::new(false);

/// What is done once the title is suspended and before the process ends.
static ON_ENDING: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();

/// Has `f` run once however the title is ended here (a close, a relaunch,
/// [`end_run`]), before the process ends. It must be quick. The first caller
/// wins.
pub fn on_ending(f: fn()) {
    let _ = ON_ENDING.set(f);
}

/// Told why the process is about to end without the title being suspended.
static ON_LOST: std::sync::OnceLock<fn(&str)> = std::sync::OnceLock::new();

/// Has `f` told in plain words when a run ends at once ([`lost`]). The first
/// caller wins.
pub fn on_lost(f: fn(&str)) {
    let _ = ON_LOST.set(f);
}

/// The process ends right after this. What was asked for with [`on_lost`]
/// gets a thread of its own and two seconds: the caller may hold any lock.
pub(crate) fn lost(why: &'static str) {
    let Some(&f) = ON_LOST.get() else { return };
    let (done, wait) = std::sync::mpsc::channel();
    let told = std::thread::Builder::new().spawn(move || {
        f(why);
        let _ = done.send(());
    });
    if told.is_ok() {
        let _ = wait.recv_timeout(std::time::Duration::from_secs(2));
    }
}

/// Ends the title as the close of its window does.
pub fn end_run(why: &'static str) {
    end_title(why, Box::new(|| {}));
}

/// Whether final shutdown has started, including the title's suspend callbacks.
pub fn title_ending() -> bool {
    ENDING.load(Ordering::Acquire)
}

/// Suspends the title as the console does when it ends it, runs `then`
/// (once), then ends the process. Returns at once; later calls do nothing.
pub(crate) fn end_title(why: &'static str, then: Box<dyn FnOnce() + Send>) {
    if ENDING.swap(true, Ordering::SeqCst) {
        return;
    }
    tracing::info!("title: constraining then suspending ({why})");
    // Whoever comes first (the routines or the deadline) runs `then`; the
    // other waits for it, so the process never ends halfway through.
    let then = std::sync::Arc::new(Mutex::new(Some(then)));
    let finish = move |how: &str| {
        let mut then = then.lock().unwrap_or_else(|e| e.into_inner());
        tracing::info!("title: ending ({how})");
        if let Some(then) = then.take() {
            if let Some(f) = ON_ENDING.get() {
                f();
            }
            then();
        }
        end();
    };
    let late = finish.clone();
    // Not on the calling thread: titles hand the suspend to their window
    // thread and wait for it inside the routine.
    std::thread::spawn(move || {
        larp_tracy::thread_name("larp: title suspend routines");
        super::placement::title_thread();
        constrain_then_suspend(&CONSTRAINED, &ROUTINES);
        finish("suspended");
    });
    std::thread::spawn(move || {
        std::thread::sleep(SUSPEND_DEADLINE);
        late("did not finish suspending in time");
    });
}

/// Set in the environment of a relaunched `larp`: an inherited handle
/// of the process it replaces.
const RELAUNCHED_FROM: &str = "LARP_RELAUNCHED_FROM";

/// Starts `larp` again with `args` (after the title has suspended); the
/// new process waits until this one has ended.
pub(crate) fn relaunch(args: Vec<std::ffi::OsString>) {
    use windows_sys::Win32::Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE};
    let mut me: HANDLE = std::ptr::null_mut();
    // SAFETY: an inheritable duplicate of our own process handle.
    let duplicated = unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            GetCurrentProcess(),
            GetCurrentProcess(),
            &mut me,
            0,
            1,
            DUPLICATE_SAME_ACCESS,
        )
    } != 0;
    let spawned = std::env::current_exe().and_then(|exe| {
        let mut command = std::process::Command::new(exe);
        command.args(&args);
        if duplicated {
            command.env(RELAUNCHED_FROM, (me as usize).to_string());
        }
        command.spawn()
    });
    match spawned {
        Ok(child) => tracing::info!(pid = child.id(), ?args, "relaunch: started"),
        Err(e) => tracing::warn!(%e, "relaunch: failed, the title just ends"),
    }
}

/// In a relaunched `larp`: waits (30 s at most) for the process it
/// replaces to be gone, so the two never share the title's files.
pub fn wait_for_previous() {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::Threading::WaitForSingleObject;
    let Some(handle) = std::env::var(RELAUNCHED_FROM)
        .ok()
        .and_then(|h| h.parse::<usize>().ok())
    else {
        return;
    };
    // SAFETY: removing our own variable before any other thread reads it.
    unsafe { std::env::remove_var(RELAUNCHED_FROM) };
    let handle = handle as HANDLE;
    // SAFETY: the inherited process handle the previous process gave us.
    unsafe {
        WaitForSingleObject(handle, 30_000);
        CloseHandle(handle);
    }
}

fn end() {
    // Release any stiff DualSense triggers and stop pad rumble before terminating.
    super::gameinput::shutdown();
    // Compiled host pipelines kept for the next run.
    larp_gpu::pipeline::save_pipeline_cache();
    // How often and how long the world stood.
    crate::stands::finish();
    // The log's last lines out before the hard end (a second at most).
    larp_core::logging::flush();
    // SAFETY: ends this process, as the console ends a suspended title.
    unsafe { TerminateProcess(GetCurrentProcess(), 0) };
}

/// The title's message pump, the host's own. When it finds nothing the queue is empty and every
/// message before it has been dispatched: the mouse camera dates the motion those brought by
/// that moment (`mouse::peek_found_nothing`).
pub extern "system" fn PeekMessageA(message: *mut wm::MSG, hwnd: HWND, min: u32, max: u32, remove: u32) -> i32 {
    // SAFETY: the title's own arguments, forwarded.
    let mut found = unsafe { wm::PeekMessageA(message, hwnd, min, max, remove) };
    // The mods' menu box takes its keys here, before the window's procedures: Kerosene has put
    // one of its own in front of ours, and would open by itself.
    // SAFETY: a message the system has just written there.
    while found != 0 && remove & wm::PM_REMOVE != 0 && unsafe { is_menu_box_key(&*message) } {
        // SAFETY: as above.
        found = unsafe { wm::PeekMessageA(message, hwnd, min, max, remove) };
    }
    if found == 0 {
        crate::modules::gameinput::mouse::peek_found_nothing(hwnd as usize, min, max);
    }
    found
}

fn is_menu_box_key(m: &wm::MSG) -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL};
    // SAFETY: a plain query of this thread's keys.
    crate::mod_menu_hub::key_message(m.message, m.wParam, m.lParam, || unsafe { GetKeyState(i32::from(VK_CONTROL)) } < 0)
}

/// The one export the title's ANSI message API set is answered for: the rest of that set stays
/// the host's, and no other DLL name is answered with it.
pub(crate) fn message_module() -> HleModule {
    HleModule {
        name: "lifecycle-message",
        dlls: &["ext-ms-win-rtcore-ntuser-message-ansi-*"],
        exports: vec![hle_export!(PeekMessageA)],
    }
}

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "lifecycle",
        dlls: &[
            "api-ms-win-core-psm-appnotify-*",
            "ext-ms-win-rtcore-ntuser-window-*",
        ],
        exports: vec![
            hle_export!(RegisterAppStateChangeNotification),
            hle_export!(UnregisterAppStateChangeNotification),
            hle_export!(RegisterAppConstrainedChangeNotification),
            hle_export!(UnregisterAppConstrainedChangeNotification),
            hle_export!(CreateWindowExW),
            hle_export!(CreateWindowExA),
        ],
    }
}

#[cfg(test)]
mod lost_tests {
    use super::*;

    /// A lost card ends the process at once: what is told of it is heard
    /// first, and a listener that hangs on a lock does not keep it alive.
    #[test]
    fn a_lost_run_is_told_and_never_waited_for_long() {
        static HEARD: Mutex<Vec<String>> = Mutex::new(Vec::new());
        fn hear(why: &str) {
            HEARD.lock().unwrap().push(why.to_owned());
        }
        lost("nobody listens");
        on_lost(hear);
        lost("The graphics card stopped answering");
        assert_eq!(*HEARD.lock().unwrap(), ["The graphics card stopped answering"]);
        let stuck = HEARD.lock().unwrap();
        let began = std::time::Instant::now();
        lost("x");
        assert!((1.9..10.0).contains(&began.elapsed().as_secs_f64()));
        drop(stuck);
    }
}

#[cfg(test)]
mod message_tests {
    use crate::registry::lookup;

    #[test]
    fn the_message_api_set_is_answered_for_the_pump_alone() {
        let message = "ext-ms-win-rtcore-ntuser-message-ansi-l1-1-0.dll";
        let window = "ext-ms-win-rtcore-ntuser-window-l1-1-0.dll";
        let notify = "api-ms-win-core-psm-appnotify-l1-1-0.dll";
        assert_eq!(lookup(message, "PeekMessageA"), Some(super::PeekMessageA as *const () as usize));
        // Nothing else of ours answers under the message set's name: the host's own does.
        for name in [
            "CreateWindowExA",
            "CreateWindowExW",
            "RegisterAppStateChangeNotification",
            "UnregisterAppStateChangeNotification",
            "RegisterAppConstrainedChangeNotification",
            "UnregisterAppConstrainedChangeNotification",
            "DispatchMessageA",
            "GetMessageA",
        ] {
            assert_eq!(lookup(message, name), None, "{name}");
        }
        // And the pump is not answered under the names the window and notification exports have.
        assert_eq!(lookup(window, "PeekMessageA"), None);
        assert_eq!(lookup(notify, "PeekMessageA"), None);
        assert!(lookup(window, "CreateWindowExA").is_some());
        assert!(lookup(notify, "RegisterAppStateChangeNotification").is_some());
    }
}

#[cfg(test)]
mod wndproc_tests {
    use super::*;
    use std::ffi::CString;
    use windows_sys::Win32::Graphics::Gdi::{
        BeginPaint, EndPaint, GetUpdateRect, InvalidateRect, PAINTSTRUCT,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleA;
    use windows_sys::core::w;

    const CUSTOM_MSG: u32 = wm::WM_APP + 0x42;
    static PAINT_COUNT: AtomicUsize = AtomicUsize::new(0);
    static CUSTOM_COUNT: AtomicUsize = AtomicUsize::new(0);

    extern "system" fn ansi_title_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if message == wm::WM_PAINT {
            PAINT_COUNT.fetch_add(1, Ordering::SeqCst);
            let mut ps = PAINTSTRUCT::default();
            // SAFETY: valid HWND inside WM_PAINT.
            unsafe {
                BeginPaint(hwnd, &mut ps);
                EndPaint(hwnd, &ps);
            }
            return 0;
        }
        if message == CUSTOM_MSG {
            CUSTOM_COUNT.fetch_add(1, Ordering::SeqCst);
            return 0x1234;
        }
        // SAFETY: forwarding unhandled messages to the ANSI default procedure.
        unsafe { wm::DefWindowProcA(hwnd, message, wparam, lparam) }
    }

    fn text_of(hwnd: HWND) -> String {
        let mut buffer = [0u16; 128];
        // SAFETY: a live window we own; the buffer's length is passed.
        let n = unsafe { wm::GetWindowTextW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32) };
        String::from_utf16_lossy(&buffer[..n.max(0) as usize])
    }

    /// The title's top-level window is named Liveleek from its creation, a
    /// name the title sets later does not stay, and the presenter's caption
    /// ("Liveleek <build> | fps") does.
    #[test]
    fn a_title_window_is_named_liveleek_and_keeps_the_name() {
        let class_name = CString::new(format!("larp_lifecycle_name_test_{}", std::process::id())).unwrap();
        // SAFETY: registering a temporary ANSI window class for this test process.
        let instance = unsafe { GetModuleHandleA(std::ptr::null()) };
        let wc = wm::WNDCLASSA {
            lpfnWndProc: Some(ansi_title_proc),
            hInstance: instance,
            lpszClassName: class_name.as_ptr().cast(),
            ..Default::default()
        };
        assert_ne!(unsafe { wm::RegisterClassA(&wc) }, 0);
        let hwnd = CreateWindowExA(
            0,
            class_name.as_ptr().cast(),
            c"Americas".as_ptr().cast(),
            wm::WS_OVERLAPPEDWINDOW,
            0,
            0,
            64,
            64,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        assert!(!hwnd.is_null());
        assert_eq!(text_of(hwnd), *LIVELEEK_NAME);
        // SAFETY: live windows we own; NUL-terminated texts.
        unsafe { wm::SetWindowTextA(hwnd, c"Americas".as_ptr().cast()) };
        assert_eq!(text_of(hwnd), *LIVELEEK_NAME);
        let caption = "Liveleek test | 60 fps";
        let wide: Vec<u16> = caption.encode_utf16().chain([0]).collect();
        unsafe { wm::SetWindowTextW(hwnd, wide.as_ptr()) };
        assert_eq!(text_of(hwnd), caption);
        unsafe {
            wm::DestroyWindow(hwnd);
            wm::UnregisterClassA(class_name.as_ptr().cast(), instance);
        }
    }

    /// A plain `WM_CLOSE` ends the title only for a window that is shown: a
    /// hidden top-level window of the title's is not its main window.
    #[test]
    fn a_hidden_top_level_window_is_not_the_one_a_close_message_ends_the_title_for() {
        let class_name = CString::new(format!("larp_lifecycle_close_test_{}", std::process::id())).unwrap();
        // SAFETY: registering a temporary ANSI window class for this test process.
        let instance = unsafe { GetModuleHandleA(std::ptr::null()) };
        let wc = wm::WNDCLASSA {
            lpfnWndProc: Some(ansi_title_proc),
            hInstance: instance,
            lpszClassName: class_name.as_ptr().cast(),
            ..Default::default()
        };
        assert_ne!(unsafe { wm::RegisterClassA(&wc) }, 0);
        // SAFETY: a hidden window of the class just registered, destroyed below.
        let hwnd = unsafe {
            wm::CreateWindowExA(
                0,
                class_name.as_ptr().cast(),
                c"hidden".as_ptr().cast(),
                wm::WS_OVERLAPPEDWINDOW,
                0,
                0,
                64,
                64,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                instance,
                std::ptr::null(),
            )
        };
        assert!(!hwnd.is_null());
        assert!(is_top_level(hwnd));
        assert!(!shown_top_level(hwnd));
        // SAFETY: the live window and class made above.
        unsafe {
            wm::DestroyWindow(hwnd);
            wm::UnregisterClassA(class_name.as_ptr().cast(), instance);
        }
        // A gone window is neither.
        assert!(!shown_top_level(hwnd));
    }

    #[test]
    fn only_a_plain_no_leaves_a_close_message_to_the_title() {
        assert!(!close_message_left(None));
        assert!(!close_message_left(Some("1")));
        for no in ["0", "off", " False "] {
            assert!(close_message_left(Some(no)), "{no:?}");
        }
    }

    #[test]
    fn subclassed_ansi_window_forwards_paint_and_cleans_up_without_window_props() {
        PAINT_COUNT.store(0, Ordering::SeqCst);
        CUSTOM_COUNT.store(0, Ordering::SeqCst);

        let class_name = CString::new(format!("larp_lifecycle_test_{}", std::process::id())).unwrap();
        // SAFETY: registering a temporary ANSI window class for this test process.
        let instance = unsafe { GetModuleHandleA(std::ptr::null()) };
        let wc = wm::WNDCLASSA {
            lpfnWndProc: Some(ansi_title_proc),
            hInstance: instance,
            lpszClassName: class_name.as_ptr().cast(),
            ..Default::default()
        };
        let atom = unsafe { wm::RegisterClassA(&wc) };
        assert_ne!(atom, 0, "RegisterClassA failed: {}", std::io::Error::last_os_error());

        // CreateWindowExA hooks the window via `hook(hwnd)` and produces a
        // Win32 ANSI->Unicode call-proc handle from `GetWindowLongPtrW`.
        let hwnd = CreateWindowExA(
            0,
            class_name.as_ptr().cast(),
            c"larp-test".as_ptr().cast(),
            wm::WS_OVERLAPPEDWINDOW,
            0,
            0,
            64,
            64,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        assert!(!hwnd.is_null(), "CreateWindowExA failed: {}", std::io::Error::last_os_error());

        // Must not depend on `SetPropW(hwnd, L"larp.wndproc", ...)`.
        // SAFETY: querying property on a live HWND we own.
        assert!(unsafe { wm::GetPropW(hwnd, w!("larp.wndproc")) }.is_null());

        // Invalidate and dispatch WM_PAINT: must reach `ansi_title_proc` and
        // clear the pending update region.
        // SAFETY: valid HWND we own.
        unsafe {
            InvalidateRect(hwnd, std::ptr::null(), 0);
            wm::SendMessageW(hwnd, wm::WM_PAINT, 0, 0);
        }
        assert_eq!(PAINT_COUNT.load(Ordering::SeqCst), 1);
        let mut rect = RECT::default();
        // SAFETY: valid HWND we own.
        assert_eq!(unsafe { GetUpdateRect(hwnd, &mut rect, 0) }, 0, "update region must be validated");

        // Custom message reaches the original ANSI procedure.
        // SAFETY: valid HWND we own.
        assert_eq!(unsafe { wm::SendMessageW(hwnd, CUSTOM_MSG, 0, 0) }, 0x1234);
        assert_eq!(CUSTOM_COUNT.load(Ordering::SeqCst), 1);

        // Hooking the same window a second time must be a no-op (no recursion).
        hook(hwnd);
        // SAFETY: valid HWND we own.
        assert_eq!(unsafe { wm::SendMessageW(hwnd, CUSTOM_MSG, 0, 0) }, 0x1234);
        assert_eq!(CUSTOM_COUNT.load(Ordering::SeqCst), 2);

        // Destroying the window removes its entry on WM_NCDESTROY.
        // SAFETY: valid HWND we own.
        assert_ne!(unsafe { wm::DestroyWindow(hwnd) }, 0);
        assert!(
            !TITLE_PROCS.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&(hwnd as usize)),
            "WM_NCDESTROY must remove the TITLE_PROCS entry"
        );

        // SAFETY: unregistering our test class after its window is destroyed.
        unsafe { wm::UnregisterClassA(class_name.as_ptr().cast(), instance) };
    }
}
