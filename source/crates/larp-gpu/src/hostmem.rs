//! The memory the layer takes on the host device, by pool: what each pool
//! holds now, in every build, for a log line ([`second`]) and the
//! performance panel (`crate::overlay::perf`).
//!
//! A pool is a purpose, as one tuning memory names it ([`Pool`]); the
//! maker of a resource names the pool, as a parameter of the function that
//! makes it (`Host::uav_buffer` and its kin, `crate::heaps::buffer`). Each
//! count says where the memory lies ([`Place`], from the heap's
//! properties): the card's own memory (heap types DEFAULT and GPU_UPLOAD,
//! a custom heap in pool L1) or the PC's (UPLOAD, READBACK, the custom
//! write-back heap of `Host::shared_buffer`).
//!
//! What is counted, and its bytes:
//! - A committed resource ([`committed`]): a buffer's width on 64 KiB (the
//!   step D3D12 places a buffer on), a texture's `GetResourceAllocationInfo`
//!   size.
//! - A heap used whole by one maker ([`heap`]): its size. A resource placed
//!   in it takes nothing more (`Host::uav_buffer_from`).
//! - A piece of a heap of `crate::heaps`' ([`piece`]): the piece's length,
//!   in the maker's pool; the heaps themselves ([`heap_of_pieces`]) are
//!   counted apart, and what pieces do not take of them is their free
//!   space.
//! - The textures the title places (`crate::texheap`): D3D12 Memory
//!   Allocator's own counts of its heaps and of the pieces taken, read when
//!   the account is read; the pieces are [`Pool::Streamed`], the rest of
//!   those heaps is free space.
//!
//! What is done with the account, the card's budget and what each pool
//! gives up for it, is `crate::cardmem`; its figures end the line.
//!
//! So the pools on the card and the free space of the layer's heaps there
//! are the card's memory the layer took. The system's count of the card's
//! memory in use (`Host::video_memory_groups`) less that is memory nothing
//! here names: the runtime's and the driver's own, DLSS's, the swap chain,
//! pipelines, descriptor and query heaps (not counted: small, and their
//! memory is the host's to lay out).
//!
//! A count ends when the host destroys the object: a private-data object of
//! the resource's or the heap's ([`Tag`]), which the host releases then, as
//! `crate::host`'s `Gone` and `crate::heaps`' pieces are; no release path
//! has to know of the account. A piece of `crate::heaps` is taken out by
//! that module's own private data, so a piece costs two atomic adds and
//! nothing else. The counts are atomics, read without a lock of the
//! layer's by the panel four times a second ([`now`]).

use std::ffi::c_void;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::{GUID, HRESULT, IUnknown, Interface};

/// What memory is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum Pool {
    /// The textures the title places in its memory and streams: pieces of
    /// D3D12 Memory Allocator's heaps (`crate::texheap`), the kept mip
    /// textures among them (`crate::mips`).
    Streamed = 0,
    /// The title's texture objects (its render targets and the other
    /// textures it makes as objects, `crate::resource` `host_texture`),
    /// their depth twins and the buffers copies between twins and aliased
    /// textures go through.
    Textures,
    /// Host copies of title memory (`crate::shadow`): buffers on the card,
    /// windows mapped on the card or in the PC's memory, buffer objects'
    /// copies, the hashes of copies' pieces on the card.
    Copies,
    /// The title's graphics heap fed on the card (`crate::heapfeed`,
    /// `Host::uav_buffer_in_heap`).
    FedHeap,
    /// The buffers streamed geometry is cut from (`crate::pieces`).
    Geometry,
    /// Ray tracing (`crate::rt`): structures, scratch, the positions' pool,
    /// decoded inputs, instance arrays, counts.
    RayTracing,
    /// What binding takes: the lists' scratch chunks and constants on the
    /// card, indirect work's budget and arguments, the shift table
    /// (`crate::descriptor::host`), the walks' directory and tables
    /// (`crate::memory`), buffers a list's copy goes through.
    Bind,
    /// Frame generation's own textures (`crate::dlssfg`).
    FrameGen,
    /// The sharpening pass's copy of the upscaled picture (`crate::sharpen`).
    Sharpen,
    /// Upload and staging memory the CPU fills for the card to read.
    Upload,
    /// Memory the card writes for the CPU to read: read-back buffers,
    /// textures' read-back buffers (`crate::copyback`), what shaders wrote
    /// to copies fetched back, occlusion query results.
    ReadBack,
    /// Diagnostics and timing: time stamps, the pass recorder, captures.
    Diagnostics,
    /// The heaps the title's alias pool's host copies share
    /// (`crate::poolheap`); without sharing those copies are with the
    /// texture objects and the title memory copies.
    AliasPool,
}

