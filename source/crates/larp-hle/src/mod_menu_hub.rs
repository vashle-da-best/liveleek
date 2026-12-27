//! One menu for Kerosene and VISE: `F4` opens a box with a tab for each.
//!
//! Both menus stay the mods' own, whatever their version: this only decides
//! which one is open. It never guesses that. VISE says so itself (the table
//! `vise_menu_get_ext_v1` gives has `is_menu_open`) and Kerosene tells the
//! event bus (`kerosene.menu_opened`, `kerosene.menu_closed`), so a menu closed
//! with its own Back button closes the box too, and one opened by its own pad
//! buttons opens it. [`Steer`] brings the two to what the player asked for.
//!
//! VISE takes "open" and "close" (`vise_menu_dev_action`). Kerosene has no such
//! call, only its menu key. It gets its keys through the handler it gives
//! ViceHook (`keyboardHandlerRegister`), be that ViceHook itself or VISE's in
//! its place, so ours goes between: it keeps the real menu key back, and hands
//! over a press of it when Kerosene is to open or close. That happens in an
//! event of our own, which ViceHook hands out on its script thread, where the
//! handler has to run; a press that is no longer wanted by then is not made.
//!
//! While this is in charge ([`is_active`]) the real `F4` goes to neither menu
//! ([`key_message`] takes it out of the window's messages), nor does `Insert`
//! to VISE's. If either menu lacks its signal, as an older version may, this
//! stays out of it and both work as they were made. Whether Kerosene has it is
//! only known once it was heard, so until then it gets one press for a wish,
//! and this lets go of it if nothing was heard after that ([`DEAF`]).
//!
//! `LARP_UNIFIED_MOD_MENU`: `auto` (the default: when both are there) or `off`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Group {
    Kerosene = 0,
    Vise = 1,
}

impl Group {
    const BOTH: [Self; 2] = [Self::Kerosene, Self::Vise];

    const fn other(self) -> Self {
        match self {
            Self::Kerosene => Self::Vise,
            Self::Vise => Self::Kerosene,
        }
    }
}

const VK_TAB: usize = 0x09;
const VK_INSERT: i32 = 0x2D;
const VK_F4: i32 = 0x73;

/// How long a menu has to do as asked before it is left as it is.
const GIVE_UP_MS: u64 = 2500;
/// VISE takes the same command twice without harm: asked again after this.
const ASK_AGAIN_MS: u64 = 700;
/// How long a menu may take to show what it was last asked for: until then,
/// looking as wished may only mean that it has not begun.
const SETTLES_MS: u64 = 200;
/// A shoulder button held longer than this was not tapped (VISE's lists page while one is held).
const TAP_MS: u64 = 400;
/// Both menus open on the same pad buttons by default. A second menu that
/// opens within this of the first one, or of its closing, is that press.
const SAME_PRESS_MS: u64 = 400;

fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let set = std::env::var("LARP_UNIFIED_MOD_MENU").unwrap_or_default();
        !matches!(set.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no")
    })
}

fn now_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1_000_000
}

// ---- Which menu is open, and which should be ---------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ask {
    Open(Group),
    Close(Group),
}

/// Brings the two menus to what the player asked for, from what they say.
struct Steer {
    tab: Group,
    /// What is being brought about: this menu alone open, or none.
    want: Option<Option<Group>>,
    since: u64,
    asked: [u64; 2],
    /// When either menu was last asked for something, whatever was wished since.
    last_ask: u64,
    /// A menu is being closed that the player's own press opened beside the other.
    correcting: bool,
    /// Counts the wishes.
    turn: u32,
    /// The menu that did not open when asked, until it is read.
    refused: Option<Group>,
    open: [bool; 2],
    opened_at: [u64; 2],
    closed_at: [u64; 2],
}

impl Steer {
    const fn new() -> Self {
        Self {
            tab: Group::Kerosene,
            want: None,
            since: 0,
            asked: [0; 2],
            last_ask: 0,
            correcting: false,
            turn: 0,
            refused: None,
            open: [false; 2],
            opened_at: [0; 2],
            closed_at: [0; 2],
        }
    }

    /// Whether the box shows, or is about to.
    fn shown(&self) -> bool {
        self.want.map_or(self.open[self.tab as usize], |w| w.is_some())
    }

    fn wish(&mut self, want: Option<Group>, now: u64) {
        if let Some(tab) = want {
            self.tab = tab;
        }
        (self.want, self.since, self.asked) = (Some(want), now, [0; 2]);
        self.turn = self.turn.wrapping_add(1);
    }

    fn toggle(&mut self, now: u64) {
        let any = self.open.contains(&true);
        let open = self.want.map_or(any, |w| w.is_some());
        self.wish((!open).then_some(self.tab), now);
    }

    fn switch(&mut self, to: Group, now: u64) {
        if self.shown() && self.tab != to {
            self.wish(Some(to), now);
        }
    }

    fn close(&mut self, now: u64) {
        if self.shown() || self.open.contains(&true) && self.want.is_none() {
            self.wish(None, now);
        }
    }

    /// The menus are `open` now: what to ask of one of them, if anything.
    fn step(&mut self, open: [bool; 2], now: u64) -> Option<Ask> {
        for g in Group::BOTH {
            let i = g as usize;
            match (self.open[i], open[i]) {
                (false, true) => self.opened_at[i] = now,
                (true, false) => self.closed_at[i] = now,
                _ => {}
            }
        }
        self.open = open;
        self.correcting = false;
        if let Some(want) = self.want {
            let is = |g: Group| open[g as usize];
            let should = |g: Group| want == Some(g);
            if Group::BOTH.iter().all(|&g| is(g) == should(g)) {
                if self.last_ask == 0 || now.saturating_sub(self.last_ask) >= SETTLES_MS {
                    self.want = None;
                }
            } else if now.saturating_sub(self.since) > GIVE_UP_MS {
                self.want = None;
                self.refused = want.filter(|&g| !is(g));
                tracing::warn!(?want, ?open, "combined mod menu: a menu did not do as asked; it is left as it is");
            } else if let Some(g) = Group::BOTH.into_iter().find(|&g| is(g) && !should(g)) {
                // The one that goes first, so that both are never open at once.
                return self.ask(Ask::Close(g), g, now);
            } else if let Some(g) = want {
                return self.ask(Ask::Open(g), g, now);
            }
            return None;
        }
        // Left alone: a menu opened by its own buttons.
        let (tab, other) = (self.tab as usize, self.tab.other());
        if !open[other as usize] {
            return None;
        }
        let with = |at: u64| at != 0 && self.opened_at[other as usize].abs_diff(at) <= SAME_PRESS_MS;
        if open[tab] || with(self.closed_at[tab]) {
            self.correcting = true;
            return self.ask(Ask::Close(other), other, now);
        }
        // Wait until the tab's own menu can no longer be coming by the same press.
        if now.saturating_sub(self.opened_at[other as usize]) > SAME_PRESS_MS {
            self.tab = other;
        }
        None
    }

    fn ask(&mut self, ask: Ask, of: Group, now: u64) -> Option<Ask> {
        let at = &mut self.asked[of as usize];
        if *at != 0 && now.saturating_sub(*at) < ASK_AGAIN_MS {
            return None;
        }
        *at = now;
        self.last_ask = now;
        Some(ask)
    }
}

static STEER: Mutex<Steer> = Mutex::new(Steer::new());

// ---- The menus themselves -----------------------------------------------------

