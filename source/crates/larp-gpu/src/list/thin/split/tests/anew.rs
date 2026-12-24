//! Memory the title uses anew while a list written down still names what was
//! there: each call that had returned is translated before the old one leaves,
//! whichever thread writes the list and wherever the title makes the new one.

use super::*;
use std::sync::atomic::AtomicU32;

/// While it lives, what this thread translates goes into [`RAN`].
struct Tells;
impl Tells {
    fn new(stream: fn(&[u64])) -> Self {
        SEEN.set(Some(nothing));
        STREAM.set(Some(stream));
        Tells
    }
}
impl Drop for Tells {
    fn drop(&mut self) {
        SEEN.set(None);
        STREAM.set(None);
    }
}

const AT: u64 = 0x7_1000_0000;
const NO_OBJECT: usize = 0x3000;

/// Keeps the release of something at [`AT`] back; `leave` is told when it goes
/// out of the tables.
fn old_one(leave: fn(This)) {
    keep_back(NO_OBJECT as This, AT, 0x1000, leave, |_| 0);
}

fn old_one_gone() {
    give_until(|| !held(&BACK).back.iter().any(|b| matches!(b.what, What::Object { object: NO_OBJECT, .. })));
}

/// The list is still written, by another thread, and too short to have been
/// handed over by itself.
#[test]
fn calls_another_thread_wrote_find_the_old_one() {
    static RAN_AT_LEAVE: AtomicU32 = AtomicU32::new(u32::MAX);
    let _alone = alone();
    held(&RAN).clear();
    let _tells = Tells::new(into_ran);
    let late = said(N::AnewLate);
    let ((told, written), (go, wait)) = (mpsc::channel::<()>(), mpsc::channel::<()>());
    let writer = std::thread::spawn(move || {
        let _tells = Tells::new(into_ran);
        let list = super::super::super::held_tests::title_list();
        for n in 0..10 {
            topology(&list, n);
        }
        draw(at(&list));
        told.send(()).unwrap();
        // (It stands for something the other thread holds, and writes nothing.)
        wait.recv().unwrap();
        topology(&list, 10);
        draw(at(&list));
        assert_eq!(submitted(&[at(&list)]).len(), 1);
    });
    written.recv().unwrap();
    old_one(|_| RAN_AT_LEAVE.store(held(&RAN).len() as u32, SeqCst));
    made_anew(AT, || 16);
    go.send(()).unwrap();
    writer.join().unwrap();
    old_one_gone();
    assert_eq!(RAN_AT_LEAVE.load(SeqCst), 10, "calls translated when the old one left, of 10 written before");
    assert_eq!(said(N::AnewLate), late);
    assert_eq!(*held(&RAN), (0..11).collect::<Vec<_>>());
}

/// The helper needs longer than 20 ms for what is written, and goes on.
#[test]
fn a_long_translation_that_goes_on_is_waited_for() {
    static CALLS: AtomicU32 = AtomicU32::new(0);
    static AT_LEAVE: AtomicU32 = AtomicU32::new(0);
    let _alone = alone();
    let _tells = Tells::new(|_| {});
    let helpers = Helpers::new(1, |stream| {
        std::thread::sleep(Duration::from_millis(15));
        CALLS.fetch_add(topologies(stream).len() as u32, SeqCst);
    });
    let late = said(N::AnewLate);
    let list = super::super::super::held_tests::title_list();
    for n in 0..1000 {
        topology(&list, n);
    }
    draw(at(&list));
    // (Not this thread: it is to wait.)
    let recording = list.thin.recording.clone().unwrap();
    while held(&READY).iter().any(|r| Arc::ptr_eq(r, &recording)) {
        std::thread::yield_now();
    }
    old_one(|_| AT_LEAVE.store(CALLS.load(SeqCst), SeqCst));
    made_anew(AT, || 16);
    assert!(AT_LEAVE.load(SeqCst) >= 768, "{} calls translated when the old one left", AT_LEAVE.load(SeqCst));
    assert_eq!(said(N::AnewLate), late);
    submitted(&[at(&list)]);
    drop(helpers);
    drop(list);
    old_one_gone();
}