/// Every pool, in [`Pool`]'s order.
pub(crate) const POOLS: [Pool; 13] = [
    Pool::Streamed,
    Pool::Textures,
    Pool::Copies,
    Pool::FedHeap,
    Pool::Geometry,
    Pool::RayTracing,
    Pool::Bind,
    Pool::FrameGen,
    Pool::Sharpen,
    Pool::Upload,
    Pool::ReadBack,
    Pool::Diagnostics,
    Pool::AliasPool,
];
const N: usize = POOLS.len();

impl Pool {
    /// Its name in the log line and on the panel (20 characters at most).
    pub(crate) fn name(self) -> &'static str {
        let (key, fallback) = match self {
            Pool::Streamed => ("pool.streamed", "streamed textures"),
            Pool::Textures => ("pool.textures", "texture objects"),
            Pool::Copies => ("pool.copies", "title memory copies"),
            Pool::FedHeap => ("pool.fed_heap", "fed graphics heap"),
            Pool::Geometry => ("pool.geometry", "geometry pieces"),
            Pool::RayTracing => ("pool.ray_tracing", "ray tracing"),
            Pool::Bind => ("pool.bind", "bind scratch, tables"),
            Pool::FrameGen => ("pool.frame_gen", "frame generation"),
            Pool::Sharpen => ("pool.sharpen", "sharpening"),
            Pool::Upload => ("pool.upload", "upload, staging"),
            Pool::ReadBack => ("pool.read_back", "read-backs"),
            Pool::Diagnostics => ("pool.diagnostics", "diagnostics"),
            Pool::AliasPool => ("pool.alias_pool", "alias pool, shared"),
        };
        larp_core::i18n::lookup(key).unwrap_or(fallback)
    }
}

/// Where memory lies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum Place {
    /// The card's own memory.
    Card = 0,
    /// The PC's memory.
    Pc = 1,
}

/// Where a heap of `heap`'s properties lies.
pub(crate) fn place_of(heap: &D3D12_HEAP_PROPERTIES) -> Place {
    match heap.Type {
        D3D12_HEAP_TYPE_DEFAULT | D3D12_HEAP_TYPE_GPU_UPLOAD => Place::Card,
        D3D12_HEAP_TYPE_CUSTOM if heap.MemoryPoolPreference == D3D12_MEMORY_POOL_L1 => Place::Card,
        _ => Place::Pc,
    }
}

/// Bytes alive by pool and place: committed resources, heaps used whole,
/// pieces of `crate::heaps`' heaps (not `crate::texheap`'s, read at
/// [`now`]).
static BYTES: [[AtomicU64; 2]; N] = [const { [const { AtomicU64::new(0) }; 2] }; N];
/// `crate::heaps`' heaps by place, and the bytes of their pieces taken.
static HEAPS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static IN_HEAPS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
/// Objects that took no private data, so are not counted (said once).
static UNTAGGED: AtomicU64 = AtomicU64::new(0);

/// Bytes on the card the layer made and released since the start: whole
/// objects and heaps, not the pieces taken of a heap, and not the streamed
/// textures' heaps, which D3D12 Memory Allocator makes. Counted for the
/// processor lines alone (`crate::hitch::frames_line`).
static ON_CARD: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

pub(crate) fn on_card() -> [u64; 2] {
    ON_CARD.each_ref().map(|n| n.load(Ordering::Relaxed))
}

fn moved(place: Place, released: bool, bytes: u64) {
    if place == Place::Card && crate::cpuline::on() {
        ON_CARD[usize::from(released)].fetch_add(bytes, Ordering::Relaxed);
    }
}

fn add(pool: Pool, place: Place, bytes: u64) {
    BYTES[pool as usize][place as usize].fetch_add(bytes, Ordering::Relaxed);
}

fn sub(pool: usize, place: usize, bytes: u64) {
    BYTES[pool][place].fetch_sub(bytes, Ordering::Relaxed);
}