static HAS_KEROSENE: AtomicBool = AtomicBool::new(false);
static HAS_VISE: AtomicBool = AtomicBool::new(false);
/// Both menus answer: this is in charge.
static LINKED: AtomicBool = AtomicBool::new(false);
/// This listens to the ViceHook loaded now.
static LISTENS: AtomicBool = AtomicBool::new(false);
static KEROSENE_OPEN: AtomicBool = AtomicBool::new(false);
/// Kerosene was heard to open or close: this version tells.
static HEARD: AtomicBool = AtomicBool::new(false);
/// Kerosene was given its key and nothing was heard: it is left to itself,
/// until it is heard after all, or it or its settings change.
static DEAF: AtomicBool = AtomicBool::new(false);
/// The key Kerosene opens with (its `menu_key`).
static KEROSENE_KEY: AtomicI32 = AtomicI32::new(VK_F4);
/// `F4` is not the key of something else in Kerosene.
static F4_FREE: AtomicBool = AtomicBool::new(true);
/// What Kerosene is to do: nothing, open or close.
static KEROSENE_TO: AtomicU8 = AtomicU8::new(0);
const TO_OPEN: u8 = 1;
const TO_CLOSE: u8 = 2;
/// Presses made for the present wish.
static PRESSED: AtomicU32 = AtomicU32::new(0);
/// When a press was sent to the script thread that has not been made yet, else 0.
static PRESS_SENT: AtomicU64 = AtomicU64::new(0);
/// ViceHook drops an event nobody could take: a press older than this will not be made.
const PRESS_LOST_MS: u64 = 1000;
/// The key handlers of Kerosene (of each copy, and of an addon named after
/// it), 0 for a free place, and the functions of ViceHook they are given to
/// and taken from. ViceHook has ours once for all of them.
static HANDLERS: [AtomicUsize; 8] = [const { AtomicUsize::new(0) }; 8];
static OURS_IN: AtomicBool = AtomicBool::new(false);
static REGISTER: AtomicUsize = AtomicUsize::new(0);
static UNREGISTER: AtomicUsize = AtomicUsize::new(0);
/// The file VISE's menu was loaded from, if not `vise-menu.asi`.
static VISE_FILE: Mutex<String> = Mutex::new(String::new());
static PROFILE: OnceLock<PathBuf> = OnceLock::new();
/// Kerosene's own folder, beside the `Kerosene.asi` that was loaded. A profile
/// can have another one, left from when it was installed elsewhere.
static KEROSENE_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Player's wishes, from the window's thread to the next [`poll`].
static WISH: AtomicU8 = AtomicU8::new(0);
const WISH_TOGGLE: u8 = 1;
const WISH_OTHER: u8 = 2;
const WISH_KEROSENE: u8 = 4;
const WISH_VISE: u8 = 8;
static FROM_PAD: AtomicBool = AtomicBool::new(false);
static SHOWN: AtomicBool = AtomicBool::new(false);

/// The profile's folder, before its mods load.
pub fn scan_profile(dir: &Path) {
    let _ = PROFILE.set(dir.to_owned());
    crate::mod_keys::scan_profile(dir);
}

/// `mod_bridge` saw a menu being loaded (again, after a reload) from `path`.
/// The handlers stay: it may be an addon named after Kerosene, or a
/// second copy, and Kerosene takes its own back when it is unloaded.
pub fn note_loaded(group: Group, path: &Path) {
    let file = path.file_name().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
    match group {
        Group::Kerosene => {
            if file == "kerosene.asi" || file == "ezkerosene.asi" {
                KEROSENE_OPEN.store(false, Ordering::Release);
                *KEROSENE_DIR.lock().unwrap_or_else(|e| e.into_inner()) = path.parent().map(|d| d.join("Kerosene"));
            }
            DEAF.store(false, Ordering::Release);
            PRESS_SENT.store(0, Ordering::Release);
            HAS_KEROSENE.store(true, Ordering::Release);
        }
        Group::Vise => {
            if file != "vise-menu.asi" {
                *VISE_FILE.lock().unwrap_or_else(|e| e.into_inner()) = file;
            }
            HAS_VISE.store(true, Ordering::Release);
        }
    }
}

/// ViceHook's key handler: key, repeats, scan code, extended, with Alt, was down, is up.
type KeyHandler = unsafe extern "C" fn(u32, u16, u8, i32, i32, i32, i32);
type TakeHandler = unsafe extern "C" fn(KeyHandler);

/// What Kerosene is to call in place of `real` (`keyboardHandlerRegister`); 0 to leave it as it is.
pub fn kerosene_registers(real: usize) -> usize {
    if !on() {
        return 0;
    }
    REGISTER.store(real, Ordering::Release);
    register_ours as *const () as usize
}

/// The same for `keyboardHandlerUnregister`.
pub fn kerosene_unregisters(real: usize) -> usize {
    if !on() {
        return 0;
    }
    UNREGISTER.store(real, Ordering::Release);
    unregister_ours as *const () as usize
}

/// Keeps `handler`; false if there is no place left.
fn keep(places: &[AtomicUsize], handler: usize) -> bool {
    places.iter().any(|p| p.load(Ordering::Acquire) == handler)
        || places.iter().any(|p| p.compare_exchange(0, handler, Ordering::AcqRel, Ordering::Acquire).is_ok())
}

/// Forgets `handler`; true if it was the last one kept.
fn forget(places: &[AtomicUsize], handler: usize) -> bool {
    let had = places.iter().any(|p| p.compare_exchange(handler, 0, Ordering::AcqRel, Ordering::Acquire).is_ok());
    had && places.iter().all(|p| p.load(Ordering::Acquire) == 0)
}

unsafe extern "C" fn register_ours(handler: usize) {
    let real = REGISTER.load(Ordering::Acquire);
    if !keep(&HANDLERS, handler) {
        tracing::warn!("combined mod menu: too many key handlers; one gets its keys straight from ViceHook");
        if real != 0 {
            // SAFETY: ViceHook's own function with the handler it was called with.
            unsafe { std::mem::transmute::<usize, unsafe extern "C" fn(usize)>(real)(handler) }
        }
        return;
    }
    if real != 0 && !OURS_IN.swap(true, Ordering::AcqRel) {
        // SAFETY: ViceHook's own function; our handler lives as long as the program.
        unsafe { std::mem::transmute::<usize, TakeHandler>(real)(kerosene_key) }
    }
}

unsafe extern "C" fn unregister_ours(handler: usize) {
    let real = UNREGISTER.load(Ordering::Acquire);
    let kept = HANDLERS.iter().any(|p| p.load(Ordering::Acquire) == handler);
    if forget(&HANDLERS, handler) {
        OURS_IN.store(false, Ordering::Release);
        if real != 0 {
            // SAFETY: as above.
            unsafe { std::mem::transmute::<usize, TakeHandler>(real)(kerosene_key) }
        }
    } else if !kept && real != 0 {
        // One there was no place for, or a stranger's.
        // SAFETY: ViceHook's own function with the handler it was called with.
        unsafe { std::mem::transmute::<usize, unsafe extern "C" fn(usize)>(real)(handler) }
    }
}

/// Every key ViceHook reports, on its script thread: Kerosene gets all but the menu key.
unsafe extern "C" fn kerosene_key(key: u32, repeats: u16, scan: u8, extended: i32, alt: i32, was: i32, up: i32) {
    if is_active() && key == KEROSENE_KEY.load(Ordering::Relaxed) as u32 {
        return;
    }
    // SAFETY: the arguments ViceHook called with.
    unsafe { hand_over(key, repeats, scan, extended, alt, was, up) }
}

/// # Safety
/// On ViceHook's script thread, where Kerosene's handler is also taken away.
unsafe fn hand_over(key: u32, repeats: u16, scan: u8, extended: i32, alt: i32, was: i32, up: i32) {
    for place in &HANDLERS {
        let handler = place.load(Ordering::Acquire);
        if handler != 0 {
            // SAFETY: a handler that was registered and has not been taken back.
            unsafe { std::mem::transmute::<usize, KeyHandler>(handler)(key, repeats, scan, extended, alt, was, up) }
        }
    }
}

