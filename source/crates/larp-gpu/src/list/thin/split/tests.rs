//! What would show as a wrong picture or a standstill: whose calls a list
//! has, the order lists are translated in, what a rewrite of a table lets a
//! draw see, what is let go of when, with real threads.

use super::super::held_tests::{SEEN, STREAM, alone, at, draw, probe};
use super::*;
use std::sync::atomic::AtomicU32;
use std::sync::mpsc;
use std::time::Duration;

fn nothing(_: u64) {}

/// A list of the title's with no host list, recorded at once until a reset
/// says otherwise.
fn plain_list() -> Box<List> {
    boxed(0, std::ptr::null(), Made::Back)
}

fn reset(list: &List) {
    let slot = 10;
    // SAFETY: a list's own table and the reset's arguments, as the title calls it.
    let allocator: This = std::ptr::NonNull::<u64>::dangling().as_ptr().cast_const().cast();
    unsafe {
        let method: extern "system" fn(This, This, This) -> HRESULT = std::mem::transmute(list.object.table().add(slot).read());
        assert_eq!(method(at(list), allocator, std::ptr::null()), S_OK);
    }
}

fn close(list: &List) {
    // SAFETY: as above.
    unsafe {
        let close: extern "system" fn(This) -> HRESULT = std::mem::transmute(list.object.table().add(9).read());
        close(at(list));
    }
}

/// The last release of an object, as the title makes it.
fn release(object: This) -> u32 {
    // SAFETY: a live object's release.
    unsafe {
        let method: extern "system" fn(This) -> u32 = std::mem::transmute((*object).table().add(2).read());
        method(object)
    }
}

/// `len` bytes at `at` that nothing of the title's is at.
fn title_memory(len: usize) -> u64 {
    let memory = Box::leak(vec![0u8; len + (1 << 16)].into_boxed_slice());
    (memory.as_ptr() as u64).next_multiple_of(1 << 16)
}

fn said(n: N) -> u64 {
    SAID[n as usize].load(Relaxed)
}

/// Gives back what is kept until `gone` (a list another test began may be in
/// the way for a while).
fn give_until(gone: impl Fn() -> bool) {
    let from = Instant::now();
    while !gone() {
        assert!(from.elapsed() < Duration::from_secs(20), "never let go of");
        give_all_back();
        std::thread::yield_now();
    }
}

/// While it lives this thread's test meets lists that are unfinished.
struct Asks;
impl Asks {
    fn new() -> Self {
        ASKS.set(true);
        SEEN.set(Some(nothing));
        Asks
    }
}
impl Drop for Asks {
    fn drop(&mut self) {
        ASKS.set(false);
        SEEN.set(None);
    }
}

fn topology(list: &List, value: u32) {
    // SAFETY: as above.
    unsafe {
        let method: extern "system" fn(This, u32) = std::mem::transmute(list.object.table().add(20).read());
        method(at(list), value);
    }
}

/// The values of the topology calls in a stream.
fn topologies(stream: &[u64]) -> Vec<u32> {
    let (mut i, mut found) = (0, Vec::new());
    while i < stream.len() {
        if stream[i] & 0xffff == Plain::TOPOLOGY as u64 {
            found.push(stream[i + 1] as u32);
        }
        i += 1 + (stream[i] >> 16) as usize;
    }
    found
}

/// While it lives, threads made by it take what is handed over, as the
/// helpers do, and tell of the calls only.
struct Helpers(Arc<AtomicBool>, Vec<std::thread::JoinHandle<()>>);

impl Helpers {
    fn new(n: usize, stream: fn(&[u64])) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let threads = (0..n)
            .map(|i| {
                let stop = stop.clone();
                std::thread::spawn(move || {
                    SEEN.set(Some(nothing));
                    STREAM.set(Some(stream));
                    TRANSLATOR.set(true);
                    SHARD.set(i);
                    while !stop.load(Acquire) {
                        let next = next_of(&mut held(&READY));
                        match next {
                            Some(recording) => recording.run_guarded(),
                            None => std::thread::yield_now(),
                        }
                    }
                })
            })
            .collect();
        Helpers(stop, threads)
    }
}

impl Drop for Helpers {
    fn drop(&mut self) {
        self.0.store(true, Release);
        for thread in self.1.drain(..) {
            let ended = thread.join();
            if !std::thread::panicking() {
                ended.unwrap();
            }
        }
        // (Lists let go of that no helper took any more: the next test's
        // line is empty.)
        let seen = SEEN.replace(Some(nothing));
        while let Some(recording) = { held(&READY).pop_front() } {
            recording.run_guarded();
        }
        SEEN.set(seen);
    }
}

/// While it lives the split counts as on (the locks' number is asked before,
/// so that other tests find the one they know).
struct On;
impl On {
    fn new() -> Self {
        lanes();
        ON.store(true, Release);
        On
    }
}
impl Drop for On {
    fn drop(&mut self) {
        ON.store(false, Release);
        WRITES.set(false);
    }
}

