//! `LARP_HEAPFEED_SHARDS=<n>` (2 to [`MOST`]; 0, 1 or unset: the feed's one
//! lock, as before): announcements queue their copies under one of `n`
//! locks, the lane of each [`SPAN`]-byte stripe of the heap's title range
//! (stripe number modulo `n`), so title threads that announce different
//! parts of the heap no longer wait for each other.
//!
//! What the one lock kept is kept per byte: a stripe always goes to the same
//! lane, and a lane takes a range's bytes and queues its copy in one section
//! of its lock, so the copies of any one byte are queued in the order their
//! bytes were taken. Copies in different lanes go to different bytes of the
//! card buffer, so their order against each other does not matter, with one
//! exception: the first fill covers the whole heap. It is queued on the
//! feed's own list with the feed's lock and every lane's held, and a send
//! takes the feed's list first and the lanes after it, all under the feed's
//! lock ([`drain`]): a lane's copy is never sent ahead of the fill.
//!
//! An announcement is dropped before the heap is made, as with the one lock:
//! one that finds the heap's range not yet set waits for a fill in progress
//! (which holds every lane) and looks again.
//!
//! Not with the heap check (`LARP_HEAP_CHECK=1`, diagnostics builds): its
//! model is the feed's, so the one lock is used.
//!
//! Where the card's buffer is mapped, small announcements go past each other
//! ([`super::small`]); the lanes' own locks are then the first fill's alone.
//!
//! From DropItLikeItsHot (larp-dilih 1.2.4.2, GPL-3.0). Here a lane also
//! writes straight into the card buffer where it is mapped
//! (`LARP_REBAR_FED_HEAP=1`, `Shadow::fed_mapped`), as the feed's own
//! `Feed::queue` does; a lane's copies are not coalesced (one staging cut
//! each, `Queued::pieces` 1).

use std::sync::atomic::Ordering;
use std::sync::{Mutex, MutexGuard, OnceLock};

use super::small::{self, Counts, Fine, Own, Wide};
use super::{DROPPED, Event, HELD_US, QUEUED, Queued, RANGE, REFUSED, count, outside};
use crate::staging::{Made, Piece, Staging, Want};

/// Bytes of a stripe: the heap's title range is cut into stripes of this
/// size from address 0, and each goes to one lane.
pub(super) const SPAN: usize = 64 << 10;

/// The most lanes.
pub(super) const MOST: usize = 16;

/// The lanes in use: 1 for the feed's one lock.
pub(super) fn count_in_use() -> usize {
    static N: OnceLock<usize> = OnceLock::new();
    *N.get_or_init(|| {
        let asked = std::env::var("LARP_HEAPFEED_SHARDS").ok().and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(0);
        #[cfg(feature = "diagnostics")]
        if asked > 1 && super::check_on() {
            tracing::info!("LARP_HEAPFEED_SHARDS={asked}: not with LARP_HEAP_CHECK=1, the feed keeps its one lock");
            return 1;
        }
        let n = asked.clamp(1, MOST);
        if n > 1 {
            tracing::info!("the fed graphics heap: announcements under {n} locks by {} KiB stripe (LARP_HEAPFEED_SHARDS)", SPAN >> 10);
        }
        n
    })
}

/// `[from, to)` cut at stripe boundaries: each piece with its lane of `n`.
pub(super) fn stripes(from: usize, to: usize, n: usize) -> impl Iterator<Item = (usize, usize, usize)> {
    let mut at = from;
    std::iter::from_fn(move || {
        if at >= to {
            return None;
        }
        let stripe = at / SPAN;
        let end = to.min((stripe + 1).saturating_mul(SPAN));
        let piece = (stripe % n, at, end);
        at = end;
        Some(piece)
    })
}

/// Where a lane's copies go: bytes `[from, to)` of title memory taken and
/// their copy queued (`start`: the heap's start), with upload memory made
/// for an earlier `Err` taken first.
pub(super) trait Store {
    type Made;
    type Want;
    fn put(&mut self, start: usize, from: usize, to: usize, made: &mut Option<Self::Made>) -> Result<(), Self::Want>;
}

