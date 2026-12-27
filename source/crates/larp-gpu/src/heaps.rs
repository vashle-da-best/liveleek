//! Host buffers cut from heaps of ours, for the buffers a frame makes and
//! lets go.
//!
//! A committed buffer is an allocation of the graphics kernel's on
//! Microsoft's runtime (`crate::made`): made and freed every frame by the
//! hundred, they keep the card at paging work. A placed buffer is a piece of
//! a heap that stays: making one maps nothing, and letting it go gives its
//! piece back for the next. vkd3d-proton cuts its buffers so by itself.
//!
//! A piece is whole multiples of 64 KiB, the alignment D3D12 places a
//! buffer on; it is given back when the host destroys the buffer, by a
//! private-data object of the buffer's that the host releases then (as
//! `crate::host`'s `Gone`). The layer lets a buffer go only once the
//! submissions that name it have finished (`crate::host::retire`, a list's
//! reset), so a piece is never taken again while the card may use it.
//!
//! What a piece holds when it is taken again is what the buffer before it
//! held: a committed buffer starts zeroed, a placed one does not. So only
//! buffers whose taker writes every byte it reads later are cut here: upload
//! memory the CPU fills, read-back buffers a copy fills, ray tracing's
//! structures, scratch, decoded inputs, instance arrays and compacted sizes
//! (zeroed by their maker), and a list's indirect arguments. Host copies of
//! title memory, which are read where nothing was written, stay committed
//! (the fed graphics heap's is placed over a heap of its own, new and
//! zeroed: `Host::uav_buffer_in_heap`).
//!
//! A piece may also be taken with no buffer in it ([`Tiles`]): the memory
//! that tiles of a reserved buffer are mapped to, ray tracing's structure
//! memory and positions' pool (`crate::sparse`), whose takers write every
//! byte before it is read too.
//!
//! **Heaps go back.** A piece is taken from the fullest heap that has room
//! for it, so that pieces gather in few heaps and the others empty. A heap
//! with every piece free is released, but for one spare of each kind kept
//! empty for the next buffers: made and let go every frame, they would
//! otherwise make and release a heap at the boundary, also while the card's
//! use is past the layer's target, where it stays on a small card. So
//! memory the reserved buffers give back is the card's again, but for one
//! heap. A heap's number stays its own while it lives (pieces name it); a released
//! one's number is taken by the next heap made. Releasing is safe once every
//! piece is free: a buffer's piece is given back when the host destroys the
//! buffer, and a [`Tiles`] only once no tile is mapped to it and no
//! submission may use it.
//!
//! **The lock.** `POOLS` protects the table of heaps and their free pieces.
//! The driver call that makes a heap is made with no lock held; the heap is
//! installed under the lock afterwards, its number looked for again there
//! ([`take`]). A heap is released after the lock is let go ([`put_back`]).

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::{GUID, HRESULT, IUnknown, Interface};

/// A heap's default size, and the largest buffer cut from one (larger ones are
/// committed, as before).
const HEAP: u64 = 128 << 20;
const MOST: u64 = 32 << 20;
const CARD_HEAP_MIN_MB: u64 = 16;
const CARD_HEAP_MAX_MB: u64 = 128;
/// What a buffer is placed on (`D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT`).
const STEP: u64 = 64 << 10;

/// 1.3.27: what a buffer of [`Kind::CardCopiesTight`] is placed on. D3D12's tight placed
/// alignment (`D3D12_RESOURCE_FLAG_USE_TIGHT_ALIGNMENT`, Agility SDK 1.618+) lets a placed
/// buffer lie on 8 to 256 bytes instead of 64 KiB (DirectX-Specs,
/// D3D12TightPlacedResourceAlignment). 256 is the most the spec lets a driver ask and what a
/// constant buffer view needs (`D3D12_CONSTANT_BUFFER_DATA_PLACEMENT_ALIGNMENT`), so every
/// copy's GPU address stays on 256 bytes and `draw`'s views bind it in place as before.
/// Measured on an RTX 5070 (driver of 2026-12): tier 1; a 1,000-byte buffer takes 1,024 bytes
/// placed tight against 65,536 bytes placed as before; 128-byte alignment reported.
pub(crate) const TIGHT_STEP: u64 = 256;
/// The resource flag (`D3D12_RESOURCE_FLAG_USE_TIGHT_ALIGNMENT`; not in `windows` 0.62).
const USE_TIGHT_ALIGNMENT: D3D12_RESOURCE_FLAGS = D3D12_RESOURCE_FLAGS(0x400);
/// The feature (`D3D12_FEATURE_D3D12_TIGHT_ALIGNMENT`) and its tier 1, buffers.
const FEATURE_TIGHT_ALIGNMENT: D3D12_FEATURE = D3D12_FEATURE(54);
/// The end of each heap of [`Kind::CardCopiesTight`] no buffer is placed in. A root view has
/// no size: a shader may read up to 64 KiB (a constant buffer's most) from its address. A
/// copy placed on 64 KiB had that inside its own buffer; a copy placed tight at a heap's
/// end would have it past the heap, a page fault. With the guard every such read stays in
/// memory the heap maps.
const TIGHT_GUARD: u64 = 64 << 10;

/// Parses optional `LARP_CARD_HEAP_MB` into `(heap_bytes, most_bytes, overridden)`.
/// Unset, empty, or invalid values return `(HEAP, MOST, false)` (caller applies
/// adapter-memory default). Valid values clamp to `16..=128` MiB and cap `most`
/// to `min(32 MiB, heap / 2)` so at least two max-sized buffers fit per heap.
fn parse_card_heap_mb(raw: Option<&str>) -> (u64, u64, bool) {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return (HEAP, MOST, false);
    };
    let Ok(mb) = s.parse::<u64>() else {
        tracing::warn!("LARP_CARD_HEAP_MB: {s:?} is not a positive integer MB; keeping default");
        return (HEAP, MOST, false);
    };
    if mb == 0 {
        tracing::warn!("LARP_CARD_HEAP_MB: 0 is invalid; keeping default");
        return (HEAP, MOST, false);
    }
    let heap = mb.clamp(CARD_HEAP_MIN_MB, CARD_HEAP_MAX_MB) << 20;
    let most = MOST.min(heap / 2);
    (heap, most, true)
}

/// Default `(heap_bytes, most_bytes)` for `Kind::Card` based on physical VRAM:
/// - `<= 12.5 GiB` (up to 12 GB cards): 32 MiB blocks (16 MiB max piece; larger
///   buffers are committed, as before)
/// - `12.5..14 GiB`: 64 MiB blocks (32 MiB max piece — halves trailing slack)
/// - `>= 14 GiB` or unknown: 128 MiB blocks (32 MiB max piece)
///
/// 1.3.3.kangaroo moved 8-12 GB cards from 64 to 32 MiB: on an RTX 5070
/// (11,943 MiB) running 1.3.2, 500-650 MB sat free inside part-used card
/// buffer heaps while DXGI usage stood 0.3-0.7 GB over budget, and frame
/// times stalled for as long as it stayed over; a heap with one buffer left
/// in it cannot be released.
fn default_card_heap_for(physical: u64) -> (u64, u64) {
    if physical > 0 && physical <= (12 << 30) + (512 << 20) {
        (32 << 20, 16 << 20)
    } else if physical > 0 && physical < (14 << 30) {
        (64 << 20, MOST)
    } else {
        (HEAP, MOST)
    }
}

fn card_heap_sizes() -> (u64, u64) {
    static SIZES: OnceLock<(u64, u64)> = OnceLock::new();
    *SIZES.get_or_init(|| {
        let (heap, most, overridden) = parse_card_heap_mb(std::env::var("LARP_CARD_HEAP_MB").ok().as_deref());
        if overridden {
            tracing::info!(
                heap_mb = heap >> 20,
                most_mb = most >> 20,
                "placed buffers: Kind::Card heap size overridden via LARP_CARD_HEAP_MB"
            );
            return (heap, most);
        }
        let physical = crate::host::host().map_or(0, |h| h.adapter_memory());
        let (heap, most) = default_card_heap_for(physical);
        if heap != HEAP {
            tracing::info!(
                heap_mb = heap >> 20,
                most_mb = most >> 20,
                vram_mb = physical >> 20,
                "placed buffers: Kind::Card heap size scaled for adapter VRAM (override with LARP_CARD_HEAP_MB)"
            );
        }
        (heap, most)
    })
}

fn heap_bytes(kind: Kind) -> u64 {
    match kind {
        Kind::CardTiles => TILES_HEAP,
        Kind::CardTilesFixed => TILES_FIXED_HEAP,
        Kind::CardLasting => LASTING_HEAP,
        _ if kind.on_card() => card_heap_sizes().0,
        _ => HEAP,
    }
}

fn most_bytes(kind: Kind) -> u64 {
    match kind {
        Kind::CardTiles => TILES_HEAP,
        Kind::CardTilesFixed => TILES_FIXED_HEAP,
        Kind::CardLasting => LASTING_HEAP,
        _ if kind.on_card() => card_heap_sizes().1,
        _ => MOST,
    }
}