#[test]
fn the_switch_is_on_unless_told_otherwise_and_takes_its_words() {
    for (text, asked) in [
        (None, Some(Asked::On)),
        (Some(""), Some(Asked::On)),
        (Some("0"), Some(Asked::Off)),
        (Some("off"), Some(Asked::Off)),
        (Some(" 1 "), Some(Asked::On)),
        (Some("Check"), Some(Asked::Check)),
        (Some("2"), None),
        (Some("yes"), None),
    ] {
        assert_eq!(parse(text), asked, "{text:?}");
    }
    for (text, on) in [(None, Some(true)), (Some(" "), Some(true)), (Some("1"), Some(true)), (Some(" 0 "), Some(false)), (Some("x"), None)] {
        assert_eq!(parse_hold(text), on, "{text:?}");
    }
    assert!(against(true, false, true).is_some());
    assert!(against(false, true, true).is_some());
    assert!(against(false, false, false).is_some());
    assert_eq!(against(false, false, true), None);
}

/// 1: one list object recorded at once, written down, and written down and
/// reset without being submitted, in turn. Each time the way is the one the
/// task's mark says and only this recording's calls are translated.
#[test]
fn one_list_goes_between_both_ways_and_keeps_nothing_of_the_one_before() {
    thread_local!(static RAN: std::cell::RefCell<Vec<u32>> = const { std::cell::RefCell::new(Vec::new()) });
    let _alone = alone();
    SEEN.set(Some(nothing));
    STREAM.set(Some(|s| RAN.with_borrow_mut(|ran| ran.extend(topologies(s)))));
    OPENED.set(Some(|_| {}));
    let list = plain_list();
    let plain = list.object.table();
    let mut wrong = Vec::new();
    for turn in 0..4000u32 {
        let way = turn % 4;
        WRITES.set(way != 0);
        reset(&list);
        RAN.with_borrow_mut(Vec::clear);
        let written = is_front(at(&list));
        if written != (way != 0) || (list.object.table() == plain) != (way == 0) {
            wrong.push(turn);
        }
        if way == 0 {
            // (No host list: the calls end in `with_state`.) Nothing of the
            // written recording is left on it.
            topology(&list, turn);
            draw_by_table(&list);
            if list.thin.recording.is_some() || !list.thin.unsaid().0.is_empty() || submitted(&[at(&list)]) != [at(&list)] {
                wrong.push(turn);
            }
            continue;
        }
        let calls = if turn % 3 == 0 { 1000 } else { 3 };
        for _ in 0..calls {
            topology(&list, turn);
        }
        draw_by_table(&list);
        if way == 2 {
            // Reset next without a submission.
            continue;
        }
        assert_eq!(submitted(&[at(&list)]).len(), 1);
        let ran = RAN.with_borrow(Vec::clone);
        if ran != vec![turn; calls] {
            wrong.push(turn);
        }
    }
    drop(list);
    WRITES.set(false);
    OPENED.set(None);
    STREAM.set(None);
    SEEN.set(None);
    assert!(wrong.is_empty(), "{wrong:?}");
    assert!(held(&LINE).is_empty(), "a recording is left in the line");
}

fn draw_by_table(list: &List) {
    // SAFETY: as in [`reset`].
    unsafe {
        let method: extern "system" fn(This, u32, u32, u32, u32) = std::mem::transmute(list.object.table().add(12).read());
        method(at(list), 3, 1, 0, 0);
    }
}

/// 2: the same calls, each of the table's that can be made without a device,
/// at once and written down, on a mock host list: what the host list is asked
/// and what the draw state holds after is the same, though the title writes
/// over every array it passed right after the call.
#[test]
fn a_script_of_calls_asks_the_same_of_the_host_list_in_both_ways() {
    use crate::host::pix_test_support::mock_host_list;
    let _alone = alone();
    // (Their addresses are part of what is compared: the same in both.)
    let (pipelines, heap) = ([probe(), probe()], probe());
    let title_memory = Box::leak(vec![7u8; 8192].into_boxed_slice()).as_ptr() as u64;
    let run = |written: bool| {
        let (host, log) = mock_host_list();
        let mut back = plain_list();
        back.host = Some(host);
        let mut front = plain_list();
        front.thin.begin(0, std::ptr::null());
        for newer in [false, true] {
            let table = if written { table(newer) } else { super::super::super::list_table(newer) };
            let this = if written { at(&front) } else { at(&back) };
            script(this, &table, newer, &pipelines.map(|p| p.this()), heap.this(), title_memory);
        }
        if written {
            front.thin.close();
            let recording = front.thin.recording.clone().unwrap();
            assert!(recording.claim());
            let mut chunks = std::mem::take(&mut held(&recording.inner).chunks);
            assert!(chunks.len() > 1, "the script is longer than a chunk");
            for (n, chunk) in chunks.iter_mut().enumerate() {
                // (Not the reset: the mock is open.)
                let from = if n == 0 { 2 } else { 0 };
                translate(at(&back), &chunk.words[from..], &chunk.sources.0, &AtomicBool::new(false), None);
                chunk.made = true;
            }
        } else {
            super::super::super::close(at(&back));
        }
        log.assert_no_failures();
        let ops: Vec<String> = log.ops.lock().unwrap().iter().map(|op| format!("{op:?}")).collect();
        let state = back.state.lock().unwrap().told();
        let steps = back.host.as_ref().unwrap().steps_told();
        (ops, state, steps)
    };
    let (once, later) = (run(false), run(true));
    assert!(once.0.len() > 20, "{:?}", once.0);
    for (n, (a, b)) in once.0.iter().zip(&later.0).enumerate() {
        assert_eq!(a, b, "host call {n}");
    }
    assert_eq!(once.0.len(), later.0.len());
    assert_eq!(once.1, later.1);
    assert!(once.2.len() >= 4, "{:?}", once.2);
    assert_eq!(once.2, later.2);
}