/// One lane: its copies and the card's own ranges as last told
/// (`super::cards_own`).
pub(super) struct Lane<S> {
    pub(super) store: S,
    pub(super) cards_own: Vec<(usize, usize)>,
}

/// What an announcement through the lanes queued and passed over.
#[derive(Default, Debug, PartialEq, Eq)]
pub(super) struct Tally {
    pub(super) copies: u64,
    pub(super) bytes: u64,
    /// Bytes in the card's own ranges.
    pub(super) refused: u64,
    pub(super) held_us: u64,
}

pub(super) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Bytes `[from, to)` of the heap `[start, ..)` (cut to it by the caller)
/// through `lanes`, as the one lock's announcement does each range: the
/// card's own ranges left out under the lane's lock, each piece taken and
/// queued in that section; where a piece needs upload memory, the lock is
/// let go while `make` makes it, and the stripe goes on from that piece.
/// False if `make` made none (what was queued stays queued).
pub(super) fn announce<S: Store>(
    lanes: &[Mutex<Lane<S>>],
    start: usize,
    from: usize,
    to: usize,
    make: impl Fn(S::Want) -> Option<S::Made>,
    tally: &mut Tally,
) -> bool {
    let mut made: Option<S::Made> = None;
    for (lane, mut a, b) in stripes(from, to, lanes.len()) {
        loop {
            let mut guard = lock(&lanes[lane]);
            let held = std::time::Instant::now();
            let Lane { store, cards_own } = &mut *guard;
            let mut wanted = None;
            let mut kept = 0;
            for (x, y) in outside(a, b, cards_own) {
                match store.put(start, x, y, &mut made) {
                    Ok(()) => {
                        kept += y - x;
                        tally.copies += 1;
                        tally.bytes += (y - x) as u64;
                    }
                    Err(want) => {
                        wanted = Some((want, x));
                        break;
                    }
                }
            }
            let passed = wanted.as_ref().map_or(b, |w| w.1) - a;
            tally.refused += (passed - kept) as u64;
            drop(guard);
            tally.held_us += held.elapsed().as_micros() as u64;
            // Made for a piece that came out otherwise: dropped unlocked.
            drop(made.take());
            let Some((want, x)) = wanted else { break };
            match make(want) {
                Some(m) => made = Some(m),
                None => return false,
            }
            a = x;
        }
    }
    true
}

/// A lane's upload memory and the copies queued from it.
pub(super) struct Up {
    queued: Vec<Queued>,
    staging: Staging,
}

impl Store for Up {
    type Made = Made;
    type Want = Want;
    fn put(&mut self, start: usize, from: usize, to: usize, made: &mut Option<Made>) -> Result<(), Want> {
        // The card buffer mapped (ReBAR `GPU_UPLOAD`): written in place, as
        // `Feed::queue` does; `from..to` lies inside the heap (cut by the caller).
        let mapped = super::FED.get().map_or(0, |s| s.fed_mapped);
        if mapped != 0 {
            // SAFETY: persistently mapped memory covering the heap's range.
            let dst = unsafe { (mapped as *mut u8).add(from - start) };
            super::take(from, dst, to - from);
            return Ok(());
        }
        let len = (to - from) as u64;
        let Piece { buffer, offset, data, arena } = self.staging.cut_from(len, made)?;
        super::take(from, data, to - from);
        self.queued.push(Queued { buffer, offset, arena, at: (from - start) as u64, len, pieces: 1 });
        QUEUED.store(true, Ordering::Release);
        Ok(())
    }
}

static LANES: [Mutex<Lane<Up>>; MOST] = [const {
    Mutex::new(Lane {
        store: Up { queued: Vec::new(), staging: Staging::new("upload memory of the fed graphics heap", super::uploads_made) },
        cards_own: Vec::new(),
    })
}; MOST];

fn lanes() -> &'static [Mutex<Lane<Up>>] {
    &LANES[..count_in_use()]
}