/// Where a buffer's memory is and how it is reached.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum Kind {
    /// The card's memory; shaders may write it.
    Card = 0,
    /// Upload memory, mapped for writing.
    Upload = 1,
    /// Read-back memory.
    ReadBack = 2,
    /// System memory the CPU maps (write-back) and shaders read and write
    /// (`Host::shared_buffer`'s).
    Shared = 3,
    /// The card's memory, as [`Kind::Card`], for copies of title memory only
    /// (`crate::shadow`'s reused and uploaded copies), which live as long as
    /// the title's buffer does.
    ///
    /// 1.3.14.kangaroo: in their own heaps. In the 1.3.12 run on a 12 GB
    /// card, 1.0-1.5 GB lay free inside part-used card heaps for the half
    /// hour the use stood 0.4-1.2 GB over the budget: a heap is released only
    /// once every piece is free, and one long-lived copy among ray tracing's
    /// scratch, a list's indirect arguments and geometry's tiles, which come
    /// and go, holds its whole heap. Kept apart, the heaps of the short-lived
    /// empty and go back ([`card_occupancy`] says how full each kind's are).
    CardCopies = 4,
    /// Fence-retired build scratch never shares a heap with live geometry.
    CardScratch = 5,
    /// 1.3.27: the card's memory, as [`Kind::CardCopies`], for buffer objects' uploaded copies
    /// only (`crate::shadow`), placed tight ([`TIGHT_STEP`], [`tight_copies`]). Apart from the
    /// other kinds so that no heap holds both a buffer that must lie on 64 KiB and the
    /// 256-byte offsets tight pieces leave. Only shaders' reads reach these copies (a write
    /// makes the object leave the class), so a write past a copy cannot reach its neighbour.
    CardCopiesTight = 6,
    /// 1.3.29: the card's memory for the chunks streamed geometry's reserved buffers map
    /// (`crate::sparse` `Class::Geometry`, 4 MiB each), in 16 MiB heaps of their own. In the
    /// 1.3.28 run the heaps for what comes and goes held 520 MB free in 69 heaps, 287 MB of it
    /// in 10 heaps under a quarter held: chunks that stay mapped for minutes kept heaps that
    /// frames' short-lived buffers had left (LarpCity #5692 measured the same on a 6 GB card).
    CardTiles = 7,
    /// 1.3.29: the card's memory for the chunks of reserved buffers that never move and live
    /// long: ray tracing's positions' pool (1 MiB chunks) and the title's structure memory
    /// (64 KiB), in 4 MiB heaps of their own (#5692: 13 x 16 MiB heaps holding 125-145 MB free
    /// became 39 x 4 MiB holding 15-38 MB).
    CardTilesFixed = 8,
    /// 1.3.48: the card's memory for whole buffers that live for minutes, apart from the
    /// short-lived of [`Kind::Card`]: ray tracing's prebuilt structures' slabs (`crate::rt`
    /// `Lease`, 4 MiB), its whole structure buffers and empty top level, and the lists'
    /// indirect arguments (`Host::indirect_scratch`, kept and grown). In 16 MiB heaps of their
    /// own ([`LASTING_HEAP`]). In the 1.3.47 drive 4 heaps of `Kind::Card` under a quarter held
    /// kept 116 MB free minute after minute: one piece that stays holds a heap the frames'
    /// buffers left, as copies of title memory (1.3.14) and geometry's chunks (1.3.29) did.
    /// D3D12MA's defragmentation guide gives the same rule: what cannot move goes in a pool
    /// apart, so the pools of what comes and goes empty and go back.
    CardLasting = 9,
}

/// How many kinds there are (`POOLS`, `MAKING`).
const KINDS: usize = 10;
const CARD_KINDS: [Kind; 7] = [
    Kind::Card,
    Kind::CardCopies,
    Kind::CardScratch,
    Kind::CardCopiesTight,
    Kind::CardTiles,
    Kind::CardTilesFixed,
    Kind::CardLasting,
];

/// The heap and largest piece of [`Kind::CardLasting`]: four prebuilt structures' slabs.
const LASTING_HEAP: u64 = 16 << 20;

/// The heap and largest piece of the tile kinds ([`Kind::CardTiles`], [`Kind::CardTilesFixed`]).
const TILES_HEAP: u64 = 16 << 20;
const TILES_FIXED_HEAP: u64 = 4 << 20;

impl Kind {
    /// Whether its heaps lie in the card's memory.
    fn on_card(self) -> bool {
        matches!(
            self,
            Kind::Card
                | Kind::CardCopies
                | Kind::CardScratch
                | Kind::CardCopiesTight
                | Kind::CardTiles
                | Kind::CardTilesFixed
                | Kind::CardLasting
        )
    }

    /// Whether its buffers are placed tight ([`TIGHT_STEP`]).
    fn tight(self) -> bool {
        self == Kind::CardCopiesTight
    }

    /// Where its heaps lie, for `crate::hostmem`.
    fn place(self) -> crate::hostmem::Place {
        if self.on_card() { crate::hostmem::Place::Card } else { crate::hostmem::Place::Pc }
    }
}

/// Whether the kind numbered `kind` lies in the card's memory.
fn on_card(kind: usize) -> bool {
    CARD_KINDS.into_iter().any(|card| card as usize == kind)
}

struct Heap {
    heap: ID3D12Heap,
    size: u64,
    /// The bytes pieces may be cut from: `size`, less [`TIGHT_GUARD`] in a tight kind's heap.
    /// Whether the heap is empty is asked of these, so the guard never keeps a heap.
    usable: u64,
    /// Free pieces: offset to length, none touching another.
    free: BTreeMap<u64, u64>,
    /// Their bytes.
    free_bytes: u64,
    empty_since_ms: Option<u64>,
}

impl Heap {
    fn empty(&self) -> bool {
        self.free_bytes == self.usable
    }
}

/// Give memory pressure time to ease before retrying a failed heap allocation (#4620).
const HEAP_RETRY_DELAY: Duration = Duration::from_secs(1);

enum HeapCreation {
    Ready(u64),
    Cooling(u64, Instant),
    Retrying(u64),
    Refused,
}

#[derive(Debug, PartialEq, Eq)]
enum CreationNotice {
    OutOfMemory,
    Refused,
}

impl HeapCreation {
    fn is_refused(&self) -> bool {
        matches!(self, Self::Refused)
    }

    /// Open one retry after the cooldown. The caller holds the pool lock.
    fn begin(&mut self, now: impl FnOnce() -> Instant) -> Option<u64> {
        match *self {
            Self::Ready(epoch) => Some(epoch),
            Self::Cooling(epoch, until) if now() >= until => {
                *self = Self::Retrying(epoch);
                Some(epoch)
            }
            _ => None,
        }
    }

    fn failed(
        &mut self,
        attempt: u64,
        error: Option<HRESULT>,
        now: impl FnOnce() -> Instant,
    ) -> Option<CreationNotice> {
        if matches!(self, Self::Refused) {
            return None;
        }
        if error != Some(HRESULT(crate::object::E_OUTOFMEMORY)) {
            *self = Self::Refused;
            return Some(CreationNotice::Refused);
        }
        let notice = match *self {
            Self::Ready(epoch) if epoch == attempt => Some(CreationNotice::OutOfMemory),
            Self::Retrying(epoch) if epoch == attempt => None,
            _ => return None,
        };
        *self = Self::Cooling(attempt.wrapping_add(1), now() + HEAP_RETRY_DELAY);
        notice
    }

    fn succeeded(&mut self, attempt: u64) -> bool {
        if matches!(*self, Self::Retrying(epoch) if epoch == attempt) {
            *self = Self::Ready(attempt);
            true
        } else {
            false
        }
    }
}

struct Pool {
    /// By number; `None`: released, the number free for the next heap made.
    heaps: Vec<Option<Heap>>,
    creation: HeapCreation,
}
// SAFETY: D3D12 heaps are free-threaded.
unsafe impl Send for Pool {}

/// Cache-line-aligned wrapper so the per-kind pool mutexes never false-share.
#[repr(align(64))]
struct PoolSlot(Mutex<Pool>);

const _: () = {
    assert!(std::mem::align_of::<PoolSlot>() == 64);
};

static POOLS: [PoolSlot; KINDS] = [const {
    PoolSlot(Mutex::new(Pool { heaps: Vec::new(), creation: HeapCreation::Ready(0) }))
}; KINDS];

/// Buffers placed, buffers given back, pieces lost (a buffer that took no
/// private data), heaps released.
static COUNT: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

fn pool(kind: usize) -> std::sync::MutexGuard<'static, Pool> {
    POOLS[kind].0.lock().unwrap_or_else(|e| e.into_inner())
}

/// Computes the 64 KiB-aligned placed-buffer length for `size` under cap `most`,
/// or `None` if `size` exceeds `most`. Checks `size > most` before
/// `next_multiple_of` so near-`u64::MAX` sizes cannot panic on overflow.
#[inline]
fn placed_len_for(size: u64, most: u64) -> Option<u64> {
    if size > most {
        return None;
    }
    Some(size.max(1).next_multiple_of(STEP))
}

