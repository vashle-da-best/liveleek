//! The streaming pager asks while holding its allocator lock. Do not walk
//! thousands of queued reads under the storage scheduler's lock for each
//! block it tries to reuse. Overlaps, duplicates and adjacent requests are
//! distinct; a read remains indexed until its destination has actually landed.
//!
//! A lock-free 64 KiB page reference tracker (`InFlightTracker`) sits in front
//! of `Destinations` so `destination_in_flight` resolves non-overlapping and
//! whole-page-overlapping queries without acquiring the scheduler mutex, only
//! taking the lock on partial 64 KiB boundary overlaps or >64 MiB overflow
//! reads.
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// 64 KiB page granularity matching `larp_gpu::pager::PAGE`.
const PAGE_SHIFT: usize = 16;
const PAGE_SIZE: usize = 1 << PAGE_SHIFT;
/// 1,024 pages (64 MiB) per lazily allocated chunk.
const CHUNK_PAGES: usize = 1024;
const CHUNK_SHIFT: usize = 10;
/// Open-addressed chunk directory covering up to 32 GiB of distinct 64 MiB chunks.
const CHUNK_SLOTS: usize = 512;

struct InFlightChunk {
    total: AtomicUsize,
    counts: [AtomicU32; CHUNK_PAGES],
}

impl InFlightChunk {
    fn new() -> Self {
        Self {
            total: AtomicUsize::new(0),
            counts: [const { AtomicU32::new(0) }; CHUNK_PAGES],
        }
    }
}

struct ChunkSlot {
    key: AtomicU64,
    chunk: OnceLock<Box<InFlightChunk>>,
}