/// Whether a press of its menu key now makes Kerosene do what it is `to` do.
fn is_wanted(to: u8, open: bool) -> bool {
    to == TO_OPEN && !open || to == TO_CLOSE && open
}

/// ViceHook was loaded (again): whoever listened to the one before is forgotten.
pub fn note_vicehook_loaded() {
    OURS_IN.store(false, Ordering::Release);
    PRESS_SENT.store(0, Ordering::Release);
    LISTENS.store(false, Ordering::Release);
    LINKED.store(false, Ordering::Release);
}

/// Whether this decides which of the two menus is open.
#[inline]
pub fn is_active() -> bool {
    LINKED.load(Ordering::Acquire)
}

/// Whether the box with the two menus shows.
#[inline]
pub fn is_open() -> bool {
    SHOWN.load(Ordering::Acquire)
}

/// The key Kerosene means by `name` in its settings; none for `auto`, and for
/// what it does not know, which it takes for `auto` too.
fn key_of(name: &str) -> Option<i32> {
    let name = name.trim().to_ascii_lowercase();
    if let Some(n) = name.strip_prefix('f').and_then(|n| n.parse::<i32>().ok()) {
        return (1..=12).contains(&n).then_some(0x6F + n);
    }
    if let Some(code) = name.strip_prefix("0x") {
        return i32::from_str_radix(code, 16).ok().filter(|k| (1..256).contains(k));
    }
    if let [c @ (b'a'..=b'z' | b'0'..=b'9')] = name.as_bytes() {
        return Some(i32::from(c.to_ascii_uppercase()));
    }
    Some(match name.as_str() {
        "insert" => VK_INSERT,
        "delete" => 0x2E,
        "home" => 0x24,
        "end" => 0x23,
        "page up" => 0x21,
        "page down" => 0x22,
        "num *" => 0x6A,
        "num /" => 0x6F,
        "num -" => 0x6D,
        "num +" => 0x6B,
        "num 9" => 0x69,
        "num ." => 0x6E,
        "scroll lock" => 0x91,
        "pause" => 0x13,
        ";" => 0xBA,
        "=" => 0xBB,
        "," => 0xBC,
        "." => 0xBE,
        "/" => 0xBF,
        "[" => 0xDB,
        "]" => 0xDD,
        "'" => 0xDE,
        _ => return None,
    })
}

/// The keys Kerosene leaves to larp (its `kLarp`), which it takes for `auto`.
const LEFT_TO_LARP: [i32; 7] = [0x71, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79];
/// Where Kerosene's automatic key goes when it is another hotkey's (its
/// `kSpare`, less those).
const SPARE: [i32; 12] = [VK_F4, 0x7B, 0x7A, 0x72, 0x70, 0x24, 0x23, 0x21, 0x22, 0x2E, 0x13, 0x91];

/// The key that opens Kerosene by its settings `text`, as its `hotkey()` has
/// it, and whether `F4` is no other hotkey's.
fn menu_key(text: &str) -> (i32, bool) {
    let picked = |value: &str| key_of(value).filter(|k| !LEFT_TO_LARP.contains(k));
    let (mut menu, mut others) = (None, Vec::new());
    for (name, value) in text.lines().filter_map(|line| line.split_once('=')) {
        match name.trim() {
            "menu_key" => menu = picked(value),
            name if name.ends_with("_key") && !name.starts_with(['#', ';']) => others.extend(picked(value)),
            _ => {}
        }
    }
    let key = menu.or_else(|| SPARE.into_iter().find(|k| !others.contains(k))).unwrap_or(VK_F4);
    (key, !others.contains(&VK_F4))
}

/// `key = value` (or `"key": value`) of a settings text, whatever is around it.
fn setting<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines().find_map(|line| {
        let (name, value) = line.split_once(['=', ':'])?;
        (name.trim().trim_matches('"') == key).then(|| value.trim().trim_end_matches(',').trim())
    })
}

fn read_profile(places: &[&str]) -> String {
    let Some(dir) = PROFILE.get() else { return String::new() };
    places.iter().find_map(|p| std::fs::read_to_string(dir.join(p)).ok()).unwrap_or_default()
}

/// The file Kerosene keeps its settings in; there is none until it first saves them.
fn kerosene_file() -> Option<PathBuf> {
    Some(KEROSENE_DIR.lock().unwrap_or_else(|e| e.into_inner()).as_ref()?.join("settings.ini"))
}

fn kerosene_settings() -> String {
    kerosene_file().and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default()
}

/// Kerosene's keys, read again when its settings were written: they can be
/// changed in its own menu. Looks once a second.
fn follow_keys(now: u64) {
    static AT: AtomicU64 = AtomicU64::new(0);
    static WRITTEN: Mutex<Option<(Option<PathBuf>, Option<std::time::SystemTime>)>> = Mutex::new(None);
    if now < AT.load(Ordering::Acquire) {
        return;
    }
    AT.store(now + 1000, Ordering::Release);
    let file = kerosene_file();
    let at = file.as_ref().and_then(|f| std::fs::metadata(f).ok()?.modified().ok());
    let mut written = WRITTEN.lock().unwrap_or_else(|e| e.into_inner());
    if written.as_ref().is_some_and(|w| *w == (file.clone(), at)) {
        return;
    }
    *written = Some((file, at));
    drop(written);
    let (key, f4_free) = menu_key(&kerosene_settings());
    F4_FREE.store(f4_free, Ordering::Release);
    if KEROSENE_KEY.swap(key, Ordering::AcqRel) != key {
        DEAF.store(false, Ordering::Release);
        tracing::info!(key, f4_free, "combined mod menu: Kerosene's menu key");
    }
}