/// `resource`, made committed in a heap of `heap`'s properties, is counted
/// into `pool` until the host destroys it.
pub(crate) fn committed(pool: Pool, heap: &D3D12_HEAP_PROPERTIES, resource: &ID3D12Resource) {
    // SAFETY: a plain query of a live resource.
    let desc = unsafe { resource.GetDesc() };
    let bytes = if desc.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
        desc.Width.next_multiple_of(64 << 10)
    } else {
        let Some(host) = crate::host::host() else { return };
        // SAFETY: a plain query on a live device.
        unsafe { host.device.GetResourceAllocationInfo(0, &[desc]).SizeInBytes }
    };
    // 1.3.29: committed render and depth targets are counted apart too: the
    // allocation LarpCity #3285/#4573 measured NVIDIA 621.40 taking 3x of
    // on an RTX 5080 (1.000x on an RTX 5070 with 621.47, our probe). The
    // census line says how many there are and what they take, so a run
    // shows how much such a driver could add outside the layer's count.
    let target = desc.Dimension != D3D12_RESOURCE_DIMENSION_BUFFER
        && desc.Flags.0 & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET.0 | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL.0) != 0;
    tag_as(resource, pool, place_of(heap), bytes, target);
}

/// Committed render and depth targets alive ([`committed`]): count, bytes.
static TARGETS: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

/// The committed render and depth targets alive: count and bytes.
pub(crate) fn committed_targets() -> [u64; 2] {
    TARGETS.each_ref().map(|t| t.load(Ordering::Relaxed))
}

/// `heap`, made for `pool` and used whole by it, is counted into it until
/// the host destroys it.
pub(crate) fn heap(pool: Pool, heap: &ID3D12Heap) {
    // SAFETY: a plain query of a live heap.
    let desc = unsafe { heap.GetDesc() };
    tag(heap, pool, place_of(&desc.Properties), desc.SizeInBytes);
}

/// Shared alias heap bytes tracked until the host destroys each heap.
pub(crate) fn alias_heap_bytes() -> u64 {
    BYTES[Pool::AliasPool as usize][Place::Card as usize].load(Ordering::Relaxed)
}

/// A heap of `crate::heaps`' of `bytes` was made at `place`;
/// [`heap_of_pieces_gone`] when it is released.
pub(crate) fn heap_of_pieces(place: Place, bytes: u64) {
    HEAPS[place as usize].fetch_add(bytes, Ordering::Relaxed);
    moved(place, false, bytes);
}

/// A heap [`heap_of_pieces`] counted was released.
pub(crate) fn heap_of_pieces_gone(place: Place, bytes: u64) {
    HEAPS[place as usize].fetch_sub(bytes, Ordering::Relaxed);
    moved(place, true, bytes);
}

/// A piece of `bytes` of a heap of `crate::heaps`' at `place` was taken for
/// `pool`; [`piece_back`] when it is given back.
pub(crate) fn piece(pool: Pool, place: Place, bytes: u64) {
    add(pool, place, bytes);
    IN_HEAPS[place as usize].fetch_add(bytes, Ordering::Relaxed);
}

/// A piece [`piece`] counted was given back.
pub(crate) fn piece_back(pool: Pool, place: Place, bytes: u64) {
    sub(pool as usize, place as usize, bytes);
    IN_HEAPS[place as usize].fetch_sub(bytes, Ordering::Relaxed);
}

/// Counts `bytes` at `place` into `pool` until the host destroys `object`.
fn tag(object: &ID3D12Object, pool: Pool, place: Place, bytes: u64) {
    tag_as(object, pool, place, bytes, false);
}

/// [`tag`], `target` counting the object into [`TARGETS`] too.
fn tag_as(object: &ID3D12Object, pool: Pool, place: Place, bytes: u64, target: bool) {
    if target {
        TARGETS[0].fetch_add(1, Ordering::Relaxed);
        TARGETS[1].fetch_add(bytes, Ordering::Relaxed);
    }
    let tag = Box::into_raw(Box::new(Tag { methods: &METHODS, refs: AtomicU32::new(1), pool, place, bytes, target }));
    // SAFETY: a COM object of ours, its first field its method table; the
    // `IUnknown` made here owns the reference it was made with.
    let unknown = unsafe { IUnknown::from_raw(tag.cast()) };
    // Counted first: the host may release the tag at once on a refusal.
    add(pool, place, bytes);
    moved(place, false, bytes);
    // SAFETY: a plain call on a live object; the host takes a reference of
    // its own and releases it when it destroys the object.
    if let Err(e) = unsafe { object.SetPrivateDataInterface(&KEY, &unknown) } {
        // `unknown` goes here and takes the bytes out again.
        if UNTAGGED.fetch_add(1, Ordering::Relaxed) == 0 {
            tracing::warn!(error = %e, pool = pool.name(), bytes, "memory account: a host object takes no private data and is not counted (said once; counted)");
        }
    }
}

