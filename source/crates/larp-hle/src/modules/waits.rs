//! The title's `Sleep`, passed to the host with the call's place in the
//! title noted for the frame's waits (`larp_gpu::framewaits`): its
//! polls sleep where its render thread ends a frame and where one of its
//! pools has run out, and only the place tells those apart.
//!
//! The optional `LARP_WAIT_SPIN_US` setting lets all title-imported non-alertable single-object waits poll briefly
//! before blocking; it has no caller-RVA filter. It is off by default; see the FAQ before enabling it.
#![allow(non_snake_case)]

use std::cell::Cell;
use std::hint::spin_loop;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HANDLE, WAIT_TIMEOUT};
use windows_sys::Win32::System::Threading::{
    WaitForSingleObject as host_wait_for_single_object,
    WaitForSingleObjectEx as host_wait_for_single_object_ex,
};

use crate::{HleModule, hle_export, runtime, smallwins};

/// `Sleep(ms)`: the return address is the place, and it is on the stack
/// only here, before any frame of ours.
#[unsafe(naked)]
extern "system" fn Sleep(_ms: u32) {
    core::arch::naked_asm!("mov rdx, [rsp]", "jmp {from}", from = sym sleep_from)
}

/// `Sleep(ms)` called from `caller`.
extern "system" fn sleep_from(ms: u32, caller: usize) {
    // An offset past the image's end is a caller above the title, and
    // reads as one.
    let place = runtime::main_image()
        .and_then(|base| caller.checked_sub(base))
        .unwrap_or(0);
    if in_task_sleep(ms, place, TASK_SLEEP.load(Relaxed), IN_TASK.get()) {
        smallwins::count(smallwins::Count::SleepsSkipped, 1);
        return;
    }
    if ms <= 2 {
        pacer();
    }
    larp_gpu::framewaits::title_sleep(place, ms, || {
        if !(precise_for(ms, precise_on()) && precise_sleep(ms)) {
            // SAFETY: plain wait.
            unsafe { windows_sys::Win32::System::Threading::Sleep(ms) }
        }
    });
}

/// Where the `Sleep(0)` of a recording task returns to, an offset in the
/// title's image ([`leave_out_task_sleep`]); 0: none is left out.
static TASK_SLEEP: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    /// The thread runs one of the title's recording tasks ([`in_task`]).
    static IN_TASK: Cell<bool> = const { Cell::new(false) };
}

/// From here on a `Sleep(0)` that returns to `place` does nothing on a thread
/// in a recording task: what `Sleep(0)` does with no other thread ready. The
/// caller has compared the code there. (The place and the idea: skuzadev,
/// vodka's `LARP_SUBRENDER_SKIP_YIELD`, GPL-3.0.)
pub fn leave_out_task_sleep(place: usize) {
    TASK_SLEEP.store(place, Relaxed);
}

/// The calling thread begins or ends a recording task. (Said anew at each
/// task and with nothing to drop: the title's exceptions may pass through.)
#[inline]
pub fn in_task(is: bool) {
    IN_TASK.set(is);
}

/// Whether the sleep is the one left out.
#[inline]
fn in_task_sleep(ms: u32, place: usize, left_out: usize, in_task: bool) -> bool {
    ms == 0 && left_out != 0 && place == left_out && in_task
}

/// Whether a sleep of `ms` is served by the thread's high-resolution timer:
/// 1 and 2 ms, with the switch `on`. `Sleep(0)` gives up the rest of a time
/// slice and is no wait; longer sleeps lose little to the clock's tick.
fn precise_for(ms: u32, on: bool) -> bool {
    on && (1..=2).contains(&ms)
}

/// Whether a value of `LARP_PRECISE_SLEEP` turns it on: `1`, `on` or
/// `true`. Off unless asked: see [`precise_sleep`] for why.
fn precise_on_for(value: Option<&str>) -> bool {
    value.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true"))
}

fn precise_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| precise_on_for(std::env::var("LARP_PRECISE_SLEEP").ok().as_deref()))
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateWaitableTimerExW(
        attributes: *const core::ffi::c_void,
        name: *const u16,
        flags: u32,
        access: u32,
    ) -> HANDLE;
    fn SetWaitableTimerEx(
        timer: HANDLE,
        due: *const i64,
        period: i32,
        routine: *const core::ffi::c_void,
        argument: *const core::ffi::c_void,
        context: *const core::ffi::c_void,
        tolerable_delay: u32,
    ) -> i32;
}

