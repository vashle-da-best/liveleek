//! Small announcements of a fed graphics heap that lies mapped in the card's
//! memory, past each other (`LARP_HEAPFEED_SMALL`, on by default; with
//! `LARP_HEAPFEED_SHARDS` and `LARP_REBAR_FED_HEAP=1`).
//!
//! **Why.** The title cuts its draw records (92 bytes) one behind another
//! from one heap, from five threads and more at a time: they all lie in one
//! 64 KiB stripe, so the lanes ([`super::lanes`]) put them all under one lock.
//! Measured with NVIDIA Nsight Systems on a fast drive, 26 Dec 2026: 21 ms of
//! processor time a frame in taking and handing on that lock and 16 ms of
//! threads standing for it; of 16.5 ms the threads that build the records
//! spent in the layer, 15.3 were the lock's. The recording threads stand for
//! those records' jobs.
//!
//! **How.** A lane's wide lock ([`Wide`]) is held by a large announcement as
//! before and *shared* by small ones ([`MOST`] bytes at most). Those are
//! kept apart from each other by [`FINE`] locks, one for each [`CUT`] bytes
//! of the heap, so that only announcements of the same bytes meet.
//!
//! **What holds as before**, for every byte: it is read from title memory and
//! written to the card's in one section that no other announcement of that
//! byte is in, small against small by its fine lock, small against large by
//! the wide one. So the last of two that meet writes what title memory held
//! after both were written. The card's own ranges are read with the wide lock
//! shared and changed with it held: none is written once the change returns.
//!
//! Only where the card's buffer is mapped: there is nothing to queue then,
//! and a write cut in pieces costs no copies.

use std::cell::{Cell, UnsafeCell};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

use super::outside;

/// The largest announcement that goes this way.
pub(super) const MOST: usize = 1024;
/// Bytes under one fine lock.
pub(super) const CUT: usize = 128;
/// The fine locks.
const FINE: usize = 256;
/// Counters of those who share a wide lock; a thread keeps to one.
const SLOTS: usize = 16;

/// Whether small announcements go past each other.
pub(super) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| !std::env::var("LARP_HEAPFEED_SMALL").is_ok_and(|v| matches!(v.trim(), "0" | "off" | "false" | "no")))
}

#[repr(align(128))]
struct Apart<T>(T);

/// This thread's counter.
fn slot() -> usize {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    thread_local!(static MINE: Cell<usize> = const { Cell::new(usize::MAX) });
    MINE.with(|mine| {
        if mine.get() == usize::MAX {
            mine.set(NEXT.fetch_add(1, Ordering::Relaxed) % SLOTS);
        }
        mine.get()
    })
}

/// A lock that many share without writing to one place, at the price of a
/// walk over [`SLOTS`] counters for whoever wants it alone. Held for moments
/// only: a thread that holds it calls nothing that waits.
pub(super) struct Wide<T> {
    /// One at a time wants it alone.
    alone: Mutex<()>,
    wanted: AtomicBool,
    shared: [Apart<AtomicU32>; SLOTS],
    data: UnsafeCell<T>,
}

// SAFETY: `data` is read only by a thread counted in `shared` that found
// `wanted` clear after it was counted, and written only by the one that holds
// `alone`, set `wanted` and then found every counter at 0. Each side writes
// its own word and then reads the other's, all sequentially consistent, so one
// of the two sees the other.
unsafe impl<T: Send + Sync> Sync for Wide<T> {}

pub(super) struct Shared<'a, T> {
    of: &'a Wide<T>,
    slot: usize,
}

pub(super) struct Alone<'a, T> {
    of: &'a Wide<T>,
    _one: MutexGuard<'a, ()>,
}

impl<T> Wide<T> {
    pub(super) const fn new(data: T) -> Self {
        Self {
            alone: Mutex::new(()),
            wanted: AtomicBool::new(false),
            shared: [const { Apart(AtomicU32::new(0)) }; SLOTS],
            data: UnsafeCell::new(data),
        }
    }

    pub(super) fn share(&self) -> Shared<'_, T> {
        let slot = slot();
        let mine = &self.shared[slot].0;
        loop {
            mine.fetch_add(1, Ordering::SeqCst);
            if !self.wanted.load(Ordering::SeqCst) {
                return Shared { of: self, slot };
            }
            mine.fetch_sub(1, Ordering::SeqCst);
            // Behind the one that has it: it lets go of `alone` last.
            drop(self.alone.lock().unwrap_or_else(|e| e.into_inner()));
        }
    }

    pub(super) fn alone(&self) -> Alone<'_, T> {
        let one = self.alone.lock().unwrap_or_else(|e| e.into_inner());
        self.wanted.store(true, Ordering::SeqCst);
        // (The looks that give way end, and sleeping starts: one that shares
        // it and has lost its processor to this thread needs it back.)
        let mut since = None;
        for c in &self.shared {
            let mut looks = 0u32;
            while c.0.load(Ordering::SeqCst) != 0 {
                looks += 1;
                // (One that shares it may have lost its processor.)
                if looks < 200 {
                    std::hint::spin_loop();
                } else if since.get_or_insert_with(std::time::Instant::now).elapsed() < std::time::Duration::from_micros(300) {
                    std::thread::yield_now();
                } else {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
            }
        }
        Alone { of: self, _one: one }
    }
}

