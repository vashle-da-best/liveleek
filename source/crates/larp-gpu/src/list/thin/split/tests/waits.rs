//! What the reviews of the split's waits found (24 December 2026): waits given
//! up too early, a call from outside that did not wait, and memory held that
//! did not count.

use super::two::Two;
use super::*;

/// Longer than anything may stand still elsewhere ([`STILL`]).
const SLOW: Duration = Duration::from_millis(250);
static BEGUN: AtomicBool = AtomicBool::new(false);
static FIRST_DONE: AtomicBool = AtomicBool::new(false);
static EARLY: AtomicU32 = AtomicU32::new(0);

/// 1: a call that takes long. 2: something that goes by the lists' order.
fn stream(s: &[u64]) {
    for value in topologies(s) {
        if value == 1 {
            BEGUN.store(true, SeqCst);
            std::thread::sleep(SLOW);
            FIRST_DONE.store(true, SeqCst);
        } else if value == 2 {
            in_order(Why::Materials);
            EARLY.fetch_add(u32::from(!FIRST_DONE.load(SeqCst)), SeqCst);
        }
    }
}

/// Two lists, the first closed and in the midst of its long call when the
/// second is begun.
fn two_lists(second: impl FnOnce(&List)) -> [Box<List>; 2] {
    (FIRST_DONE.store(false, SeqCst), EARLY.store(0, SeqCst), BEGUN.store(false, SeqCst));
    OPENED.set(Some(|_| {}));
    begin(0);
    let (a, b) = (plain_list(), plain_list());
    reset(&a);
    topology(&a, 1);
    draw_by_table(&a);
    close(&a);
    while !BEGUN.load(SeqCst) {
        std::thread::yield_now();
    }
    reset(&b);
    second(&b);
    draw_by_table(&b);
    close(&b);
    end();
    OPENED.set(None);
    [a, b]
}

fn line_is_empty() {
    let from = Instant::now();
    while !held(&LINE).is_empty() {
        assert!(from.elapsed() < Duration::from_secs(20), "a list is left");
        std::thread::yield_now();
    }
}

/// However long one call of the list before takes, the order is kept, with one
/// helper and with two; and the log can say who stood and for what.
#[test]
fn a_slow_call_in_the_list_before_keeps_the_order() {
    let _alone = alone();
    let _on = On::new();
    for helpers in [1, 2] {
        let _two = (helpers == 2).then(Two::new);
        let early = said(N::OrderEarly);
        let told = [&BY_WHY[Why::Materials as usize], &BY_PLACE[1]];
        let was = told.map(|of| of.each_ref().map(|n| n.load(SeqCst)));
        let threads = Helpers::new(helpers, stream);
        let lists = two_lists(|b| topology(b, 2));
        line_is_empty();
        drop((lists, threads));
        assert_eq!(EARLY.load(SeqCst), 0, "went on while the list before was being translated, {helpers} helpers");
        assert_eq!(said(N::OrderEarly), early);
        for (of, was) in told.iter().zip(was) {
            let [n, ns] = [0, 1].map(|i| of[i].load(SeqCst) - was[i]);
            assert_eq!(n, u64::from(helpers == 2));
            assert!(helpers == 1 || ns > 100_000_000, "stood {ns} ns");
        }
    }
}

/// A call from outside the stream is made when the lists before have ended,
/// though everything of its own list so far is translated.
#[test]
fn a_call_from_outside_comes_after_the_lists_before() {
    let _alone = alone();
    let _on = On::new();
    for (helpers, caught_up) in [(1, false), (2, false), (2, true)] {
        let _two = (helpers == 2).then(Two::new);
        let threads = Helpers::new(helpers, stream);
        let mut early = false;
        let lists = two_lists(|b| {
            topology(b, 3);
            if caught_up {
                let recording = b.thin.recording.as_ref().unwrap();
                recording.hand_over();
                while !recording.caught_up() {
                    std::thread::yield_now();
                }
                assert!(!FIRST_DONE.load(SeqCst), "nothing is tried: the first list has ended");
            }
            assert!(!for_external(at(b)).is_null());
            early = !FIRST_DONE.load(SeqCst);
        });
        submitted(&lists.each_ref().map(|l| at(l)));
        drop((lists, threads));
        assert!(!early, "made while the list before was being translated ({helpers} helpers, caught up: {caught_up})");
    }
}