/// [`super::written`] with more than one lane: `[address, end)` of `len`
/// bytes, already found to touch the heap if its range is known.
pub(super) fn written(address: usize, end: usize, len: usize, event: Event) {
    let lanes = lanes();
    // The end first: it is told last, so with an end the start is there too.
    let range = || {
        let end = RANGE[1].load(Ordering::Acquire) as usize;
        (RANGE[0].load(Ordering::Acquire) as usize, end)
    };
    let mut heap = range();
    if heap.1 == 0 {
        // A fill holds every lane while it sets the range: after it, or
        // before it and dropped (the fill carries the bytes).
        let _behind = lock(&lanes[0]);
        heap = range();
        if heap.1 == 0 {
            count(DROPPED, 1);
            count(DROPPED + 1, len as u64);
            return;
        }
    }
    let (start, stop) = heap;
    let (from, to) = (address.max(start), end.min(stop));
    if from >= to {
        return;
    }
    let mapped = super::FED.get().map_or(0, |s| s.fed_mapped);
    if mapped != 0 && small::on() {
        return written_mapped(mapped, start, from, to, event);
    }
    let mut tally = Tally::default();
    if !announce(lanes, start, from, to, Want::make, &mut tally) {
        super::no_upload_memory();
    }
    count(2 * event as usize, tally.copies);
    count(2 * event as usize + 1, tally.bytes);
    if tally.refused > 0 {
        count(REFUSED, 1);
        count(REFUSED + 1, tally.refused);
    }
    count(HELD_US, tally.held_us);
}

/// The wide locks of the heap mapped in the card's memory, one for each lane,
/// with the card's own ranges; the locks of its small announcements; and what
/// those wrote.
static WIDE: [Wide<Own>; MOST] = [const { Wide::new(Vec::new()) }; MOST];
static FINE: Fine = Fine::new();
static SMALL: Counts = Counts::new();

/// [`written`] into the card's memory at `mapped`, the heap's `start`: `[from,
/// to)` inside the heap ([`super::small`]).
fn written_mapped(mapped: usize, start: usize, from: usize, to: usize, event: Event) {
    let put = |a: usize, b: usize| {
        // SAFETY: persistently mapped memory covering the heap's range, which
        // holds `[a, b)`.
        let dst = unsafe { (mapped as *mut u8).add(a - start) };
        super::take(a, dst, b - a);
    };
    let wide = &WIDE[..count_in_use()];
    let all = (to - from) as u64;
    if to - from <= small::MOST {
        let (pieces, bytes) = small::announce(wide, SPAN, &FINE, from, to, put);
        SMALL.add(event as usize, pieces, bytes, all - bytes);
        return;
    }
    let (mut pieces, mut bytes, mut held_us) = (0, 0, 0);
    for (lane, a, b) in stripes(from, to, wide.len()) {
        let own = wide[lane].alone();
        let held = std::time::Instant::now();
        for (x, y) in outside(a, b, &own) {
            put(x, y);
            pieces += 1;
            bytes += (y - x) as u64;
        }
        drop(own);
        held_us += held.elapsed().as_micros() as u64;
    }
    count(2 * event as usize, pieces);
    count(2 * event as usize + 1, bytes);
    if bytes < all {
        count(REFUSED, 1);
        count(REFUSED + 1, all - bytes);
    }
    count(HELD_US, held_us);
}

/// What small announcements wrote since this was last asked: by event the
/// ranges and their bytes, then those refused and their bytes.
pub(super) fn small_counts() -> [u64; 2 * super::EVENTS + 2] {
    SMALL.take()
}

/// Every lane's lock, held by the first fill while it queues and sets the
/// heap's range (none with the one lock).
pub(super) fn hold_all() -> Vec<MutexGuard<'static, Lane<Up>>> {
    match count_in_use() {
        1 => Vec::new(),
        _ => lanes().iter().map(lock).collect(),
    }
}

/// The card's own ranges are now `joined` (sorted and apart): each lane's
/// copy of them.
pub(super) fn cards_own(joined: &[(usize, usize)]) {
    if count_in_use() == 1 {
        return;
    }
    if small::on() {
        for wide in &WIDE[..count_in_use()] {
            let same = *wide.share() == joined;
            if !same {
                let mut own = wide.alone();
                own.clear();
                own.extend_from_slice(joined);
            }
        }
    }
    for lane in lanes() {
        let mut lane = lock(lane);
        lane.cards_own.clear();
        lane.cards_own.extend_from_slice(joined);
    }
}