/// Bytes the title writes over its own array with.
fn spoil<T: Copy>(items: &mut [T]) {
    // SAFETY: plain data of this test's.
    unsafe { std::ptr::write_bytes(items.as_mut_ptr(), 0xA5, items.len()) };
}

macro_rules! by {
    ($table:expr, $slot:expr, ($($t:ty),*) $(-> $r:ty)?, $($a:expr),*) => {{
        // SAFETY: the method's own arguments.
        let f: extern "system" fn($($t),*) $(-> $r)? = unsafe { std::mem::transmute($table[$slot]) };
        f($($a),*)
    }};
}

fn script(l: This, table: &[*const (); 160], newer: bool, pipelines: &[This; 2], heap: This, memory: u64) {
    let slot = |slot: usize| if newer { newer_slot(slot) } else { slot };
    for round in 0..12u32 {
        let r = f32::from(round as u16);
        by!(table, slot(25), (This, This), l, pipelines[round as usize % 2]);
        by!(table, slot(20), (This, u32), l, 1 + round % 5);
        let mut views = [D3D12_VIEWPORT { TopLeftX: r, Width: 10.0 + r, Height: 20.0, MaxDepth: 1.0, ..Default::default() }; 2];
        by!(table, slot(21), (This, u32, *const D3D12_VIEWPORT), l, 1 + round % 2, views.as_ptr());
        spoil(&mut views);
        let mut rects = [RECT { left: round as i32, top: 1, right: 100, bottom: 200 }; 3];
        by!(table, slot(22), (This, u32, *const RECT), l, 1 + round % 3, rects.as_ptr());
        spoil(&mut rects);
        let mut factor = [[0.5, r, 0.25, 1.0f32]];
        by!(table, slot(23), (This, *const [f32; 4]), l, factor.as_ptr());
        spoil(&mut factor);
        by!(table, slot(24), (This, u32), l, round);
        let mut heaps = [heap];
        by!(table, slot(32), (This, u32, *const This), l, 1, heaps.as_ptr());
        spoil(&mut heaps);
        // A table filled just before by this thread (its layout is noted),
        // and one that is not.
        static LAYOUT: [u64; 8] = [0; 8];
        crate::tablefill::filled(memory + 64 * u64::from(round), LAYOUT.as_ptr() as u64);
        by!(table, slot(35), (This, u32, u64), l, round % 4, memory + 64 * u64::from(round));
        by!(table, slot(36), (This, u32, u64), l, 4 + round % 4, memory + 4096);
        by!(table, slot(37), (This, u32, u32, u32), l, 8, round, round % 3);
        by!(table, slot(38), (This, u32, u32, u32), l, 8, !round, round % 3);
        for compute in [39, 40] {
            let mut values = [round, 2, 3, 4, 5];
            by!(table, slot(compute), (This, u32, u32, *const u32, u32), l, 9, 5, values.as_ptr(), round % 2);
            spoil(&mut values);
        }
        for (k, view) in (41..47).enumerate() {
            by!(table, slot(view), (This, u32, u64), l, 10 + k as u32 / 2, memory + 256 * u64::from(round));
        }
        let mut index = [[memory + u64::from(round), 0x39_0000_0100u64]];
        by!(table, slot(47), (This, *const [u64; 2]), l, index.as_ptr());
        spoil(&mut index);
        let mut vertex = [[memory, 0x10_0000_0200u64], [memory + 512, 0x20_0000_0300]];
        by!(table, slot(48), (This, u32, u32, *const [u64; 2]), l, round % 3, 2, vertex.as_ptr());
        spoil(&mut vertex);
        // Targets that name no resource (null views), each view's slot
        // written over after.
        let mut slots = [[0u64; 16]; 3];
        for s in &mut slots {
            s[0] = u64::from(u32::from_le_bytes(*b"vRTV"));
        }
        let handles = [slots[0].as_ptr() as u64, slots[1].as_ptr() as u64];
        by!(table, slot(50), (This, u32, *const u64, i32, *const u64), l, 1 + round % 2, handles.as_ptr(), (round % 2) as i32, std::ptr::null());
        spoil(&mut slots);
        // Copies in title memory, made at the submission.
        by!(table, slot(60), (This, u64, u64, u64, u32), l, memory + 1024, memory + 2048 + u64::from(round), 64, 0);
    }
}