/// A counted object's pool, place and bytes: private data of the object, a
/// minimal COM object (its first field the table of `IUnknown`'s three
/// methods) whose last release takes the bytes out.
#[repr(C)]
struct Tag {
    methods: &'static Methods,
    refs: AtomicU32,
    pool: Pool,
    place: Place,
    bytes: u64,
    /// Counted in [`TARGETS`] too.
    target: bool,
}

#[repr(C)]
struct Methods {
    query: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
}

static METHODS: Methods = Methods { query: Tag::query, add_ref: Tag::add_ref, release: Tag::release };

/// The key of a [`Tag`] in an object's private data.
const KEY: GUID = GUID::from_u128(0x2b7e_41c9_d305_4a86_b1f2_6c0e_93a5_d71b);

impl Tag {
    unsafe extern "system" fn query(this: *mut c_void, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
        if out.is_null() {
            return windows::Win32::Foundation::E_POINTER;
        }
        // SAFETY: the caller's pointers; `this` is a live `Tag`.
        unsafe {
            if !iid.is_null() && *iid == IUnknown::IID {
                Tag::add_ref(this);
                *out = this;
                return windows::Win32::Foundation::S_OK;
            }
            *out = std::ptr::null_mut();
        }
        windows::Win32::Foundation::E_NOINTERFACE
    }

    unsafe extern "system" fn add_ref(this: *mut c_void) -> u32 {
        // SAFETY: a live `Tag`.
        unsafe { &*this.cast::<Tag>() }.refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "system" fn release(this: *mut c_void) -> u32 {
        // SAFETY: a live `Tag`.
        let left = unsafe { &*this.cast::<Tag>() }.refs.fetch_sub(1, Ordering::AcqRel) - 1;
        if left == 0 {
            // SAFETY: the last reference: made by `Box::into_raw` in `tag`.
            let tag = unsafe { Box::from_raw(this.cast::<Tag>()) };
            sub(tag.pool as usize, tag.place as usize, tag.bytes);
            moved(tag.place, true, tag.bytes);
            if tag.target {
                TARGETS[0].fetch_sub(1, Ordering::Relaxed);
                TARGETS[1].fetch_sub(tag.bytes, Ordering::Relaxed);
            }
        }
        left
    }
}

/// The account as it stands.
pub(crate) struct Account {
    /// Bytes by pool and place.
    pub(crate) pools: [[u64; 2]; N],
    /// The free space of the layer's heaps by place, and of it what is in
    /// the streamed textures' heaps (on the card).
    pub(crate) free: [u64; 2],
    pub(crate) streamed_free: u64,
}

impl Account {
    /// What the layer took at `place`: its pools and its heaps' free space.
    pub(crate) fn total(&self, place: Place) -> u64 {
        self.pools.iter().map(|p| p[place as usize]).sum::<u64>() + self.free[place as usize]
    }

    /// The pools at `place` with bytes, largest first.
    pub(crate) fn largest(&self, place: Place) -> Vec<(Pool, u64)> {
        let mut pools: Vec<(Pool, u64)> =
            POOLS.iter().map(|&p| (p, self.pools[p as usize][place as usize])).filter(|&(_, b)| b > 0).collect();
        pools.sort_by_key(|&(_, b)| std::cmp::Reverse(b));
        pools
    }
}

/// Reads the account: atomics, and D3D12 Memory Allocator's own counts
/// (`crate::texheap::bytes`, under the allocator's budget lock, which it
/// writes only when it asks the system for the budget; no lock of the
/// layer's).
pub(crate) fn now() -> Account {
    let mut pools = [[0u64; 2]; N];
    for (p, bytes) in pools.iter_mut().zip(&BYTES) {
        *p = [0, 1].map(|i| bytes[i].load(Ordering::Relaxed));
    }
    let free_of = |i: usize| HEAPS[i].load(Ordering::Relaxed).saturating_sub(IN_HEAPS[i].load(Ordering::Relaxed));
    let mut free = [free_of(0), free_of(1)];
    let [heaps, taken] = crate::texheap::bytes().unwrap_or_default();
    let streamed_free = heaps.saturating_sub(taken);
    pools[Pool::Streamed as usize][Place::Card as usize] += taken;
    free[Place::Card as usize] += streamed_free;
    Account { pools, free, streamed_free }
}

/// The title's write-combined heap's allocator object, 0 until named
/// ([`title_wc_heap`]).
static TITLE_WC_HEAP: AtomicU64 = AtomicU64::new(0);

/// Names the title's write-combined heap's allocator (the object's address;
/// `larp_game::hooks::Capacities::wc_heap_allocator`), for the line's
/// reading of how full that heap is: the title stops at a break when an
/// allocation finds no room in it.
pub fn title_wc_heap(allocator: usize) {
    TITLE_WC_HEAP.store(allocator as u64, Ordering::Relaxed);
}

/// The title's write-combined heap as its allocator counts it: bytes
/// handed out, the heap's size, and the largest allocation made so far.
/// Zeros before the title made the heap.
fn title_wc_heap_use() -> Option<[u64; 3]> {
    let allocator = TITLE_WC_HEAP.load(Ordering::Relaxed) as usize;
    if allocator == 0 {
        return None;
    }
    // SAFETY: a static object of the title's image, named by the build's
    // table; three aligned u64 fields the title writes under its own lock,
    // read here as figures for a log line.
    Some([88, 48, 128].map(|at| unsafe { ((allocator + at) as *const u64).read_volatile() }))
}

/// How often the line is written.
const EVERY: Duration = Duration::from_secs(30);
/// How often the line is written when `LARP_MEM_LOG=1` is set in release builds.
const EVERY_MEM_LOG: Duration = Duration::from_secs(10);
/// How often the line is written at info in every build while the card's
/// use is under its budget: the growth before a pass shows in a plain log.
const EVERY_UNDER: Duration = Duration::from_secs(60);

fn mem_log_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_MEM_LOG").as_deref() == Ok("1"))
}