/// The title makes the new one inside a rewrite of a global table that a draw
/// written before reads: here and with a helper.
#[test]
fn a_new_one_made_inside_a_rewrite_waits_too() {
    const TABLE: u32 = 81;
    static AT_LEAVE: AtomicU32 = AtomicU32::new(0);
    static CALLS: AtomicU32 = AtomicU32::new(0);
    fn reads(stream: &[u64]) {
        drop(reading(TABLE));
        CALLS.fetch_add(topologies(stream).len() as u32, SeqCst);
    }
    let _alone = alone();
    let _on = On::new();
    let _tells = Tells::new(reads);
    for with_helper in [false, true] {
        CALLS.store(0, SeqCst);
        AT_LEAVE.store(0, SeqCst);
        let helpers = with_helper.then(|| Helpers::new(1, reads));
        let list = super::super::super::held_tests::title_list();
        {
            let _rewrite = Rewriting::begin();
            table_writing(TABLE);
            for n in 0..200 {
                topology(&list, n);
            }
            draw(at(&list));
            old_one(|_| AT_LEAVE.store(CALLS.load(SeqCst), SeqCst));
            made_anew(AT, || 16);
        }
        assert_eq!(AT_LEAVE.load(SeqCst), 200, "calls translated when the old one left (helper: {with_helper})");
        submitted(&[at(&list)]);
        drop(helpers);
        drop(list);
        old_one_gone();
    }
}

/// Lists written by one thread while another uses memory anew, at any moment:
/// every call that had returned before is translated when the old one leaves,
/// none is lost, and all are in order.
#[test]
fn at_any_moment_all_calls_returned_before_are_translated() {
    static WROTE: AtomicU32 = AtomicU32::new(0);
    static BEFORE: AtomicU32 = AtomicU32::new(0);
    static MISSED: AtomicU32 = AtomicU32::new(0);
    static STOP: AtomicBool = AtomicBool::new(false);
    let _alone = alone();
    held(&RAN).clear();
    WROTE.store(0, SeqCst);
    let _tells = Tells::new(into_ran);
    let helpers = Helpers::new(1, into_ran);
    let late = said(N::AnewLate);
    let writer = std::thread::spawn(|| {
        let _tells = Tells::new(into_ran);
        OPENED.set(Some(|_| {}));
        let mut n = 0;
        while !STOP.load(SeqCst) && n < 3_000_000 {
            begin(0);
            let list = plain_list();
            reset(&list);
            for _ in 0..n % 700 + 1 {
                topology(&list, n);
                n += 1;
                WROTE.store(n, SeqCst);
            }
            draw_by_table(&list);
            close(&list);
            end();
            assert_eq!(submitted(&[at(&list)]).len(), 1);
        }
        OPENED.set(None);
    });
    let mut used = 0;
    let from = Instant::now();
    while (used < 2000 || WROTE.load(SeqCst) < 50_000) && from.elapsed() < Duration::from_secs(20) {
        old_one(|_| {
            if (held(&RAN).last().map_or(0, |n| n + 1)) < BEFORE.load(SeqCst) {
                MISSED.fetch_add(1, SeqCst);
            }
        });
        BEFORE.store(WROTE.load(SeqCst), SeqCst);
        made_anew(AT, || 16);
        used += 1;
    }
    STOP.store(true, SeqCst);
    writer.join().unwrap();
    drop(helpers);
    old_one_gone();
    let ran = std::mem::take(&mut *held(&RAN));
    println!("{used} times used anew beside {} calls: {} with calls not translated", ran.len(), MISSED.load(SeqCst));
    assert!(!ran.is_empty(), "nothing was written beside it");
    assert_eq!(MISSED.load(SeqCst), 0, "of {used}");
    assert_eq!(said(N::AnewLate), late);
    assert_eq!(ran.len() as u32, WROTE.load(SeqCst));
    assert!(ran.iter().enumerate().all(|(i, &n)| i as u32 == n), "out of order");
}

/// A list of the lighting's that the title let go of, or closed with nothing in
/// it, while another thread that waits still holds its recording: it ends in
/// the line all the same, and the next has its turn, not after the wait's end.
#[test]
fn a_list_let_go_of_holds_no_waiter_up() {
    let _alone = alone();
    let _tells = Tells::new(|_| {});
    OPENED.set(Some(|_| {}));
    for empty in [false, true] {
        let (late, turns) = (said(N::AnewLate), said(N::OutOfTurn));
        begin(0);
        let first = plain_list();
        reset(&first);
        topology(&first, 1);
        if !empty {
            draw(at(&first));
        }
        let second = plain_list();
        reset(&second);
        draw(at(&second));
        close(&second);
        let waiter = first.thin.recording.clone().unwrap();
        if empty {
            close(&first);
        }
        drop(first);
        end();
        old_one(|_| {});
        let from = Instant::now();
        made_anew(AT, || 16);
        assert!(from.elapsed() < STILL, "stood {:?} (empty: {empty})", from.elapsed());
        assert_eq!((said(N::AnewLate), said(N::OutOfTurn)), (late, turns), "empty: {empty}");
        drop(waiter);
        assert_eq!(submitted(&[at(&second)]).len(), 1);
        drop(second);
        old_one_gone();
        assert!(held(&LINE).is_empty() && held(&OPEN).open.is_empty());
    }
    OPENED.set(None);
}

