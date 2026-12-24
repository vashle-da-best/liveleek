//! Ported from GIMZZY's larp fork v3.0.0 (GPL-3.0-or-later).
//!
//! `LARP_RECORD_SIDE`: the priority and the processors of the title's
//! recording side (its render thread and recording threads, with the
//! title's submitting thread and the layer's relay and lander), against its
//! job pools and the layer's other frame helpers. A child of `placement`,
//! which creates and binds the threads this sorts.
//!
//! What the layer does without it: the title's `SetThreadPriority` goes to
//! the host as asked (the recording threads at normal, 8; the render thread
//! above normal, 9; the job pools at highest, 10; main and submit time
//! critical, 15); under `LARP_CORES=fast` every title thread and every frame
//! thread of the layer is bound to the same fast processors and the title's
//! masks are not passed on.
//!
//! Values (`0` or `off`: nothing of this runs, no behaviour change; unset:
//! `1` with `LARP_RECORD_SIDE_PARTS=priority`, the default in larp-dilih
//! 1.2.3, measured as the thread set in PERF-GC-threads and -threads2):
//! - `report`: once the world is up (a recording thread exists and 300
//!   frames have begun), every 5 s after and at exit, one line: each class
//!   of thread with its count, the base priority and the processors each has
//!   now, and the `SetThreadPriority` / affinity calls the title made on it.
//!   Changes nothing.
//! - `verify`: the same, with what `1` would set for each class, and the
//!   must-be-zero counts (unrecognised threads, classes with mixed
//!   priorities). Changes nothing.
//! - `1`: by `LARP_RECORD_SIDE_PARTS` (`priority,reserve`; unset,
//!   `priority` only): `priority` raises the render thread and the recording threads
//!   to the job pools' level (highest), at their creation and at every
//!   later call of the title on them (a call asking another value is
//!   counted and not let through); `reserve` binds the record side to the
//!   top `LARP_RECORD_SIDE_RESERVE` (10 to 12, default 10) of the fast
//!   processors and the job pools and the layer's other frame helpers to
//!   the fast processors left (pool 3 and the low pool to those and the slow
//!   cores). `reserve` needs `LARP_CORES=fast` on a hybrid host.
//!
//! How a thread is told apart [the exe's code, notes 12 and the decompiles
//! of 0x141ad0fd0, 0x142215ea0, 0x141ad0d60]: every title thread of the
//! frame is made by one function that hands `CreateThread` the same start
//! (a trampoline) and a block of {entry, argument, handle}; the entry names
//! the thread (render, recording, submit, job worker), and a job worker's
//! argument is its record, whose pool (+8) holds the pool's number (+0x10).
//! The main thread is the first that `placement::title_thread` binds; the
//! layer's frame threads are named.
//!
//! The same threads' processor time by class follows each frame line
//! ("cpu by thread", [`cpu_line`]; `LARP_CPU_LINE`, `larp_gpu::cpuline`). The
//! presenting thread only wakes the thread here, which reads the times.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::collections::{BTreeMap, HashMap};
use std::ffi::c_void;
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize};
use std::sync::{Mutex, OnceLock};

use crate::modules::files::host;

/// What `LARP_RECORD_SIDE` asks for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Mode {
    Off,
    Report,
    Verify,
    Live,
}

pub(super) fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| match std::env::var("LARP_RECORD_SIDE").as_deref().map(str::trim) {
        // On by default in larp-dilih 1.2.3 (PERF-GC-threads/threads2: long frames 20.6 and 15.5 a minute -> 0.4 and 2.6).
        Err(_) => Mode::Live,
        Ok("") | Ok("0") | Ok("off") => Mode::Off,
        Ok("report") => Mode::Report,
        Ok("verify") => Mode::Verify,
        Ok("1") => Mode::Live,
        Ok(other) => {
            tracing::warn!("record side: LARP_RECORD_SIDE={other} is none of report, verify and 1; off");
            Mode::Off
        }
    })
}

/// Whether the switch is set at all.
pub(super) fn on() -> bool {
    mode() != Mode::Off
}

fn mode_text() -> &'static str {
    match mode() {
        Mode::Off => "unset",
        Mode::Report => "report",
        Mode::Verify => "verify",
        Mode::Live => "1",
    }
}

/// The halves of `1` (`LARP_RECORD_SIDE_PARTS`, default both).
#[derive(Clone, Copy)]
struct Parts {
    priority: bool,
    reserve: bool,
}

fn parts() -> Parts {
    static PARTS: OnceLock<Parts> = OnceLock::new();
    *PARTS.get_or_init(|| match std::env::var("LARP_RECORD_SIDE_PARTS") {
        // (Unset: priority only, the part measured; `reserve` is asked by name.)
        Err(_) => Parts { priority: true, reserve: false },
        Ok(text) => {
            let mut parts = Parts { priority: false, reserve: false };
            for word in text.split([',', ' ', '+']).map(str::trim).filter(|w| !w.is_empty()) {
                match word {
                    "priority" => parts.priority = true,
                    "reserve" => parts.reserve = true,
                    other => tracing::warn!("record side: LARP_RECORD_SIDE_PARTS: {other} is neither priority nor reserve; left out"),
                }
            }
            parts
        }
    })
}

fn parts_text() -> String {
    let p = parts();
    match (p.priority, p.reserve) {
        (true, true) => "priority,reserve".into(),
        (true, false) => "priority".into(),
        (false, true) => "reserve".into(),
        (false, false) => "none".into(),
    }
}

/// Whether `1` sets priorities (under the cycle: the arm now has them).
fn live_priority() -> bool {
    match cycle() {
        Some(_) => ARM.load(Relaxed) & ARM_PRIORITY != 0,
        None => mode() == Mode::Live && parts().priority,
    }
}

/// Whether `1` binds by class (under the cycle: the arm now has it).
fn live_reserve() -> bool {
    let wanted = match cycle() {
        Some(_) => ARM.load(Relaxed) & ARM_RESERVE != 0,
        None => mode() == Mode::Live && parts().reserve,
    };
    wanted && split().is_ok()
}

/// `LARP_RECORD_SIDE_CYCLE=<seconds>` with `LARP_RECORD_SIDE=1`: once the
/// world is up, the arms in turn, each for that long (off, priority,
/// reserve, both, again); before, the arm is off. `None`: no cycle.
fn cycle() -> Option<u64> {
    static CYCLE: OnceLock<Option<u64>> = OnceLock::new();
    *CYCLE.get_or_init(|| {
        let text = std::env::var("LARP_RECORD_SIDE_CYCLE").ok()?;
        let text = text.trim();
        if text.is_empty() || text == "0" {
            return None;
        }
        match text.parse::<u64>() {
            Ok(s) if mode() == Mode::Live && (5..=3600).contains(&s) => Some(s),
            Ok(_) if mode() != Mode::Live => {
                tracing::warn!("record side: LARP_RECORD_SIDE_CYCLE is only for LARP_RECORD_SIDE=1; no cycle");
                None
            }
            _ => {
                tracing::warn!("record side: LARP_RECORD_SIDE_CYCLE={text} is not 5 to 3600 seconds; no cycle");
                None
            }
        }
    })
}

/// The arm now, as bits: [`ARM_PRIORITY`], [`ARM_RESERVE`]. Without the
/// cycle it is not read.
static ARM: AtomicUsize = AtomicUsize::new(0);
const ARM_PRIORITY: usize = 1;
const ARM_RESERVE: usize = 2;
/// With `reserve`: pools 0 and 1 on the slow processors too (`LARP_RECORD_SIDE_POOLS=wide`).
const ARM_WIDE: usize = 4;
/// The process's wake boost kept on, everything else as the off arm
/// (`LARP_RECORD_SIDE_BOOST=cycle`).
const ARM_BOOST: usize = 8;
/// The arms' count (the bits' range), for the per-arm tables.
const ARMS: usize = 16;

/// The cycle's order: with `LARP_RECORD_SIDE_POOLS=wide` it has the two wide
/// arms at its end, then with `LARP_RECORD_SIDE_BOOST=cycle` the boost arm.
fn arm_order() -> &'static [usize] {
    static ORDER: OnceLock<Vec<usize>> = OnceLock::new();
    ORDER.get_or_init(|| {
        let mut order = vec![0, ARM_PRIORITY, ARM_RESERVE, ARM_PRIORITY | ARM_RESERVE];
        if pools_wide() {
            order.extend([ARM_RESERVE | ARM_WIDE, ARM_PRIORITY | ARM_RESERVE | ARM_WIDE]);
        }
        if boost_cycle() {
            order.push(ARM_BOOST);
        }
        order
    })
}

/// `LARP_RECORD_SIDE_BOOST=cycle` with the cycle: the boost arm is in it, and
/// at each switch the process's wake boost is set (on in the boost arm, as
/// the title's calls left it in the others).
pub(super) fn boost_cycle() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| match std::env::var("LARP_RECORD_SIDE_BOOST").as_deref().map(str::trim) {
        Err(_) | Ok("") | Ok("0") => false,
        Ok("cycle") => {
            if cycle().is_none() {
                tracing::warn!("record side: LARP_RECORD_SIDE_BOOST=cycle needs LARP_RECORD_SIDE=1 with LARP_RECORD_SIDE_CYCLE; no boost arm");
            }
            cycle().is_some()
        }
        Ok(other) => {
            tracing::warn!("record side: LARP_RECORD_SIDE_BOOST={other} is not cycle; no boost arm");
            false
        }
    })
}

