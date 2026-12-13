//! The title's alias pool on the host: its resources' host copies share
//! memory where the title has them share physical pages.
//!
//! The title's render targets, the other textures its passes write and its
//! pass-lifetime buffers lie in one reservation, the alias pool, whose
//! address pages show few physical pages: resources whose passes do not
//! overlap are given the same pages.
//! A drive as a Series S had 1,739 MiB of addresses over 360 MiB of pages.
//! A host copy of memory of its own for each resource holds what the
//! addresses come to, not what the pages do: 1,072 MiB for the 530
//! resources used in one run, 1,645 for all 644.
//!
//! Here the pool's resources are placed in one heap, and two of them
//! overlap in it only if the title has them share a physical page. That
//! restriction is what makes the title's own records enough: the title
//! takes a resource into use by a barrier from the undefined layout, with
//! the discard flag or a clear behind it for a texture, and at that barrier
//! puts every resource that shares a page with it back to undefined
//! (`crate::barriers` passes them unchanged), which is what D3D12 asks of
//! resources that share memory. Two resources the title does not have
//! share get no such barriers between them, however far apart their passes
//! are, so they never overlap here. The title's pages cannot be followed
//! page by page: it gives a resource pages that are not next to each
//! other, and a placed resource is one range of its heap. So the layer
//! packs them itself under the restriction, which came to 387 MiB for
//! those 530 resources and 476 for the 644.
//!
//! **The members** are the title's objects at addresses in the pool
//! ([`member`], at `crate::resource` `create_at_address`; [`gone`] at their
//! end). The title places the pool and creates every object of it before
//! any is used, at start-up and again at a frame reset, where it frees the
//! reservation and takes a new one.
//!
//! **The layout** of a reservation is made at the first host copy asked
//! for in it ([`texture`], [`buffer`]): each member's size and alignment
//! from the device, the physical pages under it from `larp_hle`
//! (`crate::regions::pool_pages`), the members packed largest first at the
//! lowest offset where everything they would overlap shares a page with
//! them, and a heap of what that comes to. A host whose heaps hold one kind
//! of resource gets a heap for targets, one for other textures and one for
//! buffers. A member made after the layout, or whose description is not
//! the one laid out, gets memory of its own as before (counted).
//!
//! A placed resource holds its heap (private data), so a layout whose
//! reservation the title freed is dropped here and its heap goes with the
//! last resource in it.
//!
//! Sharing is for a card that has no room for a host copy each
//! (`crate::cardmem::share_pool_backing`); with room, nothing here is used.
//!
//! Lock order: [`STATE`] is taken under a texture's own lock
//! (`crate::resource` `hosted`); a buffer's copy asks for its place with no
//! lock of `crate::shadow`'s held. Under it only the reservations' lock
//! (`crate::regions`) is taken, and `larp_hle`'s table of pages is
//! asked without waiting for it. A place is fixed per member and nothing
//! is reserved by asking: a copy made and let go unused (another thread's
//! was stored first) leaves nothing behind.

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::{
    D3D12_FEATURE_D3D12_OPTIONS, D3D12_FEATURE_DATA_D3D12_OPTIONS, D3D12_HEAP_DESC, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
    D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES, D3D12_HEAP_FLAG_ALLOW_ONLY_RT_DS_TEXTURES, D3D12_HEAP_FLAG_NONE,
    D3D12_HEAP_FLAGS, D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_BUFFER,
    D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, D3D12_RESOURCE_HEAP_TIER_2, ID3D12Heap,
    ID3D12Resource,
};

const PAGE: usize = 64 << 10;

/// A title object at an address of the pool.
struct Member {
    /// The object (several may be made at one address; the last is the
    /// member).
    object: usize,
    /// The end of its title memory.
    end: usize,
    /// Its host copy's description (a buffer's: its bytes on 64 KiB), and
    /// the formats a texture's host copy is made castable to
    /// (`crate::formatviews::casts_for`).
    desc: D3D12_RESOURCE_DESC,
    casts: Box<[u32]>,
}

/// Where a member's host copy lies.
struct Place {
    heap: usize,
    offset: u64,
    desc: D3D12_RESOURCE_DESC,
}

/// A reservation's layout.
struct Layout {
    range: (usize, usize),
    /// Which placement of the pool it is of
    /// (`crate::regions::pool_placements`).
    placement: u64,
    heaps: Vec<ID3D12Heap>,
    places: HashMap<usize, Place>,
}