/// With two helpers a call from outside does not wait for a list before that
/// is still open at the title's: counted once for its list. Inside a rewrite
/// of a table it is passed over, as with one helper.
#[test]
fn a_call_from_outside_passes_an_open_list_by() {
    let _alone = alone();
    let _on = On::new();
    let _two = Two::new();
    SEEN.set(Some(nothing));
    STREAM.set(Some(|_| {}));
    OPENED.set(Some(|_| {}));
    begin(0);
    let (a, b) = (plain_list(), plain_list());
    for list in [&a, &b] {
        reset(list);
        topology(list, 3);
        draw_by_table(list);
    }
    let (turns, refused) = (said(N::OutOfTurn), said(N::InRewrite));
    let rewrite = drain();
    assert!(rewrite.is_some());
    assert!(for_external(at(&b)).is_null());
    drop(rewrite);
    assert_eq!((said(N::OutOfTurn), said(N::InRewrite)), (turns, refused + 1));
    for _ in 0..3 {
        topology(&b, 3);
        assert!(!for_external(at(&b)).is_null());
    }
    assert_eq!(said(N::OutOfTurn), turns + 1);
    (close(&a), close(&b));
    end();
    submitted(&[at(&a), at(&b)]);
    OPENED.set(None);
    STREAM.set(None);
    SEEN.set(None);
    assert!(held(&LINE).is_empty() && held(&NOTES).lists.is_empty());
}

/// Between a list's leaving the line and its leaving the notes the first of the
/// line is the asking list itself: not a list still open before it. (The
/// second asks as the first ends, again and again.)
#[test]
fn a_list_does_not_take_itself_for_an_open_one_before() {
    const ROUNDS: u32 = 20_000;
    static ASKED: AtomicU32 = AtomicU32::new(0);
    static NOT_FIRST: AtomicU32 = AtomicU32::new(0);
    fn stream(s: &[u64]) {
        for value in topologies(s) {
            if value == 1 {
                let from = Instant::now();
                while from.elapsed() < Duration::from_micros(30) {
                    std::hint::spin_loop();
                }
            } else if value == 2 {
                in_order(Why::Buffers);
                NOT_FIRST.fetch_add(u32::from(held(&NOTES).first() != Some(NOW.get().0)), SeqCst);
                ASKED.fetch_add(1, SeqCst);
            }
        }
    }
    let _alone = alone();
    let _on = On::new();
    let _two = Two::new();
    (ASKED.store(0, SeqCst), NOT_FIRST.store(0, SeqCst));
    let early = said(N::OrderEarly);
    let helpers = Helpers::new(2, stream);
    SEEN.set(Some(nothing));
    STREAM.set(Some(stream));
    OPENED.set(Some(|_| {}));
    for round in 0..ROUNDS {
        begin(0);
        let (first, second) = (plain_list(), plain_list());
        reset(&first);
        topology(&first, 1);
        draw_by_table(&first);
        close(&first);
        reset(&second);
        topology(&second, 2);
        draw_by_table(&second);
        // (A part of it, as a full chunk: the list stays open at the title's.)
        second.thin.recording.as_ref().unwrap().hand_over();
        let from = Instant::now();
        while ASKED.load(SeqCst) != round + 1 {
            assert!(from.elapsed() < Duration::from_secs(20), "it stands");
            std::hint::spin_loop();
        }
        draw_by_table(&second);
        close(&second);
        end();
        submitted(&[at(&first), at(&second)]);
    }
    drop(helpers);
    OPENED.set(None);
    STREAM.set(None);
    SEEN.set(None);
    assert_eq!((said(N::OrderEarly) - early, NOT_FIRST.load(SeqCst)), (0, 0), "(given up, went on before the first had ended)");
}

/// Both helpers stand for a list that nobody has taken (three open at once, and
/// the first handed over last): they give the wait up when nothing has moved
/// for a while, counted, and do not stand to the last limit.
#[test]
fn both_helpers_do_not_stand_long_for_a_list_nobody_takes() {
    let _alone = alone();
    let _on = On::new();
    let _two = Two::new();
    let (early, waits) = (said(N::OrderEarly), said(N::Ordered));
    let helpers = Helpers::new(2, |s| {
        if topologies(s).contains(&2) {
            in_order(Why::Buffers);
        }
    });
    OPENED.set(Some(|_| {}));
    begin(0);
    let lists = [plain_list(), plain_list(), plain_list()];
    lists.iter().for_each(|l| reset(l));
    // (The first is closed as far as the others can see, and not handed over:
    // its last part comes when both stand.)
    let first = lists[0].thin.recording.clone().unwrap();
    first.part.as_ref().unwrap().closed.store(true, SeqCst);
    for list in &lists[1..] {
        topology(list, 2);
        draw_by_table(list);
        close(list);
    }
    let from = Instant::now();
    while said(N::Ordered) != waits + 2 {
        assert!(from.elapsed() < Duration::from_secs(20));
        std::thread::yield_now();
    }
    topology(&lists[0], 1);
    draw_by_table(&lists[0]);
    close(&lists[0]);
    let from = Instant::now();
    line_is_empty();
    let stood = from.elapsed();
    end();
    OPENED.set(None);
    drop((lists, helpers));
    assert!(stood >= STILL && stood < Duration::from_secs(2), "stood {stood:?}");
    assert!((1..=2).contains(&(said(N::OrderEarly) - early)), "not counted");
}