#[cfg(windows)]
mod link {
    use super::*;
    use std::ffi::{CStr, c_char, c_void};
    use windows_sys::Win32::Foundation::FreeLibrary;
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleExW, GetModuleHandleW, GetProcAddress};

    /// A mod's DLL, kept loaded while this is held: VISE and ViceHook can
    /// unload and load a plugin again while the game runs.
    struct Held(*mut c_void);

    impl Held {
        fn of(name: &str) -> Option<Self> {
            let name: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
            let mut module = std::ptr::null_mut();
            // SAFETY: a NUL-terminated name and room for the handle, which counts as a load.
            (unsafe { GetModuleHandleExW(0, name.as_ptr(), &mut module) } != 0 && !module.is_null()).then_some(Self(module))
        }

        /// VISE's menu, under its own name or the one it was last loaded by.
        fn vise() -> Option<Self> {
            Self::of("vise-menu.asi").or_else(|| {
                let other = VISE_FILE.lock().unwrap_or_else(|e| e.into_inner()).clone();
                (!other.is_empty()).then(|| Self::of(&other))?
            })
        }

        fn find(&self, name: &CStr) -> Option<unsafe extern "system" fn() -> isize> {
            // SAFETY: a module that is loaded and a NUL-terminated name.
            unsafe { GetProcAddress(self.0, name.as_ptr().cast()) }
        }
    }

    impl Drop for Held {
        fn drop(&mut self) {
            // SAFETY: gives back what `of` took.
            unsafe { FreeLibrary(self.0) };
        }
    }

    /// The start of VISE's `vise_menu_ext_v1`: it only ever grows at its end, and says how long it is.
    #[repr(C)]
    struct ViseExt {
        size: u32,
        major: u16,
        minor: u16,
        others: [usize; 6],
        is_menu_open: Option<unsafe extern "C" fn() -> i32>,
    }

    /// Whether VISE's menu is open; none if this VISE cannot be asked and told.
    pub fn vise_open() -> Option<bool> {
        let menu = Held::vise()?;
        menu.find(c"vise_menu_dev_action")?;
        let get = menu.find(c"vise_menu_get_ext_v1")?;
        // SAFETY: VISE's published signature: no arguments, a table that lives as long as the DLL.
        unsafe {
            let get: unsafe extern "C" fn() -> *const ViseExt = std::mem::transmute(get);
            let table = get();
            if table.is_null() || (*table).major != 1 || ((*table).size as usize) < std::mem::size_of::<ViseExt>() {
                return None;
            }
            (*table).is_menu_open.map(|open| open() != 0)
        }
    }

    pub fn vise_do(open: bool) {
        let Some(menu) = Held::vise() else { return };
        let Some(act) = menu.find(c"vise_menu_dev_action") else { return };
        let what = if open { c"open" } else { c"close" };
        // SAFETY: VISE's signature: two NUL-terminated texts, the second may be null. It only queues the command.
        let answer = unsafe {
            let act: unsafe extern "C" fn(*const c_char, *const c_char) -> i32 = std::mem::transmute(act);
            act(what.as_ptr(), std::ptr::null())
        };
        if answer != 0 {
            tracing::warn!(answer, open, "combined mod menu: VISE refused");
        }
    }

    unsafe extern "C" fn opened(_name: *const c_char, _json: *const c_char, _context: *mut c_void) {
        HEARD.store(true, Ordering::Release);
        DEAF.store(false, Ordering::Release);
        KEROSENE_OPEN.store(true, Ordering::Release);
    }

    unsafe extern "C" fn closed(_name: *const c_char, _json: *const c_char, _context: *mut c_void) {
        HEARD.store(true, Ordering::Release);
        DEAF.store(false, Ordering::Release);
        KEROSENE_OPEN.store(false, Ordering::Release);
    }

    /// Our own event ([`press_kerosene`]), on ViceHook's script thread.
    unsafe extern "C" fn press(_name: *const c_char, _json: *const c_char, _context: *mut c_void) {
        PRESS_SENT.store(0, Ordering::Release);
        if is_wanted(KEROSENE_TO.load(Ordering::Acquire), KEROSENE_OPEN.load(Ordering::Acquire)) {
            PRESSED.fetch_add(1, Ordering::AcqRel);
            let key = KEROSENE_KEY.load(Ordering::Relaxed) as u32;
            // SAFETY: the thread is the one ViceHook calls key handlers on.
            unsafe {
                hand_over(key, 1, 0, 0, 0, 0, 0);
                hand_over(key, 1, 0, 0, 0, 1, 1);
            }
        }
    }

    pub fn press_kerosene(now: u64) {
        type Emit = unsafe extern "C" fn(*const c_char, *const c_char) -> i32;
        let Some(hook) = Held::of("ViceHook.dll") else { return };
        let Some(emit) = hook.find(c"eventEmit") else { return };
        let sent_at = PRESS_SENT.load(Ordering::Acquire);
        if sent_at != 0 && now.saturating_sub(sent_at) < PRESS_LOST_MS {
            return;
        }
        PRESS_SENT.store(now, Ordering::Release);
        // SAFETY: ViceHook's published signature: two NUL-terminated texts, from any thread.
        let sent = unsafe { std::mem::transmute::<_, Emit>(emit)(c"liveleek.menu_key".as_ptr(), c"{}".as_ptr()) };
        if sent == 0 {
            PRESS_SENT.store(0, Ordering::Release);
        }
    }

    /// Hears Kerosene's menu from now on; false if this ViceHook has no events.
    pub fn listen() -> bool {
        type Handler = unsafe extern "C" fn(*const c_char, *const c_char, *mut c_void);
        type Subscribe = unsafe extern "C" fn(*mut c_void, *const c_char, Handler, *mut c_void) -> i32;
        let Some(hook) = Held::of("ViceHook.dll") else { return false };
        let Some(subscribe) = hook.find(c"eventSubscribe") else { return false };
        // SAFETY: ViceHook's published signature; the handlers live as long as the program, whose module they are given for.
        unsafe {
            let subscribe: Subscribe = std::mem::transmute(subscribe);
            let program = GetModuleHandleW(std::ptr::null());
            subscribe(program, c"kerosene.menu_opened".as_ptr(), opened, std::ptr::null_mut()) != 0
                && subscribe(program, c"kerosene.menu_closed".as_ptr(), closed, std::ptr::null_mut()) != 0
                && subscribe(program, c"liveleek.menu_key".as_ptr(), press, std::ptr::null_mut()) != 0
        }
    }
}

#[cfg(not(windows))]
mod link {
    pub fn vise_open() -> Option<bool> {
        None
    }
    pub fn vise_do(_open: bool) {}
    pub fn press_kerosene(_now: u64) {}
    pub fn listen() -> bool {
        false
    }
}

/// What both menus say, if both can be asked.
fn ask_menus(now: u64) -> Option<[bool; 2]> {
    static TRY_AT: AtomicU64 = AtomicU64::new(0);
    follow_keys(now);
    if HANDLERS.iter().all(|h| h.load(Ordering::Acquire) == 0) || !HAS_VISE.load(Ordering::Acquire) || DEAF.load(Ordering::Acquire) {
        LINKED.store(false, Ordering::Release);
        return None;
    }
    if !LINKED.load(Ordering::Acquire) {
        // The mods start one after another: looked for once a second until both are there.
        if now < TRY_AT.load(Ordering::Acquire) {
            return None;
        }
        TRY_AT.store(now + 1000, Ordering::Release);
    }
    let Some(vise) = link::vise_open() else {
        if LINKED.swap(false, Ordering::AcqRel) {
            tracing::info!("combined mod menu: VISE's menu went; Kerosene's works by itself again");
        }
        return None;
    };
    if !LISTENS.load(Ordering::Acquire) {
        if !link::listen() {
            return None;
        }
        LISTENS.store(true, Ordering::Release);
    }
    if !LINKED.swap(true, Ordering::AcqRel) {
        tracing::info!(kerosene_key = KEROSENE_KEY.load(Ordering::Relaxed), "combined mod menu: F4 opens Kerosene and VISE as two tabs");
    }
    Some([KEROSENE_OPEN.load(Ordering::Acquire), vise])
}

fn carry_out(ask: Ask, now: u64) {
    match ask {
        Ask::Open(Group::Vise) => link::vise_do(true),
        Ask::Close(Group::Vise) => link::vise_do(false),
        Ask::Open(Group::Kerosene) | Ask::Close(Group::Kerosene) => {
            // Its key does two things, so it is not pressed on and on: once until it
            // was heard, twice after that (the first may have met a loading screen).
            if PRESSED.load(Ordering::Acquire) >= if HEARD.load(Ordering::Acquire) { 2 } else { 1 } {
                return;
            }
            KEROSENE_TO.store(if matches!(ask, Ask::Open(_)) { TO_OPEN } else { TO_CLOSE }, Ordering::Release);
            link::press_kerosene(now);
        }
    }
}

/// `GetAsyncKeyState` and `GetKeyState` as VISE's menu gets them: the two keys it opens with are
/// not its own here.
pub fn vise_key_state(vk: i32, real: impl FnOnce(i32) -> i16) -> i16 {
    if is_active() && (vk == VK_F4 || vk == VK_INSERT) { 0 } else { real(vk) }
}

/// A message the title's pump took: true if it is this menu's and nobody else gets it.
/// `control` is asked whether Ctrl is held.
pub fn key_message(message: u32, wparam: usize, lparam: isize, control: impl FnOnce() -> bool) -> bool {
    const WM_KEYDOWN: u32 = 0x0100;
    const WM_KEYUP: u32 = 0x0101;
    if !matches!(message, WM_KEYDOWN | WM_KEYUP) || !is_active() {
        return false;
    }
    let pressed = message == WM_KEYDOWN && lparam & (1 << 30) == 0;
    let wish = if wparam == VK_F4 as usize && F4_FREE.load(Ordering::Relaxed) || wparam == KEROSENE_KEY.load(Ordering::Relaxed) as usize {
        WISH_TOGGLE
    } else if wparam == VK_TAB && is_open() && control() {
        WISH_OTHER
    } else {
        return false;
    };
    if pressed {
        FROM_PAD.store(false, Ordering::Release);
        WISH.fetch_or(wish, Ordering::AcqRel);
    }
    true
}

