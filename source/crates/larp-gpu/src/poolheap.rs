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
//! **Tiled** (1.3.29, from LarpCity #5693 with its reviews' fixes). A
//! placed resource is one range of its heap, so the packing above holds
//! more than the title's pages do. Where the host has one heap for any
//! resource and tiled resources of the second tier (discrete NVIDIA on
//! Windows; `LARP_ALIAS_TILES=0` keeps the placed layout), the copies are
//! reserved instead and their 64 KiB tiles mapped to the heap's tiles as
//! the title maps its pages ([`tile_layout`], [`map`]): a heap tile for
//! each of the title's pages, each copy's tiles over its pages in address
//! order. The restriction holds tile by tile: a heap tile holds only
//! members that share bytes with each other on the console (as
//! [`allowances`] asks of placed ones; members that share a page but no
//! bytes of it get tiles of their own, [`page_groups`]). A copy larger than
//! the title's takes tiles past its pages wherever every member there
//! shares with it; what the host refuses to reserve (depth and stencil, a
//! texture it gives no size in tiles, a 3D one under the third tier) is
//! placed whole in the same heap, over the pages of its own. The mappings
//! go to the graphics queue ahead of the first list or copy that can reach
//! them ([`send`]: the submission's lists, the copy queue's uploads behind
//! a fence, the texture objects' uploads), and what they name is kept until
//! that submission has finished (`crate::host::retire`).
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
use std::sync::atomic::{
    AtomicBool, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};
use std::sync::{Arc, Mutex};

use windows::Win32::Graphics::Direct3D12::{
    D3D12_FEATURE_D3D12_OPTIONS, D3D12_FEATURE_DATA_D3D12_OPTIONS, D3D12_HEAP_DESC, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
    D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES, D3D12_HEAP_FLAG_ALLOW_ONLY_RT_DS_TEXTURES, D3D12_HEAP_FLAG_NONE,
    D3D12_HEAP_FLAGS, D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_BUFFER,
    D3D12_RESOURCE_DIMENSION_TEXTURE3D, D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
    D3D12_RESOURCE_HEAP_TIER_2, D3D12_TEXTURE_LAYOUT_64KB_UNDEFINED_SWIZZLE, D3D12_TILE_MAPPING_FLAG_NONE,
    D3D12_TILE_REGION_SIZE, D3D12_TILED_RESOURCE_COORDINATE, D3D12_TILED_RESOURCES_TIER_2, D3D12_TILED_RESOURCES_TIER_3,
    ID3D12Heap, ID3D12Resource,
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
    /// In a layout of tiles: the heap tile of each of its tiles.
    tiles: Option<Arc<[u32]>>,
}

/// Where a host copy goes ([`texture`], [`buffer`]): placed in a heap at an
/// offset, or reserved with its tiles mapped to the heap's tiles named
/// ([`map`]).
pub(crate) enum Where {
    Placed(ID3D12Heap, u64),
    Tiled(ID3D12Heap, Arc<[u32]>),
}

/// A reservation's layout.
struct Layout {
    range: (usize, usize),
    /// Which placement of the pool it is of
    /// (`crate::regions::pool_placements`).
    placement: u64,
    heaps: Vec<ID3D12Heap>,
    bytes: u64,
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
/// Pages were busy or the reservation changed; a heap was refused; a
/// placement was refused (the caller then makes the copy on its own).
const BUSY: usize = 5;
const NO_HEAP: usize = 6;
const REFUSED: usize = 7;
/// A reserved copy with more tiles than laid out: made on its own.
const MORE_TILES: usize = 8;
/// Host copies reserved and mapped in tiles.
const TILED: usize = 9;
const COUNTS: usize = 10;
static COUNT: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];
/// Last attempt: members, independent estimate, planned and allocated bytes.
static LAST: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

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
/// `desc`, goes ([`Where`]), and the pool placement generation.
/// `None`: it is made with memory of its own.
pub(crate) fn texture(address: usize, desc: &D3D12_RESOURCE_DESC) -> Option<(Where, u64)> {
    let found = place(address, desc);
    if found.is_some() {
        COUNT[PLACED_TEXTURES].fetch_add(1, Relaxed);
    }
    found
}

