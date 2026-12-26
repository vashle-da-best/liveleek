//! The driver's background threads kept off the title's processors
//! (`LARP_D3D12_BACKGROUND`).
//!
//! Direct3D 12 keeps idle-priority threads in which the card's driver
//! recompiles shaders it has measured (Microsoft's background processing
//! spec). The runtime names them "D3D Background Thread %d" (the string is
//! in `D3D12Core.dll`). Idle priority keeps them off a processor that is
//! wanted, not off the core's other hardware thread, the shared cache, or a
//! processor that a title thread is about to wake on. Measured on
//! 22 December 2026 (5800X3D, RTX 5070, one spot): eight of them ran on 2 to
//! 4 processors for minutes after each start, and a frame took about 1 ms
//! longer for each processor they had (95% ranges 0.3 to 1.9 ms over three
//! runs). Held to one processor they ran 0.35, and the frame was 1.9 ms
//! shorter in alternating halves (3 of 4 pairs, with 4% fewer draws in them:
//! the direction is supported, the size is not). The card's time per draw
//! was the same while they ran and after, so no gain from their work was
//! seen there.
//!
//! That was wrong as a whole: the work pays in later runs ([`wide`], with
//! what was measured on 26 December 2026), so since then the threads are let
//! go while there is room for them.
//!
//! What is done, by [`Mode`]: a hard limit to one processor. Not
//! `SetThreadSelectedCpuSets`: Microsoft calls CPU sets a soft affinity that
//! the system may pass over, and the hard one is what was measured. It is
//! set with `SetThreadGroupAffinity`, which is `SetThreadAffinityMask` with
//! the group said: the processor is taken from the thread's own present
//! mask, so it lies inside the process's processors and in the thread's
//! group (its primary one from Windows 11 on, where a thread otherwise spans
//! the groups), whatever limits the process was started with.
//!
//! Which processor ([`choose`]): of the slowest kind the thread may use, the
//! highest-numbered. On a hybrid processor that is an efficiency core, which
//! `LARP_CORES=fast` keeps the title off; elsewhere it is the last one, as
//! measured, and the one `fast` leaves free on a PC of 5 or 6 processors. A
//! thread that may use only one is left as it is.
//!
//! The cost of the limit: their work takes longer to finish, and a thread
//! that holds a lock of the driver's while its one processor is busy keeps
//! it for longer. Microsoft: making a pipeline state stays synchronous in
//! the caller, and the background work is optional; what a driver locks
//! meanwhile is not said. On that PC, with every processor kept busy, 40 new
//! compute pipelines showed no steady difference (medians 42 to 74 ms with
//! the threads held, 43 to 65 with them free, over four runs of the first
//! ignored test below; in one of the four, held was the slower each time).
//! Whoever does wait for one of them waits longer: releasing the device,
//! which waits for their work, took 5.4, 5.8 and 0.2 s with them held and
//! 2.1, 0.6 and 3.3 s with them free while every processor was busy, and
//! 0.3 s at the most, either way, at rest (the second ignored test). A run
//! of the title ends by ending the process, not by releasing its device.
//! Code of ours must not wait for these threads during a run.
//!
//! How long such a thread stands while it is ready (24 December 2026,
//! `examples/driver_background.rs`, 4 of them, the same PC with a few
//! more threads at normal priority than its 16 processors, 40 s, three runs each, worst
//! stand and work done): held at idle priority 5.9 s and 0.7 s of work; free
//! 5.0 to 5.9 s and 11 s; held at normal priority ([`Mode::Steady`]) 0.3 to
//! 0.4 s and 24 s. So on a full PC it is the priority that puts them off for
//! seconds, not the one processor. Two processors at idle priority (5.7 s)
//! and `THREAD_PRIORITY_LOWEST` on one (5.9 s) did not help; one each at idle
//! priority did in part (0.9 to 3.0 s), but takes as many as there are.
//!
//! One crash in the driver (the same day, one of about 200 runs with the
//! threads held) was put down to a thread put off in the middle of handing
//! over a recompiled shader. The dump does not bear that out: the pipeline
//! named its first program, made four minutes before and since destroyed, and
//! all eight threads were compiling, none with that pipeline on its stack. We
//! had let no drawn pipeline go (the line of `evict_cold_graphics` is in none
//! of those logs). No arm of the example crashed, with pipelines compiled or
//! taken from a library. So `steady` is there to compare, and is not
//! the default: it finishes far more recompiles during play and keeps the one
//! processor busy until they are done.
//!
//! The threads are looked for again and again, as they may be made late or
//! anew (one device and one pipeline gave 4, a run of the title 8): every
//! second at first, then every five. A pass opens each thread of this
//! process and asks its name: 0.5 ms for 157 threads, on a thread of ours.
//! Under Wine nothing is done: its Direct3D 12 has no such threads.

use std::ffi::OsStr;
use std::sync::Mutex;
use std::time::Duration;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::SystemInformation::GROUP_AFFINITY;

/// What `LARP_D3D12_BACKGROUND` asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    /// `hold`: the work is allowed, its threads held to one processor (what
    /// unset meant in 1.3.58 to 1.3.60).
    Confined,
    /// `steady`: as [`Mode::Confined`], at normal priority instead of idle,
    /// so that none stands for seconds in the middle of its work.
    Steady,
    /// Unset, or `spare`: as [`Mode::Confined`], but let go while processors stand
    /// idle and the card, not the processor, is what a frame waits for
    /// ([`wide`]).
    Spare,
    /// `1`: the work is allowed and its threads are as Windows has them.
    Free,
    /// `0`: the work is stopped, or [`Mode::Confined`] where Windows
    /// refuses that (it takes Developer Mode).
    Stopped,
}

