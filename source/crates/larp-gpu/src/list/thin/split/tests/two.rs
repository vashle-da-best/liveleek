//! Two helpers at once (`LARP_SUBRENDER_HELPERS=2`): what the lists note goes
//! out in the order the title opened them, what goes by that order stands for
//! it, and nothing stands still.

use super::*;

/// The notes given out, each with its list's number.
static GIVEN: Mutex<Vec<(u64, Note)>> = Mutex::new(Vec::new());

/// (In place of the ring of `crate::rt_omm_bake`, which is another test's.)
pub(in super::super) fn given(serial: u64, note: Note) {
    held(&GIVEN).push((serial, note));
}

/// Nothing was noted yet.
fn forget() {
    held(&GIVEN).clear();
    held(&NOTES).given = [(0, 0, 0); 8];
}

/// While it lives lists are translated two at a time.
pub(super) struct Two;
impl Two {
    pub(super) fn new() -> Self {
        forget();
        TWO.store(true, SeqCst);
        Two
    }
}
impl Drop for Two {
    fn drop(&mut self) {
        TWO.store(false, SeqCst);
        let mut notes = held(&NOTES);
        notes.lists.clear();
        notes.told.clear();
        notes.seen.clear();
    }
}

/// Each topology call of the stream stands for a dispatch that writes memory.
fn notes(stream: &[u64]) {
    for value in topologies(stream) {
        assert!(note(u64::from(value), 4096, 0), "a list of the lighting's notes for itself");
    }
}

/// What one thread notes that translates the lists one after another: the
/// latest eight are not noted again (`crate::draw`'s way).
fn one_after_another(values: impl Iterator<Item = u32>) -> Vec<u64> {
    let (mut last, mut next, mut out) = ([0u64; 8], 0, Vec::new());
    for value in values.map(u64::from) {
        if !last.contains(&value) {
            last[next] = value;
            next = (next + 1) % 8;
            out.push(value);
        }
    }
    out
}

/// A run of the task: `n` lists, each written by `write` with its number.
fn run_of(n: u32, mut write: impl FnMut(&List, u32)) -> Vec<Box<List>> {
    OPENED.set(Some(|_| {}));
    begin(0);
    let lists = (0..n)
        .map(|k| {
            let list = plain_list();
            reset(&list);
            write(&list, k);
            draw_by_table(&list);
            close(&list);
            list
        })
        .collect();
    end();
    OPENED.set(None);
    lists
}

fn waits_for(what: &str, done: impl Fn() -> bool) {
    let from = Instant::now();
    while !done() {
        assert!(from.elapsed() < Duration::from_secs(20), "{what}");
        std::thread::yield_now();
    }
}

#[test]
fn the_number_of_helpers_is_one_or_two() {
    let unasked = Some(helpers_unasked());
    for (text, n) in [(None, unasked), (Some(""), unasked), (Some("1"), Some(1)), (Some(" 2 "), Some(2)), (Some("0"), None), (Some("3"), None), (Some("on"), None)] {
        assert_eq!(parse_helpers(text), n, "{text:?}");
    }
}

/// Two that are not asked for need a processor with room for them.
#[test]
fn few_processors_have_one_helper_unless_asked() {
    for (processors, n) in [(1, 1), (4, 1), (6, 1), (8, 1), (11, 1), (12, 2), (16, 2), (32, 2)] {
        assert_eq!(helpers_for(2, processors), n, "{processors}");
        assert_eq!(helpers_for(1, processors), 1, "{processors}");
    }
    assert_eq!(parse_helpers(Some("2")), Some(2));
}

/// A process that may use only some of the processors has only those.
#[test]
fn processors_the_process_may_not_use_do_not_count() {
    for (all, mask, n) in [(16, 0xffff, 16), (16, 0xff, 8), (16, 0xfff, 12), (16, 0x5555, 8), (16, 0, 16), (4, 0xff, 4)] {
        assert_eq!(processors_for_us(all, mask), n, "{all} {mask:x}");
    }
    assert_ne!(process_mask(), 0);
}