/// What the streams were, in the order translated: the list and the call.
static RAN: Mutex<Vec<u32>> = Mutex::new(Vec::new());

fn into_ran(stream: &[u64]) {
    let found = topologies(stream);
    held(&RAN).extend(found);
}

/// 3: lists of several submissions at once: the title's thread writes some
/// down while the submitting thread and two helpers (more than the split
/// starts) translate others. The lists are translated one after another in the
/// order opened, each ended before the next, and handed on in the
/// submission's order; also with one reset unsubmitted among them.
#[test]
fn lists_are_translated_in_the_order_opened_each_ended_before_the_next() {
    const ROUNDS: u32 = 10_000;
    struct Sent(Vec<Box<List>>);
    // SAFETY: the title's lists go from the thread that recorded them to the
    // one that submits them, as in the title.
    unsafe impl Send for Sent {}
    let _alone = alone();
    let _on = On::new();
    held(&RAN).clear();
    let before = SAID[N::OutOfTurn as usize].load(Relaxed);
    let helpers = Helpers::new(2, into_ran);
    let (to_queue, queue) = mpsc::sync_channel::<(u32, Sent)>(4);
    let (to_title, back) = mpsc::channel::<Sent>();
    for _ in 0..3 {
        to_title.send(Sent((0..4).map(|_| plain_list()).collect())).unwrap();
    }
    let title = std::thread::spawn(move || {
        OPENED.set(Some(|_| {}));
        let mut left_out = Vec::new();
        for round in 0..ROUNDS {
            let Sent(lists) = back.recv().unwrap();
            begin(0);
            for (k, list) in lists.iter().enumerate() {
                reset(list);
                let name = round * 16 + k as u32;
                if round % 5 == 0 && k == 2 {
                    // Written and handed over in part, then begun again.
                    for _ in 0..300 {
                        topology(list, u32::MAX);
                    }
                    draw_by_table(list);
                    reset(list);
                }
                let calls = if (round + k as u32) % 7 == 0 { 500 } else { 5 };
                for _ in 0..calls {
                    topology(list, name);
                }
                draw_by_table(list);
                if k == 3 && round % 11 == 0 {
                    // Closed and never submitted: left for the next reset.
                    left_out.push(name);
                }
                // (Every one: D3D12 runs no open list, and one left open is
                // struck from the line at the next run.)
                close(list);
            }
            end();
            to_queue.send((round, Sent(lists))).unwrap();
        }
        left_out
    });
    SEEN.set(Some(nothing));
    STREAM.set(Some(into_ran));
    for (round, Sent(lists)) in queue {
        let n = if round % 11 == 0 { 3 } else { 4 };
        let named: Vec<This> = lists[..n].iter().map(|l| at(l)).collect();
        let recordings: Vec<_> = lists[..n].iter().map(|l| l.thin.recording.clone().unwrap()).collect();
        let given = submitted(&named);
        // The lists of ours, each finished, in the title's order.
        assert!(recordings.iter().all(|r| r.done()), "round {round}");
        assert_eq!(given, recordings.iter().map(|r| r.back()).collect::<Vec<_>>(), "round {round}");
        drop(recordings);
        let _ = to_title.send(Sent(lists));
    }
    let left_out = title.join().unwrap();
    drop(helpers);
    SEEN.set(None);
    STREAM.set(None);
    let mut names = std::mem::take(&mut *held(&RAN));
    names.retain(|&n| n != u32::MAX);
    let calls = names.len();
    names.dedup();
    assert!(names.is_sorted(), "a list was translated before one opened earlier, or in two parts");
    // (Of a list never submitted there may be a part.)
    let whole = names.iter().filter(|n| !left_out.contains(n)).count();
    assert_eq!(whole, (ROUNDS as usize) * 4 - left_out.len());
    println!("{calls} calls of {} lists in order; {} out of turn", names.len(), SAID[N::OutOfTurn as usize].load(Relaxed) - before);
    assert_eq!(SAID[N::OutOfTurn as usize].load(Relaxed), before);
    assert_eq!(SAID[N::Differ as usize].load(Relaxed), 0);
}

/// A list that a submission needs while one before it is open does not wait
/// for that one.
#[test]
fn a_list_before_it_still_open_holds_no_submission_up() {
    let _alone = alone();
    SEEN.set(Some(nothing));
    OPENED.set(Some(|_| {}));
    begin(0);
    let (first, second, third) = (plain_list(), plain_list(), plain_list());
    for list in [&first, &second, &third] {
        reset(list);
        draw(at(list));
    }
    let before = SAID[N::OutOfTurn as usize].load(Relaxed);
    let (done, told) = mpsc::channel();
    struct Two(This, This);
    unsafe impl Send for Two {}
    let two = Two(at(&second), at(&third));
    let submits = std::thread::spawn(move || {
        let two = two;
        SEEN.set(Some(nothing));
        done.send(submitted(&[two.0, two.1]).len()).unwrap();
    });
    assert_eq!(told.recv_timeout(Duration::from_secs(20)), Ok(2), "it stands");
    submits.join().unwrap();
    assert!(SAID[N::OutOfTurn as usize].load(Relaxed) > before);
    assert_eq!(submitted(&[at(&first)]).len(), 1);
    end();
    assert!(held(&LINE).is_empty());
    SEEN.set(None);
    OPENED.set(None);
}

