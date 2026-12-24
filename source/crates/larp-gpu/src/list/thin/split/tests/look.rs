//! When a submission goes on, and when memory goes back, what the
//! lists put by for one another is done.

use super::two::Two;
use super::*;

static DONE: AtomicBool = AtomicBool::new(false);
static AHEAD: AtomicBool = AtomicBool::new(false);
static FREED_EARLY: AtomicU32 = AtomicU32::new(0);
static FREED: AtomicU32 = AtomicU32::new(0);

fn wait_for(what: &AtomicBool) {
    let from = Instant::now();
    while !what.load(SeqCst) {
        assert!(from.elapsed() < Duration::from_secs(20));
        std::thread::yield_now();
    }
}

fn stream(s: &[u64]) {
    for value in topologies(s) {
        match value {
            1 => wait_for(&AHEAD),
            2 => {
                later(std::ptr::null(), |_| {
                    std::thread::sleep(Duration::from_millis(100));
                    DONE.store(true, SeqCst);
                });
                AHEAD.store(true, SeqCst);
            }
            _ => {}
        }
    }
}

#[test]
fn look_a_submission_and_memory_wait_for_what_was_put_by() {
    let _alone = alone();
    let _on = On::new();
    let _two = Two::new();
    let (mut went_on, mut rounds) = (0, 0);
    for _ in 0..10 {
        for flag in [&DONE, &AHEAD] {
            flag.store(false, SeqCst);
        }
        let helpers = Helpers::new(2, stream);
        OPENED.set(Some(|_| {}));
        begin(0);
        let lists = [plain_list(), plain_list()];
        for (list, value) in lists.iter().zip(1..) {
            reset(list);
            topology(list, value);
            draw_by_table(list);
            if value == 2 {
                // The title lets go of something both lists may read.
                keep_back(0x9100 as This, 0x7_3100_0000, 16, |_| {}, |_| {
                    FREED_EARLY.fetch_add(u32::from(!DONE.load(SeqCst)), SeqCst);
                    FREED.fetch_add(1, SeqCst)
                });
            }
            close(list);
        }
        end();
        OPENED.set(None);
        wait_for(&AHEAD);
        submitted(&lists.each_ref().map(|l| at(l)));
        went_on += u32::from(!DONE.load(SeqCst));
        rounds += 1;
        give_until(|| FREED.load(SeqCst) == rounds);
        wait_for(&DONE);
        drop((lists, helpers));
    }
    let early = FREED_EARLY.load(SeqCst);
    println!("of {rounds}: the submission went on before the work was done {went_on}, memory freed before {early}");
    assert_eq!((went_on, early), (0, 0));
}

/// A pipeline that begins to look again: each of its draws looks once in a list
/// that is ahead, not at every call.
#[test]
fn look_a_draw_looks_once_in_a_list_ahead_though_its_pipeline_begins_again() {
    let _alone = alone();
    let _two = Two::new();
    {
        let mut notes = held(&NOTES);
        notes.lists.insert(1, Slot::default());
        notes.lists.insert(2, Slot::default());
        notes.seen()[crate::draw::sources::place(0x701)] = (0x701, 1000);
    }
    let was = NOW.replace((2, false));
    let looks = (0..50).filter(|_| !source_seen(0x701, 1001, true)).count();
    NOW.set(was);
    held(&NOTES).lists.clear();
    assert_eq!(looks, 1);
}

/// However a list ends that another one put work by for (a new run of the task
/// strikes it out; let go of and passed by a call from outside, or by its last
/// reference), it counts as under way until that work is done: till then no
/// memory goes back.
#[test]
fn look_a_list_struck_out_or_let_go_of_is_under_way_until_work_put_by_is_done() {
    static FIRST: AtomicU64 = AtomicU64::new(0);
    /// 0: not made; 1: made, the first list over; 2: made with it under way.
    static MADE: AtomicU32 = AtomicU32::new(0);
    let _alone = alone();
    let _on = On::new();
    let _two = Two::new();
    SEEN.set(Some(nothing));
    STREAM.set(Some(|s| {
        for value in topologies(s) {
            if value == 2 {
                later(std::ptr::null(), |_| {
                    let under_way = held(&OPEN).open.contains_key(&FIRST.load(SeqCst));
                    MADE.store(1 + u32::from(under_way), SeqCst);
                });
            }
        }
    }));
    OPENED.set(Some(|_| {}));
    let mut found = Vec::new();
    for way in ["struck out", "passed by", "let go of"] {
        MADE.store(0, SeqCst);
        begin(0);
        let lists = [plain_list(), plain_list(), plain_list()];
        for (list, value) in lists.iter().zip(1..) {
            reset(list);
            topology(list, value);
            draw_by_table(list);
            if value == 2 {
                close(list);
            }
        }
        let [first, second, third] = lists;
        FIRST.store(first.thin.recording.as_ref().unwrap().serial, SeqCst);
        assert_eq!(submitted(&[at(&second)]).len(), 1);
        assert_eq!(MADE.load(SeqCst), 0, "{way}: made with the first list open");
        match way {
            "struck out" => {
                close(&third);
                end();
                begin(0);
                found.push(MADE.load(SeqCst));
                close(&first);
                assert_eq!(submitted(&[at(&first)]).len(), 1);
            }
            "passed by" => {
                let waiter = first.thin.recording.clone();
                drop(first);
                assert!(!for_external(at(&third)).is_null());
                found.push(MADE.load(SeqCst));
                drop(waiter);
                close(&third);
            }
            _ => {
                drop(first);
                found.push(MADE.load(SeqCst));
                close(&third);
            }
        }
        end();
        assert_eq!(submitted(&[at(&third)]).len(), 1);
        assert!(held(&NOTES).lists.is_empty() && held(&LINE).is_empty(), "{way}");
    }
    OPENED.set(None);
    STREAM.set(None);
    SEEN.set(None);
    assert_eq!(found, [2, 2, 2]);
}

/// A look at ray materials made after something of a later list is counted, one
/// made at once and one put by.
#[test]
fn look_a_look_out_of_the_lists_order_is_counted() {
    let _alone = alone();
    let _two = Two::new();
    let last = std::mem::replace(&mut held(&NOTES).last, 0);
    let was = NOW.get();
    let mut counted = Vec::new();
    for after in [6, 7] {
        for put_by in [false, true] {
            let before = said(N::NoteLate);
            {
                let mut notes = held(&NOTES);
                notes.last = after;
                if put_by {
                    notes.lists.insert(5, Slot::default());
                }
                notes.lists.insert(6, Slot::default());
            }
            NOW.set((6, false));
            assert_eq!(puts_by(), put_by);
            let done = Arc::new(AtomicBool::new(false));
            let it = done.clone();
            later(std::ptr::null(), move |_| it.store(true, SeqCst));
            assert_eq!(done.load(SeqCst), !put_by);
            if put_by {
                // (Its own giving out is in order, whatever `last` was.)
                slot_ended(5);
            }
            assert!(done.load(SeqCst) && !puts_by());
            counted.push(said(N::NoteLate) - before);
            held(&NOTES).lists.clear();
        }
    }
    NOW.set(was);
    held(&NOTES).last = last;
    assert_eq!(counted, [0, 0, 1, 1]);
}
