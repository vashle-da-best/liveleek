//! Host textures for the textures the title places, cut from heaps that
//! stay.
//!
//! A committed texture is an allocation of the graphics kernel's on
//! Microsoft's runtime, and the title places textures by the thousand a
//! second while it streams: a capture of a drive had 171,774 of them in
//! 150 s at 0.31 ms each on the title's render thread, 72% of the time of
//! its long frames. A texture placed in a heap that
//! is there already asks the kernel for nothing.
//!
//! The heaps and their pieces are D3D12 Memory Allocator's (`d3d12ma/`,
//! built by `build.rs`), behind the functions here: heaps of [`BLOCK`]
//! bytes in two pools of the layer's, by what they may hold
//! (`d3d12ma/shim.cpp` has why the pools are the layer's and their heaps of
//! one size), and a piece taken back when the host destroys the texture
//! placed in it (the piece is the texture's private data).
//!
//! Whether a heap may be made for a texture is the budget's word
//! (`crate::cardmem::may_grow`): while the card's use with one more heap is
//! at or under the target, it may; from there a texture takes free space of
//! the heaps there are, which `crate::mips` holds free by dropping kept
//! textures. A texture that finds no room there has a heap made all the
//! same, counted: it is one the title shows. A texture larger than its
//! pool's heaps has a heap of its own, counted; without the budget's word
//! it first takes room in the heaps there are where one can hold it, and a
//! heap of its own made all the same is counted past the target as well.
//!
//! A texture that takes 128 KiB or less at the default 64 KiB is placed
//! on 4 KiB instead where the host allows it and it then takes less
//! (`d3d12ma/shim.cpp` `on_4k`): the title streams tens of thousands of
//! textures smaller than 64 KiB, and at the default each takes that. They
//! have heaps of their own, so that their coming and going leaves the
//! larger textures' heaps whole spaces.
//! Counted with the budget's line (`crate::cardmem`).
//!
//! With `LARP_TEX_TRANSIENT=1` the streamed mip handles' textures are cut
//! from pools of their own, one for each size class (#3830's lifetime
//! pools, made over this tree's size classes): they come and go with the
//! scene, so their heaps empty, and go back, as a scene is left. Past the
//! budget's target such a texture first takes free space of its size
//! class's other pool, so the pools of their own make no heap the pools
//! without them would not have.
//!
//! With `LARP_CACHE_BEFORE_DETAIL` or `LARP_TEX_COMPACT=1` (#4113) the
//! bytes taken in each heap are counted; with the second a thread of `crate::mips`' (`packer`) moves the textures of
//! under-half-full heaps into fuller heaps of the same pool ([`strict`],
//! [`where_is`]), so that heaps empty and go back.
//!
//! The layer lets a texture go only once the submissions that name
//! it have finished, so a piece is not taken again while the card may use
//! it. A piece holds what the texture before it held: the levels a
//! placement shows are uploaded before they are read
//! (`crate::texevents`).

use std::ffi::c_void;
use std::sync::OnceLock;

use windows::Win32::Graphics::Direct3D12::{D3D12_RESOURCE_DESC, D3D12_RESOURCE_STATES, ID3D12Resource};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter, IDXGIFactory4};
use windows::core::{HRESULT, Interface};

unsafe extern "C" {
    fn larp_d3d12ma_create(
        device: *mut c_void,
        adapter: *mut c_void,
        block: u64,
        compact: i32,
        residency_priority: i32,
        cache_allocation_info: i32,
        heaps: *mut *mut c_void,
    ) -> HRESULT;
    fn larp_d3d12ma_texture(
        heaps: *mut c_void,
        device: *mut c_void,
        desc: *const D3D12_RESOURCE_DESC,
        state: i32,
        grow: i32,
        small_candidate: i32,
        transient: i32,
        away: u64,
        more_than: u64,
        texture: *mut *mut c_void,
        bytes: *mut u64,
        how: *mut u32,
        saved: *mut u64,
    ) -> HRESULT;
    fn larp_d3d12ma_bytes(heaps: *mut c_void, all: *mut u64, taken: *mut u64);
    fn larp_d3d12ma_trim_empty(heaps: *mut c_void, count: *mut u64, bytes: *mut u64);
    fn larp_d3d12ma_trim_spares(heaps: *mut c_void, which: u32, all: i32, count: *mut u64, bytes: *mut u64);
    fn larp_d3d12ma_spare(heaps: *mut c_void, pool: u32) -> u64;
    fn larp_d3d12ma_leaving(heap: u64, on: i32) -> i32;
    fn larp_d3d12ma_heap_used(heap: u64) -> u64;
    fn larp_d3d12ma_blocks(heaps: *mut c_void, count: *mut u64, bytes: *mut u64);
    fn larp_d3d12ma_transient_blocks(heaps: *mut c_void, count: *mut u64, bytes: *mut u64);
    fn larp_d3d12ma_pool_blocks(heaps: *mut c_void, count: *mut [u64; 3], bytes: *mut [u64; 3]);
    fn larp_d3d12ma_where(
        heaps: *mut c_void,
        texture: *mut c_void,
        heap: *mut u64,
        used: *mut u64,
        size: *mut u64,
        len: *mut u64,
        fuller: *mut i32,
    ) -> i32;
    fn larp_d3d12ma_title_texture(
        heaps: *mut c_void,
        device: *mut c_void,
        desc: *const D3D12_RESOURCE_DESC,
        layout: i32,
        grow: i32,
        small_candidate: i32,
        texture: *mut *mut c_void,
        bytes: *mut u64,
        how: *mut u32,
        saved: *mut u64,
    ) -> HRESULT;
    #[cfg(test)]
    fn larp_d3d12ma_destroy(heaps: *mut c_void);
}

/// The shim's pools: the five size classes, then the transient twins of
/// the medium, large and xlarge ones (`d3d12ma/shim.cpp`).
#[cfg(test)]
const POOLS: u32 = 8;

/// `LARP_TEX_TRANSIENT=1`: the streamed mip handles' textures in pools of
/// their own (module comment). Unset, the transient pools stay empty.
pub(crate) fn transient_pools_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_TEX_TRANSIENT").as_deref().map(str::trim) == Ok("1"))
}

/// Where a texture placed here lies (`d3d12ma/shim.cpp` `larp_d3d12ma_where`).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Where {
    /// Its heap, as a number.
    pub(crate) heap: u64,
    /// The bytes taken in that heap, the heap's own size, and its own
    /// piece's.
    pub(crate) used: u64,
    pub(crate) size: u64,
    pub(crate) len: u64,
    /// Another heap of its pool holds more and has its piece's room left
    /// (perhaps in pieces).
    pub(crate) fuller: bool,
}

/// Where `texture` lies, if in a heap of the pools (not one of its own, nor
/// a texture not placed here, nor without the packer); with `fuller`,
/// whether a fuller heap has its room (a pass over the heaps), else that is
/// false.
pub(crate) fn where_is(texture: &ID3D12Resource, fuller: bool) -> Option<Where> {
    place_of(texture, fuller).and_then(|(w, own)| (!own).then_some(w))
}

/// [`where_is`], or the heap of its own a texture has that is no pool's:
/// nothing can be moved there, but that heap goes back with it.
pub(crate) fn heap_of(texture: &ID3D12Resource) -> Option<Where> {
    place_of(texture, false).map(|(w, _)| w)
}

fn place_of(texture: &ID3D12Resource, fuller: bool) -> Option<(Where, bool)> {
    let allocator = ALLOCATOR.get()?.as_ref()?;
    let mut w = Where { heap: 0, used: 0, size: 0, len: 0, fuller: false };
    let mut found = 0;
    let asked: *mut i32 = if fuller { &mut found } else { std::ptr::null_mut() };
    // SAFETY: the allocator is live for the run; a live texture; the out
    // pointers are ours (`asked` null: no pass).
    let pooled = unsafe {
        larp_d3d12ma_where(allocator.0, texture.as_raw(), &mut w.heap, &mut w.used, &mut w.size, &mut w.len, asked)
    };
    w.fuller = found != 0;
    (pooled != 0).then_some((w, pooled == 2))
}

