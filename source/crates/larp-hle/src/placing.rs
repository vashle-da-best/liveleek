//! The title's placing thread (title+0x2592C40: it puts what has been loaded
//! in place, the road's collision among it), build 1.0.2.1 only: how long it
//! has worked since it last rested, and `LARP_PLACING_TURN=1`.
//!
//! The title starts it below normal priority. Where processors are few it then
//! waits for one most of the time, collision comes late, and the title stops
//! its world until it is there ([`crate::stands`]). With `LARP_PLACING_TURN=1`
//! the thread has the job pools' priority (highest) once it has worked for
//! [`LONG_US`] without a rest, and the priority it had again before it rests.
//!
//! Two calls of the thread's own loop are ours, both compared before anything
//! is written:
//! - its one rest (title+0x25933D5, a wait without end on its event), and
//! - the first call after the loop, when the title ends the thread
//!   (title+0x25933ED: it then empties its two queues without a rest).
//!
//! The priority is raised by the title's in-game tick ([`look`]), as the
//! thread itself cannot say that it gets no processor, and put back by the
//! thread at those two calls, under the lock the raise takes.

use std::ffi::c_void;
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::Instant;

use windows_sys::Win32::Foundation::{CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle, WAIT_OBJECT_0};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, GetCurrentThreadId, GetThreadId, GetThreadPriority, SetThreadPriority,
    WaitForSingleObject,
};

/// The first 16 hex digits of build 1.0.2.1's BLAKE3 hash.
pub(crate) const BUILD_1_0_2_1: &str = "b99f876b74d4a77f";

/// The loop's rest: `call 0x2219570` with the thread's event.
const REST_CALL: usize = 0x0259_33d5;
/// `WaitForSingleObject(event, INFINITE)`, its answer checked.
const REST: usize = 0x0221_9570;
/// The first call behind the loop: `call 0x2590e60` with a queue.
const END_CALL: usize = 0x0259_33ed;
/// Works a queue off; answers whether it is empty.
const EMPTY_QUEUE: usize = 0x0259_0e60;

/// How long the thread works without a rest before it is raised.
const LONG_US: u64 = 200_000;
/// The job pools' level (`recordside`): base priority 10 in a normal process.
const RAISED: i32 = 2;
const PRIORITY_ERROR: i32 = 0x7fff_ffff;

/// Microseconds on the clock of this module and [`crate::stands`]; never 0.
pub(crate) fn now_us() -> u64 {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    START.elapsed().as_micros() as u64 + 1
}

/// The thread, and what it goes back to while it is raised.
struct Turn {
    thread: u32,
    /// A handle of ours.
    handle: usize,
    put_back: Option<i32>,
    raised_at: u64,
}

struct Placing {
    /// `LARP_PLACING_TURN=1`: without it no lock is taken and no priority read.
    turns: AtomicBool,
    /// When the thread went to work (0: it rests, or was not seen yet).
    since: AtomicU64,
    /// The longest work ended since [`Placing::worked`] was last asked.
    longest: AtomicU64,
    turn: Mutex<Turn>,
    raises: AtomicU64,
    raised_us: AtomicU64,
    /// Priority sets the host refused: must be zero.
    refused: AtomicU64,
}

static PLACING: Placing = Placing::new();
/// Where the title's image is (0: nothing of this module is in place).
static BASE: AtomicUsize = AtomicUsize::new(0);

impl Placing {
    const fn new() -> Self {
        Placing {
            turns: AtomicBool::new(false),
            since: AtomicU64::new(0),
            longest: AtomicU64::new(0),
            turn: Mutex::new(Turn { thread: 0, handle: 0, put_back: None, raised_at: 0 }),
            raises: AtomicU64::new(0),
            raised_us: AtomicU64::new(0),
            refused: AtomicU64::new(0),
        }
    }

    fn turn(&self) -> MutexGuard<'_, Turn> {
        self.turn.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// On the thread, as it goes to work.
    fn work_begins(&self, now: u64) {
        if self.turns.load(Relaxed) {
            // SAFETY: plain query.
            let id = unsafe { GetCurrentThreadId() };
            let mut turn = self.turn();
            if turn.thread != id {
                forget(&mut turn);
                let mut handle: *mut c_void = std::ptr::null_mut();
                // SAFETY: a handle of ours of the calling thread.
                let made = unsafe {
                    let process = GetCurrentProcess();
                    DuplicateHandle(process, GetCurrentThread(), process, &mut handle, 0, 0, DUPLICATE_SAME_ACCESS)
                } != 0;
                if made {
                    (turn.thread, turn.handle) = (id, handle as usize);
                }
            }
        }
        self.since.store(now, Release);
    }