/// `CREATE_WAITABLE_TIMER_HIGH_RESOLUTION`.
const HIGH_RESOLUTION: u32 = 2;
/// `SYNCHRONIZE | TIMER_MODIFY_STATE`.
const TIMER_ACCESS: u32 = 0x0010_0000 | 0x0002;

/// A thread's own timer for its short sleeps; null where Windows makes none
/// (before Windows 10 1803, and under Wine), and `Sleep` serves then.
struct ShortTimer(HANDLE);

impl Drop for ShortTimer {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the handle this thread made, closed once, as the thread ends.
            unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
        }
    }
}

thread_local! {
    static SHORT_TIMER: ShortTimer = ShortTimer(
        // SAFETY: a plain call; a refusal is a null handle.
        unsafe { CreateWaitableTimerExW(std::ptr::null(), std::ptr::null(), HIGH_RESOLUTION, TIMER_ACCESS) },
    );
}

/// The title waits for work by sleeping 1 or 2 ms and looking again, some
/// fifty times a frame over its threads. `Sleep` ends on a tick of the
/// system clock (Microsoft, `Sleep`: with a 1 ms clock a 1 ms sleep lasts
/// between one and two ticks), and in the run of 21 December 2026 a 1 ms
/// sleep took 1.4 to 2.3 ms. Microsoft's `CreateWaitableTimerExW` has
/// high-resolution timers "for time-critical situations when short
/// expiration delays on the order of a few milliseconds are unacceptable"
/// (Windows 10 1803 and later).
///
/// Measured on the build PC, 22 December 2026 (Windows 11 build 28020, the
/// system clock at 0.5 ms, means of 300 in a loop, as the title sleeps):
///
/// | asked of                 | took     |
/// |--------------------------|----------|
/// | `Sleep(1)`               | 1.525 ms |
/// | high-resolution, 1000 us | 1.443 ms |
/// | high-resolution, 750 us  | 1.031 ms |
/// | high-resolution, 500 us  | 1.021 ms |
/// | high-resolution, 250 us  | 0.500 ms |
///
/// So such a timer ends on a 0.5 ms tick too, the first one after what was
/// asked, and a thread that asks as it wakes from the last tick gets a tick
/// more than it asked for: 1 ms asked plainly gains nothing over `Sleep`.
/// Asked [`PRECISE_LEAD`] less, the sleep ends on the tick that is `ms`
/// after the last: 1.03 ms. A thread that asks between two ticks then
/// sleeps between `ms` less the lead and `ms` plus it, `ms` on average.
///
/// Off unless `LARP_PRECISE_SLEEP=1`: what it does to the frame is not
/// measured, and three of the title's sleeping threads are its sound's
/// clocks ([`pacer`]), which would tick every 1 ms instead of 1.5.
///
/// Sleeps `ms` by the thread's timer; `false`: not slept, the thread has
/// none.
fn precise_sleep(ms: u32) -> bool {
    SHORT_TIMER
        .try_with(|timer| {
            if timer.0.is_null() {
                return false;
            }
            // Relative, in 100 ns.
            let due = -(i64::from(ms) * 10_000 - PRECISE_LEAD);
            let measured = precise_measured();
            let began = (!measured).then(Instant::now);
            // SAFETY: this thread's own timer; `due` lives through the call.
            // A wait on the timer is not alertable, as `Sleep` is not.
            let slept = unsafe {
                SetWaitableTimerEx(timer.0, &due, 0, std::ptr::null(), std::ptr::null(), std::ptr::null(), 0) != 0
                    && host_wait_for_single_object(timer.0, u32::MAX) == 0
            };
            if slept && let Some(began) = began {
                precise_measure(ms, began.elapsed());
            }
            slept
        })
        .unwrap_or(false)
}

/// What a precise sleep asks less than its length, in 100 ns: a quarter of
/// a millisecond, half of the timers' tick ([`precise_sleep`]).
const PRECISE_LEAD: i64 = 2_500;

/// The first precise sleeps are timed, then said once ([`precise_measure`]).
const PRECISE_MEASURED: u64 = 8192;
static PRECISE_COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Asked and taken, in microseconds, over the timed sleeps.
static PRECISE_ASKED_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static PRECISE_TOOK_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn precise_measured() -> bool {
    PRECISE_COUNT.load(std::sync::atomic::Ordering::Relaxed) >= PRECISE_MEASURED
}