#[inline]
fn placed_len(kind: Kind, size: u64) -> Option<u64> {
    placed_len_for(size, most_bytes(kind))
}

/// The bytes of a heap of `kind` of `heap_size` that pieces are cut from ([`TIGHT_GUARD`]).
fn usable_bytes(kind: Kind, heap_size: u64) -> u64 {
    if kind.tight() { heap_size.saturating_sub(TIGHT_GUARD) } else { heap_size }
}

/// The piece a tight buffer of `width` takes, from the host's own answer for it
/// (`GetResourceAllocationInfo`): its size on [`TIGHT_STEP`]; `None` where the host asks an
/// alignment above [`TIGHT_STEP`] (its pieces could not be cut on 256 bytes), reports no size
/// (`u64::MAX`, refused), or the buffer is too large for a piece.
fn tight_len_for(width: u64, info_size: u64, info_alignment: u64, most: u64) -> Option<u64> {
    if info_size == u64::MAX || info_alignment == 0 || info_alignment > TIGHT_STEP || !TIGHT_STEP.is_multiple_of(info_alignment) {
        return None;
    }
    let len = info_size.max(width).max(1).checked_next_multiple_of(TIGHT_STEP)?;
    (len <= most).then_some(len)
}

/// `LARP_TIGHT_COPIES` (1.3.27, default on) and the host's tight alignment tier 1: whether
/// buffer objects' copies go to [`Kind::CardCopiesTight`]. Asked once; a host without the
/// feature (Windows' own runtime before Agility 1.618, a driver without it, vkd3d-proton)
/// answers no and every copy is placed on 64 KiB as before.
pub(crate) fn tight_copies(device: &ID3D12Device) -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        if !crate::perf_flags::tight_copies() {
            return false;
        }
        let mut tier: i32 = 0;
        // SAFETY: a 4-byte answer (`D3D12_FEATURE_DATA_TIGHT_ALIGNMENT`, one enum) into `tier`.
        let asked = unsafe { device.CheckFeatureSupport(FEATURE_TIGHT_ALIGNMENT, (&raw mut tier).cast(), 4) };
        let on = asked.is_ok() && tier >= 1;
        TIGHT_ON.store(on, Ordering::Relaxed);
        tracing::info!(on, tier, asked = asked.is_ok(), "placed buffers: buffer objects' copies placed tight (LARP_TIGHT_COPIES, D3D12 tight alignment)");
        on
    })
}

/// What [`tight_copies`] answered (false before it was asked).
static TIGHT_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether [`tight_copies`] said yes (false before it was asked): for the census.
pub(crate) fn tight_copies_on() -> bool {
    TIGHT_ON.load(Ordering::Relaxed)
}

/// Tight placements: buffers placed, the bytes they took, the bytes 64 KiB pieces would have
/// taken, and buffers the host's answer sent to a committed buffer instead.
static TIGHT_COUNT: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// [`TIGHT_COUNT`], for the census.
pub(crate) fn tight_counts() -> [u64; 4] {
    std::array::from_fn(|i| TIGHT_COUNT[i].load(Ordering::Relaxed))
}

/// Picks `(heap_index, offset, free_run_len)` from the fullest heap that has a
/// contiguous free run of at least `len` bytes, skipping any heap whose total
/// `free_bytes` cannot hold `len` or cannot beat the best heap found so far.
fn pick_fullest(heaps: &[Option<Heap>], len: u64) -> Option<(usize, u64, u64)> {
    let mut best: Option<(u64, usize, u64, u64)> = None;
    for (i, slot) in heaps.iter().enumerate() {
        let Some(h) = slot.as_ref() else { continue };
        if h.free_bytes < len {
            continue;
        }
        if let Some((best_free, ..)) = best
            && h.free_bytes >= best_free
        {
            continue;
        }
        if let Some((&at, &n)) = h.free.iter().find(|&(_, &n)| n >= len) {
            best = Some((h.free_bytes, i, at, n));
        }
    }
    best.map(|(_, i, at, n)| (i, at, n))
}

/// Per kind: held over making a heap ([`take`]), so that takes short of room
/// at once make one heap, not one each. Taken with no pool lock held; a pool
/// lock may be taken under it, never the other way round.
static MAKING: [Mutex<()>; KINDS] = [const { Mutex::new(()) }; KINDS];

/// Cuts `len` bytes from the fullest heap of `pool` with a free piece that
/// long, first fit within it: the heap, its number and the offset.
fn cut(pool: &mut Pool, len: u64) -> Option<(ID3D12Heap, usize, u64)> {
    let (i, at, n) = pick_fullest(&pool.heaps, len)?;
    let h = pool.heaps[i].as_mut()?;
    h.free.remove(&at);
    if n > len {
        h.free.insert(at + len, n - len);
    }
    h.free_bytes -= len;
    h.empty_since_ms = None;
    Some((h.heap.clone(), i, at))
}

/// A heap of `kind` made: the driver call, counted and noted; `None` where the host refuses. With
/// `attempt = Some(epoch)`, failures feed `Pool::creation` (#4620: transient `E_OUTOFMEMORY` cools
/// down 1 s and retries; other errors disable the kind); `None` (a heap made ahead, #3662) logs
/// once and never changes `Pool::creation`.
fn create(device: &ID3D12Device, kind: Kind, attempt: Option<u64>) -> Option<(ID3D12Heap, u64)> {
    let heap_size = heap_bytes(kind);
    let desc = D3D12_HEAP_DESC {
        SizeInBytes: heap_size,
        Properties: match kind {
            Kind::Card
            | Kind::CardCopies
            | Kind::CardScratch
            | Kind::CardCopiesTight
            | Kind::CardTiles
            | Kind::CardTilesFixed
            | Kind::CardLasting => {
                D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() }
            }
            Kind::Upload => D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() },
            Kind::ReadBack => D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() },
            Kind::Shared => D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_CUSTOM,
                CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
                MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
                ..Default::default()
            },
        },
        Alignment: 0,
        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
    };
    let mut heap: Option<ID3D12Heap> = None;
    // SAFETY: plain creation.
    let made = {
        let _long = crate::framecause::watch(crate::framecause::What::Heap);
        unsafe { device.CreateHeap(&desc, &mut heap) }
    };
    let Some(heap) = made.as_ref().ok().and(heap) else {
        let error = made.err().map(|e| e.code());
        if let Some(attempt) = attempt {
            let notice = pool(kind as usize).creation.failed(attempt, error, Instant::now);
            match notice {
                Some(CreationNotice::OutOfMemory) => tracing::warn!(
                    kind = kind as usize,
                    cooldown = ?HEAP_RETRY_DELAY,
                    "out of memory creating a heap for placed buffers; pausing heap creation of this kind"
                ),
                Some(CreationNotice::Refused) => tracing::warn!(
                    kind = kind as usize,
                    ?error,
                    "no heap for placed buffers; disabling heap creation of this kind"
                ),
                None => (),
            }
        } else {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| {
                tracing::warn!(kind = kind as usize, "a heap made ahead could not be made: the next is made when needed (said once)")
            });
        }
        return None;
    };
    crate::made::at("heap of placed buffers", heap_size);
    crate::hostmem::heap_of_pieces(kind.place(), heap_size);
    crate::residency::set_heap(
        device,
        &heap,
        if kind.on_card() { crate::residency::Priority::Critical } else { crate::residency::Priority::Low },
    );
    crate::host::name(&heap, || "a heap of placed buffers".into());
    Some((heap, heap_size))
}