/// The lanes' copies, after the feed's own, into `queued` for submission
/// `number` (their pieces taken by it). Called with the feed's lock held.
pub(super) fn drain(queued: &mut Vec<Queued>, number: u64) {
    if count_in_use() == 1 {
        return;
    }
    for lane in lanes() {
        let mut lane = lock(lane);
        let Up { queued: theirs, staging } = &mut lane.store;
        for q in theirs.iter() {
            staging.taken(q.arena, number);
        }
        queued.append(theirs);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU8;
    use std::sync::{Arc, Barrier};

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    /// Title memory of the tests, from address `BASE`.
    const BASE: usize = 3 * SPAN + 4096;
    const BYTES: usize = 20 * SPAN;

    /// A lane of the tests: copies of title memory `mem` (from `BASE`), with
    /// room for `room` pieces before upload memory must be made (four more
    /// pieces each).
    struct Mem {
        mem: Arc<Vec<AtomicU8>>,
        queued: Vec<(usize, Vec<u8>)>,
        room: usize,
    }

    impl Store for Mem {
        type Made = ();
        type Want = ();
        fn put(&mut self, start: usize, from: usize, to: usize, made: &mut Option<()>) -> Result<(), ()> {
            if made.take().is_some() {
                self.room += 4;
            }
            if self.room == 0 {
                return Err(());
            }
            self.room -= 1;
            let bytes = (from..to).map(|a| self.mem[a - BASE].load(Ordering::Relaxed)).collect();
            self.queued.push((from - start, bytes));
            Ok(())
        }
    }

    fn lanes_of(n: usize, mem: &Arc<Vec<AtomicU8>>, own: &[(usize, usize)]) -> Arc<Vec<Mutex<Lane<Mem>>>> {
        Arc::new(
            (0..n)
                .map(|_| Mutex::new(Lane { store: Mem { mem: mem.clone(), queued: Vec::new(), room: 2 }, cards_own: own.to_vec() }))
                .collect(),
        )
    }

    /// A send: under the feed's lock, every lane's copies in lane order, applied to `card`.
    fn send(feed: &Mutex<()>, lanes: &[Mutex<Lane<Mem>>], card: &mut [u8]) {
        let _feed = lock(feed);
        for lane in lanes {
            for (at, bytes) in lock(lane).store.queued.drain(..) {
                card[at..at + bytes.len()].copy_from_slice(&bytes);
            }
        }
    }

    /// Several threads write overlapping and apart ranges of title memory,
    /// each followed by its announcement, while a sender sends: the card
    /// ends as title memory but in the card's own ranges (never copied), for
    /// one lane (the one lock) and for several.
    #[test]
    fn concurrent_announcements_end_as_title_memory() {
        let own = [(BASE + 5 * SPAN + 100, BASE + 5 * SPAN + 9000), (BASE + 11 * SPAN - 50, BASE + 12 * SPAN + 70)];
        for n in [1, 2, 3, 4, 7, 16] {
            let mem: Arc<Vec<AtomicU8>> = Arc::new((0..BYTES).map(|_| AtomicU8::new(0)).collect());
            let lanes = lanes_of(n, &mem, &own);
            let feed = Arc::new(Mutex::new(()));
            let card = Arc::new(Mutex::new(vec![0u8; BYTES]));
            let threads = 6;
            let go = Arc::new(Barrier::new(threads + 1));
            let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let sender = {
                let (lanes, feed, card, done) = (lanes.clone(), feed.clone(), card.clone(), done.clone());
                std::thread::spawn(move || {
                    while !done.load(Ordering::Acquire) {
                        send(&feed, &lanes, &mut lock(&card));
                        std::thread::yield_now();
                    }
                })
            };
            let writers: Vec<_> = (0..threads)
                .map(|t| {
                    let (lanes, mem, go) = (lanes.clone(), mem.clone(), go.clone());
                    std::thread::spawn(move || {
                        let mut rng = Rng(0x9E37_79B9 ^ ((t as u64 + 1) * 0x1234_5678_9ABC));
                        go.wait();
                        for i in 0..150 {
                            // Hot ranges every thread writes, and ranges of its own.
                            let (from, len) = if i % 3 == 0 {
                                (BASE + 4 * SPAN - 300 + rng.below(600), 1 + rng.below(3 * SPAN))
                            } else {
                                (BASE + rng.below(BYTES - 1), 1 + rng.below(SPAN / 2))
                            };
                            let to = (from + len).min(BASE + BYTES);
                            let value = (t * 37 + i) as u8 | 1;
                            for a in from..to {
                                mem[a - BASE].store(value, Ordering::Relaxed);
                            }
                            let mut tally = Tally::default();
                            assert!(announce(&lanes, BASE, from, to, |()| Some(()), &mut tally));
                            let refused: usize =
                                own.iter().map(|&(a, b)| b.min(to).saturating_sub(a.max(from))).sum();
                            assert_eq!(tally.bytes as usize + tally.refused as usize, to - from);
                            assert_eq!(tally.refused as usize, refused);
                        }
                    })
                })
                .collect();
            go.wait();
            for w in writers {
                w.join().unwrap();
            }
            done.store(true, Ordering::Release);
            sender.join().unwrap();
            let mut card = lock(&card);
            send(&feed, &lanes, &mut card);
            for (i, &byte) in card.iter().enumerate() {
                let a = BASE + i;
                let in_own = own.iter().any(|&(x, y)| (x..y).contains(&a));
                let want = if in_own { 0 } else { mem[i].load(Ordering::Relaxed) };
                assert_eq!(byte, want, "{n} lanes: byte {a:#x}");
            }
        }
    }

    /// A stripe always goes to the same lane, the pieces cover the range in
    /// order with nothing missed or doubled, and none crosses a stripe.
    #[test]
    fn stripes_cover_in_order() {
        let mut rng = Rng(0xDEAD_BEEF);
        for _ in 0..5000 {
            let n = 1 + rng.below(MOST);
            let from = rng.below(40 * SPAN);
            let to = from + rng.below(6 * SPAN);
            let mut at = from;
            for (lane, a, b) in stripes(from, to, n) {
                assert_eq!(a, at);
                assert!(a < b && b <= to);
                assert_eq!(a / SPAN, (b - 1) / SPAN, "a piece crosses a stripe");
                assert_eq!(lane, (a / SPAN) % n);
                at = b;
            }
            assert_eq!(at, from.max(to));
        }
    }

    /// `outside`: what is left of a range without the skipped ranges is
    /// sorted, apart, inside the range, and with the skipped bytes makes the
    /// whole range.
    #[test]
    fn outside_leaves_exactly_the_rest() {
        let mut rng = Rng(0x0BAD_CAFE);
        for _ in 0..5000 {
            let mut skip: Vec<(usize, usize)> = (0..rng.below(6))
                .map(|_| {
                    let a = rng.below(4000);
                    (a, a + 1 + rng.below(500))
                })
                .collect();
            skip.sort_unstable();
            // Joined as `super::cards_own` joins them.
            let mut joined: Vec<(usize, usize)> = Vec::new();
            for (a, b) in skip {
                match joined.last_mut() {
                    Some(last) if a <= last.1 => last.1 = last.1.max(b),
                    _ => joined.push((a, b)),
                }
            }
            let from = rng.below(4000);
            let to = from + rng.below(1500);
            let rest: Vec<(usize, usize)> = outside(from, to, &joined).into_iter().collect();
            let mut last = from;
            for &(a, b) in &rest {
                assert!(a >= last && a < b && b <= to);
                last = b;
            }
            for x in from..to {
                let skipped = joined.iter().any(|&(a, b)| (a..b).contains(&x));
                let kept = rest.iter().any(|&(a, b)| (a..b).contains(&x));
                assert_ne!(skipped, kept, "byte {x}");
            }
        }
    }

    /// Where upload memory cannot be made, the announcement stops and says
    /// so; what it queued before stays queued.
    #[test]
    fn no_upload_memory_stops() {
        let mem: Arc<Vec<AtomicU8>> = Arc::new((0..BYTES).map(|_| AtomicU8::new(7)).collect());
        let lanes = lanes_of(1, &mem, &[]);
        let mut tally = Tally::default();
        assert!(!announce(&lanes, BASE, BASE, BASE + 5 * SPAN, |()| None, &mut tally));
        assert_eq!(tally.copies, 2);
        assert_eq!(lock(&lanes[0]).store.queued.len(), 2);
    }
}