/// A click at `x`, `y` of a window `width` x `height`: true if it is on a tab.
pub fn handle_mouse_click(x: i32, y: i32, width: u32, height: u32) -> bool {
    if !is_open() || width == 0 || height == 0 {
        return false;
    }
    let tabs = *TABS.lock().unwrap_or_else(|e| e.into_inner());
    let (ox, oy) = (x as i64 * tabs.output.0 as i64 / width as i64, y as i64 * tabs.output.1 as i64 / height as i64);
    let on = |r: [i32; 4]| ox >= r[0] as i64 && ox <= r[2] as i64 && oy >= r[1] as i64 && oy <= r[3] as i64;
    let Some(i) = tabs.at.iter().position(|&r| on(r)) else { return false };
    WISH.fetch_or([WISH_KEROSENE, WISH_VISE][i], Ordering::AcqRel);
    true
}

/// The shoulder buttons: a short press that began with the box shown and ended
/// without any other button switches tabs. With the d-pad they are the menus' own.
#[derive(Default)]
struct Shoulders {
    before: u32,
    alone: u32,
    since: u64,
}

impl Shoulders {
    /// `held`: every button; `shoulders`: which of them are these.
    fn switches(&mut self, held: u32, shoulders: u32, shown: bool, now: u64) -> bool {
        let (down, up) = (held & !self.before, self.before & !held);
        self.before = held;
        if held.count_ones() > 1 {
            self.alone = 0;
        } else if shown && down & shoulders != 0 {
            (self.alone, self.since) = (down & shoulders, now);
        }
        let switches = shown && self.alone & up != 0 && now.saturating_sub(self.since) <= TAP_MS;
        self.alone &= held;
        switches
    }
}

/// Once a poll of the pads: carries out the player's wishes. `shoulders` are
/// the two shoulder buttons held, of `buttons`; `blocked` while Liveleek's own
/// menu has the input, which closes the box. The buttons the game is not to get.
pub fn poll(buttons: u32, shoulders: u32, blocked: bool) -> u32 {
    static PAD: Mutex<Shoulders> = Mutex::new(Shoulders { before: 0, alone: 0, since: 0 });
    static NEXT: AtomicU64 = AtomicU64::new(0);
    if !on() || !HAS_KEROSENE.load(Ordering::Relaxed) || !HAS_VISE.load(Ordering::Relaxed) {
        return 0;
    }
    let (shown, now) = (is_open(), now_ms());
    let switches = PAD.lock().unwrap_or_else(|e| e.into_inner()).switches(buttons, shoulders, shown, now);
    if buttons != 0 {
        FROM_PAD.store(true, Ordering::Release);
    }
    if switches {
        WISH.fetch_or(WISH_OTHER, Ordering::AcqRel);
    }
    let mask = if shown && !blocked { shoulders } else { 0 };
    // The menus are asked 30 times a second, at once when there is a wish.
    if WISH.load(Ordering::Acquire) == 0 && now < NEXT.load(Ordering::Acquire) {
        return mask;
    }
    NEXT.store(now + 33, Ordering::Release);
    let wish = WISH.swap(0, Ordering::AcqRel);
    let Some(open) = ask_menus(now) else {
        hide();
        return 0;
    };
    let (ask, shown, tab) = {
        let mut steer = STEER.lock().unwrap_or_else(|e| e.into_inner());
        let turn = steer.turn;
        if blocked {
            steer.close(now);
        } else if wish & WISH_TOGGLE != 0 {
            steer.toggle(now);
        } else if wish & WISH_OTHER != 0 {
            let to = steer.tab.other();
            steer.switch(to, now);
        } else if wish & WISH_KEROSENE != 0 {
            steer.switch(Group::Kerosene, now);
        } else if wish & WISH_VISE != 0 {
            steer.switch(Group::Vise, now);
        }
        let ask = steer.step(open, now);
        if steer.turn != turn || steer.want.is_none() && !steer.correcting {
            // Something else is wished, or it is done or given up: a press still on its way is not made.
            KEROSENE_TO.store(0, Ordering::Release);
            PRESSED.store(0, Ordering::Release);
        }
        if steer.refused.take() == Some(Group::Kerosene) && !HEARD.load(Ordering::Acquire) {
            DEAF.store(true, Ordering::Release);
            tracing::warn!("combined mod menu: this Kerosene does not say when its menu opens; both menus work by themselves");
        }
        (ask, steer.shown(), steer.tab)
    };
    if let Some(ask) = ask {
        carry_out(ask, now);
    }
    if shown { show(tab) } else { hide() }
    mask
}

// ---- VicePatch's title skip ----------------------------------------------------

/// Whether VicePatch's `skip-start` is to be kept from pressing buttons: until
/// a frame of the world was drawn, which the title screen has not.
pub fn title_shows() -> bool {
    static WORLD: AtomicBool = AtomicBool::new(false);
    static LAST: Mutex<Option<(Instant, u64, u64)>> = Mutex::new(None);
    if WORLD.load(Ordering::Relaxed) {
        return false;
    }
    let (frame, drawn) = larp_gpu::frames_and_draws();
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    match *last {
        Some((at, ..)) if at.elapsed().as_millis() < 1000 => {}
        Some((_, f, d)) => {
            *last = Some((Instant::now(), frame, drawn));
            if is_world(frame.saturating_sub(f), drawn.saturating_sub(d)) {
                WORLD.store(true, Ordering::Relaxed);
                tracing::info!("VicePatch: the title is over; its pad and keyboard functions are free");
                return false;
            }
        }
        None => *last = Some((Instant::now(), frame, drawn)),
    }
    true
}

/// The same line between a menu's draws and a world's as the pipeline makers' (`WORLD_DRAWS`).
fn is_world(frames: u64, draws: u64) -> bool {
    frames >= 5 && draws / frames >= 200
}

// ---- The box --------------------------------------------------------------------

/// Where the tabs are on the output, to click on.
#[derive(Clone, Copy)]
struct Tabs {
    output: (u32, u32),
    at: [[i32; 4]; 2],
}

/// None shown: places that hold no pixel.
const NO_TABS: Tabs = Tabs { output: (1, 1), at: [[0, 0, -1, -1]; 2] };
static TABS: Mutex<Tabs> = Mutex::new(NO_TABS);

/// A menu's place on the output: left, top and width, in pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Spot {
    x: f32,
    y: f32,
    w: f32,
}

/// Where Kerosene draws, from its settings (fractions of the window; its own defaults).
fn kerosene_spot(text: &str, w: f32, h: f32) -> Spot {
    let get = |key, or: f32, least: f32, most: f32| {
        setting(text, key).and_then(|v| v.parse::<f32>().ok()).filter(|v| v.is_finite()).unwrap_or(or).clamp(least, most)
    };
    Spot { x: get("menu_x", 0.030, 0.0, 0.75) * w, y: get("menu_y", 0.070, 0.0, 0.40) * h, w: get("menu_width", 0.250, 0.20, 0.34) * w }
}

