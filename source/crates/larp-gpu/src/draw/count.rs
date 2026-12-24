//! What the title's draws and dispatches have in common with the one before
//! them, and which of them do nothing (`LARP_DRAW_COUNT=1`, off by default):
//! the numbers needed to decide whether neighbouring calls can be made one and
//! whether some can be left out. Every 300 frames some lines `draw count:`
//! ([`report`]).
//!
//! **What is compared.** Each call the host list is given ([`direct`],
//! [`indirect`]: behind the bind, so with what the host really has) against
//! the call before it in the same host list. First what both must share to be
//! one call at all ([`Call::state`]): kind, host pipeline and its root
//! signature, heaps, targets, viewports, scissors, blend factor, stencil
//! reference, topology, depth bounds and quad mask. Then whether anything was
//! recorded between ([`event`]). Then, thing by thing ([`Item`]), what the
//! pipeline's programs read: the root constants they take (only those dwords),
//! root views, every table entry they name **by the record in it**, not by
//! where the table lies, and the vertex and index buffers the pipeline reads.
//! A table a program is known to pick from by a number is compared by all the
//! records its layout names ([`contents`]), so that one filled anew at the same
//! address is another table. A pick that is not marked is not known here (a
//! raw buffer out of a range by a computed number): [`WHOLE`] says of how many
//! equal calls all the tables' records are the same, which holds for any pick.
//!
//! What is *not* seen: work of the layer's own between two calls (its copies
//! ahead of a draw), which joining would have to move, and what a program
//! makes of the number of its draw or instance. Two records that describe the
//! same view but were made apart count as different.
//!
//! **Calls that do nothing.** Of a direct call the numbers are at hand. Of an
//! indirect one only the card knows them: in two frames of eight, for one place
//! in eight ([`chosen`]), the records just executed (and their count) are copied
//! into a buffer of the list's that stays mapped, and read when the list's
//! flight has landed ([`landed`]). Nothing waits for that. The copy stands
//! between two barriers. The first waits for all before it (a barrier must
//! take in what the last one on the same buffer let go on, which may be one of
//! the layer's own); the second ends where the execution was, so the title's
//! own barriers order what they did before.
//!
//! **Cost.** Off: one look at a flag at each place. On: work for every call on
//! the recording threads, and the copies and barriers above on the card: never
//! on in a run whose frame times are to be judged. Each list counts for itself;
//! at its close the counts go onto a stack without a lock ([`DONE`]), which the
//! presenting thread empties. Only that thread and the ones that land flights
//! share a lock ([`PLACES`]).

use super::{Root, State};
use crate::host::HostList;
use crate::listcount::N;
use crate::pipeline::host::HostPipeline;
use larp_shader::{ResourceType, RootType, UsedResource};
use std::cell::Cell;
use std::collections::HashMap;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicPtr, AtomicU32, AtomicU64, Ordering::*};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::Interface;

const VARIABLE: &str = "LARP_DRAW_COUNT";

