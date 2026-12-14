//! A bounded, opt-in trace of queue activity preceding slow presents.

use crate::list::ValueWait;
use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const EVENTS: usize = 64;
const SLOW_PRESENT: Duration = Duration::from_millis(50);
static TRACE: Mutex<Trace> = Mutex::new(Trace {
    events: VecDeque::new(),
    report: None,
});

struct Trace {
    events: VecDeque<Event>,
    report: Option<Instant>,
}

struct Event {
    time: Instant,
    queue: usize,
    wait: Option<ValueWait>,
    action: &'static str,
    fences: [u64; 2],
    elapsed: Duration,
    lists: usize,
}

pub(crate) fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("LARP_PERF_TRACE").is_some_and(|v| v == "1"))
}

fn record(event: Event) {
    if let Ok(mut trace) = TRACE.try_lock() {
        if trace.events.len() == EVENTS {
            trace.events.pop_front();
        }
        trace.events.push_back(event);
    }
}

pub(crate) fn wait(
    queue: usize,
    wait: ValueWait,
    action: &'static str,
    fences: [u64; 2],
    elapsed: Duration,
) {
    record(Event {
        time: Instant::now(),
        queue,
        wait: Some(wait),
        action,
        fences,
        elapsed,
        lists: 0,
    });
}

pub(crate) fn submit(queue: usize, lists: usize, fences: [u64; 2], forced: bool) {
    if enabled() && (forced || fences != [0; 2]) {
        record(Event {
            time: Instant::now(),
            queue,
            wait: None,
            action: if forced { "forced-submit" } else { "dependent-submit" },
            fences,
            elapsed: Duration::ZERO,
            lists,
        });
    }
}

pub(crate) fn present(before: Instant, now: Instant) {
    let elapsed = now.saturating_duration_since(before);
    if elapsed < SLOW_PRESENT || !enabled() {
        return;
    }
    let Ok(mut trace) = TRACE.try_lock() else { return };
    if trace.report.is_some_and(|last| now.saturating_duration_since(last) < Duration::from_secs(1)) {
        return;
    }
    trace.report = Some(now);
    // Drop the trace lock before emitting logs from the presentation thread.
    let relevant = trace.events.iter().rev()
        .filter(|event| (before..=now).contains(&event.time))
        .take(12)
        .map(|event| (
            event.time.duration_since(before),
            event.queue,
            event.wait,
            event.action,
            event.fences,
            event.elapsed,
            event.lists,
        ))
        .collect::<Vec<_>>();
    drop(trace);
    let frame = crate::frame::current();
    tracing::info!(frame, frame_us = elapsed.as_micros() as u64,
        queue_events = relevant.len(), "perf trace: slow present");
    for (offset, queue, wait, action, fences, elapsed, lists) in relevant.into_iter().rev() {
        tracing::info!(frame, offset_us = offset.as_micros() as u64, queue = format_args!("{queue:#x}"),
            ?wait, action, ?fences, wait_us = elapsed.as_micros() as u64, lists,
            "perf trace: overlapping queue event");
    }
}