#[derive(Default)]
struct State {
    /// By address.
    members: BTreeMap<usize, Member>,
    layouts: Vec<Layout>,
    /// Reservations (with their placement) no heap could be made for: not
    /// tried again.
    refused: Vec<(usize, usize, u64)>,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for State {}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn state() -> std::sync::MutexGuard<'static, Option<State>> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

// Since the start.
const LAID_OUT: usize = 0;
const PLACED_TEXTURES: usize = 1;
const PLACED_BUFFERS: usize = 2;
/// A host copy asked for at a pool address that the layout does not have
/// (made after it), and one whose description is not the one laid out.
const LATE: usize = 3;
const UNLIKE: usize = 4;
/// The pages could not be asked without waiting; a heap was refused; a
/// placement was refused (the caller then makes the copy on its own).
const BUSY: usize = 5;
const NO_HEAP: usize = 6;
const REFUSED: usize = 7;
const COUNTS: usize = 8;
static COUNT: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];
/// Of the layout made last: members, the bytes of a host copy each, the
/// heaps' bytes.
static LAST: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// The title made `object`, of host description `desc`, at `[address,
/// end)` (a buffer's: its bytes on 64 KiB): a member, if the address is in
/// the pool.
/// `casts`: the formats a texture's host copy is made castable to.
pub(crate) fn member(object: usize, address: usize, end: usize, desc: D3D12_RESOURCE_DESC, casts: Box<[u32]>) {
    if crate::regions::pool_range_of(address).is_none() {
        return;
    }
    state().get_or_insert_with(State::default).members.insert(address, Member { object, end, desc, casts });
}

/// `object` at `address` ended.
pub(crate) fn gone(object: usize, address: usize) {
    let mut g = state();
    let Some(s) = g.as_mut() else { return };
    if s.members.get(&address).is_some_and(|m| m.object == object) {
        s.members.remove(&address);
    }
}

/// An alias pool reservation `[from, to)` was given back (e.g. on renderer
/// reset): drop its layouts and stale members immediately so old heaps are
/// not held alive alongside the new pool.
pub(crate) fn evict_range(from: usize, to: usize) {
    let placement = crate::regions::pool_placements();
    let mut g = state();
    let Some(s) = g.as_mut() else { return };
    let had_any = s.layouts.iter().any(|l| l.range.1 > from && l.range.0 < to);
    s.layouts.retain(|l| l.range.1 <= from || l.range.0 >= to);
    s.refused.retain(|r| r.1 <= from || r.0 >= to);
    let stale: Vec<usize> = s.members.range(from..to).map(|(&k, _)| k).collect();
    for k in stale {
        s.members.remove(&k);
    }
    if had_any && placement > 0 {
        STALE_BEFORE.fetch_max(placement, Relaxed);
    }
}

/// Where the host copy of the texture at `address`, of host description
/// `desc`, is placed: the heap, the offset, and the pool placement generation.
/// `None`: it is made with memory of its own.
pub(crate) fn texture(address: usize, desc: &D3D12_RESOURCE_DESC) -> Option<(ID3D12Heap, u64, u64)> {
    let found = place(address, desc);
    if found.is_some() {
        COUNT[PLACED_TEXTURES].fetch_add(1, Relaxed);
    }
    found
}

/// As [`texture`], for the host copy of the buffer at `address` of `size`
/// bytes (on 64 KiB).
pub(crate) fn buffer(address: usize, size: u64) -> Option<(ID3D12Heap, u64, u64)> {
    let found = place(address, &buffer_desc(size));
    if found.is_some() {
        COUNT[PLACED_BUFFERS].fetch_add(1, Relaxed);
    }
    found
}

/// A placement the host refused: the caller made the copy on its own.
pub(crate) fn refused() {
    COUNT[REFUSED].fetch_add(1, Relaxed);
}

/// Private data GUID storing the `u64` alias-pool placement generation on
/// every `ID3D12Resource` placed in an alias pool heap.
const PLACEMENT_KEY: windows::core::GUID = windows::core::GUID::from_u128(0x9a1c3f75_7d2e_4f68_a444_62e1d8b5f3ca);

/// Placement generation threshold: any alias-pool resource with
/// `1 <= placement < STALE_BEFORE` belongs to a superseded alias pool heap
/// and should be migrated/evicted on the submitting thread so the old ~600 MB
/// heap can be freed.
static STALE_BEFORE: AtomicU64 = AtomicU64::new(0);