/// The second list is translated while the first is: with one helper, or lists
/// in turn, the first would stand here for good.
#[test]
fn two_lists_are_translated_at_a_time() {
    static BEGUN: AtomicU32 = AtomicU32::new(0);
    static MET: AtomicU32 = AtomicU32::new(0);
    let _alone = alone();
    let _on = On::new();
    let _two = Two::new();
    (BEGUN.store(0, SeqCst), MET.store(0, SeqCst));
    let helpers = Helpers::new(2, |s| {
        if topologies(s).is_empty() {
            return;
        }
        BEGUN.fetch_add(1, SeqCst);
        let from = Instant::now();
        while BEGUN.load(SeqCst) < 2 && from.elapsed() < Duration::from_secs(10) {
            std::thread::yield_now();
        }
        MET.fetch_add(u32::from(BEGUN.load(SeqCst) == 2), SeqCst);
    });
    let lists = run_of(2, |list, k| topology(list, k + 1));
    waits_for("they stand", || held(&LINE).is_empty());
    assert_eq!(MET.load(SeqCst), 2);
    drop(lists);
    drop(helpers);
    assert!(held(&NOTES).lists.is_empty());
}

/// Real threads: runs of lists of all lengths, two helpers and a submitting
/// thread that translates as well. The notes go out exactly as one thread gives
/// them that translates the lists one after another, and each list keeps its
/// calls in their order.
#[test]
fn notes_go_out_as_with_one_thread() {
    const RUNS: u32 = 1500;
    struct Sent(Vec<Box<List>>);
    // SAFETY: handed from the recording thread to the submitting one, as in the title.
    unsafe impl Send for Sent {}
    let _alone = alone();
    let _on = On::new();
    let _two = Two::new();
    let (late, early, by) = (said(N::NoteLate), said(N::OrderEarly), said(N::NotesPutBy));
    let helpers = Helpers::new(2, notes);
    let (to_queue, queue) = mpsc::sync_channel::<Sent>(2);
    let submits = std::thread::spawn(move || {
        SEEN.set(Some(nothing));
        STREAM.set(Some(notes));
        for Sent(lists) in queue {
            let named: Vec<This> = lists.iter().map(|l| at(l)).collect();
            assert_eq!(submitted(&named).len(), named.len());
        }
    });
    let mut asked = Vec::new();
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut rnd = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) % n
    };
    for _ in 0..RUNS {
        let lists = run_of(6, |list, _| {
            let calls = if rnd(4) == 0 { 700 } else { 6 };
            for _ in 0..calls {
                // (Few different ones: many are among the latest eight.)
                let value = 1 + rnd(14) as u32;
                topology(list, value);
                asked.push(value);
            }
        });
        to_queue.send(Sent(lists)).unwrap();
    }
    drop(to_queue);
    submits.join().unwrap();
    drop(helpers);
    assert!(held(&NOTES).lists.is_empty() && held(&LINE).is_empty());
    let given = std::mem::take(&mut *held(&GIVEN));
    println!("{} calls, {} notes given out, {} put by for a list before", asked.len(), given.len(), said(N::NotesPutBy) - by);
    assert!(given.is_sorted_by_key(|g| g.0), "notes of a list after those of a later one");
    let want = one_after_another(asked.into_iter());
    assert!(want == given.iter().map(|g| g.1.0).collect::<Vec<_>>(), "not what one thread gives");
    assert!(said(N::NotesPutBy) > by, "no list was ever ahead of another: nothing was tried");
    assert_eq!((said(N::NoteLate), said(N::OrderEarly)), (late, early));
}

