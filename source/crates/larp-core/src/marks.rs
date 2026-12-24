//! Moments the layer notes for the sampling profiler (`LARP_SAMPLE`,
//! `larp_loader::sampling`): the card stands empty or was given work, the
//! submitting thread works, a present, a submission, a frame begun. The
//! profiler lays its samples of the threads against them, which is how it
//! can say what the threads did while the card had nothing.
//!
//! With the profiler off a mark is one relaxed load and no more: no memory
//! is written and no clock is read. With it on, a mark is a clock read and
//! two stores into a fixed ring, without a lock, so it may stand anywhere.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// What happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Mark {
    /// The card has run everything sent to both host queues.
    CardEmpty = 1,
    /// The first send to an empty card (the value: the host queue).
    CardFed = 2,
    /// The thread with the submission lock works (1) or stopped (0).
    Working = 3,
    /// The title's present began.
    Present = 4,
    /// The title began a frame (the value: its number).
    Frame = 5,
    /// The title's `ExecuteCommandLists` began (the value: its lists).
    Execute = 6,
}

/// Marks kept until they are read; those of more than a second, usually.
const RING: usize = 8192;

/// A mark: when (the performance counter; 0: not there), and what, its
/// value and the thread.
struct Slot([AtomicU64; 2]);

static ON: AtomicBool = AtomicBool::new(false);
static NEXT: AtomicU64 = AtomicU64::new(0);
static SLOTS: [Slot; RING] = [const { Slot([const { AtomicU64::new(0) }; 2]) }; RING];

/// `what` happens now. Nothing unless the profiler runs.
#[inline]
pub fn mark(what: Mark, value: u64) {
    if ON.load(Ordering::Relaxed) {
        put(what, value);
    }
}

#[cold]
fn put(what: Mark, value: u64) {
    let at = counter();
    let slot = &SLOTS[NEXT.fetch_add(1, Ordering::Relaxed) as usize % RING].0;
    slot[0].store(0, Ordering::Release);
    slot[1].store(what as u64 | (value & 0xFF_FFFF) << 8 | u64::from(thread()) << 32, Ordering::Release);
    slot[0].store(at, Ordering::Release);
}

/// Marks are taken from now on, or no more.
pub fn listen(on: bool) {
    ON.store(on, Ordering::Release);
}

/// Hands the marks made since `*read` (a count, 0 at first) to `each`: when,
/// what (a [`Mark`]'s number), its value and the thread's id. Returns how
/// many were lost because nobody read for too long. For one reader only.
pub fn take(read: &mut u64, mut each: impl FnMut(u64, u8, u32, u32)) -> u64 {
    let next = NEXT.load(Ordering::Acquire);
    let mut lost = 0;
    if next - *read > RING as u64 {
        lost = next - *read - RING as u64;
        *read += lost;
    }
    while *read < next {
        let slot = &SLOTS[*read as usize % RING].0;
        let at = slot[0].load(Ordering::Acquire);
        if at == 0 {
            break; // being written: next time
        }
        let what = slot[1].load(Ordering::Acquire);
        slot[0].store(0, Ordering::Release);
        each(at, what as u8, (what >> 8) as u32 & 0xFF_FFFF, (what >> 32) as u32);
        *read += 1;
    }
    lost
}

#[cfg(windows)]
mod system {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub(super) fn QueryPerformanceCounter(count: *mut i64) -> i32;
        pub(super) safe fn GetCurrentThreadId() -> u32;
    }
}

/// The performance counter, which the samples and a benchmark's own events
/// are timed with too.
#[cfg(windows)]
pub fn counter() -> u64 {
    let mut count = 0;
    // SAFETY: an output of the right kind.
    unsafe { system::QueryPerformanceCounter(&mut count) };
    count as u64
}

#[cfg(windows)]
fn thread() -> u32 {
    system::GetCurrentThreadId()
}

#[cfg(not(windows))]
pub fn counter() -> u64 {
    0
}

#[cfg(not(windows))]
fn thread() -> u32 {
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One test, as the ring is the process's.
    #[test]
    fn marks_are_kept_in_order_only_while_someone_listens() {
        let mut read = 0;
        let mut seen = Vec::new();
        mark(Mark::Present, 1);
        assert_eq!(take(&mut read, |_, what, value, _| seen.push((what, value))), 0);
        assert!(seen.is_empty(), "off: nothing is kept");
        listen(true);
        mark(Mark::Frame, 0x1_0000_07);
        mark(Mark::CardEmpty, 0);
        let mut last = 0;
        take(&mut read, |at, what, value, thread| {
            assert!(at >= last && thread != 0);
            last = at;
            seen.push((what, value));
        });
        assert_eq!(seen, [(5, 7), (1, 0)]);
        // Nobody read for too long: the newest are kept, the others counted.
        for i in 0..RING as u64 + 10 {
            mark(Mark::Execute, i);
        }
        let mut values = Vec::new();
        assert_eq!(take(&mut read, |_, _, value, _| values.push(value)), 10);
        assert_eq!((values.len(), values[0]), (RING, 10));
        listen(false);
        mark(Mark::Present, 2);
        assert_eq!(take(&mut read, |_, _, _, _| panic!("off again")), 0);
    }
}
