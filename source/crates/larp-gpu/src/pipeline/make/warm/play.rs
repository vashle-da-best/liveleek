//! What a player would feel of the background making (`super`).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::super::{
    Background, BulkAdmission, Guard, Lanes, NOT_QUEUED, Pending, QUEUED, Queue, WAITING, guard_of, next, put_in,
    waiting,
};

fn pending(name: &str) -> Arc<Pending> {
    let shader = Arc::new(super::super::super::Shader {
        stage: "vertex",
        hash: name.to_owned(),
        full_hash: [0; 32],
        original: super::super::super::bytes::Original::held(&[], None),
        translated: OnceLock::new(),
        quad: OnceLock::new(),
        ambient: None,
        ambient_light: crate::ambient::LIGHT,
        cull: false,
        builder: false,
        initializer: false,
        lists: OnceLock::new(),
    });
    Arc::new(Pending::new(vec![shader], None))
}

/// The world's load creates a pipeline that was handed to the makers a moment
/// before: `created` marks it to be kept (`LARP_KEEP_WORLD_LOAD`), and its
/// `start` returns at once, the pipeline being queued. At the render phases
/// `give_way` must not take it back, and the loading screen waits for it.
#[test]
fn a_pipeline_the_worlds_load_marked_is_not_taken_back() {
    let _counts = counts();
    let mut queue = Queue::new();
    let p = pending("world");
    p.deferred.store(true, Ordering::Relaxed);
    // As `hand`.
    p.handed.store(true, Ordering::Relaxed);
    super::OUT.fetch_add(1, Ordering::Relaxed);
    assert_eq!(queue.push(&p, QUEUED), Some(true));
    // As `created`: marked, then `queue` -> `start(QUEUED)`, which changes nothing.
    p.world.store(true, Ordering::Relaxed);
    super::to_title(&p);
    assert_eq!(queue.push(&p, QUEUED), None);
    assert_eq!(super::out(), 0, "the title waits for it");

    assert!(queue.take_handed().is_empty(), "a pipeline the world draws within seconds was put off to the next menu");
    assert_ne!(p.queue_state.load(Ordering::Relaxed), NOT_QUEUED);
}

/// One the title queued while the list was looked through stays queued: its
/// entry passed over, it would be waited for without end.
#[test]
fn one_queued_meanwhile_is_not_released_as_stored() {
    let p = pending("queued");
    assert!(p.release_unqueued());
    let mut queue = Queue::new();
    assert_eq!(queue.push(&p, QUEUED), Some(true));
    assert!(!p.release_unqueued());
    assert!(queue.pop(0).is_some());
}

/// A title that stalls beside the making is not ended, one that hangs is.
#[test]
fn the_watchdog_is_fed_for_later_ones_only_so_long() {
    assert!(super::super::fed_for_later(22, Duration::from_secs(90)));
    assert!(!super::super::fed_for_later(22, Duration::from_secs(121)));
    assert!(!super::super::fed_for_later(0, Duration::ZERO));
}

/// The tests that change the counts, one at a time.
fn counts() -> std::sync::MutexGuard<'static, ()> {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    ONE.lock().unwrap_or_else(|e| e.into_inner())
}

/// The benchmark ("Making shaders: n left", its ten minutes in which no
/// world comes) and the title's watchdog go by what is queued. What is made
/// for later is nothing the title waits for (`out`).
#[test]
fn what_is_made_for_later_is_not_told_as_waited_for() {
    let _counts = counts();
    let before = waiting();
    // As `hand` and `start` count one.
    super::OUT.fetch_add(1000, Ordering::Relaxed);
    WAITING.fetch_add(1000, Ordering::Relaxed);
    let told = waiting();
    WAITING.fetch_sub(1000, Ordering::Relaxed);
    super::OUT.fetch_sub(1000, Ordering::Relaxed);
    assert!(told < before + 1000, "{told} told as being made for the title, {before} without those for later");
}