/// What goes by the lists' order stands until every list before has ended, and
/// nothing is given up, with real threads.
#[test]
fn what_goes_by_the_order_stands_for_the_lists_before() {
    static ENDED: AtomicU32 = AtomicU32::new(0);
    static EARLY: AtomicU32 = AtomicU32::new(0);
    static STOOD: AtomicU32 = AtomicU32::new(0);
    fn stream(s: &[u64]) {
        for value in topologies(s) {
            // (An even call: the list's number, from which the order goes.
            // An odd one: only work.)
            if value & 1 == 0 {
                STOOD.fetch_add(u32::from(ahead()), SeqCst);
                in_order(Why::Buffers);
                if ENDED.load(SeqCst) < value / 2 {
                    EARLY.fetch_add(1, SeqCst);
                }
            }
            std::hint::spin_loop();
        }
        // (The last chunk of a list closes it.)
        let (mut i, mut closed) = (0, false);
        while i < s.len() {
            closed |= s[i] & 0xffff == CLOSE;
            i += 1 + (s[i] >> 16) as usize;
        }
        ENDED.fetch_add(u32::from(closed), SeqCst);
    }
    let _alone = alone();
    let _on = On::new();
    let _two = Two::new();
    (ENDED.store(0, SeqCst), EARLY.store(0, SeqCst), STOOD.store(0, SeqCst));
    let (late, waits) = (said(N::OrderEarly), said(N::Ordered));
    let helpers = Helpers::new(2, stream);
    SEEN.set(Some(nothing));
    STREAM.set(Some(stream));
    let mut number = 0;
    for run in 0..800u32 {
        let lists = run_of(7, |list, k| {
            let long = if (run + k) % 3 == 0 { 900 } else { 3 };
            (0..long).for_each(|_| topology(list, 1));
            topology(list, number * 2);
            number += 1;
        });
        let named: Vec<This> = lists.iter().map(|l| at(l)).collect();
        assert_eq!(submitted(&named).len(), 7);
    }
    drop(helpers);
    SEEN.set(None);
    STREAM.set(None);
    println!("{} of {number} lists stood for one before", STOOD.load(SeqCst));
    assert_eq!(EARLY.load(SeqCst), 0, "went on before a list opened earlier had ended");
    assert!(STOOD.load(SeqCst) > 0 && said(N::Ordered) > waits);
    assert_eq!(said(N::OrderEarly), late);
}

/// A list before that is still open at the title's holds nobody up: counted, and
/// asked once in a list. One let go of, that a thread still names, ends in the
/// order all the same.
#[test]
fn an_open_or_abandoned_list_before_holds_nobody_up() {
    let _alone = alone();
    let _on = On::new();
    let _two = Two::new();
    SEEN.set(Some(nothing));
    STREAM.set(Some(|s| {
        for value in topologies(s) {
            in_order(Why::Buffers);
            assert!(note(u64::from(value), 4096, 0));
        }
    }));
    OPENED.set(Some(|_| {}));
    for abandoned in [false, true] {
        forget();
        let early = said(N::OrderEarly);
        begin(0);
        let first = plain_list();
        reset(&first);
        topology(&first, 1);
        draw_by_table(&first);
        let second = plain_list();
        reset(&second);
        topology(&second, 2);
        topology(&second, 3);
        draw_by_table(&second);
        close(&second);
        end();
        let waiter = first.thin.recording.clone();
        let first = (!abandoned).then_some(first);
        let from = Instant::now();
        assert_eq!(submitted(&[at(&second)]).len(), 1);
        assert!(from.elapsed() < STILL, "stood {:?} (abandoned: {abandoned})", from.elapsed());
        assert_eq!(said(N::OrderEarly) - early, u64::from(!abandoned));
        let values = || held(&GIVEN).iter().map(|g| g.1.0).collect::<Vec<_>>();
        if let Some(first) = first {
            assert_eq!(values(), [], "what the second noted went out before the first ended");
            close(&first);
            submitted(&[at(&first)]);
            assert_eq!(values(), [1, 2, 3]);
        } else {
            assert_eq!(values(), [2, 3]);
        }
        drop(waiter);
        assert!(held(&NOTES).lists.is_empty() && held(&LINE).is_empty());
    }
    OPENED.set(None);
    STREAM.set(None);
    SEEN.set(None);
}

/// Of two lists the later ends first: what was let go of while both were under
/// way is freed after the first.
#[test]
fn a_release_waits_for_the_first_though_the_second_has_ended() {
    static FREED: AtomicU32 = AtomicU32::new(0);
    let _alone = alone();
    let _on = On::new();
    let _two = Two::new();
    SEEN.set(Some(nothing));
    let lists = run_of(2, |list, k| topology(list, k));
    keep_back(0x9000 as This, 0x7_3000_0000, 16, |_| {}, |_| FREED.fetch_add(1, SeqCst));
    assert_eq!(submitted(&[at(&lists[1])]).len(), 1);
    assert!(lists[1].thin.recording.as_ref().unwrap().done());
    give_all_back();
    assert_eq!(FREED.load(SeqCst), 0, "freed while the first list may still read it");
    assert_eq!(submitted(&[at(&lists[0])]).len(), 1);
    give_until(|| FREED.load(SeqCst) == 1);
    SEEN.set(None);
}