/// A piece of `len` bytes of a heap of `kind`: the heap, its number and the
/// offset. Taken from the fullest heap with a free piece that long (module
/// comment, "Heaps go back"), first fit within it; a heap is made when none
/// has room, if `may_make` (else `None`).
///
/// `POOLS` protects the table only: the heap is made with no lock held, so
/// that a creation (a driver call of 128 MiB) never holds up the buffers the
/// host gives back ([`put_back`]) or another take that finds room. The made
/// heap is then installed under the lock, in a free number looked for again
/// (one may have been released meanwhile), with its first piece cut from it.
/// A heap is in `POOLS` only once installed, so nothing cuts from it or
/// releases it before. Making is one at a time per kind ([`MAKING`]): a take
/// short of room looks for room again once it holds that lock, so takes short
/// of room at once (sparse spans of different buffers, `crate::sparse`) make
/// one heap, and a creation refused under memory pressure is not followed by
/// another that would only set `refused` too.
#[track_caller]
fn take(device: &ID3D12Device, kind: Kind, len: u64, may_make: bool) -> Option<(ID3D12Heap, usize, u64)> {
    {
        let mut pool = pool(kind as usize);
        if let Some(found) = cut(&mut pool, len) {
            reserve_ahead(kind, &pool);
            return Some(found);
        }
        if pool.creation.is_refused() || !may_make {
            return None;
        }
    }
    // One making at a time per kind. Another take may have made a heap with
    // room, or been refused / cooled down, while this one waited.
    let _making = MAKING[kind as usize].lock().unwrap_or_else(|e| e.into_inner());
    // Reserve before opening a creation retry so a budget refusal cannot
    // leave the pool in Retrying without ever calling the driver.
    let scratch_reservation = if kind == Kind::CardScratch {
        match crate::cardmem::reserve_rt_scratch(heap_bytes(kind)) {
            crate::cardmem::Reserve::Granted(reservation) => Some(reservation),
            _ => return cut(&mut pool(kind as usize), len),
        }
    } else {
        None
    };
    let attempt = {
        let mut pool = pool(kind as usize);
        if let Some(found) = cut(&mut pool, len) {
            return Some(found);
        }
        pool.creation.begin(Instant::now)?
    };
    let (heap, heap_size) = create(device, kind, Some(attempt))?;
    if let Some(reservation) = scratch_reservation {
        reservation.commit();
    }
    if kind == Kind::Upload {
        crate::ahead::count(crate::ahead::counter::UPLOAD_HEAP_INLINE);
    }
    let usable = usable_bytes(kind, heap_size);
    if len > usable {
        // A tight kind's piece longer than a heap less its guard (never, `most_bytes` is half
        // a heap): the heap was made, so the creation is done; the heap goes, and the caller
        // commits the buffer.
        pool(kind as usize).creation.succeeded(attempt);
        release(heap, kind as usize, heap_size);
        return None;
    }
    let mut free = BTreeMap::new();
    if usable > len {
        free.insert(len, usable - len);
    }
    let made = Heap { heap: heap.clone(), size: heap_size, usable, free, free_bytes: usable - len, empty_since_ms: None };
    let mut pool = pool(kind as usize);
    let number = match pool.heaps.iter().position(Option::is_none) {
        Some(i) => {
            pool.heaps[i] = Some(made);
            i
        }
        None => {
            pool.heaps.push(Some(made));
            pool.heaps.len() - 1
        }
    };
    let recovered = pool.creation.succeeded(attempt);
    reserve_ahead(kind, &pool);
    drop(pool);
    if recovered {
        tracing::info!(kind = kind as usize, "heap creation for placed buffers resumed");
    }
    Some((heap, number, 0))
}

/// Puts a made, empty heap of upload memory in the pool, in the first free number.
fn put_in(pool: &mut Pool, made: Heap) {
    match pool.heaps.iter().position(Option::is_none) {
        Some(i) => pool.heaps[i] = Some(made),
        None => pool.heaps.push(Some(made)),
    }
}

/// At most this many heaps of upload memory (2 GiB of the PC's memory) are made ahead.
const AHEAD_MOST: usize = 16;

/// Whether a heap of `pool` has a free piece of `MOST` bytes (an upload arena's).
fn has_room(pool: &Pool) -> bool {
    pool.heaps.iter().flatten().any(|h| h.free.values().any(|&n| n >= MOST))
}

/// `LARP_UPLOAD_AHEAD`: where no heap of upload memory has a piece of `MOST` bytes free, the
/// thread of memory made ahead is asked for one ([`make_upload_ahead`]), so that the next buffer
/// finds it (`take` would make it, 16 to 74 ms, in the title's or a storage thread). The caller
/// holds `POOLS`; asking takes no lock.
fn reserve_ahead(kind: Kind, pool: &Pool) {
    if kind != Kind::Upload || !crate::perf_flags::upload_ahead() || pool.creation.is_refused() || has_room(pool) {
        return;
    }
    if pool.heaps.iter().flatten().count() < AHEAD_MOST {
        crate::ahead::want(crate::ahead::Job::UploadHeap);
    }
}

/// The upload heap job ([`reserve_ahead`]): what it finds, under the lock.
enum UploadNeed {
    /// A heap has an arena's room already (one was given back meanwhile).
    Room,
    /// At [`AHEAD_MOST`], or the kind refused: none is made ahead.
    None,
    /// One is to be made.
    Make,
}

/// `crate::ahead`'s job: a heap of upload memory made ahead and installed empty, if still needed.
/// An arena waiting for room (`crate::texevents`) is asked for again once there is room, and let
/// go where none will be made; under the host's RAM floor it waits, and the next sample that
/// finds RAM again asks again. A failed make backs off, with no latch on the kind.
pub(crate) fn make_upload_ahead() -> crate::ahead::Step {
    use crate::ahead::Step;
    let need = {
        let pool = pool(Kind::Upload as usize);
        let pool = &*pool;
        if has_room(pool) {
            UploadNeed::Room
        } else if pool.creation.is_refused() || pool.heaps.iter().flatten().count() >= AHEAD_MOST {
            UploadNeed::None
        } else {
            UploadNeed::Make
        }
    };
    match need {
        UploadNeed::Room => {
            crate::texevents::upload_room();
            return Step::Done;
        }
        UploadNeed::None => {
            crate::texevents::upload_room_dropped();
            return Step::Done;
        }
        UploadNeed::Make => {}
    }
    if !crate::ahead::ram_ok() {
        return Step::Done;
    }
    // A make that fails lets a waiting arena go (the job's retries are capped): the next
    // three-quarters cut then asks for the arena itself again, not this job, as it does while one
    // waits.
    let made = crate::host::host().and_then(|host| create(&host.device, Kind::Upload, None));
    let Some((heap, heap_size)) = made else {
        crate::texevents::upload_room_dropped();
        return Step::Failed;
    };
    let surplus = {
        let mut pool = pool(Kind::Upload as usize);
        let pool = &mut *pool;
        if pool.heaps.iter().flatten().count() >= AHEAD_MOST {
            // The takes reached the cap meanwhile: whether one left an arena's room decides what
            // a waiting arena does.
            Some((heap, heap_size, has_room(pool)))
        } else {
            put_in(pool, Heap {
                heap, size: heap_size, usable: heap_size, free: BTreeMap::from([(0, heap_size)]),
                free_bytes: heap_size, empty_since_ms: Some(crate::host::now_ms()),
            });
            None
        }
    };
    match surplus {
        // After the lock: `create` counted it, so its release is counted as any other.
        Some((heap, heap_size, room)) => {
            release(heap, Kind::Upload as usize, heap_size);
            crate::ahead::count(crate::ahead::counter::UPLOAD_RELEASED_AHEAD);
            if room {
                crate::texevents::upload_room();
            } else {
                crate::texevents::upload_room_dropped();
            }
        }
        None => {
            crate::ahead::count(crate::ahead::counter::UPLOAD_HEAP_AHEAD);
            crate::texevents::upload_room();
        }
    }
    Step::Done
}

/// Upload heaps kept, empty, with `LARP_UPLOAD_AHEAD`: the uploads that wait for a submission
/// (`texevents`' `BOUND`, 256 MiB) fill two; the arenas in use, waiting and retiring, and the
/// upload buffers of their own one more; the other users of upload memory and slack three. That is
/// 768 MiB of the PC's memory at most.
const UPLOAD_KEEP: usize = 6;

/// Whether an emptied heap of `kind` stays, with `heaps` heaps of the kind (it included), with
/// `ahead` (`LARP_UPLOAD_AHEAD` and its thread) and the host's RAM above its floor.
fn keeps_empty(kind: usize, ahead: bool, heaps: usize, ram_ok: bool) -> bool {
    kind == Kind::Upload as usize && ahead && ram_ok && heaps <= UPLOAD_KEEP
}

/// A heap of ours let go (out of `POOLS`, every piece free): dropped here, then counted.
fn release(heap: ID3D12Heap, kind: usize, size: u64) {
    drop(heap);
    let place = if on_card(kind) { crate::hostmem::Place::Card } else { crate::hostmem::Place::Pc };
    crate::hostmem::heap_of_pieces_gone(place, size);
    COUNT[3].fetch_add(1, Ordering::Relaxed);
    if kind == Kind::Upload as usize {
        crate::ahead::count(crate::ahead::counter::UPLOAD_RELEASED);
    }
}

/// Upload heaps handed to the thread of memory made ahead for their release, and those it is
/// releasing now. A leaf lock.
struct Handed {
    queue: Vec<ID3D12Heap>,
    releasing: usize,
}

static HANDED: Mutex<Handed> = Mutex::new(Handed { queue: Vec::new(), releasing: 0 });

/// At most this many upload heaps wait for their release or are being released (512 MiB).
const HANDED_MOST: usize = 4;

fn handed() -> std::sync::MutexGuard<'static, Handed> {
    HANDED.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether one more heap may be handed over.
fn has_slot(h: &Handed) -> bool {
    h.queue.len() + h.releasing < HANDED_MOST
}