/// Returns and clears the highest superseded placement threshold, or 0 if none.
pub(crate) fn take_stale_before() -> u64 {
    STALE_BEFORE.swap(0, Relaxed)
}

/// Returns the alias-pool placement generation attached to `resource`, or 0
/// if `resource` was not placed in an alias pool heap.
pub(crate) fn resource_placement(resource: &ID3D12Resource) -> u64 {
    let mut size = std::mem::size_of::<u64>() as u32;
    let mut value = 0u64;
    // SAFETY: plain query into an 8-byte stack buffer on a live resource.
    let ok = unsafe {
        resource.GetPrivateData(&PLACEMENT_KEY, &mut size, Some((&raw mut value).cast()))
    };
    if ok.is_ok() && size as usize == std::mem::size_of::<u64>() {
        value
    } else {
        0
    }
}

/// `resource`, placed in `heap` of `placement`, holds it until the host
/// destroys it. `false` where it cannot be made to (said once): the caller
/// lets the resource go and makes the copy on its own.
pub(crate) fn hold(resource: &ID3D12Resource, heap: &ID3D12Heap, placement: u64) -> bool {
    hold_with(
        |guid| unsafe { resource.SetPrivateDataInterface(guid, heap) },
        |guid| {
            let _ = unsafe { resource.SetPrivateDataInterface(guid, None) };
        },
        |guid, size, ptr| unsafe { resource.SetPrivateData(guid, size, Some(ptr)) },
        placement,
    )
}

fn hold_with(
    set_heap: impl FnOnce(&windows::core::GUID) -> windows::core::Result<()>,
    clear_heap: impl FnOnce(&windows::core::GUID),
    set_placement: impl FnOnce(&windows::core::GUID, u32, *const std::ffi::c_void) -> windows::core::Result<()>,
    placement: u64,
) -> bool {
    // {8E0B2F64-6C1D-4E57-9A33-51D0C7A4E2B9}
    const KEY: windows::core::GUID = windows::core::GUID::from_u128(0x8e0b2f64_6c1d_4e57_9a33_51d0c7a4e2b9);
    match set_heap(&KEY) {
        Ok(()) => {
            if let Err(e) = set_placement(
                &PLACEMENT_KEY,
                std::mem::size_of::<u64>() as u32,
                (&raw const placement).cast(),
            ) {
                clear_heap(&KEY);
                static SAID_TAG: std::sync::Once = std::sync::Once::new();
                SAID_TAG.call_once(|| tracing::warn!(error = %e, "alias pool: placement tag could not be attached; releasing heap hold (said once)"));
                return false;
            }
            true
        }
        Err(e) => {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| tracing::warn!(error = %e, "alias pool: a resource placed in its heap could not be made to hold the heap: made on its own (said once)"));
            false
        }
    }
}

#[cfg(test)]
mod poolheap_hold_tests {
    use super::hold_with;
    use windows::Win32::Foundation::E_OUTOFMEMORY;

    #[test]
    fn placement_write_failure_rolls_back_heap_interface_and_returns_false() {
        let mut cleared = false;
        let ok = hold_with(
            |_| Ok(()),
            |_| cleared = true,
            |_, _, _| Err(windows::core::Error::from(E_OUTOFMEMORY)),
            42,
        );
        assert!(!ok);
        assert!(cleared, "heap private-data interface must be cleared when placement tag fails");

        let mut cleared_ok = false;
        let ok2 = hold_with(|_| Ok(()), |_| cleared_ok = true, |_, _, _| Ok(()), 42);
        assert!(ok2);
        assert!(!cleared_ok);
    }
}

/// The description of a host buffer of `size` bytes, as
/// `Host::uav_buffer_from` makes it.
pub(crate) fn buffer_desc(size: u64) -> D3D12_RESOURCE_DESC {
    use windows::Win32::Graphics::Direct3D12::{D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_TEXTURE_LAYOUT_ROW_MAJOR};
    use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size.max(1),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    }
}

fn same(a: &D3D12_RESOURCE_DESC, b: &D3D12_RESOURCE_DESC) -> bool {
    (a.Dimension, a.Width, a.Height, a.DepthOrArraySize, a.MipLevels, a.Format, a.SampleDesc.Count, a.SampleDesc.Quality, a.Flags)
        == (b.Dimension, b.Width, b.Height, b.DepthOrArraySize, b.MipLevels, b.Format, b.SampleDesc.Count, b.SampleDesc.Quality, b.Flags)
}