impl<T> std::ops::Deref for Shared<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: counted, and nobody has it alone ([`Wide`]).
        unsafe { &*self.of.data.get() }
    }
}

impl<T> Drop for Shared<'_, T> {
    fn drop(&mut self) {
        self.of.shared[self.slot].0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl<T> std::ops::Deref for Alone<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: nobody else has it ([`Wide`]).
        unsafe { &*self.of.data.get() }
    }
}

impl<T> std::ops::DerefMut for Alone<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: nobody else has it ([`Wide`]).
        unsafe { &mut *self.of.data.get() }
    }
}

impl<T> Drop for Alone<'_, T> {
    fn drop(&mut self) {
        self.of.wanted.store(false, Ordering::SeqCst);
    }
}

/// The card's own ranges, sorted and apart, as one lane knows them.
pub(super) type Own = Vec<(usize, usize)>;

/// The fine locks.
pub(super) struct Fine([Apart<Mutex<()>>; FINE]);

impl Fine {
    pub(super) const fn new() -> Self {
        Self([const { Apart(Mutex::new(())) }; FINE])
    }
}

/// Bytes `[from, to)`, [`MOST`] at most and inside the heap, through `put`,
/// which copies `[a, b)` from title memory to the card's. `wide`: the lanes'
/// wide locks, by stripes of `span` bytes. Gives the pieces written and their
/// bytes; the rest are the card's own.
pub(super) fn announce(wide: &[Wide<Own>], span: usize, fine: &Fine, from: usize, to: usize, put: impl Fn(usize, usize)) -> (u64, u64) {
    let (mut pieces, mut bytes) = (0, 0);
    let mut at = from;
    while at < to {
        let stripe = at / span;
        let stop = to.min((stripe + 1).saturating_mul(span));
        let own = wide[stripe % wide.len()].share();
        for (x, y) in outside(at, stop, &own) {
            let mut a = x;
            while a < y {
                let b = y.min((a / CUT + 1).saturating_mul(CUT));
                let held = fine.0[a / CUT % FINE].0.lock().unwrap_or_else(|e| e.into_inner());
                put(a, b);
                drop(held);
                a = b;
            }
            pieces += 1;
            bytes += (y - x) as u64;
        }
        drop(own);
        at = stop;
    }
    (pieces, bytes)
}

/// What small announcements wrote since the last frame line, a thread's in
/// its own place: by event the ranges and their bytes, then the
/// announcements that met the card's own ranges and those bytes.
pub(super) struct Counts([Apart<[AtomicU64; 2 * super::EVENTS + 2]>; SLOTS]);

impl Counts {
    pub(super) const fn new() -> Self {
        Self([const { Apart([const { AtomicU64::new(0) }; 2 * super::EVENTS + 2]) }; SLOTS])
    }

    pub(super) fn add(&self, event: usize, pieces: u64, bytes: u64, refused: u64) {
        let mine = &self.0[slot()].0;
        mine[2 * event].fetch_add(pieces, Ordering::Relaxed);
        mine[2 * event + 1].fetch_add(bytes, Ordering::Relaxed);
        if refused > 0 {
            mine[2 * super::EVENTS].fetch_add(1, Ordering::Relaxed);
            mine[2 * super::EVENTS + 1].fetch_add(refused, Ordering::Relaxed);
        }
    }