/// The cycle's boost arm is the arm now: the title's disable is not passed on.
pub(super) fn boost_arm_now() -> bool {
    boost_cycle() && ARM.load(Relaxed) & ARM_BOOST != 0
}

/// A title call that would have turned the boost off in the boost arm.
pub(super) fn boost_call_held() {
    count(&WOULD_UNDO, &ARM_WOULD_UNDO);
}

/// Boost sets of the cycle the host refused or that did not take (read back).
static REFUSED_BOOST: AtomicU64 = AtomicU64::new(0);
static ARM_REFUSED_BOOST: [AtomicU64; ARMS] = [const { AtomicU64::new(0) }; ARMS];

/// `LARP_RECORD_SIDE_POOLS=fast|wide` (default `fast`): where `reserve` binds
/// job pools 0 and 1: the fast processors left (`fast`), or those and the
/// slow processors (`wide`).
fn pools_wide() -> bool {
    static WIDE: OnceLock<bool> = OnceLock::new();
    *WIDE.get_or_init(|| match std::env::var("LARP_RECORD_SIDE_POOLS").as_deref().map(str::trim) {
        Err(_) | Ok("") | Ok("fast") => false,
        Ok("wide") => true,
        Ok(other) => {
            tracing::warn!("record side: LARP_RECORD_SIDE_POOLS={other} is neither fast nor wide; fast");
            false
        }
    })
}

fn pools_text() -> &'static str {
    if pools_wide() { "wide" } else { "fast" }
}

/// Whether pools 0 and 1 are bound wide now (under the cycle: the arm now has it).
fn wide_now() -> bool {
    match cycle() {
        Some(_) => ARM.load(Relaxed) & ARM_WIDE != 0,
        None => pools_wide(),
    }
}

fn arm_name(arm: usize) -> &'static str {
    match arm {
        0 => "off",
        ARM_PRIORITY => "priority",
        ARM_RESERVE => "reserve",
        a if a == ARM_RESERVE | ARM_WIDE => "reserve-wide",
        a if a == ARM_PRIORITY | ARM_RESERVE | ARM_WIDE => "both-wide",
        ARM_BOOST => "boost",
        _ => "both",
    }
}

/// Per arm: ms spent in it (ended stretches), and its must-be-zero counts.
static ARM_MS: [AtomicU64; ARMS] = [const { AtomicU64::new(0) }; ARMS];
static ARM_REFUSED_BINDS: [AtomicU64; ARMS] = [const { AtomicU64::new(0) }; ARMS];
static ARM_REFUSED_PRIORITIES: [AtomicU64; ARMS] = [const { AtomicU64::new(0) }; ARMS];
static ARM_WOULD_UNDO: [AtomicU64; ARMS] = [const { AtomicU64::new(0) }; ARMS];
/// Mixed-priority frame classes seen at the end of each of an arm's stretches.
static ARM_MIXED: [AtomicU64; ARMS] = [const { AtomicU64::new(0) }; ARMS];
/// When the arm now began (cycle running only).
static ARM_SINCE: Mutex<Option<std::time::Instant>> = Mutex::new(None);

/// Adds one to a must-be-zero count, and to the arm's under the cycle.
fn count(global: &AtomicU64, per_arm: &[AtomicU64; ARMS]) {
    global.fetch_add(1, Relaxed);
    if cycle().is_some() {
        per_arm[ARM.load(Relaxed)].fetch_add(1, Relaxed);
    }
}

/// Milliseconds since the Unix epoch: the clock of the `unix_ms` the frame
/// CSV's log line names, from which its `elapsed_ms` counts.
fn unix_ms() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::SystemTime::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64() * 1000.0)
}

/// The text of an arm's must-be-zero counts.
fn arm_counts(arm: usize) -> String {
    format!(
        "refused binds {}, refused priority sets {}, title calls that would have undone {}, mixed classes at its ends {}{}",
        ARM_REFUSED_BINDS[arm].load(Relaxed),
        ARM_REFUSED_PRIORITIES[arm].load(Relaxed),
        ARM_WOULD_UNDO[arm].load(Relaxed),
        ARM_MIXED[arm].load(Relaxed),
        if boost_cycle() { format!(", refused boost sets {}", ARM_REFUSED_BOOST[arm].load(Relaxed)) } else { String::new() }
    )
}

/// Ends the arm now (its time and its mixed classes added) and says it.
fn end_arm(label: &str) {
    let arm = ARM.load(Relaxed);
    let Some(since) = *ARM_SINCE.lock().unwrap_or_else(|e| e.into_inner()) else { return };
    let ms = since.elapsed().as_millis() as u64;
    ARM_MS[arm].fetch_add(ms, Relaxed);
    let now = now();
    let mixed = CLASSES.iter().filter(|c| c.frame() && now.get(c).is_some_and(|n| n.priorities.len() > 1)).count() as u64;
    ARM_MIXED[arm].fetch_add(mixed, Relaxed);
    tracing::info!(
        "record side cycle: arm {} ended ({label}) after {:.1} s, frame {}, unix_ms {:.3}; in it, all its stretches: {:.1} s; \
         must be zero: {}, unrecognised (whole run) {}",
        arm_name(arm),
        ms as f64 / 1000.0,
        larp_gpu::frame::current(),
        unix_ms(),
        ARM_MS[arm].load(Relaxed) as f64 / 1000.0,
        arm_counts(arm),
        unrecognised_count()
    );
}

/// Makes `arm` the arm now and applies it to every sorted live thread, and
/// says it: the frame number (`larp_gpu::frame::current`, frames begun) and
/// the `unix_ms` clock.
fn begin_arm(arm: usize) {
    ARM.store(arm, Relaxed);
    *ARM_SINCE.lock().unwrap_or_else(|e| e.into_inner()) = Some(std::time::Instant::now());
    apply_arm();
    tracing::info!(
        "record side cycle: arm {} begins at frame {}, unix_ms {:.3} (the frame CSV's elapsed_ms = unix_ms less the \
         unix_ms of its log line)",
        arm_name(arm),
        larp_gpu::frame::current(),
        unix_ms()
    );
}

/// The arm now on the threads already sorted: the mapped classes' priority
/// (or what the title last asked for each), and the moved classes' binding
/// (or the plain fast set).
fn apply_arm() {
    let set = host!("kernel32.dll", "SetThreadPriority": extern "system" fn(*mut c_void, i32) -> i32);
    let exit_code = host!("kernel32.dll", "GetExitCodeThread": extern "system" fn(*mut c_void, *mut u32) -> i32);
    let threads: Vec<(usize, Class, Option<i32>)> = THREADS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .flat_map(|t| t.values())
        .filter(|k| k.handle != 0)
        .map(|k| (k.handle, k.class, k.asked))
        .collect();
    let (priority, reserve) = (live_priority(), live_reserve());
    for (handle, class, asked) in threads {
        let handle = handle as *mut c_void;
        let mut code = 0u32;
        if exit_code(handle, &mut code) == 0 || code != STILL_ACTIVE {
            continue;
        }
        if let Some(mapped) = class.mapped_priority() {
            let to = if priority { Some(mapped) } else { asked };
            if to.is_some_and(|to| set(handle, to) == 0) {
                count(&REFUSED_PRIORITIES, &ARM_REFUSED_PRIORITIES);
            }
        }
        if let Some(mapped) = class.mapped_mask() {
            let layer = matches!(class, Class::Relay | Class::Lander | Class::Helper);
            let (side, mask) = if reserve {
                (super::Side::Record, Some(mapped as usize))
            } else {
                (if layer { super::Side::Layer } else { super::Side::Title }, super::bound_to())
            };
            if mask.is_some_and(|mask| !super::bind_mask(handle, side, mask)) {
                count(&REFUSED_BINDS, &ARM_REFUSED_BINDS);
            }
        }
    }
    if boost_cycle() {
        // On in the boost arm; in the others as the title's calls left it
        // (passed on as asked, or kept on under LARP_PRIORITY_BOOST=keep).
        let disable = ARM.load(Relaxed) & ARM_BOOST == 0 && super::boost_disabled_as_passed();
        if !super::set_boost(i32::from(disable)) {
            count(&REFUSED_BOOST, &ARM_REFUSED_BOOST);
        }
    }
}

/// The per-arm lines at exit.
fn cycle_exit() {
    if cycle().is_none() {
        return;
    }
    end_arm("at exit");
    *ARM_SINCE.lock().unwrap_or_else(|e| e.into_inner()) = None;
    for &arm in arm_order() {
        tracing::info!(
            "record side cycle at exit: arm {}: {:.1} s in all; must be zero: {}",
            arm_name(arm),
            ARM_MS[arm].load(Relaxed) as f64 / 1000.0,
            arm_counts(arm)
        );
    }
}