    /// On the thread, its event found set: no rest. The first such time it is
    /// at work already, but was not seen yet.
    fn works_on(&self, now: u64) {
        if self.since.load(Relaxed) == 0 {
            self.work_begins(now);
        }
    }

    /// On the thread, before it rests or ends: its priority is what it was.
    fn work_ends(&self, now: u64) {
        let since = self.since.swap(0, Relaxed);
        if since != 0 {
            self.longest.fetch_max(now.saturating_sub(since), Relaxed);
        }
        if self.turns.load(Relaxed) {
            // (A raise under way ends before this has the lock; a later one
            // finds the thread at rest.)
            let mut turn = self.turn();
            if let Some(before) = turn.put_back {
                // SAFETY: the calling thread's own handle.
                if unsafe { SetThreadPriority(turn.handle as *mut c_void, before) } != 0 {
                    turn.put_back = None;
                    self.raised_us.fetch_add(now.saturating_sub(turn.raised_at), Relaxed);
                } else {
                    // (Kept: tried again at the next rest.)
                    self.refused.fetch_add(1, Relaxed);
                }
            }
        }
    }

    /// On the thread, as the title ends it.
    fn thread_ends(&self, now: u64) {
        self.work_ends(now);
        if self.turns.load(Relaxed) {
            forget(&mut self.turn());
        }
    }

    /// On any other thread: raises the thread if it has worked too long.
    fn look(&self, now: u64) {
        let long = |since: u64| since != 0 && now.saturating_sub(since) >= LONG_US;
        if !self.turns.load(Relaxed) || !long(self.since.load(Acquire)) {
            return;
        }
        // (Not waited for: the next tick looks again.)
        let Ok(mut turn) = self.turn.try_lock() else { return };
        if turn.handle == 0 || turn.put_back.is_some() || !long(self.since.load(Acquire)) {
            return;
        }
        let handle = turn.handle as *mut c_void;
        // SAFETY: a thread's handle of ours.
        let before = unsafe { GetThreadPriority(handle) };
        if before == PRIORITY_ERROR || before >= RAISED {
            return;
        }
        // SAFETY: as above.
        if unsafe { SetThreadPriority(handle, RAISED) } != 0 {
            (turn.put_back, turn.raised_at) = (Some(before), now);
            self.raises.fetch_add(1, Relaxed);
        } else {
            self.refused.fetch_add(1, Relaxed);
        }
    }

    /// The title sets a thread's priority. For this thread, raised: kept as
    /// what it goes back to, and answered as done. `None`: not this thread
    /// (nothing done).
    fn title_sets(&self, thread: *mut c_void, asked: i32) -> Option<i32> {
        // (Background mode and values the host refuses are no levels.)
        if !self.turns.load(Relaxed) || !matches!(asked, -15 | -2..=2 | 15) {
            return None;
        }
        // SAFETY: the title's thread handle; a bad one answers 0.
        let id = unsafe { GetThreadId(thread) };
        let mut turn = self.turn();
        if id == 0 || turn.thread != id {
            return None;
        }
        if turn.put_back.is_some() {
            turn.put_back = Some(asked);
            return Some(1);
        }
        // (Under the lock, so no raise reads the old level meanwhile.)
        // SAFETY: the title's own call.
        Some(unsafe { SetThreadPriority(thread, asked) })
    }

    /// The longest the thread has worked without a rest since this was last
    /// asked, the work it is at now included, in microseconds.
    fn worked(&self, now: u64) -> u64 {
        let since = self.since.load(Relaxed);
        let ended = self.longest.swap(0, Relaxed);
        if since == 0 { ended } else { ended.max(now.saturating_sub(since)) }
    }
}

fn forget(turn: &mut Turn) {
    if turn.handle != 0 {
        // SAFETY: our duplicate, used under this lock only.
        unsafe { CloseHandle(turn.handle as *mut c_void) };
    }
    *turn = Turn { thread: 0, handle: 0, put_back: None, raised_at: 0 };
}

/// In place of the loop's rest.
extern "system" fn rest(event: usize) -> usize {
    // SAFETY: the title's event, waited for as it does. One already set is
    // no rest: the wait would take it and return at once, as this does.
    if unsafe { WaitForSingleObject(event as *mut c_void, 0) } == WAIT_OBJECT_0 {
        PLACING.works_on(now_us());
        return 0;
    }
    PLACING.work_ends(now_us());
    // SAFETY: the function the call was for, compared at `install`.
    let wait: extern "system" fn(usize) -> usize = unsafe { std::mem::transmute(BASE.load(Relaxed) + REST) };
    let answer = wait(event);
    PLACING.work_begins(now_us());
    answer
}