/// `LARP_MEM_OVER_LOG` (on unless `0`): the account's line at info, in
/// every build, while the card's use is over its budget (from larpcity/larp
/// #2676). Release builds log at info at most, so without it a report from
/// a card that ran out of memory never said which pool held it.
fn over_log_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_MEM_OVER_LOG").map_or(true, |v| v.trim() != "0"))
}

/// When the line was last written, in milliseconds from [`START`] (0:
/// never; a line is stored as 1 ms at the least); whether the card's use
/// was above its budget at the last look; whether it passed the budget
/// since the last line.
static START: OnceLock<Instant> = OnceLock::new();
static WRITTEN: AtomicU64 = AtomicU64::new(0);
static OVER: AtomicBool = AtomicBool::new(false);
static PASS_UNSAID: AtomicBool = AtomicBool::new(false);

/// The least time between two lines when a pass of the budget is said at
/// once ([`wanted`]): a use going back and forth over it writes no more.
const PASS_SPACING: Duration = Duration::from_secs(5);

/// Once a second (the frame line's): writes the account's line every
/// [`EVERY`] at debug (every [`EVERY_MEM_LOG`] at info with
/// `LARP_MEM_LOG=1`), and at info, in every build, while the card's use is
/// over its budget ([`over_log_on`]): at once when it passes it, then every
/// [`EVERY`] while it stays over. The first line after a pass says so.
///
/// The budget is `crate::cardmem`'s: the system's, or `--card-budget`'s
/// where that is lower. Whether the use is over it is read from the figures
/// `cardmem` asks the system for at most once a frame; the system's two
/// counts the line shows are asked only when it is written.
pub(crate) fn second() {
    // The streamed textures' heaps are packed on a thread of their own,
    // whatever the log level (it starts on the first call; `LARP_TEX_COMPACT=1`).
    crate::mips::packer();
    let force_info = mem_log_enabled();
    let debug = tracing::enabled!(tracing::Level::DEBUG);
    let watch = over_log_on();
    let start = *START.get_or_init(Instant::now);
    let now = (start.elapsed().as_millis() as u64).max(1);
    let over = watch && crate::cardmem::figures().is_some_and(|f| f.used > f.budget);
    if over && !OVER.swap(true, Ordering::Relaxed) {
        PASS_UNSAID.store(true, Ordering::Relaxed);
    } else {
        OVER.store(over, Ordering::Relaxed);
    }
    let every = if force_info {
        EVERY_MEM_LOG
    } else if over || debug {
        EVERY
    } else {
        EVERY_UNDER
    };
    let pass = over && PASS_UNSAID.load(Ordering::Relaxed);
    // (Asked in every build now, at `EVERY_UNDER` under the budget.)
    if !wanted(over, pass, true, now, WRITTEN.load(Ordering::Relaxed), every) {
        return;
    }
    WRITTEN.store(now, Ordering::Relaxed);
    let passed = take_pass(over, &PASS_UNSAID);
    let groups = crate::host::host_if_initialized().and_then(|h| h.video_memory_groups());
    line(groups, over, passed, true);
    attribution();
}