/// An emptied upload heap, out of `POOLS` (the caller let the lock go): to the thread of memory
/// made ahead if it runs and has a slot, released here otherwise (as before).
fn hand_or_release(heap: ID3D12Heap) {
    let left = if crate::perf_flags::upload_ahead() && crate::ahead::running() {
        let mut h = handed();
        if has_slot(&h) {
            h.queue.push(heap);
            None
        } else {
            Some(heap)
        }
    } else {
        Some(heap)
    };
    match left {
        None => {
            crate::ahead::want(crate::ahead::Job::Release);
        }
        Some(heap) => release(heap, Kind::Upload as usize, HEAP),
    }
}

/// Gives a heap's slot back when its release is over (an unwind included).
struct Slot;

impl Drop for Slot {
    fn drop(&mut self) {
        handed().releasing -= 1;
    }
}

/// `crate::ahead`'s job: one upload heap handed over is released; more to do while others wait.
pub(crate) fn release_one() -> crate::ahead::Step {
    let heap = {
        let mut h = handed();
        let Some(heap) = h.queue.pop() else { return crate::ahead::Step::Done };
        h.releasing += 1;
        heap
    };
    let _slot = Slot;
    release(heap, Kind::Upload as usize, HEAP);
    crate::ahead::count(crate::ahead::counter::UPLOAD_RELEASED_AHEAD);
    if handed().queue.is_empty() { crate::ahead::Step::Done } else { crate::ahead::Step::More }
}

/// The bytes of upload heaps waiting for their release or being released.
pub(crate) fn handed_bytes() -> u64 {
    let h = handed();
    (h.queue.len() + h.releasing) as u64 * HEAP
}

/// Releases empty upload heaps idle for at least `idle_ms` beyond `keep_empty` warm spares.
/// Releasing happens outside the pool lock via `hand_or_release` so the render thread never stalls.
pub(crate) fn trim_idle_upload_heaps(now_ms: u64, idle_ms: u64, keep_empty: usize) -> (usize, u64) {
    let taken: Vec<(ID3D12Heap, u64)> = {
        let mut pool = pool(Kind::Upload as usize);
        let candidates: Vec<(usize, Option<u64>)> = pool
            .heaps
            .iter()
            .enumerate()
            .filter_map(|(i, slot)| {
                slot.as_ref()
                    .filter(|h| h.empty())
                    .map(|h| (i, h.empty_since_ms))
            })
            .collect();
        let to_release = select_idle_upload_indices(&candidates, now_ms, idle_ms, keep_empty);
        let mut out = Vec::with_capacity(to_release.len());
        for idx in to_release {
            if let Some(h) = pool.heaps[idx].take() {
                out.push((h.heap, h.size));
            }
        }
        out
    };
    let mut count = 0usize;
    let mut bytes = 0u64;
    for (heap, size) in taken {
        count += 1;
        bytes = bytes.saturating_add(size);
        crate::ahead::count(crate::ahead::counter::UPLOAD_TRIMMED);
        hand_or_release(heap);
    }
    (count, bytes)
}

fn select_idle_upload_indices(
    empty: &[(usize, Option<u64>)],
    now_ms: u64,
    idle_ms: u64,
    keep_empty: usize,
) -> Vec<usize> {
    if empty.len() <= keep_empty {
        return Vec::new();
    }
    let mut excess = empty.len() - keep_empty;
    let mut aged: Vec<(usize, u64)> = empty
        .iter()
        .filter_map(|&(idx, since)| {
            let since = since?;
            (now_ms.saturating_sub(since) >= idle_ms).then_some((idx, since))
        })
        .collect();
    aged.sort_by_key(|&(_, since)| since);
    let mut out = Vec::new();
    for (idx, _) in aged {
        if excess == 0 {
            break;
        }
        out.push(idx);
        excess -= 1;
    }
    out
}

/// Under the host's RAM floor: one empty upload heap beyond the kind's one spare is taken out and
/// released (handed over); `true` if one was, so the caller goes on next pass.
pub(crate) fn trim_one() -> bool {
    let taken = {
        let mut pool = pool(Kind::Upload as usize);
        let pool = &mut *pool;
        let empty: Vec<usize> =
            pool.heaps.iter().enumerate().filter(|(_, h)| h.as_ref().is_some_and(Heap::empty)).map(|(i, _)| i).collect();
        if empty.len() > 1 { pool.heaps[empty[0]].take() } else { None }
    };
    let Some(h) = taken else { return false };
    crate::ahead::count(crate::ahead::counter::UPLOAD_TRIMMED);
    hand_or_release(h.heap);
    true
}

/// Gives a placed buffer's piece back ([`put_back`]), counted.
fn give(kind: usize, heap: usize, at: u64, len: u64) {
    put_back(kind, heap, at, len);
    COUNT[1].fetch_add(1, Ordering::Relaxed);
}

/// A piece free again: joined with the free pieces beside it. A heap it
/// leaves empty is released unless it is its kind's spare (module comment,
/// "Heaps go back").
fn put_back(kind: usize, heap: usize, mut at: u64, mut len: u64) {
    let released = {
        let mut pool = pool(kind);
        let Some(Some(h)) = pool.heaps.get_mut(heap) else { return };
        h.free_bytes += len;
        if let Some((&before, &n)) = h.free.range(..at).next_back()
            && before + n == at
        {
            h.free.remove(&before);
            at = before;
            len += n;
        }
        if let Some(&n) = h.free.get(&(at + len)) {
            h.free.remove(&(at + len));
            len += n;
        }
        h.free.insert(at, len);
        if (on_card(kind) || kind == Kind::Upload as usize) && h.empty() {
            h.empty_since_ms = Some(crate::host::now_ms());
        }
        let other_empty = || pool.heaps.iter().enumerate().any(|(i, h)| i != heap && h.as_ref().is_some_and(Heap::empty));
        let release = if pool.heaps[heap].as_ref().is_some_and(Heap::empty) {
            let keep_spare = if on_card(kind) {
                let sz = pool.heaps[heap].as_ref().map_or(HEAP, |h| h.size);
                crate::cardmem::has_card_headroom(sz)
            } else {
                crate::host::host_ram_ok()
            };
            !keep_spare || other_empty()
        } else {
            false
        };
        if release {
            // `LARP_UPLOAD_AHEAD` (#3662): an upload heap stays while the kind has few (the
            // count, on this rare branch only; the RAM state as last sampled, no system call
            // under the lock).
            let ahead = crate::perf_flags::upload_ahead() && crate::ahead::running();
            if keeps_empty(kind, ahead, pool.heaps.iter().flatten().count(), crate::ahead::ram_ok()) {
                crate::ahead::count(crate::ahead::counter::UPLOAD_KEPT);
                None
            } else {
                pool.heaps[heap].take()
            }
        } else {
            None
        }
    };
    // Released outside the lock (the host's release of the heap waits in the driver): an upload
    // heap by the thread of memory made ahead where it runs.
    if let Some(h) = released {
        if kind == Kind::Upload as usize {
            hand_or_release(h.heap);
        } else {
            release(h.heap, kind, h.size);
        }
    }
}

/// The piece a placed buffer lies in, given back when the host destroys the
/// buffer: private data of the buffer, a minimal COM object (its first
/// field the table of `IUnknown`'s three methods). Its bytes are counted in
/// `pool` (`crate::hostmem`) while it is taken.
#[repr(C)]
struct Piece {
    methods: &'static Methods,
    refs: AtomicU32,
    pool: crate::hostmem::Pool,
    kind: Kind,
    heap: usize,
    at: u64,
    len: u64,
}

#[repr(C)]
struct Methods {
    query: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
}

static METHODS: Methods = Methods { query: Piece::query, add_ref: Piece::add_ref, release: Piece::release };

/// The key of a [`Piece`] in a buffer's private data.
const KEY: GUID = GUID::from_u128(0x8f3a_2c51_6d0b_4e7a_9c14_5b2e_71d8_a6f3);

impl Piece {
    unsafe extern "system" fn query(this: *mut c_void, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
        if out.is_null() {
            return windows::Win32::Foundation::E_POINTER;
        }
        // SAFETY: the caller's pointers; `this` is a live `Piece`.
        unsafe {
            if !iid.is_null() && *iid == IUnknown::IID {
                Piece::add_ref(this);
                *out = this;
                return windows::Win32::Foundation::S_OK;
            }
            *out = std::ptr::null_mut();
        }
        windows::Win32::Foundation::E_NOINTERFACE
    }