/// In place of the first call behind the loop.
extern "system" fn ending(queue: usize) -> usize {
    PLACING.thread_ends(now_us());
    // SAFETY: the function the call was for, compared at `install`.
    let empty: extern "system" fn(usize) -> usize = unsafe { std::mem::transmute(BASE.load(Relaxed) + EMPTY_QUEUE) };
    empty(queue)
}

/// Whether a value of `LARP_PLACING_TURN` turns it on.
fn turns_for(value: Option<&str>) -> bool {
    value.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes"))
}

pub(crate) fn turns_wanted() -> bool {
    turns_for(std::env::var("LARP_PLACING_TURN").ok().as_deref())
}

/// Puts the two calls in place in the image at `base` (which the caller knows
/// to be build 1.0.2.1); refuses, with nothing changed, where they are not
/// the calls named above.
///
/// # Safety
/// `base` is the mapped title image and no title thread runs yet.
pub(crate) unsafe fn install(base: usize) -> Result<(), String> {
    let calls = [(REST_CALL, REST, rest as *const () as usize), (END_CALL, EMPTY_QUEUE, ending as *const () as usize)];
    for (site, target, _) in calls {
        // SAFETY: mapped code of this build.
        let code = unsafe { std::slice::from_raw_parts((base + site) as *const u8, 5) };
        if !larp_loader::callhook::is_call_to(code, base + site, base + target) {
            return Err(format!("title+{site:#x} is not the call it is known for"));
        }
    }
    // (Before the calls: they read it.)
    BASE.store(base, Release);
    // The one that puts back at the thread's end first: with it alone
    // nothing is ever raised.
    for (site, target, ours) in calls.into_iter().rev() {
        // SAFETY: compared above; `ours` has the target's signature.
        unsafe { larp_loader::callhook::aim_call(base + site, base + target, ours) }.map_err(|e| format!("{e:#}"))?;
    }
    PLACING.turns.store(turns_wanted(), Relaxed);
    Ok(())
}

/// Raises the thread if it has worked too long (`LARP_PLACING_TURN=1`).
pub(crate) fn look(now: u64) {
    PLACING.look(now);
}

/// [`Placing::title_sets`] of the title's thread.
pub(crate) fn title_sets(thread: *mut c_void, asked: i32) -> Option<i32> {
    PLACING.title_sets(thread, asked)
}

/// [`Placing::worked`] of the title's thread.
pub(crate) fn worked(now: u64) -> u64 {
    PLACING.worked(now)
}