fn place(address: usize, desc: &D3D12_RESOURCE_DESC) -> Option<(ID3D12Heap, u64, u64)> {
    let (range, placement) = crate::regions::pool_range_and_placement(address)?;
    if !crate::cardmem::share_pool_backing() {
        return None;
    }
    let mut g = state();
    let s = g.as_mut()?;
    if !s.layouts.iter().any(|l| l.range == range && l.placement == placement) {
        // The layouts of placements before this one go, and of reservations
        // the title freed: schedule migration/eviction of any lingering
        // references so the old ~600 MB heaps can be freed.
        let had_older = s.layouts.iter().any(|l| l.placement < placement);
        let live = crate::regions::pool_ranges();
        s.layouts.retain(|l| l.placement == placement && live.contains(&l.range));
        s.refused.retain(|r| r.2 == placement && live.contains(&(r.0, r.1)));
        if had_older {
            STALE_BEFORE.fetch_max(placement, Relaxed);
        }
        if s.refused.contains(&(range.0, range.1, placement)) {
            return None;
        }
        match lay_out(&s.members, range, placement) {
            Ok(layout) => s.layouts.push(layout),
            Err(Why::Busy) => {
                COUNT[BUSY].fetch_add(1, Relaxed);
                return None;
            }
            Err(Why::NoHeap) => {
                COUNT[NO_HEAP].fetch_add(1, Relaxed);
                s.refused.push((range.0, range.1, placement));
                return None;
            }
        }
    }
    let layout = s.layouts.iter().find(|l| l.range == range && l.placement == placement)?;
    let Some(place) = layout.places.get(&address) else {
        COUNT[LATE].fetch_add(1, Relaxed);
        return None;
    };
    if !same(&place.desc, desc) {
        COUNT[UNLIKE].fetch_add(1, Relaxed);
        return None;
    }
    Some((layout.heaps[place.heap].clone(), place.offset, placement))
}

enum Why {
    Busy,
    NoHeap,
}

/// Which heap a resource of `desc` goes in on a host whose heaps hold one
/// kind: targets, other textures, buffers.
fn kind(desc: &D3D12_RESOURCE_DESC) -> usize {
    if desc.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
        2
    } else if (desc.Flags & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL)).0 != 0 {
        0
    } else {
        1
    }
}

/// The residency priority the alias pool's heaps are given: none (the
/// driver's default) unless `LARP_ALIAS_RESIDENCY_HIGH` is `1`, `on`, `true`
/// or `yes`. High applies to a whole heap, idle pieces included, and has not
/// been measured on a card over its budget, so it is asked for, not assumed.
/// Set through [`crate::residency`], so `LARP_RESIDENCY_PRIORITY=0` turns
/// it off too and a refused call is logged and counted there.
/// WDDM residency priority for alias-pool heap `heap_index`: Tier-2 unified
/// heaps (`one_heap`) and Tier-1 RT/DS heaps (`heap_index == 0`) hold active
/// render targets and depth buffers (`Critical`), while Tier-1 non-RT/DS
/// texture and buffer heaps hold per-pass UAV/scratch resources (`Elevated`).
fn heap_residency_priority(one_heap: bool, heap_index: usize) -> crate::residency::Priority {
    if one_heap || heap_index == 0 {
        crate::residency::Priority::Critical
    } else {
        crate::residency::Priority::Elevated
    }
}

fn residency_priority() -> Option<crate::residency::Priority> {
    static ASKED: std::sync::LazyLock<Option<crate::residency::Priority>> =
        std::sync::LazyLock::new(|| priority_asked(std::env::var("LARP_ALIAS_RESIDENCY_HIGH").ok().as_deref()));
    *ASKED
}

fn priority_asked(value: Option<&str>) -> Option<crate::residency::Priority> {
    value
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes"))
        .then_some(crate::residency::Priority::Critical)
}

