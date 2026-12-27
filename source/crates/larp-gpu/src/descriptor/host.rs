//! Host descriptor heaps behind the title's shader-visible heaps (decision
//! 0007, step 3). A view heap holds the title's slots in the title's order
//! (slot `i` made from what the title wrote at slot `i`, when it writes it:
//! view creation and descriptor copies), for the indices shaders compute
//! into the heap; then the slots of the lists a draw's view tables are read
//! through (`crate::draw`, `table_lists`): a null slot, the single slots lists and root views take, and the
//! staged views (`super::stage`). A sampler heap holds the title's samplers
//! in the title's order, made again when a draw reads one through a table
//! and finds the slot changed.

use std::sync::Mutex;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use super::{VIEW_TAG, View, view_at};
use crate::host::host;

mod stripes;
use stripes::Stripes;

#[repr(align(64))]
struct MadeStripe(Mutex<()>);

/// Number of cache-line-isolated reader slots for [`SamplerSync`]. Recording
/// threads each pin one slot in TLS so shared fast-path sampler reads never
/// bounce an atomic counter across cores.
const SAMPLER_READER_SLOTS: usize = 64;

#[repr(align(64))]
struct ReaderSlot(std::sync::atomic::AtomicU32);

/// Reader/writer exclusion protocol for sampler heaps (`HostHeap::sampler`):
/// readers hold a [`SamplerReadGuard`] spanning descriptor validation and the
/// draw/dispatch consumption window, while writers wait for active readers to
/// exit before mutating host descriptor slots (`CreateSampler` / `null_sampler`).
pub(crate) struct SamplerSync {
    writers_active: std::sync::atomic::AtomicU32,
    readers: Box<[ReaderSlot]>,
    quiesce: Mutex<()>,
    wake: std::sync::Condvar,
}

impl SamplerSync {
    pub(crate) fn new() -> std::sync::Arc<Self> {
        let readers = (0..SAMPLER_READER_SLOTS)
            .map(|_| ReaderSlot(std::sync::atomic::AtomicU32::new(0)))
            .collect();
        std::sync::Arc::new(Self {
            writers_active: std::sync::atomic::AtomicU32::new(0),
            readers,
            quiesce: Mutex::new(()),
            wake: std::sync::Condvar::new(),
        })
    }

    #[cfg_attr(feature = "diagnostics", allow(dead_code))]
    #[inline]
    fn reader_slot() -> usize {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT_SLOT: AtomicUsize = AtomicUsize::new(0);
        std::thread_local! {
            static READER_SLOT: usize = NEXT_SLOT.fetch_add(1, Ordering::Relaxed) % SAMPLER_READER_SLOTS;
        }
        READER_SLOT.with(|&s| s)
    }

    #[cfg_attr(feature = "diagnostics", allow(dead_code))]
    pub(crate) fn read(self: &std::sync::Arc<Self>) -> SamplerReadGuard {
        use std::sync::atomic::Ordering;
        let slot_idx = Self::reader_slot();
        loop {
            if self.writers_active.load(Ordering::Acquire) != 0 {
                let mut g = self.quiesce.lock().unwrap_or_else(|e| e.into_inner());
                while self.writers_active.load(Ordering::Acquire) != 0 {
                    g = self.wake.wait(g).unwrap_or_else(|e| e.into_inner());
                }
            }
            // Dekker/SeqCst handshake: announce this thread's active reader count
            // before observing `writers_active`. Any writer incrementing `writers_active`
            // in total order either precedes our check (causing us to retract and wait)
            // or sees our incremented slot count and waits for `SamplerReadGuard` drop.
            self.readers[slot_idx].0.fetch_add(1, Ordering::SeqCst);
            if self.writers_active.load(Ordering::SeqCst) == 0 {
                return SamplerReadGuard { sync: std::sync::Arc::clone(self), slot_idx };
            }
            self.readers[slot_idx].0.fetch_sub(1, Ordering::SeqCst);
        }
    }

    /// Non-blocking [`SamplerSync::read`]: acquires a reader guard immediately when no
    /// writer is active, or retracts cleanly and returns `None` without blocking. Used
    /// when a thread already holds another heap's guard so two heaps never block in a cycle.
    #[cfg_attr(feature = "diagnostics", allow(dead_code))]
    pub(crate) fn try_read(self: &std::sync::Arc<Self>) -> Option<SamplerReadGuard> {
        use std::sync::atomic::Ordering;
        if self.writers_active.load(Ordering::Acquire) != 0 {
            return None;
        }
        let slot_idx = Self::reader_slot();
        self.readers[slot_idx].0.fetch_add(1, Ordering::SeqCst);
        if self.writers_active.load(Ordering::SeqCst) == 0 {
            Some(SamplerReadGuard { sync: std::sync::Arc::clone(self), slot_idx })
        } else {
            self.readers[slot_idx].0.fetch_sub(1, Ordering::SeqCst);
            None
        }
    }

    pub(crate) fn begin_write(&self) -> SamplerWriteGuard<'_> {
        use std::sync::atomic::Ordering;
        self.writers_active.fetch_add(1, Ordering::SeqCst);
        let mut waited = false;
        let mut spins = 0u32;
        for slot in self.readers.iter() {
            while slot.0.load(Ordering::SeqCst) != 0 {
                waited = true;
                spins = spins.wrapping_add(1);
                if spins & 255 == 0 {
                    std::thread::yield_now();
                } else {
                    std::hint::spin_loop();
                }
            }
        }
        SamplerWriteGuard { sync: self, waited }
    }

    #[cfg(test)]
    pub(crate) fn writers_active_count(&self) -> u32 {
        self.writers_active.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// Active reader guard for a sampler [`HostHeap`]; prevents concurrent
/// `HostHeap::mirror` writers from mutating sampler slots until dropped.
pub(crate) struct SamplerReadGuard {
    sync: std::sync::Arc<SamplerSync>,
    slot_idx: usize,
}

impl SamplerReadGuard {
    #[inline]
    fn belongs_to(&self, sync: &std::sync::Arc<SamplerSync>) -> bool {
        std::sync::Arc::ptr_eq(&self.sync, sync)
    }
}

impl Drop for SamplerReadGuard {
    fn drop(&mut self) {
        self.sync.readers[self.slot_idx]
            .0
            .fetch_sub(1, std::sync::atomic::Ordering::Release);
    }
}

pub(crate) struct SamplerWriteGuard<'a> {
    sync: &'a SamplerSync,
    pub(crate) waited: bool,
}

impl Drop for SamplerWriteGuard<'_> {
    fn drop(&mut self) {
        let _g = self.sync.quiesce.lock().unwrap_or_else(|e| e.into_inner());
        if self.sync.writers_active.fetch_sub(1, std::sync::atomic::Ordering::Release) == 1 {
            self.sync.wake.notify_all();
        }
    }
}

/// Compact tag for the null descriptor kind currently resident in a title slot
/// (`0` = non-null or texture-specific null, `1` = null CBV, `2` = null buffer
/// SRV, `3` = null typed buffer UAV of unsigned channels, `4` = default null
/// 2D SRV, `5` = null raw buffer UAV, `6` = null typed buffer UAV of float
/// channels).
const NULL_KIND_OTHER: u8 = 0;
const NULL_KIND_CBV: u8 = 1;
const NULL_KIND_BUF_SRV: u8 = 2;
const NULL_KIND_BUF_UAV: u8 = 3;
const NULL_KIND_DEFAULT_SRV: u8 = 4;
const NULL_KIND_BUF_UAV_RAW: u8 = 5;
const NULL_KIND_BUF_UAV_FLOAT: u8 = 6;
// Keep texture shape in the existing byte per slot; the usual descriptor
// descriptions and creation helpers still define the host-side layout.
const NULL_TEXTURE_SRV: u8 = 0x10;
const NULL_TEXTURE_UAV_UINT: u8 = 0x20;
const NULL_TEXTURE_UAV_FLOAT: u8 = 0x30;

fn retired_null_kind(view: &View, kept: Option<&ID3D12Resource>) -> u8 {
    let kind = null_kind_for(view);
    if kind != NULL_KIND_OTHER {
        return kind;
    }
    match view {
        View::Shader(_, Some(desc)) => texture_srv_null(desc[1]),
        View::Placed(false, _, desc) => texture_srv_null(desc[1]),
        View::Unordered(_, _, Some(desc)) => texture_uav_null(desc[1], unordered_format(view)),
        View::Placed(true, _, desc) => texture_uav_null(desc[1], unordered_format(view)),
        View::Shader(_, None) | View::Unordered(_, _, None) => {
            let Some(kept) = kept else { return NULL_KIND_DEFAULT_SRV };
            // SAFETY: the slot builder still owns its native resource.
            let desc = unsafe { kept.GetDesc() };
            let array = desc.DepthOrArraySize > 1;
            if matches!(view, View::Shader(..)) {
                texture_srv_null(match (desc.Dimension, array, desc.SampleDesc.Count > 1) {
                    (D3D12_RESOURCE_DIMENSION_TEXTURE1D, false, _) => 2,
                    (D3D12_RESOURCE_DIMENSION_TEXTURE1D, true, _) => 3,
                    (D3D12_RESOURCE_DIMENSION_TEXTURE2D, false, false) => 4,
                    (D3D12_RESOURCE_DIMENSION_TEXTURE2D, true, false) => 5,
                    (D3D12_RESOURCE_DIMENSION_TEXTURE2D, false, true) => 6,
                    (D3D12_RESOURCE_DIMENSION_TEXTURE2D, true, true) => 7,
                    (D3D12_RESOURCE_DIMENSION_TEXTURE3D, _, _) => 8,
                    _ => 0,
                })
            } else {
                let dimension = match (desc.Dimension, array) {
                    (D3D12_RESOURCE_DIMENSION_TEXTURE1D, false) => 2,
                    (D3D12_RESOURCE_DIMENSION_TEXTURE1D, true) => 3,
                    (D3D12_RESOURCE_DIMENSION_TEXTURE2D, false) => 4,
                    (D3D12_RESOURCE_DIMENSION_TEXTURE2D, true) => 5,
                    (D3D12_RESOURCE_DIMENSION_TEXTURE3D, _) => 8,
                    _ => 0,
                };
                texture_uav_null(dimension, Some(desc.Format.0 as u32))
            }
        }
        _ => NULL_KIND_DEFAULT_SRV,
    }
}

fn texture_srv_null(dimension: u32) -> u8 {
    if (2..=10).contains(&dimension) { NULL_TEXTURE_SRV | dimension as u8 } else { NULL_KIND_DEFAULT_SRV }
}

fn texture_uav_null(dimension: u32, format: Option<u32>) -> u8 {
    let dimension = if matches!(dimension, 2 | 3 | 4 | 5 | 8) { dimension as u8 } else { 4 };
    let base = if null_uav_format(format) == DXGI_FORMAT_R32_FLOAT { NULL_TEXTURE_UAV_FLOAT } else { NULL_TEXTURE_UAV_UINT };
    base | dimension
}

fn retired_texture_uav_desc(kind: u8) -> Option<D3D12_UNORDERED_ACCESS_VIEW_DESC> {
    let format = match kind & 0xf0 {
        NULL_TEXTURE_UAV_FLOAT => DXGI_FORMAT_R32_FLOAT,
        NULL_TEXTURE_UAV_UINT => DXGI_FORMAT_R32_UINT,
        _ => return None,
    };
    let mut desc = null_uav_desc(Some(u32::from(kind & 0xf)), None);
    desc.Format = format;
    Some(desc)
}

#[test]
fn ended_texture_nulls_keep_srv_dimensions_and_uav_channel_class() {
    for dimension in 2..=10 {
        let mut words = [0; 10];
        words[1] = dimension;
        let kind = retired_null_kind(&View::Shader(0, Some(words)), None);
        assert_eq!(kind, NULL_TEXTURE_SRV | dimension as u8);
        assert_eq!(null_like_desc(&words).unwrap().ViewDimension.0 as u32, dimension);
    }
    for dimension in [2, 3, 4, 5, 8] {
        let mut words = [0; 10];
        words[1] = dimension;
        words[0] = DXGI_FORMAT_R32_FLOAT.0 as u32;
        let float = retired_texture_uav_desc(retired_null_kind(&View::Unordered(0, 0, Some(words)), None)).unwrap();
        assert_eq!(float.ViewDimension.0 as u32, dimension);
        assert_eq!(float.Format, DXGI_FORMAT_R32_FLOAT);
        words[0] = DXGI_FORMAT_R32_UINT.0 as u32;
        let uint = retired_texture_uav_desc(retired_null_kind(&View::Unordered(0, 0, Some(words)), None)).unwrap();
        assert_eq!(uint.ViewDimension.0 as u32, dimension);
        assert_eq!(uint.Format, DXGI_FORMAT_R32_UINT);
    }
}

fn null_kind_for(view: &View) -> u8 {
    let is_buffer = |r: &usize| crate::resource::buffer_bytes(*r as crate::object::This).is_some();
    match view {
        View::Constant(..) => NULL_KIND_CBV,
        View::Placed(false, resource, _) if resource[0] == 1 => NULL_KIND_BUF_SRV,
        View::Shader(r, desc) if is_buffer(r) || desc.is_some_and(|d| d[1] == 1) => NULL_KIND_BUF_SRV,
        View::Placed(true, resource, _) if resource[0] == 1 => null_kind_buf_uav(view),
        View::Unordered(r, _, desc) if is_buffer(r) || desc.is_some_and(|d| d[1] == 1) => null_kind_buf_uav(view),
        _ => NULL_KIND_OTHER,
    }
}

/// The null kind of a null unordered buffer view: a raw one, a typed one of
/// float channels and a typed one of unsigned channels are different nulls
/// (`null_uav_buffer_desc`).
fn null_kind_buf_uav(view: &View) -> u8 {
    if null_uav_buffer_raw(view) {
        NULL_KIND_BUF_UAV_RAW
    } else if null_uav_format(unordered_format(view)) == DXGI_FORMAT_R32_FLOAT {
        NULL_KIND_BUF_UAV_FLOAT
    } else {
        NULL_KIND_BUF_UAV
    }
}

pub(crate) struct HostHeap {
    pub(crate) heap: Option<ID3D12DescriptorHeap>,
    cpu: usize,
    /// The heap's first shader-visible handle (`GetGPUDescriptorHandleForHeapStart`).
    gpu: u64,
    step: u32,
    /// Slots mirroring the title's.
    count: u32,
    /// Dynamic slots from `dynamic_base` on: [`SINGLES`] in view heaps,
    /// none in sampler heaps.
    dynamic: u32,
    /// The first dynamic slot: the slot after the null slot that ends the
    /// title's ([`HostHeap::title_null`]).
    dynamic_base: u32,
    sampler: bool,
    /// View heaps: the title memory the raw view at the first dynamic slot
    /// shows, its first address and its end (both 0: no view), and under
    /// the lock whether its making was tried ([`HostHeap::heap_view`]).
    heap_view: ([std::sync::atomic::AtomicU64; 2], Mutex<bool>),
    /// The record (view index and generation) each slot was last made from
    /// ([`HostHeap::make_from`]). Protected per slot by the heap's fixed stripe mapping
    /// so all 8 recording threads do not serialize on one global mutex.
    stripes: Stripes,
    made_locks: Box<[MadeStripe]>,
    made: Box<[std::sync::atomic::AtomicU64]>,
    /// Reverse index from `VIEWS` table entry index (`key as u32`) to the
    /// shader-visible `(slot_index, key)` pairs written from that entry, so
    /// [`HostHeap::unmake_ended_views`] runs in O(ended) via `ENDED` instead
    /// of scanning every slot in `self.made`.
    by_table_entry: Mutex<std::collections::HashMap<u32, Vec<(u32, u64)>>>,
    /// Reader/writer synchronization for lock-free sampler hit checks (None on view heaps).
    sampler_sync: Option<std::sync::Arc<SamplerSync>>,
    /// Deduplicated `(slot_index, expected_key)` pairs whose view has ended
    /// but whose unmake was deferred because `texevents::linger_over` was
    /// false. Drained on every subsequent safe sweep even with no new `ENDED`
    /// activity.
    deferred_ended: Mutex<Vec<(u32, u64)>>,
    /// Per-slot null descriptor kind (protected by the same stripe)
    /// so repeated `By::Write` buffer views skip redundant `null_for` driver calls.
    null_kind: Box<[std::sync::atomic::AtomicU8]>,
    /// The null kind of the view each slot was last made of
    /// ([`normalized_null_kind`]), kept at its making (#905): once the
    /// view's table entry ends (`descriptor::forget`) the view itself can
    /// no longer be read, and [`HostHeap::unmake`] still owes the slot a
    /// null of the kind the title binds it as.
    view_null_kind: Box<[std::sync::atomic::AtomicU8]>,
    /// The host resource each slot views, held while the slot does: shaders
    /// index heaps directly, so a slot the title has not rewritten since it
    /// released the resource may still be read, and a freed host resource
    /// read there is a GPU page fault (the console reads stale memory).
    kept: std::sync::Arc<Vec<Mutex<Option<ID3D12Resource>>>>,
    /// Live count of dynamic slots (`index >= dynamic_base`) currently holding
    /// `Some(_)` in `kept`. Updated under each slot's mutex (or when `give_back`
    /// drains taken slots), so `HostHeap::release()` can skip the per-slot mutex
    /// loop whenever no dynamic slot currently holds a kept resource, and
    /// re-engage the fast path as soon as those slots are drained or cleared.
    dynamic_kept: std::sync::atomic::AtomicUsize,
    /// Where the search for free dynamic slots starts, and which are taken
    /// (by lists not yet reset).
    next: Mutex<(u32, Vec<u64>)>,
    /// How many dynamic slots are free (changed under `next`'s lock): with
    /// fewer than a taker needs, the search is not made.
    free: std::sync::atomic::AtomicU32,
    /// The shortest run that found no free slots since slots were last
    /// given back (changed under `next`'s lock; `u32::MAX`: none). Until
    /// something is given back the free runs only shrink, so a run of that
    /// length or longer is refused without the search, which walks the
    /// whole ring under the lock every taker needs. (A free run that lies
    /// across the place the search starts from is seen by neither.)
    too_long: std::sync::atomic::AtomicU32,
    /// View heaps: the bytes per element of the buffer view at each title
    /// slot, for shaders that pick a buffer by an index they compute
    /// (`larp_shader::emit::SLOT_STRIDES`): an upload buffer of
    /// `SLOT_STRIDES_COUNT` dwords, its GPU address and its mapping.
    strides: Option<(ID3D12Resource, u64, usize)>,
    /// Shadow copy of `strides` in normal RAM so no-op writes skip touching
    /// write-combined GPU memory (avoiding PCIe WC buffer flushes on subsequent locks).
    strides_held: Box<[std::sync::atomic::AtomicU32]>,
    /// View heaps: the bytes (0, 4, 8 or 12) by which the raw buffer view
    /// at each host slot begins before the console's view it was made from
    /// (`larp_shader::emit::SLOT_SHIFTS`; 0 for any other view), written
    /// with the slot's descriptor ([`HostHeap::set_shift`]): as the
    /// stride table, `SLOT_STRIDES_COUNT` dwords, its GPU address and its
    /// mapping ([`Shifts`], which owns the backing buffer so clones such as
    /// `stage::REGION` never outlive its mapping). Every slot of the heap lies
    /// below that count.
    shifts: Option<(u64, std::sync::Arc<Shifts>)>,
    /// Title slots holding buffer views, one bit per slot (#888: once a
    /// locked set beside this bit set). Such a view gets its host slot (and
    /// its memory a host copy) only when something reads it: a draw through
    /// a table, or [`HostHeap::buffer_slots`] for shaders that pick buffers
    /// from the whole heap.
    is_buffer: Box<[std::sync::atomic::AtomicU64]>,
    /// Of those and of the slots that left the set: the ones written since
    /// [`HostHeap::buffer_changes`] last took them, one bit per slot.
    changed: Box<[std::sync::atomic::AtomicU64]>,
    /// Diagnostics: per slot (the title's, then the dynamic ones), why the
    /// placed texture view it was last made from reads nothing
    /// (`crate::nullviews`; 0: it reads its texture, or is no such view).
    #[cfg(feature = "diagnostics")]
    null_why: Vec<std::sync::atomic::AtomicU8>,
}

/// The key in `made` of a slot that shows a view made from its record while
/// that record names another texture now ([`HostHeap::make_from`]): a key
/// no record has (generation 0, which no record of a table entry carries
/// and no record of another kind can: their generations carry the kind's
/// bits), and not 0, which is a slot that shows nothing.
const REMADE_AWAY: u64 = u32::MAX as u64;

/// Who makes a title slot's host slot ([`HostHeap::mirror_by`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum By {
    /// The title's write of the slot's record (a device call that makes or
    /// copies a view), on the thread that writes.
    Write,
    /// A draw that reads the slot through a table, or a pass for one.
    Draw,
    /// A submission's drain, after the fills it sends ahead of its lists
    /// (`super::mirror_now`).
    Drain,
    /// A thread of the layer's, before the submission whose drain will look
    /// at the slot too (`crate::slotsahead`): only a view of the texture
    /// registry, and only one it can show at once.
    Ahead,
}

/// Whether `view` is of a texture the title may fill itself: a texture it
/// placed in memory, or a texture object.
pub(crate) fn is_texture_view(view: &View) -> bool {
    match view {
        View::Placed(false, resource, _) => resource[0] != 1,
        View::Shader(r, _) => crate::resource::buffer_bytes(*r as crate::object::This).is_none(),
        _ => false,
    }
}

/// Buffer views left null because the host would refuse them
/// ([`buffer_view_ok`]), since the start.
pub(crate) static REFUSED_VIEWS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Whether the host device is gone, and why (the first time it is asked
/// after that): for passes that make many views, to name the one that did
/// it.
pub(crate) fn device_removed() -> Option<String> {
    let host = host()?;
    // SAFETY: a plain query.
    let reason = unsafe { host.device.GetDeviceRemovedReason() };
    reason.err().map(|e| e.to_string())
}

/// Writes of title view-heap slots with a placed texture view and with a
/// view of a texture object, since the start (diagnostic counts).
pub(crate) static PLACED_TEXTURE_SLOTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub(crate) static OBJECT_TEXTURE_SLOTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Slots of a view heap the title gave back to its pool
/// ([`HostHeap::buffer_slot_freed`]), and those of them that held a buffer
/// view, since the last frame-rate line.
pub(crate) static FREED_SLOTS: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// Bytes per element of a buffer view, as the console's descriptor holds
/// them for indexed reads (structured: the stride; raw: 1, the index is the
/// byte; typed: the format's); `None` if `view` is not a buffer view.
fn view_stride(view: &View) -> Option<u32> {
    let (stride, raw, format) = view_elements(view)?;
    Some(if stride > 0 {
        stride
    } else if raw {
        1
    } else {
        crate::resource::element(format).map_or(0, |(bytes, _)| bytes as u32)
    })
}

/// What else the table of strides says of a typed buffer view of an integer
/// format (`larp_shader::emit::VIEW_INTEGER`, `VIEW_SIGNED`), OR'ed into
/// the stride; 0 for any other view. (VIctory 4243a96a, by cool_fox
/// 9a6c829d6.)
fn view_kind(view: &View) -> u32 {
    use larp_shader::emit::{VIEW_INTEGER, VIEW_SIGNED};
    match view_elements(view) {
        // R32G32B32A32, R32G32B32, R16G16B16A16, R32G32, R10G10B10A2,
        // R8G8B8A8, R16G16, R32, R8G8, R16, R8: UINT, then SINT.
        Some((0, false, 3 | 7 | 12 | 17 | 25 | 30 | 36 | 42 | 50 | 57 | 62)) => VIEW_INTEGER,
        Some((0, false, 4 | 8 | 14 | 18 | 32 | 38 | 43 | 52 | 59 | 64)) => VIEW_INTEGER | VIEW_SIGNED,
        _ => 0,
    }
}

/// A buffer view's structure stride, whether it is raw, and its format;
/// `None` if `view` is not a buffer view.
fn view_elements(view: &View) -> Option<(u32, bool, u32)> {
    const BUFFER: u32 = 1;
    let (words, unordered): (&[u32; 10], bool) = match view {
        View::Shader(_, Some(d)) if d[1] == BUFFER => (d, false),
        View::Unordered(_, _, Some(d)) if d[1] == BUFFER => (d, true),
        View::Placed(unordered, resource, d) if resource[0] == BUFFER => {
            (d[..10].try_into().ok()?, *unordered)
        }
        _ => return None,
    };
    // SAFETY: buffer views' union members.
    Some(unsafe {
        if unordered {
            let d = uav_desc(words);
            let b = d.Anonymous.Buffer;
            (b.StructureByteStride, b.Flags.0 & D3D12_BUFFER_UAV_FLAG_RAW.0 != 0, d.Format.0 as u32)
        } else {
            let d = srv_desc(words);
            let b = d.Anonymous.Buffer;
            (b.StructureByteStride, b.Flags.0 & D3D12_BUFFER_SRV_FLAG_RAW.0 != 0, d.Format.0 as u32)
        }
    })
}

/// Host heaps' GPU ranges (start, bytes, bytes per slot, sampler), for
/// device-removed reports: a shader indexing a heap past its end faults.
static GPU_RANGES: Mutex<Vec<(u64, u64, u64, bool)>> = Mutex::new(Vec::new());

/// For device-removed reports: where host GPU address `va` lies against
/// the host descriptor heaps.
pub(crate) fn near_heaps(va: u64) -> String {
    let ranges = GPU_RANGES.lock().unwrap_or_else(|e| e.into_inner());
    let mut text = String::new();
    for &(start, bytes, step, sampler) in ranges.iter() {
        let kind = if sampler { "sampler" } else { "view" };
        let place = if va < start {
            format!("{:#x} below", start - va)
        } else if va < start + bytes {
            format!("inside, slot {}", (va - start) / step)
        } else {
            format!("{:#x} past its end (slot {})", va - start - bytes, (va - start) / step)
        };
        text.push_str(&format!("; {kind} heap {start:#x}+{bytes:#x}: {place}"));
    }
    text
}

/// The host's limit for shader-visible view heaps on resource binding
/// tiers 1 and 2; tier 3 hardware may take more.
const PORTABLE_VIEWS: u32 = 1_000_000;

/// The size of every host view heap on a host that takes more than
/// [`PORTABLE_VIEWS`] (AMD): the title's heap (a little over 1,000,000
/// views in the retail game) plus the lists' slots ([`SINGLES`],
/// [`STAGED`]) fits, and the last slot is the null slot every view index at
/// or past it reads.
const UNCAPPED_VIEWS: u32 = 1 << 21;

/// Picks, once, the null slot at the end of every host view heap and tells
/// the translator now (`set_view_heap_limit`) instead of when the title's
/// heap is made: a shader keeps the limit it was translated with, and the
/// title makes 25 pipelines (their shaders translated at once) before it
/// makes its view heap. Called before a shader is translated and before a
/// view heap is made.
///
/// Every host clamps. A host that caps view heaps at [`PORTABLE_VIEWS`]
/// (NVIDIA) hung on a view index past the heap; one that does not (AMD
/// RDNA3, RX 7900 XT) took a page fault and removed the device on entering
/// the world: a compute program read view slot 16,777,088 (0xffff80) of a
/// heap of 1,507,328, past its end. Unclamped, that index is undefined on
/// any host.
pub(crate) fn probe_view_limit() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let Some(host) = host() else { return };
        let fits = |count: u32| {
            // SAFETY: plain heap creation; the heap is released at once.
            let made: windows::core::Result<ID3D12DescriptorHeap> = unsafe {
                host.device
                    .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                        Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                        NumDescriptors: count,
                        Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                        NodeMask: 0,
                    })
            };
            made.is_ok()
        };
        let missing_wide_variants = crate::shader_replace::missing_wide_variants();
        let views = if missing_wide_variants == 0 && fits(UNCAPPED_VIEWS) {
            UNCAPPED_VIEWS
        } else {
            PORTABLE_VIEWS
        };
        tracing::info!(
            views,
            missing_wide_variants,
            "host view heaps: hold {views} views, view indices are clamped to the null slot at the end from the first \
             shader on"
        );
        larp_shader::emit::set_view_heap_limit(views - 1);
        let end = title_end(views);
        tracing::debug!(
            title_slots = end,
            "descriptor tables as lists of view slots: the title's slots end at {end}, a null slot; {SINGLES} single \
             slots and {STAGED} staged views follow"
        );
        larp_shader::emit::set_view_title_limit(end);
    });
}

/// The dynamic slots of a view heap: single slots a list takes for a constant view or a view that is not
/// staged, the views of the scratch chunks that hold lists, the root
/// UAVs' one-view tables and the runs of title memory's copies
/// (`crate::memory`). A list holds the slots it took until its submissions
/// have run, or it is reset or released.
const SINGLES: u32 = 1 << 17;

/// The slots of the view heap made first that hold the staged views
/// (`super::stage`), past the single slots.
const STAGED: u32 = 1 << 18;

/// Where the title's slots end in a host view heap of
/// `size` slots whose last one is null. The slot there is null too, what
/// an index a shader computes into the heap past the title's reads
/// (`larp_shader::emit::set_view_title_limit`); the single slots and
/// the staged views follow it.
pub(super) fn title_end(size: u32) -> u32 {
    size.saturating_sub(2 + SINGLES + STAGED)
}

/// Diagnostics: the highest title slot a device call wrote (plus one; 0:
/// none), and the writes at or past the host's title slots.
#[cfg(feature = "diagnostics")]
pub(crate) static DEVICE_WRITES: [std::sync::atomic::AtomicU64; 2] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// The most samplers a host sampler heap takes, and what shaders clamp a
/// computed sampler index to.
const SAMPLERS: u32 = 2048;

impl HostHeap {
    pub(crate) fn new(sampler: bool, count: u32) -> Option<Self> {
        let host = host()?;
        let kind = if sampler {
            D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER
        } else {
            D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV
        };
        let make = |count: u32| -> windows::core::Result<ID3D12DescriptorHeap> {
            // (A view heap's memory is in no pool of the account: the
            // system's figures around its making say what it takes.)
            if !sampler {
                host.log_video_memory(&format!("right before a view heap of {count} is made"));
            }
            // SAFETY: plain heap creation.
            let heap = unsafe {
                host.device
                    .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                        Type: kind,
                        NumDescriptors: count,
                        Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                        NodeMask: 0,
                    })
            };
            if !sampler {
                host.log_video_memory("right after that view heap is made");
            }
            heap
        };
        // A view heap: a null slot, the single slots and the staged views
        // past the title's.
        let extra = if sampler { 0 } else { 1 + SINGLES + STAGED };
        // A view heap ends at the null slot shaders clamp view indices to
        // (`probe_view_limit`), whatever the title's own count: the title's
        // slots, then the lists' ones, then null up to and with that slot.
        if !sampler {
            probe_view_limit();
        }
        let null = if sampler {
            0
        } else {
            larp_shader::emit::view_heap_limit()
        };
        let (heap, count, size) = if sampler {
            // A sampler heap of the most a host takes, whatever the title's
            // count: shaders that pick a sampler by an index they compute
            // clamp it to 2,047 (`larp_shader::emit::Shader::heap_handle`),
            // and an index past a smaller heap read what the host had after
            // it. Under vkd3d-proton that stopped the card (an MMU fault in
            // the draw of PS_DecorationBlend, whose title heap has 128
            // samplers; its breadcrumbs named the draw). The slots past the
            // title's hold a plain sampler.
            let size = count.max(SAMPLERS);
            match make(size) {
                Ok(heap) => {
                    // SAFETY: a live heap; slots inside it.
                    unsafe {
                        let start = heap.GetCPUDescriptorHandleForHeapStart().ptr;
                        let step = host.device.GetDescriptorHandleIncrementSize(kind) as usize;
                        let plain = D3D12_SAMPLER_DESC {
                            Filter: D3D12_FILTER_MIN_MAG_MIP_LINEAR,
                            AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                            AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                            AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                            MaxLOD: f32::MAX,
                            MaxAnisotropy: 1,
                            ..Default::default()
                        };
                        for i in count..size {
                            host.device.CreateSampler(
                                &plain,
                                D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start + i as usize * step },
                            );
                        }
                    }
                    (heap, count, size)
                }
                Err(e) => {
                    tracing::warn!(error = %e, count, sampler, "host descriptor heap: not made");
                    return None;
                }
            }
        } else if null == 0 {
            match make(count + extra) {
                Ok(heap) => (heap, count, count + extra),
                Err(e) => {
                    tracing::warn!(error = %e, count, sampler, "host descriptor heap: not made");
                    return None;
                }
            }
        } else {
            let size = null + 1;
            // The title's slots end where the translator was told.
            let end = title_end(size);
            if count > end {
                tracing::warn!(count, end, "host view heap: title slots past {end} read a null slot");
            }
            let fitted = count.min(end);
            match make(size) {
                Ok(heap) => (heap, fitted, size),
                Err(e) => {
                    tracing::warn!(error = %e, count, size, "host view heap: not made");
                    return None;
                }
            }
        };
        // SAFETY: a live heap.
        let (cpu, step) = unsafe {
            (
                heap.GetCPUDescriptorHandleForHeapStart().ptr,
                host.device.GetDescriptorHandleIncrementSize(kind),
            )
        };
        tracing::debug!(count, sampler, "host descriptor heap: made");
        // SAFETY: a live shader-visible heap.
        let gpu = unsafe { heap.GetGPUDescriptorHandleForHeapStart().ptr };
        GPU_RANGES.lock().unwrap_or_else(|e| e.into_inner()).push((
            gpu,
            u64::from(size) * u64::from(step),
            u64::from(step),
            sampler,
        ));
        let table = |what: &'static str| {
            (!sampler)
                .then(|| {
                    let bytes = u64::from(larp_shader::emit::SLOT_STRIDES_COUNT) * 4;
                    // Read by shaders, only written by the CPU: in the card's
                    // memory, as the lists' scratch memory.
                    let made = host.card_mapped_buffer(crate::hostmem::Pool::Bind, bytes);
                    let (buffer, data) = match made {
                        Some(made) => made,
                        None => host.upload_buffer(crate::hostmem::Pool::Bind, bytes)?,
                    };
                    // SAFETY: the buffer's whole mapping; a live buffer.
                    let gpu = unsafe {
                        std::ptr::write_bytes(data, 0, bytes as usize);
                        buffer.GetGPUVirtualAddress()
                    };
                    crate::host::name(&buffer, || what.to_owned());
                    Some((buffer, gpu, data as usize))
                })
                .flatten()
        };
        let strides = table("element strides by view heap slot");
        let shifts = table("raw view shifts by view heap slot")
            .map(|(buffer, gpu, data)| (gpu, std::sync::Arc::new(Shifts::new(buffer, data as *mut u32))));
        // A view heap: [0, count) the title's, `title_null` null, the single
        // slots, the staged views, null to the end.
        let (dynamic, dynamic_base) = if sampler {
            (0, count)
        } else {
            let end = if null == 0 { count } else { title_end(size) };
            (SINGLES, end + 1)
        };
        let slots_end = if sampler { count } else { dynamic_base + SINGLES + STAGED };
        // The dynamic slots that are never handed out.
        let fixed = if cfg!(feature = "diagnostics") && larp_shader::emit::loop_report() { 2 } else { 1 };
        let mode = std::env::var("LARP_DESCRIPTOR_STRIPES")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let stripes = Stripes::new(count as usize, mode);
        let h = HostHeap {
            heap: Some(heap),
            cpu,
            gpu,
            step,
            count,
            dynamic,
            dynamic_base,
            sampler,
            heap_view: Default::default(),
            made_locks: (0..stripes.len()).map(|_| MadeStripe(Mutex::new(()))).collect(),
            stripes,
            made: (0..count as usize)
                .map(|_| std::sync::atomic::AtomicU64::new(0))
                .collect(),
            by_table_entry: Mutex::new(std::collections::HashMap::new()),
            sampler_sync: sampler.then(SamplerSync::new),
            deferred_ended: Mutex::new(Vec::new()),
            null_kind: (0..count as usize)
                .map(|_| std::sync::atomic::AtomicU8::new(if sampler { NULL_KIND_OTHER } else { NULL_KIND_DEFAULT_SRV }))
                .collect(),
            view_null_kind: (0..count as usize)
                .map(|_| std::sync::atomic::AtomicU8::new(NULL_KIND_DEFAULT_SRV))
                .collect(),
            kept: std::sync::Arc::new((0..slots_end).map(|_| Mutex::new(None)).collect()),
            dynamic_kept: std::sync::atomic::AtomicUsize::new(0),
            // (A view heap's first dynamic slot is the heap view's for good:
            // `HostHeap::heap_view`; with the loop report its second is
            // the report's, `crate::loopreport`.)
            next: Mutex::new((0, {
                let mut taken = vec![0u64; (dynamic as usize).div_ceil(64)];
                set_run(&mut taken, 0, fixed.min(dynamic) as usize, true);
                taken
            })),
            free: std::sync::atomic::AtomicU32::new(dynamic.saturating_sub(fixed)),
            too_long: std::sync::atomic::AtomicU32::new(u32::MAX),
            strides_held: if strides.is_some() && crate::perf_flags::opt_view_mirror() {
                let len = (count as usize).min(larp_shader::emit::SLOT_STRIDES_COUNT as usize);
                (0..len).map(|_| std::sync::atomic::AtomicU32::new(0)).collect()
            } else {
                Box::new([])
            },
            strides,
            shifts,
            is_buffer: (0..(count as usize).div_ceil(64))
                .map(|_| std::sync::atomic::AtomicU64::new(0))
                .collect(),
            changed: (0..(count as usize).div_ceil(64))
                .map(|_| std::sync::atomic::AtomicU64::new(0))
                .collect(),
            #[cfg(feature = "diagnostics")]
            null_why: (0..if sampler { 0 } else { slots_end })
                .map(|_| std::sync::atomic::AtomicU8::new(0))
                .collect(),
        };
        // A slot never written is undefined: shaders reading one (a slot
        // the title wrote in a way we do not know, or a table entry no
        // used-resource entry names) read a wild address. Every title slot
        // starts null instead (for sampler heaps, leave the linear fallback
        // slots in `count..size` intact).
        let started = std::time::Instant::now();
        if let Err(e) = h.fill_null(kind, null_fill_count(sampler, count, size)) {
            tracing::warn!(error = %e, "host descriptor heap: its slots not made null");
        }
        tracing::debug!(ms = started.elapsed().as_millis(), "host descriptor heap: its slots made null");
        if !sampler {
            let shifts = h.shifts.as_ref().map(|s| s.1.clone());
            if let Some(heap) = &h.heap {
                super::stage::use_region(heap, h.cpu, h.step, dynamic_base + SINGLES, STAGED, shifts);
            }
            #[cfg(feature = "diagnostics")]
            crate::shows::heap(h.cpu, h.step, [dynamic_base, dynamic_base + SINGLES, slots_end]);
            #[cfg(feature = "diagnostics")]
            crate::loopreport::show(&h, dynamic_base);
        }
        Some(h)
    }

    /// Tests: the heap, its first descriptor, their step, and the first of
    /// its staged slots with their count.
    #[cfg(test)]
    pub(crate) fn test_staged(&self) -> Option<(ID3D12DescriptorHeap, usize, u32, u32, u32)> {
        Some((self.heap.clone()?, self.cpu, self.step, self.dynamic_base + SINGLES, STAGED))
    }

    #[cfg(test)]
    pub(crate) fn test_new(gpu: u64, count: u32, dynamic: u32, sampler: bool) -> Self {
        let step = if sampler { 16 } else { 32 };
        let dynamic = if sampler { 0 } else { dynamic };
        let dynamic_base = count + 1;
        let slots_end = if sampler { count } else { dynamic_base + dynamic };
        GPU_RANGES.lock().unwrap_or_else(|e| e.into_inner()).push((
            gpu,
            u64::from(slots_end) * u64::from(step),
            u64::from(step),
            sampler,
        ));
        let stripes = Stripes::new(count as usize, 0);
        Self {
            heap: None,
            cpu: 0,
            gpu,
            step,
            count,
            dynamic,
            dynamic_base,
            sampler,
            heap_view: Default::default(),
            made_locks: (0..stripes.len()).map(|_| MadeStripe(Mutex::new(()))).collect(),
            stripes,
            made: (0..count as usize)
                .map(|_| std::sync::atomic::AtomicU64::new(0))
                .collect(),
            null_kind: (0..count as usize)
                .map(|_| std::sync::atomic::AtomicU8::new(if sampler { NULL_KIND_OTHER } else { NULL_KIND_DEFAULT_SRV }))
                .collect(),
            view_null_kind: (0..count as usize)
                .map(|_| std::sync::atomic::AtomicU8::new(NULL_KIND_DEFAULT_SRV))
                .collect(),
            kept: std::sync::Arc::new((0..slots_end).map(|_| Mutex::new(None)).collect()),
            next: Mutex::new((0, vec![0u64; (dynamic as usize).div_ceil(64)])),
            free: std::sync::atomic::AtomicU32::new(dynamic),
            too_long: std::sync::atomic::AtomicU32::new(u32::MAX),
            strides_held: Box::new([]),
            strides: None,
            shifts: None,
            is_buffer: (0..(count as usize).div_ceil(64))
                .map(|_| std::sync::atomic::AtomicU64::new(0))
                .collect(),
            changed: (0..(count as usize).div_ceil(64))
                .map(|_| std::sync::atomic::AtomicU64::new(0))
                .collect(),
            by_table_entry: Mutex::new(std::collections::HashMap::new()),
            sampler_sync: sampler.then(SamplerSync::new),
            deferred_ended: Mutex::new(Vec::new()),
            dynamic_kept: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(feature = "diagnostics")]
            null_why: (0..if sampler { 0 } else { slots_end })
                .map(|_| std::sync::atomic::AtomicU8::new(0))
                .collect(),
        }
    }

    #[cfg(test)]
    pub(crate) fn free_dynamic_for_test(&self) -> u32 {
        self.free.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Makes the first `total` slots null: one null slot in a CPU-side heap,
    /// doubled by copies to a block, the block copied over the heap.
    fn fill_null(&self, kind: D3D12_DESCRIPTOR_HEAP_TYPE, total: u32) -> windows::core::Result<()> {
        let block_size = null_fill_block_size(total);
        if block_size == 0 {
            return Ok(());
        }
        let Some(host) = host() else { return Ok(()) };
        // SAFETY: plain heap creation and copies inside live heaps.
        unsafe {
            let block: ID3D12DescriptorHeap =
                host.device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: kind,
                    NumDescriptors: block_size,
                    ..Default::default()
                })?;
            let start = block.GetCPUDescriptorHandleForHeapStart();
            let at = |i: u32| D3D12_CPU_DESCRIPTOR_HANDLE {
                ptr: start.ptr + (i * self.step) as usize,
            };
            if self.sampler {
                null_sampler(start);
            } else {
                null_view(start);
            }
            let mut filled = 1;
            while filled < block_size {
                let n = filled.min(block_size - filled);
                host.device.CopyDescriptorsSimple(n, at(filled), start, kind);
                filled += n;
            }
            let mut done = 0;
            while done < total {
                let n = block_size.min(total - done);
                host.device.CopyDescriptorsSimple(n, self.cpu(done), start, kind);
                done += n;
            }
        }
        Ok(())
    }

    /// A plain point sampler at slot `index`, for sampler slots without a
    /// view.
    fn null_sampler(&self, index: u32) {
        null_sampler(self.cpu(index));
    }
}

/// Number of initial slots `fill_null` should populate (`count..size` in a
/// sampler heap holds the linear fallback samplers written during heap setup).
#[inline]
fn null_fill_count(sampler: bool, count: u32, size: u32) -> u32 {
    if sampler { count } else { size }
}

/// Staging block size for `fill_null`, capped at 64K descriptors without
/// over-allocating a 64K-slot CPU heap for smaller heaps (such as samplers).
#[inline]
fn null_fill_block_size(total: u32) -> u32 {
    total.min(1 << 16)
}

/// The indices of the set bits of `words`, ascending, from bit `from` on.
fn set_bits(words: &[std::sync::atomic::AtomicU64], from: u32) -> impl Iterator<Item = u32> + '_ {
    let first = (from as usize) >> 6;
    words.iter().enumerate().skip(first).flat_map(move |(i, w)| {
        let mut bits = w.load(std::sync::atomic::Ordering::Relaxed);
        if i == first {
            bits &= !0 << (from & 63);
        }
        std::iter::from_fn(move || {
            if bits == 0 {
                return None;
            }
            let bit = bits.trailing_zeros();
            bits &= bits - 1;
            Some(i as u32 * 64 + bit)
        })
    })
}

/// Takes the pending indices once per word. A mark ordered after a word's
/// swap stays pending for the next drain, including a new mark of a bit
/// that this drain just took. As with the old set, repeated marks coalesce.
fn drain_bits(words: &[std::sync::atomic::AtomicU64]) -> Vec<u32> {
    let mut slots = Vec::new();
    for (i, w) in words.iter().enumerate() {
        let mut bits = w.swap(0, std::sync::atomic::Ordering::Relaxed);
        while bits != 0 {
            slots.push(i as u32 * 64 + bits.trailing_zeros());
            bits &= bits - 1;
        }
    }
    slots
}

/// The first run of `n` free slots (clear bits) of `taken` in `[from, to)`,
/// by whole words where they are all taken or all free.
fn free_run(taken: &[u64], n: usize, from: usize, to: usize) -> Option<usize> {
    let mut run = 0usize;
    let mut at = from;
    while at < to {
        let offset = at & 63;
        let avail = (64 - offset).min(to - at);
        let mask = if avail == 64 { !0 } else { (1u64 << avail) - 1 };
        let bits = taken[at >> 6] >> offset & mask;
        if bits == 0 {
            run += avail;
            if run >= n {
                return Some(at + avail - run);
            }
        } else if bits == mask {
            run = 0;
        } else {
            for i in 0..avail {
                if bits & 1 << i == 0 {
                    run += 1;
                    if run == n {
                        return Some(at + i + 1 - n);
                    }
                } else {
                    run = 0;
                }
            }
        }
        at += avail;
    }
    None
}

/// Preserve the preferred starting slot. The second scan can extend past
/// that slot to finish a run that starts before it, but cannot wrap the heap.
fn dynamic_free_run(taken: &[u64], n: usize, next: usize, len: usize) -> Option<usize> {
    free_run(taken, n, next, len).or_else(|| {
        (next != 0)
            .then(|| free_run(taken, n, 0, len.min(next.saturating_add(n - 1))))
            .flatten()
    })
}

/// Sets (`take`) or clears the bits `[first, first + n)` of `taken`: how
/// many it flipped.
fn set_run(taken: &mut [u64], first: usize, n: usize, take: bool) -> u32 {
    let mut flipped = 0;
    let (mut at, end) = (first, first + n);
    while at < end {
        let offset = at & 63;
        let count = (64 - offset).min(end - at);
        let mask = (if count == 64 { !0u64 } else { (1 << count) - 1 }) << offset;
        let word = &mut taken[at >> 6];
        flipped += (if take { mask & !*word } else { mask & *word }).count_ones();
        *word = if take { *word | mask } else { *word & !mask };
        at += count;
    }
    flipped
}

/// Takes the first run of `n` free slots of a ring of `size` slots, looked
/// for from `*next` on and then from the start (a run does not wrap past
/// the end, and does not pass `*next`): its first slot. `*next` is left
/// behind the run.
fn take_run(taken: &mut [u64], next: &mut u32, size: usize, n: usize) -> Option<usize> {
    let from = *next as usize;
    let first = free_run(taken, n, from, size).or_else(|| free_run(taken, n, 0, from))?;
    set_run(taken, first, n, true);
    *next = ((first + n) % size) as u32;
    Some(first)
}

/// Sets bit `index` of `words` (none past their end): whether it was set
/// already. One atomic step: a set and a clear of one bit on two threads
/// leave what the later of the two did, and a change of another bit of the
/// word is not lost.
fn bit_on(words: &[std::sync::atomic::AtomicU64], index: u32) -> bool {
    let bit = 1u64 << (index & 63);
    words
        .get(index as usize >> 6)
        .is_some_and(|w| w.fetch_or(bit, std::sync::atomic::Ordering::Relaxed) & bit != 0)
}

/// Clears bit `index` of `words`: whether it was set. One atomic step, as
/// [`bit_on`].
fn bit_off(words: &[std::sync::atomic::AtomicU64], index: u32) -> bool {
    let bit = 1u64 << (index & 63);
    words
        .get(index as usize >> 6)
        .is_some_and(|w| w.fetch_and(!bit, std::sync::atomic::Ordering::Relaxed) & bit != 0)
}

/// Lock-free read of the `is_buffer` atomic bitset.
#[inline]
fn is_buffer_slot_set(bits: &[std::sync::atomic::AtomicU64], index: u32) -> bool {
    let word = (index as usize) >> 6;
    let bit = 1u64 << (index & 63);
    bits.get(word)
        .is_some_and(|w| w.load(std::sync::atomic::Ordering::Acquire) & bit != 0)
}

/// A plain point sampler at `at`.
fn null_sampler(at: D3D12_CPU_DESCRIPTOR_HANDLE) {
    let Some(host) = host() else { return };
    let desc = D3D12_SAMPLER_DESC {
        Filter: D3D12_FILTER_MIN_MAG_MIP_POINT,
        AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        MaxAnisotropy: 1,
        ComparisonFunc: D3D12_COMPARISON_FUNC_NEVER,
        ..Default::default()
    };
    // SAFETY: a slot of a sampler heap of ours.
    unsafe { host.device.CreateSampler(&desc, at) };
}

/// Diagnostics: what recording a draw's table entries costs, per frame
/// ([`drawstat::line`]). Counted on the recording thread with no shared
/// write (a thread's counts join the totals every 256 binds,
/// [`drawstat::flush`]: a list's tables are given back on another thread);
/// times are processor ticks, two reads a span, so that the counting does
/// not show in the frame time.
#[cfg(feature = "diagnostics")]
pub(crate) mod drawstat {
    use std::cell::Cell;
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    /// Binds of a stage's tables (one per stage of a draw or dispatch),
    /// and ticks in them.
    pub(crate) const TABLES: usize = 0;
    pub(crate) const TABLES_T: usize = 1;
    /// Entries looked at in the title's own slots (`HostHeap::mirror` for
    /// a draw), those made anew, buffer views among them, ticks making.
    pub(crate) const LOOKED: usize = 2;
    pub(crate) const MADE: usize = 3;
    pub(crate) const MADE_BUFFERS: usize = 4;
    pub(crate) const MADE_T: usize = 5;
    /// Times the heap's lock was held by another thread, ticks blocked.
    pub(crate) const LOCK_WAITS: usize = 6;
    pub(crate) const LOCK_T: usize = 7;
    /// Asks that a view's memory be readable (`crate::draw`, `readable`),
    /// ticks.
    pub(crate) const READABLE: usize = 8;
    pub(crate) const READABLE_T: usize = 9;
    /// The asks by what they found: a buffer view of a copy whose card
    /// buffer is the layer's (its copy held, nothing else), a buffer view
    /// with a refresh step recorded, a buffer view with no host copy, a
    /// texture view, an unordered texture view, none of these (14 unused).
    pub(crate) const BUFFER_OWNED: usize = 10;
    pub(crate) const BUFFER_REFRESH: usize = 11;
    pub(crate) const BUFFER_NONE: usize = 12;
    pub(crate) const TEXTURE: usize = 13;
    pub(crate) const TEXTURE_UNORDERED: usize = 15;
    pub(crate) const OTHER: usize = 16;
    /// Finds made for root shader resource views (with [`FINDS`]).
    pub(crate) const FIND_ROOT_SRV: usize = 17;
    /// Dynamic slots taken by the one-view tables of root UAVs.
    pub(crate) const SLOTS_ROOT_UAVS: usize = 18;
    /// Stage binds through lists (`crate::draw`, `table_lists`) and their
    /// ticks; binds of stages that name table entries and read none through
    /// lists; binds dropped (a table nothing described, no scratch memory,
    /// no single slot).
    pub(crate) const LIST_BINDS: usize = 19;
    pub(crate) const LIST_T: usize = 20;
    pub(crate) const LIST_NONE: usize = 21;
    pub(crate) const LIST_DROPPED: usize = 22;
    /// View tables bound at those binds.
    pub(crate) const LIST_TABLES: usize = 23;
    /// Entries built or walked again: a staged view's slot, a constant
    /// view's place, another single slot, the null slot; and the staged
    /// views of a view heap without the staged region (made at a single
    /// slot).
    pub(crate) const LIST_STAGED: usize = 24;
    pub(crate) const LIST_CONSTANT: usize = 25;
    pub(crate) const LIST_SINGLE: usize = 26;
    pub(crate) const LIST_NULL: usize = 27;
    pub(crate) const LIST_ELSEWHERE: usize = 28;
    /// Single slots taken.
    pub(crate) const LIST_SINGLES: usize = 29;
    /// Host copies the bind path asked for by address (`crate::draw`'s
    /// `Asker`): finds made, [`FIND_KINDS`] kinds from
    /// here (a vertex buffer, an index buffer, a root constant view, a root
    /// view's bias, a table's constant view, indirect arguments or count, a
    /// table's buffer view resolved again: one or two finds; a buffer view
    /// staged: its making's find).
    pub(crate) const FINDS: usize = 30;
    pub(crate) const FIND_KINDS: usize = 8;
    /// Answers taken from a staged view's resolved copy, and from a draw
    /// state's memo, in place of a find; and asks for bytes of the fed
    /// heap, answered with its one copy ([`RESOLVED_FED`]).
    pub(crate) const RESOLVED_STAGED: usize = 38;
    pub(crate) const RESOLVED_MEMO: usize = 39;
    /// The check: those answers compared with a find,
    /// and those different: with no change told since the answer's stamp
    /// that could account for it (a staged view's: none met its range; a
    /// memo's: none at all), and after one.
    pub(crate) const CHECK_COMPARED: usize = 40;
    pub(crate) const CHECK_DIFFERENT: usize = 41;
    pub(crate) const CHECK_DIFFERENT_TOLD: usize = 42;
    /// Texture reads (`crate::draw`'s `readable`) whose host side was found
    /// (asked once, or kept by their staged view); the check:
    /// staged views' kept textures (`super::TextureUse`) compared with what
    /// a use finds now, and those different; draws whose targets were noted
    /// as used, and those that skipped the note (the list's last uses
    /// unchanged); the check: textures of skipped notes
    /// looked up in the list's last uses, and those last used otherwise.
    /// Asks of `readable` answered by a staged view's kept texture, of any
    /// kind ([`TEXTURE_KEPT`]).
    pub(crate) const TEXTURE_RESOLVED: usize = 43;
    pub(crate) const TEXTURE_CHECK_COMPARED: usize = 44;
    pub(crate) const TEXTURE_CHECK_DIFFERENT: usize = 45;
    pub(crate) const TARGETS_NOTED: usize = 46;
    pub(crate) const TARGETS_SKIPPED: usize = 47;
    pub(crate) const TARGETS_COMPARED: usize = 48;
    pub(crate) const TARGETS_DIFFERENT: usize = 49;
    /// Views at a bind (`crate::draw`'s `list_entry`, `Seen`; 50 to 52
    /// unused): refresh steps asked by `readable`; host copies held by a
    /// list (`HostList::hold_copy`,
    /// every asker), first and again; the check: entries
    /// named with no more work checked, and those whose refresh, copy hold
    /// or open-lock note the list does not have.
    pub(crate) const REFRESHES: usize = 53;
    pub(crate) const COPIES_HELD: usize = 54;
    pub(crate) const COPIES_HELD_AGAIN: usize = 55;
    pub(crate) const REPEAT_COMPARED: usize = 56;
    pub(crate) const REPEAT_DIFFERENT: usize = 57;
    /// Staged entries by `crate::draw`'s `Sight`: answered by the kept
    /// views' table, by a carried slot, by the fallback, made now; first
    /// and later sights in a list.
    pub(crate) const SIGHTS: usize = 58;
    /// Tables' constant views (`crate::draw`'s `table_constants`): of those
    /// read in the heap view by offset, the ones not on 256 bytes; those in
    /// the fed heap that the heap view does not show (or off 16 bytes) and
    /// that are not bound in its card buffer; filled into
    /// the list's scratch memory at submission; raw views made at a single
    /// slot (every one not read in the heap view).
    pub(crate) const CONSTANTS_OFF_256: usize = 64;
    pub(crate) const CONSTANTS_NOT_VIEWED: usize = 65;
    pub(crate) const CONSTANTS_FILLED: usize = 66;
    pub(crate) const CONSTANTS_MADE: usize = 67;
    /// Tables' entries built whose record and the kind the layout names them
    /// as do not agree on constants: named as constants with another view's
    /// record (the stage reads that view's slot as a raw view of constants);
    /// a constant view's record in the heap view named as another kind (the
    /// stage reads the null slot).
    pub(crate) const CONSTANTS_OTHER_RECORD: usize = 68;
    pub(crate) const CONSTANTS_OTHER_KIND: usize = 69;
    /// Tables' constant views with no address or no bytes (the title's
    /// null constant view), read through a raw view that reads zeros.
    pub(crate) const CONSTANTS_NULL: usize = 70;
    /// `crate::draw`'s `readable` asked for a buffer view of a copy whose
    /// card buffer is the layer's (a table's entry once per list and view,
    /// standing while the list does; an unordered view whose writes are
    /// declared, and a view outside a list, at every use): with the list's
    /// hold of the copy new, and held already; of them, reads of a buffer
    /// object's copy (a table's entry asked again after a write lock on an
    /// object opens). Unordered views through a copy whose shader writes do
    /// not stay (asked at every use), of any copy.
    pub(crate) const OWNED_FIRST: usize = 71;
    pub(crate) const OWNED_AGAIN: usize = 72;
    pub(crate) const OWNED_OBJECT: usize = 73;
    pub(crate) const UNORDERED_DECLARED: usize = 74;
    pub(crate) const RESOLVED_FED: usize = 75;
    pub(crate) const TEXTURE_KEPT: usize = 76;
    const N: usize = 77;

    static TOTAL: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
    /// The fewest dynamic slots free after some were taken (`u64::MAX`:
    /// none taken), since the last report.
    static FEWEST_FREE: AtomicU64 = AtomicU64::new(u64::MAX);
    thread_local! {
        static LOCAL: [Cell<u64>; N] = const { [const { Cell::new(0) }; N] };
    }
    /// A moment to measure ticks against.
    static BASE: std::sync::OnceLock<(std::time::Instant, u64)> = std::sync::OnceLock::new();

    /// The processor's tick count.
    pub(crate) fn ticks() -> u64 {
        // SAFETY: reads the time stamp counter.
        #[allow(unused_unsafe)]
        unsafe {
            core::arch::x86_64::_rdtsc()
        }
    }

    pub(crate) fn add(what: usize, n: u64) {
        LOCAL.with(|l| l[what].set(l[what].get() + n));
    }

    /// `free` dynamic slots are left after some were taken.
    pub(crate) fn free_left(free: u32) {
        FEWEST_FREE.fetch_min(u64::from(free), Relaxed);
    }

    /// A span of the thread's time: counted once and its ticks added when
    /// dropped.
    pub(crate) struct Span(usize, usize, u64);

    pub(crate) fn span(count: usize, time: usize) -> Span {
        Span(count, time, ticks())
    }

    impl Drop for Span {
        fn drop(&mut self) {
            let t = ticks().wrapping_sub(self.2);
            add(self.0, 1);
            add(self.1, t);
            if self.0 == TABLES && LOCAL.with(|l| l[TABLES].get()) >= 256 {
                flush();
            }
        }
    }

    /// The thread's counts into the totals.
    fn flush() {
        BASE.get_or_init(|| (std::time::Instant::now(), ticks()));
        LOCAL.with(|l| {
            for (cell, total) in l.iter().zip(&TOTAL) {
                let n = cell.replace(0);
                if n != 0 {
                    total.fetch_add(n, Relaxed);
                }
            }
        });
    }

    /// The lines, per frame.
    pub(crate) fn line(frames: f64) {
        let v: Vec<f64> = TOTAL.iter().map(|c| c.swap(0, Relaxed) as f64 / frames).collect();
        // Milliseconds per tick, from the ticks since the first flush.
        let per_tick = BASE.get().map_or(0.0, |(at, t)| {
            let ticks = ticks().wrapping_sub(*t).max(1) as f64;
            at.elapsed().as_secs_f64() * 1e3 / ticks
        });
        let ms = |i: usize| v[i] * per_tick;
        tracing::debug!(
            "  views for draws per frame, all recording threads: {:.0} binds' tables {:.1} ms; {:.0} entries looked at in the title's slots, {:.0} of them made anew ({:.0} buffer views, {:.1} ms), {:.0} waits for the heap's lock {:.1} ms; {:.0} asks that a view's memory be readable {:.1} ms: buffer views of memory the layer owns {:.0}, with a refresh step {:.0}, with no host copy {:.0}, texture views {:.0}, unordered texture views {:.0}, others {:.0}",
            v[TABLES],
            ms(TABLES_T),
            v[LOOKED],
            v[MADE],
            v[MADE_BUFFERS],
            ms(MADE_T),
            v[LOCK_WAITS],
            ms(LOCK_T),
            v[READABLE],
            ms(READABLE_T),
            v[BUFFER_OWNED],
            v[BUFFER_REFRESH],
            v[BUFFER_NONE],
            v[TEXTURE],
            v[TEXTURE_UNORDERED],
            v[OTHER],
        );
        tracing::debug!(
            "  texture reads on the bind path per frame: {:.0} with their host side found; {:.0} asks answered by a \
             staged view's kept texture; check: {:.0} kept textures \
             compared with what a use finds now, {:.1} different; targets noted as used at {:.0} draws, not at {:.0} \
             (their list's last uses unchanged); check: {:.0} compared, {:.1} different",
            v[TEXTURE_RESOLVED],
            v[TEXTURE_KEPT],
            v[TEXTURE_CHECK_COMPARED],
            v[TEXTURE_CHECK_DIFFERENT],
            v[TARGETS_NOTED],
            v[TARGETS_SKIPPED],
            v[TARGETS_COMPARED],
            v[TARGETS_DIFFERENT],
        );
        let fewest = match FEWEST_FREE.swap(u64::MAX, Relaxed) {
            u64::MAX => "none were taken".to_owned(),
            free => format!("the fewest free were {free}"),
        };
        tracing::debug!(
            "  dynamic slots taken per frame: {:.0} by the one-view tables of root UAVs; since the last report {fewest}",
            v[SLOTS_ROOT_UAVS],
        );
        tracing::debug!(
            "  descriptor tables as lists of view slots per frame: {:.0} stage binds through lists {:.1} ms, {:.0} binds of \
             stages that name table entries and read none through lists, {:.0} binds dropped (a table nothing described, \
             no scratch memory or single slot); {:.0} view tables bound at them; entries built or walked again: {:.0} \
             staged views, {:.0} constant views, {:.0} other single slots, {:.0} null ({:.0} staged views of a view heap \
             without the staged region); {:.0} single slots taken",
            v[LIST_BINDS],
            ms(LIST_T),
            v[LIST_NONE],
            v[LIST_DROPPED],
            v[LIST_TABLES],
            v[LIST_STAGED],
            v[LIST_CONSTANT],
            v[LIST_SINGLE],
            v[LIST_NULL],
            v[LIST_ELSEWHERE],
            v[LIST_SINGLES],
        );
        crate::tablefill::line(frames);
        tracing::debug!(
            "  tables' constant views per frame: {:.0} entries built or walked again; {:.0} with no address or no bytes, read as zeros; \
             {:.0} read by a raw view made at a single slot ({:.0} of them filled into scratch memory at submission, the \
             rest read in a copy on the card), the others in the heap view by offset, {:.0} of those not on 256 bytes; \
             {:.0} in the fed heap that the heap view does not show or off 16 bytes; entries named as constants with \
             another view's record {:.1}, constant views in the heap view named as another kind {:.1}",
            v[LIST_CONSTANT],
            v[CONSTANTS_NULL],
            v[CONSTANTS_MADE],
            v[CONSTANTS_FILLED],
            v[CONSTANTS_OFF_256],
            v[CONSTANTS_NOT_VIEWED],
            v[CONSTANTS_OTHER_RECORD],
            v[CONSTANTS_OTHER_KIND],
        );
        let finds = &v[FINDS..FINDS + FIND_KINDS];
        tracing::debug!(
            "  host copies by address on the bind path per frame: {:.0} answered by a staged view's resolved copy, {:.0} by \
             a draw state's memo, {:.0} by the fed heap's one copy; {:.0} asked of the copies' table (vertex buffers {:.0}, index \
             buffers {:.0}, root constant views {:.0}, root shader resource views {:.0}, root view biases {:.0}, tables' \
             constant views {:.0}, indirect \
             arguments and counts {:.0}, tables' buffer views resolved again {:.0} and buffer views staged {:.0}, one to \
             three finds each); check: {:.0} compared, {:.1} different with no change told \
             since the answer's stamp that meets it, {:.1} different after such a change",
            v[RESOLVED_STAGED],
            v[RESOLVED_MEMO],
            v[RESOLVED_FED],
            finds.iter().sum::<f64>() + v[FIND_ROOT_SRV],
            finds[0],
            finds[1],
            finds[2],
            v[FIND_ROOT_SRV],
            finds[3],
            finds[4],
            finds[5],
            finds[6],
            finds[7],
            v[CHECK_COMPARED],
            v[CHECK_DIFFERENT],
            v[CHECK_DIFFERENT_TOLD],
        );
        let sights = &v[SIGHTS..SIGHTS + 6];
        tracing::debug!(
            "  views at a bind per frame (staged entries of tables' lists): {:.0} answered by the kept views' table, {:.0} \
             by the slot their record carried, {:.0} by the fallback (the thread's views of per-frame memory made at a \
             bind, views of placed memory kept by address), {:.0} made now; {:.0} first sights in their list, {:.0} \
             repeat sights; refresh steps asked {:.0} (asked again after the list's refreshes are emptied); asks for a \
             buffer view of \
             memory the layer owns (a table's entry once per list and view) {:.0} with the list's hold of their copy \
             new, {:.0} with it held already, {:.0} of them reads of a buffer object's copy (a table's entry again \
             after a write lock on an object opens); {:.0} unordered views through a copy whose writes do not stay \
             (asked at every use); host copies held by lists (every asker) {:.0} first, \
             {:.0} again; check: {:.0} entries named with no more work compared, {:.1} \
             whose refresh, copy hold or open-lock note the list did not have",
            sights[0],
            sights[1],
            sights[2],
            sights[3],
            sights[4],
            sights[5],
            v[REFRESHES],
            v[OWNED_FIRST],
            v[OWNED_AGAIN],
            v[OWNED_OBJECT],
            v[UNORDERED_DECLARED],
            v[COPIES_HELD],
            v[COPIES_HELD_AGAIN],
            v[REPEAT_COMPARED],
            v[REPEAT_DIFFERENT],
        );
        let [highest, past] = super::DEVICE_WRITES.each_ref().map(|c| c.load(Relaxed));
        tracing::debug!(
            "  title slots device calls wrote, since the start: the highest {} (the host's title slots end at {}), {past} writes at or past that end",
            highest.saturating_sub(1),
            larp_shader::emit::view_title_limit(),
        );
    }
}

/// Whether the `failures`-th dynamic-slot refusal is worth a warning line:
/// the first, and every 1024th after — exhaustion that persists stays
/// visible in the log without a line per refused take.
fn dynamic_refusal_due(failures: u64) -> bool {
    failures == 1 || failures % 1024 == 0
}

impl HostHeap {
    /// `n` consecutive free dynamic slots (view heaps only), taken until
    /// [`HostHeap::release`]: the first's index.
    pub(crate) fn dynamic(&self, n: u32) -> Option<u32> {
        let _zone = larp_tracy::zone_fine!("tables: take dynamic slots");
        if self.sampler || n == 0 || n > self.dynamic {
            return None;
        }
        #[cfg(feature = "diagnostics")]
        let started = std::time::Instant::now();
        #[cfg(feature = "diagnostics")]
        crate::copystat::add(crate::copystat::C::DynamicAsked, 1);
        let mut guard = self.next.lock().unwrap_or_else(|e| e.into_inner());
        let (next, taken) = &mut *guard;
        let enough = self.free.load(std::sync::atomic::Ordering::Relaxed) >= n
            && n < self.too_long.load(std::sync::atomic::Ordering::Relaxed);
        let n = n as usize;
        let found = enough
            .then(|| dynamic_free_run(taken, n, *next as usize, self.dynamic as usize))
            .flatten();
        let Some(first) = found else {
            if enough {
                self.too_long.fetch_min(n as u32, std::sync::atomic::Ordering::Relaxed);
            }
            static REFUSED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let failures = REFUSED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            if dynamic_refusal_due(failures) {
                tracing::warn!(n, failures, "dynamic descriptor slots: no free run, what asked for it is not made");
            }
            #[cfg(feature = "diagnostics")]
            {
                use crate::copystat::{C, add};
                add(C::DynamicRefused, 1);
                add(C::DynamicNs, started.elapsed().as_nanos() as u64);
            }
            return None;
        };
        #[cfg(feature = "diagnostics")]
        crate::copystat::add(crate::copystat::C::DynamicNs, started.elapsed().as_nanos() as u64);
        set_run(taken, first, n, true);
        self.free.fetch_sub(n as u32, std::sync::atomic::Ordering::Relaxed);
        #[cfg(feature = "diagnostics")]
        drawstat::free_left(self.free.load(std::sync::atomic::Ordering::Relaxed));
        *next = ((first + n) % self.dynamic as usize) as u32;
        Some(self.dynamic_base + first as u32)
    }

    /// Where the `size` bytes at title address `address` (a table's
    /// constant view's constants, a buffer view's bytes) lie in the heap
    /// view, in units of 16 bytes, if they lie in it on 16 bytes: what a
    /// list's dword names with `larp_shader::emit::CONSTANTS_IN_HEAP`
    /// or `BYTES_IN_HEAP`.
    ///
    /// The heap view is a raw view of the title's graphics heap fed in the
    /// card's memory (`crate::heapfeed`: its card buffer, from the heap's
    /// title buffer's start), at the first dynamic slot of a view heap
    /// (`larp_shader::emit::heap_view_slot`, the same number in every
    /// translated shader). It is made once, at the first ask after the card
    /// buffer is made, and never made again or let go: an offset a list
    /// names stands for the run. Memory outside it has no offset (none),
    /// nor has any memory before the card buffer is made, when the heap is
    /// not fed, or when the slot is not the one shaders know.
    pub(crate) fn heap_view(&self, address: u64, size: u32) -> Option<u32> {
        use std::sync::atomic::Ordering::{Acquire, Release};
        let (range, tried) = &self.heap_view;
        let within = |start: u64, end: u64| {
            (address >= start && address + u64::from(size) <= end && (address - start).is_multiple_of(16))
                .then(|| ((address - start) / 16) as u32)
        };
        // (The end is stored last: with it, the start is there.)
        let end = range[1].load(Acquire);
        let start = range[0].load(Acquire);
        if end != 0 {
            return within(start, end);
        }
        // (Tried and not made.)
        if start == u64::MAX {
            return None;
        }
        if self.sampler || self.dynamic == 0 {
            return None;
        }
        if self.dynamic_base != larp_shader::emit::heap_view_slot() {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| {
                tracing::warn!(
                    "heap view: none in a view heap whose first dynamic slot {} is not the slot shaders read it at ({}), \
                     its tables' constants are read through views made at each bind",
                    self.dynamic_base,
                    larp_shader::emit::heap_view_slot()
                );
            });
            return None;
        }
        let mut tried = tried.lock().unwrap_or_else(|e| e.into_inner());
        if *tried {
            let (end, start) = (range[1].load(Acquire), range[0].load(Acquire));
            return if end != 0 { within(start, end) } else { None };
        }
        // The heap fed in the card's memory (`crate::heapfeed`): a raw view
        // of its card buffer, from the heap's title buffer's start. Its
        // callers ask only for bytes of a fed copy, so the card buffer is
        // made; none if it is not (a later ask makes the view).
        let Some((buffer, from, len)) = crate::heapfeed::card_buffer() else {
            return None;
        };
        *tried = true;
        let len = len.min(larp_shader::emit::CONSTANTS_REACH);
        self.raw_at(self.dynamic_base, &buffer, 0, len);
        tracing::debug!(
            "heap view: a raw view of {from:#x}+{len:#x} of the title's graphics heap fed in the card's memory at \
             view heap slot {}; tables' constants there are read through it by offset",
            self.dynamic_base
        );
        range[0].store(from, Release);
        range[1].store(from + len, Release);
        within(from, from + len)
    }

    /// The null slot that ends the title's slots in a view heap, what a
    /// list's entry of no view names.
    pub(crate) fn title_null(&self) -> u32 {
        self.dynamic_base - 1
    }

    /// The title slots this heap has host slots for; fewer than the title's
    /// when the host caps its size.
    pub(crate) fn count(&self) -> u32 {
        self.count
    }

    /// The GPU address of the table of element strides by title slot (view
    /// heaps).
    pub(crate) fn strides_gpu(&self) -> Option<u64> {
        self.strides.as_ref().map(|s| s.1)
    }

    /// The GPU address of the table of raw view shifts by host slot (view
    /// heaps; see the field).
    pub(crate) fn shifts_gpu(&self) -> Option<u64> {
        self.shifts.as_ref().map(|s| s.0)
    }

    /// The table of raw view shifts by host slot (see the field).
    pub(crate) fn shifts_buffer(&self) -> Option<&ID3D12Resource> {
        self.shifts.as_ref().map(|s| &s.1.buffer)
    }

    /// Host slot `index` now holds a view that begins `shift` bytes before
    /// the console's view it was made from (0: any view but a raw buffer
    /// view made so; see the field). Written with the slot's descriptor,
    /// before any list that reads it is submitted.
    pub(crate) fn set_shift(&self, index: u32, shift: u32) {
        write_shift(self.shifts.as_ref().map(|s| &*s.1), index, shift);
    }

    /// The shift in bytes currently recorded for host slot `slot` in this
    /// heap's shift table (0 for non-raw views, out-of-range slots, or heaps
    /// without a shift table; 0, 4, 8 or 12 for raw buffer views;
    /// `SHIFT_STRUCTURE` for acceleration-structure views).
    #[inline]
    pub(crate) fn shift_of(&self, slot: u32) -> u32 {
        self.shifts
            .as_ref()
            .and_then(|s| s.1.held.get(slot as usize))
            .map_or(0, |h| u32::from(h.load(std::sync::atomic::Ordering::Acquire)))
    }

    /// The table's buffer, for a list to hold.
    pub(crate) fn strides_buffer(&self) -> Option<&ID3D12Resource> {
        self.strides.as_ref().map(|s| &s.0)
    }

    /// Makes host slot `index` (title slot `handle`) null again if it shows
    /// `texture` (a texture of `crate::texevents` whose memory the title
    /// released), at the end of its linger. True if it did.
    ///
    /// The linger's end is decided without this lock
    /// (`crate::texevents::lingered`), and a making on a recording thread
    /// may come between that and this: one that begins a hold of the slot
    /// on the released texture it shows, or makes the slot again of that
    /// texture. Made null after it, the slot would read null to every bind
    /// until the hold ends. Every making holds this lock from its read of
    /// the record to the end of its judgement, so the registry is asked
    /// again under it whether the linger is still over
    /// (`crate::texevents::linger_over`), and the slot is made null only
    /// then: the decision and the null are one step to every making.
    pub(crate) fn unmake_shown(&self, index: u32, handle: u64, texture: &ID3D12Resource) -> bool {
        use windows::core::Interface;
        let _stripe = self.made_locks[self.stripes.at(index)]
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let shows = self.kept.get(index as usize).is_some_and(|k| {
            k.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|kept| kept.as_raw() == texture.as_raw())
        });
        if !shows {
            return false;
        }
        if !crate::texevents::linger_over(handle) {
            #[cfg(feature = "diagnostics")]
            super::RECORDS[super::LINGER_REFUSED].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return false;
        }
        // LARP_KEEP_RELEASED: the title's record in the slot still names a live view
        // (it has not written the slot since): the slot goes on showing the texture,
        // as the console's goes on reading that memory, instead of the stand-in
        // (the white phone screen and clothes of 1.2.43 to 1.2.66:
        // `LARP_STANDIN_MARK=released` showed them magenta). The title's next write
        // of the slot replaces it as any making does.
        if self.keeps_released(index, handle, 0) {
            return false;
        }
        #[cfg(feature = "diagnostics")]
        {
            let [tag, i, generation] = super::read_record::<3>(handle);
            crate::texevents::nulled_naming((tag == VIEW_TAG).then(|| view_at(i, generation)).flatten().as_ref());
        }
        self.unmake(index);
        true
    }

    /// LARP_KEEP_RELEASED ([`keep_released_on`]): whether title slot `index`, at
    /// `handle`, about to be made null because what it shows went (`by`: 0 the
    /// end of a registry texture's linger, 1 its view's table entry ended), keeps
    /// showing it instead: the title's record in the slot still names a view that
    /// can be read (it has not written the slot since), and on the console the
    /// slot goes on reading that memory. Without it the slot gets the released
    /// stand-in (`unmake`), white on lit surfaces: the phone screen, clothes and
    /// faces magenta with `LARP_STANDIN_MARK=released`.
    fn keeps_released(&self, index: u32, handle: u64, by: usize) -> bool {
        if !keep_released_on() || index >= self.dynamic_base {
            return false;
        }
        let [tag, i, generation] = super::read_record::<3>(handle);
        if tag != VIEW_TAG || view_at(i, generation).is_none() {
            return false;
        }
        KEPT_RELEASED[by].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        true
    }

    /// Whether title slot `index` holds a host resource for what it shows.
    pub(crate) fn keeps(&self, index: u32) -> bool {
        self.kept.get(index as usize).is_some_and(|k| k.lock().unwrap_or_else(|e| e.into_inner()).is_some())
    }

    /// Returns a cloned handle to the host resource kept at title/host slot `index`.
    pub(crate) fn kept_in(&self, index: u32) -> Option<ID3D12Resource> {
        self.kept
            .get(index as usize)
            .and_then(|k| k.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    /// Weak reference to the backing `kept` slot table for stale-slot validation.
    pub(crate) fn kept_table(&self) -> std::sync::Weak<Vec<Mutex<Option<ID3D12Resource>>>> {
        std::sync::Arc::downgrade(&self.kept)
    }

    /// Unmakes shader-visible descriptor slots whose view table entry has ended
    /// (`descriptor::forget`, because its title `Resource` was released),
    /// releasing both alias-pool and committed texture/buffer references.
    ///
    /// - Uses `ended_entries` (from `descriptor::ended_in`) to look up only
    ///   affected slots in `self.by_table_entry` in O(ended) time, avoiding an
    ///   O(heap_size) scan under `SHADER_HEAPS`.
    /// - Gates each slot on `crate::texevents::linger_over(handle)` under the
    ///   stripe lock (same judgement as [`HostHeap::unmake_shown`]) so a
    ///   lingering/held/freed-held slot is never nulled out from under an
    ///   unsubmitted recording list.
    /// The submission and recording guards protect host descriptors.
    /// Registry-owned releases and statistics are handled by the registry drain.
    /// Keeps `by_table_entry` bounded to current slot ownership: when a slot
    /// changes from `prev_key` to `new_key`, removes the superseded `(index,
    /// prev_key)` pair and inserts `(index, new_key)` if it names a table entry.
    /// Returns `new_made` for reverse-index tracking only when the view has an
    /// owning resource (`view.resources() != [0, 0]`). Ownerless views
    /// (`View::Constant` / `View::Placed`) can be evicted from `VIEWS` while
    /// intentionally keeping their host descriptor live, so they must never be
    /// tracked or reclaimed by a wrapped `ENDED` scan (#2640, 6dbc5a32).
    #[inline]
    fn tracked_reverse_key(new_made: u64, has_owner: bool) -> u64 {
        if has_owner { new_made } else { 0 }
    }

    fn update_reverse_index(
        map: &Mutex<std::collections::HashMap<u32, Vec<(u32, u64)>>>,
        index: u32,
        prev_key: u64,
        new_key: u64,
    ) {
        if prev_key == new_key {
            return;
        }
        let prev_tracked = prev_key != 0 && super::is_table_generation((prev_key >> 32) as u32);
        let new_tracked = new_key != 0 && super::is_table_generation((new_key >> 32) as u32);
        if !prev_tracked && !new_tracked {
            return;
        }
        let mut map = map.lock().unwrap_or_else(|e| e.into_inner());
        if prev_tracked {
            let bucket_key = prev_key as u32;
            if let Some(slots) = map.get_mut(&bucket_key) {
                slots.retain(|&(s, k)| !(s == index && k == prev_key));
                if slots.is_empty() {
                    map.remove(&bucket_key);
                }
            }
        }
        if new_tracked {
            let slots = map.entry(new_key as u32).or_default();
            if !slots.contains(&(index, new_key)) {
                slots.push((index, new_key));
            }
        }
    }

    /// Collects tracked `(slot, table_index, generation)` pairs for deduplicated
    /// `ended_entries` (or all tracked entries when `ENDED` wrapped), filters
    /// them through `filter` against `VIEWS` so a live view that reused a freed
    /// table index is never unmade, and removes only the genuinely ended pairs
    /// from each affected bucket in a single pass.
    fn take_ended_candidates(
        map: &std::sync::Mutex<std::collections::HashMap<u32, Vec<(u32, u64)>>>,
        ended_entries: Option<&[u32]>,
        filter: impl FnOnce(&[(u32, u32, u32)]) -> Vec<(u32, u64)>,
    ) -> Vec<(u32, u64)> {
        let tracked: Vec<(u32, u32, u32)> = {
            let map = map.lock().unwrap_or_else(|e| e.into_inner());
            match ended_entries {
                Some(entries) => {
                    if entries.is_empty() {
                        return Vec::new();
                    }
                    let mut seen_buckets = std::collections::HashSet::with_capacity(entries.len());
                    let mut out = Vec::new();
                    for &entry in entries {
                        if seen_buckets.insert(entry)
                            && let Some(slots) = map.get(&entry)
                        {
                            out.extend(slots.iter().map(|&(slot, key)| (slot, key as u32, (key >> 32) as u32)));
                        }
                    }
                    out
                }
                None => map
                    .values()
                    .flat_map(|v| v.iter().copied())
                    .map(|(slot, key)| (slot, key as u32, (key >> 32) as u32))
                    .collect(),
            }
        };
        if tracked.is_empty() {
            return Vec::new();
        }
        let ended = filter(&tracked);
        if ended.is_empty() {
            return Vec::new();
        }
        let mut by_bucket: std::collections::HashMap<u32, std::collections::HashSet<(u32, u64)>> =
            std::collections::HashMap::new();
        for &(slot, key) in &ended {
            by_bucket.entry(key as u32).or_default().insert((slot, key));
        }
        let mut map = map.lock().unwrap_or_else(|e| e.into_inner());
        for (bucket_key, remove_set) in by_bucket {
            if let Some(slots) = map.get_mut(&bucket_key) {
                slots.retain(|pair| !remove_set.contains(pair));
                if slots.is_empty() {
                    map.remove(&bucket_key);
                }
            }
        }
        ended
    }

    /// Merges any previously deferred candidates with newly ended candidates
    /// (deduplicated) and processes each via `try_unmake`. Returns `(unmade,
    /// has_remaining_deferred)`.
    fn process_ended_candidates(
        deferred_queue: &Mutex<Vec<(u32, u64)>>,
        newly_ended: Vec<(u32, u64)>,
        mut try_unmake: impl FnMut(u32, u64) -> Option<bool>,
    ) -> (usize, bool) {
        let mut candidates = {
            let mut q = deferred_queue.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *q)
        };
        if !newly_ended.is_empty() {
            let mut seen: std::collections::HashSet<(u32, u64)> = candidates.iter().copied().collect();
            for pair in newly_ended {
                if seen.insert(pair) {
                    candidates.push(pair);
                }
            }
        }
        if candidates.is_empty() {
            return (0, false);
        }
        let mut count = 0;
        let mut still_deferred = Vec::new();
        for (index, expected_key) in candidates {
            match try_unmake(index, expected_key) {
                Some(true) => count += 1,
                Some(false) => still_deferred.push((index, expected_key)),
                None => {}
            }
        }
        let has_deferred = !still_deferred.is_empty();
        if has_deferred {
            let mut q = deferred_queue.lock().unwrap_or_else(|e| e.into_inner());
            let mut seen: std::collections::HashSet<(u32, u64)> = q.iter().copied().collect();
            for pair in still_deferred {
                if seen.insert(pair) {
                    q.push(pair);
                }
            }
        }
        (count, has_deferred)
    }

    pub(crate) fn unmake_ended_views(&self, base: u64, step: u64, ended_entries: Option<&[u32]>) -> (usize, bool) {
        let newly_ended = Self::take_ended_candidates(&self.by_table_entry, ended_entries, super::filter_ended_entries);
        Self::process_ended_candidates(&self.deferred_ended, newly_ended, |index, expected_key| {
            let handle = base + u64::from(index) * step;
            let _stripe = self.made_locks[self.stripes.at(index)]
                .0
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !self.made.get(index as usize).is_some_and(|s| s.load(std::sync::atomic::Ordering::Relaxed) == expected_key) {
                return None;
            }
            // The title's slot record still names a live view: the slot keeps its
            // host resource and the normal making path replaces it on next use
            // (as #2640's e954c56c; counted under LARP_KEEP_RELEASED).
            if self.keeps_released(index, handle, 1) {
                return None;
            }
            if !crate::texevents::linger_over(handle) {
                return Some(false);
            }
            self.unmake(index);
            Some(true)
        })
    }

    /// Unmakes any shader-visible descriptor slot holding a host resource
    /// placed in a superseded alias pool heap (`1 <= placement < before`), so
    /// stale descriptor slots cannot pin an old ~600 MB alias pool heap in VRAM.
    pub(crate) fn unmake_stale_pool(&self, before: u64) -> usize {
        let mut stale_indices = Vec::new();
        for (i, slot) in self.kept.iter().enumerate() {
            let guard = slot.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(res) = guard.as_ref() {
                let p = crate::poolheap::resource_placement(res);
                if p != 0 && p < before {
                    stale_indices.push(i as u32);
                }
            }
        }
        let mut count = 0;
        for index in stale_indices {
            let _stripe = self.made_locks[self.stripes.at(index)]
                .0
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let still_stale = self
                .kept
                .get(index as usize)
                .and_then(|k| k.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(crate::poolheap::resource_placement))
                .is_some_and(|p| p != 0 && p < before);
            if still_stale {
                self.unmake(index);
                count += 1;
            }
        }
        count
    }

    /// Whether host slot `index` currently has a non-null made view recorded.
    pub(crate) fn is_made(&self, index: u32) -> bool {
        self.made
            .get(index as usize)
            .is_some_and(|k| k.load(std::sync::atomic::Ordering::Relaxed) != 0)
    }

    /// Whether title slot `index` is currently registered as a buffer slot.
    pub(crate) fn is_buffer_slot(&self, index: u32) -> bool {
        if self.sampler {
            return false;
        }
        let word = (index as usize) >> 6;
        let bit = 1u64 << (index & 63);
        self.is_buffer
            .get(word)
            .is_some_and(|w| w.load(std::sync::atomic::Ordering::Relaxed) & bit != 0)
    }

    /// Runs `f`, a write of a slot's record, under the lock every making
    /// holds over its read of the record and its judgement
    /// (`super::event_record`).
    pub(crate) fn apart<R>(&self, index: u32, f: impl FnOnce() -> R) -> R {
        let lock = &self.made_locks[self.stripes.at(index)].0;
        let _made = match lock.try_lock() {
            Ok(made) => made,
            Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                #[cfg(feature = "diagnostics")]
                super::RECORDS[super::EVENT_WRITES_WAITED].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                lock.lock().unwrap_or_else(|e| e.into_inner())
            }
        };
        f()
    }

    /// Makes host slot `index` null again, as it is before its view is
    /// made: a null view of the kind it held.
    fn unmake(&self, index: u32) {
        let Some(slot) = self.made.get(index as usize) else {
            return;
        };
        let key = slot.swap(0, std::sync::atomic::Ordering::Relaxed);
        if key == 0 {
            return;
        }
        Self::update_reverse_index(&self.by_table_entry, index, key, 0);
        // A plain 2D texture's slot samples grey, not zeros: zeros read through the
        // title's YCoCg and two-channel normals are green, and a car painted
        // from them in that frame stays green (0c155d3).
        let stand_in = match view_at(key as u32, (key >> 32) as u32) {
            Some(view) => {
                self.null_kind[index as usize]
                    .store(null_kind_for(&view), std::sync::atomic::Ordering::Relaxed);
                neutral_for(&view, self.cpu(index), SW_RELEASED)
            }
            // The view's table entry has ended (its resource was released):
            // the view cannot be read, so the slot gets the null of the kind
            // kept at its making (#905). A constant, buffer or unordered
            // buffer slot given a 2D texture null is a mismatched descriptor
            // to a bind that reads it before the title writes it again.
            None => {
                let kind = self.view_null_kind[index as usize].load(std::sync::atomic::Ordering::Relaxed);
                let written = write_retired_null(kind, self.cpu(index));
                self.null_kind[index as usize].store(written, std::sync::atomic::Ordering::Relaxed);
                Stand::Null
            }
        };
        match stand_in {
            Stand::Neutral(texture) => self.keep_shown(index, texture),
            Stand::Tiny(texture) => self.keep(index, Some(texture)),
            Stand::Null => self.keep(index, None),
        }
    }

    /// The title slots that hold buffer views.
    pub(crate) fn buffer_slots(&self) -> Vec<u32> {
        set_bits(&self.is_buffer, 0).collect()
    }

    /// Up to `most` of the title slots that hold buffer views, from slot
    /// `from` up, in order.
    #[cfg(feature = "diagnostics")]
    pub(crate) fn buffer_slots_from(&self, from: u32, most: usize) -> Vec<u32> {
        set_bits(&self.is_buffer, from).take(most).collect()
    }

    /// How many title slots hold buffer views.
    #[cfg(feature = "diagnostics")]
    pub(crate) fn buffer_slot_count(&self) -> usize {
        self.is_buffer.iter().map(|w| w.load(std::sync::atomic::Ordering::Relaxed).count_ones() as usize).sum()
    }

    /// The title slots whose buffer view was written, or went, since the
    /// last call.
    pub(crate) fn buffer_changes(&self) -> Vec<u32> {
        drain_bits(&self.changed)
    }

    /// Whether title slot `index` is among those the next
    /// [`HostHeap::buffer_changes`] gives.
    #[cfg(feature = "diagnostics")]
    pub(crate) fn buffer_changed(&self, index: u32) -> bool {
        self.changed
            .get(index as usize >> 6)
            .is_some_and(|w| w.load(std::sync::atomic::Ordering::Relaxed) & 1 << (index & 63) != 0)
    }

    /// The title gave title slot `index` back to its view pool
    /// (`super::view_slot_freed`): counted in `FREED_SLOTS`. When
    /// `queue_change` is true (i.e. `slotfree` is not active) and the slot
    /// holds a buffer view, the next [`HostHeap::buffer_changes`] gives it so
    /// the pass over heap buffers clears it; when `queue_change` is false,
    /// `slotfree` defers clearing until `view_slot_returning`.
    pub(crate) fn buffer_slot_freed(&self, index: u32, queue_change: bool) {
        use std::sync::atomic::Ordering::Relaxed;
        FREED_SLOTS[0].fetch_add(1, Relaxed);
        if self.sampler {
            return;
        }
        // (The bit set is the set of buffer slots: #3667, #888.)
        if is_buffer_slot_set(&self.is_buffer, index) {
            FREED_SLOTS[1].fetch_add(1, Relaxed);
            if queue_change {
                bit_on(&self.changed, index);
            }
        }
    }

    /// Records what title slot `index` now holds for shaders that pick
    /// buffers from the heap: its element stride in the table, and whether
    /// it is a buffer view at all. Returns `true` if a new dword was written
    /// to the write-combined `t255` (`strides`) table.
    fn note_buffer(&self, index: u32, view: Option<&View>) -> bool {
        if self.sampler {
            return false;
        }
        // Counted: slots written with a placed texture view, and with a
        // view of a texture object.
        match view {
            Some(View::Placed(false, resource, _)) if resource[0] != 1 => {
                PLACED_TEXTURE_SLOTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            Some(View::Shader(r, _)) if crate::resource::buffer_bytes(*r as crate::object::This).is_none() => {
                OBJECT_TEXTURE_SLOTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            _ => {}
        }
        let opt = crate::perf_flags::opt_view_mirror();
        let stride = view.and_then(view_stride);
        // The stride, and in the bits above `VIEW_STRIDE_BITS` whether the
        // view is a typed one of an integer format (its d16 accesses move
        // bits); readers of the stride mask them off.
        let stride_val = stride_table_word(view, stride);
        let mut wrote_wc = false;
        if let Some((_, _, data)) = &self.strides
            && index < larp_shader::emit::SLOT_STRIDES_COUNT
        {
            let write_wc = if opt
                && let Some(held) = self.strides_held.get(index as usize)
            {
                held.swap(stride_val, std::sync::atomic::Ordering::Relaxed) != stride_val
            } else {
                true
            };
            if write_wc {
                // SAFETY: inside the mapping; shaders read it while we write (a
                // dword, either value is one the slot had).
                unsafe { (*data as *mut u32).add(index as usize).write_volatile(stride_val) };
                wrote_wc = true;
            }
        }
        if opt
            && stride.is_none()
            && !is_buffer_slot_set(&self.is_buffer, index)
        {
            return wrote_wc;
        }
        // A write with a buffer view is marked changed even while the slot
        // stays in the set (the view's memory may differ); one without,
        // only when it takes the slot out of the set, in one atomic step
        // (#888): a write with a buffer view on another thread cannot land
        // between a look and the clear.
        let was = if stride.is_some() {
            bit_on(&self.is_buffer, index);
            true
        } else {
            bit_off(&self.is_buffer, index)
        };
        // A slot the heap pass itself makes on this thread is one it is
        // looking at now: it resolves the view it was given, so naming the
        // slot for the next pass would only make that pass look at every
        // slot of a whole walk a second time (measured: 70,149 of 72,800
        // found the same, 60-180 ms of a frame). A title write on another
        // thread names its slot as before.
        if was {
            name_for_next_pass(&self.changed, index);
        }
        wrote_wc
    }

    /// Gives back `n` dynamic slots from `first` (an index [`dynamic`]
    /// returned).
    ///
    /// [`dynamic`]: HostHeap::dynamic
    pub(crate) fn release(&self, first: u32, n: u32) {
        let Some(at) = first.checked_sub(self.dynamic_base) else {
            return;
        };
        let old = release_dynamic_slots(
            &self.next,
            &self.kept,
            &self.dynamic_kept,
            self.dynamic_base,
            self.dynamic,
            at,
            n,
            |given| {
                self.free.fetch_add(given, std::sync::atomic::Ordering::Relaxed);
                self.too_long.store(u32::MAX, std::sync::atomic::Ordering::Relaxed);
            },
        );
        if !old.is_empty() {
            crate::host::retire_release(0, old);
        }
    }

    /// Why slot `index` reads nothing although made from a placed texture
    /// view or a buffer view, or that its buffer view is structured and
    /// read raw (`crate::nullviews`; 0: it does not, or holds no such view).
    #[cfg(feature = "diagnostics")]
    pub(crate) fn null_why(&self, index: u32) -> u8 {
        self.null_why.get(index as usize).map_or(0, |w| w.load(std::sync::atomic::Ordering::Relaxed))
    }

    #[cfg(feature = "diagnostics")]
    pub(crate) fn set_null_why(&self, index: u32, why: u8) {
        if let Some(w) = self.null_why.get(index as usize) {
            w.store(why, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// Makes slot `index` read nothing: a null view matching the kind `was`
    /// previously held (or a null buffer view when `was_buffer` is set), or a
    /// plain sampler, keeping `null_kind` in sync with the written descriptor.
    fn make_null_was(&self, index: u32, was: u64, was_buffer: bool) {
        let kind = if self.sampler {
            self.null_sampler(index);
            NULL_KIND_OTHER
        } else if was != 0 && was != REMADE_AWAY {
            match view_at(was as u32, (was >> 32) as u32) {
                Some(old) => {
                    null_for(&old, self.cpu(index));
                    null_kind_for(&old)
                }
                None if was_buffer => {
                    null_buffer_view(self.cpu(index));
                    NULL_KIND_BUF_SRV
                }
                None => {
                    null_view(self.cpu(index));
                    NULL_KIND_DEFAULT_SRV
                }
            }
        } else if was_buffer {
            null_buffer_view(self.cpu(index));
            NULL_KIND_BUF_SRV
        } else {
            null_view(self.cpu(index));
            NULL_KIND_DEFAULT_SRV
        };
        if let Some(k) = self.null_kind.get(index as usize) {
            k.store(kind, std::sync::atomic::Ordering::Relaxed);
        }
        self.set_shift(index, 0);
        #[cfg(feature = "diagnostics")]
        self.set_null_why(index, 0);
        if !self.held_by_lists(index) {
            self.keep(index, None);
        }
    }

    /// Whether slot `index` keeps nothing itself: a slot past the title's.
    /// What a list's single slot shows is held by the list, and what
    /// another user kept in the slot went when the slot was given back
    /// ([`HostHeap::release`]).
    fn held_by_lists(&self, index: u32) -> bool {
        index >= self.count
    }

    /// Makes slot `index` (a single slot of a list) from `view`, a null view if the host cannot: the host resource it
    /// shows, for the list to hold.
    pub(crate) fn make_held(&self, index: u32, view: &View) -> Option<ID3D12Resource> {
        #[cfg(feature = "diagnostics")]
        {
            crate::nullviews::clear();
            crate::nullviews::path(crate::nullviews::PATH_LIST);
        }
        // A sampler's record in a view heap is never made (`sampler_in_views`):
        // the null-view path below covers it.
        let kept = if !self.sampler && sampler_in_views(view, "a slot made for a list") {
            None
        } else {
            make(view, self.cpu(index))
        };
        // Plain 2D SRVs bind `Host`'s `'static` neutral texture instead of
        // null zeros; `Host` owns it for the process lifetime, so command
        // lists do not need to clone or retain it in `HostList::held`. A
        // tiny copy (`super::tiny`) is held by the list, as a made view's
        // resource is.
        let tiny = match kept.is_none().then(|| neutral_for(view, self.cpu(index), SW_FOR_LIST)) {
            Some(Stand::Tiny(texture)) => Some(texture),
            _ => None,
        };
        self.set_shift(index, kept.as_ref().map_or(0, |k| k.1));
        let kept = kept.map(|k| k.0);
        #[cfg(feature = "diagnostics")]
        self.set_null_why(index, crate::nullviews::last());
        #[cfg(feature = "diagnostics")]
        if let Some(Some(resource)) = &kept {
            crate::host::shown_after_let_go(resource, index, "held by a list");
        }
        kept.flatten().or(tiny)
    }

    /// Makes slot `index` (as [`HostHeap::make_held`]) a null view of the
    /// kind `view` is.
    pub(crate) fn make_null_for(&self, index: u32, view: &View) {
        null_for(view, self.cpu(index));
        self.set_shift(index, 0);
    }

    /// LARP_KEEP_SHOWN ([`keep_shown_on`]): whether title slot `index`, made
    /// last from record `prev_made` and showing a texture (not the stand-in),
    /// goes on showing it now that it is written with `new`, a texture view
    /// the host cannot make yet. Only where `new` is plausibly the same
    /// texture ([`kin_kept`]); never a list's own slot, whose last view was
    /// another draw's.
    fn keeps_meanwhile(&self, index: u32, prev_made: u64, new: &View) -> bool {
        if !keep_shown_on() || prev_made == 0 || index >= self.dynamic_base || matches!(new, View::Shader(0, _)) {
            return false;
        }
        let Some(shown) = self
            .kept
            .get(index as usize)
            .and_then(|k| k.lock().unwrap_or_else(|e| e.into_inner()).clone())
            .filter(|r| !is_standin(r))
        else {
            return false;
        };
        // The slot's last record has usually ended by now (the title wrote the slot again,
        // which ends it): then the texture the slot keeps is compared with the new view's.
        match view_at(prev_made as u32, (prev_made >> 32) as u32) {
            Some(old) => kin_kept(&old, new),
            None => kin_kept_host(&shown, new),
        }
    }

    /// Slot `index` now views `resource` (or nothing of the host's).
    fn keep(&self, index: u32, resource: Option<ID3D12Resource>) {
        #[cfg(feature = "diagnostics")]
        if let Some(resource) = &resource {
            crate::host::shown_after_let_go(resource, index, "kept by the slot");
        }
        let shows_texture = resource.is_some();
        // A running submission may still read the old resource through this slot.
        if let Some(old) = keep_slot(&self.kept, &self.dynamic_kept, self.dynamic_base, index, resource) {
            if index < self.dynamic_base {
                last_shown_note(self.cpu(index).ptr as u64, &old, shows_texture);
            }
            crate::host::retire_release(0, old);
        } else if shows_texture && index < self.dynamic_base {
            last_shown_note_shows(self.cpu(index).ptr as u64);
        }
    }

    /// Slot `index` now views `resource`. A slot that held it already is
    /// left as it is: the views made at a bind are nearly all of one buffer
    /// (the fed heap's), and a reference taken and the old one
    /// retired for each is a count all recording threads write, and with a
    /// submission running a lock they share and an allocation.
    fn keep_shown(&self, index: u32, resource: &ID3D12Resource) {
        use windows::core::Interface;
        #[cfg(feature = "diagnostics")]
        crate::host::shown_after_let_go(resource, index, "kept by the slot");
        // As in `keep`.
        if let Some(old) = keep_shown_slot(
            &self.kept,
            &self.dynamic_kept,
            self.dynamic_base,
            index,
            resource,
            |k, r| k.as_raw() == r.as_raw(),
        ) {
            if index < self.dynamic_base {
                last_shown_note(self.cpu(index).ptr as u64, &old, !is_standin(resource));
            }
            crate::host::retire_release(0, old);
        }
    }

    /// LARP_KEEP_SHOWN: title slot `index`, made now with `new`, a texture view the
    /// host cannot make yet, shows again the texture it lost a moment ago
    /// ([`last_shown_note`]) where that is plausibly the same texture: the title
    /// ended the slot's last view (or wrote it null) before writing this one, so
    /// [`Self::keeps_meanwhile`] has nothing left to keep.
    fn reshows(&self, index: u32, new: &View) -> bool {
        if !keep_shown_on() || index >= self.dynamic_base {
            return false;
        }
        let View::Placed(false, resource, desc) = new else { return false };
        if resource[0] == 1 {
            return false;
        }
        use std::sync::atomic::Ordering::Relaxed;
        RESHOW[RESHOW_ASKED].fetch_add(1, Relaxed);
        RESHOW_WHY.with(|w| w.set(RESHOW_NONE_HELD));
        let at = self.cpu(index);
        let Some(texture) = last_shown_take(at.ptr as u64) else {
            RESHOW[RESHOW_NONE_HELD].fetch_add(1, Relaxed);
            return false;
        };
        let Some(host) = host() else { return false };
        let shown = (|| {
            if !kin_kept_host(&texture, new) {
                RESHOW[RESHOW_NOT_KIN].fetch_add(1, Relaxed);
                RESHOW_WHY.with(|w| w.set(RESHOW_NOT_KIN));
                // (Samples, for what differs.)
                static SAID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                if SAID.fetch_add(1, Relaxed) < 24 {
                    // SAFETY: a live resource of ours.
                    let have = unsafe { texture.GetDesc() };
                    let want = crate::resource::placed_host_desc(resource);
                    tracing::info!(
                        "stand-in: a held texture not shown again (not the same kind): held dim {} {}x{}x{} format {} levels {}; the new view's texture {}",
                        have.Dimension.0, have.Width, have.Height, have.DepthOrArraySize, have.Format.0, have.MipLevels,
                        want.map_or("(no host description)".to_string(), |w| format!(
                            "dim {} {}x{}x{} format {} levels {}",
                            w.Dimension.0, w.Width, w.Height, w.DepthOrArraySize, w.Format.0, w.MipLevels
                        ))
                    );
                }
                return false;
            }
            let Ok(words) = <[u32; 10]>::try_from(&desc[..10]) else { return false };
            let mut d = srv_desc(&words);
            // The held texture is the slot's last one, often fewer levels than the
            // new view names (a streamed texture's): all of its own levels.
            if d.ViewDimension != D3D12_SRV_DIMENSION_TEXTURE2D {
                RESHOW[RESHOW_REFUSED].fetch_add(1, Relaxed);
                RESHOW_WHY.with(|w| w.set(RESHOW_REFUSED));
                return false;
            }
            d.Anonymous.Texture2D = D3D12_TEX2D_SRV { MostDetailedMip: 0, MipLevels: u32::MAX, PlaneSlice: 0, ResourceMinLODClamp: 0.0 };
            if !fits(&texture, Some(&mut d.Format), false, &[]) {
                RESHOW[RESHOW_REFUSED].fetch_add(1, Relaxed);
                RESHOW_WHY.with(|w| w.set(RESHOW_REFUSED));
                return false;
            }
            // SAFETY: a live texture and a slot of our heap.
            unsafe { host.device.CreateShaderResourceView(&texture, Some(&d), at) };
            true
        })();
        if !shown {
            crate::host::retire_release(0, texture);
            return false;
        }
        RESHOW_WHY.with(|w| w.set(0));
        crate::shows::wrote(at, Some(&texture), "as the texture it showed a moment ago");
        self.keep(index, Some(texture));
        true
    }

    /// Makes slot `index` (a dynamic one) a raw buffer view of `len` bytes
    /// of `buffer` from byte `offset` (a multiple of 16): a root SRV with a
    /// size, whose reads past it return zeros instead of reaching whatever
    /// the host placed after the buffer.
    pub(crate) fn raw_at(&self, index: u32, buffer: &ID3D12Resource, offset: u64, len: u64) {
        let Some(host) = host() else { return };
        let elements = (len / 4).clamp(1, u64::from(u32::MAX)) as u32;
        let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_R32_TYPELESS,
            ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Buffer: D3D12_BUFFER_SRV {
                    FirstElement: offset / 4,
                    NumElements: elements,
                    StructureByteStride: 0,
                    Flags: D3D12_BUFFER_SRV_FLAG_RAW,
                },
            },
        };
        crate::byteviews::srv(&host.device, buffer, &desc, 4, self.cpu(index));
        self.set_shift(index, 0);
        self.keep_shown(index, buffer);
    }

    /// Makes slot `index` (a dynamic one) a raw buffer view that reads
    /// zeros.
    pub(crate) fn null_raw_at(&self, index: u32) {
        null_buffer_view(self.cpu(index));
        self.set_shift(index, 0);
        self.keep(index, None);
    }

    /// Makes slot `index` (a dynamic one) a raw unordered access view of
    /// `len` bytes of `buffer` from byte `offset` (a multiple of 16): a
    /// root UAV with a size, whose accesses past it do nothing instead of
    /// reaching whatever the host placed after the buffer.
    pub(crate) fn raw_uav_at(&self, index: u32, buffer: &ID3D12Resource, offset: u64, len: u64) {
        let Some(host) = host() else { return };
        let elements = (len / 4).clamp(1, u64::from(u32::MAX)) as u32;
        let desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
            Format: DXGI_FORMAT_R32_TYPELESS,
            ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
            Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                Buffer: D3D12_BUFFER_UAV {
                    FirstElement: offset / 4,
                    NumElements: elements,
                    StructureByteStride: 0,
                    CounterOffsetInBytes: 0,
                    Flags: D3D12_BUFFER_UAV_FLAG_RAW,
                },
            },
        };
        // SAFETY: a slot of our heap and a live buffer covering the range.
        unsafe {
            host.device.CreateUnorderedAccessView(
                buffer,
                None::<&ID3D12Resource>,
                Some(&desc),
                self.cpu(index),
            );
            crate::shows::wrote(self.cpu(index), Some(buffer), "as a root view's raw buffer view")
        };
        self.set_shift(index, 0);
        self.keep_shown(index, buffer);
    }

    /// Makes slot `index` (a dynamic one) a raw unordered access view of
    /// nothing: reads give zeros, writes are dropped.
    pub(crate) fn null_raw_uav_at(&self, index: u32) {
        self.keep(index, None);
        self.set_shift(index, 0);
        let Some(host) = host() else { return };
        let desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
            Format: DXGI_FORMAT_R32_TYPELESS,
            ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
            Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                Buffer: D3D12_BUFFER_UAV {
                    NumElements: 1,
                    Flags: D3D12_BUFFER_UAV_FLAG_RAW,
                    ..Default::default()
                },
            },
        };
        // SAFETY: a slot of our heap; a null resource is allowed with a desc.
        unsafe {
            host.device.CreateUnorderedAccessView(
                None::<&ID3D12Resource>,
                None::<&ID3D12Resource>,
                Some(&desc),
                self.cpu(index),
            )
        };
        crate::shows::wrote(self.cpu(index), None, "null");
    }

    /// The shader-visible handle of slot `index`.
    pub(crate) fn gpu_handle(&self, index: u32) -> D3D12_GPU_DESCRIPTOR_HANDLE {
        D3D12_GPU_DESCRIPTOR_HANDLE {
            ptr: self.gpu + u64::from(index) * u64::from(self.step),
        }
    }

    pub(crate) fn step(&self) -> u32 {
        self.step
    }

    pub(crate) fn cpu(&self, index: u32) -> D3D12_CPU_DESCRIPTOR_HANDLE {
        D3D12_CPU_DESCRIPTOR_HANDLE {
            ptr: self.cpu + index as usize * self.step as usize,
        }
    }

    /// Makes host slot `index` from the record the title has at `handle`
    /// again, changed or not (`super::remake`), as `by` makes it: as
    /// [`HostHeap::mirror_by`], with the record taken for changed
    /// ([`HostHeap::make_from`]'s `again`).
    pub(crate) fn remake(&self, index: u32, handle: u64, by: By) {
        #[cfg(feature = "diagnostics")]
        super::RECORDS[super::REMADE_ANY].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let _ = self.make_from(index, handle, by, true);
    }

    /// [`HostHeap::mirror_by`] for a draw (`for_draw`), else as at the
    /// title's write of the record.
    pub(crate) fn mirror(&self, index: u32, handle: u64, for_draw: bool) -> Option<View> {
        self.mirror_by(index, handle, if for_draw { By::Draw } else { By::Write })
    }

    /// Makes host slot `index` from the record the title has at `handle`
    /// if it changed since, and returns the view recorded there. Buffer
    /// views are made only for draws ([`By::Draw`]), which also copy their
    /// data: a host copy of a buffer is made on first use.
    pub(crate) fn mirror_by(&self, index: u32, handle: u64, by: By) -> Option<View> {
        self.make_from(index, handle, by, false)
    }

    /// [`HostHeap::mirror_by`]; `again`: the record is taken for changed
    /// whether it is or not ([`HostHeap::remake`]).
    ///
    /// The record is read under the lock over `made` and judged under it
    /// to the end: a making that read it before the lock could make the
    /// slot from a record older than the one a making on another thread
    /// made it from meanwhile, and the layer's writes of a record the
    /// slot's own (`super::event_record`) are made under it.
    ///
    /// `made` keeps the key of the record each slot was last made from: 0
    /// for a slot null or left for later, [`REMADE_AWAY`] for one that
    /// shows a view made from its record although that record names
    /// another texture now (kept on it by a hold, `crate::texevents::hold`):
    /// any making of the record makes the slot, and a record of no view
    /// makes it null.
    fn make_from(&self, index: u32, handle: u64, by: By, again: bool) -> Option<View> {
        let _zone = larp_tracy::zone_fine!("views: mirror a title slot");
        let for_draw = by == By::Draw;
        // Diagnostics: the title slots device calls write (they must lie
        // below the host's own regions).
        #[cfg(feature = "diagnostics")]
        if !for_draw {
            use std::sync::atomic::Ordering::Relaxed;
            DEVICE_WRITES[0].fetch_max(u64::from(index) + 1, Relaxed);
            if index >= self.count {
                DEVICE_WRITES[1].fetch_add(1, Relaxed);
            }
        }
        if index >= self.count {
            // Diagnostic (NVIDIA heap cap): the highest title slot past the
            // host heap seen so far.
            static HIGHEST: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            if HIGHEST.fetch_max(index, std::sync::atomic::Ordering::Relaxed) < index {
                tracing::warn!(
                    index,
                    count = self.count,
                    for_draw,
                    "host view heap: a title slot past its end, not made"
                );
            }
            return None;
        }
        // Lock-free fast path for already-published draw view slots: avoids
        // acquiring `made_locks` across all 8 recording threads when the slot
        // is unchanged (`!self.sampler && for_draw && !again`). Every mutation
        // clears `self.made[index]` to 0 with `AcqRel` before touching the D3D12
        // descriptor or `kept` state and publishes `key` with `Release` only
        // after all state is committed.
        #[cfg(not(feature = "diagnostics"))]
        if !self.sampler && for_draw && !again {
            let [tag, i, generation] = super::read_record::<3>(handle);
            if tag == VIEW_TAG {
                let key = u64::from(generation) << 32 | u64::from(i);
                if key != 0
                    && self.made[index as usize].load(std::sync::atomic::Ordering::Acquire) == key
                    && let Some(view) = view_at(i, generation)
                {
                    return Some(view);
                }
            }
        }
        let stripe = &self.made_locks[self.stripes.at(index)].0;
        #[cfg(not(feature = "diagnostics"))]
        let _made_guard = stripe.lock().unwrap_or_else(|e| e.into_inner());
        // For a draw, the wait is timed only when another thread holds
        // the lock.
        #[cfg(feature = "diagnostics")]
        let _made_guard = {
            let free = if for_draw {
                drawstat::add(drawstat::LOOKED, 1);
                stripe.try_lock().ok()
            } else {
                None
            };
            free.unwrap_or_else(|| {
                let _blocked = for_draw.then(|| drawstat::span(drawstat::LOCK_WAITS, drawstat::LOCK_T));
                stripe.lock().unwrap_or_else(|e| e.into_inner())
            })
        };
        let prev_made = self.made[index as usize].load(std::sync::atomic::Ordering::Relaxed);
        let [tag, i, generation] = super::read_record::<3>(handle);
        // Generations start at 1, so a made slot's key is never 0.
        let key = u64::from(generation) << 32 | u64::from(i);
        let view = (tag == VIEW_TAG).then(|| view_at(i, generation)).flatten();
        // (Written over or freed since: the submission's.)
        if by == By::Ahead && !view.as_ref().is_some_and(crate::texevents::takes) {
            return None;
        }
        // A slot the title freed while it showed a texture of
        // `crate::texevents`' registry keeps showing it until the title's
        // pool has it back, for the lists that may pick it by an index from
        // before the free (`crate::texevents::freed_held`; made null then
        // by `crate::slotfree`). Asked only of a making that would change
        // the slot.
        let current = if view.is_some() { key } else { 0 };
        if (again || prev_made != current) && crate::texevents::freed_held(handle, view.as_ref(), for_draw) {
            return view;
        }
        // Keep freed buffer and non-registry slots showing their valid host
        // descriptor, kept resource, and stride entry while waiting in
        // `slotfree` for in-flight GPU submissions to finish.
        if view.is_none() && crate::slotfree::waits(handle) {
            return None;
        }
        let Some(view) = view else {
            // Not a view of ours (never written, or of a resource the
            // title released): nothing to read.
            if prev_made != 0 {
                #[cfg(feature = "diagnostics")]
                {
                    let buffer = is_buffer_slot_set(&self.is_buffer, index);
                    let was = prev_made;
                    let what = || match view_at(was as u32, (was >> 32) as u32) {
                        _ if was == REMADE_AWAY => "a record that named another texture since".to_string(),
                        // The title makes views of no resource (null views): nothing to describe.
                        Some(View::Shader(0, _)) | Some(View::Unordered(0, _, _)) => {
                            "a view of no resource (a null view of the title's)".to_string()
                        }
                        // (A view in the table is of a resource the title has not released.)
                        Some(View::Shader(r, _)) | Some(View::Unordered(r, _, _)) => {
                            format!("a view of an object, {}", crate::resource::shape(r as crate::object::This))
                        }
                        Some(View::Placed(_, resource, _)) => format!(
                            "a placed view: resource dimension {} {}x{} format {}",
                            resource[0], resource[4], resource[6], resource[8]
                        ),
                        Some(_) => "a view of another kind".to_string(),
                        None => "a view that has ended".to_string(),
                    };
                    let showed = crate::slotfree::nulled(handle, buffer, what, || {
                        let kept =
                            self.kept.get(index as usize).is_some_and(|k| k.lock().unwrap_or_else(|e| e.into_inner()).is_some());
                        let from = match view_at(was as u32, (was >> 32) as u32) {
                            _ if was == REMADE_AWAY => "a record that named another texture since".to_string(),
                            Some(View::Placed(buffer, resource, desc)) => {
                                let at = u64::from(desc[10]) | u64::from(desc[11]) << 32;
                                format!(
                                    "a placed view (buffer {buffer}, resource dimension {}, view dimension {}) at {at:#x}, \
                                     a mip handle {}",
                                    resource[0],
                                    desc[1],
                                    crate::mips::is_handle(at)
                                )
                            }
                            Some(View::Shader(_, desc)) => {
                                format!("a view of an object, view dimension {:?}", desc.map(|d| d[1]))
                            }
                            Some(_) => "a view of another kind".to_string(),
                            None => "a view that has ended".to_string(),
                        };
                        format!(
                            "by {by:?}{}, made from {from}; a host resource kept {kept}; its null reason before {}",
                            if again { " (made again)" } else { "" },
                            self.null_why(index)
                        )
                    });
                    // The texture the slot lets go of with this null
                    // (`crate::host::let_go_at_null`).
                    let kept = self
                        .kept
                        .get(index as usize)
                        .and_then(|k| k.lock().unwrap_or_else(|e| e.into_inner()).clone());
                    if let (Some(showed), Some(texture)) = (showed, kept) {
                        crate::host::let_go_at_null(&texture, index, handle, &showed, || {
                            use windows::core::Interface;
                            let mut first = Vec::new();
                            let mut n = 0;
                            for (i, k) in self.kept.iter().enumerate() {
                                if i != index as usize
                                    && k.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|k| k.as_raw() == texture.as_raw())
                                {
                                    n += 1;
                                    if first.len() < 8 {
                                        first.push(i as u32);
                                    }
                                }
                            }
                            (n, first)
                        });
                    }
                }
                let was_buffer = self.is_buffer_slot(index);
                let prev_key = self.made[index as usize].swap(0, std::sync::atomic::Ordering::Release);
                Self::update_reverse_index(&self.by_table_entry, index, prev_key, 0);
                let _sampler_write = self.sampler_sync.as_deref().map(SamplerSync::begin_write);
                // Clear t255[index] and flush write-combined stores before
                // replacing the descriptor so a shader checking the stride
                // table cannot observe a null write ahead of t255 == 0.
                publish_slot_transition(
                    false,
                    || self.note_buffer(index, None),
                    wc_store_fence,
                    || self.make_null_was(index, prev_made, was_buffer),
                );
                crate::texevents::not_shown(handle);
                let _ = _sampler_write.as_ref().map(|w| w.waited);
            } else {
                if (for_draw || by == By::Drain) && self.note_buffer(index, None) {
                    // Left for later and stale since (or returning from
                    // `slotfree`): flush the cleared t255 entry out of WC
                    // buffers before the slot is reused.
                    wc_store_fence();
                }
                if !for_draw {
                    // (A slot made null meanwhile whose record names no view now:
                    // a hold of it is over; the title's write ends it, not a bind.)
                    crate::texevents::not_held(handle);
                }
            }
            return None;
        };
        if !again && prev_made == key {
            // The title wrote back the view the slot shows: a hold of the
            // slot for another record is over.
            if !for_draw {
                crate::texevents::record_as_made(handle);
            }
        } else {
            // A record of `crate::texevents` whose texture's copy may not
            // have run before a list that reads this slot: the slot keeps
            // showing the same texture at its old levels until it has
            // (`crate::texevents::hold`; made then by the drain).
            let event = crate::texevents::takes(&view);
            // (Asked above too: a texture object may lie there since.)
            if by == By::Ahead && !event {
                return Some(view);
            }
            let mut making = None;
            // (What the registry had for the record when that was decided:
            // the slot is made of it.)
            let mut judged = None;
            if event {
                match crate::texevents::hold(handle, key, &view, for_draw, by == By::Ahead) {
                    crate::texevents::Hold::Leave => {
                        crate::smallwins::count(crate::smallwins::Count::AheadLeft, 1);
                        return Some(view);
                    }
                    crate::texevents::Hold::Keep => {
                        // Made again and kept: the slot shows what it was
                        // made of from this record, which names another
                        // texture now; the making that ends the hold makes
                        // it ([`REMADE_AWAY`]).
                        if again && prev_made == key {
                            let prev_key = self.made[index as usize].swap(REMADE_AWAY, std::sync::atomic::Ordering::Relaxed);
                            Self::update_reverse_index(&self.by_table_entry, index, prev_key, 0);
                            #[cfg(feature = "diagnostics")]
                            super::RECORDS[super::REMADE_KEPT].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        }
                        return Some(view);
                    }
                    crate::texevents::Hold::Make(m, found) => (making, judged) = (m, Some(found)),
                }
            } else {
                // A record that is not the registry's (a buffer view, a
                // structure view, another texture's): the slot shows no
                // texture of the registry from here on, and a hold of it
                // is over. (A buffer view in a slot made from nothing, as
                // buffer views written are, showed no texture: the registry
                // is not asked.)
                if view.is_buffer() && prev_made == 0 {
                    crate::texevents::not_held(handle);
                } else {
                    crate::texevents::not_shown(handle);
                }
            }
            // Order write-combined `t255` (`strides`) updates against descriptor
            // heap and `t253` (`shifts`) updates with a hardware WC store fence
            // (`wc_store_fence`): unpublishing clears `t255` and flushes WC
            // buffers before overwriting with a non-buffer descriptor; publishing
            // writes the descriptor and shift, flushes WC buffers, then writes
            // the non-zero stride or `SLOT_STRIDE_CBV` sentinel.
            let publishes_stride = view_stride(&view).is_some() || matches!(view, View::Constant(..));
            publish_slot_transition(
                publishes_stride,
                || self.note_buffer(index, Some(&view)),
                wc_store_fence,
                || {
                    // A view of a texture object that has no host copy yet waits
                    // for it, as buffer views wait for a draw: the slot is made
                    // when the texture gets its copy (`super::make_waiting`), or
                    // here when a draw reads the slot through a table. One the
                    // title fills and has stated written does not wait: the copy
                    // is made here, and its making queues its fill from the
                    // statement ahead of the next submission's lists
                    // (`crate::texevents` `object_made`); until then the copy holds
                    // the zeros a null slot reads. Not inside a submission's drain,
                    // whose lists that fill would be sent behind: there the slot
                    // waits and the next submission makes copy and slot
                    // (`super::stated_late`).
                    let waiting = if for_draw { None } else { view.waiting_texture() };
                    let waiting = waiting.filter(|&texture| {
                        let object = texture as crate::object::This;
                        if !crate::resource::title_fills(object) || !crate::texevents::object_told(object) {
                            return true;
                        }
                        if by == By::Drain {
                            super::stated_late(texture);
                        }
                        #[cfg(feature = "diagnostics")]
                        super::MAKINGS[if by == By::Drain { super::COPY_LEFT_BY_DRAIN } else { super::COPY_AT_WRITE }]
                            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        by == By::Drain
                    });
                    if let Some(texture) = waiting {
                        super::wait_for(texture, handle);
                        // A statement recorded between the question above and the
                        // slot's waiting found no slot to make the copy for
                        // (`crate::texevents` `feed`): asked again now that the
                        // slot waits, and the next submission makes the copy.
                        let object = texture as crate::object::This;
                        if by != By::Drain && crate::resource::title_fills(object) && crate::texevents::object_told(object) {
                            super::stated_late(texture);
                        }
                    }
                    let later = !for_draw && (view.is_buffer() || waiting.is_some());
                    // Invalidate lock-free fast-path readers (`make_from` and
                    // `sampler_ready`) before mutating the D3D12 descriptor or
                    // `kept` state, then publish `published_made` with `Release`
                    // only after all slot state is committed below.
                    let new_made = if later { 0 } else { key };
                    let mut published_made = new_made;
                    let prev_key = self.made[index as usize].swap(0, std::sync::atomic::Ordering::AcqRel);
                    let tracked_new = Self::tracked_reverse_key(new_made, view.resources() != [0, 0]);
                    Self::update_reverse_index(&self.by_table_entry, index, prev_key, tracked_new);
                    let _sampler_write = self.sampler_sync.as_deref().map(SamplerSync::begin_write);
                    let _ = _sampler_write.as_ref().map(|w| w.waited);
                    #[cfg(feature = "diagnostics")]
                    let _making = for_draw.then(|| {
                        drawstat::add(drawstat::MADE_BUFFERS, u64::from(view.is_buffer()));
                        drawstat::span(drawstat::MADE, drawstat::MADE_T)
                    });
                    #[cfg(feature = "diagnostics")]
                    {
                        use crate::nullviews as n;
                        n::clear();
                        n::path(if for_draw { n::PATH_DRAW } else { n::PATH_WRITTEN });
                    }
                    // With the bytes a raw buffer view begins early by.
                    // (Why the slot is left without a view, for the stand-in line.)
                    let mut standin_why = SW_NOT_MADE;
                    let kept = if later {
                        standin_why = SW_WAITING;
                        None
                    } else if let Some(title) = super::structure_address(&view) {
                        standin_why = SW_STRUCTURE;
                        // A structure view: the host top level at its address
                        // (`crate::rt`, programs that pick it from the heap), its
                        // shift the mark those programs trace only a slot with.
                        crate::rt::show(handle, title, self.cpu(index))
                            .map(|k| (Some(k), larp_shader::emit::SHIFT_STRUCTURE))
                    } else if let Some(found) = judged {
                        // A placed texture of the registry (every such record was
                        // judged above): the texture `crate::texevents::hold` found
                        // for it, under which it noted the slot in the same step,
                        // so a mip handle's exchange or a release after the
                        // judgement finds the slot and acts on it once this making
                        // lets the lock go.
                        let event = make_event_found(self.cpu(index), found.take());
                        match (&event, making) {
                            // No entry for it yet: the slot reads null and is not
                            // counted made, so the record's event, which writes
                            // the same words, makes it. (Or the texture could not
                            // be shown.) It shows nothing of the registry.
                            (None, _) => {
                                standin_why = SW_REGISTRY;
                                published_made = 0;
                                Self::update_reverse_index(&self.by_table_entry, index, tracked_new, 0);
                                crate::texevents::unshown(handle);
                            }
                            (Some(_), Some(m)) => crate::texevents::slot_made(m),
                            (Some(_), None) => {}
                        }
                        event.map(|(kept, _)| (kept, 0))
                    } else if !self.sampler && sampler_in_views(&view, "a title slot mirrored") {
                        None
                    } else {
                        make(&view, self.cpu(index))
                    };
                    let mut skip_keep_none = false;
                    let mut stand_in = Stand::Null;
                    if !self.sampler {
                        self.view_null_kind[index as usize]
                            .store(retired_null_kind(&view, kept.as_ref().and_then(|(object, _)| object.as_ref())),
                                std::sync::atomic::Ordering::Relaxed);
                    }
                    if kept.is_none() && !self.sampler {
                        let wanted = null_kind_for(&view);
                        if standin_why != SW_STRUCTURE && self.reshows(index, &view) {
                            // LARP_KEEP_SHOWN: shown again (made by `reshows`, and kept),
                            // ahead of the mirror's skip, which would leave the slot as
                            // its unmaking left it (null or the stand-in).
                            skip_keep_none = true;
                            MISS.with(|m| m.set(MISS_OTHER));
                            KEPT_MEANWHILE[2 + usize::from(standin_why == SW_WAITING)]
                                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        } else if crate::perf_flags::opt_view_mirror()
                            && prev_made == 0
                            && wanted != NULL_KIND_OTHER
                            && self.null_kind[index as usize].load(std::sync::atomic::Ordering::Relaxed) == wanted
                        {
                            skip_keep_none = true;
                        } else if standin_why != SW_STRUCTURE && self.keeps_meanwhile(index, prev_made, &view) {
                            // LARP_KEEP_SHOWN: the slot goes on showing the texture it
                            // showed until the new one's view is made (its remaking is
                            // as without it: by the registry, the title's next write or
                            // the copy's waiting slot), not the grey stand-in.
                            skip_keep_none = true;
                            MISS.with(|m| m.set(MISS_OTHER));
                            KEPT_MEANWHILE[usize::from(standin_why == SW_WAITING)].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        } else {
                            // A plain 2D texture waiting for its upload samples grey meanwhile,
                            // not zeros (see `unmake`).
                            stand_in = neutral_for(&view, self.cpu(index), standin_why);
                            // (The stand-in line's kinds of address-0 views: no picture change.)
                            if BOUND_NO_MEMORY.with(|b| b.replace(false)) {
                                zero_standin(handle, &view);
                            }
                            self.null_kind[index as usize].store(wanted, std::sync::atomic::Ordering::Relaxed);
                        }
                    } else if kept.is_some() {
                        zero_shown(handle);
                        self.null_kind[index as usize].store(NULL_KIND_OTHER, std::sync::atomic::Ordering::Relaxed);
                    }
                    // A shader view the title placed at an object's memory, made
                    // at its write.
                    #[cfg(feature = "diagnostics")]
                    if by == By::Write && !event && matches!(&view, View::Placed(false, resource, _) if resource[0] != 1) {
                        use std::sync::atomic::Ordering::Relaxed;
                        super::MAKINGS[super::PLACED_AT_WRITE].fetch_add(1, Relaxed);
                        if kept.is_none() {
                            super::MAKINGS[super::PLACED_AT_WRITE_NULL].fetch_add(1, Relaxed);
                        }
                    }
                    self.set_shift(index, kept.as_ref().map_or(0, |k| k.1));
                    let kept = kept.map(|k| k.0);
                    // A title slot keeps why it reads nothing for the draws that
                    // read it later; a texture not copied yet is copied by then.
                    #[cfg(feature = "diagnostics")]
                    self.set_null_why(index, Some(crate::nullviews::last()).filter(|&w| w != crate::nullviews::NOT_FILLED).unwrap_or(0));
                    if !skip_keep_none {
                        match (kept.flatten(), stand_in) {
                            (Some(resource), _) => self.keep(index, Some(resource)),
                            (None, Stand::Neutral(texture)) => self.keep_shown(index, texture),
                            (None, Stand::Tiny(texture)) => self.keep(index, Some(texture)),
                            (None, Stand::Null) => self.keep(index, None),
                        }
                    }
                    self.made[index as usize].store(published_made, std::sync::atomic::Ordering::Release);
                    drop(_sampler_write);
                },
            );
        }
        Some(view)
    }

    #[cfg_attr(feature = "diagnostics", allow(dead_code))]
    #[inline]
    fn sampler_record_key(handle: u64) -> u64 {
        let [tag, i, generation] = super::read_record::<3>(handle);
        if tag == VIEW_TAG { u64::from(generation) << 32 | u64::from(i) } else { 0 }
    }

    /// Reader/writer synchronization primitive for a sampler heap (`None` on view heaps).
    #[cfg_attr(feature = "diagnostics", allow(dead_code))]
    pub(crate) fn sampler_sync(&self) -> Option<&std::sync::Arc<SamplerSync>> {
        self.sampler_sync.as_ref()
    }

    /// Fast check under an active [`SamplerReadGuard`] that sampler slot `index`
    /// already mirrors the current record at `handle`. While `guard` remains
    /// alive, a `true` return guarantees no writer mutates `self.cpu(index)`.
    #[cfg_attr(feature = "diagnostics", allow(dead_code))]
    pub(crate) fn check_sampler_fast(&self, guard: &SamplerReadGuard, index: u32, handle: u64) -> bool {
        debug_assert!(self.sampler && self.sampler_sync.as_ref().is_some_and(|s| guard.belongs_to(s)));
        if index >= self.count {
            return true;
        }
        let key = Self::sampler_record_key(handle);
        key != 0 && self.made[index as usize].load(std::sync::atomic::Ordering::Acquire) == key
    }

    /// Whether host slot `index` shows `buffer`; `None` if it shows no
    /// resource (diagnostics: a buffer view's slot must show the host copy
    /// that is brought up to date for it).
    #[cfg(feature = "diagnostics")]
    pub(crate) fn shows(&self, index: u32, buffer: &ID3D12Resource) -> Option<bool> {
        let kept = self.kept.get(index as usize)?.lock().unwrap_or_else(|e| e.into_inner());
        let shown = kept.as_ref()?;
        Some(windows::core::Interface::as_raw(shown) == windows::core::Interface::as_raw(buffer))
    }

    /// The view host slot `index` was made from, in a few words, with the
    /// title and host addresses of a buffer view (diagnostics). "null" for
    /// a slot never made or left null.
    #[cfg(feature = "diagnostics")]
    pub(crate) fn describe_slot(&self, index: u32) -> Option<String> {
        let _stripe = self.made_locks[self.stripes.at(index)]
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let key = self.made.get(index as usize)?.load(std::sync::atomic::Ordering::Relaxed);
        if key == 0 {
            return Some("null".into());
        }
        let view = view_at(key as u32, (key >> 32) as u32)?;
        let mut text: String = format!("{view:?}").chars().take(120).collect();
        if let Some((address, len)) = buffer_range(&view) {
            let host = crate::shadow::find(address, len.max(1)).map(|s| s.gpu(address));
            text.push_str(&format!(" title {address:#x}+{len:#x} host {host:#x?}"));
        }
        Some(text)
    }

    /// What a shader that picks title slot `index` of this view heap reads
    /// there, in a line (diagnostics, `LARP_DUMP_DRAW_BYTES` `slot@`):
    /// whether the host slot is null (it holds no resource: a null view,
    /// which reads zeros), else the resource it views (dimension, size,
    /// levels, format); the view it was made from, and whether that is the
    /// one the title's slot (`handle`) holds now; why a placed texture view
    /// reads nothing; and for a texture of `crate::texevents` whether its
    /// first copy has drained. As now, on the
    /// thread that records the draw; slots that wait for a texture's host
    /// copy are made at submission (`crate::descriptor::make_waiting`).
    /// What [`HostHeap::describe_pick`] says of title slot `index`, as
    /// numbers to tell a change by (`crate::pickwatch`): the view the host
    /// slot was made from (0 none), the resource it holds (0 none), the
    /// view the title's slot (`handle`) holds now (0 none of ours), and its
    /// texture's state if the registry's (1 its first copy drained, 2 not,
    /// 3 no entry; 0 not the registry's). All 0 with 4 for a slot past the
    /// title's or a sampler heap.
    #[cfg(feature = "diagnostics")]
    pub(crate) fn pick_key(&self, index: u32, handle: Option<u64>) -> (u64, usize, u64, u8) {
        let end = larp_shader::emit::view_title_limit();
        if self.sampler || index >= self.count || (end != 0 && index >= end) {
            return (0, 0, 0, 4);
        }
        let made = {
            let _stripe = self.made_locks[self.stripes.at(index)]
                .0
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            self.made
                .get(index as usize)
                .map_or(0, |a| a.load(std::sync::atomic::Ordering::Relaxed))
        };
        let kept = self
            .kept
            .get(index as usize)
            .and_then(|k| k.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|r| windows::core::Interface::as_raw(r) as usize))
            .unwrap_or(0);
        let title = handle.filter(|&h| h != 0).map_or(0, |h| {
            let [tag, i, generation] = super::read_record::<3>(h);
            if tag == VIEW_TAG { u64::from(generation) << 32 | u64::from(i) } else { 0 }
        });
        let ready = match view_at(title as u32, (title >> 32) as u32).filter(crate::texevents::takes) {
            Some(view) => match crate::texevents::peek_ready(&view) {
                Some(true) => 1,
                Some(false) => 2,
                None => 3,
            },
            None => 0,
        };
        (made, kept, title, ready)
    }

    #[cfg(feature = "diagnostics")]
    pub(crate) fn describe_pick(&self, index: u32, handle: Option<u64>) -> String {
        use std::fmt::Write as _;
        if self.sampler {
            return "a sampler heap".to_owned();
        }
        // A computed index is clamped to the end of the host's title slots
        // (`larp_shader::emit::view_title_limit`), a null slot.
        let end = larp_shader::emit::view_title_limit();
        if end != 0 && index >= end {
            return format!(
                "CLAMPED: past the host's title slots (they end at {end}; the title's heap has {}): the program reads \
                 the null slot, zeros",
                self.count
            );
        }
        if index >= self.count {
            return format!(
                "past the title's {} slots: one of the host's own (the null slot ends the title's)",
                self.count
            );
        }
        let made = {
            let _stripe = self.made_locks[self.stripes.at(index)]
                .0
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            self.made
                .get(index as usize)
                .map_or(0, |a| a.load(std::sync::atomic::Ordering::Relaxed))
        };
        let kept = self.kept.get(index as usize).and_then(|k| k.lock().unwrap_or_else(|e| e.into_inner()).clone());
        let mut text = String::new();
        match &kept {
            None => text.push_str("NULL (holds no resource: reads zeros)"),
            Some(resource) => {
                // SAFETY: a live resource the slot holds.
                let d = unsafe { resource.GetDesc() };
                let _ = write!(
                    text,
                    "holds {:?} {}x{}x{} levels {} format {}",
                    d.Dimension, d.Width, d.Height, d.DepthOrArraySize, d.MipLevels, d.Format.0
                );
            }
        }
        // The view in the title's slot now, and the one the host slot was
        // made from.
        let title = handle.filter(|&h| h != 0).map(|h| {
            let [tag, i, generation] = super::read_record::<3>(h);
            (tag == VIEW_TAG).then_some(u64::from(generation) << 32 | u64::from(i))
        });
        match made {
            0 => text.push_str("; made from nothing (never made, left null, or waiting)"),
            key => {
                let view = view_at(key as u32, (key >> 32) as u32);
                let words: String = view.map_or("a view gone since".to_owned(), |v| format!("{v:?}")).chars().take(200).collect();
                let _ = write!(text, "; made from {words}");
            }
        }
        match title {
            None => text.push_str("; no title slot"),
            Some(None) => text.push_str("; the title's slot holds no view of ours"),
            Some(Some(key)) if key == made => text.push_str("; the title's slot holds that view"),
            Some(Some(key)) => {
                let view = view_at(key as u32, (key >> 32) as u32);
                let words: String = view.map_or("a view gone since".to_owned(), |v| format!("{v:?}")).chars().take(200).collect();
                let _ = write!(text, "; the title's slot holds ANOTHER view: {words}");
            }
        }
        let why = self.null_why(index);
        if why == crate::nullviews::MISMATCH {
            let _ = write!(text, "; {}", crate::nullviews::name(why));
        } else if why != 0 {
            let _ = write!(text, "; reads nothing: {}", crate::nullviews::name(why));
        }
        // How far its texture is filled.
        let current = title.flatten().and_then(|key| view_at(key as u32, (key >> 32) as u32));
        if let Some(view) = current.as_ref().filter(|v| crate::texevents::takes(v)) {
            let _ = write!(
                text,
                "; registry texture: {}",
                match crate::texevents::peek_ready(view) {
                    Some(true) => "first copy drained",
                    Some(false) => "first copy NOT drained",
                    None => "NO entry of that description at its address",
                }
            );
        }
        text
    }
}

/// Logs `what` the first time it happens.
macro_rules! once {
    ($($arg:tt)*) => {{
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::warn!($($arg)*));
    }};
}

/// [`once!`] at debug level: what is expected and harmless.
macro_rules! once_debug {
    ($($arg:tt)*) => {{
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::debug!($($arg)*));
    }};
}

/// A view description from its words, with the format as the host has it.
fn srv_desc(words: &[u32; 10]) -> D3D12_SHADER_RESOURCE_VIEW_DESC {
    let mut words = *words;
    words[0] = crate::resource::pc_format(words[0]);
    // SAFETY: 40 bytes in the host's layout.
    unsafe {
        std::ptr::from_ref(&words)
            .cast::<D3D12_SHADER_RESOURCE_VIEW_DESC>()
            .read_unaligned()
    }
}

fn uav_desc(words: &[u32; 10]) -> D3D12_UNORDERED_ACCESS_VIEW_DESC {
    let mut words = *words;
    words[0] = crate::resource::pc_format(words[0]);
    // SAFETY: 40 bytes in the host's layout.
    unsafe {
        std::ptr::from_ref(&words)
            .cast::<D3D12_UNORDERED_ACCESS_VIEW_DESC>()
            .read_unaligned()
    }
}

/// A buffer view of title memory at `address` on its host copy: the first
/// element moves by the copy's offset.
/// Bytes per element of a buffer view.
fn element_size(desc: &D3D12_SHADER_RESOURCE_VIEW_DESC) -> u64 {
    // SAFETY: a buffer view's union member.
    let buffer = unsafe { desc.Anonymous.Buffer };
    if buffer.StructureByteStride > 0 {
        u64::from(buffer.StructureByteStride)
    } else if buffer.Flags.0 & D3D12_BUFFER_SRV_FLAG_RAW.0 != 0 {
        4
    } else {
        crate::resource::element(desc.Format.0 as u32).map_or(0, |(bytes, _)| bytes)
    }
}

/// The title memory a buffer shader or unordered access view reads: its
/// address and length.
pub(crate) fn buffer_range(view: &View) -> Option<(u64, u64)> {
    let (base, words): (u64, &[u32; 10]) = match view {
        View::Shader(r, Some(desc)) => (
            crate::resource::buffer_bytes(*r as crate::object::This)?.0 as u64,
            desc,
        ),
        View::Placed(false, resource, desc) if resource[0] == 1 => (
            u64::from(desc[10]) | u64::from(desc[11]) << 32,
            desc[..10].try_into().ok()?,
        ),
        View::Unordered(r, _, Some(desc)) => {
            let base = crate::resource::buffer_bytes(*r as crate::object::This)?.0 as u64;
            return unordered_range(base, desc);
        }
        View::Placed(true, resource, desc) if resource[0] == 1 => {
            let base = u64::from(desc[10]) | u64::from(desc[11]) << 32;
            return unordered_range(base, desc[..10].try_into().ok()?);
        }
        _ => return None,
    };
    let desc = srv_desc(words);
    let element = element_size(&desc);
    // SAFETY: a buffer view's union member.
    let buffer = unsafe { desc.Anonymous.Buffer };
    let start = u64::from(buffer.FirstElement)
        .checked_mul(element)
        .and_then(|offset| base.checked_add(offset))?;
    let size = u64::from(buffer.NumElements).checked_mul(element)?;
    Some((start, size))
}

/// The title memory the host slot of buffer view `view` is made on
/// (address, bytes): the whole buffer the view is of, which is what
/// [`make`] finds the host copy by. [`buffer_range`] is the part of it the
/// view reads.
pub(crate) fn buffer_extent(view: &View) -> Option<(u64, u64)> {
    match view {
        View::Shader(r, Some(_)) | View::Unordered(r, _, Some(_)) => {
            let (data, len) = crate::resource::buffer_bytes(*r as crate::object::This)?;
            Some((data as u64, len))
        }
        // The resource description's width, cut to the buffer it pads
        // (`crate::shadow::view_extent`).
        View::Placed(_, resource, desc) if resource[0] == 1 => {
            let base = u64::from(desc[10]) | u64::from(desc[11]) << 32;
            let width = u64::from(resource[4]) | u64::from(resource[5]) << 32;
            let read_end = buffer_range(view).map_or(base.saturating_add(width), |(at, len)| at.saturating_add(len));
            Some((base, crate::shadow::view_extent(base, width, read_end)))
        }
        _ => None,
    }
}

/// The host copy buffer view `view` reads, and the title range (address,
/// bytes) it reads there; `None` for other views and empty ranges.
///
/// The copy is the one the view's slot shows: [`make`] finds it by the
/// whole buffer the view is of ([`buffer_extent`]). Looked up by the range
/// the view reads, as it was, the copy is another one wherever the two
/// lookups differ: for memory outside buffer objects, a view of a part of a
/// buffer that crosses a window line (the buffer's window is two cells, the
/// part's one), and for buffer objects, a part that also lies in a smaller
/// buffer object. The slot then showed a copy nothing brought up to date,
/// and what shaders wrote through it was looked for in the other copy.
pub(crate) fn buffer_copy(view: &View) -> Option<(crate::shadow::Found, u64, u64)> {
    buffer_copy_by(view).map(|(copy, _)| copy)
}

/// [`buffer_copy`], with the title range (address, bytes) the copy was
/// found by: the whole buffer, or the range the view reads.
pub(crate) fn buffer_copy_by(view: &View) -> Option<((crate::shadow::Found, u64, u64), (u64, u64))> {
    buffer_copy_watched(view)?.0
}

/// The host copy as [`buffer_copy_by`] gives it, if the view's memory has
/// one, with the title memory `[start, end)` whose host copies decide the
/// answer: the range the view reads together with the whole buffer it is
/// of. While no change of the copies there is told
/// (`super::stage::changed`), the answer stands. `None` for other views and
/// empty ranges.
#[allow(clippy::type_complexity)]
pub(crate) fn buffer_copy_watched(
    view: &View,
) -> Option<(Option<((crate::shadow::Found, u64, u64), (u64, u64))>, (u64, u64))> {
    let (address, len) = buffer_range(view)?;
    if len == 0 {
        return None;
    }
    let extent = buffer_extent(view);
    let end = address.saturating_add(len);
    let watch = extent.map_or((address, end), |(base, width)| {
        (base.min(address), base.saturating_add(width.max(1)).max(end))
    });
    if let Some((base, width)) = extent
        // (The console is lax: a view may begin past its buffer's end.)
        && address >= base
        && address - base < width.max(1)
        && let Some(shadow) = crate::shadow::found(base, width)
    {
        return Some((Some(((shadow, address, len), (base, width))), watch));
    }
    let found = crate::shadow::found(address, len).map(|shadow| ((shadow, address, len), (address, len)));
    Some((found, watch))
}

/// [`buffer_range`] of an unordered access view of memory at `base`.
fn unordered_range(base: u64, words: &[u32; 10]) -> Option<(u64, u64)> {
    let desc = uav_desc(words);
    // SAFETY: a buffer view's union member.
    let buffer = unsafe { desc.Anonymous.Buffer };
    let element = if buffer.StructureByteStride > 0 {
        u64::from(buffer.StructureByteStride)
    } else if buffer.Flags.0 & D3D12_BUFFER_UAV_FLAG_RAW.0 != 0 {
        4
    } else {
        crate::resource::element(desc.Format.0 as u32)?.0
    };
    Some((
        base + buffer.FirstElement * element,
        u64::from(buffer.NumElements) * element,
    ))
}

/// The host resource a slot made by [`make`] views, if any.
pub(crate) type Kept = Option<ID3D12Resource>;

/// An untyped buffer view (`first`, `count` elements of `element` bytes,
/// `offset` bytes into its host copy: a structured view and its stride, or
/// the title's raw view and 4) as a raw view: its first dword, its dwords,
/// and the bytes (0, 4, 8 or 12) by which it begins before the view's own.
/// Translated shaders read every untyped buffer through raw handles, at
/// `element * stride + offset` for a structured access (the stride from
/// the used-resource entry, or from the table by heap slot for a buffer
/// picked by index), and D3D12 leaves a raw read through a structured view
/// undefined. A raw view must begin on 16 bytes of its buffer
/// (`D3D12_RAW_UAV_SRV_BYTE_ALIGNMENT`); the console's untyped views begin
/// on any dword (the instance culling's index lists begin on 4). So the raw
/// view begins
/// on the 16 bytes at or below the view's start, with as many more dwords,
/// and the shader adds that shift to every byte offset through the slot and
/// takes it from the sizes it reports (`larp_shader::emit::SLOT_SHIFTS`,
/// [`HostHeap::set_shift`]): it reads the view's own bytes, and the ones
/// before them are outside it. `None` where the bytes do not start on 4 or
/// are not whole dwords. A view of no elements has no dwords (and is
/// refused: left null, as the console's descriptor of no records reads
/// nothing).
fn raw_window(offset: u64, first: u64, count: u32, element: u32) -> Option<(u64, u32, u32)> {
    if element == 0 {
        return None;
    }
    let start = first.checked_mul(u64::from(element))?.checked_add(offset)?;
    let bytes = u64::from(count) * u64::from(element);
    if !start.is_multiple_of(4) || !bytes.is_multiple_of(4) {
        return None;
    }
    let shift = start % 16;
    let dwords = if bytes == 0 { 0 } else { u32::try_from((shift + bytes) / 4).ok()? };
    Some(((start - shift) / 4, dwords, shift as u32))
}

/// A view heap's table of raw view shifts ([`HostHeap::set_shift`]): the
/// dwords shaders read, mapped, and what each of them holds, in memory of
/// ours.
///
/// The mapping is write-combined (the card's memory over the bus, or an
/// upload buffer). A store to it stays in the processor's write-combining
/// buffer, and the next locked instruction waits until that buffer has gone
/// out: the unlock of the lock its maker holds, at every view made. So a
/// dword is stored only when its slot's shift changes, and the table is
/// never read back.
pub(crate) struct Shifts<B = ID3D12Resource> {
    /// Backing resource owning the mapped memory at `card`, kept alive for as
    /// long as any `Arc<Shifts>` (including `stage::REGION`) exists.
    buffer: B,
    card: *mut u32,
    /// The shift each dword holds (0, 4, 8 or 12: `raw_window`).
    held: Box<[std::sync::atomic::AtomicU8]>,
}
// SAFETY: `buffer` owns the mapping for as long as `Shifts` lives; a slot's
// dword has one writer at a time ([`write_shift`]).
unsafe impl Send for Shifts<ID3D12Resource> {}
// SAFETY: as above.
unsafe impl Sync for Shifts<ID3D12Resource> {}

/// Shifts stored to a table, and those its slot held already (diagnostics
/// builds).
#[cfg(feature = "diagnostics")]
static SHIFTS_SET: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

impl<B> Shifts<B> {
    /// Over the table mapped at `card`, kept alive by `buffer`:
    /// `SLOT_STRIDES_COUNT` dwords of zero.
    fn new(buffer: B, card: *mut u32) -> Self {
        let held = (0..larp_shader::emit::SLOT_STRIDES_COUNT).map(|_| std::sync::atomic::AtomicU8::new(0)).collect();
        Self { buffer, card, held }
    }
}

/// Host slot `index` of the heap whose table is `shifts` (none: no table)
/// holds a view that begins `shift` bytes early ([`HostHeap::set_shift`]).
/// By the slot's one maker at a time: the thread a staging slot is with, a
/// list's own slot, the title's writer of a slot of its heap.
pub(super) fn write_shift<B>(shifts: Option<&Shifts<B>>, index: u32, shift: u32) {
    use std::sync::atomic::Ordering::{Relaxed, Release};
    let Some((shifts, held)) = shifts.and_then(|s| Some((s, s.held.get(index as usize)?))) else {
        return;
    };
    // (A shift past a byte never equals what is held, and is stored.)
    let same = u32::from(held.load(Relaxed)) == shift;
    #[cfg(feature = "diagnostics")]
    SHIFTS_SET[usize::from(same)].fetch_add(1, Relaxed);
    if same {
        return;
    }
    held.store(u8::try_from(shift).unwrap_or(u8::MAX), Release);
    // SAFETY: inside the mapping; shaders read it while we write (a
    // dword, written with the slot's descriptor, which they read at the
    // same time likewise).
    unsafe { shifts.card.add(index as usize).write_volatile(shift) };
}

/// The report's line (diagnostics builds).
#[cfg(feature = "diagnostics")]
pub(super) fn shifts_line(frames: f64) {
    use std::sync::atomic::Ordering::Relaxed;
    let [stored, same] = [0, 1].map(|i| SHIFTS_SET[i].swap(0, Relaxed) as f64 / frames);
    tracing::debug!(
        "  raw view shifts per frame: {stored:.0} stored to the heap's table, {same:.0} left as the slot's shift was already"
    );
}

/// Whether the host accepts a buffer view with these fields of a buffer of
/// `width` bytes. It removes the device for one it does not (view creation
/// returns nothing), and the console is laxer: the title's heap holds
/// views past their memory's end, of no elements, of typeless formats
/// without the raw flag, with strides the host has no structured buffers
/// for. Since every buffer view of the heap is made for shaders that pick
/// them by index, one such view ended the run.
fn buffer_view_ok(format: DXGI_FORMAT, first: u64, count: u32, stride: u32, raw: bool, width: u64) -> bool {
    use crate::resource::family;
    let f = format.0 as u32;
    let element = if raw {
        // raw: R32 typeless, counted in dwords, starting on 16 bytes
        if format != DXGI_FORMAT_R32_TYPELESS || stride != 0 || !first.is_multiple_of(4) {
            return false;
        }
        4
    } else if stride > 0 {
        // structured: no format, a stride the host takes
        if format != DXGI_FORMAT_UNKNOWN || stride > 2048 || !stride.is_multiple_of(4) {
            return false;
        }
        u64::from(stride)
    } else {
        // typed: a format with a size that is not typeless
        let typeless = family(f) == f && family(f + 1) == f;
        match crate::resource::element(f) {
            Some((bytes, 1)) if f != 0 && !typeless && bytes > 0 => bytes,
            _ => return false,
        }
    };
    count > 0
        && first
            .checked_add(u64::from(count))
            .and_then(|end| end.checked_mul(element))
            .is_some_and(|end| end <= width)
}

/// How many of `count` elements of `element` bytes from `first` on lie in
/// `width` bytes: the console lets a view reach past its buffer's end, the
/// host refuses one (and the slot was left null: every read of it zero). A
/// view with no element inside keeps its count (and is refused).
/// Bytes a typed buffer view reaches past the last element the title gave
/// it, within its host copy ([`elements_inside`] still bounds it there; owned
/// copies are whole 64 KiB). The console does not stop a typed access at the
/// view's last element: `CS_GenerateRayCoords` (022eb4531da1421b) appends
/// 80 x 46 ray-tile blocks to a two-class list of 80 x 45 entries a class, and
/// the classified reconstructions (d9978c76c746d809, 982f3cccd5c04294) read
/// them back by group. When every block is one class (open sky), 80 entries
/// land past the view. Dropped on the host (and read back as zeros), their
/// blocks were never rebuilt and kept the fog and clouds of two frames before:
/// squares in the sky while the camera turns.
const VIEW_SLACK: u64 = 4096;

/// `count` elements of `element` bytes, and [`VIEW_SLACK`] bytes more.
fn with_slack(count: u32, element: u64) -> u32 {
    if element == 0 || count == 0 {
        return count;
    }
    count.saturating_add(u32::try_from(VIEW_SLACK / element).unwrap_or(0))
}

fn elements_inside(first: u64, count: u32, element: u64, width: u64) -> u32 {
    let room = (width / element.max(1)).saturating_sub(first);
    match u32::try_from(room) {
        Ok(0) | Err(_) => count,
        Ok(room) => count.min(room),
    }
}

/// Diagnostics: a buffer view left null, and why (one of [`buffer_null`],
/// named as `crate::nullviews` names it). Told at each doubling of the
/// distinct views of a kind.
fn left_null(_why: u8, _unordered: bool, _address: u64, _len: u64, _element: u64, _first: u64) {
    #[cfg(feature = "diagnostics")]
    {
        type Seen = std::collections::BTreeMap<(u8, bool, u64), std::collections::HashSet<(u64, u64)>>;
        static SEEN: Mutex<Seen> = Mutex::new(Seen::new());
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        let views = seen.entry((_why, _unordered, _element)).or_default();
        if views.insert((_address, _len)) && views.len().is_power_of_two() {
            tracing::warn!(
                views = views.len(),
                unordered = _unordered,
                element = _element,
                first = _first,
                len = _len,
                address = format_args!("{_address:#x}"),
                "buffer views left null: {}",
                crate::nullviews::name(_why)
            );
        }
    }
}

/// Why a buffer view's host slot reads nothing, as `crate::nullviews`
/// counts it (its names there): no host copy of its memory; a typed view
/// not on an element of its copy, the copy a buffer of its own; the same
/// in the fed heap, with no buffer of those bytes on the
/// element's grid (`crate::shadow::Shadow::on_element`); a typeless typed view of channels under
/// 32 bits; no element; no element inside the copy; a raw view the host
/// refuses; another view the host refuses (format, stride); unordered
/// access to a copy shaders cannot write. Then two that are not made by
/// [`make`]: a structured view made structured as its bytes do not start
/// on 16 of its copy, which is not null but read through raw handles
/// (`crate::nullviews::MISMATCH`); a root view not on 16 bytes whose
/// program adds no bias to its offsets (`crate::draw`, root SRVs).
pub(crate) mod buffer_null {
    pub(crate) const NO_COPY: u8 = 10;
    pub(crate) const OFF_ELEMENT: u8 = 11;
    pub(crate) const OFF_ELEMENT_NO_ALIAS: u8 = 12;
    pub(crate) const TYPELESS: u8 = 13;
    pub(crate) const NO_ELEMENTS: u8 = 14;
    pub(crate) const PAST_END: u8 = 15;
    pub(crate) const RAW_REFUSED: u8 = 16;
    pub(crate) const REFUSED: u8 = 17;
    pub(crate) const NOT_WRITABLE: u8 = 18;
    #[cfg(feature = "diagnostics")]
    pub(crate) const STRUCTURED_OFF_16: u8 = 19;
    #[cfg(feature = "diagnostics")]
    pub(crate) const ROOT_OFF_16: u8 = 20;
}

/// Diagnostics: why the buffer view being made reads nothing
/// (`crate::nullviews`, one of [`buffer_null`]), counted for the path
/// making it.
fn null_buffer(_why: u8) {
    #[cfg(feature = "diagnostics")]
    crate::nullviews::made_null(_why);
}

/// Whether a structured view (`first`, `count` elements of `stride` bytes,
/// `offset` bytes into its host copy) is left structured by
/// [`raw_window`] for its start alone: whole dwords, but not starting on
/// 16 bytes.
#[cfg(feature = "diagnostics")]
fn structured_off_16(offset: u64, first: u64, count: u32, stride: u32) -> bool {
    let bytes = u64::from(count) * u64::from(stride);
    stride != 0
        && bytes.is_multiple_of(4)
        && u32::try_from(bytes / 4).is_ok()
        && first
            .checked_mul(u64::from(stride))
            .and_then(|b| b.checked_add(offset))
            .is_some_and(|start| !start.is_multiple_of(16))
}

/// Diagnostics: a buffer view made (`crate::nullviews::BUFFER_HOW`), from
/// the title's description `title` with `format`: as a raw view from the
/// 16 bytes at or below an untyped view's bytes, by the bytes it begins
/// early (`shift`, see `raw_window`), a structured view's and the title's
/// raw view's apart; else by the description. A structured view left
/// structured for its start alone (none is: `raw_window` takes any start on
/// 4) is noted as read through raw handles (`crate::nullviews::MISMATCH`)
/// for the stage that reads it.
#[cfg(feature = "diagnostics")]
fn made_how(unordered: bool, format: DXGI_FORMAT, title: (u64, u32, u32, bool), shift: Option<u32>, offset: u64) {
    use crate::nullviews as n;
    let (first, count, stride, title_raw) = title;
    let how = if let Some(shift) = shift {
        let by = (shift / 4) as usize;
        if title_raw { n::HOW_RAW + by } else { n::HOW_STRUCTURED_RAW + by }
    } else if format == DXGI_FORMAT_UNKNOWN && stride > 0 {
        if structured_off_16(offset, first, count, stride) {
            n::made(n::MISMATCH);
            n::HOW_STRUCTURED_OFF_16
        } else {
            n::HOW_STRUCTURED_OTHER
        }
    } else {
        n::HOW_TYPED
    };
    n::BUFFER_HOW[usize::from(unordered)][how].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// Diagnostics: which refusal of [`buffer_view_ok`] a view met.
fn refusal(format: DXGI_FORMAT, first: u64, count: u32, raw: bool, unit: u64, width: u64) -> u8 {
    use buffer_null as w;
    let f = format.0 as u32;
    if count == 0 {
        w::NO_ELEMENTS
    } else if first.saturating_mul(unit.max(1)) >= width {
        w::PAST_END
    } else if raw {
        w::RAW_REFUSED
    } else if f != 0 && crate::resource::family(f) == f && crate::resource::family(f + 1) == f {
        w::TYPELESS
    } else {
        w::REFUSED
    }
}

/// The typed format a typed shader view of a typeless format is made in,
/// for the typeless formats of 32-bit channels (R32G32B32A32, R32G32B32,
/// R32G32, R32): its float one. The host takes no typeless typed view;
/// translated shaders declare every typed buffer they read with float
/// channels (`larp-shader` `emit/lower.rs`, `buffer_load_format_*`),
/// and a load of 32-bit channels converts nothing whatever the number
/// format, so the float format gives the shader the title's bits as any
/// of the family would. Narrower typeless formats (whose number format
/// changes the values) are left refused.
fn typeless_as_float(format: DXGI_FORMAT) -> Option<DXGI_FORMAT> {
    Some(match format {
        DXGI_FORMAT_R32G32B32A32_TYPELESS => DXGI_FORMAT_R32G32B32A32_FLOAT,
        DXGI_FORMAT_R32G32B32_TYPELESS => DXGI_FORMAT_R32G32B32_FLOAT,
        DXGI_FORMAT_R32G32_TYPELESS => DXGI_FORMAT_R32G32_FLOAT,
        DXGI_FORMAT_R32_TYPELESS => DXGI_FORMAT_R32_FLOAT,
        _ => return None,
    })
}

fn parse_copy_memo(raw: Option<&str>) -> bool {
    raw.map(str::trim).is_some_and(|v| {
        v.eq_ignore_ascii_case("1")
            || v.eq_ignore_ascii_case("on")
            || v.eq_ignore_ascii_case("true")
            || v.eq_ignore_ascii_case("yes")
    })
}

/// Whether opt-in per-list thread-local buffer copy memoization (`find_in_list`)
/// is enabled (`LARP_COPY_MEMO`, default off / `0`; `1`/`on`/`true`/`yes` enables).
pub(crate) fn copy_memo() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = parse_copy_memo(std::env::var("LARP_COPY_MEMO").ok().as_deref());
        if on {
            tracing::info!("descriptor: LARP_COPY_MEMO=1, per-list weak shadow copy memo enabled");
        }
        on
    })
}

/// Slots in a thread's per-list shadow lookup memo ([`CopyMemo`]).
const LIST_MEMO_SLOTS: usize = 64;

/// Direct-mapped per-list shadow lookup cache invalidated whenever the active
/// list, shadow stage sequence (`crate::descriptor::stage::seq`), or frame
/// counter (`crate::frame::current`) advances.
///
/// Stores `Weak<T>` rather than `Arc<T>` so thread-local slots never elevate
/// `Arc::strong_count` above 1 or pin idle streaming windows across threads
/// when a command list is closed or reset on another thread.
struct CopyMemo<T> {
    list: usize,
    seq: u64,
    frame: u64,
    slots: Vec<Option<(u64, u64, std::sync::Weak<T>)>>,
    filled: usize,
}

impl<T> Default for CopyMemo<T> {
    fn default() -> Self {
        Self { list: 0, seq: 0, frame: 0, slots: Vec::new(), filled: 0 }
    }
}

impl<T> CopyMemo<T> {
    fn clear(&mut self) {
        if self.filled > 0 {
            self.slots.iter_mut().for_each(|s| *s = None);
            self.filled = 0;
        }
        self.list = 0;
    }

    fn clear_for(&mut self, list: usize) {
        if list == 0 || self.list == list {
            self.clear();
        }
    }

    fn slot_index(address: u64, len: u64) -> usize {
        let h = (address ^ (address >> 17) ^ len.rotate_left(29)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        ((h >> 58) as usize) % LIST_MEMO_SLOTS
    }

    fn get_or_insert_with(
        &mut self,
        list: usize,
        seq_before: u64,
        frame_before: u64,
        address: u64,
        len: u64,
        mut read_seq: impl FnMut() -> u64,
        mut read_frame: impl FnMut() -> u64,
        on_hit: impl FnOnce(&T),
        lookup: impl FnOnce(u64, u64) -> Option<std::sync::Arc<T>>,
    ) -> Option<std::sync::Arc<T>> {
        if self.list != list || self.seq != seq_before || self.frame != frame_before {
            self.clear();
            self.list = list;
            self.seq = seq_before;
            self.frame = frame_before;
        }
        if self.slots.is_empty() {
            self.slots.resize_with(LIST_MEMO_SLOTS, || None);
        }
        let i = Self::slot_index(address, len);
        if let Some((a, l, weak)) = &self.slots[i]
            && *a == address
            && *l == len
        {
            if let Some(arc) = weak.upgrade() {
                // Re-validate stage sequence and frame after upgrading the weak
                // handle: a concurrent stage::changed() between the initial
                // sequence read and the hit can leave the old Arc alive via
                // another list, so Weak::upgrade() alone cannot prove freshness.
                if read_seq() == seq_before && read_frame() == frame_before {
                    on_hit(&arc);
                    return Some(arc);
                }
                self.clear_for(list);
                drop(arc);
                return lookup(address, len);
            }
            // The cached target was evicted: clear the dead weak entry and fall
            // through to a fresh lookup.
            self.slots[i] = None;
            self.filled -= 1;
        }
        let found = lookup(address, len)?;
        // Only populate the cache if neither the stage sequence nor the frame
        // advanced while `lookup` ran; otherwise discard stale entries for this
        // list without caching a potentially superseded mapping.
        if read_seq() == seq_before && read_frame() == frame_before {
            if self.slots[i].is_none() {
                self.filled += 1;
            }
            self.slots[i] = Some((address, len, std::sync::Arc::downgrade(&found)));
        } else {
            self.clear_for(list);
        }
        Some(found)
    }
}

thread_local! {
    /// Address of the `HostList` whose draw/dispatch this thread is binding
    /// (`draw::State::bind`), or 0 outside a bind scope.
    static MEMO_LIST: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Per-thread weak memo of `crate::shadow::find` lookups scoped to a single
    /// list, stage sequence, and frame.
    static COPY_MEMO: std::cell::RefCell<CopyMemo<crate::shadow::Shadow>> =
        std::cell::RefCell::new(CopyMemo::default());
}

/// RAII guard restoring [`MEMO_LIST`] when a bind scope exits.
/// Holds `None` when `LARP_COPY_MEMO` is disabled so neither entry nor drop
/// touches `MEMO_LIST` TLS.
pub(crate) struct MemoScope(Option<usize>);

impl Drop for MemoScope {
    fn drop(&mut self) {
        if let Some(prev) = self.0 {
            MEMO_LIST.set(prev);
        }
    }
}

#[inline]
fn memo_scope_with(list: usize, enabled: bool) -> MemoScope {
    if !enabled {
        return MemoScope(None);
    }
    let prev = MEMO_LIST.get();
    MEMO_LIST.set(list);
    MemoScope(Some(prev))
}

/// Scopes [`find_in_list`] lookups on this thread to `list` until dropped.
/// Returns a no-op guard without touching TLS when `LARP_COPY_MEMO` is off.
#[inline]
pub(crate) fn memo_scope(list: usize) -> MemoScope {
    memo_scope_with(list, copy_memo())
}

/// Clears this thread's [`CopyMemo`] if it currently holds entries for `list`
/// (or unconditionally when `list == 0`).
#[inline]
pub(crate) fn clear_list_memo(list: usize) {
    if !copy_memo() {
        return;
    }
    COPY_MEMO.with(|m| m.borrow_mut().clear_for(list));
}

/// Looks up a title-memory shadow copy via the fed-heap fast path and this
/// thread's per-list weak [`CopyMemo`] while inside [`memo_scope`] and
/// `LARP_COPY_MEMO=1`; falls back directly to [`crate::shadow::find`] without
/// touching TLS when `LARP_COPY_MEMO` is off (default) or outside a bind scope.
#[track_caller]
pub(crate) fn find_in_list(address: u64, len: u64) -> Option<std::sync::Arc<crate::shadow::Shadow>> {
    if !copy_memo() {
        return crate::shadow::find(address, len);
    }
    let list = MEMO_LIST.get();
    if list == 0 {
        return crate::shadow::find(address, len);
    }
    if let Some(fed) = crate::heapfeed::copy_holding(address, len) {
        return Some(fed.clone());
    }
    let seq_before = crate::descriptor::stage::seq();
    let frame_before = crate::frame::current();
    COPY_MEMO.with(|m| {
        m.borrow_mut().get_or_insert_with(
            list,
            seq_before,
            frame_before,
            address,
            len,
            crate::descriptor::stage::seq,
            crate::frame::current,
            |shadow| shadow.used_again(),
            crate::shadow::find,
        )
    })
}

fn buffer_srv(
    address: u64,
    len: u64,
    desc: D3D12_SHADER_RESOURCE_VIEW_DESC,
    at: D3D12_CPU_DESCRIPTOR_HANDLE,
) -> Option<(Kept, u32)> {
    let Some(shadow) = (if copy_memo() {
        find_in_list(address, len).map(crate::shadow::Found::Shared)
    } else {
        crate::shadow::found(address, len)
    }) else {
        null_buffer(buffer_null::NO_COPY);
        return None;
    };
    let (on_grid, shift) = buffer_srv_on(&shadow, address, len, desc, at)?;
    Some((Some(on_grid.unwrap_or_else(|| shadow.buffer.clone())), shift))
}

/// Why a placed shader view of a buffer has no [`fed_bytes`].
pub(super) enum NotFed {
    /// Typed: the title gave it a format.
    Typed,
    /// The buffer it is of, or the bytes it reads, not wholly in the fed
    /// heap (or no heap fed, or before its card buffer is made);
    /// or it reads no bytes.
    Outside,
}

/// The bytes the view `resource`, `desc` reads (a placed shader view of a
/// buffer), their address and length, if the title describes it as raw or
/// structured and its buffer and they lie in the graphics heap fed in the
/// card's memory (`crate::heapfeed`).
///
/// Every title buffer that lies in the fed heap answers with the fed heap's
/// one copy (`crate::shadow`'s lookup: a buffer of the heap shares it,
/// `crate::heapfeed::holding`), made once and kept for the run. The other
/// classes a lookup answers first lie in other reservations of the title's
/// (buffer objects and taken buffers in the write-combined and coherent
/// heaps, the alias pool, the pager's window), and the heap's own title
/// buffer, registered over all of it, holds the view's buffer. So the bytes
/// such a view reads are that copy's, at their place in it, whatever the
/// title registers or releases meanwhile: a list names them by their place
/// in the heap view (`larp_shader::emit::BYTES_IN_HEAP`, `crate::draw`)
/// with no view made and no lookup, and no change can meet them.
///
/// Typed views are left to [`make`]: a shader reads them through a typed
/// handle. The views the title makes at every draw are the raw ones of a
/// table's fill; its
/// address binders' are raw, structured or typed as their caller says.
pub(super) fn fed_bytes(resource: &[u32; 14], desc: &[u32; 16]) -> Result<(u64, u32), NotFed> {
    let words: &[u32; 10] = desc[..10].try_into().unwrap_or(&[0; 10]);
    let desc_host = srv_desc(words);
    // SAFETY: a buffer view's union member.
    let b = unsafe { desc_host.Anonymous.Buffer };
    // As `buffer_srv_on` tells the untyped views it makes raw (`raw_window`).
    let raw = desc_host.Format == DXGI_FORMAT_R32_TYPELESS && b.Flags.0 & D3D12_BUFFER_SRV_FLAG_RAW.0 != 0;
    let structured = desc_host.Format == DXGI_FORMAT_UNKNOWN && b.StructureByteStride > 0;
    if !raw && !structured {
        return Err(NotFed::Typed);
    }
    let base = u64::from(desc[10]) | u64::from(desc[11]) << 32;
    let width = u64::from(resource[4]) | u64::from(resource[5]) << 32;
    let element = element_size(&desc_host);
    let read = base.checked_add(b.FirstElement.saturating_mul(element)).unwrap_or(u64::MAX);
    let bytes = u64::from(b.NumElements) * element;
    match u32::try_from(bytes) {
        Ok(len)
            if len > 0
                && crate::heapfeed::copy_holding(base, width.max(1)).is_some()
                && crate::heapfeed::holds(read, bytes) =>
        {
            Ok((read, len))
        }
        _ => Err(NotFed::Outside),
    }
}

/// [`buffer_srv`] on `shadow`, the copy of the title buffer `[address,
/// address + len)`: the buffer of the host's on the element grid it was
/// made on instead of the copy's own (a typed view off the copy's elements,
/// `crate::shadow::Shadow::on_element`), and the bytes its raw view begins
/// early by.
fn buffer_srv_on(
    shadow: &crate::shadow::Shadow,
    address: u64,
    len: u64,
    mut desc: D3D12_SHADER_RESOURCE_VIEW_DESC,
    at: D3D12_CPU_DESCRIPTOR_HANDLE,
) -> Option<(Option<ID3D12Resource>, u32)> {
    use buffer_null as w;
    let offset = shadow.offset(address);
    #[cfg(feature = "diagnostics")]
    let title_format = desc.Format;
    // A structured view, or the title's raw view, as a raw view from the
    // 16 bytes at or below its bytes (see `raw_window`).
    // SAFETY: a buffer view's union member.
    let structured = unsafe { desc.Anonymous.Buffer };
    let title_raw = desc.Format == DXGI_FORMAT_R32_TYPELESS && structured.Flags.0 & D3D12_BUFFER_SRV_FLAG_RAW.0 != 0;
    let element = match () {
        () if title_raw => 4,
        () if desc.Format == DXGI_FORMAT_UNKNOWN => structured.StructureByteStride,
        () => 0,
    };
    let window = raw_window(offset, structured.FirstElement, structured.NumElements, element);
    if let Some((first, count, _)) = window {
        desc.Format = DXGI_FORMAT_R32_TYPELESS;
        desc.Anonymous.Buffer = D3D12_BUFFER_SRV {
            FirstElement: first,
            NumElements: count,
            StructureByteStride: 0,
            Flags: D3D12_BUFFER_SRV_FLAG_RAW,
        };
    }
    let shift = window.map_or(0, |w| w.2);
    // A typed view of a typeless format: in its float format, if it has one
    // for shaders (`typeless_as_float`).
    // SAFETY: a buffer view's union member.
    let typed = window.is_none() && {
        let b = unsafe { desc.Anonymous.Buffer };
        b.StructureByteStride == 0 && b.Flags.0 & D3D12_BUFFER_SRV_FLAG_RAW.0 == 0
    };
    if typed && let Some(float) = typeless_as_float(desc.Format) {
        desc.Format = float;
        #[cfg(feature = "diagnostics")]
        crate::nullviews::BUFFER_MADE[crate::nullviews::MADE_AS_FLOAT].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    let element = element_size(&desc);
    // SAFETY: a buffer view's union member.
    let buffer = unsafe { &mut desc.Anonymous.Buffer };
    // The host buffer the view is made on: the copy, or for a typed view
    // not on an element of it, a buffer of the same bytes on the element's
    // grid where the copy has one (`Shadow::on_element`: title memory in
    // place, the fed heap), with its bytes.
    let mut on_grid: Option<(ID3D12Resource, u64)> = None;
    if window.is_none() {
        let mut start = offset;
        if element == 0 || offset % element != 0 {
            let grid = (element > 0).then(|| shadow.on_element(address, element)).flatten();
            let Some((grid, at, bytes)) = grid else {
                once!(
                    offset,
                    element,
                    "buffer view: not on an element of its host copy, left null"
                );
                let why = match () {
                    () if element == 0 => w::REFUSED,
                    () if shadow.has_grids() => w::OFF_ELEMENT_NO_ALIAS,
                    () => w::OFF_ELEMENT,
                };
                left_null(why, false, address, len, element, buffer.FirstElement);
                null_buffer(why);
                return None;
            };
            #[cfg(feature = "diagnostics")]
            {
                use crate::nullviews::{BUFFER_MADE, MADE_ON_GRID, MADE_ON_GRID_12};
                BUFFER_MADE[MADE_ON_GRID].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                BUFFER_MADE[MADE_ON_GRID_12].fetch_add(u64::from(element == 12), std::sync::atomic::Ordering::Relaxed);
            }
            start = at;
            on_grid = Some((grid, bytes));
        }
        buffer.FirstElement += start / element;
    }
    let width = on_grid.as_ref().map_or_else(|| shadow.host_shape().0, |g| g.1);
    let unit = if window.is_some() { 4 } else { element };
    if window.is_none() {
        buffer.NumElements = with_slack(buffer.NumElements, unit);
    }
    buffer.NumElements = elements_inside(buffer.FirstElement, buffer.NumElements, unit, width);
    let (first, count, stride) = (buffer.FirstElement, buffer.NumElements, buffer.StructureByteStride);
    let raw = buffer.Flags.0 & D3D12_BUFFER_SRV_FLAG_RAW.0 != 0;
    if count == 0 {
        // The title's view has no elements: it reads zeros and drops writes,
        // as the host's null view does. Not a refusal (#2297 read the
        // warning as a cause).
        left_null(w::NO_ELEMENTS, false, address, len, element, first);
        null_buffer(w::NO_ELEMENTS);
        once_debug!(
            format = desc.Format.0,
            first,
            raw,
            width,
            "buffer view: the title's view has no elements, left null"
        );
        return None;
    }
    if !buffer_view_ok(desc.Format, first, count, stride, raw, width) {
        REFUSED_VIEWS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let why = refusal(desc.Format, first, count, raw, unit, width);
        left_null(why, false, address, len, element, first);
        null_buffer(why);
        once!(
            format = desc.Format.0,
            first,
            count,
            stride,
            raw,
            width,
            "buffer view: the host would refuse it, left null"
        );
        return None;
    }
    // The console has no component mapping; one the host does not know is the default's.
    if desc.Shader4ComponentMapping != D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING {
        desc.Shader4ComponentMapping = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
    }
    let host = host()?;
    let on_grid = on_grid.map(|g| g.0);
    // The bytes of an element, as `buffer_view_ok` took them.
    let bytes = match () {
        () if raw => 4,
        () if stride > 0 => u64::from(stride),
        () => crate::resource::element(desc.Format.0 as u32).map_or(0, |e| e.0),
    };
    crate::byteviews::srv(&host.device, on_grid.as_ref().unwrap_or(&shadow.buffer), &desc, bytes, at);
    #[cfg(feature = "diagnostics")]
    made_how(
        false,
        title_format,
        (structured.FirstElement, structured.NumElements, structured.StructureByteStride, title_raw),
        window.map(|w| w.2),
        offset,
    );
    Some((on_grid, shift))
}

/// An unordered access view of title buffer memory at `address` (`len`
/// bytes) on its host copy, as [`buffer_srv`]; false if the copy cannot be
/// written by shaders (upload memory).
/// shortcut: what shaders write stays in the host copy; title memory (and
/// so the CPU, and copies run on the CPU) does not see it.
fn buffer_uav(
    address: u64,
    len: u64,
    mut desc: D3D12_UNORDERED_ACCESS_VIEW_DESC,
    at: D3D12_CPU_DESCRIPTOR_HANDLE,
) -> Option<(Kept, u32)> {
    use buffer_null as w;
    let Some(shadow) = (if copy_memo() {
        find_in_list(address, len).map(crate::shadow::Found::Shared)
    } else {
        crate::shadow::found(address, len)
    }) else {
        null_buffer(w::NO_COPY);
        return None;
    };
    let flags = shadow.host_shape().1;
    if flags.0 & D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0 == 0 {
        once!("unordered buffer view: shaders cannot write its host copy, left null");
        null_buffer(w::NOT_WRITABLE);
        return None;
    }
    #[cfg(feature = "diagnostics")]
    let title_format = desc.Format;
    // SAFETY: a buffer view's union member.
    #[cfg(feature = "diagnostics")]
    let title = unsafe { desc.Anonymous.Buffer };
    let format = desc.Format;
    // SAFETY: a buffer view's union member.
    let buffer = unsafe { &mut desc.Anonymous.Buffer };
    let title_raw = format == DXGI_FORMAT_R32_TYPELESS && buffer.Flags.0 & D3D12_BUFFER_UAV_FLAG_RAW.0 != 0;
    let element = if buffer.StructureByteStride > 0 {
        u64::from(buffer.StructureByteStride)
    } else if buffer.Flags.0 & D3D12_BUFFER_UAV_FLAG_RAW.0 != 0 {
        4
    } else {
        crate::resource::element(desc.Format.0 as u32).map_or(0, |(bytes, _)| bytes)
    };
    let offset = shadow.offset(address);
    // A structured view, or the title's raw view, as a raw view from the
    // 16 bytes at or below its bytes (see `raw_window`).
    let untyped = match () {
        () if title_raw => 4,
        () if format == DXGI_FORMAT_UNKNOWN => buffer.StructureByteStride,
        () => 0,
    };
    let window = raw_window(offset, buffer.FirstElement, buffer.NumElements, untyped);
    let shift = window.map_or(0, |w| w.2);
    if let Some((first, count, _)) = window {
        buffer.FirstElement = first;
        buffer.NumElements = count;
        buffer.StructureByteStride = 0;
        buffer.Flags = D3D12_BUFFER_UAV_FLAG_RAW;
    } else {
        if element == 0 || offset % element != 0 {
            once!(offset, element, "unordered buffer view: not on an element of its host copy, left null");
            left_null(w::OFF_ELEMENT, true, address, len, element, buffer.FirstElement);
            null_buffer(w::OFF_ELEMENT);
            return None;
        }
        buffer.FirstElement += offset / element;
    }
    buffer.CounterOffsetInBytes = 0;
    let width = shadow.host_shape().0;
    let unit = if window.is_some() { 4 } else { element };
    if window.is_none() {
        buffer.NumElements = with_slack(buffer.NumElements, unit);
    }
    buffer.NumElements = elements_inside(buffer.FirstElement, buffer.NumElements, unit, width);
    let (first, count, stride) = (buffer.FirstElement, buffer.NumElements, buffer.StructureByteStride);
    let raw = buffer.Flags.0 & D3D12_BUFFER_UAV_FLAG_RAW.0 != 0;
    if window.is_some() {
        // (Left out at first: every structured unordered access view was then
        // refused by `buffer_view_ok` and left null.)
        desc.Format = DXGI_FORMAT_R32_TYPELESS;
    }
    if count == 0 {
        // The title's view has no elements: it reads zeros and drops writes,
        // as the host's null view does. Not a refusal (#2297 read the
        // warning as a cause).
        left_null(w::NO_ELEMENTS, true, address, len, element, first);
        null_buffer(w::NO_ELEMENTS);
        once_debug!(
            format = desc.Format.0,
            first,
            raw,
            width,
            "unordered buffer view: the title's view has no elements, left null"
        );
        return None;
    }
    if !buffer_view_ok(desc.Format, first, count, stride, raw, width) {
        REFUSED_VIEWS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let why = refusal(desc.Format, first, count, raw, unit, width);
        left_null(why, true, address, len, element, first);
        null_buffer(why);
        once!(
            format = desc.Format.0,
            first,
            count,
            stride,
            raw,
            width,
            "unordered buffer view: the host would refuse it, left null"
        );
        return None;
    }
    let host = host()?;
    // SAFETY: a live buffer and a slot of our heap.
    unsafe {
        host.device
            .CreateUnorderedAccessView(&shadow.buffer, None::<&ID3D12Resource>, Some(&desc), at)
    };
    crate::shows::wrote(at, Some(&shadow.buffer), "as an unordered buffer view");
    #[cfg(feature = "diagnostics")]
    made_how(
        true,
        title_format,
        (title.FirstElement, title.NumElements, title.StructureByteStride, title_raw),
        window.map(|w| w.2),
        offset,
    );
    Some((Some(shadow.buffer.clone()), shift))
}

/// Whether the mips and slices a view names are ones `texture` has.
/// `words` is the view's description in the host's layout, `at` the dword
/// its union starts on (4 for a shader view, 2 for an unordered access
/// view), `unordered` which of the two it is. The console takes a view of
/// a mip its texture does not have; the host makes a view of memory that
/// is not the texture's, and a shader that reads or writes through it
/// stops the card (under vkd3d-proton an MMU fault and a submission that
/// never ends; breadcrumbs named a dispatch of CS_MinMaxDilate5x5 with
/// seven unordered access views of two 128x512 textures).
pub(crate) fn in_texture(texture: &ID3D12Resource, words: &[u32; 10], at: usize, unordered: bool) -> bool {
    // SAFETY: a live resource.
    let d = unsafe { texture.GetDesc() };
    let mips = u32::from(d.MipLevels).max(1);
    let depth = u32::from(d.DepthOrArraySize).max(1);
    let within = |first: u32, count: u32, of: u32| first < of && (count == u32::MAX || (count > 0 && count <= of - first));
    let dimension = words[1];
    let ok = if unordered {
        let mip = words[at];
        match dimension {
            // Texture1D, Texture2D.
            2 | 4 => mip < mips,
            // Their arrays.
            3 | 5 => mip < mips && within(words[at + 1], words[at + 2], depth),
            // Texture3D: slices of the mip.
            8 => mip < mips && within(words[at + 1], words[at + 2], (depth >> mip.min(31)).max(1)),
            _ => true,
        }
    } else {
        match dimension {
            // Texture1D, Texture2D, Texture3D, a cube.
            2 | 4 | 8 | 9 => within(words[at], words[at + 1], mips),
            // Texture1D and Texture2D arrays.
            3 | 5 => within(words[at], words[at + 1], mips) && within(words[at + 2], words[at + 3], depth),
            _ => true,
        }
    };
    if !ok {
        static LOGGED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if LOGGED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 64 {
            tracing::warn!(
                unordered,
                view = ?words,
                width = d.Width,
                height = d.Height,
                depth_or_array = d.DepthOrArraySize,
                mips = d.MipLevels,
                format = d.Format.0,
                "texture view: of a mip or slice its host texture does not have, left null"
            );
        }
    }
    ok
}

/// A view's description as dwords.
pub(crate) fn view_words<T>(desc: &T) -> [u32; 10] {
    let mut words = [0u32; 10];
    let n = std::mem::size_of::<T>().min(40);
    // SAFETY: plain data of at most 40 bytes copied into ten dwords.
    unsafe { std::ptr::copy_nonoverlapping(std::ptr::from_ref(desc).cast::<u8>(), words.as_mut_ptr().cast::<u8>(), n) };
    words
}

/// Whether the host can make a shader (or unordered access) view of
/// `texture` in `format` (none: the texture's own). The console allows any
/// view; the host refuses (and removes the device for) views without the
/// resource's permission, of typed depth, and in another format than a
/// typed resource's. A view in a format the texture was made castable to
/// (`casts`, `crate::formatviews`) keeps it. A view of a typed texture in
/// another format of its family takes the texture's format.
/// shortcut: such a view (sRGB of UNORM, say) reads without its
/// conversion; cast with castable formats if colors come out wrong
/// (counted by pair in the format views' line).
fn fits(texture: &ID3D12Resource, mut format: Option<&mut DXGI_FORMAT>, unordered: bool, casts: &[u32]) -> bool {
    use crate::resource::{DEPTH_FORMATS, family};
    // SAFETY: a live resource.
    let d = unsafe { texture.GetDesc() };
    let allowed = if unordered {
        d.Flags.0 & D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0 != 0
    } else {
        d.Flags.0 & D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE.0 == 0
    };
    let own = d.Format.0 as u32;
    if !allowed || DEPTH_FORMATS.iter().any(|&(typed, _)| typed == own) {
        if unordered {
            crate::resource::DEPTH_UNORDERED[3].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        once!(
            unordered,
            format = own,
            flags = d.Flags.0,
            "texture view: the host does not allow it for its texture, not made"
        );
        return false;
    }
    // Every family has more than one format, its typeless one first.
    let typeless = family(own) == own && family(own + 1) == own;
    if let Some(format) = format.as_deref_mut()
        && unordered
        && let Some(&(_, linear)) = crate::resource::SRGB
            .iter()
            .find(|&&(s, _)| s == format.0 as u32)
    {
        format.0 = linear as i32;
    }
    let view = format.as_ref().map_or(0, |f| f.0 as u32);
    if view == 0 {
        return !typeless && stores(own, unordered);
    }
    if view != own && casts.contains(&view) {
        return stores(view, unordered);
    }
    // A view of a target whose format the host refuses, in the title's
    // format: in the stand-in the host copy has.
    if view != own && crate::resource::target_format(view) == own {
        if let Some(format) = format {
            *format = d.Format;
        }
        return stores(own, unordered);
    }
    if family(view) != family(own) {
        crate::formatviews::add(crate::formatviews::N::OtherFamily, 1);
        once!(view, own, "texture view: its format is of another family than its texture's, not made");
        return false;
    }
    if let Some(format) = format
        && !typeless
    {
        #[cfg(feature = "diagnostics")]
        if view != own {
            crate::formatviews::same_family(own, view);
        }
        *format = d.Format;
        return stores(own, unordered);
    }
    stores(view, unordered)
}

/// Whether the host supports typed unordered access views in `format`.
fn typed_store(format: u32) -> bool {
    static KNOWN: Mutex<Vec<(u32, bool)>> = Mutex::new(Vec::new());
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(&(_, ok)) = known.iter().find(|(f, _)| *f == format) {
        return ok;
    }
    let mut support = D3D12_FEATURE_DATA_FORMAT_SUPPORT {
        Format: DXGI_FORMAT(format as i32),
        ..Default::default()
    };
    let ok = host().is_some_and(|h| {
        // SAFETY: a plain query into a struct of its size.
        unsafe {
            h.device.CheckFeatureSupport(
                D3D12_FEATURE_FORMAT_SUPPORT,
                (&raw mut support).cast(),
                size_of_val(&support) as u32,
            )
        }
        .is_ok()
            && support.Support1.0 & D3D12_FORMAT_SUPPORT1_TYPED_UNORDERED_ACCESS_VIEW.0 != 0
    });
    known.push((format, ok));
    ok
}

/// Whether an unordered view in `format` can be made (any other view can):
/// a host without typed stores to that format removes the device for one
/// (NVIDIA and B5G5R5A1_UNORM: DXGI_ERROR_INVALID_CALL). Such a view is null
/// instead: its writes are dropped.
fn stores(format: u32, unordered: bool) -> bool {
    if !unordered || typed_store(format) {
        return true;
    }
    once!(format, "unordered texture view: in a format the host cannot store, its writes are dropped");
    false
}

/// The title's unordered access view of a depth texture, as a view of the
/// texture's colour twin `twin` ([`crate::resource::Twin`]): the same mip
/// and slices, in the colour format of the twin's family for a depth or
/// typeless format (R16_UNORM for 16-bit depth, R32_FLOAT for 32-bit; the
/// bits are the same). Without a description: mip 0 of every slice.
/// The twin of a stencil plane (R8) stands for the views of that plane
/// only, which become R8_UINT views of its one plane; `None` for a view of
/// the depth plane, which the twin does not stand for. The depth plane has
/// a twin of its own, viewed as a depth texture's without stencil: a view
/// in the format of the depth plane of a depth-stencil format (21, 46)
/// takes the twin's colour format too.
fn twin_uav(
    twin: &ID3D12Resource,
    desc: Option<&D3D12_UNORDERED_ACCESS_VIEW_DESC>,
) -> Option<D3D12_UNORDERED_ACCESS_VIEW_DESC> {
    // SAFETY: a live resource.
    let d = unsafe { twin.GetDesc() };
    let mut desc = desc.cloned().unwrap_or_else(|| {
        let mut all = D3D12_UNORDERED_ACCESS_VIEW_DESC {
            ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        if d.DepthOrArraySize > 1 {
            all.ViewDimension = D3D12_UAV_DIMENSION_TEXTURE2DARRAY;
            all.Anonymous.Texture2DArray = D3D12_TEX2D_ARRAY_UAV {
                ArraySize: u32::from(d.DepthOrArraySize),
                ..Default::default()
            };
        }
        all
    });
    // A stencil plane's twin (R8 typeless, 60): the title's view is of the
    // stencil plane if it names plane 1 or a stencil view format (22, 47).
    if d.Format.0 == 60 {
        let mut plane = 0;
        match desc.ViewDimension {
            D3D12_UAV_DIMENSION_TEXTURE2D => {
                // SAFETY: the member the dimension names.
                let mut view = unsafe { desc.Anonymous.Texture2D };
                plane = std::mem::take(&mut view.PlaneSlice);
                desc.Anonymous.Texture2D = view;
            }
            D3D12_UAV_DIMENSION_TEXTURE2DARRAY => {
                // SAFETY: the member the dimension names.
                let mut view = unsafe { desc.Anonymous.Texture2DArray };
                plane = std::mem::take(&mut view.PlaneSlice);
                desc.Anonymous.Texture2DArray = view;
            }
            _ => {}
        }
        if plane != 1 && !matches!(desc.Format.0, 22 | 47) {
            return None;
        }
        desc.Format.0 = 62;
        return Some(desc);
    }
    // None, typeless and depth formats (R16: 0, 53, 55; R32: 0, 39, 40),
    // and those of a depth-stencil format's depth plane (19 to 21, 44 to
    // 46), for the twin of such a plane.
    desc.Format.0 = match (desc.Format.0, d.Format.0) {
        (0 | 53 | 55 | 19..=21 | 44..=46, 53) => 56,
        (0 | 39 | 40 | 19..=21 | 44..=46, 39) => 41,
        (other, _) => other,
    };
    Some(desc)
}

/// The bytes of the host's constant buffer view for a title's of `size`:
/// whole 256s, and at most the 64 KiB a shader can index. The host removes
/// the device for a larger view, and the title's heap holds such sizes in
/// slots it does not use.
fn constant_bytes(size: u32) -> u32 {
    const LARGEST: u32 = 64 << 10;
    size.min(LARGEST).next_multiple_of(256)
}

/// A sampler's record in a heap of views: the title's view heap lies in
/// its frame allocator memory, so a slot can hold a sampler record left
/// from earlier use. D3D12 allows `CreateSampler` only in a sampler heap;
/// on AMD (RX 9070 XT) it writes over a CPU descriptor entry in a
/// GPU-invisible heap, and the later copy faults. A sampler is never read
/// through a view-heap slot, so give a null view there instead.
/// Ported from ReVIctory c8e29fa (staticman256, 2026-12-03,
/// victory-gpu/src/descriptor/host.rs).
fn sampler_in_views(view: &View, place: &'static str) -> bool {
    if !matches!(view, View::Sampler(_) | View::ConsoleSampler(_)) {
        return false;
    }
    static SEEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seen = SEEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    if seen <= 16 || seen.is_power_of_two() {
        tracing::warn!(seen, place, "a sampler's record in a heap of views: a null view there instead");
    }
    true
}

/// Makes the host descriptor for `view` at `at`: the host resource it
/// views, and for a raw buffer view the bytes by which it begins before
/// the title's view (`raw_window`; 0 for any other view), which the slot's
/// entry in its heap's table of shifts must say ([`HostHeap::set_shift`]);
/// or `None` if it cannot.
pub(crate) fn make(view: &View, at: D3D12_CPU_DESCRIPTOR_HANDLE) -> Option<(Kept, u32)> {
    let host = host()?;
    let device = &host.device;
    match view {
        &View::Constant(address, size) => {
            let shadow = find_in_list(address, u64::from(size))?;
            let gpu = shadow.gpu(address);
            if gpu % 256 != 0 {
                once!(
                    address = format_args!("{address:#x}"),
                    "constant view: not on 256 bytes on the host, not made"
                );
                return None;
            }
            let desc = D3D12_CONSTANT_BUFFER_VIEW_DESC {
                BufferLocation: gpu,
                SizeInBytes: constant_bytes(size),
            };
            // SAFETY: a slot of our heap; the range lies in the host copy.
            unsafe { device.CreateConstantBufferView(Some(&desc), at) };
            crate::shows::wrote(at, Some(&shadow.buffer), "as a constant view");
            Some((Some(shadow.buffer.clone()), 0))
        }
        View::Shader(resource, desc) => {
            let resource = *resource as crate::object::This;
            note_miss(MISS_SHADER_NO_COPY);
            if let Some(copy) = crate::resource::host_copy(resource) {
                let texture = &copy.texture;
                // The title's views of textures with a stencil plane, as it
                // describes them (format, dimension, component mapping, a
                // pad, then first level, levels, plane): each distinct one
                // once. They say how its shaders read the stencil plane
                // (the lighting takes each pixel's material class and its
                // "inside a room" bit from it).
                #[cfg(feature = "diagnostics")]
                {
                    // SAFETY: a live resource.
                    let own = unsafe { texture.GetDesc() }.Format.0;
                    if matches!(own, 19..=22 | 44..=47) {
                        static SEEN: Mutex<Vec<(i32, Option<[u32; 10]>)>> = Mutex::new(Vec::new());
                        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
                        if seen.len() < 64 && !seen.contains(&(own, *desc)) {
                            seen.push((own, *desc));
                            tracing::debug!(
                                ?resource,
                                texture_format = own,
                                view = ?desc,
                                "shader view: of a depth-stencil texture"
                            );
                        }
                    }
                }
                let mut desc = desc.as_ref().map(srv_desc);
                if !fits(texture, desc.as_mut().map(|d| &mut d.Format), false, copy.casts()) {
                    note_miss(MISS_SHADER_FITS);
                    return None;
                }
                if let Some(d) = &desc
                    && !in_texture(texture, &view_words(d), 4, false)
                {
                    note_miss(MISS_SHADER_RANGE);
                    return None;
                }
                // SAFETY: a live texture and a slot of our heap.
                unsafe {
                    device.CreateShaderResourceView(
                        texture,
                        desc.as_ref().map(std::ptr::from_ref),
                        at,
                    )
                };
                crate::shows::wrote(at, Some(texture), "as a shader view of an object");
                Some((Some(texture.clone()), 0))
            } else if let (Some((data, len)), Some(desc)) =
                (crate::resource::buffer_bytes(resource), desc)
            {
                buffer_srv(data as u64, len, srv_desc(desc), at)
            } else {
                None
            }
        }
        View::Unordered(resource, _counter, desc) => {
            let resource = *resource as crate::object::This;
            let Some(texture) = crate::resource::host_resource(resource) else {
                return match (crate::resource::buffer_bytes(resource), desc) {
                    (Some((data, len)), Some(desc)) => {
                        buffer_uav(data as u64, len, uav_desc(desc), at)
                    }
                    _ => None,
                };
            };
            // The first such views of depth textures are logged as the
            // title describes them (format, dimension, then mip, slices and
            // plane): they say which planes shaders write, and as what.
            if crate::resource::depth_and_unordered(resource) {
                static LOGGED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                if LOGGED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 512 {
                    tracing::debug!(
                        ?resource,
                        view = ?desc,
                        "unordered texture view: of a depth texture"
                    );
                }
            }
            let mut desc = desc.as_ref().map(uav_desc);
            // A depth texture's unordered access is its colour twin's: the
            // host gives a depth texture none.
            let twin = crate::resource::twin_resource(resource)
                .and_then(|twin| Some((twin, twin_uav(twin, desc.as_ref())?)))
                // A view of the depth plane of a texture with a stencil
                // plane: of that plane's own twin.
                .or_else(|| {
                    let twin = crate::resource::twin_plane_resource(resource)?;
                    Some((twin, twin_uav(twin, desc.as_ref())?))
                });
            let texture = match twin {
                Some((twin, view)) => {
                    desc = Some(view);
                    twin
                }
                None => texture,
            };
            if !fits(texture, desc.as_mut().map(|d| &mut d.Format), true, &[]) {
                return None;
            }
            if let Some(d) = &desc
                && !in_texture(texture, &view_words(d), 2, true)
            {
                return None;
            }
            // SAFETY: a live texture and a slot of our heap.
            unsafe {
                device.CreateUnorderedAccessView(
                    texture,
                    None::<&ID3D12Resource>,
                    desc.as_ref().map(std::ptr::from_ref),
                    at,
                )
            };
            crate::shows::wrote(at, Some(texture), "as an unordered view of an object");
            Some((Some(texture.clone()), 0))
        }
        View::Sampler(words) => {
            // SAFETY: 13 words in the host's layout.
            let desc = crate::mip_bias::adjust(unsafe {
                std::ptr::from_ref(words)
                    .cast::<D3D12_SAMPLER_DESC>()
                    .read_unaligned()
            });
            // SAFETY: a slot of our sampler heap.
            unsafe { device.CreateSampler(&desc, at) };
            Some((None, 0))
        }
        View::ConsoleSampler(words) => {
            let desc = crate::mip_bias::adjust(crate::sampler::console(words));
            // SAFETY: a slot of our sampler heap.
            unsafe { device.CreateSampler(&desc, at) };
            Some((None, 0))
        }
        View::Placed(unordered, resource, desc) => {
            if crate::texevents::takes(view) {
                return make_event(view, at).map(|(kept, _)| (kept, 0));
            }
            if let Some(view) = placed_texture_with(view, true) {
                let made = make(&view, at);
                #[cfg(feature = "diagnostics")]
                if made.is_none()
                    && let View::Shader(r, _) = view
                {
                    crate::nullviews::made(if crate::resource::host_resource(r as crate::object::This).is_none() {
                        crate::nullviews::OLD_NO_HOST
                    } else {
                        crate::nullviews::OLD_REFUSED
                    });
                }
                return made;
            }
            const BUFFER: u32 = 1;
            #[cfg(feature = "diagnostics")]
            if !*unordered && resource[0] != BUFFER {
                crate::nullviews::made(crate::nullviews::OLD_NO_RESOURCE);
            }
            if resource[0] != BUFFER {
                note_miss(if *unordered { MISS_OTHER } else { MISS_PLACED_NO_RESOURCE });
                // shortcut: unordered access to a texture the title placed
                // itself is not mirrored; give it a resource as shader
                // views of such textures get when a dispatch writes one.
                once!(dimension = resource[0], "unordered texture view: of a texture the title placed, not mirrored, not made");
                return None;
            }
            // The resource description's width, after the alignment, cut
            // to the buffer it pads ([`buffer_extent`]).
            let (address, len) = buffer_extent(view)?;
            let words: &[u32; 10] = desc[..10].try_into().unwrap_or(&[0; 10]);
            if *unordered {
                buffer_uav(address, len, uav_desc(words), at)
            } else {
                buffer_srv(address, len, srv_desc(words), at)
            }
        }
    }
}

/// The host view of a placed texture of `crate::texevents`: of its entry's
/// texture, with the view's levels moved to those it holds; with the entry's
/// texture. `None` (a null view): no entry of the view's description at its
/// address, or a view the host refuses.
fn make_event(
    view: &View,
    at: D3D12_CPU_DESCRIPTOR_HANDLE,
) -> Option<(Kept, std::sync::Arc<crate::texevents::Hosted>)> {
    make_event_found(at, crate::texevents::lookup(view))
}

/// [`make_event`] of what the registry had for the view when it was read
/// (`crate::texevents` `lookup`; a title slot's making: what
/// `crate::texevents::hold` judged).
fn make_event_found(
    at: D3D12_CPU_DESCRIPTOR_HANDLE,
    found: Result<(std::sync::Arc<crate::texevents::Hosted>, [u32; 10]), crate::texevents::Miss>,
) -> Option<(Kept, std::sync::Arc<crate::texevents::Hosted>)> {
    let host = host()?;
    let (hosted, words) = match found {
        Ok(found) => found,
        Err(_miss) => {
            note_miss(match _miss {
                crate::texevents::Miss::NoEntry => MISS_REG_NO_ENTRY,
                crate::texevents::Miss::Other => MISS_REG_OTHER_DESC,
                crate::texevents::Miss::NoMemory => MISS_REG_NO_MEMORY,
                crate::texevents::Miss::Creation => MISS_REG_CREATION,
            });
            #[cfg(feature = "diagnostics")]
            crate::nullviews::made(match _miss {
                crate::texevents::Miss::NoEntry => crate::nullviews::NO_ENTRY,
                crate::texevents::Miss::Other => crate::nullviews::OTHER_DESC,
                crate::texevents::Miss::NoMemory => crate::nullviews::NO_MEMORY,
                crate::texevents::Miss::Creation => crate::nullviews::CREATION,
            });
            return None;
        }
    };
    // (Made here if neither the texture thread nor a drain needed it yet;
    // none: the host had no memory for it.)
    let Some(texture) = hosted.texture(crate::texevents::Maker::Slot) else {
        note_miss(MISS_REG_NO_TEXTURE);
        #[cfg(feature = "diagnostics")]
        crate::nullviews::made(crate::nullviews::REFUSED);
        return None;
    };
    let mut desc = srv_desc(&words);
    if !fits(texture, Some(&mut desc.Format), false, &[]) || !in_texture(texture, &view_words(&desc), 4, false) {
        note_miss(MISS_REG_REFUSED);
        #[cfg(feature = "diagnostics")]
        crate::nullviews::made(crate::nullviews::REFUSED);
        return None;
    }
    #[cfg(feature = "diagnostics")]
    crate::nullviews::made(if hosted.ready() { 0 } else { crate::nullviews::NOT_FILLED });
    // SAFETY: a live texture and a slot of our heap.
    unsafe { host.device.CreateShaderResourceView(texture, Some(&desc), at) };
    crate::shows::wrote(at, Some(texture), "as a view of a placed texture");
    Some((Some(texture.clone()), hosted))
}

/// A shader view of a texture the title placed in memory itself, as a view
/// of the resource made for that memory (on first use); one in another
/// format, of the memory of a texture the host writes, that the pair table
/// casts (`crate::formatviews`), as a view of that texture.
pub(crate) fn placed_texture(view: &View) -> Option<View> {
    placed_texture_with(view, false)
}

/// [`placed_texture`]; `making`: for the making of a slot, counted.
fn placed_texture_with(view: &View, making: bool) -> Option<View> {
    const BUFFER: u32 = 1;
    use crate::formatviews::{N, add};
    let View::Placed(false, resource, desc) = view else {
        return None;
    };
    // The registry's views lie where no texture the host writes does
    // (`crate::texevents::takes`): none of them is a cast view.
    if resource[0] == BUFFER || crate::texevents::takes(view) {
        return None;
    }
    let address = u64::from(desc[10]) | u64::from(desc[11]) << 32;
    let words: Option<[u32; 10]> = desc[..10].try_into().ok();
    // The view's format, or the description's if it names none.
    let format = if desc[0] != 0 { desc[0] } else { resource[8] };
    match crate::resource::cast_at(address, resource, format) {
        Some(Ok((written, copy))) => {
            if making {
                add(N::Views, 1);
                copy.note_cast_view();
            }
            return Some(View::Shader(written as usize, words));
        }
        Some(Err(why)) if making => add(
            match why {
                crate::resource::Left::Shape => N::LeftShape,
                crate::resource::Left::NotCastable => N::LeftNotCastable,
            },
            1,
        ),
        _ => {}
    }
    let texture = crate::resource::texture_at(address, resource)?;
    Some(View::Shader(texture as usize, words))
}

/// What a use of a texture view finds the view to be (`crate::draw`'s
/// `readable`): the view a placed one stands for, and that view's texture on
/// the host. A staged view of a texture keeps it from its making
/// (`super::stage`'s `Kept`), and a use of it does only what belongs to the
/// list. It is a property of the view while the staged view answers:
/// - a placed view's answer, a cast, an alias and whether the title's
///   events take the view are found by what lies at the view's address (a
///   texture the host writes, a texture object), and each change there is
///   told (`crate::resource`'s `object_changed`), which makes the staged
///   views of that address again (`super::stage::changed`);
/// - a host copy is made once, with its twin, before the staged view's own
///   host view is made of it, and is kept until the title releases the
///   texture, which ends the views of it (`super::stage::forgot`; the
///   textures made for placed views are kept for the run).
pub(crate) struct TextureUse {
    /// A view the title placed, as a view of the texture made for its
    /// memory or cast over it ([`placed_texture`]); none for any other view.
    pub(crate) placed: Option<View>,
    /// The host side of the view (as placed).
    pub(crate) side: TextureSide,
}

/// A texture view's host side, as a use asks for it ([`TextureUse`]).
#[derive(Default)]
pub(crate) struct TextureSide {
    /// A view the title placed in another format that is a view of the
    /// texture the host writes there (`crate::formatviews`).
    pub(crate) cast: bool,
    /// The texture's host copy.
    pub(crate) copy: Option<std::sync::Arc<crate::resource::HostTexture>>,
    /// Of an unordered view of a depth texture: its colour twin, which the
    /// writes go to (`crate::resource::Twin`).
    pub(crate) twin: Option<std::sync::Arc<crate::resource::Twin>>,
    /// Of a shader view of a texture made for a placed view: the texture the
    /// host writes in the same memory, whose texels it shows
    /// (`crate::resource::alias_of`).
    pub(crate) alias: Option<usize>,
}

impl TextureSide {
    /// Of `view`, a view as [`placed_texture`] leaves it (`placed`: one it
    /// gave), found as a use finds it: the host copy is made if it is not
    /// yet. Empty for a view of neither kind.
    pub(crate) fn of(view: &View, placed: bool) -> Self {
        match view {
            View::Shader(resource, _) => {
                let this = *resource as crate::object::This;
                TextureSide {
                    cast: placed && !crate::resource::made_for_views(this),
                    copy: crate::resource::host_side(this).map(|(copy, _)| copy),
                    twin: None,
                    alias: crate::resource::alias_of(this).map(|source| source as usize),
                }
            }
            View::Unordered(resource, ..) => match crate::resource::host_side(*resource as crate::object::This) {
                Some((copy, twin)) => TextureSide { copy: Some(copy), twin, ..TextureSide::default() },
                None => TextureSide::default(),
            },
            _ => TextureSide::default(),
        }
    }

    /// Whether `other` is the same host side.
    #[cfg(feature = "diagnostics")]
    fn same(&self, other: &TextureSide) -> bool {
        fn same<T>(a: &Option<std::sync::Arc<T>>, b: &Option<std::sync::Arc<T>>) -> bool {
            match (a, b) {
                (Some(a), Some(b)) => std::sync::Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
        }
        self.cast == other.cast
            && same(&self.copy, &other.copy)
            && same(&self.twin, &other.twin)
            && self.alias == other.alias
    }
}

/// What a use of `view` finds it to be ([`TextureUse`]), asked as a use asks,
/// if it is a view of a texture: a shader or unordered view of one, or a
/// view the title placed in a texture's memory. None for a view of a buffer
/// and of nothing.
pub(crate) fn texture_use(view: &View) -> Option<TextureUse> {
    const BUFFER: u32 = 1;
    let placed = placed_texture(view);
    let shown = placed.as_ref().unwrap_or(view);
    let texture = match shown {
        View::Shader(r, _) | View::Unordered(r, ..) => {
            *r != 0 && crate::resource::buffer_bytes(*r as crate::object::This).is_none()
        }
        View::Placed(false, resource, _) => resource[0] != BUFFER,
        _ => false,
    };
    if !texture {
        return None;
    }
    let side = TextureSide::of(shown, placed.is_some());
    Some(TextureUse { placed, side })
}

/// Diagnostics builds: at every use of a
/// staged view's kept [`TextureUse`], it is compared with the one a use
/// finds now ([`texture_use`]); differences counted (`drawstat`), the first
/// few said. What a use finds now is asked as a use asks: the host copy of
/// a texture the kept one does not name is made if it is not yet, as the
/// use would have made it without the kept one.
#[cfg(feature = "diagnostics")]
pub(crate) mod texture_check {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    use super::{TextureUse, View, drawstat};

    /// `kept`, a staged view's of `view`, against what a use finds now.
    pub(crate) fn compare(view: &View, kept: &TextureUse) {
        drawstat::add(drawstat::TEXTURE_CHECK_COMPARED, 1);
        let fresh = super::texture_use(view);
        if fresh.as_ref().is_some_and(|f| f.placed == kept.placed && f.side.same(&kept.side)) {
            return;
        }
        drawstat::add(drawstat::TEXTURE_CHECK_DIFFERENT, 1);
        static SAID: AtomicU64 = AtomicU64::new(0);
        if SAID.fetch_add(1, Relaxed) < 16 {
            let describe = |t: Option<&TextureUse>| match t {
                Some(t) => format!(
                    "placed {:?}, cast {}, copy {:?}, twin {}, alias {:x?}",
                    t.placed,
                    t.side.cast,
                    t.side.copy.as_ref().map(std::sync::Arc::as_ptr),
                    t.side.twin.is_some(),
                    t.side.alias,
                ),
                None => "no texture".into(),
            };
            tracing::warn!(
                ?view,
                "bind path check: a staged view kept another texture than a use finds now: kept {}, found {} \
                 (the first 16 are said)",
                describe(Some(kept)),
                describe(fresh.as_ref()),
            );
        }
    }
}

/// What a slot whose view the host could not make shows instead
/// ([`neutral_for`]).
pub(super) enum Stand {
    /// A null view (reads zeros); the slot keeps nothing.
    Null,
    /// `Host`'s 1x1 mid-grey stand-in, alive for the process: kept by
    /// reference ([`HostHeap::keep_shown`]).
    Neutral(&'static ID3D12Resource),
    /// A tiny copy of the right texture (`super::tiny`): the slot, or the
    /// list that made it, holds it while it shows it.
    Tiny(ID3D12Resource),
}

/// `LARP_NULL_ZERO` (`1` unless set; `0` off, as before 1.2.53; `2` also
/// placed views at address 0): the title's own null views read zeros, as
/// the console reads them, not the grey stand-in.
///
/// Why: 2026-12-09, the 1.2.52.tanuki stand-in line: 57% of the binds of
/// the stand-in were "shader view: no host copy", and a shader view has no
/// host copy only for no resource (`create_srv` keeps the title's pointer;
/// `host_copy` of null is none) or a refused one (none in any log): the
/// title's null views. Darner-fix found the same (0b7af2aa77,
/// `DARNER_NULL_ZERO`, RTX 4080: trees blinking where null views grew from
/// 6.2 to 76 million). `2` takes a placed view at address 0 too ("registry:
/// address 0", a mip slot's texture before it has memory), which Darner
/// counts a null view; off by default here, as the console reads whatever
/// lies at address 0 and the title may not expect zeros of it.
fn null_zero() -> u8 {
    static MODE: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| null_zero_mode(std::env::var("LARP_NULL_ZERO").ok().as_deref()))
}

fn null_zero_mode(v: Option<&str>) -> u8 {
    match v.map(str::trim) {
        Some("0") => 0,
        Some("2") => 2,
        _ => 1,
    }
}

/// Whether `view` is a null view of the title's that reads zeros under
/// `mode` ([`null_zero`]).
fn title_null(view: &View, mode: u8) -> bool {
    match view {
        View::Shader(0, _) => mode >= 1,
        View::Placed(false, resource, desc) if resource[0] != 1 => mode >= 2 && desc[10] == 0 && desc[11] == 0,
        _ => false,
    }
}

/// The slot at `at` shows what stands for the view the host could not make
/// (`why`, [`SW_WAITING`] ..): a null view for the title's null views
/// ([`null_zero`]); a tiny copy of the right texture (`super::tiny`) where
/// its texture's memory can make one (not for a slot whose texture went,
/// [`SW_RELEASED`]: the title reads those no more); else as before 1.2.53
/// ([`neutral_stand`]).
fn neutral_for(view: &View, at: D3D12_CPU_DESCRIPTOR_HANDLE, why: usize) -> Stand {
    use std::sync::atomic::Ordering::Relaxed;
    if title_null(view, null_zero()) {
        null_for(view, at);
        STANDIN_OTHER[0].fetch_add(1, Relaxed);
        standin_tick();
        return Stand::Null;
    }
    if why != SW_RELEASED
        && super::tiny::on()
        && let Ok(tiny) = super::tiny::tiny_view(view, at)
    {
        STANDIN_OTHER[1].fetch_add(1, Relaxed);
        standin_tick();
        return Stand::Tiny(tiny);
    }
    neutral_stand(view, at, why)
}

/// Binds `Host`'s cached 1x1 mid-grey texture for a plain 2D SRV slot at `at`
/// and returns its `'static` reference for [`HostHeap::keep_shown`].
/// Everything else — including `TEXTURE2D_ARRAY`, where a 1-slice stand-in
/// cannot satisfy slices `>= 1` — falls back to [`null_for`].
fn neutral_stand(view: &View, at: D3D12_CPU_DESCRIPTOR_HANDLE, why: usize) -> Stand {
    const TEXTURE2D: u32 = 4;
    let is_2d = match view {
        View::Shader(_, Some(desc)) => desc[1] == TEXTURE2D,
        View::Placed(false, resource, desc) if resource[0] != 1 => desc[1] == TEXTURE2D,
        _ => false,
    };
    if !is_2d {
        null_for(view, at);
        return Stand::Null;
    }
    let Some(host) = host() else {
        return Stand::Null;
    };
    let Some(texture) = host.neutral_texture() else {
        null_for(view, at);
        return Stand::Null;
    };
    // LARP_STANDIN_MARK: the marked kind shows the second stand-in.
    let texture = match standin_mark() {
        0 => texture,
        mark if standin_marked(mark, why) => crate::host::marked_standin().unwrap_or(texture),
        _ => texture,
    };
    let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() },
        },
    };
    // SAFETY: a slot of our heap, a live `'static` texture in shader-read state.
    unsafe { host.device.CreateShaderResourceView(texture, Some(&desc), at) };
    crate::shows::wrote(at, Some(texture), "neutral");
    lost_check(view, at.ptr as u64, why);
    standin_bound(why);
    Stand::Neutral(texture)
}

/// Why a slot was given the stand-in ([`neutral_for`]), for the stand-in line.
/// At the title's write of the slot: its texture has no host copy yet and the
/// slot waits for it (`super::wait_for`; made by `super::make_waiting` when the
/// copy is made, or by a draw that reads the slot through a table);
const SW_WAITING: usize = 0;
/// a texture of the registry with no entry yet (its record's event makes it);
const SW_REGISTRY: usize = 1;
/// a structure view the host has no top level for;
const SW_STRUCTURE: usize = 2;
/// a view the host could not make;
const SW_NOT_MADE: usize = 3;
/// the slot's view was made null when what it showed went (`unmake`);
const SW_RELEASED: usize = 4;
/// a view a list's draw needed could not be made then.
const SW_FOR_LIST: usize = 5;
const SW_COUNT: usize = 6;

/// Stand-ins bound since the last line, and when the last line was said (ms
/// since the first bind).
static STANDINS: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];
// The last reason a view was not made on this thread (`MISS_OTHER` ..),
// taken by the next `standin_bound` (the stand-in line's finer reasons).
thread_local! {
    static MISS: std::cell::Cell<usize> = const { std::cell::Cell::new(MISS_OTHER) };
}
fn note_miss(why: usize) {
    MISS.with(|m| m.set(why));
}
const MISS_OTHER: usize = 0;
/// A shader view of an object whose host copy could not be had.
const MISS_SHADER_NO_COPY: usize = 1;
/// Its view does not fit the host copy's format.
const MISS_SHADER_FITS: usize = 2;
/// Its view reaches past the host copy's levels or slices.
const MISS_SHADER_RANGE: usize = 3;
/// A shader view placed at memory where no texture of the title's lies.
const MISS_PLACED_NO_RESOURCE: usize = 4;
/// A registry view: no entry at its address (`texevents::Miss::NoEntry`).
const MISS_REG_NO_ENTRY: usize = 5;
/// an entry of another description;
const MISS_REG_OTHER_DESC: usize = 6;
/// address 0 (a mip slot's texture before it has memory);
const MISS_REG_NO_MEMORY: usize = 7;
/// a mip handle's creation view, before its texture;
const MISS_REG_CREATION: usize = 8;
/// the registry texture could not be made;
const MISS_REG_NO_TEXTURE: usize = 9;
/// its view does not fit the registry texture.
const MISS_REG_REFUSED: usize = 10;
const MISS_COUNT: usize = 11;
const MISS_NAMES: [&str; MISS_COUNT] = [
    "other",
    "shader view: no host copy",
    "shader view: format does not fit",
    "shader view: past the copy's levels",
    "placed view: no texture at its memory",
    "registry: no entry at the address",
    "registry: entry of another description",
    "registry: address 0",
    "registry: creation view before its texture",
    "registry: texture not made",
    "registry: view does not fit",
];
static STANDIN_MISS: [std::sync::atomic::AtomicU64; MISS_COUNT] = [const { std::sync::atomic::AtomicU64::new(0) }; MISS_COUNT];

/// Stand-ins bound since the last line, by why ([`SW_WAITING`] ..).
static STANDIN_WHY: [std::sync::atomic::AtomicU64; SW_COUNT] = [const { std::sync::atomic::AtomicU64::new(0) }; SW_COUNT];

/// A slot was given the stand-in ([`neutral_for`]): counted, and at most every
/// 5 s an INFO line (release builds too) of how many binds since the last one
/// and since the start. Many in a place where faces or the phone look grey or
/// white means textures there wait for their host copy.
/// Since the last stand-in line: the title's null views given zeros
/// ([`null_zero`]), and slots given a tiny copy (`super::tiny`), in place of
/// the stand-in.
static STANDIN_OTHER: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

fn standin_bound(why: usize) {
    use std::sync::atomic::Ordering::Relaxed;
    STANDIN_WHY[why.min(SW_COUNT - 1)].fetch_add(1, Relaxed);
    let miss = MISS.with(|m| m.replace(MISS_OTHER));
    if miss == MISS_REG_NO_MEMORY {
        BOUND_NO_MEMORY.with(|b| b.set(true));
    }
    if why == SW_NOT_MADE || why == SW_REGISTRY || why == SW_FOR_LIST {
        STANDIN_MISS[miss.min(MISS_COUNT - 1)].fetch_add(1, Relaxed);
    }
    STANDINS[0].fetch_add(1, Relaxed);
    STANDINS[1].fetch_add(1, Relaxed);
    standin_tick();
}

/// The stand-in lines, every 5 seconds of binds.
fn standin_tick() {
    use std::sync::atomic::Ordering::Relaxed;
    // (The reason a view of the title's null view or a tiny copy was not
    // made is not the grey stand-in's: taken here.)
    MISS.with(|m| m.set(MISS_OTHER));
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let now = START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64;
    let last = STANDINS[2].load(Relaxed);
    if now.saturating_sub(last) >= 5_000 && STANDINS[2].compare_exchange(last, now, Relaxed, Relaxed).is_ok() {
        let since = STANDINS[0].swap(0, Relaxed);
        let w: [u64; SW_COUNT] = std::array::from_fn(|i| STANDIN_WHY[i].swap(0, Relaxed));
        let (waiting_textures, waiting_slots, remade) = super::waiting_counts();
        tracing::info!(
            since_last_line = since,
            total = STANDINS[1].load(Relaxed),
            waiting_for_copy = w[SW_WAITING],
            registry_no_entry = w[SW_REGISTRY],
            structure = w[SW_STRUCTURE],
            not_made = w[SW_NOT_MADE],
            released = w[SW_RELEASED],
            for_list = w[SW_FOR_LIST],
            waiting_textures_now = waiting_textures,
            waiting_slots_now = waiting_slots,
            slots_remade_since = remade,
            title_null_views_zeroed = STANDIN_OTHER[0].swap(0, Relaxed),
            tiny_copies_instead = STANDIN_OTHER[1].swap(0, Relaxed),
            "stand-in: plain 2D texture slots bound to the stand-in (a texture with no host copy yet)"
        );
        if let Some(line) = super::tiny::line() {
            tracing::info!("stand-in: {line}");
        }
        let finer: Vec<String> = (0..MISS_COUNT)
            .filter_map(|i| {
                let n = STANDIN_MISS[i].swap(0, Relaxed);
                (n > 0).then(|| format!("{} {n}", MISS_NAMES[i]))
            })
            .collect();
        if !finer.is_empty() {
            tracing::info!("stand-in: why views were not made: {}", finer.join(", "));
        }
        // Once a minute: what the textures whose slots wait for a host copy are.
        static SAMPLED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let last_sample = SAMPLED.load(Relaxed);
        if now.saturating_sub(last_sample) >= 60_000 && SAMPLED.compare_exchange(last_sample, now, Relaxed, Relaxed).is_ok() {
            for (i, line) in super::waiting_sample(8).into_iter().enumerate() {
                tracing::info!("stand-in: waiting for a host copy, sample {}: {line}", i + 1);
            }
            for (i, line) in zero_lines(8).into_iter().enumerate() {
                tracing::info!("stand-in: address 0 (a mip slot's texture before it has memory), kind {}: {line}", i + 1);
            }
            if keep_released_on() {
                tracing::info!(
                    "stand-in: slots kept on their released texture (LARP_KEEP_RELEASED), since the start: {} at the end of a linger, {} at their view's end",
                    KEPT_RELEASED[0].load(Relaxed),
                    KEPT_RELEASED[1].load(Relaxed)
                );
            }
            if keep_shown_on() {
                tracing::info!(
                    "stand-in: slots that went on showing their texture (LARP_KEEP_SHOWN), since the start: {} for a view not made yet (address 0 ...), {} for a texture waiting for its host copy; shown again after the slot lost it: {} (address 0 ...), {} (waiting for a copy); held now {} textures, {:.1} MB (LARP_KEEP_SHOWN_MB {}); asked to show again {}: nothing held for the slot {}, not the same kind {}, refused {}",
                    KEPT_MEANWHILE[0].load(Relaxed),
                    KEPT_MEANWHILE[1].load(Relaxed),
                    KEPT_MEANWHILE[2].load(Relaxed),
                    KEPT_MEANWHILE[3].load(Relaxed),
                    LAST_SHOWN_COUNT.load(Relaxed),
                    LAST_SHOWN_BYTES.load(Relaxed) as f64 / 1048576.0,
                    last_shown_cap() >> 20,
                    RESHOW[RESHOW_ASKED].load(Relaxed),
                    RESHOW[RESHOW_NONE_HELD].load(Relaxed),
                    RESHOW[RESHOW_NOT_KIN].load(Relaxed),
                    RESHOW[RESHOW_REFUSED].load(Relaxed)
                );
            }
            for (i, line) in lost_lines(12).into_iter().enumerate() {
                tracing::info!("stand-in: shown, then lost (a slot that showed a texture given the stand-in), kind {}: {line}", i + 1);
            }
        }
    }
}

// The kinds of the views bound to the stand-in at address 0
// ([`MISS_REG_NO_MEMORY`]: a mip slot's texture before it has memory), and
// whether their slots were later made with a texture. A diagnostic only:
// nothing it keeps changes what a slot shows. Said once a minute with the
// stand-in line's samples (release builds too), since the start:
// "bound N": binds of this kind; "slots later shown a texture M": slots of
// this kind whose next making had a view; "on the stand-in now K": slots
// whose last bind was of this kind and not made with a view since. Slots
// are kept by a hash of their handle in [`ZERO_SLOTS`] places, last writer
// wins: on a collision a slot is forgotten (counts low, never wrong kinds).
thread_local! {
    /// Set by [`standin_bound`] when the grey stand-in was bound for an
    /// address-0 view; taken by the making that bound it.
    static BOUND_NO_MEMORY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
const ZERO_SLOTS: usize = 1 << 16;
/// The slot handle kept at each place (0: none) and its kind's number.
static ZERO_SLOT: [std::sync::atomic::AtomicU64; ZERO_SLOTS] = [const { std::sync::atomic::AtomicU64::new(0) }; ZERO_SLOTS];
static ZERO_KIND: [std::sync::atomic::AtomicU32; ZERO_SLOTS] = [const { std::sync::atomic::AtomicU32::new(0) }; ZERO_SLOTS];
/// The kinds by number, their numbers, and per kind: binds, slots later shown a texture.
struct ZeroKinds {
    names: Vec<String>,
    ids: std::collections::HashMap<String, u32>,
    counts: Vec<[u64; 2]>,
}
static ZERO_KINDS: Mutex<Option<ZeroKinds>> = Mutex::new(None);
/// The most kinds kept; later ones are counted under one "other kinds".
const ZERO_KINDS_MOST: usize = 4096;

fn zero_place(handle: u64) -> usize {
    (handle.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 48) as usize % ZERO_SLOTS
}

/// The slot `handle` was given the stand-in for address-0 `view`.
fn zero_standin(handle: u64, view: &View) {
    use std::sync::atomic::Ordering::{Relaxed, Release};
    let View::Placed(false, resource, desc) = view else { return };
    if handle == 0 {
        return;
    }
    let name = crate::resource::describe_placed(resource, desc);
    let id = {
        let mut kinds = ZERO_KINDS.lock().unwrap_or_else(|e| e.into_inner());
        let k = kinds.get_or_insert_with(|| ZeroKinds {
            names: vec!["other kinds".into()],
            ids: std::collections::HashMap::new(),
            counts: vec![[0; 2]],
        });
        let id = match k.ids.get(&name) {
            Some(&id) => id,
            None if k.names.len() < ZERO_KINDS_MOST => {
                let id = k.names.len() as u32;
                k.ids.insert(name.clone(), id);
                k.names.push(name);
                k.counts.push([0; 2]);
                id
            }
            None => 0,
        };
        k.counts[id as usize][0] += 1;
        id
    };
    let at = zero_place(handle);
    ZERO_KIND[at].store(id, Relaxed);
    ZERO_SLOT[at].store(handle, Release);
}

/// The slot `handle` was made with a view: if its last bind was an
/// address-0 stand-in, counted for that kind (one load where it was not).
fn zero_shown(handle: u64) {
    use std::sync::atomic::Ordering::{Acquire, Relaxed};
    let at = zero_place(handle);
    if handle == 0 || ZERO_SLOT[at].load(Relaxed) != handle {
        return;
    }
    if ZERO_SLOT[at].compare_exchange(handle, 0, Acquire, Relaxed).is_err() {
        return;
    }
    let id = ZERO_KIND[at].load(Relaxed) as usize;
    if let Some(k) = ZERO_KINDS.lock().unwrap_or_else(|e| e.into_inner()).as_mut()
        && let Some(c) = k.counts.get_mut(id)
    {
        c[1] += 1;
    }
}

/// The `most` kinds bound most often, each in a line.
fn zero_lines(most: usize) -> Vec<String> {
    use std::sync::atomic::Ordering::Relaxed;
    let mut now = std::collections::HashMap::<u32, u64>::new();
    for (slot, kind) in ZERO_SLOT.iter().zip(&ZERO_KIND) {
        if slot.load(Relaxed) != 0 {
            *now.entry(kind.load(Relaxed)).or_default() += 1;
        }
    }
    let kinds = ZERO_KINDS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(k) = kinds.as_ref() else { return Vec::new() };
    let mut order: Vec<usize> = (0..k.names.len()).filter(|&i| k.counts[i][0] > 0).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(k.counts[i][0]));
    order
        .into_iter()
        .take(most)
        .map(|i| {
            format!(
                "{}: bound {}, slots later shown a texture {}, on the stand-in now {} (of {} kinds)",
                k.names[i],
                k.counts[i][0],
                k.counts[i][1],
                now.get(&(i as u32)).copied().unwrap_or(0),
                k.names.len() - 1
            )
        })
        .collect()
}

/// `LARP_KEEP_SHOWN` (on unless `0`/`off`): a title slot that shows a texture
/// and is written with a view of what is plausibly the same texture
/// ([`kin_kept`]), which the host cannot make yet (its memory not there,
/// address 0, or its host copy not made), goes on showing the old one
/// instead of the grey stand-in, which lit surfaces show white (faces, the
/// phone, TV screens for a moment). From Darner (`DARNER_KEEP_SHOWN=1`, its
/// kinds Same, Moved and Sized); its `checked` default compares the two
/// memories' bytes, which an address-0 view does not have. The cost: where
/// the title reuses a slot for another texture of the same description, the
/// old one shows until the new one's view is made.
/// `LARP_KEEP_RELEASED` (on; `0`, `off`, `false`, `no`: off): a title slot whose
/// texture the registry let go at the end of its linger, while the title's record in
/// the slot still names a live view, keeps showing it ([`HostHeap::unmake_shown`]).
fn keep_released_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = !std::env::var("LARP_KEEP_RELEASED")
            .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"));
        tracing::info!(on, "stand-in: a slot whose released texture the title's view still names keeps showing it (LARP_KEEP_RELEASED)");
        on
    })
}

/// Since the start: slots [`keep_released_on`] kept showing their released texture,
/// at the end of a linger and at their view's end ([`HostHeap::keeps_released`]).
static KEPT_RELEASED: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// Whether `r` is one of the stand-ins (the grey one, or `LARP_STANDIN_MARK`'s).
fn is_standin(r: &ID3D12Resource) -> bool {
    use windows::core::Interface;
    host().and_then(|h| h.neutral_texture()).is_some_and(|n| n.as_raw() == r.as_raw())
        || (standin_mark() != 0 && crate::host::marked_standin().is_some_and(|m| m.as_raw() == r.as_raw()))
}

/// `LARP_STANDIN_MARK`, a diagnostic: the kind of slot that shows the second
/// stand-in (`LARP_STANDIN_MARK_COLOR`, default magenta) instead of the grey
/// one, to see on screen which kind the white surfaces are: `address0` (a view
/// of a texture with no memory yet, the registry's address 0), `waiting` (a
/// texture waiting for its host copy), `registry` (any view of the registry it
/// could not make), `released` (unmade when what it showed went), `notmade`.
/// 0: unset.
fn standin_mark() -> u8 {
    static MARK: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *MARK.get_or_init(|| {
        let v = std::env::var("LARP_STANDIN_MARK").unwrap_or_default().trim().to_ascii_lowercase();
        let mark = match v.as_str() {
            "address0" | "address-0" | "address_0" => 1,
            "waiting" => 2,
            "registry" => 3,
            "released" => 4,
            "notmade" | "not-made" => 5,
            "" | "0" | "off" => 0,
            _ => {
                tracing::warn!(value = %v, "LARP_STANDIN_MARK: not address0, waiting, registry, released or notmade; nothing marked");
                0
            }
        };
        if mark != 0 {
            tracing::info!(mark = %v, "stand-in: this kind of slot shows the marked stand-in (LARP_STANDIN_MARK)");
        }
        mark
    })
}

/// Whether a stand-in bound for `why` (with this thread's [`MISS`]) is of `mark`'s kind.
fn standin_marked(mark: u8, why: usize) -> bool {
    match mark {
        1 => why == SW_REGISTRY && MISS.with(|m| m.get()) == MISS_REG_NO_MEMORY,
        2 => why == SW_WAITING,
        3 => why == SW_REGISTRY,
        4 => why == SW_RELEASED,
        5 => why == SW_NOT_MADE,
        _ => false,
    }
}

fn keep_shown_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = !std::env::var("LARP_KEEP_SHOWN")
            .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"));
        tracing::info!(on, "stand-in: a slot that showed a texture keeps it while its new one is not ready (LARP_KEEP_SHOWN)");
        on
    })
}

/// Since the start: slots kept by [`keep_shown_on`] whose new view the
/// registry could not make (address 0 and the rest), and whose new
/// texture waits for its host copy.
/// Then ([`HostHeap::reshows`]) the same two, for slots shown again the
/// texture they had lost.
static KEPT_MEANWHILE: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// LARP_KEEP_SHOWN: the texture each title slot showed last, for
/// [`LAST_SHOWN_SECS`] after the slot lost it (made null, or given the
/// stand-in), by the slot's CPU handle: held (a reference: its memory is not
/// another texture's while it is held, `crate::texheap`) so that the slot can
/// show it again if the title writes it a view of the same texture before
/// that has memory again ([`HostHeap::reshows`]). At most
/// `LARP_KEEP_SHOWN_MB` (default [`LAST_SHOWN_MB`]) estimated bytes, oldest
/// let go first.
struct LastShown {
    by_slot: std::collections::HashMap<u64, (ID3D12Resource, u64, u64, std::time::Instant)>,
    /// (slot, serial, when) in the order noted; entries replaced since are skipped.
    order: std::collections::VecDeque<(u64, u64, std::time::Instant)>,
    serial: u64,
}
static LAST_SHOWN: Mutex<Option<LastShown>> = Mutex::new(None);
/// [`HostHeap::reshows`], since the start: asked, nothing held for the slot,
/// held but not kin, refused (not a plain 2D view, or another format).
static RESHOW: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];
const RESHOW_ASKED: usize = 0;
const RESHOW_NONE_HELD: usize = 1;
const RESHOW_NOT_KIN: usize = 2;
const RESHOW_REFUSED: usize = 3;
thread_local! {
    /// Why this thread's last [`HostHeap::reshows`] did not show (0: not asked), for
    /// the "shown, then lost" line; taken by [`lost_check`].
    static RESHOW_WHY: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
static LAST_SHOWN_COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static LAST_SHOWN_BYTES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
const LAST_SHOWN_SECS: u64 = 15;
const LAST_SHOWN_MB: u64 = 128;

fn last_shown_cap() -> u64 {
    static CAP: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *CAP.get_or_init(|| {
        let mb = std::env::var("LARP_KEEP_SHOWN_MB").ok().and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(LAST_SHOWN_MB);
        mb.min(1 << 16) << 20
    })
}

/// About what a texture of this description takes on the card (all its levels).
fn texture_bytes_estimate(d: &D3D12_RESOURCE_DESC) -> u64 {
    // Eighths of a byte a texel, by DXGI format number.
    let eighths: u64 = match d.Format.0 {
        70..=72 | 79..=81 => 4,                 // BC1, BC4
        73..=78 | 82..=84 | 94..=99 => 8,       // BC2, BC3, BC5, BC6H, BC7
        60..=65 => 8,                           // R8
        48..=59 => 16,                          // R8G8, R16
        1..=4 => 128,                           // R32G32B32A32
        5..=8 => 96,                            // R32G32B32
        9..=22 => 64,                           // 16-bit RGBA, R32G32 and the like
        _ => 32,
    };
    let texels = d.Width.saturating_mul(u64::from(d.Height)).saturating_mul(u64::from(d.DepthOrArraySize.max(1)));
    texels.saturating_mul(eighths) / 8 * 4 / 3
}

/// Slot `slot` (a title slot's CPU handle) stopped showing `old`; `shows`: it
/// shows another texture now (nothing is held then, and what was held for it
/// is let go).
fn last_shown_note(slot: u64, old: &ID3D12Resource, shows: bool) {
    use std::sync::atomic::Ordering::Relaxed;
    if !keep_shown_on() {
        return;
    }
    if shows {
        last_shown_note_shows(slot);
        return;
    }
    // SAFETY: a live resource of ours.
    let d = unsafe { old.GetDesc() };
    if is_standin(old) || d.Dimension != windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_DIMENSION_TEXTURE2D {
        return;
    }
    let bytes = texture_bytes_estimate(&d);
    let cap = last_shown_cap();
    if bytes == 0 || bytes > cap {
        return;
    }
    let mut gone = Vec::new();
    {
        let mut guard = LAST_SHOWN.lock().unwrap_or_else(|e| e.into_inner());
        let l = guard.get_or_insert_with(|| LastShown {
            by_slot: std::collections::HashMap::new(),
            order: std::collections::VecDeque::new(),
            serial: 0,
        });
        l.serial += 1;
        let serial = l.serial;
        let now = std::time::Instant::now();
        if let Some((t, _, b, _)) = l.by_slot.insert(slot, (old.clone(), serial, bytes, now)) {
            LAST_SHOWN_BYTES.fetch_sub(b, Relaxed);
            gone.push(t);
        } else {
            LAST_SHOWN_COUNT.fetch_add(1, Relaxed);
        }
        LAST_SHOWN_BYTES.fetch_add(bytes, Relaxed);
        l.order.push_back((slot, serial, now));
        while let Some(&(s, n, when)) = l.order.front() {
            let over = LAST_SHOWN_BYTES.load(Relaxed) > cap;
            if !over && now.duration_since(when).as_secs() < LAST_SHOWN_SECS {
                break;
            }
            l.order.pop_front();
            if l.by_slot.get(&s).is_some_and(|e| e.1 == n) {
                let (t, _, b, _) = l.by_slot.remove(&s).expect("just found");
                LAST_SHOWN_BYTES.fetch_sub(b, Relaxed);
                LAST_SHOWN_COUNT.fetch_sub(1, Relaxed);
                gone.push(t);
            }
        }
    }
    for t in gone {
        crate::host::retire_release(0, t);
    }
}

/// Slot `slot` shows a texture again: what was held for it is let go.
fn last_shown_note_shows(slot: u64) {
    use std::sync::atomic::Ordering::Relaxed;
    if LAST_SHOWN_COUNT.load(Relaxed) == 0 {
        return;
    }
    let t = {
        let mut guard = LAST_SHOWN.lock().unwrap_or_else(|e| e.into_inner());
        let Some(l) = guard.as_mut() else { return };
        let Some((t, _, b, _)) = l.by_slot.remove(&slot) else { return };
        LAST_SHOWN_BYTES.fetch_sub(b, Relaxed);
        LAST_SHOWN_COUNT.fetch_sub(1, Relaxed);
        t
    };
    crate::host::retire_release(0, t);
}

/// The texture held for slot `slot`, if it lost it under [`LAST_SHOWN_SECS`] ago.
fn last_shown_take(slot: u64) -> Option<ID3D12Resource> {
    use std::sync::atomic::Ordering::Relaxed;
    if LAST_SHOWN_COUNT.load(Relaxed) == 0 {
        return None;
    }
    let mut guard = LAST_SHOWN.lock().unwrap_or_else(|e| e.into_inner());
    let l = guard.as_mut()?;
    let (t, _, b, when) = l.by_slot.remove(&slot)?;
    LAST_SHOWN_BYTES.fetch_sub(b, Relaxed);
    LAST_SHOWN_COUNT.fetch_sub(1, Relaxed);
    drop(guard);
    if when.elapsed().as_secs() >= LAST_SHOWN_SECS {
        crate::host::retire_release(0, t);
        return None;
    }
    Some(t)
}

/// [`kin_kept`] where the slot's old record has ended: the host texture it keeps,
/// `shown`, against a placed view `new` (as for two placed views: the same dimension
/// and format, and the same proportions; the host's description of each).
fn kin_kept_host(shown: &ID3D12Resource, new: &View) -> bool {
    let View::Placed(false, resource, _) = new else { return false };
    if resource[0] == 1 {
        return false;
    }
    let Some(want) = crate::resource::placed_host_desc(resource) else { return false };
    // SAFETY: a live resource of ours.
    let have = unsafe { shown.GetDesc() };
    // (A host texture made typeless for casts is of the same format family.)
    have.Dimension == want.Dimension
        && crate::resource::family(have.Format.0 as u32) == crate::resource::family(want.Format.0 as u32)
        && have.Width.saturating_mul(u64::from(want.Height)) == want.Width.saturating_mul(u64::from(have.Height))
}

/// Whether a slot that showed `old` keeps it for `new` (Darner's Kin Same,
/// Moved, Sized): two placed views of one dimension of textures of the same
/// description (any address, address 0 included), or of the same format
/// and proportions (another size of a streamed texture); two views of
/// objects of the same shape and view format.
fn kin_kept(old: &View, new: &View) -> bool {
    match (old, new) {
        (View::Placed(false, a, from), View::Placed(false, b, to)) => {
            if a[0] == 1 || b[0] == 1 || from[1] != to[1] || a[0] != b[0] {
                return false;
            }
            if a[2..13] == b[2..13] {
                return true;
            }
            let (wide, high) = ([a[4], b[4]].map(u64::from), [a[6], b[6]].map(u64::from));
            from[0] == to[0] && wide[0] * high[1] == wide[1] * high[0]
        }
        (View::Shader(x, Some(from)), View::Shader(y, Some(to))) if *x != 0 && *y != 0 => {
            from[0] == to[0]
                && from[1] == to[1]
                && (x == y || crate::resource::shape(*x as _) == crate::resource::shape(*y as _))
        }
        _ => false,
    }
}

// Slots that showed a texture and were then given the grey stand-in: the
// phone that shows its picture for a moment and then goes white. A
// diagnostic only: nothing it keeps changes what a slot shows. Every write
// of a view of a host object marks its slot ([`slot_showed`], from
// `crate::shows::wrote`, release builds too); a stand-in bound to a marked
// slot is counted once a minute by why, the view's reason and kind, and
// how long after the real texture was written. A slot the title wrote
// again with a view the host could not make counts too ("released" is the
// same view's texture gone; other reasons name the new view's kind).
// Slots are kept by a hash of
// their handle in [`ZERO_SLOTS`] places, last writer wins (counts low on a
// collision, never wrong kinds).
static LOST_SLOT: [std::sync::atomic::AtomicU64; ZERO_SLOTS] = [const { std::sync::atomic::AtomicU64::new(0) }; ZERO_SLOTS];
static LOST_AT: [std::sync::atomic::AtomicU64; ZERO_SLOTS] = [const { std::sync::atomic::AtomicU64::new(0) }; ZERO_SLOTS];
/// Per kind: times, and of them after < 0.1 s, < 1 s, < 10 s, later.
static LOST_KINDS: Mutex<Option<std::collections::HashMap<String, [u64; 5]>>> = Mutex::new(None);
const SW_NAMES: [&str; SW_COUNT] = [
    "waiting for a host copy",
    "registry",
    "structure",
    "not made",
    "released",
    "for a list",
];

/// The time of these notes, never 0: every host view made notes one, so the
/// clock is not read for it (`crate::host::coarse_ms`: a tenth of a second
/// behind at most while frames go on; the classes begin at that).
fn lost_ms() -> u64 {
    crate::host::coarse_ms() + 1
}

/// The slot at `at` was written with a view of a host object (not the
/// stand-in, not a tiny copy).
pub(crate) fn slot_showed(at: usize) {
    use std::sync::atomic::Ordering::Relaxed;
    let at = at as u64;
    if at == 0 {
        return;
    }
    let place = zero_place(at);
    LOST_AT[place].store(lost_ms(), Relaxed);
    LOST_SLOT[place].store(at, Relaxed);
}

/// The stand-in is being bound at `at` for `view` (`why`): counted if the
/// slot last showed a texture.
fn lost_check(view: &View, at: u64, why: usize) {
    use std::sync::atomic::Ordering::Relaxed;
    let reshow_why = RESHOW_WHY.with(|w| w.replace(0));
    let place = zero_place(at);
    if at == 0 || LOST_SLOT[place].load(Relaxed) != at || LOST_SLOT[place].compare_exchange(at, 0, Relaxed, Relaxed).is_err() {
        return;
    }
    let after = lost_ms().saturating_sub(LOST_AT[place].load(Relaxed));
    let miss = MISS.with(|m| m.get());
    let what = match view {
        View::Placed(false, resource, desc) => format!("placed view, {}", crate::resource::describe_placed(resource, desc)),
        // (A released object is not read: its view's own words only.)
        View::Shader(object, desc) if why != SW_RELEASED && *object != 0 => {
            let line = crate::resource::describe_object(*object as _);
            format!("view of an object, {}", line.split_once(' ').map_or(line.as_str(), |(_, rest)| rest))
        }
        View::Shader(_, Some(desc)) => format!("view of an object, view format {} dimension {}", desc[0], desc[1]),
        _ => "other view".to_string(),
    };
    let reshow = match reshow_why {
        RESHOW_NONE_HELD => "re-show: nothing held",
        RESHOW_NOT_KIN => "re-show: not the same kind",
        RESHOW_REFUSED => "re-show: refused",
        _ => "re-show: not asked",
    };
    let key = format!("{}, {}, {reshow}: {what}", SW_NAMES[why.min(SW_COUNT - 1)], MISS_NAMES[miss.min(MISS_COUNT - 1)]);
    let mut kinds = LOST_KINDS.lock().unwrap_or_else(|e| e.into_inner());
    let kinds = kinds.get_or_insert_with(std::collections::HashMap::new);
    let len = kinds.len();
    let c = match kinds.get_mut(&key) {
        Some(c) => c,
        None if len < ZERO_KINDS_MOST => kinds.entry(key).or_insert([0; 5]),
        None => kinds.entry("other kinds".to_string()).or_insert([0; 5]),
    };
    c[0] += 1;
    c[match after {
        0..100 => 1,
        100..1_000 => 2,
        1_000..10_000 => 3,
        _ => 4,
    }] += 1;
}

/// The `most` kinds lost most often, each in a line.
fn lost_lines(most: usize) -> Vec<String> {
    let kinds = LOST_KINDS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(k) = kinds.as_ref() else { return Vec::new() };
    let mut order: Vec<(&String, &[u64; 5])> = k.iter().collect();
    order.sort_by_key(|(_, c)| std::cmp::Reverse(c[0]));
    order
        .into_iter()
        .take(most)
        .map(|(name, c)| {
            format!(
                "{name}: {} times, after < 0.1 s {}, < 1 s {}, < 10 s {}, later {} (of {} kinds)",
                c[0],
                c[1],
                c[2],
                c[3],
                c[4],
                k.len()
            )
        })
        .collect()
}

/// The null kind a slot keeps once its view has ended (`HostHeap::unmake`
/// with the view gone, #905): a constant or buffer view's own
/// ([`null_kind_for`]), else the default null 2D SRV.
fn normalized_null_kind(kind: u8) -> u8 {
    match kind {
        NULL_KIND_CBV
        | NULL_KIND_BUF_SRV
        | NULL_KIND_BUF_UAV
        | NULL_KIND_BUF_UAV_RAW
        | NULL_KIND_BUF_UAV_FLOAT => kind,
        _ => NULL_KIND_DEFAULT_SRV,
    }
}

/// The null unordered buffer view of `kind`, as [`null_uav_buffer_desc`]
/// makes it for a view of that kind: typed of unsigned channels, typed of
/// float channels, or raw. `None` for the other kinds.
fn null_uav_buffer_desc_of_kind(kind: u8) -> Option<D3D12_UNORDERED_ACCESS_VIEW_DESC> {
    let typed = |format| D3D12_UNORDERED_ACCESS_VIEW_DESC {
        Format: format,
        ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
        ..Default::default()
    };
    match kind {
        NULL_KIND_BUF_UAV => Some(typed(DXGI_FORMAT_R32_UINT)),
        NULL_KIND_BUF_UAV_FLOAT => Some(typed(DXGI_FORMAT_R32_FLOAT)),
        NULL_KIND_BUF_UAV_RAW => Some(D3D12_UNORDERED_ACCESS_VIEW_DESC {
            Format: DXGI_FORMAT_R32_TYPELESS,
            ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
            Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                Buffer: D3D12_BUFFER_UAV {
                    NumElements: 1,
                    Flags: D3D12_BUFFER_UAV_FLAG_RAW,
                    ..Default::default()
                },
            },
        }),
        _ => None,
    }
}

/// Writes a null descriptor matching `kind` (CBV, buffer SRV, unordered
/// buffer view of unsigned or float channels or raw, or default 2D SRV) at
/// `at` and returns the normalized `NULL_KIND_*` written.
fn write_null_kind(kind: u8, at: D3D12_CPU_DESCRIPTOR_HANDLE) -> u8 {
    let kind = normalized_null_kind(kind);
    let Some(host) = host() else { return kind };
    if let Some(desc) = null_uav_buffer_desc_of_kind(kind) {
        // SAFETY: a slot of our heap; a null resource is allowed with a desc.
        unsafe {
            host.device.CreateUnorderedAccessView(
                None::<&ID3D12Resource>,
                None::<&ID3D12Resource>,
                Some(&desc),
                at,
            )
        };
        crate::shows::wrote(at, None, "null");
        return kind;
    }
    match kind {
        NULL_KIND_CBV => {
            let desc = D3D12_CONSTANT_BUFFER_VIEW_DESC::default();
            // SAFETY: a slot of our heap; a zero location makes a null view.
            unsafe { host.device.CreateConstantBufferView(Some(&desc), at) };
            crate::shows::wrote(at, None, "null");
        }
        NULL_KIND_BUF_SRV => null_buffer_view(at),
        _ => null_view(at),
    }
    kind
}

fn write_retired_null(kind: u8, at: D3D12_CPU_DESCRIPTOR_HANDLE) -> u8 {
    if kind & 0xf0 == NULL_TEXTURE_SRV {
        let mut words = [0; 10];
        words[1] = u32::from(kind & 0xf);
        null_like(&words, at);
        return kind;
    }
    if let Some(desc) = retired_texture_uav_desc(kind) {
        if let Some(host) = host() {
            // SAFETY: the descriptor describes the original dimension and
            // channel class, and the destination lies in the host heap.
            unsafe {
                host.device.CreateUnorderedAccessView(
                    None::<&ID3D12Resource>, None::<&ID3D12Resource>, Some(&desc), at,
                )
            };
            crate::shows::wrote(at, None, "null");
        }
        return kind;
    }
    write_null_kind(kind, at)
}

/// A null view of the kind `view` is, for a slot whose view the host
/// cannot make: unordered access (to a buffer or a 2D texture) or a shader
/// view. Writes to it are dropped, reads give zeros.
pub(super) fn null_for(view: &View, at: D3D12_CPU_DESCRIPTOR_HANDLE) {
    null_for_with_buffer(view, at, |r| crate::resource::buffer_bytes(*r as crate::object::This).is_some());
}

/// Clear a retired view using its retained host resource. The title resource
/// named by the view can already be gone when its staging slot retires.
pub(super) fn null_for_staged(view: &View, at: D3D12_CPU_DESCRIPTOR_HANDLE, resource: &ID3D12Resource) {
    null_for_with_buffer(view, at, |_| {
        // SAFETY: the staged view owns this resource until after the slot is cleared.
        unsafe { resource.GetDesc() }.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER
    });
}

fn null_for_with_buffer(
    view: &View,
    at: D3D12_CPU_DESCRIPTOR_HANDLE,
    is_buffer: impl Fn(&usize) -> bool,
) {
    let Some(host) = host() else { return };
    // Unordered views: whether a buffer, and the title's view dimension.
    let (buffer, dimension) = match view {
        View::Unordered(r, _, desc) => (
            is_buffer(r) || desc.is_some_and(|d| d[1] == 1),
            desc.map(|d| d[1]),
        ),
        View::Placed(true, resource, desc) => (resource[0] == 1, Some(desc[1])),
        // Shader views of buffers read nothing through a null buffer view:
        // a null 2D view where the shader expects a buffer is a mismatch
        // the hardware does not survive in general (GPU-based validation
        // reports it).
        View::Shader(r, desc) if is_buffer(r) || desc.is_some_and(|d| d[1] == 1) => {
            return null_buffer_view(at);
        }
        View::Placed(false, resource, _) if resource[0] == 1 => return null_buffer_view(at),
        // Textures: a null view of the title's dimension (1D, arrays, 3D,
        // cubes), not always 2D.
        View::Shader(_, Some(desc)) => return null_like(desc, at),
        View::Placed(false, _, desc) => {
            return null_like(desc[..10].try_into().unwrap_or(&[0; 10]), at);
        }
        View::Constant(..) => {
            let desc = D3D12_CONSTANT_BUFFER_VIEW_DESC::default();
            // SAFETY: a slot of our heap; a zero location makes a null view.
            unsafe { host.device.CreateConstantBufferView(Some(&desc), at) };
            return crate::shows::wrote(at, None, "null");
        }
        _ => return null_view(at),
    };
    let desc = if buffer {
        null_uav_buffer_desc(view)
    } else {
        null_uav_desc(dimension, unordered_format(view))
    };
    // SAFETY: a slot of our heap; a null resource is allowed with a desc.
    unsafe {
        host.device.CreateUnorderedAccessView(
            None::<&ID3D12Resource>,
            None::<&ID3D12Resource>,
            Some(&desc),
            at,
        )
    };
    crate::shows::wrote(at, None, "null");
}

/// How a shader takes the channels of a view's format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Channels {
    /// Float and normalized formats (`FLOAT`, `UNORM`, `SNORM`, sRGB).
    Float,
    /// `UINT`.
    Unsigned,
    /// `SINT`.
    Signed,
}

/// The channel class of a view in the title's `format`. Depth formats are
/// read as their colour formats and a typeless format as floats (as
/// `twin_uav` and `typeless_as_float` show them); a stencil plane is
/// unsigned. `None` for no format, and for block-compressed, video and
/// other formats no unordered or buffer view has.
fn channels(format: u32) -> Option<Channels> {
    Some(match crate::resource::pc_format(format) {
        // UINT, then SINT (as `view_kind`), with the stencil planes.
        3 | 7 | 12 | 17 | 22 | 25 | 30 | 36 | 42 | 47 | 50 | 57 | 62 => Channels::Unsigned,
        4 | 8 | 14 | 18 | 32 | 38 | 43 | 52 | 59 | 64 => Channels::Signed,
        // The rest of R32G32B32A32 to A8, R9G9B9E5, B5G6R5 to B8G8R8X8,
        // B4G4R4A4 and the console's 10-bit float colours.
        1..=65 | 67 | 85..=93 | 115..=117 => Channels::Float,
        _ => return None,
    })
}

/// The format the title names for unordered view `view`: its description's,
/// or the resource description's for a placed view that names none. `None`
/// where it names none.
fn unordered_format(view: &View) -> Option<u32> {
    let format = match view {
        View::Unordered(_, _, Some(desc)) => desc[0],
        View::Placed(true, resource, desc) if desc[0] == 0 => resource[8],
        View::Placed(true, _, desc) => desc[0],
        _ => 0,
    };
    (format != 0).then_some(format)
}

/// The format of the null typed unordered view (of a buffer or a texture)
/// standing for a view in the title's `format`: of float channels where
/// that format's are float or normalized, R32_UINT for every other and for
/// none. A shader's handle names its channels' class and the view under it
/// must be of that class, a null one too: GPU-based validation reports an
/// R32_UINT null under a float handle ("UAV resource format channel class
/// differs ... Component Type Expected: FLOAT/UNORM/SNORM, Component Type
/// In Descriptor: UINT"). Translated shaders read and write float and
/// normalized views through float handles; their integer handles (atomics,
/// halves) are unsigned, so a signed view's null stays unsigned. Never the
/// title's own format: the host refuses a null view in most of them
/// (typeless, depth, sRGB, formats it cannot store) and removes the device.
fn null_uav_format(format: Option<u32>) -> DXGI_FORMAT {
    match format.and_then(channels) {
        Some(Channels::Float) => DXGI_FORMAT_R32_FLOAT,
        _ => DXGI_FORMAT_R32_UINT,
    }
}

/// Whether the null unordered buffer view standing for `view` is raw: it is
/// unless `view` is typed (a format, no stride, not raw). Raw and
/// structured views are made raw on the host (`buffer_uav`) and translated
/// shaders read untyped buffers through raw handles. A view with no
/// description is taken as raw, as most buffer reads are.
fn null_uav_buffer_raw(view: &View) -> bool {
    !matches!(view_elements(view), Some((0, false, format)) if format != 0)
}

/// The null unordered buffer view standing for `view`, of the kind its own
/// view would be ([`null_uav_buffer_raw`]): GPU-based validation reports a
/// typed null under a raw handle ("UAV Dimension Expected: RawBuffer,
/// UAV Dimension In Descriptor: TypedBuffer"). A typed one has the channel
/// class of the view's format ([`null_uav_format`]).
fn null_uav_buffer_desc(view: &View) -> D3D12_UNORDERED_ACCESS_VIEW_DESC {
    if null_uav_buffer_raw(view) {
        D3D12_UNORDERED_ACCESS_VIEW_DESC {
            Format: DXGI_FORMAT_R32_TYPELESS,
            ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
            Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                Buffer: D3D12_BUFFER_UAV {
                    NumElements: 1,
                    Flags: D3D12_BUFFER_UAV_FLAG_RAW,
                    ..Default::default()
                },
            },
        }
    } else {
        D3D12_UNORDERED_ACCESS_VIEW_DESC {
            Format: null_uav_format(unordered_format(view)),
            ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
            ..Default::default()
        }
    }
}

/// A null texture UAV of the title's view dimension (1D, 1D or 2D arrays,
/// 3D), 2D if it names none: a 2D null view where the shader writes a 3D
/// texture is a mismatch GPU-based validation reports (the world's wind
/// field, CS_CopyWindFieldBeforeUpdateWithSmooth). Its channels are of the
/// class of the title's view `format` ([`null_uav_format`]), unsigned if it
/// names none.
fn null_uav_desc(dimension: Option<u32>, format: Option<u32>) -> D3D12_UNORDERED_ACCESS_VIEW_DESC {
    let mut desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
        Format: null_uav_format(format),
        ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
        ..Default::default()
    };
    match dimension.map(|d| D3D12_UAV_DIMENSION(d as i32)) {
        Some(D3D12_UAV_DIMENSION_TEXTURE1D) => {
            desc.ViewDimension = D3D12_UAV_DIMENSION_TEXTURE1D;
        }
        Some(D3D12_UAV_DIMENSION_TEXTURE1DARRAY) => {
            desc.ViewDimension = D3D12_UAV_DIMENSION_TEXTURE1DARRAY;
            desc.Anonymous.Texture1DArray = D3D12_TEX1D_ARRAY_UAV {
                ArraySize: 1,
                ..Default::default()
            };
        }
        Some(D3D12_UAV_DIMENSION_TEXTURE2DARRAY) => {
            desc.ViewDimension = D3D12_UAV_DIMENSION_TEXTURE2DARRAY;
            desc.Anonymous.Texture2DArray = D3D12_TEX2D_ARRAY_UAV {
                ArraySize: 1,
                ..Default::default()
            };
        }
        Some(D3D12_UAV_DIMENSION_TEXTURE3D) => {
            desc.ViewDimension = D3D12_UAV_DIMENSION_TEXTURE3D;
            desc.Anonymous.Texture3D = D3D12_TEX3D_UAV {
                WSize: u32::MAX,
                ..Default::default()
            };
        }
        _ => {}
    }
    desc
}

/// A buffer view that reads zeros (raw, as translated shaders mostly read
/// buffers).
fn null_buffer_view(at: D3D12_CPU_DESCRIPTOR_HANDLE) {
    let Some(host) = host() else { return };
    let desc = null_buffer_view_desc();
    // SAFETY: a slot of our heap; a null resource is allowed with a desc.
    unsafe {
        host.device
            .CreateShaderResourceView(None::<&ID3D12Resource>, Some(&desc), at)
    };
    crate::shows::wrote(at, None, "null");
}

/// [`null_buffer_view`]'s description.
fn null_buffer_view_desc() -> D3D12_SHADER_RESOURCE_VIEW_DESC {
    D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: DXGI_FORMAT_R32_TYPELESS,
        ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Buffer: D3D12_BUFFER_SRV {
                NumElements: 1,
                Flags: D3D12_BUFFER_SRV_FLAG_RAW,
                ..Default::default()
            },
        },
    }
}

/// A texture view that reads zeros with the dimension (and mip and array
/// counts) of the title's description `words`; 2D if it names none.
fn null_like(words: &[u32; 10], at: D3D12_CPU_DESCRIPTOR_HANDLE) {
    let Some(desc) = null_like_desc(words) else {
        return null_view(at);
    };
    let Some(host) = host() else { return };
    // SAFETY: a slot of our heap; a null resource is allowed with a desc.
    unsafe {
        host.device
            .CreateShaderResourceView(None::<&ID3D12Resource>, Some(&desc), at)
    };
    crate::shows::wrote(at, None, "null");
}

/// [`null_like`]'s description; `None` if `words` names no texture
/// dimension. Its channels are normalized whatever the title's format:
/// translated shaders read every texture through a float handle.
fn null_like_desc(words: &[u32; 10]) -> Option<D3D12_SHADER_RESOURCE_VIEW_DESC> {
    const TEXTURES: std::ops::RangeInclusive<u32> = 2..=10;
    if !TEXTURES.contains(&words[1]) {
        return None;
    }
    // One mip, one slice or cube, plane 0: fields a null view still checks.
    let mut w = [0u32; 10];
    w[1] = words[1];
    match words[1] {
        6 => {}
        7 => w[5] = 1,
        3 | 5 | 10 => (w[5], w[7]) = (1, 1),
        _ => w[5] = 1,
    }
    let mut desc = srv_desc(&w);
    desc.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
    desc.Shader4ComponentMapping = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
    Some(desc)
}

/// A view that reads zeros, for slots whose view the host cannot make.
/// shortcut: slots with no view at all (kind unknown) get this null 2D
/// view; null buffer views there did not stop the world's low-address
/// page faults, so they are not the cause.
pub(super) fn null_view(at: D3D12_CPU_DESCRIPTOR_HANDLE) {
    let Some(host) = host() else { return };
    let desc = null_view_desc();
    // SAFETY: a slot of our heap; a null resource is allowed with a desc.
    unsafe {
        host.device
            .CreateShaderResourceView(None::<&ID3D12Resource>, Some(&desc), at)
    };
    crate::shows::wrote(at, None, "null");
}

/// [`null_view`]'s description.
fn null_view_desc() -> D3D12_SHADER_RESOURCE_VIEW_DESC {
    D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV {
                MipLevels: 1,
                ..Default::default()
            },
        },
    }
}

fn remove_gpu_range(gpu: u64) {
    GPU_RANGES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|&(entry_gpu, _, _, _)| entry_gpu != gpu);
}

impl Drop for HostHeap {
    fn drop(&mut self) {
        crate::memory::forget_heap(self);
        remove_gpu_range(self.gpu);
    }
}


/// Marks the dynamic slots `at..at + n` (from `base` on in `kept`) free
/// and returns what they kept, for the caller to retire; `given` is told,
/// under `next`'s lock, how many of them were taken.
///
/// A list's slots keep nothing (the list holds what they show): what
/// another user of the slots kept goes here, not when the slot is next
/// written. It is taken while the slots still read taken and `next` is
/// held: once they read free, another taker may get them and keep its own
/// resources there, which a later take here would retire from under it.
/// Only slots that were taken are emptied.
fn keep_slot<T>(
    kept: &[Mutex<Option<T>>],
    dynamic_kept: &std::sync::atomic::AtomicUsize,
    dynamic_base: u32,
    index: u32,
    resource: Option<T>,
) -> Option<T> {
    let slot = kept.get(index as usize)?;
    let has_new = resource.is_some();
    let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
    let old = std::mem::replace(&mut *guard, resource);
    if index >= dynamic_base {
        match (old.is_some(), has_new) {
            (false, true) => {
                dynamic_kept.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            }
            (true, false) => {
                dynamic_kept.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
            }
            _ => {}
        }
    }
    drop(guard);
    old
}

fn keep_shown_slot<T: Clone>(
    kept: &[Mutex<Option<T>>],
    dynamic_kept: &std::sync::atomic::AtomicUsize,
    dynamic_base: u32,
    index: u32,
    resource: &T,
    same: impl Fn(&T, &T) -> bool,
) -> Option<T> {
    let slot = kept.get(index as usize)?;
    let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
    if guard.as_ref().is_some_and(|k| same(k, resource)) {
        return None;
    }
    let old = guard.replace(resource.clone());
    if index >= dynamic_base && old.is_none() {
        dynamic_kept.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    }
    drop(guard);
    old
}

fn release_dynamic_slots<T>(
    next: &Mutex<(u32, Vec<u64>)>,
    kept: &[Mutex<Option<T>>],
    dynamic_kept: &std::sync::atomic::AtomicUsize,
    dynamic_base: u32,
    dynamic: u32,
    at: u32,
    n: u32,
    given: impl FnOnce(u32),
) -> Vec<T> {
    let kept_slice = if dynamic_kept.load(std::sync::atomic::Ordering::Acquire) != 0 {
        kept
    } else {
        &[]
    };
    let old = give_back(next, kept_slice, dynamic_base, dynamic, at, n, given);
    if !old.is_empty() {
        dynamic_kept.fetch_sub(old.len(), std::sync::atomic::Ordering::AcqRel);
    }
    old
}

fn give_back<T>(
    next: &Mutex<(u32, Vec<u64>)>,
    kept: &[Mutex<Option<T>>],
    base: u32,
    dynamic: u32,
    at: u32,
    n: u32,
    given: impl FnOnce(u32),
) -> Vec<T> {
    let mut old = Vec::new();
    let mut guard = next.lock().unwrap_or_else(|e| e.into_inner());
    let end = at.saturating_add(n).min(dynamic) as usize;
    if let Some(len) = end.checked_sub(at as usize) {
        for i in at as usize..end {
            if guard.1[i >> 6] & (1u64 << (i & 63)) == 0 {
                continue;
            }
            let index = (base as usize).saturating_add(i);
            if let Some(slot) = kept.get(index)
                && let Some(resource) = slot.lock().unwrap_or_else(|e| e.into_inner()).take()
            {
                old.push(resource);
            }
        }
        // All old resources are detached before a slot becomes available.
        // The taker holds this same lock when it claims a run.
        let count = set_run(&mut guard.1, at as usize, len, false);
        given(count);
    }
    drop(guard);
    old
}

/// Flushes the CPU's write-combining buffers and enforces global store order
/// across write-combined GPU tables (`strides` / `t255`, `shifts` / `t253`,
/// and shader-visible descriptor heap memory).
///
/// On x86_64, `compiler_fence(Release)` emits no hardware instruction and
/// write-combined stores may flush out of program order; `SFENCE` drains every
/// prior store (including WC buffers) before any store after it becomes
/// globally visible to the GPU (Intel SDM Vol. 3A §11.3 / AMD APM Vol. 2 §7.4).
#[inline]
fn wc_store_fence() {
    #[cfg(target_arch = "x86_64")]
    // SAFETY: `SFENCE` (SSE) is architecturally guaranteed on x86_64 and has
    // no memory safety preconditions.
    unsafe {
        std::arch::x86_64::_mm_sfence();
    }
    #[cfg(target_arch = "x86")]
    {
        #[cfg(target_feature = "sse")]
        // SAFETY: `SFENCE` is enabled via `target_feature = "sse"`.
        unsafe {
            std::arch::x86::_mm_sfence();
        }
        #[cfg(not(target_feature = "sse"))]
        std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "x86")))]
    std::sync::atomic::fence(std::sync::atomic::Ordering::Release);
}

/// Orders write-combined `t255` (`strides`) updates against descriptor-heap
/// and `t253` (`shifts`) updates for a slot transition:
///
/// - **Unpublish (`publishes_stride == false`)**: clear `t255` to `0`, flush
///   WC buffers (`flush_wc`) if a WC store occurred, then overwrite the
///   descriptor and `t253` shift.
/// - **Publish (`publishes_stride == true`)**: write the descriptor and `t253`
///   shift, flush WC buffers (`flush_wc`), then write the non-zero stride or
///   `SLOT_STRIDE_CBV` gate into `t255`.
///
/// Because `strides` and `shifts` live in write-combined upload memory (and
/// shader-visible descriptor heaps may as well), `flush_wc` must be a hardware
/// WC store fence (`wc_store_fence`), not a compiler-only barrier.
fn publish_slot_transition(
    publishes_stride: bool,
    write_stride: impl FnOnce() -> bool,
    flush_wc: impl FnOnce(),
    write_descriptor_and_shift: impl FnOnce(),
) {
    if !publishes_stride {
        if write_stride() {
            flush_wc();
        }
        write_descriptor_and_shift();
    } else {
        write_descriptor_and_shift();
        flush_wc();
        let _ = write_stride();
    }
}

/// Dword written to `t255` (`SLOT_STRIDES`) for a slot holding `view` (whose
/// buffer element stride, if any, is `stride`): buffer views carry `stride |
/// view_kind`, constant buffer views carry [`larp_shader::emit::SLOT_STRIDE_CBV`],
/// and non-buffer / texture / null slots carry `0`.
fn stride_table_word(view: Option<&View>, stride: Option<u32>) -> u32 {
    match (stride, view) {
        (Some(s), Some(v)) => s | view_kind(v),
        (Some(s), None) => s,
        (None, Some(View::Constant(..))) => larp_shader::emit::SLOT_STRIDE_CBV,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn normalized_null_kind_preserves_cbv_and_buffer_view_types() {
        assert_eq!(normalized_null_kind(NULL_KIND_CBV), NULL_KIND_CBV);
        assert_eq!(normalized_null_kind(NULL_KIND_BUF_SRV), NULL_KIND_BUF_SRV);
        assert_eq!(normalized_null_kind(NULL_KIND_BUF_UAV), NULL_KIND_BUF_UAV);
        assert_eq!(normalized_null_kind(NULL_KIND_DEFAULT_SRV), NULL_KIND_DEFAULT_SRV);
        assert_eq!(normalized_null_kind(NULL_KIND_OTHER), NULL_KIND_DEFAULT_SRV);
        assert_eq!(normalized_null_kind(NULL_KIND_BUF_UAV_RAW), NULL_KIND_BUF_UAV_RAW);
        assert_eq!(normalized_null_kind(NULL_KIND_BUF_UAV_FLOAT), NULL_KIND_BUF_UAV_FLOAT);
    }

    /// A swept slot's null unordered buffer view is the one `null_for` makes
    /// for a view of its kind: raw, typed of float channels or typed of
    /// unsigned channels (dfd23d1).
    #[test]
    fn swept_null_uav_is_null_for_of_every_buffer_view_kind() {
        for format in 0..=300 {
            for (stride, flags) in [(0, 0), (0, 1), (16, 0)] {
                let view = View::Unordered(0, 0, Some([format, 1, 0, 0, 64, stride, 0, 0, flags, 0]));
                let at = format!("format {format}, stride {stride}, flags {flags}");
                let want = null_uav_buffer_desc(&view);
                let got = null_uav_buffer_desc_of_kind(normalized_null_kind(null_kind_for(&view)))
                    .unwrap_or_else(|| panic!("no unordered buffer null kept: {at}"));
                assert_eq!(got.Format, want.Format, "{at}");
                assert_eq!(got.ViewDimension, want.ViewDimension, "{at}");
                // SAFETY: both are buffer views (`D3D12_UAV_DIMENSION_BUFFER`).
                let (g, w) = unsafe { (got.Anonymous.Buffer, want.Anonymous.Buffer) };
                assert_eq!(
                    (g.FirstElement, g.NumElements, g.StructureByteStride, g.CounterOffsetInBytes, g.Flags),
                    (w.FirstElement, w.NumElements, w.StructureByteStride, w.CounterOffsetInBytes, w.Flags),
                    "{at}"
                );
            }
        }
        for kind in [NULL_KIND_OTHER, NULL_KIND_CBV, NULL_KIND_BUF_SRV, NULL_KIND_DEFAULT_SRV] {
            assert!(null_uav_buffer_desc_of_kind(kind).is_none(), "kind {kind}");
        }
    }

    #[test]
    fn typed_views_reach_the_ray_tile_lists_overflow_within_their_copy() {
        // The fog's two-class ray-tile list: 7200 R32 entries, 80 written past them.
        let count = with_slack(7200, 4);
        assert!(count >= 7280);
        // Still bounded by the host copy: a 64 KiB owned copy, and a copy of the view's size.
        assert_eq!(elements_inside(0, count, 4, 1 << 16), count);
        assert_eq!(elements_inside(0, count, 4, 28800), 7200);
        // An empty view stays empty.
        assert_eq!(with_slack(0, 4), 0);
    }

    #[test]
    fn only_a_view_the_title_made_empty_has_no_elements_on_the_host() {
        // The world-entry view of our logs and #2297: raw, 0 elements, well
        // inside its 182452224-byte host copy.
        let (first, count) = (10891968, 0);
        assert_eq!(raw_window(0, first, count, 4), Some((first, 0, 0)));
        assert_eq!(elements_inside(first, count, 4, 182452224), 0);
        assert_eq!(
            refusal(DXGI_FORMAT_R32_TYPELESS, first, count, true, 4, 182452224),
            buffer_null::NO_ELEMENTS
        );
        // Clipping to the copy never makes a view empty: one past the end
        // keeps the title's count (and is refused as past the end).
        assert_eq!(elements_inside(182452224 / 4, 16, 4, 182452224), 16);
        assert_eq!(elements_inside(182452224 / 4 - 1, 16, 4, 182452224), 1);
    }

    #[test]
    fn publish_slot_transition_orders_wc_fence_around_stride_and_descriptor_writes() {
        use std::cell::RefCell;

        // 1. Publishing a buffer or CBV view: descriptor+shift -> WC fence -> t255 write.
        let publish_log = RefCell::new(Vec::new());
        publish_slot_transition(
            true,
            || {
                publish_log.borrow_mut().push("t255_write");
                true
            },
            || {
                wc_store_fence();
                publish_log.borrow_mut().push("wc_fence");
            },
            || publish_log.borrow_mut().push("descriptor_and_shift"),
        );
        assert_eq!(
            *publish_log.borrow(),
            ["descriptor_and_shift", "wc_fence", "t255_write"],
            "publishing non-zero t255 must happen strictly after descriptor/shift and WC fence"
        );

        // 2. Unpublishing a previously non-zero slot: t255 clear -> WC fence -> descriptor+shift.
        let unpublish_log = RefCell::new(Vec::new());
        publish_slot_transition(
            false,
            || {
                unpublish_log.borrow_mut().push("t255_clear");
                true
            },
            || {
                wc_store_fence();
                unpublish_log.borrow_mut().push("wc_fence");
            },
            || unpublish_log.borrow_mut().push("descriptor_and_shift"),
        );
        assert_eq!(
            *unpublish_log.borrow(),
            ["t255_clear", "wc_fence", "descriptor_and_shift"],
            "clearing non-zero t255 must flush WC buffers before overwriting descriptor/shift"
        );

        // 3. Unpublishing a slot whose t255 was already 0 skips the redundant WC fence.
        let noop_log = RefCell::new(Vec::new());
        publish_slot_transition(
            false,
            || {
                noop_log.borrow_mut().push("t255_noop");
                false
            },
            || noop_log.borrow_mut().push("wc_fence"),
            || noop_log.borrow_mut().push("descriptor_and_shift"),
        );
        assert_eq!(
            *noop_log.borrow(),
            ["t255_noop", "descriptor_and_shift"],
            "unchanged t255 == 0 should not emit a redundant WC fence"
        );
    }

    #[test]
    fn stride_table_word_distinguishes_buffers_cbvs_and_null_or_textures() {
        use larp_shader::emit::{SLOT_STRIDE_CBV, VIEW_INTEGER, VIEW_SIGNED, VIEW_STRIDE_BITS};
        let raw_srv = View::Shader(0, Some([39, 1, 0x1688, 0, 0, 0, 64, 0, 1, 0]));
        let struct_srv = View::Shader(0, Some([0, 1, 0x1688, 0, 0, 0, 64, 16, 0, 0]));
        let sint_uav = View::Unordered(0, 0, Some([59, 1, 0, 0, 64, 0, 0, 0, 0, 0]));
        let tex2d = View::Shader(0, Some([28, 4, 0x1688, 0, 1, 0, 0, 0, 0, 0]));
        let cbv = View::Constant(0x1000, 256);

        assert_eq!(stride_table_word(None, None), 0, "null/empty slot");
        assert_eq!(stride_table_word(Some(&tex2d), view_stride(&tex2d)), 0, "Texture2D slot");
        assert_eq!(
            stride_table_word(Some(&cbv), view_stride(&cbv)),
            SLOT_STRIDE_CBV,
            "CBV slot carries SLOT_STRIDE_CBV sentinel"
        );
        let raw_w = stride_table_word(Some(&raw_srv), view_stride(&raw_srv));
        assert_eq!(raw_w, 1);
        assert_ne!(raw_w & VIEW_STRIDE_BITS, SLOT_STRIDE_CBV);
        let struct_w = stride_table_word(Some(&struct_srv), view_stride(&struct_srv));
        assert_eq!(struct_w, 16);
        assert_ne!(struct_w & VIEW_STRIDE_BITS, SLOT_STRIDE_CBV);
        let sint_w = stride_table_word(Some(&sint_uav), view_stride(&sint_uav));
        assert_eq!(sint_w, 2 | VIEW_INTEGER | VIEW_SIGNED);
        assert_ne!(sint_w & VIEW_STRIDE_BITS, SLOT_STRIDE_CBV);
    }

    /// Regression test for reused `VIEWS` table indices: when `descriptor::forget`
    /// frees table index `i` (recording only `i` in `ENDED`) and a new live view
    /// reuses `i` with a newer generation before the next sweep, `take_ended_candidates`
    /// must return only the ended generation and keep the live `(slot, new_key)`
    /// intact in `by_table_entry`.
    #[test]
    fn take_ended_candidates_preserves_live_view_reusing_freed_table_index() {
        let map = std::sync::Mutex::new(std::collections::HashMap::<u32, Vec<(u32, u64)>>::new());
        let entry = 42u32;
        let old_key = (1u64 << 32) | u64::from(entry);
        let live_key = (2u64 << 32) | u64::from(entry);
        map.lock().unwrap().insert(entry, vec![(100, old_key), (200, live_key)]);

        let ended = HostHeap::take_ended_candidates(&map, Some(&[entry]), |tracked| {
            // Simulate `VIEWS.list[42].1 == 2` (gen 1 ended, gen 2 is live).
            tracked
                .iter()
                .filter(|&&(_, i, gen_)| !(i == entry && gen_ == 2))
                .map(|&(slot, i, gen_)| (slot, (u64::from(gen_) << 32) | u64::from(i)))
                .collect()
        });

        assert_eq!(ended, vec![(100, old_key)]);
        assert_eq!(map.lock().unwrap().get(&entry), Some(&vec![(200, live_key)]));
    }

    #[test]
    fn wrapped_ended_scan_preserves_ownerless_descriptors() {
        let map = Mutex::new(std::collections::HashMap::<u32, Vec<(u32, u64)>>::new());
        let owned_key = (1u64 << 32) | 10;
        let ownerless_key = (1u64 << 32) | 20;
        HostHeap::update_reverse_index(&map, 1, 0, HostHeap::tracked_reverse_key(owned_key, true));
        HostHeap::update_reverse_index(&map, 2, 0, HostHeap::tracked_reverse_key(ownerless_key, false));
        // Wrapped `ENDED` log (`None`), both entries evicted from `VIEWS`.
        let ended = HostHeap::take_ended_candidates(&map, None, |tracked| {
            tracked
                .iter()
                .map(|&(slot, i, gen_)| (slot, (u64::from(gen_) << 32) | u64::from(i)))
                .collect()
        });
        assert_eq!(ended, vec![(1, owned_key)]);
        assert!(map.lock().unwrap().is_empty());
    }

    #[test]
    fn update_reverse_index_keeps_single_entry_per_slot_across_repeated_rebinds() {
        let map = Mutex::new(std::collections::HashMap::<u32, Vec<(u32, u64)>>::new());
        let slot = 77u32;
        let mut prev = 0u64;
        for step in 1u32..=128 {
            let next = (1u64 << 32) | u64::from(step);
            HostHeap::update_reverse_index(&map, slot, prev, next);
            prev = next;
        }
        // Repeated rebinds of the same slot must leave only the latest mapping.
        let guard = map.lock().unwrap();
        assert_eq!(guard.len(), 1);
        assert_eq!(guard.get(&128), Some(&vec![(slot, (1u64 << 32) | 128)]));
        drop(guard);

        // Unmaking the slot removes the last remaining mapping cleanly.
        HostHeap::update_reverse_index(&map, slot, prev, 0);
        assert!(map.lock().unwrap().is_empty());
    }

    #[test]
    fn deferred_ended_candidates_retry_without_new_ended_activity() {
        let map = Mutex::new(std::collections::HashMap::<u32, Vec<(u32, u64)>>::new());
        let deferred = Mutex::new(Vec::new());
        let entry = 9u32;
        let ended_key = (1u64 << 32) | u64::from(entry);
        map.lock().unwrap().insert(entry, vec![(55, ended_key)]);

        // First sweep: `entry` is in `ENDED`, but `linger_over` refuses it -> deferred.
        let newly = HostHeap::take_ended_candidates(&map, Some(&[entry, entry]), |tracked| {
            // Duplicate `entry` in `ENDED` must only surface the bucket once.
            assert_eq!(tracked.len(), 1);
            vec![(55, ended_key)]
        });
        assert!(map.lock().unwrap().is_empty());
        let (unmade1, has_def1) = HostHeap::process_ended_candidates(&deferred, newly, |_, _| Some(false));
        assert_eq!(unmade1, 0);
        assert!(has_def1);

        // Second sweep with NO new `ENDED` entries (`Some(&[])`): deferred candidate retries and succeeds.
        let newly2 = HostHeap::take_ended_candidates(&map, Some(&[]), |_| unreachable!());
        let mut unmade_slots = Vec::new();
        let (unmade2, has_def2) = HostHeap::process_ended_candidates(&deferred, newly2, |slot, key| {
            unmade_slots.push((slot, key));
            Some(true)
        });
        assert_eq!(unmade2, 1);
        assert!(!has_def2);
        assert_eq!(unmade_slots, vec![(55, ended_key)]);
    }

    #[test]
    fn dynamic_slot_refusals_warn_first_and_every_1024th() {
        assert!(dynamic_refusal_due(1));
        assert!(!dynamic_refusal_due(2));
        assert!(!dynamic_refusal_due(1023));
        assert!(dynamic_refusal_due(1024));
        assert!(!dynamic_refusal_due(1025));
        assert!(dynamic_refusal_due(2048));
    }

    /// Typed buffer views of integer formats are marked in the table of
    /// strides; float, normalized, raw and structured ones are not, and the
    /// mark leaves the stride as it was. (After cool_fox 9a6c829d6.)
    #[test]
    fn integer_typed_buffer_views_are_marked_in_the_table_of_strides() {
        use larp_shader::emit::{VIEW_INTEGER, VIEW_SIGNED, VIEW_STRIDE_BITS};
        // Format, dimension (buffer), first element, count, stride, counter, flags.
        let uav = |format, stride, flags| View::Unordered(0, 0, Some([format, 1, 0, 0, 64, stride, 0, 0, flags, 0]));
        let srv = |format| View::Shader(0, Some([format, 1, 0x1688, 0, 0, 0, 64, 0, 0, 0]));
        assert_eq!(view_kind(&uav(12, 0, 0)), VIEW_INTEGER, "R16G16B16A16_UINT");
        assert_eq!(view_kind(&uav(57, 0, 0)), VIEW_INTEGER, "R16_UINT");
        assert_eq!(view_kind(&uav(59, 0, 0)), VIEW_INTEGER | VIEW_SIGNED, "R16_SINT");
        assert_eq!(view_kind(&uav(10, 0, 0)), 0, "R16G16B16A16_FLOAT");
        assert_eq!(view_kind(&uav(58, 0, 0)), 0, "R16_SNORM");
        assert_eq!(view_kind(&uav(39, 0, 1)), 0, "raw");
        assert_eq!(view_kind(&uav(0, 16, 0)), 0, "structured");
        assert_eq!(view_kind(&View::Constant(0, 256)), 0, "constant");
        assert_eq!(view_stride(&uav(12, 0, 0)), Some(8));
        assert_eq!(view_kind(&srv(12)), VIEW_INTEGER, "an SRV of R16G16B16A16_UINT");
        assert_eq!(view_stride(&srv(12)), Some(8));
        // What a shader reads of the stride.
        let word = view_stride(&uav(59, 0, 0)).unwrap_or(0) | view_kind(&uav(59, 0, 0));
        assert_eq!(word & VIEW_STRIDE_BITS, 2, "R16_SINT's stride under the marks");
        assert_eq!(VIEW_STRIDE_BITS & (VIEW_INTEGER | VIEW_SIGNED), 0);
    }

    /// A null unordered buffer view is of the kind the view it stands for
    /// would have been made: raw for a raw or structured view (made raw on
    /// the host, and read through raw handles), typed for a typed one. A
    /// typed null under a raw handle is what GPU-based validation reports
    /// as "UAV Dimension Expected: RawBuffer, In Descriptor: TypedBuffer".
    #[test]
    fn a_null_unordered_buffer_view_is_raw_where_its_view_is() {
        // Format, dimension (buffer), first element, count, stride, counter, flags.
        let uav = |format, stride, flags| View::Unordered(0, 0, Some([format, 1, 0, 0, 64, stride, 0, 0, flags, 0]));
        let placed = |format, stride, flags| {
            let mut d = [0u32; 16];
            d[..10].copy_from_slice(&[format, 1, 0, 0, 64, stride, 0, 0, flags, 0]);
            let mut resource = [0u32; 14];
            resource[0] = 1;
            View::Placed(true, resource, d)
        };
        let is_raw = |d: D3D12_UNORDERED_ACCESS_VIEW_DESC| {
            assert_eq!(d.ViewDimension, D3D12_UAV_DIMENSION_BUFFER);
            // SAFETY: a buffer view's union member.
            let b = unsafe { d.Anonymous.Buffer };
            let raw = b.Flags.0 & D3D12_BUFFER_UAV_FLAG_RAW.0 != 0;
            if raw {
                assert_eq!(d.Format, DXGI_FORMAT_R32_TYPELESS, "a raw view is R32_TYPELESS");
                assert!(b.NumElements > 0);
            } else {
                assert_ne!(d.Format, DXGI_FORMAT_UNKNOWN, "a typed view has a format");
            }
            raw
        };
        assert!(is_raw(null_uav_buffer_desc(&uav(39, 0, 1))), "raw (R32_TYPELESS, RAW)");
        assert!(is_raw(null_uav_buffer_desc(&uav(0, 16, 0))), "structured");
        assert!(is_raw(null_uav_buffer_desc(&placed(39, 0, 1))), "placed raw");
        assert!(is_raw(null_uav_buffer_desc(&placed(0, 8, 0))), "placed structured");
        assert!(!is_raw(null_uav_buffer_desc(&uav(42, 0, 0))), "typed R32_UINT");
        assert!(!is_raw(null_uav_buffer_desc(&uav(2, 0, 0))), "typed R32G32B32A32_FLOAT");
        // The slot's null kind tells raw and typed apart, so a slot holding
        // one is made again when the title writes the other there.
        assert_ne!(null_kind_for(&uav(39, 0, 1)), null_kind_for(&uav(42, 0, 0)));
        assert_eq!(null_kind_for(&uav(0, 16, 0)), null_kind_for(&uav(39, 0, 1)));
        assert_eq!(null_kind_for(&uav(12, 0, 0)), null_kind_for(&uav(42, 0, 0)));
        // A view with no description (`View::Unordered(.., None)` over a
        // buffer) is taken as raw, its null and its slot's null kind both.
        let bare = View::Unordered(0, 0, None);
        assert!(is_raw(null_uav_buffer_desc(&bare)), "no description");
        assert_eq!(null_kind_buf_uav(&bare), NULL_KIND_BUF_UAV_RAW);
        assert_eq!(null_kind_buf_uav(&uav(39, 0, 1)), NULL_KIND_BUF_UAV_RAW);
        assert_eq!(null_kind_buf_uav(&uav(42, 0, 0)), NULL_KIND_BUF_UAV);
    }

    /// An unordered view of the title's: format, dimension, then zeros (a
    /// typed buffer view, or a texture view of mip 0).
    fn unordered(format: u32, dimension: u32) -> View {
        View::Unordered(0, 0, Some([format, dimension, 0, 0, 0, 0, 0, 0, 0, 0]))
    }

    /// The null unordered view standing for `view`, as `null_for` makes it.
    fn null_unordered(view: &View) -> D3D12_UNORDERED_ACCESS_VIEW_DESC {
        let (buffer, dimension) = match view {
            View::Unordered(_, _, desc) => (desc.is_some_and(|d| d[1] == 1), desc.map(|d| d[1])),
            View::Placed(true, resource, desc) => (resource[0] == 1, Some(desc[1])),
            _ => panic!("not an unordered view"),
        };
        if buffer { null_uav_buffer_desc(view) } else { null_uav_desc(dimension, unordered_format(view)) }
    }

    /// An unordered view's description as dwords, without the last, which
    /// no member of its union reaches.
    fn words(desc: &D3D12_UNORDERED_ACCESS_VIEW_DESC) -> [u32; 9] {
        let mut words = [0; 9];
        words.copy_from_slice(&view_words(desc)[..9]);
        words
    }

    /// The raw null unordered buffer view: R32_TYPELESS, a buffer, one
    /// element, raw.
    const RAW_NULL: [u32; 9] = [39, 1, 0, 0, 1, 0, 0, 0, 1];

    /// The channel class of each view format: float for the float,
    /// normalized, depth and typeless ones, unsigned and signed for the
    /// integer ones, none for no format and for the formats no unordered
    /// view has (block-compressed, video, numbers that are no format).
    #[test]
    fn a_view_format_has_the_channel_class_shaders_take_it_in() {
        use Channels::{Float, Signed, Unsigned};
        use larp_shader::emit::{VIEW_INTEGER, VIEW_SIGNED};
        let all = |formats: &[u32], class| {
            for &f in formats {
                assert_eq!(channels(f), class, "format {f}");
            }
        };
        // FLOAT: R32G32B32A32, R32G32B32, R16G16B16A16, R32G32, R11G11B10,
        // R16G16, R32, R16, R9G9B9E5, the console's 10-bit float colours.
        all(&[2, 6, 10, 16, 26, 34, 41, 54, 67, 116, 117], Some(Float));
        // UNORM: R16G16B16A16, R10G10B10A2, R8G8B8A8, R16G16, R8G8, R16, R8,
        // A8, B5G6R5, B5G5R5A1, B8G8R8A8, B8G8R8X8, B4G4R4A4.
        all(&[11, 24, 28, 35, 49, 56, 61, 65, 85, 86, 87, 88, 115], Some(Float));
        // SNORM, then sRGB.
        all(&[13, 31, 37, 51, 58, 63], Some(Float));
        all(&[29, 91, 93], Some(Float));
        // UINT, then SINT.
        all(&[3, 7, 12, 17, 25, 30, 36, 42, 50, 57, 62], Some(Unsigned));
        all(&[4, 8, 14, 18, 32, 38, 43, 52, 59, 64], Some(Signed));
        // Depth, as the colour a shader reads it as (D32_FLOAT_S8X24_UINT,
        // R32_FLOAT_X8X24, D32_FLOAT, D24_UNORM_S8_UINT, R24_UNORM_X8,
        // D16_UNORM, the console's D16_UNORM_S8_UINT and R16_UNORM_X8);
        // the stencil planes (X32_G8X24_UINT, X24_G8_UINT, the console's
        // X16_G8_UINT).
        all(&[20, 21, 40, 45, 46, 55, 118, 119], Some(Float));
        all(&[22, 47, 120], Some(Unsigned));
        // Typeless: read as floats.
        all(&[1, 5, 9, 15, 19, 23, 27, 33, 39, 44, 48, 53, 60, 90, 92], Some(Float));
        // None, R1, the packed 4:2:2 pair, block-compressed (BC1 to BC5,
        // BC6H, BC7), video, and numbers past the formats.
        all(&[0, 66, 68, 69], None);
        all(&(70..=84).chain(94..=114).chain(121..=300).collect::<Vec<_>>(), None);
        // The integer formats are those the table of strides marks, but for
        // the stencil planes, which no buffer view has.
        for f in (0..=255).filter(|f| ![22, 47, 120].contains(f)) {
            let marks = match channels(f) {
                Some(Unsigned) => VIEW_INTEGER,
                Some(Signed) => VIEW_INTEGER | VIEW_SIGNED,
                _ => 0,
            };
            assert_eq!(view_kind(&unordered(f, 1)), marks, "format {f}");
        }
    }

    /// The null standing for an unordered view has the dimension of the
    /// view and channels of its format's class, for a typed buffer view and
    /// for a texture view of every dimension (1D, 1D array, 2D, 2D array,
    /// 3D): float where the view's are float or normalized, unsigned where
    /// they are integers. Nothing else of the description moves with the
    /// format.
    #[test]
    fn a_null_unordered_view_has_the_dimension_and_channel_class_of_its_view() {
        // The description's words past the format, by dimension: a typed
        // buffer of no elements; one slice of an array; every slice of a 3D
        // texture.
        let rest = |dimension: u32| -> [u32; 8] {
            match dimension {
                3 | 5 => [dimension, 0, 0, 1, 0, 0, 0, 0],
                8 => [dimension, 0, 0, u32::MAX, 0, 0, 0, 0],
                _ => [dimension, 0, 0, 0, 0, 0, 0, 0],
            }
        };
        for dimension in [1, 2, 3, 4, 5, 8] {
            // R16G16B16A16_FLOAT, R11G11B10_FLOAT, R8G8B8A8_UNORM, sRGB,
            // R16_SNORM, B5G5R5A1_UNORM, D32_FLOAT, R32_TYPELESS (not raw),
            // R8G8B8A8_TYPELESS: R32_FLOAT. R32_UINT, R16G16B16A16_UINT,
            // R8_UINT, a stencil plane, and the signed R32_SINT and
            // R16G16B16A16_SINT (no handle is signed): R32_UINT.
            let float = [10, 26, 28, 29, 58, 86, 40, 39, 27].map(|f| (f, DXGI_FORMAT_R32_FLOAT));
            let unsigned = [42, 12, 62, 47, 43, 14].map(|f| (f, DXGI_FORMAT_R32_UINT));
            for (format, null) in float.into_iter().chain(unsigned) {
                let desc = null_unordered(&unordered(format, dimension));
                assert_eq!(desc.Format, null, "format {format}, dimension {dimension}");
                assert_eq!(words(&desc)[1..], rest(dimension), "format {format}, dimension {dimension}");
            }
        }
        // A view the title placed: its description's format, or the
        // resource description's where it names none.
        let placed = |resource_dimension: u32, resource_format: u32, format: u32, dimension: u32| {
            let mut resource = [0u32; 14];
            (resource[0], resource[8]) = (resource_dimension, resource_format);
            let mut desc = [0u32; 16];
            (desc[0], desc[1]) = (format, dimension);
            View::Placed(true, resource, desc)
        };
        // (Resource dimensions: 1 a buffer, 3 a 2D texture, 4 a 3D one.)
        let (float, unsigned) = (DXGI_FORMAT_R32_FLOAT, DXGI_FORMAT_R32_UINT);
        assert_eq!(null_unordered(&placed(3, 10, 0, 4)).Format, float, "the resource's R16G16B16A16_FLOAT");
        assert_eq!(null_unordered(&placed(3, 10, 42, 4)).Format, unsigned, "the view's R32_UINT");
        assert_eq!(null_unordered(&placed(4, 42, 10, 8)).Format, float, "the view's R16G16B16A16_FLOAT");
        assert_eq!(null_unordered(&placed(4, 42, 10, 8)).ViewDimension, D3D12_UAV_DIMENSION_TEXTURE3D);
        assert_eq!(null_unordered(&placed(1, 0, 2, 1)).Format, float, "a typed buffer view, R32G32B32A32_FLOAT");
        assert_eq!(null_unordered(&placed(1, 0, 2, 1)).ViewDimension, D3D12_UAV_DIMENSION_BUFFER);
    }

    /// Where the title's view names no format, or one of no known class,
    /// the null is the one made before the class was looked at: R32_UINT in
    /// the view's dimension, 2D if it names none, and a raw buffer view for
    /// a buffer view with no description.
    #[test]
    fn a_null_unordered_view_of_no_known_channel_class_is_unsigned_as_before() {
        const R32_UINT: u32 = 42;
        // No description: of a texture, of a buffer.
        assert_eq!(unordered_format(&View::Unordered(0, 0, None)), None);
        assert_eq!(words(&null_uav_desc(None, None)), [R32_UINT, 4, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(words(&null_uav_buffer_desc(&View::Unordered(0, 0, None))), RAW_NULL);
        // A description that names no format, in every dimension.
        assert_eq!(words(&null_unordered(&unordered(0, 2))), [R32_UINT, 2, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(words(&null_unordered(&unordered(0, 3))), [R32_UINT, 3, 0, 0, 1, 0, 0, 0, 0]);
        assert_eq!(words(&null_unordered(&unordered(0, 4))), [R32_UINT, 4, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(words(&null_unordered(&unordered(0, 5))), [R32_UINT, 5, 0, 0, 1, 0, 0, 0, 0]);
        assert_eq!(words(&null_unordered(&unordered(0, 8))), [R32_UINT, 8, 0, 0, u32::MAX, 0, 0, 0, 0]);
        // A dimension that is none of a texture's: 2D.
        assert_eq!(words(&null_unordered(&unordered(0, 0))), [R32_UINT, 4, 0, 0, 0, 0, 0, 0, 0]);
        // Block-compressed (BC1, BC3, BC6H, BC7), video (NV12) and numbers
        // that are no format: no class, the unsigned null.
        for format in [71, 77, 95, 98, 103, 200, u32::MAX] {
            for dimension in [1, 2, 3, 4, 5, 8] {
                let desc = null_unordered(&unordered(format, dimension));
                assert_eq!(desc.Format, DXGI_FORMAT_R32_UINT, "format {format}, dimension {dimension}");
            }
            assert_eq!(null_kind_buf_uav(&unordered(format, 1)), NULL_KIND_BUF_UAV, "format {format}");
        }
        // Raw and structured buffer views: raw, whatever is looked at.
        let raw = View::Unordered(0, 0, Some([39, 1, 0, 0, 64, 0, 0, 0, 1, 0]));
        let structured = View::Unordered(0, 0, Some([0, 1, 0, 0, 64, 16, 0, 0, 0, 0]));
        assert_eq!(words(&null_unordered(&raw)), RAW_NULL);
        assert_eq!(words(&null_unordered(&structured)), RAW_NULL);
    }

    /// No null description is in the title's own format: the host refuses a
    /// null view in a typeless, depth, sRGB or block-compressed format, or
    /// one it cannot store, and removes the device. Whatever number the
    /// title's description holds, in whatever dimension, the null is in
    /// R32_FLOAT or R32_UINT, or raw in R32_TYPELESS.
    #[test]
    fn a_null_unordered_view_is_in_no_format_the_host_refuses() {
        for format in (0..=300).chain([u32::MAX]) {
            for dimension in 0..=12 {
                let desc = null_unordered(&unordered(format, dimension));
                // (A buffer view that names no format is no typed one.)
                let raw = dimension == 1 && words(&desc) == RAW_NULL;
                assert!(
                    raw || matches!(desc.Format, DXGI_FORMAT_R32_FLOAT | DXGI_FORMAT_R32_UINT),
                    "format {format}, dimension {dimension}: {:?}",
                    desc.Format
                );
            }
            for (stride, flags) in [(0, 1), (16, 0), (16, 1)] {
                let view = View::Unordered(0, 0, Some([format, 1, 0, 0, 64, stride, 0, 0, flags, 0]));
                assert_eq!(words(&null_unordered(&view)), RAW_NULL, "format {format}");
            }
        }
    }

    /// The slot's null kind tells the nulls apart: every kind has a code of
    /// its own, and a typed buffer view of float channels has another than
    /// one of integers, so a slot that holds the null of one is made again
    /// when the title writes the other there. The kind is the null's.
    #[test]
    fn null_kinds_are_distinct_and_tell_float_channels_from_unsigned() {
        let kinds = [
            NULL_KIND_OTHER,
            NULL_KIND_CBV,
            NULL_KIND_BUF_SRV,
            NULL_KIND_BUF_UAV,
            NULL_KIND_DEFAULT_SRV,
            NULL_KIND_BUF_UAV_RAW,
            NULL_KIND_BUF_UAV_FLOAT,
        ];
        for (i, a) in kinds.iter().enumerate() {
            assert!(kinds[i + 1..].iter().all(|b| a != b), "kind {a} twice");
        }
        // R16G16B16A16_FLOAT, R8G8B8A8_UNORM; R16G16B16A16_UINT, R32_SINT;
        // raw.
        let raw = View::Unordered(0, 0, Some([39, 1, 0, 0, 64, 0, 0, 0, 1, 0]));
        assert_eq!(null_kind_for(&unordered(10, 1)), NULL_KIND_BUF_UAV_FLOAT);
        assert_eq!(null_kind_for(&unordered(28, 1)), NULL_KIND_BUF_UAV_FLOAT);
        assert_eq!(null_kind_for(&unordered(12, 1)), NULL_KIND_BUF_UAV);
        assert_eq!(null_kind_for(&unordered(43, 1)), NULL_KIND_BUF_UAV);
        assert_eq!(null_kind_for(&raw), NULL_KIND_BUF_UAV_RAW);
        // A placed view's likewise.
        let mut resource = [0u32; 14];
        resource[0] = 1;
        let placed = |format: u32| {
            let mut desc = [0u32; 16];
            (desc[0], desc[1]) = (format, 1);
            View::Placed(true, resource, desc)
        };
        assert_eq!(null_kind_for(&placed(10)), NULL_KIND_BUF_UAV_FLOAT);
        assert_eq!(null_kind_for(&placed(12)), NULL_KIND_BUF_UAV);
        // Every buffer view's kind names the null made for it.
        for format in 0..=300 {
            for (stride, flags) in [(0, 0), (0, 1), (16, 0)] {
                let view = View::Unordered(0, 0, Some([format, 1, 0, 0, 64, stride, 0, 0, flags, 0]));
                let desc = null_uav_buffer_desc(&view);
                let kind = match desc.Format {
                    DXGI_FORMAT_R32_TYPELESS => NULL_KIND_BUF_UAV_RAW,
                    DXGI_FORMAT_R32_FLOAT => NULL_KIND_BUF_UAV_FLOAT,
                    _ => NULL_KIND_BUF_UAV,
                };
                assert_eq!(null_kind_for(&view), kind, "format {format}, stride {stride}, flags {flags}");
            }
        }
        // A texture view's null is made at every making: no kind is kept.
        assert_eq!(null_kind_for(&unordered(10, 4)), NULL_KIND_OTHER);
    }

    /// GPU-based validation, #819: "UAV resource format channel class
    /// differs from that expected by shader: Component Type Expected:
    /// FLOAT/UNORM/SNORM, Component Type In Descriptor: UINT". Translated
    /// shaders store to float and normalized views through float handles;
    /// the null under one was R32_UINT, for a typed buffer view and for a
    /// texture view of any dimension.
    #[test]
    fn gbv_uav_channel_class_float_expected_uint_in_descriptor() {
        let class = |view: &View| channels(null_unordered(view).Format.0 as u32);
        // A typed buffer view (R32G32B32A32_FLOAT, R16G16B16A16_FLOAT,
        // R32_FLOAT), as the title's own null buffer view where a pass
        // binds nothing.
        for format in [2, 10, 41] {
            assert_eq!(class(&unordered(format, 1)), Some(Channels::Float), "format {format}");
        }
        // 2D targets a dispatch writes (R16G16B16A16_FLOAT, R11G11B10_FLOAT,
        // R8G8B8A8_UNORM, and B5G5R5A1_UNORM, which a host that cannot
        // store it leaves null), their arrays, and a 3D one (the wind
        // field).
        for format in [10, 26, 28, 86] {
            for dimension in [4, 5, 8] {
                assert_eq!(class(&unordered(format, dimension)), Some(Channels::Float), "format {format}");
            }
        }
        // A depth texture's unordered view is its colour twin's, of floats
        // (`twin_uav`): the null too.
        assert_eq!(class(&unordered(40, 4)), Some(Channels::Float));
    }

    /// GPU-based validation's other pair, "Component Type Expected: UINT,
    /// Component Type In Descriptor: SINT" (or FLOAT), is not made in its
    /// place: the integer handles of translated shaders (atomics, halves)
    /// are unsigned, and the null of an integer view, signed or not, stays
    /// unsigned.
    #[test]
    fn gbv_uav_channel_class_uint_expected_meets_an_unsigned_null() {
        // R32_UINT and R32G32_UINT (atomics), R16G16B16A16_UINT and R16_UINT
        // (halves), then the signed R32_SINT and R16G16B16A16_SINT.
        for format in [42, 17, 12, 57, 43, 14] {
            for dimension in [1, 2, 3, 4, 5, 8] {
                let desc = null_unordered(&unordered(format, dimension));
                assert_eq!(channels(desc.Format.0 as u32), Some(Channels::Unsigned), "format {format}");
            }
        }
    }

    /// GPU-based validation, #819: "SRV resource format channel class
    /// differs ... Component Type Expected: FLOAT/UNORM/SNORM, Component
    /// Type In Descriptor: UINT" names no null view. A null shader view is
    /// a texture view of normalized channels in the title's dimension, or a
    /// raw buffer view, whatever the title's format: none has integer
    /// channels.
    #[test]
    fn gbv_srv_channel_class_uint_in_descriptor_is_no_null_view() {
        let float = |desc: D3D12_SHADER_RESOURCE_VIEW_DESC| channels(desc.Format.0 as u32) == Some(Channels::Float);
        assert!(float(null_view_desc()));
        // R8G8B8A8_UNORM, R32_UINT, R16G16B16A16_SINT, R8_UINT, none, BC7.
        for format in [28, 42, 14, 62, 0, 98] {
            // Texture1D to a cube's array.
            for dimension in 2..=10 {
                let desc = null_like_desc(&[format, dimension, 0, 0, 0, 0, 0, 0, 0, 0]).unwrap();
                assert!(float(desc), "format {format}, dimension {dimension}");
                assert_eq!(desc.ViewDimension.0 as u32, dimension);
            }
            // No dimension, a buffer, a structure: the 2D null of `null_view`.
            for dimension in [0, 1, 11] {
                assert!(null_like_desc(&[format, dimension, 0, 0, 0, 0, 0, 0, 0, 0]).is_none());
            }
        }
        // (The buffer view is raw: validation takes it as of another
        // dimension than a typed handle's, not as of another class.)
        let buffer = null_buffer_view_desc();
        assert_eq!(buffer.Format, DXGI_FORMAT_R32_TYPELESS);
        // SAFETY: a buffer view's union member.
        assert_ne!(unsafe { buffer.Anonymous.Buffer }.Flags.0 & D3D12_BUFFER_SRV_FLAG_RAW.0, 0);
    }

    /// The host takes every null view the layer makes: with the debug layer
    /// on it says nothing of any, for every format number and dimension a
    /// title's description may hold, and the device stays.
    #[test]
    #[ignore = "requires D3D12 with the debug layer (Graphics Tools)"]
    fn the_host_takes_every_null_view_description() {
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
        use windows::core::Interface;
        // Turning the debug layer on removes every device the process has
        // made already, the host's that the other hardware tests share among
        // them, and every later one then fails to make a device (0x887A0007).
        // So this runs in a process of its own.
        const CHILD: &str = "LARP_TEST_DEBUG_LAYER_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let out =
                std::process::Command::new(std::env::current_exe().expect("this test binary"))
                    .args([
                        "--exact",
                        "descriptor::host::tests::the_host_takes_every_null_view_description",
                        "--ignored",
                        "--test-threads=1",
                    ])
                    .env(CHILD, "1")
                    .output()
                    .expect("the test binary started again");
            let said = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            // One test run: a name that matches none passes with 0.
            assert!(out.status.success() && said.contains("1 passed;"), "{said}");
            return;
        }
        // SAFETY: plain D3D12 calls on objects made here; slot 0 of the heap.
        unsafe {
            let mut debug: Option<ID3D12Debug> = None;
            D3D12GetDebugInterface(&mut debug).expect("the debug layer");
            debug.expect("the debug layer").EnableDebugLayer();
            let mut device: Option<ID3D12Device> = None;
            D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device).expect("a device");
            let device = device.expect("a device");
            let queue: ID3D12InfoQueue = device.cast().expect("the debug layer's messages");
            let heap: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: 1,
                    ..Default::default()
                })
                .expect("a view heap");
            let at = heap.GetCPUDescriptorHandleForHeapStart();
            let said = |what: std::fmt::Arguments| {
                let n = queue.GetNumStoredMessages();
                assert!(n == 0 && device.GetDeviceRemovedReason().is_ok(), "{what}: {n} messages");
            };
            queue.ClearStoredMessages();
            let shader = |desc: &D3D12_SHADER_RESOURCE_VIEW_DESC| {
                device.CreateShaderResourceView(None::<&ID3D12Resource>, Some(desc), at)
            };
            shader(&null_view_desc());
            shader(&null_buffer_view_desc());
            said(format_args!("the null views of no description"));
            for dimension in [2, 3, 4, 5, 8] {
                for base in [NULL_TEXTURE_UAV_FLOAT, NULL_TEXTURE_UAV_UINT] {
                    let desc = retired_texture_uav_desc(base | dimension).unwrap();
                    device.CreateUnorderedAccessView(None::<&ID3D12Resource>, None::<&ID3D12Resource>, Some(&desc), at);
                    said(format_args!("an ended texture UAV, kind {base}, dimension {dimension}"));
                }
            }
            for format in (0..=300).chain([u32::MAX]) {
                for dimension in 0..=12 {
                    let desc = null_unordered(&unordered(format, dimension));
                    device.CreateUnorderedAccessView(None::<&ID3D12Resource>, None::<&ID3D12Resource>, Some(&desc), at);
                    said(format_args!("the null of an unordered view, format {format}, dimension {dimension}"));
                    if let Some(desc) = null_like_desc(&[format, dimension, 0, 0, 0, 0, 0, 0, 0, 0]) {
                        shader(&desc);
                        said(format_args!("the null of a shader view, format {format}, dimension {dimension}"));
                    }
                }
                for (stride, flags) in [(0, 1), (16, 0)] {
                    let view = View::Unordered(0, 0, Some([format, 1, 0, 0, 64, stride, 0, 0, flags, 0]));
                    let desc = null_unordered(&view);
                    device.CreateUnorderedAccessView(None::<&ID3D12Resource>, None::<&ID3D12Resource>, Some(&desc), at);
                    said(format_args!("the null of an untyped unordered buffer view, format {format}"));
                }
            }
        }
    }

    #[test]
    fn remove_gpu_range_prunes_only_matching_heap() {
        const A: u64 = u64::MAX - 0x1001;
        const B: u64 = u64::MAX - 0x1002;
        {
            let mut ranges = GPU_RANGES.lock().unwrap_or_else(|e| e.into_inner());
            ranges.push((A, A + 0x100, 0x20, false));
            ranges.push((B, B + 0x200, 0x20, true));
        }
        remove_gpu_range(A);
        let ranges = GPU_RANGES.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!ranges.iter().any(|&(g, _, _, _)| g == A));
        assert!(ranges.iter().any(|&(g, _, _, _)| g == B));
        drop(ranges);
        remove_gpu_range(B);
    }

    #[test]
    fn copy_memo_defaults_off_and_honors_enable_values() {
        assert!(!parse_copy_memo(None));
        assert!(!parse_copy_memo(Some("")));
        assert!(!parse_copy_memo(Some("0")));
        assert!(!parse_copy_memo(Some("off")));
        assert!(!parse_copy_memo(Some("FALSE")));
        assert!(!parse_copy_memo(Some(" no ")));
        assert!(!parse_copy_memo(Some("invalid")));

        assert!(parse_copy_memo(Some("1")));
        assert!(parse_copy_memo(Some("on")));
        assert!(parse_copy_memo(Some("TRUE")));
        assert!(parse_copy_memo(Some(" yes ")));
    }

    #[test]
    fn copy_memo_weak_does_not_pin_strong_count_and_falls_back_after_eviction() {
        use std::sync::Arc;

        let mut memo: CopyMemo<u64> = CopyMemo::default();
        let owner = Arc::new(42u64);
        assert_eq!(Arc::strong_count(&owner), 1);

        let mut misses = 0u32;
        let mut hits = 0u32;

        // First lookup caches Weak<u64>; once the caller drops its Arc, strong_count stays 1.
        {
            let v1 = memo
                .get_or_insert_with(0x1000, 1, 10, 0xA000, 64, || 1, || 10, |_| hits += 1, |_, _| {
                    misses += 1;
                    Some(owner.clone())
                })
                .expect("cached entry");
            assert_eq!(*v1, 42);
            assert_eq!(Arc::strong_count(&owner), 2);
        }
        assert_eq!(Arc::strong_count(&owner), 1, "CopyMemo must not pin Arc strong_count above 1");
        assert_eq!((misses, hits), (1, 0));

        // Hit upgrades Weak<u64>, runs on_hit, and again leaves strong_count == 1 after drop.
        {
            let v2 = memo
                .get_or_insert_with(0x1000, 1, 10, 0xA000, 64, || 1, || 10, |_| hits += 1, |_, _| {
                    misses += 1;
                    Some(Arc::new(999))
                })
                .expect("cache hit");
            assert_eq!(*v2, 42);
            assert!(Arc::ptr_eq(&v2, &owner));
        }
        assert_eq!(Arc::strong_count(&owner), 1, "CopyMemo hit must leave Arc strong_count at 1");
        assert_eq!((misses, hits), (1, 1));

        // Evict the backing Arc (simulating shadow.rs reclaiming an idle window on another thread).
        drop(owner);

        // Lookup sees dead Weak, clears the stale slot, and falls back to fresh lookup.
        let replacement = Arc::new(99u64);
        {
            let v3 = memo
                .get_or_insert_with(0x1000, 1, 10, 0xA000, 64, || 1, || 10, |_| hits += 1, |_, _| {
                    misses += 1;
                    Some(replacement.clone())
                })
                .expect("fallback after eviction");
            assert_eq!(*v3, 99);
            assert!(Arc::ptr_eq(&v3, &replacement));
        }
        assert_eq!(Arc::strong_count(&replacement), 1);
        assert_eq!((misses, hits), (2, 1));
        assert_eq!(memo.filled, 1);

        // If replacement is evicted and lookup returns None, the dead slot stays cleared.
        drop(replacement);
        let gone = memo.get_or_insert_with(0x1000, 1, 10, 0xA000, 64, || 1, || 10, |_| hits += 1, |_, _| {
            misses += 1;
            None
        });
        assert!(gone.is_none());
        assert_eq!(memo.filled, 0);
        assert_eq!((misses, hits), (3, 1));
    }

    #[test]
    fn copy_memo_invalidates_on_list_seq_frame_clear_and_nested_scope() {
        use std::sync::Arc;

        let mut memo: CopyMemo<u64> = CopyMemo::default();
        let a = Arc::new(10u64);
        let b = Arc::new(20u64);
        let c = Arc::new(30u64);
        let d = Arc::new(40u64);
        let mut misses = 0u32;
        let mut hits = 0u32;

        let v1 = memo.get_or_insert_with(0x1000, 1, 10, 0xA000, 64, || 1, || 10, |_| hits += 1, |_, _| {
            misses += 1;
            Some(a.clone())
        });
        assert_eq!(v1.as_deref(), Some(&10));

        // None is never cached.
        let none = memo.get_or_insert_with(0x1000, 1, 10, 0xB000, 64, || 1, || 10, |_| hits += 1, |_, _| {
            misses += 1;
            None
        });
        assert!(none.is_none());

        // Stage seq change invalidates cache.
        let v2 = memo.get_or_insert_with(0x1000, 2, 10, 0xA000, 64, || 2, || 10, |_| hits += 1, |_, _| {
            misses += 1;
            Some(b.clone())
        });
        assert_eq!(v2.as_deref(), Some(&20));

        // Frame change invalidates cache.
        let v3 = memo.get_or_insert_with(0x1000, 2, 11, 0xA000, 64, || 2, || 11, |_| hits += 1, |_, _| {
            misses += 1;
            Some(c.clone())
        });
        assert_eq!(v3.as_deref(), Some(&30));

        // Switching list invalidates cache.
        let v4 = memo.get_or_insert_with(0x2000, 2, 11, 0xA000, 64, || 2, || 11, |_| hits += 1, |_, _| {
            misses += 1;
            Some(d.clone())
        });
        assert_eq!(v4.as_deref(), Some(&40));
        assert_eq!((misses, hits), (5, 0));

        // Targeted clear_for ignores other lists and clears the matching list.
        memo.clear_for(0x1000);
        assert_eq!(memo.filled, 1);
        memo.clear_for(0x2000);
        assert_eq!(memo.filled, 0);

        // Disabled memo_scope_with must not touch MEMO_LIST TLS.
        assert_eq!(MEMO_LIST.get(), 0);
        {
            let _off = memo_scope_with(0x9999, false);
            assert_eq!(MEMO_LIST.get(), 0);
        }
        assert_eq!(MEMO_LIST.get(), 0);

        // Nested enabled MemoScope restores previous list id on drop.
        {
            let _outer = memo_scope_with(0x1111, true);
            assert_eq!(MEMO_LIST.get(), 0x1111);
            {
                let _inner = memo_scope_with(0x2222, true);
                assert_eq!(MEMO_LIST.get(), 0x2222);
            }
            assert_eq!(MEMO_LIST.get(), 0x1111);
        }
        assert_eq!(MEMO_LIST.get(), 0);
    }

    #[test]
    fn copy_memo_rejects_stale_hit_after_concurrent_stage_change() {
        use std::sync::{
            Arc, Barrier, Mutex,
            atomic::{AtomicU64, Ordering},
        };

        // Sanity-check that live stage::changed() advances stage::seq() (SeqCst).
        let live_before = crate::descriptor::stage::seq();
        crate::descriptor::stage::changed(0xA000, 0xA040);
        assert!(crate::descriptor::stage::seq() > live_before);

        let seq = Arc::new(AtomicU64::new(1));
        let old_arc = Arc::new(100u64);
        let new_arc = Arc::new(200u64);
        // External holder simulates another command list keeping the old Shadow
        // alive so Weak::upgrade() succeeds despite the concurrent remap.
        let pinned_old = old_arc.clone();
        let mapping = Arc::new(Mutex::new(old_arc));

        let mut memo: CopyMemo<u64> = CopyMemo::default();
        let mut hits = 0u32;
        let mut misses = 0u32;

        // Prime the memo at seq == 1.
        {
            let s0 = seq.load(Ordering::SeqCst);
            let primed = memo
                .get_or_insert_with(
                    0x1000,
                    s0,
                    10,
                    0xA000,
                    64,
                    || seq.load(Ordering::SeqCst),
                    || 10,
                    |_| hits += 1,
                    |_, _| {
                        misses += 1;
                        Some(mapping.lock().unwrap().clone())
                    },
                )
                .expect("primed entry");
            assert!(Arc::ptr_eq(&primed, &pinned_old));
        }
        assert_eq!((misses, hits, memo.filled), (1, 0, 1));

        let sampled_seq = Arc::new(Barrier::new(2));
        let remapped = Arc::new(Barrier::new(2));

        std::thread::scope(|scope| {
            let seq_w = seq.clone();
            let map_w = mapping.clone();
            let new_w = new_arc.clone();
            let b_sampled = sampled_seq.clone();
            let b_remapped = remapped.clone();
            let writer = scope.spawn(move || {
                b_sampled.wait();
                {
                    let mut guard = map_w.lock().unwrap();
                    *guard = new_w;
                    seq_w.fetch_add(1, Ordering::SeqCst);
                }
                b_remapped.wait();
            });

            // Reader samples seq_before == 1 and pauses before hitting the memo.
            let seq_before = seq.load(Ordering::SeqCst);
            assert_eq!(seq_before, 1);
            sampled_seq.wait();
            remapped.wait();

            // Old Arc is still live (Weak::upgrade() succeeds), yet the post-hit
            // sequence check must detect seq == 2, discard the stale Arc, clear
            // the memo, and fall back to a fresh lookup returning new_arc.
            assert_eq!(Arc::strong_count(&pinned_old), 1);
            let got = memo
                .get_or_insert_with(
                    0x1000,
                    seq_before,
                    10,
                    0xA000,
                    64,
                    || seq.load(Ordering::SeqCst),
                    || 10,
                    |_| hits += 1,
                    |_, _| {
                        misses += 1;
                        Some(mapping.lock().unwrap().clone())
                    },
                )
                .expect("fallback lookup");
            assert!(Arc::ptr_eq(&got, &new_arc), "must return remapped shadow, not stale cached Arc");
            assert_eq!(*got, 200);
            assert_eq!(hits, 0, "stale hit must not run on_hit");
            assert_eq!(misses, 2, "stale hit must fall back to lookup");
            assert_eq!(memo.filled, 0, "stale cache must be cleared on sequence mismatch");
            assert_eq!(Arc::strong_count(&pinned_old), 1, "stale Arc must not remain referenced");

            writer.join().unwrap();
        });

        // Subsequent lookups at the new sequence populate cleanly and hit.
        let s_now = seq.load(Ordering::SeqCst);
        assert_eq!(s_now, 2);
        let fresh = memo
            .get_or_insert_with(
                0x1000,
                s_now,
                10,
                0xA000,
                64,
                || seq.load(Ordering::SeqCst),
                || 10,
                |_| hits += 1,
                |_, _| {
                    misses += 1;
                    Some(mapping.lock().unwrap().clone())
                },
            )
            .expect("populate at new seq");
        assert!(Arc::ptr_eq(&fresh, &new_arc));
        let cached = memo
            .get_or_insert_with(
                0x1000,
                s_now,
                10,
                0xA000,
                64,
                || seq.load(Ordering::SeqCst),
                || 10,
                |_| hits += 1,
                |_, _| {
                    misses += 1;
                    None
                },
            )
            .expect("hit at new seq");
        assert!(Arc::ptr_eq(&cached, &new_arc));
        assert_eq!((misses, hits, memo.filled), (3, 1, 1));
    }

    #[test]
    fn copy_memo_does_not_cache_stale_miss_after_concurrent_stage_change() {
        use std::sync::{
            Arc, Barrier, Mutex,
            atomic::{AtomicU64, Ordering},
        };

        let seq = Arc::new(AtomicU64::new(1));
        let old_arc = Arc::new(10u64);
        let new_arc = Arc::new(20u64);
        let pinned_old = old_arc.clone();
        let mapping = Arc::new(Mutex::new(old_arc));

        let mut memo: CopyMemo<u64> = CopyMemo::default();
        let mut hits = 0u32;
        let mut misses = 0u32;

        let entered_lookup = Arc::new(Barrier::new(2));
        let remapped = Arc::new(Barrier::new(2));

        std::thread::scope(|scope| {
            let seq_w = seq.clone();
            let map_w = mapping.clone();
            let new_w = new_arc.clone();
            let b_entered = entered_lookup.clone();
            let b_remapped = remapped.clone();
            let writer = scope.spawn(move || {
                b_entered.wait();
                {
                    let mut guard = map_w.lock().unwrap();
                    *guard = new_w;
                    seq_w.fetch_add(1, Ordering::SeqCst);
                }
                b_remapped.wait();
            });

            // Reader misses at seq == 1; writer advances seq to 2 while lookup runs.
            let seq_before = seq.load(Ordering::SeqCst);
            let got = memo
                .get_or_insert_with(
                    0x1000,
                    seq_before,
                    10,
                    0xA000,
                    64,
                    || seq.load(Ordering::SeqCst),
                    || 10,
                    |_| hits += 1,
                    |_, _| {
                        misses += 1;
                        let snapshot = mapping.lock().unwrap().clone();
                        entered_lookup.wait();
                        remapped.wait();
                        Some(snapshot)
                    },
                )
                .expect("in-flight lookup result");
            assert!(Arc::ptr_eq(&got, &pinned_old));
            assert_eq!(
                memo.filled, 0,
                "must not insert lookup result when stage sequence advanced mid-lookup"
            );

            writer.join().unwrap();
        });

        // Next lookup at seq == 2 must miss and return new_arc rather than stale old_arc.
        let s_now = seq.load(Ordering::SeqCst);
        assert_eq!(s_now, 2);
        let next = memo
            .get_or_insert_with(
                0x1000,
                s_now,
                10,
                0xA000,
                64,
                || seq.load(Ordering::SeqCst),
                || 10,
                |_| hits += 1,
                |_, _| {
                    misses += 1;
                    Some(mapping.lock().unwrap().clone())
                },
            )
            .expect("fresh lookup at seq 2");
        assert!(Arc::ptr_eq(&next, &new_arc));
        assert_eq!((misses, hits, memo.filled), (2, 0, 1));
    }

    #[test]
    fn sampler_fast_path_concurrent_rewrite_stress() {
        use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
        use std::sync::{Arc, Barrier, Mutex};

        struct SimSamplerSlot {
            rec_tag: AtomicU32,
            rec_i: AtomicU32,
            rec_gen: AtomicU32,
            made: AtomicU64,
            host_key: AtomicU64,
            in_create_sampler: AtomicBool,
            slot_lock: Mutex<u64>,
            sync: Arc<super::SamplerSync>,
        }

        impl SimSamplerSlot {
            fn read_key(&self) -> u64 {
                let tag = self.rec_tag.load(Ordering::Acquire);
                let i = self.rec_i.load(Ordering::Acquire);
                let g = self.rec_gen.load(Ordering::Acquire);
                if tag == super::super::VIEW_TAG {
                    (u64::from(g) << 32) | u64::from(i)
                } else {
                    0
                }
            }

            fn mirror_locked(&self) -> bool {
                let mut guard = self.slot_lock.lock().unwrap();
                // Pre-invalidation before waiting for active readers and rewriting host slot,
                // matching HostHeap::make_from.
                self.made.store(0, Ordering::Release);
                let write = self.sync.begin_write();
                assert!(
                    !self.in_create_sampler.swap(true, Ordering::AcqRel),
                    "overlapping CreateSampler writers"
                );
                let key = self.read_key();
                std::thread::yield_now();
                *guard = key;
                self.host_key.store(key, Ordering::Release);
                assert!(
                    self.in_create_sampler.swap(false, Ordering::AcqRel),
                    "in_create_sampler cleared early"
                );
                self.made.store(key, Ordering::Release);
                assert_eq!(*guard, key);
                assert_eq!(self.made.load(Ordering::Acquire), key);
                write.waited
            }

            fn check_fast(&self, _guard: &super::SamplerReadGuard, key: u64) -> bool {
                key != 0 && self.made.load(Ordering::Acquire) == key
            }

            /// Models the caller path (`bind` -> `Draw*`/`Dispatch*`): every returned hit must
            /// keep `host_key == key` invariant across a multi-step consumer use window while
            /// holding `SamplerReadGuard`.
            fn bind_and_consume(&self) -> (bool, u64, u64) {
                let mut used_fast = true;
                let mut writer_waits = 0u64;
                loop {
                    let guard = self.sync.read();
                    let key = self.read_key();
                    if self.check_fast(&guard, key) {
                        for step in 0..3 {
                            assert!(
                                !self.in_create_sampler.load(Ordering::Acquire),
                                "writer entered CreateSampler during guarded use window step={step}"
                            );
                            let observed_host = self.host_key.load(Ordering::Acquire);
                            assert_eq!(
                                observed_host, key,
                                "host slot drifted during guarded consumer use window step={step}: key={key:#x} observed_host={observed_host:#x}"
                            );
                            if step == 0 {
                                std::thread::yield_now();
                            }
                        }
                        return (used_fast, 3, writer_waits);
                    }
                    // Never wait in `mirror_locked` -> `begin_write` while holding our own read guard.
                    drop(guard);
                    used_fast = false;
                    if self.mirror_locked() {
                        writer_waits += 1;
                    }
                }
            }
        }

        let slot = Arc::new(SimSamplerSlot {
            rec_tag: AtomicU32::new(super::super::VIEW_TAG),
            rec_i: AtomicU32::new(1),
            rec_gen: AtomicU32::new(1),
            made: AtomicU64::new(0),
            host_key: AtomicU64::new(0),
            in_create_sampler: AtomicBool::new(false),
            slot_lock: Mutex::new(0),
            sync: super::SamplerSync::new(),
        });
        slot.mirror_locked();

        // Part 1: Deterministic barrier test proving an already-checked reader holding
        // `SamplerReadGuard` excludes `begin_write()` across its entire post-check use window.
        let key1 = (1u64 << 32) | 1;
        let key2 = (2u64 << 32) | 1;
        let reader_checked = Arc::new(Barrier::new(2));
        let writer_invalidated = Arc::new(AtomicBool::new(false));
        let writer_finished = Arc::new(AtomicBool::new(false));
        std::thread::scope(|scope| {
            let slot_r = slot.clone();
            let rc_r = reader_checked.clone();
            let wi_r = writer_invalidated.clone();
            let wf_r = writer_finished.clone();
            scope.spawn(move || {
                let guard = slot_r.sync.read();
                let key = slot_r.read_key();
                assert_eq!(key, key1);
                assert!(slot_r.check_fast(&guard, key));
                // Handshake: reader already completed its `made` load and entered use window.
                rc_r.wait();
                while !wi_r.load(Ordering::Acquire) {
                    std::thread::yield_now();
                }
                // Give the writer time to reach `begin_write()` and verify it stays blocked.
                std::thread::sleep(std::time::Duration::from_millis(5));
                assert!(!wf_r.load(Ordering::Acquire), "writer bypassed active read guard");
                assert!(!slot_r.in_create_sampler.load(Ordering::Acquire));
                assert_eq!(slot_r.host_key.load(Ordering::Acquire), key1);
                drop(guard);
            });

            reader_checked.wait();
            slot.rec_gen.store(2, Ordering::Release);
            let mut slot_guard = slot.slot_lock.lock().unwrap();
            slot.made.store(0, Ordering::Release);
            writer_invalidated.store(true, Ordering::Release);
            let write = slot.sync.begin_write();
            assert!(write.waited, "writer should have quiesced for active read guard");
            *slot_guard = key2;
            slot.host_key.store(key2, Ordering::Release);
            slot.made.store(key2, Ordering::Release);
            writer_finished.store(true, Ordering::Release);
            drop(write);
            drop(slot_guard);
        });
        assert_eq!(slot.host_key.load(Ordering::Acquire), key2);
        assert_eq!(slot.made.load(Ordering::Acquire), key2);

        // Part 2: Concurrent multi-reader / writer stress verifying exact equality across
        // consumer use windows under continuous rewrites and slow fallbacks.
        let done = Arc::new(AtomicBool::new(false));
        let fast_hits = Arc::new(AtomicU64::new(0));
        let slow_mirrors = Arc::new(AtomicU64::new(0));
        let window_checks = Arc::new(AtomicU64::new(0));
        let writer_waits = Arc::new(AtomicU64::new(0));

        std::thread::scope(|scope| {
            let slot_w = slot.clone();
            let done_w = done.clone();
            let ww_w = writer_waits.clone();
            scope.spawn(move || {
                for g in 3u32..=4_002 {
                    slot_w.rec_gen.store(g, Ordering::Release);
                    if g % 4 == 0 {
                        if slot_w.mirror_locked() {
                            ww_w.fetch_add(1, Ordering::Relaxed);
                        }
                        for _ in 0..32 {
                            std::hint::spin_loop();
                        }
                    }
                }
                done_w.store(true, Ordering::Release);
            });

            for _ in 0..4 {
                let slot_r = slot.clone();
                let done_r = done.clone();
                let fh = fast_hits.clone();
                let sm = slow_mirrors.clone();
                let wc = window_checks.clone();
                let ww = writer_waits.clone();
                scope.spawn(move || {
                    while !done_r.load(Ordering::Acquire) {
                        let (hit, checks, waits) = slot_r.bind_and_consume();
                        wc.fetch_add(checks, Ordering::Relaxed);
                        ww.fetch_add(waits, Ordering::Relaxed);
                        if hit {
                            fh.fetch_add(1, Ordering::Relaxed);
                        } else {
                            sm.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                });
            }
        });

        slot.mirror_locked();
        let final_key = (4_002u64 << 32) | 1;
        assert_eq!(slot.host_key.load(Ordering::Acquire), final_key);
        assert_eq!(slot.made.load(Ordering::Acquire), final_key);
        assert!(fast_hits.load(Ordering::Relaxed) > 0, "expected fast-path hits");
        assert!(slow_mirrors.load(Ordering::Relaxed) > 0, "expected slow fallback mirrors");
        assert!(window_checks.load(Ordering::Relaxed) > 0, "expected consumer window checks");
        assert!(writer_waits.load(Ordering::Relaxed) > 0, "expected writer waits on active guards");
    }

    #[test]
    #[ignore = "benchmark"]
    fn benchmark_sampler_fast_hit_vs_mutex() {
        use std::hint::black_box;
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::sync::{Arc, Mutex};
        use std::time::Instant;

        const DRAWS: u64 = 500_000;
        const SAMPLERS_PER_DRAW: u64 = 8;
        let key = (42u64 << 32) | 7;
        let made = Arc::new(AtomicU64::new(key));
        let mtx = Arc::new(Mutex::new(key));
        let sync = super::SamplerSync::new();

        // Single-thread batched draw: 1 `SamplerSync::read()` + 8 `Acquire` checks vs 8 `Mutex` locks.
        let t0 = Instant::now();
        let mut guard_hits = 0u64;
        for _ in 0..DRAWS {
            let _guard = sync.read();
            for _ in 0..SAMPLERS_PER_DRAW {
                if black_box(made.load(Ordering::Acquire)) == black_box(key) {
                    guard_hits += 1;
                }
            }
        }
        let guard_ns = t0.elapsed().as_nanos() as f64;
        black_box(guard_hits);

        let t1 = Instant::now();
        let mut mutex_hits = 0u64;
        for _ in 0..DRAWS {
            for _ in 0..SAMPLERS_PER_DRAW {
                let g = mtx.lock().unwrap();
                if black_box(*g) == black_box(key) {
                    mutex_hits += 1;
                }
            }
        }
        let mutex_ns = t1.elapsed().as_nanos() as f64;
        black_box(mutex_hits);

        // 4-thread concurrent read throughput.
        const THREADS: u64 = 4;
        let t2 = Instant::now();
        std::thread::scope(|scope| {
            for _ in 0..THREADS {
                let sync_t = Arc::clone(&sync);
                let made_t = Arc::clone(&made);
                scope.spawn(move || {
                    let mut h = 0u64;
                    for _ in 0..DRAWS {
                        let _guard = sync_t.read();
                        for _ in 0..SAMPLERS_PER_DRAW {
                            if black_box(made_t.load(Ordering::Acquire)) == black_box(key) {
                                h += 1;
                            }
                        }
                    }
                    black_box(h);
                });
            }
        });
        let mt_guard_ns = t2.elapsed().as_nanos() as f64;

        let t3 = Instant::now();
        std::thread::scope(|scope| {
            for _ in 0..THREADS {
                let mtx_t = Arc::clone(&mtx);
                scope.spawn(move || {
                    let mut h = 0u64;
                    for _ in 0..DRAWS {
                        for _ in 0..SAMPLERS_PER_DRAW {
                            let g = mtx_t.lock().unwrap();
                            if black_box(*g) == black_box(key) {
                                h += 1;
                            }
                        }
                    }
                    black_box(h);
                });
            }
        });
        let mt_mutex_ns = t3.elapsed().as_nanos() as f64;

        println!(
            "sampler_fast_hit_vs_mutex 1T ({DRAWS} draws x {SAMPLERS_PER_DRAW} samplers): mutex={:.2} ms ({:.2} ns/draw), guarded_fast={:.2} ms ({:.2} ns/draw), speedup={:.2}x",
            mutex_ns / 1e6,
            mutex_ns / DRAWS as f64,
            guard_ns / 1e6,
            guard_ns / DRAWS as f64,
            mutex_ns / guard_ns.max(1.0),
        );
        println!(
            "sampler_fast_hit_vs_mutex 4T ({DRAWS} draws/thread x {SAMPLERS_PER_DRAW} samplers): mutex={:.2} ms, guarded_fast={:.2} ms, speedup={:.2}x",
            mt_mutex_ns / 1e6,
            mt_guard_ns / 1e6,
            mt_mutex_ns / mt_guard_ns.max(1.0),
        );
    }

    /// A slot given back and taken again at once keeps what its new taker
    /// put there: the release takes the old resource before the slot reads
    /// free, never the new one after (one slot, two threads, many rounds).
    #[test]
    fn a_released_slot_taken_again_keeps_the_new_takers_resource() {
        use std::sync::{Arc, Barrier};
        const ROUNDS: usize = 20_000;
        let next = Arc::new(Mutex::new((0u32, vec![1u64])));
        let kept: Arc<Vec<Mutex<Option<usize>>>> = Arc::new(vec![Mutex::new(None)]);
        let barrier = Arc::new(Barrier::new(2));
        let releaser = {
            let (next, kept, barrier) = (Arc::clone(&next), Arc::clone(&kept), Arc::clone(&barrier));
            std::thread::spawn(move || {
                let mut retired = Vec::new();
                for round in 0..ROUNDS {
                    // The slot is taken and keeps this round's old resource.
                    *kept[0].lock().unwrap() = Some(2 * round);
                    next.lock().unwrap().1[0] = 1;
                    barrier.wait();
                    let mut count = 0;
                    retired.extend(give_back(&next, &kept, 0, 1, 0, 1, |given| count = given));
                    assert_eq!(count, 1);
                    barrier.wait();
                    // The taker looks at the slot before the next round.
                    barrier.wait();
                }
                retired
            })
        };
        let mut lost = 0;
        for round in 0..ROUNDS {
            barrier.wait();
            // Take the slot as soon as it reads free, and keep a new resource.
            loop {
                let mut guard = next.lock().unwrap();
                if guard.1[0] & 1 == 0 {
                    guard.1[0] |= 1;
                    break;
                }
                drop(guard);
                std::hint::spin_loop();
            }
            let old = kept[0].lock().unwrap().replace(2 * round + 1);
            assert_ne!(old, Some(2 * round + 1));
            barrier.wait();
            if *kept[0].lock().unwrap() != Some(2 * round + 1) {
                lost += 1;
            }
            barrier.wait();
        }
        let retired = releaser.join().unwrap();
        assert_eq!(lost, 0, "the new taker's resource was taken from it");
        assert!(retired.iter().all(|r| r % 2 == 0), "a new taker's resource was retired");
        // Every old resource went exactly once: by the release, or (when the
        // new taker came first, which the slot's lock orders) never kept.
        assert!(retired.len() <= ROUNDS);
    }

    /// Only slots that were taken are emptied and counted, and a range past
    /// the dynamic slots or one that overflows is cut where they end.
    #[test]
    fn give_back_counts_and_empties_only_taken_slots() {
        let next = Mutex::new((0u32, vec![0b1101u64]));
        let kept: Vec<Mutex<Option<u32>>> = (0..6).map(|i| Mutex::new(Some(i))).collect();
        let mut count = 0;
        let old = give_back(&next, &kept, 2, 4, 0, 3, |given| count = given);
        assert_eq!((count, old), (2, vec![2, 4]));
        assert_eq!(*kept[3].lock().unwrap(), Some(3), "a free slot keeps what it had");
        assert_eq!(next.lock().unwrap().1, [0b1000]);
        let old = give_back(&next, &kept, 2, 4, 3, u32::MAX, |given| count = given);
        assert_eq!((count, old), (1, vec![5]));
        let old = give_back(&next, &kept, 2, 4, 9, 1, |_| panic!("nothing to give back"));
        assert!(old.is_empty());
    }

    #[test]
    fn host_heap_drop_cleans_memory_heaps_and_gpu_ranges_with_descriptor_and_list_retirement() {
        const GPU_A: u64 = u64::MAX - 0x2001;
        const GPU_B: u64 = u64::MAX - 0x2002;
        const START_A: u64 = 0x7000_0000_0000;
        const START_B: u64 = 0x7000_1000_0000;
        const COUNT: u32 = 32;
        const DYNAMIC: u32 = 32;

        let has_gpu_range = |gpu: u64| {
            GPU_RANGES
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .any(|&(entry_gpu, _, _, _)| entry_gpu == gpu)
        };

        let _mem = crate::memory::TestMemoryGuard::new();

        let heap_a = crate::descriptor::test_registered_view_heap(
            START_A,
            COUNT,
            HostHeap::test_new(GPU_A, COUNT, DYNAMIC, false),
        );
        let heap_b = crate::descriptor::test_registered_view_heap(
            START_B,
            COUNT,
            HostHeap::test_new(GPU_B, COUNT, DYNAMIC, false),
        );

        let host_a = heap_a.host().expect("heap_a host");
        let host_b = heap_b.host().expect("heap_b host");
        let host_a_key = std::ptr::from_ref(host_a) as usize;
        let host_b_key = std::ptr::from_ref(host_b) as usize;

        crate::memory::test_insert_heap(host_a, 100);
        crate::memory::test_insert_heap(host_b, 200);

        assert!(has_gpu_range(GPU_A));
        assert!(has_gpu_range(GPU_B));
        assert!(crate::memory::test_has_heap_key(host_a_key));
        assert!(crate::memory::test_has_heap_key(host_b_key));
        assert!(crate::descriptor::test_is_registered(&heap_a));
        assert!(crate::descriptor::test_is_registered(&heap_b));

        // Phase A: list uses heap_a dynamic slots and retires before descriptor release.
        let heap_a_ptr = std::ptr::from_ref(&*heap_a) as usize;
        let mut state_a = Box::<crate::draw::State>::default();
        state_a.set_heaps(&[heap_a_ptr as crate::object::This]);
        let first_a = host_a.dynamic(4).expect("dynamic slots from heap_a");
        assert_eq!(host_a.free_dynamic_for_test(), DYNAMIC - 4);
        state_a.test_track_dynamic(heap_a_ptr, first_a, 4);
        assert_ne!(state_a.test_live_serial(), 0);

        // Retiring the list returns dynamic slots and ends Live, while the still-live
        // descriptor heap keeps its Memory::heaps and GPU_RANGES registrations.
        state_a.tables_done();
        assert_eq!(state_a.test_live_serial(), 0);
        assert_eq!(host_a.free_dynamic_for_test(), DYNAMIC);
        assert!(has_gpu_range(GPU_A));
        assert!(crate::memory::test_has_heap_key(host_a_key));
        drop(state_a);

        // Releasing descriptor heap_a drops its HostHeap and cleans both registries.
        assert_eq!(crate::descriptor::test_release_heap(heap_a), 0);
        assert!(!has_gpu_range(GPU_A), "HostHeap::drop must remove GPU_A from GPU_RANGES");
        assert!(
            !crate::memory::test_has_heap_key(host_a_key),
            "HostHeap::drop must remove host_a from Memory::heaps",
        );
        assert!(has_gpu_range(GPU_B), "unrelated heap_b GPU range must remain");
        assert!(crate::memory::test_has_heap_key(host_b_key), "unrelated host_b entry must remain");

        // Phase B: descriptor heap_b retires/drops while a list still holds dynamic slots,
        // and the list retires afterwards without touching freed heap memory.
        let heap_b_ptr = std::ptr::from_ref(&*heap_b) as usize;
        let mut state_b = Box::<crate::draw::State>::default();
        state_b.set_heaps(&[heap_b_ptr as crate::object::This]);
        let first_b = host_b.dynamic(8).expect("dynamic slots from heap_b");
        assert_eq!(host_b.free_dynamic_for_test(), DYNAMIC - 8);
        state_b.test_track_dynamic(heap_b_ptr, first_b, 8);
        assert_ne!(state_b.test_live_serial(), 0);

        crate::host::retire(heap_b);
        assert!(!has_gpu_range(GPU_B), "HostHeap::drop on retire must remove GPU_B from GPU_RANGES");
        assert!(
            !crate::memory::test_has_heap_key(host_b_key),
            "HostHeap::drop on retire must remove host_b from Memory::heaps",
        );

        // Subsequent list retirement and drop must safely skip the unregistered descriptor heap.
        state_b.tables_done();
        assert_eq!(state_b.test_live_serial(), 0);
        drop(state_b);
    }

    #[test]
    fn texture_bytes_estimate_by_format() {
        use windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_DESC;
        use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;
        let d = |f: i32, w: u64, h: u32| D3D12_RESOURCE_DESC { Format: DXGI_FORMAT(f), Width: w, Height: h, DepthOrArraySize: 1, ..Default::default() };
        // BC1 1024x1024: half a byte a texel, a third more for the levels.
        assert_eq!(super::texture_bytes_estimate(&d(71, 1024, 1024)), 524_288 * 4 / 3);
        // BC7 512x512: a byte a texel.
        assert_eq!(super::texture_bytes_estimate(&d(98, 512, 512)), 262_144 * 4 / 3);
        // RGBA8: four.
        assert_eq!(super::texture_bytes_estimate(&d(28, 256, 256)), 262_144 * 4 / 3);
    }

    /// LARP_KEEP_SHOWN keeps a slot's texture only for one plausibly the same:
    /// the same description anywhere (address 0 too), or another size of the
    /// same format and proportions; not another format, proportion, kind of
    /// view, a buffer, or a mix of placed and object views.
    #[test]
    fn kin_kept_same_moved_and_sized_only() {
        let res = |w: u32, h: u32, levels: u32, format: u32| {
            let mut r = [0u32; 14];
            r[0] = 3;
            r[4] = w;
            r[6] = h;
            r[7] = 1 | levels << 16;
            r[8] = format;
            r
        };
        let view = |format: u32, dim: u32, address: u64| {
            let mut v = [0u32; 16];
            v[0] = format;
            v[1] = dim;
            v[10] = address as u32;
            v[11] = (address >> 32) as u32;
            v
        };
        let shown = View::Placed(false, res(512, 512, 8, 71), view(71, 4, 0x80_1000_0000));
        assert!(kin_kept(&shown, &View::Placed(false, res(512, 512, 8, 71), view(71, 4, 0))));
        assert!(kin_kept(&shown, &View::Placed(false, res(1024, 1024, 9, 71), view(71, 4, 0))));
        assert!(!kin_kept(&shown, &View::Placed(false, res(1024, 512, 9, 71), view(71, 4, 0))));
        assert!(!kin_kept(&shown, &View::Placed(false, res(1024, 1024, 9, 71), view(72, 4, 0))));
        assert!(!kin_kept(&shown, &View::Placed(false, res(512, 512, 8, 71), view(71, 5, 0))));
        let mut buffer = res(512, 512, 8, 71);
        buffer[0] = 1;
        assert!(!kin_kept(&shown, &View::Placed(false, buffer, view(71, 4, 0))));
        assert!(!kin_kept(&shown, &View::Shader(0x1234, Some([71, 4, 0, 0, 0, 0, 0, 0, 0, 0]))));
        assert!(!kin_kept(&View::Shader(0, Some([71, 4, 0, 0, 0, 0, 0, 0, 0, 0])), &View::Shader(0, Some([71, 4, 0, 0, 0, 0, 0, 0, 0, 0]))));
    }

    #[test]
    fn neutral_for_binds_plain_2d_and_falls_back_to_null_for_2d_array() {
        use windows::core::Interface;
        let Some(host) = host() else {
            eprintln!("no host GPU; skipped");
            return;
        };
        let expected = host.neutral_texture().expect("startup neutral texture");
        // SAFETY: local 2-slot CBV/SRV/UAV heap on the host device.
        let heap: ID3D12DescriptorHeap = unsafe {
            host.device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: 2,
                ..Default::default()
            })
        }
        .expect("descriptor heap");
        let start = unsafe { heap.GetCPUDescriptorHandleForHeapStart() };
        let inc = unsafe { host.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) };
        let slot1 = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start.ptr + inc as usize };

        let neutral = |stand: Stand| match stand {
            Stand::Neutral(texture) => Some(texture),
            _ => None,
        };
        let plain_2d = View::Shader(0, Some([28, 4, 0, 0, 0, 0, 0, 0, 0, 0]));
        let first = neutral(neutral_stand(&plain_2d, start, SW_NOT_MADE)).expect("plain 2D SRV gets neutral stand-in");
        assert_eq!(first.as_raw(), expected.as_raw());
        let second =
            neutral(neutral_stand(&plain_2d, start, SW_NOT_MADE)).expect("repeated plain 2D SRV keeps same static resource");
        assert_eq!(second.as_raw(), first.as_raw());

        let array_2d = View::Shader(0, Some([28, 5, 0, 0, 0, 0, 0, 0, 0, 0]));
        assert!(matches!(neutral_stand(&array_2d, slot1, SW_NOT_MADE), Stand::Null), "2D array SRV must keep null fallback");

        // The title's own null view reads zeros (`LARP_NULL_ZERO`, on unless `0`).
        if null_zero() >= 1 {
            assert!(matches!(neutral_for(&plain_2d, start, SW_NOT_MADE), Stand::Null), "the title's null view reads zeros");
        }
    }

    #[test]
    fn the_titles_null_views_by_the_switch() {
        assert_eq!(null_zero_mode(None), 1);
        assert_eq!(null_zero_mode(Some(" 0 ")), 0);
        assert_eq!(null_zero_mode(Some("2")), 2);
        assert_eq!(null_zero_mode(Some("x")), 1);
        let null = View::Shader(0, Some([28, 4, 0, 0, 0, 0, 0, 0, 0, 0]));
        let real = View::Shader(0x1000, Some([28, 4, 0, 0, 0, 0, 0, 0, 0, 0]));
        let mut placed_desc = [0u32; 16];
        placed_desc[1] = 4;
        let placed_at_zero = View::Placed(false, [3; 14], placed_desc);
        placed_desc[10] = 0x1000;
        let placed_somewhere = View::Placed(false, [3; 14], placed_desc);
        assert!(!title_null(&null, 0));
        assert!(title_null(&null, 1) && title_null(&null, 2));
        assert!(!title_null(&real, 1) && !title_null(&real, 2));
        assert!(!title_null(&placed_at_zero, 1) && title_null(&placed_at_zero, 2));
        assert!(!title_null(&placed_somewhere, 2));
    }

    /// Transitions `tex` from `NEUTRAL_SHADER_READ` to `COPY_SOURCE` and reads
    /// back texel `(0, 0)` to verify both uploaded contents and initial state.
    unsafe fn readback_neutral_texel(
        device: &ID3D12Device,
        queue: &ID3D12CommandQueue,
        tex: &ID3D12Resource,
    ) -> [u8; 4] {
        use windows::core::Interface;
        unsafe {
            let mut readback: Option<ID3D12Resource> = None;
            device
                .CreateCommittedResource(
                    &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() },
                    D3D12_HEAP_FLAG_NONE,
                    &D3D12_RESOURCE_DESC {
                        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                        Width: 256,
                        Height: 1,
                        DepthOrArraySize: 1,
                        MipLevels: 1,
                        Format: DXGI_FORMAT_UNKNOWN,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                        ..Default::default()
                    },
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    None,
                    &mut readback,
                )
                .expect("readback buffer");
            let readback = readback.expect("readback buffer");
            let allocator: ID3D12CommandAllocator =
                device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).expect("allocator");
            let list: ID3D12GraphicsCommandList =
                device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).expect("list");
            list.ResourceBarrier(&[crate::host::transition(
                tex,
                crate::host::NEUTRAL_SHADER_READ,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            )]);
            let dst = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::ManuallyDrop::new(Some(readback.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                            Width: 1,
                            Height: 1,
                            Depth: 1,
                            RowPitch: 256,
                        },
                    },
                },
            };
            let src = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::ManuallyDrop::new(Some(tex.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
            let _ = std::mem::ManuallyDrop::into_inner(dst.pResource);
            let _ = std::mem::ManuallyDrop::into_inner(src.pResource);
            list.Close().expect("close");
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).expect("fence");
            queue.ExecuteCommandLists(&[Some(Interface::cast(&list).expect("cast"))]);
            queue.Signal(&fence, 1).expect("signal");
            fence
                .SetEventOnCompletion(1, windows::Win32::Foundation::HANDLE::default())
                .expect("wait");
            let mut ptr = std::ptr::null_mut();
            readback.Map(0, None, Some(&mut ptr)).expect("map readback");
            let slice = std::slice::from_raw_parts(ptr.cast::<u8>(), 4);
            let texel = [slice[0], slice[1], slice[2], slice[3]];
            readback.Unmap(0, None);
            texel
        }
    }

    #[test]
    fn neutral_texture_uploads_mid_grey_and_reaches_shader_read_state() {
        let Some(host) = host() else {
            eprintln!("no host GPU; skipped");
            return;
        };
        // SAFETY: standalone DIRECT queue + readback copy validating the 0x80 texel
        // and the `NEUTRAL_SHADER_READ -> COPY_SOURCE` transition.
        unsafe {
            let queue: ID3D12CommandQueue = host
                .device
                .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                    ..Default::default()
                })
                .expect("direct queue");
            let tex = crate::host::make_neutral_texture(&host.device, &queue).expect("make_neutral_texture");
            assert_eq!(readback_neutral_texel(&host.device, &queue, &tex), [0x80, 0x80, 0x80, 0x80]);
        }
    }

    #[test]
    #[ignore = "requires D3D12 with the debug layer (Graphics Tools)"]
    fn neutral_texture_passes_d3d12_debug_layer_and_gbv() {
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
        use windows::core::Interface;
        // SAFETY: isolated debug-layer + GBV device verifying barrier state tracking,
        // shader-visible SRV creation, and null 2D-array fallback.
        unsafe {
            let mut debug: Option<ID3D12Debug> = None;
            D3D12GetDebugInterface(&mut debug).expect("the debug layer");
            let debug = debug.expect("the debug layer");
            debug.EnableDebugLayer();
            if let Ok(d1) = debug.cast::<ID3D12Debug1>() {
                d1.SetEnableGPUBasedValidation(true);
            }
            let mut device: Option<ID3D12Device> = None;
            D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device).expect("a device");
            let device = device.expect("a device");
            let info_queue: ID3D12InfoQueue = device.cast().expect("ID3D12InfoQueue");
            info_queue.ClearStoredMessages();

            let direct_queue: ID3D12CommandQueue = device
                .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                    ..Default::default()
                })
                .expect("direct queue");
            let tex = crate::host::make_neutral_texture(&device, &direct_queue).expect("make_neutral_texture");

            let heap: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: 2,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    ..Default::default()
                })
                .expect("shader-visible heap");
            let start = heap.GetCPUDescriptorHandleForHeapStart();
            let inc = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
            let slot1 = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start.ptr + inc as usize };

            let srv_2d = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() },
                },
            };
            device.CreateShaderResourceView(&tex, Some(&srv_2d), start);
            let null_array = null_like_desc(&[28, 5, 0, 0, 0, 0, 0, 0, 0, 0]).expect("2D array null desc");
            device.CreateShaderResourceView(None::<&ID3D12Resource>, Some(&null_array), slot1);

            assert_eq!(readback_neutral_texel(&device, &direct_queue, &tex), [0x80, 0x80, 0x80, 0x80]);

            let n = info_queue.GetNumStoredMessages();
            let mut messages = Vec::new();
            for i in 0..n {
                let mut size = 0;
                if info_queue.GetMessage(i, None, &mut size).is_ok() && size > 0 {
                    let mut buf = vec![0u64; size.div_ceil(8)];
                    let msg = buf.as_mut_ptr().cast::<D3D12_MESSAGE>();
                    if info_queue.GetMessage(i, Some(msg), &mut size).is_ok() {
                        let raw = std::slice::from_raw_parts((*msg).pDescription, (*msg).DescriptionByteLength);
                        messages.push(String::from_utf8_lossy(raw).trim_end_matches('\0').to_owned());
                    }
                }
            }
            assert!(
                n == 0 && device.GetDeviceRemovedReason().is_ok(),
                "D3D12 debug layer / GBV reported {n} message(s): {messages:?}"
            );
        }
    }

    #[test]
    fn dynamic_kept_counter_tracks_slot_transitions_and_reengages_fast_path() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let dynamic_kept = AtomicUsize::new(0);
        let next = Mutex::new((0u32, vec![0b1111u64]));
        let kept: Vec<Mutex<Option<u32>>> = (0..6).map(|_| Mutex::new(None)).collect();

        // Static-slot writes (index < dynamic_base=2) must not increment dynamic_kept.
        assert_eq!(keep_slot(&kept, &dynamic_kept, 2, 0, Some(10)), None);
        assert_eq!(keep_shown_slot(&kept, &dynamic_kept, 2, 1, &20, |a, b| a == b), None);
        assert_eq!(dynamic_kept.load(Ordering::Acquire), 0);

        // With dynamic_kept == 0, release_dynamic_slots takes the empty-slice fast path.
        let mut count = 0;
        let old = release_dynamic_slots(&next, &kept, &dynamic_kept, 2, 4, 0, 1, |g| count = g);
        assert_eq!((count, old), (1, vec![]));
        assert_eq!(next.lock().unwrap().1[0] & 1, 0);

        // Dynamic None -> Some via keep_shown_slot increments count 0 -> 1.
        assert_eq!(keep_shown_slot(&kept, &dynamic_kept, 2, 3, &42, |a, b| a == b), None);
        assert_eq!(dynamic_kept.load(Ordering::Acquire), 1);
        // Same resource again is a no-op (count stays 1).
        assert_eq!(keep_shown_slot(&kept, &dynamic_kept, 2, 3, &42, |a, b| a == b), None);
        assert_eq!(dynamic_kept.load(Ordering::Acquire), 1);
        // Replacing with a different resource returns old (42) and keeps count at 1.
        assert_eq!(keep_shown_slot(&kept, &dynamic_kept, 2, 3, &99, |a, b| a == b), Some(42));
        assert_eq!(dynamic_kept.load(Ordering::Acquire), 1);

        // Second dynamic slot via keep_slot increments count 1 -> 2, then clearing returns 2 -> 1.
        assert_eq!(keep_slot(&kept, &dynamic_kept, 2, 4, Some(77)), None);
        assert_eq!(dynamic_kept.load(Ordering::Acquire), 2);
        assert_eq!(keep_slot(&kept, &dynamic_kept, 2, 4, None), Some(77));
        assert_eq!(dynamic_kept.load(Ordering::Acquire), 1);

        // Releasing slot 3 (at=1) drains 99 and decrements dynamic_kept back to 0.
        let old = release_dynamic_slots(&next, &kept, &dynamic_kept, 2, 4, 1, 1, |g| count = g);
        assert_eq!((count, old), (1, vec![99]));
        assert_eq!(*kept[3].lock().unwrap(), None);
        assert_eq!(dynamic_kept.load(Ordering::Acquire), 0);

        // Fast path is re-engaged now that dynamic_kept is back to 0.
        let old = release_dynamic_slots(&next, &kept, &dynamic_kept, 2, 4, 2, 2, |g| count = g);
        assert_eq!((count, old), (2, vec![]));
    }

    /// Only a sampler's records are taken for one in a heap of views.
    #[test]
    fn only_sampler_records_are_samplers_in_a_heap_of_views() {
        assert!(sampler_in_views(&View::Sampler([0; 13]), "test"));
        assert!(sampler_in_views(&View::ConsoleSampler([0; 27]), "test"));
        assert!(!sampler_in_views(&View::Constant(0, 256), "test"));
        assert!(!sampler_in_views(&View::Shader(0, None), "test"));
        assert!(!sampler_in_views(&View::Unordered(0, 0, None), "test"));
    }

    /// A sampler's record at a slot of a heap of views, through both ways a
    /// slot is made (`make_held`, a list's single slot; `make_from`, a title
    /// slot mirrored, by each of its callers): no sampler is made there and
    /// the slot gets a null view, which the debug layer says nothing of.
    /// (A `CreateSampler` at a view slot ends this process on an RX 9070 XT,
    /// debug layer on: the fault this guards against.) Run alone: the host is
    /// made with the debug layer on.
    #[test]
    #[ignore = "requires D3D12 with the debug layer (Graphics Tools); run alone"]
    fn a_sampler_record_in_a_heap_of_views_makes_no_sampler() {
        // SAFETY: set before the host is made, on the one test thread that uses it.
        unsafe { std::env::set_var("LARP_D3D12_DEBUG", "1") };
        let host = host().expect("a D3D12 host");
        let heap = HostHeap::new(false, 64).expect("a host view heap");
        let _ = host.log_messages();
        for (index, view) in [(1, View::Sampler([0; 13])), (2, View::ConsoleSampler([0; 27]))] {
            assert!(heap.make_held(index, &view).is_none());
            assert_eq!(host.log_messages(), None, "make_held of {view:?}");
            let mut record = [0u32; 8];
            let handle = record.as_mut_ptr() as u64;
            assert!(super::super::write_record(handle, view.clone()));
            for by in [By::Write, By::Draw, By::Drain] {
                // (It gives the record's view, whatever the slot got.)
                let read = heap.make_from(index + 8, handle, by, false);
                assert!(matches!(read, Some(View::Sampler(_) | View::ConsoleSampler(_))), "{read:?}");
                assert_eq!(host.log_messages(), None, "make_from by {by:?} of {view:?}");
            }
        }
        // SAFETY: the device made above.
        assert!(unsafe { host.device.GetDeviceRemovedReason() }.is_ok());
        // The control, last (the layer then removes the device): the layer
        // was on and reports a shader view of neither a resource nor a
        // description.
        // SAFETY: a valid slot of a live heap.
        unsafe { host.device.CreateShaderResourceView(None::<&ID3D12Resource>, None, heap.cpu(0)) };
        assert!(host.log_messages().is_some(), "the debug layer is not on: the test told nothing");
    }

    #[test]
    fn null_fill_bounds_preserve_sampler_fallbacks_and_cap_block() {
        assert_eq!(null_fill_count(true, 128, 2048), 128);
        assert_eq!(null_fill_count(true, 0, 2048), 0);
        assert_eq!(null_fill_count(false, 1024, 131_072), 131_072);

        assert_eq!(null_fill_block_size(0), 0);
        assert_eq!(null_fill_block_size(128), 128);
        assert_eq!(null_fill_block_size(2048), 2048);
        assert_eq!(null_fill_block_size(1_000_000), 1 << 16);
    }

    #[test]
    fn is_buffer_slot_set_tracks_bitset_and_bounds() {
        let bits: Vec<std::sync::atomic::AtomicU64> =
            (0..4).map(|_| std::sync::atomic::AtomicU64::new(0)).collect();
        assert!(!is_buffer_slot_set(&bits, 0));
        assert!(!is_buffer_slot_set(&bits, 65));
        assert!(!is_buffer_slot_set(&bits, 500));

        bits[1].fetch_or(1u64 << 1, std::sync::atomic::Ordering::Release);
        assert!(is_buffer_slot_set(&bits, 65));
        assert!(!is_buffer_slot_set(&bits, 64));

        bits[1].fetch_and(!(1u64 << 1), std::sync::atomic::Ordering::Release);
        assert!(!is_buffer_slot_set(&bits, 65));
    }

    #[test]
    #[ignore = "local CPU microbenchmark; run explicitly with --release"]
    fn bench_buffer_slot_freed_bitset_vs_mutex() {
        use std::sync::atomic::AtomicU64;
        const SLOTS: usize = 65_536;
        const OPS_PER_THREAD: usize = 200_000;
        const THREADS: usize = 8;

        let buffers = Mutex::new(std::collections::BTreeSet::<u32>::new());
        let is_buffer: Vec<AtomicU64> = (0..SLOTS.div_ceil(64)).map(|_| AtomicU64::new(0)).collect();
        {
            let mut guard = buffers.lock().unwrap();
            for s in (0..SLOTS as u32).step_by(16) {
                guard.insert(s);
                is_buffer[(s as usize) >> 6].fetch_or(1u64 << (s & 63), std::sync::atomic::Ordering::Release);
            }
        }

        let run_bench = |use_bitset: bool| -> std::time::Duration {
            let barrier = std::sync::Barrier::new(THREADS);
            let started = std::time::Instant::now();
            std::thread::scope(|scope| {
                for t in 0..THREADS {
                    let b = &barrier;
                    let bufs = &buffers;
                    let bits = &is_buffer;
                    scope.spawn(move || {
                        b.wait();
                        let mut hits = 0usize;
                        for i in 0..OPS_PER_THREAD {
                            // ~94% non-buffer slots (texture views freed), matching game heaps.
                            let slot = (((i * 7 + t * 13) % (SLOTS - 1)) + 1) as u32;
                            if use_bitset && !is_buffer_slot_set(bits, slot) {
                                continue;
                            }
                            if bufs.lock().unwrap().contains(&slot) {
                                hits += 1;
                            }
                        }
                        std::hint::black_box(hits);
                    });
                }
            });
            started.elapsed()
        };

        let before = run_bench(false);
        let after = run_bench(true);
        println!(
            "buffer_slot_freed 8-thread contention ({} ops): mutex_only={:.2}ms bitset_fastpath={:.2}ms ({:.1}x faster)",
            THREADS * OPS_PER_THREAD,
            before.as_secs_f64() * 1000.0,
            after.as_secs_f64() * 1000.0,
            before.as_secs_f64() / after.as_secs_f64().max(1e-9),
        );
    }
}

thread_local! {
    /// Whether this thread is inside the heap pass's walk of slots
    /// (`crate::draw`), see [`HostHeap::note_buffer`].
    static IN_HEAP_PASS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether this thread is inside the heap pass's walk of slots.
fn in_heap_pass() -> bool {
    IN_HEAP_PASS.with(std::cell::Cell::get)
}

/// Names title slot `index` for the next heap pass
/// ([`HostHeap::buffer_changes`]), unless this thread is the heap pass
/// itself looking at the slot ([`HostHeap::note_buffer`] says why).
fn name_for_next_pass(changed: &[std::sync::atomic::AtomicU64], index: u32) {
    if in_heap_pass() {
        return;
    }
    bit_on(changed, index);
}

/// Marks this thread as walking the heap pass's slots until dropped.
pub(crate) struct HeapPassWalk;

impl HeapPassWalk {
    pub(crate) fn enter() -> Self {
        IN_HEAP_PASS.with(|c| c.set(true));
        Self
    }
}

impl Drop for HeapPassWalk {
    fn drop(&mut self) {
        IN_HEAP_PASS.with(|c| c.set(false));
    }
}

#[cfg(test)]
mod heap_pass_tests {
    use super::{HeapPassWalk, in_heap_pass, name_for_next_pass};
    use super::drain_bits;

    #[test]
    fn the_heap_pass_walk_marks_its_own_thread_until_it_is_dropped() {
        assert!(!in_heap_pass());
        {
            let _walk = HeapPassWalk::enter();
            assert!(in_heap_pass());
            // A title thread writing a slot meanwhile is not in the pass:
            // its slot is still named for the next one.
            let other = std::thread::spawn(in_heap_pass).join().unwrap();
            assert!(!other);
        }
        assert!(!in_heap_pass());
    }

    #[test]
    fn a_title_write_during_the_heap_pass_is_still_named_for_the_next_one() {
        let changed: Vec<std::sync::atomic::AtomicU64> = (0..1).map(|_| std::sync::atomic::AtomicU64::new(0)).collect();
        {
            let _walk = HeapPassWalk::enter();
            // The pass's own write of the slot it is looking at: not named.
            name_for_next_pass(&changed, 7);
            // A title thread writes another slot while the pass runs: named.
            std::thread::scope(|s| {
                s.spawn(|| name_for_next_pass(&changed, 9));
            });
        }
        // After the pass, this thread's writes are named again.
        name_for_next_pass(&changed, 11);
        assert_eq!(drain_bits(&changed), [9, 11]);
    }
}

/// #888's tests: the bit sets of buffer slots and changes, and the ring of
/// dynamic slots as bit words.
#[cfg(test)]
mod bitset_tests {
    use super::*;

    #[test]
    fn buffer_bits_enumerate_boundaries_and_drain_repeated_marks() {
        use std::sync::atomic::AtomicU64;
        let words: Vec<_> = (0..3).map(|_| AtomicU64::new(0)).collect();
        let indices = [0, 1, 62, 63, 64, 65, 127, 128, 191];
        for index in indices {
            assert!(!bit_on(&words, index));
            assert!(bit_on(&words, index));
        }
        for from in [0, 1, 2, 62, 63, 64, 65, 66, 127, 128, 129, 191, 192, u32::MAX] {
            let expected: Vec<_> = indices.into_iter().filter(|&i| i >= from).collect();
            assert_eq!(set_bits(&words, from).collect::<Vec<_>>(), expected, "from {from}");
        }
        assert_eq!(drain_bits(&words), indices);
        assert!(drain_bits(&words).is_empty());
        assert!(set_bits(&words, 0).next().is_none());
        // A later mark of a just-drained bit belongs to the next pass.
        assert!(!bit_on(&words, 63));
        assert!(!bit_on(&words, 64));
        assert_eq!(drain_bits(&words), [63, 64]);
        assert!(drain_bits(&[]).is_empty());
    }

    #[test]
    fn concurrent_buffer_marks_survive_word_drains() {
        use std::sync::Barrier;
        use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::{Acquire, Release}};
        const WRITERS: usize = 8;
        const MARKS: usize = 4_000;
        let words: Vec<_> = (0..(WRITERS * MARKS).div_ceil(64)).map(|_| AtomicU64::new(0)).collect();
        let start = Barrier::new(WRITERS + 1);
        let done = AtomicUsize::new(0);
        let mut observed = vec![0u32; WRITERS * MARKS];
        std::thread::scope(|scope| {
            for writer in 0..WRITERS {
                let (words, start, done) = (&words, &start, &done);
                scope.spawn(move || {
                    start.wait();
                    for mark in 0..MARKS {
                        // Neighboring bits of the same words, each marked
                        // once so intentional coalescing cannot hide loss.
                        bit_on(words, (mark * WRITERS + writer) as u32);
                    }
                    done.fetch_add(1, Release);
                });
            }
            start.wait();
            while done.load(Acquire) != WRITERS {
                for index in drain_bits(&words) {
                    observed[index as usize] += 1;
                }
                std::thread::yield_now();
            }
        });
        for index in drain_bits(&words) {
            observed[index as usize] += 1;
        }
        for (index, count) in observed.into_iter().enumerate() {
            assert_eq!(count, 1, "mark of slot {index} lost or drained twice");
        }
        assert!(drain_bits(&words).is_empty());
    }

    #[test]
    fn give_back_crosses_words_without_releasing_padding_or_free_resources() {
        const SIZE: usize = 131;
        const BASE: u32 = 7;
        let mut taken = vec![!0u64; SIZE.div_ceil(64)];
        set_run(&mut taken, 64, 1, false);
        let next = Mutex::new((0, taken));
        let kept: Vec<_> = (0..BASE as usize + 192).map(|i| Mutex::new(Some(i))).collect();
        let mut count = 0;
        let old = give_back(&next, &kept, BASE, SIZE as u32, 63, u32::MAX, |given| count = given);
        let expected: Vec<_> = (63..SIZE).filter(|&i| i != 64).map(|i| BASE as usize + i).collect();
        assert_eq!(old, expected);
        assert_eq!(count as usize, expected.len());
        for (i, slot) in kept.iter().enumerate() {
            assert_eq!(*slot.lock().unwrap(), (!expected.contains(&i)).then_some(i), "slot {i}");
        }
        let guard = next.lock().unwrap();
        for i in 0..192 {
            assert_eq!(guard.1[i >> 6] & (1 << (i & 63)) != 0, i < 63 || i >= SIZE, "bit {i}");
        }
        drop(guard);
        // Empty and repeated returns preserve accounting and resources.
        assert!(give_back(&next, &kept, BASE, SIZE as u32, 63, u32::MAX, |n| assert_eq!(n, 0)).is_empty());
        assert!(give_back(&next, &kept, BASE, SIZE as u32, SIZE as u32, 0, |n| assert_eq!(n, 0)).is_empty());
    }

    /// The tests' numbers (xorshift): the same at every run.
    struct Numbers(u64);

    impl Numbers {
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

    /// The first `size` slots of `taken` as the ring of dynamic slots held
    /// them before the bit words: a `bool` a slot.
    fn by_slot(taken: &[u64], size: usize) -> Vec<bool> {
        (0..size).map(|i| taken[i >> 6] & 1 << (i & 63) != 0).collect()
    }

    /// The search the ring made over its `Vec<bool>`, a slot at a time: the
    /// first run of `n` free slots in `[from, to)`.
    fn free_run_by_slot(taken: &[bool], n: usize, from: usize, to: usize) -> Option<usize> {
        let mut run = 0;
        for at in from..to {
            run = if taken[at] { 0 } else { run + 1 };
            if run == n {
                return Some(at + 1 - n);
            }
        }
        None
    }

    #[test]
    fn dynamic_run_can_cross_the_cursor_but_not_the_heap_end() {
        assert_eq!(super::dynamic_free_run(&[0b1100_0011], 4, 4, 8), Some(2));
        assert_eq!(super::dynamic_free_run(&[0b0011_1100], 4, 6, 8), None);
        assert_eq!(super::dynamic_free_run(&[0], 2, 4, 8), Some(4));
    }

    #[test]
    fn free_run_exhausts_small_windows_across_word_boundaries() {
        for offset in [0, 60, 63, 127] {
            for pattern in 0..256u64 {
                let mut taken = vec![!0u64; 3];
                for bit in 0..8 {
                    set_run(&mut taken, offset + bit, 1, pattern & (1 << bit) != 0);
                }
                let slots = by_slot(&taken, 192);
                for from in offset..=offset + 8 {
                    for to in from..=offset + 8 {
                        for n in 1..=9 {
                            assert_eq!(
                                free_run(&taken, n, from, to),
                                free_run_by_slot(&slots, n, from, to),
                                "pattern {pattern:#x}, {n} slots in {from}..{to}"
                            );
                        }
                    }
                }
            }
        }
    }

    /// Patterns of `size` slots as bit words: all free, all taken, the
    /// slots between every two of `lines` free and the rest taken, the same
    /// the other way around, and mixed ones from nearly free to nearly
    /// full. The bits past `size` in the last word are set at random:
    /// nothing may look at them.
    fn patterns(size: usize, lines: &[usize], numbers: &mut Numbers) -> Vec<Vec<u64>> {
        let words = size.div_ceil(64);
        let mut out: Vec<Vec<u64>> = vec![vec![0; words], vec![!0; words]];
        for (i, &a) in lines.iter().enumerate() {
            for &b in &lines[i..] {
                let mut between = vec![0u64; words];
                for slot in a..b.min(size) {
                    between[slot >> 6] |= 1 << (slot & 63);
                }
                out.push(between.iter().map(|w| !w).collect());
                out.push(between);
            }
        }
        for one_in in [2, 3, 8, 32] {
            for _ in 0..20 {
                let mut some = vec![0u64; words];
                for slot in 0..size {
                    if numbers.below(one_in) == 0 {
                        some[slot >> 6] |= 1 << (slot & 63);
                    }
                }
                out.push(some.iter().map(|w| !w).collect());
                out.push(some);
            }
        }
        if !size.is_multiple_of(64) {
            let past = !0u64 << (size % 64);
            for pattern in &mut out {
                let last = pattern.last_mut().unwrap();
                *last = *last & !past | numbers.next() & past;
            }
        }
        out
    }

    /// The search by words finds the run the search by slots found: runs
    /// inside a word, over a word's end, ending with the range, between
    /// taken slots, and in ranges that begin and end inside words (the ring
    /// searches `[next, size)` and then `[0, next)`).
    #[test]
    fn free_run_finds_the_run_a_search_by_slots_finds() {
        const SIZE: usize = 200;
        const LINES: [usize; 18] =
            [0, 1, 31, 32, 33, 62, 63, 64, 65, 66, 127, 128, 129, 191, 192, 193, 199, 200];
        const RUNS: [usize; 18] =
            [1, 2, 3, 7, 8, 31, 32, 33, 63, 64, 65, 66, 100, 127, 128, 129, 136, 200];
        let mut numbers = Numbers(0x9E37_79B9_7F4A_7C15);
        let mut found = 0u32;
        for taken in patterns(SIZE, &LINES, &mut numbers) {
            let slots = by_slot(&taken, SIZE);
            for (i, &from) in LINES.iter().enumerate() {
                for &to in &LINES[i..] {
                    for n in RUNS {
                        let by_words = free_run(&taken, n, from, to);
                        let by_slots = free_run_by_slot(&slots, n, from, to);
                        assert_eq!(by_words, by_slots, "{n} slots in {from}..{to} of {taken:x?}");
                        found += u32::from(by_words.is_some());
                    }
                }
            }
        }
        // (The searches do find.)
        assert!(found > 10_000, "{found} runs found");
    }

    /// Taking and giving a run flips its slots and no others, and counts
    /// the ones it flipped, as filling the `Vec<bool>` and counting did.
    #[test]
    fn set_run_takes_and_gives_as_a_fill_of_the_slots_does() {
        const SIZE: usize = 200;
        let mut numbers = Numbers(0xD1B5_4A32_D192_ED03);
        for _ in 0..20_000 {
            let mut taken: Vec<u64> =
                (0..SIZE.div_ceil(64)).map(|_| numbers.next() & numbers.next()).collect();
            let mut slots = by_slot(&taken, taken.len() * 64);
            let first = numbers.below(SIZE);
            // A run of any length up to the end, mostly a short one, at
            // times one that ends on a word's line.
            let n = match numbers.below(4) {
                0 => numbers.below(SIZE - first + 1),
                1 => (64 - first % 64).min(SIZE - first),
                _ => numbers.below(SIZE - first + 1).min(1 + numbers.below(70)),
            };
            let take = numbers.below(2) == 0;
            let flipped = slots[first..first + n].iter().filter(|&&t| t != take).count() as u32;
            slots[first..first + n].fill(take);
            let what = format!("{n} slots from {first}, take {take}");
            assert_eq!(set_run(&mut taken, first, n, take), flipped, "{what}");
            assert_eq!(by_slot(&taken, taken.len() * 64), slots, "{what}");
        }
    }

    /// The ring of dynamic slots as it was before the bit words: a `bool`
    /// a slot, searched a slot at a time from `next` on and then from the
    /// start.
    struct RingBySlot {
        taken: Vec<bool>,
        next: u32,
    }

    impl RingBySlot {
        fn take(&mut self, n: usize) -> Option<usize> {
            let size = self.taken.len();
            let starts = (self.next as usize..size).chain(0..self.next as usize);
            let (mut run, mut found, mut last) = (0, None, usize::MAX);
            for at in starts {
                // A run cannot wrap past the end.
                if at != last.wrapping_add(1) {
                    run = 0;
                }
                last = at;
                run = if self.taken[at] { 0 } else { run + 1 };
                if run == n {
                    found = Some(at + 1 - n);
                    break;
                }
            }
            let first = found?;
            self.taken[first..first + n].fill(true);
            self.next = ((first + n) % size) as u32;
            Some(first)
        }

        /// As `HostHeap::release` gave slots back: how many were taken.
        fn give(&mut self, at: usize, n: usize) -> u32 {
            let end = (at + n).min(self.taken.len());
            let Some(slots) = self.taken.get_mut(at..end) else {
                return 0;
            };
            let given = slots.iter().filter(|taken| **taken).count() as u32;
            slots.fill(false);
            given
        }
    }

    /// The ring of bit words takes the runs the ring of slots took, take
    /// for take, while it fills, fragments, is given whole runs, parts of
    /// runs and more than was taken, and wraps at its end: the same first
    /// fit from `next`, in rings that end on a word's line and ones that do
    /// not.
    #[test]
    fn the_ring_takes_the_runs_the_ring_of_slots_took() {
        let mut numbers = Numbers(0x2545_F491_4F6C_DD1D);
        for size in [1usize, 2, 63, 64, 65, 100, 128, 131, 300, 1024] {
            let mut slots = RingBySlot { taken: vec![false; size], next: 0 };
            let (mut taken, mut next) = (vec![0u64; size.div_ceil(64)], 0u32);
            let mut held: Vec<(usize, usize)> = Vec::new();
            let (mut took, mut refused) = (0u32, 0u32);
            for step in 0..30_000u32 {
                // It fills for a while, then empties for a while.
                let takes = if (step / 1_500).is_multiple_of(2) { 70 } else { 35 };
                if numbers.below(100) < takes {
                    // A short run mostly; at times one of any length, or
                    // one from `next` to a word's line.
                    let n = match numbers.below(10) {
                        0 => 1 + numbers.below(size),
                        1 => 64 - next as usize % 64,
                        _ => 1 + numbers.below(24),
                    };
                    let what = format!("size {size} step {step}: {n} slots, next {next}");
                    let first = take_run(&mut taken, &mut next, size, n);
                    assert_eq!(first, slots.take(n), "{what}");
                    assert_eq!(next, slots.next, "{what}: next after");
                    match first {
                        Some(first) => {
                            held.push((first, n));
                            took += 1;
                        }
                        None => refused += 1,
                    }
                } else if !held.is_empty() {
                    let (first, n) = held.swap_remove(numbers.below(held.len()));
                    // The whole run; at times a part of it (the rest is
                    // given later), or more than it (slots of other runs,
                    // or past the ring's end, which the give cuts off).
                    let (at, len) = match numbers.below(8) {
                        0 if n > 1 => {
                            let part = 1 + numbers.below(n - 1);
                            held.push((first + part, n - part));
                            (first, part)
                        }
                        1 => (first, n + numbers.below(70)),
                        _ => (first, n),
                    };
                    // As `HostHeap::release` gives.
                    let end = (at + len).min(size);
                    let given = match end.checked_sub(at).filter(|&len| len > 0) {
                        Some(len) => set_run(&mut taken, at, len, false),
                        None => 0,
                    };
                    assert_eq!(given, slots.give(at, len), "size {size} step {step}: given");
                }
                if step.is_multiple_of(64) {
                    assert_eq!(by_slot(&taken, size), slots.taken, "size {size} step {step}");
                }
            }
            assert_eq!(by_slot(&taken, size), slots.taken, "size {size}");
            assert!(took > 500 && refused > 0, "size {size}: {took} takes, {refused} refused");
        }
    }

    /// Bits of one word set and cleared on several threads. No change of
    /// one bit loses another's: each thread finds its own bit as it left
    /// it, at every step. And of a bit all of them set and clear, the sets
    /// that found it clear less the clears that found it set are what it
    /// holds at the end: each is one atomic step, and none lands between a
    /// look at the bit and its change.
    #[test]
    fn bits_set_and_cleared_on_several_threads_lose_no_change() {
        use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
        const SHARED: u32 = 70;
        let words: Vec<AtomicU64> = (0..2).map(|_| AtomicU64::new(0)).collect();
        let (set, cleared) = (AtomicU64::new(0), AtomicU64::new(0));
        std::thread::scope(|scope| {
            for thread in 0..8u32 {
                let (words, set, cleared) = (&words, &set, &cleared);
                scope.spawn(move || {
                    // Its own bit, in the shared bit's word.
                    let own = 72 + thread;
                    for step in 0..50_000u32 {
                        assert!(!bit_on(words, own), "thread {thread} step {step}: its bit set");
                        if (step + thread).is_multiple_of(2) {
                            set.fetch_add(u64::from(!bit_on(words, SHARED)), Relaxed);
                        } else {
                            cleared.fetch_add(u64::from(bit_off(words, SHARED)), Relaxed);
                        }
                        assert!(bit_off(words, own), "thread {thread} step {step}: its bit lost");
                    }
                });
            }
        });
        let shared = 1u64 << (SHARED & 63);
        let left = u64::from(words[1].load(Relaxed) & shared != 0);
        assert_eq!(set.load(Relaxed) - cleared.load(Relaxed), left, "the shared bit's changes");
        assert_eq!(words[1].load(Relaxed) & !shared, 0, "the threads' own bits");
        assert_eq!(words[0].load(Relaxed), 0, "the other word");
        // Past the words' end: nothing to set, and nothing set.
        assert!(!bit_on(&words, 128) && !bit_off(&words, 128));
    }

    #[test]
    fn shifts_keeps_backing_buffer_alive_after_heap_handle_drops() {
        use std::rc::Rc;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        struct Backing {
            dropped: Arc<AtomicBool>,
            _mem: Box<[u32]>,
        }
        impl Drop for Backing {
            fn drop(&mut self) {
                self.dropped.store(true, Ordering::SeqCst);
            }
        }

        let dropped = Arc::new(AtomicBool::new(false));
        let mut mem = vec![0u32; larp_shader::emit::SLOT_STRIDES_COUNT as usize].into_boxed_slice();
        let ptr = mem.as_mut_ptr();
        let backing = Backing { dropped: dropped.clone(), _mem: mem };

        let heap_side = Rc::new(Shifts::new(backing, ptr));
        // Simulates `stage::REGION` cloning its shared `Shifts` handle from `HostHeap::new`.
        let stage_side = Rc::clone(&heap_side);

        // Dropping the `HostHeap`-side owner must NOT drop the backing buffer
        // while `stage::REGION` still holds its clone.
        drop(heap_side);
        assert!(!dropped.load(Ordering::SeqCst));

        // Writes through the surviving clone land in the still-live buffer,
        // skip unchanged shifts, and ignore out-of-bounds indices.
        write_shift(Some(&stage_side), 7, 12);
        // SAFETY: `stage_side` still owns `backing._mem` (`ptr` is live).
        assert_eq!(unsafe { ptr.add(7).read_volatile() }, 12);

        // Unchanged shift (12) skips the write (verified by overwriting the
        // backing slot with a sentinel and observing `write_shift` leaves it).
        // SAFETY: `ptr` is live and exclusively accessed by this test.
        unsafe { ptr.add(7).write_volatile(0xDEAD_BEEF) };
        write_shift(Some(&stage_side), 7, 12);
        assert_eq!(unsafe { ptr.add(7).read_volatile() }, 0xDEAD_BEEF);

        // Changing back to 4 updates the backing slot.
        write_shift(Some(&stage_side), 7, 4);
        assert_eq!(unsafe { ptr.add(7).read_volatile() }, 4);

        // Out-of-bounds index is a no-op.
        write_shift(Some(&stage_side), larp_shader::emit::SLOT_STRIDES_COUNT, 8);

        // Only dropping the final handle releases the backing buffer.
        drop(stage_side);
        assert!(dropped.load(Ordering::SeqCst));
    }
}
