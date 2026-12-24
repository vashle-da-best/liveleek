//! The order of the lists and the threads that translate them: what the title
//! may do at the worst moment, and at random.

use super::*;
use std::sync::atomic::AtomicU32;

/// A thread that takes what is handed over exactly as `start`'s does (the
/// same wait and priority), and only tells of the calls, while this lives.
struct RealHelper(Arc<AtomicBool>, Option<std::thread::JoinHandle<()>>);

impl RealHelper {
    fn new(stream: fn(&[u64])) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let told = stop.clone();
        let thread = std::thread::spawn(move || {
            SEEN.set(Some(nothing));
            STREAM.set(Some(stream));
            as_helper(0);
            loop {
                let recording = {
                    let mut ready = held(&READY);
                    loop {
                        if let Some(r) = ready.pop_front() {
                            break r;
                        }
                        if told.load(Acquire) {
                            return;
                        }
                        ready = WORK.wait(ready).unwrap_or_else(|e| e.into_inner());
                    }
                };
                recording.run_guarded();
            }
        });
        RealHelper(stop, Some(thread))
    }
}

impl Drop for RealHelper {
    fn drop(&mut self) {
        {
            let _ready = held(&READY);
            self.0.store(true, Release);
            WORK.notify_all();
        }
        let ended = self.1.take().map(|thread| thread.join());
        assert!(std::thread::panicking() || matches!(ended, Some(Ok(()))));
    }
}

/// An exception of the title's leaves the lighting with a list open.
#[test]
fn an_exception_in_the_task_leaves_the_split_working() {
    static FREED: AtomicU32 = AtomicU32::new(0);
    fn freed(_: This) -> u32 {
        FREED.fetch_add(1, Relaxed);
        0
    }
    let _alone = alone();
    let _on = On::new();
    SEEN.set(Some(nothing));
    OPENED.set(Some(|_| {}));
    let helpers = Helpers::new(1, |_| {});
    let frames = |with_exception: bool| {
        FREED.store(0, Relaxed);
        let left = plain_list();
        begin(0);
        if with_exception {
            reset(&left);
            for _ in 0..500 {
                topology(&left, 1);
            }
            draw_by_table(&left);
            // (The exception: neither closed nor `split_task(false)`.)
        }
        task(false, 0);
        let (mut done, mut out) = (0, said(N::OutOfTurn));
        for _ in 0..50 {
            begin(0);
            let lists: Vec<_> = (0..4).map(|_| plain_list()).collect();
            for l in &lists {
                reset(l);
                for _ in 0..500 {
                    topology(l, 2);
                }
                draw_by_table(l);
                close(l);
            }
            end();
            keep_back(1 as This, 0x1000, 16, |_| {}, freed);
            // The render thread comes when the helper has done them (it does,
            // however long this machine lets it wait), or not at all.
            let from = Instant::now();
            while from.elapsed() < Duration::from_millis(5000)
                && !lists.iter().all(|l| l.thin.recording.as_ref().is_some_and(|r| r.done()))
            {
                std::thread::yield_now();
            }
            done += lists.iter().filter(|l| l.thin.recording.as_ref().is_some_and(|r| r.done())).count();
            let named: Vec<This> = lists.iter().map(|l| at(l)).collect();
            assert_eq!(submitted(&named).len(), 4);
        }
        give_back();
        out = said(N::OutOfTurn) - out;
        let seen = (done, out, FREED.load(Relaxed), UNDER_WAY.load(SeqCst), held(&LINE).len());
        drop(left);
        seen
    };
    let struck = said(N::Struck);
    let usual = frames(false);
    assert_eq!(said(N::Struck), struck);
    let after = frames(true);
    assert_eq!(said(N::Struck), struck + 1);
    println!("of 200 lists done by the helper before the submission, out of turn, of 50 releases made, under way, in the line:");
    println!("  usual                 {usual:?}");
    println!("  after an exception    {after:?}");
    drop(helpers);
    SEEN.set(None);
    OPENED.set(None);
    assert_eq!(usual, after);
}