/// How far the host copies of two members may overlap, in bytes (`[i][j]`):
/// the bytes the two have in common on the console (where their byte ranges of
/// one physical page meet, summed over the pages; `by_page` lists each page's
/// members as `(member, from, to)` in the page), scaled to each one's host copy
/// (`sizes`: host bytes, title bytes), the smaller of the two (larpcity/larp#1816).
fn allowances<'a>(by_page: impl Iterator<Item = &'a Vec<(usize, usize, usize)>>, sizes: &[(u64, u64)]) -> Vec<Vec<u64>> {
    let n = sizes.len();
    let mut common = vec![vec![0u64; n]; n];
    for there in by_page {
        for &(i, from_i, to_i) in there {
            for &(j, from_j, to_j) in there {
                if i != j && from_i < to_j && from_j < to_i {
                    common[i][j] += (to_i.min(to_j) - from_i.max(from_j)) as u64;
                }
            }
        }
    }
    let scaled = |bytes: u64, k: usize| (u128::from(bytes) * u128::from(sizes[k].0) / u128::from(sizes[k].1.max(1))) as u64;
    (0..n).map(|i| (0..n).map(|j| scaled(common[i][j], i).min(scaled(common[i][j], j))).collect()).collect()
}

/// Whether one placed at `[at, end)` may lie with one at `[from, to)` that
/// it may overlap by `allow` bytes ([`allowances`]).
fn may_overlap(from: u64, to: u64, at: u64, end: u64, allow: u64) -> bool {
    to.min(end).saturating_sub(from.max(at)) <= allow
}