/// The fast processors kept for the record side (`LARP_RECORD_SIDE_RESERVE`).
fn reserve_count() -> u32 {
    static N: OnceLock<u32> = OnceLock::new();
    *N.get_or_init(|| match std::env::var("LARP_RECORD_SIDE_RESERVE").as_deref().map(str::trim) {
        Err(_) | Ok("") => 10,
        Ok(text) => match text.parse::<u32>() {
            Ok(n) if (10..=12).contains(&n) => n,
            _ => {
                tracing::warn!("record side: LARP_RECORD_SIDE_RESERVE={text} is not 10 to 12; 10");
                10
            }
        },
    })
}

/// The sets `reserve` binds to: (record side, pools and helpers, pool 3 and
/// the low pool), or why there are none.
#[derive(Clone, Copy)]
struct Sets {
    record: u64,
    rest: u64,
    rest_slow: u64,
}

fn split() -> Result<Sets, &'static str> {
    static SPLIT: OnceLock<Result<Sets, &'static str>> = OnceLock::new();
    *SPLIT.get_or_init(|| {
        let Some(fast) = super::bound_to() else {
            return Err("nothing is bound: LARP_CORES is not fast, or the host is not hybrid");
        };
        let fast = fast as u64;
        let n = reserve_count();
        if fast.count_ones() < n + 2 {
            return Err("fewer fast processors than the reserve and two");
        }
        // The highest-numbered fast processors: whole cores where a core's
        // two processors are numbered next to each other (Windows) and the
        // count is even.
        let (mut record, mut left) = (0u64, n);
        for bit in (0..64).rev() {
            if left == 0 {
                break;
            }
            if fast >> bit & 1 == 1 {
                record |= 1 << bit;
                left -= 1;
            }
        }
        let rest = fast & !record;
        let slow = super::slow_cores().map_or(0, |s| s as u64);
        Ok(Sets { record, rest, rest_slow: rest | slow })
    })
}

/// A thread's class.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub(super) enum Class {
    Main,
    Render,
    Recorder,
    Submit,
    Pool0,
    Pool1,
    Pool3,
    PoolLow,
    Relay,
    Lander,
    Helper,
    /// A title thread of the trampoline with a known entry that is no frame
    /// thread (audio, watchdog, pollers, streaming, movies...).
    OtherTitle,
    /// A layer thread that runs title code (task queues, callbacks).
    TitleTask,
    /// A thread a title image creates with its own start (the crash
    /// handler, the movie library's).
    Direct,
    /// A trampoline thread whose entry is in no table, or a job worker of a
    /// pool number not known.
    Unknown,
    /// A layer frame thread with a name not known.
    LayerUnknown,
    /// The driver's background threads (`larp_gpu::driverbg`): only in the
    /// processor line, never registered, so in none of the counts by class.
    DriverBackground,
    /// Our own threads by what they do (`larp_gpu::driverbg::Own`), found by
    /// their names and never registered: only in the processor line, where
    /// they split its "others".
    OwnStorage,
    OwnMipStream,
    OwnTexturePacker,
    OwnMipRecorders,
    OwnAudio,
    OwnRelease,
    OwnLists,
}

const CLASSES: [Class; 16] = [
    Class::Main,
    Class::Render,
    Class::Recorder,
    Class::Submit,
    Class::Pool0,
    Class::Pool1,
    Class::Pool3,
    Class::PoolLow,
    Class::Relay,
    Class::Lander,
    Class::Helper,
    Class::OtherTitle,
    Class::TitleTask,
    Class::Direct,
    Class::Unknown,
    Class::LayerUnknown,
];

impl Class {
    fn name(self) -> &'static str {
        match self {
            Class::Main => "main",
            Class::Render => "render",
            Class::Recorder => "recording",
            Class::Submit => "submit",
            Class::Pool0 => "pool0",
            Class::Pool1 => "pool1",
            Class::Pool3 => "pool3",
            Class::PoolLow => "low pool",
            Class::Relay => "relay",
            Class::Lander => "lander",
            Class::Helper => "layer helpers",
            Class::OtherTitle => "other title",
            Class::TitleTask => "layer-run title",
            Class::Direct => "title direct",
            Class::Unknown => "unrecognised title",
            Class::LayerUnknown => "unrecognised layer",
            Class::DriverBackground => "driver background",
            Class::OwnStorage => "storage workers",
            Class::OwnMipStream => "mip stream",
            Class::OwnTexturePacker => "texture packer",
            Class::OwnMipRecorders => "mip recorders",
            Class::OwnAudio => "audio",
            Class::OwnRelease => "release and reclaim",
            Class::OwnLists => "list helpers",
        }
    }

    /// The class of a named thread of ours, for the processor line.
    fn of_own(own: larp_gpu::driverbg::Own) -> Class {
        use larp_gpu::driverbg::Own;
        match own {
            Own::Storage => Class::OwnStorage,
            Own::MipStream => Class::OwnMipStream,
            Own::TexturePacker => Class::OwnTexturePacker,
            Own::MipRecorders => Class::OwnMipRecorders,
            Own::Audio => Class::OwnAudio,
            Own::Release => Class::OwnRelease,
            Own::Lists => Class::OwnLists,
        }
    }

    /// One of [`Class::of_own`]'s: a part of the line's "others".
    fn own(self) -> bool {
        self as usize >= Class::OwnStorage as usize
    }

    /// The frame classes, always printed and checked for mixed priorities.
    fn frame(self) -> bool {
        (self as usize) <= Class::Helper as usize
    }

    fn unrecognised(self) -> bool {
        matches!(self, Class::Unknown | Class::LayerUnknown)
    }

    /// What `1`'s `priority` sets (relative to the process's class): the
    /// job pools' level, highest.
    fn mapped_priority(self) -> Option<i32> {
        matches!(self, Class::Render | Class::Recorder).then_some(THREAD_PRIORITY_HIGHEST)
    }

    /// What `1`'s `reserve` binds to; `None`: as without the switch.
    fn mapped_mask(self) -> Option<u64> {
        let sets = split().ok()?;
        match self {
            Class::Render | Class::Recorder | Class::Submit | Class::Relay | Class::Lander => Some(sets.record),
            Class::Pool0 | Class::Pool1 if wide_now() => Some(sets.rest_slow),
            Class::Pool0 | Class::Pool1 | Class::Helper => Some(sets.rest),
            Class::Pool3 | Class::PoolLow => Some(sets.rest_slow),
            _ => None,
        }
    }
}

const THREAD_PRIORITY_HIGHEST: i32 = 2;
const THREAD_PRIORITY_ERROR_RETURN: i32 = 0x7fff_ffff;
const STILL_ACTIVE: u32 = 259;
const DUPLICATE_SAME_ACCESS: u32 = 2;

// The title's addresses, as offsets from its image (Ghidra address less
// 0x140000000); checked by the trampoline's first bytes.
/// `Thread_Trampoline`: the start every thread of `Thread_CreateWithPriorityAffinity` gets.
const TRAMPOLINE: usize = 0x2215ea0;
/// Its first bytes: push rsi; sub rsp, 0x20; mov rdx, gs:[0x58]; mov rsi, rcx; mov rax, [rcx + 0x10].
const TRAMPOLINE_BYTES: [u8; 21] = [
    0x56, 0x48, 0x83, 0xec, 0x20, 0x65, 0x48, 0x8b, 0x14, 0x25, 0x58, 0x00, 0x00, 0x00, 0x48, 0x89, 0xce, 0x48, 0x8b, 0x41, 0x10,
];
const RENDER: usize = 0x23cefb0;
const RECORDER: usize = 0x43c4140;
const SUBMIT: usize = 0x2481e90;
const JOB_WORKER: usize = 0x221c1f0;
/// Entries of the title's other threads (note 12's table): watchdog, audio
/// ×3, periodic, resource placement, navigation, movie helper, movie I/O ×2,
/// pollers ×3, yield-retry, async requests, the service pair, and the
/// misc and per-object threads.
const OTHER_TITLE: [usize; 23] = [
    0x2215a60, 0x5b94c00, 0x5c60800, 0x43adc30, 0x25a56f0, 0x2592c40, 0x25785c0, 0x442fa80, 0x3a1a180, 0x3a1a500,
    0x43b1350, 0x41eb4f0, 0x41ec190, 0x5b6bf10, 0x28c70a0, 0x2a8b060, 0x2a8b700, 0x33a45c0, 0x3da3d60, 0x41ea2b0,
    0x41f18b0, 0x2217090, 0x2218c60,
];

/// `n` bytes of this process at `at`, or `None` where they cannot be read.
fn read<const N: usize>(at: usize) -> Option<[u8; N]> {
    if at == 0 {
        return None;
    }
    let rpm = host!("kernel32.dll", "ReadProcessMemory": extern "system" fn(*mut c_void, *const c_void, *mut c_void, usize, *mut usize) -> i32);
    let mut buf = [0u8; N];
    let mut got = 0usize;
    (rpm(process(), at as *const c_void, buf.as_mut_ptr().cast(), N, &mut got) != 0 && got == N).then_some(buf)
}

