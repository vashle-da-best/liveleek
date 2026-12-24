//! The world's stands (`LARP_STANDS`, on; build 1.0.2.1 only): the title goes
//! on ticking and showing pictures while its game's clock does not move. One
//! line in the log for each of 0.3 s and more, with what the title says about
//! it, and one at the end. A stand makes pictures cheaper, so a frame rate
//! alone flatters a run that stands.
//!
//! Read at the start of each in-game tick, never written:
//! - `SYS_PAUSE`: a byte, not 0 while the title itself pauses the game;
//! - its open pause requests of kind 1 and of kind 2 (counted anew at each of
//!   its clock updates). Of its callers only the collision check asks for kind 2;
//! - the request the collision check holds (0x23D5150: not 0 while a piece of
//!   collision within 10 m of the streaming focus is not in place);
//! - the game's clock, in milliseconds;
//! - whether a script has set the streaming focus (2: it has);
//! - the user's and the menu's pause, which are no stands.

use std::sync::Mutex;
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use std::sync::atomic::{AtomicBool, AtomicUsize};

use crate::placing;

const SYS_PAUSE: usize = 0x0744_6278;
const KIND_1: usize = 0x0744_62f0;
const KIND_2: usize = 0x0744_62f4;
const CHECK_REQUEST: usize = 0x0aad_3fb0;
const GAME_CLOCK: usize = 0x0abb_ef40;
const FOCUS: usize = 0x0ab5_6f20;
const USER_PAUSE: usize = 0x0abb_e2e0;
const MENU_PAUSE: usize = 0x0abb_e2e1;
const FOCUS_BY_SCRIPT: u32 = 2;

/// A stand shorter than this gets no line of its own.
const LINE_US: u64 = 300_000;
/// A longer time between two ticks is no part of a stand: the title was
/// elsewhere (loading, its menus).
const GAP_US: u64 = 2_000_000;
/// Ticks in a row with the clock moving that end a stand: a pause given back
/// and taken again at once is one stand.
const MOVING: u32 = 3;
/// A longer step of the clock between two ticks (milliseconds) is no time
/// played: another game was loaded, and the clock set, backwards too.
const JUMP_MS: u32 = 10_000;
/// Lines of single stands in a run; the totals go on.
const LINES: u32 = 500;

/// What a tick finds.
#[derive(Clone, Copy, Default)]
struct Seen {
    sys_pause: u8,
    kinds: [u32; 2],
    check: bool,
    clock: u32,
    script_focus: bool,
    /// The user's or the menu's pause.
    player_pause: bool,
}

impl Seen {
    /// # Safety
    /// The places above, from `base` on, are readable ([`readable`]).
    unsafe fn read(base: usize) -> Seen {
        // SAFETY: by contract; each is aligned to its size.
        unsafe {
            let byte = |at: usize| ((base + at) as *const u8).read_volatile();
            let word = |at: usize| ((base + at) as *const u32).read_volatile();
            Seen {
                sys_pause: byte(SYS_PAUSE),
                kinds: [word(KIND_1), word(KIND_2)],
                check: ((base + CHECK_REQUEST) as *const u64).read_volatile() != 0,
                clock: word(GAME_CLOCK),
                script_focus: word(FOCUS) == FOCUS_BY_SCRIPT,
                player_pause: byte(USER_PAUSE) != 0 || byte(MENU_PAUSE) != 0,
            }
        }
    }
}

/// A stand under way: from the last tick with the clock moving to the last
/// one without.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Stand {
    from: u64,
    to: u64,
    clock_from: u32,
    clock_to: u32,
    /// Ticks in a row, up to now, with the clock moving.
    moving: u32,
    /// Ticks without; those of them with `SYS_PAUSE`, with the check's
    /// request, and with that, a request of kind 2 and `SYS_PAUSE` at once.
    ticks: u32,
    paused: u32,
    checked: u32,
    held: u32,
    sys_pause: u8,
    kinds: [u32; 2],
    script_focus: bool,
    /// The placing thread's longest work without a rest meanwhile.
    worked: u64,
}

/// Why the world stood, as far as the title says.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Why {
    Collision,
    OtherPause,
    NoPause,
}