/// The layout of reservation `range`, the pool's `placement`th, for
/// `members` (module comment).
fn lay_out(members: &BTreeMap<usize, Member>, range: (usize, usize), placement: u64) -> Result<Layout, Why> {
    let host = crate::host::host().ok_or(Why::NoHeap)?;
    let pages = crate::regions::pool_pages(range.0, range.1).ok_or(Why::Busy)?;
    // (The pages come in address order.)
    let under = |from: usize, to: usize| {
        let first = pages.partition_point(|p| p.0 < from & !(PAGE - 1));
        pages[first..].iter().take_while(move |p| p.0 < to).copied()
    };
    struct One {
        address: usize,
        desc: D3D12_RESOURCE_DESC,
        size: u64,
        alignment: u64,
        heap: usize,
        /// Its bytes of title memory.
        title: u64,
    }
    let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
    // SAFETY: a plain query into a structure of the size given.
    let one_heap = unsafe {
        host.device.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS,
            (&raw mut options).cast(),
            size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS>() as u32,
        )
    }
    .is_ok()
        && options.ResourceHeapTier.0 >= D3D12_RESOURCE_HEAP_TIER_2.0;
    let mut ones: Vec<One> = Vec::new();
    let mut by_page: HashMap<[usize; 2], Vec<(usize, usize, usize)>> = HashMap::new();
    for (&address, m) in members.range(range.0..range.1) {
        // One the title gave no pages has no memory of the pool's.
        let mut any = false;
        for (at, page) in under(address, m.end) {
            let from = address.max(at) - at;
            let to = m.end.min(at + PAGE) - at;
            by_page.entry(page).or_default().push((ones.len(), from, to));
            any = true;
        }
        if !any {
            continue;
        }
        let (size, alignment) = if m.desc.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
            (m.desc.Width.next_multiple_of(PAGE as u64), PAGE as u64)
        } else {
            // SAFETY: a plain query on a live device.
            let info = unsafe { host.device.GetResourceAllocationInfo(0, &[m.desc]) };
            if info.SizeInBytes == u64::MAX || info.Alignment == 0 {
                by_page.values_mut().for_each(|v| v.retain(|&(i, ..)| i != ones.len()));
                continue;
            }
            // What it takes made castable, where the host says: no less
            // than that.
            let castable = castable_info(host, &m.desc, &m.casts);
            (
                info.SizeInBytes.max(castable.map_or(0, |c| c.0)),
                info.Alignment.max(castable.map_or(0, |c| c.1)).max(PAGE as u64),
            )
        };
        ones.push(One {
            address,
            desc: m.desc,
            size,
            alignment,
            heap: if one_heap { 0 } else { kind(&m.desc) },
            title: (m.end - address) as u64,
        });
    }
    let sizes: Vec<(u64, u64)> = ones.iter().map(|o| (o.size, o.title)).collect();
    let allow = allowances(by_page.values(), &sizes);
    // Largest first, each at the lowest offset (0, or the end of one
    // placed) where it overlaps everything placed by no more than the two
    // may ([`allowances`]).
    let mut order: Vec<usize> = (0..ones.len()).collect();
    order.sort_by_key(|&i| (std::cmp::Reverse(ones[i].size), ones[i].address));
    let heaps_n = if one_heap { 1 } else { 3 };
    let mut placed: Vec<Vec<(u64, u64, usize)>> = vec![Vec::new(); heaps_n];
    let mut ends: Vec<Vec<u64>> = vec![vec![0]; heaps_n];
    let mut offsets = vec![0u64; ones.len()];
    for &i in &order {
        let one = &ones[i];
        let there = &mut placed[one.heap];
        let at = ends[one.heap]
            .iter()
            .map(|&end| end.next_multiple_of(one.alignment))
            .find(|&at| there.iter().all(|&(from, to, j)| may_overlap(from, to, at, at + one.size, allow[i][j])))
            .unwrap_or(0);
        offsets[i] = at;
        there.push((at, at + one.size, i));
        let end = at + one.size;
        let ends = &mut ends[one.heap];
        if let Err(spot) = ends.binary_search(&end) {
            ends.insert(spot, end);
        }
    }
    let flags: [D3D12_HEAP_FLAGS; 3] = if one_heap {
        [D3D12_HEAP_FLAG_NONE; 3]
    } else {
        [D3D12_HEAP_FLAG_ALLOW_ONLY_RT_DS_TEXTURES, D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS]
    };
    let mut heaps: Vec<ID3D12Heap> = Vec::new();
    let mut held = 0u64;
    for (n, there) in placed.iter().enumerate() {
        let top = there.iter().map(|p| p.1).max().unwrap_or(0).max(PAGE as u64).next_multiple_of(PAGE as u64);
        let alignment = there.iter().map(|p| ones[p.2].alignment).max().unwrap_or(PAGE as u64);
        let desc = D3D12_HEAP_DESC {
            SizeInBytes: top.next_multiple_of(alignment),
            Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
            Alignment: alignment,
            Flags: flags[n],
        };
        let mut heap: Option<ID3D12Heap> = None;
        // SAFETY: plain creation.
        let made = unsafe { host.device.CreateHeap(&desc, &mut heap) };
        let Some(heap) = made.as_ref().ok().and(heap) else {
            tracing::warn!(
                error = ?made.err(),
                bytes = desc.SizeInBytes,
                "alias pool: no heap for its host copies: each gets memory of its own"
            );
            return Err(Why::NoHeap);
        };
        crate::hostmem::heap(crate::hostmem::Pool::AliasPool, &heap);
        crate::host::name(&heap, || format!("the alias pool {:#x}+{:#x}, heap {n}", range.0, range.1 - range.0));
        let priority = residency_priority().unwrap_or_else(|| heap_residency_priority(one_heap, n));
        crate::residency::set_heap(&host.device, &heap, priority);
        held += desc.SizeInBytes;
        heaps.push(heap);
    }
    let own: u64 = ones.iter().map(|o| o.size).sum();
    COUNT[LAID_OUT].fetch_add(1, Relaxed);
    LAST[0].store(ones.len() as u64, Relaxed);
    LAST[1].store(own, Relaxed);
    LAST[2].store(held, Relaxed);
    tracing::debug!(
        "alias pool: {:#x}+{:#x} laid out on the host: {} members of {} with pages under them, {} MB with memory of its \
         own each, {} MB in {} heap(s), members overlapping only where the title has them share a page",
        range.0,
        range.1 - range.0,
        ones.len(),
        members.range(range.0..range.1).count(),
        own >> 20,
        held >> 20,
        heaps.len(),
    );
    let places = ones
        .iter()
        .enumerate()
        .map(|(i, o)| (o.address, Place { heap: o.heap, offset: offsets[i], desc: o.desc }))
        .collect();
    Ok(Layout { range, placement, heaps, places })
}