/// A list before that never ends holds nobody up for good.
#[test]
fn the_last_limit_ends_a_wait() {
    let _alone = alone();
    let _two = Two::new();
    let early = said(N::OrderEarly);
    let numbers = [u64::MAX - 2, u64::MAX - 1];
    numbers.iter().for_each(|&n| drop(held(&NOTES).lists.insert(n, Slot::default())));
    NOW.set((numbers[1], false));
    let from = Instant::now();
    in_order(Why::Buffers);
    let stood = from.elapsed();
    assert!(!ahead(), "it stands again");
    NOW.set((0, false));
    assert!(stood >= ORDER_MOST && stood < ORDER_MOST * 2, "stood {stood:?}");
    assert_eq!(said(N::OrderEarly), early + 1);
}

/// The wait ends when the list before does, not at a sleep's end.
#[test]
#[ignore = "a measurement"]
fn how_late_a_wait_ends() {
    let _alone = alone();
    let _two = Two::new();
    let mut late: Vec<u128> = (0..200u64)
        .map(|i| {
            let numbers = [1_000_000 + 2 * i, 1_000_001 + 2 * i];
            numbers.iter().for_each(|&n| drop(held(&NOTES).lists.insert(n, Slot::default())));
            let waits = std::thread::spawn(move || {
                NOW.set((numbers[1], false));
                in_order(Why::Buffers);
                Instant::now()
            });
            std::thread::sleep(Duration::from_millis(3) + Duration::from_micros(i * 7));
            let at = Instant::now();
            slot_ended(numbers[0]);
            let ended = waits.join().unwrap();
            slot_ended(numbers[1]);
            ended.saturating_duration_since(at).as_micros()
        })
        .collect();
    late.sort();
    println!("a wait ended late by (us): median {}, p95 {}, most {}", late[100], late[190], late[199]);
}

/// Memory found only by the resource at it (somebody still has a reference)
/// counts with all of that resource's bytes, so that the limit holds.
#[test]
fn memory_found_by_its_resource_counts_with_its_size() {
    const EACH: usize = 1 << 20;
    let _alone = alone();
    let _asks = Asks::new();
    HOLDS.store(true, SeqCst);
    let mut list = super::super::super::held_tests::title_list();
    draw(at(&list));
    let from = title_memory(EACH * 3);
    let address = |i: usize| from + (i * EACH) as u64;
    let textures = [0, 1, 2].map(|i| crate::resource::texture_for_test(address(i)));
    let bytes = crate::resource::bytes_at(from).flatten().expect("its size is known");
    // (64 x 64 texels of 4 bytes.)
    assert!((16384..=EACH as u64).contains(&bytes), "{bytes}");
    assert_eq!(crate::resource::bytes_at(from + 4096), None);
    // (Room for two of them and a half.)
    let full = HELD_MOST - 2 * bytes - bytes / 2;
    HELD_BYTES.fetch_add(full, SeqCst);
    let (was, refused) = (HELD_BYTES.load(SeqCst), said(N::HeldFull));
    let took = [0, 1, 2].map(|i| hold_memory(address(i), || {}).is_ok());
    let counted = HELD_BYTES.load(SeqCst) - was;
    HELD_BYTES.fetch_sub(full, SeqCst);
    submitted(&[at(&list)]);
    list.thin.leave();
    textures.into_iter().for_each(|t| _ = release(t));
    give_until(|| held(&BACK).back.is_empty());
    HOLDS.store(false, SeqCst);
    assert_eq!((took, counted, said(N::HeldFull) - refused), ([true, true, false], 2 * bytes, 1));
    assert_eq!((HELD_PIECES.load(SeqCst), HELD_BYTES.load(SeqCst)), (0, 0));
}
