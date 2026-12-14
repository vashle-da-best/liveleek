//! Opt-in replay of the graphics PSOs which cost the most on first use.
//! The sidecar only ranks logical keys. Driver blobs still go through Store.
mod plan;
use super::{HOLD, LISTED_QUEUED, MAKING, NOT_QUEUED, Pending, QUEUE, SHARED, WAITING};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::{
    Mutex, OnceLock,
    mpsc::{self, SyncSender},
};
use std::time::{Duration, Instant};

type Sample = (String, Duration);
static TX: OnceLock<SyncSender<Sample>> = OnceLock::new();
static WORKER: Mutex<Option<std::thread::JoinHandle<()>>> = Mutex::new(None);
static STOP: AtomicBool = AtomicBool::new(false);

pub(super) fn enabled() -> bool {
    TX.get().is_some() && !STOP.load(Relaxed)
}

fn requested(value: Option<&str>, all_resident: bool, keep_drawn: bool) -> bool {
    value.map(str::trim) == Some("1") && !all_resident && !keep_drawn
}

pub(in crate::pipeline) fn start(dir: &Path) {
    let switch = std::env::var("LARP_PSO_LOOKAHEAD").ok();
    // The same first asks feed drawn retention. Skip sampling and replay when it is on.
    if !requested(
        switch.as_deref(),
        super::keep_graphics_pipelines(),
        super::keep_drawn_pipelines_enabled(),
    ) || super::preload_asked(std::env::var("LARP_PRELOAD").ok().as_deref())
    {
        return;
    }
    let mut worker = WORKER.lock().unwrap_or_else(|e| e.into_inner());
    if TX.get().is_some() || STOP.load(Acquire) {
        return;
    }
    let (tx, rx) = mpsc::sync_channel(4096);
    let path = dir.join("pso-first-use-v1.txt");
    let mut builder = std::thread::Builder::new().name("larp-pipelines-lookahead".into());
    if let Some(stack) = super::worker_stack() {
        builder = builder.stack_size(stack);
    }
    match builder.spawn(move || run(rx, path)) {
        Ok(thread) => {
            *worker = Some(thread);
            let _ = TX.set(tx);
        }
        Err(e) => tracing::warn!(error=%e, "PSO lookahead: could not start worker"),
    }
}

pub(in crate::pipeline) fn stop() {
    STOP.store(true, Release);
    let worker = WORKER.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(thread) = worker {
        // Finish the one outstanding creation before the blob writer exits.
        let _ = thread.join();
    }
}

// Exactly one first ask (asked CAS) and one successful publication (made.set).
// The second event reports the sample, even when the first draw ran out of
// budget and never asks again. Only the value in this atomic crosses threads.
#[derive(Default)]
pub(super) struct FirstUse(AtomicU64);

impl FirstUse {
    const READY: u64 = u64::MAX;

    fn ask(&self, now_us: u64) -> Option<Duration> {
        // Zero means neither event has happened. Reserve it even at epoch 0.
        let old = self.0.compare_exchange(0, now_us + 1, Relaxed, Relaxed);
        (old == Err(Self::READY)).then_some(Duration::ZERO)
    }

    fn complete(&self, now_us: u64) -> Option<Duration> {
        match self.0.swap(Self::READY, Relaxed) {
            0 | Self::READY => None,
            // Zero cost is reserved for an object ready before its first ask.
            stamp => Some(Duration::from_micros(
                now_us.saturating_sub(stamp - 1).max(1),
            )),
        }
    }
}

pub(super) fn first_ask(p: &Pending) {
    if let Some(cost) = p.first_use.ask(crate::host::now_us()) {
        used(p, cost);
    }
}

pub(super) fn completed(p: &Pending) {
    if let Some(cost) = p.first_use.complete(crate::host::now_us()) {
        used(p, cost);
    }
}

fn used(p: &Pending, elapsed: Duration) {
    if let Some(tx) = TX.get() {
        // Full channel: discard the hint. No I/O or waiting for space at a draw.
        let _ = tx.try_send((p.key.clone(), elapsed));
    }
}

// The same lock orders a first draw's start(REQUESTED) against this claim.
// Do not touch WAITING or FINISHED: speculative work never enters that queue.
fn claim(p: &Pending, waiting: impl FnOnce() -> u64) -> bool {
    if !p.warmed.load(Relaxed) || p.computes() || p.made.get().is_some() {
        return false;
    }
    let _queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    if waiting() != 0
        || p.queue_state.load(Relaxed) != NOT_QUEUED
        || p.asked.load(Relaxed) != u64::MAX
        || p.made.get().is_some()
    {
        return false;
    }
    p.queue_state.store(MAKING, Relaxed);
    true
}