/// Where VISE draws, from its settings, as its `compute_menu_layout` has it.
fn vise_spot(text: &str, w: f32, h: f32) -> Spot {
    // Only the "ui" part: other parts have positions of their own.
    let ui = text.split_once("\"ui\"").map_or("", |(_, rest)| rest.split_once('}').map_or(rest, |(ui, _)| ui));
    let get = |key, or: f32, least: f32, most: f32| {
        setting(ui, key).and_then(|v| v.parse::<f32>().ok()).filter(|v| v.is_finite()).unwrap_or(or).clamp(least, most)
    };
    let own = get("ui_scale", 1.0, 0.85, 1.5);
    let s = own * (h / 1080.0).max(1.0);
    let wide = (get("width", 0.225, 0.18, 0.30) * w * own).clamp(280.0 * s, (280.0 * s).max((480.0 * s).min(w - 16.0)));
    Spot {
        x: (get("pos_x", 0.024, 0.01, 0.75) * w).clamp(8.0, (w - wide - 8.0).max(8.0)),
        y: (get("pos_y", 0.036, 0.01, 0.40) * h).clamp(8.0, (h - 220.0).max(8.0)),
        w: wide,
    }
}

/// The box around the `active` menu: left, top, width, height, and how much of
/// it the tabs take. Both menus' boxes start at the same place.
fn frame_of(active: Group, spots: [Spot; 2], w: u32, h: u32) -> (u32, u32, u32, u32, u32) {
    let s = (h as f32 / 1080.0).clamp(0.75, 2.2);
    let above = spots[0].y.min(spots[1].y);
    // On a small output there is less room above the menus than the tabs would like.
    let (edge, tabs) = (6.0 * s, (38.0 * s).min(above - 1.0).max(20.0));
    let left = (spots[0].x.min(spots[1].x) - edge).max(0.0);
    let own = spots[active as usize];
    let right = (own.x + own.w + edge).min(w as f32);
    let top = (above - tabs - 2.0 * s).max(0.0);
    let bottom = (top + BOX_HEIGHT * h as f32).min(h as f32);
    (left as u32, top as u32, (right - left) as u32, (bottom - top) as u32, tabs as u32)
}

/// The box's height in outputs: both menus' longest pages end above it.
const BOX_HEIGHT: f32 = 0.76;

fn show(tab: Group) {
    static LAST: Mutex<Option<(Group, bool)>> = Mutex::new(None);
    let now = (tab, FROM_PAD.load(Ordering::Acquire));
    let was = SHOWN.swap(true, Ordering::AcqRel);
    if LAST.lock().unwrap_or_else(|e| e.into_inner()).replace(now) == Some(now) && was {
        return;
    }
    let (kerosene, vise) = (kerosene_settings(), read_profile(&["plugins/vise-menu-settings.json"]));
    larp_gpu::overlay::show_box(Arc::new(move |w, h| {
        let spots = [kerosene_spot(&kerosene, w as f32, h as f32), vise_spot(&vise, w as f32, h as f32)];
        let painted = paint_box(now.0, now.1, spots, w, h);
        if painted.is_none() {
            *TABS.lock().unwrap_or_else(|e| e.into_inner()) = NO_TABS;
        }
        painted
    }));
}

fn hide() {
    if SHOWN.swap(false, Ordering::AcqRel) {
        larp_gpu::overlay::hide_box();
    }
}

/// The tabs, over a pane that both menus draw on (they draw after us).
fn paint_box(active: Group, pad: bool, spots: [Spot; 2], out_w: u32, out_h: u32) -> Option<(u32, u32, Vec<[u8; 4]>)> {
    let (left, top, w, h, tabs) = frame_of(active, spots, out_w, out_h);
    if w < 260 || tabs < 20 || h <= tabs {
        return None;
    }
    let strip = paint_tabs(active, pad, w, tabs, (left as i32, top as i32), (out_w, out_h))?;
    larp_gpu::overlay::place_box(left, top, w);
    let mut all = vec![[12u8, 9, 24, 150]; w as usize * h as usize];
    all[..strip.len()].copy_from_slice(&strip);
    // A thin line around, in the colour of the tab that is open.
    let [r, g, b] = COLOURS[active as usize];
    let line = (h / 700).max(1) as usize;
    let (w_, h_) = (w as usize, h as usize);
    for y in tabs as usize..h_ {
        let row = &mut all[y * w_..(y + 1) * w_];
        if y >= h_ - line {
            row.fill([r, g, b, 190]);
        } else {
            row[..line].fill([r, g, b, 190]);
            row[w_ - line..].fill([r, g, b, 190]);
        }
    }
    Some((w, h, all))
}

const COLOURS: [[u8; 3]; 2] = [[53, 232, 255], [255, 77, 166]];