/// Counts a precise sleep of `ms` that took `took`; at the
/// [`PRECISE_MEASURED`]th, says what they took for what was asked.
fn precise_measure(ms: u32, took: Duration) {
    use std::sync::atomic::Ordering::Relaxed;
    let asked = PRECISE_ASKED_US.fetch_add(u64::from(ms) * 1000, Relaxed) + u64::from(ms) * 1000;
    let taken = PRECISE_TOOK_US.fetch_add(took.as_micros() as u64, Relaxed) + took.as_micros() as u64;
    if PRECISE_COUNT.fetch_add(1, Relaxed) + 1 == PRECISE_MEASURED {
        tracing::info!(
            sleeps = PRECISE_MEASURED,
            asked_ms_each = format_args!("{:.2}", asked as f64 / 1000.0 / PRECISE_MEASURED as f64),
            took_ms_each = format_args!("{:.2}", taken as f64 / 1000.0 / PRECISE_MEASURED as f64),
            "the title's sleeps of 1 and 2 ms are served by a high-resolution timer (LARP_PRECISE_SLEEP=1; plain Sleep took 1.4 to 2.3 ms for 1 ms on 21 December 2026)"
        );
    }
}

/// Maximum spin window accepted from the environment. Longer windows
/// have already shown diminishing returns and can steal time from workers.
const MAX_WAIT_SPIN_US: u32 = 200;

/// Poll cadence while the title's wait is in its short spin window.
const WAIT_POLL_INTERVAL: Duration = Duration::from_micros(1);

/// Parse the opt-in spin window, keeping malformed values and unset values off.
fn parse_wait_spin_us(raw: Option<&str>) -> u32 {
    raw.and_then(|value| value.trim().parse::<u32>().ok())
        .unwrap_or(0)
        .min(MAX_WAIT_SPIN_US)
}

/// The spin window is fixed at module initialization, before title imports are resolved.
fn wait_spin_us() -> u32 {
    static SPIN_US: OnceLock<u32> = OnceLock::new();
    *SPIN_US.get_or_init(|| {
        let raw = std::env::var("LARP_WAIT_SPIN_US").ok();
        let requested = raw
            .as_deref()
            .and_then(|value| value.trim().parse::<u32>().ok());
        let spin_us = parse_wait_spin_us(raw.as_deref());

        if let Some(requested) = requested {
            if requested > MAX_WAIT_SPIN_US {
                tracing::warn!(
                    requested_us = requested,
                    max_us = MAX_WAIT_SPIN_US,
                    "LARP_WAIT_SPIN_US was clamped"
                );
            }
        } else if raw.is_some() {
            tracing::warn!("invalid LARP_WAIT_SPIN_US; wait polling remains disabled");
        }

        if spin_us != 0 {
            tracing::info!(
                spin_us,
                "opt-in title wait polling enabled (non-alertable single-object waits)"
            );
        }
        spin_us
    })
}

/// Poll a waitable object briefly before making the requested blocking wait.
///
/// A zero-timeout wait is not a peek: if the object is signaled, the call
/// performs the normal acquisition/auto-reset and that result belongs to
/// the caller. Only WAIT_TIMEOUT is safe to retry. If the object is signaled
/// after the last poll, it remains signaled for the final blocking wait.
///
/// A finite timeout can be extended by the spin window plus one in-flight poll;
/// INFINITE remains infinite because internal WAIT_TIMEOUT results are never returned.
#[inline]
fn wait_with_spin(timeout_ms: u32, spin_us: u32, mut wait: impl FnMut(u32) -> u32) -> u32 {
    if timeout_ms == 0 || spin_us == 0 {
        return wait(timeout_ms);
    }

    let deadline = Instant::now() + Duration::from_micros(u64::from(spin_us));
    let mut first_poll = true;
    loop {
        if !first_poll && Instant::now() >= deadline {
            break;
        }
        first_poll = false;

        let result = wait(0);
        if result != WAIT_TIMEOUT {
            return result;
        }

        let now = Instant::now();
        if now >= deadline {
            break;
        }

        let next_poll = now + WAIT_POLL_INTERVAL;
        while {
            let now = Instant::now();
            now < next_poll && now < deadline
        } {
            spin_loop();
        }
    }

    wait(timeout_ms)
}