// If a request has arrived while making this pipeline, the worker owns it
// until DONE is signalled. Otherwise leave the first draw free to retry.
pub(super) fn release_failed(p: &Pending) -> bool {
    let _queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    if p.asked.load(Relaxed) != u64::MAX {
        return false;
    }
    p.queue_state.store(NOT_QUEUED, Relaxed);
    true
}

// Count live objects at lookup time, whether retained at startup or
// requested by a draw. A published failure is final but is not a hit.
// Neither case needs a Windows memory query or another creation.
fn may_prefetch(
    made: Option<bool>,
    already_ready: &mut usize,
    low_commit: impl FnOnce() -> bool,
) -> bool {
    if let Some(success) = made {
        *already_ready += usize::from(success);
        return false;
    }
    !low_commit()
}

fn run(rx: mpsc::Receiver<Sample>, path: PathBuf) {
    // SAFETY: only the calling thread is affected.
    unsafe {
        use windows::Win32::System::Threading::*;
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
    let mut plan = std::fs::metadata(&path)
        .ok()
        .filter(|m| m.len() <= 128 * 1024)
        .and_then(|_| std::fs::read_to_string(&path).ok())
        .map(|s| plan::Plan::parse(&s))
        .unwrap_or_default();
    let mut keys = plan.order().into_iter().peekable();
    let (mut already_ready, mut not_found) = (0usize, 0usize);
    let mut dirty = false;
    let mut report = Instant::now();
    let (mut prefetched, mut ready_first, mut waited_first, mut over_20ms) =
        (0u64, 0u64, 0u64, 0u64);
    tracing::info!(candidates = keys.len(), "PSO lookahead: started");
    loop {
        let quit = STOP.load(Acquire);
        let replay = !quit
            && !super::DRAWN_COMMIT_LOW.load(Relaxed)
            && keys.peek().is_some()
            && LISTED_QUEUED.load(Acquire)
            && !HOLD.load(Acquire)
            && WAITING.load(Relaxed) == 0;
        let delay = if replay || quit {
            Duration::ZERO
        } else {
            Duration::from_millis(50)
        };
        for (key, cost) in rx
            .recv_timeout(delay)
            .ok()
            .into_iter()
            .chain(rx.try_iter().take(4096))
        {
            plan.used(&key, cost);
            if cost.is_zero() {
                ready_first += 1;
            } else {
                waited_first += 1;
            }
            if cost >= Duration::from_millis(20) {
                over_20ms += 1;
            }
            dirty = true;
        }
        if quit || report.elapsed() >= Duration::from_secs(20) {
            if dirty {
                let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
                match std::fs::write(&tmp, plan.encode()).and_then(|_| std::fs::rename(&tmp, &path))
                {
                    Ok(()) => dirty = false,
                    Err(e) => tracing::warn!(error=%e, "PSO lookahead: could not save ranking"),
                }
            }
            tracing::info!(
                prefetched,
                ready_first,
                waited_first,
                over_20ms,
                already_ready,
                not_found,
                remaining = keys.len(),
                commit_low = super::DRAWN_COMMIT_LOW.load(Relaxed),
                "PSO lookahead: totals"
            );
            report = Instant::now();
        }
        if quit {
            break;
        }
        if !replay || WAITING.load(Relaxed) != 0 || STOP.load(Acquire) {
            continue;
        }
        let Some(key) = keys.next() else { continue };
        let p = SHARED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .and_then(|map| map.get(&key))
            .cloned();
        let Some(p) = p else {
            not_found += 1;
            continue;
        };
        if may_prefetch(
            p.made.get().map(Option::is_some),
            &mut already_ready,
            || {
                super::refresh_drawn_commit_guard();
                super::DRAWN_COMMIT_LOW.load(Relaxed)
            },
        ) && super::workers()
            && claim(&p, super::waiting)
        {
            p.make_inner(true);
            prefetched += u64::from(p.made.get().is_some_and(Option::is_some));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fully_ready_ranking_needs_no_replay() {
        let mut ready = 0;
        for _ in 0..plan::LIMIT {
            assert!(!may_prefetch(Some(true), &mut ready, || panic!(
                "already resident"
            )));
        }
        assert_eq!(ready, plan::LIMIT);
    }

    #[test]
    fn lookahead_respects_drawn_residency_and_commit_floor() {
        let mut ready = 0;
        assert!(!may_prefetch(Some(false), &mut ready, || panic!("failed")));
        assert!(!may_prefetch(None, &mut ready, || true));
        assert!(may_prefetch(None, &mut ready, || false));
        assert_eq!(ready, 0);
    }

    #[test]
    fn full_residency_does_not_start_a_redundant_worker() {
        assert!(!requested(Some("1"), true, false));
    }

    #[test]
    fn default_drawn_retention_skips_sampling_and_replay() {
        let keep = super::super::parse_keep_drawn_pipelines;
        assert!(!requested(Some("1"), false, keep(None)));
        assert!(!requested(Some("1"), false, keep(Some("1"))));
        assert!(requested(Some("1"), false, keep(Some("0"))));
    }

    #[test]
    fn lookahead_trims_the_opt_in_switch() {
        for value in ["1", "1 ", " 1", "\t1\r\n"] {
            assert!(requested(Some(value), false, false));
        }
        for value in [
            None,
            Some(""),
            Some("  "),
            Some("0"),
            Some(" 0 "),
            Some("false"),
            Some("01"),
        ] {
            assert!(!requested(value, false, false));
        }
    }

    #[test]
    fn a_dropped_first_draw_is_ranked_when_the_worker_finishes_without_a_retry() {
        use super::super::{WAIT_BUDGET, run_with_frame_budget};
        let spent = Mutex::new((None, Duration::ZERO));
        let sample = FirstUse::default();
        run_with_frame_budget(&spent, WAIT_BUDGET, 1, |_| {
            assert_eq!(sample.ask(0), None);
            run_with_frame_budget(&spent, WAIT_BUDGET, 1, |_| panic!("no budget left"));
        });
        let cost = sample.complete(650_000).unwrap();
        assert_eq!(cost, Duration::from_millis(650));
        let key = "a".repeat(32);
        let mut ranking = plan::Plan::default();
        ranking.used(&key, cost);
        assert_eq!(plan::Plan::parse(&ranking.encode()).order(), [key]);
    }

    #[test]
    fn a_budget_timeout_and_retry_keep_the_original_ask_time() {
        let sample = FirstUse::default();
        assert_eq!(sample.ask(10_000), None);
        assert_eq!(sample.ask(18_000), None);
        assert_eq!(sample.complete(41_000), Some(Duration::from_millis(31)));
        assert_eq!(sample.complete(45_000), None);
    }

    #[test]
    fn an_unasked_prefetch_only_counts_when_used() {
        let sample = FirstUse::default();
        assert_eq!(sample.complete(100), None);
        assert_eq!(sample.ask(800), Some(Duration::ZERO));
    }

    #[test]
    fn racing_first_ask_and_publication_report_once() {
        let sample = FirstUse::default();
        let gate = std::sync::Barrier::new(2);
        std::thread::scope(|s| {
            let worker = s.spawn(|| {
                gate.wait();
                sample.complete(42_000)
            });
            gate.wait();
            let ask = sample.ask(10_000);
            let made = worker.join().unwrap();
            assert!(
                matches!((ask, made), (Some(Duration::ZERO), None))
                    || (ask, made) == (None, Some(Duration::from_millis(32)))
            );
        });
    }

    #[test]
    fn respects_queue_ownership_and_releases_failed_guesses() {
        let p = Pending::new(Vec::new(), None);
        assert!(!claim(&p, || 0));
        p.warmed.store(true, Relaxed);
        assert!(!claim(&p, || 1));
        for state in [super::super::QUEUED, super::super::REQUESTED, MAKING] {
            p.queue_state.store(state, Relaxed);
            assert!(!claim(&p, || 0));
            assert_eq!(p.queue_state.load(Relaxed), state);
        }
        p.queue_state.store(NOT_QUEUED, Relaxed);
        assert!(claim(&p, || 0));
        assert!(!claim(&p, || 0));
        assert!(release_failed(&p));
        assert!(p.made.get().is_none());
        assert!(claim(&p, || 0));
        p.asked.store(8, Relaxed);
        assert!(!release_failed(&p));
        assert_eq!(p.queue_state.load(Relaxed), MAKING);
        p.queue_state.store(NOT_QUEUED, Relaxed);
        assert!(!claim(&p, || 0));
    }
}