fn read_usize(at: usize) -> Option<usize> {
    read::<8>(at).map(usize::from_le_bytes)
}

fn read_u32(at: usize) -> Option<u32> {
    read::<4>(at).map(u32::from_le_bytes)
}

fn process() -> *mut c_void {
    host!("kernel32.dll", "GetCurrentProcess": extern "system" fn() -> *mut c_void)()
}

/// Whether the trampoline's bytes in the running image are the exe's: as
/// on disk, or with its `mov rdx, gs:[0x58]` (bytes 5 to 13) rewritten by
/// the loader's static-TLS redirection (`larp_loader` tls.rs: `call thunk;
/// nop4`, `E8 rel32 0F 1F 40 00`), which every title image mapped as a DLL
/// with a TLS index other than 0 gets. Said once; a third form is said
/// with the bytes found, and threads are still sorted by their entry (the
/// start is the trampoline's address and the entry must be one of the
/// table's, so a wrong guess gives "unrecognised", never a wrong class).
fn trampoline_checked(base: usize) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let found = read::<21>(base + TRAMPOLINE);
        let tls_patched = |b: &[u8; 21]| {
            b[..5] == TRAMPOLINE_BYTES[..5] && b[5] == 0xE8 && b[10..14] == [0x0F, 0x1F, 0x40, 0x00] && b[14..] == TRAMPOLINE_BYTES[14..]
        };
        match found {
            Some(b) if b == TRAMPOLINE_BYTES => tracing::info!("record side: the title's thread trampoline at title+{TRAMPOLINE:#x} is as in the exe"),
            Some(b) if tls_patched(&b) => tracing::info!(
                "record side: the title's thread trampoline at title+{TRAMPOLINE:#x} is as in the exe, its TLS load redirected by the loader"
            ),
            other => {
                PROLOGUE_UNKNOWN.store(true, Relaxed);
                tracing::warn!(
                    found = other.map_or("unreadable".to_string(), |b| b.iter().map(|x| format!("{x:02x}")).collect::<Vec<_>>().join(" ")),
                    expected = TRAMPOLINE_BYTES.iter().map(|x| format!("{x:02x}")).collect::<Vec<_>>().join(" "),
                    "record side: the title's thread trampoline at title+{TRAMPOLINE:#x} has other bytes than the exe's; its threads \
                     are still sorted by their entry (unknown entries count as unrecognised)"
                );
            }
        }
    });
}

/// The trampoline's bytes were neither form ([`trampoline_checked`]).
static PROLOGUE_UNKNOWN: AtomicBool = AtomicBool::new(false);
/// Lines (from the world up on) at which the render thread or the
/// recording threads had not been sorted: must be zero.
static NOT_CLASSIFIED: AtomicU64 = AtomicU64::new(0);

/// The class of a thread a title image creates with `start` and
/// `parameter`, and a detail (the entry's offset in the title, or the
/// start).
pub(super) fn title_class(start: usize, parameter: usize) -> (Class, usize) {
    let Some(base) = crate::runtime::main_image() else { return (Class::Direct, start) };
    if start != base + TRAMPOLINE {
        return (Class::Direct, start.wrapping_sub(base));
    }
    trampoline_checked(base);
    let Some(entry) = read_usize(parameter) else { return (Class::Unknown, 0) };
    let rva = entry.wrapping_sub(base);
    let class = match rva {
        RENDER => Class::Render,
        RECORDER => Class::Recorder,
        SUBMIT => Class::Submit,
        JOB_WORKER => {
            let pool = read_usize(parameter + 8).and_then(|record| read_usize(record + 8)).and_then(|pool| read_u32(pool + 0x10));
            match pool {
                Some(0) => Class::Pool0,
                Some(1) => Class::Pool1,
                Some(2) => Class::PoolLow,
                Some(3) => Class::Pool3,
                _ => Class::Unknown,
            }
        }
        rva if OTHER_TITLE.contains(&rva) => Class::OtherTitle,
        _ => Class::Unknown,
    };
    (class, rva)
}

/// The class of a thread `placement::title_thread` binds: the first is the
/// title's main thread.
pub(super) fn title_thread_class() -> Class {
    static FIRST: AtomicBool = AtomicBool::new(true);
    if FIRST.swap(false, Relaxed) { Class::Main } else { Class::TitleTask }
}

/// The class of the calling layer frame thread, by its name.
pub(super) fn frame_thread_class() -> Class {
    let current = std::thread::current();
    frame_thread_class_for(current.name())
}

fn frame_thread_class_for(name: Option<&str>) -> Class {
    match name {
        Some("larp-relay") => Class::Relay,
        Some("larp-land") => Class::Lander,
        Some("larp-late-wait" | "larp-value-wait" | "larp-textures" | "larp-detile" | "larp-frame-pacer") => Class::Helper,
        Some(name) if name.strip_prefix("larp-textures-").is_some_and(|id| id.parse::<usize>().is_ok()) => Class::Helper,
        Some(name) if name.starts_with("larp-wide-") => Class::Helper,
        // (`LARP_URGENT_THREADS=1`: the urgent pipeline threads bind as frame threads.)
        Some(name) if name.starts_with("larp-pipelines-urgent-") => Class::Helper,
        _ => Class::LayerUnknown,
    }
}

#[cfg(test)]
#[test]
fn frame_thread_class_recognises_texture_workers_and_detiler() {
    assert!(matches!(frame_thread_class_for(Some("larp-textures-0")), Class::Helper));
    assert!(matches!(frame_thread_class_for(Some("larp-textures-11")), Class::Helper));
    assert!(matches!(frame_thread_class_for(Some("larp-detile")), Class::Helper));
    assert!(matches!(frame_thread_class_for(Some("larp-textures-other")), Class::LayerUnknown));
}

/// A thread sorted.
struct Known {
    class: Class,
    /// What [`register`] was given: a title thread's entry, else 0.
    detail: usize,
    /// A handle of ours (duplicated), to read it at report time.
    handle: usize,
    /// The title's call at its creation (`Thread_CreateWithPriorityAffinity`
    /// sets the priority right after `CreateThread`) is yet to come: it does
    /// not count as undoing.
    creation_call: bool,
    /// What the title last asked for it (`SetThreadPriority`), which the
    /// cycle's off arm restores.
    asked: Option<i32>,
}

static THREADS: Mutex<Option<HashMap<u32, Known>>> = Mutex::new(None);

/// Per class: threads seen, the title's priority calls, its affinity calls.
static SEEN: [AtomicU64; 16] = [const { AtomicU64::new(0) }; 16];
static PRIORITY_CALLS: [AtomicU64; 16] = [const { AtomicU64::new(0) }; 16];
static AFFINITY_CALLS: [AtomicU64; 16] = [const { AtomicU64::new(0) }; 16];
/// The title's calls on threads not sorted (made before the switch saw them).
static UNSORTED_CALLS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
/// Must be zero under `1`.
static REFUSED_BINDS: AtomicU64 = AtomicU64::new(0);
static REFUSED_PRIORITIES: AtomicU64 = AtomicU64::new(0);
static WOULD_UNDO: AtomicU64 = AtomicU64::new(0);
/// The first unrecognised threads, said in the line.
static UNRECOGNISED: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// The first direct starts (information).
static DIRECT: Mutex<Vec<usize>> = Mutex::new(Vec::new());

fn thread_id(thread: *mut c_void) -> u32 {
    host!("kernel32.dll", "GetThreadId": extern "system" fn(*mut c_void) -> u32)(thread)
}

/// Sorts `thread` (a handle, the pseudo-handle of the calling thread
/// included) into `class`: a handle of ours kept to read it.
pub(super) fn register(thread: *mut c_void, class: Class, detail: usize, creation_call: bool) {
    let id = thread_id(thread);
    if id == 0 {
        return;
    }
    let duplicate = host!("kernel32.dll", "DuplicateHandle": extern "system" fn(*mut c_void, *mut c_void, *mut c_void, *mut *mut c_void, u32, i32, u32) -> i32);
    let mut handle: *mut c_void = std::ptr::null_mut();
    if duplicate(process(), thread, process(), &mut handle, 0, 0, DUPLICATE_SAME_ACCESS) == 0 {
        handle = std::ptr::null_mut();
    }
    SEEN[class as usize].fetch_add(1, Relaxed);
    if class.unrecognised() {
        let mut list = UNRECOGNISED.lock().unwrap_or_else(|e| e.into_inner());
        if list.len() < 8 {
            list.push(match class {
                Class::LayerUnknown => format!("layer '{}'", std::thread::current().name().unwrap_or("unnamed")),
                _ => format!("title+{detail:#x}"),
            });
        }
    }
    if class == Class::Direct {
        let mut list = DIRECT.lock().unwrap_or_else(|e| e.into_inner());
        if list.len() < 8 && !list.contains(&detail) {
            list.push(detail);
        }
    }
    let mut threads = THREADS.lock().unwrap_or_else(|e| e.into_inner());
    let old = threads.get_or_insert_with(HashMap::new).insert(id, Known { class, detail, handle: handle as usize, creation_call, asked: None });
    if let Some(old) = old.filter(|old| old.handle != 0) {
        host!("kernel32.dll", "CloseHandle": extern "system" fn(*mut c_void) -> i32)(old.handle as *mut c_void);
    }
}