/// Alertable waits are passed straight through so APC delivery remains exactly
/// the host API's responsibility.
#[inline]
fn wait_ex_with_spin(
    timeout_ms: u32,
    spin_us: u32,
    alertable: i32,
    mut wait: impl FnMut(u32, i32) -> u32,
) -> u32 {
    if alertable != 0 {
        return wait(timeout_ms, alertable);
    }

    wait_with_spin(timeout_ms, spin_us, |timeout| wait(timeout, alertable))
}

/// The title's WaitForSingleObject, with the optional poll-before-block path.
extern "system" fn WaitForSingleObject(handle: HANDLE, timeout_ms: u32) -> u32 {
    wait_with_spin(timeout_ms, wait_spin_us(), |timeout| unsafe {
        host_wait_for_single_object(handle, timeout)
    })
}

/// The title's WaitForSingleObjectEx; alertable waits are never polled.
extern "system" fn WaitForSingleObjectEx(handle: HANDLE, timeout_ms: u32, alertable: i32) -> u32 {
    wait_ex_with_spin(
        timeout_ms,
        wait_spin_us(),
        alertable,
        |timeout, alertable| unsafe { host_wait_for_single_object_ex(handle, timeout, alertable) },
    )
}

thread_local! {
    /// This thread's sleeps of 2 ms or less so far, and its processor time
    /// and the clock at the 100th.
    static SHORT: std::cell::Cell<(u32, u64, Option<std::time::Instant>)> =
        const { std::cell::Cell::new((0, 0, None)) };
}

/// The threads [`pacer`] has put in the sound class.
static PACERS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// The short sleep at which [`pacer`] starts measuring a thread's work.
const PACER_START: u32 = 100;
/// The short sleep at which [`pacer`] decides.
const PACER_CHECK: u32 = 600;
/// A pacer works under this share of the time, in percent.
const PACER_BUSY_BELOW: u64 = 30;
/// At most this many threads are put in the sound class.
const PACER_PLACES: u32 = 3;

/// What [`pacer`] does at a thread's `n`th sleep of 2 ms or less.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PacerStep {
    /// Count it.
    Count,
    /// Count it and note the thread's processor time and the clock.
    Start,
    /// Count it and decide whether the thread is a pacer.
    Check,
    /// Decided already: nothing more.
    Done,
}

fn pacer_step(n: u32) -> PacerStep {
    match n {
        PACER_START => PacerStep::Start,
        PACER_CHECK => PacerStep::Check,
        n if n > PACER_CHECK => PacerStep::Done,
        _ => PacerStep::Count,
    }
}

/// The share of `wall` a thread worked, in percent (both in the same unit).
fn busy_percent(cpu: u64, wall: u64) -> u64 {
    cpu.saturating_mul(100) / wall.max(1)
}

/// Takes one of the [`PACER_PLACES`] places in `places` and runs `put`; the
/// place is given back when `put` fails, so a thread Windows refused does not
/// use one up.
fn take_place(places: &std::sync::atomic::AtomicU32, put: impl FnOnce() -> bool) -> bool {
    use std::sync::atomic::Ordering::Relaxed;
    if places
        .fetch_update(Relaxed, Relaxed, |n| (n < PACER_PLACES).then_some(n + 1))
        .is_err()
    {
        return false;
    }
    let put = put();
    if !put {
        places.fetch_sub(1, Relaxed);
    }
    put
}

/// The title paces its sound with threads that sleep 1 and 2 ms, over and
/// over, and signal the mixer between: clocks, not workers. Left at normal
/// priority beside a dozen of its own at the highest, on a PC whose cores are
/// all busy their signal came 9 to 25 ms late about once a picture frame,
/// and the sound broke up with it. A thread that has
/// slept 2 ms or less 600 times and worked under 30 % of the time between its
/// 100th and 600th such sleep is taken for one of them: up to three are put
/// in Windows' class for sound threads (`LARP_SOUND_THREADS=0`: none).
fn pacer() {
    let (n, cpu, at) = SHORT.get();
    let n = n.saturating_add(1);
    match pacer_step(n) {
        PacerStep::Done => return,
        PacerStep::Start => {
            SHORT.set((n, thread_cpu(), Some(std::time::Instant::now())));
            return;
        }
        PacerStep::Count => {
            SHORT.set((n, cpu, at));
            return;
        }
        PacerStep::Check => SHORT.set((n, cpu, at)),
    }
    if !super::audio::sound_threads() {
        return;
    }
    let Some(at) = at else { return };
    let wall = (at.elapsed().as_nanos() / 100) as u64;
    let busy = busy_percent(thread_cpu().saturating_sub(cpu), wall);
    let class = busy < PACER_BUSY_BELOW && take_place(&PACERS, super::audio::sound_class);
    // SAFETY: the current thread's id.
    let thread = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
    tracing::info!(
        thread,
        busy_percent = busy,
        class,
        "a thread of the title sleeps 1 and 2 ms over and over (sound class if `class`)"
    );
}