#[cfg(windows)]
fn paint_tabs(active: Group, pad: bool, w: u32, h: u32, at: (i32, i32), output: (u32, u32)) -> Option<Vec<[u8; 4]>> {
    use std::ffi::c_void;
    use windows_sys::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, CreateFontW,
        DIB_RGB_COLORS, DeleteDC, DeleteObject, ExtTextOutW, GetTextExtentPoint32W, SelectObject,
        SetBkMode, SetTextColor, TRANSPARENT,
    };
    let scale = h as f32 / 38.0;

    // Allocate top-down 32-bit BGRA DIB section so GDI draws crisp anti-aliased Bahnschrift text.
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            biHeight: -(h as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        },
        bmiColors: [unsafe { std::mem::zeroed() }],
    };

    let dc = unsafe { CreateCompatibleDC(std::ptr::null_mut()) };
    if dc.is_null() {
        return None;
    }
    let mut bits: *mut c_void = std::ptr::null_mut();
    let dib = unsafe { CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0) };
    if dib.is_null() || bits.is_null() {
        unsafe { DeleteDC(dc) };
        return None;
    }
    let old_bmp = unsafe { SelectObject(dc, dib) };

    let total = (w as usize) * (h as usize);
    let mut rgba = vec![[0u8; 4]; total];

    let blend_px = |buf: &mut [[u8; 4]], x: i32, y: i32, src: [u8; 4]| {
        if x < 0 || y < 0 || x >= w as i32 || y >= h as i32 || src[3] == 0 {
            return;
        }
        let dst = &mut buf[y as usize * w as usize + x as usize];
        let sa = src[3] as u32;
        let da = dst[3] as u32;
        let out_a = sa + (da * (255 - sa) + 127) / 255;
        if out_a == 0 {
            return;
        }
        for c in 0..3 {
            let num = src[c] as u32 * sa + dst[c] as u32 * da * (255 - sa) / 255;
            dst[c] = (num / out_a).min(255) as u8;
        }
        dst[3] = out_a.min(255) as u8;
    };

    // Signed distance to rounded rectangle for anti-aliased pills.
    let draw_rrect = |buf: &mut [[u8; 4]], x0: f32, y0: f32, x1: f32, y1: f32, rad: f32, fill: &dyn Fn(f32, f32) -> [u8; 4]| {
        let ix0 = (x0.floor() as i32 - 1).max(0);
        let iy0 = (y0.floor() as i32 - 1).max(0);
        let ix1 = (x1.ceil() as i32 + 1).min(w as i32 - 1);
        let iy1 = (y1.ceil() as i32 + 1).min(h as i32 - 1);
        let cx = (x0 + x1) * 0.5;
        let cy = (y0 + y1) * 0.5;
        let hx = (x1 - x0) * 0.5 - rad;
        let hy = (y1 - y0) * 0.5 - rad;
        for y in iy0..=iy1 {
            for x in ix0..=ix1 {
                let px = x as f32 + 0.5 - cx;
                let py = y as f32 + 0.5 - cy;
                let dx = (px.abs() - hx).max(0.0);
                let dy = (py.abs() - hy).max(0.0);
                let dist = (dx * dx + dy * dy).sqrt() - rad;
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                if cov > 0.0 {
                    let mut c = fill((x as f32 - x0) / (x1 - x0).max(1.0), (y as f32 - y0) / (y1 - y0).max(1.0));
                    c[3] = (c[3] as f32 * cov).round() as u8;
                    blend_px(buf, x, y, c);
                }
            }
        }
    };

    // The bar, square below where the pane joins it.
    draw_rrect(&mut rgba, 0.0, 0.0, w as f32, h as f32 + 12.0 * scale, 8.0 * scale, &|_, _| [16, 11, 32, 240]);
    let (edge, gap) = (8.0 * scale, 6.0 * scale);
    let key_w = (if pad { 34.0 } else { 66.0 }) * scale;
    let close_w = 78.0 * scale;
    let tabs_w = w as f32 - 2.0 * edge - 2.0 * key_w - close_w - 4.0 * gap;
    let tab_w = tabs_w / 2.0;
    let first = edge + key_w + gap;
    let tab_x = [first, first + tab_w + gap];
    let (y0, y1) = (4.0 * scale, h as f32);
    *TABS.lock().unwrap_or_else(|e| e.into_inner()) = Tabs {
        output,
        at: tab_x.map(|x| [at.0 + x as i32, at.1, at.0 + (x + tab_w) as i32, at.1 + h as i32]),
    };
    for g in Group::BOTH {
        let (x, [r, gr, b]) = (tab_x[g as usize], COLOURS[g as usize]);
        if g == active {
            draw_rrect(&mut rgba, x, y0, x + tab_w, y1 + 8.0 * scale, 6.0 * scale, &|_, ty| [r, gr, b, (90.0 - 40.0 * ty) as u8]);
            draw_rrect(&mut rgba, x, y1 - 3.0 * scale, x + tab_w, y1, 1.0, &|_, _| [r, gr, b, 255]);
        } else {
            draw_rrect(&mut rgba, x, y0, x + tab_w, y1 - 4.0 * scale, 6.0 * scale, &|_, _| [255, 255, 255, 14]);
        }
    }

    // Crisp GDI text into a black-background DIB, then composite its luma as alpha onto `rgba`.
    let draw_text_centered = |buf: &mut [[u8; 4]], cx: f32, cy: f32, text: &str, px_h: i32, weight: i32, rgb: [u8; 3]| {
        // Clear DIB to black
        unsafe { std::ptr::write_bytes(bits, 0, total * 4) };
        let face: Vec<u16> = "Bahnschrift\0".encode_utf16().collect();
        let font = unsafe {
            CreateFontW(-px_h, 0, 0, 0, weight, 0, 0, 0, 1, 0, 0, 4 /* ANTIALIASED_QUALITY */, 0, face.as_ptr())
        };
        if font.is_null() {
            return;
        }
        let old_f = unsafe { SelectObject(dc, font) };
        unsafe {
            SetBkMode(dc, TRANSPARENT as i32);
            SetTextColor(dc, 0x00FF_FFFF);
        }
        let wide: Vec<u16> = text.encode_utf16().collect();
        let mut sz = windows_sys::Win32::Foundation::SIZE { cx: 0, cy: 0 };
        unsafe { GetTextExtentPoint32W(dc, wide.as_ptr(), wide.len() as i32, &mut sz) };
        let tx = (cx - sz.cx as f32 * 0.5).round() as i32;
        let ty = (cy - sz.cy as f32 * 0.5).round() as i32;
        unsafe { ExtTextOutW(dc, tx, ty, 0, std::ptr::null(), wide.as_ptr(), wide.len() as u32, std::ptr::null()) };
        unsafe {
            SelectObject(dc, old_f);
            DeleteObject(font);
        }
        let dib_px = unsafe { std::slice::from_raw_parts(bits as *const [u8; 4], total) };
        let x0 = tx.max(0);
        let y0 = ty.max(0);
        let x1 = (tx + sz.cx + 2).min(w as i32);
        let y1 = (ty + sz.cy + 2).min(h as i32);
        for y in y0..y1 {
            for x in x0..x1 {
                let p = dib_px[y as usize * w as usize + x as usize];
                let a = p[0].max(p[1]).max(p[2]);
                if a > 0 {
                    blend_px(buf, x, y, [rgb[0], rgb[1], rgb[2], a]);
                }
            }
        }
    };

    let mid_y = h as f32 * 0.5;
    let size = |px: f32| (px * scale).round() as i32;
    let grey = [196, 200, 224];
    draw_text_centered(&mut rgba, edge + key_w * 0.5, mid_y, if pad { "LB" } else { "Ctrl+Tab" }, size(13.0), 600, grey);
    if pad {
        draw_text_centered(&mut rgba, tab_x[1] + tab_w + gap + key_w * 0.5, mid_y, "RB", size(13.0), 600, grey);
    }
    for (g, name) in [(Group::Kerosene, "KEROSENE"), (Group::Vise, "VISE")] {
        let (weight, colour) = if g == active { (700, [255, 255, 255]) } else { (400, [160, 156, 188]) };
        draw_text_centered(&mut rgba, tab_x[g as usize] + tab_w * 0.5, mid_y, name, size(18.0), weight, colour);
    }
    draw_text_centered(&mut rgba, w as f32 - edge - close_w * 0.5, mid_y, if F4_FREE.load(Ordering::Relaxed) { "F4  Close" } else { "Close" }, size(13.0), 600, grey);

    unsafe {
        SelectObject(dc, old_bmp);
        DeleteObject(dib);
        DeleteDC(dc);
    }
    Some(rgba)
}