/// The threads sorted so far: id, class and a title thread's entry in the
/// title (else 0), for the sampling profiler.
pub(super) fn sorted() -> Vec<(u32, &'static str, usize)> {
    let threads = THREADS.lock().unwrap_or_else(|e| e.into_inner());
    threads.iter().flatten().map(|(&id, known)| (id, known.class.name(), known.detail)).collect()
}

/// The mask `1` binds a thread of `class` to, if `reserve` is live and
/// moves it.
pub(super) fn live_mask(class: Class) -> Option<usize> {
    if !live_reserve() {
        return None;
    }
    class.mapped_mask().map(|m| m as usize)
}

/// Counts a refused bind of `1`.
pub(super) fn bind_refused() {
    count(&REFUSED_BINDS, &ARM_REFUSED_BINDS);
}

/// Threads sorted as unrecognised so far.
fn unrecognised_count() -> u64 {
    CLASSES.iter().filter(|c| c.unrecognised()).map(|&c| SEEN[c as usize].load(Relaxed)).sum()
}

/// At a title thread's creation under `1`: its mapped priority, before it
/// runs.
pub(super) fn created(thread: *mut c_void, class: Class) {
    if !live_priority() {
        return;
    }
    if let Some(p) = class.mapped_priority() {
        let set = host!("kernel32.dll", "SetThreadPriority": extern "system" fn(*mut c_void, i32) -> i32);
        if set(thread, p) == 0 {
            count(&REFUSED_PRIORITIES, &ARM_REFUSED_PRIORITIES);
        }
    }
}

/// The class of the thread a handle names, and whether this is its
/// creation call (cleared by a priority call, which `asked` is: kept as
/// the title's last asked level).
fn lookup(thread: *mut c_void, priority_call: bool, asked: Option<i32>) -> Option<(Class, bool)> {
    let id = thread_id(thread);
    let mut threads = THREADS.lock().unwrap_or_else(|e| e.into_inner());
    let known = threads.as_mut()?.get_mut(&id)?;
    let creation = known.creation_call;
    if priority_call {
        known.creation_call = false;
        if asked.is_some() {
            known.asked = asked;
        }
    }
    Some((known.class, creation))
}

/// The title's `SetThreadPriority` (placement's export): counted by class;
/// under `1`'s `priority`, a mapped class gets its mapped value whatever was
/// asked.
pub(super) fn title_priority(thread: *mut c_void, asked: i32) -> i32 {
    let set = host!("kernel32.dll", "SetThreadPriority": extern "system" fn(*mut c_void, i32) -> i32);
    // (Background mode begin/end is no level: as asked, and not kept.)
    let level = !matches!(asked, 0x10000 | 0x20000);
    match lookup(thread, true, level.then_some(asked)) {
        None => {
            UNSORTED_CALLS[0].fetch_add(1, Relaxed);
            set(thread, asked)
        }
        Some((class, creation)) => {
            PRIORITY_CALLS[class as usize].fetch_add(1, Relaxed);
            match class.mapped_priority().filter(|_| live_priority() && level) {
                Some(p) => {
                    if asked != p && !creation {
                        count(&WOULD_UNDO, &ARM_WOULD_UNDO);
                    }
                    let done = set(thread, p);
                    if done == 0 {
                        count(&REFUSED_PRIORITIES, &ARM_REFUSED_PRIORITIES);
                    }
                    done
                }
                // (The placing thread's level is kept for its next rest while
                // `LARP_PLACING_TURN` has it raised.)
                None => crate::placing::title_sets(thread, asked).unwrap_or_else(|| set(thread, asked)),
            }
        }
    }
}

/// The title's affinity calls (`SetThreadGroupAffinity`,
/// `SetThreadAffinityMask`), counted by class.
pub(super) fn title_affinity(thread: *mut c_void) {
    match lookup(thread, false, None) {
        Some((class, _)) => AFFINITY_CALLS[class as usize].fetch_add(1, Relaxed),
        None => UNSORTED_CALLS[1].fetch_add(1, Relaxed),
    };
}

/// The process's base priority (its class), and a thread's base priority
/// from its relative one.
fn class_base() -> i32 {
    let get = host!("kernel32.dll", "GetPriorityClass": extern "system" fn(*mut c_void) -> u32);
    match get(process()) {
        0x40 => 4,
        0x4000 => 6,
        0x8000 => 10,
        0x80 => 13,
        0x100 => 24,
        _ => 8,
    }
}

fn base_priority(class_base: i32, relative: i32) -> i32 {
    let realtime = class_base >= 16;
    match relative {
        15 => {
            if realtime {
                31
            } else {
                15
            }
        }
        -15 => {
            if realtime {
                16
            } else {
                1
            }
        }
        r => class_base + r,
    }
}

/// A class's threads as they are now.
#[derive(Default)]
struct Now {
    live: u32,
    /// base priority -> threads
    priorities: BTreeMap<i32, u32>,
    /// processors -> threads
    masks: BTreeMap<u64, u32>,
}

#[repr(C)]
#[derive(Default)]
struct GroupAffinity {
    mask: usize,
    group: u16,
    reserved: [u16; 3],
}

fn now() -> BTreeMap<Class, Now> {
    let exit_code = host!("kernel32.dll", "GetExitCodeThread": extern "system" fn(*mut c_void, *mut u32) -> i32);
    let priority = host!("kernel32.dll", "GetThreadPriority": extern "system" fn(*mut c_void) -> i32);
    let affinity = host!("kernel32.dll", "GetThreadGroupAffinity": extern "system" fn(*mut c_void, *mut GroupAffinity) -> i32);
    let base = class_base();
    let mut out: BTreeMap<Class, Now> = BTreeMap::new();
    let threads = THREADS.lock().unwrap_or_else(|e| e.into_inner());
    for known in threads.iter().flat_map(|t| t.values()) {
        let handle = known.handle as *mut c_void;
        if handle.is_null() {
            continue;
        }
        let mut code = 0u32;
        if exit_code(handle, &mut code) == 0 || code != STILL_ACTIVE {
            continue;
        }
        let entry = out.entry(known.class).or_default();
        entry.live += 1;
        let p = priority(handle);
        if p != THREAD_PRIORITY_ERROR_RETURN {
            *entry.priorities.entry(base_priority(base, p)).or_default() += 1;
        }
        let mut ga = GroupAffinity::default();
        if affinity(handle, &mut ga) != 0 {
            *entry.masks.entry(ga.mask as u64).or_default() += 1;
        }
    }
    out
}

fn counted<K: std::fmt::Display>(map: &BTreeMap<K, u32>) -> String {
    if map.is_empty() {
        return "-".into();
    }
    map.iter().map(|(k, n)| format!("{k}x{n}")).collect::<Vec<_>>().join(" ")
}