    unsafe extern "system" fn add_ref(this: *mut c_void) -> u32 {
        // SAFETY: a live `Piece`.
        unsafe { &*this.cast::<Piece>() }.refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "system" fn release(this: *mut c_void) -> u32 {
        // SAFETY: a live `Piece`.
        let left = unsafe { &*this.cast::<Piece>() }.refs.fetch_sub(1, Ordering::AcqRel) - 1;
        if left == 0 {
            // SAFETY: the last reference: made by `Box::into_raw` in `buffer`.
            let piece = unsafe { Box::from_raw(this.cast::<Piece>()) };
            crate::hostmem::piece_back(piece.pool, piece.kind.place(), piece.len);
            give(piece.kind as usize, piece.heap, piece.at, piece.len);
        }
        left
    }
}

/// A buffer of `size` bytes of `kind` for `pool`, placed in a heap of ours,
/// starting in `state` with `flags`; `None` where it is too large for one
/// or no heap can be made (the caller makes a committed one, as before).
/// Its bytes are not zeroed.
#[track_caller]
pub(crate) fn buffer(
    device: &ID3D12Device,
    kind: Kind,
    pool: crate::hostmem::Pool,
    size: u64,
    state: D3D12_RESOURCE_STATES,
    flags: D3D12_RESOURCE_FLAGS,
) -> Option<ID3D12Resource> {
    match place(device, kind, pool, size, state, flags, true) {
        Existing::Placed(buffer) => Some(buffer),
        Existing::NoRoom | Existing::Failed => None,
    }
}

/// What [`buffer_existing`] found.
pub(crate) enum Existing<T> {
    /// Placed in a heap there was.
    Placed(T),
    /// No heap had the piece (or it is too large for one); none is made.
    NoRoom,
    /// The host refused the placement (its piece is given back).
    Failed,
}

/// [`buffer`], in the heaps there are only: no heap is made for it, and the caller commits
/// nothing (memory made ahead, `crate::texevents`).
#[track_caller]
pub(crate) fn buffer_existing(
    device: &ID3D12Device,
    kind: Kind,
    pool: crate::hostmem::Pool,
    size: u64,
    state: D3D12_RESOURCE_STATES,
    flags: D3D12_RESOURCE_FLAGS,
) -> Existing<ID3D12Resource> {
    place(device, kind, pool, size, state, flags, false)
}

#[track_caller]
fn place(
    device: &ID3D12Device,
    kind: Kind,
    pool: crate::hostmem::Pool,
    size: u64,
    state: D3D12_RESOURCE_STATES,
    flags: D3D12_RESOURCE_FLAGS,
    may_make: bool,
) -> Existing<ID3D12Resource> {
    let mut desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size.max(1),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: flags,
        ..Default::default()
    };
    let len = if kind.tight() {
        desc.Flags |= USE_TIGHT_ALIGNMENT;
        // SAFETY: a plain query of a buffer's placement.
        let info = unsafe { device.GetResourceAllocationInfo(0, &[desc]) };
        match tight_len_for(desc.Width, info.SizeInBytes, info.Alignment, most_bytes(kind)) {
            Some(len) => len,
            None => {
                TIGHT_COUNT[3].fetch_add(1, Ordering::Relaxed);
                static SAID: std::sync::Once = std::sync::Once::new();
                SAID.call_once(|| {
                    tracing::warn!(size, info_size = info.SizeInBytes, alignment = info.Alignment,
                        "a buffer could not be placed tight: committed instead (said once)");
                });
                return Existing::Failed;
            }
        }
    } else {
        let Some(len) = placed_len(kind, size) else { return Existing::NoRoom };
        len
    };
    let Some((heap, number, at)) = take(device, kind, len, may_make) else { return Existing::NoRoom };
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: a heap of ours and a piece of it nothing else lies in.
    let placed = {
        let _long = crate::framecause::watch(crate::framecause::What::PlacedBuffer);
        unsafe { device.CreatePlacedResource(&heap, at, &desc, state, None, &mut made) }
    };
    let Some(buffer) = placed.as_ref().ok().and(made) else {
        give(kind as usize, number, at, len);
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::warn!(
                error = ?placed.err(),
                size,
                kind = kind as usize,
                "a buffer could not be placed in a heap of ours: committed instead (said once)"
            );
        });
        return Existing::Failed;
    };
    let piece = Box::into_raw(Box::new(Piece {
        methods: &METHODS,
        refs: AtomicU32::new(1),
        pool,
        kind,
        heap: number,
        at,
        len,
    }));
    // SAFETY: a COM object of ours, its first field its method table; the
    // `IUnknown` made here owns the reference it was made with.
    let unknown = unsafe { IUnknown::from_raw(piece.cast()) };
    // SAFETY: a plain call on a live buffer; the host takes a reference of
    // its own, and releases it when it destroys the buffer.
    if unsafe { buffer.SetPrivateDataInterface(&KEY, &unknown) }.is_err() {
        // The piece is given back when `unknown` goes, right here: keep it
        // out of the heap instead, so that nothing else is placed in it
        // while this buffer lives.
        std::mem::forget(unknown);
        COUNT[2].fetch_add(1, Ordering::Relaxed);
    }
    // Counted while taken; a lost piece stays counted, as it stays taken.
    crate::hostmem::piece(pool, kind.place(), len);
    COUNT[0].fetch_add(1, Ordering::Relaxed);
    if kind.tight() {
        TIGHT_COUNT[0].fetch_add(1, Ordering::Relaxed);
        TIGHT_COUNT[1].fetch_add(len, Ordering::Relaxed);
        TIGHT_COUNT[2].fetch_add(size.max(1).next_multiple_of(STEP), Ordering::Relaxed);
    }
    Existing::Placed(buffer)
}

/// A piece of a heap of ours with no buffer placed in it: memory that tiles of a reserved
/// resource are mapped to (`crate::sparse`). Counted in its pool (`crate::hostmem`) while it is
/// held, and given back when it is dropped: its holder drops it only once no tile is mapped to
/// it and no submission that may use it is running, so a piece is never another buffer's while
/// the card may reach it through a mapping.
/// A piece that was one buffer's is another's only in a later submission: D3D12 needs no
/// aliasing barrier there ("the synchronization definition of ExecuteCommandLists is equivalent
/// to an aliasing barrier", `CreatePlacedResource`), and a buffer needs no initialization.
pub(crate) struct Tiles {
    heap: ID3D12Heap,
    number: usize,
    at: u64,
    len: u64,
    kind: Kind,
    pool: crate::hostmem::Pool,
}

// SAFETY: D3D12 heaps are free-threaded.
unsafe impl Send for Tiles {}
// SAFETY: as above.
unsafe impl Sync for Tiles {}

impl Tiles {
    /// The heap it lies in.
    pub(crate) fn heap(&self) -> &ID3D12Heap {
        &self.heap
    }

    /// The number of the heap it lies in, among its kind's.
    pub(crate) fn number(&self) -> usize {
        self.number
    }

    /// Its offset in the heap, in bytes (on 64 KiB, a tile's size).
    pub(crate) fn at(&self) -> u64 {
        self.at
    }
}

impl Drop for Tiles {
    fn drop(&mut self) {
        crate::hostmem::piece_back(self.pool, self.kind.place(), self.len);
        put_back(self.kind as usize, self.number, self.at, self.len);
    }
}

/// The card's chunk heaps whose chunks move ([`Kind::CardTiles`], `crate::sparse` `moves`):
/// each one's number, free bytes and bytes pieces may be cut from.
pub(crate) fn tile_heaps() -> Vec<(usize, u64, u64)> {
    pool(Kind::CardTiles as usize)
        .heaps
        .iter()
        .enumerate()
        .filter_map(|(i, h)| h.as_ref().map(|h| (i, h.free_bytes, h.usable)))
        .collect()
}

/// A piece of `len` bytes of a chunk heap of the card's ([`Kind::CardTiles`]) with fewer than
/// `than_free` bytes free, the fullest such heap with room; no heap is made (LarpCity #5692).
/// For a chunk moved out of an emptier heap (`crate::sparse` `moves`): each move leaves the
/// heaps fuller where they were fuller, so the emptiest ones go back.
pub(crate) fn tiles_fuller(account: crate::hostmem::Pool, len: u64, than_free: u64) -> Option<Tiles> {
    if len == 0 || !len.is_multiple_of(STEP) {
        return None;
    }
    let kind = Kind::CardTiles;
    let (heap, number, at) = {
        let mut p = pool(kind as usize);
        let (_, i, at, n) = p
            .heaps
            .iter()
            .enumerate()
            .filter_map(|(i, h)| {
                let h = h.as_ref().filter(|h| h.free_bytes < than_free)?;
                let (&at, &n) = h.free.iter().find(|&(_, &n)| n >= len)?;
                Some((h.free_bytes, i, at, n))
            })
            .min_by_key(|&(free, i, ..)| (free, i))?;
        let h = p.heaps[i].as_mut()?;
        h.free.remove(&at);
        if n > len {
            h.free.insert(at + len, n - len);
        }
        h.free_bytes -= len;
        h.empty_since_ms = None;
        (h.heap.clone(), i, at)
    };
    crate::hostmem::piece(account, kind.place(), len);
    Some(Tiles { heap, number, at, len, kind, pool: account })
}

/// A piece of `len` bytes (whole 64 KiB tiles, at most the largest piece a buffer is cut from)
/// of a heap of `kind` for `pool`, with no buffer in it; `None` where it is larger or no heap
/// has room and none can be made.
pub(crate) fn tiles(device: &ID3D12Device, kind: Kind, pool: crate::hostmem::Pool, len: u64) -> Option<Tiles> {
    if len == 0 || !len.is_multiple_of(STEP) || len > most_bytes(kind) {
        return None;
    }
    let (heap, number, at) = take(device, kind, len, true)?;
    crate::hostmem::piece(pool, kind.place(), len);
    Some(Tiles { heap, number, at, len, kind, pool })
}