impl Mode {
    /// Whether the threads are held to one processor.
    fn confines(self) -> bool {
        matches!(self, Mode::Confined | Mode::Steady | Mode::Spare)
    }
}

/// The words `LARP_D3D12_BACKGROUND` takes.
const WORDS: [&str; 11] = ["0", "off", "false", "no", "1", "on", "true", "yes", "steady", "spare", "hold"];

/// `LARP_D3D12_BACKGROUND`'s mode; a value that is no word warns and is as
/// unset.
pub(crate) fn parse(value: Option<&OsStr>) -> Mode {
    match larp_core::switch::word_in("LARP_D3D12_BACKGROUND", value, &WORDS) {
        Some("0" | "off" | "false" | "no") => Mode::Stopped,
        Some("steady") => Mode::Steady,
        Some("hold") => Mode::Confined,
        None | Some("spare") => Mode::Spare,
        Some(_) => Mode::Free,
    }
}

/// Whether `name` is one of the runtime's: "D3D Background Thread " and a
/// number, nothing else, so that no thread of ours, the title's or a mod's
/// is taken for one.
fn is_driver_background(name: &str) -> bool {
    name.strip_prefix("D3D Background Thread ").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// The processor that a thread is held to which may use those of `allowed`
/// in its group: of the lowest efficiency class (the slowest) the last.
/// `None` with fewer than two. `classes` are the group's processors and
/// their class; one that is not there counts as the fastest kind.
fn choose(allowed: usize, classes: &[(u8, u8)]) -> Option<u8> {
    if allowed.count_ones() < 2 {
        return None;
    }
    let class = |n: u8| classes.iter().find(|c| c.0 == n).map_or(u8::MAX, |c| c.1);
    (0..usize::BITS as u8).filter(|&n| allowed >> n & 1 == 1).min_by_key(|&n| (class(n), std::cmp::Reverse(n)))
}

/// The processors of `group` and their efficiency class; empty where the
/// system does not say.
fn classes(group: u16) -> Vec<(u8, u8)> {
    use windows_sys::Win32::System::SystemInformation::{
        CpuSetInformation, GetSystemCpuSetInformation, SYSTEM_CPU_SET_INFORMATION,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut len = 0u32;
    // SAFETY: asks for the length only.
    unsafe { GetSystemCpuSetInformation(std::ptr::null_mut(), 0, &mut len, GetCurrentProcess(), 0) };
    // (In 8-byte words: the entries hold 8-byte tags.)
    let mut words = vec![0u64; (len as usize).div_ceil(8)];
    // SAFETY: the buffer holds `len` bytes.
    let said = len != 0
        && unsafe { GetSystemCpuSetInformation(words.as_mut_ptr().cast(), len, &mut len, GetCurrentProcess(), 0) } != 0;
    let mut found = Vec::new();
    let (base, end) = (words.as_ptr().cast::<u8>(), if said { (len as usize).min(words.len() * 8) } else { 0 });
    let mut at = 0;
    while at + size_of::<SYSTEM_CPU_SET_INFORMATION>() <= end {
        // SAFETY: a whole entry inside the buffer, copied out of it.
        let entry = unsafe { base.add(at).cast::<SYSTEM_CPU_SET_INFORMATION>().read_unaligned() };
        if entry.Type == CpuSetInformation {
            // SAFETY: the type says which part is filled in.
            let set = unsafe { entry.Anonymous.CpuSet };
            if set.Group == group {
                found.push((set.LogicalProcessorIndex, set.EfficiencyClass));
            }
        }
        if entry.Size == 0 {
            break;
        }
        at += entry.Size as usize;
    }
    found
}

/// A thread's handle, closed with it.
struct Thread(HANDLE);

// SAFETY: a handle may be used and closed by any thread.
unsafe impl Send for Thread {}

impl Drop for Thread {
    fn drop(&mut self) {
        // SAFETY: opened by `own_threads`, closed once.
        unsafe { CloseHandle(self.0) };
    }
}

/// Every thread of this process, by handles that may ask and set. (The
/// loader's walks end or suspend the threads and are in a crate that this
/// one does not see; a Toolhelp snapshot holds every process's.) `None`
/// where the system has no such walk.
fn own_threads() -> Option<Vec<Thread>> {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, THREAD_QUERY_LIMITED_INFORMATION, THREAD_SET_INFORMATION,
    };
    type Next = unsafe extern "system" fn(HANDLE, HANDLE, u32, u32, u32, *mut HANDLE) -> i32;
    // SAFETY: plain lookups in ntdll, always loaded; the function has this
    // signature.
    let next: Next = unsafe {
        let found = GetProcAddress(GetModuleHandleA(c"ntdll.dll".as_ptr().cast()), c"NtGetNextThread".as_ptr().cast())?;
        std::mem::transmute::<unsafe extern "system" fn() -> isize, Next>(found)
    };
    let mut threads: Vec<Thread> = Vec::new();
    loop {
        let from = threads.last().map_or(std::ptr::null_mut(), |t| t.0);
        let mut thread: HANDLE = std::ptr::null_mut();
        // SAFETY: this process, and the open handle of the thread before.
        let status = unsafe {
            next(GetCurrentProcess(), from, THREAD_QUERY_LIMITED_INFORMATION | THREAD_SET_INFORMATION, 0, 0, &mut thread)
        };
        if status < 0 || thread.is_null() {
            return Some(threads);
        }
        threads.push(Thread(thread));
    }
}

/// The driver's background threads as last seen, with their ids.
static FOUND: Mutex<Vec<(u32, Thread)>> = Mutex::new(Vec::new());

/// Calls `f` with the id and handle of each of the driver's background
/// threads as last seen (for the processor line, `larp-hle`'s record side).
pub fn each(mut f: impl FnMut(u32, HANDLE)) {
    for (id, thread) in FOUND.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        f(*id, thread.0);
    }
}

