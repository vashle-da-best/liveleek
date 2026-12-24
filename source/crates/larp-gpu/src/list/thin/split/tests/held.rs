//! The title's memory held while a list written down may name what was there
//! (`LARP_SUBRENDER_HOLD=1`).

use super::*;

/// While it lives memory is held.
struct Holds;
impl Holds {
    fn new(on: bool) -> Self {
        HOLDS.store(on, SeqCst);
        Holds
    }
}
impl Drop for Holds {
    fn drop(&mut self) {
        HOLDS.store(false, SeqCst);
    }
}

/// A heap as the title's: what was given back last is handed out first.
struct Heap(Mutex<Vec<usize>>);
impl Heap {
    fn new(pieces: usize, len: usize) -> &'static Self {
        let from = title_memory(pieces * len) as usize;
        Box::leak(Box::new(Heap(Mutex::new((0..pieces).rev().map(|i| from + i * len).collect()))))
    }
    fn alloc(&self) -> Option<usize> {
        held(&self.0).pop()
    }
    /// As the title gives memory back: at once, unless it is held.
    fn free(&'static self, at: usize) {
        if let Err(free) = hold_memory(at as u64, move || held(&self.0).push(at)) {
            free();
        }
    }
}

/// `gbuf_create_resource` as far as the layer sees it.
fn buffer(start: usize, len: usize) -> Arc<crate::bufobj::Object> {
    use crate::bufobj;
    crate::wcheap::created(crate::wcheap::Resource { memory: start, len, bind: 0, mem_flags: 4 }, false);
    let object = bufobj::Object::new(start, len, 0, 0, bufobj::Heap::WcHeap, false, false);
    crate::shadow::register_object(object.clone());
    bufobj::created(&object);
    object
}

/// `gbuf_release_parts`.
fn released(heap: &'static Heap, start: usize) {
    crate::wcheap::released(start, 0);
    heap.free(start);
}

fn found(start: usize) -> bool {
    crate::shadow::meets_registered(start, 1)
}

/// A buffer released under an unfinished list and the next one made: without
/// the switch the heap hands out the same memory and the maker stands for the
/// list; with it the memory is another, nobody stands, and the first goes back
/// when the list is translated, after its entry.
#[test]
fn the_next_buffer_is_made_elsewhere_and_stands_for_nothing() {
    let _alone = alone();
    let _asks = Asks::new();
    for on in [false, true] {
        let _holds = Holds::new(on);
        let heap = Heap::new(2, 1 << 16);
        let first = heap.alloc().unwrap();
        let _object = buffer(first, 4096);
        let mut list = super::super::super::held_tests::title_list();
        draw(at(&list));
        let (anew, of_buffers) = (said(N::Anew), said(N::AnewBuffer));
        let (was, back) = (said(N::Held), said(N::HeldBack));
        released(heap, first);
        give_all_back();
        let next = heap.alloc().expect("more memory");
        let _next = buffer(next, 4096);
        let made = (next == first, said(N::Anew) - anew, said(N::AnewBuffer) - of_buffers, said(N::Held) - was);
        assert_eq!(made, if on { (false, 0, 0, 1) } else { (true, 1, 1, 0) }, "(the same memory, stood, for a buffer, held)");
        if on {
            assert!(found(first), "the entry of the first is gone though the list still names it");
            assert_eq!(heap.alloc(), None, "given back while the list still names it");
            assert_eq!((HELD_PIECES.load(SeqCst), HELD_BYTES.load(SeqCst)), (1, 4096));
        }
        submitted(&[at(&list)]);
        list.thin.leave();
        if on {
            give_until(|| said(N::HeldBack) == back + 1);
            assert!(!found(first), "given back before its entry left");
            assert_eq!(heap.alloc(), Some(first), "not given back, or twice");
            assert_eq!(heap.alloc(), None);
            assert_eq!((HELD_PIECES.load(SeqCst), HELD_BYTES.load(SeqCst)), (0, 0));
        }
        crate::wcheap::released(next, 0);
        give_until(|| !found(next));
    }
}