/// The calling thread's processor time, in 100 ns.
fn thread_cpu() -> u64 {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadTimes};
    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut made, mut ended, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: the current thread's pseudo-handle and outputs of the right kind.
    unsafe {
        GetThreadTimes(
            GetCurrentThread(),
            &mut made,
            &mut ended,
            &mut kernel,
            &mut user,
        )
    };
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
    ticks(kernel) + ticks(user)
}

pub(crate) fn module() -> HleModule {
    let mut exports = vec![hle_export!(Sleep)];
    // Do not install wait hooks at all unless explicitly enabled. The default
    // path therefore adds no per-wait branch or atomic read.
    if wait_spin_us() != 0 {
        exports.push(hle_export!(WaitForSingleObject));
        exports.push(hle_export!(WaitForSingleObjectEx));
    }

    HleModule {
        name: "waits",
        dlls: &["kernel32.dll", "kernelbase.dll", "api-ms-win-core-synch-*"],
        exports,
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn only_the_sleep_of_nothing_at_its_place_in_a_task_is_left_out() {
        use super::in_task_sleep;
        const AT: usize = 0x98_6B03;
        assert!(in_task_sleep(0, AT, AT, true));
        for (ms, place, left_out, in_task) in
            [(1, AT, AT, true), (0, AT + 1, AT, true), (0, AT, AT, false), (0, AT, 0, true), (0, 0, 0, true)]
        {
            assert!(!in_task_sleep(ms, place, left_out, in_task), "{ms} {place:#x} {left_out:#x} {in_task}");
        }
    }

    #[test]
    fn only_sleeps_of_1_and_2_ms_are_precise_and_only_with_the_switch_on() {
        use super::{precise_for, precise_on_for};
        assert_eq!([0, 1, 2, 3, 16, u32::MAX].map(|ms| precise_for(ms, true)), [false, true, true, false, false, false]);
        assert_eq!([0, 1, 2, 3].map(|ms| precise_for(ms, false)), [false; 4]);
        assert!(!precise_on_for(None));
        assert!(!precise_on_for(Some("")));
        assert!(!precise_on_for(Some("0")));
        for on in ["1", "on", " True "] {
            assert!(precise_on_for(Some(on)), "{on:?}");
        }
    }

    /// On this PC: a precise sleep is a sleep, and not a longer one than
    /// `Sleep`'s. Prints both, for the record.
    #[test]
    fn a_precise_sleep_of_1_ms_is_slept_and_is_no_longer_than_sleeps() {
        use super::precise_sleep;
        use std::time::Instant;
        // The clock at 1 ms, as the runtime sets it for the title.
        #[link(name = "winmm")]
        unsafe extern "system" {
            fn timeBeginPeriod(period: u32) -> u32;
            fn timeEndPeriod(period: u32) -> u32;
        }
        // SAFETY: plain calls, paired.
        unsafe { timeBeginPeriod(1) };
        const N: u32 = 200;
        let mean = |sleep: &dyn Fn()| {
            let began = Instant::now();
            for _ in 0..N {
                sleep();
            }
            began.elapsed().as_secs_f64() * 1000.0 / f64::from(N)
        };
        let began = Instant::now();
        if !precise_sleep(1) {
            // SAFETY: as above.
            unsafe { timeEndPeriod(1) };
            println!("no high-resolution timer on this system: Sleep serves");
            return;
        }
        assert!(began.elapsed().as_micros() >= 400, "it slept: {:?}", began.elapsed());
        let precise = mean(&|| assert!(precise_sleep(1)));
        // SAFETY: plain wait.
        let plain = mean(&|| unsafe { windows_sys::Win32::System::Threading::Sleep(1) });
        // SAFETY: as above.
        unsafe { timeEndPeriod(1) };
        println!("1 ms asked: the high-resolution timer took {precise:.3} ms, Sleep {plain:.3} ms (means of {N})");
        // In a loop each sleep is asked as the last one's tick wakes the
        // thread, so none is cut short by the lead.
        assert!(precise >= 0.7, "not short of what was asked less the lead: {precise:.3} ms");
        assert!(precise <= plain + 0.25, "no longer than Sleep: {precise:.3} ms against {plain:.3} ms");
    }

    #[test]
    fn pacer_counts_starts_at_100_decides_at_600_then_stops() {
        use super::{PacerStep, pacer_step};
        assert_eq!(pacer_step(1), PacerStep::Count);
        assert_eq!(pacer_step(99), PacerStep::Count);
        assert_eq!(pacer_step(100), PacerStep::Start);
        assert_eq!(pacer_step(101), PacerStep::Count);
        assert_eq!(pacer_step(599), PacerStep::Count);
        assert_eq!(pacer_step(600), PacerStep::Check);
        assert_eq!(pacer_step(601), PacerStep::Done);
        assert_eq!(pacer_step(u32::MAX), PacerStep::Done);
    }

    #[test]
    fn pacer_busy_share_is_in_percent_and_never_divides_by_zero() {
        use super::{PACER_BUSY_BELOW, busy_percent};
        assert_eq!(busy_percent(29, 100), 29);
        assert!(busy_percent(29, 100) < PACER_BUSY_BELOW);
        assert!(busy_percent(30, 100) >= PACER_BUSY_BELOW);
        assert_eq!(busy_percent(5, 0), 500);
        // saturates rather than overflowing
        assert_eq!(busy_percent(u64::MAX, 1), u64::MAX);
    }

    #[test]
    fn pacer_places_stop_at_three_and_a_refused_thread_gives_its_place_back() {
        use super::{PACER_PLACES, take_place};
        use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
        let places = AtomicU32::new(0);
        // Windows refuses the first two: no place is used up.
        assert!(!take_place(&places, || false));
        assert!(!take_place(&places, || false));
        assert_eq!(places.load(Relaxed), 0);
        for _ in 0..PACER_PLACES {
            assert!(take_place(&places, || true));
        }
        assert_eq!(places.load(Relaxed), PACER_PLACES);
        // Full: `put` is not even run.
        assert!(!take_place(&places, || panic!("full")));
        assert_eq!(places.load(Relaxed), PACER_PLACES);
    }
    use super::*;
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{
        CreateEventW, CreateMutexW, ReleaseMutex, SetEvent,
    };

    #[test]
    fn spin_setting_is_off_by_default_and_bounded() {
        assert_eq!(parse_wait_spin_us(None), 0);
        assert_eq!(parse_wait_spin_us(Some("0")), 0);
        assert_eq!(parse_wait_spin_us(Some(" 50 ")), 50);
        assert_eq!(parse_wait_spin_us(Some("200")), 200);
        assert_eq!(parse_wait_spin_us(Some("201")), MAX_WAIT_SPIN_US);
        assert_eq!(parse_wait_spin_us(Some("not-a-number")), 0);
    }

    #[test]
    fn signaled_poll_result_is_returned_without_a_second_wait() {
        let mut calls = Vec::new();
        let result = wait_with_spin(100, 50, |timeout| {
            calls.push(timeout);
            WAIT_OBJECT_0
        });

        assert_eq!(result, WAIT_OBJECT_0);
        assert_eq!(calls, [0]);
    }

    #[test]
    fn zero_timeout_is_not_extended_by_the_spin_window() {
        let mut calls = Vec::new();
        let result = wait_with_spin(0, 50, |timeout| {
            calls.push(timeout);
            WAIT_TIMEOUT
        });

        assert_eq!(result, WAIT_TIMEOUT);
        assert_eq!(calls, [0]);
    }

    #[test]
    fn disabled_spin_uses_the_original_timeout_once() {
        let mut calls = Vec::new();
        let result = wait_with_spin(17, 0, |timeout| {
            calls.push(timeout);
            WAIT_TIMEOUT
        });

        assert_eq!(result, WAIT_TIMEOUT);
        assert_eq!(calls, [17]);
    }

    #[test]
    fn final_wait_keeps_the_callers_original_timeout() {
        for original_timeout in [17, u32::MAX] {
            let mut calls = Vec::new();
            let result = wait_with_spin(original_timeout, 1, |timeout| {
                calls.push(timeout);
                if timeout == 0 {
                    WAIT_TIMEOUT
                } else {
                    WAIT_OBJECT_0
                }
            });

            assert_eq!(result, WAIT_OBJECT_0);
            assert_eq!(calls.first(), Some(&0));
            assert_eq!(calls.last(), Some(&original_timeout));
        }
    }

    #[test]
    fn non_timeout_statuses_are_returned_without_retrying() {
        for status in [0x80, u32::MAX] {
            let mut calls = 0;
            let result = wait_with_spin(17, 50, |_| {
                calls += 1;
                status
            });

            assert_eq!(result, status);
            assert_eq!(calls, 1);
        }
    }

    #[test]
    fn alertable_waits_bypass_polling() {
        let mut calls = Vec::new();
        let result = wait_ex_with_spin(17, 50, 1, |timeout, alertable| {
            calls.push((timeout, alertable));
            WAIT_TIMEOUT
        });

        assert_eq!(result, WAIT_TIMEOUT);
        assert_eq!(calls, [(17, 1)]);
    }

    #[test]
    fn auto_reset_event_poll_consumes_the_signal_exactly_once() {
        // SAFETY: create and close an event owned by this test.
        let event = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
        assert!(!event.is_null());
        // SAFETY: event is valid and owned by this test.
        assert_ne!(unsafe { SetEvent(event) }, 0);

        let result = wait_ex_with_spin(u32::MAX, 50, 0, |timeout, alertable| unsafe {
            host_wait_for_single_object_ex(event, timeout, alertable)
        });
        assert_eq!(result, WAIT_OBJECT_0);

        // The successful poll was the caller's wait and consumed the auto-reset
        // signal; it must not be consumed a second time.
        // SAFETY: event remains valid until CloseHandle below.
        assert_eq!(
            unsafe { host_wait_for_single_object(event, 0) },
            WAIT_TIMEOUT
        );
        // SAFETY: close the handle created above.
        assert_ne!(unsafe { CloseHandle(event) }, 0);
    }

    #[test]
    fn abandoned_mutex_result_is_returned_and_ownership_is_granted_once() {
        // SAFETY: create and close a mutex owned by this test.
        let mutex = unsafe { CreateMutexW(std::ptr::null(), 0, std::ptr::null()) };
        assert!(!mutex.is_null());

        let mutex_handle = mutex as usize;
        let owner = std::thread::spawn(move || {
            // SAFETY: the parent keeps the mutex handle open until this thread joins.
            assert_eq!(
                unsafe { host_wait_for_single_object(mutex_handle as HANDLE, u32::MAX) },
                WAIT_OBJECT_0
            );
            // Exiting while owning the mutex deliberately makes it abandoned.
        });
        owner.join().expect("mutex owner thread");

        let mut calls = Vec::new();
        let result = wait_ex_with_spin(1_000, 50, 0, |timeout, alertable| {
            calls.push(timeout);
            // SAFETY: the mutex remains valid and is not owned by another thread.
            unsafe { host_wait_for_single_object_ex(mutex, timeout, alertable) }
        });

        assert_eq!(result, 0x80); // WAIT_ABANDONED_0
        assert_eq!(calls, [0]);
        // SAFETY: WAIT_ABANDONED granted ownership to this thread.
        assert_ne!(unsafe { ReleaseMutex(mutex) }, 0);
        // SAFETY: close the mutex created above.
        assert_ne!(unsafe { CloseHandle(mutex) }, 0);
    }

    #[test]
    fn signal_after_the_spin_window_is_seen_by_the_final_wait() {
        // SAFETY: create an event shared with the signaling test thread.
        let event = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
        assert!(!event.is_null());

        let signal_handle = event as usize;
        let signaler = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(5));
            // SAFETY: the parent keeps the event alive until this thread joins.
            assert_ne!(unsafe { SetEvent(signal_handle as HANDLE) }, 0);
        });

        let result = wait_ex_with_spin(1_000, 50, 0, |timeout, alertable| unsafe {
            host_wait_for_single_object_ex(event, timeout, alertable)
        });
        assert_eq!(result, WAIT_OBJECT_0);
        signaler.join().expect("event signaler thread");

        // SAFETY: close the handle created above after the signaler has joined.
        assert_ne!(unsafe { CloseHandle(event) }, 0);
    }
}