/// What a named thread of ours is for, for the processor line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Own {
    /// The storage workers and the store of what they decoded.
    Storage,
    MipStream,
    TexturePacker,
    MipRecorders,
    /// The signal processors, XAPU and the XMA decoders.
    Audio,
    /// What destroys retired objects, and what gives card memory back.
    Release,
    /// What translates the title's written-down lists (`crate::list::thin`).
    Lists,
}

/// The kind of a thread of ours by its whole name; a name ending in `*` is
/// one with a number or an id after it.
const OWN: [(&str, Own); 11] = [
    ("dstorage store", Own::Storage),
    ("dstorage *", Own::Storage),
    ("liveleek-mip-stream", Own::MipStream),
    ("larp texture packer", Own::TexturePacker),
    ("liveleek-mip-record-*", Own::MipRecorders),
    ("larp DSP *", Own::Audio),
    ("larp XAPU *", Own::Audio),
    ("larp XMA decoder *", Own::Audio),
    ("larp-reaper", Own::Release),
    ("larp-release", Own::Release),
    ("larp-list-*", Own::Lists),
];

fn own_kind(name: &str) -> Option<Own> {
    let numbered = |rest: &str| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphanumeric());
    if name == "larp-vram-reclaim" {
        return Some(Own::Release);
    }
    OWN.iter()
        .find(|(of, _)| match of.strip_suffix('*') {
            Some(start) => name.strip_prefix(start).is_some_and(numbered),
            None => name == *of,
        })
        .map(|&(_, own)| own)
}

/// Our named threads as last seen (with the processor lines on only).
static OURS: Mutex<Vec<(u32, Own, Thread)>> = Mutex::new(Vec::new());

/// Calls `f` with the id, kind and handle of each of our named threads as
/// last seen.
pub fn each_own(mut f: impl FnMut(u32, Own, HANDLE)) {
    for (id, own, thread) in OURS.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        f(*id, *own, thread.0);
    }
}

/// [`Mode::Spare`]: whether the threads may leave their processor until the
/// next look. `idle`: how many processors stood idle or ran these threads
/// since the last look; `empty`: how much of that time the
/// card had nothing of ours to do (`None`: not known). It takes less to
/// stay let go than to be let go, so that it does not swing.
///
/// Why at all (26 December 2026, 5800X3D, RTX 5070, the coast, frame
/// generation on): what the driver makes there is kept from one start to
/// the next. After three runs with the threads free a frame took 35.2 ms
/// where three runs with them held had stood at 36.0, and it stayed at 35.2
/// with them held again. Held, they got about half of the one processor,
/// which the title wants too.
///
/// Idle processors alone do not do, however many: the title is kept on the
/// faster ones, which may all be taken while the others idle.
fn wide(idle: f64, empty: Option<f64>, was: bool) -> bool {
    let (least, most_empty) = if was { (2.0, 0.03) } else { (3.0, 0.02) };
    idle >= least && empty.is_some_and(|e| e <= most_empty)
}

/// Whether this process may use only some of the PC's processors (the user's
/// doing): the idle ones may then be the others, so the threads stay held. A
/// mask of 0 says nothing (not read, or a process in several groups).
fn narrowed() -> bool {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessAffinityMask};
    let (mut ours, mut system) = (0usize, 0usize);
    // SAFETY: the process's own pseudo handle and two places on this stack.
    let read = unsafe { GetProcessAffinityMask(GetCurrentProcess(), &mut ours, &mut system) } != 0;
    read && ours != 0 && ours != system
}

/// The clocks [`wide`] is asked with, at one moment.
struct Clocks {
    at: std::time::Instant,
    /// 100 ns that all processors together stood idle.
    idle: u64,
    /// 100 ns that each of the driver's threads has run, by its id.
    ran: Vec<(u32, u64)>,
    empty_us: Option<u64>,
}