/// Memory goes back at once if nothing waits, if nothing that was there is kept
/// back, and past the limit.
#[test]
fn memory_no_list_may_name_goes_back_at_once() {
    let _alone = alone();
    let _asks = Asks::new();
    let _holds = Holds::new(true);
    let held_now = |at: u64| hold_memory(at, || {}).is_ok();
    ASKS.set(false);
    assert!(!held_now(0x7_5000_0000), "held though no list is under way");
    ASKS.set(true);
    let mut list = super::super::super::held_tests::title_list();
    draw(at(&list));
    keep(0x7_5000_0000, 16, What::Entries { kind: N::Pieces, go: Box::new(|| {}) });
    assert!(!held_now(0x7_5000_0010), "held though nothing was there");
    assert!(!held_now(0));
    let full = said(N::HeldFull);
    HELD_BYTES.fetch_add(HELD_MOST, SeqCst);
    assert!(!held_now(0x7_5000_0000), "held past the limit");
    HELD_BYTES.fetch_sub(HELD_MOST, SeqCst);
    HELD_PIECES.fetch_add(PIECES_MOST, SeqCst);
    assert!(!held_now(0x7_5000_0000), "held past the limit");
    HELD_PIECES.fetch_sub(PIECES_MOST, SeqCst);
    assert_eq!(said(N::HeldFull), full + 2);
    // What gives back does not hold.
    as_giving(|| assert!(!held_now(0x7_5000_0000)));
    assert!(held_now(0x7_5000_0000));
    // Made there all the same: counted.
    let anew = said(N::HeldAnew);
    made_anew(0x7_5000_0000, || 16);
    assert_eq!(said(N::HeldAnew), anew + 1);
    submitted(&[at(&list)]);
    list.thin.leave();
    give_until(|| held(&BACK).back.is_empty());
    assert_eq!((HELD_PIECES.load(SeqCst), HELD_BYTES.load(SeqCst)), (0, 0));
}

/// Something is still found at the memory when its time has come (a resource
/// that some other call holds): the memory waits some frames more, then goes
/// back and is counted, not kept for good.
#[test]
fn memory_with_something_left_there_waits_some_frames_and_no_longer() {
    static FREED: AtomicBool = AtomicBool::new(false);
    let _alone = alone();
    let _asks = Asks::new();
    let _holds = Holds::new(true);
    FREED.store(false, SeqCst);
    let address = title_memory(1 << 20);
    let texture = crate::resource::texture_for_test(address);
    let mut list = super::super::super::held_tests::title_list();
    draw(at(&list));
    assert!(hold_memory(address, || FREED.store(true, SeqCst)).is_ok());
    submitted(&[at(&list)]);
    list.thin.leave();
    let left = said(N::HeldLeft);
    // (Whatever another test's lists do, its time comes: given back by hand.)
    let give = || take_back(u64::MAX, |b| matches!(b.what, What::Memory { .. }));
    give();
    assert!(!FREED.load(SeqCst), "given back with a resource still there");
    (0..HELD_FRAMES).for_each(|_| crate::frame::next_for_test());
    give();
    assert!(FREED.load(SeqCst), "kept for good");
    assert_eq!(said(N::HeldLeft), left + 1);
    release(texture);
}

/// A thread asks for the oldest list while there is none, and before it looks at
/// what is kept back a list begins and a buffer it names is released: that one
/// stays.
#[test]
fn what_is_kept_for_a_list_begun_meanwhile_stays() {
    let _alone = alone();
    let _asks = Asks::new();
    let asked = oldest();
    let mut list = super::super::super::held_tests::title_list();
    draw(at(&list));
    static GONE: AtomicBool = AtomicBool::new(false);
    GONE.store(false, SeqCst);
    keep_back_till(N::Buffers, 0x7_6000_0000, 16, || GONE.store(true, SeqCst));
    take_back(asked, |back| back.after < asked);
    assert!(!GONE.load(SeqCst), "let go of though the list still names it");
    submitted(&[at(&list)]);
    list.thin.leave();
    give_until(|| GONE.load(SeqCst));
}

