//! The decoded-result cache in RAM: zlib-only results (`LARP_DSTORAGE_RAM_CACHE_MB`).
//!
//! The title asks for the same zlib requests again and again as it streams
//! around the player (larpcity/larp#3629 measured ~74,000 a minute in the
//! open world, most of them repeats), and each one is inflated again. #3629
//! kept them in the on-disk store ([`super::store`]); that store never lets
//! an entry go, so it became an uncompressed copy of everything the title
//! streams: 80 GB in four sessions on one PC, filling its drive. Here they
//! are kept in memory instead, least recently used first out, within a byte
//! budget: the repeats come while the player is near where they were asked,
//! which is what such a cache keeps. Nothing is written to disk; the on-disk
//! store keeps BCPack results only, as before #3629.
//!
//! `LARP_DSTORAGE_RAM_CACHE_MB=<n>` (read once): the budget in MiB, `0` off.
//! Unset: [`DEFAULT_MB`]. The Liveleek launcher's Auto setup picks it from
//! the PC's memory. A result larger than an eighth of the budget is not kept.
//! A line every minute with the dstorage line: hits, misses, kept, let go.
//!
//! The budget is committed memory, and since 1.3.58 it is given back while
//! Windows is short of it ([`budget_under`]): in the drive of 21 December
//! 2026 the cache stood full at 4,095 MB while Windows ran out of memory to
//! commit and everything else was trimmed around it.

use std::collections::{BTreeMap, HashMap};
use std::hash::Hash;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};

use super::store::Key;

/// The budget when `LARP_DSTORAGE_RAM_CACHE_MB` is unset, in MiB.
const DEFAULT_MB: u64 = 1024;

/// The budget in bytes (0: off), read once.
pub(super) fn cap() -> u64 {
    static CAP: OnceLock<u64> = OnceLock::new();
    *CAP.get_or_init(|| {
        let cap = parse_mb(std::env::var("LARP_DSTORAGE_RAM_CACHE_MB").ok().as_deref());
        tracing::info!(
            mb = cap >> 20,
            "dstorage: zlib-only results kept in RAM, least recently used let go first (LARP_DSTORAGE_RAM_CACHE_MB; 0 is off)"
        );
        cap
    })
}

/// `LARP_DSTORAGE_RAM_CACHE_MB` as bytes: a number of MiB (at most 64 GiB), else [`DEFAULT_MB`].
fn parse_mb(value: Option<&str>) -> u64 {
    match value.map(str::trim).filter(|v| !v.is_empty()).map(str::parse::<u64>) {
        Some(Ok(mb)) => mb.min(64 << 10) << 20,
        Some(Err(_)) => {
            tracing::warn!("LARP_DSTORAGE_RAM_CACHE_MB: not a number of MiB; {DEFAULT_MB} MiB");
            DEFAULT_MB << 20
        }
        None => DEFAULT_MB << 20,
    }
}

/// What the cache holds at most while Windows is very short of memory.
const SHORT_BYTES: u64 = 512 << 20;

/// The budget of `cap` bytes at a stage of Windows' memory shortage
/// (`larp_gpu::commit_pressure_stage`): all of it with memory to spare,
/// half under 8 GiB of headroom, [`SHORT_BYTES`] under 4 GiB. The next
/// result kept lets go of what is over it, least recently used first, and
/// the cache fills again when the shortage is over.
fn budget_under(cap: u64, stage: u8) -> u64 {
    match stage {
        0 => cap,
        1 => cap / 2,
        _ => cap.min(SHORT_BYTES),
    }
}

/// Whether the cache is on.
pub(super) fn on() -> bool {
    cap() > 0
}

/// Hits, misses, results kept, results let go for room, results too large to keep.
static COUNTS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
const HITS: usize = 0;
const MISSES: usize = 1;
const KEPT: usize = 2;
const LET_GO: usize = 3;
const TOO_LARGE: usize = 4;