/// The line: `label` says when.
fn line(label: &str) -> String {
    let now = now();
    let base = class_base();
    let mut text = format!(
        "record side (LARP_RECORD_SIDE={}, parts {}, pools {}, {label}): prio = base priority (process class base {base}), cpus = \
         processors bound; calls = the title's SetThreadPriority/affinity calls on the class since start",
        mode_text(),
        match cycle() {
            Some(s) => format!("cycle {s} s, arm now {}", arm_name(ARM.load(Relaxed))),
            None => parts_text(),
        },
        pools_text()
    );
    let mut mixed: Vec<&str> = Vec::new();
    for class in CLASSES {
        let i = class as usize;
        let seen = SEEN[i].load(Relaxed);
        let (p, a) = (PRIORITY_CALLS[i].load(Relaxed), AFFINITY_CALLS[i].load(Relaxed));
        if !class.frame() && seen == 0 && p == 0 && a == 0 {
            continue;
        }
        let empty = Now::default();
        let n = now.get(&class).unwrap_or(&empty);
        if class.frame() && n.priorities.len() > 1 {
            mixed.push(class.name());
        }
        let cpus: BTreeMap<String, u32> = n.masks.iter().map(|(m, c)| (super::listed(*m), *c)).collect();
        let cpus = if cpus.is_empty() { "-".into() } else { cpus.iter().map(|(m, c)| format!("[{m}]x{c}")).collect::<Vec<_>>().join(" ") };
        text.push_str(&format!("; {} {}/{seen}: prio {} cpus {} calls {p}/{a}", class.name(), n.live, counted(&n.priorities), cpus));
        if matches!(mode(), Mode::Verify | Mode::Live) {
            let verb = if mode() == Mode::Verify { "would set" } else { "set" };
            let (with_priority, with_reserve) = match cycle() {
                Some(_) => (live_priority(), live_reserve()),
                None => (parts().priority, parts().reserve),
            };
            let prio = class.mapped_priority().filter(|_| with_priority).map(|r| base_priority(base, r).to_string());
            let mask = class.mapped_mask().filter(|_| with_reserve).map(super::listed);
            if prio.is_some() || mask.is_some() {
                text.push_str(&format!(
                    " ({verb} prio {} cpus {})",
                    prio.as_deref().unwrap_or("as is"),
                    mask.map_or("as is".into(), |m| format!("[{m}]"))
                ));
            }
        }
    }
    let unsorted = [UNSORTED_CALLS[0].load(Relaxed), UNSORTED_CALLS[1].load(Relaxed)];
    if unsorted != [0, 0] {
        text.push_str(&format!("; calls on unsorted threads {}/{}", unsorted[0], unsorted[1]));
    }
    let direct = DIRECT.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if !direct.is_empty() {
        text.push_str(&format!(
            "; direct starts {}",
            direct.iter().map(|d| format!("{d:#x}")).collect::<Vec<_>>().join(" ")
        ));
    }
    if parts().reserve && mode() != Mode::Report {
        match split() {
            Ok(s) => text.push_str(&format!(
                "; reserve {}, pools {}: record side [{}], pools and helpers [{}] (pools 0 and 1 now [{}]), pool 3 and low pool [{}]",
                reserve_count(),
                pools_text(),
                super::listed(s.record),
                super::listed(s.rest),
                super::listed(if wide_now() { s.rest_slow } else { s.rest }),
                super::listed(s.rest_slow)
            )),
            Err(why) => text.push_str(&format!("; reserve off ({why})")),
        }
    }
    let unclassified = format!("{}", NOT_CLASSIFIED.load(Relaxed));
    let unrecognised = unrecognised_count();
    let names = UNRECOGNISED.lock().unwrap_or_else(|e| e.into_inner()).join(", ");
    let unrecognised = if unrecognised == 0 { "0".into() } else { format!("{unrecognised} ({names})") };
    let mixed = if mixed.is_empty() { "0".into() } else { format!("{} ({})", mixed.len(), mixed.join(", ")) };
    match mode() {
        Mode::Off => {}
        Mode::Report => text.push_str(&format!("; unrecognised {unrecognised}, frame side not sorted {unclassified}")),
        Mode::Verify => text.push_str(&format!(
            "; must be zero: unrecognised {unrecognised}, frame side not sorted {unclassified}, mixed {mixed}"
        )),
        Mode::Live => text.push_str(&format!(
            "; must be zero: unrecognised {unrecognised}, frame side not sorted {unclassified}, refused binds {}, refused \
             priority sets {}, title calls that would have undone {}, mixed {mixed}",
            REFUSED_BINDS.load(Relaxed),
            REFUSED_PRIORITIES.load(Relaxed),
            WOULD_UNDO.load(Relaxed)
        )),
    }
    if boost_cycle() {
        text.push_str(&format!(
            ", refused boost sets {}; process wake boost now {}",
            REFUSED_BOOST.load(Relaxed),
            super::boost_now_text()
        ));
    }
    text
}

/// The frame line's figures for the processor line (`larp_gpu::cpuline`):
/// how many reports so far, then the last one's frame and preparing time in
/// microseconds, the thread that prepared most and its part of that time.
/// Atomics: the presenting thread writes them and must not wait for the
/// thread that reads.
static REPORTED: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
/// The record side's thread, woken at each report.
static LINES: OnceLock<std::thread::Thread> = OnceLock::new();

/// A report of the frame line: hands it to the record side's thread.
fn reported(report: larp_gpu::cpuline::CpuReport) {
    REPORTED[1].store((report.frame_ms * 1e3).round() as u64, Relaxed);
    REPORTED[2].store((report.preparing_ms * 1e3).round() as u64, Relaxed);
    REPORTED[3].store(u64::from(report.preparing_thread), Relaxed);
    REPORTED[4].store((report.preparing_thread_ms * 1e3).round() as u64, Relaxed);
    REPORTED[0].fetch_add(1, Release);
    if let Some(lines) = LINES.get() {
        lines.unpark();
    }
}

/// The processor line of a report since `reports` were seen: reads the
/// threads and keeps them in `times` for the next. `None` without a new
/// report, and at the first, which has nothing to take a difference from.
fn processor_line(reports: &mut u64, times: &mut Option<Times>) -> Option<String> {
    let reported = REPORTED[0].load(Acquire);
    if reported == std::mem::replace(reports, reported) {
        return None;
    }
    let now = Times::now();
    let [frame, preparing, thread, its] = [1, 2, 3, 4].map(|i| REPORTED[i].load(Relaxed));
    let ms = |us: u64| us as f64 / 1e3;
    let line = times.as_ref().and_then(|last| cpu_line(last, &now, ms(frame), ms(preparing), (thread as u32, ms(its))));
    *times = Some(now);
    line
}

/// A sorted thread's processor time as read.
#[derive(Clone, Copy, Debug)]
struct Ran {
    id: u32,
    class: Class,
    /// When it was made (system time, 100 ns): with the id, which thread it
    /// is, as the system gives an ended thread's id again.
    made: u64,
    /// Its processor time so far, 100 ns.
    ran: u64,
    /// A title thread's entry in the title, else 0.
    entry: usize,
}

/// The processor times at one report.
struct Times {
    at: std::time::Instant,
    /// The system's time, the clock of [`Ran::made`].
    clock: u64,
    process: Option<u64>,
    threads: Vec<Ran>,
}

fn ticks(t: windows_sys::Win32::Foundation::FILETIME) -> u64 {
    (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)
}

/// A thread's creation time and processor time, 100 ns. A thread that has
/// ended answers too, with its last time, while we hold its handle.
fn thread_times(handle: *mut c_void) -> Option<(u64, u64)> {
    use windows_sys::Win32::Foundation::FILETIME;
    let mut times = [FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 }; 4];
    let [made, ended, kernel, user] = &mut times;
    // SAFETY: a thread's handle of ours and outputs of the right kind.
    let read = unsafe { windows_sys::Win32::System::Threading::GetThreadTimes(handle, made, ended, kernel, user) } != 0;
    read.then(|| (ticks(times[0]), ticks(times[2]) + ticks(times[3])))
}

impl Times {
    fn now() -> Self {
        let mut clock = windows_sys::Win32::Foundation::FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        // SAFETY: an output of the right kind.
        unsafe { windows_sys::Win32::System::SystemInformation::GetSystemTimeAsFileTime(&mut clock) };
        // (Read under the lock, as `now` does: `register` may close a handle.)
        let known = THREADS.lock().unwrap_or_else(|e| e.into_inner());
        let mut threads: Vec<Ran> = known
            .iter()
            .flatten()
            .filter(|(_, known)| known.handle != 0)
            .filter_map(|(&id, known)| {
                let (made, ran) = thread_times(known.handle as *mut c_void)?;
                Some(Ran { id, class: known.class, made, ran, entry: known.detail })
            })
            .collect();
        drop(known);
        larp_gpu::driverbg::each(|id, handle| {
            if let Some((made, ran)) = thread_times(handle) {
                threads.push(Ran { id, class: Class::DriverBackground, made, ran, entry: 0 });
            }
        });
        // (One sorted above by what it does stays there.)
        let sorted = threads.len();
        larp_gpu::driverbg::each_own(|id, own, handle| {
            if !threads[..sorted].iter().any(|t| t.id == id)
                && let Some((made, ran)) = thread_times(handle)
            {
                threads.push(Ran { id, class: Class::of_own(own), made, ran, entry: 0 });
            }
        });
        Times { at: std::time::Instant::now(), clock: ticks(clock), process: larp_gpu::cpuline::process_cpu(), threads }
    }
}

/// What each thread ran between two readings, 100 ns. One made in between
/// counts from its beginning; one first seen now but older counts from the
/// next reading on, as when it ran is not known; one that ended counts to
/// its end; never below 0.
fn ran_between(last: &Times, now: &Times) -> Vec<(u32, Class, u64, usize)> {
    let before: HashMap<(u32, u64), u64> = last.threads.iter().map(|t| ((t.id, t.made), t.ran)).collect();
    now.threads
        .iter()
        .map(|t| {
            let from = match before.get(&(t.id, t.made)) {
                Some(&ran) => ran,
                None if t.made >= last.clock => 0,
                None => t.ran,
            };
            (t.id, t.class, t.ran.saturating_sub(from), t.entry)
        })
        .collect()
}