/// Four makers as on a PC with 16 GB, two of them held back by the memory
/// guard: how many of `n` pipelines queued one at a time nobody takes within
/// a second, though makers 0 and 1 have nothing to do. `later`: they are made
/// for later, which the held back ones may not take.
fn left_lying(n: u64, guard: Guard, later: bool) -> u64 {
    // Lanes of their own: other tests have makers at the run's.
    static TAKEN: AtomicU64 = AtomicU64::new(0);
    static OVER: AtomicBool = AtomicBool::new(false);
    TAKEN.store(0, Ordering::SeqCst);
    OVER.store(false, Ordering::SeqCst);
    let lanes: &'static Lanes<'static> = Box::leak(Box::new(Lanes {
        queue: Box::leak(Box::new(Mutex::new(Queue::new()))),
        available: Box::leak(Box::new(Condvar::new())),
        held_back: Box::leak(Box::new(Condvar::new())),
    }));
    let makers: Vec<_> = (0..4usize)
        .map(|worker| {
            std::thread::spawn(move || {
                // Low memory as long as the test runs: no new sample is due.
                let far = Instant::now() + Duration::from_secs(3600);
                let mut admission = BulkAdmission { sample: Some(far), paused: worker >= 2 };
                let mut purge = false;
                let guard = || if OVER.load(Ordering::SeqCst) { Guard::Off } else { guard };
                while next(lanes, worker, &mut admission, &mut purge, guard).shaders[0].hash != "stop" {
                    WAITING.fetch_sub(1, Ordering::Relaxed);
                    TAKEN.fetch_add(1, Ordering::SeqCst);
                    if worker >= 2 {
                        admission.sample = Some(far);
                    }
                }
            })
        })
        .collect();
    std::thread::sleep(Duration::from_millis(150));
    let push = |p: &Arc<Pending>| put_in(lanes, p, QUEUED, false);
    let mut lost = 0;
    for i in 0..n {
        let p = pending(&format!("title{i}"));
        p.handed.store(later, Ordering::Relaxed);
        push(&p);
        let began = Instant::now();
        while TAKEN.load(Ordering::SeqCst) <= i && began.elapsed() < Duration::from_secs(1) {
            std::thread::sleep(Duration::from_millis(1));
        }
        if TAKEN.load(Ordering::SeqCst) <= i {
            lost += 1;
            while TAKEN.load(Ordering::SeqCst) <= i {
                lanes.available.notify_all();
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        std::thread::sleep(Duration::from_millis(3 + i % 40));
    }
    // Ends them all, the held back ones too.
    OVER.store(true, Ordering::SeqCst);
    for _ in 0..4 {
        push(&pending("stop"));
    }
    while makers.iter().any(|m| !m.is_finished()) {
        lanes.available.notify_all();
        std::thread::sleep(Duration::from_millis(5));
    }
    WAITING.fetch_sub(4, Ordering::Relaxed);
    lost
}

/// The memory guard reaches from the hold to the first world. A maker it holds
/// back must not be the one woken for a pipeline it may not take (52 and 57 of 60
/// were left lying so), and makes what the title created as all others do.
#[test]
fn a_pipeline_is_taken_while_the_memory_guard_holds_makers_back() {
    let _counts = counts();
    let unguarded = left_lying(20, Guard::Off, false);
    let titles = left_lying(60, Guard::Later, false);
    let later = left_lying(60, Guard::Later, true);
    assert_eq!((unguarded, titles, later), (0, 0, 0), "left lying: without the guard, the title's with it, those for later");
}

/// Held back, a maker takes what the title created and leaves what is for later.
#[test]
fn the_memory_guard_holds_back_only_what_is_for_later() {
    let mut queue = Queue::new();
    let (later, title) = (pending("later"), pending("title"));
    later.handed.store(true, Ordering::Relaxed);
    queue.push(&later, QUEUED);
    queue.push(&title, QUEUED);
    let hash = |p: Option<Arc<Pending>>| p.map(|p| p.shaders[0].hash.clone());
    assert_eq!(hash(queue.pop_with_background(2, Background::Titles)).as_deref(), Some("title"));
    assert_eq!(hash(queue.pop_with_background(2, Background::Titles)), None);
    assert_eq!(hash(queue.pop(0)).as_deref(), Some("later"));
}

/// The first world's loading screen waits for the title's own pipelines (some
/// 23,500 in a run without a list). The guard was for the hold; the title
/// waiting, those are no bulk for later.
#[test]
fn the_memory_guard_leaves_the_loading_screen_its_makers() {
    assert_eq!(guard_of(true, true, false), Guard::Hold);
    assert_eq!(guard_of(false, true, false), Guard::Later);
    assert_eq!(guard_of(false, true, true), Guard::Off, "at the loading screen");
    assert_eq!(guard_of(false, false, false), Guard::Off);
}

/// The hold of 24 December 2026 at 04:57 (`bt/s-out2`, 426 s): seconds since
/// the makers began and how many were queued, from the log's lines. Compute is
/// taken by 16 s, where 54,000 are passed over at once.
#[test]
fn the_time_left_does_not_stand_at_minutes_with_half_a_minute_left() {
    const OF: u64 = 89_212;
    const ENDS: u64 = 426;
    let queued = [
        (16, 34_655), (27, 31_757), (57, 27_046), (102, 25_521), (153, 22_583), (198, 16_443), (249, 14_904),
        (299, 13_580), (349, 11_695), (375, 11_174), (400, 10_507), (410, 9_960), (415, 7_737),
    ];
    let t0 = Instant::now();
    let mut left = super::super::TimeLeft::default();
    let told: Vec<_> = queued
        .iter()
        .filter_map(|&(s, waits)| {
            left.step(t0 + Duration::from_secs(s), false, OF - waits, waits).map(|told| (s, told, ENDS - s))
        })
        .collect();
    let wrong: Vec<_> = told.iter().filter(|&&(_, told, really_left)| told > 3 * really_left).collect();
    assert!(wrong.is_empty(), "(at s, told s, true s): {wrong:?} of {told:?}");
}