impl Clocks {
    fn now() -> Option<Self> {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::Threading::{GetSystemTimes, GetThreadTimes};
        let whole = |t: FILETIME| u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime);
        let mut idle = FILETIME::default();
        // SAFETY: an output of the right kind; the other two are not asked.
        if unsafe { GetSystemTimes(&mut idle, std::ptr::null_mut(), std::ptr::null_mut()) } == 0 {
            return None;
        }
        let mut ran = Vec::new();
        each(|id, thread| {
            let [mut made, mut ended, mut kernel, mut user] = [FILETIME::default(); 4];
            // SAFETY: an open thread's handle and outputs of the right kind.
            if unsafe { GetThreadTimes(thread, &mut made, &mut ended, &mut kernel, &mut user) } != 0 {
                ran.push((id, whole(kernel) + whole(user)));
            }
        });
        Some(Self { at: std::time::Instant::now(), idle: whole(idle), ran, empty_us: crate::host::card_empty_us() })
    }

    /// Between `last` and this: processors idle or with the driver's
    /// threads on them, and the part of the time the card was empty.
    fn since(&self, last: &Self) -> (f64, Option<f64>) {
        let took = self.at.duration_since(last.at).as_secs_f64().max(1e-3);
        let ran: u64 = self
            .ran
            .iter()
            .filter_map(|&(id, ran)| last.ran.iter().find(|l| l.0 == id).map(|l| ran.saturating_sub(l.1)))
            .sum();
        let idle = (self.idle.saturating_sub(last.idle) + ran) as f64 / 1e7 / took;
        let empty = self.empty_us.map(|us| (us.saturating_sub(last.empty_us.unwrap_or(us)) as f64 / 1e6 / took).min(1.0));
        (idle, empty)
    }
}

/// The processors each thread had before it was held, by its id: what it is
/// given back.
static HAD: Mutex<Vec<(u32, GROUP_AFFINITY)>> = Mutex::new(Vec::new());

/// Holds `thread` or gives it back what it had.
fn hold_or_free(id: u32, thread: HANDLE, free: bool) -> Held {
    use windows_sys::Win32::System::Threading::{GetThreadGroupAffinity, SetThreadGroupAffinity};
    let mut had = HAD.lock().unwrap_or_else(|e| e.into_inner());
    if !free {
        let mut may = GROUP_AFFINITY::default();
        // SAFETY: a thread's handle and an output of the right kind.
        if unsafe { GetThreadGroupAffinity(thread, &mut may) } != 0 && may.Mask.count_ones() > 1 {
            had.retain(|h| h.0 != id);
            had.push((id, may));
        }
        return hold(thread);
    }
    if let Some(at) = had.iter().position(|h| h.0 == id) {
        let (_, mask) = had.swap_remove(at);
        // SAFETY: a thread's handle; the mask is the one it had.
        if unsafe { SetThreadGroupAffinity(thread, &mask, std::ptr::null_mut()) } == 0 {
            return Held::Refused;
        }
    }
    Held::Free
}

/// What a pass did to a thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Held {
    /// Held to this processor of this group, now.
    Now(u16, u8),
    /// It may use one processor only: held before, or so from its start.
    Before,
    /// [`Mode::Spare`]: let go for now.
    Free,
    Refused,
}

/// Holds `thread` to one of the processors it may use.
fn hold(thread: HANDLE) -> Held {
    use windows_sys::Win32::System::Threading::{GetThreadGroupAffinity, SetThreadGroupAffinity};
    let mut may = GROUP_AFFINITY::default();
    // SAFETY: a thread's handle and an output of the right kind.
    if unsafe { GetThreadGroupAffinity(thread, &mut may) } == 0 {
        return Held::Refused;
    }
    if may.Mask.count_ones() < 2 {
        return Held::Before;
    }
    let Some(n) = choose(may.Mask, &classes(may.Group)) else { return Held::Before };
    let one = GROUP_AFFINITY { Mask: 1 << n, Group: may.Group, Reserved: [0; 3] };
    // SAFETY: as above; the mask is inside the thread's present one.
    if unsafe { SetThreadGroupAffinity(thread, &one, std::ptr::null_mut()) } == 0 {
        return Held::Refused;
    }
    Held::Now(one.Group, n)
}

/// Finds the driver's background threads that run now and, if `mode` says so,
/// holds each to one processor; what was done to each. `None`: this system
/// does not list our threads.
fn pass(mode: Mode) -> Option<Vec<Held>> {
    pass_with(mode, false)
}

/// [`pass`]; `free`: the threads are let go instead ([`Mode::Spare`]).
fn pass_with(mode: Mode, free: bool) -> Option<Vec<Held>> {
    use windows_sys::Win32::System::Threading::{
        GetExitCodeThread, GetThreadId, SetThreadPriority, THREAD_PRIORITY_NORMAL,
    };
    const STILL_ACTIVE: u32 = 259;
    let mut found = Vec::new();
    let mut done = Vec::new();
    let mut ours = Vec::new();
    for thread in own_threads()? {
        let name = crate::stall::description(thread.0);
        if !is_driver_background(&name) {
            if crate::cpuline::on()
                && let Some(own) = own_kind(&name)
            {
                // SAFETY: an open thread's handle.
                ours.push((unsafe { GetThreadId(thread.0) }, own, thread));
            }
            continue;
        }
        let mut code = 0;
        // SAFETY: an open thread's handle and an output of the right kind.
        let id = unsafe {
            if GetExitCodeThread(thread.0, &mut code) != 0 && code != STILL_ACTIVE {
                continue;
            }
            GetThreadId(thread.0)
        };
        if mode.confines() {
            let held = if mode == Mode::Spare { hold_or_free(id, thread.0, free) } else { hold(thread.0) };
            // (Once it is held, or it would run anywhere at that priority.)
            if mode == Mode::Steady && held != Held::Refused {
                // SAFETY: an open thread's handle that may set.
                unsafe { SetThreadPriority(thread.0, THREAD_PRIORITY_NORMAL) };
            }
            done.push(held);
        }
        found.push((id, thread));
    }
    HAD.lock().unwrap_or_else(|e| e.into_inner()).retain(|h| found.iter().any(|f| f.0 == h.0));
    *FOUND.lock().unwrap_or_else(|e| e.into_inner()) = found;
    *OURS.lock().unwrap_or_else(|e| e.into_inner()) = ours;
    Some(done)
}

