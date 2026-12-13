//! Helper threads that record command lists beside the submit thread, kept
//! for the run (1.3.18).
//!
//! `LARP_PARALLEL_MIP_RECORD` used to start a new thread for each helper
//! list of every batch (`std::thread::scope`) and join it. In the 1.3.17 run
//! the one large mip-upload spike (31 ms of a 54 ms frame) was in that
//! recording; starting threads per task is a known cost (the thread's
//! creation, and then the OS scheduler, on a CPU the game keeps busy).
//! These threads are made once, at the priority of the thread that first
//! asks (the submit thread), and wait on a channel. The caller records its
//! own share meanwhile, then waits for theirs: timed apart as
//! "mip uploads: waiting for helpers" (`crate::submitzones`).

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

type Job = Box<dyn FnOnce() + Send + 'static>;

/// Three helpers: the planned recorder uses up to four lists, one of them
/// recorded by the caller.
const HELPERS: usize = 3;

struct Pool {
    senders: Vec<Mutex<Sender<Job>>>,
}

static POOL: OnceLock<Option<Pool>> = OnceLock::new();

fn pool() -> Option<&'static Pool> {
    POOL.get_or_init(|| {
        let priority = caller_priority();
        let mut senders = Vec::with_capacity(HELPERS);
        for n in 0..HELPERS {
            let (tx, rx) = channel::<Job>();
            let made = std::thread::Builder::new().name(format!("liveleek-mip-record-{n}")).spawn(move || {
                set_priority(priority);
                while let Ok(job) = rx.recv() {
                    job();
                }
            });
            if made.is_err() {
                break;
            }
            senders.push(Mutex::new(tx));
        }
        if senders.is_empty() {
            tracing::warn!("mip recording helpers: none could be started; the submit thread records alone");
            None
        } else {
            tracing::info!(helpers = senders.len(), priority, "mip recording helpers started, kept for the run");
            Some(Pool { senders })
        }
    })
    .as_ref()
}

/// The jobs still running, and whether all said `true`.
struct Shared {
    left: Mutex<usize>,
    done: Condvar,
    ok: AtomicBool,
}

impl Shared {
    fn finish(&self, ok: bool) {
        if !ok {
            self.ok.store(false, Ordering::Relaxed);
        }
        let mut left = self.left.lock().unwrap_or_else(|e| e.into_inner());
        *left -= 1;
        if *left == 0 {
            self.done.notify_all();
        }
    }
}

/// Waits for every job handed out, also when the caller unwinds: the jobs
/// borrow the caller's frame ([`run`]'s safety).
struct WaitAll(Arc<Shared>);

impl Drop for WaitAll {
    fn drop(&mut self) {
        let _step = crate::submitzones::enter(crate::submitzones::Place::MipHelpers);
        let mut left = self.0.left.lock().unwrap_or_else(|e| e.into_inner());
        while *left > 0 {
            left = self.0.done.wait(left).unwrap_or_else(|e| e.into_inner());
        }
    }
}

/// Runs each of `helpers` on a kept helper thread and `here` on this one,
/// then waits for the helpers; `true` if all returned `true` (a helper
/// that panics counts as `false`). With no helper threads, all run here.
pub(crate) fn run<'a>(helpers: Vec<Box<dyn FnOnce() -> bool + Send + 'a>>, here: impl FnOnce() -> bool) -> bool {
    let Some(pool) = pool() else {
        let mut ok = true;
        for job in helpers {
            ok &= job();
        }
        return ok & here();
    };
    let shared = Arc::new(Shared { left: Mutex::new(helpers.len()), done: Condvar::new(), ok: AtomicBool::new(true) });
    let wait = WaitAll(shared.clone());
    for (i, job) in helpers.into_iter().enumerate() {
        // SAFETY: the job borrows from `'a`, which outlives this call;
        // `wait` (dropped before this returns, or while it unwinds) waits
        // until every job handed out has finished, and a job that is not
        // handed out is run here below.
        let job: Box<dyn FnOnce() -> bool + Send + 'static> = unsafe { std::mem::transmute(job) };
        let task = Arc::new(Mutex::new(Some(job)));
        let theirs = task.clone();
        let s = shared.clone();
        let wrapped: Job = Box::new(move || {
            let job = theirs.lock().unwrap_or_else(|e| e.into_inner()).take();
            let ok = job.is_some_and(|job| catch_unwind(AssertUnwindSafe(job)).unwrap_or(false));
            s.finish(ok);
        });
        let sent = pool.senders[i % pool.senders.len()].lock().unwrap_or_else(|e| e.into_inner()).send(wrapped);
        if sent.is_err() {
            // The helper is gone: the job (still in `task`) is run here.
            let job = task.lock().unwrap_or_else(|e| e.into_inner()).take();
            let ok = job.is_some_and(|job| job());
            shared.finish(ok);
        }
    }
    let mine = here();
    drop(wait);
    mine && shared.ok.load(Ordering::Relaxed)
}

#[cfg(windows)]
pub(crate) fn caller_priority() -> i32 {
    use windows::Win32::System::Threading::{GetCurrentThread, GetThreadPriority, THREAD_PRIORITY_NORMAL};
    // SAFETY: reads the current thread's scheduling priority.
    let p = unsafe { GetThreadPriority(GetCurrentThread()) };
    // THREAD_PRIORITY_ERROR_RETURN is i32::MAX; below normal is raised to it.
    if p == i32::MAX { THREAD_PRIORITY_NORMAL.0 } else { p.max(THREAD_PRIORITY_NORMAL.0) }
}

#[cfg(not(windows))]
pub(crate) fn caller_priority() -> i32 {
    0
}

#[cfg(windows)]
pub(crate) fn set_priority(priority: i32) {
    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY};
    // SAFETY: plain current-thread scheduling hint.
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY(priority));
    }
}

#[cfg(not(windows))]
pub(crate) fn set_priority(_: i32) {}

#[cfg(test)]
mod tests {
    use super::run;
    use std::sync::atomic::{AtomicU32, Ordering};

    #[test]
    fn helpers_and_the_caller_all_run_before_it_returns() {
        for _ in 0..50 {
            let done = AtomicU32::new(0);
            let helpers: Vec<Box<dyn FnOnce() -> bool + Send + '_>> = (0..5)
                .map(|_| {
                    let done = &done;
                    Box::new(move || {
                        std::thread::yield_now();
                        done.fetch_add(1, Ordering::SeqCst);
                        true
                    }) as Box<dyn FnOnce() -> bool + Send + '_>
                })
                .collect();
            assert!(run(helpers, || {
                done.fetch_add(1, Ordering::SeqCst);
                true
            }));
            assert_eq!(done.load(Ordering::SeqCst), 6);
        }
    }

    #[test]
    fn a_helper_that_fails_or_panics_makes_it_false() {
        let helpers: Vec<Box<dyn FnOnce() -> bool + Send + '_>> = vec![Box::new(|| true), Box::new(|| false)];
        assert!(!run(helpers, || true));
        let helpers: Vec<Box<dyn FnOnce() -> bool + Send + '_>> = vec![Box::new(|| panic!("a helper's panic"))];
        assert!(!run(helpers, || true));
        // The helpers are still there after a panic.
        let helpers: Vec<Box<dyn FnOnce() -> bool + Send + '_>> = vec![Box::new(|| true)];
        assert!(run(helpers, || true));
    }
}
