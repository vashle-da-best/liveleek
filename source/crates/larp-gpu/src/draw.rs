//! Draws on the host GPU (decision 0007, step 3). A list keeps the state
//! the title sets for its draws (pipeline, descriptor heaps, root
//! arguments, vertex and index buffers, targets); each draw then brings the
//! host list up to date: the host pipeline and our root signature, the
//! user data the translated shaders read, the host copies of the buffers
//! and descriptors they read, and the states of the textures involved.
//! State the host keeps across draws (viewports, scissors, blend factor,
//! stencil reference, topology, targets) is set on the host list as the
//! title sets it.

use std::sync::atomic::{AtomicU64, Ordering};

use larp_shader::{ResourceType, RootType, UsedResource};

use crate::askwhy::{Ask, Who};
use crate::cpuline::parts::{Lap, Part, TIMED_EACH, scaled};
use crate::descriptor::View;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;
use windows::core::Interface;

use crate::host::HostList;
use crate::object::This;
use crate::pipeline::host::HostPipeline;
use crate::tablefill::Described;

/// Neighbouring calls compared, and calls that do nothing (`LARP_DRAW_COUNT`).
pub(crate) mod count;
pub(crate) mod sources;

/// A root argument as the title set it.
#[derive(Debug, Clone, Default)]
enum Root {
    #[default]
    None,
    /// A descriptor table's first descriptor (an address in a heap).
    Table(u64),
    Constants(Vec<u32>),
    /// A root view's GPU address, and the size the engine's setter stored
    /// for it right before the bind (`crate::rootsize`; 0: none).
    View(u64, u64),
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct VertexView {
    address: u64,
    size: u32,
    stride: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct IndexView {
    address: u64,
    size: u32,
    format: u32,
}

/// What a depth view does with its texture ([`depth_state`]): writes it
/// or only tests it, as the legacy state of each
/// (`crate::host::HostList::uses`).
const DEPTH_WRITE: u32 = 0x10;
const DEPTH_READ: u32 = 0x20;

thread_local! {
    /// While a stage's tables are walked (`State::bind`): whether that
    /// stage's shader can store to buffers (`Translated::stores`).
    static STORES: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
    /// The grid of pixels last read after a draw on this thread
    /// (`State::cells_after`): the host list, the target and the grid's
    /// first slot. The next draw there takes it as its "before".
    #[cfg(feature = "diagnostics")]
    static CELLS_READ: std::cell::Cell<(usize, usize, u64)> = const { std::cell::Cell::new((0, 0, 0)) };
    /// While a draw or dispatch is prepared (`State::bind`): the title
    /// textures its views move to unordered access, and those it reads
    /// through a view in another format that is a view of the texture
    /// itself (`crate::formatviews`).
    static CAST_USE_DIRTY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static CAST_USE: std::cell::RefCell<CastUse> = const {
        std::cell::RefCell::new(CastUse {
            written: Vec::new(),
            #[cfg(feature = "diagnostics")]
            read: Vec::new(),
            #[cfg(feature = "diagnostics")]
            both: false,
        })
    };
}

/// The pixel shaders of the title's decoration bake (the title:
/// `PS_BakeDecorations_*`), by the first 16 hex digits of their hash as the
/// frame listings print it. They draw into a 256x256 corner of 2048x2048
/// targets and name no texture in a table.
pub(crate) const BAKE_PIXEL_SHADERS: [&str; 12] = [
    // PS_BakeDecorations_*
    "c0a7fe77b1862e10",
    "0d1575a396dfe513",
    "b7cfd8dda91ebb6b",
    "280967ad158cee0b",
    // PS_DecorationBlend_* (one-time character decoration passes, #335)
    "fcee612943c008e0",
    "d126bcae5d5d8d26",
    // One-time env BRDF / area light / hair phase LUT integration (e4d137db, #335):
    // dropped once, these targets stay zeroed (black skin, crushed interiors).
    "a467d848ace5810d",
    "8992ac65c3b6b5eb",
    "f9b6e2728e0628b0",
    "1b86ffadd1d70850",
    "8919e24c5ce2816a",
    "2a0d503ba0532798",
];

// A buffer range a shader names through an unordered access view is given
// to shaders as written (snapshot before the submission, compare and write
// back after) only if that shader's code can store to buffers. The title
// binds buffers its shaders only read through such views, and every range
// declared costs a snapshot and a compare of its bytes: 3.97 GB a frame in
// 31 submissions, 0.49 s of snapshots and 0.28 s of comparing.

/// What the quad sample mask does to a draw ([`State::quad_class`]).
#[derive(Clone, Copy)]
enum Quad {
    /// Every pixel of the quad as the pipeline's own sample mask has it: drawn
    /// with the pipeline.
    Whole,
    /// Bit `(x & 1) | (y & 1) << 1` set: the pixel at window position (x, y)
    /// has a sample enabled; and whether a pixel has some of its samples but
    /// not all (drawn as if all were: the variant kills whole pixels).
    Pixels(u32, bool),
}

/// Diagnostics: the quad sample mask's counts ([`quad_report`]).
#[cfg(feature = "diagnostics")]
#[derive(Clone, Copy)]
enum QuadN {
    /// Per frame: masks set, of them not all enabled, of those put back by a
    /// pipeline set before a draw used them, and of those a draw used (of
    /// several set before one draw, the last).
    Set,
    SetOther,
    ResetUnused,
    UsedSets,
    /// Per frame: draws with a mask other than their pipeline's, by the
    /// pixels of the quad it enables (none: drawn for what their first stage
    /// stores), then 1 to 4.
    Pixels0,
    Pixels1,
    Pixels2,
    Pixels3,
    Pixels4,
    /// Per frame: of those, drawn with the variant, drawn whole, and with a
    /// pixel of only some of its samples; draws not recorded (no pixel).
    Variant,
    Whole,
    Partial,
    Skipped,
    /// Since the start: pixel programs' variants translated, of programs the
    /// console depth-tests before they run, of those storing through views;
    /// variant pipelines made, of them given a pixel stage.
    Translated,
    TranslatedFirst,
    TranslatedFirstStores,
    Made,
    MadeStage,
}

#[cfg(feature = "diagnostics")]
static QUAD: [AtomicU64; 18] = [const { AtomicU64::new(0) }; 18];

#[cfg(feature = "diagnostics")]
fn quad_count(n: impl Into<usize>, by: u64) {
    QUAD[n.into()].fetch_add(by, Ordering::Relaxed);
}

#[cfg(feature = "diagnostics")]
impl From<QuadN> for usize {
    fn from(n: QuadN) -> usize {
        n as usize
    }
}

/// Diagnostics: a pixel program's quad mask variant was translated; whether the
/// console depth-tests the program before it runs, and whether it stores.
#[cfg(feature = "diagnostics")]
pub(crate) fn quad_variant_translated(first: bool, stores: bool) {
    quad_count(QuadN::Translated, 1);
    if first {
        quad_count(QuadN::TranslatedFirst, 1);
        if stores {
            quad_count(QuadN::TranslatedFirstStores, 1);
        }
    }
}

/// Diagnostics: a quad mask variant pipeline was made; whether it was given a
/// pixel stage.
#[cfg(feature = "diagnostics")]
pub(crate) fn quad_variant_made(stage: bool) {
    quad_count(QuadN::Made, 1);
    if stage {
        quad_count(QuadN::MadeStage, 1);
    }
}

/// Diagnostics: each distinct quad sample mask value, the first time it is set
/// (at most 1,024 of them).
#[cfg(feature = "diagnostics")]
fn quad_value_seen(mask: u64) {
    static SEEN: std::sync::Mutex<Option<crate::host::FastSet<u64>>> = std::sync::Mutex::new(None);
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let seen = seen.get_or_insert_with(Default::default);
    if seen.len() < 1024 && seen.insert(mask) {
        let fields = [0, 1, 2, 3].map(|i| format!("{:#06x}", (mask >> (16 * i)) & 0xffff));
        tracing::debug!(
            frame = crate::frame::current(),
            "quad sample mask: first set: {mask:#018x} (by pixel of the quad, x even y even, x odd y even, x even y \
             odd, x odd y odd: {})",
            fields.join(" ")
        );
    }
}

/// The quad sample mask lines (diagnostics), per frame and since the start.
#[cfg(feature = "diagnostics")]
fn quad_report(frames: f64) {
    use QuadN::*;
    let take = |n: QuadN| QUAD[n as usize].swap(0, Ordering::Relaxed) as f64 / frames;
    let [set, other, reset, used] = [Set, SetOther, ResetUnused, UsedSets].map(take);
    let [p0, p1, p2, p3, p4] = [Pixels0, Pixels1, Pixels2, Pixels3, Pixels4].map(take);
    let [variant, whole, partial, skipped] = [Variant, Whole, Partial, Skipped].map(take);
    let total = |n: QuadN| QUAD[n as usize].load(Ordering::Relaxed);
    tracing::debug!(
        "  quad sample mask, per frame: {set:.1} set ({other:.1} not all enabled, {used:.1} of those used by a draw, \
         {reset:.1} put back by a pipeline set before any draw used them); draws with a mask other than their \
         pipeline's: {:.1} by the pixels of the quad enabled: 1 {p1:.1}, 2 {p2:.1}, 3 {p3:.1}, 4 (fewer samples) \
         {p4:.1}, none {p0:.1} (drawn for their stores); {variant:.1} drawn with the variant, {whole:.1} drawn whole \
         (its variant not made yet, or none), {partial:.1} with a pixel of only some of its samples enabled (drawn as \
         all of them); {skipped:.1} draws not recorded (no pixel enabled); since the start: {} pixel programs' \
         variants translated ({} of programs the console depth-tests before they run, {} of those storing through \
         views, which the variant runs for pixels the depth test rejects), {} variant pipelines made ({} given a pixel \
         stage)",
        p0 + p1 + p2 + p3 + p4,
        total(Translated),
        total(TranslatedFirst),
        total(TranslatedFirstStores),
        total(Made),
        total(MadeStage),
    );
}

/// The indirect lines (diagnostics): root views inside list blocks, per
/// frame.
#[cfg(feature = "diagnostics")]
pub(crate) fn window_report(frames: f64) {
    split_report(frames);
    quad_report(frames);
    let views = UPLOAD_VIEWS[0].swap(0, Ordering::Relaxed);
    let bytes = UPLOAD_VIEWS[1].swap(0, Ordering::Relaxed);
    if views > 0 {
        tracing::debug!(
            "  root views inside a block their list handed out (the list's allocation method): {:.1} a frame, {:.3} MB \
             a frame of blocks shown from the list's upload memory, no copy of title memory",
            views as f64 / frames,
            bytes as f64 / 1e6 / frames,
        );
    }
}

/// Diagnostics: an unordered access view a command binds, as
/// [`State::note_views`] tells them apart: title memory `[start, end)`, or a
/// texture by the title's resource (a placed one by its memory's address).
#[cfg(feature = "diagnostics")]
#[derive(Clone, Copy, PartialEq, Eq)]
enum ViewKey {
    Range(u64, u64),
    Texture(usize),
}

#[cfg(feature = "diagnostics")]
impl ViewKey {
    /// Whether the two name memory in common.
    fn meets(&self, other: &ViewKey) -> bool {
        match (self, other) {
            (ViewKey::Range(a, b), ViewKey::Range(c, d)) => a < d && c < b,
            (ViewKey::Texture(a), ViewKey::Texture(b)) => a == b,
            _ => false,
        }
    }
}

/// Diagnostics: a view bound in a host list: the title's barrier calls
/// ordering execute-indirect recorded into the list before its last bind,
/// and the barrier calls of any kind before its last bind by a command
/// that may store, if one did (`crate::barriers::epochs`).
#[cfg(feature = "diagnostics")]
struct Bound {
    key: ViewKey,
    ordering: u64,
    stored: Option<u64>,
}

/// Diagnostics: the unordered access views bound in one host list (its
/// number, [`HostList::id`]), whether an indirect execution of the title's
/// record was recorded into it, and the keys of the command in hand.
#[cfg(feature = "diagnostics")]
#[derive(Default)]
struct Views {
    list: u64,
    bound: Vec<Bound>,
    indirect: bool,
    keys: Vec<ViewKey>,
}

#[cfg(feature = "diagnostics")]
impl crate::host::Reuse for Views {
    fn reuse(&mut self) {
        self.list = 0;
        self.bound.reuse();
        self.indirect = false;
        self.keys.reuse();
    }
}

#[cfg(test)]
#[test]
#[ignore = "requires D3D12; two real shader-visible heaps, no title"]
fn every_rebound_stride_table_lives_until_the_list_is_released() {
    let list = crate::host::host().unwrap().new_list().unwrap();
    let heaps = [crate::descriptor::test_view_heap(), crate::descriptor::test_view_heap()];
    let mut state = Box::<State>::default();
    for heap in &heaps {
        state.set_heaps(&[std::ptr::from_ref(heap.as_ref()).cast()]);
        let host = heap.host().unwrap();
        assert_eq!(state.heap_buffers(&list), host.strides_gpu());
    }
    for heap in &heaps {
        assert!(list.kept_for_test(heap.host().unwrap().strides_buffer().unwrap()));
    }
    list.close();
    list.release();
    for heap in &heaps {
        assert!(!list.kept_for_test(heap.host().unwrap().strides_buffer().unwrap()));
    }
    let host_pointers: Vec<usize> = heaps
        .iter()
        .map(|heap| std::ptr::from_ref(heap.host().unwrap()) as usize)
        .collect();
    {
        let mut guard = HEAP_PICKS.lock().unwrap_or_else(|e| e.into_inner());
        let picks = guard.get_or_insert_with(Default::default);
        for &at in &host_pointers {
            picks.entry(at).or_insert_with(Picks::default);
        }
    }
    drop(heaps);
    let guard = HEAP_PICKS.lock().unwrap_or_else(|e| e.into_inner());
    for &at in &host_pointers {
        assert!(
            !guard.as_ref().is_some_and(|picks| picks.contains_key(&at)),
            "a destroyed heap's picks must go"
        );
    }
}

/// What one title list has set, and what its host list was last given.
#[derive(Default)]
pub(crate) struct State {
    hud_radar_group: u8,
    pipeline: usize,
    cached_pipeline: Option<(usize, std::sync::Arc<crate::pipeline::host::HostPipeline>)>,
    /// View heap, sampler heap.
    heaps: [usize; 2],
    graphics: Vec<Root>,
    compute: Vec<Root>,
    vertex: [VertexView; 32],
    index: IndexView,
    /// Bound render target and depth resources, for their host states.
    targets: Vec<usize>,
    depth: usize,
    /// The bound targets as one number, for the zones of the card's time
    /// (`crate::cardzones::mark`): another set, another zone.
    targets_key: u64,
    /// What the bound depth view needs of its texture ([`depth_state`]):
    /// `DEPTH_WRITE` or `DEPTH_READ`.
    depth_state: u32,
    /// The host list's last uses of its textures (`HostList::uses_key`)
    /// and the depth view's use when the targets were last noted as used:
    /// while both are the same they are not noted again
    /// ([`State::targets_used`]). Dropped whenever the targets are set.
    targets_noted: Option<((u64, u64), u32)>,
    /// The title's primitive topology (the host's may differ).
    topology: u32,
    /// What the title set that goes straight onto the host list, kept for
    /// the host list that continues this one after a cut ([`State::replay`]):
    /// whether a topology was set, the render target and depth handles, the
    /// viewports, the scissors, the blend factor and the stencil reference.
    topology_set: bool,
    target_handles: Vec<u64>,
    depth_handle: u64,
    targets_set: bool,
    /// The views those handles named when the title set the targets: what
    /// the host list is given when the targets are set on it again
    /// ([`State::set_again`]), whatever the title wrote into the
    /// descriptors since.
    target_views: Vec<crate::descriptor::RtvRecord>,
    depth_view: Option<crate::descriptor::RtvRecord>,
    viewports: Vec<D3D12_VIEWPORT>,
    scissors: Vec<RECT>,
    /// Reused output for the HUD's projected scissors; avoids one Vec allocation per draw.
    hud_scissors: Vec<RECT>,
    blend: Option<[f32; 4]>,
    stencil: Option<u32>,
    depth_bounds: Option<[f32; 2]>,
    /// The quad sample mask the title set since it last set a pipeline
    /// ([`State::set_quad_mask`]); none: the pipeline's own sample mask on all
    /// four pixels of the quad. A host list that continues this one after a
    /// cut needs nothing of it: every draw picks its pipeline and sets the
    /// mask's dword ([`State::quad_pipeline`]).
    quad_mask: Option<u64>,
    /// What the mask does to a draw with the host pipeline at this address
    /// ([`State::quad_class`]), until the title sets a mask or a pipeline.
    quad_classed: Option<(usize, Quad)>,
    /// The pixels of the quad the draw being bound enables, for its pixel
    /// stage's dword (`larp_shader::emit::USER_QUAD_MASK`).
    quad_bits: u32,
    /// The host list's scissors are temporarily empty for the current draw: its
    /// quad mask enables at most one pixel and its mask variant is still being
    /// compiled (`State::quad_pipeline_hiding`). Restored on the next draw,
    /// scissor change, or state replay so fading NPCs never flash opaque into DLSS FG.
    quad_hidden: bool,
    /// Diagnostics: a quad sample mask not all enabled was set and no draw has
    /// used it yet.
    #[cfg(feature = "diagnostics")]
    quad_unused: bool,
    /// Diagnostics: the unordered access views bound in the host list
    /// ([`State::note_views`]).
    #[cfg(feature = "diagnostics")]
    views: Views,
    /// What the host list has: pipeline, root signature, heaps.
    host_pipeline: usize,
    /// Graphics, compute.
    host_roots: [usize; 2],
    /// The root arguments the host list has under those root signatures.
    sent: Sent,
    host_heaps: [usize; 2],
    /// The host list ([`HostList::id`]) and the view heap's table (its GPU
    /// address) that [`State::heap_buffers`] and [`State::view_shifts`] last
    /// asked the list about: a bind of the same takes no lock of the list's.
    /// Cached `(list_id, heaps, gpu)` for `heap_buffers` ([0]) and `view_shifts` ([1]).
    heap_tables: [(u64, [usize; 2], u64); 2],
    /// The dynamic slots the list holds: title heap, first, count; given
    /// back when the list has run, is reset or released.
    dynamic: Vec<(usize, u32, u32)>,
    /// The host resources of the views made at single slots of the list's
    /// own that its tables' lists name (views not staged, unsigned twins):
    /// deduplicated by COM pointer and held until the list has run.
    held: HeldResources,
    /// The state's place in the order of lists
    /// (`crate::descriptor::stage::Live`): live from its first bind of
    /// tables through lists until the list has run or is reset, so the
    /// staged slots its lists name stay what they show meanwhile, with
    /// nothing held for them.
    live: crate::descriptor::stage::Live,
    /// The staged slots the host list's tables named and made readable
    /// ([`Seen`]).
    seen: Seen,
    /// Root UAVs bound as one-view tables in this list: (title heap, title
    /// address; 0 for none, 0) → dynamic slot, and the host copy the slot
    /// shows: later draws of the list bring that one up to date, whatever
    /// copy the address would find by then (`shadow.rs` `tails`).
    root_uav_slots: crate::host::FastMap<(usize, u64, u64), RootSlot>,
    /// Graphics, compute: by root parameter, the view table the title bound
    /// there last, what describes it, and the list of a transient one
    /// ([`SlotTable`]).
    table_slots: [Vec<SlotTable>; 2],
    /// The lists of the title's persistent tables, by the table's index in
    /// its array (`crate::tablefill`): a persistent table is bound again
    /// at whatever slot with no fill, and its list stands while nothing
    /// wrote into it.
    persistent: crate::host::FastMap<u32, Box<Built>>,
    /// Recycled [`Built`] allocations for [`State::persistent`], capped in
    /// both item count and aggregate retained bytes.
    built_pool: BuiltPool,
    /// What stands in a list's place while [`State::stand`] has it: a list
    /// is taken out and put back by its pointer, at every bind of a table.
    lent: Option<Box<Built>>,
    /// Single dynamic slots the list took and has not used yet, and the
    /// title heap they are of.
    singles: (usize, Vec<u32>),
    /// Inline 4-byte-aligned bump-pointer scratch slab for `SLOT_TABLES`
    /// descriptor-slot lists, avoiding `HostList::scratch` Mutex locks and
    /// 256-byte padding on every table bind.
    table_slab: TableSlab,
    /// The raw view of each scratch chunk that holds lists, by the title
    /// heap and the chunk's buffer: its dynamic slot; under chunk 0, the
    /// slot that reads zeros for null constant views
    /// ([`State::null_constants`]).
    list_views: crate::host::FastMap<(usize, usize), u32>,
    /// Per-list deduplication of `Constants::At` raw SRVs keyed by
    /// `(heap_key, buffer_raw, offset, aligned_size) -> slot`.
    const_at_cache: crate::host::FastMap<(usize, usize, u64, u64), u32>,
    /// Per-list cache of read-only single-slot views created by [`State::view_entry`]
    /// for fed-heap `bytes` entries, keyed by `(refresh_key, heap_key, record_words, kind)`.
    /// Cleared on `tables_done` and `clear` so returned dynamic slots are never reused stale.
    byte_views: crate::host::FastMap<((u64, u64), usize, [u64; 4], u8), u32>,
    /// Cached `stage::region_in(&host.heap)` result for `self.heaps[0]`: `(heap_key, staged_here)`.
    last_staged_heap: (usize, bool),
    /// The list ran and its dynamic slots were given back.
    tables_gone: bool,
    /// The blocks the list handed out to the title (`list.rs`,
    /// `allocate_upload`) since its reset.
    upload_blocks: Vec<UploadBlock>,
    /// The host lists the recording was continued on (cuts at waits).
    part: u64,
    /// Vectors a bind fills and empties again ([`Scratch`]).
    scratch: Scratch,
    /// Host copies the list's draws found by address ([`Memo`]).
    memo: Memo,
    /// Pipelines (`pso.as_raw()`) already passed to `list.used_pipeline` on the
    /// current `list.id()` so repeated pipeline switches skip `HostList::pipelines`
    /// mutex locking and string hashing.
    noted_pipelines: (u64, Vec<usize>),
    /// `LARP_BIND_FAST`: the pipelines the host list was told to keep.
    noted: crate::bindfast::Noted,
    /// Where the host list's root SRVs of table constant views read ([`DirectMemo`]).
    direct: DirectMemo,
    /// What the host list's vertex buffers and its index buffer were recorded
    /// from ([`InputKey`]); none: the next draw that reads them records them.
    input_vertex: Option<InputKey>,
    input_index: Option<InputKey>,
    /// The host copies those recordings named (whether the index buffer's,
    /// the copy, the address and bytes asked): a draw that records nothing
    /// again still notes its use of each ([`crate::shadow::Shadow::used_by`]).
    input_copies: Vec<(bool, std::sync::Arc<crate::shadow::Shadow>, u64, u64)>,
    /// `(list.id(), Arc::as_ptr(fed_copy))` once this list has already held
    /// the fed heap copy, avoiding redundant `Shadow::refresh` calls on
    /// subsequent `BYTES_IN_HEAP` / fed-heap constant entries in release builds.
    fed_held: (u64, usize),
    /// Host-side vertex/index buffer views last emitted onto the active host
    /// command list, used to avoid redundant `IASetVertexBuffers` /
    /// `IASetIndexBuffer` calls when `input_vertex`/`input_index` invalidate
    /// (e.g. `stage::seq` or `frame` ticks) while the host GPU views did not change.
    host_input: HostInputViews,
    /// True only right after [`State::clear_for_recycle`], so [`State::reset`]
    /// on an untouched spare state can skip a redundant [`State::clear`].
    recycled_clean: bool,
    /// Cached `(list_id, HEAP_STRUCTURES_GEN)` for `rt::heap_structures_cached`.
    rt_heap_ok: (u64, u64),
}

#[derive(Clone, Copy)]
struct HostInputViews {
    vertex: [D3D12_VERTEX_BUFFER_VIEW; 32],
    vertex_count: u8,
    index: Option<D3D12_INDEX_BUFFER_VIEW>,
}

impl Default for HostInputViews {
    fn default() -> Self {
        Self {
            vertex: [D3D12_VERTEX_BUFFER_VIEW {
                BufferLocation: 0,
                SizeInBytes: 0,
                StrideInBytes: 0,
            }; 32],
            vertex_count: 0,
            index: None,
        }
    }
}

impl HostInputViews {
    fn clear(&mut self) {
        self.vertex_count = 0;
        self.index = None;
    }
}

#[inline]
fn vertex_views_match(
    bound: &[D3D12_VERTEX_BUFFER_VIEW],
    bound_count: u8,
    next: &[D3D12_VERTEX_BUFFER_VIEW],
) -> bool {
    if next.len() > usize::from(bound_count) || next.len() > bound.len() {
        return false;
    }
    bound[..next.len()].iter().zip(next).all(|(a, b)| {
        a.BufferLocation == b.BufferLocation
            && a.SizeInBytes == b.SizeInBytes
            && a.StrideInBytes == b.StrideInBytes
    })
}

#[inline]
fn index_view_match(bound: Option<D3D12_INDEX_BUFFER_VIEW>, next: D3D12_INDEX_BUFFER_VIEW) -> bool {
    bound.is_some_and(|a| {
        a.BufferLocation == next.BufferLocation
            && a.SizeInBytes == next.SizeInBytes
            && a.Format == next.Format
    })
}

/// What a recording of the vertex buffers or the index buffer on a host list
/// rests on, beside the title's own set calls (which empty the note): the
/// list and its refreshes ([`HostList::refresh_key`]: another host list has
/// nothing set, and after the list's refreshes were emptied each copy is
/// asked again), the count of changes and the frame the host copies were
/// found at (as [`Memo`] keeps its answers), and the pipeline's vertex slots
/// (0 for the index buffer).
type InputKey = ((u64, u64), u64, u64, u32);

/// The host resource of a view made at a single slot of a list's own
/// ([`State::held`]).
struct HeldResource(#[allow(dead_code)] ID3D12Resource);
// SAFETY: D3D12 resources are free-threaded.
unsafe impl Send for HeldResource {}

/// Deduplicates `ID3D12Resource` retentions per open command list using an
/// inline 16-slot open-addressed pointer table (overflowing to `FastSet`),
/// avoiding redundant COM `AddRef`/`Release` retention and `Vec` growth when
/// multiple dynamic view slices reference the same backing buffer.
#[derive(Default)]
struct HeldResources {
    items: Vec<HeldResource>,
    seen: [usize; 16],
    overflow: Option<crate::host::FastSet<usize>>,
    overflow_active: bool,
}

impl HeldResources {
    #[inline]
    fn push(&mut self, resource: ID3D12Resource) {
        let addr = resource.as_raw() as usize;
        if addr == 0 {
            return;
        }
        if self.insert_addr(addr) {
            self.items.push(HeldResource(resource));
        }
    }

    #[inline]
    fn insert_addr(&mut self, addr: usize) -> bool {
        if self.overflow_active {
            return self.overflow.as_mut().expect("active overflow set").insert(addr);
        }
        let start = addr >> 5;
        for i in 0..16 {
            let slot = &mut self.seen[(start + i) & 15];
            if *slot == addr {
                return false;
            }
            if *slot == 0 {
                *slot = addr;
                return true;
            }
        }
        let set = self.overflow.get_or_insert_with(|| {
            let mut s = crate::host::FastSet::default();
            s.reserve(32);
            s
        });
        set.clear();
        for s in self.seen {
            if s != 0 {
                set.insert(s);
            }
        }
        set.insert(addr);
        self.overflow_active = true;
        true
    }

    #[inline]
    fn clear(&mut self) {
        self.items.clear();
        self.seen = [0; 16];
        self.overflow_active = false;
        if let Some(set) = self.overflow.as_mut() {
            set.clear();
            if set.capacity() > 512 {
                self.overflow = None;
            }
        }
    }

    fn reuse(&mut self) {
        crate::host::Reuse::reuse(&mut self.items);
        self.seen = [0; 16];
        self.overflow_active = false;
        self.overflow = None;
    }

    fn payload_bytes(&self) -> usize {
        retained_vec_payload_bytes(&self.items)
    }
}

/// The repeat check found a skipped push of `what` (at `at`, under the
/// note `note`) missing: counted, the first 16 said.
#[cfg(feature = "diagnostics")]
fn repeat_differs(what: &str, at: u64, note: u64) {
    use crate::descriptor::host::drawstat;
    drawstat::add(drawstat::REPEAT_DIFFERENT, 1);
    static SAID: AtomicU64 = AtomicU64::new(0);
    if SAID.fetch_add(1, Ordering::Relaxed) < 16 {
        tracing::warn!(
            at = format_args!("{at:#x}"),
            note,
            "bind path check: {what} was skipped as a repeat but its list does not have it (the first 16 are said)"
        );
    }
}

/// Who asks the bind path for a host copy by address, for the counts
/// (`drawstat::FINDS` + this, but for the last).
#[derive(Clone, Copy)]
enum Asker {
    Vertex,
    Index,
    RootCbv,
    ViewBias,
    Constants,
    Indirect,
    /// A buffer view of a table, resolved by `buffer_copy` (one or two
    /// finds).
    #[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
    TableView,
    /// Counted apart (`drawstat::FIND_ROOT_SRV`).
    RootSrv,
}

impl Asker {
    #[cfg(feature = "diagnostics")]
    fn words(self) -> &'static str {
        match self {
            Asker::Vertex => "a vertex buffer",
            Asker::Index => "an index buffer",
            Asker::RootCbv => "a root constant view",
            Asker::RootSrv => "a root shader resource view",
            Asker::ViewBias => "a root view's bias",
            Asker::Constants => "a table's constant view",
            Asker::Indirect => "indirect arguments or count",
            Asker::TableView => "a table's buffer view",
        }
    }
}

/// Slots of a [`Memo`].
const MEMO_SLOTS: usize = 256;

/// The host copies `crate::shadow::find` gave a list's draws, by (address,
/// length), one per slot by a hash of the two (a later answer takes the
/// slot); bytes of the fed heap are answered ahead of it ([`Memo::find`]). An answer stands while no change was told
/// (`crate::descriptor::stage::seq`: every change of what `find` answers
/// for an address is told, `crate::shadow`), in the frame it was given in.
/// Emptied when the count moves or the frame changes (at the next ask), and
/// when the list's tables are done or its state cleared: it holds copies no
/// longer than the list's own refreshes do, and never keeps a window of
/// memory outside buffers from being let go once its list has run
/// (`crate::shadow::let_go_idle` lets one go only when nothing else holds
/// it).
#[derive(Default)]
struct Memo {
    slots: Vec<Option<(u64, u64, std::sync::Arc<crate::shadow::Shadow>)>>,
    /// Slots that hold an answer.
    filled: usize,
    /// The count of changes and the frame the answers were given at.
    seq: u64,
    frame: u64,
}

impl Memo {
    fn clear(&mut self) {
        if self.filled > 0 {
            self.slots.iter_mut().for_each(|s| *s = None);
            self.filled = 0;
        }
    }

    /// The copy `crate::shadow::find(address, len)` gives now: kept, or
    /// found and kept, borrowed without cloning the `Arc`.
    #[track_caller]
    fn find_ref(&mut self, address: u64, len: u64, asker: Asker) -> Option<&std::sync::Arc<crate::shadow::Shadow>> {
        #[cfg(feature = "diagnostics")]
        use crate::descriptor::host::drawstat;
        #[cfg(not(feature = "diagnostics"))]
        let _ = asker;
        // Bytes of the fed heap: its one copy, which every title buffer in
        // the heap answers with and no change replaces
        // (`crate::descriptor::host::fed_bytes`): no lookup, nothing kept.
        if let Some(fed) = crate::heapfeed::copy_holding(address, len) {
            #[cfg(feature = "diagnostics")]
            {
                drawstat::add(drawstat::RESOLVED_FED, 1);
                let stamp = crate::descriptor::stage::buffer_seq();
                let fresh = crate::shadow::find(address, len);
                resolved_check::compare(
                    asker.words(),
                    "the fed heap",
                    address,
                    len,
                    stamp,
                    None,
                    Some((fed, address, len)),
                    fresh.as_ref().map(|f| (f, address, len)),
                );
            }
            return Some(fed);
        }
        // Before the find: a change it does not see moves the count after.
        let seq = crate::descriptor::stage::buffer_seq();
        let frame = crate::frame::current();
        if seq != self.seq || frame != self.frame {
            self.clear();
            self.seq = seq;
            self.frame = frame;
        }
        if self.slots.is_empty() {
            self.slots.resize_with(MEMO_SLOTS, || None);
        }
        let h = (address ^ address >> 17 ^ len.rotate_left(29)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        // 2-way set-associative lookup across paired slots `(way0, way1)`:
        // eliminates ping-pong conflict misses between hot VB/IB/CBV pairs
        // without increasing the 256-slot L1 footprint.
        let way0 = ((h >> 56) as usize & (MEMO_SLOTS - 1)) & !1;
        let way1 = way0 | 1;
        let hit_slot = if matches!(&self.slots[way0], Some((a, l, _)) if *a == address && *l == len) {
            Some(way0)
        } else if matches!(&self.slots[way1], Some((a, l, _)) if *a == address && *l == len) {
            self.slots.swap(way0, way1);
            Some(way0)
        } else {
            None
        };
        if let Some(i) = hit_slot {
            let Some((_, _, shadow)) = &self.slots[i] else { unreachable!() };
            #[cfg(feature = "diagnostics")]
            {
                drawstat::add(drawstat::RESOLVED_MEMO, 1);
                let fresh = crate::shadow::find(address, len);
                resolved_check::compare(
                    asker.words(),
                    "the draw state's memo",
                    address,
                    len,
                    self.seq,
                    None,
                    Some((shadow, address, len)),
                    fresh.as_ref().map(|f| (f, address, len)),
                );
            }
            shadow.used_again();
            return self.slots[i].as_ref().map(|(_, _, s)| s);
        }
        #[cfg(feature = "diagnostics")]
        drawstat::add(
            match asker {
                Asker::RootSrv => drawstat::FIND_ROOT_SRV,
                asker => drawstat::FINDS + asker as usize,
            },
            1,
        );
        let found = crate::shadow::find(address, len)?;
        if self.slots[way0].is_none() {
            self.filled += 1;
            self.slots[way0] = Some((address, len, found));
        } else {
            if self.slots[way1].is_none() {
                self.filled += 1;
            }
            // Demote previous MRU to way1 and place new entry at MRU way0.
            let prev = self.slots[way0].replace((address, len, found));
            self.slots[way1] = prev;
        }
        self.slots[way0].as_ref().map(|(_, _, s)| s)
    }

    /// The copy `crate::shadow::find(address, len)` gives now: kept, or
    /// found and kept.
    #[track_caller]
    fn find(&mut self, address: u64, len: u64, asker: Asker) -> Option<std::sync::Arc<crate::shadow::Shadow>> {
        self.find_ref(address, len, asker).cloned()
    }
}

/// Diagnostics builds: every kept answer
/// used is compared with the one found now; differences counted, the first
/// few said.
#[cfg(feature = "diagnostics")]
mod resolved_check {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    use crate::descriptor::host::drawstat;
    use crate::shadow::Shadow;

    /// A kept answer (`kept`: copy, address, bytes) against the one found
    /// now (`fresh`), for `asker`, kept by `cache` with the count of
    /// changes at `stamp`: a memo's (`range` none: any change since empties
    /// it), or a staged view's, the count up to which no change told met
    /// its `range`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn compare(
        asker: &str,
        cache: &str,
        address: u64,
        len: u64,
        stamp: u64,
        range: Option<(u64, u64)>,
        kept: Option<(&Arc<Shadow>, u64, u64)>,
        fresh: Option<(&Arc<Shadow>, u64, u64)>,
    ) {
        drawstat::add(drawstat::CHECK_COMPARED, 1);
        let same = match (kept, fresh) {
            (Some(k), Some(f)) => Arc::ptr_eq(k.0, f.0) && k.1 == f.1 && k.2 == f.2,
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        // A change told since the stamp that could account for it: the
        // kept answer may be one a change on another thread replaced
        // meanwhile. None: a change of the answer was not told (the
        // premise of the kept answers).
        let told = match range {
            Some(range) => crate::descriptor::stage::met_since(stamp, range),
            None => crate::descriptor::stage::buffer_seq() != stamp,
        };
        drawstat::add(if told { drawstat::CHECK_DIFFERENT_TOLD } else { drawstat::CHECK_DIFFERENT }, 1);
        static SAID: AtomicU64 = AtomicU64::new(0);
        if SAID.fetch_add(1, Relaxed) < 16 {
            let copy = |c: Option<(&Arc<Shadow>, u64, u64)>| match c {
                Some((s, a, l)) => {
                    let (start, bytes) = s.span();
                    format!("copy {} of {start:#x}+{bytes:#x} ({}), read {a:#x}+{l:#x}", s.id(), s.placement())
                }
                None => "none".into(),
            };
            tracing::warn!(
                address = format_args!("{address:#x}"),
                len,
                stamp,
                told,
                "bind path check: {cache} kept for {asker} another host copy than a find gives now: kept {}, found {} \
                 (the first 16 are said)",
                copy(kept),
                copy(fresh),
            );
        }
    }
}

/// The temporaries of a bind, kept with the list's state so that a bind
/// allocates none (a run's profile: heap allocation 6% of the recording
/// threads' samples). Each is emptied where it is filled; what one holds
/// between binds is never read.
#[derive(Default)]
struct Scratch {
    /// A stage's user-data dwords ([`State::bind`]).
    values: Vec<u32>,
    /// The tables' user-data dwords of a stage that reads its tables
    /// through lists, by root parameter ([`State::table_lists`]).
    made: Vec<(u8, u32)>,
    /// [`State::memory_ready`]: the root views' addresses and the root
    /// constants.
    addresses: Vec<u64>,
    constants: Vec<u32>,
    /// [`State::set_targets`]: the host's render target views.
    rtvs: Vec<D3D12_CPU_DESCRIPTOR_HANDLE>,
    /// [`State::table_lists`]: the words of the stage's own lists, where
    /// the stage reads each table's list, and the entries one table
    /// selects.
    words: Vec<u32>,
    starts: Vec<Placed>,
    selected: Vec<u32>,
    viewed: Vec<(u32, ResourceType)>,
    kinds: Vec<Option<ResourceType>>,
}

impl Scratch {
    fn clear(&mut self) {
        use crate::host::Reuse;
        let Scratch { values, made, addresses, constants, rtvs, words, starts, selected, viewed, kinds } = self;
        values.reuse();
        made.reuse();
        addresses.reuse();
        constants.reuse();
        rtvs.reuse();
        words.reuse();
        starts.reuse();
        selected.reuse();
        viewed.reuse();
        kinds.reuse();
    }
}

/// Memory the list handed out for the CPU to write and the GPU to read at
/// the same address, the list's until its reset: ours, from our heap, not
/// title memory. A root view bound inside it shows the block's bytes as
/// they are when the list is submitted, in the host list's upload memory;
/// no copy of title memory is made for it.
struct UploadBlock {
    start: u64,
    len: u64,
    /// The block's bytes in the host list's upload memory: the buffer, the
    /// offset there and the host GPU address. Made at the first bind, and
    /// again after a cut (the part before keeps its own memory).
    copy: Option<(ID3D12Resource, u64, u64)>,
}

/// Root views bound inside a list's upload block, and their bytes, since
/// the last report.
#[cfg(feature = "diagnostics")]
static UPLOAD_VIEWS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

impl Drop for State {
    fn drop(&mut self) {
        for &(heap, first, n) in &self.dynamic {
            crate::descriptor::release_dynamic(heap, first, n);
        }
    }
}

fn retained_vec_payload_bytes<T>(values: &Vec<T>) -> usize {
    values.capacity().saturating_mul(std::mem::size_of::<T>())
}

fn retained_map_payload_bytes<K, V>(values: &crate::host::FastMap<K, V>) -> usize {
    values
        .capacity()
        .saturating_mul(std::mem::size_of::<(K, V)>())
}

impl State {
    /// The list's submission has run (submissions are waited for): the
    /// dynamic slots its lists and root views took, and what those slots
    /// show, are given back, not kept until the title resets the list.
    /// shortcut: a list the title runs a second time without a reset then
    /// reads slots others may have taken (logged once).
    pub(crate) fn tables_done(&mut self) {
        self.mark_used();
        self.memo.clear();
        self.input_vertex = None;
        self.input_index = None;
        self.input_copies.clear();
        self.host_input.clear();
        // The staged slots its lists named may be given back.
        self.live.end();
        if self.tables_gone && self.dynamic.is_empty() {
            return;
        }
        if self.tables_gone {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| tracing::warn!("descriptor tables: a list ran again after they were given back"));
        }
        for (heap, first, n) in self.dynamic.drain(..) {
            crate::descriptor::release_dynamic(heap, first, n);
        }
        self.held.clear();
        self.root_uav_slots.clear();
        // The lists name the slots given back: built again at their next
        // bind (the tables stay described).
        release_table_slots(&mut self.table_slots, SLOT_HISTORY_KEEP_BYTES);
        for (_, b) in self.persistent.drain() {
            self.built_pool.recycle(b);
        }
        crate::host::Reuse::reuse(&mut self.persistent);
        self.singles.1.clear();
        self.table_slab.clear();
        self.list_views.clear();
        self.const_at_cache.clear();
        self.byte_views.clear();
        self.tables_gone = true;
    }
}

/// Size of each scratch slab carved from [`HostList::scratch_view`] for
/// `SLOT_TABLES` descriptor-slot lists (64 KiB = 16,384 `u32` words per slab).
const TABLE_SLAB_BYTES: usize = 64 << 10;

/// Inline 4-byte-aligned bump-pointer scratch slab for [`State::place`].
/// `SLOT_TABLES` reads one `ByteAddressBuffer` SRV from byte 0 (`align = 4`),
/// so packing consecutive lists at 4-byte alignment avoids per-table
/// `HostList::scratch` mutex acquisitions and 256-byte CBV alignment padding.
#[derive(Default)]
struct TableSlab {
    list_id: u64,
    heap_key: usize,
    chunk: usize,
    base_offset: u64,
    base_ptr: Option<std::ptr::NonNull<u8>>,
    used: usize,
    cap: usize,
    view: u32,
}

// SAFETY: `base_ptr` points into persistently mapped host upload scratch memory
// kept alive by the owning `HostList` until `State::reset` / `State::drop_tables`,
// which clear `TableSlab` before or when the list's scratch chunks can be reused.
unsafe impl Send for TableSlab {}

impl TableSlab {
    fn clear(&mut self) {
        self.list_id = 0;
        self.heap_key = 0;
        self.chunk = 0;
        self.base_offset = 0;
        self.base_ptr = None;
        self.used = 0;
        self.cap = 0;
        self.view = 0;
    }

    /// Bumps `bytes` (non-zero multiple of 4) from the active slab if
    /// `(list_id, heap_key)` matches and enough space remains.
    #[inline]
    fn alloc(&mut self, list_id: u64, heap_key: usize, bytes: usize) -> Option<(usize, u64, *mut u32)> {
        if bytes == 0 || self.list_id != list_id || self.heap_key != heap_key || self.chunk == 0 {
            return None;
        }
        let base = self.base_ptr?;
        let next = self.used.checked_add(bytes)?;
        if next > self.cap {
            return None;
        }
        let at = self.used;
        self.used = next;
        // SAFETY: `at + bytes <= self.cap` and `base` covers `self.cap` mapped
        // bytes inside the active scratch chunk, aligned to 4 bytes (`bytes` is `4 * n`).
        let ptr = unsafe { base.as_ptr().add(at) }.cast::<u32>();
        Some((self.chunk, self.base_offset + at as u64, ptr))
    }
}

/// A table slot index. `tablefill::INDEX` is the complete index field in
/// an entry, so the byte-slot lists need no wider integer.
type TableSlot = u16;
const _: () = assert!(crate::tablefill::INDEX <= TableSlot::MAX as u32);

/// A view table's list of host view slots ([`State::table_lists`]): a word
/// per slot of the table, the slot its entry's record names
/// ([`State::list_entry`]) for an entry its layout names and the null slot
/// for one it does not (the title does not write such a slot: it holds the
/// page's earlier bytes). Built once at the first draw or dispatch
/// that reads the table, from its description (`crate::tablefill`): a
/// transient table is not written after its fill, so a later bind finds
/// the list where it lies and reads nothing of the table.
///
/// The list stands in the part of the title's list it was built in
/// ([`State::replay`]), in the host list it was built for (its words lie in
/// that list's scratch memory and name the slots it holds), while the state
/// is live as it was then ([`State::live`]: the staged slots it names stay
/// what they show), for the view heap it names slots
/// of, and for a persistent table while nothing wrote into the table
/// (`crate::tablefill::writes`); otherwise it is built again.
///
/// The list's words are the table's: every stage that reads the table reads
/// them (or its own copy of them with some entries replaced,
/// [`State::stage_lists`]). Making an entry's memory readable is the
/// reading stage's work, done for the entries that stage names or selects
/// and no others (a table holds views its stages do not all read, and a
/// view with no steady answer is made readable at every use); an entry
/// named by its bytes' place has the list's read of the fed heap noted at
/// the build, whoever reads it ([`bytes_word`]). So each entry keeps whether that work is
/// owed ([`OWED`]): not done yet, or done with no steady answer (`readable`:
/// unordered access through a copy whose writes do not stay, a view the
/// title placed, a depth texture, unordered access to a texture), and how
/// long the work done stands ([`Lasts`], at [`LASTS_SHIFT`]). A bind does
/// it for the owed entries its stage reads, through the entry's view with
/// nothing taken ([`State::read_entry`]), and reads nothing else; with no
/// entry owed (`owed`), it reads no entry at all. Which those are it finds
/// without a look at the table's other entries: the owed entries are bits
/// by slot (`owing`), and so are the entries a stage names
/// (`TablePlan::named_bits`).
///
/// What undoes that work is an event of the host list, told by the counts
/// the state keeps: the list's bits of buffer views or of texture views
/// emptied ([`Seen`]), after which the work of the entries that lasts
/// until then ([`Lasts::Counts`]) is owed again; a write lock on a buffer
/// object opened, after which the work of the entries of buffer objects'
/// copies is ([`Lasts::Opening`]); and a staged view's slot that may have
/// moved (`stage::moved`), after which the entries are taken again by the
/// function that built them. An entry whose copy's card buffer is the
/// layer's ([`Lasts::List`]) owes nothing more while the list stands: the
/// host list holds the copy, which is all it needs of it.
///
/// A transient table is filled anew for nearly every draw, and most of a
/// fill's records are those of the fill before at the same root slot (the
/// title's flush fills a table whole when one of its slots was bound). So
/// where the list of the fill before would stand but for the new fill, the
/// new list is built from it ([`State::stand`]): an entry whose record's
/// 32 bytes are the ones its word was found from keeps its word, its owed
/// work and how long that lasts, exactly as in a list that stands. The
/// others are found as a build finds them; so is a constant view whose
/// place holds bytes taken when it was made (a copy on the card, scratch
/// memory): only constants the card reads in place are carried, since a
/// fill is at another point of the list than the fill before. A single
/// slot of the list's own is taken again for the same record, as at a walk
/// again. A list no word of which changed keeps its place too.
#[derive(Default)]
struct Built {
    /// It holds a list.
    made: bool,
    /// Where it stands: the part of the title's list, the host list
    /// ([`HostList::id`]), the state's serial in the order of lists
    /// ([`State::live`]), the view heap (`heap_key`), the persistent
    /// table's writes (else 0).
    part: u64,
    list: u64,
    live: u64,
    heap: usize,
    writes: u64,
    /// The counts its entries' words and work stand under.
    counts: Counts,
    /// The table's size in slots.
    count: u32,
    /// The entries its layout names, each its index in the table, its class
    /// (`crate::tablefill::CLASS_SHIFT`), how long its work done stands
    /// ([`Lasts`], at [`LASTS_SHIFT`]), whether its work is owed again at
    /// its next use ([`OWED`]) and what its word is ([`Own`], at
    /// [`OWN_SHIFT`]).
    entries: Vec<u32>,
    /// How many of `entries` are [`OWED`], and which, a bit by the entry's
    /// slot of the table.
    owed: u32,
    lasts_mask: u8,
    owing: Vec<u64>,
    /// By slot of the table, its entry's place in `entries` plus one (0: the
    /// layout names none there).
    at: Vec<u16>,
    /// The list: a word per slot, at least one.
    words: Vec<u32>,
    /// The slots whose word names bytes of the fed heap by their place
    /// ([`bytes_word`]): a stage whose program takes one as a slot alone
    /// reads a view of them at it, in a list of its own
    /// ([`State::stage_lists`]).
    bytes: Vec<TableSlot>,
    /// Where its words lie: the scratch chunk (its buffer, as a number) and
    /// the byte offset there.
    chunk: usize,
    offset: u64,
    /// A transient table's, for a build from the list of the fill before
    /// at this root slot ([`State::stand`]): whether a list stood here when
    /// the fill now bound was bound ([`State::set_table`]), the layout the
    /// list was built from, and by entry the 32 bytes of the record its
    /// word was found from (`[0; 4]` for an empty slot or past the heap's
    /// end; carry-forward distinguishes the two with `has_title`).
    prior: bool,
    layout: u64,
    records: Vec<[u64; 4]>,
    /// The entries and the bytes' slots of the list before, while a build
    /// reads them (kept for their room).
    before: Vec<u32>,
    before_bytes: Vec<TableSlot>,
    /// During the bind that built the list from the list before: the
    /// entries the build found anew, a bit by the entry's slot of the table
    /// (their work was done by the build; the carried ones' is owed work).
    found: Vec<u64>,
    /// Only while the tables' counts are taken (`crate::tablefill::counting`),
    /// else empty: the entries a build found anew for a stage that does not
    /// read them and no stage has read since, a bit by the slot of the table.
    unread: Vec<u64>,
    /// The slots whose constants are read from a title buffer's copy on the
    /// card or were taken from it, and [`copies_now`] before they were
    /// found: a buffer let go and made again at the address has another
    /// copy, so they are found again once a change told since met them
    /// ([`State::copies_again`]).
    copies: Vec<TableSlot>,
    copies_at: (u64, u64),
}

/// The counts a list's entries were walked under ([`Built`]):
/// `stage::moved`, and [`Seen`]'s of the bits of buffer views, of texture
/// views and of buffer objects' views emptied.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Counts {
    moved: u64,
    buffers: u64,
    textures: u64,
    objects: u64,
}

impl Counts {
    fn dirty_mask(self, now: Self) -> u8 {
        (u8::from(self.buffers != now.buffers) << (Lasts::Buffers as u8))
            | (u8::from(self.textures != now.textures) << (Lasts::Textures as u8))
            | (u8::from(self.objects != now.objects) << (Lasts::Opening as u8))
    }
}

/// The entries of a table a stage reads: those it names (`TablePlan::named`,
/// by entry, and as bits) and those a bind selects beside them (by a root
/// constant, or moved halves through), in order.
#[derive(Clone, Copy)]
struct Reads<'a> {
    named: &'a [Option<ResourceType>],
    bits: &'a [u64],
    picks: &'a [u32],
}

impl Reads<'_> {
    fn names(&self, k: u32) -> bool {
        self.named.get(k as usize).is_some_and(Option::is_some)
    }

    fn has(&self, k: u32) -> bool {
        self.names(k) || self.picks.binary_search(&k).is_ok()
    }
}

/// The view table a root parameter has, as the title last bound it there:
/// its address, what describes it, and its list if it is a transient table
/// (a persistent table's is the state's, [`State::persistent`]).
///
/// `used`: the slot was set or its list built since its list was last
/// emptied ([`SlotTable::reuse`]): the empty at a list's end skips the
/// slots no bind of the list touched, whose lists, behind boxes of their
/// own, are empty already.
/// Keeps a small 4-way history of recent layouts at this slot so alternating
/// between 2–4 transient layouts preserves `from_before` carry hits.
#[derive(Default)]
struct SlotTable {
    table: u64,
    described: Described,
    built: Box<Built>,
    /// Pointer-swapped with `built` (8 B swap instead of moving `Built`).
    #[allow(clippy::vec_box)]
    history: Vec<Box<Built>>,
    /// Cached retained bytes of `history` after the last `release()`, so
    /// untouched slots are summed without chasing `Box<Built>` pointers.
    history_bytes: usize,
    next_evict: u8,
    /// Set whenever this slot is bound or mutated; cleared by `release()` so
    /// `State::tables_done` skips untouched root slots.
    touched: bool,
    /// Where the table's direct constants read ([`State::direct_constants`]).
    direct: DirectAnswers,
}

/// Max capacity kept per vector inside a [`Built`] across list resets.
const BUILT_KEEP_BYTES: usize = 4 << 10;
/// Max aggregate bytes retained across all [`SlotTable::history`] entries of
/// one [`State`] after list end or reset.
const SLOT_HISTORY_KEEP_BYTES: usize = 256 << 10;
/// Max recycled [`Built`] boxes kept per idle [`State`].
const BUILT_POOL_MOST: usize = 16;
/// Max aggregate heap bytes retained across all pooled [`Built`] boxes in one [`State`].
const BUILT_POOL_BUDGET_BYTES: usize = 256 << 10;

fn vec_retained_bytes<T>(v: &Vec<T>) -> usize {
    v.capacity().saturating_mul(std::mem::size_of::<T>())
}

fn reuse_built_vec<T>(v: &mut Vec<T>) {
    if vec_retained_bytes(v) > BUILT_KEEP_BYTES {
        *v = Vec::new();
    } else {
        v.clear();
    }
}

#[derive(Default)]
struct BuiltPool {
    items: Vec<Box<Built>>,
    bytes: usize,
}

impl BuiltPool {
    fn recycle(&mut self, mut b: Box<Built>) {
        b.reuse();
        let bytes = b.retained_bytes();
        if self.items.len() < BUILT_POOL_MOST && self.bytes.saturating_add(bytes) <= BUILT_POOL_BUDGET_BYTES {
            self.bytes += bytes;
            self.items.push(b);
        }
    }

    fn take(&mut self) -> Box<Built> {
        match self.items.pop() {
            Some(b) => {
                self.bytes = self.bytes.saturating_sub(b.retained_bytes());
                b
            }
            None => Box::default(),
        }
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.items.len()
    }

    #[cfg(test)]
    fn bytes(&self) -> usize {
        self.bytes
    }
}

impl Built {
    /// Approximate heap bytes retained by this [`Built`] box and its vectors.
    fn retained_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            .saturating_add(vec_retained_bytes(&self.entries))
            .saturating_add(vec_retained_bytes(&self.owing))
            .saturating_add(vec_retained_bytes(&self.at))
            .saturating_add(vec_retained_bytes(&self.words))
            .saturating_add(vec_retained_bytes(&self.bytes))
            .saturating_add(vec_retained_bytes(&self.records))
            .saturating_add(vec_retained_bytes(&self.before))
            .saturating_add(vec_retained_bytes(&self.before_bytes))
            .saturating_add(vec_retained_bytes(&self.found))
            .saturating_add(vec_retained_bytes(&self.unread))
            .saturating_add(vec_retained_bytes(&self.copies))
    }

    /// Empties the built list and drops oversized per-vector capacities so
    /// idle command lists do not retain megabytes of descriptor-table scratch.
    fn reuse(&mut self) {
        self.made = false;
        self.prior = false;
        self.owed = 0;
        self.lasts_mask = 0;
        reuse_built_vec(&mut self.entries);
        reuse_built_vec(&mut self.owing);
        reuse_built_vec(&mut self.at);
        reuse_built_vec(&mut self.words);
        reuse_built_vec(&mut self.bytes);
        reuse_built_vec(&mut self.records);
        reuse_built_vec(&mut self.before);
        reuse_built_vec(&mut self.before_bytes);
        reuse_built_vec(&mut self.found);
        reuse_built_vec(&mut self.unread);
        reuse_built_vec(&mut self.copies);
    }

    fn estimated_payload_bytes(&self) -> usize {
        retained_vec_payload_bytes(&self.entries)
            + retained_vec_payload_bytes(&self.owing)
            + retained_vec_payload_bytes(&self.at)
            + retained_vec_payload_bytes(&self.words)
            + retained_vec_payload_bytes(&self.bytes)
            + retained_vec_payload_bytes(&self.records)
            + retained_vec_payload_bytes(&self.before)
            + retained_vec_payload_bytes(&self.before_bytes)
            + retained_vec_payload_bytes(&self.found)
            + retained_vec_payload_bytes(&self.unread)
            + retained_vec_payload_bytes(&self.copies)
    }
}

impl SlotTable {
    fn release(&mut self) {
        if !self.touched {
            return;
        }
        self.touched = false;
        self.built.reuse();
        self.direct.kept.clear();
        let mut bytes = 0usize;
        for h in &mut self.history {
            h.reuse();
            bytes = bytes.saturating_add(h.retained_bytes());
        }
        self.history_bytes = bytes;
    }

    fn evict_history_to_fit(&mut self, excess: &mut usize) {
        while *excess > 0 {
            let Some(popped) = self.history.pop() else {
                break;
            };
            let b = popped.retained_bytes();
            *excess = excess.saturating_sub(b);
            self.history_bytes = self.history_bytes.saturating_sub(b);
        }
        if self.history.is_empty() {
            self.history.shrink_to_fit();
            self.next_evict = 0;
        }
    }

    fn forget(&mut self) {
        self.table = 0;
        self.described = Described::None;
        self.touched = true;
        self.release();
        self.built.layout = 0;
        for h in &mut self.history {
            h.layout = 0;
        }
        self.next_evict = 0;
    }

    fn select_layout(&mut self, layout: u64) {
        self.touched = true;
        if self.built.layout == layout {
            self.built.prior = self.built.made;
            self.built.made = false;
            return;
        }
        if let Some(pos) = self.history.iter().position(|h| h.made && h.layout == layout) {
            std::mem::swap(&mut self.built, &mut self.history[pos]);
            self.built.prior = true;
            self.built.made = false;
            return;
        }
        if self.built.made && self.built.layout != 0 {
            if self.history.len() < 4 {
                let old = std::mem::take(&mut self.built);
                self.history.push(old);
            } else {
                let victim = (self.next_evict as usize) & 3;
                self.next_evict = self.next_evict.wrapping_add(1);
                std::mem::swap(&mut self.built, &mut self.history[victim]);
            }
        }
        self.built.prior = false;
        self.built.made = false;
    }
}

fn trim_history_budget(table_slots: &mut [Vec<SlotTable>; 2], total_history: usize, budget: usize) {
    if total_history <= budget {
        return;
    }
    let mut excess = total_history - budget;
    for s in table_slots.iter_mut().flatten() {
        if excess == 0 {
            break;
        }
        if s.history_bytes > 0 {
            s.evict_history_to_fit(&mut excess);
        }
    }
}

fn release_table_slots(table_slots: &mut [Vec<SlotTable>; 2], budget: usize) {
    let mut total_history = 0usize;
    for s in table_slots.iter_mut().flatten() {
        if s.touched {
            s.release();
        }
        total_history = total_history.saturating_add(s.history_bytes);
    }
    trim_history_budget(table_slots, total_history, budget);
}

fn forget_table_slots(table_slots: &mut [Vec<SlotTable>; 2], budget: usize) {
    let mut total_history = 0usize;
    for s in table_slots.iter_mut().flatten() {
        s.forget();
        total_history = total_history.saturating_add(s.history_bytes);
    }
    trim_history_budget(table_slots, total_history, budget);
}

/// What an entry's word in a list is, for a walk again of the list
/// ([`State::list_entry`]): a staged view's slot or the null slot, found
/// again at every walk; or the list's own, which stands: a single slot
/// with a view of the entry's record made in it, a single slot with the
/// null view made for a view staging refused, the place of a constant
/// view's constants or of a view's bytes ([`bytes_word`]).
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
enum Own {
    None = 0,
    View = 1,
    Refused = 2,
    Place = 3,
}

const OWN_SHIFT: u32 = 30;
/// In an entry of [`Built::entries`]: making its memory readable is owed at
/// its next read by a stage ([`Built`]).
const OWED: u32 = 1 << 29;
/// In an entry of [`Built::entries`]: where its [`Lasts`] is (two bits).
const LASTS_SHIFT: u32 = 27;

/// How long the work of making an entry's memory readable stands in its
/// list ([`Built`], [`Seen`]): until the list's bits of the view's kind are
/// emptied (a mirrored copy, a texture); until a write
/// lock on a buffer object opens (a buffer object's copy, whose read under
/// an open lock the list must note, `crate::bufobj::opened`); while the
/// list stands (a copy whose card buffer is the layer's, held by the list;
/// a constant view's place; the null slot).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
enum Lasts {
    Buffers = 0,
    Opening = 1,
    List = 2,
    Textures = 3,
}

impl Lasts {
    fn of(entry: u32) -> Lasts {
        match entry >> LASTS_SHIFT & 3 {
            1 => Lasts::Opening,
            2 => Lasts::List,
            3 => Lasts::Textures,
            _ => Lasts::Buffers,
        }
    }
}

impl Own {
    fn of(entry: u32) -> Own {
        match entry >> OWN_SHIFT {
            1 => Own::View,
            2 => Own::Refused,
            3 => Own::Place,
            _ => Own::None,
        }
    }
}

/// An entry of a list ([`State::list_entry`]): its word, whether its
/// memory's work is owed again at its next use, how long the work done
/// stands, and what the word is.
struct Entry {
    word: u32,
    owed: bool,
    lasts: Lasts,
    own: Own,
    /// Constants found in a title buffer's copy ([`Built::copies`]).
    copy: bool,
}

/// Where a table's list is, for [`State::built_mut`]: in the root slot,
/// or the state's for a persistent table.
#[derive(Clone, Copy)]
enum At {
    Slot(u8),
    Persistent(u32),
}

/// Where a stage's bind reads a table's list ([`State::table_lists`]): the
/// root parameter, the list's words (the table's, or the stage's own: the
/// table's with unsigned twins in place, or longer than the table), and
/// where they lie.
struct Placed {
    slot: u8,
    source: Source,
    len: usize,
    chunk: usize,
    offset: u64,
}

#[derive(Clone, Copy)]
enum Source {
    Table(At),
    /// From this word of `Scratch::words` on.
    Own(usize),
}

/// Packed 2-bit raw-view shift (`shift >> 2` for shifts `4, 8, 12`) in bits
/// `28..29` of a non-`BYTES_IN_HEAP` `t252` (`SLOT_TABLES`) word. Bit 31
/// (`BYTES_IN_HEAP` / `CONSTANTS_IN_HEAP`) is unchanged; bit 30 is always 0.
const PACKED_SHIFT_MASK: u32 = 0x3000_0000;
/// Host descriptor slot mask for a non-`BYTES_IN_HEAP` `t252` word (bits `0..27`).
const PACKED_SLOT_MASK: u32 = 0x0FFF_FFFF;

#[inline]
fn pack_shift_into_word(word: u32, shift: u32) -> u32 {
    if word & larp_shader::emit::BYTES_IN_HEAP != 0 {
        return word;
    }
    let slot = word & PACKED_SLOT_MASK;
    if shift != 0 && shift <= 12 && (shift & 3) == 0 {
        slot | ((shift >> 2) << 28)
    } else {
        slot
    }
}

#[inline]
fn pack_table_word(word: u32, host: &crate::descriptor::host::HostHeap) -> u32 {
    if word & larp_shader::emit::BYTES_IN_HEAP != 0 {
        return word;
    }
    let slot = word & PACKED_SLOT_MASK;
    pack_shift_into_word(slot, host.shift_of(slot))
}

#[inline]
fn table_word_slot(word: u32) -> u32 {
    debug_assert_eq!(word & larp_shader::emit::BYTES_IN_HEAP, 0);
    word & PACKED_SLOT_MASK
}

#[inline]
fn has_packed_shift(words: &[u32]) -> bool {
    words.iter().any(|&w| (w & larp_shader::emit::BYTES_IN_HEAP) == 0 && (w & PACKED_SHIFT_MASK) != 0)
}

#[inline]
fn strip_table_word_shift(word: u32) -> u32 {
    if word & larp_shader::emit::BYTES_IN_HEAP == 0 {
        word & PACKED_SLOT_MASK
    } else {
        word
    }
}

#[inline]
fn strip_table_words_shifts(words: &mut [u32]) {
    for w in words {
        *w = strip_table_word_shift(*w);
    }
}

/// The staged slots (`crate::descriptor::stage::numbered`) a draw state's
/// tables named in its host list, a bit each: named (the state's lists
/// named the slot since it was made live, [`State::live`]), and made
/// readable with nothing left to do at a later use in the list
/// ([`Steady`]). A slot named is the same view, of the same copy, while the
/// state stays live, so the bits are emptied when it is made live again (a
/// new serial); the made-readable bits also at another host list (a
/// reset, a cut). Within the list: the bits of a copy whose card buffer is
/// the layer's (`owned_read`, `owned_write`) stand, as the list holds the
/// copy; those of a buffer object's copy (`object_read`) are emptied when
/// a write lock on an object has opened since (`crate::bufobj::opened`,
/// looked at before a bind's first entry); those of the other buffer
/// views when the list's refreshes are emptied (a title copy,
/// `HostList::refresh_key`); the textures' when a texture of the list goes
/// from another use to one that writes it (`HostList::texture_writes`).
#[derive(Default)]
struct Seen {
    /// The state's serial in the order of lists the bits stand under.
    live: u64,
    list: u64,
    refresh: u64,
    textures: u64,
    /// `crate::bufobj::opened` as last looked at.
    opened: u64,
    named: Bits,
    /// Buffer views ready for a read, for unordered access; texture views
    /// ready for a read.
    read: Bits,
    write: Bits,
    texture: Bits,
    /// Buffer views of a copy whose card buffer is the layer's, held by the
    /// list: ready for a read, for any use (the fed heap's, whose shader
    /// writes stay in it).
    owned_read: Bits,
    owned_write: Bits,
    /// Buffer views of a buffer object's copy ready for a read.
    object_read: Bits,
    /// How often the buffer views' bits (`read`, `write`), the texture
    /// views' (`texture`) and the buffer objects' (`object_read`) were
    /// emptied, each with `named` too: while one stands, every bit of its
    /// kind set since stays set ([`Counts`]).
    buffers_emptied: u64,
    textures_emptied: u64,
    objects_emptied: u64,
}

/// What a later use of a view made readable needs in the same list
/// (`readable`'s answer): nothing until the list's refreshes are emptied, for
/// a read ([`Steady::Read`]) or any use ([`Steady::Any`]: a view of
/// nothing); nothing while the
/// list stands, for a read or (`writes`: the fed heap's) any use
/// ([`Steady::Held`]: a copy whose card buffer is the layer's, which the
/// list holds); nothing until a write lock on a buffer object opens, for a
/// read ([`Steady::Object`]); nothing until a texture of the list is
/// written, for a read ([`Steady::Texture`]).
#[derive(Clone, Copy)]
enum Steady {
    Read,
    Any,
    Held { writes: bool },
    Object,
    Texture,
}

impl Steady {
    fn lasts(self) -> Lasts {
        match self {
            Steady::Read | Steady::Any => Lasts::Buffers,
            Steady::Texture => Lasts::Textures,
            Steady::Held { .. } => Lasts::List,
            Steady::Object => Lasts::Opening,
        }
    }
}

impl Seen {
    fn clear(&mut self) {
        (self.live, self.list, self.refresh, self.textures) = (0, 0, 0, 0);
        self.named.clear();
        self.empty_list_bits();
    }

    /// Every made-readable bit, at another host list or serial.
    fn empty_list_bits(&mut self) {
        self.read.clear();
        self.write.clear();
        self.texture.clear();
        self.owned_read.clear();
        self.owned_write.clear();
        self.object_read.clear();
        self.buffers_emptied += 1;
        self.textures_emptied += 1;
        self.objects_emptied += 1;
    }

    /// Before a bind of `list`'s tables, the state live with serial `live`.
    fn begin(&mut self, list: &HostList, live: u64) {
        if self.live != live {
            self.clear();
            self.live = live;
        }
        let id = list.id();
        if self.list != id {
            self.list = id;
            self.empty_list_bits();
            self.refresh = list.refresh_key().1;
            self.textures = list.texture_writes();
        }
    }

    /// Whether slot `n`'s view was made readable for a use of `kind` in
    /// `list`, with nothing left to do now, and how long that stands;
    /// `texture`: it views a texture.
    fn ready(&mut self, list: &HostList, n: usize, kind: ResourceType, texture: bool) -> Option<Lasts> {
        if texture {
            (kind == ResourceType::Srv && {
                self.textures_now(list);
                self.texture.test(n)
            })
            .then_some(Lasts::Textures)
        } else if kind == ResourceType::Uav {
            if self.owned_write.test(n) {
                return Some(Lasts::List);
            }
            self.refreshes_now(list);
            self.write.test(n).then_some(Lasts::Buffers)
        } else {
            if self.owned_read.test(n) {
                return Some(Lasts::List);
            }
            if self.object_read.test(n) {
                return Some(Lasts::Opening);
            }
            self.refreshes_now(list);
            self.read.test(n).then_some(Lasts::Buffers)
        }
    }

    /// Slot `n`'s view was made readable in `list`, `steady` so.
    fn made_ready(&mut self, list: &HostList, n: usize, steady: Steady) {
        match steady {
            Steady::Held { writes } => {
                self.owned_read.set(n);
                if writes {
                    self.owned_write.set(n);
                }
            }
            Steady::Object => self.object_read.set(n),
            Steady::Read | Steady::Any => {
                self.refreshes_now(list);
                self.read.set(n);
                if matches!(steady, Steady::Any) {
                    // (A view of nothing is a texture view to `quick` too.)
                    self.textures_now(list);
                    self.write.set(n);
                    self.texture.set(n);
                }
            }
            Steady::Texture => {
                self.textures_now(list);
                self.texture.set(n);
            }
        }
    }

    fn refreshes_now(&mut self, list: &HostList) {
        let epoch = list.refresh_key().1;
        if epoch != self.refresh {
            self.refresh = epoch;
            self.read.clear();
            self.write.clear();
            self.buffers_emptied += 1;
        }
    }

    fn textures_now(&mut self, list: &HostList) {
        let writes = list.texture_writes();
        if writes != self.textures {
            self.textures = writes;
            self.texture.clear();
            self.textures_emptied += 1;
        }
    }

    /// Before a bind's first entry (and only then: an ask of a buffer
    /// object's copy at that bind saw every lock this count includes).
    fn objects_now(&mut self) {
        let opened = crate::bufobj::opened();
        if opened != self.opened {
            self.opened = opened;
            self.object_read.clear();
            self.objects_emptied += 1;
        }
    }
}

/// A staged entry of a list, for the report's counts (diagnostics builds):
/// its slot answered by the kept views' table, by the slot its record
/// carried, by the fallback (the binding thread's views of per-frame
/// memory, the views of placed memory kept by address), made now; the
/// list's first sight of the slot, a later one.
#[derive(Clone, Copy)]
enum Sight {
    Table,
    Carried,
    Fallback,
    Made,
    First,
    Repeat,
}

#[cfg_attr(not(feature = "diagnostics"), allow(unused_variables))]
fn count_view(sight: Sight) {
    #[cfg(feature = "diagnostics")]
    crate::descriptor::host::drawstat::add(crate::descriptor::host::drawstat::SIGHTS + sight as usize, 1);
}

/// Bits by number, grown as set; emptied by the words set since.
#[derive(Default)]
struct Bits {
    words: Vec<u64>,
    set: Vec<u32>,
}

impl Bits {
    fn test(&self, n: usize) -> bool {
        self.words.get(n / 64).is_some_and(|w| w & 1 << (n % 64) != 0)
    }

    fn set(&mut self, n: usize) {
        let at = n / 64;
        if at >= self.words.len() {
            self.words.resize(at + 1, 0);
        }
        if self.words[at] == 0 {
            self.set.push(at as u32);
        }
        self.words[at] |= 1 << (n % 64);
    }

    fn clear(&mut self) {
        for at in self.set.drain(..) {
            self.words[at as usize] = 0;
        }
    }
}

/// Single dynamic slots a list takes at a time (`State::single`).
const SINGLES_AT_ONCE: u32 = 16;

/// The most entries a table's list has: a selected entry past it (an index
/// from a root constant) is not written.
const LIST_MOST: u32 = 1 << 14;

/// How many of the entries of `table`, a handle that lies in `heap`
/// ([`crate::descriptor::Heap::index`]), lie in the heap: the first so
/// many. Entry k, at `table` + 32·k, is at or past the heap's start as
/// `table` is, so it lies in the heap exactly when it is below the heap's
/// end ([`crate::descriptor::Heap::end`]): when k < ceil((end − table) / 32).
/// Found once for a table, so that no entry's test divides; past these, an
/// entry has no record (`State::list_entry` names the null slot).
fn entries_in(heap: &crate::descriptor::Heap, table: u64) -> u32 {
    u32::try_from(heap.end().saturating_sub(table).div_ceil(32)).unwrap_or(u32::MAX)
}

/// A table's constant view of `size` bytes at `address` inside a piece
/// (`crate::pieces`), not on 256 bytes of its buffer: where no program was
/// declared to write the piece, its bytes are its system copy's, read into
/// the list's scratch memory now, and the view reads them there. A piece's
/// system copy is final while the piece lives (a placed buffer's from its
/// place to its release; a vertex copy is not filled again after a bind).
/// None where a program was declared to write it (the card's bytes are not
/// the system copy's) or with no scratch memory: the copy on the card is
/// kept.
fn piece_constants(list: &HostList, address: u64, size: u32) -> Option<Constants> {
    let Some(from) = crate::pieces::readable_unwritten(address, u64::from(size), crate::pieces::Reader::Constants) else {
        crate::host::CARD_CONSTANTS[10].fetch_add(1, Ordering::Relaxed);
        return None;
    };
    let Some((buffer, offset, _, to)) = list.scratch_view(u64::from(size)) else {
        crate::host::CARD_CONSTANTS[11].fetch_add(1, Ordering::Relaxed);
        return None;
    };
    // SAFETY: `size` bytes of the list's scratch memory, which it holds
    // until its reset.
    let into = unsafe { std::slice::from_raw_parts_mut(to, size as usize) };
    if !crate::host::read_title(from as *const u8, into) {
        return None;
    }
    Some(Constants::Copied(buffer.to_owned(), offset))
}

/// Where a draw reads the constants of a table's constant view
/// ([`table_constants`]).
enum Constants {
    /// In the heap view (`HostHeap::heap_view`), at this offset in units of
    /// 16 bytes: the card reads the fed heap's bytes where they are.
    InHeap(u32),
    /// At this byte of a buffer of the host's, on 256 bytes with room for
    /// the view: a raw view is made of them at a slot of the list's own.
    /// `true`: the bytes are on the card (a host copy), which title memory
    /// may not have yet; `false`: filled on the CPU.
    At(ID3D12Resource, u64, bool),
    /// A point-in-list snapshot (`HostList::card_constants_at` or
    /// [`piece_constants`]): a later point of the list may write the memory
    /// and read other bytes, so [`DirectMemo`] never caches it.
    Copied(ID3D12Resource, u64),
}

impl Constants {
    /// Whether they are read from a title buffer's copy or were taken from
    /// it: a buffer let go and made again at the address has another. (The
    /// fed heap has one for the run; bytes filled on the CPU are read by
    /// their title address when the list is submitted.)
    fn of_a_copy(&self) -> bool {
        matches!(self, Self::At(_, _, true) | Self::Copied(..))
    }

    /// The buffer they are in and where, but for the heap view's.
    fn buffer(&self) -> Option<(&ID3D12Resource, u64)> {
        match self {
            Self::InHeap(_) => None,
            Self::At(buffer, offset, _) | Self::Copied(buffer, offset) => Some((buffer, *offset)),
        }
    }
}

/// Tracks `(list_id, copy_ptr)` so repeated fed-heap holds on the same list
/// and copy collapse to a single `Shadow::refresh` call in release builds.
#[cfg(any(test, not(feature = "diagnostics")))]
#[inline]
fn should_hold_fed(fed_held: &mut (u64, usize), list_id: u64, copy_ptr: usize) -> bool {
    let key = (list_id, copy_ptr);
    if *fed_held == key {
        false
    } else {
        *fed_held = key;
        true
    }
}

fn hold_fed_once(
    fed_held: &mut (u64, usize),
    list: &HostList,
    copy: &std::sync::Arc<crate::shadow::Shadow>,
    address: u64,
    len: u64,
    who: Who,
) {
    #[cfg(feature = "diagnostics")]
    {
        let _ = fed_held;
        copy.refresh(list, address, len, Ask::sized(who, len));
    }
    #[cfg(not(feature = "diagnostics"))]
    {
        if should_hold_fed(fed_held, list.id(), std::sync::Arc::as_ptr(copy) as usize) {
            copy.refresh(list, address, len, Ask::sized(who, len));
        }
    }
}

/// Where a table's constant view of `size` bytes at `address` reads its
/// constants for a draw of `list`: in the heap view of `host`, the title's
/// graphics heap fed in the card's memory; the copy on the card where
/// flights write them; the host copy of memory the GPU owns (inside a
/// piece, off 256 bytes: the list's scratch memory, filled now from the
/// piece's system copy); else the list's scratch memory, filled
/// when it is submitted (none without scratch memory).
fn table_constants(
    list: &HostList,
    host: &crate::descriptor::host::HostHeap,
    memo: &mut Memo,
    fed_held: &mut (u64, usize),
    address: u64,
    size: u32,
) -> Option<Constants> {
    #[cfg(feature = "diagnostics")]
    use crate::descriptor::host::drawstat;
    // Fed in the card's memory (`crate::heapfeed`): read where it is, at its
    // offset in the heap view. Its bytes are complete before the list is
    // closed (announced before, and the list's submission goes behind their
    // copies). The ask for its refresh moves no bytes: the submission reads
    // it as the list's read of that memory.
    if crate::heapfeed::holds(address, u64::from(size))
        && let Some(shadow) = memo.find_ref(address, u64::from(size), Asker::Constants)
        && shadow.fed()
    {
        if let Some(units) = host.heap_view(address, size) {
            hold_fed_once(fed_held, list, shadow, address, u64::from(size), Who::TableCbv);
            crate::host::constants_in_place();
            #[cfg(feature = "diagnostics")]
            drawstat::add(drawstat::CONSTANTS_OFF_256, u64::from(!address.is_multiple_of(256)));
            return Some(Constants::InHeap(units));
        }
        // No heap view: on 256 bytes with the view's room, bound in the card
        // buffer where it is, as a root view is; else filled from title
        // memory below.
        if shadow.room(address) >= u64::from(size).next_multiple_of(256)
            && let Some(offset) = shadow.offset_in(address).filter(|at| at.is_multiple_of(256))
        {
            hold_fed_once(fed_held, list, shadow, address, u64::from(size), Who::TableCbv);
            return Some(Constants::At(shadow.buffer.clone(), offset, true));
        }
        #[cfg(feature = "diagnostics")]
        drawstat::add(drawstat::CONSTANTS_NOT_VIEWED, 1);
    }
    // Memory whose bytes are in a buffer on the card (what flights' shaders
    // write, or memory the GPU owns): read there. On 256 bytes with the
    // view's room they are read where they are, as the console reads them
    // and as a root view is (`root_view`): the title's barriers order the
    // read behind the write. Elsewhere the bytes are copied on the card
    // into the list's constants buffer, a copy between two transitions
    // behind a wait for every earlier store; or, inside a piece no program
    // writes, read on the CPU from its system copy.
    let on_card = |shadow: &std::sync::Arc<crate::shadow::Shadow>, which: usize| {
        shadow.refresh(list, address, u64::from(size), Ask::sized(Who::TableCbv, u64::from(size)));
        let gpu = shadow.gpu(address);
        let reason = if !gpu.is_multiple_of(256) {
            if address.is_multiple_of(256) {
                crate::host::CARD_CONSTANTS[7].fetch_add(1, Ordering::Relaxed);
            }
            // Inside a piece: its system copy's bytes, read on the CPU with
            // no copy on the card where no program writes the piece
            // ([`piece_constants`]).
            if shadow.pieces_buffer() {
                crate::host::CARD_CONSTANTS[8].fetch_add(1, Ordering::Relaxed);
                if let Some(at) = piece_constants(list, address, size) {
                    crate::host::CARD_CONSTANTS[9].fetch_add(1, Ordering::Relaxed);
                    return Some(at);
                }
            }
            crate::host::CARD_CONSTANTS[which + 1].fetch_add(1, Ordering::Relaxed);
            "not on 256 bytes of the host buffer"
        } else if shadow.room(address) < u64::from(size).next_multiple_of(256) {
            crate::host::CARD_CONSTANTS[which + 2].fetch_add(1, Ordering::Relaxed);
            crate::host::ROOM_SHORT.fetch_add(1, Ordering::Relaxed);
            "no room for the view in the host buffer"
        } else if let Some(offset) = shadow.offset_in(address).filter(|at| at.is_multiple_of(256)) {
            crate::host::CARD_CONSTANTS[which].fetch_add(1, Ordering::Relaxed);
            return Some(Constants::At(shadow.buffer.clone(), offset, true));
        } else {
            "not on 256 bytes of the host buffer's own bytes"
        };
        // The first copies in each 64 KiB of title memory, named: what the
        // title keeps there says what would let the view be bound.
        thread_local! {
            static RECENT: [std::cell::Cell<Option<u64>>; 32] = const { [const { std::cell::Cell::new(None) }; 32] };
        }
        static NAMED_FULL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        static NAMED: std::sync::Mutex<Vec<u64>> = std::sync::Mutex::new(Vec::new());
        let key = address >> 16;
        if !NAMED_FULL.load(Ordering::Relaxed)
            && RECENT.with(|recent| {
                let idx = (key.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 59) as usize;
                recent[idx].replace(Some(key)) != Some(key)
            })
        {
            let first = {
                let mut named = NAMED.lock().unwrap_or_else(|e| e.into_inner());
                let first = named.len() < 32 && !named.contains(&key);
                if first {
                    named.push(key);
                    if named.len() == 32 {
                        NAMED_FULL.store(true, Ordering::Relaxed);
                    }
                }
                first
            };
            if first {
                let (start, len) = shadow.span();
                tracing::debug!(
                    "constant view: copied on the card ({reason}): title {address:#x}, {size} bytes, {:#x} bytes into \
                     the copy of {start:#x}+{len:#x}",
                    address - start,
                );
            }
        }
        crate::cardzones::copied(|| crate::cardzones::CopyWhy {
            list: list.id(),
            address,
            size,
            low: (gpu % 256) as u32,
            short: u64::from(size).next_multiple_of(256).saturating_sub(shadow.room(address)),
            short_of_size: shadow.room(address) < u64::from(size),
            flights: which == 0,
            piece: shadow.pieces_buffer(),
            object: shadow.object().is_some(),
            copy: shadow.span(),
        });
        list.card_constants_at(shadow, address, u64::from(size)).map(|(buffer, at)| Constants::Copied(buffer, at))
    };
    if crate::host::late()
        && crate::host::flights_write(address as usize, address as usize + size as usize)
        && let Some(shadow) = memo.find_ref(address, u64::from(size), Asker::Constants)
        && !shadow.writes_stay()
        && crate::host::flights_write_only(shadow, address as usize, address as usize + size as usize)
        && let Some(at) = on_card(shadow, 0)
    {
        return Some(at);
    }
    if (crate::regions::owned(address as usize, size as usize) || crate::pieces::holds(address, u64::from(size)))
        && let Some(shadow) = memo.find_ref(address, u64::from(size), Asker::Constants)
        && shadow.owned()
        && let Some(at) = on_card(shadow, 3)
    {
        return Some(at);
    }
    if crate::regions::touches_owned(address as usize, size as usize) {
        crate::regions::refused(crate::regions::Refused::Constants, address as usize, size as usize);
    }
    let (buffer, offset, _, to) = list.scratch_view(u64::from(size))?;
    list.defer_fill(to, address as *const u8, size as usize, crate::host::StepFrom::FillTable);
    #[cfg(feature = "diagnostics")]
    drawstat::add(drawstat::CONSTANTS_FILLED, 1);
    Some(Constants::At(buffer.to_owned(), offset, false))
}

/// Diagnostics: the hash of the program of `pipeline` translated as `t`.
#[cfg(feature = "diagnostics")]
fn program_of(pipeline: usize, t: &crate::pipeline::Translated) -> String {
    crate::pipeline::host_pipeline(pipeline as This)
        .and_then(|p| p.stages.iter().find(|s| std::ptr::eq(s.translated(), t)).map(|s| s.shader.hash.to_string()))
        .unwrap_or_else(|| "?".to_owned())
}

/// Draws recorded on the host GPU since the last frame line.
static DRAWN: AtomicU64 = AtomicU64::new(0);

/// Draws run on the host so far.
pub(crate) fn drawn() -> u64 {
    DRAWN.load(Ordering::Relaxed)
}

/// The draws traced since the last present (diagnostics builds, with
/// debug logging for this module): logged when the frame comes out black.
#[cfg(feature = "diagnostics")]
static FRAME: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// The draws traced since the last call.
#[cfg(feature = "diagnostics")]
pub(crate) fn take_frame() -> Vec<String> {
    std::mem::take(&mut *FRAME.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Draws, mesh dispatches and dispatches recorded but not run on the host
/// (no host pipeline) since the last call.
pub(crate) fn take_dropped() -> u64 {
    DROPPED.swap(0, Ordering::Relaxed)
}

/// Draws and dispatches dropped since the last [`take_dropped`].
pub(crate) fn dropped_now() -> u64 {
    DROPPED.load(Ordering::Relaxed)
}
/// A root SRV's dynamic slot in a list, and the host copy it shows.
type RootSlot = (u32, Option<std::sync::Arc<crate::shadow::Shadow>>);

/// Buffer views of the heap whose slot showed another host buffer than
/// the copy the pass brought up to date for them, since the start
/// (diagnostics; for the memory line). It stays 0 while the pass and the
/// slots agree.
#[cfg(feature = "diagnostics")]
pub(crate) static HEAP_VIEWS_ELSEWHERE: AtomicU64 = AtomicU64::new(0);
/// Draws that recorded their vertex buffers or index buffer on the host
/// list, and draws that found both as recorded ([`State::input_buffers`]).
#[cfg(feature = "diagnostics")]
static INPUT_SETS: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

/// The diagnostics report's line of [`INPUT_SETS`].
#[cfg(feature = "diagnostics")]
pub(crate) fn input_report(frames: f64) {
    let n = |k: usize| INPUT_SETS[k].swap(0, Ordering::Relaxed) as f64 / frames;
    tracing::debug!(
        "vertex and index buffers per frame: draws that recorded them on their host list {:.0}, draws that found them as \
         recorded {:.0}",
        n(0),
        n(1)
    );
}
/// Passes over the view heap's buffer views for shaders that pick them by
/// index ([`State::heap_buffers`]), and the microseconds they took.
pub(crate) static HEAP_BUFFER_PASSES: AtomicU64 = AtomicU64::new(0);
pub(crate) static HEAP_BUFFER_MICROS: AtomicU64 = AtomicU64::new(0);
/// Buffer views the pass looked at, and the host copies it refreshed.
pub(crate) static HEAP_PASS_VIEWS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
/// Of the views looked at, by what named them: the slot was written; a
/// release ended its view; the host copies of its memory changed; a pass
/// over every slot (a heap's first, or after more releases or changes than
/// their logs keep); in a diagnostics build, the sweep's share
/// (`SWEEP_PASSES`).
pub(crate) static HEAP_PASS_WHY: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
/// What the sweep's looks found that none of the events had named
/// ([`Picks::unheard`]): a view that had ended; a view whose memory has no
/// copy any more; a copy where there was none; another copy; another range
/// of the same copy. While these stay 0 the events name every slot whose
/// answer changes, and the sweep finds nothing.
#[cfg(feature = "diagnostics")]
pub(crate) static HEAP_SWEEP_FOUND: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
/// Passes in which the sweep comes round to every buffer view of the heap
/// once.
#[cfg(feature = "diagnostics")]
const SWEEP_PASSES: usize = 16;

/// What the pass over the buffer views shaders pick by index
/// ([`State::heap_buffers`]) keeps of a title slot from pass to pass.
/// (`S` is the copy; tests put something of their own there.)
struct Picked<S = crate::shadow::Shadow> {
    /// The host copy the slot's view reads and the range `[from, to)` it
    /// reads there; none while its memory has no copy.
    copy: Option<(std::sync::Arc<S>, u64, u64)>,
    /// The title memory whose host copies decide `copy`
    /// (`descriptor::host::buffer_copy_watched`).
    watch: (u64, u64),
    /// The view table's entry the slot's record names, if it names one.
    entry: Option<u32>,
}

/// The pass's slots of one host heap, with what names the ones to look at
/// again: a release by the entry of the view it ends, a change of host
/// copies by the memory it is told for.
struct Picks<S = crate::shadow::Shadow> {
    passes: u64,
    /// The counts of copy changes (`descriptor::stage::seq`) and of ended
    /// views (`descriptor::ended_count`) the last pass began at.
    seq: u64,
    ended: u64,
    /// Where the sweep's next share begins.
    #[cfg(feature = "diagnostics")]
    cursor: u32,
    slots: crate::host::FastMap<u32, Picked<S>>,
    /// (entry, slot) of the slots whose record names a table entry.
    by_entry: std::collections::BTreeSet<(u32, u32)>,
    /// The slots of each watched range.
    by_watch: crate::host::FastMap<(u64, u64), std::collections::BTreeSet<u32>>,
    /// Spatial bucket index (1 MiB buckets) of active keys in `by_watch` with
    /// `end - start <= WATCH_LARGE`, so per-frame `heap_buffers` change checks
    /// visit only buckets overlapping `changes` instead of scanning all tens of
    /// thousands of watched ranges.
    by_bucket: std::collections::BTreeMap<u64, crate::host::FastSet<(u64, u64)>>,
    /// Active keys in `by_watch` with `end - start > WATCH_LARGE` (typically a
    /// tiny handful such as the graphics heap).
    large_watches: crate::host::FastSet<(u64, u64)>,
    /// Reusable scratch set for deduplicating watched ranges visited across
    /// multiple buckets or disjoint `changes` intervals in [`Picks::slots_meeting`],
    /// avoiding fresh per-pass heap allocations.
    seen_watches: crate::host::FastSet<(u64, u64)>,
    /// Per host copy that slots' views read (by the copy's address): what
    /// they read of it ([`Span`]). Kept as slots are taken and put: a pass
    /// refreshes each copy over the span its views cover, and working the
    /// spans out from every slot at every pass was most of the pass (some
    /// 80,000 slots for 6,400 copies, each hashed into a map made anew).
    spans: crate::host::FastMap<usize, Span<S>>,
    /// The slots whose view reads a copy.
    views: u32,
    /// `spans` as the pass hands them on ([`Picks::publish`]). Adding or
    /// removing a copy or moving an outer endpoint clears the cache immediately
    /// so removed `Arc<Shadow>` references are released (#4726); a pass already
    /// using the old snapshot owns its own clone.
    published: Option<PublishedSpans>,
}

/// Per host copy of [`Picks`], the span its picked views cover: those whose
/// card buffer is the layer's as one batch for the list to hold, the others
/// to refresh one by one.
#[derive(Clone)]
struct PublishedSpans {
    owned: std::sync::Arc<crate::host::OwnedBatch>,
    unowned: std::sync::Arc<[(std::sync::Arc<crate::shadow::Shadow>, u64, u64)]>,
}

// (Not derived: that would ask it of `S`.)
impl<S> Default for Picks<S> {
    fn default() -> Self {
        Picks {
            passes: 0,
            seq: 0,
            ended: 0,
            #[cfg(feature = "diagnostics")]
            cursor: 0,
            slots: Default::default(),
            by_entry: Default::default(),
            by_watch: Default::default(),
            by_bucket: Default::default(),
            large_watches: Default::default(),
            seen_watches: Default::default(),
            spans: Default::default(),
            views: 0,
            published: None,
        }
    }
}

impl<S> Picked<S> {
    /// Whether `other` is what `self` keeps: the same watch, entry, and copy
    /// over the same range.
    fn same(&self, other: &Picked<S>) -> bool {
        self.watch == other.watch
            && self.entry == other.entry
            && match (&self.copy, &other.copy) {
                (None, None) => true,
                (Some((a, a_from, a_to)), Some((b, b_from, b_to))) => {
                    std::sync::Arc::ptr_eq(a, b) && (a_from, a_to) == (b_from, b_to)
                }
                _ => false,
            }
    }
}

impl<S> Span<S> {
    /// The span the views cover: lowest beginning, highest end.
    fn outer(&self) -> Option<(u64, u64)> {
        Some((*self.from.keys().next()?, *self.to.keys().next_back()?))
    }
}

/// One view fewer begins (or ends) at `at`.
fn one_fewer(ends: &mut std::collections::BTreeMap<u64, u32>, at: u64) {
    if let Some(n) = ends.get_mut(&at) {
        *n -= 1;
        if *n == 0 {
            ends.remove(&at);
        }
    }
}

/// The views of [`Picks`]' slots that read one host copy: where they begin
/// and end in title memory, each with the number of views there. The span
/// they cover is from the lowest beginning to the highest end.
struct Span<S = crate::shadow::Shadow> {
    shadow: std::sync::Arc<S>,
    from: std::collections::BTreeMap<u64, u32>,
    to: std::collections::BTreeMap<u64, u32>,
}

/// Of a dispatch that observes a ray pass's materials (`State::observe_rt_materials`),
/// by its shader: where the records' view lies in its table, the kind of pass,
/// and where the scenes lie.
fn rt_material_pass_slots(hash: &str) -> Option<(u32, crate::rt_omm_bake::RtPassKind, &'static [u32])> {
    use crate::rt_omm_bake::RtPassKind;
    match hash {
        "08e50a381bf0a55d" | "41d9434155880e8a" => Some((144, RtPassKind::Reflection, &[32])),
        "0fa0a1fcb90a8d21" => Some((144, RtPassKind::Reflection, &[24])),
        "381ef16494cc782d" => Some((144, RtPassKind::Reflection, &[16, 24])),
        "6d7fe7745ab9c6d8" | "8e5d070d8d4793ea" => Some((144, RtPassKind::Reflection, &[8, 32])),
        "07c93bfb77fecebb"
        | "0e64f14fae060d04"
        | "002e93a6cc2aa355"
        | "96ccb14ef981fd85"
        | "dbdbf36298727135" => Some((160, RtPassKind::Shadow, &[24])),
        _ => None,
    }
}

/// Whether what the layer does for a call with `p` goes by the order of the
/// lists in the frame, so that a list translated beside one opened before it
/// stands for that one first (`crate::list::in_order`):
/// - the frame's pass over the buffers shaders pick by an index brings them up
///   to date for the list that makes it and those run after it;
/// - the first look of a frame at a ray pass's materials decides which list has
///   the copy they are read back by, if the card writes them (`gpu_written`:
///   whether it writes those whose view lies so far into its table). Those the
///   processor writes are read at once and nothing is recorded: what is made of
///   them is put by (`State::observe_rt_materials`), and no list stands;
/// - a draw whose opacity source is found by which buffer compute wrote last
///   reads what the lists before noted;
/// - what is taken of the title's reflection rays goes by which of its programs
///   came before (`crate::rrrays::after`), only where that is asked for.
fn goes_by_order(p: &HostPipeline, compute: bool, gpu_written: impl FnOnce(u32) -> bool) -> Option<crate::list::Why> {
    use crate::list::Why;
    use crate::rt_omm_bake;
    if p.stages.iter().any(|s| s.translated().host.root_srvs.contains(&larp_shader::emit::SLOT_STRIDES))
        && HeapPass::to_come(&HEAP_CLAIMED, &HEAP_RECENT, crate::list::frame_of_call())
    {
        return Some(Why::Buffers);
    }
    if compute && crate::rrrays::on() && p.stages.first().is_some_and(|s| crate::rrrays::step(&s.shader.hash).is_some()) {
        return Some(Why::Rays);
    }
    if !rt_omm_bake::active() {
        return None;
    }
    if compute {
        let pass = || p.stages.iter().find_map(|s| rt_material_pass_slots(s.shader.hash.as_str()));
        (rt_omm_bake::has_non_opaque_rehyd_blases() && pass().is_some_and(|(records, ..)| gpu_written(records)))
            .then_some(Why::Materials)
    } else {
        (crate::perf_flags::rt_omm_stream_hdr()
            && p.omm_hook.as_ref().and_then(|b| b.geom_meta.as_ref()).is_some_and(|m| !m.stream_headers.is_empty()))
        .then_some(Why::Written)
    }
}

/// Monotonic per-frame gate for [`State::heap_buffers`]: `0` means no pass has
/// been claimed yet and `frame + 1` stamps `frame`, so out-of-order recorder
/// arrivals (`11, 10, 11`) cannot regress the gate and re-admit a frame.
///
/// The winning recorder claims `frame` atomically before acquiring `WHOLE_PASS`,
/// so same-frame sibling recording threads return immediately instead of stalling
/// on `WHOLE_PASS` while the pass sweeps descriptors and queues refreshes (#5664).
struct HeapPass<'a> {
    completed: &'a AtomicU64,
    stamp: u64,
    /// For a list of an earlier frame, after a newer frame's pass.
    late: bool,
    _lock: std::sync::MutexGuard<'a, ()>,
}

/// The frames whose pass was claimed lately, each at its number modulo the
/// length ([`HeapPass::begin`]).
type Recent = [AtomicU64; 8];

/// Of [`State::heap_buffers`].
static HEAP_CLAIMED: AtomicU64 = AtomicU64::new(0);
static HEAP_RECENT: Recent = [const { AtomicU64::new(0) }; 8];

impl<'a> HeapPass<'a> {
    /// `frame`: the one the asking list was opened in. A list written down
    /// may be translated when the next frame has begun: it must not take that
    /// frame's pass, whose lists are still to write what it would make ready.
    /// If the newer frame has had its pass already, one for the older frame,
    /// if it had none, is made beside it (`late`).
    fn begin(
        claimed: &AtomicU64,
        completed: &'a AtomicU64,
        recent: &Recent,
        lock: &'a std::sync::Mutex<()>,
        frame: u64,
    ) -> Option<Self> {
        let stamp = frame.saturating_add(1);
        let mine = &recent[(stamp % recent.len() as u64) as usize];
        if claimed.load(Ordering::Acquire) > stamp {
            if mine.load(Ordering::Acquire) >= stamp || mine.fetch_max(stamp, Ordering::AcqRel) >= stamp {
                return None;
            }
            let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            return Some(Self { completed, stamp, late: true, _lock: guard });
        }
        if claimed.load(Ordering::Acquire) >= stamp {
            return None;
        }
        if claimed.fetch_max(stamp, Ordering::AcqRel) >= stamp {
            return None;
        }
        mine.fetch_max(stamp, Ordering::AcqRel);
        let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        (completed.load(Ordering::Relaxed) < stamp).then_some(Self { completed, stamp, late: false, _lock: guard })
    }

    /// Whether [`Self::begin`] would give one for `frame` now.
    fn to_come(claimed: &AtomicU64, recent: &Recent, frame: u64) -> bool {
        let stamp = frame.saturating_add(1);
        let claimed = claimed.load(Ordering::Acquire);
        claimed < stamp || claimed > stamp && recent[(stamp % recent.len() as u64) as usize].load(Ordering::Acquire) < stamp
    }

    fn finish(self) {
        self.completed.fetch_max(self.stamp, Ordering::Release);
    }
}

/// Per host view heap: what each slot's buffer view reads, kept from pass to
/// pass ([`Picks`]). A heap's entry is dropped with the heap
/// ([`forget_heap`]). Without that, entries for destroyed heaps outlive them
/// for the run, and a recycled `HostHeap` address would reuse stale passes,
/// slots, spans and copies — the stale state is the worse half of the bug.
static HEAP_PICKS: std::sync::Mutex<Option<std::collections::HashMap<usize, Picks>>> =
    std::sync::Mutex::new(None);

/// Drops the per-heap buffer-view cache when a title descriptor heap's
/// `HostHeap` is destroyed (`crate::descriptor::Heap::drop`).
pub(crate) fn forget_heap(host: &crate::descriptor::host::HostHeap) {
    forget_heap_at(std::ptr::from_ref(host) as usize);
}

/// [`forget_heap`] by the address `heap_buffers` keys `Picks` by.
fn forget_heap_at(host_ptr: usize) {
    // Take the entry out under the lock and drop it after: a large view
    // heap's `Picks` holds tens of thousands of entries and `Arc<Shadow>`s,
    // and every recording thread passes through this mutex.
    let gone = HEAP_PICKS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_mut()
        .and_then(|kept| kept.remove(&host_ptr));
    drop(gone);
}

/// Bucket granularity (1 MiB) and large-range threshold (4 MiB) for `Picks::by_bucket`.
const WATCH_BUCKET_SHIFT: u32 = 20;
const WATCH_LARGE: u64 = 4 << WATCH_BUCKET_SHIFT;

impl<S> Picks<S> {
    fn index_watch(&mut self, watch: (u64, u64)) {
        let (start, end) = watch;
        if end <= start {
            return;
        }
        if end - start > WATCH_LARGE {
            self.large_watches.insert(watch);
        } else {
            let b0 = start >> WATCH_BUCKET_SHIFT;
            let b1 = (end - 1) >> WATCH_BUCKET_SHIFT;
            for b in b0..=b1 {
                self.by_bucket.entry(b).or_default().insert(watch);
            }
        }
    }

    fn unindex_watch(&mut self, watch: (u64, u64)) {
        let (start, end) = watch;
        if end <= start {
            return;
        }
        if end - start > WATCH_LARGE {
            self.large_watches.remove(&watch);
        } else {
            let b0 = start >> WATCH_BUCKET_SHIFT;
            let b1 = (end - 1) >> WATCH_BUCKET_SHIFT;
            for b in b0..=b1 {
                let empty = if let Some(set) = self.by_bucket.get_mut(&b) {
                    set.remove(&watch);
                    set.is_empty()
                } else {
                    false
                };
                if empty {
                    self.by_bucket.remove(&b);
                }
            }
        }
    }

    /// Appends every slot whose watched range meets any range in `changes`
    /// (which must be sorted and disjoint, as returned by [`joined`]),
    /// visiting each matching watched range at most once (matching the prior
    /// linear scan so `out` and `why[2]` are never inflated by multi-bucket or
    /// multi-change duplicates).
    fn slots_meeting(&mut self, changes: &[(u64, u64)], out: &mut Vec<u32>) {
        if changes.is_empty() || self.by_watch.is_empty() {
            return;
        }
        for &watch in &self.large_watches {
            if meets(changes, watch)
                && let Some(at) = self.by_watch.get(&watch)
            {
                out.extend(at.iter().copied());
            }
        }
        if self.by_bucket.is_empty() {
            return;
        }
        // Single-range, single-bucket fast path: `by_bucket[b0]` is a set and
        // is disjoint from `large_watches`, so every matching watch is already
        // visited at most once without touching `seen_watches`.
        if let &[(c_start, c_end)] = changes {
            if c_end <= c_start {
                return;
            }
            let b0 = c_start >> WATCH_BUCKET_SHIFT;
            let b1 = (c_end - 1) >> WATCH_BUCKET_SHIFT;
            if b0 == b1 {
                if let Some(set) = self.by_bucket.get(&b0) {
                    for &watch in set {
                        if watch.0 < c_end
                            && watch.1 > c_start
                            && let Some(at) = self.by_watch.get(&watch)
                        {
                            out.extend(at.iter().copied());
                        }
                    }
                }
                return;
            }
        }
        self.seen_watches.clear();
        for &(c_start, c_end) in changes {
            if c_end <= c_start {
                continue;
            }
            let b0 = c_start >> WATCH_BUCKET_SHIFT;
            let b1 = (c_end - 1) >> WATCH_BUCKET_SHIFT;
            if b0 == b1 {
                if let Some(set) = self.by_bucket.get(&b0) {
                    for &watch in set {
                        if watch.0 < c_end
                            && watch.1 > c_start
                            && self.seen_watches.insert(watch)
                            && let Some(at) = self.by_watch.get(&watch)
                        {
                            out.extend(at.iter().copied());
                        }
                    }
                }
            } else {
                for (_, set) in self.by_bucket.range(b0..=b1) {
                    for &watch in set {
                        if watch.0 < c_end
                            && watch.1 > c_start
                            && self.seen_watches.insert(watch)
                            && let Some(at) = self.by_watch.get(&watch)
                        {
                            out.extend(at.iter().copied());
                        }
                    }
                }
            }
        }
    }

    fn take(&mut self, slot: u32) -> Option<Picked<S>> {
        let was = self.slots.remove(&slot)?;
        if let Some(entry) = was.entry {
            self.by_entry.remove(&(entry, slot));
        }
        if let Some(copy) = &was.copy {
            self.leave_copy(copy);
        }
        self.leave_watch(slot, was.watch);
        Some(was)
    }

    /// A view fewer reads `copy`.
    fn leave_copy(&mut self, (shadow, from, to): &(std::sync::Arc<S>, u64, u64)) {
        let key = std::sync::Arc::as_ptr(shadow) as usize;
        if let Some(span) = self.spans.get_mut(&key) {
            let outer = span.outer();
            one_fewer(&mut span.from, *from);
            one_fewer(&mut span.to, *to);
            if span.from.is_empty() {
                self.spans.remove(&key);
                self.published = None;
            } else if span.outer() != outer {
                self.published = None;
            }
            self.views -= 1;
        }
    }

    /// `slot` watches `watch` no more.
    fn leave_watch(&mut self, slot: u32, watch: (u64, u64)) {
        let emptied = if let Some(at) = self.by_watch.get_mut(&watch) {
            at.remove(&slot);
            if at.is_empty() {
                self.by_watch.remove(&watch);
                true
            } else {
                false
            }
        } else {
            false
        };
        if emptied {
            self.unindex_watch(watch);
        }
    }

    fn put(&mut self, slot: u32, picked: Picked<S>) {
        if let Some(entry) = picked.entry {
            self.by_entry.insert((entry, slot));
        }
        if let Some(copy) = &picked.copy {
            self.join_copy(copy);
        }
        self.join_watch(slot, picked.watch);
        self.slots.insert(slot, picked);
    }

    /// One view more reads `copy`.
    fn join_copy(&mut self, (shadow, from, to): &(std::sync::Arc<S>, u64, u64)) {
        {
            let span = self.spans.entry(std::sync::Arc::as_ptr(shadow) as usize).or_insert_with(|| Span {
                shadow: shadow.clone(),
                from: Default::default(),
                to: Default::default(),
            });
            let outer = span.outer();
            *span.from.entry(*from).or_default() += 1;
            *span.to.entry(*to).or_default() += 1;
            if span.outer() != outer {
                self.published = None;
            }
            self.views += 1;
        }
    }

    /// `slot` watches `watch` from here on.
    fn join_watch(&mut self, slot: u32, watch: (u64, u64)) {
        let is_new = match self.by_watch.entry(watch) {
            std::collections::hash_map::Entry::Occupied(mut o) => {
                o.get_mut().insert(slot);
                false
            }
            std::collections::hash_map::Entry::Vacant(v) => {
                let mut set = std::collections::BTreeSet::new();
                set.insert(slot);
                v.insert(set);
                true
            }
        };
        if is_new {
            self.index_watch(watch);
        }
    }

    /// [`Picks::update`] that touches only what differs: a slot mostly shows
    /// another part of the same copy, or another copy, and the other tables
    /// keep it as it is. (`Win::PicksInPlace`. The idea: tequila, GPL-3.0.)
    /// What is kept in the end is the same; `published` is also let stand
    /// where the slot was a copy's only one and comes back to the same span,
    /// which `take` and `put` make anew.
    fn update_in_place(&mut self, slot: u32, now: Option<Picked<S>>) {
        let Some(now) = now else {
            self.take(slot);
            return;
        };
        let Some(kept) = self.slots.get_mut(&slot) else {
            self.put(slot, now);
            return;
        };
        if kept.same(&now) {
            return;
        }
        let (watch, entry) = (now.watch, now.entry);
        // (The copy's ends, read before `now` is moved in; the other copy is
        // let go at the end, when nothing here is half changed.)
        let same_copy = match (&kept.copy, &now.copy) {
            (Some((a, _, _)), Some((b, from, to))) if std::sync::Arc::ptr_eq(a, b) => Some((*from, *to)),
            _ => None,
        };
        let joined = if same_copy.is_none() { now.copy.clone() } else { None };
        let was = std::mem::replace(kept, now);
        if was.entry != entry {
            if let Some(entry) = was.entry {
                self.by_entry.remove(&(entry, slot));
            }
            if let Some(entry) = entry {
                self.by_entry.insert((entry, slot));
            }
        }
        if let (Some((from, to)), Some((shadow, was_from, was_to))) = (same_copy, &was.copy) {
            if let Some(span) = self.spans.get_mut(&(std::sync::Arc::as_ptr(shadow) as usize)) {
                let outer = span.outer();
                for (ends, was, now) in [(&mut span.from, *was_from, from), (&mut span.to, *was_to, to)] {
                    if was != now {
                        *ends.entry(now).or_default() += 1;
                        one_fewer(ends, was);
                    }
                }
                if span.outer() != outer {
                    self.published = None;
                }
            }
        } else {
            if let Some(copy) = &was.copy {
                self.leave_copy(copy);
            }
            if let Some(copy) = &joined {
                self.join_copy(copy);
            }
        }
        if was.watch != watch {
            self.leave_watch(slot, was.watch);
            self.join_watch(slot, watch);
        }
    }

    /// The slot is `now` (none: no view that reads anything): what is kept
    /// of it changes only if `now` differs.
    fn update(&mut self, slot: u32, now: Option<Picked<S>>) {
        match (self.slots.get(&slot), &now) {
            (None, None) => return,
            (Some(was), Some(now)) if was.same(now) => return,
            _ => {}
        }
        self.take(slot);
        if let Some(now) = now {
            self.put(slot, now);
        }
    }
}

impl Picks {
    /// `spans` as the pass hands them on, made again only if they changed.
    fn publish(&mut self) -> PublishedSpans {
        self.published
            .get_or_insert_with(|| {
                let (owned, unowned): (Vec<_>, Vec<_>) = self
                    .spans
                    .values()
                    .filter_map(|span| {
                        let (from, to) = span.outer()?;
                        Some((span.shadow.clone(), from, to))
                    })
                    .partition(|(shadow, _, _)| shadow.only_held());
                PublishedSpans { owned: crate::host::OwnedBatch::new(owned), unowned: unowned.into() }
            })
            .clone()
    }

    /// What a look at a slot no event named found changed, as an index of
    /// [`HEAP_SWEEP_FOUND`]: `before` and `now` what was kept of the slot
    /// and what is, `alive` whether its record names a view now.
    #[cfg(feature = "diagnostics")]
    fn unheard(before: Option<&Picked>, alive: bool, now: Option<&Picked>) -> Option<usize> {
        let had = before.and_then(|p| p.copy.as_ref());
        let has = now.and_then(|p| p.copy.as_ref());
        match (had, has) {
            (_, None) if before.is_some() && !alive => Some(0),
            (Some(_), None) => Some(1),
            (None, Some(_)) => Some(2),
            (Some(a), Some(b)) if !std::sync::Arc::ptr_eq(&a.0, &b.0) => Some(3),
            (Some(a), Some(b)) if (a.1, a.2) != (b.1, b.2) => Some(4),
            _ => None,
        }
    }
}

/// `ranges` in order, those that meet joined.
fn joined(mut ranges: Vec<(u64, u64)>) -> Vec<(u64, u64)> {
    ranges.sort_unstable();
    let mut write = 0;
    for read in 0..ranges.len() {
        let (start, end) = ranges[read];
        if write > 0 && start <= ranges[write - 1].1 {
            ranges[write - 1].1 = ranges[write - 1].1.max(end);
        } else {
            ranges[write] = (start, end);
            write += 1;
        }
    }
    ranges.truncate(write);
    ranges
}

#[cfg(test)]
mod joined_in_place_tests {
    use super::joined;

    #[test]
    fn joins_overlapping_adjacent_and_nested_ranges_in_place() {
        let mut ranges = Vec::with_capacity(16);
        ranges.extend([
            (20, 30),
            (10, 20),
            (12, 15),
            (35, 40),
            (35, 38),
            (50, 60),
        ]);
        let capacity = ranges.capacity();

        let joined = joined(ranges);

        assert_eq!(joined, [(10, 30), (35, 40), (50, 60)]);
        assert_eq!(joined.capacity(), capacity);
    }

    #[test]
    fn joins_empty_ranges_without_allocating() {
        let ranges = Vec::new();
        let joined = joined(ranges);
        assert!(joined.is_empty());
    }
}

/// Whether one of the ranges of [`joined`] meets `[start, end)`.
fn meets(joined: &[(u64, u64)], (start, end): (u64, u64)) -> bool {
    // The first that ends past `start`: they are apart, so in order by
    // their ends too.
    let k = joined.partition_point(|r| r.1 <= start);
    joined.get(k).is_some_and(|r| r.0 < end)
}

static DROPPED: AtomicU64 = AtomicU64::new(0);

/// Marks the last traced draw as not run on the host.
#[cfg(feature = "diagnostics")]
fn dropped(pipeline: usize) {
    crate::pipeline::note_drop(pipeline as This);
    if let Some(last) = FRAME.lock().unwrap_or_else(|e| e.into_inner()).last_mut() {
        last.push_str(" DROPPED");
    }
}

/// Dispatches run on the host so far.
static DISPATCHED: AtomicU64 = AtomicU64::new(0);

pub(crate) fn dispatched() -> u64 {
    DISPATCHED.load(Ordering::Relaxed)
}

/// The host address of a root constant buffer view: its buffer's host
/// copy, or for a constant buffer not 256-byte aligned there (the console
/// needs 16) a copy in upload memory.
/// shortcut: a root view has no size; constant buffers are taken as 64 KiB
/// (cut at their buffer's end).
///
/// `size`: what the engine's setter stored for the view (0: nothing).
fn root_view(list: &HostList, memo: &mut Memo, address: u64, size: u64) -> Option<u64> {
    // A root view at a null address: a buffer of zeros, what a null view
    // reads, and no copy of the memory from 0 on.
    if crate::shadow::in_null_page(address) {
        return crate::shadow::zeros();
    }
    let shadow = memo.find_ref(address, 1, Asker::RootCbv)?;
    let len = shadow.left(address).min(1 << 16);
    let gpu = shadow.gpu(address);
    // Who asks: with the engine's size, it is what the reader may read.
    let ask = if size != 0 { Ask::sized(Who::RootCbv, size) } else { Ask::sizeless(Who::RootCbv) };
    if gpu % 256 == 0 {
        shadow.refresh(list, address, len, ask);
        return Some(gpu);
    }
    // Memory the GPU owns: from its host copy, on the card where the list
    // stands.
    if shadow.owned() {
        shadow.refresh(list, address, len, ask);
        if let Some(gpu) = list.card_constants(shadow, address, len) {
            crate::host::CARD_CONSTANTS[6].fetch_add(1, Ordering::Relaxed);
            return Some(gpu);
        }
        crate::regions::refused(crate::regions::Refused::Constants, address as usize, len as usize);
    }
    let (gpu, to) = list.scratch(len)?;
    list.defer_fill(to, address as *const u8, len as usize, crate::host::StepFrom::FillRoot);
    Some(gpu)
}

/// The user-data dword `USER_VIEW_BIAS` of the root view at `slot` of
/// `roots`: the bytes it begins past 16 in the host copy `find` gives for
/// its address (`State::root_uav`, `State::root_srv`), or in a block
/// of `blocks` the list handed out (on 16 bytes in title memory and in the
/// list's upload memory alike).
/// shortcut: found again here, not taken from the list's slot.
fn view_bias(
    roots: &[Root],
    blocks: &[UploadBlock],
    slot: u8,
    bias_of: impl FnOnce(u64) -> Option<u32>,
) -> u32 {
    let Some(&Root::View(address, _)) = roots.get(usize::from(slot)) else {
        return 0;
    };
    if blocks.iter().any(|b| b.start <= address && address - b.start < b.len) {
        return (address & 15) as u32;
    }
    bias_of(address).unwrap_or(0)
}

/// Brings a root shader resource view at `address` in `shadow` up to date
/// for a draw: with a `size` from the engine's setter (`crate::rootsize`)
/// that many bytes, copied whole at submission with nothing asked of the
/// guards (`Shadow::refresh_exact`); without one `len` bytes from there,
/// as root views always were. Counted either way (diagnostics).
fn refresh_root_srv(list: &HostList, shadow: &std::sync::Arc<crate::shadow::Shadow>, address: u64, size: u64, len: u64) {
    let left = shadow.left(address);
    if size != 0 {
        let len = size.min(left);
        #[cfg(feature = "diagnostics")]
        {
            crate::rootsize::used(false, address, size, len, left);
            crate::finals::view_bound(address as usize, len as usize);
        }
        shadow.refresh_exact(list, address, len, Ask::sized(Who::RootSrvSized, size));
        return;
    }
    #[cfg(feature = "diagnostics")]
    crate::rootsize::used(false, address, size, len, left);
    shadow.refresh(list, address, len, Ask::sizeless(Who::RootSrv));
}

/// Validates a root read GPU address (`Arg::Srv` or `Arg::Cbv`), falling back
/// to the process-lifetime zero buffer when unset (`None`). Rejects null
/// addresses and misaligned CBVs (D3D12 requires 256-byte CBV alignment) so a
/// draw/dispatch never inherits a stale root argument from an earlier command.
#[inline]
fn read_address(kind: Arg, gpu: Option<u64>, zeros: impl FnOnce() -> Option<u64>) -> Option<u64> {
    let gpu = gpu.or_else(zeros)?;
    (gpu != 0 && (kind == Arg::Srv || (kind == Arg::Cbv && gpu % 256 == 0))).then_some(gpu)
}

/// Binds host address `gpu` as the root SRV or CBV at `param`, or with `None`
/// the buffer of zeros (`crate::shadow::zeros`). Returns `false` if no valid
/// address can be bound.
fn root_read_at(
    sent: &mut Sent,
    list: &HostList,
    kind: Arg,
    gpu: Option<u64>,
    param: u32,
    compute: bool,
) -> bool {
    let Some(gpu) = read_address(kind, gpu, crate::shadow::zeros) else {
        return false;
    };
    // SAFETY: an open list; the address is in a buffer the list holds, or
    // in the buffer of zeros, which lives as long as the process.
    unsafe { sent.set(list, compute, param, kind, gpu) };
    true
}

/// Binds host address `gpu` as the root SRV at `param`, or with none the
/// buffer of zeros (`crate::shadow::zeros`): what a null view reads. False
/// if there is nothing to bind.
fn root_srv_at(sent: &mut Sent, list: &HostList, gpu: Option<u64>, param: u32, compute: bool) -> bool {
    root_read_at(sent, list, Arg::Srv, gpu, param, compute)
}

/// A kind of root argument a bind sends a host list ([`Sent`]).
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum Arg {
    Srv = 1,
    Cbv,
    Uav,
    Table,
    Constants,
}

const HAD_INLINE_WORDS: usize = 32;

/// One root parameter's argument as the host list has it.
struct Had {
    /// 0 while not known, else the [`Arg`].
    kind: u8,
    /// Number of valid words in `inline` (`u8::MAX` means `overflow` is active).
    inline_len: u8,
    /// A view's address or a table's handle.
    value: u64,
    /// Inline storage for blocks up to [`HAD_INLINE_WORDS`] dwords (zero heap traffic).
    inline: [u32; HAD_INLINE_WORDS],
    /// Fallback storage for larger constant blocks.
    overflow: Vec<u32>,
}

impl Default for Had {
    fn default() -> Self {
        Self {
            kind: 0,
            inline_len: 0,
            value: 0,
            inline: [0; HAD_INLINE_WORDS],
            overflow: Vec::new(),
        }
    }
}

impl Had {
    #[inline]
    fn words(&self) -> &[u32] {
        if self.inline_len == u8::MAX {
            self.overflow.as_slice()
        } else {
            &self.inline[..self.inline_len as usize]
        }
    }

    #[inline]
    fn set_words(&mut self, values: &[u32]) {
        if values.len() <= HAD_INLINE_WORDS {
            self.inline[..values.len()].copy_from_slice(values);
            self.inline_len = values.len() as u8;
            self.overflow.clear();
        } else {
            self.inline_len = u8::MAX;
            self.overflow.clear();
            self.overflow.extend_from_slice(values);
        }
    }

    #[inline]
    fn write_range(&mut self, range: std::ops::Range<usize>, values: &[u32]) {
        let changed = &values[range.clone()];
        if self.inline_len != u8::MAX && self.inline_len as usize == values.len() {
            self.inline[range].copy_from_slice(changed);
        } else if self.inline_len == u8::MAX && self.overflow.len() == values.len() {
            self.overflow[range].copy_from_slice(changed);
        } else {
            self.set_words(values);
        }
    }
}

const USER_DATA_STACK_DWORDS: usize = 64;

/// Backing storage for `State::bind`'s `user_data` dwords: stack-allocated up
/// to `USER_DATA_STACK_DWORDS`, falling back to `Scratch::values` above that
/// threshold to avoid heap traffic on the common path.
enum UserDataValues {
    Stack { buf: [u32; USER_DATA_STACK_DWORDS], len: usize },
    Heap(Vec<u32>),
}

impl UserDataValues {
    #[inline]
    fn take(dwords: usize, scratch: &mut Vec<u32>) -> Self {
        if dwords <= USER_DATA_STACK_DWORDS {
            Self::Stack { buf: [0; USER_DATA_STACK_DWORDS], len: dwords }
        } else {
            let mut v = std::mem::take(scratch);
            v.clear();
            v.resize(dwords, 0);
            Self::Heap(v)
        }
    }

    #[inline]
    fn as_mut_slice(&mut self) -> &mut [u32] {
        match self {
            Self::Stack { buf, len } => &mut buf[..*len],
            Self::Heap(v) => v.as_mut_slice(),
        }
    }

    #[inline]
    fn as_slice(&self) -> &[u32] {
        match self {
            Self::Stack { buf, len } => &buf[..*len],
            Self::Heap(v) => v.as_slice(),
        }
    }

    #[inline]
    fn put_back(self, scratch: &mut Vec<u32>) {
        if let Self::Heap(v) = self {
            *scratch = v;
        }
    }
}

/// The root arguments the host list has, by bind point (graphics, compute)
/// and root parameter, as the binds sent them under the root signature set
/// there ([`State::host_roots`]): a bind sends an argument only if it is
/// another than the list has. A list keeps its root arguments from draw to
/// draw while the root signature stays, and vkd3d-proton does not compare
/// them: every set marks its parameter dirty, and the next draw sends the
/// driver what is dirty (the constants, the tables' offsets, the root
/// descriptors), equal or not.
///
/// Known from the root signature's set on ([`Sent::begin`]). Whatever else
/// sets root arguments on the list, a pass of the layer's, sets its own
/// root signature for them, after which the next bind sets the pipeline's
/// again (`State::host_compute_lost`, `State::set_again`). A dword written
/// alone into a block of constants leaves the block not known
/// ([`Sent::forget`]).
#[derive(Default)]
struct Sent {
    /// Bit `param` set when `had[bind][param]` holds a valid argument for the
    /// current root signature (`param < 64`). Clearing on root-signature switch
    /// (`begin`) is O(1) instead of touching every `Had` cache line.
    valid: [u64; 2],
    /// Bit `param` set when `had[bind][param]` is a root CBV or SRV (`param < 64`).
    /// Cleared out of `valid` whenever `list.barrier_epoch()` advances so root
    /// descriptors marked `DATA_STATIC_WHILE_SET_AT_EXECUTE` are re-set after a
    /// GPU write + barrier to the same GPU VA (D3D12 Root Signature 1.1 spec).
    read_views: [u64; 2],
    /// Last `HostList::barrier_epoch()` observed by `set`.
    barrier_epoch: u64,
    had: [Vec<Had>; 2],
}

impl Sent {
    /// A root signature was set at the bind point: none of its arguments is
    /// known.
    #[inline]
    fn begin(&mut self, compute: bool) {
        let idx = usize::from(compute);
        self.valid[idx] = 0;
        self.read_views[idx] = 0;
        let had = &mut self.had[idx];
        if had.len() > 64 {
            had[64..].iter_mut().for_each(|h| h.kind = 0);
        }
    }

    #[inline]
    fn sync_barrier(&mut self, epoch: u64) {
        if self.barrier_epoch != epoch {
            self.barrier_epoch = epoch;
            self.valid[0] &= !self.read_views[0];
            self.valid[1] &= !self.read_views[1];
            self.read_views = [0, 0];
            for had in &mut self.had {
                if had.len() > 64 {
                    for h in &mut had[64..] {
                        if h.kind == Arg::Cbv as u8 || h.kind == Arg::Srv as u8 {
                            h.kind = 0;
                        }
                    }
                }
            }
        }
    }

    #[inline]
    fn forget(&mut self, compute: bool, param: u32) {
        let idx = usize::from(compute);
        if param < 64 {
            self.valid[idx] &= !(1u64 << param);
            self.read_views[idx] &= !(1u64 << param);
        } else if let Some(h) = self.had[idx].get_mut(param as usize) {
            h.kind = 0;
        }
    }

    #[inline]
    fn is_valid(&self, compute: bool, param: u32) -> bool {
        let idx = usize::from(compute);
        if param < 64 {
            (self.valid[idx] & (1u64 << param)) != 0
        } else {
            self.had[idx].get(param as usize).is_some_and(|h| h.kind != 0)
        }
    }

    #[inline]
    fn mark_valid(&mut self, compute: bool, param: u32) {
        if param < 64 {
            self.valid[usize::from(compute)] |= 1u64 << param;
        }
    }

    #[inline]
    fn at(&mut self, compute: bool, param: u32) -> &mut Had {
        let had = &mut self.had[usize::from(compute)];
        if had.len() <= param as usize {
            had.resize_with(param as usize + 1, Had::default);
        }
        &mut had[param as usize]
    }

    /// Sets the view at address `value`, or the table at handle `value`, at
    /// root parameter `param`, unless the list has it there.
    ///
    /// # Safety
    /// An open list with the root signature of `param` set; the address is
    /// in memory that lives until the list has run, the handle in the bound
    /// heap.
    #[inline]
    unsafe fn set(&mut self, list: &HostList, compute: bool, param: u32, kind: Arg, value: u64) {
        use crate::tablefill::{N, add};
        self.sync_barrier(list.barrier_epoch());
        let table = kind == Arg::Table;
        let valid = self.is_valid(compute, param);
        let had = self.at(compute, param);
        if valid && (had.kind, had.value) == (kind as u8, value) {
            add(if table { N::RootTablesSame } else { N::RootViewsSame }, 1);
            return;
        }
        (had.kind, had.value) = (kind as u8, value);
        self.mark_valid(compute, param);
        if param < 64 {
            let idx = usize::from(compute);
            let bit = 1u64 << param;
            if matches!(kind, Arg::Cbv | Arg::Srv) {
                self.read_views[idx] |= bit;
            } else {
                self.read_views[idx] &= !bit;
            }
        }
        add(if table { N::RootTables } else { N::RootViews }, 1);
        let l = &list.list;
        // SAFETY: the caller's.
        unsafe {
            match (kind, compute) {
                (Arg::Srv, false) => l.SetGraphicsRootShaderResourceView(param, value),
                (Arg::Srv, true) => l.SetComputeRootShaderResourceView(param, value),
                (Arg::Cbv, false) => l.SetGraphicsRootConstantBufferView(param, value),
                (Arg::Cbv, true) => l.SetComputeRootConstantBufferView(param, value),
                (Arg::Uav, false) => l.SetGraphicsRootUnorderedAccessView(param, value),
                (Arg::Uav, true) => l.SetComputeRootUnorderedAccessView(param, value),
                (Arg::Table, false) => l.SetGraphicsRootDescriptorTable(param, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: value }),
                (Arg::Table, true) => l.SetComputeRootDescriptorTable(param, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: value }),
                (Arg::Constants, _) => unreachable!("constants use Sent::constants"),
            }
        }
    }

    /// Update the same per-list state used by begin and forget, returning
    /// the word range the caller must write at this bind point.
    #[inline]
    fn update_constants(&mut self, compute: bool, param: u32, values: &[u32]) -> std::ops::Range<usize> {
        let valid = self.is_valid(compute, param);
        let had = self.at(compute, param);
        let previous = (valid && had.kind == Arg::Constants as u8).then_some(had.words());
        let range = constant_span(previous, values);
        if range.is_empty() {
            return range;
        }
        had.kind = Arg::Constants as u8;
        had.write_range(range.clone(), values);
        self.mark_valid(compute, param);
        range
    }

    /// Sets the constants `values`, the whole of root parameter `param`,
    /// unless the list has them there.
    ///
    /// # Safety
    /// An open list with the root signature of `param` set; `values` covers
    /// the parameter.
    unsafe fn constants(&mut self, list: &HostList, compute: bool, param: u32, values: &[u32]) {
        use crate::tablefill::{N, add};
        let range = self.update_constants(compute, param, values);
        if range.is_empty() {
            add(N::RootConstantsSame, 1);
            return;
        }
        let changed = &values[range.clone()];
        add(N::RootConstants, 1);
        let (l, count, offset) = (&list.list, changed.len() as u32, range.start as u32);
        // SAFETY: the caller covers the parameter. Words outside the span are
        // already set on this list for this signature and bind point.
        unsafe {
            if compute {
                l.SetComputeRoot32BitConstants(param, count, changed.as_ptr().cast(), offset);
            } else {
                l.SetGraphicsRoot32BitConstants(param, count, changed.as_ptr().cast(), offset);
            }
        }
    }
}

// D3D12 preserves untouched root constants. Keep one call even when
// unchanged words separate the first and last changed word.
fn constant_span(old: Option<&[u32]>, new: &[u32]) -> std::ops::Range<usize> {
    let Some(old) = old.filter(|v| v.len() == new.len()) else {
        return 0..new.len();
    };
    if old == new {
        return 0..0;
    }
    let first = old.iter().zip(new).position(|(a, b)| a != b).unwrap();
    let tail = old[first + 1..]
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    first..new.len() - tail
}
/// The bytes at `offset` of a buffer `width` long that a table's constant view's
/// root SRV may read in place: for a view of `filled` bytes the CPU filled, what
/// its raw view in a list read (`raw_at`, each source holds them on 256 bytes);
/// for bytes on the card (`None`), on to the buffer's end, as the heap view reads.
/// shortcut: past a card view's 256-byte rounding that reads the buffer's next
/// bytes where a list read zeros; copy on the card if a title is found to read there.
fn constants_in_place(width: u64, offset: u64, filled: Option<u32>) -> u64 {
    let room = width.saturating_sub(offset);
    filled.map_or(room, |size| room.min(u64::from(size).next_multiple_of(256)))
}

/// The title bytes (address, size) a root SRV of a table's constant entry reads
/// that holds `view`, for a shader reading `end` bytes: a constant view's, or a
/// buffer view's from its first element, as a list's raw read of its slot read
/// them (`list_entry`), no more than `end`. None for a view of another kind.
fn direct_bytes(view: &View, end: u32) -> Option<(u64, u32)> {
    match *view {
        View::Constant(address, size) => Some((address, size)),
        _ => crate::descriptor::host::buffer_range(view).map(|(address, len)| (address, len.min(u64::from(end)) as u32)),
    }
}

/// Where a host list's root SRVs of table constant views read
/// ([`State::direct_constants`]), by (address, size, end): resolved once per
/// list refresh epoch (`HostList::refresh_key`, as `Seen` is); emptied at
/// another list, the list's reset (its fresh id) or its refreshes emptied (a
/// title copy, deferred work). A copy on the card is never kept
/// ([`Constants::Copied`]). A place in the fed heap's one copy, which never
/// changes, stands for that long, and so do bytes filled from title memory:
/// they are read by their address when the list is submitted. A place in a
/// title buffer's copy only while no title buffer changed either and in the
/// same frame, as [`Memo`] keeps its answers: a buffer let go and made again
/// at the address has another copy.
#[derive(Default)]
struct DirectMemo {
    list: (u64, u64),
    at: crate::host::FastMap<(u64, u32, u32), DirectPlace>,
}

/// What [`DirectMemo`] keeps: the answer, and for a place in a title buffer's
/// copy the count of the title buffers' changes and the frame it was found at.
type DirectPlace = (Option<u64>, Option<(u64, u64)>);

/// Where a table's direct constants read ([`State::direct_constants`]), kept
/// with the root slot the table is at: for one table of one heap in one
/// refresh epoch of a list, each as long as [`DirectMemo`] keeps its own.
/// Each answer is for the words of the record it was found from, compared at
/// every ask: a write into the table as it is bound is followed as before,
/// told or not. Only constant views' (their record holds their address and
/// size whole), and no snapshot ([`Constants::Copied`]).
#[derive(Default)]
struct DirectAnswers {
    at: DirectStamp,
    kept: Vec<DirectAnswer>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct DirectStamp {
    /// `HostList::refresh_key`: no list's is the default.
    list: (u64, u64),
    heap: usize,
    table: u64,
}

struct DirectAnswer {
    entry: u32,
    end: u32,
    words: [u32; 4],
    place: DirectPlace,
}

/// The most answers a table keeps.
const DIRECT_KEPT: usize = 16;

/// The count of the title buffers' changes, and the frame.
fn buffers_and_frame() -> (u64, u64) {
    #[cfg(test)]
    if let Some(now) = BUFFERS_AND_FRAME_TEST.get() {
        return now;
    }
    (crate::descriptor::stage::buffer_seq(), crate::frame::current())
}

/// The counts of all changes told and of the title buffers', read in this
/// order (`crate::descriptor::stage`'s `changed_impl` moves them in the
/// other): what is found after stands until the second moves and `met_since`
/// of the first says its bytes were met.
fn copies_now() -> (u64, u64) {
    (crate::descriptor::stage::seq(), buffers_and_frame().0)
}

#[cfg(test)]
thread_local! {
    /// Tests: [`buffers_and_frame`]'s answer on this thread, if set (other
    /// tests beside it change buffers).
    static BUFFERS_AND_FRAME_TEST: std::cell::Cell<Option<(u64, u64)>> = const { std::cell::Cell::new(None) };
}

impl DirectAnswers {
    /// The answer for `entry` read to `end`, if its record is still the one
    /// it was found from and it stands at `now`, as [`DirectMemo::get`]'s.
    fn get(&self, at: DirectStamp, now: (u64, u64), entry: u32, end: u32) -> Option<Option<u64>> {
        if self.at != at {
            return None;
        }
        let kept = self.kept.iter().find(|k| k.entry == entry && k.end == end)?;
        if kept.place.1.is_some_and(|at| at != now) {
            return None;
        }
        // (The entry was found in the heap when it was kept.)
        (crate::descriptor::plain_words(at.table + u64::from(entry) * 32) == kept.words).then_some(kept.place.0)
    }

    fn put(&mut self, at: DirectStamp, answer: DirectAnswer) {
        if self.at != at {
            self.at = at;
            self.kept.clear();
        }
        match self.kept.iter().position(|k| k.entry == answer.entry && k.end == answer.end) {
            Some(i) => self.kept[i] = answer,
            None if self.kept.len() < DIRECT_KEPT => self.kept.push(answer),
            None => {}
        }
    }
}

impl DirectMemo {
    /// What `list` (its refresh key) resolved `key` to, if it did and that
    /// stands at `now`, the count of the title buffers' changes and the frame.
    fn get(&mut self, list: (u64, u64), now: (u64, u64), key: (u64, u32, u32)) -> Option<DirectPlace> {
        if self.list != list {
            self.list = list;
            self.at.clear();
        }
        self.at.get(&key).copied().filter(|(_, at)| at.is_none_or(|at| at == now))
    }

    /// `at`: only for a place in a title buffer's copy.
    fn put(&mut self, key: (u64, u32, u32), gpu: Option<u64>, at: Option<(u64, u64)>) {
        self.at.insert(key, (gpu, at));
    }
}

/// A root SRV of a table's constant view reads in place what the view's raw
/// view in a list read (`raw_at`): its size rounded up to 256 bytes, within
/// the buffer; past those, zeros.
#[test]
fn direct_constants_read_in_place_what_a_list_read() {
    // 16 bytes of view filled on the CPU, a shader reading 512: past 256 the list read zeros.
    assert_eq!(constants_in_place(1 << 20, 0, Some(16)), 256);
    assert_eq!(constants_in_place(1 << 20, 4096, Some(300)), 512);
    // The buffer's end comes first.
    assert_eq!(constants_in_place(4096 + 100, 4096, Some(300)), 100);
    assert_eq!(constants_in_place(4096, 8192, Some(300)), 0);
    // Bytes on the card read on to the buffer's end (title memory's could be stale).
    assert_eq!(constants_in_place(1 << 20, 4096, None), (1 << 20) - 4096);
    assert_eq!(constants_in_place(4096, 8192, None), 0);
}

/// A root SRV of a table's constant entry reads a constant view's bytes, or a
/// buffer view's from its first element as a list's raw read of its slot did,
/// no more than the shader reads; nothing for a view of another kind.
#[test]
fn direct_constants_read_a_buffer_view_at_a_constant_entry_raw() {
    assert_eq!(direct_bytes(&View::Constant(0x2000, 512), 48), Some((0x2000, 512)));
    // A raw view of title memory at 0x10000, from element 4 (16 bytes in), 64 elements.
    let mut desc = [0u32; 16];
    desc[1] = D3D12_SRV_DIMENSION_BUFFER.0 as u32;
    (desc[4], desc[6], desc[8]) = (4, 64, D3D12_BUFFER_SRV_FLAG_RAW.0 as u32);
    desc[10] = 0x10000;
    let mut resource = [0u32; 14];
    resource[0] = 1;
    let view = View::Placed(false, resource, desc);
    assert_eq!(direct_bytes(&view, 48), Some((0x10010, 48)));
    assert_eq!(direct_bytes(&view, 1024), Some((0x10010, 256)));
    assert_eq!(direct_bytes(&View::Sampler([0; 13]), 48), None);
}

/// A root SRV of a table's constant view is resolved once per host list
/// refresh epoch (`HostList::refresh_key`), and again for another list, after
/// the list's reset (a fresh id), or once its refreshes were emptied (a title
/// copy, deferred work: bytes it read may have moved).
#[test]
fn direct_constants_resolve_once_per_host_list() {
    let mut memo = DirectMemo::default();
    let (key, now) = ((0x2000, 512, 48), (3, 90));
    let a = (Some(0xA000), Some(now));
    assert_eq!(memo.get((7, 0), now, key), None);
    memo.put(key, a.0, a.1);
    assert_eq!(memo.get((7, 0), now, key), Some(a));
    assert_eq!(memo.get((7, 0), now, (0x2000, 512, 64)), None);
    memo.put((0x3000, 16, 16), None, Some(now));
    assert_eq!(memo.get((7, 0), now, (0x3000, 16, 16)), Some((None, Some(now))));
    assert_eq!(memo.get((8, 0), now, key), None);
    assert_eq!(memo.get((7, 0), now, key), None);
    // The same list at a new refresh epoch resolves again.
    memo.put(key, Some(0xA000), Some(now));
    assert_eq!(memo.get((7, 1), now, key), None);
    memo.put(key, Some(0xB000), Some(now));
    assert_eq!(memo.get((7, 1), now, key), Some((Some(0xB000), Some(now))));
    // A title buffer changed, or another frame: what is in no copy of one
    // stands.
    memo.put((0x4000, 256, 48), Some(0xC000), None);
    for later in [(4, 90), (3, 91)] {
        assert_eq!(memo.get((7, 1), later, key), None);
        assert_eq!(memo.get((7, 1), later, (0x4000, 256, 48)), Some((Some(0xC000), None)));
    }
}

#[cfg(test)]
mod walk_tests;

#[cfg(test)]
mod names_the_same_tests {
    use super::{OWED, names_the_same, sized_for};
    use crate::tablefill::{CBV, CLASS_SHIFT, SRV, UAV};

    fn entry(k: u32, class: u32) -> u32 {
        k | class << CLASS_SHIFT
    }

    #[test]
    fn the_same_entries_with_a_record_each_carry() {
        let now = [entry(0, SRV), entry(1, SRV), entry(4, UAV), entry(7, CBV)];
        // (The list before keeps its entries' other bits: they are not the shape.)
        let before =
            [entry(0, SRV) | OWED, entry(1, SRV), entry(4, UAV) | 1 << 30, entry(7, CBV)];
        assert!(names_the_same(&now, &before, 4));
        assert!(names_the_same(&[], &[], 0));
    }

    #[test]
    fn another_index_class_or_length_does_not_carry() {
        let now = [entry(0, SRV), entry(1, SRV)];
        assert!(!names_the_same(&now, &[entry(0, SRV), entry(2, SRV)], 2));
        assert!(!names_the_same(&now, &[entry(0, SRV), entry(1, UAV)], 2));
        assert!(!names_the_same(&now, &[entry(0, SRV)], 2));
    }

    /// Issue 3844: seven entries and seven before them, with six records,
    /// was built from the list before and wrote a seventh record.
    #[test]
    fn a_list_before_short_of_records_does_not_carry() {
        let now: Vec<u32> = (0..7).map(|k| entry(k, SRV)).collect();
        assert!(!names_the_same(&now, &now, 6));
        assert!(!names_the_same(&now, &now, 8));
        assert!(names_the_same(&now, &now, 7));
    }

    /// The words and the places are read and written by an entry's index
    /// in the same build: a list before whose sizes are not a whole build's
    /// for the table does not carry either.
    #[test]
    fn words_or_places_of_another_size_do_not_carry() {
        assert!(sized_for(7, 7, 7));
        assert!(sized_for(0, 1, 1));
        assert!(!sized_for(7, 6, 6));
        assert!(!sized_for(7, 8, 8));
        assert!(!sized_for(7, 7, 6));
        assert!(!sized_for(0, 0, 0));
    }
}

#[cfg(test)]
mod constant_span_tests {
    use super::{State, constant_span};

    #[test]
    fn root_changes_and_list_reset_invalidate_cached_words() {
        let mut state = State::default();
        let a = [1, 2, 3, 4];
        let b = [1, 9, 3, 4];
        // Stand in only for the D3D12 call. Use the real signature cache,
        // invalidation operations and range selection on both bind points.
        state.bind_root_if_changed(false, 1, || {});
        state.bind_root_if_changed(true, 1, || {});
        assert_eq!(state.sent.update_constants(false, 0, &a), 0..4);
        assert_eq!(state.sent.update_constants(false, 1, &a), 0..4);
        assert_eq!(state.sent.update_constants(true, 0, &a), 0..4);
        state.bind_root_if_changed(false, 1, || panic!("same signature rebound"));
        assert_eq!(state.sent.update_constants(false, 0, &b), 1..2);
        assert_eq!(state.sent.update_constants(false, 0, &b), 0..0);

        // An isolated word write invalidates just its parameter.
        state.sent.forget(false, 0);
        assert_eq!(state.sent.update_constants(false, 0, &b), 0..4);
        assert_eq!(state.sent.update_constants(false, 1, &a), 0..0);

        // A graphics signature change leaves the compute arguments intact.
        state.bind_root_if_changed(false, 2, || {});
        assert_eq!(state.sent.update_constants(false, 0, &a), 0..4);
        assert_eq!(state.sent.update_constants(false, 1, &a), 0..4);
        assert_eq!(state.sent.update_constants(true, 0, &b), 1..2);
        state.host_compute_lost();
        state.bind_root_if_changed(true, 1, || {});
        assert_eq!(state.sent.update_constants(true, 0, &b), 0..4);
        assert_eq!(state.sent.update_constants(false, 0, &a), 0..0);

        // Reset and reuse the same list, signatures and values.
        state.reset(std::ptr::null());
        state.bind_root_if_changed(false, 2, || {});
        state.bind_root_if_changed(true, 1, || {});
        assert_eq!(state.sent.update_constants(false, 0, &a), 0..4);
        assert_eq!(state.sent.update_constants(true, 0, &b), 0..4);
    }

    #[test]
    fn root_invalidation_and_constant_span() {
        let a = [1, 2, 3, 4, 5, 6];
        let b = [1, 7, 3, 8, 5, 6];
        assert_eq!(constant_span(None, &a), 0..6);
        assert_eq!(constant_span(Some(&a[..3]), &a), 0..6);
        assert_eq!(constant_span(Some(&a), &a), 0..0);
        assert_eq!(constant_span(Some(&a), &b), 1..4);
    }

    #[test]
    fn changing_constants_reconstruct_every_word() {
        let mut seed = 23u64;
        for len in 1..=64 {
            let mut old = vec![0; len];
            for i in 0..500 {
                let mut new = old.clone();
                for _ in 0..i % 9 {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                    new[(seed >> 32) as usize % len] = seed as u32;
                }
                let r = constant_span((i % 13 != 0).then_some(old.as_slice()), &new);
                if i % 13 == 0 {
                    assert_eq!(r, 0..len);
                }
                old[r.clone()].copy_from_slice(&new[r]);
                assert_eq!(old, new);
            }
        }
    }
}

macro_rules! once {
    ($($arg:tt)*) => {{
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::warn!($($arg)*));
    }};
}

/// The scratch (or vertex-range) size `rects * factor * stride`, refusing
/// overflow instead of wrapping: a wrapped size would hand the GPU a tiny
/// buffer for a huge draw.
fn rects_scratch_len(rects: u64, factor: u64, stride: u64) -> Option<u64> {
    rects.checked_mul(factor)?.checked_mul(stride)
}

/// Whether a list can be built from the list before it ([`State::stand`]):
/// the layout, read now, names the same entries in the same order (each
/// its index and class), and the list before holds a record for each. The
/// last is the list's own invariant, and a list that breaks it is built
/// whole: a build from it would read and write records it does not have.
fn names_the_same(entries: &[u32], before: &[u32], records: usize) -> bool {
    const SHAPE: u32 = crate::tablefill::INDEX | 3 << crate::tablefill::CLASS_SHIFT;
    entries.len() == before.len()
        && records == entries.len()
        && entries.iter().zip(before).all(|(e, old)| (e ^ old) & SHAPE == 0)
}

/// Whether the words of the list before, and the places of their entries,
/// are sized as a whole build sizes them for a table of `count` slots (a
/// word and a place for each slot, one of each for an empty table). A build
/// from the list before reads and writes both by an entry's index, so a
/// list whose sizes are others is built whole, as one short of records is.
fn sized_for(count: u32, words: usize, at: usize) -> bool {
    words == count.max(1) as usize && at == words
}

/// Whether the vertex range `[first, first + count)` fits a buffer of `size`
/// bytes at `stride` bytes per vertex. The sum is taken in u64: added in u32,
/// `first + count` wraps, and a wrapped range would hand the GPU a tiny
/// vertex span for a huge draw.
fn vertices_fit(first: u32, count: u32, stride: u64, size: u64) -> bool {
    let last = u64::from(first) + u64::from(count);
    match last.checked_mul(stride) {
        Some(len) => len <= size,
        None => false,
    }
}

fn set(roots: &mut Vec<Root>, slot: u32, root: Root) {
    let slot = slot as usize;
    if roots.len() <= slot {
        roots.resize(slot + 1, Root::None);
    }
    roots[slot] = root;
}

enum GuardAcquire<'a> {
    Guard(&'a crate::descriptor::host::SamplerReadGuard),
    NonSampler,
    Contended,
}

/// Active reader guards holding `SamplerSync` slots across descriptor
/// preparation and draw/dispatch recording so concurrent `HostHeap::mirror`
/// rewrites wait before entering `CreateSampler`.
pub(crate) struct SamplerGuards {
    inline: [Option<(usize, crate::descriptor::host::SamplerReadGuard)>; 2],
    extra: Vec<(usize, crate::descriptor::host::SamplerReadGuard)>,
}

impl SamplerGuards {
    fn new() -> Self {
        Self { inline: [None, None], extra: Vec::new() }
    }

    fn is_empty(&self) -> bool {
        self.inline.iter().all(Option::is_none) && self.extra.is_empty()
    }

    fn acquire(&mut self, host: &crate::descriptor::host::HostHeap) -> GuardAcquire<'_> {
        let Some(sync) = host.sampler_sync() else {
            return GuardAcquire::NonSampler;
        };
        self.acquire_sync(std::ptr::from_ref(host) as usize, sync)
    }

    fn acquire_sync(
        &mut self,
        key: usize,
        sync: &std::sync::Arc<crate::descriptor::host::SamplerSync>,
    ) -> GuardAcquire<'_> {
        if let Some(i) = (0..self.inline.len()).find(|&i| matches!(&self.inline[i], Some((k, _)) if *k == key)) {
            return GuardAcquire::Guard(&self.inline[i].as_ref().unwrap().1);
        }
        if let Some(pos) = self.extra.iter().position(|(k, _)| *k == key) {
            return GuardAcquire::Guard(&self.extra[pos].1);
        }
        // Only perform a blocking `read()` while holding zero other sampler heap
        // guards. When at least one guard is already held, acquiring another heap
        // uses non-blocking `try_read()` so conflicting multi-heap writers roll
        // back the guard set instead of deadlocking in an AB-BA wait cycle.
        let guard = if self.is_empty() {
            sync.read()
        } else {
            let Some(guard) = sync.try_read() else {
                return GuardAcquire::Contended;
            };
            guard
        };
        if let Some(i) = (0..self.inline.len()).find(|&i| self.inline[i].is_none()) {
            self.inline[i] = Some((key, guard));
            return GuardAcquire::Guard(&self.inline[i].as_ref().unwrap().1);
        }
        self.extra.push((key, guard));
        GuardAcquire::Guard(&self.extra.last().unwrap().1)
    }

    fn acquire_all_ordered(
        &mut self,
        sorted_pairs: &[(usize, &std::sync::Arc<crate::descriptor::host::SamplerSync>)],
    ) -> bool {
        if sorted_pairs.is_empty() {
            self.release_all();
            return true;
        }
        if sorted_pairs.len() == 1
            && matches!(&self.inline[0], Some((k, _)) if *k == sorted_pairs[0].0)
            && self.inline[1].is_none()
            && self.extra.is_empty()
        {
            return true;
        }
        self.release_all();
        for &(key, sync) in sorted_pairs {
            if matches!(self.acquire_sync(key, sync), GuardAcquire::Contended) {
                self.release_all();
                return false;
            }
        }
        true
    }

    fn release_all(&mut self) {
        self.inline = [None, None];
        self.extra.clear();
    }
}

impl State {
    fn bind_root_if_changed(&mut self, compute: bool, root: usize, set: impl FnOnce()) {
        if self.host_roots[usize::from(compute)] != root {
            set();
            self.host_roots[usize::from(compute)] = root;
            self.sent.begin(compute);
        }
    }

    pub(crate) fn reset(&mut self, pipeline: This) {
        if !std::mem::take(&mut self.recycled_clean) {
            self.clear();
        }
        self.pipeline = pipeline as usize;
        // #4176's cache by address: a recycled state that skipped `clear`
        // must not keep a pipeline from before (the title can reuse an address).
        self.cached_pipeline = None;
    }

    /// Marks this draw state dirty so the next [`Self::reset`] runs a full
    /// [`Self::clear`] instead of skipping it.
    #[inline]
    pub(crate) fn mark_used(&mut self) {
        self.recycled_clean = false;
    }

    /// Clears this state for `SPARE_STATES` reuse and marks it clean so an
    /// untouched [`Self::reset`] avoids a duplicate [`Self::clear`].
    pub(crate) fn clear_for_recycle(&mut self) {
        self.clear();
        self.recycled_clean = true;
    }

    /// What dropping it and taking `State::default()` did, keeping the
    /// containers' capacity (`crate::host::Reuse`): the dynamic slots given
    /// back first, as [`Drop`] does, then each field in the order of its
    /// declaration, the order they were dropped in (what the slots showed,
    /// `held`, the state's place in the order of lists and the root slots'
    /// copies, goes after the slots).
    pub(crate) fn clear(&mut self) {
        use crate::host::Reuse;
        let State {
            hud_radar_group,
            pipeline,
            cached_pipeline,
            heaps,
            graphics,
            compute,
            vertex,
            index,
            targets,
            depth,
            targets_key,
            depth_state,
            targets_noted,
            topology,
            topology_set,
            target_handles,
            depth_handle,
            targets_set,
            target_views,
            depth_view,
            viewports,
            scissors,
            hud_scissors,
            blend,
            stencil,
            depth_bounds,
            quad_mask,
            quad_classed,
            quad_bits,
            quad_hidden,
            #[cfg(feature = "diagnostics")]
            quad_unused,
            #[cfg(feature = "diagnostics")]
            views,
            host_pipeline,
            host_roots,
            sent: _,
            host_heaps,
            heap_tables,
            dynamic,
            held,
            live,
            seen,
            root_uav_slots,
            table_slots,
            persistent,
            built_pool,
            lent,
            singles,
            table_slab,
            list_views,
            const_at_cache,
            byte_views,
            last_staged_heap,
            tables_gone,
            upload_blocks,
            part,
            scratch,
            memo,
            direct,
            input_vertex,
            input_index,
            input_copies,
            noted_pipelines,
            noted,
            fed_held,
            host_input,
            recycled_clean,
            rt_heap_ok,
        } = self;
        noted_pipelines.0 = 0;
        noted_pipelines.1.clear();
        // (A list's number changes at its reset, which empties it too.)
        *noted = Default::default();
        *rt_heap_ok = (0, 0);
        for &(heap, first, n) in dynamic.iter() {
            crate::descriptor::release_dynamic(heap, first, n);
        }
        *hud_radar_group = 0;
        *pipeline = 0;
        *cached_pipeline = None;
        *heaps = [0; 2];
        graphics.reuse();
        compute.reuse();
        *vertex = [VertexView::default(); 32];
        *index = IndexView::default();
        targets.reuse();
        *depth = 0;
        *targets_key = 0;
        *depth_state = 0;
        *targets_noted = None;
        *topology = 0;
        *topology_set = false;
        target_handles.reuse();
        *depth_handle = 0;
        *targets_set = false;
        target_views.reuse();
        *depth_view = None;
        viewports.reuse();
        scissors.reuse();
        hud_scissors.reuse();
        *blend = None;
        *stencil = None;
        *depth_bounds = None;
        *quad_mask = None;
        *quad_classed = None;
        *quad_bits = 0;
        *quad_hidden = false;
        #[cfg(feature = "diagnostics")]
        {
            *quad_unused = false;
        }
        #[cfg(feature = "diagnostics")]
        views.reuse();
        *host_pipeline = 0;
        *host_roots = [0; 2];
        *host_heaps = [0; 2];
        *heap_tables = [(0, [0; 2], 0); 2];
        dynamic.reuse();
        held.reuse();
        live.end();
        seen.clear();
        root_uav_slots.reuse();
        // (Kept with bounded vectors' room: a list reset forgets them.)
        forget_table_slots(table_slots, SLOT_HISTORY_KEEP_BYTES);
        for (_, b) in persistent.drain() {
            built_pool.recycle(b);
        }
        persistent.reuse();
        if let Some(b) = lent.as_mut() {
            b.reuse();
        }
        singles.0 = 0;
        singles.1.reuse();
        table_slab.clear();
        list_views.reuse();
        const_at_cache.reuse();
        byte_views.reuse();
        *last_staged_heap = (0, false);
        *tables_gone = false;
        upload_blocks.reuse();
        *part = 0;
        scratch.clear();
        memo.clear();
        direct.list = (0, 0);
        direct.at.clear();
        *input_vertex = None;
        *input_index = None;
        input_copies.reuse();
        *fed_held = (0, 0);
        host_input.clear();
        *recycled_clean = false;
    }

    /// Estimated retained element-capacity payload bytes after `clear`,
    /// including nested descriptor-table scratch. This is a heuristic for
    /// spare-state pool bounding, not an exact process-RAM accounting (`HashMap`
    /// control tables and allocator metadata are not included).
    pub(crate) fn estimated_payload_bytes(&self) -> usize {
        // Destructure `State` exhaustively so any newly added allocating field
        // must be accounted for or explicitly ignored at compile time.
        let State {
            hud_radar_group: _,
            pipeline: _,
            heaps: _,
            graphics,
            compute,
            vertex: _,
            index: _,
            targets,
            depth: _,
            targets_key: _,
            depth_state: _,
            targets_noted: _,
            topology: _,
            topology_set: _,
            target_handles,
            depth_handle: _,
            targets_set: _,
            target_views,
            depth_view: _,
            viewports,
            scissors,
            hud_scissors,
            blend: _,
            stencil: _,
            depth_bounds: _,
            quad_mask: _,
            quad_classed: _,
            quad_bits: _,
            quad_hidden: _,
            #[cfg(feature = "diagnostics")]
            quad_unused: _,
            #[cfg(feature = "diagnostics")]
            views,
            host_pipeline: _,
            host_roots: _,
            sent,
            host_heaps: _,
            heap_tables: _,
            dynamic,
            held,
            live: _,
            seen,
            root_uav_slots,
            table_slots,
            persistent,
            built_pool,
            lent,
            singles,
            list_views,
            tables_gone: _,
            upload_blocks,
            part: _,
            scratch,
            memo,
            direct,
            input_vertex: _,
            input_index: _,
            input_copies,
            // Fields of ours (not in the PR's State): the two holding
            // allocations are counted below; the rest hold none of their own,
            // or (bindfast's, the host input views', the table slab) are
            // small and bounded.
            cached_pipeline: _,
            table_slab: _,
            const_at_cache,
            byte_views,
            last_staged_heap: _,
            noted_pipelines,
            noted: _,
            fed_held: _,
            host_input: _,
            recycled_clean: _,
            rt_heap_ok: _,
        } = self;
        let mut bytes = std::mem::size_of::<Self>()
            + retained_map_payload_bytes(const_at_cache)
            + retained_map_payload_bytes(byte_views)
            + retained_map_payload_bytes(&direct.at)
            + retained_vec_payload_bytes(&noted_pipelines.1)
            + retained_vec_payload_bytes(graphics)
            + retained_vec_payload_bytes(compute)
            + retained_vec_payload_bytes(targets)
            + retained_vec_payload_bytes(target_handles)
            + retained_vec_payload_bytes(target_views)
            + retained_vec_payload_bytes(viewports)
            + retained_vec_payload_bytes(scissors)
            + retained_vec_payload_bytes(hud_scissors)
            + retained_vec_payload_bytes(dynamic)
            + held.payload_bytes()
            + retained_vec_payload_bytes(&sent.had[0])
            + retained_vec_payload_bytes(&sent.had[1])
            + retained_map_payload_bytes(root_uav_slots)
            + retained_vec_payload_bytes(&table_slots[0])
            + retained_vec_payload_bytes(&table_slots[1])
            + retained_map_payload_bytes(persistent)
            + retained_vec_payload_bytes(&built_pool.items)
            + retained_vec_payload_bytes(&singles.1)
            + retained_map_payload_bytes(list_views)
            + retained_vec_payload_bytes(upload_blocks)
            + retained_vec_payload_bytes(&scratch.values)
            + retained_vec_payload_bytes(&scratch.made)
            + retained_vec_payload_bytes(&scratch.addresses)
            + retained_vec_payload_bytes(&scratch.constants)
            + retained_vec_payload_bytes(&scratch.rtvs)
            + retained_vec_payload_bytes(&scratch.words)
            + retained_vec_payload_bytes(&scratch.starts)
            + retained_vec_payload_bytes(&scratch.selected)
            + retained_vec_payload_bytes(&memo.slots)
            + retained_vec_payload_bytes(input_copies);
        for bits in [
            &seen.named,
            &seen.read,
            &seen.write,
            &seen.texture,
            &seen.owned_read,
            &seen.owned_write,
            &seen.object_read,
        ] {
            bytes += retained_vec_payload_bytes(&bits.words)
                + retained_vec_payload_bytes(&bits.set);
        }
        for slot in table_slots.iter().flatten() {
            bytes += std::mem::size_of::<Built>()
                + slot.built.estimated_payload_bytes()
                + retained_vec_payload_bytes(&slot.history)
                + retained_vec_payload_bytes(&slot.direct.kept);
            for h in &slot.history {
                bytes += std::mem::size_of::<Built>() + h.estimated_payload_bytes();
            }
        }
        for built in persistent.values() {
            bytes += std::mem::size_of::<Built>() + built.estimated_payload_bytes();
        }
        for built in &built_pool.items {
            bytes += std::mem::size_of::<Built>() + built.estimated_payload_bytes();
        }
        if let Some(built) = lent {
            bytes += std::mem::size_of::<Built>() + built.estimated_payload_bytes();
        }
        #[cfg(feature = "diagnostics")]
        {
            bytes += retained_vec_payload_bytes(&views.bound)
                + retained_vec_payload_bytes(&views.keys);
        }
        bytes
    }

    #[cfg(test)]
    pub(crate) fn insert_persistent_words_for_test(&mut self, key: u32, word_cap: usize) {
        let mut built = Built::default();
        built.words.reserve_exact(word_cap);
        self.persistent.insert(key, Box::new(built));
    }

    /// The list handed `[at, at + len)` out to the title (`list.rs`,
    /// `allocate_upload`).
    pub(crate) fn upload_block(&mut self, at: u64, len: u64) {
        if len > 0 {
            self.upload_blocks.push(UploadBlock { start: at, len, copy: None });
        }
    }

    /// Whether `address` lies in a block the list handed out.
    fn in_upload_block(&self, address: u64) -> bool {
        self.upload_blocks.iter().any(|b| b.start <= address && address - b.start < b.len)
    }

    /// For a root view at `address` inside a block the list handed out:
    /// the buffer of `list`'s upload memory that holds the block's bytes,
    /// the offset of `address` there, its host GPU address and the bytes
    /// of the block from there on. The bytes are filled when the list is
    /// submitted, once per block and host list.
    fn upload_view(&mut self, list: &HostList, address: u64) -> Option<(ID3D12Resource, u64, u64, u64)> {
        let block = self.upload_blocks.iter_mut().find(|b| b.start <= address && address - b.start < b.len)?;
        if block.copy.is_none() {
            let (buffer, offset, gpu, to) = list.scratch_view(block.len)?;
            list.defer_fill(to, block.start as *const u8, block.len as usize, crate::host::StepFrom::FillUpload);
            block.copy = Some((buffer.to_owned(), offset, gpu));
        }
        let (buffer, offset, gpu) = block.copy.as_ref()?;
        let into = address - block.start;
        #[cfg(feature = "diagnostics")]
        {
            UPLOAD_VIEWS[0].fetch_add(1, Ordering::Relaxed);
            UPLOAD_VIEWS[1].fetch_add(block.len - into, Ordering::Relaxed);
        }
        Some((buffer.clone(), offset + into, gpu + into, block.len - into))
    }

    /// The title's topology; console-only ones become host lists (see
    /// [`crate::primitive`]).
    fn cache_topology(&mut self, topology: u32) -> bool {
        if self.topology_set && self.topology == topology {
            return false;
        }
        self.topology = topology;
        self.topology_set = true;
        true
    }

    pub(crate) fn set_topology(&mut self, list: &HostList, topology: u32) {
        if self.cache_topology(topology) {
            emit_topology(list, topology);
        }
    }

    pub(crate) fn set_pipeline(&mut self, pipeline: This) {
        self.pipeline = pipeline as usize;
        self.cached_pipeline = None;
        // A pipeline set puts its own sample mask back on the four pixels of
        // the quad.
        #[cfg(feature = "diagnostics")]
        if std::mem::take(&mut self.quad_unused) {
            quad_count(QuadN::ResetUnused, 1);
        }
        self.quad_mask = None;
        self.quad_classed = None;
    }

    /// The title's quad sample mask (slot 142, vt+0x470): sixteen bits of
    /// sample enables for each pixel of a 2 x 2 quad, from the low bits up the
    /// pixels at (x even, y even), (x odd, y even), (x even, y odd) and (x odd,
    /// y odd) of the window. In place of the pipeline's sample mask until the
    /// next pipeline set. (The order of the four is inferred from the
    /// hardware's layout of these masks, not read in code.)
    pub(crate) fn set_quad_mask(&mut self, mask: u64) {
        self.quad_mask = Some(mask);
        self.quad_classed = None;
        #[cfg(feature = "diagnostics")]
        {
            quad_count(QuadN::Set, 1);
            if mask != u64::MAX {
                quad_count(QuadN::SetOther, 1);
                self.quad_unused = true;
            }
            quad_value_seen(mask);
        }
    }

    /// What the quad sample mask does to a draw with `p`.
    fn quad_class(&mut self, p: &HostPipeline) -> Quad {
        let Some(mask) = self.quad_mask else {
            return Quad::Whole;
        };
        // The mask and the pipeline's samples and sample mask say it all: kept
        // until the title sets either.
        let key = std::ptr::from_ref(p) as usize;
        if let Some((k, class)) = self.quad_classed
            && k == key
        {
            return class;
        }
        let class = Self::quad_class_of(mask, p);
        self.quad_classed = Some((key, class));
        class
    }

    fn quad_class_of(mask: u64, p: &HostPipeline) -> Quad {
        // Only the target's samples count: bit 0 alone for one sample.
        let all = if p.samples >= 16 { 0xffff } else { (1u32 << p.samples) - 1 };
        let fields = [0, 1, 2, 3].map(|i| (mask >> (16 * i)) as u32 & all);
        if fields.iter().all(|&f| f == p.sample_mask & all) {
            return Quad::Whole;
        }
        let pixels = fields.iter().enumerate().fold(0, |b, (i, &f)| b | u32::from(f != 0) << i);
        Quad::Pixels(pixels, fields.iter().any(|&f| f != 0 && f != all))
    }

    /// Resolves `self.pipeline` into `self.cached_pipeline` once and borrows it
    /// with zero `RwLock` reads and zero `Arc` refcount traffic on repeat draws.
    #[inline]
    fn ensure_cached_pipeline(&mut self) -> Option<&HostPipeline> {
        if self.pipeline == 0 {
            return None;
        }
        let hit = matches!(&self.cached_pipeline, Some((id, _)) if *id == self.pipeline);
        if !hit {
            let made = crate::pipeline::host_pipeline(self.pipeline as This)?;
            self.cached_pipeline = Some((self.pipeline, made));
        }
        self.cached_pipeline.as_ref().map(|(_, p)| p.as_ref())
    }

    /// A draw with the bound pipeline whose quad sample mask enables no pixel
    /// and whose first stage stores nothing: it is not recorded (no pixel of
    /// it exists, and its vertices leave nothing behind).
    fn masked_out(&mut self) -> bool {
        if self.quad_mask.is_none() {
            return false;
        }
        let Some(p) = self.ensure_cached_pipeline().map(|p| {
            // Copy small metadata fields or borrow via clone only when quad_mask is active.
            let stores = p.stages.first().is_some_and(|s| s.translated().stores || s.translated().stores_images);
            (p.samples, p.sample_mask, p.quad_stage, stores)
        }) else {
            return false;
        };
        let _ = p;
        let p = self.cached_pipeline.as_ref().unwrap().1.clone();
        let out = matches!(self.quad_class(&p), Quad::Pixels(0, _))
            && !p.stages.first().is_some_and(|s| s.translated().stores || s.translated().stores_images);
        #[cfg(feature = "diagnostics")]
        if out {
            quad_count(QuadN::Skipped, 1);
            self.quad_used();
        }
        out
    }

    /// The host pipeline a draw with `p`, the bound pipeline's, runs with:
    /// its quad mask variant (`crate::pipeline::quad_pipeline`) when the quad
    /// sample mask leaves out pixels of the quad, with their bits for its
    /// pixel stage; none, for `p` itself, otherwise, and while the variant is
    /// being made or when it cannot be (drawn whole, as without the mask).
    fn quad_pipeline(&mut self, p: &HostPipeline) -> Option<std::sync::Arc<HostPipeline>> {
        #[cfg(feature = "diagnostics")]
        if self.quad_mask.is_some() {
            self.quad_used();
        }
        let Quad::Pixels(pixels, _partial) = self.quad_class(p) else {
            return None;
        };
        #[cfg(feature = "diagnostics")]
        {
            quad_count(QuadN::Pixels0 as usize + pixels.count_ones() as usize, 1);
            if _partial {
                quad_count(QuadN::Partial, 1);
            }
        }
        match crate::pipeline::quad_pipeline(self.pipeline as This) {
            // (the same geometry stage, or none, as the draw was checked for)
            Some(v) if v.rects == p.rects && v.mesh == p.mesh => {
                #[cfg(feature = "diagnostics")]
                quad_count(QuadN::Variant, 1);
                self.quad_bits = pixels;
                Some(v)
            }
            _ => {
                #[cfg(feature = "diagnostics")]
                quad_count(QuadN::Whole, 1);
                None
            }
        }
    }

    /// [`State::quad_pipeline`], plus whether the draw should draw zero pixels via
    /// an empty scissor rect because its quad mask enables at most one pixel of the
    /// quad while falling back to the base pipeline (eliminating opaque bind-pose
    /// flashes smeared by DLSS FG while vertex stores still execute; tequila@e39ba54c).
    fn quad_pipeline_hiding(&mut self, p: &HostPipeline) -> (Option<std::sync::Arc<HostPipeline>>, bool) {
        let faint = matches!(self.quad_class(p), Quad::Pixels(bits, _) if bits.count_ones() <= 1);
        let chosen = self.quad_pipeline(p);
        let hide = faint && chosen.as_deref().is_none_or(|c| std::ptr::eq(c, p));
        (chosen, hide)
    }

    /// Diagnostics: a draw used the quad sample mask set last.
    #[cfg(feature = "diagnostics")]
    fn quad_used(&mut self) {
        if std::mem::take(&mut self.quad_unused) {
            quad_count(QuadN::UsedSets, 1);
        }
    }

    pub(crate) fn set_heaps(&mut self, heaps: &[This]) {
        self.heaps = [0; 2];
        self.heap_tables = Default::default();
        for &h in heaps {
            if !h.is_null() {
                let samplers = crate::descriptor::heap(h).samplers();
                self.heaps[usize::from(samplers)] = h as usize;
            }
        }
    }

    /// What the title set, in words (for the comparison of two ways to set it).
    #[cfg(test)]
    pub(crate) fn told(&self) -> String {
        let views = |views: &[crate::descriptor::RtvRecord]| views.iter().map(|v| v.resource as usize).collect::<Vec<_>>();
        let tables: Vec<Vec<u64>> = self.table_slots.iter().map(|side| side.iter().map(|t| t.table).collect()).collect();
        // (A slot that has none and is the last says nothing.)
        let tables = tables.into_iter().map(|mut side: Vec<u64>| {
            side.truncate(side.iter().rposition(|&t| t != 0).map_or(0, |at| at + 1));
            side
        });
        let tables: Vec<Vec<u64>> = tables.collect();
        format!(
            "{:?}",
            (
                (self.pipeline, self.heaps, &self.graphics, &self.compute, &self.vertex, &self.index),
                (&self.targets, self.depth, self.topology, self.topology_set, self.targets_set, self.target_handles.len()),
                (views(&self.target_views), &self.viewports, &self.scissors, self.blend, self.stencil, self.depth_bounds),
                (self.quad_mask, tables),
            )
        )
    }

    #[cfg(test)]
    pub(crate) fn test_track_dynamic(&mut self, heap: usize, first: u32, n: u32) {
        self.dynamic.push((heap, first, n));
        self.live.begin();
    }

    #[cfg(test)]
    pub(crate) fn test_live_serial(&self) -> u64 {
        self.live.serial()
    }

    fn roots(&mut self, compute: bool) -> &mut Vec<Root> {
        if compute {
            &mut self.compute
        } else {
            &mut self.graphics
        }
    }

    /// The title binds the view table at `handle` at root parameter `slot`:
    /// the slot takes what describes it (`crate::tablefill`). A table the
    /// thread has just filled is a new table with that fill's layout,
    /// whatever the slot had. With no fill before it, the address the slot
    /// had last is the table it had (the title binds a table again with no
    /// fill only within the list it filled it in) and nothing changes;
    /// another address is a persistent table's or nothing described it,
    /// and a slot nothing described asks again at its next bind (the
    /// persistent tables are read once the title has made them).
    pub(crate) fn set_table(&mut self, compute: bool, slot: u32, handle: u64) {
        self.set_table_noted(compute, slot, handle, crate::tablefill::noted(handle));
    }

    /// [`Self::set_table`] with the fill noted taken already
    /// (`crate::tablefill::noted`, on the thread that filled it: a list
    /// written down is translated on another, `crate::list::thin`).
    pub(crate) fn set_table_noted(&mut self, compute: bool, slot: u32, handle: u64, noted: Option<u64>) {
        let slots = &mut self.table_slots[usize::from(compute)];
        let s = slot as usize;
        if slots.len() <= s {
            slots.resize_with(s + 1, SlotTable::default);
        }
        let at = &mut slots[s];
        if let Some(layout) = noted {
            at.select_layout(layout);
            (at.table, at.described) = (handle, Described::Transient(layout));
        } else if at.table != handle || at.described == Described::None {
            at.touched = true;
            (at.table, at.described, at.built.made) = (handle, crate::tablefill::unfilled(handle), false);
        }
        set(self.roots(compute), slot, Root::Table(handle));
    }

    pub(crate) fn set_view(&mut self, compute: bool, slot: u32, address: u64, size: u64) {
        set(self.roots(compute), slot, Root::View(address, size));
    }

    pub(crate) fn set_constants(&mut self, compute: bool, slot: u32, values: &[u32], offset: u32) {
        let roots = self.roots(compute);
        let s = slot as usize;
        if !matches!(roots.get(s), Some(Root::Constants(_))) {
            set(roots, slot, Root::Constants(Vec::new()));
        }
        if let Root::Constants(c) = &mut roots[s] {
            let end = offset as usize + values.len();
            if c.len() < end {
                c.resize(end, 0);
            }
            c[offset as usize..end].copy_from_slice(values);
        }
    }

    pub(crate) fn set_vertex_buffers(&mut self, start: u32, views: &[VertexView]) {
        let mut changed = false;
        for (i, v) in views.iter().enumerate() {
            if let Some(slot) = self.vertex.get_mut(start as usize + i)
                && *slot != *v
            {
                *slot = *v;
                changed = true;
            }
        }
        if changed {
            self.input_vertex = None;
        }
    }

    pub(crate) fn clear_vertex_buffers(&mut self, start: u32, count: u32) {
        let mut changed = false;
        let zero = VertexView::default();
        for slot in self.vertex.iter_mut().skip(start as usize).take(count as usize) {
            if *slot != zero {
                *slot = zero;
                changed = true;
            }
        }
        if changed {
            self.input_vertex = None;
        }
    }

    pub(crate) fn set_index_buffer(&mut self, view: Option<&IndexView>) {
        let next = view.copied().unwrap_or_default();
        if self.index != next {
            self.index = next;
            self.input_index = None;
        }
    }

    /// Render targets and depth, set on the host list at once.
    pub(crate) fn set_targets(&mut self, list: &HostList, handles: &[u64], depth: u64) {
        if crate::host::host().is_none() {
            return;
        }
        self.target_handles.clear();
        self.target_handles.extend_from_slice(handles);
        self.depth_handle = depth;
        self.targets_set = true;
        self.target_views.clear();
        for &h in handles {
            match crate::descriptor::rtv_record(h) {
                Some(record) => self.target_views.push(record),
                None => once!(
                    handle = format_args!("{h:#x}"),
                    "render target: no recorded view"
                ),
            }
        }
        self.depth_view = crate::descriptor::dsv_record(depth);
        if self.depth_view.is_some_and(|record| crate::resource::depth_and_unordered(record.resource)) {
            crate::resource::DEPTH_UNORDERED[1].fetch_add(1, Ordering::Relaxed);
        }
        self.targets_viewed(list);
    }

    /// The targets the title set last, set on `list`: host views of the
    /// views its handles named then.
    fn targets_viewed(&mut self, list: &HostList) {
        let Some(host) = crate::host::host() else {
            return;
        };
        #[cfg(feature = "diagnostics")]
        CELLS_READ.with(|c| c.set((0, 0, 0)));
        self.targets_noted = None;
        self.targets.clear();
        let mut rtvs = std::mem::take(&mut self.scratch.rtvs);
        rtvs.clear();
        for record in &self.target_views {
            let Some(texture) = crate::resource::host_resource(record.resource) else {
                // A typed null view (or a target without a host copy) still
                // takes its slot: left out, the next live target would move
                // into it and the pixel shader's outputs reach the wrong
                // targets.
                // shortcut: a view without a description or a format has no
                // null view to stand for it and is left out, as before.
                let null = record
                    .desc()
                    .filter(|d| d.Format.0 != 0 && d.ViewDimension.0 != 0);
                if let Some(desc) = null {
                    rtvs.push(host.rtv(rtvs.len() as u32, None, Some(&desc)));
                }
                continue;
            };
            self.targets.push(record.resource as usize);
            #[cfg(feature = "diagnostics")]
            crate::capture::note_target(record.resource);
            rtvs.push(host.rtv(rtvs.len() as u32, Some(texture), record.desc().as_ref()));
        }
        if crate::rrguide::capturing() {
            // (Ray Reconstruction's G-buffer; off unless it was asked for.)
            let mut targets = [(0usize, windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT(0)); 8];
            let count = self.target_views.len().min(targets.len());
            for (at, record) in targets.iter_mut().zip(&self.target_views) {
                *at = (record.resource as usize, record.desc().map(|d| d.Format).unwrap_or_default());
            }
            crate::rrguide::note_targets(&targets[..count]);
        }
        self.depth = 0;
        self.depth_state = DEPTH_WRITE;
        let dsv = self.depth_view.and_then(|record| {
            let texture = crate::resource::host_resource(record.resource)?;
            self.depth = record.resource as usize;
            self.depth_state = depth_state(texture, record.depth_desc().as_ref());
            #[cfg(feature = "diagnostics")]
            crate::capture::note_target(record.resource);
            Some(host.dsv(texture, record.depth_desc().as_ref()))
        });
        self.targets_key = self.targets.iter().fold(self.depth as u64, |key, &t| key.rotate_left(17) ^ t as u64) << 2 | 2;
        // SAFETY: an open list; the views were just made.
        unsafe {
            list.list.OMSetRenderTargets(
                rtvs.len() as u32,
                (!rtvs.is_empty()).then_some(rtvs.as_ptr()),
                false,
                dsv.as_ref().map(std::ptr::from_ref),
            )
        };
        self.scratch.rtvs = rtvs;
    }

    /// The bound targets for a zone's name (`crate::cardzones`): the size
    /// of the first one's texture (the depth texture's with none), and how
    /// many there are.
    fn targets_name(&self) -> std::borrow::Cow<'static, str> {
        let first = self.targets.first().copied().or((self.depth != 0).then_some(self.depth));
        let Some(texture) = first.and_then(|t| crate::resource::host_resource(t as crate::object::This)) else {
            return "draws, no target".into();
        };
        // SAFETY: a live host texture.
        let desc = unsafe { texture.GetDesc() };
        let depth = if self.depth != 0 { " and depth" } else { "" };
        match self.targets.len() {
            0 => format!("draws {}x{}, depth only", desc.Width, desc.Height).into(),
            1 => format!("draws {}x{}, 1 target{depth}", desc.Width, desc.Height).into(),
            n => format!("draws {}x{}, {n} targets{depth}", desc.Width, desc.Height).into(),
        }
    }

    /// Viewports, scissors, the blend factor and the stencil reference: set
    /// on the host list at once, and kept for [`State::replay`].
    fn cache_viewports(&mut self, viewports: &[D3D12_VIEWPORT]) -> bool {
        if !self.viewports.is_empty() && viewports_eq(&self.viewports, viewports) {
            return false;
        }
        self.viewports.clear();
        self.viewports.extend_from_slice(viewports);
        true
    }

    pub(crate) fn set_viewports(&mut self, list: &HostList, viewports: &[D3D12_VIEWPORT]) {
        if self.cache_viewports(viewports) {
            crate::draw::viewports(list, viewports);
        }
    }

    fn cache_scissors(&mut self, rects: &[RECT]) -> bool {
        if !self.scissors.is_empty() && rects_eq(&self.scissors, rects) {
            return false;
        }
        self.scissors.clear();
        self.scissors.extend_from_slice(rects);
        true
    }

    pub(crate) fn set_scissors(&mut self, list: &HostList, rects: &[RECT]) {
        let was_hidden = std::mem::take(&mut self.quad_hidden);
        if self.cache_scissors(rects) || was_hidden {
            crate::draw::scissors(list, rects);
        }
    }

    fn cache_blend_factor(&mut self, factor: Option<&[f32; 4]>) -> bool {
        if let (Some(prev), Some(next)) = (self.blend, factor)
            && f32_array_eq(&prev, next)
        {
            return false;
        }
        self.blend = factor.copied();
        true
    }

    pub(crate) fn set_blend_factor(&mut self, list: &HostList, factor: Option<&[f32; 4]>) {
        if self.cache_blend_factor(factor) {
            crate::draw::blend_factor(list, factor);
        }
    }

    fn cache_stencil_ref(&mut self, reference: u32) -> bool {
        if self.stencil == Some(reference) {
            return false;
        }
        self.stencil = Some(reference);
        true
    }

    pub(crate) fn set_stencil_ref(&mut self, list: &HostList, reference: u32) {
        if self.cache_stencil_ref(reference) {
            crate::draw::stencil_ref(list, reference);
        }
    }

    fn cache_depth_bounds(&mut self, min: f32, max: f32) -> bool {
        if let Some(prev) = self.depth_bounds
            && f32_array_eq(&prev, &[min, max])
        {
            return false;
        }
        self.depth_bounds = Some([min, max]);
        true
    }

    pub(crate) fn set_depth_bounds(&mut self, list: &HostList, min: f32, max: f32) {
        if self.cache_depth_bounds(min, max) {
            crate::draw::depth_bounds(list, min, max);
        }
    }

    /// Work of the layer's recorded on the host list set its own compute root signature and
    /// pipeline (`crate::rt`): the next dispatch sets the title's again.
    pub(crate) fn host_compute_lost(&mut self) {
        self.host_pipeline = 0;
        self.host_roots[1] = 0;
    }

    /// Like [`State::host_compute_lost`], and the host descriptor heaps were also replaced
    /// (for instance by [`crate::rt_omm_bake::record_prepared_on_host`]).
    pub(crate) fn host_heaps_and_compute_lost(&mut self) {
        self.host_pipeline = 0;
        self.host_roots[1] = 0;
        self.host_heaps = [0, 0];
    }

    /// `list` is a new host list that continues the title's list (it was
    /// cut at a wait for a memory value, `crate::list::cut`): a new host
    /// list has nothing set, so what the title set so far is set again.
    /// The pipeline, the root signatures and the heaps are set by the next
    /// draw or dispatch (`bind`, which is told here that the host list has
    /// none); root arguments, vertex and index buffers are set by every
    /// draw anyway. The dynamic descriptor slots and the lists that name
    /// them stay: the parts before the cut have not run yet, and they are
    /// given back when the title's list has run or is reset.
    pub(crate) fn replay(&mut self, list: &HostList) {
        self.mark_used();
        crate::cardzones::own(list, crate::cardzones::START);
        self.part += 1;
        for block in &mut self.upload_blocks {
            block.copy = None;
        }
        self.set_again(list);
    }

    /// The title's list ends and its next one, begun with `pipeline`, goes on
    /// in the same host list (`crate::list` `seam`). D3D12 gives a new list
    /// nothing of the one before: all the title set goes, and what of it
    /// stands on the host list by its own call is put back to what a new host
    /// list has. What the host list still has beyond that (pipeline, root
    /// signatures and arguments, heaps, buffers) stays noted as before: it is
    /// compared with what the next draw asks, so what is equal is not sent
    /// again. (A root argument the next list never sets, and reads all the
    /// same, is undefined in D3D12; it would find the one before's.) What the
    /// commands so far name is held as before.
    pub(crate) fn seam(&mut self, list: &HostList, pipeline: This) {
        self.mark_used();
        self.set_pipeline(pipeline);
        self.quad_bits = 0;
        self.hud_radar_group = 0;
        self.heaps = [0; 2];
        self.graphics.clear();
        self.compute.clear();
        for slot in self.table_slots.iter_mut().flatten() {
            // (Bound again with no fill it asks anew what describes it.)
            slot.table = 0;
            slot.described = Described::None;
        }
        self.vertex = [VertexView::default(); 32];
        self.index = IndexView::default();
        self.input_vertex = None;
        self.input_index = None;
        if std::mem::take(&mut self.targets_set) {
            // SAFETY: an open list.
            unsafe { list.list.OMSetRenderTargets(0, None, false, None) };
        }
        self.targets.clear();
        self.target_handles.clear();
        self.target_views.clear();
        self.depth = 0;
        self.depth_handle = 0;
        self.depth_view = None;
        self.depth_state = 0;
        self.targets_key = 0;
        self.targets_noted = None;
        if std::mem::take(&mut self.topology_set) {
            // SAFETY: an open list.
            unsafe { list.list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY(0)) };
        }
        self.topology = 0;
        // (Of no size: nothing is drawn in them, as with none set.)
        if !self.viewports.is_empty() {
            self.viewports.clear();
            crate::draw::viewports(list, &[D3D12_VIEWPORT::default()]);
        }
        self.quad_hidden = false;
        self.hud_scissors.clear();
        if !self.scissors.is_empty() {
            self.scissors.clear();
            crate::draw::scissors(list, &[RECT::default()]);
        }
        if self.blend.take().is_some() {
            // (Written out: with none given, which D3D12 takes for the same,
            // the driver faulted on a real host list.)
            crate::draw::blend_factor(list, Some(&[1.0; 4]));
        }
        if self.stencil.take().is_some() {
            crate::draw::stencil_ref(list, 0);
        }
        if self.depth_bounds.take().is_some() {
            crate::draw::depth_bounds(list, 0.0, 1.0);
        }
    }

    /// Something not of ours recorded into `list` and left it in a state of
    /// its own (NGX, `crate::dlss`): marks host bindings lost and re-emits the
    /// title's fixed-function state once.
    pub(crate) fn after_foreign(&mut self, list: &HostList) {
        self.set_again(list);
    }

    /// Marks all host-list state (pipeline, root signatures, descriptor heaps,
    /// vertex/index buffers) unknown after a foreign pass without re-emitting
    /// fixed-function state yet, so an immediate follow-up pass (such as
    /// [`crate::sharpen::record`]) can bind the title's heaps once and
    /// [`Self::restore_fixed_state`] runs once after the sequence finishes.
    pub(crate) fn foreign_host_lost(&mut self, list: &HostList) {
        self.host_pipeline = 0;
        self.host_roots = [0; 2];
        self.host_heaps = [0; 2];
        self.input_vertex = None;
        self.input_index = None;
        self.host_input.clear();
        list.set_bound_view_heap(0);
        let _ = list.pass_state_left();
    }

    /// Marks descriptor heaps, root signatures and pipeline unknown after a
    /// pass switched away to its own descriptor heap.
    pub(crate) fn foreign_heaps_and_roots_lost(&mut self, list: &HostList) {
        self.host_pipeline = 0;
        self.host_roots = [0; 2];
        self.host_heaps = [0; 2];
        list.set_bound_view_heap(0);
    }

    fn restore_graphics_targets_and_raster(&mut self, list: &HostList) {
        if self.targets_set {
            self.targets_viewed(list);
        } else {
            // The title set none: none of ours stays set (the depth target
            // of the pass that draws a twin into its depth plane).
            // SAFETY: an open list.
            unsafe { list.list.OMSetRenderTargets(0, None, false, None) };
        }
        if self.topology_set {
            emit_topology(list, self.topology);
        }
        if !self.viewports.is_empty() {
            crate::draw::viewports(list, &self.viewports);
        }
        self.quad_hidden = false;
        if !self.scissors.is_empty() {
            crate::draw::scissors(list, &self.scissors);
        }
    }

    /// Re-emits the title's fixed-function state onto `list` without wiping
    /// `host_heaps` (preserving title heaps bound by a follow-up pass such as
    /// [`crate::sharpen::record`]).
    pub(crate) fn restore_fixed_state(&mut self, list: &HostList) {
        self.restore_graphics_targets_and_raster(list);
        if let Some(factor) = self.blend {
            crate::draw::blend_factor(list, Some(&factor));
        }
        if let Some(reference) = self.stencil {
            crate::draw::stencil_ref(list, reference);
        }
        if let Some([min, max]) = self.depth_bounds {
            crate::draw::depth_bounds(list, min, max);
        }
    }

    /// Restores only the graphics state clobbered by [`HostList::twin_out`]
    /// when `record_plane_pass` kept the title's bound descriptor heaps.
    fn after_plane_pass_same_heap(&mut self, list: &HostList) {
        self.host_pipeline = 0;
        self.host_roots[0] = 0;
        self.restore_graphics_targets_and_raster(list);
    }

    fn set_again(&mut self, list: &HostList) {
        self.foreign_host_lost(list);
        self.restore_fixed_state(list);
    }

    /// Ensures the title's descriptor heaps (`self.heaps`) are bound on
    /// `list`, keeping `host_heaps` and `list.bound_view_heap` in sync.
    pub(crate) fn ensure_title_heaps(&mut self, list: &HostList) {
        if self.host_heaps != self.heaps {
            let mut heaps: [Option<ID3D12DescriptorHeap>; 2] = [None, None];
            let mut n = 0usize;
            let mut bound_view = 0usize;
            for (i, &h) in self.heaps.iter().enumerate() {
                if h != 0
                    && let Some(host_heap) = crate::descriptor::heap(h as This).host()
                    && let Some(heap) = &host_heap.heap
                {
                    list.keep(heap);
                    if i == 0 {
                        bound_view = h;
                    }
                    if n < heaps.len() {
                        heaps[n] = Some(heap.clone());
                        n += 1;
                    }
                }
            }
            // Covers title-heap binds even when the shader has no staged
            // lists. The token follows the recorded state through submission
            // and is ended on completion, reset or discard.
            if bound_view != 0 {
                self.live.begin();
            }
            // SAFETY: an open list and shader-visible heaps.
            unsafe { list.list.SetDescriptorHeaps(&heaps[..n]) };
            // (Heaps with no view heap among them, a sampler heap alone, are
            // not set again by the next draw: no pass may take their place.)
            list.set_bound_view_heap(if bound_view == 0 { crate::host::HEAPS_KEPT } else { bound_view });
            self.host_heaps = self.heaps;
            self.host_roots = [0; 2];
        }
    }

    /// Allocates `n` contiguous dynamic slots in the currently set title view
    /// heap (`self.heaps[0]`) and holds them until the list runs or resets.
    pub(crate) fn alloc_dynamic_views(
        &mut self,
        n: u32,
    ) -> Option<(D3D12_CPU_DESCRIPTOR_HANDLE, D3D12_GPU_DESCRIPTOR_HANDLE, u32)> {
        let heap = self.heaps[0];
        let (first, cpu, gpu, step) = crate::descriptor::take_dynamic(heap, n)?;
        self.dynamic.push((heap, first, n));
        #[cfg(feature = "diagnostics")]
        crate::descriptor::host::drawstat::add(crate::descriptor::host::drawstat::LIST_SINGLES, u64::from(n));
        Some((cpu, gpu, step))
    }

    /// The user-data value of a root argument, as translated shaders read
    /// it: a table's byte offset in its heap, a constant's value.
    fn user_value(&self, compute: bool, slot: u8, root: RootType, dword: u32) -> u32 {
        match (self.roots_ref(compute).get(usize::from(slot)), root) {
            (Some(Root::Table(handle)), RootType::Table) => match self.heap_of(*handle) {
                Some(heap) => (handle - heap.start) as u32,
                None => {
                    once!(
                        handle = format_args!("{handle:#x}"),
                        "descriptor table: outside the bound heaps, read as 0"
                    );
                    0
                }
            },
            (Some(Root::Constants(c)), RootType::Constants) => {
                c.get(dword as usize).copied().unwrap_or(0)
            }
            // The host's own ([`Self::host_word`]): no root argument.
            (_, RootType::Other(_)) => 0,
            _ => {
                once!(
                    slot,
                    ?root,
                    "root argument: a shader reads one the title did not set, it reads 0"
                );
                0
            }
        }
    }

    /// The title address of the ray-tracing structure the view at dword `dword` of the
    /// descriptor table of root parameter `slot` names (`crate::bvh::structure_view`).
    fn structure_view_address(&self, compute: bool, slot: u8, dword: u32) -> Option<u64> {
        let Some(&Root::Table(table)) = self.roots_ref(compute).get(usize::from(slot)) else {
            return None;
        };
        crate::descriptor::view(table + u64::from(dword) * 4).as_ref().and_then(crate::bvh::structure_view)
    }

    /// A user-data dword the host computes for a translated shader
    /// (`larp_shader::emit::USER_MEMORY_BASE`, `USER_VIEW_ADDRESS`).
    fn host_word(
        &self,
        compute: bool,
        kind: u32,
        slot: u8,
        dword: u32,
        memory: Option<&crate::memory::Ready>,
    ) -> u32 {
        use larp_shader::emit::{
            USER_GROUP_BASE, USER_MEMORY_BASE, USER_QUAD_MASK, USER_VIEW_ADDRESS, USER_VIEW_BIAS,
            USER_ZERO,
        };
        // Set between the parts of a large dispatch (`group_base`).
        if kind == USER_GROUP_BASE {
            return 0;
        }
        // Added to the row of every other user-data read (`USER_ZERO`).
        if kind == USER_ZERO {
            return 0;
        }
        // The pixels of the quad the draw enables ([`State::quad_pipeline`]).
        if kind == USER_QUAD_MASK {
            return self.quad_bits;
        }
        if kind == USER_MEMORY_BASE {
            return memory.map_or(0, |m| m.base);
        }
        if kind == USER_VIEW_BIAS {
            // ([`view_bias`]; a bind takes it with the list's memo,
            // `State::bind`.)
            return view_bias(self.roots_ref(compute), &self.upload_blocks, slot, |a| {
                crate::descriptor::host::find_in_list(a, 1).map(|s| {
                    // SAFETY: a live buffer.
                    let base = unsafe { s.buffer.GetGPUVirtualAddress() };
                    ((s.gpu(a) - base) & 15) as u32
                })
            });
        }
        if kind.wrapping_sub(larp_shader::emit::sites::USER_RTAS) < u32::from(larp_shader::emit::sites::RTAS_VIEWS) {
            // The host structure view a ray query traces (`bind` binds it); the shader
            // does not read the dword.
            return 0;
        }
        if kind != USER_VIEW_ADDRESS && kind != USER_VIEW_ADDRESS + 1 {
            once!(kind, "host value: a shader reads one this build does not know, it reads 0");
            return 0;
        }
        // The title address of the buffer view at that dword of the table,
        // or of the ray-tracing structure a view names (the passes that walk
        // structures read the view's address dwords as numbers).
        let view = match self.roots_ref(compute).get(usize::from(slot)) {
            Some(&Root::Table(table)) => crate::descriptor::view(table + u64::from(dword) * 4),
            _ => None,
        };
        let address = view
            .as_ref()
            .and_then(|view| {
                crate::descriptor::host::buffer_range(view)
                    .map(|range| range.0)
                    .or_else(|| crate::bvh::structure_view(view))
            })
            .unwrap_or(0);
        if address == 0 {
            once!(slot, dword, view = ?view, "buffer view address: a shader takes it of a view that is not there, it reads 0");
        }
        if kind == USER_VIEW_ADDRESS {
            address as u32
        } else {
            (address >> 32) as u32
        }
    }

    /// For a shader that reads title memory by address
    /// ([`crate::memory`]): its directory, fault notes and view slots,
    /// with the pages of the root views the list has set made ready.
    fn memory_ready(
        &mut self,
        list: &HostList,
        compute: bool,
        writes: bool,
    ) -> Option<crate::memory::Ready> {
        let heap = match self.heaps[0] {
            0 => None,
            h => crate::descriptor::heap(h as This).host(),
        }?;
        let mut addresses = std::mem::take(&mut self.scratch.addresses);
        let mut constants = std::mem::take(&mut self.scratch.constants);
        addresses.clear();
        constants.clear();
        for root in self.roots_ref(compute) {
            match root {
                Root::View(address, _) => addresses.push(*address),
                Root::Constants(values) => constants.extend_from_slice(values),
                _ => {}
            }
        }
        let ready = crate::memory::ready(list, heap, &addresses, &constants, writes);
        self.scratch.addresses = addresses;
        self.scratch.constants = constants;
        ready
    }

    /// The bound heap holding `handle`.
    fn heap_of(&self, handle: u64) -> Option<&'static crate::descriptor::Heap> {
        self.heaps
            .iter()
            .filter(|&&h| h != 0)
            .map(|&h| crate::descriptor::heap(h as This))
            .find(|h| h.index(handle).is_some())
    }

    /// Brings the host list up to date for a draw; false if the draw cannot
    /// run on the host.
    fn prepare(&mut self, list: &HostList, indexed: bool) -> Option<SamplerGuards> {
        self.prepare_for(list, indexed, false)
    }

    /// As [`State::prepare`], for draws (`mesh` false) or mesh dispatches.
    fn prepare_for(&mut self, list: &HostList, indexed: bool, mesh: bool) -> Option<SamplerGuards> {
        if crate::pipeline::is_skipped(self.pipeline as This) {
            return None;
        }
        let p = match &self.cached_pipeline {
            Some((id, cached)) if *id == self.pipeline && self.pipeline != 0 => cached.clone(),
            _ => {
                let Some(made) = crate::pipeline::host_pipeline(self.pipeline as This) else {
                    return None;
                };
                self.cached_pipeline = Some((self.pipeline, made.clone()));
                made
            }
        };
        if p.compute || p.mesh != mesh {
            once!(mesh, "draw: a draw or mesh dispatch with another kind of pipeline is dropped");
            return None;
        }
        self.prepare_with(list, &p, indexed)
    }

    /// [`State::prepare_for`] when the caller has already resolved `p` and
    /// validated its kind (avoids repeating `is_skipped` and `host_pipeline`
    /// lookups on the indirect path).
    fn prepare_with(&mut self, list: &HostList, p: &HostPipeline, indexed: bool) -> Option<SamplerGuards> {
        if p.rects && self.topology != RECTANGLES {
            // Its geometry stage would turn each triangle into a rectangle.
            once!("rectangle pipeline: drawn with another topology");
        }
        if std::mem::take(&mut self.quad_hidden) && !self.scissors.is_empty() {
            crate::draw::scissors(list, &self.scissors);
        }
        let (variant, hide) = self.quad_pipeline_hiding(p);
        let p = variant.as_deref().unwrap_or(p);
        let sampler_guards = self.bind(list, p, false)?;
        if !self.input_buffers(list, p.slots, indexed) {
            return None;
        }
        if hide {
            let empty = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            let rects = [empty; 16];
            crate::draw::scissors(list, &rects[..self.scissors.len().clamp(1, 16)]);
            self.quad_hidden = true;
        }
        self.targets_used(list);
        #[cfg(feature = "diagnostics")]
        {
            use std::hash::{Hash, Hasher};
            let mut key = std::collections::hash_map::DefaultHasher::new();
            (&self.target_handles, self.depth_handle).hash(&mut key);
            crate::barriers::drawn(list, key.finish());
        }
        Some(sampler_guards)
    }

    /// The vertex buffers the pipeline's input layout reads (`slots`) and,
    /// for an indexed draw, the index buffer, on the host list, each brought
    /// up to date when the list is submitted. Recorded where the title set
    /// them anew or what a recording rests on moved ([`InputKey`]); a draw
    /// that finds both as recorded notes its use of the copies and records
    /// nothing. False if the index buffer has no host copy (the draw is
    /// dropped).
    fn input_buffers(&mut self, list: &HostList, slots: u32, indexed: bool) -> bool {
        let l = &list.list;
        // Before the finds: a change they do not see moves the count after.
        let at = (list.refresh_key(), crate::descriptor::stage::buffer_seq(), crate::frame::current());
        let vertex_key = (at.0, at.1, at.2, slots);
        let index_key = (at.0, at.1, at.2, 0);
        let vertex_stands = self.input_vertex == Some(vertex_key);
        let index_stands = !indexed || self.input_index == Some(index_key);
        // What stands: its copies' use noted. In release builds, non-uploaded
        // copies already had `used_again()` stamped for `at.2` (this frame) on
        // the draw that recorded them and have no open write lock to track.
        for (index, shadow, address, len) in &self.input_copies {
            let (stands, who) = if *index { (indexed && index_stands, Who::Index) } else { (vertex_stands, Who::Vertex) };
            if stands && (cfg!(feature = "diagnostics") || shadow.has_uploaded()) {
                shadow.used_by(list, *address, *len, Ask::sized(who, *len));
            }
        }
        #[cfg(feature = "diagnostics")]
        INPUT_SETS[usize::from(vertex_stands && index_stands)].fetch_add(1, Ordering::Relaxed);
        if !vertex_stands {
            self.input_vertex = None;
            self.input_copies.retain(|c| c.0);
            // Whether every slot the layout reads got its host copy (one
            // without is asked again by the next draw).
            let mut whole = true;
            let mut views = [D3D12_VERTEX_BUFFER_VIEW::default(); 32];
            let mut count = 0;
            for (slot, (view, &v)) in views.iter_mut().zip(&self.vertex).enumerate() {
                if slots & 1 << slot == 0 {
                    continue;
                }
                count = slot + 1;
                if v.address == 0 || v.size == 0 {
                    continue;
                }
                let Some(shadow) = self.memo.find(v.address, u64::from(v.size), Asker::Vertex) else {
                    whole = false;
                    continue;
                };
                // Clip to the host copy's remaining room so GPU vertex reads
                // can never overrun the end of the shadow buffer.
                let room = shadow.room(v.address).min(u64::from(v.size));
                if room == 0 {
                    crate::cardzones::skipped(0);
                    whole = false;
                    continue;
                }
                shadow.refresh(list, v.address, room, Ask::sized(Who::Vertex, room));
                *view = D3D12_VERTEX_BUFFER_VIEW {
                    BufferLocation: shadow.gpu(v.address),
                    SizeInBytes: room as u32,
                    StrideInBytes: v.stride,
                };
                self.input_copies.push((false, shadow, v.address, room));
            }
            let emit_vb = count > 0
                && !vertex_views_match(
                    &self.host_input.vertex,
                    self.host_input.vertex_count,
                    &views[..count],
                );
            if emit_vb {
                // SAFETY: an open list; the views name live host buffers.
                unsafe {
                    l.IASetVertexBuffers(0, Some(&views[..count]));
                }
                self.host_input.vertex[..count].copy_from_slice(&views[..count]);
                self.host_input.vertex_count = count as u8;
            }
            if whole {
                self.input_vertex = Some(vertex_key);
            }
        }
        if !index_stands {
            self.input_index = None;
            self.input_copies.retain(|c| !c.0);
            let v = self.index;
            let Some(shadow) = self.memo.find(v.address, u64::from(v.size), Asker::Index) else {
                return false;
            };
            // Clip to the host copy's remaining room so GPU index reads
            // can never overrun the end of the shadow buffer.
            let room = shadow.room(v.address).min(u64::from(v.size));
            if room == 0 {
                crate::cardzones::skipped(1);
                return false;
            }
            shadow.refresh(list, v.address, room, Ask::sized(Who::Index, room));
            let view = D3D12_INDEX_BUFFER_VIEW {
                BufferLocation: shadow.gpu(v.address),
                SizeInBytes: room as u32,
                Format: DXGI_FORMAT(v.format as i32),
            };
            if !index_view_match(self.host_input.index, view) {
                // SAFETY: an open list; the view names a live host buffer.
                unsafe { l.IASetIndexBuffer(Some(&view)) };
                self.host_input.index = Some(view);
            }
            self.input_copies.push((true, shadow, v.address, room));
            self.input_index = Some(index_key);
        }
        true
    }

    /// The render targets and the depth texture noted as the draw uses
    /// them (`HostList::uses`: the title's barriers have them in the
    /// layouts it needs), unless the list's last uses are as the last note
    /// of these targets left them.
    fn targets_used(&mut self, list: &HostList) {
        #[cfg(feature = "diagnostics")]
        use crate::descriptor::host::drawstat;
        const RENDER_TARGET: u32 = 0x4;
        let depth_state = if self.depth == 0 { 0 } else { self.depth_state };
        if self.targets_noted == Some((list.uses_key(), depth_state)) {
            #[cfg(feature = "diagnostics")]
            {
                drawstat::add(drawstat::TARGETS_SKIPPED, 1);
                self.check_targets(list, RENDER_TARGET, depth_state);
            }
            return;
        }
        for &t in &self.targets {
            crate::list::uses(list, t as This, RENDER_TARGET);
        }
        if self.depth != 0 {
            crate::list::uses(list, self.depth as This, depth_state);
        }
        self.targets_noted = Some((list.uses_key(), depth_state));
        #[cfg(feature = "diagnostics")]
        drawstat::add(drawstat::TARGETS_NOTED, 1);
    }

    /// Diagnostics builds, at skipped notes: each target and the
    /// depth texture looked up in the list's last uses; one whose last use
    /// is another than the draw's counted, the first 16 said.
    #[cfg(feature = "diagnostics")]
    fn check_targets(&self, list: &HostList, target_state: u32, depth_state: u32) {
        use crate::descriptor::host::drawstat;
        let wanted = self
            .targets
            .iter()
            .map(|&t| (t, target_state))
            .chain((self.depth != 0).then_some((self.depth, depth_state)));
        for (t, state) in wanted {
            let Some(copy) = crate::resource::host_copy_made(t as This) else { continue };
            drawstat::add(drawstat::TARGETS_COMPARED, 1);
            let want = crate::host::use_class(crate::host::legal_for(copy.flags(), state));
            let found = list.last_use(&copy);
            if found == Some(want) {
                continue;
            }
            drawstat::add(drawstat::TARGETS_DIFFERENT, 1);
            static SAID: AtomicU64 = AtomicU64::new(0);
            if SAID.fetch_add(1, Ordering::Relaxed) < 16 {
                tracing::warn!(
                    texture = format_args!("{t:#x}"),
                    wanted = format_args!("{want:#x}"),
                    found = ?found,
                    key = ?list.uses_key(),
                    "bind path check: a draw skipped the note of its targets with a target last used otherwise (the \
                     first 16 are said)"
                );
            }
        }
    }

    /// A descriptor a shader reads through a table: its host slot made if
    /// it changed, constant data copied, textures made readable.
    /// What draws and dispatches share: heaps, our root signature, the
    /// pipeline, and per stage the user data, root views and the
    /// descriptors its tables hold.
    /// False if the draw or dispatch must not run: a root SRV it reads
    /// could not be given a view.
    pub(crate) fn bind(
        &mut self,
        list: &HostList,
        p: &HostPipeline,
        compute: bool,
    ) -> Option<SamplerGuards> {
        let _zone = larp_tracy::zone_fine!("draw: bind (pipeline, roots, tables)");
        // Scope thread-local weak shadow lookups (`descriptor::host::find_in_list`)
        // to this list while binding this draw/dispatch (zero TLS traffic when off).
        let _memo = crate::descriptor::host::copy_memo()
            .then(|| crate::descriptor::host::memo_scope(std::ptr::from_ref(list) as usize));
        if crate::list::ahead()
            && let Some(why) = goes_by_order(p, compute, |records| self.rt_records_gpu_written(records))
        {
            // (No lock is held here yet.)
            crate::list::in_order(why);
        }
        let l = &list.list;
        // The pass that gave a depth plane what shaders wrote to its twin
        // (`HostList::twin_out`) left the list with state of its own.
        match list.pass_state_left() {
            crate::host::PassState::None => {}
            crate::host::PassState::Graphics => self.after_plane_pass_same_heap(list),
            crate::host::PassState::All => self.set_again(list),
        }
        if crate::dlssfg::counts_drawing() {
            list.note_work(compute, self.depth != 0);
        }
        if compute || crate::cardzones::draws_by_pipeline() {
            crate::cardzones::mark(list, p.pso.as_raw() as u64, || crate::cardzones::pipeline(p));
        } else {
            crate::cardzones::mark(list, self.targets_key | 2, || self.targets_name());
        }
        if crate::rrguide::capturing() {
            // (Ray Reconstruction's G-buffer: which program writes it.)
            crate::rrguide::binding(compute.then(|| crate::cardzones::pipeline_name(p)));
        }
        if !compute
            && crate::rrrays::looking()
            && let Some(lighting) = p.stages.last().filter(|s| s.shader.hash == crate::rrrays::LIGHTING)
        {
            // (Behind a save of the reflection rays only.)
            let view = self.view_named(lighting, false, ResourceType::Srv, crate::rrrays::LIT_BY);
            crate::rrrays::light_reads(view);
        }
        if CAST_USE_DIRTY.get() {
            CAST_USE.with_borrow_mut(CastUse::clear);
            CAST_USE_DIRTY.set(false);
        }
        #[cfg(feature = "diagnostics")]
        self.watch_picks(p, compute);
        // Heaps first: a root signature with directly indexed heaps must be
        // set after them.
        self.ensure_title_heaps(list);
        let root = p.root.as_raw() as usize;
        self.bind_root_if_changed(compute, root, || {
            // SAFETY: an open list and a live root signature.
            unsafe {
                if compute {
                    l.SetComputeRootSignature(&p.root);
                } else {
                    l.SetGraphicsRootSignature(&p.root);
                }
            }
        });
        // By host object: a title pipeline released and another made at its
        // address is another host pipeline (the list keeps the old one).
        // Keep a live COM ref to `p.pso` and `p.root` on `list` BEFORE calling
        // `SetPipelineState(&p.pso)` so a concurrent title `Release()` can never
        // race with `nvwgf2umx.dll` reading the PSO's shader stages.
        let pso_raw = p.pso.as_raw() as usize;
        if self.host_pipeline != pso_raw {
            crate::tablefill::add(crate::tablefill::N::PipelineSets, 1);
            crate::tablefill::add(crate::tablefill::N::PipelineSetsBack, u64::from(self.host_pipeline == 0));
            if should_note_pipeline(&mut self.noted_pipelines, list.id(), pso_raw) {
                list.used_pipeline(&p.name);
                // The title may release the pipeline before it submits the list.
                // (Once per list each with LARP_BIND_FAST=1: `crate::bindfast`.)
                if !crate::bindfast::on() || self.noted.first(list.id(), pso_raw, root, &p.name) {
                    list.keep_pair(&p.pso, &p.root);
                }
            }
            // SAFETY: an open list and a live pipeline kept alive on `list`.
            unsafe { l.SetPipelineState(&p.pso) };
            self.host_pipeline = pso_raw;
        }
        let mut sampler_guards = SamplerGuards::new();
        let mut samplers_unbroken = true;
        // Hoist per-draw invariant view-heap, live-serial, and seen Counts
        // setup once across all stages (VS/MS + PS) instead of repeating it
        // 2–3× per draw.
        let mut list_now = Counts::default();
        let list_ctx = if p.stages.iter().any(|s| s.plan.lists) {
            match self.heaps[0] {
                0 => None,
                h => {
                    let heap = crate::descriptor::heap(h as This);
                    heap.host().map(|host| {
                        let heap_key = std::ptr::from_ref(heap) as usize;
                        let staged_here = if self.last_staged_heap.0 == heap_key {
                            self.last_staged_heap.1
                        } else {
                            let here = host.heap.as_ref().is_some_and(crate::descriptor::stage::region_in);
                            self.last_staged_heap = (heap_key, here);
                            here
                        };
                        let live = self.live.begin();
                        self.seen.begin(list, live);
                        let moved = crate::descriptor::stage::moved();
                        self.seen.refreshes_now(list);
                        self.seen.textures_now(list);
                        self.seen.objects_now();
                        list_now = Counts {
                            moved,
                            buffers: self.seen.buffers_emptied,
                            textures: self.seen.textures_emptied,
                            objects: self.seen.objects_emptied,
                        };
                        (heap, host, heap_key, staged_here, list.id(), self.live.serial())
                    })
                }
            }
        } else {
            None
        };
        for stage in &p.stages {
            let t = stage.translated();
            let plan = &stage.plan;
            // Diagnostics, with the fed heap's check: what the stage's roots
            // and tables ask of the fed heap is this program's.
            #[cfg(feature = "diagnostics")]
            let _fed = crate::heapfeed::Binding::stage(stage.shader.stage, &stage.shader.hash);
            #[cfg(feature = "diagnostics")]
            if plan.memory || plan.structures {
                crate::bvh::walker_bound(&stage.shader.hash);
            }
            if stage.walks_listed {
                crate::rt::walks_bound(&stage.shader.hash);
            }
            // Structures it picks from the view heap: kept for the list, or the dispatch is
            // dropped before the host side is ready.
            if stage.heap_structures
                && !crate::rt::heap_structures_cached(list, &stage.shader.hash, &mut self.rt_heap_ok)
            {
                return None;
            }
            // A program that reads title memory by address and traces no host structure walks
            // the console's structures, which nothing builds.
            if plan.memory && !plan.structures {
                crate::rt::walks_unbuilt(&stage.shader.hash);
            }
            STORES.set(t.stores);
            #[cfg(feature = "diagnostics")]
            crate::nullviews::begin();
            // A stage that reads a view descriptor through a table reads
            // its view tables through lists (`t<SLOT_TABLES>`).
            let mut made = std::mem::take(&mut self.scratch.made);
            made.clear();
            let list_view = if plan.lists {
                self.table_lists(
                    list,
                    t,
                    plan,
                    compute,
                    list_ctx,
                    &mut list_now,
                    &mut made,
                    &mut sampler_guards,
                    &mut samplers_unbroken,
                )
            } else {
                #[cfg(feature = "diagnostics")]
                if !plan.table_used.is_empty() {
                    crate::descriptor::host::drawstat::add(crate::descriptor::host::drawstat::LIST_NONE, 1);
                }
                if !self.sampler_tables(list, &plan.table_used, compute, &mut sampler_guards) {
                    samplers_unbroken = false;
                }
                None
            };
            #[cfg(feature = "diagnostics")]
            crate::nullviews::end(stage.shader.stage, &stage.shader.hash);
            STORES.set(true);
            if plan.lists && list_view.is_none() {
                once!(
                    "draw: dropped, its tables' lists could not be made (a table nothing described, no scratch memory or \
                     no free slot)"
                );
                self.scratch.made = made;
                return None;
            }
            // What the shader stores through root views and raw addresses is
            // copied back into title memory afterwards.
            let writes = t.stores;
            // Title memory by address: what the shader finds it by.
            let memory = if plan.memory {
                // A shader that stores only through its views declares no copy of title memory
                // by address written (every one was, each list: GBs a frame compared on the
                // CPU).
                let writes = writes && t.stores_by_address;
                let Some(ready) = self.memory_ready(list, compute, writes) else {
                    once!("draw: dropped, its shader reads title memory by address and no view heap holds its views");
                    self.scratch.made = made;
                    return None;
                };
                Some(ready)
            } else {
                None
            };
            if let Some((param, dwords)) = stage.user_data {
                let mut values_buf = UserDataValues::take(dwords as usize, &mut self.scratch.values);
                let values = values_buf.as_mut_slice();
                for u in &t.host.user_data {
                    if u.root == RootType::Other(larp_shader::emit::USER_VIEW_BIAS) {
                        let roots = if compute { &self.compute } else { &self.graphics };
                        values[u.index as usize] = view_bias(roots, &self.upload_blocks, u.slot, |a| {
                            self.memo.find_ref(a, 1, Asker::ViewBias).map(|s| {
                                // SAFETY: a live buffer.
                                let base = unsafe { s.buffer.GetGPUVirtualAddress() };
                                ((s.gpu(a) - base) & 15) as u32
                            })
                        });
                        continue;
                    }
                    if let RootType::Other(kind) = u.root {
                        values[u.index as usize] =
                            self.host_word(compute, kind, u.slot, u.dword, memory.as_ref());
                        continue;
                    }
                    let listed = if u.root == RootType::Table {
                        made.iter().find(|m| m.0 == u.slot)
                    } else {
                        None
                    };
                    values[u.index as usize] = match listed {
                        Some(&(_, offset)) => offset,
                        None => self.user_value(compute, u.slot, u.root, u.dword),
                    };
                }
                // SAFETY: an open list; `values_buf` covers the parameter.
                unsafe { self.sent.constants(list, compute, param, values_buf.as_slice()) };
                values_buf.put_back(&mut self.scratch.values);
            }
            self.scratch.made = made;
            // The instance arrays of the top levels bound to the structure views (`crate::rt`).
            let mut arrays = [None; larp_shader::emit::sites::RTAS_VIEWS as usize];
            for (views, srv) in [(&stage.root_cbvs, false), (&stage.root_srvs, true)] {
                for &(slot, param) in views {
                    if srv && slot == larp_shader::emit::SLOT_MEMORY {
                        // Ours: the directory of title memory by address.
                        if let Some(m) = &memory {
                            // SAFETY: an open list; the directory lives as
                            // long as the process and the list holds it.
                            unsafe { self.sent.set(list, compute, param, Arg::Srv, m.directory) };
                        }
                        continue;
                    }
                    if srv && larp_shader::emit::sites::is_rtas_slot(slot) {
                        // Ours: the host top level of the structure view the shader's
                        // query traces (`crate::rt`).
                        let k = u32::from(slot - larp_shader::emit::sites::SLOT_RTAS);
                        let title = plan.structure_user[k as usize]
                            .and_then(|(slot, dword)| self.structure_view_address(compute, slot, dword));
                        let Some((gpu, array)) = crate::rt::structure(list, title, &stage.shader.hash, k) else {
                            return None;
                        };
                        // (its instance array, from the same look-up, for `u<SLOT_INSTANCES + k>`)
                        arrays[k as usize] = Some(array);
                        // SAFETY: an open list; the structure lives while the list holds it.
                        unsafe { self.sent.set(list, compute, param, Arg::Srv, gpu) };
                        continue;
                    }
                    if srv && slot == larp_shader::emit::SLOT_TABLES {
                        // Ours: the stage's table lists, a one-view table of
                        // the scratch chunk that holds them.
                        if let Some(handle) = list_view {
                            // SAFETY: an open list; the slot is in the bound
                            // view heap and the list holds the chunk.
                            unsafe { self.sent.set(list, compute, param, Arg::Table, handle.ptr) };
                        }
                        continue;
                    }
                    if srv && larp_shader::emit::is_direct_constant_slot(slot) {
                        // Ours: the constants of a table's constant view the shader reads at
                        // fixed offsets (`larp_shader::emit::DirectConstant`); none, the buffer
                        // of zeros, for the null view or no view.
                        let gpu = plan
                            .direct
                            .iter()
                            .find(|d| d.root_slot == slot)
                            .and_then(|&d| self.direct_constants(list, compute, d));
                        if !root_srv_at(&mut self.sent, list, gpu, param, compute) {
                            return None;
                        }
                        continue;
                    }
                    if srv && slot == larp_shader::emit::SLOT_STRIDES {
                        // Ours, not the title's: the shader picks buffers
                        // from the view heap by an index it computes.
                        match self.heap_buffers(list) {
                            // SAFETY: an open list; the table lives as long
                            // as the heap the list holds.
                            Some(gpu) => unsafe { self.sent.set(list, compute, param, Arg::Srv, gpu) },
                            None => once!("view heap: a shader picks buffers from one that is not set"),
                        }
                        continue;
                    }
                    if srv && slot == larp_shader::emit::SLOT_SHIFTS {
                        // Ours, not the title's: the bytes each raw buffer
                        // view of the bound view heap begins before the
                        // title's view, which the shader adds to its offsets.
                        match self.view_shifts(list) {
                            // SAFETY: an open list; the list holds the table.
                            Some(gpu) => unsafe { self.sent.set(list, compute, param, Arg::Srv, gpu) },
                            None => once!("view heap: a shader reads buffers through one that is not set"),
                        }
                        continue;
                    }
                    let Some(&Root::View(address, size)) = self.roots_ref(compute).get(usize::from(slot))
                    else {
                        once!(slot, "root view: a shader reads one the title did not set");
                        // A root view (SRV or CBV) left unset reads zeros
                        // rather than leaking a prior draw/dispatch's root view.
                        let kind = if srv { Arg::Srv } else { Arg::Cbv };
                        if !root_read_at(&mut self.sent, list, kind, None, param, compute) {
                            return None;
                        }
                        continue;
                    };
                    if srv {
                        #[cfg(feature = "diagnostics")]
                        crate::nullviews::clear();
                        // The shader adds the bytes a raw view begins early by.
                        let gpu = self.root_srv(list, address, size, plan.biased(slot));
                        if !root_srv_at(&mut self.sent, list, gpu, param, compute) {
                            return None;
                        }
                        #[cfg(feature = "diagnostics")]
                        crate::nullviews::root_made(stage.shader.stage, &stage.shader.hash);
                        continue;
                    }
                    // A constant buffer view inside a block the list handed
                    // out: the block's bytes (on 256 bytes of it only).
                    let block = (!self.upload_blocks.is_empty())
                        .then(|| self.upload_view(list, address))
                        .flatten()
                        .map(|(_, _, gpu, _)| gpu)
                        .filter(|gpu| gpu % 256 == 0);
                    let gpu = block.or_else(|| root_view(list, &mut self.memo, address, size));
                    if !root_read_at(&mut self.sent, list, Arg::Cbv, gpu, param, compute) {
                        return None;
                    }
                }
            }
            for &(slot, param) in &stage.root_uavs {
                if crate::rt::is_positions_slot(slot) {
                    // Ours: the positions' pool, or the instance array of the top level bound
                    // to structure view k (`crate::rt`; a replacement that declares positions).
                    let gpu = match crate::rt::instances_view(slot) {
                        Some(k) => arrays[k],
                        None => crate::rt::pool(),
                    };
                    let Some(gpu) = gpu else {
                        once!(slot, "dispatch: dropped, its shader reads positions the host side does not have (or its structure view is not bound)");
                        return None;
                    };
                    // SAFETY: an open list; the pool lives as long as the process, the array
                    // while the list holds it.
                    unsafe { self.sent.set(list, compute, param, Arg::Uav, gpu) };
                    continue;
                }
                if slot == larp_shader::emit::sites::SLOT_RT_COUNTS {
                    // Ours: comparison mode's counters (`crate::rt`).
                    let Some(gpu) = crate::rt::counters() else { return None };
                    // SAFETY: an open list; the buffer lives as long as the process.
                    unsafe { self.sent.set(list, compute, param, Arg::Uav, gpu) };
                    continue;
                }
                if slot == larp_shader::emit::SLOT_FAULTS {
                    // Ours: where shaders note the pages they found empty.
                    if let Some(m) = &memory {
                        // SAFETY: an open list; the buffer lives as long as
                        // the process and the list holds it.
                        unsafe { self.sent.set(list, compute, param, Arg::Uav, m.faults) };
                    }
                    continue;
                }
                let address = match self.roots_ref(compute).get(usize::from(slot)) {
                    Some(&Root::View(address, _)) => Some(address),
                    _ => {
                        once!(slot, "root view: a shader writes through one the title did not set");
                        None
                    }
                };
                #[cfg(feature = "diagnostics")]
                crate::nullviews::clear();
                if !self.root_uav(list, address, param, compute, writes) {
                    return None;
                }
                #[cfg(feature = "diagnostics")]
                crate::nullviews::root_made(stage.shader.stage, &stage.shader.hash);
            }
        }
        if !samplers_unbroken && !self.reverify_samplers(p, compute, &mut sampler_guards) {
            return None;
        }
        #[cfg(feature = "diagnostics")]
        if CAST_USE.with_borrow(|c| c.both) {
            crate::formatviews::both_ways(&p.name);
        }
        Some(sampler_guards)
    }

    /// Binds a root UAV: a raw unordered access view of the title buffer's
    /// host copy from `address` on, as a one-view table (a null view
    /// without an address, without a host copy shaders can write, or at an
    /// address not on 16 bytes). With `writes`, what the shader stored is copied
    /// back into title memory when the list has run. False if the draw
    /// must be dropped.
    /// shortcut: a root view has no size: the view, the refresh and the
    /// copy back cover all that is left of the title's buffer.
    fn root_uav(&mut self, list: &HostList, address: Option<u64>, param: u32, compute: bool, writes: bool) -> bool {
        const UNORDERED: i32 = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0;
        let find = |a: u64| {
            let s = crate::descriptor::host::find_in_list(a, 1)?;
            let flags = s.host_shape().1;
            if flags.0 & UNORDERED == 0 {
                once!("root UAV: of a buffer whose host copy shaders cannot write");
                return None;
            }
            Some(s)
        };
        let ready = |a: u64, s: &std::sync::Arc<crate::shadow::Shadow>| {
            let len = s.left(a);
            #[cfg(feature = "diagnostics")]
            crate::rootsize::used(true, a, 0, len, s.left(a));
            s.refresh(list, a, len, Ask::sizeless(Who::RootUav));
            if writes {
                s.gpu_writes(list, a, len);
            }
        };
        let heap = match self.heaps[0] {
            0 => None,
            h => Some(crate::descriptor::heap(h as This)),
        };
        let Some((heap, host)) = heap.and_then(|h| Some((h, h.host()?))) else {
            once!("draw: dropped, a root UAV without a bound view heap");
            return false;
        };
        let key = (std::ptr::from_ref(heap) as usize, address.unwrap_or(0), 0);
        let (index, shadow) = match self.root_uav_slots.get(&key) {
            Some((index, shadow)) => (*index, address.zip(shadow.clone())),
            None => {
                let shadow = address.and_then(|a| find(a).map(|s| (a, s)));
                let Some(index) = host.dynamic(1) else {
                    return false;
                };
                #[cfg(feature = "diagnostics")]
                crate::descriptor::host::drawstat::add(crate::descriptor::host::drawstat::SLOTS_ROOT_UAVS, 1);
                self.dynamic.push((key.0, index, 1));
                if let Some((a, s)) = &shadow {
                    let offset = s.offset(*a);
                    // Raw views start on 16 bytes: from the 16 bytes
                    // below, and the shader adds the rest to its offsets
                    // (`larp_shader::emit::USER_VIEW_BIAS`).
                    let bias = offset & 15;
                    let len = s.left(*a);
                    host.raw_uav_at(index, &s.buffer, offset - bias, len + bias);
                }
                if shadow.is_none() {
                    host.null_raw_uav_at(index);
                    #[cfg(feature = "diagnostics")]
                    if let Some(a) = address {
                        use crate::descriptor::host::buffer_null as w;
                        crate::nullviews::path(crate::nullviews::PATH_ROOT);
                        crate::nullviews::made_null(if crate::shadow::find(a, 1).is_some() { w::NOT_WRITABLE } else { w::NO_COPY });
                    }
                }
                self.root_uav_slots
                    .insert(key, (index, shadow.as_ref().map(|(_, s)| s.clone())));
                (index, shadow)
            }
        };
        if let Some((a, s)) = &shadow {
            ready(*a, s);
        }
        let handle = host.gpu_handle(index);
        // SAFETY: an open list; the slot is in the bound view heap.
        unsafe { self.sent.set(list, compute, param, Arg::Table, handle.ptr) };
        true
    }

    /// Where root SRV `d` of a stage reads its table's constant entry
    /// (`larp_shader::emit::DirectConstant`): the bytes a table's list would
    /// read there ([`direct_bytes`], [`table_constants`]), `d.end` bytes
    /// readable, kept by the table for the record it was found from ([`DirectAnswers`]) and
    /// found once per host list refresh epoch ([`DirectMemo`]); none (the buffer of
    /// zeros) for no view, the null view, a view of no buffer, or no memory for
    /// the bytes (said once).
    fn direct_constants(&mut self, list: &HostList, compute: bool, d: larp_shader::emit::DirectConstant) -> Option<u64> {
        #[cfg(feature = "diagnostics")]
        use crate::descriptor::host::drawstat;
        let param = usize::from(d.table_param);
        let Some(&Root::Table(table)) = self.roots_ref(compute).get(param) else {
            return None;
        };
        // (All read before the record.)
        let now = buffers_and_frame();
        let stamp = DirectStamp { list: list.refresh_key(), heap: self.heaps[0], table };
        let keeps = crate::perf_flags::direct_table();
        let kept = self.table_slots[usize::from(compute)]
            .get(param)
            .filter(|_| keeps)
            .and_then(|slot| slot.direct.get(stamp, now, d.entry, d.end));
        if let Some(gpu) = kept {
            crate::tablefill::add(crate::tablefill::N::DirectAsked, 1);
            crate::tablefill::add(crate::tablefill::N::DirectTable, 1);
            #[cfg(feature = "diagnostics")]
            self.direct_checked(list, now, table, d, gpu);
            return gpu;
        }
        // The entry as a table's list finds it (`stage_lists`, `list_entry`): in the bound
        // view heap, before its end.
        let heap = match self.heaps[0] {
            0 => return None,
            h => crate::descriptor::heap(h as This),
        };
        let host = heap.host()?;
        heap.index(table)?;
        if d.entry >= entries_in(heap, table) {
            return None;
        }
        let handle = table + u64::from(d.entry) * 32;
        let (words, address, size) = match crate::descriptor::constant_record(handle) {
            Some((words, address, size)) => (keeps.then_some(words), address, size),
            None => {
                let view = crate::descriptor::view(handle)?;
                // Diagnostics: another view's record at an entry read as constants (`list_entry`).
                #[cfg(feature = "diagnostics")]
                drawstat::add(drawstat::CONSTANTS_OTHER_RECORD, u64::from(!matches!(view, View::Constant(..))));
                let Some((address, size)) = direct_bytes(&view, d.end) else {
                    once!("table constant view: its root SRV's entry holds a view of no buffer, it reads zeros");
                    return None;
                };
                (None, address, size)
            }
        };
        crate::tablefill::add(crate::tablefill::N::DirectAsked, 1);
        if address == 0 || size == 0 {
            #[cfg(feature = "diagnostics")]
            drawstat::add(drawstat::CONSTANTS_NULL, 1);
            self.keep_direct(compute, param, stamp, d, words, (None, None));
            return None;
        }
        let key = (address, size, d.end);
        if let Some(place) = self.direct.get(stamp.list, now, key) {
            crate::tablefill::add(crate::tablefill::N::DirectMemo, 1);
            if place.0.is_some() {
                self.keep_direct(compute, param, stamp, d, words, place);
            }
            return place.0;
        }
        let at = table_constants(list, host, &mut self.memo, &mut self.fed_held, address, size);
        // A point-in-list snapshot (card copy or piece system copy) is of the bytes where
        // the list stands: the list's shaders or copies may write them before another bind.
        let keep = !matches!(at, Some(Constants::Copied(..)));
        let of_a_copy = at.as_ref().is_some_and(Constants::of_a_copy);
        let gpu = at.and_then(|at| self.direct_place(list, d, at, address, size));
        if gpu.is_none() {
            once!("table constant view: no memory for its root SRV's bytes, it reads zeros");
        }
        if keep {
            let since = of_a_copy.then_some(now);
            self.direct.put(key, gpu, since);
            if gpu.is_some() {
                self.keep_direct(compute, param, stamp, d, words, (gpu, since));
            }
        }
        gpu
    }

    /// [`Self::direct_constants`]'s answer kept with the table's root slot, for the record of
    /// `words`, if any.
    fn keep_direct(
        &mut self,
        compute: bool,
        param: usize,
        at: DirectStamp,
        d: larp_shader::emit::DirectConstant,
        words: Option<[u32; 4]>,
        place: DirectPlace,
    ) {
        if let Some(words) = words
            && let Some(slot) = self.table_slots[usize::from(compute)].get_mut(param)
        {
            slot.touched = true;
            slot.direct.put(at, DirectAnswer { entry: d.entry, end: d.end, words, place });
        }
    }

    /// Diagnostics builds: a table's kept answer for `d` against the one its record and the
    /// list's memo give now, where the memo has one (a find anew may take a copy).
    #[cfg(feature = "diagnostics")]
    fn direct_checked(
        &mut self,
        list: &HostList,
        now: (u64, u64),
        table: u64,
        d: larp_shader::emit::DirectConstant,
        kept: Option<u64>,
    ) {
        let found = match crate::descriptor::view(table + u64::from(d.entry) * 32) {
            Some(View::Constant(0, _) | View::Constant(_, 0)) => Some(None),
            Some(View::Constant(address, size)) => self.direct.get(list.refresh_key(), now, (address, size, d.end)).map(|p| p.0),
            _ => Some(None),
        };
        static SAID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if found.is_some_and(|found| found != kept) && SAID.fetch_add(1, Ordering::Relaxed) < 8 {
            tracing::warn!(
                table = format_args!("{table:#x}"),
                entry = d.entry,
                kept = format_args!("{kept:x?}"),
                found = format_args!("{found:x?}"),
                "direct constants: a table keeps another place than its record gives (the first 8 are said)"
            );
        }
    }

    /// [`Self::direct_constants`]'s place of `size` bytes at `address`, read at `at`.
    fn direct_place(
        &mut self,
        list: &HostList,
        d: larp_shader::emit::DirectConstant,
        at: Constants,
        address: u64,
        size: u32,
    ) -> Option<u64> {
        let end = u64::from(d.end);
        let place = |buffer: &ID3D12Resource| {
            // SAFETY: a live buffer.
            unsafe { (buffer.GetDesc().Width, buffer.GetGPUVirtualAddress()) }
        };
        let ((width, gpu), offset, filled) = match at {
            Constants::InHeap(units) => {
                #[cfg(feature = "diagnostics")]
                {
                    list.heap_constants(address, size, self.pipeline);
                    // As a list's heap view entry is (`crate::constcheck::read_past`).
                    let pipeline = self.pipeline;
                    crate::constcheck::read_past((pipeline, d.table_param, d.entry * 8), address, size, d.end, 0, || {
                        crate::pipeline::host_pipeline(pipeline as This)
                            .and_then(|p| p.stages.iter().find(|s| s.plan.direct.contains(&d)).map(|s| s.shader.hash.to_string()))
                            .unwrap_or_else(|| "?".to_owned())
                    });
                }
                // (The heap view is a raw view of the card buffer from its start.)
                (crate::heapfeed::card_place()?, u64::from(units) * 16, None)
            }
            Constants::At(buffer, offset, card) => (place(&buffer), offset, (!card).then_some(size)),
            Constants::Copied(buffer, offset) => (place(&buffer), offset, None),
        };
        if end <= constants_in_place(width, offset, filled) {
            return Some(gpu + offset);
        }
        // Read past those: its bytes, then zeros, in the list's scratch memory, filled from
        // title memory as `table_constants` fills at the last (bytes on the card come here
        // only past their buffer's end).
        // shortcut: the bytes between the view's size and its 256-byte rounding read zeros
        // here, the buffer's bytes in a list; fill them too if a title is found to read there.
        once!("table constant view: its root SRV is read past what a list read in place, it is copied");
        let (gpu, to) = list.scratch(end)?;
        // SAFETY: `end` bytes of the list's scratch memory, which it holds until its reset.
        unsafe { std::ptr::write_bytes(to, 0, end as usize) };
        list.defer_fill(to, address as *const u8, u64::from(size).min(end) as usize, crate::host::StepFrom::FillTable);
        Some(gpu)
    }

    /// The host address a root SRV at `address` is bound at
    /// ([`root_srv_at`]): of its bytes in a block the list handed out
    /// (`UploadBlock`: the block's bytes in this host list's upload memory,
    /// no copy of title memory, nothing to bring up to date), or in the
    /// title buffer's host copy, brought up to date and held by the list
    /// ([`refresh_root_srv`]); from the 16 bytes below for a shader that
    /// adds the rest (`larp_shader::emit::USER_VIEW_BIAS`). None, for
    /// zeros: a null address, no host copy, or an address not on 16 bytes
    /// of a shader that adds nothing (its every read would be shifted).
    ///
    /// A root descriptor, not a view: the title binds a root SRV at every
    /// draw by its address alone, and a descriptor is that address in the
    /// host copy, with no slot taken and no view made for a bind. Nothing
    /// bounds the shader's reads; the copy reaches to its buffer's end.
    /// shortcut: a root view has no size; without the engine's
    /// (`crate::rootsize`) all that is left of its buffer is brought up to
    /// date. (Root views were taken as 1 MiB: 1,452 of the 2,021 mesh vertex
    /// streams of a cutscene frame reach further, and what lay past the
    /// first megabyte was never brought up to date - meshes without bodies,
    /// exploded triangles.)
    fn root_srv(&mut self, list: &HostList, address: u64, size: u64, biased: bool) -> Option<u64> {
        #[cfg(feature = "diagnostics")]
        let null = |why: u8| {
            crate::nullviews::path(crate::nullviews::PATH_ROOT);
            crate::nullviews::made_null(why);
        };
        #[cfg(feature = "diagnostics")]
        use crate::descriptor::host::buffer_null;
        if crate::shadow::in_null_page(address) {
            return None;
        }
        let (gpu, offset) = if self.in_upload_block(address) {
            let Some((_, offset, gpu, _)) = self.upload_view(list, address) else {
                #[cfg(feature = "diagnostics")]
                null(buffer_null::NO_COPY);
                return None;
            };
            (gpu, offset)
        } else {
            let Some(s) = self.memo.find_ref(address, 1, Asker::RootSrv) else {
                #[cfg(feature = "diagnostics")]
                null(buffer_null::NO_COPY);
                return None;
            };
            refresh_root_srv(list, s, address, size, s.left(address));
            (s.gpu(address), s.offset(address))
        };
        match (biased, offset & 15) {
            (true, bias) => Some(gpu - bias),
            (false, 0) => Some(gpu),
            (false, _) => {
                once!(address = format_args!("{address:#x}"), "root SRV: not on 16 bytes, it reads zeros");
                #[cfg(feature = "diagnostics")]
                null(buffer_null::ROOT_OFF_16);
                None
            }
        }
    }

    /// `LARP_FAST_HEAP_TABLES=0` disables the early `(list.id(), heaps)` cache
    /// check in `heap_buffers` and `view_shifts` (default: on).
    #[inline]
    fn fast_heap_tables() -> bool {
        crate::perf_flags::fast_heap_tables()
    }

    /// For a shader that reads buffers through descriptors from tables or
    /// the view heap: the GPU address of the bound view heap's table of raw
    /// view shifts by host slot (`larp_shader::emit::SLOT_SHIFTS`), held
    /// by `list`.
    fn view_shifts(&mut self, list: &HostList) -> Option<u64> {
        let id = list.id();
        if Self::fast_heap_tables()
            && self.heap_tables[1].0 == id
            && self.heap_tables[1].1 == self.heaps
            && self.heap_tables[1].2 != 0
        {
            return Some(self.heap_tables[1].2);
        }
        let heap = self
            .heaps
            .iter()
            .filter(|&&h| h != 0)
            .map(|&h| crate::descriptor::heap(h as This))
            .find(|h| !h.samplers())?;
        let host = heap.host()?;
        let gpu = host.shifts_gpu()?;
        let asked = (id, self.heaps, gpu);
        if self.heap_tables[1] == asked {
            return Some(gpu);
        }
        self.heap_tables[1] = asked;
        // The list may outlive the title's heap object, which owns the table.
        if let Some(buffer) = host.shifts_buffer()
            && list.first_use(buffer.as_raw() as usize)
        {
            list.keep(buffer);
        }
        Some(gpu)
    }

    /// For a shader that picks buffers from the view heap by an index it
    /// computes (SM 6.6 dynamic resources): the GPU address of the heap's
    /// table of element strides, with every buffer view of the heap given
    /// its host slot and its memory brought up to date when `list` is
    /// submitted. Tables tell us which views a draw reads; nothing tells
    /// us which of the heap's a computed index names, so all of them are
    /// made ready, once per list.
    /// shortcut: the buffers are read, not written: what such a shader
    /// writes through a picked unordered access view stays in the host
    /// copy. A list refreshes them where it first runs such a shader;
    /// title writes recorded later in the same list are not seen.
    fn heap_buffers(&mut self, list: &HostList) -> Option<u64> {
        let _zone = larp_tracy::zone_fine!("draw: heap buffer views pass");
        let id = list.id();
        if Self::fast_heap_tables()
            && self.heap_tables[0].0 == id
            && self.heap_tables[0].1 == self.heaps
            && self.heap_tables[0].2 != 0
        {
            return Some(self.heap_tables[0].2);
        }
        let heap = self
            .heaps
            .iter()
            .filter(|&&h| h != 0)
            .map(|&h| crate::descriptor::heap(h as This))
            .find(|h| !h.samplers())?;
        let host = heap.host()?;
        let gpu = host.strides_gpu()?;
        let asked = (id, self.heaps, gpu);
        if self.heap_tables[0] == asked {
            return Some(gpu);
        }
        self.heap_tables[0] = asked;
        // The sweep is once per list, but every bound table must live until
        // execution, including a second heap bound after the first sweep.
        if let Some(buffer) = host.strides_buffer() {
            list.keep(buffer);
        }
        // One key per list, as textures have: no title resource is there.
        const ONCE: usize = usize::MAX - 0x5e;
        if !list.first_use(ONCE) {
            return Some(gpu);
        }
        // The pass itself once per frame: per list it ran up to 51 times a
        // frame over 81,000 views and 4,100 host copies, 18 s of every
        // frame.
        // shortcut: what the title writes into such buffers between lists
        // of one frame is seen a frame late.
        static COMPLETED: AtomicU64 = AtomicU64::new(0);
        static WHOLE_PASS: std::sync::Mutex<()> = std::sync::Mutex::new(());
        // (The list's own frame, which may be over: [`HeapPass::begin`].)
        let frame = crate::list::frame_of_call();
        let Some(pass) = HeapPass::begin(&HEAP_CLAIMED, &COMPLETED, &HEAP_RECENT, &WHOLE_PASS, frame) else {
            return Some(gpu);
        };
        if frame != crate::frame::current() {
            crate::list::not_kept_back(crate::list::Kept::HeapLate);
        }
        let started = std::time::Instant::now();
        // Its steps apart, for the processor lines (`crate::cpuline::parts`).
        let mut lap = Lap::since(started);
        // Diagnostics: the pass is a phase of its own (`crate::vmcalls`).
        let _phase = crate::vmcalls::enter(crate::vmcalls::Phase::HeapPass);
        // Per host heap: what each slot's buffer view reads, kept from pass
        // to pass ([`Picks`]; to look at all 83,000 slots takes 0.1 s at
        // best). A pass looks again at the slots something named since the
        // last one: the title wrote the slot (`HostHeap::buffer_changes`),
        // a release ended its view (`descriptor::ended_in`), or the host
        // copies of its memory changed (`descriptor::stage::changes_in`).
        // At a heap's first pass, and after more releases or changes than
        // their logs keep, it looks at all of them.
        let mut kept = HEAP_PICKS.lock().unwrap_or_else(|e| e.into_inner());
        let picks = kept
            .get_or_insert_with(Default::default)
            .entry(std::ptr::from_ref(host) as usize)
            .or_default();
        // The counts before anything is resolved: what this pass finds
        // shows every change and release up to them, and a later one names
        // its slots at the next pass.
        let seq = crate::descriptor::stage::seq();
        let ended = crate::descriptor::ended_count();
        let changes = crate::descriptor::stage::changes_in(picks.seq, seq);
        let entries = crate::descriptor::ended_in(picks.ended, ended);
        let mut slots = host.buffer_changes();
        let mut why = [0u64; 5];
        let all = match (picks.passes, changes, entries) {
            (1.., Some(changes), Some(entries)) => {
                let written = slots.len();
                for entry in entries {
                    slots.extend(picks.by_entry.range((entry, 0)..=(entry, u32::MAX)).map(|&(_, slot)| slot));
                }
                let released = slots.len();
                if !changes.is_empty() {
                    let changes = joined(changes);
                    picks.slots_meeting(&changes, &mut slots);
                }
                why[0] = written as u64;
                why[1] = (released - written) as u64;
                why[2] = (slots.len() - released) as u64;
                false
            }
            _ => {
                slots.extend(host.buffer_slots());
                slots.extend(picks.slots.keys().copied());
                true
            }
        };
        slots.sort_unstable();
        slots.dedup();
        if all {
            why[3] = slots.len() as u64;
        }
        picks.seq = seq;
        picks.ended = ended;
        picks.passes += 1;
        // In a diagnostics build, the sweep: a share of the heap's buffer
        // slots at every pass, named or not, so that each is looked at once
        // in `SWEEP_PASSES` passes. It checks the events above: a slot it
        // finds changed that none of them named is counted and said
        // (`HEAP_SWEEP_FOUND`), and brought up to date as a named one is.
        // (One run: none found in 45 reports, 16,000 slots swept a frame.)
        // Without it a slot is looked at when an event names it, and at no
        // other time.
        #[cfg(feature = "diagnostics")]
        let named = slots.len();
        #[cfg(feature = "diagnostics")]
        if !all {
            let share = host.buffer_slot_count().div_ceil(SWEEP_PASSES);
            let swept = host.buffer_slots_from(picks.cursor, share);
            picks.cursor = match swept.last() {
                Some(&last) if swept.len() == share => last.saturating_add(1),
                _ => 0,
            };
            for slot in swept {
                if slots[..named].binary_search(&slot).is_err() {
                    slots.push(slot);
                }
            }
            why[4] = (slots.len() - named) as u64;
        }
        for (count, n) in HEAP_PASS_WHY.iter().zip(why) {
            count.fetch_add(n, Ordering::Relaxed);
        }
        if lap.timing() {
            use crate::cpuline::parts::add;
            add(Part::HeapPasses, 1);
            add(Part::HeapSlots, slots.len() as u64);
            for (part, n) in [Part::HeapWritten, Part::HeapReleased, Part::HeapChanged, Part::HeapWhole].into_iter().zip(why) {
                add(part, n);
            }
        }
        lap.end(Part::HeapFindNs);
        // The updates' time: of one slot in `TIMED_EACH`, for all of them.
        let (mut update_ns, mut updates) = (0u64, 0usize);
        let update = if crate::smallwins::on(crate::smallwins::Win::PicksInPlace) { Picks::update_in_place } else { Picks::update };
        // Whether the device was there before the pass: a view that removes
        // it is named below.
        static GONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let mut alive = !GONE.load(Ordering::Relaxed) && crate::descriptor::host::device_removed().is_none();
        for (n, &index) in slots.iter().enumerate() {
            // For a slot of the sweep's share: whether the title wrote it
            // since the pass began, and the counts now. Taken before the
            // look, which may make a copy itself.
            #[cfg(feature = "diagnostics")]
            let swept = (n >= named)
                .then(|| (host.buffer_changed(index), crate::descriptor::stage::seq(), crate::descriptor::ended_count()));
            let handle = heap.handle(index);
            let view = {
                let _walk = crate::descriptor::host::HeapPassWalk::enter();
                handle.and_then(|handle| host.mirror(index, handle, true))
            };
            let now = match (&view, handle) {
                (Some(view), Some(handle)) => {
                    // Every 64 views while the device lives (a cheap query).
                    if alive
                        && n % 64 == 63
                        && let Some(why) = crate::descriptor::host::device_removed()
                    {
                        alive = false;
                        GONE.store(true, Ordering::Relaxed);
                        let last: Vec<String> = slots[n - 63..=n]
                            .iter()
                            .filter_map(|&i| crate::descriptor::view(heap.handle(i)?).map(|v| format!("{i}: {v:?}")))
                            .map(|s| s.chars().take(200).collect())
                            .collect();
                        tracing::error!(why, slot = index, "host device: removed while buffer views of the heap were made; one of: {last:#?}");
                        crate::host::log_removal_context();
                    }
                    // The copy the slot shows (`buffer_copy`), not the one
                    // the view's range alone would find.
                    crate::descriptor::host::buffer_copy_watched(view).map(|(found, watch)| {
                        let copy = found.map(|((shadow, address, len), _)| {
                            #[cfg(feature = "diagnostics")]
                            if host.shows(index, &shadow.buffer) == Some(false) {
                                HEAP_VIEWS_ELSEWHERE.fetch_add(1, Ordering::Relaxed);
                            }
                            (shadow.shared(), address, address + len)
                        });
                        Picked { copy, watch, entry: crate::descriptor::entry_at(handle) }
                    })
                }
                _ => None,
            };
            #[cfg(feature = "diagnostics")]
            if let Some((written, seq_then, ended_then)) = swept
                && let before = picks.slots.get(&index)
                && let Some(what) = Picks::unheard(before, view.is_some(), now.as_ref())
                && !written
            {
                // Named since the pass began, for the next pass: by a
                // change of the copies of its memory, or by a release that
                // ended its view. (A log that lost some counts as naming.)
                let watches = [before.map(|p| p.watch), now.as_ref().map(|p| p.watch)];
                let changed = crate::descriptor::stage::changes_in(seq, seq_then).is_none_or(|told| {
                    let told = joined(told);
                    watches.iter().flatten().any(|watch| meets(&told, *watch))
                });
                let released = crate::descriptor::ended_in(ended, ended_then).is_none_or(|gone| {
                    before.and_then(|p| p.entry).is_some_and(|entry| gone.contains(&entry))
                });
                if !changed && !released {
                    HEAP_SWEEP_FOUND[what].fetch_add(1, Ordering::Relaxed);
                    static SAID: AtomicU64 = AtomicU64::new(0);
                    if SAID.fetch_add(1, Ordering::Relaxed) < 32 {
                        const WHAT: [&str; 5] = [
                            "its view had ended",
                            "its memory has no copy any more",
                            "its memory has a copy where it had none",
                            "its memory has another copy",
                            "its view reads another range of the same copy",
                        ];
                        let text: String =
                            view.as_ref().map(|v| format!("{v:?}")).unwrap_or_default().chars().take(200).collect();
                        tracing::warn!(
                            slot = index,
                            found = WHAT[what],
                            watched = ?before.map(|p| format!("{:#x}..{:#x}", p.watch.0, p.watch.1)),
                            entry = ?before.and_then(|p| p.entry),
                            view = %text,
                            "buffer views picked by index: the sweep found a slot changed that no event had named (the \
                             first 32 are said)"
                        );
                    }
                }
            }
            if lap.timing() && n % TIMED_EACH == TIMED_EACH - 1 {
                let began = std::time::Instant::now();
                update(picks, index, now);
                update_ns += began.elapsed().as_nanos() as u64;
                updates += 1;
            } else {
                update(picks, index, now);
            }
        }
        crate::cpuline::parts::add(Part::HeapUpdateNs, scaled(update_ns, updates, slots.len()));
        lap.end(Part::HeapWalkNs);
        // Per host copy, the span its picked views cover ([`Picks`]' own),
        // made again only when it changed.
        let views = picks.views;
        if lap.timing() && picks.published.is_none() {
            crate::cpuline::parts::add(Part::HeapPublishes, 1);
        }
        let published = picks.publish();
        drop(kept);
        lap.end(Part::HeapPublishNs);
        // The copies whose card buffer is the layer's are only held
        // (`Shadow::owned_use`): as one batch, with the list's lock taken
        // once.
        list.hold_owned_batch(&published.owned, Who::HeapViews);
        let spans = &published.unowned;
        // Memory that is not write-watched is copied whole by every refresh.
        // It was once refreshed only every 120 frames (unmapped pages read
        // one by one cost 14 GB a frame in one run, before they were
        // remembered): streamed geometry then drew from stale buffers, and
        // the garbage ended runs (the card stopped answering 14-90 frames
        // into the opening cutscene; with every frame it ran on). The pass
        // costs some 30 ms a frame this way.
        // (The batch's copies are not refreshed: none is asked of `whole_due`.)
        // At most one whole refresh of an unwatched copy a frame, by each
        // copy's own stamp (#4178; once a map of every copy's number that
        // was never pruned). A copy made where one let go was
        // (`shadow::let_go_idle`) is new, so never refreshed.
        if !spans.is_empty() {
            for (shadow, from, to) in spans.iter() {
                if shadow.unwatched() && !shadow.whole_due(frame) && !pass.late {
                    continue;
                }
                shadow.refresh(list, *from, to - from, Ask::sized(Who::HeapViews, to - from));
            }
        }
        lap.end(Part::HeapHoldNs);
        pass.finish();
        HEAP_PASS_VIEWS[0].fetch_add(slots.len() as u64, Ordering::Relaxed);
        let copies = published.owned.len() + spans.len();
        HEAP_PASS_VIEWS[1].fetch_add(copies as u64, Ordering::Relaxed);
        HEAP_BUFFER_PASSES.fetch_add(1, Ordering::Relaxed);
        HEAP_BUFFER_MICROS.fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
        static LOGGED: AtomicU64 = AtomicU64::new(0);
        // The first pass and every growth of the set by half.
        let seen = LOGGED.load(Ordering::Relaxed);
        if u64::from(views) > seen + seen / 2 {
            LOGGED.store(u64::from(views), Ordering::Relaxed);
            tracing::debug!(
                slots = slots.len(),
                views,
                copies,
                mb = (published.owned.span_bytes() + spans.iter().map(|s| s.2 - s.1).sum::<u64>()) >> 20,
                ms = started.elapsed().as_millis(),
                "buffer views picked by index: those of the heap made ready"
            );
        }
        Some(gpu)
    }

    /// For the frame listing, after a dropped dispatch's line: its group
    /// counts and the compute root arguments it was recorded with (root
    /// constants as hex dwords, root views with the title buffer they
    /// point into). A program that does not translate has no bindings to
    /// list; these say which memory it would have read and written.
    #[cfg(feature = "diagnostics")]
    fn list_dropped_roots(&self, groups: Option<[u32; 3]>) {
        crate::capture::op(0, || {
            use std::fmt::Write;
            let mut text = dropped_root_heading(groups);
            for (slot, root) in self.compute.iter().enumerate() {
                match root {
                    Root::None => {}
                    Root::Table(a) => {
                        let _ = write!(text, " {slot}=table {a:#x}");
                    }
                    Root::Constants(v) => {
                        let _ = write!(text, " {slot}=constants {:x?}", &v[..v.len().min(48)]);
                    }
                    Root::View(a, size) => {
                        let _ = write!(text, " {slot}=view {a:#x}");
                        if *size != 0 {
                            let _ = write!(text, " of {size} bytes");
                        }
                        match crate::shadow::extent(*a) {
                            Some((start, len)) => {
                                let _ = write!(text, " in buffer {start:#x}+{len:#x}");
                            }
                            None => text.push_str(" in no buffer"),
                        }
                    }
                }
            }
            text
        });
    }

    /// Diagnostics: a draw, dispatch or indirect execution was recorded
    /// into `list` (`compute`: with the compute roots). Its unordered access
    /// views ([`State::view_keys`]) are compared with those bound earlier in
    /// the host list (`crate::barriers` counts):
    /// - `indirect`, an indirect execution of the title's record: `None`
    ///   when clamped, else the record's range. As
    ///   [`crate::barriers::Execution`] has it: the record in a view bound
    ///   earlier in the list, and
    ///   whether a title barrier ordering execute-indirect stands after the
    ///   last such bind; or bound nowhere earlier in it.
    /// - Whether a command that may store bound one of the views earlier in
    ///   the list with no barrier call since: on the host nothing orders the
    ///   two (texture transitions the layer records at binds are not
    ///   counted as barrier calls: an upper bound).
    #[cfg(feature = "diagnostics")]
    fn note_views(&mut self, list: &HostList, compute: bool, indirect: Option<Option<(u64, u64)>>) {
        let (calls, ordering) = crate::barriers::epochs(list);
        let id = list.id();
        let mut views = std::mem::take(&mut self.views);
        if views.list != id {
            views.bound.clear();
            views.indirect = false;
            views.list = id;
        }
        views.keys.clear();
        let stores = self.view_keys(compute, &mut views.keys);
        if let Some(record) = indirect {
            use crate::barriers::Execution;
            let first = !std::mem::replace(&mut views.indirect, true);
            let e = match record {
                None => Execution::Clamped,
                Some((at, len)) => {
                    let r = ViewKey::Range(at, at.saturating_add(len.max(1)));
                    match views.bound.iter().filter(|b| b.key.meets(&r)).map(|b| b.ordering).max() {
                        Some(last) => Execution::Bound(last < ordering),
                        None => Execution::Elsewhere,
                    }
                }
            };
            crate::barriers::execution(e, first);
        }
        if views.keys.iter().any(|k| views.bound.iter().any(|b| b.stored == Some(calls) && b.key.meets(k))) {
            crate::barriers::unordered(indirect.is_some());
        }
        let Views { bound, keys, .. } = &mut views;
        for k in keys.iter() {
            match bound.iter_mut().find(|b| b.key == *k) {
                Some(b) => {
                    b.ordering = ordering;
                    if stores {
                        b.stored = Some(calls);
                    }
                }
                None => bound.push(Bound { key: *k, ordering, stored: stores.then_some(calls) }),
            }
        }
        self.views = views;
    }

    /// Diagnostics: the unordered access views the bound pipeline's stages
    /// name, into `keys`: root views by the title's address and the size
    /// its setter stored (4 bytes when none), the first view of each table
    /// entry the program reads as unordered access (buffers by the range
    /// they view, textures by resource); the layer's own slots and the views
    /// a program picks from the heap by index are not seen. Whether a stage
    /// may store.
    #[cfg(feature = "diagnostics")]
    fn view_keys(&self, compute: bool, keys: &mut Vec<ViewKey>) -> bool {
        let p = match &self.cached_pipeline {
            Some((id, cached)) if *id == self.pipeline && self.pipeline != 0 => cached.clone(),
            _ => {
                let Some(made) = crate::pipeline::host_pipeline(self.pipeline as This) else {
                    return false;
                };
                made
            }
        };
        let roots = self.roots_ref(compute);
        let mut stores = false;
        for stage in &p.stages {
            let t = stage.translated();
            stores |= t.stores || t.stores_images;
            for &(slot, _) in &stage.root_uavs {
                if slot >= larp_shader::emit::sites::SLOT_RTAS {
                    continue;
                }
                if let Some(&Root::View(address, size)) = roots.get(usize::from(slot)) {
                    keys.push(ViewKey::Range(address, address.saturating_add(size.max(4))));
                }
            }
            for u in t.used.iter().filter(|u| u.root == RootType::Table && u.kind == ResourceType::Uav) {
                let Some(&Root::Table(table)) = roots.get(usize::from(u.slot)) else {
                    continue;
                };
                let Some(view) = crate::descriptor::view(table + u64::from(u.table_offset_dwords) * 4) else {
                    continue;
                };
                let key = match (crate::descriptor::host::buffer_range(&view), &view) {
                    (Some((at, len)), _) => ViewKey::Range(at, at.saturating_add(len.max(1))),
                    (None, View::Unordered(r, _, desc)) => match crate::resource::buffer_bytes(*r as This) {
                        Some((base, size)) if desc.is_none() => {
                            ViewKey::Range(base as u64, (base as u64).saturating_add(size.max(1)))
                        }
                        _ => ViewKey::Texture(*r),
                    },
                    (None, View::Placed(true, _, desc)) => {
                        ViewKey::Texture((u64::from(desc[10]) | u64::from(desc[11]) << 32) as usize)
                    }
                    _ => continue,
                };
                keys.push(key);
            }
        }
        stores
    }

    /// Runs a dispatch on the host. `threads`: x, y and z count threads
    /// (`DispatchX` with the hardware's `USE_THREAD_DIMENSIONS`), else
    /// thread groups.
    pub(crate) fn dispatch(&mut self, list: &HostList, x: u32, y: u32, z: u32, threads: bool) {
        if crate::pipeline::is_skipped(self.pipeline as This) {
            DROPPED.fetch_add(1, Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            crate::pipeline::note_drop(self.pipeline as This);
            return;
        }
        // The console's structure builder never runs (`crate::bvh`): reached only with its
        // calls not hooked.
        if crate::pipeline::is_builder(self.pipeline as This) {
            DROPPED.fetch_add(1, Ordering::Relaxed);
            once!("ray-tracing structure builder: a stage of the console's is dispatched (its calls are not hooked), not run");
            #[cfg(feature = "diagnostics")]
            crate::pipeline::note_why_of(
                self.pipeline as This,
                "a stage of the console's ray-tracing structure builder, which never runs".to_owned(),
            );
            return;
        }
        let p = match &self.cached_pipeline {
            Some((id, cached)) if *id == self.pipeline && self.pipeline != 0 => cached.clone(),
            _ => {
                let Some(made) = crate::pipeline::host_pipeline(self.pipeline as This) else {
                    once!(
                        pipeline = format_args!("{:#x}", self.pipeline),
                        "dispatch: dropped, no host pipeline"
                    );
                    DROPPED.fetch_add(1, Ordering::Relaxed);
                    #[cfg(feature = "diagnostics")]
                    {
                        crate::pipeline::note_drop(self.pipeline as This);
                        self.list_dropped_roots(Some([x, y, z]));
                    }
                    return;
                };
                self.cached_pipeline = Some((self.pipeline, made.clone()));
                made
            }
        };
        if !p.compute {
            once!("dispatch: dropped, with a graphics pipeline");
            return;
        }
        let light = self.light_taken(list, &p, true);
        if light == crate::pathlite::Take::Leave {
            return;
        }
        let Some(_sampler_guards) = self.bind(list, &p, true) else {
            DROPPED.fetch_add(1, Ordering::Relaxed);
            if light == crate::pathlite::Take::Ours {
                crate::pathlite::unbound();
            }
            return;
        };
        self.observe_rt_materials(list, &p);
        self.note_omm_compute_uavs(&p);
        let asked = [x, y, z];
        let [x, y, z] = if threads { groups_of(&p, asked) } else { asked };
        #[cfg(feature = "diagnostics")]
        if threads {
            let all = |n: [u32; 3]| n.iter().map(|n| u64::from(*n)).product();
            crate::list::note_dispatch_x(all(asked), all([x, y, z]));
        }
        #[cfg(feature = "diagnostics")]
        list.note_op(|| self.op_text(format!("dispatch {x}x{y}x{z}"), true));
        #[cfg(not(feature = "diagnostics"))]
        list.note_program(|| self.program_text("dispatch"));
        #[cfg(feature = "diagnostics")]
        let recorded = self.record_before(list, true, || format!("dispatch {x}x{y}x{z}"));
        list.note_title_work();
        if light == crate::pathlite::Take::Ours {
            self.flat_light(list, &p, [x, y, z], false);
            return;
        }
        match group_base(&p) {
            Some((param, dword)) if [x, y, z].iter().any(|&d| d > crate::indirect::PART) => {
                // More than the host runs in a dimension (65,535 groups): in parts
                // of at most 65,535 in each dimension, x innermost, each told its
                // first group in x (LarpRTX fc6d006a).
                // SAFETY: an open list with everything set; the parameter
                // and dword are the pipeline's.
                unsafe {
                    for (_, nz) in dispatch_parts(z) {
                        for (_, ny) in dispatch_parts(y) {
                            for (base, nx) in dispatch_parts(x) {
                                list.list.SetComputeRoot32BitConstant(param, base, dword);
                                list.list.Dispatch(nx, ny, nz);
                            }
                        }
                    }
                    list.list.SetComputeRoot32BitConstant(param, 0, dword);
                }
                self.sent.forget(true, param);
            }
            _ if [x, y, z].iter().any(|&d| d > crate::indirect::PART) => {
                static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
                if !SAID.swap(true, std::sync::atomic::Ordering::Relaxed) {
                    tracing::warn!(x, y, z, "dispatch past 65,535 groups in a dimension of a program without a group base; sent as asked (said once)");
                }
                // SAFETY: an open list with everything set.
                unsafe { list.list.Dispatch(x, y, z) }
            }
            // SAFETY: an open list with everything set.
            _ => unsafe { list.list.Dispatch(x, y, z) },
        }
        count::direct(self, list, count::COMPUTE, [x, y, z, 0, 0]);
        #[cfg(feature = "diagnostics")]
        crate::passrec::after(list, recorded);
        #[cfg(feature = "diagnostics")]
        self.note_views(list, true, None);
        DISPATCHED.fetch_add(1, Ordering::Relaxed);
        if light == crate::pathlite::Take::Behind {
            // Here, where the title's root signature, heaps and tables are
            // still set, which ours runs with: the stand-in below sets its
            // own. Nor would that be raised over ours.
            self.flat_light(list, &p, [x, y, z], true);
        } else if let Some(role) = p.stages.first().and_then(|s| s.shader.ambient)
            && crate::ambient::on()
            && self.ambient(list, &p, role)
        {
            self.set_again(list);
        }
        if crate::rrrays::on() {
            self.rays_after(list, &p);
        }
    }

    /// What becomes of a dispatch of `p` while a light of our own stands in
    /// for the title's (`crate::pathlite`); asked before anything is bound.
    #[inline]
    fn light_taken(&self, list: &HostList, p: &HostPipeline, direct: bool) -> crate::pathlite::Take {
        if !crate::pathlite::on() {
            return crate::pathlite::Take::Send;
        }
        let Some(stage) = p.stages.first() else {
            return crate::pathlite::Take::Send;
        };
        let find = |kind, register| self.view_named(stage, true, kind, register);
        let resolve = matches!(stage.shader.ambient, Some(crate::ambient::Role::Resolve));
        let taken = match crate::pathlite::step(&stage.shader.hash, resolve) {
            Some(step) => crate::pathlite::take(list, step, direct, &p.root, &find),
            None => crate::pathlite::Take::Send,
        };
        crate::pathlite::note_hits(list, &stage.shader.hash, &find);
        taken
    }

    /// Our own light for the `groups` of `p`, which is bound: in place of its
    /// dispatch, or `behind` it.
    fn flat_light(&mut self, list: &HostList, p: &HostPipeline, groups: [u32; 3], behind: bool) {
        if crate::pathlite::record(list, &p.root, groups, behind) {
            // (Only the pipeline: ours has the title's root signature.)
            self.host_pipeline = 0;
        }
    }

    /// The view of the title's at a register the program of stage `s` names,
    /// by its tables as they are bound now (of several views at one
    /// register's range, the first).
    fn view_named(&self, s: &crate::pipeline::host::Stage, compute: bool, kind: ResourceType, register: u32) -> Option<View> {
        let roots = self.roots_ref(compute);
        let of = |u: &&UsedResource| u.kind == kind && u.root == RootType::Table && u.lower_bound == register;
        let u = s.translated().used.iter().find(of)?;
        let Some(&Root::Table(table)) = roots.get(usize::from(u.slot)) else {
            return None;
        };
        crate::descriptor::view(table + u64::from(u.table_offset_dwords) * 4)
    }

    /// Behind a dispatch of `p`: the title's reflection rays and their
    /// finished picture, taken for Ray Reconstruction (`crate::rrrays`).
    fn rays_after(&mut self, list: &HostList, p: &HostPipeline) {
        let Some(stage) = p.stages.first() else { return };
        if let Some(step) = crate::rrrays::step(&stage.shader.hash)
            && crate::rrrays::after(list, step, &stage.shader.hash, &|kind, register| self.view_named(stage, true, kind, register))
        {
            self.set_again(list);
        }
    }

    /// The stand-in for the indirect light after a dispatch of `p`
    /// (`crate::ambient`): the image the program wrote and, for the
    /// resolve and the miss program, the scene's depth it read, found in its
    /// tables at the places Victory found them, else by format and size.
    /// Whether it recorded anything.
    fn ambient(&self, list: &HostList, p: &HostPipeline, role: crate::ambient::Role) -> bool {
        use crate::ambient::{DEPTH, LIGHT, LIGHT_FORMAT, MISS_DEPTH, MISS_LIGHT, RADIANCE, RADIANCE_FORMAT, Role};
        let Some(t) = p.stages.first().map(|s| s.translated()) else {
            return false;
        };
        let roots = self.roots_ref(true);
        // Which surfaces the miss program's rays are of (its first root
        // constant): only opaque ones and the alpha layer's.
        if role == Role::Miss {
            let layer = t
                .used
                .iter()
                .find(|u| u.root == RootType::Constants)
                .and_then(|u| match roots.get(usize::from(u.slot)) {
                    Some(Root::Constants(c)) => c.first().copied(),
                    _ => None,
                });
            if !matches!(layer, Some(crate::ambient::MISS_OPAQUE | crate::ambient::MISS_ALPHA)) {
                return false;
            }
        }
        let entry = |(slot, offset): (u8, u32)| -> Option<(ID3D12Resource, D3D12_RESOURCE_DESC)> {
            let Some(&Root::Table(table)) = roots.get(usize::from(slot)) else {
                return None;
            };
            // A view of a texture the title placed in its memory names the
            // host texture placed_texture gives.
            let view = crate::descriptor::view(table + u64::from(offset) * 4)?;
            let view = crate::descriptor::host::placed_texture(&view).unwrap_or(view);
            // A depth-stencil texture's view of its stencil plane (formats
            // X32_TYPELESS_G8X24_UINT, X24_TYPELESS_G8_UINT, or a 2D view of
            // plane 1) is no depth (Victory, capture haze2).
            if let View::Shader(_, Some(d)) = &view
                && (matches!(crate::resource::pc_format(d[0]), 22 | 47) || (d[1] == 4 && d[6] == 1))
            {
                return None;
            }
            let resource = match view {
                View::Shader(r, _) | View::Unordered(r, ..) => r,
                _ => return None,
            };
            let host = crate::resource::host_resource(resource as This)?.clone();
            // SAFETY: a live resource.
            let desc = unsafe { host.GetDesc() };
            (desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D && desc.DepthOrArraySize == 1).then_some((host, desc))
        };
        let find = |kind: ResourceType, at: (u8, u32), fits: &dyn Fn(&D3D12_RESOURCE_DESC) -> bool| {
            let used = |u: &&UsedResource| u.kind == kind && u.root == RootType::Table;
            let usual = t.used.iter().filter(used).any(|u| (u.slot, u.table_offset_dwords) == at);
            usual
                .then(|| entry(at))
                .flatten()
                .filter(|(_, d)| fits(d))
                .or_else(|| {
                    t.used.iter().filter(used).filter_map(|u| entry((u.slot, u.table_offset_dwords))).find(|(_, d)| fits(d))
                })
        };
        let (at, format) = match role {
            Role::Resolve => (
                p.stages.first().map_or(LIGHT, |s| s.shader.ambient_light),
                LIGHT_FORMAT,
            ),
            Role::Radiance => (RADIANCE, RADIANCE_FORMAT),
            Role::Miss => (MISS_LIGHT, RADIANCE_FORMAT),
        };
        let Some((image, of)) = find(ResourceType::Uav, at, &|d| d.Format == format) else {
            once!(?role, program = %p.name, "no stand-in for the indirect light: no image of its format in the program's tables");
            return false;
        };
        let depth = match role {
            Role::Radiance => None,
            Role::Resolve => {
                let fits = |d: &D3D12_RESOURCE_DESC| {
                    crate::ambient::depth_read(d.Format).is_some() && (d.Width, d.Height) == (of.Width, of.Height)
                };
                let Some((depth, _)) = find(ResourceType::Srv, DEPTH, &fits) else {
                    once!(?role, program = %p.name, "no stand-in for the indirect light: no depth of the light's size in the program's tables");
                    return false;
                };
                Some(depth)
            }
            Role::Miss => {
                use windows::Win32::Graphics::Dxgi::Common::{
                    DXGI_FORMAT_D32_FLOAT_S8X24_UINT, DXGI_FORMAT_R32_FLOAT, DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS,
                    DXGI_FORMAT_R32G8X24_TYPELESS,
                };
                // The picture's 32-bit depth: twice the rays' image each way.
                let fits = |d: &D3D12_RESOURCE_DESC| {
                    matches!(
                        crate::ambient::depth_read(d.Format),
                        Some(DXGI_FORMAT_R32_FLOAT | DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS)
                    ) && d.Width.abs_diff(of.Width * 2) <= 1
                        && u64::from(d.Height).abs_diff(u64::from(of.Height) * 2) <= 1
                };
                // In cutscenes the program's own places hold no depth of the
                // picture; it is still in the frame's table, at a place this
                // program does not read (Victory, capture haze2: place 752 of
                // table 0). The depth-stencil target's plane first.
                let in_frame = || {
                    let mut plain = None;
                    for offset in (0..1600u32).step_by(8) {
                        if let Some((r, d)) = entry((0, offset)).filter(|(_, d)| fits(d)) {
                            if matches!(d.Format, DXGI_FORMAT_R32G8X24_TYPELESS | DXGI_FORMAT_D32_FLOAT_S8X24_UINT) {
                                return Some((r, d));
                            }
                            plain.get_or_insert((r, d));
                        }
                    }
                    plain
                };
                let Some((depth, _)) = find(ResourceType::Srv, MISS_DEPTH, &fits).or_else(in_frame) else {
                    once!(?role, program = %p.name, "no stand-in for reflections: no depth of the picture's size");
                    return false;
                };
                Some(depth)
            }
        };
        crate::ambient::after(list, role, &image, depth.as_ref())
    }

    /// With the pass recorder on (`crate::passrec`), before an execution of
    /// the bound pipeline (`what`: the command as recorded): what it reads
    /// is recorded, and what [`crate::passrec::after`] copies of what it
    /// writes.
    #[cfg(feature = "diagnostics")]
    fn record_before(&self, list: &HostList, compute: bool, what: impl FnOnce() -> String) -> Option<crate::passrec::Token> {
        if !crate::passrec::on() {
            return None;
        }
        let p = crate::pipeline::host_pipeline(self.pipeline as This)?;
        let (targets, depth): (&[usize], _) =
            if compute { (&[], None) } else { (&self.targets, Some((self.depth, self.depth_state != DEPTH_READ))) };
        crate::passrec::before(list, &p, what, || self.record_views(&p, compute), targets, depth)
    }

    /// The views the tables of `p`'s stages name, as the title's records
    /// have them now: each table's entries the stage names and those it
    /// picks by a root constant (a range of several views is named by its
    /// first; a view the program reaches by a heap index it computes is not
    /// here).
    #[cfg(feature = "diagnostics")]
    fn record_views(&self, p: &HostPipeline, compute: bool) -> Vec<crate::passrec::Named> {
        let roots = self.roots_ref(compute);
        let mut out = Vec::new();
        for stage in &p.stages {
            for table_plan in &stage.plan.tables {
                let Some(&Root::Table(table)) = roots.get(usize::from(table_plan.slot)) else {
                    continue;
                };
                let mut entries: Vec<u32> = table_plan
                    .named
                    .iter()
                    .enumerate()
                    .filter(|(_, n)| n.is_some())
                    .map(|(k, _)| k as u32)
                    .collect();
                for index in &table_plan.indexed {
                    let constant = self.user_value(compute, index.constant_slot, RootType::Constants, index.constant_dword);
                    entries.push(index.byte_offset.wrapping_add(constant << index.shift) / 32);
                }
                entries.sort_unstable();
                entries.dedup();
                for k in entries.into_iter().filter(|&k| k < LIST_MOST) {
                    if let Some(view) = crate::descriptor::view(table + u64::from(k) * 32) {
                        out.push(crate::passrec::Named { stage: stage.shader.stage, slot: table_plan.slot, entry: k, view });
                    }
                }
            }
        }
        out
    }

    /// Before a draw in a frame whose targets are dumped: the grid of
    /// pixels of its first target (`capture::probe_cells`), read now or as
    /// the draw before it on this list left it. With the draw's line in the
    /// frame's operations, for [`State::cells_after`].
    #[cfg(feature = "diagnostics")]
    fn cells_before(&self, list: &HostList) -> Option<(u64, usize, u64)> {
        let target = *self.targets.first()?;
        let texture = crate::resource::host_made(target as This)?;
        let (on, of, slot) = CELLS_READ.with(std::cell::Cell::get);
        let before = if on == std::ptr::from_ref(list) as usize && of == target {
            slot
        } else {
            crate::capture::probe_cells(&list.list, texture)?
        };
        Some((crate::capture::last_op(), target, before))
    }

    /// After the draw [`State::cells_before`] was called for: reads the
    /// grid again and notes the two for the frame's `frame-<n>-cells.txt`.
    #[cfg(feature = "diagnostics")]
    fn cells_after(&self, list: &HostList, before: Option<(u64, usize, u64)>) {
        CELLS_READ.with(|c| c.set((0, 0, 0)));
        let Some((op, target, before)) = before else { return };
        let Some(texture) = crate::resource::host_made(target as This) else { return };
        let Some(after) = crate::capture::probe_cells(&list.list, texture) else { return };
        crate::capture::cells_of_draw(op, target, before, after);
        CELLS_READ.with(|c| c.set((std::ptr::from_ref(list) as usize, target, after)));
    }

    /// With `LARP_DUMP_DRAW_BYTES`, in a frame whose targets are dumped,
    /// after the draw's line in the frame's operations and before the draw:
    /// for each stage whose hash the switch names, the views its program
    /// reads, with where the host holds each one's bytes, to
    /// `capture::draw_bytes` (`frame-<n>-bytes.txt`).
    ///
    /// `arguments`: an indirect execution's record, read with the first
    /// named stage. Of a dispatch only that is read.
    #[cfg(feature = "diagnostics")]
    fn draw_bytes(&self, list: &HostList, arguments: Option<crate::capture::ByteView>) {
        let Some(wanted) = crate::capture::bytes_wanted() else { return };
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else { return };
        let mut arguments = arguments;
        // (The draw's line: the dump's own wait adds one.)
        let op = crate::capture::last_op();
        for stage in &p.stages {
            let hash = stage.shader.hash.to_ascii_lowercase();
            let mut entries = wanted.iter().filter(|w| hash.starts_with(w.hash.as_str())).peekable();
            if entries.peek().is_none() {
                continue;
            }
            let follows: Vec<&crate::capture::Follow> = entries.flat_map(|w| &w.follows).collect();
            let (notes, mut views) = if p.compute {
                (vec!["a dispatch: only its arguments are read".to_owned()], Vec::new())
            } else {
                self.bytes_of(stage, &follows)
            };
            if let Some(arguments) = arguments.take() {
                views.insert(0, arguments);
            }
            crate::capture::draw_bytes(list, op, stage.shader.hash.clone(), notes, views);
        }
    }

    /// [`State::draw_bytes`] for one stage of a draw: lines for what is not
    /// read, and the views to read (each with its name in the op record,
    /// its title address, and the host buffer and offset holding its bytes
    /// as the bind found them, or why none is read). Then, per follow, the
    /// source's word and the target's bytes at the offset it gives, or the
    /// bytes of the view its heap pick names.
    #[cfg(feature = "diagnostics")]
    fn bytes_of(
        &self,
        stage: &crate::pipeline::host::Stage,
        follows: &[&crate::capture::Follow],
    ) -> (Vec<String>, Vec<crate::capture::ByteView>) {
        use crate::capture::ByteView;
        // The host buffer, the offset in it, what it is, and the bytes of
        // it from there that hold the view's memory; or why none is read.
        type Host = Result<(ID3D12Resource, u64, String, u64), String>;
        let t = stage.translated();
        let mut notes = Vec::new();
        if t.host.root_srvs.contains(&larp_shader::emit::SLOT_MEMORY) {
            notes.push("reads title memory by address too: those reads are not listed".to_owned());
        }
        if t.host.root_srvs.contains(&larp_shader::emit::SLOT_STRIDES) {
            notes.push("picks buffers from the view heap by index too: only those user data names are listed".to_owned());
        }
        // A host copy at a title address: its buffer and the address's
        // offset there.
        let copy_at = |s: &crate::shadow::Shadow, address: u64| -> (ID3D12Resource, u64, String, u64) {
            let what = format!("copy {} {}", s.id(), s.placement());
            (s.buffer.clone(), s.offset(address), what, s.left(address))
        };
        // A buffer view's host bytes: the copy the slot's making finds.
        let buffer_view = |view: &View| -> Option<(u64, u64, Host)> {
            let (address, len) = crate::descriptor::host::buffer_range(view)?;
            let host = match crate::descriptor::host::buffer_copy(view) {
                Some((s, a, _)) => Ok(copy_at(&s, a)),
                None if len == 0 => Err("an empty view".to_owned()),
                None => Err("no host copy".to_owned()),
            };
            Some((address, len, host))
        };
        // (name, title address, view bytes if known, host)
        let mut base: Vec<(String, u64, Option<u64>, Host)> = Vec::new();
        for (views, what) in [(&stage.root_cbvs, "cbv"), (&stage.root_srvs, "srv"), (&stage.root_uavs, "uav")] {
            for &(slot, _) in views {
                if slot >= larp_shader::emit::sites::SLOT_RTAS || larp_shader::emit::is_direct_constant_slot(slot) {
                    continue;
                }
                let name = format!("root{slot} {what}");
                let Some(&Root::View(address, size)) = self.roots_ref(false).get(usize::from(slot)) else {
                    notes.push(format!("{name}: not set"));
                    continue;
                };
                if crate::shadow::in_null_page(address) {
                    notes.push(format!("{name} {address:#x}: a null address (a buffer of zeros)"));
                    continue;
                }
                let block = self
                    .upload_blocks
                    .iter()
                    .find(|b| b.start <= address && address - b.start < b.len);
                let host: Host = match block {
                    // A view inside a block the list handed out: the
                    // block's bytes in the list's upload memory.
                    Some(UploadBlock { start, len, copy: Some((buffer, offset, gpu)) })
                        if what != "uav" && (what == "srv" || (gpu + address - start) % 256 == 0) =>
                    {
                        let into = address - start;
                        Ok((buffer.clone(), offset + into, "list upload block".to_owned(), len - into))
                    }
                    Some(UploadBlock { copy: None, .. }) if what != "uav" => {
                        Err("in a list upload block not yet copied".to_owned())
                    }
                    _ => match crate::shadow::find(address, 1) {
                        None => Err("no host copy".to_owned()),
                        // A root constant view not on 256 bytes of a copy
                        // the GPU does not own: filled in scratch (`root_view`).
                        Some(s) if what == "cbv" && s.gpu(address) % 256 != 0 && !s.owned() => Err(
                            "constants not on 256 bytes of their copy: filled from title memory into list scratch at \
                             submission"
                                .to_owned(),
                        ),
                        Some(s) => Ok(copy_at(&s, address)),
                    },
                };
                base.push((name, address, (size != 0).then_some(size), host));
            }
        }
        for u in t.used.iter().filter(|u| u.root == RootType::Table && u.kind != ResourceType::Sampler) {
            let kind = format!("{:?}", u.kind).to_ascii_lowercase();
            let name = format!("s{}+{} {kind}", u.slot, u.table_offset_dwords);
            let Some(Root::Table(table)) = self.roots_ref(false).get(usize::from(u.slot)) else {
                notes.push(format!("{name}: table not set"));
                continue;
            };
            match crate::descriptor::view(table + u64::from(u.table_offset_dwords) * 4) {
                None => notes.push(format!("{name}: no view in the title's slot")),
                Some(View::Constant(address, size)) => {
                    let len = u64::from(size);
                    let on_card = crate::shadow::find(address, len).filter(|s| {
                        let (a, end) = (address as usize, (address + len) as usize);
                        (crate::host::late()
                            && crate::host::flights_write(a, end)
                            && !s.writes_stay()
                            && crate::host::flights_write_only(s, a, end))
                            || ((crate::regions::owned(a, size as usize) || crate::pieces::holds(address, len))
                                && s.owned())
                    });
                    let host = match on_card {
                        // Copied on the card from its host copy, on the list.
                        Some(s) => Ok(copy_at(&s, address)),
                        None => Err("constants: filled from title memory into list scratch at submission".to_owned()),
                    };
                    base.push((name, address, Some(len), host));
                }
                Some(view) => {
                    if let Some((address, len, host)) = buffer_view(&view) {
                        base.push((name, address, Some(len), host));
                    }
                }
            }
        }
        // User data that names a slot of the view heap holding a buffer
        // view (as the op record reads them).
        let heap = (self.heaps[0] != 0).then(|| crate::descriptor::heap(self.heaps[0] as This));
        for u in &t.host.user_data {
            if let RootType::Other(_) = u.root {
                continue;
            }
            let v = self.user_value(false, u.slot, u.root, u.dword);
            let index = if u.root == RootType::Table { v / 32 } else { v };
            let Some(view) = heap.and_then(|h| h.handle(index)).and_then(crate::descriptor::view) else {
                continue;
            };
            if let Some((address, len, host)) = buffer_view(&view) {
                base.push((format!("u{} heap slot {index}", u.index), address, Some(len), host));
            }
        }
        // The host side of the bytes `by` past a view's first.
        let shift = |host: &Host, by: u64| -> Host {
            match host.clone()? {
                (_, _, what, left) if by >= left => Err(format!("{what}: {by:#x} is past the bytes it holds ({left:#x})")),
                (buffer, offset, what, left) => Ok((buffer, offset + by, what, left - by)),
            }
        };
        let mut views: Vec<ByteView> = base
            .iter()
            .map(|(name, address, len, host)| ByteView {
                label: name.clone(),
                address: *address,
                // A view of unknown length: its first 128 bytes.
                len: len.unwrap_or(128).min(crate::capture::BYTES_SLOT),
                note: len.map(|l| format!("view {l:#x}")).unwrap_or_default(),
                host: host.clone(),
            })
            .collect();
        let named = |n: &str| base.iter().find(|b| b.0.split(' ').next() == Some(n));
        // `len` bytes of a view from byte `by`, in pieces of what one read
        // holds.
        let pieces = |views: &mut Vec<ByteView>, label: &str, note: String, address: u64, host: &Host, by: u64, len: u64| {
            const PIECE: u64 = 128;
            for at in (0..len).step_by(PIECE as usize) {
                views.push(ByteView {
                    label: if at == 0 { label.to_owned() } else { format!("{label} +{at:#x}") },
                    address: address.wrapping_add(by + at),
                    len: (len - at).min(PIECE),
                    note: if at == 0 { note.clone() } else { String::new() },
                    host: shift(host, by + at),
                });
            }
        };
        for f in follows {
            if let Some(pick) = &f.pick {
                let spec = format!("heap@{}", f.source);
                let Some(u) = t
                    .host
                    .user_data
                    .iter()
                    .find(|u| u.index == pick.user && !matches!(u.root, RootType::Other(_)))
                else {
                    notes.push(format!("{spec}: the program has no such user data"));
                    continue;
                };
                let v = u64::from(self.user_value(false, u.slot, u.root, u.dword));
                let slot = v & pick.slot_mask;
                let picked = heap
                    .and_then(|h| h.handle(slot as u32))
                    .and_then(crate::descriptor::view)
                    .and_then(|view| buffer_view(&view));
                let Some((address, len, host)) = picked else {
                    notes.push(format!("{spec}: value {v:#x}, heap slot {slot} holds no buffer view"));
                    continue;
                };
                let by = ((v >> pick.shift) & pick.element_mask).wrapping_mul(f.scale);
                let note = format!(
                    "value {v:#x}: heap slot {slot}, view {address:#x} of {len:#x} bytes, from byte {by:#x}{}",
                    if by >= len { ", past its end" } else { "" }
                );
                pieces(&mut views, &spec, note, address, &host, by, f.len);
                continue;
            }
            let mut spec = format!("{}@{}.{}", f.target, f.source, f.word);
            if f.shift != 0 {
                spec.push_str(&format!(">>{}", f.shift));
            }
            if f.mask != u64::from(u32::MAX) {
                spec.push_str(&format!("&{}", f.mask));
            }
            spec.push_str(&format!("*{}", f.scale));
            if f.count != 1 {
                spec.push_str(&format!("^{}/{}", f.count, f.stride));
            }
            let Some(source) = named(&f.source) else {
                notes.push(format!("{spec}: the program reads no such view"));
                continue;
            };
            // `None`: the heap slot the value names (`slot@`).
            let target = if f.target == "slot" {
                None
            } else {
                let Some(target) = named(&f.target) else {
                    notes.push(format!("{spec}: the program reads no such view"));
                    continue;
                };
                Some(target)
            };
            // Per heap slot named, the elements that name it.
            let mut slots: std::collections::BTreeMap<u64, Vec<u64>> = std::collections::BTreeMap::new();
            let (mut spent, mut unreadable) = (0u64, 0u64);
            for e in 0..f.count {
                let at = e * f.stride + f.word * 4;
                let past = source.2.is_some_and(|l| at + 4 > l);
                if past && f.count > 1 {
                    notes.push(format!("{spec}: element {e} on is past the source view's end"));
                    break;
                }
                if f.count == 1 && target.is_some() {
                    views.push(ByteView {
                        label: format!("{} word {}", f.source, f.word),
                        address: source.1 + at,
                        len: 4,
                        note: if past { "past the view's end".to_owned() } else { String::new() },
                        host: shift(&source.3, at),
                    });
                }
                let mut word = [0u8; 4];
                if !crate::host::read_title((source.1 + at) as *const u8, &mut word) {
                    unreadable += 1;
                    continue;
                }
                let word = u64::from(u32::from_le_bytes(word));
                let by = ((word >> f.shift) & f.mask).wrapping_mul(f.scale);
                let Some(target) = target else {
                    slots.entry(by).or_default().push(e);
                    continue;
                };
                if spent + f.len > crate::capture::FOLLOW_MOST {
                    notes.push(format!("{spec}: elements from {e} on not read (more than the bytes one follow reads)"));
                    break;
                }
                spent += f.len;
                let note = format!(
                    "word {word:#x} -> {by:#x} into the view{}",
                    if target.2.is_some_and(|l| by >= l) { ", past its end" } else { "" }
                );
                let label = if f.count == 1 {
                    format!("{}@{}.{}", f.target, f.source, f.word)
                } else {
                    format!("{}@{}.{}[{e}]", f.target, f.source, f.word)
                };
                pieces(&mut views, &label, note, target.1, &target.3, by, f.len);
            }
            if unreadable > 0 {
                notes.push(format!("{spec}: the source's word is unreadable in {unreadable} element(s)"));
            }
            let view_heap = self
                .heaps
                .iter()
                .filter(|&&h| h != 0)
                .map(|&h| crate::descriptor::heap(h as This))
                .find(|h| !h.samplers());
            for (index, elements) in &slots {
                let mut named_by: Vec<String> = elements.iter().take(8).map(u64::to_string).collect();
                if elements.len() > 8 {
                    named_by.push(format!("and {} more", elements.len() - 8));
                }
                let what = match (u32::try_from(*index), view_heap) {
                    (Err(_), _) => "past any heap".to_owned(),
                    (_, None) => "no view heap set".to_owned(),
                    (Ok(index), Some(h)) => match h.host() {
                        Some(host) => host.describe_pick(index, h.handle(index)),
                        None => "the view heap has no host heap".to_owned(),
                    },
                };
                notes.push(format!(
                    "{spec}: heap slot {index} (named by {} element(s): {}): {what}",
                    elements.len(),
                    named_by.join(" ")
                ));
            }
        }
        (notes, views)
    }

    /// What a draw or dispatch runs, for the device-removed report of a
    /// build without diagnostics (`HostList::note_program`): its kind and
    /// the pipeline, whose name is its programs'.
    #[cfg(not(feature = "diagnostics"))]
    fn program_text(&self, kind: &str) -> String {
        match crate::pipeline::host_pipeline(self.pipeline as This) {
            Some(p) => format!("{kind} {}", p.name),
            None => kind.to_owned(),
        }
    }

    /// What a draw or dispatch runs, for the device-removed report
    /// (diagnostics): the pipeline, then per stage the user data it gets
    /// (with the view at that heap index, if one is), the host addresses
    /// of its root views and the views its tables name.
    #[cfg(feature = "diagnostics")]
    fn op_text(&self, kind: String, compute: bool) -> String {
        use std::fmt::Write;
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            return kind;
        };
        let mut text = format!("{kind} {}", p.name);
        // What it draws into (a dispatch writes through its views below).
        if !compute {
            let described = |t: usize| {
                crate::resource::host_made(t as This).map(|r| {
                    // SAFETY: a live resource.
                    let d = unsafe { r.GetDesc() };
                    format!("{t:#x} {}x{} f{}", d.Width, d.Height, d.Format.0)
                })
            };
            let targets: Vec<String> = self.targets.iter().filter_map(|&t| described(t)).collect();
            let _ = write!(text, " targets {targets:?} depth {:?} state [{}]", described(self.depth), p.state);
            // The title's scissor and viewport at this draw (the first of
            // each): the title draws what it sees through a
            // portal (a window, from inside a room) under the portal's
            // rectangle, and the listing did not say which draws those are.
            if let Some(r) = self.scissors.first() {
                let _ = write!(text, " scissor [{} {} {} {}]", r.left, r.top, r.right, r.bottom);
            }
            if let Some(v) = self.viewports.first() {
                let _ = write!(
                    text,
                    " viewport [{} {} {} {} depth {}..{}]",
                    v.TopLeftX, v.TopLeftY, v.Width, v.Height, v.MinDepth, v.MaxDepth
                );
            }
        }
        let views = (self.heaps[0] != 0)
            .then(|| crate::descriptor::heap(self.heaps[0] as This).host())
            .flatten();
        for stage in &p.stages {
            let t = stage.translated();
            let _ = write!(text, " | {}:", stage.shader.hash);
            for u in &t.host.user_data {
                let v = match u.root {
                    RootType::Other(kind) => self.host_word(compute, kind, u.slot, u.dword, None),
                    _ => self.user_value(compute, u.slot, u.root, u.dword),
                };
                let _ = write!(text, " u{}={v:#x}", u.index);
                let index = if u.root == RootType::Table { v / 32 } else { v };
                if let Some(slot) = views.and_then(|h| h.describe_slot(index)) {
                    let _ = write!(text, " [heap {index}: {slot}]");
                }
            }
            for &(slot, _) in stage.root_cbvs.iter().chain(&stage.root_srvs).chain(&stage.root_uavs) {
                if let Some(Root::View(address, _)) = self.roots_ref(compute).get(usize::from(slot)) {
                    let host = crate::shadow::find(*address, 1)
                        .map(|s| (s.gpu(*address), s.left(*address)));
                    let _ = write!(text, " root{slot}={address:#x} host {host:#x?}");
                }
            }
        }
        let _ = write!(text, " tables {:?}", self.reads(compute));
        let _ = write!(text, " {{mem {}}}", self.placements(&kind, compute).join(","));
        // The timing run's slowest programs: everything they bind, said in
        // the report (`crate::copystat::where_wanted`).
        if crate::host::timing_run()
            && let Some(key) = crate::copystat::where_wanted(&text)
        {
            crate::copystat::where_note(key, self.where_text(&kind, compute));
        }
        text
    }

    /// `LARP_WATCH_PICKS` (`crate::pickwatch`): for a stage of `p` that
    /// is the watched program, the slots it picks by the indices in its
    /// table, each with what the host heap holds there now, and the four
    /// floats of its constants.
    #[cfg(feature = "diagnostics")]
    fn watch_picks(&self, p: &HostPipeline, compute: bool) {
        use crate::pickwatch;
        let Some(w) = pickwatch::wanted() else { return };
        if self.heaps[0] == 0 {
            return;
        }
        let heap = crate::descriptor::heap(self.heaps[0] as This);
        let Some(host) = heap.host() else { return };
        // The view the listing names `s<slot>+<dword>`.
        let named = |(slot, dword): pickwatch::Named| match self.roots_ref(compute).get(usize::from(slot)) {
            Some(&Root::Table(table)) => crate::descriptor::view(table + u64::from(dword) * 4),
            _ => None,
        };
        for stage in &p.stages {
            let program = stage.shader.hash.to_string();
            if !program.starts_with(&w.hash) {
                continue;
            }
            let t = stage.translated();
            let Some(u) = t.host.user_data.iter().find(|u| u.index == w.user) else { continue };
            let offset = match u.root {
                RootType::Other(kind) => self.host_word(compute, kind, u.slot, u.dword, None),
                _ => self.user_value(compute, u.slot, u.root, u.dword),
            };
            let Some(View::Placed(_, _, desc)) = named(w.heap_view) else { continue };
            let table = (u64::from(desc[10]) | u64::from(desc[11]) << 32) + u64::from(offset);
            for &at in &w.offsets {
                let Some(slot) = pickwatch::peek::<u32>(table + u64::from(at)) else { continue };
                let handle = heap.handle(slot);
                if pickwatch::pick_changed(table, at, slot, host.pick_key(slot, handle)) {
                    pickwatch::say_pick(&program, table, at, slot, &host.describe_pick(slot, handle));
                }
            }
            // The floats' view: constants, or a buffer view (the glass reads
            // them from the first record of a buffer view of its draw).
            let floats_at = w.constants.and_then(|(view, byte)| {
                let address = match named(view)? {
                    View::Constant(address, _) => address,
                    view => crate::descriptor::host::buffer_range(&view)?.0,
                };
                Some(address + u64::from(byte))
            });
            if let Some(at) = floats_at
                && let Some(values) = pickwatch::peek::<[f32; 4]>(at)
            {
                pickwatch::floats(&program, table, values);
            }
        }
    }

    /// The heap of the element stride table of the bound view heap
    /// ([`larp_shader::emit::SLOT_STRIDES`]; diagnostics).
    #[cfg(feature = "diagnostics")]
    fn strides_heap(&self) -> Option<String> {
        let heap = self
            .heaps
            .iter()
            .filter(|&&h| h != 0)
            .map(|&h| crate::descriptor::heap(h as This))
            .find(|h| !h.samplers())?;
        Some(crate::host::heap_kind(heap.host()?.strides_buffer()?))
    }

    /// Everything a command binds, for the timing run's report on the
    /// slowest programs (diagnostics): the command (group counts of a
    /// dispatch; an indirect one's arguments are the card's, written
    /// before it runs, and are not read here), then per stage its root
    /// views and the views its tables name, each with the title range, the
    /// host copy's range and placement ([`crate::shadow::Shadow::placement`])
    /// and the heap its buffer was made in, whether the program may write
    /// it, textures with their size and heap; our directory of title memory
    /// by address with what it numbers, our fault notes and stride table;
    /// a draw's vertex and index buffers.
    #[cfg(feature = "diagnostics")]
    fn where_text(&self, kind: &str, compute: bool) -> String {
        use std::fmt::Write;
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            return format!("{kind}: no host pipeline");
        };
        let copy = |s: &crate::shadow::Shadow| {
            let (start, len) = s.span();
            format!(
                "copy {start:#x}+{len:#x} {} {}{}",
                s.placement(),
                crate::host::heap_kind(&s.buffer),
                if s.writes_pending() { " (shader writes pending)" } else { "" }
            )
        };
        let texture = |r: This| {
            crate::resource::host_made(r).map(|t| {
                // SAFETY: a live resource.
                let d = unsafe { t.GetDesc() };
                format!(
                    "texture dim {} {}x{}x{} mips {} f{} {}",
                    d.Dimension.0,
                    d.Width,
                    d.Height,
                    d.DepthOrArraySize,
                    d.MipLevels,
                    d.Format.0,
                    crate::host::heap_kind(t)
                )
            })
        };
        let mut text = format!("{kind} {}", p.name);
        for stage in &p.stages {
            let t = stage.translated();
            let _ = write!(text, " | {}: stores {} stores-by-address {}", stage.shader.hash, t.stores, t.stores_by_address);
            if t.host.root_srvs.contains(&larp_shader::emit::SLOT_MEMORY) {
                let _ = write!(text, "; reads title memory by address: {}", crate::memory::where_text());
            }
            if t.host.root_srvs.contains(&larp_shader::emit::SLOT_STRIDES) {
                let _ = write!(
                    text,
                    "; picks buffers from the view heap by index (any buffer view of the heap; not listed), stride table {}",
                    self.strides_heap().unwrap_or_else(|| "none".into())
                );
            }
            for (views, what) in [(&stage.root_cbvs, "cbv"), (&stage.root_srvs, "srv"), (&stage.root_uavs, "uav (written)")] {
                for &(slot, _) in views {
                    if slot >= larp_shader::emit::sites::SLOT_RTAS || larp_shader::emit::is_direct_constant_slot(slot) {
                        continue;
                    }
                    match self.roots_ref(compute).get(usize::from(slot)) {
                        Some(&Root::View(address, size)) => {
                            let host = crate::shadow::find(address, 1).map(|s| copy(&s)).unwrap_or_else(|| "no copy".into());
                            let _ = write!(text, "; root {slot} {what} {address:#x} size {size:#x}: {host}");
                        }
                        _ => {
                            let _ = write!(text, "; root {slot} {what} not set");
                        }
                    }
                }
            }
            for u in t.used.iter().filter(|u| u.root == RootType::Table && u.kind != ResourceType::Sampler) {
                let Some(Root::Table(table)) = self.roots_ref(compute).get(usize::from(u.slot)) else {
                    let _ = write!(text, "; table {}+{} {:?} not set", u.slot, u.table_offset_dwords, u.kind);
                    continue;
                };
                let view = crate::descriptor::view(table + u64::from(u.table_offset_dwords) * 4);
                let what = match &view {
                    None => "no view".to_owned(),
                    Some(View::Constant(address, size)) => format!("constants {address:#x} size {size:#x} (scratch: up)"),
                    Some(v) => match crate::descriptor::host::buffer_copy(v) {
                        Some((s, address, len)) => format!("buffer {address:#x} size {len:#x}: {}", copy(&s)),
                        None => match v {
                            View::Shader(r, _) | View::Unordered(r, ..) => {
                                texture(*r as This).unwrap_or_else(|| describe(Some(v)))
                            }
                            _ => describe(Some(v)),
                        },
                    },
                };
                let written = matches!(view, Some(View::Unordered(..)) | Some(View::Placed(true, ..)));
                let _ = write!(
                    text,
                    "; table {}+{} {:?}{}: {what}",
                    u.slot,
                    u.table_offset_dwords,
                    u.kind,
                    if written { " (written)" } else { "" }
                );
            }
        }
        if !compute {
            for (slot, v) in self.vertex.iter().enumerate() {
                if p.slots & 1 << slot != 0 && v.address != 0 {
                    let host = crate::shadow::find(v.address, u64::from(v.size.max(1)))
                        .map(|s| copy(&s))
                        .unwrap_or_else(|| "no copy".into());
                    let _ = write!(text, "; vertex {slot} {:#x} size {:#x}: {host}", v.address, v.size);
                }
            }
            if kind.starts_with("indexed") {
                let host = crate::shadow::find(self.index.address, u64::from(self.index.size.max(1)))
                    .map(|s| copy(&s))
                    .unwrap_or_else(|| "no copy".into());
                let _ = write!(text, "; index {:#x} size {:#x}: {host}", self.index.address, self.index.size);
            }
            for &t in &self.targets {
                if let Some(d) = texture(t as This) {
                    let _ = write!(text, "; target {d}");
                }
            }
            if let Some(d) = texture(self.depth as This) {
                let _ = write!(text, "; depth {d}");
            }
        }
        text
    }

    /// Where the buffer memory a command reads lives (diagnostics, for the
    /// timing run's sums by placement, `crate::copystat`): for its root
    /// views, vertex and index buffers and the buffer views of its tables,
    /// each host copy's [`crate::shadow::Shadow::placement`], and "up" for
    /// constant buffer views of tables (filled in scratch memory, or on the
    /// card behind flights). Views picked by index from the heap are not
    /// looked at.
    #[cfg(feature = "diagnostics")]
    fn placements(&self, kind: &str, compute: bool) -> Vec<&'static str> {
        let mut out: Vec<&'static str> = Vec::new();
        let mut add = |what: &'static str| {
            if !out.contains(&what) {
                out.push(what);
            }
        };
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            return Vec::new();
        };
        for stage in &p.stages {
            // Our own buffers of a program that reads title memory by
            // address or picks buffers from the heap by index.
            let host = &stage.translated().host;
            if host.root_srvs.contains(&larp_shader::emit::SLOT_MEMORY) {
                match crate::memory::directory_in_pc() {
                    Some(true) => add("dir-pc"),
                    Some(false) => add("dir-card"),
                    None => {}
                }
            }
            if host.root_uavs.contains(&larp_shader::emit::SLOT_FAULTS) {
                add("faults-pc");
            }
            if host.root_srvs.contains(&larp_shader::emit::SLOT_STRIDES)
                && self.strides_heap().is_some_and(|h| h.contains("PC memory"))
            {
                add("strides-pc");
            }
            for &(slot, _) in stage.root_cbvs.iter().chain(&stage.root_srvs).chain(&stage.root_uavs) {
                if let Some(Root::View(address, _)) = self.roots_ref(compute).get(usize::from(slot))
                    && let Some(s) = crate::shadow::find(*address, 1)
                {
                    add(s.placement());
                }
            }
            for u in stage.translated().used.iter().filter(|u| u.root == RootType::Table && u.kind != ResourceType::Sampler) {
                let Some(Root::Table(table)) = self.roots_ref(compute).get(usize::from(u.slot)) else {
                    continue;
                };
                match crate::descriptor::view(table + u64::from(u.table_offset_dwords) * 4) {
                    Some(View::Constant(..)) => add("up"),
                    Some(view) => {
                        if let Some((s, _, _)) = crate::descriptor::host::buffer_copy(&view) {
                            add(s.placement());
                        }
                    }
                    None => {}
                }
            }
        }
        if !compute {
            for (slot, v) in self.vertex.iter().enumerate() {
                if p.slots & 1 << slot != 0
                    && v.address != 0
                    && let Some(s) = crate::shadow::find(v.address, u64::from(v.size.max(1)))
                {
                    add(s.placement());
                }
            }
            if kind.starts_with("indexed")
                && let Some(s) = crate::shadow::find(self.index.address, u64::from(self.index.size.max(1)))
            {
                add(s.placement());
            }
        }
        out
    }

    /// Runs a mesh dispatch of `x` groups on the host (the title's mesh
    /// programs are one-dimensional).
    pub(crate) fn dispatch_mesh(&mut self, list: &HostList, x: u32) {
        if self.masked_out() {
            return;
        }
        // More than 65,535 groups in a dimension is undefined on the host
        // (D3D12's limit); cut to that, said once.
        let x = if x > 65_535 {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| tracing::warn!(groups = x, "a mesh dispatch over 65,535 groups is cut to 65,535"));
            65_535
        } else {
            x
        };
        #[cfg(feature = "diagnostics")]
        self.trace("mesh", x, 0);
        let _sampler_guards = self.prepare_for(list, false, true);
        // (#2416: the list's own ID3D12GraphicsCommandList7, no cast per draw.)
        let ran = if _sampler_guards.is_some() {
            #[cfg(feature = "diagnostics")]
            list.note_op(|| self.op_text(format!("mesh {x}"), false));
            #[cfg(not(feature = "diagnostics"))]
            list.note_program(|| self.program_text("mesh"));
            #[cfg(feature = "diagnostics")]
            self.draw_bytes(list, None);
            #[cfg(feature = "diagnostics")]
            let cells = self.cells_before(list);
            #[cfg(feature = "diagnostics")]
            let recorded = self.record_before(list, false, || format!("mesh {x}"));
            // SAFETY: an open list7 (an ID3D12GraphicsCommandList6) with everything set.
            unsafe { list.list7.DispatchMesh(x, 1, 1) };
            count::direct(self, list, count::MESH, [x, 1, 1, 0, 0]);
            #[cfg(feature = "diagnostics")]
            crate::passrec::after(list, recorded);
            #[cfg(feature = "diagnostics")]
            self.cells_after(list, cells);
            #[cfg(feature = "diagnostics")]
            self.note_views(list, false, None);
            DRAWN.fetch_add(1, Ordering::Relaxed);
            true
        } else {
            false
        };
        if ran {
            self.capture_omm_for_draw(0);
        }
        self.queried(list, ran);
        if !ran {
            DROPPED.fetch_add(1, Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            dropped(self.pipeline);
        }
    }

    fn roots_ref(&self, compute: bool) -> &Vec<Root> {
        if compute {
            &self.compute
        } else {
            &self.graphics
        }
    }

    /// The host slot of the title's slot that the table entry `u` names,
    /// made from the title's record, and the memory of its view made
    /// readable for the draw.
    #[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
    fn table_entry(&self, list: &HostList, u: &UsedResource, compute: bool) {
        let Some(Root::Table(table)) = self.roots_ref(compute).get(usize::from(u.slot)) else {
            return;
        };
        let handle = table + u64::from(u.table_offset_dwords) * 4;
        let Some(heap) = self.heap_of(handle) else {
            return;
        };
        let (Some(host), Some(index)) = (heap.host(), heap.index(handle)) else {
            return;
        };
        #[cfg(feature = "diagnostics")]
        crate::nullviews::clear();
        if let Some(view) = host.mirror(index, handle, true) {
            // Why the slot reads nothing: as made now, or as made before.
            #[cfg(feature = "diagnostics")]
            {
                let now = crate::nullviews::last();
                let why = if now != 0 { now } else { host.null_why(index) };
                crate::nullviews::note(why, u.slot, u.table_offset_dwords, &view);
            }
            readable(list, u.kind, &view, None);
            #[cfg(feature = "diagnostics")]
            if crate::descriptor::host::is_texture_view(&view) {
                crate::texlevels::bind(std::ptr::from_ref(list) as usize, handle);
            }
        }
    }

    /// Whether the table entry `u` names lies at or past the host heap's
    /// count: the title's slot there has no host slot of its own.
    #[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
    fn past_host(&self, u: &UsedResource, compute: bool) -> bool {
        let Some(&Root::Table(table)) = self.roots_ref(compute).get(usize::from(u.slot)) else {
            return false;
        };
        let end = table + u64::from(u.table_offset_dwords) * 4;
        let Some(heap) = self.heap_of(table) else {
            return false;
        };
        let (Some(host), Some(index)) = (heap.host(), heap.index(end)) else {
            return false;
        };
        index >= host.count()
    }

    fn resolve_sampler_slot<'a>(
        &'a self,
        u: &UsedResource,
        roots: &[Root],
        samplers_only: bool,
        cached: &mut Option<(usize, &'a crate::descriptor::Heap, &'a crate::descriptor::host::HostHeap)>,
    ) -> Option<(&'a crate::descriptor::Heap, &'a crate::descriptor::host::HostHeap, u32, u64)> {
        let &Root::Table(table) = roots.get(usize::from(u.slot))? else {
            return None;
        };
        let handle = table + u64::from(u.table_offset_dwords) * 4;
        let (heap, host) = match *cached {
            Some((k, h, hh)) if k == self.heaps[1] && h.index(handle).is_some() => (h, hh),
            _ => {
                let look = if samplers_only { table } else { handle };
                let h = self.heap_of(look)?;
                if samplers_only && !h.samplers() {
                    return None;
                }
                let hh = h.host()?;
                if self.heaps[1] != 0 && std::ptr::from_ref(h) as usize == self.heaps[1] {
                    *cached = Some((self.heaps[1], h, hh));
                }
                (h, hh)
            }
        };
        let index = heap.index(handle)?;
        Some((heap, host, index, handle))
    }

    fn sampler_slices(&self, p: &HostPipeline, compute: bool, mut visit: impl FnMut(&[UsedResource], bool)) {
        let view_heap = match self.heaps[0] {
            0 => None,
            h => Some(crate::descriptor::heap(h as This)),
        };
        let roots = self.roots_ref(compute);
        for stage in &p.stages {
            let plan = &stage.plan;
            if plan.lists {
                for table_plan in &plan.tables {
                    let Some(&Root::Table(table)) = roots.get(usize::from(table_plan.slot)) else {
                        continue;
                    };
                    if view_heap.and_then(|vh| vh.index(table)).is_none() {
                        visit(&table_plan.used, false);
                    }
                }
            } else {
                visit(&plan.table_used, true);
            }
        }
    }

    /// For a stage that reads no table through lists: the host slots of
    /// the entries `used` names in sampler tables, made from the title's
    /// records. (The translator reads every view descriptor of a table
    /// through the stage's lists; such a stage reads samplers alone through
    /// its tables.)
    fn ensure_sampler_entries(
        &self,
        diagnostics_list: Option<&HostList>,
        used: &[UsedResource],
        compute: bool,
        samplers_only: bool,
        guards: &mut SamplerGuards,
    ) -> bool {
        #[cfg(feature = "diagnostics")]
        if let Some(list) = diagnostics_list {
            guards.release_all();
            let roots = self.roots_ref(compute);
            for u in used {
                if samplers_only {
                    let Some(&Root::Table(table)) = roots.get(usize::from(u.slot)) else {
                        continue;
                    };
                    if self.heap_of(table).is_some_and(|h| h.samplers()) && !self.past_host(u, compute) {
                        self.table_entry(list, u, compute);
                    }
                } else if !self.past_host(u, compute) {
                    self.table_entry(list, u, compute);
                }
            }
            return false;
        }
        let mut unbroken = true;
        let mut cached: Option<(usize, &crate::descriptor::Heap, &crate::descriptor::host::HostHeap)> = None;
        let roots = self.roots_ref(compute);
        for u in used {
            let Some((heap, host, index, handle)) = self.resolve_sampler_slot(u, roots, samplers_only, &mut cached) else {
                continue;
            };
            if !heap.samplers() {
                if !samplers_only && let Some(list) = diagnostics_list {
                    guards.release_all();
                    unbroken = false;
                    self.table_entry(list, u, compute);
                }
                continue;
            }
            if index >= host.count() {
                continue;
            }
            let (guard, restarted) = match guards.acquire(host) {
                GuardAcquire::NonSampler => continue,
                GuardAcquire::Guard(g) => (g, false),
                GuardAcquire::Contended => {
                    // Release all previously held guards before blocking on the contended
                    // heap's writer so multi-heap binds cannot form an AB-BA wait cycle.
                    guards.release_all();
                    std::thread::yield_now();
                    match guards.acquire(host) {
                        GuardAcquire::Guard(g) => (g, true),
                        GuardAcquire::NonSampler | GuardAcquire::Contended => {
                            unbroken = false;
                            host.mirror(index, handle, false);
                            continue;
                        }
                    }
                }
            };
            if restarted {
                unbroken = false;
            }
            if !host.check_sampler_fast(guard, index, handle) {
                // Drop every active read guard before `HostHeap::mirror` -> `SamplerSync::begin_write()`
                // so a writer never waits on this thread's own reader slot.
                guards.release_all();
                unbroken = false;
                host.mirror(index, handle, false);
            }
        }
        unbroken
    }

    fn mirror_sampler_used(
        &self,
        list: &HostList,
        used: &[UsedResource],
        compute: bool,
        guards: &mut SamplerGuards,
    ) -> bool {
        self.ensure_sampler_entries(Some(list), used, compute, false, guards)
    }

    fn sampler_tables(
        &self,
        list: &HostList,
        used: &[UsedResource],
        compute: bool,
        guards: &mut SamplerGuards,
    ) -> bool {
        #[cfg(feature = "diagnostics")]
        let _whole = {
            use crate::descriptor::host::drawstat;
            drawstat::span(drawstat::TABLES, drawstat::TABLES_T)
        };
        // (The plan's entries read through tables.)
        self.ensure_sampler_entries(Some(list), used, compute, true, guards)
    }

    fn reverify_samplers(&self, p: &HostPipeline, compute: bool, guards: &mut SamplerGuards) -> bool {
        let roots = self.roots_ref(compute);
        let mut sync_pairs: Vec<(usize, &std::sync::Arc<crate::descriptor::host::SamplerSync>)> = Vec::new();
        self.sampler_slices(p, compute, |used, samplers_only| {
            let mut cached = None;
            for u in used {
                if let Some((heap, host, _, _)) = self.resolve_sampler_slot(u, roots, samplers_only, &mut cached)
                    && heap.samplers()
                    && let Some(sync) = host.sampler_sync()
                {
                    sync_pairs.push((std::ptr::from_ref(host) as usize, sync));
                }
            }
        });
        sync_pairs.sort_unstable_by_key(|&(k, _)| k);
        sync_pairs.dedup_by_key(|p| p.0);

        for attempt in 0..64u32 {
            if !guards.acquire_all_ordered(&sync_pairs) {
                std::thread::yield_now();
                continue;
            }
            let mut unbroken = true;
            self.sampler_slices(p, compute, |used, samplers_only| {
                if !self.ensure_sampler_entries(None, used, compute, samplers_only, guards) {
                    unbroken = false;
                }
            });
            if unbroken {
                return true;
            }
            if attempt >= 2 {
                std::thread::yield_now();
            }
        }
        once!("draw: dropped, concurrent sampler rewrites prevented a stable read guard");
        false
    }

    /// The view tables the stage of `t` reads, as lists of host view slots
    /// in the host list's scratch memory ([`Built`]). Returns the handle of
    /// the raw view of the scratch chunk that holds them (`t<SLOT_TABLES>`)
    /// and puts into `made`, by root parameter, each table's user-data
    /// dword: its list's byte offset in the chunk times 8. None if the stage
    /// cannot run (no view heap, a table nothing described, no scratch
    /// memory, no single slot); `made` is then as it was. `plan`: the
    /// stage's tables, as its host pipeline laid them out.
    #[allow(clippy::too_many_arguments)]
    fn table_lists(
        &mut self,
        list: &HostList,
        t: &crate::pipeline::Translated,
        plan: &crate::pipeline::host::Plan,
        compute: bool,
        list_ctx: Option<(&crate::descriptor::Heap, &crate::descriptor::host::HostHeap, usize, bool, u64, u64)>,
        list_now: &mut Counts,
        made: &mut Vec<(u8, u32)>,
        sampler_guards: &mut SamplerGuards,
        samplers_unbroken: &mut bool,
    ) -> Option<D3D12_GPU_DESCRIPTOR_HANDLE> {
        #[cfg(feature = "diagnostics")]
        use crate::descriptor::host::drawstat;
        #[cfg(feature = "diagnostics")]
        let _whole = (drawstat::span(drawstat::TABLES, drawstat::TABLES_T), drawstat::span(drawstat::LIST_BINDS, drawstat::LIST_T));
        let mut words = std::mem::take(&mut self.scratch.words);
        let mut starts = std::mem::take(&mut self.scratch.starts);
        let mut selected = std::mem::take(&mut self.scratch.selected);
        let mut viewed = std::mem::take(&mut self.scratch.viewed);
        let mut kinds = std::mem::take(&mut self.scratch.kinds);
        words.clear();
        starts.clear();
        let lists = (&mut words, &mut starts, &mut selected, &mut viewed, &mut kinds);
        let handle = self.stage_lists(list, t, plan, compute, list_ctx, list_now, made, sampler_guards, samplers_unbroken, lists);
        self.scratch.words = words;
        self.scratch.starts = starts;
        self.scratch.selected = selected;
        self.scratch.viewed = viewed;
        self.scratch.kinds = kinds;
        #[cfg(feature = "diagnostics")]
        if handle.is_none() {
            drawstat::add(drawstat::LIST_DROPPED, 1);
        }
        handle
    }

    /// [`State::table_lists`], with the bind's vectors: the words of the
    /// stage's own lists, where it reads each table's list, the entries a
    /// table selects.
    ///
    /// A table's list is built at the first bind that reads it and found at
    /// later ones ([`State::stand`]). The stage reads it as it is, unless it
    /// is shown the unsigned twin of a view at an entry (`crate::halves`),
    /// reads an entry named by its bytes' place that its program does not
    /// take so ([`bytes_word`]), or names or selects an entry at or past the
    /// table's size: then it reads a list of its own, made at this bind, the
    /// table's with the twins and those entries' views in place and the null
    /// slot past the table's end.
    ///
    /// The stage reads its lists through one raw view of a scratch chunk: a
    /// list that lies in another chunk than the bind's is copied into it,
    /// its words only, and lies there from then on.
    #[allow(clippy::too_many_arguments)]
    fn stage_lists(
        &mut self,
        list: &HostList,
        t: &crate::pipeline::Translated,
        plan: &crate::pipeline::host::Plan,
        compute: bool,
        list_ctx: Option<(&crate::descriptor::Heap, &crate::descriptor::host::HostHeap, usize, bool, u64, u64)>,
        list_now: &mut Counts,
        made: &mut Vec<(u8, u32)>,
        sampler_guards: &mut SamplerGuards,
        samplers_unbroken: &mut bool,
        (words, starts, selected, viewed, kinds): (
            &mut Vec<u32>,
            &mut Vec<Placed>,
            &mut Vec<u32>,
            &mut Vec<(u32, ResourceType)>,
            &mut Vec<Option<ResourceType>>,
        ),
    ) -> Option<D3D12_GPU_DESCRIPTOR_HANDLE> {
        #[cfg(feature = "diagnostics")]
        use crate::descriptor::host::drawstat;
        let Some((heap, host, heap_key, staged_here, list_id, live_serial)) = list_ctx else {
            if self.heaps[0] == 0 {
                once!("draw: dropped, a stage reads its tables through lists without a bound view heap");
            }
            return None;
        };
        let now = *list_now;
        if !t.host.half_views.is_empty() {
            crate::halves::add(crate::halves::N::Binds, 1);
        }
        for table_plan in &plan.tables {
            let slot = table_plan.slot;
            let Some(&Root::Table(table)) = self.roots_ref(compute).get(usize::from(slot)) else {
                continue;
            };
            // A table of another heap (samplers): as without lists, its
            // entries' host slots made from the title's records. (The view
            // heap is the bound heap `heap_of` asks first, and the other
            // is a sampler heap: the table is of the view heap exactly
            // when it lies in it.)
            let Some(first) = heap.index(table) else {
                if !self.mirror_sampler_used(list, &table_plan.used, compute, sampler_guards) {
                    *samplers_unbroken = false;
                }
                continue;
            };
            #[cfg(feature = "diagnostics")]
            drawstat::add(drawstat::LIST_TABLES, 1);
            let described = self.table_slots[usize::from(compute)]
                .get(usize::from(slot))
                .filter(|s| s.table == table)
                .map_or(Described::None, |s| s.described);
            let at = match described {
                Described::None => {
                    once!(
                        slot,
                        table = format_args!("{table:#x}"),
                        "descriptor table: a draw or dispatch reads one nothing described (not the table of its \
                         thread's last fill, not a persistent table), it is dropped"
                    );
                    crate::tablefill::add(crate::tablefill::N::Dropped, 1);
                    return None;
                }
                Described::Transient(_) => At::Slot(slot),
                Described::Persistent(i) => At::Persistent(i),
            };
            // The entries the stage reads beside those it names: those it
            // selects by a root constant, those it moves halves through (a
            // range of several views names only its first).
            let picks: &[u32] = if table_plan.indexed.is_empty() && table_plan.halves.last().is_none_or(|&k| k < LIST_MOST) {
                &table_plan.halves
            } else {
                selected.clear();
                selected.extend(table_plan.indexed.iter().map(|index| {
                    let constant = self.user_value(compute, index.constant_slot, RootType::Constants, index.constant_dword);
                    // The shader adds i32 byte offsets and shifts by 5.
                    index.byte_offset.wrapping_add(constant << index.shift) / 32
                }));
                selected.extend_from_slice(&table_plan.halves);
                selected.sort_unstable();
                selected.dedup();
                if selected.last().is_some_and(|&k| k >= LIST_MOST) {
                    once!(slot, "table entry: one selected past the most a list holds is not written");
                    selected.retain(|&k| k < LIST_MOST);
                }
                &selected[..]
            };
            let reach = (table_plan.named.len() as u32).max(picks.last().map_or(0, |&k| k + 1));
            // Expanded zero-copy standing-table fast path: ~95%+ of binds reuse a
            // standing table without acquiring `thin::table_reading` RwLock,
            // without `lent` / 2× `built_mut` / 2× 256B `mem::replace`, and
            // without calling `stand()`. Handles clean count changes, non-zero
            // `built.owed` with no stage overlap, and non-empty `built.bytes`
            // with no slot-bit overlap.
            let writes = match described {
                Described::Persistent(i) => crate::tablefill::writes(i),
                _ => 0,
            };
            let part = self.part;
            #[cfg(feature = "diagnostics")]
            let pipeline = self.pipeline;
            if let Some(built) = self.built_mut_opt(compute, at)
                && built.made
                && built.part == part
                && built.list == list_id
                && built.live == live_serial
                && built.heap == heap_key
                && built.writes == writes
                && built.counts.moved == now.moved
                && (built.copies.is_empty() || built.copies_at.1 == buffers_and_frame().0)
                && table_plan.half_dwords.is_empty()
                && reach as usize <= built.words.len()
                && (built.bytes.is_empty()
                    || (!table_plan.every_slot
                        && !built.bytes.iter().any(|&k| {
                            let idx = k as usize / 64;
                            let bit = 1u64 << (k % 64);
                            table_plan.slot_bits.get(idx).is_some_and(|w| w & bit != 0)
                                && (table_plan.named_bits.get(idx).is_some_and(|w| w & bit != 0)
                                    || picks.contains(&u32::from(k)))
                        })))
                && (built.counts == now || built.lasts_mask & built.counts.dirty_mask(now) == 0)
                && (built.owed == 0
                    || (built.found.is_empty()
                        && (0..built.owing.len().min(table_plan.named_bits.len()))
                            .all(|i| built.owing[i] & table_plan.named_bits[i] == 0)
                        && picks.iter().all(|&k| !built.owes(k))))
            {
                if built.counts != now {
                    if built.counts.buffers != now.buffers || built.counts.textures != now.textures {
                        crate::tablefill::add(crate::tablefill::N::Emptied, 1);
                    }
                    if built.counts.objects != now.objects {
                        crate::tablefill::add(crate::tablefill::N::Opened, 1);
                    }
                    built.counts = now;
                }
                if !built.unread.is_empty() {
                    built.read_late(Reads { named: &table_plan.named, bits: &table_plan.named_bits, picks });
                }
                crate::tablefill::add(crate::tablefill::N::Found, 1);
                if built.owed == 0 {
                    built.found.clear();
                    crate::tablefill::add(crate::tablefill::N::Skipped, 1);
                }
                starts.push(Placed {
                    slot,
                    source: Source::Table(at),
                    len: built.words.len(),
                    chunk: built.chunk,
                    offset: built.offset,
                });
                #[cfg(feature = "diagnostics")]
                {
                    let len = built.words.len();
                    for &(dword, end, computed) in &table_plan.constant_reads {
                        let k = (dword / 8) as usize;
                        let word = if k < len { Some(built.words[k]) } else { None };
                        if word.is_some_and(|w| w & larp_shader::emit::CONSTANTS_IN_HEAP != 0)
                            && let Some(View::Constant(address, size)) = crate::descriptor::view(table + k as u64 * 32)
                        {
                            let place = (std::ptr::from_ref(t) as usize, slot, dword);
                            crate::constcheck::read_past(place, address, size, end, computed, || program_of(pipeline, t));
                        }
                    }
                }
                continue;
            }
            // Only lock the persistent table's rewrite guard when falling through
            // to `stand()` / `view_entry()` and reading table memory.
            let _table = match described {
                Described::Persistent(i) => crate::list::table_reading(i),
                _ => None,
            };
            let reads = Reads { named: &table_plan.named, bits: &table_plan.named_bits, picks };
            let lent = self.lent.take().unwrap_or_default();
            let mut built = std::mem::replace(self.built_mut(compute, at), lent);
            let stood = self.stand(list, host, heap, heap_key, staged_here, (table, first, described), now, reads, &mut built);
            if !built.unread.is_empty() {
                built.read_late(reads);
            }
            self.lent = Some(std::mem::replace(self.built_mut(compute, at), built));
            stood?;
            // Refresh hoisted counts after a slow-path `stand()` so any
            // subsequent stage in the same draw observes newly emptied/moved counts.
            *list_now = Counts {
                moved: crate::descriptor::stage::moved(),
                buffers: self.seen.buffers_emptied,
                textures: self.seen.textures_emptied,
                objects: self.seen.objects_emptied,
            };
            // The entries at which the shader is shown the unsigned twin of
            // a 16-bit float or signed view (`crate::halves`).
            let twins = if table_plan.half_dwords.is_empty() {
                Vec::new()
            } else {
                half_twins(heap, &self.live, table, &table_plan.half_dwords)
            };
            let built = self.built_ref(compute, at);
            let len = built.words.len();
            // The entries named by their bytes' place that the stage reads
            // and whose word its program takes as a slot alone
            // (`slot_views`): each with the class the layout names it as.
            // (None where the program takes no entry so, with no look at
            // each: most stages.)
            let takes_slots = table_plan.every_slot || table_plan.slot_bits.iter().any(|&w| w != 0);
            viewed.clear();
            if takes_slots && !built.bytes.is_empty() {
                viewed.extend(
                    built
                        .bytes
                        .iter()
                        .filter(|&&k| {
                            let slot = table_plan.slot_bits.get(k as usize / 64).is_some_and(|w| w & 1 << (k % 64) != 0);
                            (table_plan.every_slot || slot) && reads.has(u32::from(k))
                        })
                        .filter_map(|&k| {
                            Some((
                                u32::from(k),
                                entry_kind(*built.entries.get(usize::from(*built.at.get(k as usize)?).checked_sub(1)?)?),
                            ))
                        }),
                );
            }
            let strip_shifts = t.replaced && has_packed_shift(&built.words);
            if !strip_shifts && twins.is_empty() && viewed.is_empty() && reach as usize <= len {
                starts.push(Placed { slot, source: Source::Table(at), len, chunk: built.chunk, offset: built.offset });
            } else {
                if reach > built.count {
                    once!(
                        slot,
                        reach,
                        count = built.count,
                        "table entry: a stage names or selects one at or past the table's size, it reads the null \
                         slot"
                    );
                }
                let start = words.len();
                words.extend_from_slice(&built.words);
                words.resize(start + len.max(reach as usize), host.title_null());
                // Each twin made readable as the kind the layout names its
                // entry as. A place the layout does not name has no twin:
                // the title wrote no record there, and it reads the null
                // slot as in the table's list.
                kinds.clear();
                if !twins.is_empty() {
                    kinds.extend(
                        twins
                            .iter()
                            .map(|(k, ..)| built.entries.iter().find(|&&e| e & crate::tablefill::INDEX == *k).map(|&e| entry_kind(e))),
                    );
                    crate::halves::add(crate::halves::N::Fresh, 1);
                }
                for ((k, view, twin), &kind) in twins.iter().zip(kinds.iter()) {
                    let Some(kind) = kind else {
                        continue;
                    };
                    let word = self.twin_entry(list, host, heap_key, view, twin, kind)?;
                    if let Some(w) = words.get_mut(start + *k as usize) {
                        *w = word;
                    }
                }
                if table_plan.every_slot {
                    crate::tablefill::add(crate::tablefill::N::ByteViewsEvery, viewed.len() as u64);
                }
                for &(k, kind) in viewed.iter() {
                    let word = self.view_entry(list, host, heap_key, table + u64::from(k) * 32, kind)?;
                    if let Some(w) = words.get_mut(start + k as usize) {
                        *w = word;
                    }
                }
                if t.replaced {
                    strip_table_words_shifts(&mut words[start..]);
                }
                starts.push(Placed { slot, source: Source::Own(start), len: words.len() - start, chunk: 0, offset: 0 });
            }
            // Diagnostics: the constant views in the heap view this stage
            // reads past their size (`crate::constcheck::read_past`).
            #[cfg(feature = "diagnostics")]
            if let Some(placed) = starts.last() {
                for &(dword, end, computed) in &table_plan.constant_reads {
                    let k = (dword / 8) as usize;
                    let word = match placed.source {
                        Source::Table(at) => self.built_ref(compute, at).words.get(k).copied(),
                        Source::Own(start) => words[start..start + placed.len].get(k).copied(),
                    };
                    if word.is_some_and(|w| w & larp_shader::emit::CONSTANTS_IN_HEAP != 0)
                        && let Some(View::Constant(address, size)) = crate::descriptor::view(table + k as u64 * 32)
                    {
                        let place = (std::ptr::from_ref(t) as usize, slot, dword);
                        crate::constcheck::read_past(place, address, size, end, computed, || program_of(self.pipeline, t));
                    }
                }
            }
        }
        // A stage that reads no view table here still reads its view.
        let lone = starts.is_empty();
        if lone {
            words.push(host.title_null());
            starts.push(Placed { slot: 0, source: Source::Own(0), len: 1, chunk: 0, offset: 0 });
        }
        // The stage's own lists, together.
        if !words.is_empty() {
            let (chunk, offset) = self.put(list, heap_key, host, words)?;
            for p in starts.iter_mut() {
                if let Source::Own(start) = p.source {
                    (p.chunk, p.offset) = (chunk, offset + start as u64 * 4);
                }
            }
        }
        // One chunk: that of the stage's own lists, written just now, else
        // that of the first table's list. Lists elsewhere are copied into
        // room taken for them together; if that room is in another chunk
        // (the list's scratch memory has gone on to its next), that chunk
        // is the bind's and the rest follow: three rounds at most, the
        // lists in the first chunk, then those in the second.
        let mut target = if words.is_empty() {
            starts[0].chunk
        } else {
            starts.iter().find(|p| matches!(p.source, Source::Own(_))).unwrap_or(&starts[0]).chunk
        };
        let all_in_target = if starts.len() == 1 || starts.iter().all(|p| p.chunk == target) {
            true
        } else {
            for _ in 0..3 {
                let away: usize = starts.iter().filter(|p| p.chunk != target).map(|p| p.len).sum();
                if away == 0 {
                    break;
                }
                let (chunk, offset, to) = self.place(list, heap_key, host, away)?;
                let mut at = 0;
                for p in starts.iter_mut().filter(|p| p.chunk != target) {
                    {
                        let from: &[u32] = match p.source {
                            Source::Table(table) => &self.built_ref(compute, table).words,
                            Source::Own(start) => &words[start..start + p.len],
                        };
                        // SAFETY: room for `away` words at `to`, of the list's
                        // scratch memory, which nothing else writes; `at` and
                        // the list's length are within it.
                        unsafe { std::ptr::copy_nonoverlapping(from.as_ptr(), to.add(at), p.len) };
                    }
                    (p.chunk, p.offset) = (chunk, offset + at as u64 * 4);
                    if let Source::Table(table) = p.source {
                        let built = self.built_mut(compute, table);
                        (built.chunk, built.offset) = (p.chunk, p.offset);
                        crate::tablefill::add(crate::tablefill::N::Copied, 1);
                    }
                    at += p.len;
                }
                target = chunk;
            }
            starts.iter().all(|p| p.chunk == target)
        };
        // Diagnostics: the lists' slots that show a destroyed object
        // (`crate::shows`).
        #[cfg(feature = "diagnostics")]
        if crate::shows::stale_any() {
            for p in starts.iter() {
                let list_words: &[u32] = match p.source {
                    Source::Table(table) => &self.built_ref(compute, table).words,
                    Source::Own(start) => &words[start..start + p.len],
                };
                crate::shows::listed(list_words, |word| host.cpu(table_word_slot(word)).ptr, || program_of(self.pipeline, t));
            }
        }
        let view = if all_in_target
            && target != 0
            && self.table_slab.chunk == target
            && self.table_slab.heap_key == heap_key
            && self.table_slab.list_id == list_id
        {
            self.table_slab.view
        } else {
            match self.list_views.get(&(heap_key, target)) {
                Some(&view) if all_in_target => view,
                _ => {
                    once!("draw: dropped, a stage's table lists could not be put in one scratch chunk");
                    return None;
                }
            }
        };
        if !lone {
            made.extend(starts.iter().map(|p| (p.slot, (p.offset * 8) as u32)));
        }
        Some(host.gpu_handle(view))
    }

    /// Makes `built` the list of the view table at `table`, descriptor
    /// `first` of `heap`, as `described` lays it out, for a bind by a stage
    /// that reads the entries `reads`, under the counts `now` ([`Built`]).
    /// Where the list does not stand it is built: every entry's slot taken,
    /// the memory of those the stage reads made readable, but for the
    /// entries carried from the list of the fill before ([`Built`]), whose
    /// owed work is then done as a standing list's (and theirs alone: the
    /// build did the work of the entries it found). Where it
    /// stands, a staged slot that may have moved has every entry taken
    /// again, and a count moved leaves owed the work of the entries whose
    /// work lasted until it ([`Lasts`]); then, if any entry is owed, the
    /// work owed by the entries the stage reads is done, and nothing else
    /// is read. None (and the list not made) if the description gives no
    /// layout, an entry needs a single slot and none is free, or there is no
    /// scratch memory.
    #[allow(clippy::too_many_arguments)]
    fn stand(
        &mut self,
        list: &HostList,
        host: &crate::descriptor::host::HostHeap,
        heap: &crate::descriptor::Heap,
        heap_key: usize,
        staged_here: bool,
        (table, first, described): (u64, u32, Described),
        now: Counts,
        reads: Reads<'_>,
        built: &mut Built,
    ) -> Option<()> {
        use crate::tablefill::{self, N};
        let writes = match described {
            Described::Persistent(i) => tablefill::writes(i),
            _ => 0,
        };
        let stands = built.made
            && built.part == self.part
            && built.list == list.id()
            && built.live == self.live.serial()
            && built.heap == heap_key
            && built.writes == writes;
        // The entries with a record: those in the heap ([`entries_in`]).
        let in_heap = entries_in(heap, table);
        let title = |k: u32| (k < in_heap).then_some(first + k);
        let handle = |k: u32| table + u64::from(k) * 32;
        // (Before anything is found.)
        let copies_now = copies_now();
        if stands && !built.copies.is_empty() && built.copies_at.1 != copies_now.1 {
            self.copies_again(list, host, heap_key, staged_here, (first, in_heap, table), copies_now, reads, built)?;
        }
        if !stands {
            // Built from the list of the fill before at this root slot
            // ([`Built`]), where that list would stand now but for the new
            // fill: it stood when this fill was bound, in the same part of
            // the title's list, host list, live serial and view heap, with
            // no staged slot moved since its words were taken, and the
            // layout is the same one and, read now, names the same entries.
            let layout = match described {
                Described::Transient(layout) => layout,
                _ => 0,
            };
            let from_before = std::mem::take(&mut built.prior)
                && layout != 0
                && built.layout == layout
                && built.part == self.part
                && built.list == list.id()
                && built.live == self.live.serial()
                && built.heap == heap_key;
            tablefill::add(N::CarryRefusedMoved, u64::from(from_before && built.counts.moved != now.moved));
            let from_before = from_before && built.counts.moved == now.moved;
            built.made = false;
            std::mem::swap(&mut built.entries, &mut built.before);
            std::mem::swap(&mut built.bytes, &mut built.before_bytes);
            built.entries.clear();
            built.bytes.clear();
            built.copies.clear();
            built.copies_at = copies_now;
            let count = tablefill::entries(described, &mut built.entries)?;
            if from_before
                && built.entries.len() == built.before.len()
                && (built.records.len() != built.entries.len()
                    || !sized_for(count, built.words.len(), built.at.len()))
            {
                // (Issue 3844: such a build wrote a record past the end.)
                once!(
                    entries = built.entries.len(),
                    records = built.records.len(),
                    words = built.words.len(),
                    at = built.at.len(),
                    count,
                    "descriptor tables: the list before is short of a record, a word or a place for some entry; built whole (said once)"
                );
            }
            let from_before = from_before
                && count == built.count
                && names_the_same(&built.entries, &built.before, built.records.len())
                && sized_for(count, built.words.len(), built.at.len());
            if !from_before {
                built.words.clear();
                built.words.resize(count.max(1) as usize, host.title_null());
                built.at.clear();
                built.at.resize(built.words.len(), 0);
                built.records.clear();
                built.records.resize(built.entries.len(), [0; 4]);
            }
            // What lasted until a count that moved is owed again by a
            // carried entry, as by a standing list's below.
            let buf_emptied = built.counts.buffers != now.buffers;
            let tex_emptied = built.counts.textures != now.textures;
            let opened = built.counts.objects != now.objects;
            // Whether a word is another than the list before had there (the
            // draws recorded before read that list where it lies).
            let mut changed = !from_before;
            let (mut carried, mut next_bytes) = (0u64, 0);
            let counting = tablefill::counting();
            if !from_before {
                built.unread.clear();
            }
            if counting {
                built.unread.resize(built.words.len().div_ceil(64), 0);
            }
            built.found.clear();
            if from_before {
                built.found.resize(built.words.len().div_ceil(64), 0);
            }
            // The kept views the changed records name, fetched together: the
            // walk below looks at each.
            if crate::perf_flags::list_walk() & crate::perf_flags::AHEAD != 0 {
                for (&e, was) in built.entries.iter().zip(&built.records) {
                    let k = e & tablefill::INDEX;
                    if title(k).is_none() {
                        continue;
                    }
                    // SAFETY: an entry of the table in the view heap, 32 bytes.
                    let words = unsafe { (handle(k) as *const [u64; 4]).read_unaligned() };
                    if words != *was {
                        crate::descriptor::stage::look_ahead(&words);
                    }
                }
            }
            built.rebuild_entries(|built, i, e| {
                let k = e & tablefill::INDEX;
                let slot = k as TableSlot;
                let has_title = title(k).is_some();
                // Fast raw read for cache-key comparison only; a torn read here safely
                // misses `carried_entry` and falls back to `read_record_words` below.
                // SAFETY: an entry of the table in the view heap, 32 bytes.
                let raw_key = if has_title {
                    unsafe { (handle(k) as *const [u64; 4]).read_unaligned() }
                } else {
                    [0; 4]
                };
                // The entry of the list before, if its word was found from
                // this very record; and whether its word names bytes by
                // their place (the slots of those are in the entries' order).
                let before = built.carried_entry(from_before, has_title, i, raw_key);
                let was_bytes = from_before && built.before_bytes.get(next_bytes) == Some(&slot);
                next_bytes += usize::from(was_bytes);
                // Carried: a staged view's slot or the null slot, bytes'
                // place, the place of constants the card reads in place.
                let carries = |old: u32| match Own::of(old) {
                    Own::None => true,
                    Own::Place => was_bytes || built.words[k as usize] & larp_shader::emit::CONSTANTS_IN_HEAP != 0,
                    Own::View | Own::Refused => false,
                };
                let kept = match before {
                    Some(old) if carries(old) => {
                        #[cfg(feature = "diagnostics")]
                        self.carry_checked(list, title(k), host, heap_key, staged_here, handle(k), old, built.words[k as usize], was_bytes);
                        let carried_entry = Built::reowe_entry(old, buf_emptied, tex_emptied, opened);
                        if was_bytes {
                            built.bytes.push(slot);
                        }
                        carried += 1;
                        return Some(carried_entry);
                    }
                    // A single slot of the list's own with a view of the
                    // record: taken again for the same record, as at a walk
                    // again. (A constant view's bytes are taken anew.)
                    Some(old) if Own::of(old) != Own::Place => {
                        Some((Own::of(old), table_word_slot(built.words[k as usize])))
                    }
                    _ => None,
                };
                if from_before {
                    built.found[k as usize / 64] |= 1 << (k % 64);
                }
                // Cache miss: always assemble the 32-byte record through the stripe
                // seqlock (`read_record::<8>`) so decoding and `built.records[i]` never
                // observe a torn hybrid of two concurrent slot writes.
                let record = if has_title {
                    crate::descriptor::read_record_words(handle(k))
                } else {
                    [0; 4]
                };
                let pre = if has_title {
                    match crate::descriptor::record_from_words(record) {
                        Some(crate::descriptor::DecodedRecord::Constant(addr, size)) => PreRecord::Constant(addr, size),
                        Some(crate::descriptor::DecodedRecord::Staged(r)) => {
                            let d = crate::descriptor::stage::decode_carried(&r);
                            PreRecord::Staged(r, d)
                        }
                        None => PreRecord::Empty,
                    }
                } else {
                    PreRecord::Empty
                };
                if counting {
                    built.count_new(k, reads.has(k), matches!(pre, PreRecord::Constant(..)));
                }
                let entry = match &pre {
                    PreRecord::Staged(_, crate::descriptor::stage::DecodedCarried::Bytes(at, len)) => {
                        let (at, len) = (*at, *len);
                        host.heap_view(at, len).and_then(|units| {
                            let copy = crate::heapfeed::copy_holding(at, u64::from(len))?;
                            hold_fed_once(&mut self.fed_held, list, copy, at, u64::from(len), Who::TableSrv);
                            Some(larp_shader::emit::BYTES_IN_HEAP | units)
                        })
                    }
                    _ => None,
                };
                let entry = match entry {
                    Some(word) => {
                        built.bytes.push(slot);
                        Entry { word, owed: false, lasts: Lasts::List, own: Own::Place, copy: false }
                    }
                    None => self.list_entry(
                        list,
                        title(k),
                        host,
                        heap_key,
                        staged_here,
                        handle(k),
                        entry_kind(e),
                        reads.has(k),
                        kept,
                        Some(pre),
                    )?,
                };
                changed |= entry.word != built.words[k as usize];
                if entry.copy {
                    built.copies.push(slot);
                }
                built.words[k as usize] = entry.word;
                built.at[k as usize] = i as u16 + 1;
                built.records[i] = record;
                Some(walked(e, &entry))
            })?;
            if changed {
                (built.chunk, built.offset) = self.put(list, heap_key, host, &built.words)?;
            }
            (built.part, built.list, built.live, built.heap, built.writes) =
                (self.part, list.id(), self.live.serial(), heap_key, writes);
            (built.counts, built.count, built.layout, built.made) = (now, count, layout, true);
            tablefill::add(if matches!(described, Described::Persistent(_)) { N::BuiltPersistent } else { N::BuiltTransient }, 1);
            tablefill::add(N::Entries, built.entries.len() as u64);
            tablefill::add(N::Bytes, built.bytes.len() as u64);
            if !from_before {
                return Some(());
            }
            tablefill::add(N::Carries, 1);
            tablefill::add(N::Carried, carried);
            tablefill::add(N::CarriesInPlace, u64::from(!changed));
            // (The work owed by the carried entries this stage reads: below,
            // as a standing list's; not that of the entries found anew,
            // whose work this build did.)
        }
        if built.counts.moved != now.moved {
            // Taken again by the function that built it: a word that changed
            // (a staged view's slot moved) is written with the rest anew, as
            // the draws recorded before read the list where it lies.
            tablefill::add(N::Retaken, 1);
            let mut changed = false;
            for e in &mut built.entries {
                let k = *e & tablefill::INDEX;
                // (Bytes named by their place lie there for the run.)
                if built.bytes.contains(&(k as TableSlot)) {
                    continue;
                }
                let word = &mut built.words[k as usize];
                let kept = match Own::of(*e) {
                    Own::None => None,
                    Own::Place => Some((Own::Place, *word)),
                    own => Some((own, table_word_slot(*word))),
                };
                let entry =
                    self.list_entry(list, title(k), host, heap_key, staged_here, handle(k), entry_kind(*e), reads.has(k), kept, None);
                let Some(entry) = entry else {
                    built.made = false;
                    return None;
                };
                if entry.copy && !built.copies.contains(&(k as TableSlot)) {
                    if built.copies.is_empty() {
                        built.copies_at = copies_now;
                    }
                    built.copies.push(k as TableSlot);
                }
                changed |= entry.word != *word;
                *word = entry.word;
                *e = walked(*e, &entry);
            }
            built.owe();
            if changed {
                let Some(place) = self.put(list, heap_key, host, &built.words) else {
                    built.made = false;
                    return None;
                };
                (built.chunk, built.offset) = place;
            }
            built.counts = now;
            return Some(());
        }
        if built.counts != now {
            // What lasted until a count that moved is owed again: bits
            // emptied, a write lock on a buffer object opened.
            let (emptied, opened) = built.invalidate_standing(now);
            if emptied {
                tablefill::add(N::Emptied, 1);
            }
            if opened {
                tablefill::add(N::Opened, 1);
            }
        }
        // Nothing owed by any entry: nothing to read.
        if built.owed == 0 {
            built.found.clear();
            if stands {
                tablefill::add(N::Found, 1);
                tablefill::add(N::Skipped, 1);
            }
            return Some(());
        }
        // The work owed by the entries this stage reads: those it names,
        // then those the bind selects beside them.
        let mut worked = 0;
        let mut work = |state: &mut Self, built: &mut Built, k: u32| {
            let i = usize::from(built.at[k as usize]) - 1;
            let e = built.entries[i];
            worked += 1;
            if let Some(lasts) = state.read_entry(list, title(k), built.words[k as usize], handle(k), entry_kind(e)) {
                built.entries[i] = e & !(OWED | 3 << LASTS_SHIFT) | (lasts as u32) << LASTS_SHIFT;
                built.lasts_mask |= 1u8 << (lasts as u8);
                built.owed -= 1;
                built.owing[k as usize / 64] &= !(1 << (k % 64));
            }
        };
        if built.found.is_empty() {
            for at in 0..built.owing.len().min(reads.bits.len()) {
                let mut both = built.owing[at] & reads.bits[at];
                while both != 0 {
                    work(self, built, at as u32 * 64 + both.trailing_zeros());
                    both &= both - 1;
                }
            }
            for &k in reads.picks {
                if !reads.names(k) && built.owes(k) {
                    work(self, built, k);
                }
            }
        } else {
            for at in 0..built.owing.len().min(reads.bits.len()) {
                let mut both = built.owing[at] & reads.bits[at] & !built.found.get(at).copied().unwrap_or(0);
                while both != 0 {
                    work(self, built, at as u32 * 64 + both.trailing_zeros());
                    both &= both - 1;
                }
            }
            for &k in reads.picks {
                if !reads.names(k) && built.owes(k) && !built.found.get(k as usize / 64).is_some_and(|w| w & 1 << (k % 64) != 0) {
                    work(self, built, k);
                }
            }
            built.found.clear();
        }
        if !stands {
            // (A list just built: not a bind of a standing list.)
        } else if worked == 0 {
            tablefill::add(N::Found, 1);
        } else {
            tablefill::add(N::Worked, 1);
            tablefill::add(N::WorkedEntries, worked);
        }
        Some(())
    }

    /// The constants of a standing list that are read from a title buffer's
    /// copy ([`Built::copies`]), found again where a change told since they
    /// were found met them; the list is written anew if one lies elsewhere
    /// now, as the draws recorded before read it where it is. `(first,
    /// in_heap, table)`: the table's first descriptor, how many it has in the
    /// heap, its address. `now`: [`copies_now`], read before. None (and the
    /// list not made) as for [`State::stand`].
    #[cold]
    #[allow(clippy::too_many_arguments)]
    fn copies_again(
        &mut self,
        list: &HostList,
        host: &crate::descriptor::host::HostHeap,
        heap_key: usize,
        staged_here: bool,
        (first, in_heap, table): (u32, u32, u64),
        now: (u64, u64),
        reads: Reads<'_>,
        built: &mut Built,
    ) -> Option<()> {
        let since = std::mem::replace(&mut built.copies_at, now).0;
        let (mut again, mut changed) = (false, false);
        // (Not made while it is changed: a failure leaves it so.)
        built.made = false;
        for i in 0..built.copies.len() {
            let k = u32::from(built.copies[i]);
            let handle = table + u64::from(k) * 32;
            let Some(View::Constant(address, size)) = crate::descriptor::view(handle) else { continue };
            if !crate::descriptor::stage::met_since(since, (address, address + u64::from(size))) {
                continue;
            }
            let place = usize::from(built.at[k as usize]) - 1;
            let e = built.entries[place];
            let title = (k < in_heap).then_some(first + k);
            let entry = self.list_entry(list, title, host, heap_key, staged_here, handle, entry_kind(e), reads.has(k), None, None)?;
            changed |= entry.word != built.words[k as usize];
            built.words[k as usize] = entry.word;
            built.entries[place] = walked(e, &entry);
            again = true;
        }
        if again {
            built.owe();
        }
        if changed {
            (built.chunk, built.offset) = self.put(list, heap_key, host, &built.words)?;
        }
        built.made = true;
        Some(())
    }

    /// Diagnostics builds: the word a build finds
    /// for the record at `handle`, against `word`, which the list carries
    /// for it from the list before as entry `old`. Found as a build finds it
    /// for a stage that does not read the entry (a view not staged yet is
    /// made, nothing is made readable). The first differences are said.
    #[cfg(feature = "diagnostics")]
    #[allow(clippy::too_many_arguments)]
    fn carry_checked(
        &mut self,
        list: &HostList,
        title: Option<u32>,
        host: &crate::descriptor::host::HostHeap,
        heap_key: usize,
        staged_here: bool,
        handle: u64,
        old: u32,
        word: u32,
        was_bytes: bool,
    ) {
        use crate::tablefill::{self, N};
        let found = if was_bytes {
            bytes_word(list, host, handle)
        } else {
            self.list_entry(list, title, host, heap_key, staged_here, handle, entry_kind(old), false, None, None)
                .filter(|e| e.own == Own::of(old))
                .map(|e| e.word)
        };
        tablefill::add(N::CarryCompared, 1);
        if found == Some(word) {
            return;
        }
        // A slot of a set of views of per-frame memory that ended (a new
        // frame began, or the set was full): a build makes the view again
        // in the thread's new set, and the list's word shows the same view
        // until the list ends (`stage::moved`), as a standing list's does.
        let record = crate::descriptor::staged_record(handle);
        if !was_bytes && Own::of(old) == Own::None && crate::descriptor::stage::of_ended_set(table_word_slot(word)) {
            tablefill::add(N::CarrySetEnded, 1);
            return;
        }
        tablefill::add(N::CarryDifferent, 1);
        static SAID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if SAID.fetch_add(1, Ordering::Relaxed) < 8 {
            tracing::warn!(
                handle = format_args!("{handle:#x}"),
                word = format_args!("{word:#x}"),
                found = ?found.map(|w| format!("{w:#x}")),
                was_bytes,
                own = Own::of(old) as u32,
                record = ?record.map(|r| format!("i {:#x} generation {:#x} carried {:x?}", r.i, r.generation, r.carried)),
                quick = ?record.as_ref().and_then(crate::descriptor::stage::quick).map(|q| format!("{:#x} carried {}", q.index, q.carried)),
                "table lists: a list carries for a record another word than a build finds (the first 8 are said)"
            );
        }
    }

    /// The memory of a list's entry made readable for a stage that reads
    /// it, at a bind after the one that took its slot: `word` is the list's
    /// word for the record at `handle`, an entry its layout names as `kind`,
    /// and stands ([`Built`]). Whether nothing is owed at its next read, and
    /// for how long: the list's bits say its staged slot is ready
    /// ([`Seen`]), or `readable` gave a steady answer. The view is the one
    /// the record names, found with nothing taken or made: a staged view at
    /// the slot the record gives with one load (`stage::quick`), else the
    /// record's own view. `title`: as for [`State::list_entry`].
    fn read_entry(
        &mut self,
        list: &HostList,
        title: Option<u32>,
        word: u32,
        handle: u64,
        kind: ResourceType,
    ) -> Option<Lasts> {
        use crate::descriptor::stage;
        if title.is_none() {
            return Some(Lasts::List);
        }
        let slot = if word & larp_shader::emit::BYTES_IN_HEAP == 0 {
            Some(table_word_slot(word))
        } else {
            None
        };
        if let Some(slot) = slot
            && let Some(r) = crate::descriptor::staged_record(handle)
        {
            let decoded = stage::decode_carried(&r);
            if let Some(q) = stage::quick_decoded(&r, &decoded)
                && q.index == slot
                && let Some(n) = stage::numbered(slot)
            {
                if self.seen.named.test(n)
                    && let Some(lasts) = self.seen.ready(list, n, kind, q.texture)
                {
                    #[cfg(feature = "diagnostics")]
                    self.repeat_checked(list, &r, !q.texture);
                    count_view(Sight::Repeat);
                    return Some(lasts);
                }
                if let Some(taken) = stage::find_decoded(&r, &decoded, &self.live)
                    && taken.index() == slot
                {
                    return match readable(list, kind, taken.view(), Some(&taken)) {
                        Some(steady) if self.seen.named.test(n) => {
                            self.seen.made_ready(list, n, steady);
                            Some(steady.lasts())
                        }
                        _ => None,
                    };
                }
            }
        }
        match crate::descriptor::view(handle) {
            Some(View::Constant(..)) | None => Some(Lasts::List),
            Some(view) => readable(list, kind, &view, None).map(Steady::lasts),
        }
    }

    /// The list at `at` (a root slot's of graphics or of compute, or a
    /// persistent table's), made empty where there is none yet.
    fn built_mut(&mut self, compute: bool, at: At) -> &mut Box<Built> {
        match at {
            At::Slot(slot) => {
                let s = &mut self.table_slots[usize::from(compute)][usize::from(slot)];
                s.touched = true;
                &mut s.built
            }
            At::Persistent(i) => {
                let pool = &mut self.built_pool;
                self.persistent.entry(i).or_insert_with(|| pool.take())
            }
        }
    }

    /// The list at `at`, if it already exists, borrowed mutably without
    /// allocating from `built_pool`.
    #[inline]
    fn built_mut_opt(&mut self, compute: bool, at: At) -> Option<&mut Built> {
        match at {
            At::Slot(slot) => self.table_slots[usize::from(compute)].get_mut(usize::from(slot)).map(|s| &mut *s.built),
            At::Persistent(i) => self.persistent.get_mut(&i).map(|b| &mut **b),
        }
    }

    /// The list at `at`, which [`State::built_mut`] has made.
    #[inline]
    fn built_ref(&self, compute: bool, at: At) -> &Built {
        match at {
            At::Slot(slot) => &self.table_slots[usize::from(compute)][usize::from(slot)].built,
            At::Persistent(i) => &self.persistent[&i],
        }
    }

    /// Room for `n` words of lists in `list`'s scratch memory: the chunk
    /// they lie in (its buffer, as a number), their byte offset there and
    /// their CPU address. The chunk's raw view, what a stage reads its
    /// lists through (`t<SLOT_TABLES>`), is made at a single slot of the
    /// list's own when a list first lies in the chunk. None without scratch
    /// memory or a free slot.
    fn place(
        &mut self,
        list: &HostList,
        heap_key: usize,
        host: &crate::descriptor::host::HostHeap,
        n: usize,
    ) -> Option<(usize, u64, *mut u32)> {
        let bytes = n.checked_mul(4)?;
        let list_id = list.id();
        if let Some(hit) = self.table_slab.alloc(list_id, heap_key, bytes) {
            return Some(hit);
        }
        let alloc_bytes = if bytes > 0 && bytes <= TABLE_SLAB_BYTES { TABLE_SLAB_BYTES } else { bytes };
        // (The chunk's buffer is lent for this call, not counted: the list
        // holds the chunk until its reset, `HostList::scratch_view`.)
        let Some((buffer, offset, _, to)) = list.scratch_view(alloc_bytes as u64) else {
            once!("draw: dropped, no scratch memory for a stage's table lists");
            return None;
        };
        let chunk = buffer.as_raw() as usize;
        let view = match self.list_views.get(&(heap_key, chunk)) {
            Some(&view) => view,
            None => {
                let view = self.single(heap_key, host)?;
                // SAFETY: a live buffer.
                let width = unsafe { buffer.GetDesc() }.Width;
                host.raw_at(view, &buffer, 0, width);
                self.list_views.insert((heap_key, chunk), view);
                view
            }
        };
        if bytes > 0 && bytes <= TABLE_SLAB_BYTES {
            self.table_slab = TableSlab {
                list_id,
                heap_key,
                chunk,
                base_offset: offset,
                base_ptr: std::ptr::NonNull::new(to),
                used: bytes,
                cap: alloc_bytes,
                view,
            };
        }
        Some((chunk, offset, to.cast()))
    }

    /// `words` written into `list`'s scratch memory ([`State::place`]):
    /// their chunk and byte offset.
    fn put(
        &mut self,
        list: &HostList,
        heap_key: usize,
        host: &crate::descriptor::host::HostHeap,
        words: &[u32],
    ) -> Option<(usize, u64)> {
        let (chunk, offset, to) = self.place(list, heap_key, host, words.len())?;
        // SAFETY: room for these words of the list's scratch memory, which
        // nothing else writes.
        unsafe { std::ptr::copy_nonoverlapping(words.as_ptr(), to, words.len()) };
        Some((chunk, offset))
    }

    /// The word a table's list holds for the record at `handle`, an entry
    /// its layout names as `kind`: the host view slot of its staged view; a
    /// single slot of the list's own for a view not staged here; the null
    /// slot for no view. For a constant view, where its constants lie: their
    /// offset in the heap view, or a single slot of the list's own made a
    /// raw view of them ([`table_constants`]). `read`: the binding stage
    /// reads the entry, and the view's memory is made readable for `kind`.
    /// The entry says whether that work is owed at its next read by a
    /// stage: unless the list's bits say its staged slot is ready
    /// ([`Seen`]), or `readable` gave a steady answer for a view at a slot
    /// of the list's own; and how long the work done stands ([`Lasts`]). A
    /// constant view's place owes nothing while the list stands: its bytes
    /// were asked for when it was made. None if a single slot is needed and
    /// none is free. `title`: the index of the record's descriptor in its
    /// heap, none past the heap's end (the caller's [`entries_in`]).
    ///
    /// `kept`: at a walk again of a list, the entry's word as built when it
    /// is the list's own ([`Own`]): taken again where the record still asks
    /// for that kind of word, with its view's memory made readable again and
    /// nothing made.
    ///
    /// A staged slot the list named already whose view the list made
    /// readable with nothing left to do ([`Seen`]) is named with no more
    /// work: its record's slot is found with one load
    /// (`crate::descriptor::stage::quick`). Otherwise the view is taken
    /// (found, or made now; nothing is held for it, [`State::live`]) and
    /// made readable.
    #[allow(clippy::too_many_arguments)]
    fn list_entry(
        &mut self,
        list: &HostList,
        title: Option<u32>,
        host: &crate::descriptor::host::HostHeap,
        heap_key: usize,
        staged_here: bool,
        handle: u64,
        kind: ResourceType,
        read: bool,
        kept: Option<(Own, u32)>,
        pre_record: Option<PreRecord>,
    ) -> Option<Entry> {
        use crate::descriptor::stage::{self, Found, Got};
        #[cfg(feature = "diagnostics")]
        use crate::descriptor::host::drawstat;
        let count = |_what: usize| {
            #[cfg(feature = "diagnostics")]
            drawstat::add(_what, 1);
        };
        #[cfg(feature = "diagnostics")]
        let (staged_kind, constant_kind, single_kind, null_kind, elsewhere_kind) =
            (drawstat::LIST_STAGED, drawstat::LIST_CONSTANT, drawstat::LIST_SINGLE, drawstat::LIST_NULL, drawstat::LIST_ELSEWHERE);
        #[cfg(feature = "diagnostics")]
        let constant_made_kind = drawstat::CONSTANTS_MADE;
        #[cfg(not(feature = "diagnostics"))]
        let (staged_kind, constant_kind, single_kind, null_kind, elsewhere_kind, constant_made_kind) = (0, 0, 0, 0, 0, 0);
        // The word kept for the entry, if it was of this kind.
        let kept_as = |own: Own| kept.and_then(|(was, word)| (was == own).then_some(word));
        // Diagnostics: an entry the layout names as constants whose record
        // is another view's (the stage reads that view's slot as a raw view
        // of constants).
        let as_constants = || {
            #[cfg(feature = "diagnostics")]
            drawstat::add(drawstat::CONSTANTS_OTHER_RECORD, u64::from(kind == ResourceType::Cbv));
        };
        if title.is_none() {
            count(null_kind);
            return Some(Entry { word: host.title_null(), owed: false, lasts: Lasts::List, own: Own::None, copy: false });
        }
        let owned_decoded = match pre_record {
            Some(PreRecord::Constant(address, size)) => {
                let constants = |word: u32| Some(Entry { word, owed: false, lasts: Lasts::List, own: Own::Place, copy: false });
                if let Some(word) = kept_as(Own::Place) {
                    count(constant_kind);
                    return constants(word);
                }
                if address == 0 || size == 0 {
                    let index = self.null_constants(heap_key, host)?;
                    count(constant_kind);
                    #[cfg(feature = "diagnostics")]
                    drawstat::add(drawstat::CONSTANTS_NULL, 1);
                    return constants(index);
                }
                return match table_constants(list, host, &mut self.memo, &mut self.fed_held, address, size) {
                    Some(Constants::InHeap(units)) => {
                        count(constant_kind);
                        #[cfg(feature = "diagnostics")]
                        {
                            list.heap_constants(address, size, self.pipeline);
                            drawstat::add(drawstat::CONSTANTS_OTHER_KIND, u64::from(kind != ResourceType::Cbv));
                        }
                        constants(larp_shader::emit::CONSTANTS_IN_HEAP | units)
                    }
                    Some(at) => {
                        let (copy, (buffer, offset)) = (at.of_a_copy(), at.buffer()?);
                        let (index, made) = self.const_at_slot(heap_key, host, buffer, offset, size)?;
                        if made {
                            count(constant_made_kind);
                        }
                        count(constant_kind);
                        constants(index).map(|e| Entry { copy, ..e })
                    }
                    None => {
                        count(null_kind);
                        Some(Entry { word: host.title_null(), owed: false, lasts: Lasts::List, own: Own::None, copy: false })
                    }
                };
            }
            Some(PreRecord::Staged(r, d)) => Some((r, d)),
            Some(PreRecord::Empty) => None,
            None => crate::descriptor::staged_record(handle).map(|r| {
                let d = stage::decode_carried(&r);
                (r, d)
            }),
        };
        let decoded_pair = owned_decoded.as_ref();
        // Named by the list already, with nothing left to make readable (or
        // nothing to make readable now: the stage does not read it). A kept
        // view of a table that only its slot is asked of is named from its
        // key at the list's first sight of it too: the list is live, so what
        // the key names stays until the list ends, as what a take finds.
        if staged_here
            && let Some((r, decoded)) = decoded_pair
            && let Some(q) = stage::quick_decoded(r, decoded)
            && let Some(n) = stage::numbered(q.index)
            && let named = self.seen.named.test(n)
            && (named
                || !read && !q.carried && crate::perf_flags::list_walk() & crate::perf_flags::KEYED != 0)
        {
            let ready = self.seen.ready(list, n, kind, q.texture);
            if ready.is_some() || !read {
                if !named {
                    self.seen.named.set(n);
                    stage::used_quick(r, decoded);
                    #[cfg(feature = "diagnostics")]
                    {
                        let taken = stage::find_decoded(r, decoded, &self.live);
                        if !taken.is_some_and(|t| t.index() == q.index && t.is_texture() == q.texture) {
                            // (Or its view ended between the two looks.)
                            once!("table lists: an entry's key names another slot than its view has (said once)");
                        }
                    }
                }
                #[cfg(feature = "diagnostics")]
                self.repeat_checked(list, r, read && !q.texture);
                count_view(if q.carried { Sight::Carried } else { Sight::Table });
                count_view(if named { Sight::Repeat } else { Sight::First });
                count(staged_kind);
                as_constants();
                let lasts = ready.unwrap_or(if q.texture { Lasts::Textures } else { Lasts::Buffers });
                return Some(Entry { word: pack_table_word(q.index, host), owed: ready.is_none(), lasts, own: Own::None, copy: false });
            }
        }
        // What follows a view's slot: its memory made readable if the stage
        // reads the entry.
        let after = |view: &View, staged: Option<&stage::Taken>| {
            if read { readable(list, kind, view, staged) } else { None }
        };
        // A buffer view the stage reads left null: counted by why for the
        // stage's program (`crate::nullviews`).
        #[cfg(feature = "diagnostics")]
        crate::nullviews::clear();
        let null_read = |_view: &View| {
            #[cfg(feature = "diagnostics")]
            if read {
                crate::nullviews::note(crate::nullviews::buffer_why(crate::nullviews::last()), 0, 0, _view);
            }
        };
        let view = match decoded_pair {
            Some((r, decoded)) if staged_here => match stage::take_decoded(r, decoded, &self.live) {
                Got::Staged(taken) => {
                    // What its making noted (a structured view read raw).
                    #[cfg(feature = "diagnostics")]
                    let why = taken.why();
                    #[cfg(not(feature = "diagnostics"))]
                    let why = 0;
                    #[cfg(feature = "diagnostics")]
                    if read {
                        crate::nullviews::note(crate::nullviews::buffer_why(why), 0, 0, taken.view());
                    }
                    let index = taken.index();
                    let n = stage::numbered(index);
                    count_view(match (taken.made, taken.found) {
                        (true, _) => Sight::Made,
                        (false, Found::Table) => Sight::Table,
                        (false, Found::Carried) => Sight::Carried,
                        (false, Found::Fallback) => Sight::Fallback,
                    });
                    match n {
                        Some(n) if self.seen.named.test(n) => count_view(Sight::Repeat),
                        _ => {
                            count_view(Sight::First);
                            if let Some(n) = n {
                                self.seen.named.set(n);
                            }
                        }
                    }
                    let texture = taken.is_texture();
                    debug_assert_eq!(texture, crate::descriptor::host::is_texture_view(taken.view()));
                    // (A view whose making noted something is made
                    // readable at every use: the note is counted so.)
                    let initial = n.and_then(|n| self.seen.ready(list, n, kind, texture));
                    let ready = resolve_staged_ready(initial, n.is_some() && why == 0, || {
                        let steady = after(taken.view(), Some(&taken))?;
                        let n = n?;
                        self.seen.made_ready(list, n, steady);
                        self.seen.ready(list, n, kind, texture)
                    });
                    count(staged_kind);
                    as_constants();
                    let lasts = ready.unwrap_or(if texture { Lasts::Textures } else { Lasts::Buffers });
                    return Some(Entry { word: pack_table_word(index, host), owed: ready.is_none(), lasts, own: Own::None, copy: false });
                }
                Got::Direct(view) | Got::Other(view) => Some(view),
                Got::Refused(view) => {
                    null_read(&view);
                    let index = match kept_as(Own::Refused) {
                        Some(index) => index,
                        None => {
                            let index = self.single(heap_key, host)?;
                            host.make_null_for(index, &view);
                            index
                        }
                    };
                    let steady = after(&view, None);
                    count(single_kind);
                    as_constants();
                    return Some(Entry { word: pack_table_word(index, host), owed: steady.is_none(), lasts: lasts_of(steady), own: Own::Refused, copy: false });
                }
                Got::Gone => None,
            },
            _ => {
                let view = if let Some((r, _)) = decoded_pair {
                    crate::descriptor::view_of_record(r)
                } else {
                    crate::descriptor::view(handle)
                };
                if decoded_pair.is_some() && view.as_ref().is_some_and(|v| !matches!(v, View::Constant(..))) {
                    count(elsewhere_kind);
                }
                view
            }
        };
        let constants = |word: u32| Some(Entry { word, owed: false, lasts: Lasts::List, own: Own::Place, copy: false });
        // A constant view's place, kept: its bytes were asked for when it was
        // made.
        if matches!(view, Some(View::Constant(..)))
            && let Some(word) = kept_as(Own::Place)
        {
            count(constant_kind);
            return constants(word);
        }
        match view {
            // The null constant view (no address, or no bytes): the
            // console's view of no bytes reads zeros, so does the raw view
            // the shader reads it through. (A raw view of its scratch would
            // hold no fewer than four bytes, which no fill writes.)
            Some(View::Constant(address, size)) if address == 0 || size == 0 => {
                let index = self.null_constants(heap_key, host)?;
                count(constant_kind);
                #[cfg(feature = "diagnostics")]
                drawstat::add(drawstat::CONSTANTS_NULL, 1);
                constants(index)
            }
            // A constant view: where its constants lie, for the shader's
            // raw loads (`larp_shader::emit::SLOT_TABLES`).
            Some(View::Constant(address, size)) => {
                match table_constants(list, host, &mut self.memo, &mut self.fed_held, address, size) {
                Some(Constants::InHeap(units)) => {
                    count(constant_kind);
                    // Diagnostics: the bytes kept for the compare once the
                    // list has run (`crate::constcheck`); and an entry the
                    // layout names as another kind of view, which reads the
                    // null slot for this dword.
                    #[cfg(feature = "diagnostics")]
                    {
                        list.heap_constants(address, size, self.pipeline);
                        drawstat::add(drawstat::CONSTANTS_OTHER_KIND, u64::from(kind != ResourceType::Cbv));
                    }
                    constants(larp_shader::emit::CONSTANTS_IN_HEAP | units)
                }
                Some(at) => {
                    let (copy, (buffer, offset)) = (at.of_a_copy(), at.buffer()?);
                    let (index, made) = self.const_at_slot(heap_key, host, buffer, offset, size)?;
                    if made {
                        count(constant_made_kind);
                    }
                    count(constant_kind);
                    constants(index).map(|e| Entry { copy, ..e })
                }
                None => {
                    count(null_kind);
                    Some(Entry { word: host.title_null(), owed: false, lasts: Lasts::List, own: Own::None, copy: false })
                }
                }
            }
            Some(view) => {
                let index = match kept_as(Own::View) {
                    Some(index) => index,
                    None => {
                        let index = self.single(heap_key, host)?;
                        if let Some(resource) = host.make_held(index, &view) {
                            self.held.push(resource);
                        }
                        index
                    }
                };
                null_read(&view);
                let steady = after(&view, None);
                count(single_kind);
                as_constants();
                Some(Entry { word: pack_table_word(index, host), owed: steady.is_none(), lasts: lasts_of(steady), own: Own::View, copy: false })
            }
            None => {
                once!("table entry: one its layout names holds no view, it is given the null slot");
                count(null_kind);
                Some(Entry { word: host.title_null(), owed: false, lasts: Lasts::List, own: Own::None, copy: false })
            }
        }
    }

    /// A list's entry for the view whose record is at `handle`, made in a
    /// single slot of the stage's own list, for a stage whose program takes
    /// as a slot alone an entry named by its bytes' place ([`bytes_word`],
    /// `slot_views`); the view's
    /// memory made readable as `kind`, the layout's class of the entry. The
    /// null slot where the record names no view; None if no single slot is
    /// free.
    fn view_entry(
        &mut self,
        list: &HostList,
        host: &crate::descriptor::host::HostHeap,
        heap_key: usize,
        handle: u64,
        kind: ResourceType,
    ) -> Option<u32> {
        // Cache read-only single-slot views per `(refresh_key, heap_key, record_words, kind)`
        // to eliminate redundant `CreateShaderResourceView` + dynamic slot allocations.
        // UAVs are excluded so `gpu_writes` copyback tracking is never skipped; `refresh_key`
        // prevents reusing a cached entry across list cuts or refresh clears, and both
        // `tables_done` and `clear` flush `byte_views` before dynamic slots are returned.
        let cache_key = (kind != ResourceType::Uav).then(|| {
            let words = crate::descriptor::read_record_words(handle);
            let kind_tag = match kind {
                ResourceType::Srv => 0u8,
                ResourceType::Uav => 1,
                ResourceType::Cbv => 2,
                _ => 3,
            };
            (list.refresh_key(), heap_key, words, kind_tag)
        });
        if let Some(key) = cache_key
            && let Some(&cached) = self.byte_views.get(&key)
        {
            return Some(cached);
        }
        let view = match cache_key {
            Some((_, _, words, _)) => crate::descriptor::view_from_words(words),
            None => crate::descriptor::view(handle),
        };
        let Some(view) = view else {
            return Some(host.title_null());
        };
        let index = self.single(heap_key, host)?;
        if let Some(resource) = host.make_held(index, &view) {
            self.held.push(resource);
        }
        readable(list, kind, &view, None);
        crate::tablefill::add(crate::tablefill::N::ByteViews, 1);
        let packed = pack_table_word(index, host);
        if let Some(key) = cache_key {
            self.byte_views.insert(key, packed);
        }
        Some(packed)
    }

    /// A list's entry for `view`, at a place the shader moves halves
    /// through, shown as `twin`, its unsigned twin (`crate::halves`): a
    /// single slot of the stage's own list; the view's memory made readable
    /// as `kind`, the layout's class of the entry. None if no single slot is
    /// free.
    fn twin_entry(
        &mut self,
        list: &HostList,
        host: &crate::descriptor::host::HostHeap,
        heap_key: usize,
        view: &View,
        twin: &View,
        kind: ResourceType,
    ) -> Option<u32> {
        let index = self.single(heap_key, host)?;
        if let Some(resource) = host.make_held(index, twin) {
            self.held.push(resource);
        }
        readable(list, kind, view, None);
        crate::halves::add(crate::halves::N::Twins, 1);
        Some(pack_table_word(index, host))
    }

    /// Diagnostics builds, at an entry of
    /// record `r` named with no more work as a staged slot: (`refreshed`: a
    /// buffer view made readable) the list has its refresh, or holds its
    /// copy whose card buffer is the layer's; of a buffer object's copy, if
    /// no write lock on an object opened since the bind's count ([`Seen`])
    /// and one on this object is open, the list noted its use under the open
    /// lock (the lock was open at the ask the slot's bit stands on).
    #[cfg(feature = "diagnostics")]
    fn repeat_checked(&self, list: &HostList, r: &crate::descriptor::Record, refreshed: bool) {
        use crate::descriptor::host::drawstat;
        drawstat::add(drawstat::REPEAT_COMPARED, 1);
        let Some(taken) = crate::descriptor::stage::find(r, &self.live) else {
            return;
        };
        let Some(((shadow, address, len), _, _)) = taken.answer().filter(|_| refreshed) else {
            return;
        };
        if !shadow.refresh_asked(list, address, len) {
            repeat_differs("a staged buffer view's refresh or its copy's hold", address, list.refresh_key().1);
        }
        if let Some(object) = shadow.object()
            && object.in_class()
            && self.seen.opened == crate::bufobj::opened()
            && object.lock_open()
            && !list.noted_open_use(object)
        {
            repeat_differs("a buffer object's use under an open write lock", address, self.seen.opened);
        }
    }

    /// Returns a dynamic raw SRV slot in `heap_key` for `buffer[offset..+256B-aligned(size)]`,
    /// deduplicating identical bindings across tables within the open command list.
    fn const_at_slot(
        &mut self,
        heap_key: usize,
        host: &crate::descriptor::host::HostHeap,
        buffer: &ID3D12Resource,
        offset: u64,
        size: u32,
    ) -> Option<(u32, bool)> {
        // (With the room a constant buffer view of them had:
        // each source holds them on 256 bytes.)
        let aligned_size = u64::from(size).next_multiple_of(256);
        let key = (heap_key, buffer.as_raw() as usize, offset, aligned_size);
        if let Some(&cached) = self.const_at_cache.get(&key) {
            return Some((cached, false));
        }
        let index = self.single(heap_key, host)?;
        host.raw_at(index, buffer, offset, aligned_size);
        self.const_at_cache.insert(key, index);
        Some((index, true))
    }

    /// The slot of the list's own, in the view heap `heap_key`, that reads
    /// zeros as a raw view: what a table's null constant view is read
    /// through. Made at the list's first such entry, held with its other
    /// dynamic slots; kept in `list_views` under no chunk.
    fn null_constants(&mut self, heap_key: usize, host: &crate::descriptor::host::HostHeap) -> Option<u32> {
        if let Some(&index) = self.list_views.get(&(heap_key, 0)) {
            return Some(index);
        }
        let index = self.single(heap_key, host)?;
        host.null_raw_at(index);
        self.list_views.insert((heap_key, 0), index);
        Some(index)
    }

    /// A single dynamic slot of the view heap `heap_key`
    /// for this list, taken [`SINGLES_AT_ONCE`] at a time and held with the
    /// list's other dynamic slots until its submission has run.
    fn single(&mut self, heap_key: usize, host: &crate::descriptor::host::HostHeap) -> Option<u32> {
        if self.singles.0 != heap_key {
            self.singles = (heap_key, Vec::new());
        }
        if let Some(index) = self.singles.1.pop() {
            return Some(index);
        }
        let (first, n) = match host.dynamic(SINGLES_AT_ONCE) {
            Some(first) => (first, SINGLES_AT_ONCE),
            None => (host.dynamic(1)?, 1),
        };
        self.dynamic.push((heap_key, first, n));
        #[cfg(feature = "diagnostics")]
        crate::descriptor::host::drawstat::add(crate::descriptor::host::drawstat::LIST_SINGLES, u64::from(n));
        self.singles.1.extend((first + 1..first + n).rev());
        Some(first)
    }

    /// The first draws, at debug level: what they bind and read
    /// (diagnostics builds).
    #[cfg(feature = "diagnostics")]
    fn trace(&self, kind: &str, count: u32, first: u32) {
        static TRACED: AtomicU64 = AtomicU64::new(0);
        if !tracing::enabled!(tracing::Level::DEBUG) {
            return;
        }
        let listed = crate::capture::listed(crate::queue::presented() + 1);
        let logged = listed || TRACED.fetch_add(1, Ordering::Relaxed) < 64;
        let targets: Vec<String> = self
            .targets
            .iter()
            .filter_map(|&t| crate::resource::host_made(t as This))
            .map(|t| {
                // SAFETY: a live resource.
                let d = unsafe { t.GetDesc() };
                format!("{}x{} f{}", d.Width, d.Height, d.Format.0)
            })
            .collect();
        let v = self.vertex[0];
        let line = format!(
            "{kind} {count} from {first} topology {} pipeline {:#x} targets {targets:?} vb {:#x}+{} stride {} reads {:?}",
            self.topology,
            self.pipeline,
            v.address,
            v.size,
            v.stride,
            self.reads(false)
        );
        if logged {
            tracing::debug!("draw {line}");
        }
        let mut frame = FRAME.lock().unwrap_or_else(|e| e.into_inner());
        if frame.len() < 256 {
            frame.push(line);
        }
    }

    /// What a draw's shaders read, one line per used resource (diagnostics
    /// builds).
    #[cfg(feature = "diagnostics")]
    fn reads(&self, compute: bool) -> Vec<String> {
        let Some(p) = crate::pipeline::peek_host_pipeline(self.pipeline as This) else {
            return vec!["no host pipeline".into()];
        };
        let mut out = Vec::new();
        for stage in &p.stages {
            let t = stage.translated();
            for u in &t.used {
                let what = match (u.root, self.roots_ref(compute).get(usize::from(u.slot))) {
                    (RootType::Table, Some(Root::Table(table))) => {
                        let handle = table + u64::from(u.table_offset_dwords) * 4;
                        describe(crate::descriptor::view(handle).as_ref())
                    }
                    (root, _) => format!("{root:?}"),
                };
                out.push(format!(
                    "{} {:?} s{}+{}: {what}",
                    stage.shader.hash, u.kind, u.slot, u.table_offset_dwords
                ));
            }
        }
        out
    }

    /// With frame generation (`crate::hudless`), before a draw into one
    /// colour target without depth: if the target is one the title
    /// presents, the draw is told there, where the colour without the
    /// interface is copied in front of the title's interface composite.
    /// `triangle`: one triangle, one instance (the composite's shape).
    /// Only copies and barriers are recorded; the target is moved back to
    /// a render target by the draw's own preparation.
    fn before_shown_target(&mut self, list: &HostList, triangle: bool) {
        if self.depth != 0 {
            return;
        }
        let &[target] = self.targets.as_slice() else {
            return;
        };
        let Some(p) = self.ensure_cached_pipeline() else {
            return;
        };
        if p.compute || p.mesh {
            return;
        }
        crate::hudless::before_target_draw(list, target as This, p, triangle);
    }

    pub(crate) fn draw(
        &mut self,
        list: &HostList,
        vertices: u32,
        instances: u32,
        first: u32,
        first_instance: u32,
    ) {
        if self.masked_out() {
            return;
        }
        #[cfg(feature = "diagnostics")]
        self.trace("draw", vertices, first);
        if crate::hudless::wanted() {
            self.before_shown_target(list, vertices == 3 && instances == 1);
        }
        let _sampler_guards = self.prepare(list, false);
        let ready = _sampler_guards.is_some();
        // A pipeline with the rectangle geometry stage draws the title's
        // vertices as they are; any other gets its rectangles expanded.
        let rects = self.topology == RECTANGLES && !self.completes_rects();
        let ran = ready && (!rects || self.rectangles(list, vertices, first));
        if rects {
            // (the expansion set vertex buffers of its own on the host list)
            self.input_vertex = None;
            self.host_input.vertex_count = 0;
        }
        if ran {
            // Rectangles were expanded into their own vertex buffers.
            let (count, from) = if rects {
                (vertices / 3 * 6, 0)
            } else {
                (vertices, first)
            };
            #[cfg(feature = "diagnostics")]
            list.note_op(|| self.op_text(format!("draw {count}x{instances}"), false));
            #[cfg(not(feature = "diagnostics"))]
            list.note_program(|| self.program_text("draw"));
            #[cfg(feature = "diagnostics")]
            self.draw_bytes(list, None);
            #[cfg(feature = "diagnostics")]
            let cells = self.cells_before(list);
            #[cfg(feature = "diagnostics")]
            let recorded =
                self.record_before(list, false, || format!("draw {count}x{instances} from {from} instance {first_instance}"));
            let hud = self.hud_viewport();
            let frontend = hud.or_else(|| if count == 3 && instances == 1 { self.native_frontend_viewport() } else { None });
            if let Some(viewport) = hud { self.set_hud_scissors(list, viewport); }
            if let Some(viewport) = frontend {
                viewports(list, &[viewport]);
            }
            list.note_title_work();
            // SAFETY: an open list with everything set.
            unsafe {
                list.list
                    .DrawInstanced(count, instances, from, first_instance)
            };
            count::direct(self, list, count::PLAIN, [count, instances, from, 0, first_instance]);
            if hud.is_some() { scissors(list, &self.scissors); }
            if frontend.is_some() {
                viewports(list, &self.viewports);
            }
            #[cfg(feature = "diagnostics")]
            crate::passrec::after(list, recorded);
            #[cfg(feature = "diagnostics")]
            self.cells_after(list, cells);
            #[cfg(feature = "diagnostics")]
            self.note_views(list, false, None);
            DRAWN.fetch_add(1, Ordering::Relaxed);
            if !rects {
                self.capture_omm_for_draw(from);
            }
        }
        self.queried(list, ran);
        if !ran {
            DROPPED.fetch_add(1, Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            dropped(self.pipeline);
        }
    }

    /// A title draw on `list`, recorded on the host if `ran`: the title's
    /// occlusion queries open there note it (`crate::query::drawn`), with
    /// the host pipeline's depth, stencil and blend state and the targets
    /// it drew into (diagnostics).
    pub(crate) fn queried(&self, list: &HostList, ran: bool) {
        if !list.queries().open() {
            return;
        }
        crate::query::drawn(list, ran, || match crate::pipeline::peek_host_pipeline(self.pipeline as This) {
            Some(p) if ran => format!(
                "{}; {} colour targets, depth target {}",
                if p.state.is_empty() { "no state" } else { &p.state },
                self.targets.len(),
                self.depth != 0
            ),
            _ => "not drawn".to_owned(),
        });
    }

    /// Whether the bound pipeline completes rectangles itself, in the
    /// geometry stage rectangle pipelines get (`HostPipeline::rects`).
    fn completes_rects(&mut self) -> bool {
        self.ensure_cached_pipeline().is_some_and(|p| p.rects)
    }

    /// Draw the legacy frontend projection on its authored canvas (Darner / DexNom).
    fn set_hud_scissors(&mut self, list: &HostList, viewport: D3D12_VIEWPORT) {
        map_hud_scissors_into(&mut self.hud_scissors, &self.scissors, viewport);
        scissors(list, &self.hud_scissors);
    }

    fn hud_viewport(&mut self) -> Option<D3D12_VIEWPORT> {
        if !crate::hud_layout::active() {
            return None;
        }
        let &[target] = self.targets.as_slice() else { return None };
        let resource = crate::resource::host_copy_made(target as This)?;
        // SAFETY: the shared host copy remains live for this query.
        let desc = unsafe { resource.texture.GetDesc() };
        let &[viewport] = self.viewports.as_slice() else { return None };
        if (desc.Width, desc.Height, desc.Format.0) != (3840, 2160, 28)
            || (viewport.TopLeftX, viewport.TopLeftY, viewport.Width, viewport.Height) != (0.0, 0.0, 3840.0, 2160.0)
        {
            return None;
        }
        let (is_radar_bg, is_minimap_shader) = {
            let Some(pipeline) = self.ensure_cached_pipeline() else {
                return None;
            };
            (
                pipeline.stages.iter().any(|s| s.shader.hash == "2372f66e8b65736f"),
                pipeline.stages.iter().any(|s| s.shader.hash == "67e814f3c3be6dac")
                    && pipeline.stages.iter().any(|s| s.shader.hash == "46447d58f4954cd1"),
            )
        };
        // A stencil quad begins the radar background group. Identify its
        // geometry as well as its shader, since menus use the same shader.
        if is_radar_bg {
            self.hud_radar_group = (|| {
                let Root::Table(table) = self.roots_ref(false).first()? else { return None };
                let View::Constant(address, 768) = crate::descriptor::view(*table)? else { return None };
                let mut bytes = [0u8; 16];
                if !crate::host::read_into(address as *const u8, &mut bytes) { return None; }
                let x = f32::from_le_bytes(bytes[..4].try_into().ok()?);
                let translation = f32::from_le_bytes(bytes[12..].try_into().ok()?);
                Some((x - 0.3229167).abs() < 0.0001 && (translation + 0.97083336).abs() < 0.0001)
            })().is_some_and(|matched| matched) as u8;
        }
        let minimap = (|| {
            if !is_minimap_shader {
                return None;
            }
            let Root::Table(table) = self.roots_ref(false).first()? else { return None };
            let View::Shader(source, _) = crate::descriptor::view(*table)? else { return None };
            let source = crate::resource::host_copy_made(source as This)?;
            // SAFETY: the shared host copy remains live for this query.
            let source = unsafe { source.texture.GetDesc() };
            // The isolated radar surface observed in the retail Series X capture.
            Some((source.Width, source.Height, source.Format.0) == (994, 624, 87))
        })().unwrap_or(false);
        let radar_group = self.hud_radar_group != 0;
        if minimap {
            // The adjacent clock and mouse glyph are submitted after the
            // radar texture, until the next stencil group starts.
            self.hud_radar_group = 2;
        }
        crate::hud_layout::viewport(viewport, minimap || radar_group)
    }

    fn native_frontend_viewport(&mut self) -> Option<D3D12_VIEWPORT> {
        let &(width, height) = larp_core::NATIVE_OUTPUT.get()?;
        if self.depth != 0 {
            return None;
        }
        let &[viewport] = self.viewports.as_slice() else {
            return None;
        };
        if (viewport.TopLeftX, viewport.TopLeftY, viewport.Width, viewport.Height) != (0.0, 0.0, width as f32, height as f32) {
            return None;
        }
        let is_frontend = {
            let pipeline = self.ensure_cached_pipeline()?;
            pipeline.stages.iter().any(|stage| stage.shader.hash == "0602c2384acbb3b2")
                && pipeline.stages.iter().any(|stage| stage.shader.hash == "a78d088fa55aa495")
        };
        if !is_frontend {
            return None;
        }
        let Root::Table(table) = self.roots_ref(false).first()? else {
            return None;
        };
        let View::Constant(address, 480) = crate::descriptor::view(table.checked_add(64)?)? else {
            return None;
        };
        let mut matrix = [0u8; 64];
        if !crate::host::read_into(address.checked_add(64)? as *const u8, &mut matrix) {
            return None;
        }
        #[rustfmt::skip]
        let legacy_projection: [f32; 16] = [
            2.0 / 3840.0, 0.0, 0.0, 0.0,
            0.0, -2.0 / 2160.0, 0.0, 0.0,
            0.0, 0.0, -1.0, 0.0,
            -1.0, 1.0, 0.0, 1.0,
        ];
        if !matrix.as_chunks::<4>().0.iter().zip(legacy_projection).all(|(word, expected)| f32::from_le_bytes(*word) == expected)
        {
            return None;
        }
        static FIRST: std::sync::Once = std::sync::Once::new();
        FIRST.call_once(|| tracing::info!("the frontend's legacy 4K projection drawn on the 1440p target"));
        Some(D3D12_VIEWPORT { Width: 3840.0, Height: 2160.0, ..viewport })
    }

    /// Binds vertex buffers holding the rectangles of vertices `first..first
    /// + count` as triangles, made when the list is submitted.
    fn rectangles(&self, list: &HostList, count: u32, first: u32) -> bool {
        let p = match &self.cached_pipeline {
            Some((id, cached)) if *id == self.pipeline && self.pipeline != 0 => cached.clone(),
            _ => {
                let Some(made) = crate::pipeline::host_pipeline(self.pipeline as This) else {
                    return false;
                };
                made
            }
        };
        let rects = u64::from(count / 3);
        for slot in 0..32 {
            let (start, end) = p.input_ranges[slot as usize];
            if start == end {
                continue;
            }
            // Keep the immutable pipeline input layout alive for deferred expansion.
            // Clone its Arc instead of allocating a filtered Vec for every draw.
            let inputs = p.inputs.clone();
            let v = self.vertex[slot as usize];
            let stride = u64::from(v.stride);
            let from = v.address + u64::from(first) * stride;
            // A product that overflows u64 is refused, not wrapped: a
            // wrapped size would hand the GPU a tiny buffer for a huge
            // draw.
            let (Some(vertex_len), Some(scratch_len)) = (
                rects_scratch_len(rects, 3, stride),
                rects_scratch_len(rects, 6, stride),
            ) else {
                once!(slot, "rectangles: scratch size overflows, not drawn");
                return false;
            };
            // The view's `SizeInBytes` is u32: a scratch that does not fit
            // in u32 would truncate there, so the view would not describe
            // the bytes the CPU filled. Refused before any allocation.
            if scratch_len > u64::from(u32::MAX) {
                once!(slot, "rectangles: scratch size exceeds u32, not drawn");
                return false;
            }
            if v.address == 0
                || stride == 0
                || !vertices_fit(first, count, stride, u64::from(v.size))
                || crate::shadow::find(from, vertex_len).is_none()
            {
                once!(slot, "rectangles: vertices outside their buffer, not drawn");
                return false;
            }
            // Vertices in memory the GPU owns: title memory there holds
            // nothing (said once, counted).
            if crate::regions::touches_owned(from as usize, vertex_len as usize) {
                crate::regions::refused(crate::regions::Refused::Rects, from as usize, vertex_len as usize);
                return false;
            }
            let Some((gpu, to)) = list.scratch(scratch_len) else {
                return false;
            };
            // A piece's address is not memory: its system copy is read
            // (`crate::pieces`).
            let address = from;
            let from = crate::pieces::readable(from, vertex_len, crate::pieces::Reader::Rects);
            // No live piece behind a piece's address: nothing to read.
            if crate::pieces::holds(from, 1) {
                once!(slot, "rectangles: vertices at a piece's address with no piece, not drawn");
                return false;
            }
            // A piece's system copy lies in the streaming allocator's arena,
            // whose blocks' pages are decommitted at their release
            // (`crate::pager`), which nothing orders with the submission
            // that reads them.
            let system_copy = from != address;
            let (from, to, stride) = (from as usize, to as usize, stride as usize);
            let n = rects as usize;
            list.defer_host_read(from as *const u8, n * 3 * stride, move || {
                // The vertices are read in place, at submission: no change
                // of mapping under the read (see
                // `crate::watch::title_memory_reading`).
                let _mapped = crate::watch::title_memory_reading(from, n * 3 * stride);
                // SAFETY: the scratch memory is the list's.
                let dst = unsafe { std::slice::from_raw_parts_mut(to as *mut u8, n * 6 * stride) };
                if system_copy {
                    // A piece's system copy may be gone by now: copied with
                    // a read that fails instead of faulting. Gone, the
                    // vertices are zeros: every vertex the same, triangles
                    // of no area, nothing drawn (but by a vertex shader
                    // that places vertices by `SV_VertexID`).
                    let mut src = vec![0u8; n * 3 * stride];
                    if crate::safecopy::copy_known(from as *const u8, src.as_mut_ptr(), src.len()) {
                        crate::primitive::expand_rects(
                            &src,
                            dst,
                            stride,
                            inputs[usize::from(start)..usize::from(end)]
                                .iter()
                                .map(|e| (e.offset, e.format)),
                        );
                    } else {
                        dst.fill(0);
                        crate::pieces::rects_gone();
                    }
                    return;
                }
                // SAFETY: the vertices lie in a title buffer (checked when
                // recorded).
                let src = unsafe { std::slice::from_raw_parts(from as *const u8, n * 3 * stride) };
                crate::primitive::expand_rects(
                    src,
                    dst,
                    stride,
                    inputs[usize::from(start)..usize::from(end)]
                        .iter()
                        .map(|e| (e.offset, e.format)),
                );
            });
            let view = D3D12_VERTEX_BUFFER_VIEW {
                BufferLocation: gpu,
                SizeInBytes: scratch_len as u32,
                StrideInBytes: v.stride,
            };
            // SAFETY: an open list; the view names live scratch memory.
            unsafe { list.list.IASetVertexBuffers(slot, Some(&[view])) };
        }
        true
    }

    pub(crate) fn draw_indexed(
        &mut self,
        list: &HostList,
        indices: u32,
        instances: u32,
        first: u32,
        base: i32,
        first_instance: u32,
    ) {
        if self.masked_out() {
            return;
        }
        #[cfg(feature = "diagnostics")]
        self.trace("indexed", indices, first);
        // Indexed rectangles are drawn by the rectangle geometry stage
        // alone (nothing expands them on the CPU).
        let lost = self.topology == RECTANGLES && !self.completes_rects();
        if lost {
            once!("rectangles: indexed ones not drawn");
        }
        if crate::hudless::wanted() {
            self.before_shown_target(list, false);
        }
        let _sampler_guards = (!lost).then(|| self.prepare(list, true)).flatten();
        let ran = _sampler_guards.is_some();
        if ran {
            #[cfg(feature = "diagnostics")]
            list.note_op(|| self.op_text(format!("indexed {indices}x{instances}"), false));
            #[cfg(not(feature = "diagnostics"))]
            list.note_program(|| self.program_text("indexed"));
            #[cfg(feature = "diagnostics")]
            self.draw_bytes(list, None);
            #[cfg(feature = "diagnostics")]
            let cells = self.cells_before(list);
            #[cfg(feature = "diagnostics")]
            let recorded = self.record_before(list, false, || {
                format!("indexed {indices}x{instances} from {first} base {base} instance {first_instance}")
            });
            let hud = self.hud_viewport();
            if let Some(viewport) = hud {
                self.set_hud_scissors(list, viewport);
                viewports(list, &[viewport]);
            }
            list.note_title_work();
            // SAFETY: an open list with everything set.
            unsafe {
                list.list
                    .DrawIndexedInstanced(indices, instances, first, base, first_instance)
            };
            count::direct(self, list, count::INDEXED, [indices, instances, first, base as u32, first_instance]);
            if hud.is_some() {
                scissors(list, &self.scissors);
                viewports(list, &self.viewports);
            }
            #[cfg(feature = "diagnostics")]
            crate::passrec::after(list, recorded);
            #[cfg(feature = "diagnostics")]
            self.cells_after(list, cells);
            #[cfg(feature = "diagnostics")]
            self.note_views(list, false, None);
            DRAWN.fetch_add(1, Ordering::Relaxed);
            self.capture_omm_for_draw(base.max(0) as u32);
        }
        self.queried(list, ran);
        if !ran {
            DROPPED.fetch_add(1, Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            dropped(self.pipeline);
        }
    }
}

impl State {
    /// Indirect execution of a one-argument signature of `kind` (PC
    /// numbering: 0 draw, 1 indexed draw, 2 dispatch, 10 mesh dispatch) with
    /// records `stride` bytes apart at title address `arguments`, and the
    /// record count at `count` if the title gives one: the GPU reads them
    /// from the buffer's host copy, where earlier dispatches may have
    /// written them. False if it cannot run on the host.
    pub(crate) fn execute_indirect(
        &mut self,
        list: &HostList,
        (kind, stride, max): (u32, u32, u32),
        arguments: u64,
        count: Option<u64>,
    ) -> bool {
        // Skip before the argument clamp can mutate the indirect buffer.
        if crate::pipeline::is_skipped(self.pipeline as This) {
            #[cfg(feature = "diagnostics")]
            {
                crate::pipeline::note_drop(self.pipeline as This);
                if kind == DISPATCH { self.list_dropped_roots(None); }
            }
            return false;
        }
        if crate::pipeline::is_builder(self.pipeline as This) {
            return false;
        }
        const DRAW: u32 = 0;
        const INDEXED: u32 = 1;
        const DISPATCH: u32 = 2;
        const MESH: u32 = 10;
        // (done: nothing of it exists)
        if kind != DISPATCH && self.masked_out() {
            return true;
        }
        #[cfg(feature = "diagnostics")]
        let why = |what: &str| crate::pipeline::note_why(format!("indirect kind {kind}: {what}"));
        #[cfg(not(feature = "diagnostics"))]
        let why = |_: &str| {};
        let p = match &self.cached_pipeline {
            Some((id, cached)) if *id == self.pipeline && self.pipeline != 0 => cached.clone(),
            _ => {
                let Some(made) = crate::pipeline::host_pipeline(self.pipeline as This) else {
                    #[cfg(feature = "diagnostics")]
                    {
                        crate::pipeline::note_drop(self.pipeline as This);
                        if kind == DISPATCH { self.list_dropped_roots(None); }
                    }
                    return false;
                };
                self.cached_pipeline = Some((self.pipeline, made.clone()));
                made
            }
        };
        // Indirect rectangles (the title's tiled lighting, 256
        // indirect draws a frame, makes their corners from the vertex
        // number) are completed by the pipeline's geometry stage: the
        // arguments stay the title's, three vertices a rectangle. They
        // cannot be expanded on the CPU, which does not know their count.
        // shortcut: in a pipeline without that stage, a rectangle with no
        // per-vertex inputs is drawn as its first triangle (three vertices,
        // half of it), and one with vertex buffers is not drawn.
        let made_rects = !p.rects
            && kind == DRAW
            && self.topology == RECTANGLES
            && !p.inputs.iter().any(|e| !e.per_instance);
        if made_rects {
            once!("rectangles: indirect ones without vertex inputs drawn as their first triangle");
        }
        let matches_kind = match kind {
            DRAW | INDEXED => {
                (self.topology != RECTANGLES || made_rects || p.rects) && !p.compute && !p.mesh
            }
            MESH => !p.compute && p.mesh,
            DISPATCH => p.compute,
            _ => false,
        };
        if !matches_kind {
            why(&format!(
                "pipeline mismatch (compute {}, mesh {}, topology {})",
                p.compute, p.mesh, self.topology
            ));
            return false;
        }
        // (Left out on purpose, so not a call that could not run. Ours only
        // ever takes the place of a direct dispatch.)
        if kind == DISPATCH && self.light_taken(list, &p, false) == crate::pathlite::Take::Leave {
            return true;
        }
        let len = u64::from(stride) * u64::from(max.max(1));
        let Some(args) = self.memo.find(arguments, len, Asker::Indirect) else {
            why("arguments outside title buffers");
            return false;
        };
        let counter = match count {
            Some(at) => match self.memo.find(at, 4, Asker::Indirect) {
                Some(s) => Some((s, at)),
                None => {
                    why("count outside title buffers");
                    return false;
                }
            },
            None => None,
        };
        if !matches!(kind, DRAW | INDEXED | DISPATCH | MESH) || !has_host_signature(kind, stride) {
            why("no host signature");
            return false;
        }
        let offset = args.offset(arguments);
        // A dispatch by a program that takes the number of its first group,
        // which may have more groups than the host runs in one dimension:
        // in parts if its program's record can pass that
        // (`crate::indirect::bounded` says no), else as the title made it.
        let based = if kind == DISPATCH && max == 1 && count.is_none() {
            group_base(&p)
        } else {
            None
        };
        let exempt = based
            .and(p.stages.first())
            .and_then(|stage| crate::indirect::bounded(stage.shader.hash.as_str()));
        let parts = based
            .filter(|_| exempt.is_none() && has_host_signature(DISPATCH, crate::indirect::PART_BYTES as u32));
        let (clamped, at) = {
            args.refresh(list, arguments, len, Ask::sized(Who::Indirect, len));
            if let Some((s, at)) = &counter {
                s.refresh(list, *at, 4, Ask::sized(Who::Indirect, 4));
            }
            // The title's own record is executed where it is, in its host
            // copy: an indirect execution as the title made it. By the
            // title's ordering a record holds what its writer put there when
            // it is executed (its barrier to execute-indirect after the
            // write, passed through, or its wait for the writer's value: a
            // barrier at the start of the host list after it, `crate::list`
            // `cut`), and the title bounds nothing itself;
            // a clamp pass per such
            // record changed the counts of none. The list's budget does not
            // apply to it. Records executed in parts are clamped: a clamp
            // binds a compute pipeline of its own and copies clamped active
            // records into a place of a scratch buffer.
            let unclamped = parts.is_none();
            let (clamped, at) = if parts.is_some() {
                let Some((buf, at)) = crate::indirect::bound_split(list, (&args.buffer, offset)) else {
                    why("not bounded (no clamp, or arguments not 4-byte aligned)");
                    return false;
                };
                (Some(buf), at)
            } else {
                (None, offset)
            };
            #[cfg(feature = "diagnostics")]
            note_based(exempt, parts.is_some().then_some(&*p));
            // Diagnostics: whether a record executed as made by its count's
            // bound asks more than the host runs.
            #[cfg(feature = "diagnostics")]
            let checked = exempt.is_some() && {
                let tag = p.stages.first().and_then(|s| u32::from_str_radix(s.shader.hash.get(..8)?, 16).ok());
                let bounded_ref = clamped.as_ref().unwrap_or(&args.buffer);
                crate::indirect::record_check(list, (bounded_ref, at), tag.unwrap_or(u32::MAX))
            };
            #[cfg(not(feature = "diagnostics"))]
            let checked = false;
            // (A clamp or a check bound its own compute pipeline and root.)
            if !unclamped || checked {
                self.host_pipeline = 0;
                self.host_roots[1] = 0;
            }
            // Where the record is in what the execution reads: in the
            // scratch buffer, or in the host copy itself.
            (clamped, at)
        };
        let bounded = clamped.as_ref().unwrap_or(&args.buffer);
        let _sampler_guards = match kind {
            DRAW | INDEXED => self.prepare_with(list, &p, kind == INDEXED),
            MESH => self.prepare_with(list, &p, false),
            DISPATCH => self.bind(list, &p, true),
            _ => None,
        };
        if _sampler_guards.is_none() {
            why("prepare failed");
            return false;
        }
        if kind == DISPATCH {
            self.observe_rt_materials(list, &p);
            self.note_omm_compute_uavs(&p);
        }
        #[cfg(feature = "diagnostics")]
        list.note_op(|| {
            self.op_text(format!("indirect kind {kind} max {max} at {arguments:#x}"), kind == DISPATCH)
        });
        #[cfg(not(feature = "diagnostics"))]
        list.note_program(|| self.program_text("indirect"));
        #[cfg(feature = "diagnostics")]
        self.draw_bytes(
            list,
            Some(crate::capture::ByteView {
                label: "indirect arguments".to_owned(),
                address: arguments,
                len,
                note: format!("kind {kind}, {max} record(s) of {stride} bytes, as the execution reads them"),
                host: if parts.is_some() {
                    Err("clamped into the scratch buffer in parts: not read".to_owned())
                } else {
                    Ok((bounded.clone(), at, format!("copy {} {}", args.id(), args.placement()), len))
                },
            }),
        );
        #[cfg(feature = "diagnostics")]
        let cells = if kind == DISPATCH { None } else { self.cells_before(list) };
        #[cfg(feature = "diagnostics")]
        let recorded = self.record_before(list, kind == DISPATCH, || {
            format!("indirect kind {kind} max {max} stride {stride} at {arguments:#x}{}", if parts.is_some() { " in parts" } else { "" })
        });
        list.note_title_work();
        // SAFETY: an open list with everything set; the scratch buffer and
        // host copies are kept alive by the list, and the signature is cached.
        if let Some((param, dword)) = parts {
            with_host_signature(DISPATCH, crate::indirect::PART_BYTES as u32, |signature| unsafe {
                for part in 0..crate::indirect::SPLIT {
                    list.list.SetComputeRoot32BitConstant(param, part * crate::indirect::PART, dword);
                    let at = at + u64::from(part) * crate::indirect::PART_BYTES;
                    list.list.ExecuteIndirect(signature, 1, bounded, at, None, 0);
                }
                list.list.SetComputeRoot32BitConstant(param, 0, dword);
            });
            self.sent.forget(true, param);
        } else {
            with_host_signature(kind, stride, |signature| unsafe {
                list.list.ExecuteIndirect(
                    signature,
                    max,
                    bounded,
                    at,
                    counter.as_ref().map(|(s, _)| &s.buffer),
                    counter.as_ref().map_or(0, |(s, at)| s.offset(*at)),
                )
            });
        }
        let counts = counter.as_ref().map(|(s, at)| (&s.buffer, s.offset(*at)));
        count::indirect(self, list, (kind, stride, max), &args, arguments, (bounded, at), counts, parts.is_some());
        #[cfg(feature = "diagnostics")]
        crate::passrec::after(list, recorded);
        #[cfg(feature = "diagnostics")]
        self.cells_after(list, cells);
        #[cfg(feature = "diagnostics")]
        self.note_views(list, kind == DISPATCH, Some(if parts.is_some() { None } else { Some((arguments, len)) }));
        if kind == DISPATCH {
            DISPATCHED.fetch_add(1, Ordering::Relaxed);
        } else {
            DRAWN.fetch_add(1, Ordering::Relaxed);
            self.capture_omm_for_draw(0);
        }
        // The stand-in for reflections after the program that gives rays
        // that found nothing the sky (`crate::ambient`, `Role::Miss`).
        if kind == DISPATCH
            && let Some(role @ crate::ambient::Role::Miss) = p.stages.first().and_then(|s| s.shader.ambient)
            && crate::ambient::on()
            && self.ambient(list, &p, role)
        {
            self.set_again(list);
        }
        if kind == DISPATCH && crate::rrrays::on() {
            self.rays_after(list, &p);
        }
        true
    }
}

/// The thread groups that hold `threads` threads in each dimension of a
/// compute pipeline's program: each count divided by the console program's
/// group size, rounded up. The host starts every lane of the last group.
fn groups_of(p: &HostPipeline, threads: [u32; 3]) -> [u32; 3] {
    let Some(stage) = p.stages.first() else { return threads };
    let Some(group) = stage.translated().threads.filter(|g| !g.contains(&0)) else {
        once!(
            pipeline = %p.name,
            "dispatch: counted in threads, of a program without a thread-group size; the counts are dispatched as \
             groups"
        );
        return threads;
    };
    std::array::from_fn(|d| threads[d].div_ceil(group[d]))
}

/// Diagnostics: indirect dispatches of programs with a group base executed
/// as made, by [`crate::indirect::Bound`], and those split, by program.
#[cfg(feature = "diagnostics")]
static BASED: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
#[cfg(feature = "diagnostics")]
static SPLIT_BY: std::sync::Mutex<Option<std::collections::HashMap<String, u64>>> = std::sync::Mutex::new(None);

/// Diagnostics: an indirect dispatch of a program with a group base,
/// executed as made by its count's bound (`exempt`), or split (`split`,
/// its pipeline).
#[cfg(feature = "diagnostics")]
fn note_based(exempt: Option<crate::indirect::Bound>, split: Option<&crate::pipeline::host::HostPipeline>) {
    if let Some(b) = exempt {
        BASED[b as usize].fetch_add(1, Ordering::Relaxed);
    }
    if let Some(p) = split {
        let hash = p.stages.first().map_or("?", |s| s.shader.hash.as_str());
        let mut by = SPLIT_BY.lock().unwrap_or_else(|e| e.into_inner());
        let by = by.get_or_insert_with(Default::default);
        match by.get_mut(hash) {
            Some(n) => *n += 1,
            None => {
                by.insert(hash.to_owned(), 1);
            }
        }
    }
}

/// The split lines (diagnostics): indirect dispatches of programs with a
/// group base, executed as made or in parts, and the check of those
/// executed as made, per frame.
#[cfg(feature = "diagnostics")]
fn split_report(frames: f64) {
    let [cpu, writer, screen, unread] = [0, 1, 2, 3].map(|i| BASED[i].swap(0, Ordering::Relaxed) as f64 / frames);
    let mut by: Vec<(String, u64)> =
        SPLIT_BY.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default().into_iter().collect();
    by.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let split = by.iter().map(|(_, n)| *n).sum::<u64>() as f64 / frames;
    let most: Vec<String> = by.iter().take(16).map(|(h, n)| format!("{h} {:.1}", *n as f64 / frames)).collect();
    tracing::debug!(
        "  indirect dispatches of programs that take their first group's number, per frame: {:.1} executed as the \
         title made them ({cpu:.1} bounded by the CPU's caps, {writer:.1} by their writer's groups, {screen:.1} by \
         the screen's tiles, {unread:.1} with no bound read and nothing read that passes the limit); {split:.1} \
         executed in parts through our clamp pass ({} programs), by program, most first: {}",
        cpu + writer + screen + unread,
        by.len(),
        most.join(", "),
    );
    let asked = &crate::indirect::EXEMPT_ASKED;
    let [over, largest, tag] = [0, 1, 2].map(|i| asked[i].swap(0, Ordering::Relaxed));
    tracing::debug!(
        "  indirect records executed as made that asked more than 65,535 groups in a dimension (must be 0; a \
         program that does belongs in indirect.rs OVER): {:.1} per frame; the most groups in x one asked: \
         {largest}; a program one of them was of: {}",
        over as f64 / frames,
        if over == 0 { "none".to_owned() } else { format!("{tag:08x}") },
    );
}

/// Splits a dispatch dimension into parts of at most 65,535 groups (`indirect::PART`),
/// yielding `(first_group, group_count)` pairs.
fn dispatch_parts(groups: u32) -> impl Iterator<Item = (u32, u32)> {
    (0..groups)
        .step_by(crate::indirect::PART as usize)
        .map(move |first| (first, (groups - first).min(crate::indirect::PART)))
}

/// Where a compute pipeline's program takes the number of its first thread
/// group (`larp_shader::emit::USER_GROUP_BASE`): the root parameter of
/// its user data and the dword in it.
fn group_base(p: &crate::pipeline::host::HostPipeline) -> Option<(u32, u32)> {
    let stage = p.stages.first().filter(|_| p.compute)?;
    let (param, _) = stage.user_data?;
    let base = RootType::Other(larp_shader::emit::USER_GROUP_BASE);
    let word = stage.translated().host.user_data.iter().find(|u| u.root == base)?;
    Some((param, word.index))
}

type HostSignatures = Vec<((u32, u32), ID3D12CommandSignature)>;

// Each thread keeps the host command signatures it asked for: the global lock
// is taken only on a thread's first ask of a `(kind, stride)` pair.
thread_local! {
    static HOST_SIGNATURES: std::cell::RefCell<HostSignatures> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Ensures the host command signature for `(kind, stride)` exists in this
/// thread's cache without cloning its COM interface.
fn has_host_signature(kind: u32, stride: u32) -> bool {
    if HOST_SIGNATURES.with_borrow(|m| m.iter().any(|(k, _)| *k == (kind, stride))) {
        return true;
    }
    let Some(signature) = host_signature_made(kind, stride) else {
        return false;
    };
    HOST_SIGNATURES.with_borrow_mut(|m| m.push(((kind, stride), signature)));
    true
}

/// Runs `f` with a borrowed reference to the cached host command signature
/// for `(kind, stride)` (zero COM `AddRef`/`Release` per indirect call).
fn with_host_signature<R>(kind: u32, stride: u32, f: impl FnOnce(&ID3D12CommandSignature) -> R) -> Option<R> {
    if !has_host_signature(kind, stride) {
        return None;
    }
    HOST_SIGNATURES.with_borrow(|m| m.iter().find(|(k, _)| *k == (kind, stride)).map(|(_, s)| f(s)))
}

/// [`host_signature`], from the signatures every thread shares.
fn host_signature_made(kind: u32, stride: u32) -> Option<ID3D12CommandSignature> {
    static MADE: std::sync::Mutex<Vec<((u32, u32), ID3D12CommandSignature)>> =
        std::sync::Mutex::new(Vec::new());
    let mut made = MADE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, s)) = made.iter().find(|(k, _)| *k == (kind, stride)) {
        return Some(s.clone());
    }
    let argument = D3D12_INDIRECT_ARGUMENT_DESC {
        Type: D3D12_INDIRECT_ARGUMENT_TYPE(kind as i32),
        ..Default::default()
    };
    let desc = D3D12_COMMAND_SIGNATURE_DESC {
        ByteStride: stride,
        NumArgumentDescs: 1,
        pArgumentDescs: &argument,
        NodeMask: 0,
    };
    let mut signature: Option<ID3D12CommandSignature> = None;
    // SAFETY: a description of one argument; no root arguments.
    let result = unsafe {
        crate::host::host()?.device.CreateCommandSignature(
            &desc,
            None::<&ID3D12RootSignature>,
            &mut signature,
        )
    };
    if let Err(e) = result {
        once!(error = %e, kind, stride, "host command signature: refused");
        return None;
    }
    let signature = signature?;
    #[cfg(feature = "diagnostics")]
    crate::passes::signature(&signature, kind);
    made.push(((kind, stride), signature.clone()));
    Some(signature)
}

/// For the table at `table`, the entries among the shader's half places
/// there (`halves`, their dwords, `HostShader::half_views`) whose view has
/// an unsigned twin (`crate::halves::twin`): (entry, view, twin). Each half
/// place's view is counted by its format (`crate::halves::looked`).
fn half_twins(
    heap: &crate::descriptor::Heap,
    live: &crate::descriptor::stage::Live,
    table: u64,
    halves: &[u32],
) -> Vec<(u32, View, View)> {
    let mut twins = Vec::new();
    for &dword in halves {
        let k = dword / 8;
        let handle = table + u64::from(k) * 32;
        // (An entry past the heap's end has no record: the list names the null slot.)
        let view = if heap.index(handle).is_none() {
            None
        } else if let Some(r) = crate::descriptor::staged_record(handle)
            && let Some(taken) = crate::descriptor::stage::find(&r, live)
        {
            Some(taken.view().clone())
        } else {
            crate::descriptor::view(handle)
        };
        if let Some(twin) = crate::halves::looked(view.as_ref())
            && let Some(view) = view
            && !twins.iter().any(|w: &(u32, View, View)| w.0 == k)
        {
            twins.push((k, view, twin));
        }
    }
    twins
}

/// The kind a list's entry is made readable as: its class in the table's
/// layout ([`Built::entries`]).
fn entry_kind(entry: u32) -> ResourceType {
    match entry >> crate::tablefill::CLASS_SHIFT & 3 {
        crate::tablefill::SRV => ResourceType::Srv,
        crate::tablefill::UAV => ResourceType::Uav,
        _ => ResourceType::Cbv,
    }
}

/// The word of the table entry at `handle` if its record carries bytes of
/// the fed heap (`crate::descriptor::stage::carried_bytes`): their place in
/// the heap view (`larp_shader::emit::BYTES_IN_HEAP`), and the list's
/// read of them noted, as for a table's constants ([`table_constants`]):
/// they are complete before the list is closed, and its submission goes
/// behind their copies. No view is made and nothing is held; the word
/// stands while the list does. None for any other record, and for bytes the
/// heap view does not show on 16 bytes (or with no heap view): that entry
/// is a view like any other.
#[cfg(feature = "diagnostics")]
fn bytes_word(list: &HostList, host: &crate::descriptor::host::HostHeap, handle: u64) -> Option<u32> {
    let r = crate::descriptor::staged_record(handle)?;
    bytes_word_from_record(list, host, Some(&r))
}

enum PreRecord {
    Constant(u64, u32),
    Staged(crate::descriptor::Record, crate::descriptor::stage::DecodedCarried),
    Empty,
}

#[cfg(feature = "diagnostics")]
fn bytes_word_from_record(list: &HostList, host: &crate::descriptor::host::HostHeap, record: Option<&crate::descriptor::Record>) -> Option<u32> {
    let r = record?;
    let (at, len) = crate::descriptor::stage::carried_bytes(r)?;
    let units = host.heap_view(at, len)?;
    let copy = crate::heapfeed::copy_holding(at, u64::from(len))?;
    copy.refresh(list, at, u64::from(len), Ask::sized(Who::TableSrv, u64::from(len)));
    Some(larp_shader::emit::BYTES_IN_HEAP | units)
}

/// A list's entry (its index and class) with what a walk found: what its
/// word is ([`Own`]), whether its work is owed again ([`OWED`]) and how long
/// the work done stands ([`Lasts`]).
fn walked(entry: u32, found: &Entry) -> u32 {
    entry & !(3 << OWN_SHIFT | OWED | 3 << LASTS_SHIFT)
        | (found.own as u32) << OWN_SHIFT
        | if found.owed { OWED } else { 0 }
        | (found.lasts as u32) << LASTS_SHIFT
}

impl Built {
    /// Marks `entry` as [`OWED`] when its [`Lasts`] lifetime matches a moved counter.
    #[inline]
    fn reowe_entry(entry: u32, buf_emptied: bool, tex_emptied: bool, opened: bool) -> u32 {
        match Lasts::of(entry) {
            Lasts::Buffers if buf_emptied => entry | OWED,
            Lasts::Textures if tex_emptied => entry | OWED,
            Lasts::Opening if opened => entry | OWED,
            _ => entry,
        }
    }

    /// Applies split `Counts` invalidation to a standing list's entries,
    /// updating `owed`/`owing`/`lasts_mask` and `self.counts`.
    fn invalidate_standing(&mut self, now: Counts) -> (bool, bool) {
        let buf_emptied = self.counts.buffers != now.buffers;
        let tex_emptied = self.counts.textures != now.textures;
        let opened = self.counts.objects != now.objects;
        let dirty_mask = self.counts.dirty_mask(now);
        if self.lasts_mask & dirty_mask != 0 {
            for e in &mut self.entries {
                *e = Self::reowe_entry(*e, buf_emptied, tex_emptied, opened);
            }
            self.owe();
        }
        self.counts = now;
        (buf_emptied || tex_emptied, opened)
    }

    /// Resolves each entry once. A failed build stays invalid and a retry
    /// starts its pending-work accounting again from zero.
    #[inline]
    fn rebuild_entries(&mut self, mut resolve: impl FnMut(&mut Self, usize, u32) -> Option<u32>) -> Option<()> {
        debug_assert!(!self.made);
        let word_count = self.words.len();
        self.reset_owing();
        for i in 0..self.entries.len() {
            let entry = self.entries[i];
            let entry = resolve(self, i, entry)?;
            debug_assert_eq!(self.words.len(), word_count);
            self.set_entry(i, entry);
        }
        #[cfg(debug_assertions)]
        self.assert_owing_matches_rescan();
        Some(())
    }

    #[cfg(debug_assertions)]
    fn assert_owing_matches_rescan(&self) {
        let mut owing = vec![0; self.words.len().div_ceil(64)];
        let mut owed = 0;
        let mut mask = 0u8;
        for &entry in &self.entries {
            mask |= 1u8 << (Lasts::of(entry) as u8);
            if entry & OWED != 0 {
                let slot = (entry & crate::tablefill::INDEX) as usize;
                owing[slot / 64] |= 1 << (slot % 64);
                owed += 1;
            }
        }
        debug_assert_eq!(self.owed, owed);
        debug_assert_eq!(self.owing, owing);
        debug_assert_eq!(self.lasts_mask, mask);
    }

    fn reset_owing(&mut self) {
        self.owing.clear();
        self.owing.resize(self.words.len().div_ceil(64), 0);
        self.owed = 0;
        self.lasts_mask = 0;
    }

    fn note_owed(&mut self, e: u32) {
        self.lasts_mask |= 1u8 << (Lasts::of(e) as u8);
        if e & OWED != 0 {
            let k = (e & crate::tablefill::INDEX) as usize;
            self.owing[k / 64] |= 1 << (k % 64);
            self.owed += 1;
        }
    }

    /// Record a rebuilt entry and its pending work in the same pass.
    fn set_entry(&mut self, i: usize, e: u32) {
        self.entries[i] = e;
        self.note_owed(e);
    }

    /// Recompute pending work after invalidating a standing list.
    fn owe(&mut self) {
        self.reset_owing();
        for i in 0..self.entries.len() {
            self.note_owed(self.entries[i]);
        }
    }

    /// Counts slot `k`, found anew by a build for a stage that reads it or
    /// not, and notes it as [`Built::unread`].
    #[cold]
    fn count_new(&mut self, k: u32, read: bool, constant: bool) {
        use crate::tablefill::{N, add};
        add(N::NewConstants, u64::from(constant));
        if let Some(w) = self.unread.get_mut(k as usize / 64) {
            *w = *w & !(1 << (k % 64)) | u64::from(!read) << (k % 64);
        }
        if !read {
            add(N::NewUnread, 1);
            add(N::NewUnreadConstants, u64::from(constant));
        }
    }

    /// Counts the entries of [`Built::unread`] a stage reads now.
    #[cold]
    fn read_late(&mut self, reads: Reads<'_>) {
        let mut late = 0;
        for (w, &bits) in self.unread.iter_mut().zip(reads.bits) {
            late += (*w & bits).count_ones();
            *w &= !bits;
        }
        for &k in reads.picks {
            if let Some(w) = self.unread.get_mut(k as usize / 64)
                && *w & 1 << (k % 64) != 0
            {
                *w &= !(1 << (k % 64));
                late += 1;
            }
        }
        crate::tablefill::add(crate::tablefill::N::LateRead, u64::from(late));
    }

    /// Whether the entry at slot `k` of the table is owed.
    fn owes(&self, k: u32) -> bool {
        self.owing.get(k as usize / 64).is_some_and(|w| w & 1 << (k % 64) != 0)
    }

    /// Returns the previous built entry at `i` when carrying forward from a
    /// prior transient-table build, the slot lies inside the title heap
    /// (`has_title`), and its 32-byte record is unchanged (including unchanged
    /// all-zero empty slots).
    #[inline(always)]
    fn carried_entry(&self, from_before: bool, has_title: bool, i: usize, record: [u64; 4]) -> Option<u32> {
        if !(from_before && has_title) {
            return None;
        }
        let prev = &self.records[i];
        let diff = (prev[0] ^ record[0])
            | (prev[1] ^ record[1])
            | (prev[2] ^ record[2])
            | (prev[3] ^ record[3]);
        (diff == 0).then(|| self.before[i])
    }
}

/// How long the work of `readable`'s answer stands; with none, it is owed
/// at every read.
fn lasts_of(steady: Option<Steady>) -> Lasts {
    steady.map_or(Lasts::Buffers, Steady::lasts)
}

/// What a depth view does with its texture: `DEPTH_READ` if the view
/// writes no plane the format has (the title's read-only flags, with
/// which the host view is made), else `DEPTH_WRITE`
/// (`State::targets_used` notes each).
fn depth_state(texture: &ID3D12Resource, desc: Option<&D3D12_DEPTH_STENCIL_VIEW_DESC>) -> u32 {
    // D16_UNORM and D32_FLOAT: depth formats without a stencil plane.
    const ONE_PLANE: [i32; 2] = [55, 40];
    let Some(desc) = desc else {
        return DEPTH_WRITE;
    };
    let format = if desc.Format.0 == 0 {
        // SAFETY: a live texture; a view without a format has its own.
        unsafe { texture.GetDesc() }.Format.0
    } else {
        desc.Format.0
    };
    let mut needed = D3D12_DSV_FLAG_READ_ONLY_DEPTH.0;
    if !ONE_PLANE.contains(&format) {
        needed |= D3D12_DSV_FLAG_READ_ONLY_STENCIL.0;
    }
    if desc.Flags.0 & needed == needed {
        DEPTH_READ
    } else {
        DEPTH_WRITE
    }
}

/// `staged`: the staged view the list took for `view`. What its making
/// resolved is used in place of resolving the view again: a buffer view's
/// copy (`crate::descriptor::stage`'s `Answer`), and what a use of a texture
/// view finds it to be (`crate::descriptor::host::TextureUse`: the view a
/// placed one stands for, the host copy, a cast, an alias). What is left
/// here is the list's and the command's: the note of the use, an alias's
/// copy, the cast's read or write, the twin's hold. Returns what a later use
/// of the view in the same list needs ([`Steady`]); none: all of this again.
///
/// A buffer view's copy whose card buffer is the layer's
/// (`Shadow::only_held`: the fed heap, pieces, memory the GPU owns, a
/// buffer object's copy) needs of the list only that it hold the copy
/// (`Shadow::owned_use`), so the answer stands while the list does; of a
/// buffer object's copy, until a write lock on an object opens (the use
/// under an open lock is noted, `crate::bufobj::opened`). Any other copy
/// gets its refresh step, which stands until the list's refreshes are
/// emptied. Shaders' writes through a copy whose writes do not stay are
/// declared at every use.
fn readable(
    list: &HostList,
    kind: ResourceType,
    view: &View,
    staged: Option<&crate::descriptor::stage::Taken>,
) -> Option<Steady> {
    #[cfg(feature = "diagnostics")]
    use crate::descriptor::host::drawstat;
    #[cfg(feature = "diagnostics")]
    let _timed = drawstat::span(drawstat::READABLE, drawstat::READABLE_T);
    #[cfg(feature = "diagnostics")]
    crate::texevents::picked(view);
    #[cfg(feature = "diagnostics")]
    if let View::Shader(resource, _) = view
        && crate::descriptor::host::is_texture_view(view)
    {
        crate::texevents::drawn_object(*resource as crate::object::This);
    }
    // Diagnostics: what the ask found.
    #[cfg(feature = "diagnostics")]
    let mut found = drawstat::OTHER;
    const UNORDERED_ACCESS: u32 = 0x8;
    // A view of nothing: nothing to make readable, now or later.
    if crate::descriptor::stage::of_nothing(view) {
        #[cfg(feature = "diagnostics")]
        drawstat::add(found, 1);
        return Some(Steady::Any);
    }
    let mut steady = None;
    // A texture view's resolution, kept by its staged view.
    let kept = staged.and_then(crate::descriptor::stage::Taken::texture);
    #[cfg(feature = "diagnostics")]
    if let Some(kept) = kept {
        use crate::descriptor::host::texture_check;
        drawstat::add(drawstat::TEXTURE_KEPT, 1);
        texture_check::compare(view, kept);
    }
    let fresh_placed;
    let placed = match kept {
        Some(kept) => kept.placed.as_ref(),
        None => {
            fresh_placed = crate::descriptor::host::placed_texture(view);
            fresh_placed.as_ref()
        }
    };
    let view = placed.unwrap_or(view);
    // Buffer views read title memory: their range is copied at submission;
    // what shaders write through unordered access goes back to it after.
    let fresh;
    let copy = match staged.and_then(crate::descriptor::stage::Taken::answer) {
        Some((resolved, _stamp, _range)) => {
            #[cfg(feature = "diagnostics")]
            {
                drawstat::add(drawstat::RESOLVED_STAGED, 1);
                let (shadow, address, len) = resolved;
                let now = crate::descriptor::host::buffer_copy(view);
                resolved_check::compare(
                    Asker::TableView.words(),
                    "the staged view",
                    address,
                    len,
                    _stamp,
                    Some(_range),
                    Some((shadow, address, len)),
                    now.as_ref().map(|(s, a, l)| (&**s, *a, *l)),
                );
            }
            resolved.0.used_again();
            Some(resolved)
        }
        // A view of a texture has no buffer copy.
        None if kept.is_some() => None,
        None => {
            #[cfg(feature = "diagnostics")]
            if crate::descriptor::host::buffer_range(view).is_some_and(|r| r.1 > 0) {
                drawstat::add(drawstat::FINDS + Asker::TableView as usize, 1);
            }
            fresh = crate::descriptor::host::buffer_copy(view);
            fresh.as_ref().map(|(copy, address, len)| (&**copy, *address, *len))
        }
    };
    if let Some((shadow, address, len)) = copy {
        let who = match kind {
            ResourceType::Srv => Who::TableSrv,
            ResourceType::Uav => Who::TableUav,
            ResourceType::Cbv => Who::TableCbv,
            _ => Who::TableOther,
        };
        // Shaders' writes through it stay in the buffer, with nothing to
        // declare: the fed heap. Through any other copy they are declared at
        // every use.
        let declared = kind == ResourceType::Uav && !shadow.writes_stay();
        if shadow.only_held() {
            let _first = shadow.owned_use(list, address, len, Ask::sized(who, len));
            steady = match (shadow.uploaded(), declared) {
                (_, true) => None,
                (true, false) => Some(Steady::Object),
                (false, false) => Some(Steady::Held { writes: shadow.writes_stay() }),
            };
            #[cfg(feature = "diagnostics")]
            {
                found = drawstat::BUFFER_OWNED;
                drawstat::add(if _first { drawstat::OWNED_FIRST } else { drawstat::OWNED_AGAIN }, 1);
                drawstat::add(drawstat::OWNED_OBJECT, u64::from(matches!(steady, Some(Steady::Object))));
            }
        } else {
            shadow.refresh(list, address, len, Ask::sized(who, len));
            if !declared {
                steady = Some(Steady::Read);
            }
            #[cfg(feature = "diagnostics")]
            {
                found = drawstat::BUFFER_REFRESH;
                drawstat::add(drawstat::REFRESHES, 1);
            }
        }
        #[cfg(feature = "diagnostics")]
        drawstat::add(drawstat::UNORDERED_DECLARED, u64::from(declared));
        if kind == ResourceType::Uav {
            // A shader that cannot store to buffers leaves the range as
            // the title has it: nothing to find afterwards.
            if STORES.get() {
                shadow.gpu_writes(list, address, len);
            } else {
                #[cfg(feature = "diagnostics")]
                {
                    crate::copystat::add(crate::copystat::C::GpuWritesLeftOut, 1);
                    crate::copystat::add(crate::copystat::C::GpuWritesLeftOutBytes, len);
                }
            }
        }
    }
    #[cfg(feature = "diagnostics")]
    if found == drawstat::OTHER && view.is_buffer() {
        found = drawstat::BUFFER_NONE;
    }
    // A texture view's host side, asked by the uses below that read it
    // (`crate::descriptor::host::TextureSide`) unless it was kept.
    let mut asked = None;
    match (view, kind) {
        (View::Shader(resource, _), ResourceType::Srv) => {
            #[cfg(feature = "diagnostics")]
            if found == drawstat::OTHER {
                found = drawstat::TEXTURE;
            }
            let this = *resource as This;
            // Its host side: whether it is a view the title placed in
            // another format that is a view of the texture the host writes
            // there (`crate::formatviews`), its host copy, and an alias.
            let side = match kept {
                Some(kept) => &kept.side,
                None => &*asked.insert(crate::descriptor::host::TextureSide::of(view, placed.is_some())),
            };
            #[cfg(feature = "diagnostics")]
            drawstat::add(drawstat::TEXTURE_RESOLVED, u64::from(side.copy.is_some()));
            // A view the title placed, in another format, in the memory of
            // a texture the host writes: that texture's texels, copied on
            // the host (title memory does not have them).
            let alias = side.alias.map(|source| source as This);
            let aliased = alias.is_some_and(|source| crate::texture::alias(list, this, source));
            // Diagnostics: a use of a texture the title fills.
            #[cfg(feature = "diagnostics")]
            if !aliased
                && let Some(copy) = &side.copy
                && copy.title_written()
            {
                crate::texture::used(this);
            }
            #[cfg(not(feature = "diagnostics"))]
            let _ = aliased;
            if let Some(copy) = &side.copy {
                // Read through a view in another format by a command that
                // also writes it (`CS_ScreenProbes_PrefilterRadianceMips`):
                // the command's use of it is the write, as the console
                // reads the memory as it is.
                let written_here = side.cast && {
                    CAST_USE_DIRTY.set(true);
                    CAST_USE.with_borrow_mut(|c| c.read(*resource))
                };
                if !written_here {
                    const SHADER_READ: u32 = 0x40 | 0x80;
                    list.uses(this, copy, SHADER_READ);
                }
                // Read again in the list, the note stands until a texture
                // of the list is written: but a view placed by the title,
                // an alias's copy, and a depth texture (a draw between may
                // write it) are asked at every use.
                const DEPTH_STENCIL: u32 = 0x2;
                if placed.is_none() && alias.is_none() && copy.flags() & DEPTH_STENCIL == 0 {
                    steady = Some(Steady::Texture);
                }
            }
            #[cfg(feature = "diagnostics")]
            if let Some(copy) = &side.copy {
                // SAFETY: a live resource.
                let d = unsafe { copy.texture.GetDesc() };
                crate::skinstat::read(*resource as usize, &d);
                if d.Flags.0 & 7 == 0 {
                    tracing::trace!(
                        resource = format_args!("{resource:#x}"),
                        ?d,
                        "texture read: a shader reads a texture the title fills"
                    );
                }
            }
        }
        (View::Unordered(resource, _, _), ResourceType::Uav) => {
            #[cfg(feature = "diagnostics")]
            if found == drawstat::OTHER {
                found = drawstat::TEXTURE_UNORDERED;
            }
            #[cfg(feature = "diagnostics")]
            crate::capture::note_target(*resource as This);
            // Its host side: its host copy and a depth texture's twin.
            let side = match kept {
                Some(kept) => &kept.side,
                None => &*asked.insert(crate::descriptor::host::TextureSide::of(view, placed.is_some())),
            };
            #[cfg(feature = "diagnostics")]
            if let Some(copy) = &side.copy {
                drawstat::add(drawstat::TEXTURE_RESOLVED, 1);
                // SAFETY: a live resource.
                let d = unsafe { copy.texture.GetDesc() };
                crate::skinstat::written(*resource as usize, &d);
            }
            if let Some(copy) = &side.copy {
                list.uses(*resource as This, copy, UNORDERED_ACCESS);
                if crate::rrguide::capturing() {
                    crate::rrguide::note_unordered(*resource);
                }
                match &side.twin {
                    // Unordered access to a depth texture is its colour
                    // twin's, which holds what the texture does from the
                    // title's barrier into that layout on
                    // (`HostList::twin_in`).
                    Some(twin) => list.holds_twin(twin),
                    None => {
                        CAST_USE_DIRTY.set(true);
                        CAST_USE.with_borrow_mut(|c| c.wrote(*resource));
                    }
                }
            }
        }
        _ => {}
    }
    #[cfg(feature = "diagnostics")]
    drawstat::add(found, 1);
    steady
}

/// A view in a few words (diagnostics builds).
#[cfg(feature = "diagnostics")]
fn describe(view: Option<&View>) -> String {
    let texture = |r: This| {
        crate::resource::host_made(r).map(|t| {
            // SAFETY: a live resource.
            let d = unsafe { t.GetDesc() };
            format!("{}x{} f{} flags {:#x} of {r:?}", d.Width, d.Height, d.Format.0, d.Flags.0)
        })
    };
    match view {
        None => "no view".into(),
        // A ray-tracing structure (dimension 11): its location.
        Some(View::Shader(0, Some(d))) if d[1] == 11 => {
            format!("structure at {:#x}", u64::from(d[4]) | u64::from(d[5]) << 32)
        }
        Some(v @ View::Shader(r, _)) => texture(*r as This)
            .unwrap_or_else(|| format!("buffer {:?}", crate::descriptor::host::buffer_range(v))),
        Some(v @ View::Unordered(r, ..)) => match texture(*r as This) {
            Some(t) => format!("uav texture {t}"),
            None => format!(
                "uav resource {r:#x} buffer {:?}",
                crate::descriptor::host::buffer_range(v)
            ),
        },
        Some(View::Placed(u, r, d)) => format!(
            "placed uav={u} dim {} {}x{} f{} layout {:#x} at {:#x}",
            r[0],
            u64::from(r[4]) | u64::from(r[5]) << 32,
            r[6],
            r[8],
            r[11],
            u64::from(d[10]) | u64::from(d[11]) << 32
        ),
        // The first four values, as a colour rectangle's constants are.
        Some(View::Constant(address, size))
            if *size >= 16 && crate::texture::committed(*address as *const u8, 16) =>
        {
            // Read through the kernel, not in place.
            let mut bytes = [0u8; 16];
            crate::host::read_into(*address as *const u8, &mut bytes);
            let v: [f32; 4] = std::array::from_fn(|i| f32::from_le_bytes(bytes[4 * i..4 * i + 4].try_into().unwrap_or_default()));
            format!("Constant({address:#x}, {size}) {v:?}")
        }
        Some(v) => format!("{v:?}").chars().take(60).collect(),
    }
}

/// The console's own primitive topologies.
const TRIANGLE_FAN: u32 = 6;
const RECTANGLES: u32 = 17;
const LINE_LOOP: u32 = 18;
const QUADS: u32 = 19;
const QUAD_STRIP: u32 = 20;

/// What one draw or dispatch does with textures it may also read through
/// a view in another format ([`CAST_USE`]).
struct CastUse {
    written: Vec<usize>,
    /// Diagnostics: those read through such a view, and whether one is
    /// both (counted, `crate::formatviews::both_ways`).
    #[cfg(feature = "diagnostics")]
    read: Vec<usize>,
    #[cfg(feature = "diagnostics")]
    both: bool,
}

impl CastUse {
    fn clear(&mut self) {
        self.written.clear();
        #[cfg(feature = "diagnostics")]
        {
            self.read.clear();
            self.both = false;
        }
    }

    /// The command reads `texture` through a view in another format:
    /// whether it moved it to unordered access already.
    fn read(&mut self, texture: usize) -> bool {
        let written = self.written.contains(&texture);
        #[cfg(feature = "diagnostics")]
        {
            self.read.push(texture);
            self.both |= written;
        }
        written
    }

    /// The command moves `texture` to unordered access.
    fn wrote(&mut self, texture: usize) {
        self.written.push(texture);
        #[cfg(feature = "diagnostics")]
        if !self.read.is_empty() && self.read.contains(&texture) {
            self.both = true;
        }
    }
}

/// Fixed-function state, straight onto the host list.
pub(crate) fn viewports(list: &HostList, viewports: &[D3D12_VIEWPORT]) {
    // SAFETY: an open list.
    unsafe { list.list.RSSetViewports(viewports) };
}

pub(crate) fn scissors(list: &HostList, rects: &[RECT]) {
    // SAFETY: an open list.
    unsafe { list.list.RSSetScissorRects(rects) };
}

pub(crate) fn blend_factor(list: &HostList, factor: Option<&[f32; 4]>) {
    // No factor means 1, 1, 1, 1 (D3D12's own words), but handed on as none it was an access
    // violation on a real list with the RTX 5070's driver: so it is said in numbers.
    let factor = factor.unwrap_or(&[1.0; 4]);
    // SAFETY: an open list.
    unsafe { list.list.OMSetBlendFactor(Some(factor)) };
}

pub(crate) fn stencil_ref(list: &HostList, reference: u32) {
    #[cfg(feature = "diagnostics")]
    crate::capture::op(std::ptr::from_ref(list) as usize, || format!("STENCIL REF {reference:#x}"));
    // SAFETY: an open list.
    unsafe { list.list.OMSetStencilRef(reference) };
}

pub(crate) fn depth_bounds(list: &HostList, min: f32, max: f32) {
    #[cfg(feature = "diagnostics")]
    crate::capture::op(std::ptr::from_ref(list) as usize, || {
        format!("DEPTH BOUNDS {min}..{max}")
    });
    if crate::host::host().is_some_and(|h| h.depth_bounds()) {
        // SAFETY: an open list7 (inherits ID3D12GraphicsCommandList1) on a device that supports depth bounds.
        unsafe { list.list7.OMSetDepthBounds(min, max) };
    }
}

fn emit_topology(list: &HostList, topology: u32) {
    let host = match topology {
        RECTANGLES => 4,
        TRIANGLE_FAN | LINE_LOOP | QUADS | QUAD_STRIP => {
            once!(topology, "topology: a console topology is drawn as a triangle list");
            4
        }
        t => t,
    };
    // SAFETY: an open list.
    unsafe {
        list.list
            .IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY(host as i32))
    };
}

fn f32_array_eq<const N: usize>(a: &[f32; N], b: &[f32; N]) -> bool {
    a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())
}

fn viewports_eq(a: &[D3D12_VIEWPORT], b: &[D3D12_VIEWPORT]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| {
            x.TopLeftX.to_bits() == y.TopLeftX.to_bits()
                && x.TopLeftY.to_bits() == y.TopLeftY.to_bits()
                && x.Width.to_bits() == y.Width.to_bits()
                && x.Height.to_bits() == y.Height.to_bits()
                && x.MinDepth.to_bits() == y.MinDepth.to_bits()
                && x.MaxDepth.to_bits() == y.MaxDepth.to_bits()
        })
}

fn rects_eq(a: &[RECT], b: &[RECT]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(x, y)| x.left == y.left && x.top == y.top && x.right == y.right && x.bottom == y.bottom)
}

#[cfg(test)]
mod fixed_state_tests {
    use super::*;

    #[test]
    fn f32_array_eq_is_bitwise_exact() {
        assert!(f32_array_eq(&[0.0, 1.0, -0.0, 2.5], &[0.0, 1.0, -0.0, 2.5]));
        assert!(!f32_array_eq(&[0.0, 1.0], &[-0.0, 1.0]));
        assert!(f32_array_eq(&[f32::NAN], &[f32::NAN]));
    }

    #[test]
    fn viewports_eq_checks_length_and_all_fields() {
        let vp = D3D12_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: 3840.0,
            Height: 2160.0,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };
        assert!(viewports_eq(&[vp], &[vp]));
        assert!(!viewports_eq(&[vp], &[vp, vp]));
        let mut neg_zero = vp;
        neg_zero.TopLeftX = -0.0;
        assert!(!viewports_eq(&[vp], &[neg_zero]));
        let mut diff_depth = vp;
        diff_depth.MaxDepth = 0.5;
        assert!(!viewports_eq(&[vp], &[diff_depth]));
    }

    #[test]
    fn empty_viewport_and_scissor_updates_are_never_suppressed() {
        let mut state = State::default();
        let vp = D3D12_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: 1920.0,
            Height: 1080.0,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };
        let rect = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };

        // Empty cache + empty update must always emit (not suppressed).
        assert!(state.cache_viewports(&[]));
        assert!(state.cache_viewports(&[]));
        assert!(state.cache_scissors(&[]));
        assert!(state.cache_scissors(&[]));

        // Non-empty update emits once, then deduplicates.
        assert!(state.cache_viewports(&[vp]));
        assert!(!state.cache_viewports(&[vp]));
        assert!(state.cache_scissors(&[rect]));
        assert!(!state.cache_scissors(&[rect]));

        // Bitwise difference (-0.0 vs +0.0) must emit.
        let mut neg_vp = vp;
        neg_vp.TopLeftX = -0.0;
        assert!(state.cache_viewports(&[neg_vp]));
        assert!(!state.cache_viewports(&[neg_vp]));

        // Explicit empty update after non-empty must emit, clear cache, and let next non-empty emit.
        assert!(state.cache_viewports(&[]));
        assert!(state.cache_viewports(&[]));
        assert!(state.cache_viewports(&[vp]));

        assert!(state.cache_scissors(&[]));
        assert!(state.cache_scissors(&[]));
        assert!(state.cache_scissors(&[rect]));
    }

    #[test]
    fn pipeline_switch_and_clear_preserve_and_reset_cached_fixed_state() {
        let mut state = State::default();
        let vp = D3D12_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: 2560.0,
            Height: 1440.0,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };
        let rect = RECT { left: 0, top: 0, right: 2560, bottom: 1440 };
        let blend = [1.0, 0.5, 0.25, 1.0];

        assert!(state.cache_topology(4));
        assert!(state.cache_viewports(&[vp]));
        assert!(state.cache_scissors(&[rect]));
        assert!(state.cache_blend_factor(Some(&blend)));
        assert!(state.cache_stencil_ref(0x7F));
        assert!(state.cache_depth_bounds(0.1, 0.9));

        // Pipeline switch keeps fixed-function cache intact for subsequent deduplication.
        state.set_pipeline(0xDEAD_BEEF as crate::object::This);
        assert!(!state.cache_topology(4));
        assert!(!state.cache_viewports(&[vp]));
        assert!(!state.cache_scissors(&[rect]));
        assert!(!state.cache_blend_factor(Some(&blend)));
        assert!(!state.cache_stencil_ref(0x7F));
        assert!(!state.cache_depth_bounds(0.1, 0.9));

        // State::clear() (on list reset) invalidates every fixed-function cache entry.
        state.clear();
        assert!(state.cache_topology(4));
        assert!(state.cache_viewports(&[vp]));
        assert!(state.cache_scissors(&[rect]));
        assert!(state.cache_blend_factor(Some(&blend)));
        assert!(state.cache_stencil_ref(0x7F));
        assert!(state.cache_depth_bounds(0.1, 0.9));
    }

    #[test]
    #[ignore = "benchmark"]
    fn benchmark_fixed_state_cache_and_qi() {
        use std::hint::black_box;
        use std::time::Instant;

        const CALLS: usize = 12_000;
        let mut state = State::default();
        let vp_a = D3D12_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: 2560.0,
            Height: 1440.0,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };
        let vp_b = D3D12_VIEWPORT { Width: 1280.0, Height: 720.0, ..vp_a };
        let rect_a = RECT { left: 0, top: 0, right: 2560, bottom: 1440 };
        let rect_b = RECT { left: 0, top: 0, right: 1280, bottom: 720 };

        let t0 = Instant::now();
        let mut emitted = 0usize;
        for i in 0..CALLS {
            // ~22% unique changes (every ~9th call), ~78% duplicates matching observed frame traffic.
            let changed = i % 9 == 0;
            let vp = if changed && (i / 9) % 2 == 1 { vp_b } else { vp_a };
            let rect = if changed && (i / 9) % 2 == 1 { rect_b } else { rect_a };
            emitted += usize::from(state.cache_topology(if changed && (i / 9) % 2 == 1 { 3 } else { 4 }));
            emitted += usize::from(state.cache_viewports(black_box(&[vp])));
            emitted += usize::from(state.cache_scissors(black_box(&[rect])));
            emitted += usize::from(state.cache_stencil_ref(if changed && (i / 9) % 2 == 1 { 1 } else { 0 }));
            emitted += usize::from(state.cache_depth_bounds(0.0, if changed && (i / 9) % 2 == 1 { 0.5 } else { 1.0 }));
        }
        let us = t0.elapsed().as_secs_f64() * 1_000_000.0;
        println!(
            "fixed_state_cache ({} setter checks across 5 states = {} total): {us:.1} us ({:.2} ns/check), emitted={emitted}",
            CALLS,
            CALLS * 5,
            (us * 1000.0) / (CALLS * 5) as f64
        );
    }
}

#[cfg(test)]
mod slot_table_tests {
    use super::SlotTable;

    #[test]
    fn slot_table_history_preserves_prior_and_forgets_cleanly() {
        let mut slot = SlotTable::default();

        // Populate 5 distinct layouts (1 current + 4 in history).
        for layout in 1..=5u64 {
            slot.select_layout(layout);
            assert!(!slot.built.prior, "first visit to layout {layout} has no prior");
            slot.built.layout = layout;
            slot.built.made = true;
        }
        assert_eq!(slot.history.len(), 4);

        // Revisiting any of the 4 cached layouts restores `prior = true` with matching layout.
        for layout in [1u64, 3, 2, 4, 5] {
            slot.select_layout(layout);
            assert!(slot.built.prior, "revisiting cached layout {layout} should hit history");
            assert_eq!(slot.built.layout, layout);
            slot.built.made = true;
        }

        // Adding a 6th layout evicts the round-robin victim (slot 0) and starts with `prior = false`.
        let evicted = slot.history[0].layout;
        slot.select_layout(6);
        assert!(!slot.built.prior);
        slot.built.layout = 6;
        slot.built.made = true;
        assert_eq!(slot.history.len(), 4);
        assert!(
            !slot.history.iter().any(|h| h.layout == evicted),
            "evicted layout {evicted} must no longer be in history"
        );

        // Revisiting the evicted layout must miss (`prior = false`) and advance round-robin to slot 1.
        let second_evicted = slot.history[1].layout;
        slot.select_layout(evicted);
        assert!(!slot.built.prior, "revisiting evicted layout {evicted} must be a miss");
        slot.built.layout = evicted;
        slot.built.made = true;
        assert!(
            !slot.history.iter().any(|h| h.layout == second_evicted),
            "round-robin eviction must advance to the next history slot ({second_evicted})"
        );
        slot.select_layout(second_evicted);
        assert!(
            !slot.built.prior,
            "revisiting second evicted layout {second_evicted} must also be a miss"
        );

        // `release()` (called from `State::tables_done`) trims both active and historical
        // `Built` buffers and clears `made` so no history entry stays a carry candidate.
        slot.built.words.reserve(super::BUILT_KEEP_BYTES);
        for h in &mut slot.history {
            h.words.reserve(super::BUILT_KEEP_BYTES);
        }
        slot.release();
        assert!(!slot.built.made);
        assert!(slot.built.words.capacity() * std::mem::size_of::<u32>() <= super::BUILT_KEEP_BYTES);
        for h in &slot.history {
            assert!(!h.made, "release() must clear made on history entries");
            assert!(
                h.words.capacity() * std::mem::size_of::<u32>() <= super::BUILT_KEEP_BYTES,
                "release() must enforce BUILT_KEEP_BYTES on history entries"
            );
        }
        for layout in 1..=6u64 {
            slot.select_layout(layout);
            assert!(!slot.built.prior, "after release(), layout {layout} must not report prior");
        }

        // `forget()` resets both active and historical entries so no stale prior survives.
        slot.forget();
        assert!(!slot.built.made);
        assert_eq!(slot.built.layout, 0);
        for layout in 1..=6u64 {
            slot.select_layout(layout);
            assert!(!slot.built.prior, "after forget(), layout {layout} must not report prior");
        }
    }

    #[test]
    fn slot_table_history_release_enforces_aggregate_byte_budget_and_skips_untouched() {
        let mut table_slots: [Vec<SlotTable>; 2] = [
            (0..8).map(|_| SlotTable::default()).collect(),
            (0..4).map(|_| SlotTable::default()).collect(),
        ];

        // Fill 12 slots across graphics + compute with 5 alternating layouts each
        // (1 current + 4 in history) and allocate scratch vectors under the per-vec cap.
        for (kind, slots) in table_slots.iter_mut().enumerate() {
            for (idx, slot) in slots.iter_mut().enumerate() {
                let base = ((kind as u64) << 16) | ((idx as u64) << 8);
                for step in 1..=5u64 {
                    let layout = base + step;
                    slot.select_layout(layout);
                    slot.built.layout = layout;
                    slot.built.made = true;
                    slot.built.words.reserve(512);
                    slot.built.records.reserve(64);
                    slot.built.entries.reserve(256);
                }
                assert_eq!(slot.history.len(), 4);
                assert!(slot.touched);
            }
        }

        // First verify the real state budget (256 KiB) and also a tighter budget (32 KiB)
        // that forces eviction across multiple slots.
        let tight_budget = 32 << 10;
        let raw_before: usize = table_slots
            .iter()
            .flatten()
            .flat_map(|s| s.history.iter())
            .map(|h| h.retained_bytes())
            .sum();
        assert!(raw_before > tight_budget, "test setup must exceed budget ({raw_before} <= {tight_budget})");

        super::release_table_slots(&mut table_slots, tight_budget);

        let actual_after: usize = table_slots
            .iter()
            .flatten()
            .flat_map(|s| s.history.iter())
            .map(|h| h.retained_bytes())
            .sum();
        let cached_after: usize = table_slots.iter().flatten().map(|s| s.history_bytes).sum();
        assert_eq!(actual_after, cached_after, "cached history_bytes must match actual retained bytes");
        assert!(
            actual_after <= tight_budget,
            "aggregate retained history bytes {actual_after} exceeded budget {tight_budget}"
        );
        for slot in table_slots.iter().flatten() {
            assert!(!slot.touched, "release_table_slots must clear touched flag");
            assert!(!slot.built.made);
            for h in &slot.history {
                assert!(!h.made);
            }
        }

        // Releasing again when no slot was touched must keep bytes bounded and untouched.
        super::release_table_slots(&mut table_slots, super::SLOT_HISTORY_KEEP_BYTES);
        assert!(table_slots.iter().flatten().all(|s| !s.touched));
        assert!(table_slots.iter().flatten().map(|s| s.history_bytes).sum::<usize>() <= tight_budget);
    }

    #[test]
    #[ignore = "benchmark"]
    fn benchmark_slot_table_alternating_layouts_ab() {
        const SLOTS: usize = 8;
        const LAYOUTS: usize = 4;
        const ENTRIES: usize = 64;
        const FILLS: usize = 20_000;
        const TRIALS: usize = 11;

        // Pre-built raw 32-byte descriptor records (valid staged-record shape) per layout.
        let raw_tables: Vec<Vec<[u64; 4]>> = (1..=LAYOUTS as u64)
            .map(|layout| {
                (0..ENTRIES as u64)
                    .map(|k| [layout.wrapping_mul(0x1000) + k * 64, 0x100, k, layout])
                    .collect()
            })
            .collect();

        fn rebuild_entry(raw: [u64; 4]) -> u32 {
            // Mirrors the real miss path: decode the 32-byte record via record_from_words
            // instead of carrying the cached word.
            let decoded = crate::descriptor::record_from_words(raw);
            let tag = match decoded {
                Some(crate::descriptor::DecodedRecord::Staged(r)) => u64::from(r.i).wrapping_add(u64::from(r.generation)),
                Some(crate::descriptor::DecodedRecord::Constant(a, s)) => a ^ u64::from(s),
                None => raw[0],
            };
            std::hint::black_box((tag ^ (tag >> 32)) as u32)
        }

        fn run_single_built(raw_tables: &[Vec<[u64; 4]>]) -> (std::time::Duration, usize, usize) {
            let mut built: Vec<Box<super::Built>> = (0..SLOTS).map(|_| Default::default()).collect();
            let mut scratch = vec![0u32; ENTRIES];
            let mut hits = 0usize;
            let start = std::time::Instant::now();
            for step in 0..FILLS {
                let s = step % SLOTS;
                let li = (step / SLOTS) % LAYOUTS;
                let layout = li as u64 + 1;
                let table = &raw_tables[li];
                let b = &mut built[s];
                if b.layout == layout && b.made && b.words.len() == ENTRIES {
                    let mut same = true;
                    for k in 0..ENTRIES {
                        if b.records[k] != table[k] {
                            same = false;
                            break;
                        }
                    }
                    if same {
                        hits += 1;
                        continue;
                    }
                }
                b.layout = layout;
                b.made = true;
                b.words.clear();
                b.records.clear();
                for &raw in table {
                    b.words.push(rebuild_entry(raw));
                    b.records.push(raw);
                }
                scratch.copy_from_slice(&b.words);
                std::hint::black_box(&scratch);
            }
            let elapsed = start.elapsed();
            for b in &mut built {
                b.reuse();
            }
            let retained: usize = built.iter().map(|b| b.retained_bytes()).sum();
            (elapsed, hits, retained)
        }

        fn run_history_4way(raw_tables: &[Vec<[u64; 4]>]) -> (std::time::Duration, usize, usize) {
            let mut table_slots: [Vec<SlotTable>; 2] = [
                (0..SLOTS).map(|_| SlotTable::default()).collect(),
                Vec::new(),
            ];
            let mut scratch = vec![0u32; ENTRIES];
            let mut hits = 0usize;
            let start = std::time::Instant::now();
            for step in 0..FILLS {
                let s = step % SLOTS;
                let li = (step / SLOTS) % LAYOUTS;
                let layout = li as u64 + 1;
                let table = &raw_tables[li];
                let slot = &mut table_slots[0][s];
                slot.select_layout(layout);
                if slot.built.prior && slot.built.layout == layout && slot.built.words.len() == ENTRIES {
                    let mut same = true;
                    for k in 0..ENTRIES {
                        if slot.built.records[k] != table[k] {
                            same = false;
                            break;
                        }
                    }
                    if same {
                        hits += 1;
                        slot.built.made = true;
                        continue;
                    }
                }
                slot.built.layout = layout;
                slot.built.words.clear();
                slot.built.records.clear();
                for &raw in table {
                    slot.built.words.push(rebuild_entry(raw));
                    slot.built.records.push(raw);
                }
                scratch.copy_from_slice(&slot.built.words);
                std::hint::black_box(&scratch);
                slot.built.made = true;
            }
            let elapsed = start.elapsed();
            super::release_table_slots(&mut table_slots, super::SLOT_HISTORY_KEEP_BYTES);
            let retained_current: usize = table_slots[0].iter().map(|s| s.built.retained_bytes()).sum();
            let retained_history: usize = table_slots[0].iter().map(|s| s.history_bytes).sum();
            (elapsed, hits, retained_current + retained_history)
        }

        let mut base_times = Vec::with_capacity(TRIALS);
        let mut hist_times = Vec::with_capacity(TRIALS);
        let (mut base_hits, mut base_bytes) = (0, 0);
        let (mut hist_hits, mut hist_bytes) = (0, 0);
        for _ in 0..TRIALS {
            let (t0, h0, b0) = run_single_built(&raw_tables);
            let (t1, h1, b1) = run_history_4way(&raw_tables);
            base_times.push(t0);
            hist_times.push(t1);
            (base_hits, base_bytes) = (h0, b0);
            (hist_hits, hist_bytes) = (h1, b1);
        }
        base_times.sort();
        hist_times.sort();
        let med_base = base_times[TRIALS / 2].as_nanos() as f64 / FILLS as f64;
        let med_hist = hist_times[TRIALS / 2].as_nanos() as f64 / FILLS as f64;
        println!(
            "SlotTable alternating 4 layouts x {SLOTS} slots ({FILLS} fills, {ENTRIES} entries):\n  baseline (1-way): median {med_base:.1} ns/fill, hits {base_hits}/{FILLS}, retained {base_bytes} B\n  PR #1229 (4-way): median {med_hist:.1} ns/fill, hits {hist_hits}/{FILLS}, retained {hist_bytes} B (history budget {} B)",
            super::SLOT_HISTORY_KEEP_BYTES
        );
        assert!(hist_hits > base_hits);
        assert!(med_hist < med_base);
        assert!(hist_bytes <= super::SLOT_HISTORY_KEEP_BYTES + SLOTS * 40_000);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Valid draws keep the exact products the unchecked code computed:
    /// `rects * 3 * stride` (vertices) and `rects * 6 * stride` (scratch).
    #[test]
    fn rects_scratch_len_keeps_valid_products() {
        for &(rects, stride) in &[
            (0u64, 16u64),
            (1, 16),
            (1, u64::MAX / 6),
            (1_431_655_765, 16),
            (u64::from(u32::MAX) / 3, 2),
            (1_000_000, 1024),
        ] {
            let vertex = rects.checked_mul(3).unwrap().checked_mul(stride).unwrap();
            let scratch = rects.checked_mul(6).unwrap().checked_mul(stride).unwrap();
            assert_eq!(rects_scratch_len(rects, 3, stride), Some(vertex));
            assert_eq!(rects_scratch_len(rects, 6, stride), Some(scratch));
        }
    }

    /// The evidence's inputs: `rects = u32::MAX / 3`, `stride = u32::MAX`.
    /// Pre-fix, `rects * 6 * stride` wrapped to a wrong small u64; the
    /// helper must refuse instead.
    #[test]
    fn rects_scratch_len_refuses_overflow() {
        let rects = u64::from(u32::MAX) / 3;
        let stride = u64::from(u32::MAX);
        assert_eq!(
            rects.checked_mul(6).and_then(|v| v.checked_mul(stride)),
            None,
            "the pre-fix unchecked product must overflow"
        );
        // The pre-fix unchecked `rects * 6 * stride` wraps to this wrong
        // small value: a tiny scratch buffer for a huge draw.
        assert_eq!(rects.wrapping_mul(6).wrapping_mul(stride), 18446744056529682434);
        assert_eq!(rects_scratch_len(rects, 6, stride), None);
        // The vertex product `rects * 3 * stride` does not overflow here
        // (it wraps only past u64::MAX at the scratch factor 6); the
        // helper keeps it exact.
        assert_eq!(
            rects_scratch_len(rects, 3, stride),
            Some(rects.wrapping_mul(3).wrapping_mul(stride))
        );
    }

    /// A scratch product that fits u64 but not u32 (the reviewer's case:
    /// `rects = 699_050`, `stride = 2_048`) must be refused by the u32 cap
    /// before `list.scratch`: `SizeInBytes` is u32, so an unchecked
    /// `scratch_len as u32` would truncate the view.
    #[test]
    fn rects_scratch_len_refuses_u32_narrowing() {
        let rects = 699_050u64;
        let stride = 2_048u64;
        let vertex = rects_scratch_len(rects, 3, stride).unwrap();
        let scratch = rects_scratch_len(rects, 6, stride).unwrap();
        // The vertex span fits u32 (the source limit), so only the scratch
        // cap catches this shape.
        assert!(vertex <= u64::from(u32::MAX));
        assert_eq!(vertex, 4_294_963_200);
        // The scratch product fits u64 but not u32: the pre-cap code would
        // truncate `scratch as u32` in `SizeInBytes`.
        assert!(scratch > u64::from(u32::MAX));
        assert_eq!(scratch, 8_589_926_400);
        assert_ne!(u64::from(scratch as u32), scratch, "the truncation is lossy");
        // The guard's condition refuses this draw.
        assert!(scratch > u64::from(u32::MAX));
    }

    /// The range guard's `first + count` is added in u32: a near-max `first`
    /// plus a small `count` wraps to a small range, so the guard passes and
    /// the GPU is handed a tiny vertex span for a draw whose vertices are at
    /// the end of the buffer. The helper must add in u64 and refuse.
    #[test]
    fn rectangles_vertices_fit_refuses_wrapping_range() {
        // Pre-fix, `first + count` wraps to 0x10, `0x10 * 4 = 64 <= 4096`,
        // so the u32 sum passed the guard.
        let (first, count, stride, size) = (0xFFFF_FFF0u32, 0x20u32, 4u64, 4096u64);
        assert_eq!(
            u64::from(first.wrapping_add(count)) * stride,
            64,
            "the pre-fix wrapped product must fit the buffer"
        );
        assert!(
            !vertices_fit(first, count, stride, size),
            "a range that wraps in u32 must be refused, not drawn"
        );
        // A well-formed draw keeps passing: no behavior change in range.
        assert!(vertices_fit(100, 300, 16, 6400));
    }

    #[test]
    fn rebuilding_records_pending_work_by_slot_and_counts_each_entry() {
        let mut built = Built { words: vec![0; 131], entries: vec![130, 64, 1, 1], ..Default::default() };
        let mut walked_slots = Vec::new();
        built
            .rebuild_entries(|_, i, entry| {
                // Carried entries bypass the walk. They still count, including
                // when their slot is also named by an entry that was walked.
                if matches!(i, 0 | 2) {
                    return Some(entry | OWED);
                }
                walked_slots.push(entry);
                Some(walked(entry, &Entry { word: 0, owed: i == 3, lasts: Lasts::List, own: Own::None, copy: false }))
            })
            .unwrap();
        assert_eq!(walked_slots, [64, 1]);
        let list = (Lasts::List as u32) << LASTS_SHIFT;
        assert_eq!(built.entries, [130 | OWED, 64 | list, 1 | OWED, 1 | list | OWED]);
        assert_eq!(built.owed, 3);
        assert_eq!(built.owing, [2, 0, 4]);

        // A later error leaves the table invalid. Retry using an entry that
        // owes nothing to check that the partial accounting was reset.
        assert!(built.rebuild_entries(|_, i, entry| (i == 0).then_some(entry | OWED)).is_none());
        assert!(!built.made);
        built.rebuild_entries(|_, _, entry| Some(entry & crate::tablefill::INDEX)).unwrap();
        assert_eq!(built.owed, 0);
        assert_eq!(built.owing, [0, 0, 0]);
        built.words.truncate(2);
        built.entries.clear();
        built.entries.push(1);
        built.rebuild_entries(|_, _, entry| Some(entry)).unwrap();
        assert_eq!(built.owed, 0);
        assert_eq!(built.owing, [0]);
    }

    #[test]
    fn forgetting_a_heap_drops_only_that_heaps_picks() {
        let (gone, kept) = (usize::MAX - 1, usize::MAX - 2);
        {
            let mut guard = HEAP_PICKS.lock().unwrap_or_else(|e| e.into_inner());
            let picks = guard.get_or_insert_with(Default::default);
            picks.insert(gone, Picks::default());
            picks.insert(kept, Picks::default());
        }

        forget_heap_at(gone);

        let guard = HEAP_PICKS.lock().unwrap_or_else(|e| e.into_inner());
        let picks = guard.as_ref().expect("the cache is made");
        assert!(!picks.contains_key(&gone), "the destroyed heap's picks must go");
        assert!(picks.contains_key(&kept), "another heap's picks must stay");
        drop(guard);
        forget_heap_at(kept);
    }

    /// The two ways of changing an entry, over the same random changes: the
    /// same slots, entries, watches, buckets, spans and views; and the list
    /// handed on is made anew at least where the spans changed.
    #[test]
    fn entries_changed_in_place_are_as_those_taken_and_put() {
        use std::sync::Arc;
        let copies: Vec<Arc<u32>> = (0..6).map(Arc::new).collect();
        let held = copies.iter().map(Arc::strong_count).sum::<usize>();
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut random = |below: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % below
        };
        type Kept = Vec<(u32, Option<(usize, u64, u64)>, (u64, u64), Option<u32>)>;
        fn kept(p: &Picks<u32>) -> Kept {
            let mut all: Kept = p
                .slots
                .iter()
                .map(|(&slot, k)| (slot, k.copy.as_ref().map(|(c, a, b)| (Arc::as_ptr(c) as usize, *a, *b)), k.watch, k.entry))
                .collect();
            all.sort_unstable();
            all
        }
        #[expect(clippy::type_complexity)]
        fn spans(p: &Picks<u32>) -> Vec<(usize, Vec<(u64, u32)>, Vec<(u64, u32)>)> {
            let ends = |m: &std::collections::BTreeMap<u64, u32>| m.iter().map(|(a, n)| (*a, *n)).collect();
            let mut all: Vec<_> = p.spans.iter().map(|(&at, s)| (at, ends(&s.from), ends(&s.to))).collect();
            all.sort_unstable();
            all
        }
        let outer = |p: &Picks<u32>| {
            let mut all: Vec<_> = p.spans.iter().map(|(&at, s)| (at, s.outer())).collect();
            all.sort_unstable();
            all
        };
        let published = || Some(PublishedSpans { owned: crate::host::OwnedBatch::new(Vec::new()), unowned: Vec::new().into() });
        let (mut old, mut new) = (Picks::<u32>::default(), Picks::<u32>::default());
        let (mut stood, mut anew) = (0, 0);
        for step in 0..60_000 {
            let slot = random(if step < 30_000 { 12 } else { 400 }) as u32;
            let make = |copy: u64, from: u64, len: u64, watch: u64, entry: u64| Picked {
                copy: (copy < 6).then(|| (copies[copy as usize].clone(), from * 256, (from + 1 + len) * 256)),
                // Some over the size that is kept apart, one with nothing in it.
                watch: (watch << 19, (watch << 19) + [0, 0x1000, 3 << 20, 9 << 20][(watch % 4) as usize]),
                entry: (entry < 20).then_some(entry as u32),
            };
            let gone = random(8) == 0;
            // Mostly one thing changes, as in a pass; the rest is what it was.
            let was = old.slots.get(&slot).map(|k| (k.copy.clone(), k.watch, k.entry));
            let n = [random(8), random(12), random(6), random(16), random(24)];
            let one = random(5);
            let now = || {
                let mut now = make(n[0], n[1], n[2], n[3], n[4]);
                if let Some((copy, watch, entry)) = &was {
                    if one != 0 && one != 1 {
                        now.copy = copy.clone();
                    } else if one == 1 && let (Some(now), Some(was)) = (&mut now.copy, copy) {
                        now.0 = was.0.clone();
                    }
                    if one != 2 && one != 0 {
                        now.watch = *watch;
                    }
                    if one != 3 && one != 0 {
                        now.entry = *entry;
                    }
                }
                now
            };
            (old.published, new.published) = (published(), published());
            let before = outer(&new);
            old.update(slot, (!gone).then(now));
            new.update_in_place(slot, (!gone).then(now));
            if new.published.is_some() {
                assert_eq!(outer(&new), before, "step {step}: handed on as it was, and it changed");
                stood += 1;
            } else {
                assert!(old.published.is_none(), "step {step}: made anew without need");
                anew += 1;
            }
            assert_eq!(new.views, old.views, "step {step}");
            if step % 16 == 0 || step < 4_000 {
                assert_eq!(kept(&new), kept(&old), "step {step}");
                assert_eq!(spans(&new), spans(&old), "step {step}");
                assert_eq!(new.by_entry, old.by_entry, "step {step}");
                assert!(new.by_watch == old.by_watch && new.by_bucket == old.by_bucket, "step {step}");
                assert_eq!(new.large_watches, old.large_watches, "step {step}");
            }
        }
        assert!(stood > 1_000 && anew > 1_000, "both kinds were met: {stood}, {anew}");
        for slot in 0..400 {
            old.update(slot, None);
            new.update_in_place(slot, None);
        }
        assert!(new.slots.is_empty() && new.spans.is_empty() && new.by_watch.is_empty() && new.by_bucket.is_empty());
        assert!(new.by_entry.is_empty() && new.large_watches.is_empty() && new.views == 0);
        drop((old, new));
        assert_eq!(copies.iter().map(Arc::strong_count).sum::<usize>(), held, "every hold of a copy let go");
    }

    /// For the record: 1,700 slots of 80,000 changed, both ways.
    #[test]
    #[ignore = "manual release A/B benchmark"]
    fn benchmark_changing_entries_in_place() {
        let copies: Vec<std::sync::Arc<u32>> = (0..6_400).map(std::sync::Arc::new).collect();
        let at = |slot: u32, turn: u64| {
            let copy = (u64::from(slot) * 7919) % 6_400;
            let from = (u64::from(slot % 13) + turn) * 256;
            let start = copy << 16;
            Picked { copy: Some((copies[copy as usize].clone(), start + from, start + from + 512)), watch: (start, start + 0x10000), entry: Some(slot) }
        };
        for _ in 0..3 {
            for (what, update) in [("taken and put", Picks::update as fn(&mut Picks<u32>, u32, Option<Picked<u32>>)), ("in place", Picks::update_in_place)] {
                let mut picks = Picks::<u32>::default();
                (0..80_000).for_each(|slot| picks.update(slot, Some(at(slot, 0))));
                let began = std::time::Instant::now();
                for pass in 1..=200u64 {
                    for n in 0..1_700u32 {
                        let slot = (n * 47 + pass as u32 * 1_013) % 80_000;
                        update(&mut picks, slot, Some(at(slot, pass % 5)));
                    }
                }
                println!("1,700 entries {what}: {:.0} us", began.elapsed().as_micros() as f64 / 200.0);
            }
        }
    }

    fn picked(watch: (u64, u64), entry: Option<u32>) -> Picked {
        Picked { copy: None, watch, entry }
    }

    #[test]
    fn an_unchanged_slot_is_kept_as_it_was() {
        let mut picks = <Picks>::default();
        picks.update(7, Some(picked((0x1000, 0x2000), Some(3))));
        assert!(picks.by_entry.contains(&(3, 7)));
        assert!(picks.by_watch[&(0x1000, 0x2000)].contains(&7));

        // The same again: nothing moves.
        let _ = picks.publish();
        picks.update(7, Some(picked((0x1000, 0x2000), Some(3))));
        assert_eq!(picks.slots.len(), 1);
        assert!(picks.published.is_some());

        // Another entry and watch: the old ones go.
        picks.update(7, Some(picked((0x3000, 0x4000), Some(4))));
        assert!(!picks.by_entry.contains(&(3, 7)) && picks.by_entry.contains(&(4, 7)));
        assert!(!picks.by_watch.contains_key(&(0x1000, 0x2000)));
        assert!(picks.by_watch[&(0x3000, 0x4000)].contains(&7));

        // No view any more: the slot goes; a slot never kept stays out.
        picks.update(7, None);
        picks.update(8, None);
        assert!(picks.slots.is_empty() && picks.by_entry.is_empty() && picks.by_watch.is_empty());
    }

    #[test]
    fn spans_are_published_again_only_when_they_change() {
        let mut picks = <Picks>::default();
        let first = picks.publish();
        assert!(first.owned.is_empty() && first.unowned.is_empty());
        let again = picks.publish();
        assert!(std::sync::Arc::ptr_eq(&first.owned, &again.owned));
        assert!(std::sync::Arc::ptr_eq(&first.unowned, &again.unowned));
        drop(again);

        picks.published = None;
        assert_eq!(std::sync::Arc::strong_count(&first.owned), 1);
        let remade = picks.publish();
        assert!(!std::sync::Arc::ptr_eq(&first.owned, &remade.owned));
        assert!(picks.published.is_some());
    }

    #[test]
    fn fed_held_deduplicates_same_list_and_shadow_and_reholds_on_change() {
        let mut state = State::default();
        let (list_a, list_b) = (42, 43);
        let (shadow_a, shadow_b) = (0x1000, 0x2000);

        // Same list + same shadow holds once, then deduplicates.
        assert!(should_hold_fed(&mut state.fed_held, list_a, shadow_a));
        assert!(!should_hold_fed(&mut state.fed_held, list_a, shadow_a));

        // Different list with the same shadow must hold again.
        assert!(should_hold_fed(&mut state.fed_held, list_b, shadow_a));
        assert!(!should_hold_fed(&mut state.fed_held, list_b, shadow_a));

        // Same list with a different shadow must hold again.
        assert!(should_hold_fed(&mut state.fed_held, list_b, shadow_b));
        assert!(!should_hold_fed(&mut state.fed_held, list_b, shadow_b));

        // Clearing state resets `fed_held` so the prior pair holds again.
        state.clear();
        assert_eq!(state.fed_held, (0, 0));
        assert!(should_hold_fed(&mut state.fed_held, list_b, shadow_b));

        let roots = [Root::View(0x2008, 64)];
        let blocks = [UploadBlock { start: 0x2000, len: 256, copy: None }];
        assert_eq!(view_bias(&roots, &blocks, 0, |_| Some(0)), 8);
        assert_eq!(view_bias(&roots, &[], 0, |a| Some((a & 15) as u32)), 8);
        assert_eq!(view_bias(&roots, &[], 1, |_| Some(12)), 0);
    }

    #[test]
    fn with_host_signature_returns_none_without_host_device() {
        // `host()` makes a real device on first use: on a machine with a
        // D3D12 card (any player's, unlike CI) there is one, and the
        // signature is made and borrowed; without one, nothing is.
        let device = crate::host::host().is_some();
        assert_eq!(has_host_signature(0, 16), device);
        assert_eq!(with_host_signature(0, 16, |_| ()).is_some(), device);
        // A second ask is served from this thread's cache the same way.
        assert_eq!(has_host_signature(0, 16), device);
    }

    #[test]
    fn user_data_values_boundary_0_64_and_65_matches_heap_backed_behavior() {
        let mut scratch = Vec::new();
        let mut sent_new = Sent::default();
        let mut sent_ref = Sent::default();

        for (step, &dwords) in [0usize, 1, 64, 65, 64, 0, 65].iter().enumerate() {
            let mut buf = UserDataValues::take(dwords, &mut scratch);
            assert_eq!(matches!(buf, UserDataValues::Stack { .. }), dwords <= USER_DATA_STACK_DWORDS);
            assert_eq!(buf.as_slice().len(), dwords);
            assert!(buf.as_slice().iter().all(|&w| w == 0));

            let mut reference = vec![0u32; dwords];
            for i in (0..dwords).step_by(3) {
                let word = (step as u32) << 16 | i as u32 | 1;
                buf.as_mut_slice()[i] = word;
                reference[i] = word;
            }

            assert_eq!(buf.as_slice(), reference.as_slice());
            let r_new = sent_new.update_constants(false, 0, buf.as_slice());
            let r_ref = sent_ref.update_constants(false, 0, &reference);
            assert_eq!(r_new, r_ref);

            buf.put_back(&mut scratch);
            if dwords > USER_DATA_STACK_DWORDS {
                assert!(scratch.capacity() >= dwords);
            }
        }
    }

    #[test]
    fn sent_valid_bitmask_begin_forget_and_overflow_slots() {
        let mut sent = Sent::default();
        assert_eq!(sent.update_constants(false, 0, &[1, 2, 3]), 0..3);
        assert_eq!(sent.update_constants(false, 0, &[1, 2, 3]), 0..0);
        assert_eq!(sent.update_constants(false, 63, &[9]), 0..1);
        assert_eq!(sent.update_constants(false, 63, &[9]), 0..0);
        assert_eq!(sent.update_constants(false, 65, &[4, 5]), 0..2);
        assert_eq!(sent.update_constants(false, 65, &[4, 5]), 0..0);
        assert_eq!(sent.update_constants(true, 0, &[7]), 0..1);

        // Forget one param leaves others intact.
        sent.forget(false, 0);
        assert_eq!(sent.update_constants(false, 0, &[1, 2, 3]), 0..3);
        assert_eq!(sent.update_constants(false, 63, &[9]), 0..0);

        // Begin invalidates only that bind point (both <64 and >=64).
        sent.begin(false);
        assert_eq!(sent.update_constants(false, 0, &[1, 2, 3]), 0..3);
        assert_eq!(sent.update_constants(false, 63, &[9]), 0..1);
        assert_eq!(sent.update_constants(false, 65, &[4, 5]), 0..2);
        assert_eq!(sent.update_constants(true, 0, &[7]), 0..0);
    }

    #[test]
    fn table_slab_bumps_4byte_aligned_and_invalidates_on_list_or_heap_change() {
        use std::ptr::NonNull;
        use super::TableSlab;

        let mut backing = [0u32; 16];
        let mut slab = TableSlab {
            list_id: 7,
            heap_key: 0x1000,
            chunk: 0x2000,
            base_offset: 256,
            base_ptr: NonNull::new(backing.as_mut_ptr().cast()),
            used: 0,
            cap: 64,
            view: 99,
        };

        // Zero-byte requests must not bump or return a dangling end pointer.
        assert!(slab.alloc(7, 0x1000, 0).is_none());
        assert_eq!(slab.used, 0);

        let (c1, off1, p1) = slab.alloc(7, 0x1000, 12).expect("first alloc fits");
        assert_eq!((c1, off1), (0x2000, 256));
        assert_eq!(p1 as usize, backing.as_ptr() as usize);

        let (c2, off2, p2) = slab.alloc(7, 0x1000, 20).expect("second alloc bumps 4B-aligned");
        assert_eq!((c2, off2), (0x2000, 268));
        assert_eq!(p2 as usize, backing.as_ptr() as usize + 12);

        // Wrong list_id, wrong heap_key, or chunk == 0 must miss without advancing `used`.
        assert!(slab.alloc(8, 0x1000, 4).is_none());
        assert!(slab.alloc(7, 0x1001, 4).is_none());
        assert_eq!(slab.used, 32);

        // Overflow or exceeding remaining capacity (32 bytes left) must miss.
        assert!(slab.alloc(7, 0x1000, usize::MAX).is_none());
        assert!(slab.alloc(7, 0x1000, 36).is_none());
        let (_, off3, _) = slab.alloc(7, 0x1000, 32).expect("exact fit");
        assert_eq!(off3, 288);
        assert!(slab.alloc(7, 0x1000, 4).is_none());
        assert!(slab.alloc(7, 0x1000, 0).is_none());

        slab.clear();
        assert!(slab.alloc(7, 0x1000, 4).is_none());
        assert!(slab.base_ptr.is_none());
    }

    #[test]
    #[ignore = "microbenchmark: compares baseline HostList::scratch_view vs TableSlab in release"]
    fn bench_table_slab_vs_scratch_view() {
        use std::hint::black_box;
        use std::ptr::NonNull;
        use std::time::Instant;
        use windows::core::Interface;
        use super::{TABLE_SLAB_BYTES, TableSlab};

        const SIZES: [usize; 4] = [1, 8, 16, 32];
        const CALLS: usize = 10_000;
        let host = crate::host::host().expect("D3D12 device");
        let heap_key = 0x1234_usize;

        // Baseline: HostList::scratch_view(4 * n) + FastMap chunk lookup + stage_lists lookup per table bind.
        let list_base = host.new_list().expect("baseline list");
        let mut base_views: crate::host::FastMap<(usize, usize), u32> = Default::default();
        let mut base_bytes = 0u64;
        let t0 = Instant::now();
        let mut base_sink = 0u64;
        for i in 0..CALLS {
            let n = SIZES[i & 3];
            let (buf, off, _, to) = list_base.scratch_view((n * 4) as u64).expect("scratch_view");
            let chunk = buf.as_raw() as usize;
            if !base_views.contains_key(&(heap_key, chunk)) {
                base_bytes += unsafe { buf.GetDesc() }.Width;
                base_views.insert((heap_key, chunk), (base_views.len() + 1) as u32);
            }
            let view = *base_views.get(&(heap_key, chunk)).unwrap();
            unsafe { *(to.cast::<u32>()) = view };
            base_sink ^= off ^ (view as u64);
        }
        let base_dt = t0.elapsed();
        black_box(base_sink);

        // TableSlab: 64 KiB slabs bumped at 4B alignment + scalar view hit check.
        let list_slab = host.new_list().expect("slab list");
        let list_id = list_slab.id();
        let mut slab = TableSlab::default();
        let mut slab_views: crate::host::FastMap<(usize, usize), u32> = Default::default();
        let mut slab_refills = 0usize;
        let mut slab_bytes = 0u64;
        let t1 = Instant::now();
        let mut slab_sink = 0u64;
        for i in 0..CALLS {
            let bytes = SIZES[i & 3] * 4;
            let (chunk, off, to) = if let Some(hit) = slab.alloc(list_id, heap_key, bytes) {
                hit
            } else {
                slab_refills += 1;
                let (buf, offset, _, to) = list_slab.scratch_view(TABLE_SLAB_BYTES as u64).expect("slab refill");
                let chunk = buf.as_raw() as usize;
                let view = match slab_views.get(&(heap_key, chunk)) {
                    Some(&v) => v,
                    None => {
                        slab_bytes += unsafe { buf.GetDesc() }.Width;
                        let v = (slab_views.len() + 1) as u32;
                        slab_views.insert((heap_key, chunk), v);
                        v
                    }
                };
                slab = TableSlab {
                    list_id,
                    heap_key,
                    chunk,
                    base_offset: offset,
                    base_ptr: NonNull::new(to),
                    used: bytes,
                    cap: TABLE_SLAB_BYTES,
                    view,
                };
                (chunk, offset, to.cast())
            };
            let view = if chunk != 0 && slab.chunk == chunk && slab.heap_key == heap_key && slab.list_id == list_id {
                slab.view
            } else {
                *slab_views.get(&(heap_key, chunk)).unwrap()
            };
            unsafe { *to = view };
            slab_sink ^= off ^ (view as u64);
        }
        let slab_dt = t1.elapsed();
        black_box(slab_sink);

        // Steady-state warm rounds (pooled chunks recycled across frames via close/reset).
        const WARM_ROUNDS: usize = 5;
        let mut run_base_warm = || -> std::time::Duration {
            let mut total = std::time::Duration::ZERO;
            let mut sink = 0u64;
            for _ in 0..WARM_ROUNDS {
                list_base.close();
                list_base.reset();
                base_views.clear();
                let t = Instant::now();
                for i in 0..CALLS {
                    let n = SIZES[i & 3];
                    let (buf, off, _, to) = list_base.scratch_view((n * 4) as u64).expect("scratch_view");
                    let chunk = buf.as_raw() as usize;
                    if !base_views.contains_key(&(heap_key, chunk)) {
                        base_views.insert((heap_key, chunk), (base_views.len() + 1) as u32);
                    }
                    let view = *base_views.get(&(heap_key, chunk)).unwrap();
                    unsafe { *(to.cast::<u32>()) = view };
                    sink ^= off ^ (view as u64);
                }
                total += t.elapsed();
            }
            black_box(sink);
            total
        };
        let mut run_slab_warm = || -> std::time::Duration {
            let mut total = std::time::Duration::ZERO;
            let mut sink = 0u64;
            for _ in 0..WARM_ROUNDS {
                list_slab.close();
                list_slab.reset();
                slab_views.clear();
                slab.clear();
                let list_id = list_slab.id();
                let t = Instant::now();
                for i in 0..CALLS {
                    let bytes = SIZES[i & 3] * 4;
                    let (chunk, off, to) = if let Some(hit) = slab.alloc(list_id, heap_key, bytes) {
                        hit
                    } else {
                        let (buf, offset, _, to) =
                            list_slab.scratch_view(TABLE_SLAB_BYTES as u64).expect("slab refill");
                        let chunk = buf.as_raw() as usize;
                        let view = match slab_views.get(&(heap_key, chunk)) {
                            Some(&v) => v,
                            None => {
                                let v = (slab_views.len() + 1) as u32;
                                slab_views.insert((heap_key, chunk), v);
                                v
                            }
                        };
                        slab = TableSlab {
                            list_id,
                            heap_key,
                            chunk,
                            base_offset: offset,
                            base_ptr: NonNull::new(to),
                            used: bytes,
                            cap: TABLE_SLAB_BYTES,
                            view,
                        };
                        (chunk, offset, to.cast())
                    };
                    let view =
                        if chunk != 0 && slab.chunk == chunk && slab.heap_key == heap_key && slab.list_id == list_id {
                            slab.view
                        } else {
                            *slab_views.get(&(heap_key, chunk)).unwrap()
                        };
                    unsafe { *to = view };
                    sink ^= off ^ (view as u64);
                }
                total += t.elapsed();
            }
            black_box(sink);
            total
        };
        let base_warm_dt = run_base_warm();
        let slab_warm_dt = run_slab_warm();
        let warm_calls = (CALLS * WARM_ROUNDS) as f64;

        eprintln!(
            "table_slab benchmark ({CALLS} allocs): cold baseline={:.2} us ({:.1} ns/op, {} locks, {} KiB chunks) | cold table_slab={:.2} us ({:.1} ns/op, {} locks, {} KiB chunks) | warm baseline={:.2} us ({:.1} ns/op) | warm table_slab={:.2} us ({:.1} ns/op)",
            base_dt.as_secs_f64() * 1e6,
            base_dt.as_secs_f64() * 1e9 / CALLS as f64,
            CALLS,
            base_bytes >> 10,
            slab_dt.as_secs_f64() * 1e6,
            slab_dt.as_secs_f64() * 1e9 / CALLS as f64,
            slab_refills,
            slab_bytes >> 10,
            base_warm_dt.as_secs_f64() * 1e6 / WARM_ROUNDS as f64,
            base_warm_dt.as_secs_f64() * 1e9 / warm_calls,
            slab_warm_dt.as_secs_f64() * 1e6 / WARM_ROUNDS as f64,
            slab_warm_dt.as_secs_f64() * 1e9 / warm_calls,
        );
    }

    #[test]
    fn recycled_clean_skips_redundant_clear_only_when_untouched() {
        use super::State;

        let mut state = Box::<State>::default();
        state.set_pipeline(0x1234 as crate::object::This);
        state.upload_block(0x1000, 64);
        state.clear_for_recycle();
        assert!(state.recycled_clean);
        assert!(state.upload_blocks.is_empty());

        // Inject a test-only probe into `upload_blocks` without calling `mark_used`
        // to prove an untouched `reset()` genuinely skips the duplicate `clear()`.
        state.upload_block(0x2000, 128);
        state.reset(0x5678 as crate::object::This);
        assert!(!state.recycled_clean);
        assert_eq!(state.pipeline, 0x5678);
        assert_eq!(state.upload_blocks.len(), 1);

        // `mark_used()` must force a full `clear()` on the following `reset()`.
        state.clear_for_recycle();
        state.upload_block(0x3000, 64);
        state.mark_used();
        assert!(!state.recycled_clean);
        state.reset(std::ptr::null());
        assert!(!state.recycled_clean);
        assert!(state.upload_blocks.is_empty());

        // `tables_done()` must also clear `recycled_clean` so `tables_gone` is reset.
        state.clear_for_recycle();
        state.tables_done();
        assert!(!state.recycled_clean);
        assert!(state.tables_gone);
        state.reset(std::ptr::null());
        assert!(!state.tables_gone);
    }

    #[test]
    fn held_resources_deduplicates_inline_and_overflow_and_resets_cleanly() {
        let mut h = super::HeldResources::default();
        for i in 1..=16usize {
            assert!(h.insert_addr(i << 5));
            assert!(!h.insert_addr(i << 5));
        }
        assert!(!h.overflow_active);
        // 17th distinct pointer triggers overflow while preserving prior 16.
        assert!(h.insert_addr(17 << 5));
        assert!(h.overflow_active);
        assert!(!h.insert_addr(1 << 5));
        assert!(!h.insert_addr(17 << 5));
        // Clear resets back to fast inline mode and accepts prior pointers again.
        h.clear();
        assert!(!h.overflow_active);
        assert!(h.insert_addr(1 << 5));
        assert!(!h.insert_addr(1 << 5));
    }

    #[test]
    #[ignore = "microbenchmark: compares State::clear + reset vs clear_for_recycle + reset in release"]
    fn bench_recycled_clean_reset() {
        use std::hint::black_box;
        use std::time::Instant;
        use super::{Built, State};

        const ITERS: usize = 50_000;
        let pipe = 0x1234_usize as crate::object::This;

        let make_warm_state = || {
            let mut s = Box::<State>::default();
            for slot in 0..8u32 {
                s.set_table(true, slot, 0x1000 + u64::from(slot) * 0x100);
                s.set_constants(true, slot, &[slot, slot + 1, slot + 2, slot + 3], 0);
            }
            for _ in 0..4 {
                s.built_pool.recycle(Box::new(Built::default()));
            }
            s.clear();
            s
        };

        let mut s_base = make_warm_state();
        let t0 = Instant::now();
        for _ in 0..ITERS {
            s_base.clear();
            s_base.reset(pipe);
        }
        let base_dt = t0.elapsed();
        black_box(&s_base);

        let mut s_opt = make_warm_state();
        let t1 = Instant::now();
        for _ in 0..ITERS {
            s_opt.clear_for_recycle();
            s_opt.reset(pipe);
        }
        let opt_dt = t1.elapsed();
        black_box(&s_opt);

        eprintln!(
            "recycled_clean benchmark ({ITERS} cycles): baseline (2x clear)={:.2} us ({:.1} ns/cycle) | recycled_clean (1x clear)={:.2} us ({:.1} ns/cycle)",
            base_dt.as_secs_f64() * 1e6,
            base_dt.as_secs_f64() * 1e9 / ITERS as f64,
            opt_dt.as_secs_f64() * 1e6,
            opt_dt.as_secs_f64() * 1e9 / ITERS as f64,
        );
    }

    #[test]
    fn const_at_cache_clears_on_drop_tables_and_clear() {
        use super::State;

        let mut state = Box::<State>::default();
        state.const_at_cache.insert((1, 0x1000, 0, 256), 77);
        state.const_at_cache.insert((1, 0x1000, 256, 256), 78);
        assert_eq!(state.const_at_cache.get(&(1, 0x1000, 0, 256)), Some(&77));
        assert_eq!(state.const_at_cache.get(&(2, 0x1000, 0, 256)), None);

        state.tables_done();
        assert!(state.const_at_cache.is_empty());

        state.const_at_cache.insert((1, 0x2000, 512, 256), 99);
        state.clear();
        assert!(state.const_at_cache.is_empty());
    }

    #[test]
    #[ignore = "requires D3D12 device; tests and benchmarks const_at_cache vs per-entry single+raw_at"]
    fn bench_const_at_cache_vs_single_raw_at() {
        use std::hint::black_box;
        use std::time::Instant;
        use super::State;

        const DISTINCT: usize = 16;
        const LOOKUPS: usize = 4_000;
        const ROUNDS: usize = 10;

        let list = crate::host::host().expect("D3D12 device").new_list().expect("host list");
        let (buffer, base_off, _, _) =
            list.scratch_view((DISTINCT * 256) as u64).expect("scratch buffer");
        let heap = crate::descriptor::test_view_heap();
        let host_heap = heap.host().expect("host view heap");
        let heap_key = std::ptr::from_ref(heap.as_ref()) as usize;

        // Correctness check: same buffer/offset/(256B-aligned size) reuses slot & reports made=false.
        {
            let mut st = Box::<State>::default();
            let (s0, m0) = st.const_at_slot(heap_key, host_heap, &buffer, base_off, 192).unwrap();
            let (s1, m1) = st.const_at_slot(heap_key, host_heap, &buffer, base_off, 256).unwrap();
            let (s2, m2) = st.const_at_slot(heap_key, host_heap, &buffer, base_off + 256, 256).unwrap();
            assert!(m0);
            assert!(!m1);
            assert!(m2);
            assert_eq!(s0, s1);
            assert_ne!(s0, s2);
            st.tables_done();
            let (s3, m3) = st.const_at_slot(heap_key, host_heap, &buffer, base_off, 192).unwrap();
            assert!(m3);
            let _ = s3;
            st.clear();
        }

        let mut base_dt = std::time::Duration::ZERO;
        let mut opt_dt = std::time::Duration::ZERO;
        let mut st_base = Box::<State>::default();
        let mut st_opt = Box::<State>::default();

        for _ in 0..ROUNDS {
            st_base.clear();
            let t0 = Instant::now();
            let mut sink0 = 0u64;
            for i in 0..LOOKUPS {
                let off = base_off + ((i & (DISTINCT - 1)) * 256) as u64;
                let idx = st_base.single(heap_key, host_heap).expect("single slot");
                host_heap.raw_at(idx, &buffer, off, 256);
                sink0 ^= u64::from(idx);
            }
            base_dt += t0.elapsed();
            black_box(sink0);
            st_base.tables_done();

            st_opt.clear();
            let t1 = Instant::now();
            let mut sink1 = 0u64;
            for i in 0..LOOKUPS {
                let off = base_off + ((i & (DISTINCT - 1)) * 256) as u64;
                let (idx, _) = st_opt
                    .const_at_slot(heap_key, host_heap, &buffer, off, 256)
                    .expect("const_at_slot");
                sink1 ^= u64::from(idx);
            }
            opt_dt += t1.elapsed();
            black_box(sink1);
            st_opt.tables_done();
        }

        eprintln!(
            "const_at_cache benchmark ({LOOKUPS} lookups across {DISTINCT} views, {ROUNDS} rounds): baseline={:.2} us/list ({:.1} ns/op, {LOOKUPS} slots) | const_at_cache={:.2} us/list ({:.1} ns/op, {DISTINCT} slots)",
            base_dt.as_secs_f64() * 1e6 / ROUNDS as f64,
            base_dt.as_secs_f64() * 1e9 / (ROUNDS * LOOKUPS) as f64,
            opt_dt.as_secs_f64() * 1e6 / ROUNDS as f64,
            opt_dt.as_secs_f64() * 1e9 / (ROUNDS * LOOKUPS) as f64,
        );
    }

    #[test]
    fn foreign_and_plane_pass_state_tracking_preserves_heaps_and_avoids_duplicate_restore() {
        let (host_list, log) = crate::host::pix_test_support::mock_host_list();
        let mut state = State::default();
        state.heaps = [0x1111, 0x2222];
        state.host_heaps = [0x1111, 0x2222];
        state.host_roots = [0xAAAA, 0xBBBB];
        state.host_pipeline = 0xCCCC;
        host_list.set_bound_view_heap(0x1111);

        // Graphics-only plane pass preserves bound heaps and compute root while
        // invalidating graphics root and pipeline.
        state.after_plane_pass_same_heap(&host_list);
        assert_eq!(state.host_heaps, [0x1111, 0x2222]);
        assert_eq!(state.host_roots, [0, 0xBBBB]);
        assert_eq!(state.host_pipeline, 0);

        // Foreign pass followed by title-heap sharpen keeps restored heaps intact
        // when restore_fixed_state runs once after the sequence.
        state.foreign_host_lost(&host_list);
        assert_eq!(state.host_heaps, [0, 0]);
        assert_eq!(state.host_roots, [0, 0]);
        assert_eq!(state.host_pipeline, 0);

        // Simulate sharpen re-binding title heaps and clobbering only compute root/PSO.
        state.host_heaps = state.heaps;
        state.host_compute_lost();
        state.restore_fixed_state(&host_list);
        assert_eq!(state.host_heaps, [0x1111, 0x2222]);
        assert_eq!(state.host_roots, [0, 0]);
        assert_eq!(state.host_pipeline, 0);
        log.assert_no_failures();
    }
}

fn map_hud_scissors_into(
    output: &mut Vec<RECT>,
    source: &[RECT],
    viewport: D3D12_VIEWPORT,
) {
    output.clear();
    output.extend(source.iter().map(|r| RECT {
        left: (viewport.TopLeftX + r.left as f32 * viewport.Width / 3840.0).floor() as i32,
        right: (viewport.TopLeftX + r.right as f32 * viewport.Width / 3840.0).ceil() as i32,
        top: (viewport.TopLeftY + r.top as f32 * viewport.Height / 2160.0).floor() as i32,
        bottom: (viewport.TopLeftY + r.bottom as f32 * viewport.Height / 2160.0).ceil() as i32,
    }));
}

#[cfg(test)]
mod hud_scissors_reuse_tests {
    use super::{map_hud_scissors_into, RECT};
    use windows::Win32::Graphics::Direct3D12::D3D12_VIEWPORT;

    #[test]
    fn reuses_capacity_and_clears_previous_scissors() {
        let source = [RECT { left: 10, top: 20, right: 30, bottom: 40 }];
        let viewport = D3D12_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: 1920.0,
            Height: 1080.0,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };
        let mut output = Vec::new();

        map_hud_scissors_into(&mut output, &source, viewport);
        let capacity = output.capacity();
        assert_eq!(output.len(), 1);
        assert_eq!(
            (output[0].left, output[0].top, output[0].right, output[0].bottom),
            (5, 10, 15, 20)
        );

        map_hud_scissors_into(&mut output, &source, viewport);
        assert_eq!(output.capacity(), capacity);
        map_hud_scissors_into(&mut output, &[], viewport);
        assert!(output.is_empty());
        assert_eq!(output.capacity(), capacity);
    }
}

fn should_note_pipeline(noted: &mut (u64, Vec<usize>), list_id: u64, pso_raw: usize) -> bool {
    if noted.0 != list_id {
        noted.0 = list_id;
        noted.1.clear();
    }
    if noted.1.contains(&pso_raw) {
        return false;
    }
    noted.1.push(pso_raw);
    true
}

fn resolve_staged_ready(
    initial: Option<Lasts>,
    can_mark: bool,
    mark: impl FnOnce() -> Option<Lasts>,
) -> Option<Lasts> {
    if initial.is_some() || !can_mark {
        return initial;
    }
    mark()
}

#[cfg(test)]
mod draw_dedup_tests {
    use super::{resolve_staged_ready, should_note_pipeline, Lasts};

    #[test]
    fn noted_pipelines_registers_once_per_list_and_resets_on_new_list() {
        let mut noted = (0, Vec::new());
        let pso_a = 0x1000usize;
        let pso_b = 0x2000usize;

        // First registration on list 1 succeeds; repeats for same PSO/list are skipped.
        assert!(should_note_pipeline(&mut noted, 1, pso_a));
        assert!(!should_note_pipeline(&mut noted, 1, pso_a));
        assert!(should_note_pipeline(&mut noted, 1, pso_b));
        assert!(!should_note_pipeline(&mut noted, 1, pso_a));
        assert!(!should_note_pipeline(&mut noted, 1, pso_b));

        // Switching to list 2 clears the per-list cache and registers pso_a again once.
        assert!(should_note_pipeline(&mut noted, 2, pso_a));
        assert!(!should_note_pipeline(&mut noted, 2, pso_a));
    }

    #[test]
    fn resolve_staged_ready_skips_redundant_lookup_when_already_ready() {
        let mut mark_calls = 0;
        let already = resolve_staged_ready(Some(Lasts::Opening), true, || {
            mark_calls += 1;
            Some(Lasts::Buffers)
        });
        assert!(matches!(already, Some(Lasts::Opening)));
        assert_eq!(mark_calls, 0);

        let marked = resolve_staged_ready(None, true, || {
            mark_calls += 1;
            Some(Lasts::List)
        });
        assert!(matches!(marked, Some(Lasts::List)));
        assert_eq!(mark_calls, 1);

        let skipped = resolve_staged_ready(None, false, || {
            mark_calls += 1;
            Some(Lasts::Buffers)
        });
        assert!(skipped.is_none());
        assert_eq!(mark_calls, 1);
    }
}

#[cfg(test)]
mod sampler_guards_tests {
    use super::{GuardAcquire, SamplerGuards};
    use crate::descriptor::host::SamplerSync;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Barrier};

    #[test]
    fn two_heap_two_reader_two_writer_avoids_deadlock() {
        let sync_a = SamplerSync::new();
        let sync_b = SamplerSync::new();
        let key_a = Arc::as_ptr(&sync_a) as usize;
        let key_b = Arc::as_ptr(&sync_b) as usize;

        let in_write_a = Arc::new(AtomicBool::new(false));
        let in_write_b = Arc::new(AtomicBool::new(false));
        let val_a = Arc::new(AtomicU64::new(1));
        let val_b = Arc::new(AtomicU64::new(1));

        let readers_hold_first = Arc::new(Barrier::new(4));
        let both_readers_saw_writers = Arc::new(Barrier::new(2));
        // Neither reader lets its first heap go until both have met the other
        // heap's writer: otherwise one could roll back, its heap's writer
        // finish, and the other reader find no writer there (it was flaky with
        // the whole suite running). The result is asserted after the barrier,
        // so a failure fails the test instead of leaving the other reader
        // waiting.
        let both_readers_contended = Arc::new(Barrier::new(2));

        let mut ordered = [(key_a, &sync_a), (key_b, &sync_b)];
        ordered.sort_unstable_by_key(|&(k, _)| k);

        std::thread::scope(|scope| {
            // Reader 1 holds Heap A, then tries to acquire Heap B while Writer A & Writer B are both active.
            let sa_r1 = Arc::clone(&sync_a);
            let sb_r1 = Arc::clone(&sync_b);
            let iw_a_r1 = Arc::clone(&in_write_a);
            let iw_b_r1 = Arc::clone(&in_write_b);
            let b_r1 = Arc::clone(&readers_hold_first);
            let bw_r1 = Arc::clone(&both_readers_saw_writers);
            let bc_r1 = Arc::clone(&both_readers_contended);
            scope.spawn(move || {
                let mut guards = SamplerGuards::new();
                assert!(matches!(guards.acquire_sync(key_a, &sa_r1), GuardAcquire::Guard(_)));
                b_r1.wait();
                while sa_r1.writers_active_count() == 0 {
                    std::thread::yield_now();
                }
                bw_r1.wait();
                let contended = matches!(guards.acquire_sync(key_b, &sb_r1), GuardAcquire::Contended);
                bc_r1.wait();
                assert!(contended);
                guards.release_all();
                while !guards.acquire_all_ordered(&ordered) {
                    std::thread::yield_now();
                }
                assert!(!iw_a_r1.load(Ordering::Acquire));
                assert!(!iw_b_r1.load(Ordering::Acquire));
            });

            // Reader 2 holds Heap B, then tries to acquire Heap A while Writer A & Writer B are both active.
            let sa_r2 = Arc::clone(&sync_a);
            let sb_r2 = Arc::clone(&sync_b);
            let iw_a_r2 = Arc::clone(&in_write_a);
            let iw_b_r2 = Arc::clone(&in_write_b);
            let b_r2 = Arc::clone(&readers_hold_first);
            let bw_r2 = Arc::clone(&both_readers_saw_writers);
            let bc_r2 = Arc::clone(&both_readers_contended);
            scope.spawn(move || {
                let mut guards = SamplerGuards::new();
                assert!(matches!(guards.acquire_sync(key_b, &sb_r2), GuardAcquire::Guard(_)));
                b_r2.wait();
                while sb_r2.writers_active_count() == 0 {
                    std::thread::yield_now();
                }
                bw_r2.wait();
                let contended = matches!(guards.acquire_sync(key_a, &sa_r2), GuardAcquire::Contended);
                bc_r2.wait();
                assert!(contended);
                guards.release_all();
                while !guards.acquire_all_ordered(&ordered) {
                    std::thread::yield_now();
                }
                assert!(!iw_a_r2.load(Ordering::Acquire));
                assert!(!iw_b_r2.load(Ordering::Acquire));
            });

            // Writer A blocks on Reader 1 until Reader 1 rolls back on Heap B contention.
            let sa_wa = Arc::clone(&sync_a);
            let iw_a_w = Arc::clone(&in_write_a);
            let va_w = Arc::clone(&val_a);
            let b_wa = Arc::clone(&readers_hold_first);
            scope.spawn(move || {
                b_wa.wait();
                let write = sa_wa.begin_write();
                assert!(write.waited, "Writer A must have waited on Reader 1's Heap A guard");
                assert!(!iw_a_w.swap(true, Ordering::AcqRel));
                va_w.store(2, Ordering::Release);
                assert!(iw_a_w.swap(false, Ordering::AcqRel));
            });

            // Writer B blocks on Reader 2 until Reader 2 rolls back on Heap A contention.
            let sb_wb = Arc::clone(&sync_b);
            let iw_b_w = Arc::clone(&in_write_b);
            let vb_w = Arc::clone(&val_b);
            let b_wb = Arc::clone(&readers_hold_first);
            scope.spawn(move || {
                b_wb.wait();
                let write = sb_wb.begin_write();
                assert!(write.waited, "Writer B must have waited on Reader 2's Heap B guard");
                assert!(!iw_b_w.swap(true, Ordering::AcqRel));
                vb_w.store(2, Ordering::Release);
                assert!(iw_b_w.swap(false, Ordering::AcqRel));
            });
        });

        assert_eq!(val_a.load(Ordering::Acquire), 2);
        assert_eq!(val_b.load(Ordering::Acquire), 2);
    }

    #[test]
    fn two_heap_concurrent_stress_never_deadlocks_or_observes_torn_write() {
        let sync_a = SamplerSync::new();
        let sync_b = SamplerSync::new();
        let key_a = Arc::as_ptr(&sync_a) as usize;
        let key_b = Arc::as_ptr(&sync_b) as usize;

        let in_write_a = Arc::new(AtomicBool::new(false));
        let in_write_b = Arc::new(AtomicBool::new(false));
        let host_a = Arc::new(AtomicU64::new(1));
        let host_b = Arc::new(AtomicU64::new(1));
        let done = Arc::new(AtomicBool::new(false));
        let completed_reads = Arc::new(AtomicU64::new(0));

        let mut ordered = [(key_a, &sync_a), (key_b, &sync_b)];
        ordered.sort_unstable_by_key(|&(k, _)| k);

        std::thread::scope(|scope| {
            for (sync, in_w, host) in [(&sync_a, &in_write_a, &host_a), (&sync_b, &in_write_b, &host_b)] {
                let s = Arc::clone(sync);
                let iw = Arc::clone(in_w);
                let h = Arc::clone(host);
                let d = Arc::clone(&done);
                scope.spawn(move || {
                    for gen_val in 2u64..=1_500 {
                        let _write = s.begin_write();
                        assert!(!iw.swap(true, Ordering::AcqRel));
                        h.store(gen_val, Ordering::Release);
                        std::thread::yield_now();
                        assert!(iw.swap(false, Ordering::AcqRel));
                    }
                    d.store(true, Ordering::Release);
                });
            }

            for tid in 0..4usize {
                let sa = Arc::clone(&sync_a);
                let sb = Arc::clone(&sync_b);
                let iw_a = Arc::clone(&in_write_a);
                let iw_b = Arc::clone(&in_write_b);
                let ha = Arc::clone(&host_a);
                let hb = Arc::clone(&host_b);
                let d = Arc::clone(&done);
                let cr = Arc::clone(&completed_reads);
                scope.spawn(move || {
                    let first = if tid % 2 == 0 { (key_a, &sa) } else { (key_b, &sb) };
                    let second = if tid % 2 == 0 { (key_b, &sb) } else { (key_a, &sa) };
                    while !d.load(Ordering::Acquire) {
                        let mut guards = SamplerGuards::new();
                        let got_both = matches!(guards.acquire_sync(first.0, first.1), GuardAcquire::Guard(_))
                            && matches!(guards.acquire_sync(second.0, second.1), GuardAcquire::Guard(_));
                        if !got_both {
                            guards.release_all();
                            if !guards.acquire_all_ordered(&ordered) {
                                std::thread::yield_now();
                                continue;
                            }
                        }
                        let snap_a = ha.load(Ordering::Acquire);
                        let snap_b = hb.load(Ordering::Acquire);
                        std::thread::yield_now();
                        assert!(!iw_a.load(Ordering::Acquire));
                        assert!(!iw_b.load(Ordering::Acquire));
                        assert_eq!(ha.load(Ordering::Acquire), snap_a);
                        assert_eq!(hb.load(Ordering::Acquire), snap_b);
                        cr.fetch_add(1, Ordering::Relaxed);
                    }
                });
            }
        });

        assert!(completed_reads.load(Ordering::Relaxed) > 0);
    }
}

#[cfg(test)]
mod slot_table_reuse_tests {
    use super::SlotTable;

    /// The empty at a list's end leaves a slot not set or built since the
    /// last one, and empties one that was.
    #[test]
    fn an_empty_skips_a_slot_not_used_since_the_last() {
        let mut s = SlotTable { touched: true, ..Default::default() };
        s.built.made = true;
        s.built.words.push(3);
        s.release();
        assert!(!s.built.made && s.built.words.is_empty());
        // Untouched since: left as the empty left it.
        s.built.words.push(7);
        s.release();
        assert_eq!(s.built.words, [7], "an unused slot's list is not touched");
        // Used again: emptied at the next.
        s.touched = true;
        s.release();
        assert!(s.built.words.is_empty());
    }
}

#[cfg(any(test, feature = "diagnostics"))]
fn dropped_root_heading(groups: Option<[u32; 3]>) -> String {
    groups.map_or_else(|| "  its roots (indirect):".to_owned(),
                |[x, y, z]| format!("  its roots ({x}x{y}x{z}):"))
}

#[test]
fn indirect_root_heading_does_not_invent_a_grid() {
    assert_eq!(dropped_root_heading(None), "  its roots (indirect):");
    assert_eq!(dropped_root_heading(Some([2, 0, 1])), "  its roots (2x0x1):");
}

#[cfg(test)]
mod host_input_views_tests {
    use super::{HostInputViews, State, index_view_match, vertex_views_match};
    use windows::Win32::Graphics::Direct3D12::{D3D12_INDEX_BUFFER_VIEW, D3D12_VERTEX_BUFFER_VIEW};
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R16_UINT, DXGI_FORMAT_R32_UINT};

    #[test]
    fn vertex_views_match_checks_prefix_slots_and_fields() {
        let mut bound = HostInputViews::default();
        let v0 = D3D12_VERTEX_BUFFER_VIEW { BufferLocation: 0x1000, SizeInBytes: 256, StrideInBytes: 16 };
        let v1 = D3D12_VERTEX_BUFFER_VIEW { BufferLocation: 0x2000, SizeInBytes: 512, StrideInBytes: 32 };
        assert!(!vertex_views_match(&bound.vertex, bound.vertex_count, &[v0]));

        bound.vertex[0] = v0;
        bound.vertex[1] = v1;
        bound.vertex_count = 2;

        assert!(vertex_views_match(&bound.vertex, bound.vertex_count, &[v0, v1]));
        assert!(vertex_views_match(&bound.vertex, bound.vertex_count, &[v0]));

        let v1_moved = D3D12_VERTEX_BUFFER_VIEW { BufferLocation: 0x3000, ..v1 };
        assert!(!vertex_views_match(&bound.vertex, bound.vertex_count, &[v0, v1_moved]));

        let v0_stride = D3D12_VERTEX_BUFFER_VIEW { StrideInBytes: 20, ..v0 };
        assert!(!vertex_views_match(&bound.vertex, bound.vertex_count, &[v0_stride]));
        assert!(!vertex_views_match(&bound.vertex, bound.vertex_count, &[v0, v1, v0]));
    }

    #[test]
    fn index_view_match_and_state_reset_invalidate_cached_host_views() {
        let ib0 = D3D12_INDEX_BUFFER_VIEW {
            BufferLocation: 0x4000,
            SizeInBytes: 128,
            Format: DXGI_FORMAT_R16_UINT,
        };
        let ib1 = D3D12_INDEX_BUFFER_VIEW { Format: DXGI_FORMAT_R32_UINT, ..ib0 };
        assert!(!index_view_match(None, ib0));
        assert!(index_view_match(Some(ib0), ib0));
        assert!(!index_view_match(Some(ib0), ib1));

        let mut state = State::default();
        let v0 = D3D12_VERTEX_BUFFER_VIEW { BufferLocation: 0x1000, SizeInBytes: 64, StrideInBytes: 16 };
        state.host_input.vertex[0] = v0;
        state.host_input.vertex_count = 1;
        state.host_input.index = Some(ib0);
        assert!(vertex_views_match(&state.host_input.vertex, state.host_input.vertex_count, &[v0]));
        assert!(index_view_match(state.host_input.index, ib0));

        state.reset(std::ptr::null());
        assert_eq!(state.host_input.vertex_count, 0);
        assert!(state.host_input.index.is_none());
        assert!(!vertex_views_match(&state.host_input.vertex, state.host_input.vertex_count, &[v0]));
        assert!(!index_view_match(state.host_input.index, ib0));
    }
}

#[cfg(test)]
mod watch_bucket_tests {
    use super::*;

    #[test]
    fn picks_slots_meeting_matches_linear_reference() {
        let mut picks = <Picks>::default();
        let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next = || -> u64 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        // Insert 600 slots across small, cross-bucket, and >4 MiB large watched ranges.
        for slot in 0..600u32 {
            let base = (next() % 64) << 19; // spans 0..32 MiB
            let len = match slot % 10 {
                0 => (5 + (next() % 8)) << 20, // large > 4 MiB
                1 => (1 + (next() % 4)) << 20, // multi-bucket <= 4 MiB
                _ => 64 + (next() % (1 << 19)), // small
            };
            picks.put(slot, Picked { copy: None, watch: (base, base + len), entry: None });
        }
        // Remove 150 slots to test unindexing.
        for slot in (0..600u32).step_by(4) {
            picks.take(slot);
        }
        // 200 randomized multi-range change queries compared against linear reference.
        for _ in 0..200 {
            let n_changes = 1 + (next() % 8) as usize;
            let mut raw = Vec::with_capacity(n_changes);
            for _ in 0..n_changes {
                let s = (next() % 64) << 19;
                let l = 1 + (next() % (6 << 20));
                raw.push((s, s + l));
            }
            let changes = joined(raw);
            let mut got = Vec::new();
            picks.slots_meeting(&changes, &mut got);
            got.sort_unstable();
            let mut expected = Vec::new();
            for (watch, at) in &picks.by_watch {
                if meets(&changes, *watch) {
                    expected.extend(at.iter().copied());
                }
            }
            expected.sort_unstable();
            // Assert exact multiplicity (no dedup) so every matching watch is
            // proven to be emitted once, matching the linear scan and `why[2]`.
            assert_eq!(got, expected);
        }
    }

    #[test]
    fn slots_meeting_dedups_multi_bucket_watch_across_multiple_changes() {
        let mut picks = <Picks>::default();
        // A 4 MiB watched range starting halfway into bucket 0 spans 5 buckets
        // (buckets 0..=4) while staying <= WATCH_LARGE.
        let watch = (512 << 10, (512 << 10) + WATCH_LARGE);
        for slot in 0..64u32 {
            picks.put(slot, Picked { copy: None, watch, entry: None });
        }
        // Five disjoint change intervals, one inside each spanned bucket.
        let changes = joined(vec![
            (600 << 10, 700 << 10),
            ((1 << 20) + 100, (1 << 20) + 200),
            ((2 << 20) + 100, (2 << 20) + 200),
            ((3 << 20) + 100, (3 << 20) + 200),
            ((4 << 20) + 100, (4 << 20) + 200),
        ]);
        let mut got = Vec::new();
        picks.slots_meeting(&changes, &mut got);
        assert_eq!(got.len(), 64, "multi-bucket watch must be emitted once, not once per hit bucket/change");
        let cap_after_first = picks.seen_watches.capacity();
        assert!(cap_after_first > 0);
        // Subsequent pass reuses `seen_watches` without growing/allocating anew.
        got.clear();
        picks.slots_meeting(&changes, &mut got);
        assert_eq!(got.len(), 64);
        assert_eq!(picks.seen_watches.capacity(), cap_after_first);
    }
}

#[cfg(test)]
mod retained_capacity_tests {
    use super::*;

    #[test]
    fn estimated_payload_bytes_counts_state_and_nested_container_capacities() {
        let mut state = State::default();
        state.scratch.values.reserve_exact(128);
        state.hud_scissors.reserve_exact(16);
        state.seen.named.words.reserve_exact(64);
        state.root_uav_slots.reserve(8);

        let mut built = Built::default();
        built.entries.reserve_exact(128);
        let mut direct = DirectAnswers::default();
        direct.kept.reserve_exact(DIRECT_KEPT);
        let nested_bytes = std::mem::size_of::<Built>()
            + built.estimated_payload_bytes()
            + retained_vec_payload_bytes(&direct.kept);
        state.table_slots[0].push(SlotTable {
            built: Box::new(built),
            direct,
            ..Default::default()
        });

        let expected = std::mem::size_of::<State>()
            + retained_vec_payload_bytes(&state.scratch.values)
            + retained_vec_payload_bytes(&state.hud_scissors)
            + retained_vec_payload_bytes(&state.seen.named.words)
            + retained_map_payload_bytes(&state.root_uav_slots)
            + retained_vec_payload_bytes(&state.table_slots[0])
            + nested_bytes;
        assert_eq!(state.estimated_payload_bytes(), expected);
    }

    #[test]
    fn estimated_payload_bytes_counts_persistent_built_allocations() {
        let mut state = State::default();
        let mut built = Built::default();
        built.entries.reserve_exact(256);
        built.words.reserve_exact(512);
        let built_bytes = std::mem::size_of::<Built>() + built.estimated_payload_bytes();
        state.persistent.insert(7, Box::new(built));

        let expected = std::mem::size_of::<State>()
            + retained_map_payload_bytes(&state.persistent)
            + built_bytes;
        assert_eq!(state.estimated_payload_bytes(), expected);
    }

    #[test]
    #[ignore]
    fn estimated_payload_bytes_cost() {
        let mut state = State::default();
        state.scratch.values.reserve_exact(1024);
        state.scratch.made.reserve_exact(512);
        state.hud_scissors.reserve_exact(64);
        state.seen.named.words.reserve_exact(128);
        for i in 0..8 {
            let mut built = Built::default();
            built.entries.reserve_exact(256);
            built.words.reserve_exact(512);
            state.table_slots[i & 1].push(SlotTable {
                built: Box::new(built),
                ..Default::default()
            });
        }
        for i in 0..4 {
            let mut built = Built::default();
            built.entries.reserve_exact(128);
            state.built_pool.items.push(Box::new(built));
            let _ = i;
        }
        const ITERATIONS: usize = 100_000;
        let start = std::time::Instant::now();
        let mut sink = 0usize;
        for _ in 0..ITERATIONS {
            sink = sink.wrapping_add(std::hint::black_box(&state).estimated_payload_bytes());
        }
        let elapsed = start.elapsed();
        std::hint::black_box(sink);
        eprintln!(
            "estimated_payload_bytes: {:.1} ns/state ({ITERATIONS} iterations in {:?})",
            elapsed.as_secs_f64() * 1e9 / ITERATIONS as f64,
            elapsed
        );
    }
}

#[cfg(test)]
mod lasts_tests {
    use super::{
        BUILT_KEEP_BYTES, BUILT_POOL_BUDGET_BYTES, BUILT_POOL_MOST, Built, BuiltPool, Counts, LASTS_SHIFT, Lasts, OWED,
        Reads, ResourceType,
    };

    #[test]
    fn lasts_and_dirty_mask_separate_buffers_textures_and_openings() {
        let mut built = Built::default();
        built.words.resize(4, 0);
        built.entries = vec![
            0 | ((Lasts::Buffers as u32) << LASTS_SHIFT),
            1 | ((Lasts::List as u32) << LASTS_SHIFT),
            2 | OWED | ((Lasts::Opening as u32) << LASTS_SHIFT),
        ];
        built.owe();
        assert_eq!(built.owed, 1);
        assert!(built.owes(2));
        assert_eq!(
            built.lasts_mask,
            (1 << (Lasts::Buffers as u8)) | (1 << (Lasts::List as u8)) | (1 << (Lasts::Opening as u8))
        );

        let base = Counts { moved: 1, buffers: 10, textures: 20, objects: 30 };
        let tex_only = Counts { moved: 1, buffers: 10, textures: 21, objects: 30 };
        let buf_changed = Counts { moved: 1, buffers: 11, textures: 20, objects: 30 };
        assert_eq!(built.lasts_mask & base.dirty_mask(tex_only), 0);
        assert_ne!(built.lasts_mask & base.dirty_mask(buf_changed), 0);
        assert_eq!(Lasts::of((Lasts::Textures as u32) << LASTS_SHIFT), Lasts::Textures);
    }

    #[test]
    fn stand_carry_and_standing_reowe_only_matching_lasts_domain() {
        let named = [Some(ResourceType::Srv), Some(ResourceType::Srv), Some(ResourceType::Srv), Some(ResourceType::Srv)];
        let reads = Reads { named: &named, bits: &[0b1111], picks: &[] };
        let base_counts = Counts { moved: 1, buffers: 10, textures: 20, objects: 30 };

        // 1) Standing path (`Built::invalidate_standing` + `owing & reads.bits` work mask).
        let mut built = Built::default();
        built.words.resize(4, 1);
        built.counts = base_counts;
        built.entries = vec![
            0 | ((Lasts::List as u32) << LASTS_SHIFT),
            1 | ((Lasts::Buffers as u32) << LASTS_SHIFT),
            2 | ((Lasts::Textures as u32) << LASTS_SHIFT),
            3 | ((Lasts::Opening as u32) << LASTS_SHIFT),
        ];
        built.owe();
        assert_eq!(built.owed, 0);

        // Buffer-only move: must re-owe only slot 1 (`Lasts::Buffers`), never slot 2 (`Lasts::Textures`).
        let after_buf = Counts { buffers: 11, ..base_counts };
        assert_eq!(built.invalidate_standing(after_buf), (true, false));
        assert_eq!(built.owed, 1);
        assert_eq!(built.owing[0] & reads.bits[0], 1 << 1);
        assert!(!built.owes(2));
        assert!(!built.owes(3));
        built.entries[1] &= !OWED;
        built.owe();
        assert_eq!(built.owed, 0);

        // Texture-only move: must re-owe only slot 2 (`Lasts::Textures`), never slot 1 (`Lasts::Buffers`).
        let after_tex = Counts { textures: 21, ..after_buf };
        assert_eq!(built.invalidate_standing(after_tex), (true, false));
        assert_eq!(built.owed, 1);
        assert_eq!(built.owing[0] & reads.bits[0], 1 << 2);
        assert!(!built.owes(1));
        assert!(!built.owes(3));
        built.entries[2] &= !OWED;
        built.owe();
        assert_eq!(built.owed, 0);

        // Buffer-object write opening: must re-owe only slot 3 (`Lasts::Opening`).
        let after_open = Counts { objects: 31, ..after_tex };
        assert_eq!(built.invalidate_standing(after_open), (false, true));
        assert_eq!(built.owed, 1);
        assert_eq!(built.owing[0] & reads.bits[0], 1 << 3);
        assert!(!built.owes(1));
        assert!(!built.owes(2));

        // 2) Carry-forward path (`carried_entry` + `reowe_entry` + `owe()`):
        //    unchanged records including one empty `[0; 4]` slot carry across flips.
        let records = [
            [0u64; 4],
            [0x5649_4557_0000_0001u64, 1, 2, 3],
            [0x5649_4557_0000_0002u64, 4, 5, 6],
            [0x5649_4557_0000_0003u64, 7, 8, 9],
        ];
        built.entries = vec![
            0 | ((Lasts::List as u32) << LASTS_SHIFT),
            1 | ((Lasts::Buffers as u32) << LASTS_SHIFT),
            2 | ((Lasts::Textures as u32) << LASTS_SHIFT),
            3 | ((Lasts::Opening as u32) << LASTS_SHIFT),
        ];
        built.records = records.to_vec();

        // Buffer move under carry path.
        built.before = built.entries.clone();
        for i in 0..4 {
            let old = built.carried_entry(true, true, i, records[i]).expect("carried");
            built.entries[i] = Built::reowe_entry(old, true, false, false);
        }
        built.owe();
        assert_eq!((built.owes(0), built.owes(1), built.owes(2), built.owes(3)), (false, true, false, false));

        // Texture move under carry path (resetting from clean `before`).
        for i in 0..4 {
            let old = built.carried_entry(true, true, i, records[i]).expect("carried");
            built.entries[i] = Built::reowe_entry(old, false, true, false);
        }
        built.owe();
        assert_eq!((built.owes(0), built.owes(1), built.owes(2), built.owes(3)), (false, false, true, false));
    }

    #[test]
    fn built_pool_enforces_aggregate_budget() {
        let mut oversized = Box::new(Built::default());
        oversized.records.reserve(BUILT_KEEP_BYTES / std::mem::size_of::<[u64; 4]>() + 8);
        oversized.words.reserve(BUILT_KEEP_BYTES / std::mem::size_of::<u32>() + 8);
        oversized.reuse();
        assert!(oversized.retained_bytes() <= 9 * BUILT_KEEP_BYTES);

        let mut pool = BuiltPool::default();
        for _ in 0..64 {
            let mut b = Box::new(Built::default());
            b.entries.reserve(1024);
            b.words.reserve(1024);
            b.records.reserve(128);
            b.before.reserve(1024);
            b.owing.reserve(512);
            b.at.reserve(2048);
            b.found.reserve(512);
            b.bytes.reserve(512);
            b.before_bytes.reserve(512);
            pool.recycle(b);
        }

        assert!(pool.len() <= BUILT_POOL_MOST);
        assert!(pool.bytes() <= BUILT_POOL_BUDGET_BYTES);
        let actual: usize = pool.items.iter().map(|b| b.retained_bytes()).sum();
        assert_eq!(pool.bytes(), actual);

        while pool.len() > 0 {
            let _ = pool.take();
        }
        assert_eq!(pool.len(), 0);
        assert_eq!(pool.bytes(), 0);
    }

    #[test]
    fn transient_table_carry_reuses_unchanged_empty_slot_across_builds() {
        use super::{Entry, Own, walked};

        let non_zero_rec = [0x5649_4557_0000_0001u64, 0x100, 0x200, 0x300];
        let empty_rec = [0u64; 4];
        let null_word = 0x7FFF_u32;

        // First transient-table build (from_before = false) populates:
        //   slot 0: in-heap non-zero record
        //   slot 1: in-heap empty `[0; 4]` record (resolved to null entry)
        //   slot 2: in-heap empty `[0; 4]` record (later mutated to non-zero)
        //   slot 3: past-the-heap slot (`has_title = false`, `[0; 4]`)
        let mut built = Built::default();
        built.words.resize(4, null_word);
        built.records.resize(4, [0; 4]);
        built.entries = vec![0, 1, 2, 3];

        let build1_records = [non_zero_rec, empty_rec, empty_rec, empty_rec];
        let build1_has_title = [true, true, true, false];
        for i in 0..4 {
            assert_eq!(built.carried_entry(false, build1_has_title[i], i, build1_records[i]), None);
            let entry = if i == 0 {
                Entry { word: 42, owed: false, lasts: Lasts::Buffers, own: Own::None, copy: false }
            } else {
                Entry { word: null_word, owed: false, lasts: Lasts::List, own: Own::None, copy: false }
            };
            built.words[i] = entry.word;
            built.records[i] = build1_records[i];
            built.entries[i] = walked(built.entries[i], &entry);
        }

        // Second transient-table build (from_before = true) swaps `entries` -> `before`.
        let prev_entries = built.entries.clone();
        std::mem::swap(&mut built.entries, &mut built.before);
        built.entries = vec![0, 1, 2, 3];

        let mutated_rec = [0x5649_4557_0000_0002u64, 0x400, 0, 0];
        let build2_records = [non_zero_rec, empty_rec, mutated_rec, empty_rec];

        // 1) In-heap unchanged non-zero record carries forward.
        assert_eq!(built.carried_entry(true, true, 0, build2_records[0]), Some(prev_entries[0]));
        // 2) In-heap unchanged empty `[0; 4]` slot MUST also carry forward (regression fix).
        let carried_empty = built.carried_entry(true, true, 1, build2_records[1]);
        assert_eq!(carried_empty, Some(prev_entries[1]));
        assert!(Own::of(carried_empty.unwrap()) == Own::None);
        assert_eq!(Lasts::of(carried_empty.unwrap()), Lasts::List);
        assert_eq!(built.words[1], null_word);
        // 3) Mutated slot does not carry forward.
        assert_eq!(built.carried_entry(true, true, 2, build2_records[2]), None);
        // 4) Past-the-heap slot (`has_title = false`) never carries forward.
        assert_eq!(built.carried_entry(true, false, 3, build2_records[3]), None);
    }

    #[test]
    #[ignore = "benchmark"]
    fn benchmark_hot_table_bind_lasts_and_decode() {
        use std::hint::black_box;
        use std::time::Instant;

        // 1) Hot table-bind Lasts invalidation: 64-entry buffer/list table across 500k texture-only transitions.
        let mut built = Built::default();
        built.words.resize(64, 1);
        built.entries = (0..64u32)
            .map(|i| {
                let kind = if i % 2 == 0 { Lasts::Buffers } else { Lasts::List };
                i | ((kind as u32) << LASTS_SHIFT)
            })
            .collect();
        built.owe();
        built.counts = Counts { moved: 1, buffers: 10, textures: 0, objects: 5 };

        const BINDS: u64 = 500_000;
        let t_before = Instant::now();
        for t in 1..=BINDS {
            let now = Counts { moved: 1, buffers: 10, textures: t, objects: 5 };
            let buf_emptied = built.counts.buffers != now.buffers;
            let tex_emptied = built.counts.textures != now.textures;
            let opened = built.counts.objects != now.objects;
            if buf_emptied || tex_emptied || opened {
                for e in &mut built.entries {
                    match Lasts::of(*e) {
                        Lasts::Buffers if buf_emptied => *e |= OWED,
                        Lasts::Textures if tex_emptied => *e |= OWED,
                        Lasts::Opening if opened => *e |= OWED,
                        _ => {}
                    }
                }
            }
            built.counts = now;
        }
        let bind_before_ns = t_before.elapsed().as_nanos() as f64;
        black_box(&built.entries);

        built.counts = Counts { moved: 1, buffers: 10, textures: 0, objects: 5 };
        let t_after = Instant::now();
        for t in 1..=BINDS {
            let now = Counts { moved: 1, buffers: 10, textures: t, objects: 5 };
            let dirty_mask = built.counts.dirty_mask(now);
            if black_box(built.lasts_mask & dirty_mask) != 0 {
                let buf_emptied = built.counts.buffers != now.buffers;
                let tex_emptied = built.counts.textures != now.textures;
                let opened = built.counts.objects != now.objects;
                for e in &mut built.entries {
                    match Lasts::of(*e) {
                        Lasts::Buffers if buf_emptied => *e |= OWED,
                        Lasts::Textures if tex_emptied => *e |= OWED,
                        Lasts::Opening if opened => *e |= OWED,
                        _ => {}
                    }
                }
            }
            built.counts = now;
        }
        let bind_after_ns = t_after.elapsed().as_nanos() as f64;
        black_box(&built.entries);

        println!(
            "hot_table_bind_lasts_mask ({BINDS} tex-only invalidations, 64 entries): before={:.2} ms ({:.2} ns/bind), after={:.2} ms ({:.2} ns/bind), speedup={:.2}x",
            bind_before_ns / 1e6,
            bind_before_ns / BINDS as f64,
            bind_after_ns / 1e6,
            bind_after_ns / BINDS as f64,
            bind_before_ns / bind_after_ns.max(1.0),
        );

        // 2) Isolated single-pass `record_from_words` A/B comparator (before: `stand()` read
        //    the 32-byte slot once, then `bytes_word` and `list_entry` each called
        //    `staged_record(handle)`; after: one 32-byte slot read + `record_from_words`).
        const DECODES: u64 = 2_000_000;
        #[repr(align(32))]
        struct AlignedSlot([u32; 8]);
        let tag = u32::from_le_bytes(*b"vVIE");
        let slot = Box::new(AlignedSlot([tag, 7, 42, 1, 2, 3, 4, 5]));
        let handle = &raw const slot.0 as u64;

        let t_dec_before = Instant::now();
        let mut before_ok = 0u64;
        for _ in 0..DECODES {
            let _raw: [u32; 8] = crate::descriptor::read_record::<8>(black_box(handle));
            let _bw = crate::descriptor::staged_record(black_box(handle));
            if let Some(rec) = crate::descriptor::staged_record(black_box(handle)) {
                before_ok = before_ok.wrapping_add(u64::from(rec.i));
            }
        }
        let dec_before_ns = t_dec_before.elapsed().as_nanos() as f64;
        black_box(before_ok);

        let t_dec_after = Instant::now();
        let mut after_ok = 0u64;
        for _ in 0..DECODES {
            let raw: [u32; 8] = crate::descriptor::read_record::<8>(black_box(handle));
            // SAFETY: `[u32; 8]` is 32 bytes matching `[u64; 4]`.
            let words: [u64; 4] = unsafe { std::mem::transmute(raw) };
            if let Some(crate::descriptor::DecodedRecord::Staged(rec)) = crate::descriptor::record_from_words(words) {
                after_ok = after_ok.wrapping_add(u64::from(rec.i));
            }
        }
        let dec_after_ns = t_dec_after.elapsed().as_nanos() as f64;
        black_box(after_ok);

        let td = Instant::now();
        let w0 = u64::from(tag) | (7u64 << 32);
        let words = [w0, 42u64, 0u64, 0u64];
        let mut pure_ok = 0u64;
        for i in 0..DECODES {
            let mut w = words;
            w[0] ^= (i & 0) as u64;
            if crate::descriptor::record_from_words(black_box(w)).is_some() {
                pure_ok += 1;
            }
        }
        let pure_dec_ns = td.elapsed().as_nanos() as f64;
        black_box(pure_ok);

        println!(
            "record_from_words ({DECODES} iters): multi_read_before={:.2} ms ({:.2} ns/entry), single_pass_after={:.2} ms ({:.2} ns/entry, {:.2}x), pure_decode={:.2} ms ({:.2} ns/decode)",
            dec_before_ns / 1e6,
            dec_before_ns / DECODES as f64,
            dec_after_ns / 1e6,
            dec_after_ns / DECODES as f64,
            dec_before_ns / dec_after_ns.max(1.0),
            pure_dec_ns / 1e6,
            pure_dec_ns / DECODES as f64,
        );

        // 3) Per-State `BuiltPool` & zero-sentinel record retained-byte comparator.
        const TABLES: usize = 64;
        let old_record_vec_bytes_1024 = 1024usize * std::mem::size_of::<Option<[u64; 4]>>();
        let new_record_vec_bytes_1024 = 1024usize * std::mem::size_of::<[u64; 4]>();
        let mut unbudgeted_items: Vec<Box<Built>> = Vec::new();
        let mut pool = BuiltPool::default();
        for _ in 0..TABLES {
            let mut old_b = Box::new(Built::default());
            old_b.entries.reserve(1024);
            old_b.words.reserve(1024);
            old_b.records.reserve(128);
            old_b.before.reserve(1024);
            old_b.owing.reserve(512);
            old_b.at.reserve(2048);
            old_b.found.reserve(512);
            old_b.bytes.reserve(512);
            old_b.before_bytes.reserve(512);
            old_b.reuse();
            if unbudgeted_items.len() < BUILT_POOL_MOST {
                unbudgeted_items.push(old_b);
            }

            let mut new_b = Box::new(Built::default());
            new_b.entries.reserve(1024);
            new_b.words.reserve(1024);
            new_b.records.reserve(128);
            new_b.before.reserve(1024);
            new_b.owing.reserve(512);
            new_b.at.reserve(2048);
            new_b.found.reserve(512);
            new_b.bytes.reserve(512);
            new_b.before_bytes.reserve(512);
            pool.recycle(new_b);
        }
        let unbudgeted_bytes: usize = unbudgeted_items.iter().map(|b| b.retained_bytes()).sum();
        println!(
            "built_pool_retained_bytes ({TABLES} recycled max-vec tables, per State): record_1024_before={} B record_1024_after={} B (-{} B/table) | pool_unbudgeted_{}={} B pool_budgeted={} B (len={}/{}, cap={} B)",
            old_record_vec_bytes_1024,
            new_record_vec_bytes_1024,
            old_record_vec_bytes_1024 - new_record_vec_bytes_1024,
            BUILT_POOL_MOST,
            unbudgeted_bytes,
            pool.bytes(),
            pool.len(),
            BUILT_POOL_MOST,
            BUILT_POOL_BUDGET_BYTES,
        );
    }
}

#[cfg(test)]
mod heap_pass_tests {
    use std::sync::{Arc, Mutex};
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::{HeapPass, Recent};

    fn run_heap_pass(claimed: &AtomicU64, completed: &AtomicU64, recent: &Recent, lock: &Mutex<()>, frame: u64) -> bool {
        let Some(pass) = HeapPass::begin(claimed, completed, recent, lock, frame) else { return false };
        pass.finish();
        true
    }

    #[test]
    fn heap_pass_eight_thread_burst_admits_exactly_one_without_blocking_siblings() {
        use std::sync::Barrier;
        use std::sync::atomic::AtomicUsize;

        const THREADS: usize = 8;
        let claimed = Arc::new(AtomicU64::new(0));
        let completed = Arc::new(AtomicU64::new(0));
        let lock = Arc::new(Mutex::new(()));
        let recent = Arc::new(Recent::default());
        let start = Arc::new(Barrier::new(THREADS));
        let winners = Arc::new(AtomicUsize::new(0));
        let skipped = Arc::new(AtomicUsize::new(0));

        let mut handles = Vec::with_capacity(THREADS);
        for _ in 0..THREADS {
            let claimed = Arc::clone(&claimed);
            let completed = Arc::clone(&completed);
            let lock = Arc::clone(&lock);
            let recent = Arc::clone(&recent);
            let start = Arc::clone(&start);
            let winners = Arc::clone(&winners);
            let skipped = Arc::clone(&skipped);
            handles.push(std::thread::spawn(move || {
                start.wait();
                if let Some(pass) = HeapPass::begin(&claimed, &completed, &recent, &lock, 42) {
                    winners.fetch_add(1, Ordering::Relaxed);
                    while skipped.load(Ordering::Acquire) < THREADS - 1 {
                        std::thread::yield_now();
                    }
                    assert_eq!(claimed.load(Ordering::Acquire), 43);
                    assert_eq!(completed.load(Ordering::Acquire), 0);
                    pass.finish();
                } else {
                    skipped.fetch_add(1, Ordering::Release);
                }
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        assert_eq!(winners.load(Ordering::Relaxed), 1);
        assert_eq!(skipped.load(Ordering::Relaxed), THREADS - 1);
        assert_eq!(claimed.load(Ordering::Acquire), 43);
        assert_eq!(completed.load(Ordering::Acquire), 43);
    }

    #[test]
    fn heap_pass_frame_gate_admits_each_frame_once_in_any_order() {
        let claimed = AtomicU64::new(0);
        let completed = AtomicU64::new(0);
        let lock = Mutex::new(());
        let recent = Recent::default();
        let frames = [0u64, 0, 11, 10, 10, 11, 12];
        let admitted: Vec<bool> = frames.iter().map(|&f| run_heap_pass(&claimed, &completed, &recent, &lock, f)).collect();
        assert_eq!(admitted, vec![true, false, true, true, false, false, true]);
        assert_eq!(claimed.load(Ordering::Relaxed), 13);
        assert_eq!(completed.load(Ordering::Relaxed), 13);

        assert!(run_heap_pass(&claimed, &completed, &recent, &lock, u64::MAX - 2));
        assert_eq!(claimed.load(Ordering::Acquire), u64::MAX - 1);
        assert_eq!(completed.load(Ordering::Acquire), u64::MAX - 1);
        assert!(run_heap_pass(&claimed, &completed, &recent, &lock, u64::MAX - 1));
        assert_eq!(claimed.load(Ordering::Acquire), u64::MAX);
        assert_eq!(completed.load(Ordering::Acquire), u64::MAX);
        assert!(!run_heap_pass(&claimed, &completed, &recent, &lock, u64::MAX));
        assert!(!run_heap_pass(&claimed, &completed, &recent, &lock, 0));
    }

    /// A list opened in frame 5 and translated when frame 6 has begun: it
    /// leaves frame 6 its pass, before and after that.
    #[test]
    fn a_late_list_leaves_the_new_frame_its_heap_pass() {
        let (claimed, completed, recent, lock) = (AtomicU64::new(0), AtomicU64::new(0), Recent::default(), Mutex::new(()));
        assert!(run_heap_pass(&claimed, &completed, &recent, &lock, 5));
        assert!(!run_heap_pass(&claimed, &completed, &recent, &lock, 5));
        assert!(run_heap_pass(&claimed, &completed, &recent, &lock, 6), "frame 6 has no pass of its own");
        assert!(!run_heap_pass(&claimed, &completed, &recent, &lock, 5));
        // Frame 7 had none when the first list of frame 8 came.
        assert!(run_heap_pass(&claimed, &completed, &recent, &lock, 8));
        let pass = HeapPass::begin(&claimed, &completed, &recent, &lock, 7).expect("frame 7's own");
        assert!(pass.late);
        pass.finish();
        assert_eq!((claimed.load(Ordering::Relaxed), completed.load(Ordering::Relaxed)), (9, 9));
    }

    #[test]
    fn heap_pass_fast_path_and_gate_agree_at_saturation() {
        let claimed = AtomicU64::new(0);
        let completed = AtomicU64::new(0);
        let lock = Mutex::new(());
        let recent = Recent::default();
        let fast_path = |frame: u64| claimed.load(Ordering::Acquire) >= frame.saturating_add(1);

        assert!(!fast_path(u64::MAX - 2));
        assert!(run_heap_pass(&claimed, &completed, &recent, &lock, u64::MAX - 2));
        assert!(fast_path(u64::MAX - 2));

        assert!(!fast_path(u64::MAX - 1));
        assert!(!fast_path(u64::MAX));
        assert!(run_heap_pass(&claimed, &completed, &recent, &lock, u64::MAX));
        assert!(!run_heap_pass(&claimed, &completed, &recent, &lock, u64::MAX - 1));

        assert!(fast_path(u64::MAX - 2));
        assert!(fast_path(u64::MAX - 1));
        assert!(fast_path(u64::MAX));
    }
}

#[cfg(test)]
mod table_word_tests {
    use super::{
        PACKED_SHIFT_MASK, PACKED_SLOT_MASK, has_packed_shift, pack_shift_into_word, strip_table_word_shift,
        strip_table_words_shifts, table_word_slot,
    };

    #[test]
    fn pack_table_word_packs_raw_shifts_and_preserves_heap_words() {
        let slot = 0x000A_BCDE;

        // Raw buffer view shifts {0, 4, 8, 12} pack into bits 28..29.
        assert_eq!(pack_shift_into_word(slot, 0), slot);
        assert_eq!(pack_shift_into_word(slot, 4), slot | (1 << 28));
        assert_eq!(pack_shift_into_word(slot, 8), slot | (2 << 28));
        assert_eq!(pack_shift_into_word(slot, 12), slot | (3 << 28));

        for shift in [0u32, 4, 8, 12] {
            let packed = pack_shift_into_word(slot, shift);
            assert_eq!(packed & larp_shader::emit::BYTES_IN_HEAP, 0);
            assert_eq!(packed & (1 << 30), 0);
            assert_eq!(table_word_slot(packed), slot);
            assert_eq!(((packed & PACKED_SHIFT_MASK) >> 28) << 2, shift);
            // Idempotent when re-packed with the same shift.
            assert_eq!(pack_shift_into_word(packed, shift), packed);
        }

        // Never pack RTAS SHIFT_STRUCTURE (0x80), shifts > 12, or unaligned shifts.
        for shift in [1u32, 2, 3, 5, 6, 7, 9, 10, 11, 13, 16, 20, larp_shader::emit::SHIFT_STRUCTURE, 255, 260] {
            let packed = pack_shift_into_word(slot, shift);
            assert_eq!(packed, slot, "unexpected shift bits packed for shift {shift}");
            assert_eq!(packed & PACKED_SHIFT_MASK, 0);
            assert_eq!(table_word_slot(packed), slot);
        }

        // BYTES_IN_HEAP / CONSTANTS_IN_HEAP words must NEVER be altered, even when bits 28..29 are set in units.
        let heap_word = larp_shader::emit::BYTES_IN_HEAP | 0x3234_5678;
        assert_eq!(pack_shift_into_word(heap_word, 0), heap_word);
        assert_eq!(pack_shift_into_word(heap_word, 4), heap_word);
        assert_eq!(pack_shift_into_word(heap_word, 8), heap_word);
        assert_eq!(pack_shift_into_word(heap_word, 12), heap_word);
        assert_eq!(strip_table_word_shift(heap_word), heap_word);

        // Replacement-shader stripping clears bits 28..29 on slots only, leaving BYTES_IN_HEAP intact.
        let mut table = vec![
            pack_shift_into_word(123, 0),
            pack_shift_into_word(456, 4),
            pack_shift_into_word(789, 8),
            pack_shift_into_word(999_999, 12),
            heap_word,
        ];
        assert!(has_packed_shift(&table));
        strip_table_words_shifts(&mut table);
        assert!(!has_packed_shift(&table));
        assert_eq!(table, vec![123, 456, 789, 999_999, heap_word]);
        assert_eq!(table[3] & PACKED_SLOT_MASK, 999_999);

        // A table containing only shift-0 slots and BYTES_IN_HEAP words reports no packed shifts.
        assert!(!has_packed_shift(&[0, 123, 999_999, heap_word]));
    }
}

const DEFAULT_OMM_ALPHA_CUTOFF: f32 = 0.1;

fn omm_alpha_channel_for_fmt(dxgi_fmt: u32) -> u32 {
    use windows::Win32::Graphics::Dxgi::Common::*;
    if matches!(
        DXGI_FORMAT(dxgi_fmt as i32),
        DXGI_FORMAT_R8_TYPELESS
            | DXGI_FORMAT_R8_UNORM
            | DXGI_FORMAT_R8_SNORM
            | DXGI_FORMAT_R16_UNORM
            | DXGI_FORMAT_R16_SNORM
            | DXGI_FORMAT_BC4_TYPELESS
            | DXGI_FORMAT_BC4_UNORM
            | DXGI_FORMAT_BC4_SNORM
    ) {
        0
    } else {
        3
    }
}

struct OmmAlphaTex {
    srv_heap: ID3D12DescriptorHeap,
    alpha_srv: D3D12_GPU_DESCRIPTOR_HANDLE,
    slot_check: Option<(std::sync::Weak<Vec<std::sync::Mutex<Option<ID3D12Resource>>>>, u32, usize)>,
    alpha_host_tex: Option<std::sync::Arc<crate::resource::HostTexture>>,
    alpha_res: ID3D12Resource,
    alpha_key: u64,
    alpha_fmt: u32,
    alpha_w: u64,
    alpha_h: u32,
}

#[derive(Clone, Copy)]
enum AlphaProbeFail {
    NoHandle,
    NoView,
    NotTex,
    Unresident,
    Unready,
    SrvDesc { fmt: u32, w: u64, h: u32, mips: u16 },
    Small { fmt: u32, w: u64, h: u32, mips: u16 },
    Classify { fmt: u32, w: u64, h: u32, mips: u16 },
}

fn bake_record_range(constants: &[u32]) -> Option<(u32, u32)> {
    const RANGE_AT: usize = 0x78 / 4;
    const MOST_RECORDS: u32 = 256;
    match constants.get(RANGE_AT..RANGE_AT + 2) {
        Some(&[first, end]) if end > first && end - first <= MOST_RECORDS => Some((first, end)),
        _ => None,
    }
}

struct OmmGeomBuf {
    title_va: u64,
    len_bytes: u64,
    dxgi_fmt: u32,
    stride: u32,
    is_raw: bool,
    host_va: u64,
    shadow: std::sync::Arc<crate::shadow::Shadow>,
}

// Per-thread direct-mapped signature cache for repeat identical OMM draws,
// plus flag indicating `probe_alpha_slot` hit an unresident/evicted PS texture.
thread_local! {
    static OMM_SEEN: std::cell::RefCell<Box<[(u64, u32)]>> =
        std::cell::RefCell::new(vec![(0u64, 0u32); 1 << 14].into_boxed_slice());
    static OMM_SAW_UNRESIDENT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Counts an OMM draw try toward per-pipeline give-up only if no source was
/// registered and no bound PS texture was unresident/evicted; when waiting on
/// unresident textures, clears the `OMM_SEEN` entry so subsequent frames retry immediately.
struct OmmTryGuard<'a> {
    tries: &'a std::sync::atomic::AtomicU32,
    regs: &'a std::sync::atomic::AtomicU32,
    regs_before: u32,
    sig: u64,
}

impl Drop for OmmTryGuard<'_> {
    fn drop(&mut self) {
        if self.regs.load(Ordering::Relaxed) == self.regs_before {
            if OMM_SAW_UNRESIDENT.get() {
                OMM_SEEN.with(|t| {
                    let mut t = t.borrow_mut();
                    let e = &mut t[(self.sig as usize) & ((1 << 14) - 1)];
                    if e.0 == self.sig {
                        *e = (0, 0);
                    }
                });
            } else {
                self.tries.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

fn plausible_uv_buf(dxgi_fmt: u32, stride: u32, len_bytes: u64, strict_two_comp: bool) -> bool {
    let fmt_ok = if strict_two_comp {
        crate::pipeline::host::is_two_comp_uv(dxgi_fmt)
    } else {
        crate::pipeline::host::omm_uv_format(dxgi_fmt).is_some()
    };
    fmt_ok
        && (4..=32).contains(&stride)
        && stride.is_multiple_of(4)
        && len_bytes >= 3 * u64::from(stride)
        && len_bytes != u64::from(stride)
        && len_bytes <= crate::rt_omm_bake::MAX_SPAN_BYTES
}

fn plausible_pos_buf(
    pos_va: u64,
    pos_len: u64,
    pos_stride: u32,
    pos_is_raw: bool,
    uv_va: u64,
    uv_len: u64,
    uv_stride: u32,
) -> bool {
    let pos_ok = if pos_is_raw {
        pos_len >= 96 && uv_stride > 0 && uv_len / u64::from(uv_stride) >= pos_len / 64
    } else {
        pos_stride.is_multiple_of(4)
            && (8..=64).contains(&pos_stride)
            && pos_len >= 3 * u64::from(pos_stride)
            && uv_stride > 0
            && uv_len / u64::from(uv_stride) >= pos_len / u64::from(pos_stride)
    };
    pos_va != uv_va && pos_len <= crate::rt_omm_bake::MAX_SPAN_BYTES && pos_ok
}

impl State {
    /// Whether the card writes the ray materials whose view lies `dwords` into
    /// the first table, or may (they have no copy yet).
    fn rt_records_gpu_written(&self, dwords: u32) -> bool {
        let Some(&Root::Table(table)) = self.compute.first() else { return false };
        crate::descriptor::view(table.wrapping_add(u64::from(dwords) * 4))
            .and_then(|view| crate::descriptor::host::buffer_range(&view))
            .is_some_and(|(at, _)| {
                crate::shadow::find(at, crate::rt_omm_bake::RT_MATERIAL_RECORD_STRIDE as u64)
                    .is_none_or(|records| records.owned())
            })
    }

    fn capture_omm_for_draw(&mut self, base_vertex: u32) {
        if !crate::rt_omm_bake::active() {
            return;
        }
        static HOOK_ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let enabled = *HOOK_ON.get_or_init(|| {
            std::env::var_os("LARP_RT_OMM_HOOK")
                .is_none_or(|v| v != "0")
        });
        if !enabled || self.pipeline == 0 {
            return;
        }
        let Some(has_omm) = self.ensure_cached_pipeline().map(|p| p.omm_hook.is_some()) else {
            return;
        };
        // Fast-exit with zero Arc clones / RwLock reads for the ~99% of draws
        // whose pipeline has no alpha-test OMM hook (unless a quad mask variant
        // could introduce one).
        if !has_omm && self.quad_mask.is_none() {
            return;
        }
        let p = self.cached_pipeline.as_ref().unwrap().1.clone();
        let variant = if self.quad_mask.is_some() { self.quad_pipeline(&p) } else { None };
        let p = variant.unwrap_or(p);
        self.capture_omm_source(&p, base_vertex);
    }

    fn find_draw_shadow(&self, title_va: u64, len: u64) -> Option<std::sync::Arc<crate::shadow::Shadow>> {
        self.input_copies
            .iter()
            .find(|c| !c.0 && c.2 == title_va && c.3 == len)
            .map(|c| c.1.clone())
            .or_else(|| crate::shadow::find(title_va, len))
    }

    fn capture_omm_source(&self, p: &std::sync::Arc<HostPipeline>, base_vertex: u32) {
        let Some(binding) = p.omm_hook.as_ref() else {
            return;
        };
        let frame = crate::frame::current() as u32;
        // Of the lighting's lists, two at a time: what is found is told in their order.
        let in_line = crate::list::sources_in_line();
        // Per-pipeline give-up after futile capture attempts with 0 registrations.
        let looks = sources::looks(&**p, frame);
        let taken = |sig: u64, found: sources::Found| {
            crate::list::source_taken(sources::Taken { counts: p.clone(), sig, frame, found });
        };
        if in_line {
            match looks {
                sources::Looks::Rests => return,
                sources::Looks::GivesUp => return taken(0, sources::Found::GaveUp),
                sources::Looks::Yes | sources::Looks::Again => {}
            }
        } else if !sources::may_look(&**p, frame) {
            return;
        }
        #[inline]
        fn mix_u64(h: &mut u64, v: u64) {
            *h ^= v;
            *h = h.wrapping_mul(0x1000_0000_01B3);
        }
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        mix_u64(&mut h, p.pso.as_raw() as usize as u64);
        mix_u64(&mut h, u64::from(base_vertex));
        for (s, v) in self.vertex.iter().enumerate() {
            if p.slots & (1 << s) != 0 {
                mix_u64(&mut h, v.address);
            }
        }
        let roots = self.roots_ref(false);
        for &s in &binding.geom_root_srvs {
            if let Some(Root::View(va, _)) = roots.get(usize::from(s)) {
                mix_u64(&mut h, *va);
            }
        }
        for ts in binding.geom_tables.iter().chain(&binding.ps_tables) {
            if let Some(Root::Table(t)) = roots.get(usize::from(ts.root_param)) {
                mix_u64(&mut h, *t);
            }
        }
        if binding.geom_bindless || binding.ps_bindless {
            for r in roots {
                if let Root::Constants(c) = r {
                    for &w in c.iter().take(32) {
                        mix_u64(&mut h, u64::from(w));
                    }
                }
            }
        }
        let sig = h | 1;
        let skip = if in_line {
            // (One that begins to look again is asked when it is told.)
            crate::list::source_seen(sig, frame, looks == sources::Looks::Again)
        } else {
            OMM_SEEN.with(|t| {
                let mut t = t.borrow_mut();
                let e = &mut t[sources::place(sig)];
                let hit = sources::is_seen(*e, sig, frame);
                if !hit {
                    *e = (sig, frame);
                }
                hit
            })
        };
        if skip {
            return;
        }
        static SEEN: AtomicU64 = AtomicU64::new(0);
        let n = SEEN.fetch_add(1, Ordering::Relaxed);
        if n < 4 {
            let iv: Vec<(u32, u32, u32)> = p.inputs.iter().map(|i| (i.slot, i.offset, i.format)).collect();
            tracing::info!(
                draw = n,
                mesh = p.mesh,
                ia_uv = ?binding.ia_uv,
                ps_tables = ?binding.ps_tables,
                ps_bindless = binding.ps_bindless,
                geom_tables = ?binding.geom_tables,
                geom_root_srvs = ?binding.geom_root_srvs,
                geom_bindless = binding.geom_bindless,
                inputs = ?iv,
                "LARP_RT_OMM_HOOK: draw"
            );
        }
        if p.mesh {
            static MESH_PSO_COUNT: std::sync::atomic::AtomicUsize =
                std::sync::atomic::AtomicUsize::new(0);
            if MESH_PSO_COUNT.load(Ordering::Relaxed) < 12 {
                static MESH_PSO_SEEN: std::sync::Mutex<Option<std::collections::HashSet<usize>>> =
                    std::sync::Mutex::new(None);
                let pso_key = p.pso.as_raw() as usize;
                let mut guard = MESH_PSO_SEEN.lock().unwrap_or_else(|e| e.into_inner());
                let seen = guard.get_or_insert_with(std::collections::HashSet::new);
                if seen.len() < 12 && seen.insert(pso_key) {
                    MESH_PSO_COUNT.store(seen.len(), Ordering::Relaxed);
                    drop(guard);
                    let ms_hash = p
                        .stages
                        .iter()
                        .find(|s| s.translated().host.stage == larp_shader::HwStage::Ms)
                        .map(|s| s.shader.hash.as_str())
                        .unwrap_or("none");
                    let ps_hash = p
                        .stages
                        .iter()
                        .find(|s| s.translated().host.stage == larp_shader::HwStage::Ps)
                        .map(|s| s.shader.hash.as_str())
                        .unwrap_or("none");
                    tracing::info!(
                        ms_hash,
                        ps_hash,
                        geom_tables = ?binding.geom_tables,
                        geom_root_srvs = ?binding.geom_root_srvs,
                        geom_bindless = binding.geom_bindless,
                        ps_tables_len = binding.ps_tables.len(),
                        ps_bindless = binding.ps_bindless,
                        stream_hdrs = binding.geom_meta.as_ref().map_or(0, |m| m.stream_headers.len()),
                        skinned = binding.geom_meta.as_ref().map_or(0, |m| m.skinned_positions.len()),
                        ps_kill_tables = binding.ps_meta.as_ref().map_or(0, |m| m.kill_table_textures.len()),
                        ps_heap_srcs = binding.ps_meta.as_ref().map_or(0, |m| m.heap_slot_sources.len()),
                        "LARP_RT_OMM_HOOK: mesh pipeline draw"
                    );
                }
            }
        }
        let bound = self
            .heaps
            .iter()
            .filter(|&&h| h != 0)
            .map(|&h| crate::descriptor::heap(h as This))
            .find(|h| !h.samplers())
            .and_then(|heap| Some((heap, heap.host()?)));
        let Some((heap, host)) = bound else {
            if in_line {
                taken(sig, sources::Found::Nothing);
            }
            return;
        };
        OMM_SAW_UNRESIDENT.set(false);
        let mut tells = sources::Teller { regs: &p.omm_regs, later: in_line.then(Vec::new) };
        if in_line {
            self.look_for_sources(p, binding, base_vertex, heap, host, &mut tells);
            return taken(sig, sources::Found::Steps(tells.later.unwrap_or_default(), OMM_SAW_UNRESIDENT.get()));
        }
        let _omm_try = OmmTryGuard {
            tries: &p.omm_tries,
            regs: &p.omm_regs,
            regs_before: p.omm_regs.load(Ordering::Relaxed),
            sig,
        };
        self.look_for_sources(p, binding, base_vertex, heap, host, &mut tells);
    }

    /// Looks where the opacity of the draw's mesh comes from; `tells` has what is found.
    fn look_for_sources(
        &self,
        p: &HostPipeline,
        binding: &crate::pipeline::host::OmmHookBinding,
        base_vertex: u32,
        heap: &crate::descriptor::Heap,
        host: &crate::descriptor::host::HostHeap,
        tells: &mut sources::Teller,
    ) {
        if let Some(ia) = binding.ia_uv {
            if ia.uv_format == larp_shader::emit::omm_bake::UvFormat::I16Snorm2 as u32 {
                // IA vertex buffers do not carry a stream-header `vb[124]` quantization scale;
                // skip OMM registration rather than baking with an unverified scale.
                return;
            }
            if crate::rt_omm_bake::omm_diag() {
                for v in &self.vertex {
                    if v.address != 0 && v.size > 0 {
                        crate::rt_omm_bake::note_observed_draw_buffer(
                            v.address,
                            u64::from(v.size),
                            0,
                            v.stride,
                            false,
                        );
                    }
                }
            }
            let uv_slot = ia.uv_slot as usize;
            let Some(&vv) = self.vertex.get(uv_slot) else { return };
            if vv.address == 0 || vv.stride == 0 || vv.size == 0 {
                return;
            }
            let Some(uv_shadow) = self.find_draw_shadow(vv.address, u64::from(vv.size)) else {
                return;
            };
            let uv_total_bytes = u64::from(vv.size).min(uv_shadow.left(vv.address));
            let Some(base_uv_delta) = u64::from(base_vertex).checked_mul(u64::from(vv.stride)) else {
                return;
            };
            let Some(shifted_uv_bytes) = uv_total_bytes.checked_sub(base_uv_delta) else {
                return;
            };
            if shifted_uv_bytes < u64::from(vv.stride) {
                return;
            }
            let uv_host_va = uv_shadow.gpu(vv.address);
            let Some(shifted_uv_va) = uv_host_va.checked_add(base_uv_delta) else {
                return;
            };
            let Some(alpha) = self.resolve_ps_alpha_texture(p, binding, heap, host) else {
                return;
            };
            let pos_v = self.vertex.first().copied().unwrap_or_default();
            let join_key = if pos_v.address != 0 { pos_v.address } else { vv.address };
            let pos_stride = pos_v.stride.max(vv.stride);
            let pos_span = u64::from(if pos_v.size != 0 { pos_v.size } else { vv.size });
            let base_join_delta = u64::from(base_vertex) * u64::from(pos_stride);
            let uv_quant_scale = 1.0f32;
            let uv_xform = [1.0f32, 1.0, 0.0, 0.0];
            let alpha_channel = omm_alpha_channel_for_fmt(alpha.alpha_fmt);
            let flags = 0u32;
            let cutoff = DEFAULT_OMM_ALPHA_CUTOFF;
            let generation = (alpha.alpha_key
                ^ shifted_uv_va
                ^ (u64::from(vv.stride) << 32)
                ^ u64::from(ia.uv_offset)
                ^ (u64::from(ia.uv_format) << 48)
                ^ (u64::from(alpha_channel) << 56)
                ^ (u64::from(flags) << 60)
                ^ u64::from(cutoff.to_bits()))
                .max(1);
            let shifted_key = join_key.saturating_add(base_join_delta);
            if tells.there(shifted_key, generation) {
                return;
            }
            let shifted_uv_refresh = vv
                .address
                .checked_add(base_uv_delta)
                .map(|va| (std::sync::Arc::downgrade(&uv_shadow), va));
            let unshifted_uv_refresh = Some((std::sync::Arc::downgrade(&uv_shadow), vv.address));
            let alpha_weak = alpha.alpha_host_tex.as_ref().map(std::sync::Arc::downgrade);
            let alpha_keep = if alpha.alpha_host_tex.is_none() {
                vec![alpha.alpha_res]
            } else {
                Vec::new()
            };
            let source = crate::rt_omm_bake::AlphaSource {
                uv_gpu_va: shifted_uv_va,
                uv_buf_bytes: shifted_uv_bytes,
                uv_stride: vv.stride,
                uv_offset: ia.uv_offset,
                uv_format: ia.uv_format,
                srv_heap: alpha.srv_heap,
                alpha_srv: alpha.alpha_srv,
                cutoff,
                alpha_channel,
                flags,
                level: larp_shader::emit::omm_bake::configured_level(),
                format: larp_shader::emit::omm_bake::configured_format(),
                uv_quant_scale,
                uv_xform,
                generation,
                source_kind: crate::rt_omm_bake::SourceKind::Ia,
                slot_check: alpha.slot_check,
                uv_refresh: shifted_uv_refresh,
                alpha_host_tex: alpha_weak,
                keep: alpha_keep,
            };
            static REG: AtomicU64 = AtomicU64::new(0);
            if REG.fetch_add(1, Ordering::Relaxed) < 16 {
                tracing::info!(
                    kind = "ia",
                    key = format_args!("{shifted_key:#x}"),
                    uv_va = format_args!("{:#x}", source.uv_gpu_va),
                    uv_bytes = source.uv_buf_bytes,
                    stride = source.uv_stride,
                    offset = source.uv_offset,
                    uv_fmt = source.uv_format,
                    base = base_vertex,
                    "LARP_RT_OMM_HOOK: source registered"
                );
            }
            if base_vertex > 0 {
                let unshifted = crate::rt_omm_bake::AlphaSource {
                    uv_gpu_va: uv_host_va,
                    uv_buf_bytes: uv_total_bytes,
                    uv_refresh: unshifted_uv_refresh,
                    ..source.clone()
                };
                tells.tell(join_key, pos_span, pos_stride, unshifted);
            }
            let shifted_span = pos_span.saturating_sub(base_join_delta);
            tells.tell(shifted_key, shifted_span, pos_stride, source.clone());
            for extra in self.vertex.iter().skip(1) {
                if extra.address != 0 && extra.address != join_key && extra.size > 0 {
                    let extra_delta = u64::from(base_vertex) * u64::from(extra.stride);
                    tells.tell(
                        extra.address.saturating_add(extra_delta),
                        u64::from(extra.size).saturating_sub(extra_delta),
                        extra.stride,
                        source.clone(),
                    );
                }
            }
            return;
        }

        self.capture_mesh_omm_source(p, binding, heap, host, tells);
    }

    /// Classifies an alpha texture candidate from resource flags and DXGI format:
    /// `None` rejects render-target/UAV/depth-stencil surfaces and formats with no alpha channel
    /// (except single-channel `R8`/`BC4`/`R16_UNORM` masks); `Some(false)` demotes HDR/packed-alpha
    /// and single-channel masks to fallback; `Some(true)` is a preferred BC1/BC2/BC3/BC7/RGBA8/BGRA8 texture.
    fn classify_omm_alpha_tex(
        flags: D3D12_RESOURCE_FLAGS,
        fmt: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
    ) -> Option<bool> {
        use windows::Win32::Graphics::Dxgi::Common::*;
        if (flags.0
            & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET.0
                | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0
                | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL.0
                | D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE.0))
            != 0
        {
            return None;
        }
        if matches!(
            fmt,
            DXGI_FORMAT_BC1_TYPELESS
                | DXGI_FORMAT_BC1_UNORM
                | DXGI_FORMAT_BC1_UNORM_SRGB
                | DXGI_FORMAT_BC2_TYPELESS
                | DXGI_FORMAT_BC2_UNORM
                | DXGI_FORMAT_BC2_UNORM_SRGB
                | DXGI_FORMAT_BC3_TYPELESS
                | DXGI_FORMAT_BC3_UNORM
                | DXGI_FORMAT_BC3_UNORM_SRGB
                | DXGI_FORMAT_BC7_TYPELESS
                | DXGI_FORMAT_BC7_UNORM
                | DXGI_FORMAT_BC7_UNORM_SRGB
                | DXGI_FORMAT_R8G8B8A8_TYPELESS
                | DXGI_FORMAT_R8G8B8A8_UNORM
                | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB
                | DXGI_FORMAT_R8G8B8A8_SNORM
                | DXGI_FORMAT_B8G8R8A8_TYPELESS
                | DXGI_FORMAT_B8G8R8A8_UNORM
                | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB
        ) {
            return Some(true);
        }
        if matches!(
            fmt,
            DXGI_FORMAT_A8_UNORM
                | DXGI_FORMAT_R10G10B10A2_TYPELESS
                | DXGI_FORMAT_R10G10B10A2_UNORM
                | DXGI_FORMAT_B5G5R5A1_UNORM
                | DXGI_FORMAT_B4G4R4A4_UNORM
                | DXGI_FORMAT_R16G16B16A16_TYPELESS
                | DXGI_FORMAT_R16G16B16A16_FLOAT
                | DXGI_FORMAT_R16G16B16A16_UNORM
                | DXGI_FORMAT_R16G16B16A16_SNORM
                | DXGI_FORMAT_R32G32B32A32_TYPELESS
                | DXGI_FORMAT_R32G32B32A32_FLOAT
                | DXGI_FORMAT_R8_TYPELESS
                | DXGI_FORMAT_R8_UNORM
                | DXGI_FORMAT_R8_SNORM
                | DXGI_FORMAT_R16_UNORM
                | DXGI_FORMAT_R16_SNORM
                | DXGI_FORMAT_BC4_TYPELESS
                | DXGI_FORMAT_BC4_UNORM
                | DXGI_FORMAT_BC4_SNORM
        ) {
            return Some(false);
        }
        None
    }

    fn classify_omm_alpha_desc(desc: &D3D12_RESOURCE_DESC) -> Option<bool> {
        use windows::Win32::Graphics::Dxgi::Common::*;
        let mut preferred = Self::classify_omm_alpha_tex(desc.Flags, desc.Format)?;
        // Reject large non-power-of-two textures (e.g. 5808x5808 = 44 * 132 VT physical page caches),
        // which cannot be sampled with raw mesh UVs without page-table indirection.
        let is_npot_large = (desc.Width >= 2048 || desc.Height >= 2048)
            && (!desc.Width.is_power_of_two() || !desc.Height.is_power_of_two());
        if is_npot_large {
            return None;
        }
        let is_bc = matches!(
            desc.Format,
            DXGI_FORMAT_BC1_TYPELESS
                | DXGI_FORMAT_BC1_UNORM
                | DXGI_FORMAT_BC1_UNORM_SRGB
                | DXGI_FORMAT_BC2_TYPELESS
                | DXGI_FORMAT_BC2_UNORM
                | DXGI_FORMAT_BC2_UNORM_SRGB
                | DXGI_FORMAT_BC3_TYPELESS
                | DXGI_FORMAT_BC3_UNORM
                | DXGI_FORMAT_BC3_UNORM_SRGB
                | DXGI_FORMAT_BC4_TYPELESS
                | DXGI_FORMAT_BC4_UNORM
                | DXGI_FORMAT_BC4_SNORM
                | DXGI_FORMAT_BC5_TYPELESS
                | DXGI_FORMAT_BC5_UNORM
                | DXGI_FORMAT_BC5_SNORM
                | DXGI_FORMAT_BC6H_TYPELESS
                | DXGI_FORMAT_BC6H_UF16
                | DXGI_FORMAT_BC6H_SF16
                | DXGI_FORMAT_BC7_TYPELESS
                | DXGI_FORMAT_BC7_UNORM
                | DXGI_FORMAT_BC7_UNORM_SRGB
        );
        if desc.MipLevels <= 1 && !is_bc {
            let is_16_9 = desc.Width >= 16
                && desc.Height >= 9
                && desc.Width.saturating_mul(9) == u64::from(desc.Height).saturating_mul(16);
            if is_16_9 {
                return None;
            }
            preferred = false;
        }
        Some(preferred)
    }

    fn probe_alpha_slot(
        host: &crate::descriptor::host::HostHeap,
        title_slot: u32,
        table_handle: Option<u64>,
        heap: &crate::descriptor::Heap,
    ) -> Option<(OmmAlphaTex, bool)> {
        Self::probe_alpha_slot_checked(host, title_slot, table_handle, heap).ok()
    }

    fn probe_alpha_slot_checked(
        host: &crate::descriptor::host::HostHeap,
        title_slot: u32,
        table_handle: Option<u64>,
        heap: &crate::descriptor::Heap,
    ) -> Result<(OmmAlphaTex, bool), AlphaProbeFail> {
        let handle = match table_handle {
            Some(h) => h,
            None => heap.handle(title_slot).ok_or(AlphaProbeFail::NoHandle)?,
        };
        let view = crate::descriptor::view(handle).ok_or(AlphaProbeFail::NoView)?;
        if !crate::descriptor::host::is_texture_view(&view) || matches!(view, View::Shader(0, _)) {
            return Err(AlphaProbeFail::NotTex);
        }
        let placed = crate::descriptor::host::placed_texture(&view);
        let alpha_host_tex = match placed.as_ref().or(Some(&view)) {
            Some(&View::Shader(resource, _)) if resource != 0 => crate::resource::made_copy(resource as This),
            _ => None,
        };
        let kept = host.kept_in(title_slot);
        let alpha_res = match (&alpha_host_tex, &kept) {
            (Some(ht), Some(k)) if k.as_raw() == ht.texture.as_raw() => k.clone(),
            (Some(ht), _) => ht.texture.clone(),
            (None, Some(k)) if crate::texevents::takes(&view) => {
                if crate::texevents::peek_ready_mip0(&view) != Some(true) {
                    OMM_SAW_UNRESIDENT.set(true);
                    return Err(AlphaProbeFail::Unready);
                }
                k.clone()
            }
            (None, _) => {
                OMM_SAW_UNRESIDENT.set(true);
                return Err(AlphaProbeFail::Unresident);
            }
        };
        // SAFETY: live COM `ID3D12Resource` pinned by `alpha_res`.
        let desc = unsafe { alpha_res.GetDesc() };
        if crate::rt_omm_bake::validate_texture2d_srv_desc(&desc).is_none() {
            return Err(AlphaProbeFail::SrvDesc {
                fmt: desc.Format.0 as u32,
                w: desc.Width,
                h: desc.Height,
                mips: desc.MipLevels,
            });
        }
        if desc.Width < 2 || desc.Height < 2 {
            return Err(AlphaProbeFail::Small {
                fmt: desc.Format.0 as u32,
                w: desc.Width,
                h: desc.Height,
                mips: desc.MipLevels,
            });
        }
        let Some(preferred) = Self::classify_omm_alpha_desc(&desc) else {
            return Err(AlphaProbeFail::Classify {
                fmt: desc.Format.0 as u32,
                w: desc.Width,
                h: desc.Height,
                mips: desc.MipLevels,
            });
        };
        let alpha_raw = alpha_res.as_raw() as usize;
        let matches_kept = kept.is_some_and(|r| r.as_raw() as usize == alpha_raw);
        let (alpha_srv, slot_check, alpha_key) = if matches_kept {
            let srv = host.gpu_handle(title_slot);
            (
                srv,
                Some((host.kept_table(), title_slot, alpha_raw)),
                srv.ptr ^ (alpha_raw as u64).rotate_left(13),
            )
        } else {
            (
                D3D12_GPU_DESCRIPTOR_HANDLE::default(),
                None,
                (alpha_raw as u64).rotate_left(13) ^ u64::from(title_slot),
            )
        };
        let srv_heap = host.heap.clone().ok_or(AlphaProbeFail::NoHandle)?;
        let tex = OmmAlphaTex {
            srv_heap,
            alpha_srv,
            slot_check,
            alpha_host_tex,
            alpha_res,
            alpha_key,
            alpha_fmt: desc.Format.0 as u32,
            alpha_w: desc.Width,
            alpha_h: desc.Height,
        };
        Ok((tex, preferred))
    }

    fn resolve_ps_alpha_texture(
        &self,
        p: &HostPipeline,
        binding: &crate::pipeline::host::OmmHookBinding,
        heap: &crate::descriptor::Heap,
        host: &crate::descriptor::host::HostHeap,
    ) -> Option<OmmAlphaTex> {
        let mut fallback: Option<OmmAlphaTex> = None;
        if let Some(tex) = self.resolve_ps_alpha_kill_tables(binding, heap, host, &mut fallback) {
            return Some(tex);
        }
        if let Some(tex) = self.resolve_ps_alpha_from_meta(binding, heap, host, &mut fallback) {
            return Some(tex);
        }
        let ps_meta = binding.ps_meta.as_ref()?;
        let has_kill_srv_hints = ps_meta
            .kill_srv_tables
            .iter()
            .any(|h| h.feeds_kill && !h.field_byte_offsets.is_empty() && h.stride >= 4);
        if has_kill_srv_hints
            && let Some(ps) = p
                .stages
                .iter()
                .find(|s| s.translated().host.stage == larp_shader::HwStage::Ps)
        {
            let ps_t = ps.translated();
            let mut words: Vec<u32> = Vec::new();
            for u in &ps_t.used {
                if u.root == RootType::Constants {
                    if let Some(Root::Constants(c)) = self.roots_ref(false).get(usize::from(u.slot)) {
                        words.extend(c.iter().copied());
                    }
                } else if u.root == RootType::Table
                    && u.kind == ResourceType::Cbv
                    && words.len() < 64
                    && let Some(&Root::Table(table_va)) = self.roots_ref(false).get(usize::from(u.slot))
                    && let Some(View::Constant(addr, size)) =
                        crate::descriptor::view(table_va + u64::from(u.table_offset_dwords) * 4)
                {
                    let mut bytes = [0u8; 256];
                    let n = (usize::try_from(size).unwrap_or(256).min(bytes.len())) & !3;
                    if n > 0 && Self::read_omm_bytes(addr, &mut bytes[..n]) {
                        words.extend(
                            bytes[..n]
                                .chunks_exact(4)
                                .map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]])),
                        );
                    }
                }
            }
            if let Some(tex) =
                self.resolve_ps_alpha_from_srv_tables(binding, &words, heap, host, &mut fallback)
            {
                return Some(tex);
            }
        }
        fallback
    }

    fn capture_mesh_omm_source(
        &self,
        p: &HostPipeline,
        binding: &crate::pipeline::host::OmmHookBinding,
        heap: &crate::descriptor::Heap,
        host: &crate::descriptor::host::HostHeap,
        tells: &mut sources::Teller,
    ) {
        if self.capture_stream_header_omm_source(p, binding, heap, host, tells) {
            return;
        }
        let mut candidates: Vec<OmmGeomBuf> = Vec::new();
        let push_cand = |cands: &mut Vec<OmmGeomBuf>, cand: OmmGeomBuf| {
            if cand.title_va == 0 || cand.len_bytes == 0 {
                return;
            }
            if let Some(cur) = cands.iter_mut().find(|c| c.title_va == cand.title_va) {
                if cur.stride == 0 && cand.stride > 0 {
                    cur.stride = cand.stride;
                    cur.is_raw = cand.is_raw;
                }
                if cur.dxgi_fmt == 0 && cand.dxgi_fmt > 0 {
                    cur.dxgi_fmt = cand.dxgi_fmt;
                }
                if cand.len_bytes > cur.len_bytes {
                    cur.len_bytes = cand.len_bytes;
                    cur.host_va = cand.host_va;
                    cur.shadow = cand.shadow;
                }
                return;
            }
            cands.push(cand);
        };
        if !binding.is_mesh && p.slots != 0 {
            for (slot, vv) in self.vertex.iter().enumerate() {
                if (p.slots & (1u32 << slot)) == 0 {
                    continue;
                }
                if vv.address != 0
                    && vv.size > 0
                    && let Some(shadow) = self.find_draw_shadow(vv.address, u64::from(vv.size))
                {
                    push_cand(
                        &mut candidates,
                        OmmGeomBuf {
                            title_va: vv.address,
                            len_bytes: u64::from(vv.size).min(shadow.left(vv.address)),
                            dxgi_fmt: 0,
                            stride: vv.stride,
                            is_raw: false,
                            host_va: shadow.gpu(vv.address),
                            shadow,
                        },
                    );
                }
            }
        }
        for &slot in &binding.geom_root_srvs {
            let Some(&Root::View(title_va, _)) = self.roots_ref(false).get(usize::from(slot)) else {
                continue;
            };
            let Some(shadow) = crate::shadow::find(title_va, 1) else { continue };
            push_cand(
                &mut candidates,
                OmmGeomBuf {
                    title_va,
                    len_bytes: shadow.left(title_va),
                    dxgi_fmt: 39,
                    stride: 4,
                    is_raw: true,
                    host_va: shadow.gpu(title_va),
                    shadow,
                },
            );
        }
        for ts in &binding.geom_tables {
            let Some(&Root::Table(table_va)) = self.roots_ref(false).get(usize::from(ts.root_param)) else {
                continue;
            };
            let handle = table_va + u64::from(ts.table_offset) * 32;
            let Some(view) = crate::descriptor::view(handle) else { continue };
            let Some((title_va, len, dxgi_fmt, view_stride, is_raw)) = inspect_buffer_view(&view) else {
                continue;
            };
            let Some(shadow) = crate::shadow::find(title_va, len.max(1)) else { continue };
            push_cand(
                &mut candidates,
                OmmGeomBuf {
                    title_va,
                    len_bytes: len.min(shadow.left(title_va)),
                    dxgi_fmt,
                    stride: if view_stride > 0 { view_stride } else { ts.stride },
                    is_raw,
                    host_va: shadow.gpu(title_va),
                    shadow,
                },
            );
        }
        if binding.geom_bindless
            && let Some(gs) = p
                .stages
                .iter()
                .find(|s| s.translated().host.stage == larp_shader::HwStage::Ms)
                .or_else(|| p.stages.iter().find(|s| s.translated().host.stage == larp_shader::HwStage::Vs))
        {
            let gt = gs.translated();
            for riv in &gt.host.root_indexed_views {
                let Some(&Root::Table(table_va)) = self.roots_ref(false).get(usize::from(riv.table_slot)) else {
                    continue;
                };
                let constant = self.user_value(false, riv.constant_slot, RootType::Constants, riv.constant_dword);
                let table_offset = riv.byte_offset.wrapping_add(constant << riv.shift) / 32;
                let handle = table_va + u64::from(table_offset) * 32;
                if let Some(view) = crate::descriptor::view(handle)
                    && let Some((title_va, len, dxgi_fmt, view_stride, is_raw)) = inspect_buffer_view(&view)
                    && let Some(shadow) = crate::shadow::find(title_va, len.max(1))
                {
                    push_cand(
                        &mut candidates,
                        OmmGeomBuf {
                            title_va,
                            len_bytes: len.min(shadow.left(title_va)),
                            dxgi_fmt,
                            stride: view_stride,
                            is_raw,
                            host_va: shadow.gpu(title_va),
                            shadow,
                        },
                    );
                }
            }
            let max_slots = host.count();
            let mut seen: Vec<u32> = Vec::new();
            for r in self.roots_ref(false) {
                let Root::Constants(c) = r else { continue };
                for &w in c {
                    if w == 0 || w >= max_slots || seen.contains(&w) {
                        continue;
                    }
                    seen.push(w);
                    if seen.len() > 24 {
                        break;
                    }
                    if let Some(handle) = heap.handle(w)
                        && let Some(view) = crate::descriptor::view(handle)
                        && let Some((title_va, len, dxgi_fmt, view_stride, is_raw)) = inspect_buffer_view(&view)
                        && let Some(shadow) = crate::shadow::find(title_va, len.max(1))
                    {
                        push_cand(
                            &mut candidates,
                            OmmGeomBuf {
                                title_va,
                                len_bytes: len.min(shadow.left(title_va)),
                                dxgi_fmt,
                                stride: view_stride,
                                is_raw,
                                host_va: shadow.gpu(title_va),
                                shadow,
                            },
                        );
                    }
                }
            }
        }
        if candidates.is_empty() {
            return;
        }
        static MESH_SEEN: AtomicU64 = AtomicU64::new(0);
        if MESH_SEEN.fetch_add(1, Ordering::Relaxed) < 8 {
            let summary: Vec<String> = candidates
                .iter()
                .take(6)
                .map(|c| {
                    format!(
                        "{:#x}+{} fmt={} stride={} raw={}",
                        c.title_va, c.len_bytes, c.dxgi_fmt, c.stride, c.is_raw
                    )
                })
                .collect();
            tracing::info!(
                mesh = binding.is_mesh,
                bufs = ?summary,
                "LARP_RT_OMM_HOOK: mesh/vertexless geometry candidates"
            );
        }
        if binding.is_mesh {
            static MESH_CAND_SEEN: AtomicU64 = AtomicU64::new(0);
            if MESH_CAND_SEEN.fetch_add(1, Ordering::Relaxed) < 8 {
                let summary: Vec<String> = candidates
                    .iter()
                    .take(6)
                    .map(|c| {
                        format!(
                            "{:#x}+{} fmt={} stride={} raw={}",
                            c.title_va, c.len_bytes, c.dxgi_fmt, c.stride, c.is_raw
                        )
                    })
                    .collect();
                tracing::info!(
                    bufs = ?summary,
                    "LARP_RT_OMM_HOOK: mesh geometry candidates"
                );
            }
        }

        // Plausibility-gated strict unambiguous 2-component UV search only.
        let uv_match = candidates
            .iter()
            .filter(|c| plausible_uv_buf(c.dxgi_fmt, c.stride, c.len_bytes, true))
            .find_map(|c| crate::pipeline::host::omm_uv_format(c.dxgi_fmt).map(|fmt| (c, fmt)));

        if crate::rt_omm_bake::omm_diag() {
            for c in &candidates {
                crate::rt_omm_bake::note_observed_draw_buffer(
                    c.title_va,
                    c.len_bytes,
                    c.dxgi_fmt,
                    if c.is_raw { 0 } else { c.stride },
                    binding.is_mesh,
                );
            }
        }

        let Some((uv_cand, uv_format)) = uv_match else {
            if binding.is_mesh {
                static MISSED_MESH_COUNT: std::sync::atomic::AtomicUsize =
                    std::sync::atomic::AtomicUsize::new(0);
                if MISSED_MESH_COUNT.load(Ordering::Relaxed) < 12 {
                    static MISSED_MESH: std::sync::Mutex<Option<std::collections::HashSet<usize>>> =
                        std::sync::Mutex::new(None);
                    let pso_key = p.pso.as_raw() as usize;
                    let mut guard = MISSED_MESH.lock().unwrap_or_else(|e| e.into_inner());
                    let seen = guard.get_or_insert_with(std::collections::HashSet::new);
                    if seen.len() < 12 && seen.insert(pso_key) {
                        MISSED_MESH_COUNT.store(seen.len(), Ordering::Relaxed);
                        drop(guard);
                        let ms_hash = p
                            .stages
                            .iter()
                            .find(|s| s.translated().host.stage == larp_shader::HwStage::Ms)
                            .map(|s| s.shader.hash.as_str())
                            .unwrap_or("none");
                        let summary: Vec<String> = candidates
                            .iter()
                            .take(6)
                            .map(|c| {
                                format!(
                                    "{:#x}+{} fmt={} stride={} raw={}",
                                    c.title_va, c.len_bytes, c.dxgi_fmt, c.stride, c.is_raw
                                )
                            })
                            .collect();
                        tracing::info!(
                            ms_hash,
                            geom_root_srvs = ?binding.geom_root_srvs,
                            geom_tables = ?binding.geom_tables,
                            stream_hdrs = binding.geom_meta.as_ref().map_or(0, |m| m.stream_headers.len()),
                            candidates = ?summary,
                            "LARP_RT_OMM_HOOK: missed mesh draw"
                        );
                    }
                }
            }
            return;
        };

        if uv_format == larp_shader::emit::omm_bake::UvFormat::I16Snorm2 as u32 {
            // Non-stream-header bindless/mesh buffers do not have a `vb[124]` quantization scale header.
            return;
        }
        let Some(alpha) = self.resolve_ps_alpha_texture(p, binding, heap, host) else {
            return;
        };
        let source_kind = if binding.is_mesh {
            crate::rt_omm_bake::SourceKind::Mesh
        } else {
            crate::rt_omm_bake::SourceKind::Bindless
        };
        let uv_quant_scale = 1.0f32;
        let uv_xform = [1.0f32, 1.0, 0.0, 0.0];
        let alpha_channel = omm_alpha_channel_for_fmt(alpha.alpha_fmt);
        let flags = 0u32;
        let cutoff = DEFAULT_OMM_ALPHA_CUTOFF;
        let generation = (alpha.alpha_key
            ^ uv_cand.host_va
            ^ (u64::from(uv_cand.stride) << 32)
            ^ (u64::from(uv_format) << 48)
            ^ (u64::from(alpha_channel) << 56)
            ^ (u64::from(flags) << 60)
            ^ u64::from(cutoff.to_bits()))
            .max(1);
        for pos in &candidates {
            if candidates.len() >= 2 && pos.title_va == uv_cand.title_va {
                continue;
            }
            if !plausible_pos_buf(
                pos.title_va,
                pos.len_bytes,
                pos.stride,
                pos.is_raw,
                uv_cand.title_va,
                uv_cand.len_bytes,
                uv_cand.stride,
            ) {
                continue;
            }
            if tells.there(pos.title_va, generation) {
                continue;
            }
            let pos_stride = if pos.is_raw { 0 } else { pos.stride };
            let src = crate::rt_omm_bake::AlphaSource {
                uv_gpu_va: uv_cand.host_va,
                uv_buf_bytes: uv_cand.len_bytes,
                uv_stride: uv_cand.stride,
                uv_offset: 0,
                uv_format,
                srv_heap: alpha.srv_heap.clone(),
                alpha_srv: alpha.alpha_srv,
                cutoff,
                alpha_channel,
                flags,
                level: larp_shader::emit::omm_bake::configured_level(),
                format: larp_shader::emit::omm_bake::configured_format(),
                uv_quant_scale,
                uv_xform,
                generation,
                source_kind,
                slot_check: alpha.slot_check.clone(),
                uv_refresh: Some((std::sync::Arc::downgrade(&uv_cand.shadow), uv_cand.title_va)),
                alpha_host_tex: alpha.alpha_host_tex.as_ref().map(std::sync::Arc::downgrade),
                keep: if alpha.alpha_host_tex.is_none() {
                    vec![alpha.alpha_res.clone()]
                } else {
                    Vec::new()
                },
            };
            static MESH_REG: AtomicU64 = AtomicU64::new(0);
            if MESH_REG.fetch_add(1, Ordering::Relaxed) < 16 {
                tracing::info!(
                    kind = if binding.is_mesh { "mesh" } else { "bindless" },
                    key = format_args!("{:#x}", pos.title_va),
                    span = pos.len_bytes,
                    pos_stride,
                    uv_va = format_args!("{:#x}", src.uv_gpu_va),
                    uv_bytes = src.uv_buf_bytes,
                    uv_stride = src.uv_stride,
                    uv_fmt = src.uv_format,
                    "LARP_RT_OMM_HOOK: source registered"
                );
            }
            tells.tell(pos.title_va, pos.len_bytes, pos_stride, src);
        }
    }

    fn observe_rt_materials(&self, list: &HostList, p: &HostPipeline) {
        if !crate::rt_omm_bake::active() || !crate::rt_omm_bake::has_non_opaque_rehyd_blases() {
            return;
        }
        let Some((r_dword_off, pass_kind, tlas_dwords)) = p
            .stages
            .iter()
            .find_map(|s| rt_material_pass_slots(s.shader.hash.as_str()))
        else {
            return;
        };
        crate::rt_omm_bake::note_rt_mat_obs();
        let Some(&Root::Table(table0)) = self.compute.first() else {
            crate::rt_omm_bake::note_rt_mat_miss_r();
            return;
        };
        let Some(&Root::Table(table1)) = self.compute.get(1) else {
            crate::rt_omm_bake::note_rt_mat_miss_r();
            return;
        };
        let r_handle = table0.wrapping_add(u64::from(r_dword_off) * 4);
        let Some(r_view) = crate::descriptor::view(r_handle) else {
            crate::rt_omm_bake::note_rt_mat_miss_r();
            return;
        };
        let Some((r_title_va, r_view_bytes)) = crate::descriptor::host::buffer_range(&r_view) else {
            crate::rt_omm_bake::note_rt_mat_miss_r();
            return;
        };
        let min_rec = crate::rt_omm_bake::RT_MATERIAL_RECORD_STRIDE as u64;
        if r_title_va == 0 || r_view_bytes < min_rec {
            crate::rt_omm_bake::note_rt_mat_miss_r();
            return;
        }
        let Some(r_shadow) = crate::shadow::find(r_title_va, min_rec) else {
            crate::rt_omm_bake::note_rt_mat_miss_r();
            return;
        };
        let r_bytes = r_view_bytes.min(r_shadow.left(r_title_va));
        if r_bytes < min_rec {
            crate::rt_omm_bake::note_rt_mat_miss_r();
            return;
        }
        let Some(heap) = self.heap_of(table0).or_else(|| {
            self.heaps
                .iter()
                .filter(|&&h| h != 0)
                .map(|&h| crate::descriptor::heap(h as This))
                .find(|h| !h.samplers())
        }) else {
            crate::rt_omm_bake::note_rt_mat_miss_r();
            return;
        };
        if heap.host().is_none() {
            crate::rt_omm_bake::note_rt_mat_miss_r();
            return;
        }
        let Some(host_dev) = crate::host::host() else {
            crate::rt_omm_bake::note_rt_mat_miss_r();
            return;
        };
        let frame = crate::frame::current();

        let mut seen_tlas = [0u64; 2];
        let mut seen_n = 0usize;
        for &tlas_dword in tlas_dwords {
            let tlas_handle = table1.wrapping_add(u64::from(tlas_dword) * 4);
            let Some(tlas_title_va) = crate::descriptor::view(tlas_handle)
                .as_ref()
                .and_then(crate::bvh::structure_view)
            else {
                crate::rt_omm_bake::note_rt_mat_miss_tlas();
                continue;
            };
            if tlas_title_va == 0 {
                crate::rt_omm_bake::note_rt_mat_miss_tlas();
                continue;
            }
            if seen_tlas[..seen_n].contains(&tlas_title_va) {
                continue;
            }
            if seen_n < seen_tlas.len() {
                seen_tlas[seen_n] = tlas_title_va;
                seen_n += 1;
            }
            let look = crate::rt_omm_bake::observe_rt_material_pass(
                list,
                &host_dev.device,
                tlas_title_va,
                r_title_va,
                r_bytes,
                &r_shadow,
                frame,
                pass_kind,
                |parsed| Self::resolve_rt_material(heap, parsed),
            );
            let Some(mut look) = look else { continue };
            if crate::list::puts_by() {
                // (The title may write the slots anew until it is made.)
                look.name(|parsed| Self::resolve_rt_material(heap, parsed));
            }
            // (Nothing of it is recorded: with two of the lighting's lists at a
            // time it is made in their order, with no list standing for it. The
            // heap stays till then.)
            let named = std::ptr::from_ref(heap) as usize;
            crate::list::later(named as This, move |put_by| {
                look.made(put_by, |parsed| Self::resolve_rt_material(crate::descriptor::heap(named as This), parsed));
            });
        }
    }

    /// What a ray material's record names, by the slots of `heap`.
    fn resolve_rt_material(
        heap: &crate::descriptor::Heap,
        parsed: &crate::rt_omm_bake::ParsedRtMaterial,
    ) -> Option<crate::rt_omm_bake::ResolvedRtMaterial> {
        let host = heap.host()?;
        static REJ_ALPHA_LOG: std::sync::atomic::AtomicU32 =
            std::sync::atomic::AtomicU32::new(0);
        static REJ_UV_LOG: std::sync::atomic::AtomicU32 =
            std::sync::atomic::AtomicU32::new(0);
        let log_alpha_rej = |alpha_slot: u32, reason: &'static str, fmt: u32, w: u64, h: u32, mips: u16| {
            crate::rt_omm_bake::note_rt_mat_rej_alpha();
            if REJ_ALPHA_LOG.load(Ordering::Relaxed) < 5
                && REJ_ALPHA_LOG.fetch_add(1, Ordering::Relaxed) < 5
            {
                tracing::info!(
                    alpha_slot,
                    reason,
                    fmt,
                    w,
                    h,
                    mips,
                    "rt_mat_rej_alpha sample"
                );
            }
        };
        let log_uv_rej = |uv_hdr_slot: u32, reason: &'static str, uv_hdr_va: u64, uv_hdr_len: u64, hdr12: u32| {
            crate::rt_omm_bake::note_rt_mat_rej_uv();
            if REJ_UV_LOG.load(Ordering::Relaxed) < 5
                && REJ_UV_LOG.fetch_add(1, Ordering::Relaxed) < 5
            {
                tracing::info!(
                    uv_hdr_slot,
                    reason,
                    uv_hdr_va = format_args!("{uv_hdr_va:#x}"),
                    uv_hdr_len,
                    hdr12 = format_args!("{hdr12:#x}"),
                    "rt_mat_rej_uv sample"
                );
            }
        };

        if parsed.alpha_slot >= host.count() {
            log_alpha_rej(parsed.alpha_slot, "slot_oob", 0, 0, 0, 0);
            return None;
        }
        let (alpha_tex, _preferred) =
            match Self::probe_alpha_slot_checked(host, parsed.alpha_slot, None, heap) {
                Ok(ok) => ok,
                Err(fail) => {
                    let (reason, fmt, w, h, mips) = match fail {
                        AlphaProbeFail::NoHandle => ("no_handle", 0, 0, 0, 0),
                        AlphaProbeFail::NoView => ("no_view", 0, 0, 0, 0),
                        AlphaProbeFail::NotTex => ("not_tex", 0, 0, 0, 0),
                        AlphaProbeFail::Unresident => ("unresident", 0, 0, 0, 0),
                        AlphaProbeFail::Unready => ("unready", 0, 0, 0, 0),
                        AlphaProbeFail::SrvDesc { fmt, w, h, mips } => ("srv_desc", fmt, w, h, mips),
                        AlphaProbeFail::Small { fmt, w, h, mips } => ("small", fmt, w, h, mips),
                        AlphaProbeFail::Classify { fmt, w, h, mips } => ("classify", fmt, w, h, mips),
                    };
                    log_alpha_rej(parsed.alpha_slot, reason, fmt, w, h, mips);
                    return None;
                }
            };
        let alpha_res_ptr = alpha_tex.alpha_res.as_raw() as usize;
        let alpha_weak = alpha_tex.alpha_host_tex.as_ref().map(std::sync::Arc::downgrade);

        let Some(uv_hdr_slot) = (parsed.uv_hdr_slot < host.count()).then_some(parsed.uv_hdr_slot) else {
            log_uv_rej(parsed.uv_hdr_slot, "slot_oob", 0, 0, 0);
            return None;
        };
        let Some(uv_handle) = heap.handle(uv_hdr_slot) else {
            log_uv_rej(uv_hdr_slot, "no_handle", 0, 0, 0);
            return None;
        };
        let Some(uv_view) = crate::descriptor::view(uv_handle) else {
            log_uv_rej(uv_hdr_slot, "no_view", 0, 0, 0);
            return None;
        };
        let Some((uv_hdr_va, uv_hdr_len)) = crate::descriptor::host::buffer_range(&uv_view) else {
            log_uv_rej(uv_hdr_slot, "no_buf", 0, 0, 0);
            return None;
        };
        if uv_hdr_va == 0 || uv_hdr_len < 16 {
            log_uv_rej(uv_hdr_slot, "short_buf", uv_hdr_va, uv_hdr_len, 0);
            return None;
        }
        let Some(hdr12) = uv_hdr_va.checked_add(12).and_then(Self::read_omm_u32_at) else {
            log_uv_rej(uv_hdr_slot, "hdr12", uv_hdr_va, uv_hdr_len, 0);
            return None;
        };
        let fmt_tag = hdr12 & 0xF;
        let quant = if fmt_tag == 2 {
            None
        } else {
            if uv_hdr_len < 128 {
                log_uv_rej(uv_hdr_slot, "short_buf", uv_hdr_va, uv_hdr_len, hdr12);
                return None;
            }
            let Some(qbits) = uv_hdr_va.checked_add(124).and_then(Self::read_omm_u32_at) else {
                log_uv_rej(uv_hdr_slot, "quant", uv_hdr_va, uv_hdr_len, hdr12);
                return None;
            };
            Some(f32::from_bits(qbits))
        };
        let Some((uv_format, uv_stride, uv_offset, uv_quant_scale)) =
            crate::rt_omm_bake::decode_uv_stream_header(hdr12, quant)
        else {
            let reason = if quant.is_some_and(|q| !q.is_finite() || q <= 0.0) {
                "quant"
            } else {
                "hdr12"
            };
            log_uv_rej(uv_hdr_slot, reason, uv_hdr_va, uv_hdr_len, hdr12);
            return None;
        };
        let Some(uv_shadow) = crate::shadow::find(uv_hdr_va, uv_hdr_len.min(128)) else {
            log_uv_rej(uv_hdr_slot, "vbuf", uv_hdr_va, uv_hdr_len, hdr12);
            return None;
        };
        let uv_buf_bytes = uv_hdr_len.min(uv_shadow.left(uv_hdr_va));
        let uv_gpu_va = uv_shadow.gpu(uv_hdr_va);
        let uv_hdr_res_ptr = uv_shadow.buffer.as_raw() as usize;
        let uv_refresh = std::sync::Arc::downgrade(&uv_shadow);
        let srv_heap = host.heap.clone()?;

        let key = crate::rt_omm_bake::ResolvedMaterialKey::from_parts(
            alpha_res_ptr,
            uv_hdr_res_ptr,
            uv_hdr_va,
            parsed,
        );
        Some(crate::rt_omm_bake::ResolvedRtMaterial {
            key,
            mat: *parsed,
            resources: Some(crate::rt_omm_bake::ResolvedRtResources {
                alpha_host_tex: alpha_weak,
                alpha_res: alpha_tex.alpha_host_tex.is_none().then_some(alpha_tex.alpha_res),
                alpha_srv: alpha_tex.alpha_srv,
                slot_check: alpha_tex.slot_check,
                srv_heap,
                uv_hdr_va,
                uv_gpu_va,
                uv_buf_bytes,
                uv_format,
                uv_stride,
                uv_offset,
                uv_quant_scale,
                uv_refresh,
            }),
        })
    }

    fn note_omm_compute_uavs(&self, p: &HostPipeline) {
        if !crate::perf_flags::rt_omm_stream_hdr() || !crate::rt_omm_bake::active() {
            return;
        }
        let Some(stage) = p.stages.first() else {
            return;
        };
        let t = stage.translated();
        if !t.used.iter().any(|u| u.kind == ResourceType::Uav) {
            return;
        }
        thread_local! {
            static LAST_UAVS: std::cell::RefCell<([(u64, u64, u64); 8], usize)> =
                const { std::cell::RefCell::new(([(0, 0, 0); 8], 0)) };
        }
        let frame = crate::frame::current();
        let record_uav = |base: u64, len: u64| {
            if base == 0 || len < 4096 {
                return;
            }
            if crate::list::note_written(base, len, frame) {
                return;
            }
            let cur = (base, len, frame);
            let hit = LAST_UAVS.with(|c| {
                let mut st = c.borrow_mut();
                if st.0.contains(&cur) {
                    true
                } else {
                    let idx = st.1;
                    st.0[idx] = cur;
                    st.1 = (idx + 1) & 7;
                    false
                }
            });
            if hit {
                return;
            }
            crate::rt_omm_bake::note_compute_uav_range(base, len);
        };
        for u in &t.used {
            if u.kind != ResourceType::Uav {
                continue;
            }
            match u.root {
                RootType::Table => {
                    if let Some(&Root::Table(table)) = self.compute.get(usize::from(u.slot))
                        && let Some(view) = crate::descriptor::view(table + u64::from(u.table_offset_dwords) * 4)
                        && let Some((base, len)) = crate::descriptor::host::buffer_range(&view)
                    {
                        record_uav(base, len);
                    }
                }
                RootType::Descriptor => {
                    if let Some(&Root::View(va, _)) = self.compute.get(usize::from(u.slot))
                        && let Some(shadow) = crate::shadow::find(va, 4096)
                    {
                        record_uav(va, shadow.left(va));
                    }
                }
                _ => {}
            }
        }
    }

    fn resolve_omm_buf_range(
        &self,
        buf: &crate::pipeline::omm_meta::OmmBufSource,
        heap: &crate::descriptor::Heap,
    ) -> Option<(u64, u64)> {
        use crate::pipeline::omm_meta::OmmBufSource;
        match buf {
            OmmBufSource::HeapFixed(slot) => {
                let handle = heap.handle(*slot)?;
                let view = crate::descriptor::view(handle)?;
                crate::descriptor::host::buffer_range(&view)
            }
            OmmBufSource::TableFixed { root_param, byte_off } => {
                let Some(&Root::Table(table_va)) = self.roots_ref(false).get(usize::from(*root_param)) else {
                    return None;
                };
                let handle = table_va.checked_add(u64::from(*byte_off))?;
                let view = crate::descriptor::view(handle)?;
                crate::descriptor::host::buffer_range(&view)
            }
            OmmBufSource::RootView { slot } => {
                let Some(&Root::View(va, _)) = self.roots_ref(false).get(usize::from(*slot)) else {
                    return None;
                };
                let shadow = crate::shadow::find(va, 4)?;
                Some((va, shadow.left(va)))
            }
        }
    }

    fn read_omm_bytes(addr: u64, dst: &mut [u8]) -> bool {
        if dst.is_empty() {
            return true;
        }
        let from = crate::pieces::readable(addr, dst.len() as u64, crate::pieces::Reader::Header);
        if from != addr {
            return crate::host::read_title(from as *const u8, dst);
        }
        if crate::pieces::holds(from, 1) {
            return false;
        }
        if crate::regions::touches_owned(from as usize, dst.len()) {
            return false;
        }
        crate::host::read_into(from as *const u8, dst)
    }

    fn read_omm_u32_at(addr: u64) -> Option<u32> {
        let mut bytes = [0u8; 4];
        Self::read_omm_bytes(addr, &mut bytes).then(|| u32::from_le_bytes(bytes))
    }

    fn read_omm_scalar_word(
        &self,
        spec: &crate::pipeline::omm_meta::OmmScalarWordSpec,
        heap: &crate::descriptor::Heap,
    ) -> Option<u32> {
        use crate::pipeline::omm_meta::OmmWordLoc;
        let raw = match &spec.src {
            OmmWordLoc::RootConstant { slot, dword } => {
                let Some(Root::Constants(c)) = self.roots_ref(false).get(usize::from(*slot)) else {
                    return None;
                };
                c.get(*dword as usize).copied()?
            }
            OmmWordLoc::BufferDword { buf, byte_off } => {
                let (base, len) = self.resolve_omm_buf_range(buf, heap)?;
                let end = u64::from(*byte_off).checked_add(4)?;
                if end > len {
                    return None;
                }
                Self::read_omm_u32_at(base.checked_add(u64::from(*byte_off))?)?
            }
        };
        Some(raw.wrapping_shl(u32::from(spec.shift)) & spec.mask)
    }

    fn probe_heap_alpha_candidate(
        slot: u32,
        heap: &crate::descriptor::Heap,
        host: &crate::descriptor::host::HostHeap,
        fallback: &mut Option<OmmAlphaTex>,
    ) -> Option<OmmAlphaTex> {
        if slot == 0 || slot >= host.count() {
            return None;
        }
        let (tex, preferred) = Self::probe_alpha_slot(host, slot, None, heap)?;
        if preferred {
            Some(tex)
        } else {
            if fallback.is_none() {
                *fallback = Some(tex);
            }
            None
        }
    }

    fn resolve_ps_alpha_kill_tables(
        &self,
        binding: &crate::pipeline::host::OmmHookBinding,
        heap: &crate::descriptor::Heap,
        host: &crate::descriptor::host::HostHeap,
        fallback: &mut Option<OmmAlphaTex>,
    ) -> Option<OmmAlphaTex> {
        let ps_meta = binding.ps_meta.as_ref()?;
        for &(root_param, table_off) in &ps_meta.kill_table_textures {
            let Some(&Root::Table(table_va)) = self.roots_ref(false).get(usize::from(root_param)) else {
                continue;
            };
            let handle = table_va + u64::from(table_off) * 32;
            let Some(title_slot) = heap.index(handle) else { continue };
            if let Some((tex, preferred)) = Self::probe_alpha_slot(host, title_slot, Some(handle), heap) {
                if preferred {
                    return Some(tex);
                }
                if fallback.is_none() {
                    *fallback = Some(tex);
                }
            }
        }
        None
    }

    fn resolve_ps_alpha_from_meta(
        &self,
        binding: &crate::pipeline::host::OmmHookBinding,
        heap: &crate::descriptor::Heap,
        host: &crate::descriptor::host::HostHeap,
        fallback: &mut Option<OmmAlphaTex>,
    ) -> Option<OmmAlphaTex> {
        use crate::pipeline::omm_meta::OmmPsSlotSource;
        let ps_meta = binding.ps_meta.as_ref()?;
        for src in &ps_meta.heap_slot_sources {
            let slot = match src {
                OmmPsSlotSource::FixedHeapSlot(s) => Some(*s),
                OmmPsSlotSource::Word(wspec) => self.read_omm_scalar_word(wspec, heap),
                OmmPsSlotSource::IndexedTableSrv {
                    buf,
                    record_stride,
                    field_byte_off,
                    index,
                } => {
                    let Some(idx_val) = self.read_omm_scalar_word(index, heap) else {
                        continue;
                    };
                    let Some((base, len)) = self.resolve_omm_buf_range(buf, heap) else {
                        continue;
                    };
                    let Some(byte_off) = u64::from(idx_val)
                        .checked_mul(u64::from(*record_stride))
                        .and_then(|o| o.checked_add(u64::from(*field_byte_off)))
                    else {
                        continue;
                    };
                    if byte_off.saturating_add(4) > len {
                        continue;
                    }
                    base.checked_add(byte_off).and_then(Self::read_omm_u32_at)
                }
            };
            if let Some(slot) = slot
                && let Some(tex) = Self::probe_heap_alpha_candidate(slot, heap, host, fallback)
            {
                return Some(tex);
            }
        }
        None
    }

    fn resolve_ps_alpha_from_srv_tables(
        &self,
        binding: &crate::pipeline::host::OmmHookBinding,
        cbv_words: &[u32],
        heap: &crate::descriptor::Heap,
        host: &crate::descriptor::host::HostHeap,
        fallback: &mut Option<OmmAlphaTex>,
    ) -> Option<OmmAlphaTex> {
        let (first, end) = bake_record_range(cbv_words)?;
        let meta = binding.ps_meta.as_ref()?;
        let max_slots = host.count();
        let mut seen: Vec<u32> = Vec::with_capacity(48);

        for h in &meta.kill_srv_tables {
            if !h.feeds_kill || h.field_byte_offsets.is_empty() || h.stride < 4 {
                continue;
            }
            let Some(&Root::Table(table_va)) = self.roots_ref(false).get(usize::from(h.root_param)) else {
                continue;
            };
            let Some(view) = crate::descriptor::view(table_va + u64::from(h.table_offset) * 32) else {
                continue;
            };
            let Some((addr, len)) = crate::descriptor::host::buffer_range(&view) else {
                continue;
            };
            if u64::from(end) * u64::from(h.stride) > len {
                continue;
            }
            for rec in first..end {
                for &foff in &h.field_byte_offsets {
                    let off = u64::from(rec) * u64::from(h.stride) + u64::from(foff);
                    if off + 4 > len {
                        continue;
                    }
                    if let Some(w) = Self::read_omm_u32_at(addr + off)
                        && w > 0
                        && w < max_slots
                        && !seen.contains(&w)
                    {
                        seen.push(w);
                        if let Some(tex) = Self::probe_heap_alpha_candidate(w, heap, host, fallback) {
                            return Some(tex);
                        }
                        if seen.len() >= 48 {
                            return None;
                        }
                    }
                }
            }
        }
        None
    }

    fn capture_stream_header_omm_source(
        &self,
        p: &HostPipeline,
        binding: &crate::pipeline::host::OmmHookBinding,
        heap: &crate::descriptor::Heap,
        host: &crate::descriptor::host::HostHeap,
        tells: &mut sources::Teller,
    ) -> bool {
        if !crate::perf_flags::rt_omm_stream_hdr() {
            return false;
        }
        let Some(geom_meta) = binding.geom_meta.as_ref() else {
            return false;
        };
        if geom_meta.stream_headers.is_empty() {
            return false;
        }
        let mut best_uv: Option<(
            u64,
            u64,
            std::sync::Arc<crate::shadow::Shadow>,
            u64,
            u64,
            u32,
            u32,
            Option<(u64, u64, u32)>,
        )> = None;
        let mut first_diag: Option<(u8, u64, bool, Option<u32>, usize, Vec<String>, Option<String>)> = None;
        for sh in &geom_meta.stream_headers {
            let Some(&Root::View(root_va, _)) = self.roots_ref(false).get(usize::from(sh.root_srv_slot)) else {
                continue;
            };
            if crate::rt_omm_bake::omm_diag()
                && let Some(root_shadow) = crate::shadow::find(root_va, 4)
            {
                crate::rt_omm_bake::note_observed_draw_buffer(
                    root_va,
                    root_shadow.left(root_va),
                    39,
                    4,
                    binding.is_mesh,
                );
            }
            let max_hdr_byte = sh
                .uv_streams
                .iter()
                .map(|u| u.hdr_byte)
                .chain(sh.pos_hdr_byte)
                .chain(sh.pos_hdr_byte.map(|_| 12u32))
                .max()
                .unwrap_or(0);
            let need_bytes = (max_hdr_byte as usize).saturating_add(4);
            if need_bytes == 0 || need_bytes > 512 {
                continue;
            }
            let mut hdr_buf = vec![0u8; need_bytes];
            let read_ok = Self::read_omm_bytes(root_va, &mut hdr_buf);
            if !read_ok {
                if binding.is_mesh && first_diag.is_none() {
                    first_diag = Some((
                        sh.root_srv_slot,
                        root_va,
                        false,
                        sh.pos_hdr_byte,
                        sh.uv_streams.len(),
                        Vec::new(),
                        None,
                    ));
                }
                continue;
            }
            let read_hdr_u32 = |byte_off: u32| -> Option<u32> {
                let at = byte_off as usize;
                hdr_buf
                    .get(at..at + 4)
                    .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            };
            let pos0 = sh.pos_hdr_byte.and_then(|hb| {
                let word = read_hdr_u32(hb)?;
                let (p_stride, p_off) = crate::pipeline::omm_meta::decode_stream_header_word(word);
                if p_stride == 0 {
                    return None;
                }
                let p_va = root_va.checked_add(p_off)?.checked_add(u64::from(sh.pos_elem_offset))?;
                let p_shadow = crate::shadow::find(p_va, u64::from(p_stride))?;
                Some((p_va, p_shadow.left(p_va), p_stride))
            });
            if binding.is_mesh && first_diag.is_none() {
                let words: Vec<String> = hdr_buf
                    .chunks_exact(4)
                    .take(8)
                    .map(|w| format!("{:#010x}", u32::from_le_bytes([w[0], w[1], w[2], w[3]])))
                    .collect();
                let pos0_fmt = pos0.map(|(va, left, stride)| format!("{va:#x}+{left} stride={stride}"));
                first_diag = Some((
                    sh.root_srv_slot,
                    root_va,
                    true,
                    sh.pos_hdr_byte,
                    sh.uv_streams.len(),
                    words,
                    pos0_fmt,
                ));
            }
            if crate::rt_omm_bake::omm_diag()
                && let Some((p_va, p_left, p_stride)) = pos0
            {
                crate::rt_omm_bake::note_observed_draw_buffer(
                    p_va,
                    p_left,
                    0,
                    p_stride,
                    binding.is_mesh,
                );
            }
            for uv_spec in &sh.uv_streams {
                let Some(uv_word) = read_hdr_u32(uv_spec.hdr_byte) else {
                    continue;
                };
                let (uv_stride, uv_off) = crate::pipeline::omm_meta::decode_stream_header_word(uv_word);
                if uv_stride == 0 {
                    continue;
                }
                let uv_fmt = if uv_stride >= 8 {
                    uv_spec.fmt_8b
                } else if uv_stride == 4 {
                    uv_spec.fmt_4b
                } else {
                    None
                };
                let Some(uv_fmt) = uv_fmt else {
                    continue;
                };
                let uv_fmt_u32 = uv_fmt as u32;
                let uv_elem_bytes = if uv_fmt_u32 == larp_shader::emit::omm_bake::UvFormat::F32x2 as u32 {
                    8u64
                } else {
                    4u64
                };
                let Some(uv_title_va) = root_va
                    .checked_add(uv_off)
                    .and_then(|v| v.checked_add(u64::from(uv_spec.uv_offset)))
                else {
                    continue;
                };
                let Some(uv_shadow) = crate::shadow::find(uv_title_va, uv_elem_bytes) else {
                    continue;
                };
                let uv_left = uv_shadow.left(uv_title_va);
                if uv_left < u64::from(uv_stride).max(uv_elem_bytes) {
                    continue;
                }
                let uv_host_va = uv_shadow.gpu(uv_title_va);
                best_uv = Some((root_va, uv_title_va, uv_shadow, uv_host_va, uv_left, uv_stride, uv_fmt_u32, pos0));
                break;
            }
            if best_uv.is_none()
                && sh.uv_streams.is_empty()
                && let Some((pos_va, pos_left, pos_stride)) = pos0
                && let Some(word12) = read_hdr_u32(12)
            {
                let (uv_stride, uv_off) = crate::pipeline::omm_meta::decode_stream_header_word(word12);
                let pos_off = pos_va.saturating_sub(root_va);
                let nibble = word12 & 0xf;
                let uv_fmt = if uv_stride == 8 && nibble == 2 {
                    Some(larp_shader::emit::omm_bake::UvFormat::F32x2)
                } else if uv_stride == 4 && nibble != 2 {
                    Some(larp_shader::emit::omm_bake::UvFormat::I16Snorm2)
                } else {
                    None
                };
                if let Some(uv_fmt) = uv_fmt
                    && uv_off >= 128
                    && uv_off != pos_off
                    && let Some(uv_title_va) = root_va.checked_add(uv_off)
                {
                    let uv_fmt_u32 = uv_fmt as u32;
                    let uv_elem_bytes = if uv_fmt_u32 == larp_shader::emit::omm_bake::UvFormat::F32x2 as u32 {
                        8u64
                    } else {
                        4u64
                    };
                    if let Some(uv_shadow) = crate::shadow::find(uv_title_va, uv_elem_bytes) {
                        let uv_left = uv_shadow.left(uv_title_va);
                        let min_verts = if uv_title_va > pos_va && pos_stride > 0 && uv_title_va - pos_va <= pos_left {
                            ((uv_title_va - pos_va) / u64::from(pos_stride)).max(3)
                        } else {
                            3
                        };
                        if uv_left >= u64::from(uv_stride).max(uv_elem_bytes).saturating_mul(min_verts) {
                            let uv_host_va = uv_shadow.gpu(uv_title_va);
                            best_uv = Some((
                                root_va,
                                uv_title_va,
                                uv_shadow,
                                uv_host_va,
                                uv_left,
                                uv_stride,
                                uv_fmt_u32,
                                pos0,
                            ));
                        }
                    }
                }
            }
            if best_uv.is_some() {
                break;
            }
        }

        let Some((uv_header_va, uv_title_va, uv_shadow, uv_host_va, uv_left, uv_stride, uv_format, pos0)) = best_uv else {
            if binding.is_mesh
                && let Some((slot, root_va, read_ok, pos_hdr_byte, uv_streams_len, words, pos0_fmt)) = first_diag
            {
                static SH_MISS_COUNT: std::sync::atomic::AtomicUsize =
                    std::sync::atomic::AtomicUsize::new(0);
                if SH_MISS_COUNT.load(Ordering::Relaxed) < 8 {
                    static SH_MISS_SEEN: std::sync::Mutex<Option<std::collections::HashSet<usize>>> =
                        std::sync::Mutex::new(None);
                    let pso_key = p.pso.as_raw() as usize;
                    let mut guard = SH_MISS_SEEN.lock().unwrap_or_else(|e| e.into_inner());
                    let seen = guard.get_or_insert_with(std::collections::HashSet::new);
                    if seen.len() < 8 && seen.insert(pso_key) {
                        SH_MISS_COUNT.store(seen.len(), Ordering::Relaxed);
                        drop(guard);
                        let ms_hash = p
                            .stages
                            .iter()
                            .find(|s| s.translated().host.stage == larp_shader::HwStage::Ms)
                            .map(|s| s.shader.hash.as_str())
                            .unwrap_or("none");
                        tracing::info!(
                            ms_hash,
                            slot,
                            root_va = format_args!("{root_va:#x}"),
                            read_ok,
                            pos_hdr_byte = ?pos_hdr_byte,
                            uv_streams_len,
                            words = ?words,
                            pos0 = ?pos0_fmt,
                            "LARP_RT_OMM_HOOK: mesh stream-hdr decode miss"
                        );
                    }
                }
            }
            return false;
        };
        let Some(alpha) = self.resolve_ps_alpha_texture(p, binding, heap, host) else {
            let ps_hash = p
                .stages
                .iter()
                .find(|s| s.translated().host.stage == larp_shader::HwStage::Ps)
                .map(|s| s.shader.hash.as_str())
                .unwrap_or("none");
            let should_log = {
                static SEEN_PS: std::sync::Mutex<Option<std::collections::HashSet<String>>> =
                    std::sync::Mutex::new(None);
                let mut guard = SEEN_PS.lock().unwrap_or_else(|e| e.into_inner());
                let seen = guard.get_or_insert_with(std::collections::HashSet::new);
                seen.len() < 64 && seen.insert(ps_hash.to_owned())
            };
            if should_log {
                let pos0_fmt = pos0.map(|(va, left, stride)| format!("{va:#x}+{left} stride={stride}"));
                tracing::info!(
                    mesh = binding.is_mesh,
                    ps_hash,
                    pos0 = ?pos0_fmt,
                    uv_title_va = format_args!("{uv_title_va:#x}"),
                    "LARP_RT_OMM_HOOK: stream-hdr draw has no PS alpha texture"
                );
            }
            return false;
        };

        let mut skinned_entries: Vec<(u64, u64, u32, Option<u64>)> = Vec::new();
        for sp in &geom_meta.skinned_positions {
            let Some((buf_base, buf_len)) = self.resolve_omm_buf_range(&sp.buf, heap) else {
                continue;
            };
            let off = match &sp.offset {
                Some(expr) => {
                    let word_off = match &expr.word {
                        Some(ws) => match self.read_omm_scalar_word(ws, heap) {
                            Some(w) => u64::from(w),
                            None => continue,
                        },
                        None => 0,
                    };
                    word_off.saturating_add(expr.add)
                }
                None => 0,
            };
            if off >= buf_len {
                continue;
            }
            let Some(skinned_va) = buf_base.checked_add(off) else {
                continue;
            };
            let max_rem = buf_len - off;
            let static_cap = pos0
                .and_then(|(pva, _, pstride)| {
                    (uv_title_va > pva && pstride > 0)
                        .then(|| ((uv_title_va - pva) / u64::from(pstride)).saturating_mul(12))
                })
                .unwrap_or_else(|| (uv_left / u64::from(uv_stride)).min(65_536).saturating_mul(12));
            let skinned_span = static_cap.max(12).min(max_rem);
            if crate::rt_omm_bake::omm_diag() {
                crate::rt_omm_bake::note_observed_draw_buffer(
                    skinned_va,
                    skinned_span,
                    0,
                    12,
                    binding.is_mesh,
                );
            }
            let uav_seq = crate::rt_omm_bake::recent_compute_uav_seq(buf_base, buf_len);
            if !skinned_entries.iter().any(|&(k, _, _, _)| k == skinned_va) {
                skinned_entries.push((skinned_va, skinned_span, 12, uav_seq));
            }
        }
        let max_uav_seq = skinned_entries.iter().filter_map(|e| e.3).max();

        let mut pos_keys: Vec<(u64, u64, u32)> = Vec::new();
        if !skinned_entries.is_empty() {
            for (va, span, stride, seq) in skinned_entries {
                if max_uav_seq.is_none() || seq == max_uav_seq {
                    pos_keys.push((va, span, stride));
                }
            }
        }
        if let Some((pos_va, pos_left, pos_stride)) = pos0 {
            let pos_span = if uv_title_va > pos_va && uv_title_va - pos_va <= pos_left {
                (uv_title_va - pos_va).min(4 << 20)
            } else {
                pos_left.min(2 << 20)
            };
            if !pos_keys.iter().any(|&(k, _, _)| k == pos_va) {
                pos_keys.push((pos_va, pos_span, pos_stride));
            }
        }
        if pos_keys.is_empty() {
            return false;
        }

        let uv_quant_scale = if uv_format == larp_shader::emit::omm_bake::UvFormat::I16Snorm2 as u32 {
            let Some(scale) = uv_header_va
                .checked_add(124)
                .and_then(Self::read_omm_u32_at)
                .map(f32::from_bits)
                .filter(|s| s.is_finite() && *s > 0.0)
            else {
                return true;
            };
            scale
        } else {
            1.0f32
        };
        let uv_xform = [1.0f32, 1.0, 0.0, 0.0];
        let alpha_channel = omm_alpha_channel_for_fmt(alpha.alpha_fmt);
        let flags = 0u32;
        let cutoff = DEFAULT_OMM_ALPHA_CUTOFF;

        let source_kind = if binding.is_mesh {
            crate::rt_omm_bake::SourceKind::Mesh
        } else {
            crate::rt_omm_bake::SourceKind::Bindless
        };
        let generation = (alpha.alpha_key
            ^ uv_host_va
            ^ (u64::from(uv_stride) << 32)
            ^ (u64::from(uv_format) << 48)
            ^ (u64::from(alpha_channel) << 56)
            ^ (u64::from(flags) << 60)
            ^ u64::from(uv_quant_scale.to_bits())
            ^ u64::from(cutoff.to_bits()))
            .max(1);

        for (pos_va, pos_span, pos_stride) in pos_keys {
            if tells.there(pos_va, generation) {
                continue;
            }
            let src = crate::rt_omm_bake::AlphaSource {
                uv_gpu_va: uv_host_va,
                uv_buf_bytes: uv_left,
                uv_stride,
                uv_offset: 0,
                uv_format,
                srv_heap: alpha.srv_heap.clone(),
                alpha_srv: alpha.alpha_srv,
                cutoff,
                alpha_channel,
                flags,
                level: larp_shader::emit::omm_bake::configured_level(),
                format: larp_shader::emit::omm_bake::configured_format(),
                uv_quant_scale,
                uv_xform,
                generation,
                source_kind,
                slot_check: alpha.slot_check.clone(),
                uv_refresh: Some((std::sync::Arc::downgrade(&uv_shadow), uv_title_va)),
                alpha_host_tex: alpha.alpha_host_tex.as_ref().map(std::sync::Arc::downgrade),
                keep: if alpha.alpha_host_tex.is_none() {
                    vec![alpha.alpha_res.clone()]
                } else {
                    Vec::new()
                },
            };
            static STREAM_REG: AtomicU64 = AtomicU64::new(0);
            if STREAM_REG.fetch_add(1, Ordering::Relaxed) < 16 {
                tracing::info!(
                    kind = if binding.is_mesh { "mesh" } else { "bindless" },
                    mode = "stream-hdr",
                    key = format_args!("{pos_va:#x}"),
                    span = pos_span,
                    pos_stride,
                    uv_va = format_args!("{:#x}", src.uv_gpu_va),
                    uv_bytes = src.uv_buf_bytes,
                    uv_stride = src.uv_stride,
                    uv_fmt = src.uv_format,
                    alpha_fmt = alpha.alpha_fmt,
                    alpha_dims = format_args!("{}x{}", alpha.alpha_w, alpha.alpha_h),
                    "LARP_RT_OMM_HOOK: source registered"
                );
            }
            tells.tell(pos_va, pos_span, pos_stride, src);
        }
        true
    }
}

fn inspect_buffer_view(view: &View) -> Option<(u64, u64, u32, u32, bool)> {
    let (va, len) = crate::descriptor::host::buffer_range(view)?;
    let words: &[u32] = match view {
        View::Shader(_, Some(desc)) => desc,
        View::Placed(false, resource, desc) if resource[0] == 1 => &desc[..10],
        _ => return None,
    };
    let mut w = [0u32; 10];
    w.copy_from_slice(words);
    w[0] = crate::resource::pc_format(w[0]);
    // SAFETY: 40-byte `D3D12_SHADER_RESOURCE_VIEW_DESC` layout matching `descriptor::host::srv_desc`.
    let desc: D3D12_SHADER_RESOURCE_VIEW_DESC =
        unsafe { std::ptr::from_ref(&w).cast::<D3D12_SHADER_RESOURCE_VIEW_DESC>().read_unaligned() };
    if desc.ViewDimension != D3D12_SRV_DIMENSION_BUFFER {
        return None;
    }
    // SAFETY: checked `ViewDimension == D3D12_SRV_DIMENSION_BUFFER`.
    let buf = unsafe { desc.Anonymous.Buffer };
    let is_raw = (buf.Flags.0 & D3D12_BUFFER_SRV_FLAG_RAW.0) != 0;
    let dxgi_fmt = desc.Format.0 as u32;
    let stride = if buf.StructureByteStride > 0 {
        buf.StructureByteStride
    } else if is_raw {
        4
    } else {
        crate::resource::element(dxgi_fmt).map_or(0, |(b, _)| b as u32)
    };
    Some((va, len, dxgi_fmt, stride, is_raw))
}

#[cfg(test)]
mod omm_view_tests {
    use super::inspect_buffer_view;
    use crate::descriptor::View;
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::*;

    fn placed_srv_view(
        base_va: u64,
        fmt: DXGI_FORMAT,
        first_elem: u64,
        num_elems: u32,
        stride: u32,
        raw: bool,
    ) -> View {
        let mut resource = [0u32; 14];
        resource[0] = D3D12_RESOURCE_DIMENSION_BUFFER.0 as u32;
        let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: fmt,
            ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Buffer: D3D12_BUFFER_SRV {
                    FirstElement: first_elem,
                    NumElements: num_elems,
                    StructureByteStride: stride,
                    Flags: if raw { D3D12_BUFFER_SRV_FLAG_RAW } else { D3D12_BUFFER_SRV_FLAG_NONE },
                },
            },
        };
        let mut words = [0u32; 16];
        // SAFETY: 40-byte read of `D3D12_SHADER_RESOURCE_VIEW_DESC` into first 10 dwords.
        let src = unsafe { std::slice::from_raw_parts(std::ptr::from_ref(&desc).cast::<u32>(), 10) };
        words[..10].copy_from_slice(src);
        words[10] = base_va as u32;
        words[11] = (base_va >> 32) as u32;
        View::Placed(false, resource, words)
    }

    #[test]
    fn inspect_buffer_view_decodes_typed_structured_and_raw_srvs() {
        let base = 0x7000_1000u64;
        let uv_view = placed_srv_view(base, DXGI_FORMAT_R16G16_UNORM, 10, 100, 0, false);
        assert_eq!(
            inspect_buffer_view(&uv_view),
            Some((base + 40, 400, DXGI_FORMAT_R16G16_UNORM.0 as u32, 4, false))
        );
        let pos_view = placed_srv_view(base, DXGI_FORMAT_UNKNOWN, 2, 64, 12, false);
        assert_eq!(
            inspect_buffer_view(&pos_view),
            Some((base + 24, 768, DXGI_FORMAT_UNKNOWN.0 as u32, 12, false))
        );
        let raw_view = placed_srv_view(base, DXGI_FORMAT_R32_TYPELESS, 8, 256, 0, true);
        assert_eq!(
            inspect_buffer_view(&raw_view),
            Some((base + 32, 1024, DXGI_FORMAT_R32_TYPELESS.0 as u32, 4, true))
        );
    }

    #[test]
    fn plausible_uv_and_pos_reject_junk_pairs() {
        use super::{plausible_pos_buf, plausible_uv_buf};
        let big = crate::rt_omm_bake::MAX_SPAN_BYTES + 4096;
        assert!(plausible_uv_buf(35, 4, 2048, true));
        assert!(!plausible_uv_buf(10, 8, 2048, true));
        assert!(plausible_uv_buf(10, 8, 2048, false));
        assert!(!plausible_uv_buf(35, 8, 8, true));
        assert!(!plausible_uv_buf(35, 8, 16, true));
        assert!(!plausible_uv_buf(35, 3, 2048, true));
        assert!(!plausible_uv_buf(35, 8, big, true));
        assert!(!plausible_pos_buf(0x2098_0000, 182 << 20, 0, true, 0x4dab_d0a40, 2048, 8));
        assert!(!plausible_pos_buf(0x5000_0000, 65536, 2048, false, 0x4dab_d0a40, 2048, 8));
        assert!(!plausible_pos_buf(0x5000_0000, 12 * 1024, 12, false, 0x4dab_d0a40, 2048, 8));
        assert!(!plausible_pos_buf(0x4dab_d0a40, 2048, 12, false, 0x4dab_d0a40, 2048, 8));
        assert!(plausible_pos_buf(0x5000_0000, 12 * 256, 12, false, 0x4dab_d0a40, 2048, 8));
        assert!(!plausible_pos_buf(0x5000_0000, 1 << 20, 0, true, 0x4dab_d0a40, 2048, 8));
        assert!(!plausible_pos_buf(0x5000_0000, 68, 0, true, 0x4dab_d0a40, 2048, 8));
        assert!(plausible_pos_buf(0x5000_0000, 12 * 256, 0, true, 0x4dab_d0a40, 2048, 8));
    }

    #[test]
    fn omm_try_guard_skips_unresident_textures() {
        use std::sync::atomic::{AtomicU32, Ordering};
        use super::{OMM_SAW_UNRESIDENT, OMM_SEEN, OmmTryGuard};
        let tries = AtomicU32::new(0);
        let regs = AtomicU32::new(0);
        let sig = 0x1234_5679u64;
        OMM_SEEN.with(|t| t.borrow_mut()[(sig as usize) & ((1 << 14) - 1)] = (sig, 42));
        OMM_SAW_UNRESIDENT.set(true);
        {
            let _g = OmmTryGuard { tries: &tries, regs: &regs, regs_before: 0, sig };
        }
        assert_eq!(tries.load(Ordering::Relaxed), 0);
        OMM_SEEN.with(|t| assert_eq!(t.borrow()[(sig as usize) & ((1 << 14) - 1)], (0, 0)));
        OMM_SAW_UNRESIDENT.set(false);
        {
            let _g = OmmTryGuard { tries: &tries, regs: &regs, regs_before: 0, sig };
        }
        assert_eq!(tries.load(Ordering::Relaxed), 1);
        OMM_SAW_UNRESIDENT.set(false);
        {
            let _g = OmmTryGuard { tries: &tries, regs: &regs, regs_before: 0, sig };
            regs.fetch_add(1, Ordering::Relaxed);
        }
        assert_eq!(tries.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn classify_omm_alpha_tex_filters_rts_uavs_and_hdr_formats() {
        use crate::draw::State;
        assert_eq!(
            State::classify_omm_alpha_tex(D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, DXGI_FORMAT_R8G8B8A8_UNORM),
            None
        );
        assert_eq!(
            State::classify_omm_alpha_tex(D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, DXGI_FORMAT_R8G8B8A8_UNORM),
            None
        );
        assert_eq!(
            State::classify_omm_alpha_tex(D3D12_RESOURCE_FLAG_NONE, DXGI_FORMAT_R16G16B16A16_FLOAT),
            Some(false)
        );
        assert_eq!(
            State::classify_omm_alpha_tex(D3D12_RESOURCE_FLAG_NONE, DXGI_FORMAT_BC6H_UF16),
            None
        );
        assert_eq!(
            State::classify_omm_alpha_tex(D3D12_RESOURCE_FLAG_NONE, DXGI_FORMAT_BC5_UNORM),
            None
        );
        assert_eq!(
            State::classify_omm_alpha_tex(D3D12_RESOURCE_FLAG_NONE, DXGI_FORMAT_R8G8_UNORM),
            None
        );
        assert_eq!(
            State::classify_omm_alpha_tex(D3D12_RESOURCE_FLAG_NONE, DXGI_FORMAT_R16G16_FLOAT),
            None
        );
        assert_eq!(
            State::classify_omm_alpha_tex(D3D12_RESOURCE_FLAG_NONE, DXGI_FORMAT_R11G11B10_FLOAT),
            None
        );
        assert_eq!(
            State::classify_omm_alpha_tex(D3D12_RESOURCE_FLAG_NONE, DXGI_FORMAT_B5G6R5_UNORM),
            None
        );
        assert_eq!(
            State::classify_omm_alpha_tex(D3D12_RESOURCE_FLAG_NONE, DXGI_FORMAT_R16_UNORM),
            Some(false)
        );
        assert_eq!(super::omm_alpha_channel_for_fmt(DXGI_FORMAT_R16_UNORM.0 as u32), 0);
        assert_eq!(
            State::classify_omm_alpha_tex(D3D12_RESOURCE_FLAG_NONE, DXGI_FORMAT_BC3_UNORM),
            Some(true)
        );
        assert_eq!(
            State::classify_omm_alpha_tex(D3D12_RESOURCE_FLAG_NONE, DXGI_FORMAT_BC7_UNORM),
            Some(true)
        );
        assert_eq!(
            State::classify_omm_alpha_tex(D3D12_RESOURCE_FLAG_NONE, DXGI_FORMAT_R8G8B8A8_UNORM),
            Some(true)
        );
        assert_eq!(
            State::classify_omm_alpha_tex(D3D12_RESOURCE_FLAG_NONE, DXGI_FORMAT_R32_FLOAT),
            None
        );
        assert_eq!(
            State::classify_omm_alpha_tex(D3D12_RESOURCE_FLAG_NONE, DXGI_FORMAT_R16_FLOAT),
            None
        );
        assert_eq!(
            State::classify_omm_alpha_tex(D3D12_RESOURCE_FLAG_NONE, DXGI_FORMAT_R32_UINT),
            None
        );
        assert_eq!(
            State::classify_omm_alpha_tex(D3D12_RESOURCE_FLAG_NONE, DXGI_FORMAT_R16_UINT),
            None
        );
        assert_eq!(
            State::classify_omm_alpha_tex(D3D12_RESOURCE_FLAG_NONE, DXGI_FORMAT_R8_UINT),
            None
        );
        assert_eq!(
            State::classify_omm_alpha_tex(D3D12_RESOURCE_FLAG_NONE, DXGI_FORMAT_D32_FLOAT),
            None
        );
        assert_eq!(
            State::classify_omm_alpha_tex(D3D12_RESOURCE_FLAG_NONE, DXGI_FORMAT_BC4_UNORM),
            Some(false)
        );
        assert_eq!(
            State::classify_omm_alpha_tex(D3D12_RESOURCE_FLAG_NONE, DXGI_FORMAT_R8_UNORM),
            Some(false)
        );

        let base_desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 128,
            Height: 72,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        assert_eq!(State::classify_omm_alpha_desc(&base_desc), None);
        let mut single_mip_square = base_desc;
        single_mip_square.Width = 256;
        single_mip_square.Height = 256;
        assert_eq!(State::classify_omm_alpha_desc(&single_mip_square), Some(false));
        let mut mipmapped_rgba = base_desc;
        mipmapped_rgba.MipLevels = 4;
        assert_eq!(State::classify_omm_alpha_desc(&mipmapped_rgba), Some(true));
        let mut bc3_single = base_desc;
        bc3_single.Format = DXGI_FORMAT_BC3_UNORM;
        assert_eq!(State::classify_omm_alpha_desc(&bc3_single), Some(true));

        let mut vt_cache = base_desc;
        vt_cache.Width = 5808;
        vt_cache.Height = 5808;
        vt_cache.MipLevels = 1;
        vt_cache.Format = DXGI_FORMAT_BC1_UNORM;
        assert_eq!(State::classify_omm_alpha_desc(&vt_cache), None);

        let mut pot_1024 = vt_cache;
        pot_1024.Width = 1024;
        pot_1024.Height = 1024;
        assert_eq!(State::classify_omm_alpha_desc(&pot_1024), Some(true));

        let mut pot_2048 = vt_cache;
        pot_2048.Width = 2048;
        pot_2048.Height = 2048;
        assert_eq!(State::classify_omm_alpha_desc(&pot_2048), Some(true));

        assert_eq!(super::omm_alpha_channel_for_fmt(DXGI_FORMAT_R8_UNORM.0 as u32), 0);
        assert_eq!(super::omm_alpha_channel_for_fmt(DXGI_FORMAT_BC4_UNORM.0 as u32), 0);
        assert_eq!(super::omm_alpha_channel_for_fmt(DXGI_FORMAT_BC3_UNORM.0 as u32), 3);
        assert_eq!(super::omm_alpha_channel_for_fmt(DXGI_FORMAT_BC7_UNORM.0 as u32), 3);
        assert!((super::DEFAULT_OMM_ALPHA_CUTOFF - 0.1).abs() < 1e-6);
    }

    #[test]
    fn read_omm_bytes_reads_local_bytes_and_empty_slice() {
        use crate::draw::State;
        let payload = [0x11u8, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];
        let mut out = [0u8; 8];
        assert!(State::read_omm_bytes(payload.as_ptr() as u64, &mut out));
        assert_eq!(out, payload);
        let mut empty = [];
        assert!(State::read_omm_bytes(0, &mut empty));
    }
}