/// 4: a persistent table that is written anew over and over (a null entry in
/// it for a moment), while helpers and a stealing submission translate draws
/// that read it, and a thread makes draws at once: no translated draw meets the
/// null entry, and nothing stands still, though the rewriting thread hands
/// lists over from inside the rewrite.
#[test]
fn a_rewrite_of_a_table_shows_no_translated_draw_its_null_entry() {
    for helpers in [1, 2] {
        rewrites_beside(helpers);
    }
}

fn rewrites_beside(helpers: usize) {
    static ENTRY: AtomicU64 = AtomicU64::new(1);
    static NULLS: AtomicU64 = AtomicU64::new(0);
    static READ: AtomicU64 = AtomicU64::new(0);
    const TABLE: u32 = 77;
    fn draws(stream: &[u64]) {
        for _ in topologies(stream) {
            let guard = reading(TABLE);
            assert!(guard.is_some(), "a translated draw takes the lock");
            NULLS.fetch_add(u64::from(ENTRY.load(Relaxed) == 0), Relaxed);
            READ.fetch_add(1, Relaxed);
        }
    }
    let _alone = alone();
    let _on = On::new();
    let _two = (helpers == 2).then(two::Two::new);
    (NULLS.store(0, SeqCst), READ.store(0, SeqCst));
    let helpers = Helpers::new(helpers, draws);
    let stop = Arc::new(AtomicBool::new(false));
    // Draws made at once take no lock (as without the split).
    let at_once = {
        let stop = stop.clone();
        std::thread::spawn(move || {
            while !stop.load(Acquire) {
                assert!(reading(TABLE).is_none());
                std::thread::yield_now();
            }
        })
    };
    let (to_queue, queue) = mpsc::sync_channel::<Sent>(2);
    struct Sent(Box<List>);
    unsafe impl Send for Sent {}
    let submits = std::thread::spawn(move || {
        SEEN.set(Some(nothing));
        STREAM.set(Some(draws));
        let mut n = 0;
        for Sent(list) in queue {
            n += submitted(&[at(&list)]).len();
        }
        n
    });
    let from = Instant::now();
    begin(0);
    for round in 0..3000u64 {
        let list = plain_list();
        reset(&list);
        for k in 0..400 {
            topology(&list, 1);
            if k == 200 {
                let rewrite = drain();
                assert!(rewrite.is_some());
                table_writing(TABLE);
                ENTRY.store(0, Relaxed);
                // (Longer than a chunk: handed over in the rewrite.)
                for _ in 0..200 {
                    topology(&list, 1);
                }
                ENTRY.store(round + 2, Relaxed);
                drop(rewrite);
            }
        }
        draw(at(&list));
        to_queue.send(Sent(list)).unwrap();
    }
    end();
    drop(to_queue);
    assert_eq!(submits.join().unwrap(), 3000);
    stop.store(true, Release);
    at_once.join().unwrap();
    drop(helpers);
    println!("{} draws read the table in {:?}", READ.load(Relaxed), from.elapsed());
    assert_eq!(READ.load(Relaxed), 3000 * 600);
    assert_eq!(NULLS.load(Relaxed), 0);
}

/// 4, the first trap: a call from outside the stream inside a rewrite
/// translates nothing and waits for nothing: the stream may read the very
/// table. It is passed over and counted; after the rewrite it is served.
#[test]
fn nothing_waits_for_a_stream_inside_a_rewrite() {
    thread_local!(static RUN: Cell<u32> = const { Cell::new(0) });
    let _alone = alone();
    SEEN.set(Some(nothing));
    STREAM.set(Some(|s| RUN.set(RUN.get() + topologies(s).len() as u32)));
    OPENED.set(Some(|_| {}));
    begin(0);
    let list = plain_list();
    reset(&list);
    topology(&list, 1);
    topology(&list, 2);
    draw(at(&list));
    let before = SAID[N::InRewrite as usize].load(Relaxed);
    {
        let _rewrite = Rewriting::begin();
        table_writing(78);
        assert!(for_external(at(&list)).is_null());
    }
    assert_eq!((RUN.get(), SAID[N::InRewrite as usize].load(Relaxed)), (0, before + 1));
    assert!(!for_external(at(&list)).is_null());
    assert_eq!(RUN.get(), 2);
    // (Caught up: nothing to wait for, so not refused.)
    {
        let _rewrite = Rewriting::begin();
        assert!(!for_external(at(&list)).is_null());
    }
    end();
    drop(list);
    STREAM.set(None);
    SEEN.set(None);
    OPENED.set(None);
}