/// The list an exception left open is submitted after all, or written on: no
/// call of it is lost, and it does not end twice.
#[test]
fn a_list_struck_out_loses_no_call_if_it_is_submitted_after_all() {
    let _alone = alone();
    held(&RAN).clear();
    SEEN.set(Some(nothing));
    STREAM.set(Some(into_ran));
    OPENED.set(Some(|_| {}));
    let before = UNDER_WAY.load(SeqCst);
    let left = plain_list();
    begin(0);
    reset(&left);
    (0..500).for_each(|_| topology(&left, 1));
    task(false, 0);
    begin(0);
    assert_eq!(UNDER_WAY.load(SeqCst), before);
    let next = plain_list();
    reset(&next);
    topology(&next, 2);
    draw_by_table(&next);
    close(&next);
    end();
    assert_eq!(submitted(&[at(&next)]).len(), 1);
    (0..500).for_each(|_| topology(&left, 1));
    draw_by_table(&left);
    close(&left);
    assert_eq!(submitted(&[at(&left)]).len(), 1);
    let ran = std::mem::take(&mut *held(&RAN));
    assert_eq!((ran.iter().filter(|&&n| n == 1).count(), ran.iter().filter(|&&n| n == 2).count()), (1000, 1));
    drop((left, next));
    assert_eq!(UNDER_WAY.load(SeqCst), before);
    assert!(held(&LINE).is_empty());
    STREAM.set(None);
    SEEN.set(None);
    OPENED.set(None);
}

/// The thread of an exception takes another task while the next lighting runs
/// elsewhere.
#[test]
fn a_late_end_takes_no_other_threads_run() {
    let _alone = alone();
    let (go, wait) = mpsc::channel::<()>();
    let (told, begun) = mpsc::channel::<()>();
    let other = std::thread::spawn(move || {
        begin(0);
        told.send(()).unwrap();
        wait.recv().unwrap();
        task(false, 0);
        assert_eq!(run(), 0);
    });
    begun.recv().unwrap();
    begin(0);
    let mine = run();
    go.send(()).unwrap();
    other.join().unwrap();
    assert!(mine != 0 && run() == mine, "the present run is gone: its lists' end is not told");
    // SAFETY: this thread's run, not ended yet.
    assert_eq!(unsafe { &*BATCH.get() }.left.load(Acquire), 1);
    end();
    assert_eq!(run(), 0);
}

/// A resource made where one is just being freed by another thread.
#[test]
fn memory_used_anew_waits_for_the_release_under_way() {
    static STATE: AtomicU32 = AtomicU32::new(0);
    fn slow(_: This) -> u32 {
        STATE.store(1, SeqCst);
        std::thread::sleep(Duration::from_millis(10));
        STATE.store(2, SeqCst);
        0
    }
    let _alone = alone();
    // (Not waited for past 20 ms, which a busy machine may take: then it is
    // counted, and tried again.)
    for _ in 0..200 {
        let late = said(N::AnewLate);
        let seen = one_release(slow, &STATE);
        if seen == 2 {
            return;
        }
        assert!(said(N::AnewLate) > late, "the new resource is made while the old one at its memory is still being freed");
    }
    panic!("never waited for");
}

/// How far the release under way on another thread is when `made_anew` is back.
fn one_release(slow: fn(This) -> u32, state: &'static AtomicU32) -> u32 {
    state.store(0, SeqCst);
    keep_back(1 as This, 0x7000, 16, |_| {}, slow);
    let gives = std::thread::spawn(move || {
        while state.load(SeqCst) == 0 {
            give_back();
        }
    });
    while state.load(SeqCst) == 0 {
        std::thread::yield_now();
    }
    made_anew(0x7008, || 16);
    let seen = state.load(SeqCst);
    gives.join().unwrap();
    seen
}

/// A texture a call names, released by the title, and another made at its
/// memory before the list is translated.
#[test]
fn memory_of_a_texture_a_barrier_names_used_anew() {
    use crate::resource::{texture_for_test, textures_at};
    let _alone = alone();
    ASKS.set(true);
    SEEN.set(Some(nothing));
    let address = title_memory(1 << 20);
    let mut there = Vec::new();
    for named in [false, true] {
        let mut list = super::super::super::held_tests::title_list();
        draw(at(&list));
        let old = texture_for_test(address);
        if named {
            let b = Barrier { kind: 0, flags: 0, first: old, second: 0, last: 0 };
            by!(table(false), 26, (This, u32, *const Barrier) -> u32, at(&list), 1, &b);
        }
        let left = release(old);
        let new = texture_for_test(address);
        there.push((left, textures_at(address).len()));
        submitted(&[at(&list)]);
        list.thin.leave();
        release(new);
        give_until(|| textures_at(address).is_empty());
    }
    println!("(what Release said, textures at the address after the new one was made): not named {:?}, named {:?}", there[0], there[1]);
    ASKS.set(false);
    SEEN.set(None);
    assert_eq!(there, [(0, 1), (0, 1)], "two resources of the title's stand at one memory");
}