/// For the line of `crate::made`: buffers placed and given back since the
/// start, pieces lost, heaps held, heaps released since the start.
pub(crate) fn counts() -> [u64; 5] {
    let heaps: u64 = (0..POOLS.len())
        .map(|k| pool(k).heaps.iter().flatten().count() as u64)
        .sum();
    [
        COUNT[0].load(Ordering::Relaxed),
        COUNT[1].load(Ordering::Relaxed),
        COUNT[2].load(Ordering::Relaxed),
        heaps,
        COUNT[3].load(Ordering::Relaxed),
    ]
}

/// Releases GPU-local spares that have stayed empty between sweeps.
/// Allocation and removal use the same pool lock. Driver release happens
/// after unlocking, as in the normal retirement path.
pub(crate) fn trim_idle_card_spare(now_ms: u64) -> u64 {
    let mut total = 0u64;
    for kind in CARD_KINDS.map(|kind| kind as usize) {
        let released: Vec<Heap> = {
            let mut card = pool(kind);
            let mut out = Vec::new();
            for slot in card.heaps.iter_mut() {
                if slot
                    .as_ref()
                    .is_some_and(|heap| idle_card_spare(heap.empty(), heap.empty_since_ms, now_ms))
                    && let Some(heap) = slot.take()
                {
                    out.push(heap);
                }
            }
            out
        };
        for heap in released {
            let size = heap.size;
            total = total.saturating_add(size);
            release(heap.heap, kind, size);
        }
    }
    total
}

/// How full the card's heaps of each kind are: what comes and goes ([`Kind::Card`],
/// [`Kind::CardScratch`]), copies, geometry's chunks, ray tracing's chunks and what lasts
/// ([`Kind::CardLasting`]), each `[heaps, bytes held in pieces, bytes free, heaps under a
/// quarter held, bytes free in those]`. The last two are what the pieces left in them keep
/// from the card: memory no reclaim can give back.
pub(crate) fn card_occupancy() -> [[u64; 5]; 5] {
    let mut out = [[0u64; 5]; 5];
    for kind in CARD_KINDS {
        let o = &mut out[match kind {
            Kind::CardCopies | Kind::CardCopiesTight => 1,
            Kind::CardTiles => 2,
            Kind::CardTilesFixed => 3,
            Kind::CardLasting => 4,
            _ => 0,
        }];
        let pool = pool(kind as usize);
        for h in pool.heaps.iter().flatten() {
            let held = h.usable - h.free_bytes;
            o[0] += 1;
            o[1] += held;
            o[2] += h.free_bytes;
            if held > 0 && held < h.usable / 4 {
                o[3] += 1;
                o[4] += h.free_bytes;
            }
        }
    }
    out
}

fn idle_card_spare(empty: bool, empty_since_ms: Option<u64>, now_ms: u64) -> bool {
    empty && empty_since_ms.is_some_and(|since| now_ms.saturating_sub(since) >= 5_000)
}

#[test]
fn reserved_buffers_chunks_have_card_heaps_of_their_own() {
    for kind in [Kind::CardTiles, Kind::CardTilesFixed] {
        assert!(kind.on_card() && on_card(kind as usize) && CARD_KINDS.contains(&kind));
        assert!(!kind.tight());
    }
    // A geometry chunk (4 MiB) fits a tiles heap; positions (1 MiB) and structures (64 KiB)
    // a fixed one; every heap a whole number of chunks.
    assert!(most_bytes(Kind::CardTiles) >= 4 << 20 && heap_bytes(Kind::CardTiles) % (4 << 20) == 0);
    assert!(most_bytes(Kind::CardTilesFixed) >= 1 << 20 && heap_bytes(Kind::CardTilesFixed) % (1 << 20) == 0);
    assert_eq!(KINDS, 10);
}

#[test]
fn lasting_buffers_have_card_heaps_of_their_own() {
    // Ray tracing's prebuilt structures' slabs (4 MiB) fit whole, four to a heap, apart from
    // the short-lived kind's heaps; placed as any card buffer, never tight.
    let kind = Kind::CardLasting;
    assert!(kind.on_card() && on_card(kind as usize) && CARD_KINDS.contains(&kind) && !kind.tight());
    assert!(kind.place() == crate::hostmem::Place::Card);
    assert_eq!(heap_bytes(kind), 16 << 20);
    assert_eq!(most_bytes(kind), 16 << 20);
    assert_eq!(heap_bytes(kind) % (4 << 20), 0);
    assert_eq!(POOLS.len(), kind as usize + 1);
}

#[test]
fn card_spare_must_remain_empty_for_five_seconds() {
    assert!(!idle_card_spare(true, None, 20_000));
    assert!(!idle_card_spare(true, Some(10_000), 14_999));
    assert!(idle_card_spare(true, Some(10_000), 15_000));
    assert!(!idle_card_spare(false, Some(10_000), 20_000));
}

/// Releases every empty heap across all buffer pools instead of retaining one
/// spare empty heap per kind (used under DXGI over-budget VRAM pressure):
/// `[(count, bytes) on the card, (count, bytes) in the PC's memory]`.
///
/// 1.3.14.kangaroo: the two apart. The over-budget reclaim's line said the
/// sum as "empty buffer heaps": in the 1.3.12 run each minute's "1 / 128 MB"
/// was an upload heap (card heaps are 32 MiB there), which frees nothing of
/// the card's.
pub(crate) fn trim_empty() -> [(usize, u64); 2] {
    let mut released = Vec::new();
    {
        // #1795: one lock per kind, taken in turn.
        for kind in 0..POOLS.len() {
            let mut pool = pool(kind);
            let place = if on_card(kind) {
                crate::hostmem::Place::Card
            } else {
                crate::hostmem::Place::Pc
            };
            for slot in &mut pool.heaps {
                if slot.as_ref().is_some_and(Heap::empty)
                    && let Some(h) = slot.take()
                {
                    released.push((place, h));
                }
            }
        }
    }
    let mut out = [(0usize, 0u64); 2];
    for (place, h) in released {
        let o = &mut out[usize::from(place != crate::hostmem::Place::Card)];
        o.0 += 1;
        o.1 += h.size;
        crate::hostmem::heap_of_pieces_gone(place, h.size);
        COUNT[3].fetch_add(1, Ordering::Relaxed);
        drop(h);
    }
    out
}

#[cfg(test)]
mod trim_tests {
    use super::trim_empty;

    /// 1.3.14: the copies' heaps are the card's, sized as its, apart in their own pool.
    #[test]
    fn copies_heaps_are_card_heaps_of_their_own() {
        use super::{Kind, POOLS, card_occupancy, heap_bytes, most_bytes, on_card};
        assert!(Kind::CardCopies.on_card() && Kind::Card.on_card());
        assert!(!Kind::Upload.on_card() && !Kind::ReadBack.on_card() && !Kind::Shared.on_card());
        assert!(Kind::CardCopies.place() == crate::hostmem::Place::Card);
        assert!(on_card(Kind::CardCopies as usize) && !on_card(Kind::Shared as usize));
        assert_eq!(heap_bytes(Kind::CardCopies), heap_bytes(Kind::Card));
        assert_eq!(most_bytes(Kind::CardCopies), most_bytes(Kind::Card));
        assert_eq!(POOLS.len(), Kind::CardLasting as usize + 1);
        assert!(Kind::CardScratch.on_card() && on_card(Kind::CardScratch as usize));
        assert_eq!(heap_bytes(Kind::CardScratch), heap_bytes(Kind::Card));
        // (Other tests of this program may have made copies: they fill the
        // copies' pool, the second here, and no other.)
        let mut pools = card_occupancy();
        pools[1] = [0; 5];
        assert_eq!(pools, [[0; 5]; 5]);
    }