/// What the account's pools hold that only grows or is held past its use,
/// with each account line: the copies' heaps against the copies alive in
/// them, the pipelines kept (each keeps the driver's code on the card, in
/// no pool), the layer's own heaps' free space.
fn attribution() {
    let mb = |b: u64| b >> 20;
    let [[owned_live, owned_kept], [shared_live, shared_kept]] = crate::ownedslab::figures();
    let [draws, compute, released, made_graphics, made_compute] = crate::pipeline::kept_counts();
    let a = now();
    tracing::info!(
        "card memory attribution, MB: copies of title memory placed in shared heaps {} alive in heaps kept {} (on the \
         card); mirrored buffers {} in {} (the PC's memory); free in the layer's buffer heaps {}, in the streamed \
         textures' heaps {}; pipelines kept {} for draws and {} compute ({} graphics and {} compute made, {} let go \
         unasked)",
        mb(owned_live),
        mb(owned_kept),
        mb(shared_live),
        mb(shared_kept),
        mb(a.free[Place::Card as usize].saturating_sub(a.streamed_free)),
        mb(a.streamed_free),
        draws,
        compute,
        made_graphics,
        made_compute,
        released,
    );
    // 1.3.29: what Windows counts for the process on the card past
    // everything the layer's account holds (its pools and its heaps' free
    // space): the driver's and the runtime's own memory, and anything made
    // and not counted. 1.3.28 runs: 1.2 GB at boot, 2.0 to 2.2 GB in play.
    // Beside it the committed targets (what a driver that adds to them, as
    // LarpCity #3285 measured, would add to) and the alias pool's fill.
    if let Some(f) = crate::cardmem::figures() {
        let layer = a.total(Place::Card);
        let [targets, target_bytes] = committed_targets();
        tracing::info!(
            "card memory outside the layer's account, MB: {} (Windows counts {} for the process, the layer's pools and \
             heaps {}); committed render and depth targets {} ({} MB)",
            mb(f.used.saturating_sub(layer)),
            mb(f.used),
            mb(layer),
            targets,
            mb(target_bytes),
        );
        if let Some(([members, own, planned, allocated], active, unlinked)) = crate::poolheap::census() {
            tracing::info!(
                members,
                independent_mib = mb(own),
                planned_shared_mib = mb(planned),
                allocated_shared_mib = mb(allocated),
                active_shared_mib = mb(active),
                shared_mib_outside_live_layouts = mb(unlinked),
                "alias pool census: last placement and live shared heaps"
            );
        }
    }
    // 1.3.14.kangaroo: where the buffer heaps' free space lies, so a run
    // shows whether it is held by copies of title memory or by the
    // short-lived (`crate::heaps::Kind::CardCopies`).
    let [general, copies, tiles, fixed, lasting] = crate::heaps::card_occupancy();
    let [pieces, own_pieces, resting] = crate::pieces::held();
    let [moved, moved_bytes] = crate::sparse::moved();
    tracing::info!(
        "card buffer heaps, MB: for what comes and goes (ray tracing's scratch and inputs, copy buffers) \
         {} heaps, {} held, {} free ({} heaps under a quarter held, {} free in them); for copies of title memory {} \
         heaps, {} held, {} free ({} under a quarter held, {} free in them); for streamed geometry's chunks {} heaps, \
         {} held, {} free ({} under a quarter held, {} free in them; chunks with memory {} for pieces {} live, {} \
         resting and {} in buffers of their own; {} chunks moved into fuller heaps since the start, {} MB); for ray \
         tracing's chunks (positions, structures) {} heaps, {} held, {} free ({} under a quarter held, {} free in \
         them); for what lasts (prebuilt ray tracing structures, indirect arguments) {} heaps, {} held, {} free ({} \
         under a quarter held, {} free in them)",
        general[0],
        mb(general[1]),
        mb(general[2]),
        general[3],
        mb(general[4]),
        copies[0],
        mb(copies[1]),
        mb(copies[2]),
        copies[3],
        mb(copies[4]),
        tiles[0],
        mb(tiles[1]),
        mb(tiles[2]),
        tiles[3],
        mb(tiles[4]),
        mb(crate::sparse::geometry_held()),
        mb(pieces),
        mb(resting),
        mb(own_pieces),
        moved,
        mb(moved_bytes),
        fixed[0],
        mb(fixed[1]),
        mb(fixed[2]),
        fixed[3],
        mb(fixed[4]),
        lasting[0],
        mb(lasting[1]),
        mb(lasting[2]),
        lasting[3],
        mb(lasting[4]),
    );
}