static STEP: AtomicU64 = AtomicU64::new(0);
pub(super) fn step() {
    STEP.fetch_add(1, Relaxed);
}
pub(super) fn watchdog(what: &'static str) -> Arc<AtomicBool> {
    let stop = Arc::new(AtomicBool::new(false));
    let s = stop.clone();
    std::thread::spawn(move || {
        let (mut last, mut since) = (0, Instant::now());
        while !s.load(Acquire) {
            std::thread::sleep(Duration::from_millis(200));
            let now = STEP.load(Relaxed);
            if now != last {
                (last, since) = (now, Instant::now());
            }
            if since.elapsed() > Duration::from_secs(40) {
                eprintln!("STANDSTILL in {what} at step {now}: line {}, ready {}, under way {}", held(&LINE).len(), held(&READY).len(), UNDER_WAY.load(SeqCst));
                std::process::abort();
            }
        }
    });
    stop
}

/// Anything the title could do, at random, with a helper that sleeps as
/// the real one does.
#[test]
fn random_lists_never_stand_still_and_lose_no_call() {
    const ROUNDS: u32 = 40_000;
    struct Sent(Vec<(Box<List>, u32, usize)>);
    unsafe impl Send for Sent {}
    let _alone = alone();
    let _on = On::new();
    held(&RAN).clear();
    let helper = RealHelper::new(into_ran);
    let dog = watchdog("random lists");
    let out_of_turn = said(N::OutOfTurn);
    SEEN.set(Some(nothing));
    STREAM.set(Some(into_ran));
    OPENED.set(Some(|_| {}));
    let mut seed = 0x1234_5678_9ABC_DEF1u64;
    let mut rnd = move |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) % n
    };
    let (to_queue, queue) = mpsc::sync_channel::<Sent>(3);
    let submits = std::thread::spawn(move || {
        SEEN.set(Some(nothing));
        STREAM.set(Some(into_ran));
        for Sent(lists) in queue {
            let named: Vec<This> = lists.iter().map(|l| at(&l.0)).collect();
            assert_eq!(submitted(&named).len(), named.len());
            STEP.fetch_add(1, Relaxed);
            // (The lists go here: freed on the submitting thread.)
        }
    });
    let mut want: std::collections::HashMap<u32, usize> = Default::default();
    let mut mixed = std::collections::HashSet::new();
    for round in 0..ROUNDS {
        begin(0);
        let n = 1 + rnd(6) as u32;
        let mut lists: Vec<(Box<List>, u32, usize)> = Vec::new();
        let mix = rnd(10) == 0;
        for k in 0..n {
            let list = plain_list();
            reset(&list);
            if rnd(8) == 0 {
                for _ in 0..rnd(900) {
                    topology(&list, u32::MAX);
                }
                draw_by_table(&list);
                if rnd(2) == 0 {
                    close(&list);
                }
                reset(&list);
            }
            let name = round * 8 + k;
            let mut calls = {
                let most = if rnd(4) == 0 { 900 } else { 20 };
                1 + rnd(most) as usize
            };
            for c in 0..calls {
                topology(&list, name);
                if c == calls / 2 && rnd(12) == 0 {
                    assert!(!for_external(at(&list)).is_null());
                }
            }
            draw_by_table(&list);
            if mix && let Some((before, was, count)) = lists.last_mut() {
                // Two open at once.
                mixed.insert(round);
                for _ in 0..200 {
                    topology(before, *was);
                }
                *count += 200;
                if rnd(3) == 0 {
                    assert!(!for_external(at(before)).is_null());
                }
            }
            // (A title closes every list before it sends it; which is opened
            // while another is still open is `mix`.)
            if !mix {
                close(&list);
            }
            calls = calls.max(1);
            lists.push((list, name, calls));
            if !mix && rnd(15) == 0 {
                // Sent early, by the thread that records.
                let named: Vec<This> = lists.iter().map(|l| at(&l.0)).collect();
                assert_eq!(submitted(&named).len(), named.len());
                for (_, name, calls) in lists.drain(..) {
                    want.insert(name, calls);
                }
            }
        }
        if mix {
            lists.iter().for_each(|l| close(&l.0));
        }
        if rnd(20) == 0 && !lists.is_empty() {
            // Written, never sent, and freed here.
            let (_l, name, _) = lists.pop().unwrap();
            want.insert(name, usize::MAX);
        }
        end();
        for (_, name, calls) in &lists {
            want.insert(*name, *calls);
        }
        to_queue.send(Sent(lists)).unwrap();
        STEP.fetch_add(1, Relaxed);
    }
    drop(to_queue);
    submits.join().unwrap();
    let from = Instant::now();
    while (UNDER_WAY.load(SeqCst) != 0 || !held(&LINE).is_empty()) && from.elapsed() < Duration::from_secs(10) {
        std::thread::yield_now();
    }
    dog.store(true, Release);
    drop(helper);
    SEEN.set(None);
    STREAM.set(None);
    OPENED.set(None);
    let ran = std::mem::take(&mut *held(&RAN));
    let mut got: std::collections::HashMap<u32, usize> = Default::default();
    for &n in &ran {
        *got.entry(n).or_default() += 1;
    }
    let lost = want.iter().filter(|&(n, &c)| c != usize::MAX && got.get(n) != Some(&c)).count();
    let mut order: Vec<u32> = ran.iter().copied().filter(|&n| n != u32::MAX && !mixed.contains(&(n / 8))).collect();
    order.dedup();
    let wrong: Vec<_> = order.windows(2).filter(|w| w[1] < w[0]).map(|w| (w[0] / 8, w[0] % 8, w[1] / 8, w[1] % 8)).collect();
    println!("out of order {} times; same task {}; first (task, list) before (task, list): {:?}", wrong.len(), wrong.iter().filter(|w| w.0 == w.2).count(), &wrong[..wrong.len().min(12)]);
    println!(
        "{} lists, {} calls; with another number of calls {lost}; in order {}; out of turn {}; left in the line {}, under way {}, differ {}",
        want.len(), ran.len(), order.is_sorted(), said(N::OutOfTurn) - out_of_turn, held(&LINE).len(), UNDER_WAY.load(SeqCst), said(N::Differ)
    );
    assert_eq!((lost, order.is_sorted(), held(&LINE).len(), UNDER_WAY.load(SeqCst), said(N::Differ)), (0, true, 0, 0, 0));
}