/// As [`texture`], for the host copy of the buffer at `address` of `size`
/// bytes (on 64 KiB).
pub(crate) fn buffer(address: usize, size: u64) -> Option<(Where, u64)> {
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

/// The private data under which a placed resource holds its heap ([`hold`]).
// {8E0B2F64-6C1D-4E57-9A33-51D0C7A4E2B9}
const KEY: windows::core::GUID = windows::core::GUID::from_u128(0x8e0b2f64_6c1d_4e57_9a33_51d0c7a4e2b9);

/// Whether host resource `resource` was placed in a pool's heap ([`hold`]):
/// its memory is other members' too, so what it held before the title took
/// it into use again is not what it was left with (LarpCity #6271, water
/// fringes #5320; read by `crate::barriers::taken`).
pub(crate) fn pooled(resource: &ID3D12Resource) -> bool {
    let mut size = 0u32;
    // SAFETY: a plain query on a live object; no data is asked for, only its size.
    let asked = unsafe { resource.GetPrivateData(&KEY, &mut size, None) };
    held(&asked, size)
}

/// Whether a size query of private data ([`pooled`]) found some: the runtime
/// answers it with S_OK and the size; an answer of DXGI_ERROR_MORE_DATA (the
/// contract of a buffer too small) with a size is taken as found too.
fn held(asked: &windows::core::Result<()>, size: u32) -> bool {
    use windows::Win32::Graphics::Dxgi::DXGI_ERROR_MORE_DATA;
    size != 0 && asked.as_ref().map_or_else(|e| e.code() == DXGI_ERROR_MORE_DATA, |()| true)
}

#[cfg(test)]
mod held_tests {
    use super::held;
    use windows::Win32::Graphics::Dxgi::{DXGI_ERROR_MORE_DATA, DXGI_ERROR_NOT_FOUND};

    /// A size query that found data says so by either answer, with a size.
    #[test]
    fn found_by_either_answer_with_a_size() {
        assert!(held(&Ok(()), 8));
        assert!(held(&Err(DXGI_ERROR_MORE_DATA.into()), 8));
        assert!(!held(&Ok(()), 0));
        assert!(!held(&Err(DXGI_ERROR_NOT_FOUND.into()), 8));
    }
}

fn hold_with(
    set_heap: impl FnOnce(&windows::core::GUID) -> windows::core::Result<()>,
    clear_heap: impl FnOnce(&windows::core::GUID),
    set_placement: impl FnOnce(&windows::core::GUID, u32, *const std::ffi::c_void) -> windows::core::Result<()>,
    placement: u64,
) -> bool {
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

fn place(address: usize, desc: &D3D12_RESOURCE_DESC) -> Option<(Where, u64)> {
    let (range, placement) = crate::regions::pool_range_and_placement(address)?;
    if !crate::cardmem::share_pool_backing() && !crate::cardmem::may_share_by_need() {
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
            Err(why @ (Why::NoHeap | Why::Room)) => {
                COUNT[NO_HEAP].fetch_add(u64::from(matches!(why, Why::NoHeap)), Relaxed);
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
    let heap = layout.heaps[place.heap].clone();
    Some((
        match &place.tiles {
            Some(tiles) => Where::Tiled(heap, tiles.clone()),
            None => Where::Placed(heap, place.offset),
        },
        placement,
    ))
}

/// Whether the pool's copies may be reserved and mapped in tiles on this
/// host (module comment, "Tiled"): one heap of any resource, tiled
/// resources of the second tier, discrete NVIDIA on Windows (measured
/// there only: other adapters keep the placed layout until they are
/// tried), not turned off (`LARP_ALIAS_TILES=0`), and no capture that asks
/// for whole resources (`LARP_RT_WHOLE`).
fn tiles_on(host: &crate::host::Host, one_heap: bool, tier: i32) -> bool {
    one_heap
        && tier >= D3D12_TILED_RESOURCES_TIER_2.0
        && host.is_discrete_nvidia()
        && !crate::host::on_wine()
        && tiles_asked(std::env::var_os("LARP_ALIAS_TILES").map(|_| larp_core::switch::on("LARP_ALIAS_TILES")))
        && !larp_core::switch::on("LARP_RT_WHOLE")
}

/// `LARP_ALIAS_TILES` unset or on: tiles; set off: placed.
fn tiles_asked(set: Option<bool>) -> bool {
    set.unwrap_or(true)
}

/// The bytes a reserved texture of `desc` takes in tiles (as the host lays
/// it out in 64 KiB tiles of undefined swizzle), made castable to `casts`
/// where there are any: `None` where the host gives no size (it would
/// refuse to reserve it: a 1D texture, 2x and 8x multisampling, NV12).
fn tiled_size(host: &crate::host::Host, desc: &D3D12_RESOURCE_DESC, casts: &[u32]) -> Option<u64> {
    let reserved = reserved_desc(desc);
    // SAFETY: a plain query on a live device.
    let info = unsafe { host.device.GetResourceAllocationInfo(0, &[reserved]) };
    if info.SizeInBytes == u64::MAX || info.Alignment == 0 {
        return None;
    }
    Some(info.SizeInBytes.max(castable_info(host, &reserved, casts).map_or(0, |c| c.0)))
}

/// `desc` as a reserved resource is made: a texture in 64 KiB tiles.
pub(crate) fn reserved_desc(desc: &D3D12_RESOURCE_DESC) -> D3D12_RESOURCE_DESC {
    let mut desc = *desc;
    if desc.Dimension != D3D12_RESOURCE_DIMENSION_BUFFER {
        desc.Layout = D3D12_TEXTURE_LAYOUT_64KB_UNDEFINED_SWIZZLE;
    }
    desc.Alignment = 0;
    desc
}

/// Mappings to send ahead of the first work that can reach them ([`send`]):
/// each resource, its heap, the heap's tile ranges (first, count) its tiles
/// go to in order, and its tiles.
struct Mapping {
    resource: ID3D12Resource,
    heap: ID3D12Heap,
    ranges: Vec<(u32, u32)>,
    tiles: u32,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Mapping {}

static MAPPINGS: Mutex<Vec<Mapping>> = Mutex::new(Vec::new());
static MAPPINGS_DUE: AtomicBool = AtomicBool::new(false);

/// The heap tiles `tiles` names, as ranges of tiles next to each other.
fn ranges(tiles: &[u32]) -> Vec<(u32, u32)> {
    let mut out: Vec<(u32, u32)> = Vec::new();
    for &t in tiles {
        match out.last_mut() {
            Some((first, count)) if *first + *count == t => *count += 1,
            _ => out.push((t, 1)),
        }
    }
    out
}

/// Reserved `resource` ([`Where::Tiled`]) of placement `placement` gets its
/// tiles mapped to `heap`'s tiles `tiles` names, on the graphics queue
/// ahead of the first work that can reach it ([`send`]), and holds the heap
/// ([`hold`]). `false` where it has more tiles than laid out (counted) or
/// cannot hold the heap (counted as refused): the caller lets it go and
/// makes the copy on its own, and counts nothing more.
pub(crate) fn map(resource: &ID3D12Resource, heap: &ID3D12Heap, tiles: &[u32], placement: u64) -> bool {
    let Some(host) = crate::host::host() else {
        refused();
        return false;
    };
    let mut count = 0u32;
    // SAFETY: a plain query on a live reserved resource; only the count is
    // asked for.
    unsafe { host.device.GetResourceTiling(resource, Some(&mut count), None, None, None, 0, std::ptr::null_mut()) };
    if count == 0 || count as usize > tiles.len() {
        COUNT[MORE_TILES].fetch_add(1, Relaxed);
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::warn!(
                tiles = count,
                laid_out = tiles.len(),
                "alias pool: a reserved host copy has more tiles than laid out: made on its own (said once; counted)"
            );
        });
        return false;
    }
    if !hold(resource, heap, placement) {
        refused();
        return false;
    }
    let mapping = Mapping { resource: resource.clone(), heap: heap.clone(), ranges: ranges(&tiles[..count as usize]), tiles: count };
    MAPPINGS.lock().unwrap_or_else(|e| e.into_inner()).push(mapping);
    MAPPINGS_DUE.store(true, Release);
    COUNT[TILED].fetch_add(1, Relaxed);
    true
}

/// The mappings made since the last send ([`map`]), on the graphics queue
/// now (under the submission lock): ahead of the submission's lists
/// (`Host::submit`, beside `crate::sparse`'s), of the copy queue's uploads
/// into the pool's buffers (`Host::small_send`, which then puts the copy
/// queue behind the mappings' fence) and of the texture objects' uploads
/// (`Host::object_send`). New mappings, which nothing sent before reaches;
/// the fence the copy queue waits for is signalled behind them
/// (`Host::geometry_tiles_sent`, LarpCity vodka's Wave 6C). What they name
/// is kept until the submissions running now have finished: the queue can
/// still be waiting when `UpdateTileMappings` returns, and the title may
/// let a copy go first (a lost race in `crate::shadow`, a frame reset).
/// `true` if any were sent.
pub(crate) fn send(host: &crate::host::Host) -> bool {
    if !MAPPINGS_DUE.swap(false, Acquire) {
        return false;
    }
    let mappings = std::mem::take(&mut *MAPPINGS.lock().unwrap_or_else(|e| e.into_inner()));
    if mappings.is_empty() {
        return false;
    }
    host.tiles_send(false, |queue| {
        for m in &mappings {
            let first = [D3D12_TILED_RESOURCE_COORDINATE::default()];
            let size = [D3D12_TILE_REGION_SIZE { NumTiles: m.tiles, UseBox: false.into(), ..Default::default() }];
            let starts: Vec<u32> = m.ranges.iter().map(|r| r.0).collect();
            let counts: Vec<u32> = m.ranges.iter().map(|r| r.1).collect();
            // SAFETY: our queue, a live reserved resource and heap; one
            // region of every tile of the resource, from its first, in the
            // resource's tile order; ranges as many as their arrays, inside
            // the heap (laid out so).
            unsafe {
                queue.UpdateTileMappings(
                    &m.resource,
                    1,
                    Some(first.as_ptr()),
                    Some(size.as_ptr()),
                    &m.heap,
                    starts.len() as u32,
                    None,
                    Some(starts.as_ptr()),
                    Some(counts.as_ptr()),
                    D3D12_TILE_MAPPING_FLAG_NONE,
                );
            }
        }
    });
    host.geometry_tiles_sent();
    crate::host::retire(mappings);
    true
}

enum Why {
    Busy,
    NoHeap,
    /// Independent copies were selected by the admission or savings check.
    Room,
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
#[cfg(test)]
fn allowances<'a>(by_page: impl Iterator<Item = &'a Vec<(usize, usize, usize)>>, sizes: &[(u64, u64)]) -> Vec<Vec<u64>> {
    scaled_allowances(&common_bytes(by_page, sizes.len()), sizes)
}

/// The bytes each two of `n` members have in common on the console
/// (`[i][j]`; `by_page` as [`allowances`] takes it). Two with any are never
/// in use at once there, which is what lets their host copies share memory.
fn common_bytes<'a>(by_page: impl Iterator<Item = &'a Vec<(usize, usize, usize)>>, n: usize) -> Vec<Vec<u64>> {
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
    common
}

/// [`allowances`] from the bytes in common ([`common_bytes`]).
fn scaled_allowances(common: &[Vec<u64>], sizes: &[(u64, u64)]) -> Vec<Vec<u64>> {
    let n = sizes.len();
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
        independent: u64,
        alignment: u64,
        heap: usize,
        /// Its bytes of title memory.
        title: u64,
        /// In a layout of tiles: placed whole, not reserved (module
        /// comment, "Tiled").
        whole: bool,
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
    let tier = options.TiledResourcesTier.0;
    let tiled = tiles_on(host, one_heap, tier);
    let mut ones: Vec<One> = Vec::new();
    let mut by_page: HashMap<[usize; 2], Vec<(usize, usize, usize)>> = HashMap::new();
    // Each member's pages, in address order, each once (for tiles).
    let mut pages_of: Vec<Vec<[usize; 2]>> = Vec::new();
    for (&address, m) in members.range(range.0..range.1) {
        // One the title gave no pages has no memory of the pool's.
        let mut its: Vec<[usize; 2]> = Vec::new();
        for (at, page) in under(address, m.end) {
            let from = address.max(at) - at;
            let to = m.end.min(at + PAGE) - at;
            by_page.entry(page).or_default().push((ones.len(), from, to));
            if !its.contains(&page) {
                its.push(page);
            }
        }
        if its.is_empty() {
            continue;
        }
        let (size, independent, alignment, whole) = if m.desc.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
            let bytes = m.desc.Width.next_multiple_of(PAGE as u64);
            (bytes, bytes, PAGE as u64, false)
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
            // In tiles: what it takes laid out so; placed whole where the
            // host gives no size in tiles (it would refuse to reserve it,
            // LarpCity #5693's review: 17 of 61 fell back to memory of
            // their own), for depth and stencil, and for a 3D texture under
            // the third tier.
            let in_tiles = if tiled { tiled_size(host, &m.desc, &m.casts) } else { None };
            let whole = tiled
                && (in_tiles.is_none()
                    || (m.desc.Flags & D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL).0 != 0
                    || (m.desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D && tier < D3D12_TILED_RESOURCES_TIER_3.0));
            let independent = info.SizeInBytes.max(castable.map_or(0, |c| c.0));
            (
                independent.max(in_tiles.unwrap_or(0)),
                independent,
                info.Alignment.max(castable.map_or(0, |c| c.1)).max(PAGE as u64),
                whole,
            )
        };
        pages_of.push(its);
        ones.push(One {
            address,
            desc: m.desc,
            size,
            independent,
            alignment,
            heap: if one_heap { 0 } else { kind(&m.desc) },
            title: (m.end - address) as u64,
            whole,
        });
    }
    // One budget sample for the decision and the log.
    let own: u64 = ones.iter().map(|o| o.independent).sum();
    let figures = crate::cardmem::figures();
    let budget = figures.map_or(0, |f| f.budget);
    let target = figures.map_or(0, |f| f.target());
    let said = format!(
        "alias pool: {} members, independent estimate {} MiB, budget {} MiB, target {} MiB",
        ones.len(),
        own >> 20,
        budget >> 20,
        target >> 20,
    );
    LAST[0].store(ones.len() as u64, Relaxed);
    LAST[1].store(own, Relaxed);
    LAST[2].store(0, Relaxed);
    LAST[3].store(0, Relaxed);
    let Some(sharing) = crate::cardmem::share_pool_of(own, figures) else {
        tracing::info!("{said}: independent backing by admission policy");
        return Err(Why::Room);
    };
    let common = common_bytes(by_page.values(), ones.len());
    let heaps_n = if one_heap { 1 } else { 3 };
    let mut offsets = vec![0u64; ones.len()];
    let mut tile_maps: Vec<Option<Arc<[u32]>>> = vec![None; ones.len()];
    // Each heap's bytes and alignment.
    let mut extents: Vec<(u64, u64)> = vec![(0, PAGE as u64); heaps_n];
    if tiled {
        // Tiles (module comment, "Tiled"): two members may share a tile
        // where they have bytes in common on the console.
        let shares: Vec<Vec<bool>> = common.iter().map(|row| row.iter().map(|&b| b > 0).collect()).collect();
        let sizes: Vec<(u64, u64)> = ones.iter().map(|o| (o.size, o.alignment)).collect();
        let whole: Vec<bool> = ones.iter().map(|o| o.whole).collect();
        let keys = page_groups(&sizes, &pages_of, &shares);
        let (at, maps, top) = tile_layout(&sizes, &whole, &keys, &shares);
        offsets = at;
        for (i, map) in maps.into_iter().enumerate() {
            tile_maps[i] = map.map(Into::into);
        }
        let alignment = ones.iter().filter(|o| o.whole).map(|o| o.alignment).max().unwrap_or(PAGE as u64);
        extents[0] = (top * PAGE as u64, alignment.max(PAGE as u64));
    } else {
        let sizes: Vec<(u64, u64)> = ones.iter().map(|o| (o.size, o.title)).collect();
        let allow = scaled_allowances(&common, &sizes);
        // Largest first, each at the lowest offset (0, or the end of one
        // placed) where it overlaps everything placed by no more than the two
        // may ([`allowances`]).
        let mut order: Vec<usize> = (0..ones.len()).collect();
        order.sort_by_key(|&i| (std::cmp::Reverse(ones[i].size), ones[i].address));
        let mut placed: Vec<Vec<(u64, u64, usize)>> = vec![Vec::new(); heaps_n];
        let mut ends: Vec<Vec<u64>> = vec![vec![0]; heaps_n];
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
        for (n, there) in placed.iter().enumerate() {
            extents[n] = (
                there.iter().map(|p| p.1).max().unwrap_or(0),
                there.iter().map(|p| ones[p.2].alignment).max().unwrap_or(PAGE as u64),
            );
        }
    }
    let flags: [D3D12_HEAP_FLAGS; 3] = if one_heap {
        [D3D12_HEAP_FLAG_NONE; 3]
    } else {
        [D3D12_HEAP_FLAG_ALLOW_ONLY_RT_DS_TEXTURES, D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS]
    };
    let descriptors: Vec<_> = extents
        .into_iter()
        .zip(flags)
        .map(|((bytes, alignment), flags)| D3D12_HEAP_DESC {
            SizeInBytes: aligned_heap_bytes(bytes, alignment),
            Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
            Alignment: alignment,
            Flags: flags,
        })
        .collect();
    let held = descriptors.iter().map(|d| d.SizeInBytes).sum::<u64>();
    LAST[2].store(held, Relaxed);
    if !sharing.accepts(own, held) {
        tracing::info!("{said}: independent backing, shared plan {} MiB saves too little", held >> 20);
        return Err(Why::Room);
    }

    // The title can replace the reservation while we plan or call CreateHeap.
    // A stale plan must not latch automatic sharing or supply a resource.
    if crate::regions::pool_range_and_placement(range.0) != Some((range, placement)) {
        return Err(Why::Busy);
    }
    let mut heaps = Vec::with_capacity(descriptors.len());
    for (n, desc) in descriptors.iter().enumerate() {
        let mut heap: Option<ID3D12Heap> = None;
        // SAFETY: plain creation.
        let made = {
            let _long = crate::framecause::watch(crate::framecause::What::CardHeap);
            unsafe { host.device.CreateHeap(desc, &mut heap) }
        };
        let Some(heap) = made.as_ref().ok().and(heap) else {
            tracing::warn!(
                error = ?made.err(),
                bytes = desc.SizeInBytes,
                planned_mib = held >> 20,
                "{said}: heap creation refused, independent backing"
            );
            return Err(Why::NoHeap);
        };
        crate::hostmem::heap(crate::hostmem::Pool::AliasPool, &heap);
        crate::host::name(&heap, || format!("the alias pool {:#x}+{:#x}, heap {n}", range.0, range.1 - range.0));
        let priority = residency_priority().unwrap_or_else(|| heap_residency_priority(one_heap, n));
        crate::residency::set_heap(&host.device, &heap, priority);
        heaps.push(heap);
    }
    if crate::regions::pool_range_and_placement(range.0) != Some((range, placement)) {
        return Err(Why::Busy);
    }
    crate::cardmem::shared_pool_by_need(sharing);
    COUNT[LAID_OUT].fetch_add(1, Relaxed);
    LAST[3].store(held, Relaxed);
    let why = sharing.reason();
    tracing::info!(
        "{said}: shared ({why}), placement {placement} at {:#x}+{:#x}: {} MB in {} heap(s) of {} (the title's pages: {} \
         MB; {} placed whole), {} MB saved, {} of {} members with pages under them, overlapping only where the title has \
         them share bytes",
        range.0,
        range.1 - range.0,
        held >> 20,
        heaps.len(),
        if tiled { "tiles" } else { "placed resources" },
        (by_page.len() * PAGE) >> 20,
        ones.iter().filter(|o| o.whole).count(),
        own.saturating_sub(held) >> 20,
        ones.len(),
        members.range(range.0..range.1).count(),
    );
    let places = ones
        .iter()
        .zip(tile_maps)
        .enumerate()
        .map(|(i, (o, tiles))| (o.address, Place { heap: o.heap, offset: offsets[i], desc: o.desc, tiles }))
        .collect();
    Ok(Layout { range, placement, heaps, bytes: held, places })
}

fn aligned_heap_bytes(bytes: u64, alignment: u64) -> u64 {
    bytes.max(PAGE as u64).next_multiple_of(PAGE as u64).next_multiple_of(alignment)
}

#[test]
fn alias_heap_plan_counts_alignment_and_empty_heaps() {
    assert_eq!(aligned_heap_bytes(0, PAGE as u64), PAGE as u64);
    assert_eq!(aligned_heap_bytes((4 << 20) + 1, 4 << 20), 8 << 20);
}

/// Each member's pages as [`tile_layout`] takes them: those its host copy's
/// tiles reach (`sizes`: bytes, alignment; `pages_of`: in address order,
/// each once), each named with a group of the members over that page that
/// all share bytes with each other (`shares`, [`common_bytes`]): members
/// over one page that share none of its bytes may be in use at once on the
/// console, so they get tiles of their own, while every member of a group
/// goes on the one tile. First come first in: a member joins the first
/// group all of whose members it shares with.
fn page_groups(sizes: &[(u64, u64)], pages_of: &[Vec<[usize; 2]>], shares: &[Vec<bool>]) -> Vec<Vec<[usize; 3]>> {
    let tile = PAGE as u64;
    let n = sizes.len();
    let reach = |i: usize| usize::try_from(sizes[i].0.div_ceil(tile)).unwrap_or(usize::MAX).min(pages_of[i].len());
    let mut over: HashMap<[usize; 2], Vec<usize>> = HashMap::new();
    for i in 0..n {
        for &page in &pages_of[i][..reach(i)] {
            over.entry(page).or_default().push(i);
        }
    }
    let mut group_of: HashMap<([usize; 2], usize), usize> = HashMap::new();
    for (&page, members) in &over {
        let mut groups: Vec<Vec<usize>> = Vec::new();
        for &m in members {
            let g = groups.iter().position(|g| g.iter().all(|&j| shares[m][j])).unwrap_or_else(|| {
                groups.push(Vec::new());
                groups.len() - 1
            });
            groups[g].push(m);
            group_of.insert((page, m), g);
        }
    }
    (0..n).map(|i| pages_of[i][..reach(i)].iter().map(|&p| [p[0], p[1], group_of[&(p, i)]]).collect()).collect()
}

/// The layout of a heap of tiles for members of `sizes` (bytes, alignment),
/// the keys of the title's pages under each (`pages_of`, in address order,
/// each once: [`page_groups`]'s, whose members over a key all share) and
/// which share (`shares`): each member's offset (of one placed `whole`,
/// else 0), each other one's heap tile for each of its tiles, and the
/// heap's tiles. (LarpCity #5693's, over keys of its own.)
///
/// Every heap tile has the members on it, and a member goes on a tile only
/// if it shares with every member there: so two members overlap only where
/// the title has them share, as placed members do, tile by tile. A heap
/// tile stands for each key, ordered first by the keys of the whole
/// members, in address order, so that one finds its own pages next to each
/// other; a member in tiles maps its tiles to its keys in address order.
/// Then the whole members, largest first, each at the lowest offset on its
/// alignment where every tile takes it; then the tiles a member has past
/// its pages (the host's copy larger than the title's), each at the first
/// tile that takes it, new tiles past the end where none does.
fn tile_layout<K: Copy + Eq + std::hash::Hash + Ord>(
    sizes: &[(u64, u64)],
    whole: &[bool],
    pages_of: &[Vec<K>],
    shares: &[Vec<bool>],
) -> (Vec<u64>, Vec<Option<Vec<u32>>>, u64) {
    let tile = PAGE as u64;
    let n = sizes.len();
    let tiles_of = |i: usize| usize::try_from(sizes[i].0.div_ceil(tile)).unwrap_or(usize::MAX);
    // The members in tiles over each key (a member's keys past its tiles
    // are not its).
    let mut over: HashMap<K, Vec<usize>> = HashMap::new();
    for i in (0..n).filter(|&i| !whole[i]) {
        for &page in pages_of[i].iter().take(tiles_of(i)) {
            over.entry(page).or_default().push(i);
        }
    }
    let mut index: HashMap<K, u32> = HashMap::new();
    let mut on: Vec<Vec<usize>> = Vec::new();
    let fits = |there: &[usize], i: usize| there.iter().all(|&j| j == i || shares[i][j]);
    // The whole members first, largest first, each at the lowest offset on
    // its alignment where every tile takes it; a key of its not given a
    // tile yet goes on the tile it lies on there (with the members over
    // it), so the members over its pages share its tiles.
    let mut offsets = vec![0u64; n];
    let mut wholes: Vec<usize> = (0..n).filter(|&i| whole[i]).collect();
    wholes.sort_by_key(|&i| (std::cmp::Reverse(sizes[i].0), i));
    let empty = Vec::new();
    for i in wholes {
        let (count, step) = (tiles_of(i), usize::try_from((sizes[i].1 / tile).max(1)).unwrap_or(1));
        let pages = &pages_of[i];
        // Whether the members over key `p` all share with it (always, over
        // [`page_groups`]'s keys): only then may its tile be theirs.
        let with = |p: &K| over.get(p).unwrap_or(&empty).iter().all(|&m| shares[i][m]);
        let joins = |there: &[usize], p: &K| {
            with(p) && over.get(p).unwrap_or(&empty).iter().all(|&m| !there.contains(&m) && fits(there, m))
        };
        let takes = |at: usize| {
            (0..count).all(|k| {
                let there = on.get(at + k).unwrap_or(&empty);
                let fresh = pages.get(k).filter(|p| !index.contains_key(*p));
                fits(there, i) && fresh.is_none_or(|p| !with(p) || joins(there, p))
            })
        };
        let mut at = 0;
        while !takes(at) {
            at += step;
        }
        if on.len() < at + count {
            on.resize(at + count, Vec::new());
        }
        for k in 0..count {
            on[at + k].push(i);
            if let Some(&page) = pages.get(k)
                && !index.contains_key(&page)
                && joins(&on[at + k], &page)
            {
                index.insert(page, (at + k) as u32);
                on[at + k].extend(over.get(&page).unwrap_or(&empty));
            }
        }
        offsets[i] = at as u64 * tile;
    }
    // Every other key, in order, on the first tile of the whole members'
    // whose members all share with every member over it, else on a new
    // tile.
    let mut rest: Vec<K> = over.keys().filter(|p| !index.contains_key(*p)).copied().collect();
    rest.sort_unstable();
    let whole_tiles = on.len();
    for page in rest {
        let members = &over[&page];
        // (Never a tile a member over it is on already: two of its own
        // tiles would be one.)
        let at = (0..whole_tiles).find(|&t| members.iter().all(|&m| !on[t].contains(&m) && fits(&on[t], m)));
        let at = at.unwrap_or_else(|| {
            on.push(Vec::new());
            on.len() - 1
        });
        index.insert(page, at as u32);
        on[at].extend(members);
    }
    // The tiles of members in tiles over their keys.
    let mut maps: Vec<Option<Vec<u32>>> = vec![None; n];
    for i in (0..n).filter(|&i| !whole[i]) {
        maps[i] = Some(pages_of[i].iter().take(tiles_of(i)).map(|p| index[p]).collect());
    }
    let takes = |on: &[Vec<usize>], t: usize, i: usize| on.get(t).is_none_or(|there| fits(there, i));
    for i in 0..n {
        let Some(map) = maps[i].as_mut() else { continue };
        let mut t = 0;
        while map.len() < tiles_of(i) {
            if t == on.len() {
                on.push(Vec::new());
            }
            if !on[t].contains(&i) && takes(&on, t, i) {
                on[t].push(i);
                map.push(t as u32);
            }
            t += 1;
        }
    }
    (offsets, maps, on.len() as u64)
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

/// Compare layouts still associated with title reservations to tagged heaps
/// that D3D12 has not destroyed yet. The difference includes references
/// outside the layout table, e.g. resources awaiting fenced retirement.
pub(crate) fn census() -> Option<([u64; 4], u64, u64)> {
    let state = STATE.try_lock().ok()?;
    let active: u64 = state.as_ref().map_or(0, |s| s.layouts.iter().map(|layout| layout.bytes).sum());
    let tracked = crate::hostmem::alias_heap_bytes();
    Some((LAST.each_ref().map(|v| v.load(Relaxed)), active, tracked.saturating_sub(active)))
}

#[cfg(feature = "diagnostics")]
pub(crate) fn report() {
    let c: [u64; COUNTS] = std::array::from_fn(|i| COUNT[i].load(Relaxed));
    let members = state().as_ref().map_or(0, |s| s.members.len());
    tracing::debug!(
        "memory of the alias pool, shared on the host (on: {}): {members} title objects in it now; layouts made {}, the last \
         of {} members, {} MB with memory of its own each, {} MB in its heaps; host copies placed in a heap since the start: \
         {} textures, {} buffers; made with memory of their own: {} not in the layout (made after it), {} of another \
         description than laid out, {} whose placement the host refused, {} with more tiles than laid out (each \
         expected 0); reserved and mapped in tiles {}; layouts put off because the pages' table was busy {}, heaps \
         refused {}",
        u8::from(crate::cardmem::share_pool_backing()),
        c[LAID_OUT],
        LAST[0].load(Relaxed),
        LAST[1].load(Relaxed) >> 20,
        LAST[3].load(Relaxed) >> 20,
        c[PLACED_TEXTURES],
        c[PLACED_BUFFERS],
        c[LATE],
        c[UNLIKE],
        c[REFUSED],
        c[MORE_TILES],
        c[TILED],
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
    fn a_resources_tiles_go_to_the_heap_in_runs() {
        use super::ranges;
        assert_eq!(ranges(&[4, 5, 6, 0, 1, 9]), vec![(4, 3), (0, 2), (9, 1)]);
        assert_eq!(ranges(&[]), vec![]);
        assert_eq!(ranges(&[7, 7]), vec![(7, 1), (7, 1)]);
    }

    #[test]
    fn tiles_are_on_unless_turned_off() {
        use super::tiles_asked;
        assert!(tiles_asked(None));
        assert!(tiles_asked(Some(true)));
        assert!(!tiles_asked(Some(false)));
    }

    #[test]
    fn a_reserved_texture_is_made_in_tiles_and_a_buffer_as_it_is() {
        use super::{buffer_desc, reserved_desc};
        use windows::Win32::Graphics::Direct3D12::{
            D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_TEXTURE2D, D3D12_TEXTURE_LAYOUT_64KB_UNDEFINED_SWIZZLE,
        };
        let texture = D3D12_RESOURCE_DESC { Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D, Alignment: 65536, ..Default::default() };
        assert_eq!(reserved_desc(&texture).Layout, D3D12_TEXTURE_LAYOUT_64KB_UNDEFINED_SWIZZLE);
        assert_eq!(reserved_desc(&texture).Alignment, 0);
        let buffer = buffer_desc(1 << 16);
        assert_eq!(reserved_desc(&buffer).Layout, buffer.Layout);
    }

    /// Every heap tile of a layout (`tile_layout`'s answer) holds only
    /// members that share; every member in tiles has all its tiles, none
    /// twice on one; whole ones keep their alignment.
    fn sound(sizes: &[(u64, u64)], whole: &[bool], shares: &[Vec<bool>], laid: &(Vec<u64>, Vec<Option<Vec<u32>>>, u64)) {
        const T: u64 = super::PAGE as u64;
        let (offsets, maps, top) = laid;
        let mut on: Vec<Vec<usize>> = vec![Vec::new(); *top as usize];
        for i in 0..sizes.len() {
            if whole[i] {
                assert!(maps[i].is_none());
                assert_eq!(offsets[i] % sizes[i].1.max(T), 0, "a whole one keeps its alignment");
                for t in offsets[i] / T..(offsets[i] + sizes[i].0).div_ceil(T) {
                    on[t as usize].push(i);
                }
            } else {
                let map = maps[i].as_ref().unwrap();
                assert_eq!(map.len() as u64, sizes[i].0.div_ceil(T), "every tile mapped");
                let mut seen = map.clone();
                seen.sort_unstable();
                seen.dedup();
                assert_eq!(seen.len(), map.len(), "no two of a member's tiles on one heap tile");
                for &t in map {
                    on[t as usize].push(i);
                }
            }
        }
        for there in &on {
            for &i in there {
                for &j in there {
                    assert!(i == j || shares[i][j], "members {i} and {j} share nothing but a tile");
                }
            }
        }
    }

    #[test]
    fn a_heap_tile_holds_only_members_that_share() {
        use super::tile_layout;
        const T: u64 = super::PAGE as u64;
        let page = |n: usize| [1, n];
        // 0: placed whole (depth), two tiles over pages 1 and 2. 1: three
        // tiles over page 1 alone; shares with 0. 2: one tile over page 3.
        let sizes = [(2 * T, T), (3 * T, T), (T, T)];
        let whole = [true, false, false];
        let pages_of = vec![vec![page(1), page(2)], vec![page(1)], vec![page(3)]];
        let mut shares = vec![vec![false; 3]; 3];
        shares[0][1] = true;
        shares[1][0] = true;
        let laid = tile_layout(&sizes, &whole, &pages_of, &shares);
        // The whole one on its own pages; 1 over its page, then on 0's
        // second tile (they share), then a new tile (not 2's).
        assert_eq!(laid.0[0], 0);
        assert_eq!(laid.1[1].as_deref(), Some(&[0, 1, 3][..]));
        assert_eq!(laid.1[2].as_deref(), Some(&[2][..]));
        assert_eq!(laid.2, 4);
        sound(&sizes, &whole, &shares, &laid);
    }

    /// Two members over one page that share none of its bytes (the title
    /// can have both in use at once) get tiles apart; a third that shares
    /// bytes with one of them goes on that one's.
    #[test]
    fn members_that_share_a_page_but_no_bytes_get_tiles_apart() {
        use super::{page_groups, tile_layout};
        const T: u64 = super::PAGE as u64;
        let sizes = [(T, T), (T, T), (T, T)];
        let pages_of = vec![vec![[0, 7]], vec![[0, 7]], vec![[0, 7]]];
        let mut shares = vec![vec![false; 3]; 3];
        shares[0][2] = true;
        shares[2][0] = true;
        let keys = page_groups(&sizes, &pages_of, &shares);
        assert_eq!(keys[0], keys[2]);
        assert_ne!(keys[0], keys[1]);
        let whole = [false; 3];
        let laid = tile_layout(&sizes, &whole, &keys, &shares);
        assert_eq!(laid.1[0], laid.1[2]);
        assert_ne!(laid.1[0], laid.1[1]);
        assert_eq!(laid.2, 2);
        sound(&sizes, &whole, &shares, &laid);
    }

    /// A pseudo-random pool: `n` members over pages of `pool`, host copies
    /// larger or smaller than the title's, some whole; `bytes`: members
    /// over one page share bytes only some of the time.
    fn random_pool(rnd: &mut impl FnMut(u64) -> u64, bytes: bool) -> (Vec<(u64, u64)>, Vec<bool>, Vec<Vec<[usize; 2]>>, Vec<Vec<bool>>) {
        const T: u64 = super::PAGE as u64;
        let n = 2 + rnd(30) as usize;
        let pool = 4 + rnd(60) as usize;
        let (mut sizes, mut whole, mut pages_of) = (Vec::new(), Vec::new(), Vec::new());
        for _ in 0..n {
            let mut its: Vec<[usize; 2]> = Vec::new();
            for _ in 0..1 + rnd(8) {
                let page = [0, rnd(pool as u64) as usize];
                if !its.contains(&page) {
                    its.push(page);
                }
            }
            let tiles = (its.len() as u64 + rnd(4)).saturating_sub(1).max(1);
            sizes.push((tiles * T, T << rnd(2)));
            whole.push(rnd(4) == 0);
            pages_of.push(its);
        }
        let mut shares = vec![vec![false; n]; n];
        for i in 0..n {
            for j in i + 1..n {
                let page = pages_of[i].iter().any(|p| pages_of[j].contains(p));
                let s = page && (!bytes || rnd(3) != 0);
                shares[i][j] = s;
                shares[j][i] = s;
            }
        }
        (sizes, whole, pages_of, shares)
    }

    fn xorshift(mut seed: u64) -> impl FnMut(u64) -> u64 {
        move |n| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        }
    }

    #[test]
    fn random_pools_never_put_members_that_share_nothing_on_one_tile() {
        use super::{page_groups, tile_layout};
        let mut rnd = xorshift(0x2545_f491_4f6c_dd1d);
        for _ in 0..300 {
            let (sizes, whole, pages_of, shares) = random_pool(&mut rnd, false);
            sound(&sizes, &whole, &shares, &tile_layout(&sizes, &whole, &pages_of, &shares));
            let keys = page_groups(&sizes, &pages_of, &shares);
            sound(&sizes, &whole, &shares, &tile_layout(&sizes, &whole, &keys, &shares));
        }
    }

    #[test]
    fn random_pools_sharing_pages_but_not_bytes_keep_those_apart() {
        use super::{page_groups, tile_layout};
        let mut rnd = xorshift(0x9e37_79b9_7f4a_7c15);
        for _ in 0..300 {
            let (sizes, whole, pages_of, shares) = random_pool(&mut rnd, true);
            let keys = page_groups(&sizes, &pages_of, &shares);
            sound(&sizes, &whole, &shares, &tile_layout(&sizes, &whole, &keys, &shares));
        }
    }

    /// A pool as large as the title's (1.3.28: 1,534 MB shared): 650
    /// members over 16,000 pages, laid out once at a load, in well under a
    /// second (run with `--ignored --nocapture` for the time).
    #[test]
    #[ignore = "timing"]
    fn a_full_pool_lays_out_in_time() {
        use super::{page_groups, tile_layout};
        const T: u64 = super::PAGE as u64;
        let mut rnd = xorshift(0x1234_5678_9abc_def1);
        let n = 650;
        let (mut sizes, mut whole, mut pages_of) = (Vec::new(), Vec::new(), Vec::new());
        for i in 0..n {
            let count = 1 + rnd(if i % 10 == 0 { 600 } else { 60 }) as usize;
            let first = rnd(16_000) as usize;
            let its: Vec<[usize; 2]> = (0..count).map(|k| [0, (first + k) % 16_000]).collect();
            sizes.push(((count as u64 + rnd(3)) * T, T));
            whole.push(i % 25 == 0);
            pages_of.push(its);
        }
        let mut shares = vec![vec![false; n]; n];
        for i in 0..n {
            for j in i + 1..n {
                let s = pages_of[i].iter().any(|p| pages_of[j].contains(p)) && rnd(4) != 0;
                shares[i][j] = s;
                shares[j][i] = s;
            }
        }
        let began = std::time::Instant::now();
        let keys = page_groups(&sizes, &pages_of, &shares);
        let laid = tile_layout(&sizes, &whole, &keys, &shares);
        let took = began.elapsed();
        println!("{n} members: {} tiles ({} MB) in {took:?}", laid.2, laid.2 * T >> 20);
        sound(&sizes, &whole, &shares, &laid);
        assert!(took.as_millis() < 1000, "{took:?}");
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