/// Whether [`second`] writes the line (`now` and `written`, the last
/// line's time, in milliseconds; `written` 0 for none yet): every `every`
/// while the card's use is over its budget or the line is asked for
/// (`asked`: debug or `LARP_MEM_LOG`), the first at once; and a pass of the
/// budget not said yet (`pass`) at once, [`PASS_SPACING`] after the last
/// line at the least.
fn wanted(over: bool, pass: bool, asked: bool, now: u64, written: u64, every: Duration) -> bool {
    let since = now.saturating_sub(written);
    let due = written == 0 || since >= every.as_millis() as u64;
    ((over || asked) && due) || (pass && since >= PASS_SPACING.as_millis() as u64)
}

/// Whether the line written now says the use passed the budget: a pass
/// not said yet (`unsaid`), while the use is still over it. Any line
/// clears the pass: one that use went back under before a line was due
/// is not said on a line under the budget, and a new pass sets it again.
fn take_pass(over: bool, unsaid: &AtomicBool) -> bool {
    let pending = unsaid.swap(false, Ordering::Relaxed);
    over && pending
}

/// The account's line. The kept mip textures' bytes in it are read under
/// the mip handles' lock (`crate::mips::kept_bytes`): once a line, not by
/// the panel.
fn line(groups: Option<[[u64; 4]; 2]>, over: bool, passed: bool, as_info: bool) {
    let mb = |b: u64| b >> 20;
    let a = now();
    let kept = crate::mips::kept_bytes();
    let list = |place: Place| {
        a.largest(place)
            .iter()
            .map(|&(p, b)| {
                if p == Pool::Streamed {
                    format!("{} {} (kept mip textures {})", p.name(), mb(b), mb(kept))
                } else {
                    format!("{} {}", p.name(), mb(b))
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let card = a.total(Place::Card);
    let system = groups.map_or_else(
        || "the system reports no figures".to_owned(),
        |[own, shared]| {
            format!(
                "the system's count: the card's own memory in use {} of a budget of {}, the PC's shared with the card in \
                 use {} of {}; on the card and in no pool (the runtime's and the driver's, DLSS's, the swap chain, \
                 pipelines, descriptor heaps): {}",
                mb(own[1]),
                mb(own[0]),
                mb(shared[1]),
                mb(shared[0]),
                (own[1] as i64 - card as i64) / (1 << 20)
            )
        },
    );
    let msg = format!(
        "the layer's memory on the host device, MB{}: on the card {}: {}; free in the layer's heaps there {} (of it in the \
         streamed textures' heaps {}); in the PC's memory {}: {}; free in the layer's heaps there {}; {}{}{}{}",
        if passed {
            ", as the card's use passes its budget"
        } else if over {
            ", the card's use over its budget"
        } else {
            ""
        },
        mb(card),
        list(Place::Card),
        mb(a.free[0]),
        mb(a.streamed_free),
        mb(a.total(Place::Pc)),
        list(Place::Pc),
        mb(a.free[1]),
        system,
        match title_wc_heap_use() {
            Some([used, size, largest]) if size > 0 => format!(
                "; the title's write-combined heap: {} of {} handed out, its largest allocation {}{}",
                mb(used),
                mb(size),
                mb(largest),
                match crate::wcdemand::figures() {
                    Some((
                        [now, most, outside, refused],
                        [commits, commit_ms, decommits, decommit_ms],
                    )) => format!(
                        ", live-range eager-commit credit {} (peak {}); shared pages can be credited once per overlapping \
                         allocation, {outside} pages committed for an access outside an allocation, {refused} \
                         commits refused, {commits:.1} commits ({commit_ms:.3} ms) and \
                         {decommits:.1} decommits ({decommit_ms:.3} ms) a frame",
                        mb(now),
                        mb(most)
                    ),
                    None => ", committed whole".to_owned(),
                }
            ),
            _ => String::new(),
        },
        match UNTAGGED.load(Ordering::Relaxed) {
            0 => String::new(),
            n => format!("; {n} objects not counted (they took no private data)"),
        },
        crate::cardmem::line(&a, kept)
    );
    let msg = continued(&msg);
    if as_info {
        tracing::info!("{msg}");
    } else {
        tracing::debug!("{msg}");
    }
}

/// The longest line of a report ([`continued`]).
const MOST: usize = 200;

/// `text` laid out as a long report: its first `; `-separated part on the
/// first line, every further part on a line of its own indented two
/// spaces, and a part that would pass [`MOST`] continued, after the `, `
/// where it would, on a further indented line (from larpcity/larp #2676).
fn continued(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 32);
    for (i, part) in text.split("; ").enumerate() {
        let mut width = 0;
        if i > 0 {
            out.push_str(";\n  ");
            width = 2;
        }
        for (j, piece) in part.split(", ").enumerate() {
            // The `, ` before the piece and the `,` a later break leaves.
            if j > 0 && width + 3 + piece.len() > MOST {
                out.push_str(",\n  ");
                width = 2;
            } else if j > 0 {
                out.push_str(", ");
                width += 2;
            }
            out.push_str(piece);
            width += piece.len();
        }
    }
    out
}

/// The pool and the bytes a live object is counted with, if it is.
#[cfg(test)]
pub(crate) fn counted(object: &ID3D12Object) -> Option<(Pool, u64)> {
    let mut found: *mut c_void = std::ptr::null_mut();
    let mut size = size_of::<*mut c_void>() as u32;
    // SAFETY: room for the one pointer an interface is kept as; the
    // reference it comes with goes with `unknown`, and only `tag_as` puts
    // anything, a `Tag`, under this key.
    unsafe {
        object.GetPrivateData(&KEY, &mut size, Some((&raw mut found).cast())).ok()?;
        if found.is_null() {
            return None;
        }
        let _unknown = IUnknown::from_raw(found);
        let tag = &*found.cast::<Tag>();
        Some((tag.pool, tag.bytes))
    }
}

#[cfg(test)]
mod over_budget_tests {
    use super::{EVERY, MOST, PASS_SPACING, continued, take_pass, wanted};
    use std::sync::atomic::AtomicBool;

    const E: u64 = EVERY.as_millis() as u64;
    const P: u64 = PASS_SPACING.as_millis() as u64;

    #[test]
    fn a_use_over_the_budget_is_written_without_debug() {
        assert!(wanted(true, false, false, 5_000, 0, EVERY));
        assert!(wanted(true, false, false, 100_000, 100_000 - E, EVERY));
    }

    #[test]
    fn without_asking_or_a_use_over_the_budget_nothing_is_written() {
        assert!(!wanted(false, false, false, 100_000, 0, EVERY));
        assert!(!wanted(false, false, false, 100_000, 1, EVERY));
    }

    #[test]
    fn asked_writes_every_interval() {
        assert!(wanted(false, false, true, 1_000, 0, EVERY));
        assert!(!wanted(false, false, true, 1_000 + E - 1, 1_000, EVERY));
        assert!(wanted(false, false, true, 1_000 + E, 1_000, EVERY));
    }

    #[test]
    fn a_pass_is_written_at_once_but_not_closer_than_the_spacing() {
        // A debug line 2 s ago: a pass now waits until the spacing, not the interval.
        assert!(!wanted(true, true, true, 12_000, 10_000, EVERY));
        assert!(wanted(true, true, true, 10_000 + P, 10_000, EVERY));
    }

    #[test]
    fn a_use_that_stays_over_the_budget_is_written_every_interval() {
        let mut written = 0;
        let mut lines = Vec::new();
        for (now, over) in [(10_000, true), (11_000, false)].into_iter().chain((12..=100).map(|s| (s * 1_000, true))) {
            if wanted(over, false, false, now, written, EVERY) {
                written = now;
                lines.push(now);
            }
        }
        assert_eq!(lines, [10_000, 10_000 + E, 10_000 + 2 * E, 10_000 + 3 * E]);
    }

    #[test]
    fn the_first_line_over_the_budget_after_a_pass_says_it_once() {
        let unsaid = AtomicBool::new(true);
        assert!(take_pass(true, &unsaid));
        assert!(!take_pass(true, &unsaid));
        let unsaid = AtomicBool::new(true);
        assert!(!take_pass(false, &unsaid));
        assert!(!take_pass(true, &unsaid));
    }

    #[test]
    fn a_long_report_continues_on_indented_lines_none_past_the_most() {
        let pools = (0..40).map(|i| format!("pool number {i} {}", i * 37)).collect::<Vec<_>>().join(", ");
        let text = format!("the layer's memory, MB: on the card 9000: {pools}; free there 12; the system's count: 3 of 4");
        let laid = continued(&text);
        let lines = laid.lines().collect::<Vec<_>>();
        assert!(lines.len() > 3);
        assert!(lines.iter().all(|l| l.len() <= MOST), "{laid}");
        assert!(lines[1..].iter().all(|l| l.starts_with("  ") && !l.starts_with("   ")));
        let back = laid.replace(";\n  ", "; ").replace(",\n  ", ", ");
        assert_eq!(back, text);
    }
}