#[cfg(not(windows))]
fn paint_tabs(_active: Group, _pad: bool, _w: u32, _h: u32, _at: (i32, i32), _output: (u32, u32)) -> Option<Vec<[u8; 4]>> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use Group::{Kerosene, Vise};

    /// Two menus that do as told a little later, as the real ones do.
    struct Menus {
        open: [bool; 2],
        soon: Vec<(u64, usize, bool)>,
    }

    fn run(steer: &mut Steer, menus: &mut Menus, now: &mut u64, ms: u64) {
        for _ in 0..ms / 33 {
            *now += 33;
            let (n, open) = (*now, &mut menus.open);
            menus.soon.retain(|&(at, i, o)| {
                if at <= n {
                    open[i] = o;
                }
                at > n
            });
            match steer.step(menus.open, n) {
                Some(Ask::Open(g)) => menus.soon.push((n + 80, g as usize, true)),
                Some(Ask::Close(g)) => menus.soon.push((n + 80, g as usize, false)),
                None => {}
            }
        }
    }

    fn start() -> (Steer, Menus, u64) {
        (Steer::new(), Menus { open: [false; 2], soon: Vec::new() }, 10_000)
    }

    #[test]
    fn f4_opens_one_menu_switches_and_closes() {
        let (mut s, mut m, mut now) = start();
        s.toggle(now);
        assert!(s.shown());
        run(&mut s, &mut m, &mut now, 500);
        assert_eq!((m.open, s.shown()), ([true, false], true));
        s.switch(Vise, now);
        run(&mut s, &mut m, &mut now, 500);
        assert_eq!((m.open, s.tab), ([false, true], Vise));
        s.toggle(now);
        run(&mut s, &mut m, &mut now, 500);
        assert_eq!((m.open, s.shown()), ([false, false], false));
        // The tab that was open last opens again.
        s.toggle(now);
        run(&mut s, &mut m, &mut now, 500);
        assert_eq!(m.open, [false, true]);
    }

    #[test]
    fn a_menu_closed_with_its_own_back_button_closes_the_box() {
        let (mut s, mut m, mut now) = start();
        s.toggle(now);
        run(&mut s, &mut m, &mut now, 500);
        m.open = [false, false];
        run(&mut s, &mut m, &mut now, 100);
        assert!(!s.shown());
        // And one press of F4 opens it again.
        s.toggle(now);
        run(&mut s, &mut m, &mut now, 500);
        assert_eq!(m.open, [true, false]);
    }

    #[test]
    fn the_pad_buttons_both_menus_share_open_and_close_one() {
        let (mut s, mut m, mut now) = start();
        // One press opens both, VISE seen first.
        m.open[1] = true;
        run(&mut s, &mut m, &mut now, 99);
        m.open[0] = true;
        run(&mut s, &mut m, &mut now, 600);
        assert_eq!((m.open, s.tab, s.shown()), ([true, false], Kerosene, true));
        // The next closes Kerosene and opens VISE.
        m.open = [false, true];
        run(&mut s, &mut m, &mut now, 600);
        assert_eq!((m.open, s.shown()), ([false, false], false));
    }

    #[test]
    fn a_menu_opened_by_itself_gets_the_box() {
        let (mut s, mut m, mut now) = start();
        m.open[1] = true;
        run(&mut s, &mut m, &mut now, 1000);
        assert_eq!((m.open, s.tab, s.shown()), ([false, true], Vise, true));
    }

    #[test]
    fn a_menu_that_does_not_answer_is_left_alone() {
        let (mut s, _, now) = start();
        s.toggle(now);
        let asks = (0..200).filter_map(|i| s.step([false, false], now + i * 33)).count();
        assert!(asks < 6, "{asks}");
        assert!(!s.shown());
    }

    #[test]
    fn a_shoulder_button_switches_when_let_go_alone() {
        const LB: u32 = 0x400;
        const RB: u32 = 0x800;
        let mut s = Shoulders::default();
        let mut now = 0;
        let mut go = |held, shown| {
            now += 50;
            s.switches(held, LB | RB, shown, now)
        };
        assert!(!go(RB, true) && go(0, true));
        // Both together never do, in whatever order they are let go.
        assert!(!go(LB, true) && !go(LB | RB, true) && !go(RB, true) && !go(0, true));
        // Nor the press that opened the menu (RB with the d-pad).
        assert!(!go(RB, false) && !go(RB, true) && !go(0, true));
        // Nor the one that closes it, let go before the menu has: with the d-pad it is the menus'.
        assert!(!go(RB, true) && !go(RB | 4, true) && !go(RB, true) && !go(0, true));
        // Nor one held to page through a list.
        assert!(!go(RB, true) && (0..10).all(|_| !go(RB, true)) && !go(0, true));
    }

    #[test]
    fn a_press_meant_to_undo_the_shared_buttons_stays_wanted() {
        // VISE's tab is open and closes; the same press opens Kerosene, which is to close again.
        let (mut s, mut m, mut now) = start();
        s.wish(Some(Vise), now);
        run(&mut s, &mut m, &mut now, 600);
        assert_eq!(m.open, [false, true]);
        assert_eq!(s.step([true, false], now + 33), Some(Ask::Close(Kerosene)));
        for i in 2..10 {
            assert_eq!(s.step([true, false], now + i * 33), None);
            assert!(s.correcting, "the script thread may take a few frames to make the press");
        }
        assert_eq!(s.step([false, false], now + 400), None);
        assert!(!s.correcting && !s.shown());
    }

    #[test]
    fn a_second_f4_before_the_first_shows_still_closes() {
        let (mut s, mut m, mut now) = start();
        s.toggle(now);
        run(&mut s, &mut m, &mut now, 33);
        assert_eq!((m.open, m.soon.len()), ([false, false], 1), "asked, not open yet");
        s.toggle(now);
        run(&mut s, &mut m, &mut now, 800);
        assert_eq!((m.open, s.shown()), ([false, false], false));
    }

    #[test]
    fn a_menu_that_refuses_is_named_once() {
        let (mut s, _, now) = start();
        s.toggle(now);
        let refused = (0..200).filter_map(|i| s.step([false, false], now + i * 33).map_or(s.refused.take(), |_| None)).collect::<Vec<_>>();
        assert_eq!(refused, [Kerosene]);
    }

    #[test]
    fn an_addon_or_second_copy_does_not_cost_kerosene_its_keys() {
        let places = [const { AtomicUsize::new(0) }; 2];
        assert!(keep(&places, 11) && keep(&places, 11) && keep(&places, 22));
        assert!(!keep(&places, 33), "no place left");
        // The old copy goes after the new one came: ours stays with ViceHook until the last is gone.
        assert!(!forget(&places, 11) && !forget(&places, 11));
        assert!(forget(&places, 22));
    }

    #[test]
    fn kerosenes_menu_key_is_found_as_it_finds_it() {
        assert_eq!(menu_key(""), (VK_F4, true));
        assert_eq!(menu_key("menu_key=auto\nnoclip_key=auto\nclean_key=none\n"), (VK_F4, true));
        for (name, key) in [("F3", 0x72), ("Page Up", 0x21), ("Num *", 0x6A), ("k", 0x4B), ("7", 0x37), ("=", 0xBB), ("0x2E", 0x2E)] {
            assert_eq!(menu_key(&format!("menu_key={name}")), (key, true), "{name}");
        }
        // F4 picked for another hotkey: the menu's own moves on, and F4 stays that hotkey's.
        assert_eq!(menu_key("menu_key=auto\nnoclip_key=F4\n"), (0x7B, false));
        assert_eq!(menu_key("menu_key=auto\nnoclip_key=F4\nghost_key=F12\n"), (0x7A, false));
        // A key of larp's, or a name it does not know, is automatic to Kerosene.
        assert_eq!((menu_key("menu_key=F9"), menu_key("menu_key=Banana")), ((VK_F4, true), (VK_F4, true)));
    }

    #[test]
    fn no_click_is_on_a_tab_that_was_not_painted() {
        for [left, top, right, bottom] in NO_TABS.at {
            assert!(!(0 >= left && 0 <= right && 0 >= top && 0 <= bottom));
        }
    }

    #[test]
    fn places_and_keys_come_from_the_mods_settings() {
        let k = kerosene_spot("menu_x=0.100\nmenu_width=9\n", 1000.0, 1000.0);
        assert_eq!((k.x, k.y, k.w), (100.0, 70.0, 340.0));
        // VISE's own position is its "ui" part's, not that of a saved outfit or place.
        let v = vise_spot("{ \"pos_x\": 0.7,\n \"ui\": {\n \"pos_x\": 0.1000,\n \"pos_y\": 0.2000,\n }\n}", 1920.0, 1080.0);
        assert_eq!((v.x, v.y, v.w), (192.0, 216.0, 432.0));
    }

    #[test]
    fn the_box_holds_both_menus() {
        for (w, h) in [(1280, 720), (1920, 1080), (3440, 1440), (3840, 2160)] {
            let spots = [kerosene_spot("", w as f32, h as f32), vise_spot("", w as f32, h as f32)];
            for g in Group::BOTH {
                let (s, (x, y, bw, bh, tabs)) = (spots[g as usize], frame_of(g, spots, w, h));
                assert!(x as f32 <= s.x && (x + bw) as f32 + 1.0 >= s.x + s.w, "{w}x{h}: {s:?}");
                assert!((y + tabs) as f32 <= s.y + 1.0, "{w}x{h}: tabs over {s:?}");
                assert!(x + bw <= w && y + bh <= h);
                assert_eq!((x, y), { let o = frame_of(g.other(), spots, w, h); (o.0, o.1) }, "the box stays where it is");
            }
        }
    }

    #[test]
    fn a_press_is_made_only_while_it_does_what_is_wanted() {
        assert!(is_wanted(TO_OPEN, false) && is_wanted(TO_CLOSE, true));
        assert!(!is_wanted(TO_OPEN, true) && !is_wanted(TO_CLOSE, false) && !is_wanted(0, true) && !is_wanted(0, false));
    }

    #[test]
    fn a_title_screen_is_not_the_world() {
        assert!(!is_world(60, 60 * 120));
        assert!(is_world(30, 30 * 2_000));
        assert!(!is_world(1, 5_000));
    }
}