/// The processor line between two readings: per class the threads' sum and
/// its busiest thread, scaled to the frame line's `frame_ms` by the time
/// that passed here; `None` with no time between them. A class under half a
/// millisecond is in "others", with every thread not sorted (decompression,
/// pipelines, the driver's other than its background threads); what our named
/// threads had of it follows in brackets, with the rest. The busiest of the
/// title's other threads is named by its entry. `most`: the
/// thread that prepared most (0: none did) and its part of `preparing_ms`;
/// only that part compares with what the thread ran.
fn cpu_line(last: &Times, now: &Times, frame_ms: f64, preparing_ms: f64, most: (u32, f64)) -> Option<String> {
    let wall = now.at.saturating_duration_since(last.at).as_secs_f64() * 1e7;
    if wall <= 0.0 || frame_ms <= 0.0 {
        return None;
    }
    let ms = |ran: u64| ran as f64 / wall * frame_ms;
    let ran = ran_between(last, now);
    // Of each class: the threads that ran, their sum, the busiest and its entry.
    let mut classes: BTreeMap<Class, (u32, u64, (u64, usize))> = BTreeMap::new();
    for &(_, class, ran, entry) in ran.iter().filter(|r| r.2 > 0) {
        let sum = classes.entry(class).or_default();
        *sum = (sum.0 + 1, sum.1 + ran, sum.2.max((ran, entry)));
    }
    let own = classes.split_off(&Class::OwnStorage);
    debug_assert!(own.keys().all(|c| c.own()));
    let mut said = 0;
    let mut parts: Vec<String> = Vec::new();
    for (class, (threads, sum, busiest)) in classes {
        let always = matches!(class, Class::Main | Class::Render | Class::Recorder | Class::Submit);
        if !always && ms(sum) < 0.5 {
            continue;
        }
        said += sum;
        let (busiest, entry) = busiest;
        let who = match entry {
            _ if class != Class::OtherTitle => String::new(),
            0 => String::new(),
            entry => format!("title+{entry:#x}"),
        };
        parts.push(match (threads, who.is_empty()) {
            (1, true) => format!("{} {:.1}", class.name(), ms(sum)),
            (1, false) => format!("{} {:.1} ({who})", class.name(), ms(sum)),
            (_, true) => format!("{} {:.1} ({threads}, busiest {:.1})", class.name(), ms(sum), ms(busiest)),
            (_, false) => format!("{} {:.1} ({threads}, busiest {who} {:.1})", class.name(), ms(sum), ms(busiest)),
        });
    }
    let others = now.process.zip(last.process).map(|(now, last)| now.saturating_sub(last).saturating_sub(said));
    let mut named: Vec<String> = own.iter().map(|(class, sum)| format!("{} {:.1}", class.name(), ms(sum.1))).collect();
    if let Some(others) = others.filter(|_| !named.is_empty()) {
        named.push(format!("the rest {:.1}", ms(others.saturating_sub(own.values().map(|sum| sum.1).sum()))));
    }
    let named = if named.is_empty() { String::new() } else { format!(" ({})", named.join(", ")) };
    parts.push(match others {
        Some(others) => format!("others {:.1}{named}", ms(others)),
        None => format!("others unknown{named}"),
    });
    let (thread, its) = most;
    let on = match ran.iter().find(|r| r.0 == thread) {
        _ if thread == 0 => String::new(),
        Some(&(_, class, ran, _)) => format!(", {its:.1} of it on one {} thread that ran {:.1} in all", class.name(), ms(ran)),
        None => format!(", {its:.1} of it on one thread not sorted here"),
    };
    Some(format!(
        "  cpu by thread, ms per frame of {frame_ms:.1}: {}; preparing took {preparing_ms:.1} by the clock{on}",
        parts.join(", ")
    ))
}

/// At each line from the world up on: if the render thread or the
/// recording threads were never sorted, one WARN and the must-be-zero count.
fn unsorted_warning() {
    let (render, recording) = (SEEN[Class::Render as usize].load(Relaxed), SEEN[Class::Recorder as usize].load(Relaxed));
    if render > 0 && recording > 0 {
        return;
    }
    NOT_CLASSIFIED.fetch_add(1, Relaxed);
    tracing::warn!(
        "record side: NOT WORKING: the title's frame side is not sorted (render threads {render}, recording threads \
         {recording}; title direct {}, unrecognised {}{}): nothing of LARP_RECORD_SIDE={} applies to them",
        SEEN[Class::Direct as usize].load(Relaxed),
        unrecognised_count(),
        if PROLOGUE_UNKNOWN.load(Relaxed) { "; the trampoline's bytes were not the exe's" } else { "" },
        mode_text()
    );
}

/// Says the mode and starts the lines. Called once from `placement::start`,
/// before title code runs.
pub(super) fn start() {
    if !on() {
        return;
    }
    let p = parts();
    tracing::info!(
        "record side (LARP_RECORD_SIDE={}, parts {}, pools {}): {}; a line once the world is up, every 5 s and at exit",
        mode_text(),
        parts_text(),
        pools_text(),
        match mode() {
            Mode::Report => "the title's frame threads are sorted and counted; nothing is changed".to_string(),
            Mode::Verify => "as report, with what 1 would set; nothing is changed".to_string(),
            _ => format!(
                "{}{}",
                if p.priority { "render and recording threads at the job pools' level (highest), held there; " } else { "" },
                if !p.reserve {
                    "no reserve".to_string()
                } else {
                    match split() {
                        Ok(s) => format!(
                            "record side bound to [{}], job pools and layer helpers to [{}] (pools 0 and 1 to [{}] under pools {}), pool 3 and the low pool to [{}]",
                            super::listed(s.record),
                            super::listed(s.rest),
                            super::listed(if pools_wide() { s.rest_slow } else { s.rest }),
                            pools_text(),
                            super::listed(s.rest_slow)
                        ),
                        Err(why) => format!("reserve off: {why}"),
                    }
                }
            ),
        }
    );
    if let (Mode::Live, true, Err(why)) = (mode(), p.reserve, split()) {
        tracing::warn!("record side: LARP_RECORD_SIDE_PARTS has reserve, but {why}; the reserve is not live");
    }
    if let Some(seconds) = cycle() {
        tracing::info!(
            "record side cycle (LARP_RECORD_SIDE_CYCLE={seconds}): the arm is off until the world is up, then off, \
             priority, reserve, both{}, {seconds} s each, again and again (LARP_RECORD_SIDE_PARTS is not read); a line at \
             each switch with the frame begun (larp_gpu::frame::current) and unix_ms{}",
            format!(
                "{}{}",
                if pools_wide() { ", reserve-wide, both-wide (LARP_RECORD_SIDE_POOLS=wide)" } else { "" },
                if boost_cycle() {
                    ", boost (LARP_RECORD_SIDE_BOOST=cycle: the process's wake boost on, else as off; set with \
                     SetProcessPriorityBoost on the layer's own process at each switch)"
                } else {
                    ""
                }
            ),
            if split().is_err() { "; the reserve cannot be live here, so reserve = off and both = priority" } else { "" }
        );
    }
    let lines = std::thread::Builder::new().name("larp-record-side".into()).spawn(|| {
        let mut said = false;
        let (mut reports, mut times) = (0, None);
        let mut last = std::time::Instant::now();
        let (mut step, mut arm_began) = (0usize, std::time::Instant::now());
        loop {
            // (Or until the frame line's report, for the processor line.)
            std::thread::park_timeout(std::time::Duration::from_secs(1));
            if let Some(line) = processor_line(&mut reports, &mut times) {
                tracing::info!("{line}");
            }
            if !said {
                // (Or, with nothing sorted as recording, 900 frames: the
                // lines then say loudly that the frame side is not sorted.)
                let frames = larp_gpu::frame::current();
                if (SEEN[Class::Recorder as usize].load(Relaxed) > 0 && frames >= 300) || frames >= 900 {
                    said = true;
                    last = std::time::Instant::now();
                    unsorted_warning();
                    tracing::info!("{}", line("world up"));
                    if cycle().is_some() {
                        step = 0;
                        begin_arm(arm_order()[0]);
                        arm_began = std::time::Instant::now();
                    }
                }
                continue;
            }
            if let Some(seconds) = cycle()
                && arm_began.elapsed() >= std::time::Duration::from_secs(seconds)
            {
                end_arm("its time is up");
                step = (step + 1) % arm_order().len();
                begin_arm(arm_order()[step]);
                arm_began = std::time::Instant::now();
            }
            if last.elapsed() >= std::time::Duration::from_secs(5) {
                last = std::time::Instant::now();
                unsorted_warning();
                tracing::info!("{}", line("5 s"));
            }
        }
    });
    if let Ok(lines) = lines {
        let _ = LINES.set(lines.thread().clone());
        larp_gpu::cpuline::on_cpu_report(reported);
    }
    unsafe extern "C" {
        fn atexit(f: extern "C" fn()) -> i32;
    }
    extern "C" fn at_crt_exit() {
        let _ = std::panic::catch_unwind(|| {
            tracing::info!("{}", line("at exit"));
            cycle_exit();
        });
    }
    // SAFETY: registers a function of ours with the C runtime.
    unsafe { atexit(at_crt_exit) };
}