impl Stand {
    fn length(&self) -> u64 {
        self.to - self.from
    }

    fn why(&self) -> Why {
        // (Most of it: another pause that a short wait for collision falls
        // into is not that wait's.)
        if self.held > 0 && self.held * 2 >= self.ticks {
            Why::Collision
        } else if self.paused > 0 {
            Why::OtherPause
        } else {
            Why::NoPause
        }
    }

    fn line(&self, totals: &Totals) -> String {
        format!(
            "the world stood for {:.2} s ({} ticks) while pictures went on: {}. The game's clock moved {:.3} s; most open pause \
             requests: kind 1 {}, kind 2 {}; the collision check's own request on {} ticks, SYS_PAUSE ({:#x}) on {}; the \
             placing thread worked up to {:.2} s without a rest; streaming focus set by a script: {}. So far {} such \
             stands, {:.1} s",
            self.length() as f64 / 1e6,
            self.ticks,
            match self.why() {
                Why::Collision => "the title waits for collision near the streaming focus",
                Why::OtherPause if self.held > 0 => "the title pauses, for collision only a smaller part of it",
                Why::OtherPause => "the title pauses, not for collision",
                Why::NoPause => "no pause of the title seen",
            },
            f64::from(self.clock_to.wrapping_sub(self.clock_from)) / 1e3,
            self.kinds[0],
            self.kinds[1],
            self.checked,
            self.sys_pause,
            self.paused,
            self.worked as f64 / 1e6,
            if self.script_focus { "yes" } else { "no" },
            totals.stands(),
            totals.seconds(),
        )
    }
}

/// The stands so far: [`totals`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Totals {
    /// Those of 0.3 s and more: how many and how long in microseconds, by
    /// what the title says: waits for collision, another pause, no pause.
    pub counts: [u32; 3],
    pub us: [u64; 3],
    /// The longest of them.
    pub longest_us: u64,
    /// Shorter ones.
    pub short: u32,
    pub short_us: u64,
    /// The time looked at: in-game ticks without the user's or menu's pause.
    pub watched_us: u64,
}

impl Totals {
    pub fn stands(&self) -> u32 {
        self.counts.iter().sum()
    }

    pub fn seconds(&self) -> f64 {
        self.us.iter().sum::<u64>() as f64 / 1e6
    }

    fn line(&self) -> String {
        let by = |i: usize| format!("{} ({:.1} s)", self.counts[i], self.us[i] as f64 / 1e6);
        format!(
            "stands of the world of 0.3 s and more: {}, {:.1} s stood of {:.1} s in the game, longest {:.2} s; the title waited \
             for collision in {}, paused otherwise in {}, no pause seen in {}; shorter ones: {} ({:.1} s)",
            self.stands(),
            self.seconds(),
            self.watched_us as f64 / 1e6,
            self.longest_us as f64 / 1e6,
            by(0),
            by(1),
            by(2),
            self.short,
            self.short_us as f64 / 1e6
        )
    }
}

struct Counter {
    /// The last tick: when, and the clock.
    last: Option<(u64, u32)>,
    open: Option<Stand>,
    totals: Totals,
    lines: u32,
}

impl Counter {
    const fn new() -> Self {
        Counter {
            last: None,
            open: None,
            totals: Totals { counts: [0; 3], us: [0; 3], longest_us: 0, short: 0, short_us: 0, watched_us: 0 },
            lines: 0,
        }
    }

    /// A tick at `now`; `worked`: the placing thread's since the last one.
    /// The line of a stand that is over.
    fn tick(&mut self, now: u64, seen: &Seen, worked: u64) -> Option<String> {
        let (last, clock) = self.last.replace((now, seen.clock))?;
        let jumped = seen.clock.wrapping_sub(clock) > JUMP_MS;
        if seen.player_pause || jumped || now.saturating_sub(last) > GAP_US {
            return self.close();
        }
        self.totals.watched_us += now.saturating_sub(last);
        if seen.clock != clock {
            let open = self.open.as_mut()?;
            open.moving += 1;
            return if open.moving >= MOVING { self.close() } else { None };
        }
        let open = self.open.get_or_insert(Stand { from: last, clock_from: clock, ..Stand::default() });
        (open.to, open.clock_to, open.moving) = (now, clock, 0);
        open.ticks += 1;
        open.paused += u32::from(seen.sys_pause != 0);
        open.checked += u32::from(seen.check);
        open.held += u32::from(seen.check && seen.kinds[1] > 0 && seen.sys_pause != 0);
        open.sys_pause |= seen.sys_pause;
        open.kinds = [0, 1].map(|i| open.kinds[i].max(seen.kinds[i]));
        open.script_focus |= seen.script_focus;
        open.worked = open.worked.max(worked);
        None
    }