/// Results by key, each with the stamp of its last use; the stamps in order.
struct Cache<K> {
    map: HashMap<K, (Arc<[u8]>, u64)>,
    order: BTreeMap<u64, K>,
    bytes: u64,
    next: u64,
    /// Results let go, for the caller to free once it has unlocked the cache.
    gone: Vec<Arc<[u8]>>,
}

impl<K: Hash + Eq + Copy> Cache<K> {
    fn new() -> Self {
        Cache { map: HashMap::new(), order: BTreeMap::new(), bytes: 0, next: 0, gone: Vec::new() }
    }

    /// The result for `key`, now the most recently used.
    fn get(&mut self, key: &K) -> Option<Arc<[u8]>> {
        let (bytes, stamp) = self.map.get_mut(key)?;
        self.order.remove(stamp);
        self.next += 1;
        *stamp = self.next;
        self.order.insert(self.next, *key);
        Some(bytes.clone())
    }

    /// Keeps `data` for `key` within `cap` bytes, letting the least recently
    /// used go; how many were let go, or `None` if `data` is too large.
    fn put(&mut self, cap: u64, key: K, data: Arc<[u8]>) -> Option<u64> {
        let len = data.len() as u64;
        if len == 0 || len > cap / 8 {
            return None;
        }
        if self.map.contains_key(&key) {
            return Some(0);
        }
        let mut let_go = 0;
        while self.bytes + len > cap {
            let Some((_, oldest)) = self.order.pop_first() else { break };
            if let Some((b, _)) = self.map.remove(&oldest) {
                self.bytes -= b.len() as u64;
                self.gone.push(b);
                let_go += 1;
            }
        }
        self.next += 1;
        self.order.insert(self.next, key);
        self.map.insert(key, (data, self.next));
        self.bytes += len;
        Some(let_go)
    }
}

static CACHE: Mutex<Option<Cache<Key>>> = Mutex::new(None);

/// The kept result for `key` (a copy of the `Arc`, read outside the lock).
pub(super) fn get(key: &Key) -> Option<Arc<[u8]>> {
    let found = CACHE.lock().unwrap_or_else(|e| e.into_inner()).as_mut().and_then(|c| c.get(key));
    COUNTS[if found.is_some() { HITS } else { MISSES }].fetch_add(1, Relaxed);
    found
}

/// Whether the result for `key` is kept (neither counted nor a use of it).
pub(super) fn holds(key: &Key) -> bool {
    CACHE.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|c| c.map.contains_key(key))
}

/// Keeps a decoded result for `key`. Every worker's lookup takes the same lock, so the copy is
/// made before it and what is let go is freed after it.
pub(super) fn put(key: Key, data: &[u8]) {
    let stage = larp_gpu::commit_pressure_stage();
    let cap = budget_under(cap(), stage);
    if data.is_empty() || data.len() as u64 > cap / 8 {
        COUNTS[TOO_LARGE].fetch_add(1, Relaxed);
        return;
    }
    let data = Arc::from(data);
    let mut locked = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let cache = locked.get_or_insert_with(Cache::new);
    let put = cache.put(cap, key, data);
    let gone = std::mem::take(&mut cache.gone);
    let held = cache.bytes;
    drop(locked);
    drop(gone);
    /// The stage the budget was last said for.
    static SAID: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
    if SAID.swap(stage, Relaxed) != stage {
        tracing::info!(
            stage,
            budget_mb = cap >> 20,
            held_mb = held >> 20,
            let_go = put.unwrap_or(0),
            "dstorage: zlib-only results in RAM: the budget follows Windows' memory (stage 0: all of it; 1: half, under 8 GiB to commit; 2: 512 MB, under 4 GiB)"
        );
    }
    match put {
        Some(let_go) => {
            COUNTS[KEPT].fetch_add(1, Relaxed);
            COUNTS[LET_GO].fetch_add(let_go, Relaxed);
        }
        None => {
            COUNTS[TOO_LARGE].fetch_add(1, Relaxed);
        }
    }
}