/// 5: a list counts as unfinished from its first word to its last, and not
/// after it was let go of; the count is what the recordings are.
#[test]
fn a_list_is_unfinished_from_its_first_word_to_its_last() {
    let _alone = alone();
    ASKS.set(true);
    SEEN.set(Some(nothing));
    OPENED.set(Some(|_| {}));
    let is_open = |serial: u64| held(&OPEN).open.contains_key(&serial);
    let list = plain_list();
    for turn in 0..2000 {
        begin(0);
        reset(&list);
        let serial = list.thin.recording.as_ref().unwrap().serial;
        assert!(is_open(serial) && crate::list::deferred());
        for _ in 0..turn % 300 {
            topology(&list, 4);
        }
        draw(at(&list));
        assert!(is_open(serial) && crate::list::deferred());
        match turn % 3 {
            0 => {
                submitted(&[at(&list)]);
            }
            1 => {
                // At once from here on: the recording is let go of.
                end();
                reset(&list);
                // (What was handed over a helper drops.)
                while let Some(recording) = { held(&READY).pop_front() } {
                    recording.run_guarded();
                }
            }
            _ => {
                // Handed over whole, and let go of before anyone took it.
                list_close(at(&list));
                assert!(is_open(serial) && crate::list::deferred());
                end();
                let recording = list.thin.recording.clone().unwrap();
                reset(&list);
                assert!(recording.claim());
                recording.run_guarded();
            }
        }
        assert!(!is_open(serial), "turn {turn}");
        end();
        let open = held(&OPEN);
        assert_eq!(open.open.len(), UNDER_WAY.load(SeqCst), "turn {turn}");
    }
    drop(list);
    let from = Instant::now();
    while crate::list::deferred() {
        // (A list of another test's beside this one.)
        assert!(from.elapsed() < Duration::from_secs(20), "one is left");
        std::thread::yield_now();
    }
    ASKS.set(false);
    SEEN.set(None);
    OPENED.set(None);
}

/// 6: words changed, lost or in another order between writing and
/// translating are found.
#[test]
fn a_stream_that_is_not_what_was_written_is_found() {
    let sum = |chunks: &[&[u64]]| {
        let mut s = Sum::default();
        chunks.iter().for_each(|c| s.add(c));
        s
    };
    let written = sum(&[&[1, 2, 3], &[4, 5]]);
    assert_eq!(written, sum(&[&[1, 2], &[3, 4, 5]]));
    for other in [sum(&[&[4, 5], &[1, 2, 3]]), sum(&[&[1, 2, 3], &[4, 6]]), sum(&[&[1, 2, 3]]), sum(&[&[1, 2, 3], &[4, 5, 0]])] {
        assert_ne!(written, other);
    }
    let _alone = alone();
    SEEN.set(Some(nothing));
    let differ = || SAID[N::Differ as usize].load(Relaxed);
    let before = differ();
    let mut list = super::super::held_tests::title_list();
    draw(at(&list));
    assert_eq!(submitted(&[at(&list)]).len(), 1);
    assert_eq!(differ(), before);
    list.thin.begin(0, std::ptr::null());
    draw(at(&list));
    list.thin.hand_over();
    let recording = list.thin.recording.clone().unwrap();
    held(&recording.inner).chunks[0].words[1] ^= 1;
    assert_eq!(submitted(&[at(&list)]).len(), 1);
    assert_eq!(differ(), before + 1);
    // (The other tests ask for none.)
    SAID[N::Differ as usize].fetch_sub(1, Relaxed);
    SEEN.set(None);
}

/// A release kept back is made when every recording there was at it has
/// ended, on a thread of the title's, once; one of memory the title uses anew
/// leaves the tables of addresses at once, and is freed with the others.
#[test]
fn a_release_kept_back_is_made_after_the_recordings_there_were() {
    static FREED: AtomicU32 = AtomicU32::new(0);
    static LEFT: AtomicU32 = AtomicU32::new(0);
    fn freed(object: This) -> u32 {
        assert!(!TRANSLATOR.get() && !TRANSLATING.get());
        FREED.fetch_add(object as usize as u32, Relaxed);
        0
    }
    fn left(object: This) {
        LEFT.fetch_add(object as usize as u32, Relaxed);
    }
    let _alone = alone();
    SEEN.set(Some(nothing));
    let mut list = super::super::held_tests::title_list();
    draw(at(&list));
    keep_back(1 as This, 0x1000, 16, left, freed);
    keep_back(0x100 as This, 0x5000, 16, left, freed);
    let mut later = super::super::held_tests::title_list();
    draw(at(&later));
    assert_eq!(FREED.load(Relaxed), 0);
    {
        // Not on a thread that translates: counted.
        let inside = said(N::AnewInside);
        TRANSLATING.set(true);
        made_anew(0x5000, || 16);
        TRANSLATING.set(false);
        assert_eq!((LEFT.load(Relaxed), said(N::AnewInside)), (0, inside + 1));
    }
    made_anew(0x4FFF, || 1);
    assert_eq!(LEFT.load(Relaxed), 0);
    for _ in 0..2 {
        made_anew(0x4000, || 0x1001);
        assert_eq!((LEFT.load(Relaxed), FREED.load(Relaxed)), (0x100, 0));
    }
    // The first list ends; the one begun after the release does not count.
    submitted(&[at(&list)]);
    give_until(|| FREED.load(Relaxed) == 0x101);
    submitted(&[at(&later)]);
    list.thin.begin(0, std::ptr::null());
    later.thin.begin(0, std::ptr::null());
    assert_eq!(FREED.load(Relaxed), 0x101);
    SEEN.set(None);
}