/// A draw that stands for a table being rewritten is counted after 100 ms and
/// still waits; while a thread waits for lists to use memory anew, it goes on
/// without the lock. A turn waited for is counted inside a rewrite only.
#[test]
fn a_long_stand_for_a_table_is_counted() {
    const TABLE: u32 = 80;
    let _alone = alone();
    let _on = On::new();
    let (told, locked) = mpsc::channel::<()>();
    let (go, free) = mpsc::channel::<()>();
    let rewrites = std::thread::spawn(move || {
        waits_for_its_turn();
        let turns = said(N::TurnInRewrite);
        let rewrite = drain();
        table_writing(TABLE);
        waits_for_its_turn();
        assert_eq!(said(N::TurnInRewrite), turns + 1);
        told.send(()).unwrap();
        free.recv().unwrap();
        let (from, stood) = (Instant::now(), said(N::Stood));
        while said(N::Stood) == stood && from.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(1));
        }
        drop(rewrite);
    });
    locked.recv().unwrap();
    TRANSLATING.set(true);
    let (stood, without) = (said(N::Stood), said(N::Unlocked));
    ANEW_WAITS.fetch_add(1, SeqCst);
    assert!(reading(TABLE).is_none());
    ANEW_WAITS.fetch_sub(1, SeqCst);
    assert_eq!((said(N::Stood), said(N::Unlocked)), (stood, without + 1));
    go.send(()).unwrap();
    assert!(reading(TABLE).is_some());
    assert_eq!((said(N::Stood), said(N::Unlocked)), (stood + 1, without + 1));
    TRANSLATING.set(false);
    rewrites.join().unwrap();
}