/// The minute's line (with the dstorage line).
pub(super) fn report() {
    if !on() {
        return;
    }
    let (held, entries) = CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map_or((0, 0), |c| (c.bytes, c.map.len()));
    let [hits, misses, kept, let_go, too_large] = std::array::from_fn(|i| COUNTS[i].swap(0, Relaxed));
    let asked = hits + misses;
    tracing::info!(
        hits,
        misses,
        hit_percent = if asked == 0 { 0 } else { hits * 100 / asked },
        kept,
        let_go,
        too_large,
        held_mb = held >> 20,
        entries,
        budget_mb = cap() >> 20,
        "dstorage: zlib-only results in RAM since the last line"
    );
}

#[cfg(test)]
mod tests {
    use super::{Cache, budget_under, parse_mb};

    fn kept(data: &[u8]) -> std::sync::Arc<[u8]> {
        data.into()
    }

    #[test]
    fn the_budget_shrinks_while_windows_is_short_of_memory_and_comes_back() {
        const MB: u64 = 1 << 20;
        assert_eq!([0, 1, 2, 3].map(|stage| budget_under(4096 * MB, stage)), [4096 * MB, 2048 * MB, 512 * MB, 512 * MB]);
        // A budget under the floor is not raised to it.
        assert_eq!([0, 1, 2].map(|stage| budget_under(256 * MB, stage)), [256 * MB, 128 * MB, 256 * MB]);
        assert_eq!(budget_under(0, 2), 0);
        // A smaller budget at the next result lets go of what is over it,
        // the least recently used first; the full budget fills again.
        let mut c: Cache<u32> = Cache::new();
        for k in 0..8 {
            assert_eq!(c.put(64, k, kept(&[k as u8; 8])), Some(0));
        }
        assert!(c.get(&0).is_some());
        assert_eq!(c.put(32, 8, kept(&[8; 4])), Some(5));
        assert_eq!(c.bytes, 28);
        assert!(c.get(&0).is_some() && c.get(&7).is_some() && c.get(&6).is_some() && c.get(&8).is_some());
        assert!(c.get(&1).is_none() && c.get(&5).is_none());
        for k in 9..13 {
            assert_eq!(c.put(64, k, kept(&[k as u8; 8])), Some(0));
        }
        assert_eq!(c.bytes, 60);
    }

    #[test]
    fn the_budget_parses_mib_and_falls_back() {
        assert_eq!(parse_mb(None), 1024 << 20);
        assert_eq!(parse_mb(Some("0")), 0);
        assert_eq!(parse_mb(Some(" 4096 ")), 4096 << 20);
        assert_eq!(parse_mb(Some("lots")), 1024 << 20);
        assert_eq!(parse_mb(Some("999999999")), (64 << 10) << 20);
    }

    #[test]
    fn the_least_recently_used_goes_first_and_large_results_are_not_kept() {
        let mut c: Cache<u32> = Cache::new();
        let cap = 64;
        assert_eq!(c.put(cap, 1, kept(&[1; 8])), Some(0));
        assert_eq!(c.put(cap, 2, kept(&[2; 8])), Some(0));
        assert_eq!(c.put(cap, 3, kept(&[3; 8])), Some(0));
        // Using 1 makes 2 the oldest.
        assert!(c.get(&1).is_some());
        for k in 4..=8 {
            assert!(c.put(cap, k, kept(&[k as u8; 8])).is_some());
        }
        // 8 results of 8 bytes fill 64: the ninth lets one go, the least recently used (2).
        assert_eq!(c.put(cap, 9, kept(&[9; 8])), Some(1));
        assert!(c.get(&2).is_none());
        assert_eq!(c.get(&1).as_deref(), Some(&[1u8; 8][..]));
        assert_eq!(c.bytes, 64);
        // Larger than an eighth of the budget, or empty: not kept.
        assert_eq!(c.put(cap, 10, kept(&[0; 9])), None);
        assert_eq!(c.put(cap, 11, kept(&[])), None);
        // Kept already: nothing changes.
        assert_eq!(c.put(cap, 1, kept(&[7; 8])), Some(0));
        assert_eq!(c.get(&1).as_deref(), Some(&[1u8; 8][..]));
    }
}