/// The same for a texture of the layer's, by the title's own calls: the last
/// release answers 0, the texture stands (with the views that name it) until
/// the list is translated, and one made at its address meanwhile takes its
/// place.
#[test]
fn a_texture_released_under_an_unfinished_list_stands_until_it_is_translated() {
    use crate::resource::{ObjectAt, object_at};
    let _alone = alone();
    ASKS.set(true);
    SEEN.set(Some(nothing));
    let address = title_memory(1 << 20);
    for turn in 0..200 {
        let texture = crate::resource::texture_for_test(address);
        assert_eq!(object_at(address), Some(ObjectAt::Created));
        let mut list = super::super::held_tests::title_list();
        draw(at(&list));
        assert_eq!(release(texture), 0);
        assert_eq!(object_at(address), Some(ObjectAt::Created), "turn {turn}: freed while a list may read it");
        if turn % 2 == 0 {
            let next = crate::resource::texture_for_test(address);
            assert_eq!(crate::resource::textures_at(address).len(), 1, "turn {turn}");
            assert_eq!(release(next), 0);
        }
        submitted(&[at(&list)]);
        list.thin.leave();
        let from = Instant::now();
        while object_at(address).is_some() {
            assert!(from.elapsed() < Duration::from_secs(20), "turn {turn}: never freed");
            give_back();
        }
    }
    ASKS.set(false);
    SEEN.set(None);
}

#[test]
fn the_line_says_what_a_flight_is_to_prove() {
    let mut counts = [0; COUNTS];
    assert_eq!(line(&counts, &[(0, 0); COUNTS], [0; 6], (4, 1), ""), None);
    for (what, n) in [
        (N::Tasks, 2),
        (N::Title, 12_000_000),
        (N::Done, 44_000_000),
        (N::Lists, 38),
        (N::Waits, 3),
        (N::Waited, 1_000_000),
        (N::Later, 1),
        (N::KeptBack, 7),
        (N::Handles, 8),
        (N::Buffers, 9),
        (N::Anew, 2),
        (N::AnewNs, 1_500_000),
        (N::AnewLate, 1),
        (N::Sources, 5),
        (N::Compared, 38),
        (N::Words, 90_000),
        (N::AnewBuffer, 1),
    ] {
        counts[what as usize] = n;
    }
    counts[N::TableSince as usize] = 4;
    let mut latest = [(0, 0); COUNTS];
    // 23 December 2026, 23:46:07.045.
    latest[N::AnewLate as usize] = (1_798_069_567_045, 5120);
    latest[N::TableSince as usize] = (1_798_070_400_000, 6000);
    let most = [23_000_000, 800_000, 1_200_000, 41, 3 << 20, 700_000];
    let said = line(&counts, &latest, most, (6, 3 << 32), "").unwrap();
    // (With the memory held and two helpers their parts stand at the end.)
    for (what, n) in [
        (N::Held, 50),
        (N::HeldBytes, 5 << 19),
        (N::HeldBack, 48),
        (N::HeldFull, 2),
        (N::Notes, 900),
        (N::NotesPutBy, 300),
        (N::Ordered, 6),
        (N::OrderedNs, 3_000_000),
        (N::SourceAhead, 5),
        (N::Sought, 70),
        (N::SourceSame, 3),
        (N::SourceOther, 2),
        (N::SourceSwapped, 1),
        (N::Looks, 4),
        (N::Records, 600),
        (N::RecordsSince, 8),
    ] {
        counts[what as usize] = n;
    }
    let mut places = [[0, 0]; PLACES];
    for (at, ns) in [(0, 1), (3, 500_000), (7, 100_000), (10, 2_000_000), (31, 400_000)] {
        places[at] = [1, ns];
    }
    places[10][0] = 2;
    assert_eq!(waits_told([[0; 2]; WHYS.len()], places), "");
    let waits = waits_told([[2, 600_000], [4, 2_400_000], [0, 0], [0, 0]], places);
    assert_eq!(
        line(&counts, &latest, most, (6, 3 << 32), &waits).unwrap().strip_prefix(&said).unwrap(),
        "; memory the title gave back held 50 times (2.5 MiB; at most 41 pieces, 3.0 MiB at once), let go of since 48, not held \
         for the limit or an unknown size 2; two helpers: 6 waits for the lists before (1.5 ms a task, 0.7 at most), 0 given up, 900 notes of memory \
         written, 300 put by for a list before, 5 opacity sources taken ahead of one; they waited for index-picked buffers 2 \
         (0.6 ms), ray materials 4 (2.4 ms); longest by the list's place in the task: list 11 2 (2.0 ms), list 4 1 (0.5 ms), list \
         32 1 (0.4 ms), list 8 1 (0.1 ms); 70 draws looked for a source; addresses two lists told one for, the same 3, another 2, \
         of which 1 would have been told the wrong way round; looks at ray materials put by 4 (check: 8 of their 600 records \
         changed until it was made)"
    );
    assert_eq!(
        said,
        "lighting split: 2 tasks, 19.0 lists written down in each, the title's part 6.0 ms; the lighting's lists done at 22.0 ms \
         of the wave (23.0 at most); 3 submissions stood for them, 0.5 ms a task (0.8 at most); out of turn 0, translated in a \
         later frame 1, waits from outside the stream 0, refused in a table rewrite 0, copies with their source taken at the \
         call 5, resources kept back 7, streamed textures 8, buffers 9, pieces 0, streamed textures gone by address at once 0; \
         memory of theirs used anew 2 times, 1.5 ms stood for it, 1 not all translated before; lists left open by an earlier \
         run 0; draws that stood 100 ms for a table 0, without its lock 0, turns waited for in a rewrite 0; lists made in the \
         task 0; persistent tables written outside a rewrite 6 (tables 32, 33); \
         check: 38 lists and 90000 words translated, 0 lists differ from what was written; the longest stand \
         for memory used anew 1.2 ms, 0 of them in a table rewrite, streams handed on for it 0, index-picked buffers made ready for \
         a list of an earlier frame 0; found by a call other than at its time: memory used anew before all was translated 1 \
         (latest 23:46:07.045 UTC, frame 5120), draws that read a table written since 4 (latest 00:00:00.000 UTC, frame 6000); of the \
         memory used anew 1 where a buffer was"
    );
}