thread_local! {
    /// Textures made on this thread now are placed in the heaps there are
    /// or not at all, and only in a heap fuller than the one named
    /// ([`strict`]): that heap and its bytes taken.
    static STRICT: std::cell::Cell<Option<(u64, u64)>> = const { std::cell::Cell::new(None) };
    /// The heap named in [`STRICT`] is to be emptied ([`strict_emptying`]).
    static EMPTYING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The last texture made under [`strict`] found no fuller heap: its
    /// piece went back before a texture was made ([`not_fuller`]).
    static NOT_FULLER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Textures made on this thread now are streamed mip handles'
    /// ([`as_transient`]).
    static TRANSIENT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f` with the textures it makes placed in the heaps there are or not
/// at all, and only in the pool of the heap it leaves: a move of a texture
/// into a fuller heap (`crate::mips` `compact`) must never make a heap.
/// `away` is the heap the texture leaves and the bytes taken in it
/// ([`Where`]): a piece the allocator finds in that heap, or in one
/// holding no more, goes back before a texture is made in it (the
/// allocator walks its heaps in an order it sorts only a step at a time,
/// so the emptier heap left is often the first with room), and
/// [`not_fuller`] says so.
pub(crate) fn strict<R>(away: (u64, u64), f: impl FnOnce() -> R) -> R {
    /// Back to normal placement however `f` ends (a panic too).
    struct Normal;
    impl Drop for Normal {
        fn drop(&mut self) {
            STRICT.with(|s| s.set(None));
        }
    }
    NOT_FULLER.with(|n| n.set(false));
    STRICT.with(|s| s.set(Some(away)));
    let _normal = Normal;
    f()
}

/// [`strict`] for a move out of a heap that is to be emptied (`crate::mips`
/// `spend_kept`): that heap is mostly full of what goes after, so the search
/// for a piece passes over it, and over each heap the move may not land in.
pub(crate) fn strict_emptying<R>(away: (u64, u64), f: impl FnOnce() -> R) -> R {
    struct Back;
    impl Drop for Back {
        fn drop(&mut self) {
            EMPTYING.with(|e| e.set(false));
        }
    }
    EMPTYING.with(|e| e.set(true));
    let _back = Back;
    strict(away, f)
}

/// Whether the last texture made under [`strict`] on this thread was not
/// made because its piece would have been in no fuller heap.
pub(crate) fn not_fuller() -> bool {
    NOT_FULLER.with(std::cell::Cell::get)
}

/// Runs `f` with the textures it makes on this thread taken as streamed mip
/// handles' when `on` (the transient pools, with [`transient_pools_on`]);
/// as before after, however `f` ends.
pub(crate) fn as_transient<R>(on: bool, f: impl FnOnce() -> R) -> R {
    struct Back(bool);
    impl Drop for Back {
        fn drop(&mut self) {
            TRANSIENT.with(|t| t.set(self.0));
        }
    }
    let _back = Back(TRANSIENT.with(|t| t.replace(on)));
    f()
}

/// What the shim answers for a move into no fuller heap (`E_ABORT`).
const NOT_FULLER_HR: HRESULT = HRESULT(0x8000_4004_u32 as i32);

/// Standard top-tier heap size (16/32/32/64/64 MiB pools).
pub(crate) const BLOCK: u64 = 64 << 20;
/// Smaller top-tier heap size (8/16/16/32/32 MiB pools) so empty blocks
/// can return memory in smaller increments.
const BLOCK_LOW_VRAM: u64 = 32 << 20;
/// DXGI local budget at or below which `auto` picks the smaller pools.
/// Conservative by design: DXGI budget can sit below physical VRAM when other
/// processes share the adapter, which is exactly when tighter blocks help most.
const LOW_VRAM_BUDGET: u64 = 8 << 30;

/// Dedicated VRAM at or below which the smaller pools are the default too
/// (1.3.2.kangaroo), not only under the NVIDIA low VRAM profile: 12 GB cards
/// (the RTX 5070 reports 12,227 MiB) with a margin. Physical memory, fixed for
/// the run, not the DXGI budget (see the default-size test).
///
/// Why: on an RTX 5070 at 3440x1440 with ray tracing and DLSS 4x frame
/// generation, three 1.3.1 runs held 0.4-0.8 GB free inside the layer's own
/// heaps while DXGI usage stood 0.4-1.2 GB over the budget, and frame times
/// collapsed while it stayed over. A heap with any texture left in it cannot
/// be released; halving the block halves what one live texture can strand.
const SMALL_BLOCK_VRAM: u64 = (12 << 30) + (512 << 20);

/// Whether this card takes the smaller pools by default: the low VRAM
/// profile, or dedicated memory at or below [`SMALL_BLOCK_VRAM`] (0: unknown).
fn small_blocks_by_default(low_vram_profile: bool, dedicated: u64) -> bool {
    low_vram_profile || (dedicated != 0 && dedicated <= SMALL_BLOCK_VRAM)
}

static ACTIVE_BLOCK: OnceLock<u64> = OnceLock::new();

/// `LARP_TEX_BLOCK_MB`: `8..=256` MiB as given; `auto` sizes by the local
/// budget; unset follows the NVIDIA low VRAM profile.
fn select_block_size(override_mb: Option<&str>, budget: Option<u64>, low_vram: bool) -> u64 {
    let Some(raw) = override_mb.map(str::trim) else {
        return if low_vram { BLOCK_LOW_VRAM } else { BLOCK };
    };
    if let Ok(mb) = raw.parse::<u64>()
        && (8..=256).contains(&mb)
    {
        return mb << 20;
    }
    let adaptive = raw.eq_ignore_ascii_case("auto");
    if adaptive && budget.is_some_and(|b| b <= LOW_VRAM_BUDGET) { BLOCK_LOW_VRAM } else { BLOCK }
}

/// The heap sizes of the shim's five pools for a top block of `block`
/// (`larp_d3d12ma_create`): `[medium, targets, 4 KiB, large, xlarge]`. Under
/// 16 MiB every pool's heaps are a whole block.
fn pool_blocks(block: u64) -> [u64; 5] {
    let (tiny, med) = if block >= 16 << 20 { (block / 4, block / 2) } else { (block, block) };
    [med, block, tiny, med, block]
}

pub(crate) fn block_size(host: &crate::host::Host) -> u64 {
    *ACTIVE_BLOCK.get_or_init(|| {
        let env = std::env::var("LARP_TEX_BLOCK_MB").ok();
        let budget = host.video_memory().map(|[b, ..]| b);
        let small = small_blocks_by_default(crate::cardmem::low_vram_profile(host), host.adapter_memory());
        let block = select_block_size(env.as_deref(), budget, small);
        tracing::info!(
            block_mib = block >> 20,
            dedicated_mib = host.adapter_memory() >> 20,
            small_by_default = small,
            "placed textures: pool block size (LARP_TEX_BLOCK_MB overrides; 32 MiB by default on cards of 12 GB or less)"
        );
        block
    })
}

/// The allocator and its pools (the shim's `Heaps`), kept for the run.
struct Allocator(*mut c_void);
// SAFETY: D3D12 Memory Allocator's allocator is made for use from any
// thread (its own locks).
unsafe impl Send for Allocator {}
// SAFETY: as above.
unsafe impl Sync for Allocator {}

static ALLOCATOR: OnceLock<Option<Allocator>> = OnceLock::new();

fn allocator(host: &crate::host::Host) -> Option<&'static Allocator> {
    ALLOCATOR
        .get_or_init(|| {
            let block = block_size(host);
            // The heaps' counts only for the packer (`LARP_TEX_COMPACT=1`) and the
            // spending of the cache (`LARP_CACHE_BEFORE_DETAIL`).
            match make_allocator(host, block, crate::mips::heaps_counted()) {
                Ok(allocator) => {
                    let [med, top, tiny, ..] = pool_blocks(block);
                    tracing::info!(
                        transient = transient_pools_on(),
                        compact = crate::mips::packer_on(),
                        counted = crate::mips::heaps_counted(),
                        "placed textures: host textures cut from D3D12 Memory Allocator's size-segregated pools \
                         (top block {} MB, med {} MB, tiny {} MB), a heap made while the card's budget allows; \
                         streamed mips in pools of their own: LARP_TEX_TRANSIENT, heaps packed: LARP_TEX_COMPACT",
                        top >> 20,
                        med >> 20,
                        tiny >> 20
                    );
                    Some(allocator)
                }
                Err(e) => {
                    tracing::error!(error = %e, "placed textures: no allocator for their host textures: none is made");
                    None
                }
            }
        })
        .as_ref()
}

/// A D3D12 Memory Allocator of the shim's, with its pools of `block`-byte
/// heaps; the heaps counted for the packer with `compact`.
fn make_allocator(host: &crate::host::Host, block: u64, compact: bool) -> windows::core::Result<Allocator> {
    // SAFETY: plain queries and object creation; the allocator holds the
    // device and the adapter it is given.
    unsafe {
        let adapter: IDXGIAdapter =
            CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0))?.EnumAdapterByLuid(host.device.GetAdapterLuid())?;
        let mut allocator = std::ptr::null_mut();
        let residency_priority = i32::from(crate::residency::enabled());
        larp_d3d12ma_create(
            host.device.as_raw(),
            adapter.as_raw(),
            block,
            compact.into(),
            residency_priority,
            larp_core::switch::on("LARP_TEXTURE_ALLOC_INFO_CACHE").into(),
            &mut allocator,
        )
        .ok()?;
        Ok(Allocator(allocator))
    }
}

/// The allocator of the title's own read-only textures ([`title_texture`]),
/// apart from [`ALLOCATOR`]'s so the packer, which moves only the layer's
/// textures, keeps those heaps emptiable.
static TITLE_ALLOCATOR: OnceLock<Option<Allocator>> = OnceLock::new();

fn title_allocator(host: &crate::host::Host) -> Option<&'static Allocator> {
    TITLE_ALLOCATOR
        .get_or_init(|| match make_allocator(host, block_size(host), false) {
            Ok(a) => {
                tracing::info!(
                    "title textures: the title's read-only texture objects placed in heaps that stay, not committed \
                     one by one (LARP_TITLE_TEXTURES_PLACED=0 to turn off)"
                );
                Some(a)
            }
            Err(e) => {
                tracing::warn!(error = %e, "title textures: no allocator for them: committed as before");
                None
            }
        })
        .as_ref()
}

/// `LARP_TITLE_TEXTURES_PLACED` (default on, `0` off): the title's own
/// read-only texture objects placed in heaps that stay ([`title_texture`]).
pub(crate) fn title_placed_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("LARP_TITLE_TEXTURES_PLACED").is_none_or(|_| larp_core::switch::on("LARP_TITLE_TEXTURES_PLACED")))
}

/// Whether a title texture of `desc` with `clear` and `casts` may be placed
/// ([`title_texture`]): no target, depth or unordered-access flag, one
/// sample, no castable formats, no clear value (vodka #4800's rules).
pub(crate) fn title_placeable(desc: &D3D12_RESOURCE_DESC, has_clear: bool, has_casts: bool) -> bool {
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_RESOURCE_DIMENSION_BUFFER, D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
    };
    const WRITABLE: i32 = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET.0
        | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL.0
        | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0
        | D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS.0;
    desc.Dimension != D3D12_RESOURCE_DIMENSION_BUFFER
        && desc.Flags.0 & WRITABLE == 0
        && desc.SampleDesc.Count <= 1
        && !has_clear
        && !has_casts
}

/// The title's own read-only texture of `desc` in barrier `layout`, placed in
/// a piece of a heap of its allocator ([`TITLE_ALLOCATOR`]). Made committed,
/// each was an allocation of the graphics kernel's, paged in by itself: in
/// vodka #4800's kernel trace those page-ins held the NVIDIA driver's lock
/// for 40-50 ms while the title streamed, and the present waited behind it
/// (driving: 4.4 hitches a minute down to 0.4 with this). `None`: committed
/// as before (a refusal said once).
pub(crate) fn title_texture(host: &crate::host::Host, desc: &D3D12_RESOURCE_DESC, layout: i32) -> Option<ID3D12Resource> {
    let allocator = title_allocator(host)?;
    let mut texture = std::ptr::null_mut();
    let (mut bytes, mut how, mut saved) = (0u64, 0u32, 0u64);
    let grow: i32 = crate::cardmem::may_grow(block_size(host)).into();
    // SAFETY: the allocator and the device are live; `desc` is whole; the
    // out pointers are ours.
    let made = unsafe {
        larp_d3d12ma_title_texture(
            allocator.0,
            host.device.as_raw(),
            desc,
            layout,
            grow,
            small_candidate(desc).into(),
            &mut texture,
            &mut bytes,
            &mut how,
            &mut saved,
        )
    };
    if made.is_err() || texture.is_null() {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::warn!(
                error = %windows::core::Error::from(made),
                bytes,
                "title textures: one could not be placed in a heap: committed instead (said once)"
            );
        });
        return None;
    }
    if how & 1 != 0 {
        crate::cardmem::add(crate::cardmem::PAST_TARGET, 1);
    }
    if how & 2 != 0 {
        crate::cardmem::add(crate::cardmem::OWN_HEAP, 1);
    }
    crate::made::at("title texture placed in a heap", bytes);
    // SAFETY: a reference the call gave us.
    Some(unsafe { ID3D12Resource::from_raw(texture) })
}

/// A host texture of `desc` (the host's layout) in `state`, placed in a
/// piece of a heap of the allocator's (module comment: whether one may be
/// made for it). `None`, said once, if the allocator or the host refuses
/// it.
#[track_caller]
pub(crate) fn texture(
    host: &crate::host::Host,
    desc: *const D3D12_RESOURCE_DESC,
    state: D3D12_RESOURCE_STATES,
) -> Option<ID3D12Resource> {
    let allocator = allocator(host)?;
    let mut texture = std::ptr::null_mut();
    let (mut bytes, mut how, mut saved) = (0u64, 0u32, 0u64);
    let strict = STRICT.with(std::cell::Cell::get);
    // 2: a move of the packer's ([`strict`]); 3: out of a heap to be emptied.
    let grow: i32 = if strict.is_some() { 2 + i32::from(EMPTYING.with(std::cell::Cell::get)) } else { crate::cardmem::may_grow(block_size(host)).into() };
    let (away, more_than) = strict.unwrap_or((0, 0));
    let transient = TRANSIENT.with(std::cell::Cell::get) && transient_pools_on();
    // SAFETY: the allocator and the device are live; `desc` is a whole
    // description the caller holds; the out pointers are ours.
    let made = unsafe {
        let _long = crate::framecause::watch(crate::framecause::What::Texture);
        larp_d3d12ma_texture(
            allocator.0,
            host.device.as_raw(),
            desc,
            state.0,
            grow,
            small_candidate(&*desc).into(),
            transient.into(),
            away,
            more_than,
            &mut texture,
            &mut bytes,
            &mut how,
            &mut saved,
        )
    };
    if made.is_err() || texture.is_null() {
        // A move finding no room, or none fuller, is no error ([`strict`]).
        if grow >= 2 {
            NOT_FULLER.with(|n| n.set(made == NOT_FULLER_HR));
            return None;
        }
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::error!(
                error = %windows::core::Error::from(made),
                bytes,
                "placed textures: a host texture could not be placed in a heap: none is made (said once)"
            );
        });
        return None;
    }
    // 3: a heap of its own, made past the budget's target.
    if how & 1 != 0 {
        crate::cardmem::add(crate::cardmem::PAST_TARGET, 1);
        crate::ahead::count(crate::ahead::counter::TEX_PAST_TARGET);
    }
    if how & 2 != 0 {
        crate::cardmem::add(crate::cardmem::OWN_HEAP, 1);
        crate::ahead::count(crate::ahead::counter::TEX_OWN_HEAP);
    }
    crate::cardmem::add(crate::cardmem::PLACED, 1);
    if how & 4 != 0 {
        crate::cardmem::add(crate::cardmem::PLACED_SMALL, 1);
        crate::cardmem::add(crate::cardmem::PLACED_SMALL_SAVED, saved);
    }
    crate::made::at("texture placed in a heap", bytes);
    // SAFETY: a reference the call gave us.
    Some(unsafe { ID3D12Resource::from_raw(texture) })
}

fn small_candidate(desc: &D3D12_RESOURCE_DESC) -> bool {
    let Some((bytes, block)) = crate::resource::element(desc.Format.0 as u32) else { return true };
    desc.Width.div_ceil(block).checked_mul(u64::from(desc.Height).div_ceil(block))
        .and_then(|count| count.checked_mul(bytes)).is_some_and(|minimum| minimum <= 65536)
}

#[test]
fn only_read_only_single_sample_plain_textures_are_title_placeable() {
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_RESOURCE_DIMENSION_BUFFER, D3D12_RESOURCE_DIMENSION_TEXTURE2D, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
    };
    use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
    let plain = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        ..Default::default()
    };
    assert!(title_placeable(&plain, false, false));
    assert!(!title_placeable(&plain, true, false), "a clear value");
    assert!(!title_placeable(&plain, false, true), "castable formats");
    let mut d = plain;
    d.Flags = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET;
    assert!(!title_placeable(&d, false, false));
    d.Flags = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
    assert!(!title_placeable(&d, false, false));
    let mut d = plain;
    d.SampleDesc.Count = 4;
    assert!(!title_placeable(&d, false, false));
    let mut d = plain;
    d.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
    assert!(!title_placeable(&d, false, false));
}

#[test]
fn small_alignment_counts_one_slice_not_the_array() {
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM;
    let mut desc = D3D12_RESOURCE_DESC { Width: 128, Height: 128, DepthOrArraySize: 100,
        Format: DXGI_FORMAT_R8G8B8A8_UNORM, ..Default::default() };
    assert!(small_candidate(&desc));
    desc.Width += 1;
    assert!(!small_candidate(&desc));
    desc.Width = u64::MAX;
    assert!(!small_candidate(&desc));
}

/// The bytes of the heaps on the card and, of them, those in pieces taken
/// (the allocator's own counts); `None` before the first texture. A piece
/// given back is free space of its heap, for the next texture: the heap
/// itself goes back to the system only when it is empty, so letting
/// textures go lowers the second figure and, as a rule, not the card's
/// memory in use.
pub(crate) fn bytes() -> Option<[u64; 2]> {
    let layer = layer_bytes();
    let title = title_bytes();
    if layer.is_none() && title.is_none() {
        return None;
    }
    let [a, b] = layer.unwrap_or_default();
    let [c, d] = title.unwrap_or_default();
    Some([a + c, b + d])
}

/// [`bytes`] of the layer's own allocator alone (the packer's heaps).
pub(crate) fn layer_bytes() -> Option<[u64; 2]> {
    allocator_bytes(ALLOCATOR.get()?.as_ref()?)
}

/// [`bytes`] of the title textures' allocator alone ([`title_texture`]).
pub(crate) fn title_bytes() -> Option<[u64; 2]> {
    allocator_bytes(TITLE_ALLOCATOR.get()?.as_ref()?)
}

fn allocator_bytes(allocator: &Allocator) -> Option<[u64; 2]> {
    let (mut heaps, mut taken) = (0u64, 0u64);
    // SAFETY: the allocator is live for the run; the out pointers are ours.
    unsafe { larp_d3d12ma_bytes(allocator.0, &mut heaps, &mut taken) };
    Some([heaps, taken])
}

/// Releases empty GPU-local texture heaps and returns their count and bytes.
pub(crate) fn trim_empty() -> (u64, u64) {
    let (mut all_count, mut all_bytes) = (0, 0);
    for allocator in [ALLOCATOR.get(), TITLE_ALLOCATOR.get()].into_iter().flatten().flatten() {
        let (mut count, mut bytes) = (0, 0);
        // SAFETY: the allocator lives for the run, and the shim locks each pool.
        unsafe { larp_d3d12ma_trim_empty(allocator.0, &mut count, &mut bytes) };
        all_count += count;
        all_bytes += bytes;
    }
    (all_count, all_bytes)
}

/// Gives back the empty heap of each of the layer's pools in `which` (a bit
/// a pool, [`leaving`]) whose other heaps have two heaps' room free: their
/// count and bytes. The allocator keeps one empty heap a pool so that the
/// next texture needs none made in a frame; a pool with less room keeps it.
/// `all`: each pool's, wanted or not (over the budget).
/// Not the targets' pool, nor the title's own textures' ([`TITLE_ALLOCATOR`]).
pub(crate) fn trim_spares(which: u32, all: bool) -> (u64, u64) {
    ALLOCATOR.get().and_then(Option::as_ref).map_or((0, 0), |a| trim_spares_of(a, which, all))
}

/// [`trim_spares`] for every pool of both allocators but the targets'.
pub(crate) fn trim_all_spares() -> (u64, u64) {
    let of = |a: &OnceLock<Option<Allocator>>| a.get().and_then(Option::as_ref).map_or((0, 0), |a| trim_spares_of(a, u32::MAX, false));
    let ((n, bytes), (title_n, title_bytes)) = (of(&ALLOCATOR), of(&TITLE_ALLOCATOR));
    (n + title_n, bytes + title_bytes)
}

fn trim_spares_of(allocator: &Allocator, which: u32, all: bool) -> (u64, u64) {
    let (mut count, mut bytes) = (0, 0);
    // SAFETY: the allocator lives for the run, and the shim locks each pool.
    unsafe { larp_d3d12ma_trim_spares(allocator.0, which, all.into(), &mut count, &mut bytes) };
    (count, bytes)
}

/// Whether `heap` stands empty in `pool` ([`leaving`]) as the one it keeps for
/// its next texture: [`heap_used`] says 0, but the card's memory is still taken.
pub(crate) fn is_spare(pool: u32, heap: u64) -> bool {
    // SAFETY: the allocator lives for the run; the pool is read under its lock.
    ALLOCATOR.get().and_then(Option::as_ref).is_some_and(|a| unsafe { larp_d3d12ma_spare(a.0, pool) } == heap)
}

/// `heap` ([`Where::heap`]) is being emptied (`on`), or no more: while it is,
/// no move lands in it. Its pool, if anything lies in it.
pub(crate) fn leaving(heap: u64, on: bool) -> Option<u32> {
    // SAFETY: a look-up by number in the shim's counts, under its lock.
    u32::try_from(unsafe { larp_d3d12ma_leaving(heap, on.into()) }).ok()
}

/// The bytes taken in `heap` now: 0 once it is empty ([`is_spare`]) or gone.
pub(crate) fn heap_used(heap: u64) -> u64 {
    // SAFETY: as [`leaving`].
    unsafe { larp_d3d12ma_heap_used(heap) }
}

/// The pools' heaps, their count and bytes, and the bytes of all the
/// allocator's heaps (the rest are heaps of one texture); `None` before
/// the first texture. A pass over the heaps: for a line, not a frame.
pub(crate) fn blocks() -> Option<[u64; 3]> {
    let allocator = ALLOCATOR.get()?.as_ref()?;
    let (mut count, mut pooled, mut all, mut taken) = (0u64, 0u64, 0u64, 0u64);
    // SAFETY: the allocator is live for the run; the out pointers are ours.
    unsafe {
        larp_d3d12ma_blocks(allocator.0, &mut count, &mut pooled);
        larp_d3d12ma_bytes(allocator.0, &mut all, &mut taken);
    }
    Some([count, pooled, all])
}

/// The transient pools' heaps: their count and bytes (`LARP_TEX_TRANSIENT`);
/// `None` before the first texture. A pass over them: for a line.
pub(crate) fn transient_blocks() -> Option<[u64; 2]> {
    let allocator = ALLOCATOR.get()?.as_ref()?;
    let (mut count, mut bytes) = (0u64, 0u64);
    // SAFETY: the allocator is live for the run; the out pointers are ours.
    unsafe { larp_d3d12ma_transient_blocks(allocator.0, &mut count, &mut bytes) };
    Some([count, bytes])
}

#[cfg(test)]
mod tests {
    use std::ffi::c_void;

    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_FEATURE_DATA_MULTISAMPLE_QUALITY_LEVELS, D3D12_FEATURE_MULTISAMPLE_QUALITY_LEVELS, D3D12_RESOURCE_DESC,
        D3D12_RESOURCE_DIMENSION_TEXTURE2D, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, D3D12_RESOURCE_FLAG_NONE,
        D3D12_RESOURCE_STATE_COMMON, D3D12_TEXTURE_LAYOUT_UNKNOWN, D3D12CreateDevice, ID3D12Device, ID3D12Resource,
    };
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC};
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter, IDXGIFactory4};
    use windows::core::Interface;

    use super::{
        BLOCK, BLOCK_LOW_VRAM, LOW_VRAM_BUDGET, POOLS, larp_d3d12ma_blocks, larp_d3d12ma_create, larp_d3d12ma_destroy,
        larp_d3d12ma_texture, larp_d3d12ma_where, pool_blocks, select_block_size,
    };

    unsafe extern "C" {
        fn larp_d3d12ma_pool_stats(heaps: *mut c_void, index: u32, count: *mut u64, bytes: *mut u64, pieces: *mut u64);
    }

    const KIB: u64 = 1 << 10;
    const MIB: u64 = 1 << 20;

    #[test]
    fn the_default_block_size_does_not_depend_on_the_budget() {
        for budget in [Some(4 << 30), Some(6 << 30), Some(LOW_VRAM_BUDGET), Some(12 << 30), None] {
            assert_eq!(select_block_size(None, budget, false), BLOCK, "{budget:?}");
            assert_eq!(select_block_size(None, budget, true), BLOCK_LOW_VRAM, "{budget:?}");
        }
    }

    #[test]
    fn cards_of_12_gb_or_less_take_the_smaller_pools_by_default() {
        use super::small_blocks_by_default;
        const GIB: u64 = 1 << 30;
        // RTX 5070 (12,227 MiB), a full 12 GiB, 8 GiB: smaller pools.
        assert!(small_blocks_by_default(false, 12_227 * MIB));
        assert!(small_blocks_by_default(false, 12 * GIB));
        assert!(small_blocks_by_default(false, 8 * GIB));
        // 16 GiB and 24 GiB cards keep 64 MiB; unknown memory keeps it too.
        assert!(!small_blocks_by_default(false, 16 * GIB));
        assert!(!small_blocks_by_default(false, 24 * GIB));
        assert!(!small_blocks_by_default(false, 0));
        // The low VRAM profile still selects them whatever the size.
        assert!(small_blocks_by_default(true, 0));
        assert!(small_blocks_by_default(true, 24 * GIB));
        // An explicit LARP_TEX_BLOCK_MB still wins over the default.
        assert_eq!(select_block_size(Some("64"), Some(10 * GIB), true), 64 * MIB);
    }

    #[test]
    fn auto_block_size_transitions_at_8gib_dxgi_budget() {
        let auto = Some("auto");
        assert_eq!(select_block_size(auto, Some(6 << 30), false), BLOCK_LOW_VRAM);
        assert_eq!(select_block_size(Some(" AUTO "), Some(LOW_VRAM_BUDGET), false), BLOCK_LOW_VRAM);
        assert_eq!(select_block_size(auto, Some(LOW_VRAM_BUDGET + 1), false), BLOCK);
        assert_eq!(select_block_size(auto, Some(12 << 30), false), BLOCK);
        assert_eq!(select_block_size(auto, None, false), BLOCK);
    }

    /// The startup line's sizes: under 16 MiB (`LARP_TEX_BLOCK_MB` 8..15)
    /// every pool's heaps are a whole block, as the shim makes them.
    #[test]
    fn pool_blocks_match_the_shim_below_16_mib() {
        for mb in [8, 15] {
            assert_eq!(pool_blocks(mb * MIB), [mb * MIB; 5], "{mb} MiB");
        }
        assert_eq!(pool_blocks(16 * MIB), [8 * MIB, 16 * MIB, 4 * MIB, 8 * MIB, 16 * MIB]);
        assert_eq!(pool_blocks(BLOCK), [32 * MIB, 64 * MIB, 16 * MIB, 32 * MIB, 64 * MIB]);
    }

    #[test]
    fn block_size_override_validates_8_to_256_mib() {
        assert_eq!(select_block_size(Some("8"), Some(16 << 30), false), 8 << 20);
        assert_eq!(select_block_size(Some("256"), Some(6 << 30), false), 256 << 20);
        assert_eq!(select_block_size(Some("7"), Some(6 << 30), false), BLOCK);
        assert_eq!(select_block_size(Some("257"), Some(16 << 30), false), BLOCK);
        assert_eq!(select_block_size(Some("bad"), Some(6 << 30), false), BLOCK);
    }

    /// The shim's allocator on a WARP device: the real `larp_d3d12ma_create`
    /// and `larp_d3d12ma_texture`, not a copy of their rules.
    struct Shim {
        device: ID3D12Device,
        heaps: *mut c_void,
        kept: Vec<ID3D12Resource>,
    }

    impl Drop for Shim {
        fn drop(&mut self) {
            // The textures hold their pieces: they go first, then the
            // pools, their heaps and the allocator.
            self.kept.clear();
            // SAFETY: made by `larp_d3d12ma_create`, destroyed once, with
            // no texture left in it.
            unsafe { larp_d3d12ma_destroy(self.heaps) };
        }
    }

    /// What one placement gave: the pool whose pieces grew (`None`: a heap
    /// of its own), the piece's bytes, `how` and `saved`.
    #[derive(Debug, PartialEq)]
    struct Placed {
        pool: Option<u32>,
        bytes: u64,
        how: u32,
    }

    impl Shim {
        fn new(block: u64) -> Self {
            Self::with(block, false)
        }

        /// With the heaps' counts (`compact`, the packer's) or without.
        fn with(block: u64, compact: bool) -> Self {
            Self::with_cache(block, compact, false)
        }

        fn with_cache(block: u64, compact: bool, cache: bool) -> Self {
            // SAFETY: plain DXGI/D3D12 calls with valid out pointers; the
            // allocator holds the device and adapter it is given.
            unsafe {
                let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).expect("a DXGI factory");
                let adapter: IDXGIAdapter = factory.EnumWarpAdapter().expect("the WARP adapter");
                let mut device: Option<ID3D12Device> = None;
                D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut device).expect("a WARP device");
                let device = device.expect("a WARP device");
                let mut heaps = std::ptr::null_mut();
                larp_d3d12ma_create(device.as_raw(), adapter.as_raw(), block, compact.into(), 0, cache.into(), &mut heaps)
                    .ok()
                    .expect("the allocator and its pools");
                Self { device, heaps, kept: Vec::new() }
            }
        }

        /// `[count, bytes, pieces]` of pool `index`.
        fn pool(&self, index: u32) -> [u64; 3] {
            let mut stats = [0u64; 3];
            let [count, bytes, pieces] = &mut stats;
            // SAFETY: the allocator is live; the out pointers are ours.
            unsafe { larp_d3d12ma_pool_stats(self.heaps, index, count, bytes, pieces) };
            stats
        }

        fn samples_supported(&self, count: u32) -> bool {
            let mut levels = D3D12_FEATURE_DATA_MULTISAMPLE_QUALITY_LEVELS {
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                SampleCount: count,
                ..Default::default()
            };
            // SAFETY: a plain query into a structure of ours of its size.
            let asked = unsafe {
                self.device.CheckFeatureSupport(
                    D3D12_FEATURE_MULTISAMPLE_QUALITY_LEVELS,
                    (&raw mut levels).cast(),
                    size_of_val(&levels) as u32,
                )
            };
            asked.is_ok() && levels.NumQualityLevels > 0
        }

        /// The bytes the device answers for `desc` at the default alignment.
        fn size(&self, desc: &D3D12_RESOURCE_DESC) -> u64 {
            // SAFETY: a plain query of a whole description.
            unsafe { self.device.GetResourceAllocationInfo(0, &[*desc]) }.SizeInBytes
        }

        /// Places `desc` through `larp_d3d12ma_texture`; `Err` with its
        /// HRESULT where it is refused.
        fn place(&mut self, desc: &D3D12_RESOURCE_DESC, grow: bool) -> Result<Placed, windows::core::HRESULT> {
            self.place_as(desc, i32::from(grow), false, (0, 0))
        }

        /// [`Shim::place`] with the shim's `grow` (2: a move), whether the
        /// texture is a streamed mip handle's, and for a move the heap it
        /// leaves and that heap's bytes.
        fn place_as(
            &mut self,
            desc: &D3D12_RESOURCE_DESC,
            grow: i32,
            transient: bool,
            (away, more_than): (u64, u64),
        ) -> Result<Placed, windows::core::HRESULT> {
            let before: Vec<u64> = (0..POOLS).map(|i| self.pool(i)[2]).collect();
            let mut texture = std::ptr::null_mut();
            let (mut bytes, mut how, mut saved) = (0u64, 0u32, 0u64);
            // SAFETY: the allocator and the device are live; the
            // description and the out pointers are ours.
            let made = unsafe {
                larp_d3d12ma_texture(
                    self.heaps,
                    self.device.as_raw(),
                    desc,
                    D3D12_RESOURCE_STATE_COMMON.0,
                    grow,
                    super::small_candidate(desc).into(),
                    transient.into(),
                    away,
                    more_than,
                    &mut texture,
                    &mut bytes,
                    &mut how,
                    &mut saved,
                )
            };
            if made.is_err() {
                return Err(made);
            }
            assert!(!texture.is_null());
            // SAFETY: a reference the call gave us; kept so its piece stays taken.
            self.kept.push(unsafe { ID3D12Resource::from_raw(texture) });
            let grew: Vec<u32> = (0..POOLS).filter(|&i| self.pool(i)[2] > before[i as usize]).collect();
            assert!(grew.len() <= 1, "pieces taken in pools {grew:?}");
            if how & 4 != 0 {
                assert_eq!(saved + bytes, 64 * KIB, "a texture on 4 KiB saves what 64 KiB would have taken");
            }
            Ok(Placed { pool: grew.first().copied(), bytes, how })
        }
    }

    fn texture(width: u64, height: u32, samples: u32, target: bool) -> D3D12_RESOURCE_DESC {
        D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Alignment: 0,
            Width: width,
            Height: height,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: samples, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            Flags: if target { D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET } else { D3D12_RESOURCE_FLAG_NONE },
        }
    }

    #[test]
    fn pressure_trim_releases_empty_texture_heap_but_keeps_live_heap_on_warp() {
        let mut shim = Shim::new(BLOCK_LOW_VRAM);
        let desc = texture(512, 512, 1, false);
        let pool = shim.place(&desc, true).unwrap().pool.expect("pooled texture");
        let [count, bytes, pieces] = shim.pool(pool);
        assert_eq!((count, pieces), (1, 1));

        let trim = |heaps| {
            let (mut count, mut bytes) = (0, 0);
            // SAFETY: the shim owns the allocator and both output pointers are valid.
            unsafe { super::larp_d3d12ma_trim_empty(heaps, &mut count, &mut bytes) };
            (count, bytes)
        };
        assert_eq!(trim(shim.heaps), (0, 0));
        assert_eq!(shim.pool(pool), [1, bytes, 1]);

        shim.kept.clear();
        assert_eq!(shim.pool(pool), [1, bytes, 0]);
        assert_eq!(trim(shim.heaps), (1, bytes));
        assert_eq!(shim.pool(pool), [0, 0, 0]);
        assert_eq!(trim(shim.heaps), (0, 0));
        assert_eq!(shim.place(&desc, true).unwrap().pool, Some(pool));
    }

    #[test]
    fn allocation_info_cache_preserves_texture_placement_on_warp() {
        let mut baseline = Shim::new(BLOCK_LOW_VRAM);
        let mut cached = Shim::with_cache(BLOCK_LOW_VRAM, false, true);
        let small = texture(32, 32, 1, false);
        let mut array = small;
        array.DepthOrArraySize = 32;
        let target = texture(32, 32, 1, true);
        let large = texture(1024, 1152, 1, false);
        for _ in 0..3 {
            for desc in [small, array, target, large] {
                assert_eq!(cached.place(&desc, true).unwrap(), baseline.place(&desc, true).unwrap());
            }
        }
    }

    /// Every size boundary of `place()` at the three block sizes (8 MiB,
    /// the <= 8 GiB budget's 32 MiB, the default 64 MiB), the pools' heap
    /// sizes, the 4 KiB path, and targets of 1, 2, 4 and 8 samples, through
    /// the shim on a WARP device.
    #[test]
    fn shim_routes_textures_to_their_pools_on_warp() {
        for block in [8 * MIB, 15 * MIB, BLOCK_LOW_VRAM, BLOCK] {
            let mut shim = Shim::new(block);
            let non_target_most = block.min(16 * MIB);
            // (width, height, bytes at the default alignment) of
            // R8G8B8A8 textures of one level: 64 KiB tiles of 128 x 128.
            let cases: [(u64, u32, u64); 7] = [
                (128, 256, 128 * KIB),
                (512, 512, MIB),
                (512, 640, MIB + 256 * KIB),
                (1024, 1024, 4 * MIB),
                (1024, 1152, 4 * MIB + 512 * KIB),
                (2048, 2048, 16 * MIB),
                (2048, 2176, 17 * MIB),
            ];
            for (width, height, bytes) in cases {
                let desc = texture(width, height, 1, false);
                assert_eq!(shim.size(&desc), bytes, "{width}x{height}");
                let pool = if bytes > non_target_most {
                    None
                } else if bytes <= MIB {
                    Some(0)
                } else if bytes <= 4 * MIB {
                    Some(3)
                } else {
                    Some(4)
                };
                let how = if pool.is_none() { 2 } else { 0 };
                let placed = shim.place(&desc, true).unwrap_or_else(|e| panic!("{width}x{height} at {block}: {e}"));
                assert_eq!(placed, Placed { pool, bytes, how }, "{width}x{height}, block {} MiB", block / MIB);
            }

            // A texture smaller than 64 KiB is placed on 4 KiB, in pool 2.
            let small = shim.place(&texture(64, 64, 1, false), true).expect("a small texture");
            assert_eq!((small.pool, small.how), (Some(2), 4), "block {} MiB", block / MIB);
            assert!(small.bytes < 64 * KIB);

            // Targets: pool 1 up to the block, a heap of their own above,
            // and placed (not refused) at every sample count the device has.
            let rows = u32::try_from(block / (2048 * 4)).unwrap();
            let at_block = shim.place(&texture(2048, rows, 1, true), true).expect("a target of a block");
            assert_eq!(at_block, Placed { pool: Some(1), bytes: block, how: 0 });
            let over = shim.place(&texture(2048, rows + 128, 1, true), true).expect("a target over a block");
            assert_eq!((over.pool, over.how), (None, 2));
            assert!(shim.samples_supported(4), "4 samples of R8G8B8A8 are required of every device");
            for samples in [1, 2, 4, 8] {
                if !shim.samples_supported(samples) {
                    continue;
                }
                let placed = shim
                    .place(&texture(256, 256, samples, true), true)
                    .unwrap_or_else(|e| panic!("a target of {samples} samples, block {} MiB: {e}", block / MIB));
                assert_eq!((placed.pool, placed.how), (Some(1), 0), "{samples} samples");
            }

            // The pools' heap sizes: [medium, targets, 4 KiB, large, xlarge].
            let sizes: Vec<u64> = (0..5).map(|i| shim.pool(i)).map(|[count, bytes, _]| bytes / count.max(1)).collect();
            assert_eq!(sizes, pool_blocks(block), "block {} MiB", block / MIB);
            let (mut count, mut bytes) = (0, 0);
            // SAFETY: the allocator is live; the out pointers are ours.
            unsafe { larp_d3d12ma_blocks(shim.heaps, &mut count, &mut bytes) };
            assert_eq!(bytes, (0..POOLS).map(|i| shim.pool(i)[1]).sum::<u64>());
            assert_eq!((5..POOLS).map(|i| shim.pool(i)[0]).sum::<u64>(), 0, "no transient heap without transient textures");
        }
    }

    /// Without `grow` a texture takes room in the heaps there are, and a
    /// heap is made all the same only where there is none (`how` 1).
    #[test]
    fn shim_without_grow_makes_a_heap_only_when_none_has_room() {
        let mut shim = Shim::new(BLOCK_LOW_VRAM);
        let desc = texture(512, 512, 1, false);
        assert_eq!(shim.place(&desc, false).map(|p| (p.pool, p.how)), Ok((Some(0), 1)));
        assert_eq!(shim.place(&desc, false).map(|p| (p.pool, p.how)), Ok((Some(0), 0)));
        assert_eq!(shim.pool(0)[0], 1);
    }

    /// Without `grow` a texture over the xlarge size takes room in the
    /// xlarge pool's heaps where one has it; where none has, and for one
    /// over a block, its own heap is made all the same and counted as
    /// both (`how` 3). With `grow` it has its own heap (`how` 2).
    #[test]
    fn shim_without_grow_places_large_textures_in_heaps_there_are() {
        let mut shim = Shim::new(BLOCK);
        let large = texture(2048, 2176, 1, false);
        assert_eq!(shim.size(&large), 17 * MIB);
        assert_eq!(shim.place(&large, false), Ok(Placed { pool: None, bytes: 17 * MIB, how: 3 }));
        assert_eq!(shim.place(&large, true), Ok(Placed { pool: None, bytes: 17 * MIB, how: 2 }));
        // A heap of the xlarge pool, with 48 MiB free.
        let xlarge = shim.place(&texture(2048, 2048, 1, false), true).expect("a 16 MiB texture");
        assert_eq!((xlarge.pool, xlarge.how), (Some(4), 0));
        assert_eq!(shim.place(&large, false), Ok(Placed { pool: Some(4), bytes: 17 * MIB, how: 0 }));
        assert_eq!(shim.pool(4)[0], 1, "no heap made for it");
        // Over a block no heap has room: its own, past the target.
        let over = texture(2048, 8320, 1, false);
        assert!(shim.size(&over) > BLOCK);
        assert_eq!(shim.place(&over, false).map(|p| (p.pool, p.how)), Ok((None, 3)));
        let target = texture(2048, 8320, 1, true);
        assert_eq!(shim.place(&target, false).map(|p| (p.pool, p.how)), Ok((None, 3)));
    }


    /// `LARP_TEX_TRANSIENT`'s pools (#3830 over the size classes): a
    /// streamed mip handle's texture goes to its size class's transient
    /// twin (5, 6, 7); 4 KiB textures and targets keep their pools. Past the
    /// budget's target it first takes free space of its size class's other
    /// pool, and a heap is made for it only where neither has room.
    #[test]
    fn transient_textures_have_pools_of_their_own_but_make_no_extra_heap_past_the_target() {
        let mut shim = Shim::new(BLOCK);
        let transient = |shim: &mut Shim, desc, grow| shim.place_as(&desc, grow, true, (0, 0)).map(|p| (p.pool, p.how));
        assert_eq!(transient(&mut shim, texture(512, 512, 1, false), 1), Ok((Some(5), 0)), "medium");
        assert_eq!(transient(&mut shim, texture(1024, 1024, 1, false), 1), Ok((Some(6), 0)), "large");
        assert_eq!(transient(&mut shim, texture(2048, 2048, 1, false), 1), Ok((Some(7), 0)), "xlarge");
        assert_eq!(transient(&mut shim, texture(64, 64, 1, false), 1), Ok((Some(2), 4)), "4 KiB");
        assert_eq!(transient(&mut shim, texture(256, 256, 1, true), 1), Ok((Some(1), 0)), "target");
        assert_eq!(shim.place(&texture(512, 512, 1, false), true).map(|p| p.pool), Ok(Some(0)), "not transient");

        // Past the target: the medium transient pool's heap has room, so
        // it is taken; with a fresh allocator, the permanent pool's.
        assert_eq!(transient(&mut shim, texture(512, 512, 1, false), 0), Ok((Some(5), 0)));
        let mut fresh = Shim::new(BLOCK);
        fresh.place(&texture(512, 512, 1, false), true).expect("a heap of the medium pool");
        assert_eq!(transient(&mut fresh, texture(512, 512, 1, false), 0), Ok((Some(0), 0)), "free space of pool 0");
        assert_eq!(fresh.pool(5)[0], 0, "no heap made for it");
        // Neither has room: a heap of the transient pool, counted.
        assert_eq!(transient(&mut fresh, texture(1024, 1024, 1, false), 0), Ok((Some(6), 1)));
        // Over the xlarge size, past the target: room of the xlarge pools' heaps.
        let large = texture(2048, 2176, 1, false);
        assert_eq!(transient(&mut shim, large, 0), Ok((Some(7), 0)));
        // Heap sizes: as their size classes'.
        let sizes: Vec<u64> = (5..POOLS).map(|i| shim.pool(i)).map(|[count, bytes, _]| bytes / count.max(1)).collect();
        let [med, _, _, large_block, xlarge] = pool_blocks(BLOCK);
        assert_eq!(sizes, [med, large_block, xlarge]);
    }

    /// The shim's heap counts are the process's: the tests that put heaps
    /// in them, or look at how many there are, run one at a time.
    static COUNTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn counts() -> std::sync::MutexGuard<'static, ()> {
        COUNTS.lock().unwrap_or_else(|e| e.into_inner())
    }

    unsafe extern "C" {
        fn larp_d3d12ma_test_count_fault() -> i32;
        fn larp_d3d12ma_test_lands_fuller() -> i32;
        fn larp_d3d12ma_test_counted() -> i32;
        fn larp_d3d12ma_test_over_count() -> i32;
    }

    /// Where a texture of `shim`'s lies (`larp_d3d12ma_where`), with whether
    /// a fuller heap of its pool has its room.
    fn where_in(shim: &Shim, texture: &ID3D12Resource) -> Option<(u64, u64, u64, u64, bool)> {
        let (mut heap, mut used, mut size, mut len, mut fuller) = (0u64, 0u64, 0u64, 0u64, 0i32);
        // SAFETY: the allocator and the texture are live; the out pointers are ours.
        let pooled = unsafe {
            larp_d3d12ma_where(shim.heaps, texture.as_raw(), &mut heap, &mut used, &mut size, &mut len, &mut fuller)
        };
        (pooled != 0).then_some((heap, used, size, len, fuller != 0))
    }

    /// Without the packer nothing is counted and a texture is no pool's to
    /// `larp_d3d12ma_where`; with it, its heap is counted while it lives,
    /// at its pool's own heap size, and not after (#4113).
    #[test]
    fn heaps_are_counted_only_with_the_packer_at_their_pools_size() {
        let _one = counts();
        // SAFETY: a test function of the shim's with no arguments.
        let counted = || unsafe { larp_d3d12ma_test_counted() };
        assert_eq!(counted(), 0);
        for compact in [false, true] {
            let mut shim = Shim::with(BLOCK, compact);
            let placed = shim.place(&texture(512, 512, 1, false), true).expect("a medium texture");
            assert_eq!(placed.pool, Some(0));
            let texture = shim.kept.last().unwrap().clone();
            assert_eq!(counted(), i32::from(compact), "compact {compact}");
            let found = where_in(&shim, &texture);
            if compact {
                let (_, used, size, len, fuller) = found.expect("counted");
                assert_eq!((used, size, len, fuller), (MIB, pool_blocks(BLOCK)[0], MIB, false));
            } else {
                assert!(found.is_none());
            }
            drop(texture);
            drop(shim);
            // (Up to 2 s: a host may destroy a texture a little after its last reference goes.)
            let gone = (0..200).any(|_| {
                let gone = counted() == 0;
                if !gone {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                gone
            });
            assert!(gone, "no heap is counted after its textures went (compact {compact}): {}", counted());
        }
    }

    /// The packer's move (`grow` 2): only into a fuller heap of the pool of
    /// the heap it leaves, never making one. Medium pool heaps of 8 MiB
    /// (block 8 MiB): heap A holds 6 textures of 1 MiB, heap B 1; B's
    /// texture moves into A, A's does not move (B is no fuller), and with
    /// A full a move finds no room and makes no heap.
    #[test]
    fn a_move_lands_only_in_a_fuller_heap_of_its_pool_and_makes_none() {
        let _one = counts();
        let mut shim = Shim::with(8 * MIB, true);
        let one = texture(512, 512, 1, false);
        for _ in 0..8 {
            assert_eq!(shim.place(&one, true).map(|p| p.pool), Ok(Some(0)));
        }
        assert_eq!(shim.pool(0)[0], 1, "8 of 1 MiB fill one heap of 8");
        assert_eq!(shim.place(&one, true).map(|p| p.pool), Ok(Some(0)));
        assert_eq!(shim.pool(0)[0], 2, "the ninth makes a second");
        let lone = shim.kept.pop().unwrap();
        shim.kept.truncate(6);
        let (a, a_used) = {
            let w = where_in(&shim, &shim.kept[0]).unwrap();
            (w.0, w.1)
        };
        let (b, b_used, _, _, fuller) = where_in(&shim, &lone).unwrap();
        assert_ne!(a, b);
        assert_eq!((a_used, b_used), (6 * MIB, MIB));
        assert!(fuller, "A is fuller than B and has its room");
        // A's texture: B is no fuller.
        let from_a = shim.place_as(&one, 2, false, (a, a_used));
        assert_eq!(from_a, Err(windows::core::HRESULT(0x8000_4004_u32 as i32)), "not fuller");
        // B's: into A.
        let moved = shim.place_as(&one, 2, false, (b, b_used)).expect("a move into A");
        assert_eq!((moved.pool, moved.how), (Some(0), 0));
        assert_eq!(where_in(&shim, shim.kept.last().unwrap()).unwrap().0, a);
        drop(lone);
        // A full (6 + 1 + 1): no room, and no heap made for a move.
        shim.place(&one, false).expect("the last MiB of A");
        let heaps = shim.pool(0)[0];
        let (a, a_used) = {
            let w = where_in(&shim, &shim.kept[0]).unwrap();
            (w.0, w.1)
        };
        assert!(shim.place_as(&one, 2, false, (a, a_used)).is_err());
        assert_eq!(shim.pool(0)[0], heaps, "a move makes no heap");
    }

    /// A heap spent (`crate::mips` `spend_kept`), on real heaps: A holds one
    /// texture shown, 5 kept and 2 free pieces, B 4 textures. Counting all A
    /// holds, B is no fuller; counting what is shown, an ordinary move ends at
    /// A's own hole, and one that empties A goes past it into B. Then the
    /// kept ones go, and A goes back to the system.
    #[test]
    fn a_heap_of_kept_textures_empties_and_goes_back_on_warp() {
        let _one = counts();
        let mut shim = Shim::with(8 * MIB, true);
        let one = texture(512, 512, 1, false);
        for _ in 0..12 {
            assert_eq!(shim.place(&one, true).map(|p| p.pool), Ok(Some(0)));
        }
        assert_eq!(shim.pool(0)[0], 2);
        let b = shim.kept.split_off(8);
        shim.kept.truncate(6);
        let place = |shim: &Shim, t: &ID3D12Resource| where_in(shim, t).map(|w| (w.0, w.1)).unwrap();
        let ((a, a_used), (b_heap, b_used)) = (place(&shim, &shim.kept[0]), place(&shim, &b[0]));
        assert_eq!((a_used, b_used), (6 * MIB, 4 * MIB));
        assert!(shim.place_as(&one, 3, false, (a, a_used)).is_err(), "B holds less than all of A");
        assert_eq!(shim.pool(0)[2], 10, "what was refused went back");
        let moved = shim.place_as(&one, 3, false, (a, MIB)).expect("a move into B");
        assert_eq!((moved.pool, moved.how), (Some(0), 0));
        assert_eq!(place(&shim, shim.kept.last().unwrap()).0, b_heap);
        assert_eq!(shim.pool(0)[2], 11);
        // The shown one's old texture and the kept ones go.
        shim.kept.drain(..6);
        let (mut count, mut bytes) = (0, 0);
        for _ in 0..200 {
            // SAFETY: the shim owns the allocator; both out pointers are ours.
            unsafe { super::larp_d3d12ma_trim_empty(shim.heaps, &mut count, &mut bytes) };
            if count > 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!((count, bytes), (1, 8 * MIB));
        assert_eq!(shim.pool(0), [1, 8 * MIB, 5]);
    }

    /// A heap being emptied takes no move, whichever heap the move is out of
    /// (else the heap spent before takes what the next one gives, and neither
    /// empties); and a heap's count tells when it has emptied.
    #[test]
    fn no_move_lands_in_a_heap_that_is_being_emptied_on_warp() {
        let _one = counts();
        let mut shim = Shim::with(8 * MIB, true);
        let one = texture(512, 512, 1, false);
        for _ in 0..12 {
            assert_eq!(shim.place(&one, true).map(|p| p.pool), Ok(Some(0)));
        }
        // A: 6 of 8, B: 4 of 8.
        let b = shim.kept.split_off(8);
        shim.kept.truncate(6);
        let place = |shim: &Shim, t: &ID3D12Resource| where_in(shim, t).map(|w| (w.0, w.1)).unwrap();
        let ((a, _), (b_heap, b_used)) = (place(&shim, &shim.kept[0]), place(&shim, &b[0]));
        assert_eq!(super::leaving(a, true), Some(0));
        for grow in [2, 3] {
            assert!(shim.place_as(&one, grow, false, (b_heap, b_used)).is_err(), "A is going");
        }
        assert_eq!((super::heap_used(a), super::heap_used(b_heap)), (6 * MIB, 4 * MIB));
        // It is not going after all: moves may land in it again.
        assert_eq!(super::leaving(a, false), Some(0));
        assert!(shim.place_as(&one, 3, false, (b_heap, b_used)).is_ok());
        assert_eq!(place(&shim, shim.kept.last().unwrap()).0, a);
        shim.kept.clear();
        for _ in 0..200 {
            if super::heap_used(a) == 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!((super::heap_used(a), super::leaving(a, true)), (0, None));
    }

    /// The heap to be emptied has more holes than a search went past before
    /// 1.3.58's second change (16), and it is walked first: the move still
    /// finds the other heap.
    #[test]
    fn a_move_out_goes_past_all_the_holes_of_its_own_heap_on_warp() {
        let _one = counts();
        let mut shim = Shim::with(8 * MIB, true);
        // 128 KiB, 64 to a heap: A keeps 44 (20 holes), B, last made, 20.
        let small = texture(128, 256, 1, false);
        for _ in 0..128 {
            shim.place(&small, true).unwrap();
        }
        let mut b = shim.kept.split_off(64);
        b.truncate(20);
        let mut a: Vec<_> = std::mem::take(&mut shim.kept);
        a.truncate(44);
        let (heap, pool) = (where_in(&shim, &a[0]).unwrap().0, where_in(&shim, &b[0]).unwrap().0);
        assert_ne!(heap, pool);
        let moved = shim.place_as(&small, 3, false, (heap, 128 * KIB));
        assert!(moved.is_ok(), "{moved:?}");
        assert_eq!(where_in(&shim, shim.kept.last().unwrap()).unwrap().0, pool);
    }

    /// More holes than the 64 refused pieces a search held before: 68 in the
    /// heap to be emptied, and as many in one let go before it and not empty
    /// yet, both walked before the emptier one there is room in. Each move
    /// finds that one, and takes no hole of the others.
    #[test]
    fn a_heap_of_many_holes_can_be_emptied_on_warp() {
        let _one = counts();
        let mut shim = Shim::with(8 * MIB, true);
        // 64 KiB, 128 to a heap: A and B keep 60 each (20 of A's are shown,
        // the rest is cache), C, last made, 30.
        let small = texture(128, 128, 1, false);
        assert_eq!(shim.size(&small), 64 * KIB);
        for _ in 0..3 * 128 {
            shim.place(&small, true).unwrap();
        }
        let mut c = shim.kept.split_off(256);
        let mut b = shim.kept.split_off(128);
        let mut a = std::mem::take(&mut shim.kept);
        a.truncate(60);
        b.truncate(60);
        c.truncate(30);
        let heap = |shim: &Shim, t: &ID3D12Resource| where_in(shim, t).unwrap().0;
        let [a_heap, b_heap, c_heap] = [&a, &b, &c].map(|of| heap(&shim, &of[0]));
        assert!(a_heap != b_heap && b_heap != c_heap && a_heap != c_heap);
        super::leaving(b_heap, true);
        super::leaving(a_heap, true);
        for n in 0..20 {
            let moved = shim.place_as(&small, 3, false, (a_heap, 20 * 64 * KIB));
            assert!(moved.is_ok(), "{n}: {moved:?}");
            assert_eq!(heap(&shim, shim.kept.last().unwrap()), c_heap, "{n}");
        }
        assert_eq!((super::heap_used(a_heap), super::heap_used(b_heap)), (60 * 64 * KIB, 60 * 64 * KIB));
    }

    /// A streamed texture that spilled into a pool that is not the transient
    /// ones' is moved within the pool it lies in, whatever the switch says.
    #[test]
    fn a_spilled_transient_texture_moves_within_the_pool_it_lies_in_on_warp() {
        let _one = counts();
        let mut shim = Shim::with(8 * MIB, true);
        let one = texture(512, 512, 1, false);
        for _ in 0..12 {
            assert_eq!(shim.place(&one, true).map(|p| p.pool), Ok(Some(0)));
        }
        let b = shim.kept.split_off(8);
        shim.kept.truncate(2);
        let (a, _) = where_in(&shim, &shim.kept[0]).map(|w| (w.0, w.1)).unwrap();
        let moved = shim.place_as(&one, 3, true, (a, 2 * MIB)).expect("a move within the plain pool");
        assert_eq!(moved.pool, Some(0));
        assert_eq!(where_in(&shim, shim.kept.last().unwrap()).unwrap().0, where_in(&shim, &b[0]).unwrap().0);
    }

    /// The empty heap a pool keeps for its next texture stays while the pool
    /// has no room elsewhere, goes once two heaps' room is free in the
    /// others, and only in the pools asked for; the targets' always stays.
    #[test]
    fn a_pool_keeps_the_spare_heap_it_wants_on_warp() {
        let trim_as = |shim: &Shim, which: u32, all: bool| {
            let (mut count, mut bytes) = (0, 0);
            // SAFETY: the shim owns the allocator; both out pointers are ours.
            unsafe { super::larp_d3d12ma_trim_spares(shim.heaps, which, all.into(), &mut count, &mut bytes) };
            (count, bytes)
        };
        let trim = |shim: &Shim, which: u32| trim_as(shim, which, false);
        let (one, target) = (texture(512, 512, 1, false), texture(512, 512, 1, true));
        for (holes, goes) in [(15, false), (16, true)] {
            let mut shim = Shim::new(8 * MIB);
            // An empty heap in the targets' pool.
            assert_eq!(shim.place(&target, true).unwrap().pool, Some(1));
            shim.kept.clear();
            // SAFETY: the shim owns the allocator.
            let spare = |shim: &Shim, pool| unsafe { super::larp_d3d12ma_spare(shim.heaps, pool) };
            assert_ne!(spare(&shim, 1), 0);
            // Four full heaps and a fifth with one piece; then `holes` pieces
            // go from the four, none of them emptied, and the fifth's last.
            for _ in 0..33 {
                shim.place(&one, true).unwrap();
            }
            assert_eq!(shim.pool(0), [5, 40 * MIB, 33]);
            let last = shim.kept.pop();
            assert_eq!(spare(&shim, 0), 0, "none is empty");
            let mut n = 0;
            shim.kept.retain(|_| {
                n += 1;
                (n - 1) % 8 >= 4 || (n - 1) / 8 * 4 + (n - 1) % 8 >= holes
            });
            drop(last);
            assert_eq!(shim.pool(0), [5, 40 * MIB, 32 - holes]);
            // The one that emptied and stays is known for what it is.
            assert_ne!(spare(&shim, 0), 0);
            assert_eq!([spare(&shim, 3), spare(&shim, 99)], [0, 0]);
            assert_eq!(trim(&shim, 1 << 3), (0, 0), "another pool was asked");
            assert_eq!(trim(&shim, u32::MAX), if goes { (1, 8 * MIB) } else { (0, 0) }, "{holes} MiB free elsewhere");
            assert_eq!(shim.pool(0)[0], 5 - u64::from(goes));
            assert_eq!(spare(&shim, 0) == 0, goes);
            assert_eq!(shim.pool(1), [1, 8 * MIB, 0], "the targets' spare stays");
            // Over the budget it goes, wanted or not; the targets' still stays.
            assert_eq!(trim_as(&shim, u32::MAX, true), if goes { (0, 0) } else { (1, 8 * MIB) });
            assert_eq!([shim.pool(0)[0], shim.pool(1)[0]], [4, 1]);
        }
    }

    /// A heap is said to be as large as it is: its pool's size, for a texture of
    /// more than half of it too (the allocator gives those a heap of their own
    /// only in pools with no heap size set, not here); and one too large for the
    /// pools has its own heap, which counts too and goes back with it.
    #[test]
    fn a_heap_is_said_to_be_as_large_as_it_is_on_warp() {
        let _one = counts();
        let mut shim = Shim::with(8 * MIB, true);
        let lies = |shim: &mut Shim, desc: &D3D12_RESOURCE_DESC| {
            let size = shim.size(desc);
            shim.place(desc, true).unwrap();
            (size, where_in(shim, shim.kept.last().unwrap()).map(|w| (w.1, w.2, w.3)))
        };
        assert_eq!(lies(&mut shim, &texture(512, 512, 1, false)), (MIB, Some((MIB, 8 * MIB, MIB))));
        let (size, own) = lies(&mut shim, &texture(1024, 1280, 1, false));
        assert!(size > 4 * MIB && size < 8 * MIB, "{size}");
        assert_eq!(own, Some((size, 8 * MIB, size)));
        assert_eq!(shim.pool(4), [1, 8 * MIB, 1]);
        let (size, own) = lies(&mut shim, &texture(2048, 2048, 1, false));
        assert_eq!((size, own), (16 * MIB, Some((16 * MIB, 16 * MIB, 16 * MIB))));
        let heap = where_in(&shim, shim.kept.last().unwrap()).unwrap().0;
        assert_eq!((super::heap_used(heap), super::leaving(heap, true)), (16 * MIB, None));
        shim.kept.clear();
        assert_eq!(super::heap_used(heap), 0);
    }

    /// The counts' own cases (`d3d12ma/shim.cpp`, #4113): a move lands only
    /// in a fuller other heap of its pool; a count past a heap's size is no
    /// room and no fuller heap; a failing count returns cleanly.
    #[test]
    fn the_counts_cases_hold() {
        let _one = counts();
        // SAFETY: test functions of the shim's with no arguments, no device.
        unsafe {
            assert_eq!(larp_d3d12ma_test_lands_fuller(), 0b11_1111);
            assert_eq!(larp_d3d12ma_test_over_count(), 0b1_1111);
            assert_eq!(larp_d3d12ma_test_count_fault(), 0b1111);
        }
    }

    #[test]
    fn strict_and_transient_hold_only_inside_and_only_on_their_thread() {
        use super::{NOT_FULLER, STRICT, TRANSIENT, as_transient, not_fuller, strict};
        assert_eq!(STRICT.with(std::cell::Cell::get), None);
        let inside = strict((7, 9), || {
            let other = std::thread::spawn(|| STRICT.with(std::cell::Cell::get)).join().unwrap();
            (STRICT.with(std::cell::Cell::get), other)
        });
        assert_eq!(inside, (Some((7, 9)), None));
        assert_eq!(STRICT.with(std::cell::Cell::get), None, "back to normal placement after");
        assert!(std::panic::catch_unwind(|| strict((7, 9), || panic!("making failed"))).is_err());
        assert_eq!(STRICT.with(std::cell::Cell::get), None, "back to normal placement after a panic");
        NOT_FULLER.with(|n| n.set(true));
        strict((7, 9), || assert!(!not_fuller()));
        assert!(as_transient(true, || TRANSIENT.with(std::cell::Cell::get)));
        assert!(!TRANSIENT.with(std::cell::Cell::get));
        assert!(std::panic::catch_unwind(|| as_transient(true, || panic!("making failed"))).is_err());
        assert!(!TRANSIENT.with(std::cell::Cell::get), "as before after a panic");
    }
}

#[cfg(test)]
mod search_tests {
    //! The allocator's search of one heap (`BlockMetadata_TLSF::
    //! CreateAllocationRequest`), on virtual blocks: no device.
    use std::ffi::c_void;
    use std::time::{Duration, Instant};

    unsafe extern "C" {
        fn larp_d3d12ma_test_heap(pieces: u32, piece: u64) -> *mut c_void;
        fn larp_d3d12ma_test_ask(heap: *mut c_void, bytes: u64, align: u64, rounds: u32) -> u32;
        fn larp_d3d12ma_test_heap_of(sizes: *const u64, count: u32, holes: u32) -> *mut c_void;
        fn larp_d3d12ma_test_place(heap: *mut c_void, bytes: u64, align: u64, flags: u32) -> u64;
        fn larp_d3d12ma_test_heap_free(heap: *mut c_void);
    }

    /// `ALLOCATION_FLAG_STRATEGY_MIN_MEMORY` and `_MIN_TIME`.
    const MIN_MEMORY: u32 = 0x0001_0000;
    const MIN_TIME: u32 = 0x0002_0000;

    const PIECE: u64 = 64 << 10;

    /// A heap of `pieces` 64 KiB pieces with every other one free.
    struct Fragmented(*mut c_void);

    impl Fragmented {
        fn new(pieces: u32) -> Self {
            // SAFETY: a plain function of the shim's; no device is used.
            let heap = unsafe { larp_d3d12ma_test_heap(pieces, PIECE) };
            assert!(!heap.is_null());
            Self(heap)
        }

        /// How many of `rounds` requests for `bytes` the heap refuses.
        fn refused(&self, bytes: u64, rounds: u32) -> u32 {
            // SAFETY: the heap is live until drop.
            unsafe { larp_d3d12ma_test_ask(self.0, bytes, PIECE, rounds) }
        }

        /// What one refusal of two pieces' bytes takes: the least of
        /// several timed runs.
        fn refusal(&self, rounds: u32) -> Duration {
            let run = || {
                let from = Instant::now();
                assert_eq!(self.refused(2 * PIECE, rounds), rounds);
                from.elapsed() / rounds
            };
            (0..7).map(|_| run()).min().unwrap()
        }
    }

    impl Drop for Fragmented {
        fn drop(&mut self) {
            // SAFETY: made by `new`, freed once.
            unsafe { larp_d3d12ma_test_heap_free(self.0) }
        }
    }

    #[test]
    fn a_fragmented_heap_places_what_fits_and_refuses_what_does_not() {
        let heap = Fragmented::new(1024);
        assert_eq!(heap.refused(PIECE / 4, 64), 0);
        assert_eq!(heap.refused(PIECE, 64), 0);
        assert_eq!(heap.refused(PIECE + 1, 64), 64);
        assert_eq!(heap.refused(2 * PIECE, 64), 64);
        assert_eq!(heap.refused(PIECE, 64), 0, "a refusal leaves the heap as it was");
    }

    /// The search still goes on to the lists of larger pieces when the
    /// first one it finds does not fit: a 96 KiB hole at 64 KiB cannot
    /// hold 64 KiB on 256 KiB, the 128 KiB hole at 256 KiB can, and it is
    /// in a later list.
    #[test]
    fn a_piece_in_a_later_list_is_found_when_the_first_fails_alignment() {
        const K: u64 = 1 << 10;
        let sizes = [64 * K, 96 * K, 96 * K, 128 * K, 128 * K];
        // SAFETY: plain functions of the shim's; no device is used.
        let heap = Fragmented(unsafe { larp_d3d12ma_test_heap_of(sizes.as_ptr(), 5, 0b01010) });
        assert!(!heap.0.is_null());
        // SAFETY: the heap is live until drop.
        let place = |bytes, align, flags| unsafe { larp_d3d12ma_test_place(heap.0, bytes, align, flags) };
        assert_eq!(place(96 * K, 1, MIN_MEMORY), 64 * K, "the first hole is where the test means it to be");
        assert_eq!(place(128 * K, 1, MIN_MEMORY), 256 * K, "and the second");
        for (flags, name) in [(0, "default"), (MIN_TIME, "MIN_TIME"), (MIN_MEMORY, "MIN_MEMORY")] {
            assert_eq!(place(64 * K, 256 * K, flags), 256 * K, "{name}");
        }
        assert_eq!(place(64 * K, 512 * K, 0), u64::MAX, "no hole starts on 512 KiB");
    }

    /// The search gives the same answers as the released file's, so
    /// only its cost can be told apart: it must not walk every free
    /// piece of a heap to refuse. The assertion is on the ratio of two
    /// times measured here, each the least of seven runs: about 1 now,
    /// about 300 with the released file (113 us against 0.36 us).
    #[test]
    fn a_refusal_does_not_walk_the_free_pieces() {
        let (few, many) = (Fragmented::new(16), Fragmented::new(64 << 10));
        let (few, many) = (few.refusal(20_000), many.refusal(200));
        println!("a refusal by a heap of 8 free pieces {few:?}, of 32,768 free pieces {many:?}");
        assert!(many < few * 32, "8 free pieces {few:?}, 32,768 free pieces {many:?}");
    }
}

/// Per pool (textures that are no targets, targets, textures on 4 KiB): its
/// heaps and their bytes; `None` before the first texture (the allocator is
/// never made for this). A pass over each pool's heaps under its lock: for
/// a sample off the threads that place textures (`crate::ahead`), not for a
/// frame.
pub(crate) fn live_pool_blocks() -> Option<[[u64; 2]; 3]> {
    let allocator = ALLOCATOR.get()?.as_ref()?;
    let (mut count, mut bytes) = ([0u64; 3], [0u64; 3]);
    // SAFETY: the allocator is live for the run; the out arrays are ours,
    // three each, as the shim writes.
    unsafe { larp_d3d12ma_pool_blocks(allocator.0, &mut count, &mut bytes) };
    Some(std::array::from_fn(|i| [count[i], bytes[i]]))
}