/// Real threads: two of the title's make and release buffers all the time and
/// write lists that name them, a third thread submits, a helper translates.
/// Every call finds the buffer it named, and none of the makers ever stands.
#[test]
fn every_call_finds_its_buffer_and_no_maker_stands() {
    const PIECE: usize = 1 << 16;
    const PIECES: usize = 512;
    const ROUNDS: u32 = 4000;
    static FROM: AtomicUsize = AtomicUsize::new(0);
    /// How often each piece was made something of.
    static MADE: [AtomicU32; PIECES] = [const { AtomicU32::new(0) }; PIECES];
    static WRONG: AtomicU32 = AtomicU32::new(0);
    static CALLS: AtomicU32 = AtomicU32::new(0);
    fn stream(s: &[u64]) {
        for value in topologies(s) {
            let (piece, made) = (value as usize % PIECES, value / PIECES as u32);
            let there = found(FROM.load(SeqCst) + piece * PIECE) && MADE[piece].load(SeqCst) == made;
            WRONG.fetch_add(u32::from(!there), SeqCst);
            CALLS.fetch_add(1, SeqCst);
        }
        std::thread::sleep(Duration::from_micros(50));
    }
    struct Sent(Vec<Box<List>>);
    // SAFETY: handed from the recording thread to the submitting one, as in the title.
    unsafe impl Send for Sent {}
    let _alone = alone();
    let _holds = Holds::new(true);
    let _on = On::new();
    let heap = Heap::new(PIECES, PIECE);
    FROM.store(held(&heap.0).iter().copied().min().unwrap(), SeqCst);
    let (anew, was, left, found_there, handed) =
        (said(N::Anew), said(N::Held), said(N::HeldLeft), said(N::HeldFound), said(N::HeldAnew));
    let helpers = Helpers::new(1, stream);
    let (to_queue, queue) = mpsc::sync_channel::<Sent>(3);
    let submits = std::thread::spawn(move || {
        SEEN.set(Some(nothing));
        STREAM.set(Some(stream));
        for Sent(lists) in queue {
            submitted(&lists.iter().map(|l| at(l)).collect::<Vec<_>>());
        }
    });
    let make = move || {
        let start = heap.alloc()?;
        let piece = (start - FROM.load(SeqCst)) / PIECE;
        drop(buffer(start, 256));
        let made = MADE[piece].fetch_add(1, SeqCst) + 1;
        Some((start, piece as u32 + made * PIECES as u32))
    };
    // (A maker that has to stand translates what it stands for itself.)
    let title = || {
        ASKS.set(true);
        SEEN.set(Some(nothing));
        STREAM.set(Some(stream));
    };
    let other = std::thread::spawn(move || {
        title();
        for _ in 0..ROUNDS * 2 {
            if let Some((start, _)) = make() {
                released(heap, start);
            }
            give_all_back();
        }
    });
    title();
    OPENED.set(Some(|_| {}));
    let mut dry = 0;
    for _ in 0..ROUNDS {
        begin(0);
        let list = plain_list();
        reset(&list);
        for _ in 0..3 {
            let Some((start, name)) = make() else {
                dry += 1;
                continue;
            };
            topology(&list, name);
            draw_by_table(&list);
            released(heap, start);
        }
        draw_by_table(&list);
        close(&list);
        end();
        to_queue.send(Sent(vec![list])).unwrap();
        give_all_back();
    }
    drop(to_queue);
    other.join().unwrap();
    submits.join().unwrap();
    drop(helpers);
    OPENED.set(None);
    give_until(|| held(&BACK).back.is_empty());
    ASKS.set(false);
    SEEN.set(None);
    STREAM.set(None);
    println!(
        "{} calls, {} pieces held ({} at most at once), {dry} times none left",
        CALLS.load(SeqCst),
        said(N::Held) - was,
        MOST_PIECES.load(SeqCst)
    );
    assert!(said(N::Held) > was);
    assert_eq!(WRONG.load(SeqCst), 0, "calls that found another buffer than they named, or none");
    assert_eq!(said(N::Anew), anew, "a maker stood for a list");
    assert_eq!((said(N::HeldLeft), said(N::HeldFound), said(N::HeldAnew)), (left, found_there, handed));
    assert_eq!(held(&heap.0).len(), PIECES, "memory lost or given back twice");
}