/// What cannot go on is not waited for without end, and is counted with its
/// time: a helper that stands still for good, and one that stands for a table
/// whose rewrite waits for a lock of the thread that waits here.
#[test]
fn memory_used_anew_never_stands_still() {
    const TABLE: u32 = 82;
    static GO: AtomicBool = AtomicBool::new(false);
    static LOCK: Mutex<()> = Mutex::new(());
    let _alone = alone();
    let _on = On::new();
    SEEN.set(Some(nothing));
    let list_for = |helpers: &Helpers| {
        let list = super::super::super::held_tests::title_list();
        (0..100).for_each(|n| topology(&list, n));
        draw(at(&list));
        list.thin.recording.as_ref().unwrap().hand_over();
        while !held(&READY).is_empty() {
            std::thread::yield_now();
        }
        assert_eq!(helpers.1.len(), 1);
        keep_back(0x3100 as This, 0x7_2000_0000, 16, |_| {}, |_| 0);
        list
    };
    let done = |list: Box<List>| {
        submitted(&[at(&list)]);
        drop(list);
        give_until(|| held(&BACK).back.is_empty());
    };
    // Stands still.
    let helpers = Helpers::new(1, |_| {
        while !GO.load(SeqCst) {
            std::thread::sleep(Duration::from_millis(1));
        }
    });
    let list = list_for(&helpers);
    let (late, from) = (said(N::AnewLate), Instant::now());
    made_anew(0x7_2000_0000, || 16);
    assert!(from.elapsed() >= STILL && from.elapsed() < Duration::from_secs(5), "{:?}", from.elapsed());
    assert_eq!(said(N::AnewLate), late + 1);
    assert!(LATEST[N::AnewLate as usize].0.load(Relaxed) > 1_700_000_000_000);
    GO.store(true, SeqCst);
    done(list);
    drop(helpers);
    // In a ring: this thread, the draw, the rewrite, this thread's lock.
    let helpers = Helpers::new(1, |_| drop(reading(TABLE)));
    let lock = held(&LOCK);
    let (told, begun) = mpsc::channel::<()>();
    let rewrites = std::thread::spawn(move || {
        let _rewrite = Rewriting::begin();
        table_writing(TABLE);
        told.send(()).unwrap();
        drop(held(&LOCK));
    });
    begun.recv().unwrap();
    let list = list_for(&helpers);
    let (late, unlocked) = (said(N::AnewLate), said(N::Unlocked));
    made_anew(0x7_2000_0000, || 16);
    assert_eq!((said(N::AnewLate), said(N::Unlocked)), (late, unlocked + 1));
    drop(lock);
    rewrites.join().unwrap();
    done(list);
    drop(helpers);
    SEEN.set(None);
}

/// A table written between a draw's call and its translation is counted; one
/// written before the call, or another, is not.
#[test]
fn a_table_written_since_the_call_is_counted() {
    const TABLE: u32 = 83;
    let _alone = alone();
    let _on = On::new();
    SEEN.set(Some(nothing));
    let as_of = |list: &List| {
        let words = list.thin.unsaid().0;
        let (mut i, mut found) = (0, None);
        while i < words.len() {
            if words[i] & 0xffff == STAMP {
                found = Some(words[i + 1]);
            }
            i += 1 + (words[i] >> 16) as usize;
        }
        found.expect("no draw says how far the tables were written")
    };
    let list = super::super::super::held_tests::title_list();
    table_written(TABLE, false);
    draw(at(&list));
    let first = as_of(&list);
    let since = said(N::TableSince);
    read_at(TABLE, first);
    table_written(TABLE + 1, false);
    read_at(TABLE, first);
    assert_eq!(said(N::TableSince), since);
    table_written(TABLE, false);
    read_at(TABLE, first);
    assert_eq!(said(N::TableSince), since + 1);
    draw(at(&list));
    read_at(TABLE, as_of(&list));
    assert_eq!(said(N::TableSince), since + 1);
    drop(list);
    SEEN.set(None);
}

/// The calls of a list belong to the frame it was opened in, whenever and
/// wherever they are translated.
#[test]
fn a_call_belongs_to_the_frame_its_list_was_opened_in() {
    static FRAME: AtomicU64 = AtomicU64::new(0);
    let _alone = alone();
    SEEN.set(Some(nothing));
    STREAM.set(Some(|_| FRAME.store(frame_of_call(), SeqCst)));
    let opened = crate::frame::current();
    let list = super::super::super::held_tests::title_list();
    draw(at(&list));
    let opened = opened..=crate::frame::current();
    crate::frame::next_for_test();
    submitted(&[at(&list)]);
    let frame = FRAME.load(SeqCst);
    assert!(opened.contains(&frame) && frame < crate::frame::current());
    assert!(frame_of_call() > frame);
    STREAM.set(None);
    SEEN.set(None);
}