/// The size and alignment of a texture of `desc` made castable to `casts`,
/// where there are any and the host has the call that says.
pub(crate) fn castable_info(host: &crate::host::Host, desc: &D3D12_RESOURCE_DESC, casts: &[u32]) -> Option<(u64, u64)> {
    use windows::Win32::Graphics::Direct3D12::{D3D12_MIP_REGION, D3D12_RESOURCE_DESC1, ID3D12Device12};
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;
    use windows::core::Interface;
    if casts.is_empty() {
        return None;
    }
    let device: ID3D12Device12 = host.device.cast().ok()?;
    let desc1 = D3D12_RESOURCE_DESC1 {
        Dimension: desc.Dimension,
        Alignment: desc.Alignment,
        Width: desc.Width,
        Height: desc.Height,
        DepthOrArraySize: desc.DepthOrArraySize,
        MipLevels: desc.MipLevels,
        Format: desc.Format,
        SampleDesc: desc.SampleDesc,
        Layout: desc.Layout,
        Flags: desc.Flags,
        SamplerFeedbackMipRegion: D3D12_MIP_REGION::default(),
    };
    let formats: Vec<DXGI_FORMAT> = casts.iter().map(|&f| DXGI_FORMAT(f as i32)).collect();
    let (count, list) = (formats.len() as u32, formats.as_ptr());
    // SAFETY: one description, its one list of `count` formats.
    let info = unsafe { device.GetResourceAllocationInfo3(0, 1, &desc1, Some(&count), Some(&list), None) };
    (info.SizeInBytes != u64::MAX && info.Alignment != 0).then_some((info.SizeInBytes, info.Alignment))
}

/// The diagnostics report's line.
#[cfg(feature = "diagnostics")]
pub(crate) fn report() {
    let c: [u64; COUNTS] = std::array::from_fn(|i| COUNT[i].load(Relaxed));
    let members = state().as_ref().map_or(0, |s| s.members.len());
    tracing::debug!(
        "memory of the alias pool, shared on the host (on: {}): {members} title objects in it now; layouts made {}, the last \
         of {} members, {} MB with memory of its own each, {} MB in its heaps; host copies placed in a heap since the start: \
         {} textures, {} buffers; made with memory of their own: {} not in the layout (made after it), {} of another \
         description than laid out, {} whose placement the host refused (each expected 0); layouts put off because the \
         pages' table was busy {}, heaps refused {}",
        u8::from(crate::cardmem::share_pool_backing()),
        c[LAID_OUT],
        LAST[0].load(Relaxed),
        LAST[1].load(Relaxed) >> 20,
        LAST[2].load(Relaxed) >> 20,
        c[PLACED_TEXTURES],
        c[PLACED_BUFFERS],
        c[LATE],
        c[UNLIKE],
        c[REFUSED],
        c[BUSY],
        c[NO_HEAP],
    );
}

#[cfg(test)]
mod tests {
    use super::priority_asked;
    use crate::residency::Priority;

    #[test]
    fn alias_pool_heaps_get_high_residency_only_when_asked() {
        for unset in [None, Some(""), Some("0"), Some("off"), Some("high")] {
            assert_eq!(priority_asked(unset), None, "{unset:?}");
        }
        for on in ["1", " 1 ", "on", "True", "yes"] {
            assert_eq!(priority_asked(Some(on)), Some(Priority::Critical), "{on}");
        }
    }

    #[test]
    fn overlap_is_limited_to_the_bytes_in_common() {
        use super::allowances;
        let page = vec![(0, 0, 0x8000), (1, 0x8000, 0x10000), (2, 0x4000, 0x10000)];
        let sizes = [(0x10000, 0x8000), (0x8000, 0x8000), (0xc000, 0xc000)];
        let allow = allowances([&page].into_iter(), &sizes);
        assert_eq!(allow[0][1], 0);
        assert_eq!(allow[1][0], 0);
        assert_eq!(allow[0][2], 0x4000);
        assert_eq!(allow[2][0], 0x4000);
        assert_eq!(allow[1][2], 0x8000);
        assert_eq!(allow[0][0], 0);
    }

    #[test]
    fn common_bytes_add_up_over_pages() {
        use super::allowances;
        let a = vec![(0, 0, 0x10000), (1, 0x8000, 0x10000)];
        let b = vec![(0, 0, 0x10000), (1, 0, 0x10000)];
        let sizes = [(0x20000, 0x20000), (0x18000, 0x18000)];
        let allow = allowances([&a, &b].into_iter(), &sizes);
        assert_eq!(allow[0][1], 0x18000);
    }

    #[test]
    fn overlap_test() {
        use super::may_overlap;
        assert!(may_overlap(0, 0x1000, 0x2000, 0x3000, 0));
        assert!(may_overlap(0, 0x1000, 0x1000, 0x2000, 0));
        assert!(may_overlap(0, 0x2000, 0x1000, 0x3000, 0x1000));
        assert!(!may_overlap(0, 0x2000, 0x1000, 0x3000, 0xfff));
        assert!(!may_overlap(0, 0x4000, 0x1000, 0x2000, 0));
    }
}