    #[test]
    fn trim_empty_is_safe_on_empty_pools() {
        assert_eq!(trim_empty(), [(0, 0), (0, 0)]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placed_len_handles_bounds_and_u64_max_without_overflow() {
        assert_eq!(placed_len_for(0, MOST), Some(STEP));
        assert_eq!(placed_len_for(1, MOST), Some(STEP));
        assert_eq!(placed_len_for(STEP, MOST), Some(STEP));
        assert_eq!(placed_len_for(STEP + 1, MOST), Some(2 * STEP));
        assert_eq!(placed_len_for(MOST, MOST), Some(MOST));
        assert_eq!(placed_len_for(MOST + 1, MOST), None);
        assert_eq!(placed_len_for(u64::MAX - 1, MOST), None);
        assert_eq!(placed_len_for(u64::MAX, MOST), None);
    }

    #[test]
    fn card_heap_mb_parser_and_vram_defaults() {
        for raw in [None, Some(""), Some("   "), Some("0"), Some("bogus"), Some("-32")] {
            assert_eq!(parse_card_heap_mb(raw), (HEAP, MOST, false));
        }
        assert_eq!(parse_card_heap_mb(Some("8")), (16 << 20, 8 << 20, true));
        assert_eq!(parse_card_heap_mb(Some("16")), (16 << 20, 8 << 20, true));
        assert_eq!(parse_card_heap_mb(Some(" 32 ")), (32 << 20, 16 << 20, true));
        assert_eq!(parse_card_heap_mb(Some("64")), (64 << 20, 32 << 20, true));
        assert_eq!(parse_card_heap_mb(Some("128")), (128 << 20, 32 << 20, true));
        assert_eq!(parse_card_heap_mb(Some("256")), (128 << 20, 32 << 20, true));
        assert_eq!(default_card_heap_for(6 << 30), (32 << 20, 16 << 20));
        assert_eq!(default_card_heap_for(12 << 30), (32 << 20, 16 << 20));
        assert_eq!(default_card_heap_for(11_943 << 20), (32 << 20, 16 << 20));
        assert_eq!(default_card_heap_for(8 << 30), (32 << 20, 16 << 20));
        assert_eq!(default_card_heap_for(13 << 30), (64 << 20, MOST));
        assert_eq!(default_card_heap_for(16 << 30), (HEAP, MOST));
        assert_eq!(default_card_heap_for(0), (HEAP, MOST));
    }

    #[test]
    fn out_of_memory_allows_one_retry_per_cooldown_until_recovered() {
        const OOM: Option<HRESULT> = Some(HRESULT(crate::object::E_OUTOFMEMORY));
        let unexpected = || panic!("clock should not be queried");
        let start = Instant::now();
        let mut creation = HeapCreation::Ready(0);
        let attempt = creation.begin(unexpected).unwrap();
        assert_eq!(creation.begin(unexpected), Some(attempt));
        assert_eq!(creation.failed(attempt, OOM, || start), Some(CreationNotice::OutOfMemory));
        let due = start + HEAP_RETRY_DELAY;
        assert_eq!(creation.begin(|| due - Duration::from_millis(1)), None);
        let retry = creation.begin(|| due).unwrap();
        assert_eq!(creation.begin(unexpected), None);
        assert!(creation.succeeded(retry));
        assert_eq!(creation.begin(unexpected), Some(retry));
    }

    #[test]
    fn permanent_failure_disables_kind_over_outstanding_retry() {
        let unexpected = || panic!("clock should not be queried");
        let mut creation = HeapCreation::Ready(0);
        let attempt = creation.begin(unexpected).unwrap();
        assert_eq!(
            creation.failed(attempt, Some(HRESULT(crate::object::E_INVALIDARG)), unexpected),
            Some(CreationNotice::Refused)
        );
        assert!(creation.is_refused());
        assert_eq!(creation.begin(unexpected), None);
    }

    #[test]
    fn pool_slots_occupy_distinct_cache_lines() {
        for i in 0..POOLS.len() {
            let addr = std::ptr::from_ref(&POOLS[i]) as usize;
            assert_eq!(addr % 64, 0);
            if i > 0 {
                let prev = std::ptr::from_ref(&POOLS[i - 1]) as usize;
                assert!(addr - prev >= 64);
            }
        }
    }
}

#[cfg(test)]
mod ahead_tests {
    use super::*;

    /// Upload heaps only, with the switch and its thread, above the RAM floor, up to the cap.
    #[test]
    fn empty_upload_heaps_are_kept_up_to_the_cap() {
        let up = Kind::Upload as usize;
        assert!(keeps_empty(up, true, UPLOAD_KEEP, true));
        assert!(!keeps_empty(up, true, UPLOAD_KEEP + 1, true));
        assert!(!keeps_empty(up, false, 1, true));
        assert!(!keeps_empty(up, true, 1, false));
        for kind in [Kind::Card, Kind::ReadBack, Kind::Shared, Kind::CardCopies] {
            assert!(!keeps_empty(kind as usize, true, 1, true));
        }
    }

    /// A non-OOM failure disables the kind; OOM cools down and stays retryable.
    #[test]
    fn only_a_permanent_refusal_disables_the_kind() {
        let mut pool = Pool { heaps: Vec::new(), creation: HeapCreation::Ready(0) };
        let attempt = pool.creation.begin(Instant::now).unwrap();
        assert_eq!(
            pool.creation.failed(attempt, Some(HRESULT(crate::object::E_OUTOFMEMORY)), Instant::now),
            Some(CreationNotice::OutOfMemory)
        );
        assert!(!pool.creation.is_refused());
        let after = Instant::now() + HEAP_RETRY_DELAY;
        let retry = pool.creation.begin(|| after).unwrap();
        assert_eq!(
            pool.creation.failed(retry, Some(HRESULT(crate::object::E_INVALIDARG)), Instant::now),
            Some(CreationNotice::Refused)
        );
        assert!(pool.creation.is_refused());
    }

    /// The slots count the heaps being released as well as those waiting.
    #[test]
    fn handed_heaps_are_bounded_with_those_being_released() {
        let mut h = Handed { queue: Vec::new(), releasing: HANDED_MOST - 1 };
        assert!(has_slot(&h));
        h.releasing = HANDED_MOST;
        assert!(!has_slot(&h));
    }
}

#[cfg(test)]
mod tight_tests {
    use super::*;

    #[test]
    fn tight_copies_are_card_heaps_of_their_own() {
        assert!(Kind::CardCopiesTight.on_card() && on_card(Kind::CardCopiesTight as usize));
        assert!(Kind::CardCopiesTight.tight());
        assert!(!Kind::Card.tight() && !Kind::CardCopies.tight() && !Kind::CardScratch.tight());
        assert!(CARD_KINDS.contains(&Kind::CardCopiesTight));
        assert_eq!(heap_bytes(Kind::CardCopiesTight), heap_bytes(Kind::Card));
    }

    #[test]
    fn a_tight_heap_keeps_its_guard_and_others_none() {
        assert_eq!(usable_bytes(Kind::CardCopiesTight, 32 << 20), (32 << 20) - TIGHT_GUARD);
        assert_eq!(usable_bytes(Kind::CardCopies, 32 << 20), 32 << 20);
        assert_eq!(usable_bytes(Kind::CardCopiesTight, 1), 0);
        // The largest piece always fits a usable heap.
        for heap_mb in [16u64, 32, 128] {
            let most = (32u64 << 20).min((heap_mb << 20) / 2);
            assert!(most <= usable_bytes(Kind::CardCopiesTight, heap_mb << 20));
        }
    }

    #[test]
    fn tight_pieces_are_on_256_bytes_and_cover_the_host_size() {
        // The RTX 5070's answers (1.3.27 probe): 1,000 -> 1,024 on 128; 18,000 -> 18,048 on 128.
        assert_eq!(tight_len_for(1_000, 1_024, 128, 16 << 20), Some(1_024));
        assert_eq!(tight_len_for(18_000, 18_048, 128, 16 << 20), Some(18_176));
        assert_eq!(tight_len_for(256, 256, 256, 16 << 20), Some(256));
        // A host size under the width still covers the width.
        assert_eq!(tight_len_for(1_000, 8, 8, 16 << 20), Some(1_024));
        for (w, s, a) in [(1u64, 8u64, 8u64), (4_097, 4_224, 128), (65_536, 65_536, 256)] {
            let len = tight_len_for(w, s, a, 16 << 20).unwrap();
            assert!(len.is_multiple_of(TIGHT_STEP) && len >= w && len >= s);
        }
    }

    #[test]
    fn a_host_answer_tight_pieces_cannot_hold_is_refused() {
        assert_eq!(tight_len_for(1_000, 1_024, 512, 16 << 20), None);
        assert_eq!(tight_len_for(1_000, 65_536, 65_536, 16 << 20), None);
        assert_eq!(tight_len_for(1_000, u64::MAX, 128, 16 << 20), None);
        assert_eq!(tight_len_for(1_000, 1_024, 0, 16 << 20), None);
        assert_eq!(tight_len_for(1_000, 1_024, 96, 16 << 20), None);
        assert_eq!(tight_len_for(17 << 20, 17 << 20, 128, 16 << 20), None);
    }

    #[test]
    fn select_idle_upload_indices_keeps_warm_spares_and_oldest_first() {
        let empty = [
            (0, Some(10_000)), // age 20s
            (1, Some(25_000)), // age 5s (too fresh)
            (2, Some(5_000)),  // age 25s (oldest)
            (3, Some(12_000)), // age 18s
            (4, None),         // no timestamp
        ];
        // Keep 2 warm spares -> at most 3 excess, 3 are >= 15s old -> picks oldest 3 in order.
        assert_eq!(select_idle_upload_indices(&empty, 30_000, 15_000, 2), vec![2, 0, 3]);
        // Keep 4 -> at most 1 excess -> picks only the single oldest idle heap.
        assert_eq!(select_idle_upload_indices(&empty, 30_000, 15_000, 4), vec![2]);
        // Keep >= len -> releases none.
        assert!(select_idle_upload_indices(&empty, 30_000, 15_000, 5).is_empty());
    }
}