/// By chance, with two helpers: lists begun again, let go of, left open while
/// another is written, sent alone or late, and what goes by the order asked for
/// anywhere. No call is lost, no list's calls are out of their order, the notes
/// go by the lists, and nothing is left.
#[test]
fn random_lists_with_two_helpers_lose_no_call_and_never_stand_still() {
    const ROUNDS: u32 = 12_000;
    struct Sent(Vec<Box<List>>);
    // SAFETY: as above.
    unsafe impl Send for Sent {}
    static CALLS: Mutex<Vec<(u64, u32)>> = Mutex::new(Vec::new());
    fn stream(s: &[u64]) {
        for value in topologies(s) {
            if value % 97 == 0 {
                in_order(Why::Buffers);
            }
            note(u64::from(value), 4096, 0);
            held(&CALLS).push((NOW.get().0, value));
        }
    }
    let _alone = alone();
    let _on = On::new();
    let _two = Two::new();
    held(&CALLS).clear();
    let (late, differ) = (said(N::NoteLate), said(N::Differ));
    let helpers = Helpers::new(2, stream);
    let dog = order::watchdog("random lists, two helpers");
    let (to_queue, queue) = mpsc::sync_channel::<Sent>(3);
    let submits = std::thread::spawn(move || {
        SEEN.set(Some(nothing));
        STREAM.set(Some(stream));
        for Sent(lists) in queue {
            let named: Vec<This> = lists.iter().map(|l| at(l)).collect();
            assert_eq!(submitted(&named).len(), named.len());
            order::step();
        }
    });
    SEEN.set(Some(nothing));
    STREAM.set(Some(stream));
    OPENED.set(Some(|_| {}));
    let mut seed = 0x1234_5678_9ABC_DEF1u64;
    let mut rnd = move |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) % n
    };
    let mut value = 0u32;
    let mut want: std::collections::HashMap<u64, Vec<u32>> = Default::default();
    for _ in 0..ROUNDS {
        begin(0);
        let mut lists: Vec<Box<List>> = Vec::new();
        let mix = rnd(12) == 0;
        for _ in 0..1 + rnd(5) {
            let list = plain_list();
            reset(&list);
            if rnd(9) == 0 {
                // Written in part and begun again.
                (0..rnd(900)).for_each(|_| topology(&list, 1));
                draw_by_table(&list);
                reset(&list);
            }
            let serial = list.thin.recording.as_ref().unwrap().serial;
            let most = if rnd(5) == 0 { 900 } else { 12 };
            for _ in 0..1 + rnd(most) {
                value += 1;
                topology(&list, value);
                want.entry(serial).or_default().push(value);
            }
            draw_by_table(&list);
            if !mix {
                close(&list);
            }
            lists.push(list);
        }
        lists.iter().for_each(|l| close(l));
        end();
        if rnd(15) == 0 {
            // Let go of, never sent.
            let list = lists.pop().unwrap();
            want.remove(&list.thin.recording.as_ref().unwrap().serial);
        }
        if rnd(10) == 0 {
            made_anew(0x7_4000_0000, || 16);
            keep_back(0x9100 as This, 0x7_4000_0000, 16, |_| {}, |_| 0);
        }
        to_queue.send(Sent(lists)).unwrap();
        order::step();
    }
    drop(to_queue);
    submits.join().unwrap();
    waits_for("lists are left", || UNDER_WAY.load(SeqCst) == 0 && held(&LINE).is_empty());
    dog.store(true, Release);
    drop(helpers);
    give_until(|| held(&BACK).back.is_empty());
    SEEN.set(None);
    STREAM.set(None);
    OPENED.set(None);
    let mut got: std::collections::HashMap<u64, Vec<u32>> = Default::default();
    for (serial, value) in std::mem::take(&mut *held(&CALLS)) {
        got.entry(serial).or_default().push(value);
    }
    let wrong = want.iter().filter(|(serial, calls)| got.get(serial) != Some(calls)).count();
    assert_eq!(wrong, 0, "lists of {} with other calls, or in another order", want.len());
    assert!(held(&GIVEN).is_sorted_by_key(|g| g.0), "notes out of the lists' order");
    assert!(held(&NOTES).lists.is_empty());
    assert_eq!((said(N::NoteLate), said(N::Differ)), (late, differ));
}