    /// The stand under way is over: counted, and its line if it gets one.
    fn close(&mut self) -> Option<String> {
        let stand = self.open.take()?;
        let us = stand.length();
        if us < LINE_US {
            self.totals.short += 1;
            self.totals.short_us += us;
            return None;
        }
        let why = stand.why() as usize;
        self.totals.counts[why] += 1;
        self.totals.us[why] += us;
        self.totals.longest_us = self.totals.longest_us.max(us);
        self.lines += 1;
        (self.lines <= LINES).then(|| stand.line(&self.totals))
    }
}

/// The title's image, once its places are known to be readable (0: not read).
static BASE: AtomicUsize = AtomicUsize::new(0);
static COUNTER: Mutex<Counter> = Mutex::new(Counter::new());
/// The placing thread's calls are ours.
static PLACED: AtomicBool = AtomicBool::new(false);

/// Whether `len` bytes at `at` are memory that can be read.
fn readable(at: usize, len: usize) -> bool {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY, PAGE_GUARD,
        PAGE_READONLY, PAGE_READWRITE, PAGE_WRITECOPY, VirtualQuery,
    };
    const READ: u32 =
        PAGE_READONLY | PAGE_READWRITE | PAGE_WRITECOPY | PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY;
    // SAFETY: plain data, filled by the query.
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a query of any address.
    let known = unsafe { VirtualQuery(at as *const _, &mut info, size_of::<MEMORY_BASIC_INFORMATION>()) } != 0;
    known
        && info.State == MEM_COMMIT
        && info.Protect & READ != 0
        && info.Protect & PAGE_GUARD == 0
        && at + len <= info.BaseAddress as usize + info.RegionSize
}

/// Whether a value of `LARP_STANDS` leaves it on.
fn on_for(value: Option<&str>) -> bool {
    !value.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
}

/// Starts the count (`LARP_STANDS`) and the placing thread's turn
/// (`LARP_PLACING_TURN`) in the image at `base`, if it is build 1.0.2.1
/// (`blake3_hex`); nothing is touched or read in another.
///
/// # Safety
/// `base` is the mapped title image and no title thread runs yet.
pub unsafe fn install(blake3_hex: &str, base: usize) {
    let (counts, turns) = (on_for(std::env::var("LARP_STANDS").ok().as_deref()), placing::turns_wanted());
    if !counts && !turns {
        return;
    }
    if !blake3_hex.to_ascii_lowercase().starts_with(placing::BUILD_1_0_2_1) {
        tracing::info!("stands of the world: not for this build; LARP_PLACING_TURN does nothing either");
        return;
    }
    // SAFETY: the caller's.
    match unsafe { placing::install(base) } {
        Ok(()) => PLACED.store(true, Release),
        Err(e) => tracing::warn!("placing thread: {e}; its work is not timed and LARP_PLACING_TURN does nothing"),
    }
    let places = [
        (SYS_PAUSE, 1),
        (KIND_1, 4),
        (KIND_2, 4),
        (CHECK_REQUEST, 8),
        (GAME_CLOCK, 4),
        (FOCUS, 4),
        (USER_PAUSE, 1),
        (MENU_PAUSE, 1),
    ];
    if counts {
        match places.iter().find(|&&(at, len)| !readable(base + at, len)) {
            None => BASE.store(base, Release),
            Some((at, _)) => tracing::warn!("stands of the world: title+{at:#x} cannot be read; not counted"),
        }
    }
    tracing::info!(
        "stands of the world: {}; the placing thread is {}",
        if BASE.load(Relaxed) != 0 { "counted, a line for each of 0.3 s and more and one at the end (LARP_STANDS)" } else { "not counted" },
        match (PLACED.load(Relaxed), turns) {
            (false, _) => "not timed",
            (true, false) => "timed, its priority left alone (LARP_PLACING_TURN)",
            (true, true) => "raised to the job pools' priority while it works over 0.2 s without a rest (LARP_PLACING_TURN=1)",
        }
    );
    unsafe extern "C" {
        fn atexit(f: extern "C" fn()) -> i32;
    }
    extern "C" fn at_crt_exit() {
        let _ = std::panic::catch_unwind(finish);
    }
    // SAFETY: registers a function of ours with the C runtime.
    unsafe { atexit(at_crt_exit) };
}