    pub(super) fn take(&self) -> [u64; 2 * super::EVENTS + 2] {
        std::array::from_fn(|i| self.0.iter().map(|s| s.0[i].swap(0, Ordering::Relaxed)).sum())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU8;
    use std::sync::{Arc, Barrier};

    fn next(x: &mut u64) -> usize {
        *x ^= *x << 13;
        *x ^= *x >> 7;
        *x ^= *x << 17;
        (*x >> 8) as usize
    }

    /// A value and its complement, changed only by whoever has the lock
    /// alone, never seen half changed by those who share it.
    #[test]
    fn alone_is_alone() {
        let lock = Arc::new(Wide::new((0u64, !0u64)));
        let go = Arc::new(Barrier::new(8));
        let threads: Vec<_> = (0..8)
            .map(|t| {
                let (lock, go) = (lock.clone(), go.clone());
                std::thread::spawn(move || {
                    go.wait();
                    for i in 0..20_000 {
                        if t < 2 && i % 4 == 0 {
                            let mut both = lock.alone();
                            both.0 += 1;
                            std::hint::spin_loop();
                            both.1 = !both.0;
                        } else {
                            let both = lock.share();
                            assert_eq!(both.0, !both.1);
                        }
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        assert_eq!(lock.share().0, 2 * 5_000);
    }

    /// Threads write title memory and announce it, small past each other and
    /// large with the wide lock, all over the same few KiB; the card's own
    /// ranges change meanwhile. In the end the card's memory is title
    /// memory wherever it was never the card's own, and what became the
    /// card's own is not written afterwards.
    #[test]
    fn small_and_large_end_as_title_memory() {
        const SPAN: usize = 4096;
        const BASE: usize = 3 * SPAN;
        const BYTES: usize = 6 * SPAN;
        let own = (BASE + 2 * SPAN + 40, BASE + 2 * SPAN + 700);
        for round in 0..6u64 {
            let mem: Arc<Vec<AtomicU8>> = Arc::new((0..BYTES).map(|_| AtomicU8::new(0)).collect());
            let card: Arc<Vec<AtomicU8>> = Arc::new((0..BYTES).map(|_| AtomicU8::new(0)).collect());
            let wide: Arc<Vec<Wide<Own>>> = Arc::new((0..3).map(|_| Wide::new(Vec::new())).collect());
            let fine = Arc::new(Fine::new());
            let go = Arc::new(Barrier::new(9));
            let threads: Vec<_> = (0..8u64)
                .map(|t| {
                    let (mem, card, wide, fine, go) = (mem.clone(), card.clone(), wide.clone(), fine.clone(), go.clone());
                    std::thread::spawn(move || {
                        let mut x = 0x9E37_79B9_7F4A_7C15 ^ ((t + 1) * 0x1234_5678_9ABC + round);
                        let put = |a: usize, b: usize| {
                            for i in a - BASE..b - BASE {
                                card[i].store(mem[i].load(Ordering::Relaxed), Ordering::Relaxed);
                            }
                        };
                        go.wait();
                        for i in 0..4_000 {
                            let large = i % 40 == 0;
                            let len = 1 + next(&mut x) % if large { 2 * SPAN } else { 300 };
                            // Most within the same 600 bytes.
                            let from = BASE + if i % 3 == 0 { next(&mut x) % (BYTES - len) } else { SPAN - 300 + next(&mut x) % 600 };
                            let to = from + len;
                            let value = next(&mut x) as u8;
                            for a in from..to {
                                mem[a - BASE].store(value, Ordering::Relaxed);
                            }
                            if large {
                                let mut at = from;
                                while at < to {
                                    let stop = to.min((at / SPAN + 1) * SPAN);
                                    let own = wide[at / SPAN % 3].alone();
                                    for (a, b) in outside(at, stop, &own) {
                                        put(a, b);
                                    }
                                    at = stop;
                                }
                            } else {
                                let (_, bytes) = announce(&wide, SPAN, &fine, from, to, put);
                                assert!(bytes <= len as u64);
                            }
                        }
                    })
                })
                .collect();
            go.wait();
            std::thread::sleep(std::time::Duration::from_millis(3));
            for w in wide.iter() {
                w.alone().push(own);
            }
            let kept: Vec<u8> = card[own.0 - BASE..own.1 - BASE].iter().map(|b| b.load(Ordering::Relaxed)).collect();
            for t in threads {
                t.join().unwrap();
            }
            for i in 0..BYTES {
                let (a, c) = (BASE + i, card[i].load(Ordering::Relaxed));
                if (own.0..own.1).contains(&a) {
                    assert_eq!(c, kept[a - own.0], "byte {i} written once it was the card's own");
                } else {
                    assert_eq!(c, mem[i].load(Ordering::Relaxed), "byte {i}");
                }
            }
        }
    }

    /// The pieces cover the range but for the card's own, none across a cut.
    #[test]
    fn pieces_cover_the_rest() {
        let own = vec![(1000, 1100), (1500, 1501)];
        let wide = [Wide::new(own.clone()), Wide::new(own.clone())];
        let seen = std::cell::RefCell::new(Vec::new());
        let (pieces, bytes) = announce(&wide, 1024, &Fine::new(), 990, 1600, |a, b| seen.borrow_mut().push((a, b)));
        let seen = seen.into_inner();
        assert!(seen.iter().all(|&(a, b)| a < b && a / CUT == (b - 1) / CUT));
        let covered: Vec<usize> = seen.iter().flat_map(|&(a, b)| a..b).collect();
        let want: Vec<usize> = (990..1600).filter(|a| !own.iter().any(|&(x, y)| (x..y).contains(a))).collect();
        assert_eq!(covered, want);
        assert_eq!((pieces, bytes), (3, want.len() as u64));
    }

    #[test]
    fn counts_are_taken_once() {
        let c = Counts::new();
        c.add(1, 2, 184, 0);
        c.add(1, 1, 92, 8);
        let t = c.take();
        assert_eq!((t[2], t[3], t[2 * super::super::EVENTS], t[2 * super::super::EVENTS + 1]), (3, 276, 1, 8));
        assert!(c.take().iter().all(|&n| n == 0));
    }
}