/// Looks for the driver's background threads from now on, on a thread of
/// ours, and holds them to one processor if `mode` says so; else it only finds
/// them for the processor line, and does nothing where that is off. Once
/// per run: a second device's threads are found by the same passes.
pub(crate) fn start(mode: Mode) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    if !mode.confines() && !crate::cpuline::on() {
        return;
    }
    ONCE.call_once(|| {
        if crate::host::on_wine() {
            tracing::info!("driver's background threads: under Wine there are none by that name; nothing is confined");
            return;
        }
        let spawned = std::thread::Builder::new().name("larp-driver-background".into()).spawn(move || watch(mode));
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "driver's background threads: no thread to look for them; they stay as Windows has them");
        }
    });
}

/// Passes a second apart at the start, at the most.
const QUICK: u32 = 60;
/// So many of those in a row without a new thread, and the line is said.
const QUIET: u32 = 10;

fn watch(mode: Mode) {
    // Where the last one was held.
    let mut at = None;
    let (mut passes, mut quiet) = (0u32, 0u32);
    let (mut said, mut warned) = (false, false);
    let mut clocks: Option<Clocks> = None;
    let mut free = false;
    // Seconds let go, of how many, since the last line of it.
    let (mut freed, mut looked) = (0.0f64, 0.0f64);
    loop {
        if mode == Mode::Spare {
            let now = Clocks::now();
            if let (Some(now), Some(last)) = (&now, &clocks) {
                let took = now.at.duration_since(last.at).as_secs_f64();
                looked += took;
                freed += if free { took } else { 0.0 };
                let (idle, empty) = now.since(last);
                free = !narrowed() && wide(idle, empty, free);
                if looked >= 60.0 {
                    tracing::info!(
                        "driver's background threads: let go for {freed:.0} of the last {looked:.0} s; now {idle:.1} \
                         processors idle or theirs, the card empty {}",
                        empty.map_or("not known".to_owned(), |e| format!("{:.1}% of the time", e * 100.0))
                    );
                    (freed, looked) = (0.0, 0.0);
                }
            }
            clocks = now;
        }
        let Some(done) = pass_with(mode, free) else {
            tracing::warn!("driver's background threads: this system does not list our threads; they stay as they are");
            return;
        };
        // (Counted at each pass, not summed: a thread may end, and one whose
        // mask was given back is held anew.)
        let (mut new, mut held) = (0usize, 0usize);
        for one in done {
            match one {
                Held::Now(group, n) => {
                    new += 1;
                    held += 1;
                    at = Some((group, n));
                }
                Held::Refused if !warned => {
                    warned = true;
                    tracing::warn!("driver's background threads: Windows refused to confine one; it stays as it was");
                }
                Held::Before => held += 1,
                Held::Free | Held::Refused => {}
            }
        }
        passes = passes.saturating_add(1);
        quiet = if new == 0 { quiet.saturating_add(1) } else { 0 };
        // (Not at the first one held: the runtime makes them as it needs them.)
        if !said
            && held > 0
            && (quiet >= QUIET || passes >= QUICK)
            && let Some((group, n)) = at
        {
            said = true;
            tracing::info!(
                "driver's background threads: {held} confined to processor {n} of group {group}{} (LARP_D3D12_BACKGROUND=1 leaves them free)",
                if mode == Mode::Steady { ", at normal priority" } else { "" }
            );
        } else if said && new > 0 {
            tracing::debug!("driver's background threads: {new} confined at this pass, {held} in all");
        }
        // (Let go, they are looked after more often: the title may want its
        // processors back.)
        std::thread::sleep(Duration::from_secs(if !free && (said || passes >= QUICK) { 5 } else { 1 }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::io::AsRawHandle;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, GetThreadGroupAffinity, GetThreadId, GetThreadPriority, SetThreadAffinityMask,
        SetThreadPriority, THREAD_PRIORITY_IDLE,
    };

    #[test]
    fn unset_uses_what_is_spare_a_yes_frees_and_a_no_stops() {
        let mode = |v: &str| parse(Some(OsStr::new(v)));
        assert_eq!(parse(None), Mode::Spare);
        assert_eq!(mode(" Hold "), Mode::Confined);
        for unset in ["", " ", "2", "confine me"] {
            assert_eq!(mode(unset), Mode::Spare, "{unset:?}");
        }
        for free in ["1", "on", " True ", "yes"] {
            assert_eq!(mode(free), Mode::Free, "{free:?}");
        }
        for steady in ["steady", " Steady "] {
            assert_eq!(mode(steady), Mode::Steady, "{steady:?}");
        }
        assert_eq!(mode(" Spare "), Mode::Spare);
        for stopped in ["0", "off", " False ", "no"] {
            assert_eq!(mode(stopped), Mode::Stopped, "{stopped:?}");
        }
    }

    #[test]
    fn only_the_runtimes_own_names_match() {
        for name in ["D3D Background Thread 0", "D3D Background Thread 7", "D3D Background Thread 12"] {
            assert!(is_driver_background(name), "{name}");
        }
        for name in [
            "",
            "D3D Background Thread",
            "D3D Background Thread ",
            "D3D Background Thread pool",
            "D3D Background Thread 1 of the mod",
            "D3D Background Threads 1",
            "d3d background thread 1",
            "My D3D Background Thread 1",
            "larp-driver-background",
            "larp-pipelines-0",
        ] {
            assert!(!is_driver_background(name), "{name}");
        }
    }

    #[test]
    fn our_threads_are_told_by_their_whole_name() {
        for (name, own) in [
            ("dstorage 0", Own::Storage),
            ("dstorage 11", Own::Storage),
            ("dstorage store", Own::Storage),
            ("liveleek-mip-stream", Own::MipStream),
            ("larp texture packer", Own::TexturePacker),
            ("liveleek-mip-record-2", Own::MipRecorders),
            ("larp DSP 1", Own::Audio),
            ("larp XAPU 3", Own::Audio),
            ("larp XMA decoder 0", Own::Audio),
            ("larp-reaper", Own::Release),
            ("larp-release", Own::Release),
            ("larp-vram-reclaim", Own::Release),
            ("larp-list-7", Own::Lists),
        ] {
            assert_eq!(own_kind(name), Some(own), "{name}");
        }
        for name in ["", "dstorage", "dstorage ", "dstorage 1 of a mod", "larp-relay", "larp-land", "larp DSP", "D3D Background Thread 1"] {
            assert_eq!(own_kind(name), None, "{name}");
        }
    }

    #[test]
    fn the_last_processor_of_the_slowest_kind_is_chosen() {
        let alike: Vec<(u8, u8)> = (0..16).map(|n| (n, 0)).collect();
        assert_eq!(choose(0xffff, &alike), Some(15));
        // Without the system's description: the last too, of a full group.
        assert_eq!(choose(0xffff, &[]), Some(15));
        assert_eq!(choose(usize::MAX, &[]), Some(63));
        // A process limited to some of them: never outside.
        assert_eq!(choose(0x00f0, &alike), Some(7));
        assert_eq!(choose(0b11, &alike), Some(1));
        // One or none: nothing to hold it off.
        assert_eq!(choose(0x0100, &alike), None);
        assert_eq!(choose(0, &alike), None);
        // Eight fast cores (16 processors), then 8 efficiency cores.
        let hybrid: Vec<(u8, u8)> = (0..24).map(|n| (n, u8::from(n < 16))).collect();
        assert_eq!(choose(0xff_ffff, &hybrid), Some(23));
        // Limited to the fast ones.
        assert_eq!(choose(0xffff, &hybrid), Some(15));
        // The kinds numbered in another order.
        let mixed: Vec<(u8, u8)> = (0..8).map(|n| (n, u8::from(!(2..6).contains(&n)))).collect();
        assert_eq!(choose(0xff, &mixed), Some(5));
    }

    #[test]
    fn they_are_let_go_only_with_processors_to_spare() {
        // Limited by the card, five of sixteen idle.
        assert!(wide(5.0, Some(0.0), false));
        // The card waits for the processor, or how much is not known.
        // However many idle: they may be the slow ones.
        for idle in [5.0, 16.0, 40.0] {
            assert!(!wide(idle, Some(0.06), false) && !wide(idle, None, false) && !wide(idle, Some(0.9), true));
        }
        // Nothing to spare.
        assert!(!wide(1.9, Some(0.0), true) && !wide(2.9, Some(0.0), false));
        // Between the two marks it stays as it is.
        assert!(wide(2.5, Some(0.025), true) && !wide(2.5, Some(0.025), false));
    }

    #[test]
    fn the_clocks_give_idle_processors_and_the_cards_empty_part() {
        let at = std::time::Instant::now();
        let last = Clocks { at, idle: 0, ran: vec![(1, 0), (2, 50)], empty_us: Some(1_000) };
        let now = Clocks {
            at: at + Duration::from_secs(2),
            idle: 60_000_000,
            // (3 came since: it is not counted yet.)
            ran: vec![(1, 20_000_000), (2, 50), (3, 9_000_000)],
            empty_us: Some(101_000),
        };
        let (idle, empty) = now.since(&last);
        assert!((idle - 4.0).abs() < 1e-9 && (empty.unwrap() - 0.05).abs() < 1e-9, "{idle} {empty:?}");
        // More than there was time: all of it.
        let long = Clocks { empty_us: Some(12_000_000), ran: Vec::new(), ..now };
        assert_eq!(long.since(&last).1, Some(1.0));
        assert_eq!(Clocks { empty_us: None, ..long }.since(&last).1, None);
    }

    /// A thread let go gets the very processors it had.
    #[test]
    fn a_thread_is_given_back_what_it_had() {
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let thread = std::thread::spawn(move || _ = wait.recv());
        let handle: HANDLE = thread.as_raw_handle().cast();
        // (No id of a thread, so that no pass of another test drops it.)
        let id = u32::MAX;
        let all = affinity(handle).Mask;
        let some = if all.count_ones() > 2 { all & all.wrapping_neg() | 1 << (usize::BITS - 1 - all.leading_zeros()) } else { all };
        // SAFETY: a thread of ours and processors it may use.
        unsafe { SetThreadAffinityMask(handle, some) };
        // Never held: left as it is.
        assert_eq!(hold_or_free(id, handle, true), Held::Free);
        assert_eq!(affinity(handle).Mask, some);
        if some.count_ones() == 2 {
            assert!(matches!(hold_or_free(id, handle, false), Held::Now(..)));
            assert_eq!(hold_or_free(id, handle, false), Held::Before);
            assert_eq!(affinity(handle).Mask.count_ones(), 1);
            // (Another test's pass may forget the id in between: then it stays held.)
            let known = HAD.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|h| h.0 == id);
            assert_eq!(hold_or_free(id, handle, true), Held::Free);
            assert!(!known || affinity(handle).Mask == some || affinity(handle).Mask.count_ones() == 1);
        }
        drop(go);
        thread.join().unwrap();
    }

    fn affinity(thread: HANDLE) -> GROUP_AFFINITY {
        let mut now = GROUP_AFFINITY::default();
        // SAFETY: a thread's handle and an output of the right kind.
        assert_ne!(unsafe { GetThreadGroupAffinity(thread, &mut now) }, 0);
        now
    }

    #[test]
    fn the_system_describes_this_pcs_processors() {
        // SAFETY: the calling thread's pseudo-handle.
        let here = affinity(unsafe { GetCurrentThread() });
        let classes = classes(here.Group);
        println!("group {} mask {:#x} classes {classes:?} chosen {:?}", here.Group, here.Mask, choose(here.Mask, &classes));
        for n in (0..64).filter(|n| here.Mask >> n & 1 == 1) {
            assert!(classes.iter().any(|c| c.0 == n), "processor {n}");
        }
    }

    /// Threads made here under the runtime's name and under one near it.
    /// (Another test's device may have the watcher do the same meanwhile, so
    /// only the state after a pass is looked at.) The cost of a pass is
    /// printed with `--nocapture`.
    #[test]
    fn a_pass_confines_the_named_thread_and_no_other() {
        let stop = Arc::new(AtomicBool::new(false));
        let make = |name: String| {
            let stop = stop.clone();
            let work = move || {
                while !stop.load(Relaxed) {
                    std::thread::park_timeout(Duration::from_millis(20));
                }
            };
            std::thread::Builder::new().name(name).spawn(work).unwrap()
        };
        let mask = |t: &std::thread::JoinHandle<()>| affinity(t.as_raw_handle().cast()).Mask;
        let named = make("D3D Background Thread 4100".into());
        let near = make("D3D Background Thread 4100 of a mod".into());
        let others: Vec<_> = (0..150).map(|i| make(format!("title-{i}"))).collect();
        // (A thread names itself as it starts.)
        std::thread::sleep(Duration::from_millis(200));
        let all = mask(&near);

        pass(Mode::Confined).unwrap();
        if all.count_ones() > 1 {
            assert_eq!(mask(&named).count_ones(), 1);
            assert_ne!(mask(&named) & all, 0);
            // Given all of them back, it is held again.
            // SAFETY: a thread of ours, and the processors it had.
            unsafe { SetThreadAffinityMask(named.as_raw_handle().cast(), all) };
            pass(Mode::Confined).unwrap();
            assert_eq!(mask(&named).count_ones(), 1);
        }
        // Steady: at normal priority too, and only those by the name.
        // SAFETY: threads of ours, open.
        let priority = |t: &std::thread::JoinHandle<()>| unsafe { GetThreadPriority(t.as_raw_handle().cast()) };
        for t in [&named, &near] {
            // SAFETY: as above.
            unsafe { SetThreadPriority(t.as_raw_handle().cast(), THREAD_PRIORITY_IDLE) };
        }
        pass(Mode::Confined).unwrap();
        assert_eq!(priority(&named), THREAD_PRIORITY_IDLE);
        pass(Mode::Steady).unwrap();
        assert_eq!((priority(&named), priority(&near)), (0, THREAD_PRIORITY_IDLE));
        if all.count_ones() > 1 {
            assert_eq!(mask(&named).count_ones(), 1);
        }
        assert_eq!(mask(&near), all);
        assert!(others.iter().all(|t| mask(t) == all));

        // SAFETY: a plain query of a thread of ours.
        let id = unsafe { GetThreadId(named.as_raw_handle().cast()) };
        let mut listed = Vec::new();
        each(|id, _| listed.push(id));
        assert!(listed.contains(&id));

        let threads = own_threads().unwrap().len();
        let mut took: Vec<Duration> = (0..100)
            .map(|_| {
                let start = std::time::Instant::now();
                pass(Mode::Confined).unwrap();
                start.elapsed()
            })
            .collect();
        took.sort_unstable();
        println!("a pass over {threads} threads: best {:?}, median {:?}, worst {:?}", took[0], took[50], took[99]);

        stop.store(true, Relaxed);
        for t in [named, near].into_iter().chain(others) {
            t.join().unwrap();
        }
    }

    /// A device of the default adapter that makes new compute pipelines, and
    /// how long each took. It holds the device's last reference of ours.
    fn maker() -> impl Fn(u32) -> (windows::Win32::Graphics::Direct3D12::ID3D12PipelineState, Duration) {
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
        use windows::Win32::Graphics::Direct3D12::*;
        use windows::core::s;
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: the default adapter and a live output.
        unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device) }.unwrap();
        let device = device.unwrap();
        let params = [crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, 0)];
        let root = crate::host::root_signature_from_params(&device, &params).unwrap();
        // (New to the driver's cache at each run.)
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_micros() as u32;
        move |n: u32| {
            let source = format!(
                "RWByteAddressBuffer o : register(u0); [numthreads(64, 1, 1)] void main(uint3 id : SV_DispatchThreadID) {{ \
                 uint x = id.x + {}u; [unroll] for (uint i = 0; i < 48; i++) {{ x ^= o.Load(4 * (x & 63)) * (i + {n}u); \
                 if (x & 1) x = x * 1664525u + i; }} o.Store(4 * id.x, x); }}",
                stamp.wrapping_add(n * 7919)
            );
            let code = crate::host::compile(&source, s!("main"), s!("cs_5_1")).unwrap();
            let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::ManuallyDrop::new(Some(root.clone())),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            };
            let start = std::time::Instant::now();
            // SAFETY: the root signature and the shader live through the call.
            let made = unsafe { device.CreateComputePipelineState::<ID3D12PipelineState>(&desc) }.unwrap();
            let took = start.elapsed();
            drop(std::mem::ManuallyDrop::into_inner(desc.pRootSignature));
            (made, took)
        }
    }

    /// The runtime's own threads on this PC's card: that they are found and
    /// held, and whether making compute pipelines (new shaders each time,
    /// every processor busy at normal priority) uses them or takes longer
    /// with them held; also whether releasing them right after their making
    /// waits. Printed with `--nocapture`.
    #[test]
    #[ignore = "requires a hardware D3D12 adapter; keeps every processor busy for some seconds"]
    fn the_runtimes_threads_are_held_while_pipelines_are_made() {
        let make = maker();
        let ran = || {
            let mut all = 0;
            each(|_, t| {
                use windows_sys::Win32::Foundation::FILETIME;
                let mut times = [FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 }; 4];
                let [made, ended, kernel, user] = &mut times;
                // SAFETY: a thread's handle and outputs of the right kind.
                unsafe { windows_sys::Win32::System::Threading::GetThreadTimes(t, made, ended, kernel, user) };
                all += u64::from(times[2].dwLowDateTime) + u64::from(times[3].dwLowDateTime);
            });
            all as f64 / 1e4
        };
        // (Kept: some of what follows is about a device with a pipeline.)
        let _first = make(0);
        std::thread::sleep(Duration::from_secs(1));
        pass(Mode::Free).unwrap();
        let mut masks = Vec::new();
        each(|_, t| masks.push(affinity(t).Mask));
        println!("the runtime's threads after a device and a pipeline: {} with masks {masks:x?}", masks.len());
        let stop = AtomicBool::new(false);
        // SAFETY: the calling thread's pseudo-handle.
        let all = affinity(unsafe { GetCurrentThread() }).Mask;
        std::thread::scope(|s| {
            for _ in 0..all.count_ones() {
                s.spawn(|| {
                    while !stop.load(Relaxed) {
                        std::hint::spin_loop();
                    }
                });
            }
            for round in 0..6u32 {
                let confine = round % 2 == 1;
                if confine {
                    pass(Mode::Confined).unwrap();
                    each(|_, t| assert_eq!(affinity(t).Mask.count_ones(), 1));
                } else {
                    // SAFETY: open handles, and the processors this process has.
                    each(|_, t| _ = unsafe { SetThreadAffinityMask(t, all) });
                }
                let before = ran();
                let mut took: Vec<Duration> = Vec::new();
                let mut kept = Vec::new();
                for n in 0..40 {
                    let (made, time) = make(1 + round * 40 + n);
                    kept.push(made);
                    took.push(time);
                }
                took.sort_unstable();
                // (At once: some of their background work may be under way.)
                let release = std::time::Instant::now();
                drop(kept);
                let release = release.elapsed();
                println!(
                    "{}: a pipeline's making median {:?}, worst {:?}, the 40 released in {release:?}; the runtime's threads ran {:.1} ms meanwhile",
                    if confine { "held" } else { "free" },
                    took[20],
                    took[39],
                    ran() - before
                );
            }
            stop.store(true, Relaxed);
        });
    }

    /// Releasing a device waits for its background threads (Microsoft: for
    /// the work in progress): how long, with them held and with them free,
    /// on a PC at rest and with every processor busy. Printed with
    /// `--nocapture`.
    #[test]
    #[ignore = "requires a hardware D3D12 adapter; keeps every processor busy for some seconds"]
    fn a_device_is_released_while_its_threads_are_held() {
        // SAFETY: the calling thread's pseudo-handle.
        let all = affinity(unsafe { GetCurrentThread() }).Mask;
        for round in 0..12u32 {
            let (busy, confine) = (round % 4 >= 2, round % 2 == 1);
            let stop = AtomicBool::new(false);
            std::thread::scope(|s| {
                let make = maker();
                let made: Vec<_> = (0..8).map(|n| make(n).0).collect();
                std::thread::sleep(Duration::from_millis(500));
                pass(if confine { Mode::Confined } else { Mode::Free }).unwrap();
                let mut threads = 0;
                each(|_, _| threads += 1);
                for _ in 0..if busy { all.count_ones() } else { 0 } {
                    s.spawn(|| {
                        while !stop.load(Relaxed) {
                            std::hint::spin_loop();
                        }
                    });
                }
                std::thread::sleep(Duration::from_millis(100));
                let release = std::time::Instant::now();
                drop((made, make));
                println!(
                    "{}, {} ({threads} threads): the device released in {:?}",
                    if busy { "busy" } else { "at rest" },
                    if confine { "held" } else { "free" },
                    release.elapsed()
                );
                stop.store(true, Relaxed);
            });
        }
    }
}