impl ChunkSlot {
    fn new() -> Self {
        Self { key: AtomicU64::new(0), chunk: OnceLock::new() }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum InFlightQuery {
    None,
    Definite,
    Maybe,
}

pub(super) struct InFlightTracker {
    total: AtomicUsize,
    overflow_reads: AtomicUsize,
    insert_lock: Mutex<()>,
    slots: Box<[ChunkSlot]>,
}

impl InFlightTracker {
    pub(super) fn new() -> Self {
        Self {
            total: AtomicUsize::new(0),
            overflow_reads: AtomicUsize::new(0),
            insert_lock: Mutex::new(()),
            slots: std::iter::repeat_with(ChunkSlot::new)
                .take(CHUNK_SLOTS)
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        }
    }

    #[inline]
    fn page_span(at: usize, len: usize) -> (usize, usize) {
        let end = at.saturating_add(len.max(1));
        let first = at >> PAGE_SHIFT;
        let last = end.saturating_sub(1).max(at) >> PAGE_SHIFT;
        (first, last)
    }

    #[inline]
    fn slot_start(chunk_key: u64) -> usize {
        const _: () = assert!(CHUNK_SLOTS.is_power_of_two());
        const SHIFT: u32 = 64 - CHUNK_SLOTS.trailing_zeros();
        (chunk_key.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> SHIFT) as usize
    }

    #[inline]
    fn get_chunk(&self, chunk_key: u64) -> Option<&InFlightChunk> {
        let tag = chunk_key.checked_add(1)?;
        let start = Self::slot_start(chunk_key);
        for offset in 0..CHUNK_SLOTS {
            let slot = &self.slots[(start + offset) & (CHUNK_SLOTS - 1)];
            let k = slot.key.load(Ordering::Acquire);
            if k == tag {
                return slot.chunk.get().map(Box::as_ref);
            }
            if k == 0 {
                return None;
            }
        }
        None
    }

    fn get_or_insert_chunk(&self, chunk_key: u64) -> Option<&InFlightChunk> {
        if let Some(chunk) = self.get_chunk(chunk_key) {
            return Some(chunk);
        }
        let tag = chunk_key.checked_add(1)?;
        let _guard = self.insert_lock.lock().unwrap_or_else(|e| e.into_inner());
        let start = Self::slot_start(chunk_key);
        for offset in 0..CHUNK_SLOTS {
            let slot = &self.slots[(start + offset) & (CHUNK_SLOTS - 1)];
            let k = slot.key.load(Ordering::Relaxed);
            if k == tag {
                return slot.chunk.get().map(Box::as_ref);
            }
            if k == 0 {
                let _ = slot.chunk.set(Box::new(InFlightChunk::new()));
                slot.key.store(tag, Ordering::Release);
                return slot.chunk.get().map(Box::as_ref);
            }
        }
        None
    }

    /// Registers `[at, at + len.max(1))`. Returns `true` when tracked via
    /// `overflow_reads` instead of per-page counts.
    fn add(&self, at: usize, len: usize) -> bool {
        let (first_page, last_page) = Self::page_span(at, len);
        let page_count = last_page - first_page + 1;
        if page_count > CHUNK_PAGES {
            self.overflow_reads.fetch_add(1, Ordering::Release);
            return true;
        }
        let first_chunk_key = (first_page >> CHUNK_SHIFT) as u64;
        let last_chunk_key = (last_page >> CHUNK_SHIFT) as u64;
        let Some(first_chunk) = self.get_or_insert_chunk(first_chunk_key) else {
            self.overflow_reads.fetch_add(1, Ordering::Release);
            return true;
        };
        let second_chunk = if last_chunk_key != first_chunk_key {
            let Some(chunk) = self.get_or_insert_chunk(last_chunk_key) else {
                self.overflow_reads.fetch_add(1, Ordering::Release);
                return true;
            };
            Some(chunk)
        } else {
            None
        };
        // Increment totals before per-page counts so lock-free readers never
        // observe a zero total while any tracked page count is active.
        self.total.fetch_add(1, Ordering::Release);
        if let Some(second) = second_chunk {
            let split = (first_chunk_key as usize + 1) << CHUNK_SHIFT;
            first_chunk.total.fetch_add(1, Ordering::Release);
            second.total.fetch_add(1, Ordering::Release);
            for page in first_page..split {
                first_chunk.counts[page & (CHUNK_PAGES - 1)].fetch_add(1, Ordering::Release);
            }
            for page in split..=last_page {
                second.counts[page & (CHUNK_PAGES - 1)].fetch_add(1, Ordering::Release);
            }
        } else {
            first_chunk.total.fetch_add(1, Ordering::Release);
            for page in first_page..=last_page {
                first_chunk.counts[page & (CHUNK_PAGES - 1)].fetch_add(1, Ordering::Release);
            }
        }
        false
    }

    fn remove(&self, at: usize, len: usize, overflow: bool) {
        if overflow {
            self.overflow_reads.fetch_sub(1, Ordering::Release);
            return;
        }
        let (first_page, last_page) = Self::page_span(at, len);
        let first_chunk_key = (first_page >> CHUNK_SHIFT) as u64;
        let last_chunk_key = (last_page >> CHUNK_SHIFT) as u64;
        // Decrement per-page counts before chunk/global totals (reverse of `add`).
        if let Some(first_chunk) = self.get_chunk(first_chunk_key) {
            if last_chunk_key != first_chunk_key {
                let split = (first_chunk_key as usize + 1) << CHUNK_SHIFT;
                for page in first_page..split {
                    first_chunk.counts[page & (CHUNK_PAGES - 1)].fetch_sub(1, Ordering::Release);
                }
                first_chunk.total.fetch_sub(1, Ordering::Release);
                if let Some(second_chunk) = self.get_chunk(last_chunk_key) {
                    for page in split..=last_page {
                        second_chunk.counts[page & (CHUNK_PAGES - 1)].fetch_sub(1, Ordering::Release);
                    }
                    second_chunk.total.fetch_sub(1, Ordering::Release);
                }
            } else {
                for page in first_page..=last_page {
                    first_chunk.counts[page & (CHUNK_PAGES - 1)].fetch_sub(1, Ordering::Release);
                }
                first_chunk.total.fetch_sub(1, Ordering::Release);
            }
        }
        self.total.fetch_sub(1, Ordering::Release);
    }

    pub(super) fn query(&self, at: usize, len: usize) -> InFlightQuery {
        if self.overflow_reads.load(Ordering::Acquire) != 0 {
            return InFlightQuery::Maybe;
        }
        if self.total.load(Ordering::Acquire) == 0 {
            return InFlightQuery::None;
        }
        let end = at.saturating_add(len.max(1));
        let (first_page, last_page) = Self::page_span(at, len);
        let first_chunk_key = (first_page >> CHUNK_SHIFT) as u64;
        let last_chunk_key = (last_page >> CHUNK_SHIFT) as u64;
        let mut maybe = false;
        for chunk_key in first_chunk_key..=last_chunk_key {
            let Some(chunk) = self.get_chunk(chunk_key) else {
                continue;
            };
            if chunk.total.load(Ordering::Acquire) == 0 {
                continue;
            }
            let chunk_start = (chunk_key as usize) << CHUNK_SHIFT;
            let start_page = first_page.max(chunk_start);
            let end_page = last_page.min(chunk_start + CHUNK_PAGES - 1);
            for page in start_page..=end_page {
                if chunk.counts[page & (CHUNK_PAGES - 1)].load(Ordering::Acquire) != 0 {
                    let page_start = page << PAGE_SHIFT;
                    if page_start >= at
                        && page_start.checked_add(PAGE_SIZE).is_some_and(|page_end| page_end <= end)
                    {
                        return InFlightQuery::Definite;
                    }
                    maybe = true;
                }
            }
        }
        if maybe { InFlightQuery::Maybe } else { InFlightQuery::None }
    }
}

pub(super) struct Destinations {
    // Source ABI: a destination has a u32 byte length. Within each size
    // class only starts within one maximum length of the query can meet it.
    // Value is `(total_count, overflow_count)` for lock-free tracker parity.
    ranges: [BTreeMap<(usize, usize), (usize, usize)>; 32],
    nonempty: u32,
    tracker: Arc<InFlightTracker>,
}

impl Default for Destinations {
    fn default() -> Self {
        Self {
            ranges: Default::default(),
            nonempty: 0,
            tracker: Arc::new(InFlightTracker::new()),
        }
    }
}

impl Destinations {
    pub(super) fn tracker(&self) -> Arc<InFlightTracker> {
        Arc::clone(&self.tracker)
    }

    fn key((at, len): (usize, usize)) -> (usize, (usize, usize)) {
        let len = len.max(1);
        (len.ilog2() as usize, (at, at.saturating_add(len)))
    }

    pub(super) fn add(&mut self, dest: Option<(usize, usize)>) {
        let Some((at, len)) = dest else { return };
        let (class, key) = Self::key((at, len));
        let overflow = self.tracker.add(at, len);
        let entry = self.ranges[class].entry(key).or_default();
        entry.0 += 1;
        entry.1 += usize::from(overflow);
        self.nonempty |= 1 << class;
    }

    pub(super) fn remove(&mut self, dest: Option<(usize, usize)>) {
        let Some((at, len)) = dest else { return };
        let (class, key) = Self::key((at, len));
        let range = &mut self.ranges[class];
        let mut removed_overflow = None;
        if let std::collections::btree_map::Entry::Occupied(mut e) = range.entry(key) {
            let entry = e.get_mut();
            entry.0 -= 1;
            let was_overflow = if entry.1 > 0 {
                entry.1 -= 1;
                true
            } else {
                false
            };
            removed_overflow = Some(was_overflow);
            if entry.0 == 0 {
                e.remove();
            }
        }
        if range.is_empty() {
            self.nonempty &= !(1 << class);
        }
        if let Some(overflow) = removed_overflow {
            self.tracker.remove(at, len, overflow);
        }
    }

    pub(super) fn meets(&self, at: usize, len: usize) -> bool {
        let end = at.saturating_add(len.max(1));
        let mut active = self.nonempty;
        while active != 0 {
            let class = active.trailing_zeros() as usize;
            active &= active - 1;
            let max_len = (1usize << (class + 1)) - 1;
            let first = at.saturating_sub(max_len - 1);
            if self.ranges[class].range((first, 0)..(end, 0)).rev().any(|(&(_, to), _)| at < to) {
                return true;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan(live: &[(usize, usize)], at: usize, len: usize) -> bool {
        live.iter().any(|&(a, n)| a < at.saturating_add(len.max(1)) && at < a.saturating_add(n.max(1)))
    }

    #[test]
    fn a_block_is_reusable_only_after_its_last_overlapping_read_lands_or_is_cancelled() {
        let mut idx = Destinations::default();
        let tracker = idx.tracker();
        let mut live = vec![(0x18000, 0x24000), (0x20000, 0x200), (0x20000, 0x200), (0x40000, 0)];
        for &r in &live {
            idx.add(Some(r));
        }
        for _ in 0..=live.len() {
            for at in [0x17fff, 0x18000, 0x20000, 0x201ff, 0x20200, 0x3bfff, 0x3c000, 0x40000, 0x40001] {
                for len in [0, 1, 0x10000] {
                    let exact = scan(&live, at, len);
                    assert_eq!(idx.meets(at, len), exact);
                    let fast = match tracker.query(at, len) {
                        InFlightQuery::None => false,
                        InFlightQuery::Definite => true,
                        InFlightQuery::Maybe => idx.meets(at, len),
                    };
                    assert_eq!(fast, exact);
                }
            }
            if !live.is_empty() {
                idx.remove(Some(live.remove(0)));
            }
        }
        assert_eq!(idx.nonempty, 0);
        assert_eq!(tracker.query(0x20000, 0x10000), InFlightQuery::None);
        idx.add(Some((usize::MAX - 5, u32::MAX as usize)));
        assert!(idx.meets(usize::MAX - 1, 0));
        assert!(!idx.meets(0, 1));
    }

    fn replay(count: usize, probes: usize, timing: bool) {
        use std::hint::black_box;
        use std::time::Instant;
        let mut rng = 0x1254_ed99u32;
        let mut next = || {
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            rng as usize
        };
        let mut index = Destinations::default();
        let tracker = index.tracker();
        let live: Vec<_> = (0..count).map(|_| (next() % (192 << 20), 4096 << (next() % 7))).collect();
        for &dest in &live {
            index.add(Some(dest));
        }
        let queries: Vec<_> = (0..probes).map(|_| ((next() % 8192) << 16, 65536 << (next() % 3))).collect();
        let run = |indexed: bool| {
            let start = Instant::now();
            let results: Vec<_> = queries
                .iter()
                .map(|&(a, n)| {
                    if indexed {
                        match black_box(&tracker).query(a, n) {
                            InFlightQuery::None => false,
                            InFlightQuery::Definite => true,
                            InFlightQuery::Maybe => black_box(&index).meets(a, n),
                        }
                    } else {
                        scan(black_box(&live), a, n)
                    }
                })
                .collect();
            (results, start.elapsed())
        };
        let (baseline, _) = run(false);
        for indexed in if timing { &[false, true, true, false][..] } else { &[true][..] } {
            let (result, elapsed) = run(*indexed);
            assert_eq!(baseline, result);
            if timing {
                println!(
                    "requests={count} probes={probes} indexed={indexed} intersect={} ms={:.3}",
                    result.iter().filter(|&&v| v).count(),
                    elapsed.as_secs_f64() * 1000.0
                );
            }
        }
    }

    #[test]
    fn indexed_pager_queries_match_scanning_a_mixed_storage_batch() {
        replay(500, 2048, false);
    }

    #[test]
    #[ignore = "single-thread CPU timing, no title or GPU"]
    fn compare_chase_sized_stream_batches() {
        for count in [64, 1024, 4095] {
            replay(count, 8192, true);
        }
    }
}