/// What `LARP_PLACING_TURN=1` did, for the end of the log.
pub(crate) fn said() -> Option<String> {
    PLACING.turns.load(Relaxed).then(|| {
        format!(
            "placing thread (LARP_PLACING_TURN=1): raised {} times for {:.1} s in all; must be zero: refused priority sets {}",
            PLACING.raises.load(Relaxed),
            PLACING.raised_us.load(Relaxed) as f64 / 1e6,
            PLACING.refused.load(Relaxed)
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn priority() -> i32 {
        // SAFETY: the calling thread.
        unsafe { GetThreadPriority(GetCurrentThread()) }
    }

    fn set(priority: i32) {
        // SAFETY: the calling thread.
        assert_ne!(unsafe { SetThreadPriority(GetCurrentThread(), priority) }, 0);
    }

    fn turning() -> Placing {
        let placing = Placing::new();
        placing.turns.store(true, Relaxed);
        placing
    }

    #[test]
    fn only_long_work_is_raised_and_every_way_out_puts_the_priority_back() {
        // Each level below the pools' the title may have given it.
        for own in [-15, -2, -1, 0, 1] {
            let placing = turning();
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    set(own);
                    // Not seen at work yet: nothing.
                    placing.look(9_000_000);
                    assert_eq!(priority(), own);
                    placing.work_begins(1_000);
                    placing.look(1_000 + LONG_US - 1);
                    assert_eq!(priority(), own, "too early");
                    placing.look(1_000 + LONG_US);
                    assert_eq!(priority(), RAISED);
                    placing.look(2_000 + LONG_US);
                    // The rest.
                    placing.work_ends(501_000);
                    assert_eq!(priority(), own);
                    placing.look(9_000_000);
                    assert_eq!(priority(), own, "it rests");
                    assert_eq!(placing.worked(501_000), 500_000);
                    assert_eq!(placing.worked(501_000), 0);
                    // The next work counts from its own beginning; the end.
                    placing.work_begins(9_000_000);
                    placing.look(9_100_000);
                    assert_eq!(priority(), own);
                    placing.look(9_300_000);
                    assert_eq!(priority(), RAISED);
                    assert_eq!(placing.worked(9_300_000), 300_000);
                    placing.thread_ends(9_400_000);
                    assert_eq!(priority(), own);
                    assert_eq!(placing.turn().handle, 0);
                    placing.look(20_000_000);
                    assert_eq!(priority(), own);
                });
            });
            assert_eq!([&placing.raises, &placing.refused].map(|c| c.load(Relaxed)), [2, 0]);
            assert_eq!(placing.raised_us.load(Relaxed), 300_000 + 100_000);
        }
    }

    #[test]
    fn a_thread_that_never_rested_is_seen_at_its_first_set_event() {
        let placing = turning();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                set(-1);
                placing.works_on(1_000);
                // (Not from anew: it is the same work.)
                placing.works_on(150_000);
                placing.look(1_000 + LONG_US);
                assert_eq!(priority(), RAISED);
                assert_eq!(placing.worked(1_000 + LONG_US), LONG_US);
                placing.thread_ends(500_000);
                assert_eq!(priority(), -1);
            });
        });
    }

    #[test]
    fn a_level_at_the_pools_or_above_is_left_alone() {
        let placing = turning();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                for own in [2, 15] {
                    set(own);
                    placing.work_begins(1);
                    placing.look(1_000_000);
                    assert_eq!(priority(), own);
                    placing.work_ends(1_000_001);
                    assert_eq!(priority(), own);
                }
            });
        });
        assert_eq!(placing.raises.load(Relaxed), 0);
    }

    #[test]
    fn a_level_the_title_asks_meanwhile_is_what_it_goes_back_to() {
        let placing = turning();
        // SAFETY: the calling thread's pseudo-handle.
        let me = || unsafe { GetCurrentThread() };
        std::thread::scope(|scope| {
            scope.spawn(|| {
                set(-1);
                assert_eq!(placing.title_sets(me(), 0), None, "not its thread yet");
                placing.work_begins(1);
                assert_eq!(placing.title_sets(me(), -2), Some(1));
                assert_eq!(priority(), -2);
                placing.look(1_000_000);
                assert_eq!(priority(), RAISED);
                assert_eq!(placing.title_sets(me(), 1), Some(1));
                assert_eq!(priority(), RAISED);
                assert_eq!(placing.title_sets(me(), 0x10000), None);
                std::thread::scope(|s| {
                    s.spawn(|| assert_eq!(placing.title_sets(me(), 0), None, "another thread"));
                });
                placing.work_ends(1_100_000);
                assert_eq!(priority(), 1);
            });
        });
    }

    #[test]
    fn without_the_switch_the_work_is_timed_and_no_priority_changes() {
        let placing = Placing::new();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                set(-1);
                placing.work_begins(1);
                placing.look(1_000_001);
                assert_eq!(priority(), -1);
                assert_eq!(placing.worked(1_000_001), 1_000_000);
                // SAFETY: the calling thread's pseudo-handle.
                assert_eq!(placing.title_sets(unsafe { GetCurrentThread() }, 1), None);
                assert_eq!(placing.turn().thread, 0);
            });
        });
        let values = [None, Some(""), Some("0"), Some("off"), Some("1"), Some(" On ")];
        assert_eq!(values.map(turns_for), [false, false, false, false, true, true]);
    }

    /// The raise comes from another thread while this one goes to rest and to
    /// work: at each rest the priority must be its own.
    #[test]
    fn a_raise_that_meets_a_rest_is_never_left_behind() {
        let placing = turning();
        let stop = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !stop.load(Relaxed) {
                    placing.look(u64::MAX / 2);
                }
            });
            scope.spawn(|| {
                set(-1);
                let mut left = 0;
                // (At least 20,000 rests, and on until one met a raise.)
                let began = Instant::now();
                let mut i = 0;
                while i < 20_000 || (placing.raises.load(Relaxed) == 0 && began.elapsed().as_secs() < 20) {
                    placing.work_begins(1);
                    if i % 4 == 0 {
                        std::thread::yield_now();
                    }
                    placing.work_ends(2);
                    left += u32::from(priority() != -1);
                    i += 1;
                }
                stop.store(true, Relaxed);
                assert_eq!(left, 0, "of {i} rests");
            });
        });
        println!("{} raises met", placing.raises.load(Relaxed));
        assert!(placing.raises.load(Relaxed) > 0);
        assert_eq!(placing.refused.load(Relaxed), 0);
    }
}