/// With a device: the title's own calls on one list and queue, recorded at
/// once and written down in turn, some reset without a submission. Each copies
/// from a staging buffer that is released and written over right after the
/// call; what arrives is what the buffer held at the call.
#[test]
#[ignore = "requires a D3D12 device"]
fn copies_from_released_staging_buffers_arrive_in_both_ways() {
    let _alone = alone();
    let _on = On::new();
    ASKS.set(true);
    start(1);
    crate::list::wait_tests::copies_arrive(&|written| if written { begin(0) } else { end() });
    end();
    ASKS.set(false);
    assert_eq!(SAID[N::Differ as usize].load(Relaxed), 0);
    println!("copies with their source taken at the call: {}", SAID[N::Sources as usize].load(Relaxed));
    assert!(SAID[N::Sources as usize].load(Relaxed) > 0);
}

/// What writing the calls down costs the title's thread beside translating
/// them there. (State calls, constants, views and tables on a mock host list,
/// and draws that end early: the draws' own binds are not in it, so the true
/// distance is larger.)
#[test]
#[ignore = "benchmark"]
fn benchmark_writing_a_call_down_against_translating_it() {
    use crate::host::pix_test_support::mock_host_list;
    let _alone = alone();
    CHECKED.store(false, Relaxed);
    let (pipelines, heap) = ([probe(), probe()], probe());
    let memory = Box::leak(vec![7u8; 8192].into_boxed_slice()).as_ptr() as u64;
    const CALLS: f64 = 12.0 * 23.0;
    let (mut at_once, mut down, mut later) = (Vec::new(), Vec::new(), Vec::new());
    for _ in 0..300 {
        let (host, _log) = mock_host_list();
        let mut back = plain_list();
        back.host = Some(host);
        let from = Instant::now();
        script(at(&back), &super::super::super::list_table(false), false, &pipelines.map(|p| p.this()), heap.this(), memory);
        at_once.push(from.elapsed().as_nanos() as f64 / CALLS);
        let mut front = plain_list();
        front.thin.begin(0, std::ptr::null());
        let from = Instant::now();
        script(at(&front), &table(false), false, &pipelines.map(|p| p.this()), heap.this(), memory);
        down.push(from.elapsed().as_nanos() as f64 / CALLS);
        front.thin.close();
        let recording = front.thin.recording.clone().unwrap();
        assert!(recording.claim());
        let mut chunks = std::mem::take(&mut held(&recording.inner).chunks);
        let (host, _log) = mock_host_list();
        back.host = Some(host);
        let from = Instant::now();
        for (n, chunk) in chunks.iter_mut().enumerate() {
            translate(at(&back), &chunk.words[if n == 0 { 2 } else { 0 }..], &[], &AtomicBool::new(false), None);
            chunk.made = true;
        }
        later.push(from.elapsed().as_nanos() as f64 / CALLS);
    }
    CHECKED.store(true, Relaxed);
    let median = |v: &mut Vec<f64>| {
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    };
    println!(
        "a call, median of 300 lists of {CALLS} calls: made at once {:.0} ns, written down {:.0} ns, then translated {:.0} ns",
        median(&mut at_once),
        median(&mut down),
        median(&mut later)
    );
}

mod anew;
mod held;
mod join;
mod lifetime;
mod look;
mod order;
mod sources;
pub(super) mod two;
mod waits;