/// Whether the calls are counted (`LARP_DRAW_COUNT=1`), read once.
#[inline(always)]
pub(crate) fn on() -> bool {
    #[cfg(test)]
    if tests::FORCED.get() {
        return true;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    if let Some(&on) = ON.get() {
        return on;
    }
    asked(&ON)
}

#[cold]
#[inline(never)]
fn asked(on: &OnceLock<bool>) -> bool {
    *on.get_or_init(|| {
        let on = larp_core::switch::word(VARIABLE, &["0", "1"]) == Some("1");
        if on {
            tracing::info!("draw count: draws and dispatches are compared with their neighbours ({VARIABLE}=1); slower");
        }
        on
    })
}

// ---------------------------------------------------------------------------
// What is counted.

/// The kinds of calls, each direct and (one more) indirect.
const KINDS: [&str; 8] = [
    "plain, direct",
    "plain, indirect",
    "indexed, direct",
    "indexed, indirect",
    "mesh, direct",
    "mesh, indirect",
    "compute, direct",
    "compute, indirect",
];
pub(crate) const PLAIN: usize = 0;
pub(crate) const INDEXED: usize = 2;
pub(crate) const MESH: usize = 4;
pub(crate) const COMPUTE: usize = 6;

/// A kind, whether direct or not.
fn plainly(kind: usize) -> usize {
    kind & !1
}

/// Each count's place in a row of them, one after another, as wide as said.
macro_rules! counts {
    ($($(#[$doc:meta])* $name:ident: $width:literal,)*) => {
        #[allow(non_camel_case_types, clippy::upper_case_acronyms)]
        enum Order { $($name,)* END }
        const WIDTHS: [usize; Order::END as usize] = [$($width),*];
        const fn place(of: usize) -> usize {
            let (mut at, mut i) = (0, 0);
            while i < of {
                at += WIDTHS[i];
                i += 1;
            }
            at
        }
        $($(#[$doc])* const $name: usize = place(Order::$name as usize);)*
        const COUNTS: usize = place(Order::END as usize);
    };
}

counts! {
    CALLS: 1,
    /// The first call of its host list.
    FIRST: 1,
    /// The call before differs in this ([`STATE`]), the first of them that does.
    OTHER_STATE: 7,
    /// The state is the same, whatever was between.
    SAME_STATE: 1,
    /// Of these: nothing between but barriers.
    BEHIND_BARRIERS: 1,
    /// Of these: other work between.
    BEHIND_WORK: 1,
    /// The barrier calls between those behind barriers only, and the barriers.
    BARRIER_CALLS: 1,
    BARRIERS: 1,
    /// Of those behind barriers only: everything it reads is the same too.
    BARRIERS_EQUAL: 1,
    /// Of the same state: a pipeline was set again between.
    PIPELINE_AGAIN: 1,
    /// The same state, nothing between: a **neighbour**. From here on of these.
    NEIGHBOURS: 1,
    /// What differs ([`DIFFERENCES`]).
    DIFFERS: 11,
    /// Of those that differ in root constants only: in one dword, two, three
    /// or four, more.
    DWORDS: 4,
    /// Of the equal ones: a table lies elsewhere, with the same in it.
    MOVED: 1,
    /// Of the equal ones: every record of every table is the same too, also
    /// those the program is not known to read.
    WHOLE: 1,
    /// Of the equal direct ones: the same numbers (vertices, groups) too.
    SAME_NUMBERS: 1,
    /// Things compared, and those that differed.
    ITEMS: 1,
    ITEMS_DIFFER: 1,
    /// Indirect: where the records lie to those before ([`PLACES_OF`]), of the
    /// equal ones; of the others.
    LIES_EQUAL: 5,
    LIES_OTHER: 5,
    /// Either of the two takes its number of records from a buffer.
    COUNTED: 1,
    /// Equal, records right behind, no count buffer, executed as made: one
    /// execution with a larger count would do as it stands.
    ONE_CALL: 1,
    /// Equal, one record each, the second further on in the same buffer: one
    /// execution of a signature with a larger stride would do.
    ONE_CALL_GAP: 1,
    /// Runs of neighbours, and of equal ones: 2 long, 3-4, 5-8, 9-16, more.
    RUNS: 5,
    RUNS_EQUAL: 5,
    /// Direct calls of nought vertices, instances or groups.
    NOTHING: 1,
    /// Draws whose scissors are all empty; whose viewports are; with no scissor
    /// set at all; with the scissors emptied for a quad mask.
    SCISSOR_EMPTY: 1,
    VIEWPORT_EMPTY: 1,
    SCISSOR_NONE: 1,
    MASKED: 1,
    /// Indirect: records asked for at most, calls of more than one, with a
    /// count buffer, executed in parts.
    MOST_RECORDS: 1,
    MANY: 1,
    WITH_COUNT: 1,
    IN_PARTS: 1,
    /// Sampled indirect calls that landed; those of which nothing ran; those of
    /// them because the count was nought.
    READ: 1,
    READ_ZERO: 1,
    READ_COUNT_ZERO: 1,
    /// The records of the sampled calls that were to run, and those of nought.
    RECORDS: 1,
    RECORDS_ZERO: 1,
    /// Read calls by who writes the records' memory ([`WRITERS`]), and of
    /// each those of which nothing ran.
    WRITTEN: 3,
    WRITTEN_ZERO: 3,
    /// A place read in a frame and the next: nought then; and still.
    THEN_ZERO: 1,
    STAYED_ZERO: 1,
    /// Not nought then; and nought now.
    THEN_SOME: 1,
    BECAME_ZERO: 1,
    /// As the first two, by the records' address and the pipeline in place of
    /// the place.
    THEN_ZERO_AT: 1,
    STAYED_ZERO_AT: 1,
}

const STATE: [&str; 7] =
    ["kind", "pipeline", "heaps", "targets", "viewport or scissor", "blend, stencil, depth bounds or quad mask", "topology"];

/// What may differ between two neighbours. [`EQUAL`] is none of it.
const DIFFERENCES: [&str; 11] = [
    "nothing",
    "root constants only",
    "one constant buffer address only",
    "several constant buffer addresses only",
    "root constants and constant buffer addresses",
    "vertex or index buffer only",
    "root shader or unordered views only",
    "one table only",
    "several tables only",
    "samplers only",
    "several of these",
];
const EQUAL: usize = 0;
const CONSTANTS: usize = 1;
const ONE_BUFFER: usize = 2;
const BUFFERS: usize = 3;
const CONSTANTS_AND_BUFFERS: usize = 4;
const INPUTS: usize = 5;
const VIEWS: usize = 6;
const ONE_TABLE: usize = 7;
const TABLES: usize = 8;
const SAMPLERS: usize = 9;
const MIXED: usize = 10;

const PLACES_OF: [&str; 5] =
    ["right behind", "further on in the same buffer", "the same records", "before them in the buffer", "in another buffer"];
const BEHIND: usize = 0;
const FURTHER: usize = 1;
const THE_SAME: usize = 2;
const BEFORE: usize = 3;
const ELSEWHERE: usize = 4;

const WRITERS: [&str; 3] = ["memory only the card has", "memory a shader may write", "the processor alone"];

/// What a list counts of its own, whatever the kind of call.
const SETS: [&str; 4] = ["pipeline sets", "of them changing nothing", "root signature sets", "and of them changing nothing"];

/// The kinds of argument a command signature may hold, by type; the last is
/// any not among them.
const ARGUMENTS: [(u32, &str); 12] = [
    (0, "draw"),
    (1, "indexed draw"),
    (2, "dispatch"),
    (105, "single-pass dispatch"),
    (10, "mesh dispatch"),
    (3, "vertex buffer view"),
    (4, "index buffer view"),
    (5, "root constant"),
    (6, "root constant buffer view"),
    (7, "root shader resource view"),
    (8, "root unordered access view"),
    (u32::MAX, "another"),
];

/// Executions of signatures by argument, and last those of several arguments,
/// which do not run.
const SIGNED: usize = ARGUMENTS.len() + 1;

/// A pair of shaders (a pipeline's) and its calls: all, neighbours, equal
/// ones, equal but for constants, equal but for one constant buffer.
struct Pair {
    pipeline: usize,
    name: Arc<str>,
    kind: usize,
    calls: [u32; 5],
}

/// What one list counted, on its way to the report.
struct Counts {
    by: [[u32; COUNTS]; 8],
    sets: [u32; 4],
    signed: [u32; SIGNED],
    /// Of a list that was written down and translated after: the lighting's.
    helper: bool,
    pairs: Vec<Pair>,
    next: *mut Counts,
}

impl Counts {
    fn new(helper: bool) -> Box<Counts> {
        Box::new(Counts { by: [[0; COUNTS]; 8], sets: [0; 4], signed: [0; SIGNED], helper, pairs: Vec::new(), next: null_mut() })
    }
}

// SAFETY: `next` is only followed by who took the whole stack.
unsafe impl Send for Counts {}

/// The counts of closed lists, newest first: lists push, the report takes all
/// at once, so no node is ever taken while another thread looks at it.
static DONE: AtomicPtr<Counts> = AtomicPtr::new(null_mut());

fn push(onto: &AtomicPtr<Counts>, counts: Box<Counts>) {
    let new = Box::into_raw(counts);
    let mut head = onto.load(Relaxed);
    loop {
        // SAFETY: ours alone until it is on the stack.
        unsafe { (*new).next = head };
        match onto.compare_exchange_weak(head, new, Release, Relaxed) {
            Ok(_) => return,
            Err(now) => head = now,
        }
    }
}

fn drain(from: &AtomicPtr<Counts>, mut each: impl FnMut(Box<Counts>)) {
    let mut at = from.swap(null_mut(), Acquire);
    while !at.is_null() {
        // SAFETY: pushed from a box, and off the stack: ours alone.
        let counts = unsafe { Box::from_raw(at) };
        at = counts.next;
        each(counts);
    }
}

// ---------------------------------------------------------------------------
// What is recorded between two calls.

/// Of this thread so far: barrier calls, barriers, other work, pipelines set.
type Events = [u32; 4];

thread_local! {
    static EVENTS: Cell<Events> = const { Cell::new([0; 4]) };
}

/// `n` of `what` are recorded into the list this thread records
/// (`crate::listcount::add`, which every method of a list tells).
#[inline(always)]
pub(crate) fn event(what: N, n: u64) {
    if on() {
        noted(what, n);
    }
}

#[inline(never)]
fn noted(what: N, n: u64) {
    let at = match what {
        N::BarrierCalls => 0,
        N::Barriers => 1,
        N::Copies | N::Others | N::Outside => 2,
        N::Pipelines => 3,
        _ => return,
    };
    let mut events = EVENTS.get();
    events[at] = events[at].wrapping_add(n as u32);
    EVENTS.set(events);
}

/// The address of a thread's events: which thread it is.
fn thread() -> usize {
    EVENTS.with(|e| std::ptr::from_ref(e) as usize)
}

// ---------------------------------------------------------------------------
// One call.

/// A thing a call reads: what kind of thing and which ([`item`]), and what is
/// there.
type Item = (u32, u64);

const CONSTANT: u32 = 0;
const ROOT_BUFFER: u32 = 1;
const ROOT_VIEW: u32 = 2;
const TABLE_BUFFER: u32 = 3;
const TABLE_VIEW: u32 = 4;
const TABLE_SAMPLER: u32 = 5;
const TABLE: u32 = 6;
const VERTICES: u32 = 7;
const INDICES: u32 = 8;
/// Not an [`Item`]: all of a table, for [`Call::whole`].
const ALL_TABLES: u32 = 9;

/// The thing of class `class` in root parameter `slot`, its dword `at`.
const fn item(class: u32, slot: u8, at: u32) -> u32 {
    let at = if at > 0xF_FFFF { 0xF_FFFF } else { at };
    class << 28 | (slot as u32) << 20 | at
}
fn class_of(item: u32) -> u32 {
    item >> 28
}
fn slot_of(item: u32) -> u32 {
    item >> 20 & 0xFF
}

/// What the programs of `p` read through the root arguments, as [`item`]s,
/// each once, in order.
fn reads_of(p: &HostPipeline, reads: &mut Vec<u32>) {
    reads.clear();
    for stage in &p.stages {
        let t = stage.translated();
        let ours = larp_shader::emit::sites::SLOT_RTAS;
        reads.extend(stage.root_cbvs.iter().filter(|v| v.0 < ours).map(|v| item(ROOT_BUFFER, v.0, 0)));
        reads.extend(stage.root_srvs.iter().chain(&stage.root_uavs).filter(|v| v.0 < ours).map(|v| item(ROOT_VIEW, v.0, 0)));
        // (Any entry of these may be read.)
        reads.extend(stage.plan.tables.iter().filter(|t| t.every_slot || !t.indexed.is_empty()).map(|t| item(TABLE, t.slot, 0)));
        reads.extend(stage.plan.tables.iter().map(|t| item(ALL_TABLES, t.slot, 0)));
        // (Of a range `used` names the first alone; these are fixed places too.)
        let halves = t.host.half_views.iter().map(|&(slot, dword)| (slot, dword & !7));
        let slots = t.host.slot_views.iter().filter(|v| v.1 < 1 << 16).map(|&(slot, entry)| (slot, entry * 8));
        program_reads(&t.host.user_data, &t.used, halves.chain(slots), reads);
    }
    reads.sort_unstable();
    reads.dedup();
}

/// The root constants among a program's user data, the table entries among
/// the resources it uses, and those of `more` (root parameter, dword of the
/// view) that are not among these.
fn program_reads(
    user: &[larp_shader::emit::UserData],
    used: &[UsedResource],
    more: impl Iterator<Item = (u8, u32)>,
    reads: &mut Vec<u32>,
) {
    reads.extend(user.iter().filter(|u| u.root == RootType::Constants).map(|u| item(CONSTANT, u.slot, u.dword)));
    for u in used.iter().filter(|u| u.root == RootType::Table) {
        let class = match u.kind {
            ResourceType::Cbv => TABLE_BUFFER,
            ResourceType::Sampler => TABLE_SAMPLER,
            _ => TABLE_VIEW,
        };
        reads.push(item(class, u.slot, u.table_offset_dwords));
    }
    let known = |m: &(u8, u32)| used.iter().any(|u| u.root == RootType::Table && (u.slot, u.table_offset_dwords) == *m);
    reads.extend(more.filter(|m| !known(m)).map(|(slot, dword)| item(TABLE_VIEW, slot, dword)));
}

/// The records of the table at `start` in root parameter `slot`, all its
/// layout names; without a layout, where it lies.
fn contents(state: &State, compute: bool, slot: u32, start: u64, heap: Option<&crate::descriptor::Heap>) -> u64 {
    let described = (state.table_slots[usize::from(compute)].get(slot as usize))
        .filter(|t| t.table == start)
        .map_or(crate::tablefill::Described::None, |t| t.described);
    let mut entries = Vec::new();
    let (Some(heap), Some(_)) = (heap.filter(|h| !h.samplers()), crate::tablefill::entries(described, &mut entries)) else {
        return mix(3, start);
    };
    entries.iter().fold(4, |hash, e| {
        let k = u64::from(e & crate::tablefill::INDEX);
        let handle = start + k * 32;
        // (An entry past the heap's end is the null slot.)
        let words = if handle + 32 <= heap.end() { crate::descriptor::read_record_words(handle) } else { Default::default() };
        words.into_iter().fold(mix(hash, k), mix)
    })
}

fn mix(hash: u64, word: u64) -> u64 {
    (hash.rotate_left(5) ^ word).wrapping_mul(0x517C_C1B7_2722_0A95)
}
fn mixed(words: impl IntoIterator<Item = u64>) -> u64 {
    words.into_iter().fold(0x9E37_79B9, mix)
}

/// Where an indirect call's records lie.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Records {
    buffer: usize,
    at: u64,
    stride: u32,
    most: u32,
    counted: bool,
    parts: bool,
}

/// One call, as it is compared.
#[derive(Default)]
struct Call {
    /// In the order of [`STATE`].
    state: [u64; STATE.len()],
    items: Vec<Item>,
    /// Where the tables it reads lie.
    tables: u64,
    /// All their records ([`contents`]).
    whole: u64,
    /// Of a direct call: its own numbers.
    numbers: [u32; 5],
    records: Option<Records>,
    events: Events,
    thread: usize,
}

/// What `state` has for a call of `kind` whose programs read `reads` and the
/// vertex buffers `slots`, into `call`. `(pipeline, root)`: the host's.
fn describe(call: &mut Call, state: &State, kind: usize, (pipeline, root): (usize, usize), reads: &[u32], slots: u32) {
    let compute = plainly(kind) == COMPUTE;
    let words = |v: &[u64]| mixed(v.iter().copied());
    let floats = |v: &[f32]| mixed(v.iter().map(|f| u64::from(f.to_bits())));
    let view = |r: &crate::descriptor::RtvRecord| {
        const { assert!(size_of::<crate::descriptor::RtvRecord>() == 40) };
        // SAFETY: a record is five words with no padding (`repr(C)`: two u32, an
        // address, six u32).
        let w: [u64; 5] = unsafe { std::mem::transmute_copy(r) };
        words(&w)
    };
    let maybe = |v: Option<u64>| v.map_or(1, |v| mix(2, v));
    call.state = [kind as u64, words(&[pipeline as u64, root as u64]), words(&state.heaps.map(|h| h as u64)), 0, 0, 0, 0];
    if !compute {
        call.state[3] = mixed(
            (state.target_handles.iter().copied())
                .chain(state.targets.iter().map(|&t| t as u64))
                .chain([u64::MAX, state.depth_handle, state.depth as u64])
                .chain(state.target_views.iter().chain(&state.depth_view).map(view)),
        );
        call.state[4] = mixed(
            (state.viewports.iter())
                .map(|v| floats(&[v.TopLeftX, v.TopLeftY, v.Width, v.Height, v.MinDepth, v.MaxDepth]))
                .chain([u64::MAX])
                .chain(state.scissors.iter().map(|r| mixed([r.left, r.top, r.right, r.bottom].map(|n| n as u64)))),
        );
        call.state[5] = words(&[
            maybe(state.blend.map(|b| floats(&b))),
            maybe(state.stencil.map(u64::from)),
            maybe(state.depth_bounds.map(|b| floats(&b))),
            maybe(state.quad_mask),
        ]);
        call.state[6] = u64::from(state.topology);
    }
    let roots = state.roots_ref(compute);
    call.items.clear();
    (call.tables, call.whole) = (0, 0);
    // The last table looked at: its root parameter, its start, its heap.
    let mut table: Option<(u32, u64, Option<&crate::descriptor::Heap>)> = None;
    for &read in reads {
        let (class, slot, at) = (class_of(read), slot_of(read), read & 0xF_FFFF);
        let value = match (class, roots.get(slot as usize)) {
            (CONSTANT, Some(Root::Constants(c))) => c.get(at as usize).map_or(0, |&c| u64::from(c)),
            (ROOT_BUFFER | ROOT_VIEW, Some(&Root::View(address, size))) => words(&[address, size]),
            (TABLE | ALL_TABLES, Some(&Root::Table(start))) => match state.heap_of(start) {
                // (Samplers are compared one by one; no layout describes them.)
                Some(heap) if class == ALL_TABLES && heap.samplers() => 0,
                heap => contents(state, compute, slot, start, heap),
            },
            (TABLE_BUFFER | TABLE_VIEW | TABLE_SAMPLER, Some(&Root::Table(start))) => {
                if table.is_none_or(|t| (t.0, t.1) != (slot, start)) {
                    table = Some((slot, start, state.heap_of(start)));
                }
                call.tables = mix(call.tables, start);
                let handle = start + u64::from(at) * 4;
                match table.and_then(|t| t.2) {
                    Some(heap) if heap.samplers() && handle + 16 <= heap.end() => {
                        mixed(crate::descriptor::read_record::<4>(handle).map(u64::from))
                    }
                    Some(heap) if !heap.samplers() && handle + 32 <= heap.end() => {
                        words(&crate::descriptor::read_record_words(handle))
                    }
                    // No record of ours to look at: by where it is.
                    _ => mix(3, handle),
                }
            }
            _ => 0,
        };
        if class == ALL_TABLES {
            call.whole = mix(call.whole, value);
        } else {
            call.items.push((read, value));
        }
    }
    if !compute {
        for slot in (0..32u8).filter(|s| slots & 1 << s != 0) {
            let v = state.vertex[usize::from(slot)];
            call.items.push((item(VERTICES, slot, 0), words(&[v.address, u64::from(v.size) << 32 | u64::from(v.stride)])));
        }
        if plainly(kind) == INDEXED {
            let v = state.index;
            call.items.push((item(INDICES, 0, 0), words(&[v.address, u64::from(v.size) << 32 | u64::from(v.format)])));
        }
    }
}

/// How a call that shares the state of the one before differs from it: in
/// what ([`DIFFERENCES`]), root constants, things in all.
#[derive(Debug, PartialEq, Eq)]
struct Difference {
    what: usize,
    dwords: u32,
    items: u32,
}

/// Both have the same pipeline, so the same items in the same order.
fn difference(before: &[Item], now: &[Item]) -> Difference {
    debug_assert_eq!(before.len(), now.len());
    let mut by = [0u32; 9];
    let mut tables = [0u64; 4];
    for (_, b) in before.iter().zip(now).filter(|(a, b)| a != b) {
        by[class_of(b.0) as usize] += 1;
        if matches!(class_of(b.0), TABLE_VIEW | TABLE) {
            let slot = slot_of(b.0) as usize;
            tables[slot / 64] |= 1 << (slot % 64);
        }
    }
    let tables: u32 = tables.iter().map(|t| t.count_ones()).sum();
    let constants = by[CONSTANT as usize];
    let buffers = by[ROOT_BUFFER as usize] + by[TABLE_BUFFER as usize];
    let inputs = by[VERTICES as usize] + by[INDICES as usize];
    let (views, samplers) = (by[ROOT_VIEW as usize], by[TABLE_SAMPLER as usize]);
    let what = match (constants > 0, buffers, inputs > 0, views > 0, tables, samplers > 0) {
        (false, 0, false, false, 0, false) => EQUAL,
        (true, 0, false, false, 0, false) => CONSTANTS,
        (false, 1, false, false, 0, false) => ONE_BUFFER,
        (false, _, false, false, 0, false) => BUFFERS,
        (true, _, false, false, 0, false) => CONSTANTS_AND_BUFFERS,
        (false, 0, true, false, 0, false) => INPUTS,
        (false, 0, false, true, 0, false) => VIEWS,
        (false, 0, false, false, 1, false) => ONE_TABLE,
        (false, 0, false, false, _, false) => TABLES,
        (false, 0, false, false, 0, true) => SAMPLERS,
        _ => MIXED,
    };
    Difference { what, dwords: constants, items: by.iter().sum() }
}

/// Where `now`'s records lie to `before`'s.
fn lies(before: &Records, now: &Records) -> usize {
    let end = before.at + u64::from(before.stride) * u64::from(before.most);
    if before.buffer != now.buffer {
        ELSEWHERE
    } else if before.at == now.at {
        THE_SAME
    } else if now.at == end && before.stride == now.stride {
        BEHIND
    } else if now.at > before.at {
        FURTHER
    } else {
        BEFORE
    }
}

fn run_bucket(length: u32) -> Option<usize> {
    match length {
        0 | 1 => None,
        2 => Some(0),
        3 | 4 => Some(1),
        5..=8 => Some(2),
        9..=16 => Some(3),
        _ => Some(4),
    }
}

// ---------------------------------------------------------------------------
// One list.

/// What a host list counts while it is recorded.
#[derive(Default)]
struct Walk {
    counts: Option<Box<Counts>>,
    before: Call,
    now: Call,
    /// `before` is a call of this recording, of this kind.
    any: bool,
    kind: usize,
    /// How long the run of neighbours, and of equal ones, is that it ends.
    run: u32,
    run_equal: u32,
    /// All the pipelines called so far, in order: the same in two frames whose
    /// lists go the same way.
    rolled: u64,
    signatures: [usize; 2],
    reads: Vec<u32>,
}

impl Walk {
    fn counts(&mut self) -> &mut Counts {
        self.counts.get_or_insert_with(|| Counts::new(crate::list::translating()))
    }

    /// The runs that end behind `before`.
    fn end_runs(&mut self, neighbours: bool, equal: bool) {
        let kind = self.kind;
        for (over, length, count) in [(neighbours, self.run, RUNS), (equal, self.run_equal, RUNS_EQUAL)] {
            if over && let Some(bucket) = run_bucket(length) {
                self.counts().by[kind][count + bucket] += 1;
            }
        }
    }

    /// `self.now` was recorded, of `kind`, with the title's pipeline `title`,
    /// the host's `pipeline`, called `name`: compared with the call before it.
    fn call(&mut self, kind: usize, title: usize, pipeline: usize, name: &Arc<str>) {
        let any = std::mem::replace(&mut self.any, true);
        let (before, now) = (&self.before, &self.now);
        let mut add = [0u32; COUNTS];
        add[CALLS] = 1;
        let mut neighbour = None;
        if !any {
            add[FIRST] = 1;
        } else if let Some(other) = (0..STATE.len()).find(|&i| before.state[i] != now.state[i]) {
            add[OTHER_STATE + other] = 1;
        } else {
            add[SAME_STATE] = 1;
            let between: Events = std::array::from_fn(|i| now.events[i].wrapping_sub(before.events[i]));
            let differs = difference(&before.items, &now.items);
            let equal = differs.what == EQUAL;
            add[PIPELINE_AGAIN] = u32::from(between[3] > 0);
            if before.thread != now.thread || between[2] > 0 {
                add[BEHIND_WORK] = 1;
            } else if between[0] > 0 {
                add[BEHIND_BARRIERS] = 1;
                add[BARRIER_CALLS] = between[0];
                add[BARRIERS] = between[1];
                add[BARRIERS_EQUAL] = u32::from(equal);
            } else {
                add[NEIGHBOURS] = 1;
                add[DIFFERS + differs.what] = 1;
                add[ITEMS] = now.items.len() as u32;
                add[ITEMS_DIFFER] = differs.items;
                if differs.what == CONSTANTS {
                    let bucket = match differs.dwords {
                        1 => 0,
                        2 => 1,
                        3 | 4 => 2,
                        _ => 3,
                    };
                    add[DWORDS + bucket] = 1;
                }
                if equal {
                    add[MOVED] = u32::from(before.tables != now.tables);
                    add[WHOLE] = u32::from(before.whole == now.whole);
                    add[SAME_NUMBERS] = u32::from(now.records.is_none() && before.numbers == now.numbers);
                }
                if let (Some(b), Some(n)) = (&before.records, &now.records) {
                    let lies = lies(b, n);
                    add[if equal { LIES_EQUAL } else { LIES_OTHER } + lies] = 1;
                    let counted = b.counted || n.counted;
                    add[COUNTED] = u32::from(counted);
                    if equal && !counted && !b.parts && !n.parts {
                        add[ONE_CALL] = u32::from(lies == BEHIND);
                        // (A larger stride serves one record each.)
                        let apart = n.at.wrapping_sub(b.at);
                        let fits = apart >= u64::from(b.stride) && apart.is_multiple_of(4) && b.stride == n.stride;
                        add[ONE_CALL_GAP] = u32::from(lies == FURTHER && b.most == 1 && n.most == 1 && fits);
                    }
                }
                neighbour = Some(differs.what);
            }
        }
        if let Some(r) = &now.records {
            add[MOST_RECORDS] = r.most;
            add[MANY] = u32::from(r.most > 1);
            add[WITH_COUNT] = u32::from(r.counted);
            add[IN_PARTS] = u32::from(r.parts);
        }
        let equal = neighbour == Some(EQUAL);
        self.end_runs(neighbour.is_none(), !equal);
        self.run = if neighbour.is_some() { self.run + 1 } else { 1 };
        self.run_equal = if equal { self.run_equal + 1 } else { 1 };
        self.kind = kind;
        self.rolled = mixed([self.rolled, title as u64, kind as u64]);
        let counts = self.counts();
        for (sum, n) in counts.by[kind].iter_mut().zip(add) {
            *sum = sum.saturating_add(n);
        }
        let of = match neighbour {
            Some(EQUAL) => [1, 1, 1, 0, 0],
            Some(CONSTANTS) => [1, 1, 0, 1, 0],
            Some(ONE_BUFFER) => [1, 1, 0, 0, 1],
            Some(_) => [1, 1, 0, 0, 0],
            None => [1, 0, 0, 0, 0],
        };
        // (From the end: a neighbour's pipeline was looked for just before.)
        match counts.pairs.iter_mut().rev().find(|p| p.pipeline == pipeline && p.kind == kind) {
            Some(pair) => pair.calls.iter_mut().zip(of).for_each(|(sum, n)| *sum += n),
            None => counts.pairs.push(Pair { pipeline, name: name.clone(), kind, calls: of }),
        }
        std::mem::swap(&mut self.before, &mut self.now);
    }

    fn add(&mut self, kind: usize, what: usize) {
        self.counts().by[kind][what] += 1;
    }

    /// The recording ends: what it counted.
    fn end(&mut self) -> Option<Box<Counts>> {
        self.end_runs(true, true);
        self.any = false;
        (self.run, self.run_equal, self.rolled, self.signatures) = (0, 0, 0, [0; 2]);
        self.counts.take()
    }
}

/// A host list's part of the count. (Its lock is the list's own: whoever
/// records it, closes it or lands it, never two at once.)
#[derive(Default)]
pub(crate) struct OnList(Mutex<(Walk, Samples)>);

impl OnList {
    fn lock(&self) -> MutexGuard<'_, (Walk, Samples)> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// For a list taken into use again.
    pub(crate) fn reset(&self) {
        if on() {
            let mut it = self.lock();
            drop(it.0.end());
            it.1.taken.clear();
        }
    }
}

/// A direct call of `kind` was given to `list` with these numbers: vertices or
/// indices, instances, first, base, first instance; or the groups.
#[inline(always)]
pub(crate) fn direct(state: &State, list: &HostList, kind: usize, numbers: [u32; 5]) {
    if on() {
        counted(state, list, kind, numbers, None);
    }
}

/// An indirect call of `kind` (the PC's numbers, as `State::execute_indirect`
/// has them) was given to `list`: at most `most` records `stride` bytes apart
/// at `at` of `buffer`, from the host's copy `copy` of the title's memory at
/// `address`; `count`: the count buffer and the count's place in it. `parts`:
/// executed in parts, out of a buffer of the layer's.
#[expect(clippy::too_many_arguments, reason = "one call site, all of them the call's own")]
#[inline(always)]
pub(crate) fn indirect(
    state: &State,
    list: &HostList,
    (kind, stride, most): (u32, u32, u32),
    copy: &crate::shadow::Shadow,
    address: u64,
    (buffer, at): (&ID3D12Resource, u64),
    count: Option<(&ID3D12Resource, u64)>,
    parts: bool,
) {
    if on() {
        let kind = 1 + match kind {
            0 => PLAIN,
            1 => INDEXED,
            2 => COMPUTE,
            _ => MESH,
        };
        let records = Records { buffer: buffer.as_raw() as usize, at, stride, most, counted: count.is_some(), parts };
        let source = Source { buffer, count, address, card: copy.owned() };
        counted(state, list, kind, [1; 5], Some((records, source)));
    }
}

/// What an indirect call reads its records from.
struct Source<'a> {
    buffer: &'a ID3D12Resource,
    count: Option<(&'a ID3D12Resource, u64)>,
    /// The records in the title's memory.
    address: u64,
    /// That memory is the card's alone.
    card: bool,
}

#[inline(never)]
fn counted(state: &State, list: &HostList, kind: usize, numbers: [u32; 5], indirect: Option<(Records, Source<'_>)>) {
    let Some((_, p)) = &state.cached_pipeline else { return };
    let mut it = list.counted.lock();
    let (walk, samples) = &mut *it;
    let mut reads = std::mem::take(&mut walk.reads);
    reads_of(p, &mut reads);
    describe(&mut walk.now, state, kind, (state.host_pipeline, p.root.as_raw() as usize), &reads, p.slots);
    walk.reads = reads;
    (walk.now.numbers, walk.now.records) = (numbers, indirect.as_ref().map(|i| i.0));
    (walk.now.events, walk.now.thread) = (EVENTS.get(), thread());
    walk.call(kind, state.pipeline, state.host_pipeline, &p.name);
    nothing(walk, state, kind, numbers);
    if let Some((records, source)) = indirect {
        let place = walk.rolled;
        if !records.parts && chosen(place, FRAME.load(Relaxed)) {
            samples.take(&list.list, &list.list7, kind, place, state.pipeline, &records, &source);
        }
    }
}

/// Whether the call can do nothing at all, by what is known when it is recorded.
fn nothing(walk: &mut Walk, state: &State, kind: usize, numbers: [u32; 5]) {
    let whole = match plainly(kind) {
        COMPUTE => &numbers[..3],
        MESH => &numbers[..1],
        _ => &numbers[..2],
    };
    if whole.contains(&0) {
        walk.add(kind, NOTHING);
    }
    if plainly(kind) == COMPUTE {
        return;
    }
    if state.quad_hidden {
        walk.add(kind, MASKED);
    } else if state.scissors.is_empty() {
        walk.add(kind, SCISSOR_NONE);
    } else if state.scissors.iter().all(|r| r.right <= r.left || r.bottom <= r.top) {
        walk.add(kind, SCISSOR_EMPTY);
    }
    // (A height below nought turns the picture over; none set is none.)
    if state.viewports.iter().all(|v| v.Width <= 0.0 || v.Height == 0.0) {
        walk.add(kind, VIEWPORT_EMPTY);
    }
}

/// The title sets `pipeline` on `list`, whose state is `state` still.
#[inline(always)]
pub(crate) fn pipeline_set(state: &State, list: &HostList, pipeline: crate::object::This) {
    if on() {
        // (A set also puts the pipeline's own sample mask back.)
        let same = state.pipeline == pipeline as usize && state.quad_mask.is_none();
        let mut it = list.counted.lock();
        let sets = &mut it.0.counts().sets;
        sets[0] += 1;
        sets[1] += u32::from(same);
    }
}

/// The title sets the root signature `signature` (`side` 0: graphics, 1:
/// compute) on `list`. The host's comes with the pipeline: nothing else is
/// done for it.
pub(crate) fn signature_set(list: &HostList, side: usize, signature: usize) {
    let mut it = list.counted.lock();
    let same = std::mem::replace(&mut it.0.signatures[side], signature) == signature;
    let sets = &mut it.0.counts().sets;
    sets[2] += 1;
    sets[3] += u32::from(same);
}

/// The title executes a command signature of these arguments on `list`.
#[inline(always)]
pub(crate) fn signed<'a>(list: impl FnOnce() -> Option<&'a HostList>, arguments: &[[u32; 4]]) {
    if on()
        && let Some(list) = list()
    {
        let mut it = list.counted.lock();
        let signed = &mut it.0.counts().signed;
        for [kind, ..] in arguments {
            let at = ARGUMENTS.iter().position(|a| a.0 == *kind).unwrap_or(ARGUMENTS.len() - 1);
            signed[at] += 1;
        }
        signed[SIGNED - 1] += u32::from(arguments.len() > 1);
    }
}

// ---------------------------------------------------------------------------
// The records only the card knows.

/// The records copied of one call, at most.
const RECORDS_MOST: u32 = 64;
/// The bytes of a list's read-back buffer.
const ROOM: u64 = 64 << 10;
/// The calls sampled in a frame, at most.
const A_FRAME: u32 = 1024;

/// Frames presented since the start.
static FRAME: AtomicU32 = AtomicU32::new(0);
/// The calls sampled in this frame.
static SAMPLED: AtomicU32 = AtomicU32::new(0);
/// Chosen and not sampled since the last report: the frame's number was
/// reached, or the list's room.
static FULL: AtomicU32 = AtomicU32::new(0);

/// Whether the call at `place` is sampled in `frame`: two frames running of
/// each eight, in those one place of eight, another eighth each time.
fn chosen(place: u64, frame: u32) -> bool {
    frame % 8 < 2 && place >> 40 & 7 == u64::from(frame / 8 % 8)
}

struct Taken {
    kind: usize,
    frame: u32,
    place: u64,
    /// The pipeline and the address.
    named: u64,
    /// Where the records were put, how far apart they are and how many.
    at: u64,
    stride: u32,
    records: u32,
    most: u32,
    /// Where the count was put.
    count: Option<u64>,
    address: u64,
    card: bool,
}

/// A list's sampled calls.
#[derive(Default)]
struct Samples {
    /// Its buffer, mapped for as long as it lives; or none could be made.
    back: Option<(ID3D12Resource, *const u8)>,
    refused: bool,
    used: u64,
    taken: Vec<Taken>,
    /// The list was written down and is translated: the lighting's.
    helper: bool,
}

// SAFETY: the pointer is into a mapped buffer the struct owns.
unsafe impl Send for Samples {}

/// A read-back buffer on `list`'s device, mapped.
fn back(list: &ID3D12GraphicsCommandList) -> Option<(ID3D12Resource, *const u8)> {
    let mut device: Option<ID3D12Device> = None;
    let mut made: Option<ID3D12Resource> = None;
    let mut at = null_mut();
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: ROOM,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    // SAFETY: plain object creation; a read-back buffer may stay mapped.
    unsafe {
        list.GetDevice(&mut device).ok()?;
        device?.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut made).ok()?;
        made.as_ref()?.Map(0, None, Some(&mut at)).ok()?;
    }
    crate::hostmem::committed(crate::hostmem::Pool::Diagnostics, &heap, made.as_ref()?);
    Some((made?, at.cast_const().cast()))
}

/// Whether the card can write `buffer`: one only the processor writes needs no
/// barrier to be read in another way.
fn card_writes(buffer: &ID3D12Resource) -> bool {
    let mut heap = D3D12_HEAP_PROPERTIES::default();
    // SAFETY: a plain query of a live resource.
    let asked = unsafe { buffer.GetHeapProperties(Some(&mut heap), None) };
    asked.is_err() || heap.Type != D3D12_HEAP_TYPE_UPLOAD
}

impl Samples {
    /// The records `list` was just made to execute, copied (the module's notes).
    #[expect(clippy::too_many_arguments, reason = "one call site")]
    fn take(
        &mut self,
        list: &ID3D12GraphicsCommandList,
        list7: &ID3D12GraphicsCommandList7,
        kind: usize,
        place: u64,
        title: usize,
        r: &Records,
        source: &Source<'_>,
    ) {
        use crate::barriers::{
            ACCESS_COMMON, ACCESS_COPY_SOURCE, ACCESS_INDIRECT_ARGUMENT, Buffer, SYNC_ALL, SYNC_COPY, SYNC_EXECUTE_INDIRECT,
            record_buffers,
        };
        if self.taken.is_empty() {
            self.helper = crate::list::translating();
            self.used = 0;
        }
        let records = r.most.min(RECORDS_MOST);
        let bytes = u64::from(records) * u64::from(r.stride);
        if records == 0 {
            return;
        }
        if self.used + bytes + 4 > ROOM || SAMPLED.fetch_add(1, Relaxed) >= A_FRAME {
            FULL.fetch_add(1, Relaxed);
            return;
        }
        if self.back.is_none() && !self.refused {
            self.back = back(list);
            self.refused = self.back.is_none();
        }
        let Some((back, _)) = &self.back else { return };
        let at = self.used;
        let count = source.count.map(|_| at + bytes);
        self.used += bytes + 4;
        let mut from: Vec<&ID3D12Resource> = vec![source.buffer];
        from.extend(source.count.map(|c| c.0).filter(|c| *c != source.buffer));
        from.retain(|b| card_writes(b));
        let barriers = |sync: [u32; 2], access: [u32; 2]| {
            record_buffers(list7, &from.iter().map(|b| Buffer::whole(b, sync, access)).collect::<Vec<_>>());
        };
        barriers([SYNC_ALL, SYNC_COPY], [ACCESS_COMMON, ACCESS_COPY_SOURCE]);
        // SAFETY: an open list; both buffers hold these ranges (the execution
        // was given them) and are kept until the list has run.
        unsafe {
            list.CopyBufferRegion(back, at, source.buffer, r.at, bytes);
            if let (Some((buffer, from)), Some(to)) = (source.count, count) {
                list.CopyBufferRegion(back, to, buffer, from, 4);
            }
        }
        barriers([SYNC_COPY, SYNC_EXECUTE_INDIRECT], [ACCESS_COPY_SOURCE, ACCESS_INDIRECT_ARGUMENT]);
        self.taken.push(Taken {
            kind,
            frame: FRAME.load(Relaxed),
            place,
            named: mixed([title as u64, source.address]),
            at,
            stride: r.stride,
            records,
            most: r.most,
            count,
            address: source.address,
            card: source.card,
        });
    }

    /// The list has run: what its records were, into `counts`.
    fn read(&mut self, places: &mut Places, counts: &mut Counts) {
        let Some((_, data)) = &self.back else { return };
        for t in self.taken.drain(..) {
            // SAFETY: mapped memory of ROOM bytes; every place in it was
            // checked when it was given.
            let word = |at: u64| unsafe { data.add(at as usize).cast::<u32>().read_unaligned() };
            let ran = t.count.map_or(t.most, |at| word(at).min(t.most));
            let words = if matches!(plainly(t.kind), COMPUTE | MESH) { 3 } else { 2 };
            let zero = |i: u32| (0..words).any(|w| word(t.at + u64::from(i) * u64::from(t.stride) + w * 4) == 0);
            let seen = ran.min(t.records);
            let zeros = (0..seen).filter(|&i| zero(i)).count() as u32;
            let by = &mut counts.by[t.kind];
            by[RECORDS] += seen;
            by[RECORDS_ZERO] += zeros;
            // (Of records past those copied nothing is known.)
            if zeros == seen && ran > seen {
                continue;
            }
            let nothing = zeros == seen;
            let bytes = u64::from(t.stride) * u64::from(t.most);
            let writer = if t.card || crate::regions::owned(t.address as usize, bytes as usize) {
                0
            } else if is_declared(t.address, bytes) {
                1
            } else {
                2
            };
            by[READ] += 1;
            by[READ_ZERO] += u32::from(nothing);
            by[READ_COUNT_ZERO] += u32::from(ran == 0);
            by[WRITTEN + writer] += 1;
            by[WRITTEN_ZERO + writer] += u32::from(nothing);
            if let Some(then) = places.seen(0, t.place, t.frame, nothing) {
                by[if then { THEN_ZERO } else { THEN_SOME }] += 1;
                by[if then { STAYED_ZERO } else { BECAME_ZERO }] += u32::from(nothing);
            }
            if places.seen(1, t.named, t.frame, nothing) == Some(true) {
                by[THEN_ZERO_AT] += 1;
                by[STAYED_ZERO_AT] += u32::from(nothing);
            }
        }
    }
}

/// What a place was when it was read last: the frame, whether nothing ran
/// there, and whether two calls of that frame had the place (then neither says
/// anything). By place; by address and pipeline.
#[derive(Default)]
struct Places([HashMap<u64, (u32, bool, bool)>; 2]);

impl Places {
    /// The call at `place` was nought or not in `frame`: what it was in the
    /// frame before, if it was read there and stood alone.
    fn seen(&mut self, by: usize, place: u64, frame: u32, nothing: bool) -> Option<bool> {
        match self.0[by].insert(place, (frame, nothing, false)) {
            Some((then, ..)) if then == frame => {
                self.0[by].insert(place, (frame, nothing, true));
                None
            }
            Some((then, was, false)) if then + 1 == frame => Some(was),
            _ => None,
        }
    }

    fn forget_before(&mut self, frame: u32) {
        self.0.iter_mut().for_each(|m| m.retain(|_, v| v.0 >= frame));
    }
}

/// Locked by the threads that land flights and the one that reports.
static PLACES: Mutex<Option<Places>> = Mutex::new(None);

/// One bit for each 4 KiB of the title's memory a shader was ever said to
/// write (`Shadow::gpu_writes`), by address modulo 16 GiB.
static DECLARED: OnceLock<Box<[AtomicU64]>> = OnceLock::new();
const PAGES: u64 = 1 << 22;

fn declared_bits() -> &'static [AtomicU64] {
    DECLARED.get_or_init(|| (0..PAGES / 64).map(|_| AtomicU64::new(0)).collect())
}

/// The pages of `len` bytes at `address`, as words and bits of [`DECLARED`].
fn pages(address: u64, len: u64) -> impl Iterator<Item = (usize, u64)> {
    let (first, last) = (address >> 12, address.saturating_add(len.max(1) - 1) >> 12);
    (first..=last.min(first + PAGES - 1)).map(|page| ((page % PAGES / 64) as usize, 1 << (page % 64)))
}

/// A shader may write `len` bytes of the title's memory at `address`.
#[inline(always)]
pub(crate) fn declared(address: u64, len: u64) {
    if on() {
        let bits = declared_bits();
        for (word, bit) in pages(address, len) {
            if bits[word].load(Relaxed) & bit == 0 {
                bits[word].fetch_or(bit, Relaxed);
            }
        }
    }
}

fn is_declared(address: u64, len: u64) -> bool {
    let bits = declared_bits();
    pages(address, len).any(|(word, bit)| bits[word].load(Relaxed) & bit != 0)
}

// ---------------------------------------------------------------------------
// The ends: a list's close and landing, a frame's present.

/// `list` is closed: what it counted goes to the report. (One that is then
/// never submitted is counted all the same.)
#[inline(always)]
pub(crate) fn close(list: &HostList) {
    if on() {
        let counts = list.counted.lock().0.end();
        if let Some(counts) = counts {
            push(&DONE, counts);
        }
    }
}

/// `list` was closed and has run: its sampled records are in its buffer.
#[inline(always)]
pub(crate) fn landed(list: &HostList) {
    if on() {
        let mut it = list.counted.lock();
        if it.1.taken.is_empty() {
            return;
        }
        let mut counts = Counts::new(it.1.helper);
        it.1.read(PLACES.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default(), &mut counts);
        push(&DONE, counts);
    }
}

/// Frames between two reports.
const EVERY: u32 = 300;

/// At each frame presented.
#[inline(always)]
pub(crate) fn frame() {
    if on() {
        SAMPLED.store(0, Relaxed);
        let frame = FRAME.fetch_add(1, Relaxed) + 1;
        if frame.is_multiple_of(EVERY) {
            for line in report(frame) {
                tracing::info!("{line}");
            }
        }
    }
}

/// The sums of a report: of the recording threads' lists, then the helper's.
struct Sums {
    by: [[[u64; COUNTS]; 8]; 2],
    sets: [[u64; 4]; 2],
    signed: [u64; SIGNED],
    lists: [u64; 2],
    pairs: HashMap<(Arc<str>, usize, bool), [u64; 5]>,
}

impl Sums {
    fn new() -> Box<Sums> {
        Box::new(Sums {
            by: [[[0; COUNTS]; 8]; 2],
            sets: [[0; 4]; 2],
            signed: [0; SIGNED],
            lists: [0; 2],
            pairs: HashMap::new(),
        })
    }

    fn add(&mut self, counts: Counts) {
        let who = usize::from(counts.helper);
        for (sums, counts) in self.by[who].iter_mut().zip(&counts.by) {
            sums.iter_mut().zip(counts).for_each(|(s, &n)| *s += u64::from(n));
        }
        self.sets[who].iter_mut().zip(counts.sets).for_each(|(s, n)| *s += u64::from(n));
        self.signed.iter_mut().zip(counts.signed).for_each(|(s, n)| *s += u64::from(n));
        self.lists[who] += u64::from(counts.by.iter().any(|k| k[CALLS] > 0));
        for p in counts.pairs {
            let of = self.pairs.entry((p.name, p.kind, counts.helper)).or_default();
            of.iter_mut().zip(p.calls).for_each(|(s, n)| *s += u64::from(n));
        }
    }
}

fn report(frame: u32) -> Vec<String> {
    let mut sums = Sums::new();
    drain(&DONE, |counts| sums.add(*counts));
    if let Some(places) = PLACES.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        places.forget_before(frame.saturating_sub(16));
    }
    said(&sums, f64::from(EVERY), FULL.swap(0, Relaxed))
}

/// `names` with their numbers a frame, those that are nought left out.
fn listed(names: &[&str], numbers: &[u64], frames: f64) -> String {
    let parts: Vec<String> = (names.iter().zip(numbers))
        .filter(|(_, n)| **n > 0)
        .map(|(name, &n)| format!("{name} {:.1}", n as f64 / frames))
        .collect();
    if parts.is_empty() { "none".to_owned() } else { parts.join(", ") }
}

fn part(n: u64, of: u64) -> String {
    if of == 0 { "-".to_owned() } else { format!("{:.1} %", 100.0 * n as f64 / of as f64) }
}

/// The lines of a report over `frames` frames: a frame's numbers, but for the
/// sampled calls, whose are the whole report's.
fn said(sums: &Sums, frames: f64, full: u32) -> Vec<String> {
    let mut lines = Vec::new();
    for (at, who) in ["recording threads", "lighting helper"].into_iter().enumerate() {
        for (kind, n) in KINDS.iter().zip(&sums.by[at]).filter(|(_, n)| n[CALLS] > 0) {
            said_of(&format!("draw count: {who}, {kind}"), n, frames, &mut lines);
        }
        if sums.lists[at] > 0 {
            lines.push(format!(
                "draw count: {who}: {:.1} lists with calls a frame; {}",
                sums.lists[at] as f64 / frames,
                listed(&SETS, &sums.sets[at], frames)
            ));
        }
    }
    for (who, by) in ["recording threads", "lighting helper"].into_iter().zip(&sums.by) {
        for (kind, n) in KINDS.iter().zip(by).filter(|(_, n)| n[READ] + n[RECORDS] > 0) {
            lines.push(said_sampled(&format!("{who}, {kind}"), n));
        }
    }
    let names: Vec<&str> = ARGUMENTS.iter().map(|a| a.1).chain(["signatures of several arguments, not run"]).collect();
    lines.push(format!(
        "draw count: arguments of the command signatures executed: {}; samples not taken for want of room, in all: {full}",
        listed(&names, &sums.signed, frames)
    ));
    let mut pairs: Vec<_> = sums.pairs.iter().collect();
    for (what, by) in [("neighbours that read the same", 2), ("neighbours", 1)] {
        pairs.sort_unstable_by(|x, y| y.1[by].cmp(&x.1[by]).then_with(|| x.0.cmp(y.0)));
        for (i, ((name, kind, helper), n)) in pairs.iter().take(10).filter(|(_, n)| n[by] > 0).enumerate() {
            let [all, neighbours, equal, constants, buffer] = n.map(|n| n as f64 / frames);
            lines.push(format!(
                "draw count: by {what}, {}: {name}, {}{}: {all:.1} calls a frame, neighbours {neighbours:.1}, reading the \
                 same {equal:.1}, all but root constants {constants:.1}, all but one constant buffer {buffer:.1}",
                i + 1,
                KINDS[*kind],
                if *helper { ", lighting helper" } else { "" },
            ));
        }
    }
    lines
}

/// The lines of one kind of call.
fn said_of(head: &str, n: &[u64; COUNTS], frames: f64, lines: &mut Vec<String>) {
    const LENGTHS: [&str; 5] = ["of 2", "of 3-4", "of 5-8", "of 9-16", "longer"];
    let a = |at: usize| format!("{:.1}", n[at] as f64 / frames);
    let some = |names: &[&str], at: usize| listed(names, &n[at..at + names.len()], frames);
    lines.push(format!(
        "{head}: {} calls a frame; first of their list {}; the call before differs in: {}; the same state {}, of these \
         behind barriers only {} ({} barrier calls, {} barriers; {} read the same), behind other work {}, with nothing \
         between {} ({}); a pipeline set again between {}",
        a(CALLS),
        a(FIRST),
        some(&STATE, OTHER_STATE),
        a(SAME_STATE),
        a(BEHIND_BARRIERS),
        a(BARRIER_CALLS),
        a(BARRIERS),
        a(BARRIERS_EQUAL),
        a(BEHIND_WORK),
        a(NEIGHBOURS),
        part(n[NEIGHBOURS], n[CALLS]),
        a(PIPELINE_AGAIN),
    ));
    if n[NEIGHBOURS] > 0 {
        lines.push(format!(
            "{head}, of the {} with nothing between, what differs: {}; root constants only, dwords: {}; equal with a table \
             moved {}, equal in all their tables hold {}, equal with the same numbers {}; things compared {}, different {}",
            a(NEIGHBOURS),
            some(&DIFFERENCES, DIFFERS),
            some(&["one", "two", "three or four", "more"], DWORDS),
            a(MOVED),
            a(WHOLE),
            a(SAME_NUMBERS),
            a(ITEMS),
            a(ITEMS_DIFFER),
        ));
        lines.push(format!(
            "{head}, runs a frame: same state {}; reading the same {}",
            some(&LENGTHS, RUNS),
            some(&LENGTHS, RUNS_EQUAL),
        ));
    }
    if n[MOST_RECORDS] > 0 {
        lines.push(format!(
            "{head}, records: at most {} a frame; calls of more than one {}, with a count buffer {}, executed in parts {}; \
             where they lie to the call before's, of the equal ones: {}; of the others: {}; pairs with a count buffer {}; could \
             be one execution as they stand {}, with a larger stride {}",
            a(MOST_RECORDS),
            a(MANY),
            a(WITH_COUNT),
            a(IN_PARTS),
            some(&PLACES_OF, LIES_EQUAL),
            some(&PLACES_OF, LIES_OTHER),
            a(COUNTED),
            a(ONE_CALL),
            a(ONE_CALL_GAP),
        ));
    }
    if [NOTHING, SCISSOR_EMPTY, VIEWPORT_EMPTY, SCISSOR_NONE, MASKED].iter().any(|&i| n[i] > 0) {
        lines.push(format!(
            "{head}, that do nothing: of nought vertices, instances or groups {}; empty scissor {}, empty viewport {}, no \
             scissor set {}, scissors emptied for a quad mask {}",
            a(NOTHING),
            a(SCISSOR_EMPTY),
            a(VIEWPORT_EMPTY),
            a(SCISSOR_NONE),
            a(MASKED),
        ));
    }
}

/// The line of the sampled calls of `whose`.
fn said_sampled(whose: &str, n: &[u64; COUNTS]) -> String {
    let writers: Vec<String> = (0..3)
        .filter(|&w| n[WRITTEN + w] > 0)
        .map(|w| format!("{} {} ({} nought)", WRITERS[w], n[WRITTEN + w], part(n[WRITTEN_ZERO + w], n[WRITTEN + w])))
        .collect();
    format!(
        "draw count: sampled in all, {whose}: {} calls read back, nothing ran in {} ({}), {} of them by their count; records {}, \
         nought {} ({}); written by: {}; the next frame at the same place: of {} nought {} again ({}), of {} not nought {} \
         nought ({}); at the same address: of {} nought {} again ({})",
        n[READ],
        n[READ_ZERO],
        part(n[READ_ZERO], n[READ]),
        n[READ_COUNT_ZERO],
        n[RECORDS],
        n[RECORDS_ZERO],
        part(n[RECORDS_ZERO], n[RECORDS]),
        if writers.is_empty() { "-".to_owned() } else { writers.join(", ") },
        n[THEN_ZERO],
        n[STAYED_ZERO],
        part(n[STAYED_ZERO], n[THEN_ZERO]),
        n[THEN_SOME],
        n[BECAME_ZERO],
        part(n[BECAME_ZERO], n[THEN_SOME]),
        n[THEN_ZERO_AT],
        n[STAYED_ZERO_AT],
        part(n[STAYED_ZERO_AT], n[THEN_ZERO_AT]),
    )
}

#[cfg(test)]
#[path = "count_tests.rs"]
mod tests;