/// The title's update thread begins an in-game tick.
pub fn tick() {
    let base = BASE.load(Acquire);
    let placed = PLACED.load(Relaxed);
    if base == 0 && !placed {
        return;
    }
    let now = placing::now_us();
    if placed {
        placing::look(now);
    }
    if base == 0 {
        return;
    }
    // SAFETY: found readable at `install`: the image's own data.
    let seen = unsafe { Seen::read(base) };
    // (Held elsewhere only by `finish` and `totals`.)
    let Ok(mut counter) = COUNTER.try_lock() else { return };
    let line = counter.tick(now, &seen, placing::worked(now));
    drop(counter);
    if let Some(line) = line {
        tracing::info!("{line}");
    }
}

/// The stands that are over.
pub fn totals() -> Totals {
    COUNTER.lock().unwrap_or_else(|e| e.into_inner()).totals
}

/// The run ends, by whichever way comes first: the lines of the end, once.
pub fn finish() {
    static DONE: AtomicBool = AtomicBool::new(false);
    if (BASE.load(Relaxed) == 0 && !PLACED.load(Relaxed)) || DONE.swap(true, Relaxed) {
        return;
    }
    if BASE.load(Relaxed) != 0
        // (Not waited for: at the process's end a thread may be gone with it.)
        && let Ok(mut counter) = COUNTER.try_lock()
    {
        let (line, totals) = (counter.close(), counter.totals);
        drop(counter);
        if let Some(line) = line {
            tracing::info!("{line}");
        }
        tracing::info!("{}", totals.line());
    }
    if let Some(line) = placing::said() {
        tracing::info!("{line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs `counter` from `at` on through ticks of 40 ms, each with the
    /// clock's step and what else it finds; the lines.
    fn run(counter: &mut Counter, at: &mut u64, clock: &mut u32, ticks: impl IntoIterator<Item = (u32, Seen, u64)>) -> Vec<String> {
        ticks
            .into_iter()
            .filter_map(|(step, seen, worked)| {
                *at += 40_000;
                *clock = clock.wrapping_add(step);
                counter.tick(*at, &Seen { clock: *clock, ..seen }, worked)
            })
            .collect()
    }

    fn times(n: usize, step: u32, seen: Seen) -> impl Iterator<Item = (u32, Seen, u64)> {
        std::iter::repeat_n((step, seen, 0), n)
    }

    const HELD: Seen = Seen { sys_pause: 2, kinds: [0, 1], check: true, clock: 0, script_focus: true, player_pause: false };

    #[test]
    fn a_stand_is_said_with_its_length_and_its_cause() {
        // (The clock passes its end on the way: only differences count.)
        let (mut c, mut at, mut clock) = (Counter::new(), 0, u32::MAX - 100);
        assert!(run(&mut c, &mut at, &mut clock, times(100, 40, Seen::default())).is_empty());
        let mut held: Vec<_> = times(25, 0, HELD).collect();
        held[7].2 = 4_100_000;
        assert!(run(&mut c, &mut at, &mut clock, held).is_empty());
        let lines = run(&mut c, &mut at, &mut clock, times(10, 40, Seen::default()));
        assert_eq!(lines.len(), 1);
        println!("{}\n{}", lines[0], c.totals.line());
        for part in [
            "stood for 1.00 s (25 ticks)",
            "waits for collision",
            "clock moved 0.000 s",
            "kind 1 0, kind 2 1",
            "request on 25 ticks",
            "SYS_PAUSE (0x2) on 25",
            "up to 4.10 s",
            "by a script: yes",
            "So far 1 such stands, 1.0 s",
        ] {
            assert!(lines[0].contains(part), "{part}: {}", lines[0]);
        }
        assert_eq!((c.totals.counts, c.totals.us), ([1, 0, 0], [1_000_000, 0, 0]));
        assert_eq!(c.totals.watched_us, 134 * 40_000);
    }

    #[test]
    fn a_pause_taken_again_at_once_is_one_stand_and_the_clocks_step_is_said() {
        let (mut c, mut at, mut clock) = (Counter::new(), 0, 5);
        let ticks = times(5, 40, Seen::default())
            .chain(times(10, 0, HELD))
            .chain(times(2, 33, Seen::default()))
            .chain(times(10, 0, Seen { check: false, kinds: [2, 0], ..HELD }))
            .chain(times(3, 40, Seen::default()));
        let lines = run(&mut c, &mut at, &mut clock, ticks);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("0.88 s (20 ticks)") && lines[0].contains("moved 0.066 s"), "{}", lines[0]);
        assert!(lines[0].contains("kind 1 2, kind 2 1; the collision check's own request on 10 ticks"), "{}", lines[0]);
        assert_eq!(c.totals.counts, [1, 0, 0]);
    }

    #[test]
    fn other_pauses_and_none_are_told_apart_and_short_ones_only_counted() {
        let (mut c, mut at, mut clock) = (Counter::new(), 0, 5);
        let go = || times(5, 40, Seen::default());
        let other = Seen { check: false, kinds: [1, 0], sys_pause: 1, ..HELD };
        let ticks = go()
            .chain(times(10, 0, other))
            .chain(go())
            .chain(times(20, 0, Seen::default()))
            .chain(go())
            .chain(times(7, 0, HELD))
            .chain(go());
        let lines = run(&mut c, &mut at, &mut clock, ticks);
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("pauses, not for collision") && lines[1].contains("no pause of the title seen"), "{lines:?}");
        assert_eq!((c.totals.counts, c.totals.us), ([0, 1, 1], [0, 400_000, 800_000]));
        assert_eq!((c.totals.short, c.totals.short_us, c.totals.longest_us), (1, 280_000, 800_000));
    }

    #[test]
    fn the_players_pause_and_time_away_are_no_stands() {
        let (mut c, mut at, mut clock) = (Counter::new(), 0, 5);
        let menu = Seen { player_pause: true, sys_pause: 1, ..Seen::default() };
        assert!(run(&mut c, &mut at, &mut clock, times(5, 40, Seen::default()).chain(times(500, 0, menu))).is_empty());
        assert_eq!((c.totals.stands(), c.totals.short), (0, 0));
        // A stand the menu cuts off ends where it was.
        let lines = run(&mut c, &mut at, &mut clock, times(10, 0, HELD).chain(times(50, 0, menu)));
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("stood for 0.40 s"), "{}", lines[0]);
        // Ten seconds without a tick, the clock where it was.
        at += 10_000_000;
        assert!(run(&mut c, &mut at, &mut clock, times(1, 0, Seen::default())).is_empty());
        assert_eq!(c.totals.stands(), 1);
        // One still open at the end counts to its last tick.
        assert!(run(&mut c, &mut at, &mut clock, times(20, 0, HELD)).is_empty());
        assert!(c.close().is_some_and(|line| line.contains("0.80 s")));
        assert_eq!(c.totals.stands(), 2);
    }

    #[test]
    fn one_tick_of_collision_does_not_name_a_long_pause_of_another_kind() {
        let (mut c, mut at, mut clock) = (Counter::new(), 0, 5);
        let other = Seen { check: false, kinds: [1, 0], sys_pause: 1, ..HELD };
        let ticks = times(5, 40, Seen::default())
            .chain(times(1, 0, HELD))
            .chain(times(50, 0, other))
            .chain(times(3, 40, Seen::default()))
            // Kind 2 and the check's request, but never at once: no proof.
            .chain(times(10, 0, Seen { kinds: [0, 0], ..HELD }))
            .chain(times(10, 0, Seen { check: false, ..HELD }))
            .chain(times(3, 40, Seen::default()));
        let lines = run(&mut c, &mut at, &mut clock, ticks);
        assert_eq!(c.totals.counts, [0, 2, 0], "{lines:?}");
        assert!(lines[0].contains("only a smaller part") && lines[0].contains("request on 1 ticks"), "{}", lines[0]);
        assert!(lines[1].contains("not for collision"), "{}", lines[1]);
    }

    #[test]
    fn a_clock_set_by_a_load_ends_a_stand_and_is_not_counted_in_it() {
        for to in [100u32, 90_000_000] {
            let (mut c, mut at, mut clock) = (Counter::new(), 0, 5_000_000);
            assert!(run(&mut c, &mut at, &mut clock, times(10, 0, HELD)).is_empty());
            let jump = to.wrapping_sub(clock);
            let lines = run(&mut c, &mut at, &mut clock, times(1, jump, HELD).chain(times(10, 0, HELD)).chain(times(3, 40, HELD)));
            assert_eq!(lines.len(), 2, "{lines:?}");
            assert!(lines.iter().all(|line| line.contains("clock moved 0.000 s")), "{lines:?}");
            assert_eq!(c.totals.us[0], 360_000 + 400_000);
        }
    }

    #[test]
    fn a_run_full_of_stands_does_not_fill_the_log() {
        let (mut c, mut at, mut clock) = (Counter::new(), 0, 5);
        let ticks = (0..700).flat_map(|_| times(10, 0, HELD).chain(times(3, 40, Seen::default())));
        assert_eq!(run(&mut c, &mut at, &mut clock, ticks).len(), LINES as usize);
        assert_eq!(c.totals.stands(), 700);
    }

    #[test]
    fn only_memory_that_can_be_read_is_taken() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_NOACCESS, PAGE_READONLY, VirtualAlloc};
        let word = 5u64;
        assert!(readable(&raw const word as usize, 8));
        assert!(!readable(0, 1));
        // SAFETY: fresh pages of ours: one readable, one only reserved, one no access.
        unsafe {
            let at = VirtualAlloc(std::ptr::null(), 3 * 4096, MEM_RESERVE, PAGE_NOACCESS) as usize;
            VirtualAlloc(at as _, 4096, MEM_COMMIT, PAGE_READONLY);
            VirtualAlloc((at + 8192) as _, 4096, MEM_COMMIT, PAGE_NOACCESS);
            assert!(readable(at, 8) && readable(at + 4088, 8));
            assert!(!readable(at + 4092, 8) && !readable(at + 4096, 1) && !readable(at + 8192, 1));
        }
        assert_eq!([None, Some("1"), Some("0"), Some(" Off ")].map(on_for), [true, true, false, false]);
    }

    /// Prints what a tick costs, the clock's reading and the look at the
    /// placing thread with it (`--nocapture`). The places are read from
    /// memory of ours at the title's own offsets.
    #[test]
    fn a_tick_costs_next_to_nothing() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
        // SAFETY: a reservation of the image's reach, and the pages the places are in.
        let base = unsafe { VirtualAlloc(std::ptr::null(), 0xb00_0000, MEM_RESERVE, PAGE_READWRITE) } as usize;
        assert_ne!(base, 0);
        for at in [SYS_PAUSE, CHECK_REQUEST, GAME_CLOCK, FOCUS, USER_PAUSE] {
            // SAFETY: inside it.
            assert!(!unsafe { VirtualAlloc((base + at) as _, 8, MEM_COMMIT, PAGE_READWRITE) }.is_null());
        }
        let counter = Mutex::new(Counter::new());
        for (step, what) in [(1u32, "the world runs"), (0, "the world stands")] {
            let mut best = u128::MAX;
            for _ in 0..20 {
                let start = std::time::Instant::now();
                for _ in 0..10_000 {
                    let now = placing::now_us();
                    placing::look(now);
                    // SAFETY: our pages.
                    let seen = unsafe {
                        *((base + GAME_CLOCK) as *mut u32) += step;
                        Seen::read(base)
                    };
                    std::hint::black_box(counter.try_lock().unwrap().tick(now, &seen, placing::worked(now)));
                }
                best = best.min(start.elapsed().as_nanos() / 10_000);
            }
            println!("{best} ns a tick while {what}");
            assert!(best < 20_000);
        }
    }
}