#[cfg(test)]
mod cpu_tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// ms as the system's 100 ns.
    const MS: u64 = 10_000;

    fn ran(id: u32, class: Class, made: u64, ms: u64) -> Ran {
        Ran { id, class, made, ran: ms * MS, entry: 0 }
    }

    /// Readings 5 s apart, the first at the system time 1,000.
    fn readings(last: Vec<Ran>, now: Vec<Ran>, process_ms: u64) -> (Times, Times) {
        let at = Instant::now();
        (
            Times { at, clock: 1_000, process: Some(70 * MS), threads: last },
            Times {
                at: at + Duration::from_secs(5),
                clock: 1_000 + 5_000 * MS,
                process: Some((70 + process_ms) * MS),
                threads: now,
            },
        )
    }

    fn here() -> *mut c_void {
        host!("kernel32.dll", "GetCurrentThread": extern "system" fn() -> *mut c_void)()
    }

    #[test]
    fn a_thread_counts_what_it_ran_between_the_readings() {
        let (last, now) = readings(
            vec![ran(1, Class::Main, 10, 9_000), ran(2, Class::Pool0, 10, 400), ran(3, Class::Pool0, 10, 800)],
            vec![
                ran(1, Class::Main, 10, 12_000),
                // Ended since: its handle still gives its last time.
                ran(2, Class::Pool0, 10, 450),
                // Its id is another thread's now, made since the last reading.
                ran(3, Class::Pool0, 2_000, 100),
                // Made since.
                ran(4, Class::Recorder, 3_000, 700),
                // First seen now, but made before: when it ran is not known.
                ran(5, Class::OtherTitle, 500, 8_000),
            ],
            6_000,
        );
        let got: Vec<(u32, u64)> = ran_between(&last, &now).iter().map(|r| (r.0, r.2 / MS)).collect();
        assert_eq!(got, [(1, 3_000), (2, 50), (3, 100), (4, 700), (5, 0)]);
        // A time that went back is no time, and no huge one.
        assert!(ran_between(&now, &last).iter().all(|r| r.2 == 0));
        // A thread gone from the second reading is left out.
        let (last, now) = readings(vec![ran(1, Class::Main, 10, 9_000)], vec![], 0);
        assert!(ran_between(&last, &now).is_empty());
    }

    #[test]
    fn the_line_says_each_class_its_busiest_thread_and_the_rest() {
        // 5 s of 50 ms frames: 100 ms of processor time are 1 ms a frame.
        let (last, now) = readings(
            vec![ran(1, Class::Main, 1, 0), ran(4, Class::Submit, 1, 0), ran(5, Class::Lander, 1, 0)],
            vec![
                ran(1, Class::Main, 1, 3_120),
                ran(2, Class::Recorder, 2_000, 2_410),
                ran(3, Class::Recorder, 2_000, 1_000),
                ran(4, Class::Submit, 1, 1_230),
                // Under half a millisecond a frame: with the others.
                ran(5, Class::Lander, 1, 40),
            ],
            10_000,
        );
        assert_eq!(
            cpu_line(&last, &now, 50.0, 5.8, (4, 5.6)).as_deref(),
            Some(
                "  cpu by thread, ms per frame of 50.0: main 31.2, recording 34.1 (2, busiest 24.1), submit 12.3, others \
                 22.4; preparing took 5.8 by the clock, 5.6 of it on one submit thread that ran 12.3 in all"
            )
        );
        let line = cpu_line(&last, &now, 50.0, 5.8, (77, 3.0)).unwrap();
        assert!(line.ends_with("; preparing took 5.8 by the clock, 3.0 of it on one thread not sorted here"), "{line}");
        let line = cpu_line(&last, &now, 50.0, 0.0, (0, 0.0)).unwrap();
        assert!(line.ends_with("; preparing took 0.0 by the clock"), "{line}");
        // No time between the readings, or no frame: no line.
        assert_eq!(cpu_line(&last, &last, 50.0, 5.8, (4, 5.6)), None);
        assert_eq!(cpu_line(&last, &now, 0.0, 5.8, (4, 5.6)), None);
    }

    #[test]
    fn the_drivers_background_threads_have_a_name_of_their_own() {
        let driver = Class::DriverBackground;
        let (last, now) = readings(
            vec![ran(1, Class::Main, 1, 0), ran(8, driver, 1, 0), ran(9, driver, 1, 0)],
            vec![ran(1, Class::Main, 1, 3_000), ran(8, driver, 1, 400), ran(9, driver, 1, 600)],
            5_000,
        );
        assert_eq!(
            cpu_line(&last, &now, 50.0, 0.0, (0, 0.0)).as_deref(),
            Some(
                "  cpu by thread, ms per frame of 50.0: main 30.0, driver background 10.0 (2, busiest 6.0), others 10.0; \
                 preparing took 0.0 by the clock"
            )
        );
    }

    #[test]
    fn the_busiest_other_title_thread_is_named_and_the_others_are_split() {
        let of = |id, entry, ms| Ran { entry, ..ran(id, Class::OtherTitle, 1, ms) };
        let begun = |id, class| ran(id, class, 1, 0);
        let (last, now) = readings(
            vec![
                begun(1, Class::Main),
                of(2, 0x5b94c00, 0),
                of(3, 0x43adc30, 0),
                begun(4, Class::OwnStorage),
                begun(5, Class::OwnStorage),
                begun(6, Class::OwnMipStream),
                begun(7, Class::OwnAudio),
            ],
            vec![
                ran(1, Class::Main, 1, 3_000),
                of(2, 0x5b94c00, 200),
                of(3, 0x43adc30, 500),
                ran(4, Class::OwnStorage, 1, 300),
                ran(5, Class::OwnStorage, 1, 400),
                ran(6, Class::OwnMipStream, 1, 20),
                // (Did not run: not said.)
                begun(7, Class::OwnAudio),
            ],
            5_000,
        );
        assert_eq!(
            cpu_line(&last, &now, 50.0, 0.0, (0, 0.0)).as_deref(),
            Some(
                "  cpu by thread, ms per frame of 50.0: main 30.0, other title 7.0 (2, busiest title+0x43adc30 5.0), others \
                 13.0 (storage workers 7.0, mip stream 0.2, the rest 5.8); preparing took 0.0 by the clock"
            )
        );
        // One alone is named too.
        let (last, now) = readings(vec![of(2, 0x5b94c00, 0)], vec![of(2, 0x5b94c00, 200)], 200);
        let line = cpu_line(&last, &now, 50.0, 0.0, (0, 0.0)).unwrap();
        assert!(line.contains("50.0: other title 2.0 (title+0x5b94c00), others 0.0; "), "{line}");
    }

    /// Real threads through the handles kept by [`register`]: one that works
    /// and ends between the readings, and as many asleep as the title has,
    /// for the cost of a reading (printed with `--nocapture`; the best of
    /// many, so that a busy PC does not fail it).
    #[test]
    fn real_threads_are_read_and_a_reading_costs_little() {
        // The first report has nothing before it: no line, a reading kept.
        let (mut reports, mut times) = (0, None);
        assert_eq!(processor_line(&mut reports, &mut times), None);
        assert!(times.is_none());
        let report = larp_gpu::cpuline::CpuReport {
            frame_ms: 50.0,
            preparing_ms: 5.8,
            preparing_thread: 0,
            preparing_thread_ms: 5.6,
        };
        reported(report);
        assert_eq!(processor_line(&mut reports, &mut times), None);
        assert!(times.is_some());
        // (The system's clock of creation times may stand up to 16 ms.)
        std::thread::sleep(Duration::from_millis(40));
        let worked = std::thread::spawn(|| {
            register(here(), Class::Recorder, 0, false);
            let start = Instant::now();
            while start.elapsed() < Duration::from_millis(400) {
                std::hint::spin_loop();
            }
            thread_id(here())
        })
        .join()
        .unwrap();
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let asleep: Vec<_> = (0..64)
            .map(|_| {
                let stop = stop.clone();
                std::thread::spawn(move || {
                    register(here(), Class::Pool1, 0, false);
                    while !stop.load(Relaxed) {
                        std::thread::park_timeout(Duration::from_millis(50));
                    }
                })
            })
            .collect();
        while THREADS.lock().unwrap().as_ref().map_or(0, |t| t.len()) < 65 {
            std::thread::sleep(Duration::from_millis(5));
        }
        let (last, now) = (times.as_ref().unwrap(), Times::now());
        let ms = ran_between(last, &now).iter().find(|r| r.0 == worked).expect("the ended thread is read").2 / MS;
        assert!((50..=1_000).contains(&ms), "{ms} ms of 400 worked");
        let mut took: Vec<Duration> = (0..200)
            .map(|_| {
                let start = Instant::now();
                std::hint::black_box(cpu_line(last, &Times::now(), 50.0, 5.8, (worked, 5.6)));
                start.elapsed()
            })
            .collect();
        took.sort_unstable();
        let start = Instant::now();
        reported(larp_gpu::cpuline::CpuReport { preparing_thread: worked, ..report });
        let handed = start.elapsed();
        let line = processor_line(&mut reports, &mut times).expect("the second report's line");
        println!("{line}");
        println!(
            "a reading of {} threads and its line, off the frame: best {:?}, median {:?}; the presenting thread's part {handed:?}",
            now.threads.len(),
            took[0],
            took[100]
        );
        assert!(line.starts_with("  cpu by thread, ms per frame of 50.0: recording "), "{line}");
        assert!(line.contains("; preparing took 5.8 by the clock, 5.6 of it on one recording thread that ran "), "{line}");
        // No new report: no line.
        assert_eq!(processor_line(&mut reports, &mut times), None);
        stop.store(true, Relaxed);
        for t in asleep {
            t.join().unwrap();
        }
        assert!(took[0] < Duration::from_millis(5), "a reading took {:?}", took[0]);
    }
}
