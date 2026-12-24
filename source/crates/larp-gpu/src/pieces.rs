//! Buffers of streamed memory on the card: pieces of the layer's own
//! buffers, named by addresses of the layer's.
//!
//! **What the title does.** A buffer object (`rage_gpu_buffer`) holds its
//! CPU memory at +0x18 and the address the GPU reads at +0x38 (for bind & 4
//! a constant-view record made from it). The title's `gbuf_create_resource`
//! is the one writer of both for the buffers it creates and those placed in
//! a streamed resource; on the console the two are the same bytes. The
//! streaming allocator's arena (`crate::pager`) holds the system copy of
//! every streamed buffer: the bytes the loader read, final from the place
//! to the release (`crate::streamed`), and a vertex copy's bytes, written
//! at each of its fills.
//!
//! **What is done with it.** The front end replaces `gbuf_create_resource`
//! (`apps/larp` `pieces.rs`): a buffer whose memory lies in the arena
//! gets a piece here ([`make`]), its +0x18 stays the system copy and its
//! +0x38 is the piece's address, and the title's readers of +0x38 as a GPU
//! address (the root view setters, the ray-tracing geometry, its views and
//! resource objects, made from it by the title's own callers) name the
//! piece. Its readers of +0x18 as one are rewritten to read +0x38.
//!
//! - **The address.** A range the front end reserves beside the arena at
//!   start-up, by the same call, and never backs with memory ([`open`]): a
//!   piece's address is a number under the title's 40 bits, held wherever
//!   the title and the layer hold a title address (views, records, the
//!   raw-view directory), told apart by a range test ([`holds`]), and a CPU
//!   access through one faults at once. Each [`LARGE`] bytes of the range
//!   is a slot: a large buffer's, or one of an own buffer's.
//! - **The buffers.** Large buffers: buffers on the card of [`LARGE`]
//!   bytes (one raw-view section, `crate::memory`), which shaders may write
//!   (the compute graph's constants are written by programs), made as they
//!   are needed; pieces take their first [`LARGE`] - [`TAIL`] bytes, so a
//!   read rounded up past a piece at the end (a constant view's size to
//!   256, the packed indices' estimate) stays inside the buffer. A piece
//!   over half of one gets a committed buffer of its own, of its size and
//!   the tail.
//! - **A large buffer's memory** is where its pieces lie. The buffer is a
//!   reserved one (`crate::sparse`, class `Geometry`), its memory mapped in
//!   chunks of [`CHUNK`]: a piece holds the chunks it lies on from its
//!   making until its space is free again, and a chunk no piece holds is
//!   unmapped after the reserved buffers' idle time. So the card holds the
//!   pieces' bytes on [`CHUNK`], not [`LARGE`] bytes a buffer: a drive as a
//!   Series S had 611 MB of pieces in four large buffers, 1,024 MB. Pieces
//!   are placed first fit, which keeps them low and the chunks few. Where
//!   the host cannot do it (`crate::sparse` has from which tier and why)
//!   the buffer is committed whole.
//! - **A piece** is a range of one: on 256 bytes (a constant view's
//!   alignment), its length the buffer's count times stride rounded up to
//!   256. Free space per large buffer: a first-fit list in 256-byte units.
//! - **Bytes up.** At the making the system copy's bytes are read into
//!   upload memory on the making thread (a placed buffer's are final then);
//!   a vertex copy's go up again at each fill ([`filled`]). The copies go
//!   to the copy queue ahead of the next host submission, which runs behind
//!   them (`Host::pieces_send`, [`take`]). Upload bytes waiting are bounded
//!   ([`MOST`]): a making past the bound waits for a submission to take
//!   them, at most a second. The table's lock protects the table: upload
//!   memory is made with no lock held and installed under the lock
//!   afterwards ([`upload`]).
//! - **A piece lives as long as its buffer object.** It is made where the
//!   title makes the object's resource (`gbuf_create_resource`) and
//!   released where the title ends it: `gbuf_release`, which every buffer
//!   class's destructor reaches while the object has memory or a resource,
//!   and which the title also calls on an object it will make again
//!   ([`ended`], told by the front end's detour). Some placed objects the
//!   title never ends: their headers are file data in a chunk, gone when
//!   the chunk is used again.
//!   Those are released
//!   with the system copy: every piece whose system range meets memory the
//!   streaming allocator takes back, a block or a small page's slots
//!   (`crate::pager`, [`released`]), whatever the memory was handed out
//!   for. A released piece's space, and an own buffer's slots, are free
//!   again once the host submissions started before the release have
//!   finished. The title releases memory and waits for no GPU work, and
//!   nothing of its ties a release to the lists that name the buffer:
//!   a list it recorded before a release and sends after the rest reads
//!   what the space holds by then, as the console's card reads memory the
//!   title has freed.
//! - **Several buffer objects over the same bytes.** The title makes more
//!   than one buffer object over one range, or over a part of another's (a
//!   geometry's vertex buffer and its meshlet descriptors' buffers; the
//!   instance lists of map data, each a part of the data another object
//!   holds). Each object has a piece of its own, with the bytes as they
//!   are at its making: nothing is concluded from two objects' addresses
//!   meeting, as nothing tells whether the earlier one is still the
//!   title's. The title's CPU code writes no placed buffer's bytes after
//!   the load, so the copies are equal; a program's write through one
//!   object is not seen through another (the compute graph's constants,
//!   the one place the title does that, name their source's piece:
//!   [`alias_source`]). The makings over bytes a live piece has are
//!   counted, with those bytes.
//! - **Found** by address (a bind; the layer's reads, [`system`]), by
//!   system range (the release, the fills) and by buffer object (the
//!   compute graph's constants, [`alias_source`]).
//!
//! **A bind.** Each large or own buffer has one host copy object
//! (`Shadow::pieces`), owned (the card's memory is the only holder) and
//! never refreshed; `crate::shadow` `found` answers an address in the range
//! with it ([`answer`]) before anything else, so every path that reaches
//! the card through a title address serves pieces with no change. Shader
//! writes declared into one mark the piece ([`gpu_written`]): it is the
//! GPU's from then on, and nothing is copied back.
//!
//! **Where the layer itself reads or writes memory at an address it was
//! given**, a piece's address is not memory. A read goes to the piece's
//! system copy ([`readable`]), counted when a program was declared to
//! write the piece; a write is refused and counted ([`refused`]); none is
//! expected. A copy to or from a piece is made on the card (`crate::list`
//! `copy_owned`).
//!
//! Diagnostics builds count it in the frame lines ([`report`]), with the
//! title's premises the design rests on.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, RwLock, Weak};

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;

use crate::shadow::Shadow;

/// A large buffer's bytes, and a slot of the address range.
pub(crate) const LARGE: u64 = 256 << 20;
/// The bytes at the end of every buffer no piece takes.
const TAIL: u64 = 1 << 20;
/// A piece's alignment and unit.
const UNIT: u64 = 256;
/// The units of a large buffer pieces may take.
const UNITS: u32 = ((LARGE - TAIL) / UNIT) as u32;
/// A piece over this many bytes gets a buffer of its own.
const OWN: u64 = LARGE / 2;
/// The bytes of a large buffer that get their memory together: large enough
/// that the pieces made and released each frame map and unmap few of them
/// (a mapping is an operation on the graphics queue, which the copy queue
/// then waits for: `Host::copies_behind_tiles`), small against what a
/// buffer holds. 1.3.29: 1 MiB (LarpCity #5692): at 4 MiB a 6 GB card's
/// run had 764 MB of chunks mapped for 417-517 MB of pieces, a chunk
/// staying for the last small piece in it; the mappings are made and undone
/// behind an idle time (`crate::sparse`), so the churn stays small, and a
/// chunk of 1 MiB moves into a fuller heap where one of 4 would find no
/// room (`crate::sparse` `moves`).
const CHUNK: u64 = 1 << 20;
/// Free runs of a large buffer looked at for room in chunks that already
/// have memory ([`State::held_fit`]) before the first fit is taken.
const FIT_LOOK: usize = 128;
/// The most upload bytes that wait for a submission before a making waits.
const MOST: u64 = 256 << 20;
/// The arena's bytes one entry of the index by system copy stands for.
const REACH: usize = 1 << 16;

/// The reserved range: start and length (0 before [`open`]).
static RANGE: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

/// The address range `[base, base + len)` was reserved for pieces (by the
/// front end, beside the arena, before the title runs).
pub fn open(base: usize, len: usize) {
    let slots = len as u64 / LARGE;
    RANGE[0].store(base as u64, Relaxed);
    RANGE[1].store(slots * LARGE, Relaxed);
    {
        let mut shadows = SHADOWS.write().unwrap_or_else(|e| e.into_inner());
        *shadows = vec![None; slots as usize];
        SHADOWS_EPOCH.fetch_add(1, Ordering::Release);
    }
    tracing::debug!(
        base = format_args!("{base:#x}"),
        len = format_args!("{:#x}", slots * LARGE),
        slots,
        "pieces: buffers of streamed memory are named by addresses in this range"
    );
}

/// The address range could not be reserved: no buffer gets a piece (said).
pub fn not_reserved(len: usize) {
    tracing::warn!(
        len = format_args!("{len:#x}"),
        "pieces: their address range could not be reserved; streamed buffers are served from title memory"
    );
}

/// Whether `[at, at + len)` starts in the range of pieces' addresses.
#[inline]
pub fn holds(at: u64, len: u64) -> bool {
    let _ = len;
    let (base, size) = (RANGE[0].load(Relaxed), RANGE[1].load(Relaxed));
    at.wrapping_sub(base) < size
}

/// The classes of buffer objects a piece is counted by: the vtables of a
/// buffer placed in a streamed resource (`gbuf_place_from_resource`) and of
/// a vertex buffer (`gbuf_vertex_buffer_create`; in the arena, a vertex
/// copy's). Set by the front end before the title runs.
static CLASSES: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];

pub fn classes(placed: usize, vertex: usize) {
    CLASSES[0].store(placed, Relaxed);
    CLASSES[1].store(vertex, Relaxed);
}

/// A piece's kind, by its buffer object's class; for the report only.
/// The class of placed buffers is also that of the title's plain buffer
/// objects whose bind has no vertex, index or constant bit.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Placed = 0,
    VertexCopy = 1,
    Other = 2,
}

#[cfg(feature = "diagnostics")]
const KINDS: [&str; 3] = ["placed", "vertex copy", "other"];

fn kind_of(vtable: usize) -> Kind {
    if vtable != 0 && vtable == CLASSES[0].load(Relaxed) {
        Kind::Placed
    } else if vtable != 0 && vtable == CLASSES[1].load(Relaxed) {
        Kind::VertexCopy
    } else {
        Kind::Other
    }
}

struct Piece {
    /// Which making this is (a copy queued for an older one is dropped).
    id: u64,
    /// The slot of its buffer, its offset there and its bytes (on 256).
    slot: u32,
    offset: u64,
    len: u64,
    /// The system copy: the buffer object's memory, and the bytes it uses
    /// (count x stride).
    system: usize,
    used: usize,
    object: usize,
    #[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
    bind: u16,
    #[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
    kind: Kind,
    /// A program was declared to write it.
    written: bool,
    /// The chunks of its buffer it lies on, where the buffer is a reserved
    /// one: they keep their memory while this is held.
    span: Option<crate::sparse::Span>,
    /// A bind was answered from it (diagnostics).
    #[cfg(feature = "diagnostics")]
    bound: bool,
}

impl Piece {
    /// A program was declared to write the piece, which is at `address`.
    fn mark_written(&mut self, address: u64) {
        if !self.written {
            self.written = true;
            seen(address, Seen { len: self.len, system: self.system, written: true });
        }
    }

    fn meets(&self, a: usize, b: usize) -> bool {
        self.system < b && a < self.system + self.used.max(1)
    }
}

/// Segregated size-class free-run index paired with an address-ordered map for
/// O(log N) neighbor coalescing. Preserves exact lowest-address first-fit while
/// skipping all runs smaller than `n` via a 21-bit power-of-two occupancy mask
/// instead of walking thousands of small fragmented gaps.
const FREE_BINS: usize = 21; // UNITS = 1_044_480 < 2^20 -> bin index 0..=20

#[derive(Default)]
struct FreeRuns {
    by_addr: BTreeMap<u32, u32>,
    /// By size class, each run's first unit and its length: a look through a
    /// class needs no second look in `by_addr` for each run.
    bins: [BTreeMap<u32, u32>; FREE_BINS],
    non_empty: u32,
}

impl FreeRuns {
    fn from_single(first: u32, len: u32) -> Self {
        let mut s = Self::default();
        s.insert_run(first, len);
        s
    }

    #[inline]
    fn bin_of(len: u32) -> usize {
        (31 - len.leading_zeros()) as usize
    }

    #[inline]
    fn is_empty(&self) -> bool {
        self.by_addr.is_empty()
    }

    #[inline]
    fn insert_run(&mut self, first: u32, len: u32) {
        debug_assert!(len > 0);
        self.by_addr.insert(first, len);
        let b = Self::bin_of(len);
        self.bins[b].insert(first, len);
        self.non_empty |= 1u32 << b;
    }

    #[inline]
    fn remove_run(&mut self, first: u32) -> Option<u32> {
        let len = self.by_addr.remove(&first)?;
        let b = Self::bin_of(len);
        self.bins[b].remove(&first);
        if self.bins[b].is_empty() {
            self.non_empty &= !(1u32 << b);
        }
        Some(len)
    }

    /// Exact lowest-address run with `len >= n`, or `None` plus the exact maximum
    /// run length present in the structure (for tightening `max_free`).
    fn first_fit(&self, n: u32) -> Result<(u32, u32), u32> {
        if self.non_empty == 0 {
            return Err(0);
        }
        let min_bin = Self::bin_of(n);
        let eligible_mask = self.non_empty & (!0u32 << min_bin);
        if eligible_mask == 0 {
            let hi = (31 - self.non_empty.leading_zeros()) as usize;
            let exact_max = self.bins[hi].values().copied().max().unwrap_or(0);
            return Err(exact_max);
        }
        let mut best: Option<(u32, u32)> = None;
        // Every bin strictly above `min_bin` guarantees `len >= 2^(min_bin+1) > n`,
        // so its minimum-address entry (`first()`) is an immediate valid candidate.
        let mut hi_mask = self.non_empty & (!0u32 << (min_bin + 1));
        while hi_mask != 0 {
            let b = hi_mask.trailing_zeros() as usize;
            hi_mask &= hi_mask - 1;
            if let Some((&first, &len)) = self.bins[b].first_key_value()
                && best.is_none_or(|(bf, _)| first < bf)
            {
                best = Some((first, len));
            }
        }
        // Only `min_bin` itself can contain runs with `len < n`. Stop scanning as
        // soon as `first` exceeds `best` from higher bins.
        if (self.non_empty & (1u32 << min_bin)) != 0 {
            let bound = best.map_or(u32::MAX, |(bf, _)| bf);
            let mut seen_max = 0u32;
            for (&first, &len) in self.bins[min_bin].iter() {
                if first >= bound {
                    break;
                }
                if len >= n {
                    return Ok((first, len));
                }
                seen_max = seen_max.max(len);
            }
            if let Some(found) = best {
                return Ok(found);
            }
            return Err(seen_max);
        }
        match best {
            Some(found) => Ok(found),
            None => Err(0),
        }
    }

    /// Up to `most` lowest-address runs with `len >= n`, returned in ascending
    /// address order as `(run_start, run_len)`. The search before
    /// [`FreeRuns::walk_fits`] (`LARP_PIECES_SEARCH=sort`), which answers the
    /// same: it gathers up to `most` runs of every class and sorts them all,
    /// where mostly the first is wanted.
    fn first_n_fits(&self, n: u32, most: usize) -> Vec<(u32, u32)> {
        if most == 0 || self.non_empty == 0 {
            return Vec::new();
        }
        let min_bin = Self::bin_of(n);
        let mut mask = self.non_empty & (!0u32 << min_bin);
        if mask == 0 {
            return Vec::new();
        }
        let mut cands: Vec<(u32, u32)> = Vec::with_capacity(most * 2);
        while mask != 0 {
            let b = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            if b == min_bin {
                for &first in self.bins[b].keys() {
                    let len = self.by_addr[&first];
                    if len >= n {
                        cands.push((first, len));
                        if cands.len() >= most && b == min_bin {
                            // Might still have lower-addr runs in higher bins; `most` from this bin suffices.
                            break;
                        }
                    }
                }
            } else {
                for &first in self.bins[b].keys().take(most) {
                    cands.push((first, self.by_addr[&first]));
                }
            }
        }
        cands.sort_unstable_by_key(|&(first, _)| first);
        cands.truncate(most);
        cands
    }

    /// The runs of [`FreeRuns::first_n_fits`] one by one, `(run_start,
    /// run_len)` to `take`, until it says stop (true): the size classes are
    /// walked together from the lowest address on, so a stop at the first
    /// run costs one look at each class. Only the class of `n` itself has
    /// runs too short; it is read no further than the lowest run of the
    /// others.
    fn walk_fits(&self, n: u32, most: usize, mut take: impl FnMut(u32, u32) -> bool) {
        let min_bin = Self::bin_of(n);
        let mut own = self.bins[min_bin].iter();
        let mut own_head = own.next();
        let mut classes: [Option<std::collections::btree_map::Iter<'_, u32, u32>>; FREE_BINS] = [const { None }; FREE_BINS];
        // Each class's lowest run not taken yet (`u32::MAX`: none left).
        let mut heads = [(u32::MAX, 0u32); FREE_BINS];
        let mut count = 0;
        let mut mask = self.non_empty & (!0u32 << min_bin) & !(1u32 << min_bin);
        while mask != 0 {
            let b = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            let mut runs = self.bins[b].iter();
            if let Some((&first, &len)) = runs.next() {
                heads[count] = (first, len);
                classes[count] = Some(runs);
                count += 1;
            }
        }
        for _ in 0..most {
            let mut lowest = 0;
            for i in 1..count {
                if heads[i].0 < heads[lowest].0 {
                    lowest = i;
                }
            }
            let (first, len) = heads[lowest];
            while own_head.is_some_and(|(&at, &len)| at < first && len < n) {
                own_head = own.next();
            }
            if let Some((&at, &len)) = own_head.filter(|&(&at, _)| at < first) {
                if take(at, len) {
                    return;
                }
                own_head = own.next();
            } else if first == u32::MAX {
                return;
            } else {
                if take(first, len) {
                    return;
                }
                let next = classes[lowest].as_mut().and_then(Iterator::next);
                heads[lowest] = next.map_or((u32::MAX, 0), |(&first, &len)| (first, len));
            }
        }
    }
}

/// A buffer of pieces: a large one (its free units) or one of its own.
struct Buffer {
    resource: ID3D12Resource,
    /// The slots it takes.
    slots: u32,
    /// A large buffer's free units: first unit → units, apart, with segregated
    /// power-of-two size-class bins for O(log N) first-fit lookup.
    free: Option<FreeRuns>,
    /// Upper bound on the largest contiguous free run in `free` (0 for own
    /// buffers): lets [`State::room`] skip full or overly fragmented large
    /// buffers in O(1) without scanning their `BTreeMap`, while preserving
    /// exact first-fit placement.
    max_free: u32,
    /// A large buffer that is a reserved one: its memory follows its
    /// pieces' spans.
    sparse: Option<Arc<crate::sparse::Sparse>>,
}

/// What waits for the submissions started at a release to finish.
enum Rest {
    /// Units of a large buffer, with the chunks the piece held: a list
    /// started before the release may still read them.
    Units(u32, u32, u32, Option<crate::sparse::Span>),
    /// An own buffer's slots.
    Own(u32),
}

/// Objects removed from `State` during [`State::settle`] to be dropped
/// after releasing `STATE` (and offloaded to `larp-reaper` on the submit path).
#[allow(dead_code)]
enum SettledDrop {
    Span(crate::sparse::Span),
    Buffer(Buffer),
}
// SAFETY: `ID3D12Resource`, `Sparse`, and `Span` are free-threaded / Send.
unsafe impl Send for SettledDrop {}

struct State {
    /// By first slot.
    buffers: BTreeMap<u32, Buffer>,
    /// Slots taken, by any buffer.
    taken: Vec<bool>,
    /// By address.
    pieces: BTreeMap<u64, Piece>,
    /// By each [`REACH`] bytes of the arena its system copy meets (pieces'
    /// system ranges may meet each other's).
    /// Each with where its system copy starts and ends, so a look at a crowded part of the arena
    /// reads one list and not the table of pieces once for each ([`State::meeting`]).
    by_system: crate::host::FastMap<usize, Vec<(u64, usize, usize)>>,
    /// A buffer object's piece.
    by_object: crate::host::FastMap<usize, u64>,
    resting: VecDeque<(u64, Rest)>,
    /// Copies waiting for the next submission, and their bytes.
    copies: Vec<crate::host::CopyUp>,
    bytes: u64,
    staging: crate::staging::Staging,
    next_id: u64,
    large_made: u64,
    own_made: u64,
}

impl Default for State {
    fn default() -> Self {
        Self {
            buffers: BTreeMap::new(),
            taken: Vec::new(),
            pieces: BTreeMap::new(),
            by_system: Default::default(),
            by_object: Default::default(),
            resting: VecDeque::new(),
            copies: Vec::new(),
            bytes: 0,
            staging: crate::staging::Staging::new("the pieces' upload memory", |_, _| {}),
            next_id: 0,
            large_made: 0,
            own_made: 0,
        }
    }
}
// SAFETY: D3D12 objects are free-threaded; the staging arenas' mappings are
// written only by the thread that cut its range.
unsafe impl Send for State {}

static STATE: Mutex<Option<State>> = Mutex::new(None);
/// Lock-free mirrors of `State::copies` non-empty and the earliest
/// `State::resting` submission number so [`take`] skips `STATE` when idle.
static HAS_COPIES: AtomicBool = AtomicBool::new(false);
static NEXT_REST: AtomicU64 = AtomicU64::new(u64::MAX);
/// Signalled when a submission took what waited.
static DRAINED: Condvar = Condvar::new();

fn state() -> std::sync::MutexGuard<'static, Option<State>> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// `LARP_PIECES_INDEX` (on unless `0`): what the recording threads ask of the pieces is answered
/// from [`SEEN`], and [`State::meeting`] reads the ranges its index holds. In a fast drive the
/// recording threads stood 5 seconds of 160 for `STATE`, up to 36 ms at once, all of them, while
/// the placing thread gave a map's memory back and looked every neighbour up in the table.
fn own_index() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    crate::perf_flags::env_bool(&ON, "LARP_PIECES_INDEX", "pieces: readers beside the table's lock")
}

/// What a reader asks of a piece.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Seen {
    len: u64,
    system: usize,
    written: bool,
}

/// `State::pieces` for those who only read where a piece's bytes are ([`readable`]). Changed
/// under `STATE` with that table and held for the one change; a reader never waits for `STATE`.
static SEEN: RwLock<BTreeMap<u64, Seen>> = RwLock::new(BTreeMap::new());

fn seen(address: u64, piece: Seen) {
    if own_index() {
        SEEN.write().unwrap_or_else(|e| e.into_inner()).insert(address, piece);
    }
}

fn unseen(address: u64) {
    if own_index() {
        SEEN.write().unwrap_or_else(|e| e.into_inner()).remove(&address);
    }
}

/// The piece holding `at`, and its address.
fn look(at: u64) -> Option<(u64, Seen)> {
    if own_index() {
        let seen = SEEN.read().unwrap_or_else(|e| e.into_inner());
        return seen.range(..=at).next_back().map(|(a, p)| (*a, *p)).filter(|(a, p)| at < a + p.len.max(UNIT));
    }
    let g = state();
    let (a, p) = g.as_ref()?.at(at)?;
    Some((*a, Seen { len: p.len, system: p.system, written: p.written }))
}

/// Lock-free counting filter mirroring the keys currently in `State::by_object`.
///
/// Updated strictly under `STATE` whenever `by_object` gains or loses a key. A
/// zero bucket proves `object` is absent from `by_object`, letting non-arena
/// `make` and `ended` calls skip `STATE.lock()` with a single atomic load.
const OBJECT_FILTER_BUCKETS: usize = 16_384; // 64 KiB

struct ObjectFilter {
    counts: [AtomicU32; OBJECT_FILTER_BUCKETS],
}

impl ObjectFilter {
    const fn new() -> Self {
        Self {
            counts: [const { AtomicU32::new(0) }; OBJECT_FILTER_BUCKETS],
        }
    }

    #[inline]
    fn bucket(object: usize) -> usize {
        let mut x = object as u64;
        x ^= x >> 30;
        x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x ^= x >> 27;
        x = x.wrapping_mul(0x94d0_49bb_1331_11eb);
        x ^= x >> 31;
        (x as usize) & (OBJECT_FILTER_BUCKETS - 1)
    }

    #[inline]
    fn inc(&self, object: usize) {
        self.counts[Self::bucket(object)].fetch_add(1, Ordering::AcqRel);
    }

    #[inline]
    fn dec(&self, object: usize) {
        let prev = self.counts[Self::bucket(object)].fetch_sub(1, Ordering::AcqRel);
        debug_assert!(prev > 0);
    }

    #[inline]
    fn may_contain(&self, object: usize) -> bool {
        self.counts[Self::bucket(object)].load(Ordering::Acquire) != 0
    }
}

static OBJECT_FILTER: ObjectFilter = ObjectFilter::new();

/// Publishes `object -> address` in `map` while maintaining `filter`'s
/// conservative bucket counts: increments `filter` *before* inserting a new
/// key so lock-free `may_contain` readers can never observe `false` once the
/// entry is visible.
fn by_object_publish(
    map: &mut crate::host::FastMap<usize, u64>,
    filter: &ObjectFilter,
    object: usize,
    address: u64,
) {
    match map.entry(object) {
        std::collections::hash_map::Entry::Occupied(mut e) => {
            e.insert(address);
        }
        std::collections::hash_map::Entry::Vacant(e) => {
            filter.inc(object);
            e.insert(address);
        }
    }
}

/// Removes `object` from `map` (when `expected` is `None` or matches the
/// current address) and decrements `filter` only after removal so lock-free
/// readers never see a zero bucket while the entry is still present.
fn by_object_remove_if(
    map: &mut crate::host::FastMap<usize, u64>,
    filter: &ObjectFilter,
    object: usize,
    expected: Option<u64>,
) -> bool {
    let matches = match (expected, map.get(&object)) {
        (Some(addr), Some(&cur)) => cur == addr,
        (None, Some(_)) => true,
        _ => false,
    };
    if matches {
        map.remove(&object);
        filter.dec(object);
        true
    } else {
        false
    }
}

#[derive(Clone)]
struct ShadowSlot {
    shadow: Arc<Shadow>,
    /// Large 256 MiB piece buffers remain installed for the lifetime of the
    /// range (`open`), so worker threads can cache them in TLS without ever
    /// retaining released `Rest::Own` buffers.
    large: bool,
}

/// Generation counter governing the lifetime of [`LOCAL_SHADOWS`] TLS caches.
///
/// Lifetime & invalidation invariant:
/// - Only [`open`] resets/replaces [`SHADOWS`], and it increments `SHADOWS_EPOCH`
///   with `Ordering::Release` while holding `SHADOWS.write()`.
/// - Within an epoch, `large` (256 MiB) slots are write-once and remain installed
///   for the full lifetime of that epoch (`Rest::Own` buffers have `large == false`
///   and are never stored in [`LOCAL_SHADOWS`]).
/// - [`LOCAL_SHADOWS`] holds only `Weak<Shadow>` references, so an idle worker
///   thread never pins an old 256 MiB buffer after [`open`] drops the previous
///   epoch's strong `Arc<Shadow>` entries.
/// - Readers load `epoch = SHADOWS_EPOCH.load(Ordering::Acquire)` before consulting
///   [`LOCAL_SHADOWS`]: a mismatch clears all cached slots before lookup, and on
///   a TLS miss the reader re-checks `SHADOWS_EPOCH` (`Acquire`) before storing a
///   downgraded `Weak<Shadow>` so a slot fetched before a concurrent [`open`] can
///   never be cached under the new epoch.
static SHADOWS_EPOCH: AtomicU64 = AtomicU64::new(0);

/// The host copy object of each slot (an own buffer's in each of its
/// slots), read at every bind without the state's lock.
static SHADOWS: RwLock<Vec<Option<ShadowSlot>>> = RwLock::new(Vec::new());

struct LocalShadows<T = Shadow> {
    epoch: u64,
    slots: Vec<Option<Weak<T>>>,
}

impl<T> LocalShadows<T> {
    const fn new() -> Self {
        Self {
            epoch: 0,
            slots: Vec::new(),
        }
    }

    fn get_or_reset(&mut self, epoch: u64, slot: usize) -> Option<Arc<T>> {
        if self.epoch != epoch {
            self.slots.clear();
            self.epoch = epoch;
            return None;
        }
        self.slots.get(slot).and_then(|s| s.as_ref()).and_then(Weak::upgrade)
    }

    fn store(&mut self, epoch: u64, slot: usize, shadow: &Arc<T>) {
        if self.epoch != epoch {
            self.slots.clear();
            self.epoch = epoch;
        }
        if self.slots.len() <= slot {
            self.slots.resize(slot + 1, None);
        }
        self.slots[slot] = Some(Arc::downgrade(shadow));
    }
}

thread_local! {
    static LOCAL_SHADOWS: std::cell::RefCell<LocalShadows> =
        const { std::cell::RefCell::new(LocalShadows::new()) };
}

fn slot_of(address: u64) -> u32 {
    ((address - RANGE[0].load(Relaxed)) / LARGE) as u32
}

fn slot_address(slot: u32) -> u64 {
    RANGE[0].load(Relaxed) + u64::from(slot) * LARGE
}

impl State {
    /// The piece holding `address`.
    fn at(&self, address: u64) -> Option<(&u64, &Piece)> {
        self.pieces.range(..=address).next_back().filter(|(a, p)| address < **a + p.len.max(UNIT))
    }

    /// The piece at `address` has its system copy, `used` bytes, at `system`.
    fn index(&mut self, address: u64, system: usize, used: usize) {
        let end = system + used.max(1);
        for part in system / REACH..=(end - 1) / REACH {
            self.by_system.entry(part).or_default().push((address, system, end));
        }
    }

    /// Live pieces whose system range meets `[a, b)`, by address.
    fn meeting(&self, a: usize, b: usize) -> Vec<u64> {
        let mut found = Vec::new();
        for part in a / REACH..=(b.max(a + 1) - 1) / REACH {
            let Some(there) = self.by_system.get(&part) else { continue };
            if own_index() {
                found.extend(there.iter().filter(|&&(_, from, to)| from < b && a < to).map(|t| t.0));
            } else {
                found.extend(there.iter().map(|t| t.0).filter(|address| self.pieces.get(address).is_some_and(|p| p.meets(a, b))));
            }
        }
        found.sort_unstable();
        found.dedup();
        found
    }

    /// What waited for submissions that have now finished is free again.
    /// Returns detached buffers/spans so the caller drops them outside `STATE`.
    fn settle(&mut self) -> Vec<SettledDrop> {
        let finished = crate::host::submissions().1;
        let mut dropped = Vec::new();
        while self.resting.front().is_some_and(|r| r.0 <= finished) {
            let Some((_, rest)) = self.resting.pop_front() else { break };
            add(SETTLED, 1);
            match rest {
                Rest::Units(slot, first, n, span) => {
                    if let Some(b) = self.buffers.get_mut(&slot)
                        && let Some(free) = b.free.as_mut()
                    {
                        give(free, &mut b.max_free, first, n);
                    }
                    if let Some(span) = span {
                        dropped.push(SettledDrop::Span(span));
                    }
                }
                Rest::Own(slot) => {
                    if let Some(b) = self.buffers.remove(&slot) {
                        let mut shadows = SHADOWS.write().unwrap_or_else(|e| e.into_inner());
                        for s in slot..slot + b.slots {
                            self.taken[s as usize] = false;
                            if let Some(e) = shadows.get_mut(s as usize) {
                                *e = None;
                            }
                        }
                        // Views staged there answer no more.
                        let start = slot_address(slot);
                        crate::descriptor::stage::changed(start, start + u64::from(b.slots) * LARGE);
                        // Lists not yet run that still hold the host copy
                        // keep the buffer; drop outside `STATE`.
                        dropped.push(SettledDrop::Buffer(b));
                    }
                }
            }
        }
        NEXT_REST.store(self.resting.front().map_or(u64::MAX, |r| r.0), Ordering::Release);
        dropped
    }

    /// The first run of `n` free slots.
    fn free_slots(&self, n: u32) -> Option<u32> {
        let mut run = 0;
        for (i, &t) in self.taken.iter().enumerate() {
            run = if t { 0 } else { run + 1 };
            if run == n {
                return Some(i as u32 + 1 - n);
            }
        }
        None
    }

    /// A buffer of `slots` slots, `size` bytes, its host copy over its
    /// slots' addresses; `large` with all its units free.
    fn new_buffer(&mut self, slots: u32, size: u64, large: bool) -> Option<u32> {
        if self.taken.is_empty() {
            self.taken = vec![false; (RANGE[1].load(Relaxed) / LARGE) as usize];
        }
        let Some(slot) = self.free_slots(slots) else {
            add(NO_SLOT, 1);
            said_once(&SAID_SLOTS, "pieces: their address range is full; buffers made from now on are served from title memory (said once; counted)");
            return None;
        };
        let host = crate::host::host()?;
        // A large buffer is a reserved one where the host can (module
        // comment): in the common state, as a committed one is.
        let sparse = if large {
            let sparse = crate::sparse::Sparse::new(
                size,
                CHUNK,
                windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_STATE_COMMON,
                crate::sparse::Class::Geometry,
            );
            if sparse.is_none() {
                crate::sparse::whole(crate::sparse::Class::Geometry);
            }
            sparse
        } else {
            None
        };
        let resource = match &sparse {
            Some(s) => {
                crate::host::note_buffer("streamed geometry's pieces, reserved", s.resource(), size);
                Some(s.resource().clone())
            }
            None => host.uav_buffer(crate::hostmem::Pool::Geometry, size),
        };
        let Some(resource) = resource else {
            add(NO_BUFFER, 1);
            said_once(&SAID_BUFFER, "pieces: no buffer on the card for more pieces; buffers made from now on are served from title memory (said once; counted)");
            return None;
        };
        let start = slot_address(slot);
        crate::host::name(&resource, || {
            format!("pieces {start:#x}+{size:#x}, {}", if large { "large" } else { "a piece's own" })
        });
        let shadow = Arc::new(Shadow::pieces(resource.clone(), start, size));
        {
            let mut shadows = SHADOWS.write().unwrap_or_else(|e| e.into_inner());
            for s in slot..slot + slots {
                self.taken[s as usize] = true;
                if let Some(e) = shadows.get_mut(s as usize) {
                    *e = Some(ShadowSlot {
                        shadow: shadow.clone(),
                        large,
                    });
                }
            }
            crate::descriptor::stage::changed(start, start + u64::from(slots) * LARGE);
        }
        let free = large.then(|| FreeRuns::from_single(0, UNITS));
        let max_free = if large { UNITS } else { 0 };
        self.buffers.insert(slot, Buffer { resource, slots, free, max_free, sparse });
        if large {
            self.large_made += 1;
            add(LARGE_MADE, 1);
        } else {
            self.own_made += 1;
            add(OWN_MADE, 1);
        }
        Some(slot)
    }

    /// Room for a piece of `len` bytes: its slot and offset, and the chunks
    /// it holds of a reserved buffer. `None` too (counted with no buffer)
    /// where the card has no memory for a chunk it needs.
    fn room(&mut self, len: u64) -> Option<(u32, u64, Option<crate::sparse::Span>)> {
        if len > OWN {
            let size = (len + TAIL).next_multiple_of(1 << 16);
            let slot = self.new_buffer(size.div_ceil(LARGE) as u32, size, false)?;
            return Some((slot, 0, None));
        }
        let n = (len / UNIT) as u32;
        let mut found = self.held_fit(n);
        if found.is_none() {
            for (&slot, b) in &mut self.buffers {
                if b.max_free < n {
                    continue;
                }
                let Some(free) = b.free.as_mut() else { continue };
                if let Some(first) = take_units(free, &mut b.max_free, n) {
                    found = Some((slot, first));
                    break;
                }
            }
        }
        let (slot, first) = match found {
            Some(found) => found,
            None => {
                let slot = self.new_buffer(1, LARGE, true)?;
                let b = self.buffers.get_mut(&slot)?;
                let free = b.free.as_mut()?;
                (slot, take_units(free, &mut b.max_free, n)?)
            }
        };
        let offset = u64::from(first) * UNIT;
        let b = self.buffers.get_mut(&slot)?;
        let span = match &b.sparse {
            Some(sparse) => match sparse.span(offset, len) {
                Some(span) => Some(span),
                None => {
                    if let Some(free) = b.free.as_mut() {
                        give(free, &mut b.max_free, first, n);
                    }
                    add(NO_BUFFER, 1);
                    return None;
                }
            },
            None => None,
        };
        Some((slot, offset, span))
    }

    /// Room for `n` units in chunks of a reserved large buffer that have
    /// memory already: its slot and first unit, taken (LarpCity #5692). Each
    /// free run that holds them is tried at its start and at its end (beside
    /// the next piece), the first [`FIT_LOOK`] of a buffer. A piece placed so
    /// maps nothing new, and the chunks a released piece left partly used
    /// fill again before an empty one is mapped: the first fit alone took the
    /// lowest free units, whether their chunk had memory or not.
    fn held_fit(&mut self, n: u32) -> Option<(u32, u32)> {
        let len = u64::from(n) * UNIT;
        for (&slot, b) in &mut self.buffers {
            if b.max_free < n {
                continue;
            }
            let (Some(free), Some(sparse)) = (b.free.as_mut(), b.sparse.as_ref()) else { continue };
            let found = if search_sorts() {
                let tries = fit_tries(free, n, FIT_LOOK);
                if tries.is_empty() {
                    continue;
                }
                let ranges: Vec<(u64, u64)> = tries.iter().map(|&(_, at)| (u64::from(at) * UNIT, len)).collect();
                sparse.first_held(&ranges).map(|i| tries[i])
            } else {
                sparse.look_held(|held| first_held_fit(free, n, FIT_LOOK, |at| held(u64::from(at) * UNIT, len))).flatten()
            };
            if let Some((run, at)) = found {
                take_at(free, run, at, n);
                if free.is_empty() {
                    b.max_free = 0;
                }
                return Some((slot, at));
            }
        }
        None
    }

    /// The piece at `address` is released: its space rests until the
    /// submissions started now have finished, and the staged views' entries
    /// of the views the title made of it end
    /// (`crate::descriptor::stage::left`).
    fn release(&mut self, address: u64) {
        let Some(p) = self.pieces.remove(&address) else { return };
        unseen(address);
        crate::descriptor::stage::left(address, address + p.len.max(1));
        for part in p.system / REACH..=(p.system + p.used.max(1) - 1) / REACH {
            if let Some(there) = self.by_system.get_mut(&part) {
                // Their order says nothing: [`State::meeting`] sorts what it finds.
                if let Some(i) = there.iter().position(|t| t.0 == address) {
                    there.swap_remove(i);
                }
                if there.is_empty() {
                    self.by_system.remove(&part);
                }
            }
        }
        by_object_remove_if(&mut self.by_object, &OBJECT_FILTER, p.object, Some(address));
        let started = crate::host::submissions().0;
        let own = self.buffers.get(&p.slot).is_some_and(|b| b.free.is_none());
        let rest = if own { Rest::Own(p.slot) } else { Rest::Units(p.slot, (p.offset / UNIT) as u32, (p.len / UNIT) as u32, p.span) };
        if crate::list::releases_wait() {
            // A list written down may still name the piece's address, which
            // its buffer answers for ([`answer`]): the space rests from the
            // time the list is translated, not from now.
            crate::list::keep_back_till(crate::list::Kept::Pieces, 0, 0, move || {
                if let Some(s) = state().as_mut() {
                    s.rest(crate::host::submissions().0, rest);
                }
            });
            return;
        }
        self.rest(started, rest);
    }

    /// `rest` is given back when the submissions up to `started` have
    /// finished.
    fn rest(&mut self, started: u64, rest: Rest) {
        self.resting.push_back((started, rest));
        NEXT_REST.store(self.resting.front().map_or(u64::MAX, |r| r.0), Ordering::Release);
    }
}

/// A cut of upload memory: the buffer, the offset in it, where the CPU
/// writes the bytes, and the staging arena index (none for an own buffer).
type Cut = (ID3D12Resource, u64, *mut u8, Option<usize>);

/// `len` bytes of upload memory via `crate::staging::Staging`: the buffer,
/// offset, CPU mapping, and staging arena index. `STATE` protects the table
/// only: memory is made with `STATE` let go so submissions are not stalled.
fn upload(len: u64) -> Option<Cut> {
    let mut made: Option<crate::staging::Made> = None;
    loop {
        let want = {
            let mut g = state();
            let s = g.get_or_insert_with(State::default);
            match s.staging.cut_from(len, &mut made) {
                Ok(piece) => {
                    let cut = (piece.buffer, piece.offset, piece.data, piece.arena);
                    drop(g);
                    drop(made);
                    return Some(cut);
                }
                Err(want) => want,
            }
        };
        drop(made.take());
        made = Some(want.make()?);
    }
}

/// Releases idle upload arenas from `STATE`'s staging pool outside the lock.
pub(crate) fn trim_uploads(finished: u64, now: u64) {
    let released = match STATE.try_lock() {
        Ok(mut g) => g.as_mut().map(|s| s.staging.trim(finished, now)).unwrap_or_default(),
        Err(_) => return,
    };
    if !released.is_empty() {
        tracing::debug!(arenas = released.len(), "pieces: released idle upload arenas");
    }
}

/// `n` units from the first free run that has them, tightening `max_free` to
/// the exact maximum run length when no run fits `n`.
fn take_units(free: &mut FreeRuns, max_free: &mut u32, n: u32) -> Option<u32> {
    let (first, len) = match free.first_fit(n) {
        Ok(found) => found,
        Err(exact_max) => {
            *max_free = exact_max;
            return None;
        }
    };
    free.remove_run(first);
    if len > n {
        free.insert_run(first + n, len - n);
    }
    if free.is_empty() {
        *max_free = 0;
    }
    Some(first)
}

/// `LARP_PIECES_SEARCH`: `sort` looks for room in chunks with memory as builds
/// before 1.3.58 did ([`FreeRuns::first_n_fits`]); else [`first_held_fit`],
/// which finds the same place.
fn search_sorts() -> bool {
    static SORTS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *SORTS.get_or_init(|| {
        let sorts = std::env::var("LARP_PIECES_SEARCH").is_ok_and(|v| v.trim().eq_ignore_ascii_case("sort"));
        tracing::info!("pieces: free space is searched by {}", if sorts { "sort (LARP_PIECES_SEARCH=sort)" } else { "walk" });
        sorts
    })
}

/// The first of [`fit_tries`]'s places that `held` takes, asked in the same
/// order and no further: (the run's first unit, the first unit).
fn first_held_fit(free: &FreeRuns, n: u32, most: usize, held: impl Fn(u32) -> bool) -> Option<(u32, u32)> {
    let mut found = None;
    free.walk_fits(n, most, |run, len| {
        let end = run + len - n;
        if held(run) {
            found = Some((run, run));
        } else if len > n && held(end) {
            found = Some((run, end));
        }
        found.is_some()
    });
    found
}

/// Where `n` units may go, from the first `most` free runs that hold them:
/// (the run's first unit, the first unit taken), at the run's start and,
/// where it is longer, at its end.
fn fit_tries(free: &FreeRuns, n: u32, most: usize) -> Vec<(u32, u32)> {
    let fits = free.first_n_fits(n, most);
    let mut tries = Vec::with_capacity(fits.len() * 2);
    for (run, len) in fits {
        tries.push((run, run));
        if len > n {
            tries.push((run, run + len - n));
        }
    }
    tries
}

/// Units `[at, at + n)` taken from the free run that starts at `run` (and
/// holds them): what is left of the run before and after them stays free.
/// (`max_free` stays an upper bound: [`take_units`] tightens it.)
fn take_at(free: &mut FreeRuns, run: u32, at: u32, n: u32) {
    let Some(len) = free.remove_run(run) else { return };
    debug_assert!(run <= at && at + n <= run + len);
    if at > run {
        free.insert_run(run, at - run);
    }
    if run + len > at + n {
        free.insert_run(at + n, run + len - at - n);
    }
}

/// For the card memory census (`crate::hostmem`): the bytes of live pieces
/// in large buffers, of pieces in buffers of their own, and the bytes
/// resting until their submissions finish. Against the chunks mapped
/// (`crate::sparse::counts`) it shows what the chunks hold that no piece
/// uses.
pub(crate) fn held() -> [u64; 3] {
    let g = state();
    let Some(s) = g.as_ref() else { return [0; 3] };
    let mut out = [0u64; 3];
    for p in s.pieces.values() {
        let own = s.buffers.get(&p.slot).is_some_and(|b| b.free.is_none());
        out[usize::from(own)] += p.len;
    }
    out[2] = s
        .resting
        .iter()
        .map(|(_, r)| match r {
            Rest::Units(_, _, n, _) => u64::from(*n) * UNIT,
            Rest::Own(slot) => s.buffers.get(slot).map_or(0, |b| u64::from(b.slots) * LARGE),
        })
        .sum();
    out
}

/// Units `[first, first + n)` free again, joined with their neighbours.
fn give(free: &mut FreeRuns, max_free: &mut u32, mut first: u32, mut n: u32) {
    if let Some((&a, &len)) = free.by_addr.range(..first).next_back()
        && a + len == first
    {
        free.remove_run(a);
        first = a;
        n += len;
    }
    if let Some(&len) = free.by_addr.get(&(first + n)) {
        free.remove_run(first + n);
        n += len;
    }
    free.insert_run(first, n);
    *max_free = (*max_free).max(n);
}

static SAID_SLOTS: std::sync::Once = std::sync::Once::new();
static SAID_BUFFER: std::sync::Once = std::sync::Once::new();
static SAID_UPLOAD: std::sync::Once = std::sync::Once::new();

fn said_once(once: &'static std::sync::Once, text: &'static str) {
    once.call_once(|| tracing::warn!("{text}"));
}

/// The title creates buffer object `object` (its vtable `vtable`, bind
/// `bind`) over `len` bytes of memory at `system` (`gbuf_create_resource`,
/// replaced by the front end). Memory in the arena gets a piece: its
/// address, which the object's +0x38 holds from now on, its bytes as they
/// are now on their way up. None for memory outside the arena, and
/// (counted) when the card or the range has no room: the buffer is then
/// served from title memory as any other.
pub fn make(object: usize, vtable: usize, system: usize, len: usize, bind: u16) -> Option<u64> {
    if RANGE[1].load(Relaxed) == 0 {
        return None;
    }
    if !crate::pager::in_arena(system, len.max(1)) {
        // The object was made before, over memory in the arena, and not
        // ended since: that piece is not its any more.
        if OBJECT_FILTER.may_contain(object)
            && let Some(s) = state().as_mut()
            && let Some(old) = s.by_object.get(&object).copied()
        {
            s.release(old);
            add(REMADE, 1);
        }
        return None;
    }
    let _zone = larp_tracy::zone!("pieces: made");
    #[cfg(feature = "diagnostics")]
    let began = std::time::Instant::now();
    let kind = kind_of(vtable);
    let plen = (len as u64).max(1).next_multiple_of(UNIT);
    let settled_drop;
    let (address, id) = {
        let mut g = state();
        let s = g.get_or_insert_with(State::default);
        settled_drop = s.settle();
        // The same object made again with no end between: its piece is
        // not the title's any more.
        if let Some(&old) = s.by_object.get(&object) {
            s.release(old);
            add(REMADE, 1);
        }
        let meeting = s.meeting(system, system + len.max(1));
        let over = !meeting.is_empty();
        if over {
            add(OVER_LIVE, 1);
            let twice: usize = meeting
                .iter()
                .filter_map(|a| s.pieces.get(a))
                .map(|p| (system + len).min(p.system + p.used).saturating_sub(system.max(p.system)))
                .max()
                .unwrap_or(0);
            add(OVER_BYTES, twice as u64);
            #[cfg(feature = "diagnostics")]
            for old in &meeting {
                if let Some(p) = s.pieces.get(old) {
                    made_over(*old, p, s.next_id, object, vtable, system, len, bind);
                }
            }
        }
        let Some((slot, offset, span)) = s.room(plen) else {
            add(REFUSED, 1);
            return None;
        };
        let address = slot_address(slot) + offset;
        s.next_id += 1;
        let id = s.next_id;
        s.pieces.insert(
            address,
            Piece {
                id,
                slot,
                offset,
                len: plen,
                system,
                used: len,
                object,
                bind,
                kind,
                written: false,
                span,
                #[cfg(feature = "diagnostics")]
                bound: false,
            },
        );
        s.index(address, system, len);
        seen(address, Seen { len: plen, system, written: false });
        by_object_publish(&mut s.by_object, &OBJECT_FILTER, object, address);
        (address, id)
    };
    if !settled_drop.is_empty() {
        crate::host::reap_now(0, settled_drop);
    }
    add(MADE + kind as usize, 1);
    #[cfg(feature = "diagnostics")]
    made_bind(bind, kind, vtable);
    go_up(address, id, system, len, 0);
    add(MADE_BYTES, len as u64);
    #[cfg(feature = "diagnostics")]
    add(MADE_US, began.elapsed().as_micros() as u64);
    Some(address)
}

/// The piece made at `address` was not used after all (the title's
/// creation failed after it): released at once.
pub fn unmade(address: u64) {
    let mut g = state();
    if let Some(s) = g.as_mut() {
        s.release(address);
    }
}

/// The title ends buffer object `object`, whose memory is at `system`
/// (`gbuf_release`, before it runs): its piece is released. An object in
/// the arena with no piece is counted (one refused a piece, or one over a
/// piece's address: the compute graph's).
pub fn ended(object: usize, system: usize) {
    if RANGE[1].load(Relaxed) == 0 {
        return;
    }
    if !OBJECT_FILTER.may_contain(object) {
        if crate::pager::in_arena(system, 1) {
            add(ENDED_NO_PIECE, 1);
        }
        return;
    }
    let mut g = state();
    let Some(s) = g.as_mut() else { return };
    match s.by_object.get(&object).copied() {
        Some(address) => {
            s.release(address);
            add(ENDED, 1);
        }
        None if crate::pager::in_arena(system, 1) => add(ENDED_NO_PIECE, 1),
        None => {}
    }
}

/// `len` bytes of the system copy at `system` go up to `at` bytes into the
/// piece `id` at `address`, queued for the next submission; dropped if the
/// piece is gone by then.
fn go_up(address: u64, id: u64, system: usize, len: usize, at: u64) {
    if len == 0 {
        return;
    }
    wait_for_room(len as u64);
    let upload = upload(len as u64);
    let Some((buffer, offset, data, arena)) = upload else {
        add(NO_UPLOAD, 1);
        said_once(&SAID_UPLOAD, "pieces: no upload memory; a piece's bytes did not go up (said once; counted)");
        release_room(state(), len as u64);
        return;
    };
    // SAFETY: the upload memory cut for these `len` bytes.
    let into = unsafe { std::slice::from_raw_parts_mut(data, len) };
    if !crate::host::read_title(system as *const u8, into) {
        add(UNREADABLE, 1);
    }
    let mut g = state();
    let s = g.get_or_insert_with(State::default);
    let Some(to) = s.pieces.get(&address).filter(|p| p.id == id).and_then(|p| Some((s.buffers.get(&p.slot)?.resource.clone(), p.offset)))
    else {
        s.staging.taken(arena, 0);
        release_room(g, len as u64);
        return;
    };
    let (to, offset_in) = to;
    s.copies.push(crate::host::CopyUp {
        class: crate::host::CopyClass::Pieces,
        to,
        from: buffer,
        offset,
        at: offset_in + at,
        len: len as u64,
        arena,
    });
    HAS_COPIES.store(true, Ordering::Release);
}

/// Waits, if upload bytes over the bound wait for a submission, until one
/// took them (at most a second, counted); then counts `len` with them.
fn wait_for_room(len: u64) {
    let mut g = state();
    let busy = |g: &Option<State>| g.as_ref().is_some_and(|s| s.bytes > 0 && s.bytes + len > MOST);
    if busy(&g) {
        add(WAITS, 1);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(1);
        while busy(&g) {
            let left = until.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                add(WAIT_TIMEOUTS, 1);
                break;
            }
            g = DRAINED.wait_timeout(g, left).unwrap_or_else(|e| e.into_inner()).0;
        }
    }
    g.get_or_insert_with(State::default).bytes += len;
}

/// Gives back `len` bytes counted by [`wait_for_room`] for a copy given up
/// (no upload memory, or its piece gone), and wakes makings waiting for room
/// so they do not sleep out [`wait_for_room`]'s full second (LarpCity #6855).
fn release_room(mut g: std::sync::MutexGuard<'static, Option<State>>, len: u64) {
    let Some(s) = g.as_mut() else { return };
    s.bytes = s.bytes.saturating_sub(len);
    drop(g);
    DRAINED.notify_all();
}

/// The copies waiting for the submission about to start (`Host::pieces_send`,
/// ahead of its lists), marked taken by submission `number`.
pub(crate) fn take(number: u64) -> Vec<crate::host::CopyUp> {
    if !HAS_COPIES.load(Ordering::Acquire)
        && NEXT_REST.load(Ordering::Acquire) > crate::host::submissions().1
    {
        return Vec::new();
    }
    let mut g = state();
    let Some(s) = g.as_mut() else { return Vec::new() };
    let settled_drop = s.settle();
    let copies = std::mem::take(&mut s.copies);
    // Only the taken copies' bytes go: copies still being read into upload
    // memory outside the lock stay counted (LarpCity #6855).
    let had: u64 = copies.iter().map(|c| c.len).sum();
    for c in &copies {
        s.staging.taken(c.arena, number);
    }
    HAS_COPIES.store(false, Ordering::Release);
    s.bytes = s.bytes.saturating_sub(had);
    drop(g);
    if !settled_drop.is_empty() {
        crate::host::reap_now(0, settled_drop);
    }
    if had != 0 {
        DRAINED.notify_all();
    }
    copies
}

/// The title finished writing a vertex copy whose vertex buffer uses `len`
/// bytes at `system` (`crate::streamed::filled`): those bytes of its pieces
/// go up again.
pub(crate) fn filled(system: usize, len: usize) {
    if RANGE[1].load(Relaxed) == 0 || len == 0 {
        return;
    }
    let found: Vec<(u64, u64, usize, usize, u64)> = {
        let mut g = state();
        let Some(s) = g.as_mut() else { return };
        let (a, b) = (system, system + len);
        let meeting = s.meeting(a, b);
        meeting
            .into_iter()
            .filter_map(|address| {
                let p = s.pieces.get_mut(&address)?;
                #[cfg(feature = "diagnostics")]
                if p.bound {
                    add(FILLED_BOUND, 1);
                    p.bound = false;
                }
                let from = a.max(p.system);
                let to = b.min(p.system + p.used);
                (to > from).then(|| (address, p.id, from, to - from, (from - p.system) as u64))
            })
            .collect()
    };
    if found.is_empty() {
        add(FILLS_NO_PIECE, 1);
    }
    for (address, id, from, n, at) in found {
        go_up(address, id, from, n, at);
        add(FILLS, 1);
        add(FILL_BYTES, n as u64);
    }
}

/// The streaming allocator takes the memory `[system, system + len)` back
/// (`crate::pager`): the pieces whose system copies meet it are released.
pub(crate) fn released(system: usize, len: usize) {
    if RANGE[1].load(Relaxed) == 0 {
        return;
    }
    let mut g = state();
    let Some(s) = g.as_mut() else { return };
    for address in s.meeting(system, system + len.max(1)) {
        s.release(address);
        add(RELEASED, 1);
    }
}

/// The host copy object of the buffer that holds `address`, a piece's
/// address (`crate::shadow` `found`, before anything else); None outside the
/// range or in a slot with no buffer.
#[track_caller]
pub(crate) fn answer(address: u64) -> Option<Arc<Shadow>> {
    if !holds(address, 1) {
        return None;
    }
    let slot = slot_of(address) as usize;
    let epoch = SHADOWS_EPOCH.load(Ordering::Acquire);
    let cached = LOCAL_SHADOWS
        .try_with(|cell| cell.try_borrow_mut().ok()?.get_or_reset(epoch, slot))
        .ok()
        .flatten();
    let shadow = match cached {
        Some(shadow) => shadow,
        None => {
            let entry = SHADOWS
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .get(slot)
                .and_then(|s| s.as_ref())
                .cloned()?;
            if entry.large && SHADOWS_EPOCH.load(Ordering::Acquire) == epoch {
                let _ = LOCAL_SHADOWS.try_with(|cell| {
                    if let Ok(mut local) = cell.try_borrow_mut() {
                        local.store(epoch, slot, &entry.shadow);
                    }
                });
            }
            entry.shadow
        }
    };
    #[cfg(feature = "diagnostics")]
    {
        ANSWERED.note(std::panic::Location::caller(), 1);
        if let Some(s) = state().as_mut()
            && let Some(address) = s.at(address).map(|(a, _)| *a)
            && let Some(p) = s.pieces.get_mut(&address)
        {
            p.bound = true;
        }
    }
    Some(shadow)
}

/// Diagnostics: an address of the arena reached the card with no piece
/// behind it (`crate::shadow` `found`): answered as any title memory, and
/// counted with its asker.
#[cfg(feature = "diagnostics")]
pub(crate) fn arena_asked(address: u64, at: &'static std::panic::Location<'static>) {
    ARENA_ASKERS.note(at, 1);
    let mut first = FIRST_ARENA.lock().unwrap_or_else(|e| e.into_inner());
    if first.len() < 8 && !first.contains(&(address >> 16)) {
        first.push(address >> 16);
    }
}

/// The system copy of piece address `address`: where the CPU finds the
/// bytes the piece was made from. None for an address with no live piece.
pub fn system(address: u64) -> Option<u64> {
    if !holds(address, 1) {
        return None;
    }
    let (a, p) = look(address)?;
    Some(p.system as u64 + (address - a))
}

/// Who reads at an address it was given ([`readable`]).
#[derive(Clone, Copy)]
pub(crate) enum Reader {
    /// A fill of constants or of a list's scratch memory (`HostList::defer_fill`).
    Fill = 0,
    /// A table's constant view off 256 bytes inside a piece (`crate::draw`).
    Constants = 1,
    /// Rectangle expansion (`crate::draw`).
    Rects = 2,
    /// The ray-tracing input's vertex header (`crate::rt`).
    Header = 3,
    /// The packed indices of format 53 (`crate::bvh`).
    PackedIndices = 4,
    /// A `Map` of a resource object at a piece (`crate::resource`).
    Map = 5,
}

#[cfg(feature = "diagnostics")]
const READERS: [&str; 6] = ["fills", "constant views", "rectangles", "vertex headers", "packed indices", "maps"];

/// Where the layer reads `[at, at + len)` (an address it was given): a
/// piece's system copy for a piece's address (counted by reader, and apart
/// where a program was declared to write the piece: its bytes on the card
/// are not the system copy's), else `at`.
pub(crate) fn readable(at: u64, len: u64, reader: Reader) -> u64 {
    if !holds(at, len) {
        return at;
    }
    let Some((a, p)) = look(at) else {
        add(READ_NO_PIECE, 1);
        return at;
    };
    add(READS + reader as usize, 1);
    if p.written {
        add(READS_WRITTEN + reader as usize, 1);
    }
    p.system as u64 + (at - a)
}

/// [`readable`] for a piece no program was declared to write: None for
/// the address of one that was (its bytes on the card are not the system
/// copy's).
pub(crate) fn readable_unwritten(at: u64, len: u64, reader: Reader) -> Option<u64> {
    if !holds(at, len) {
        return Some(at);
    }
    let Some((a, p)) = look(at) else {
        add(READ_NO_PIECE, 1);
        return Some(at);
    };
    if p.written {
        return None;
    }
    add(READS + reader as usize, 1);
    Some(p.system as u64 + (at - a))
}

/// Shaders were declared to write `[address, address + len)`, piece
/// addresses (`Shadow::gpu_writes`): the piece is the GPU's from now on.
/// Counted by asker, kind and bind.
#[track_caller]
pub(crate) fn gpu_written(address: u64, len: u64) {
    // Most are of a piece marked long ago, and a piece stays marked. Diagnostics count each.
    #[cfg(not(feature = "diagnostics"))]
    if own_index() && look(address).is_some_and(|(_, p)| p.written) {
        return;
    }
    let mut g = state();
    let Some(s) = g.as_mut() else { return };
    let Some(a) = s.at(address).map(|(a, _)| *a) else {
        add(WRITES_NO_PIECE, 1);
        return;
    };
    let Some(p) = s.pieces.get_mut(&a) else { return };
    p.mark_written(a);
    #[cfg(feature = "diagnostics")]
    {
        WRITERS.note(std::panic::Location::caller(), 1);
        add(WRITES + p.kind as usize, 1);
        add(WRITE_BYTES, len);
        let bind = p.bind;
        drop(g);
        let mut binds = WRITE_BINDS.lock().unwrap_or_else(|e| e.into_inner());
        *binds.entry(bind).or_default() += 1;
    }
    #[cfg(not(feature = "diagnostics"))]
    let _ = len;
}

/// A write the layer would make itself at a piece's address.
#[derive(Clone, Copy)]
pub(crate) enum Refused {
    /// The ray-tracing post-build size (`crate::rt`).
    PostBuild = 0,
    /// A list's write of a value (`crate::list` `defer_write_on`).
    ListWrite = 1,
    /// A title copy made in memory, to or from a piece (`crate::host`
    /// `copy_mapped`).
    TitleCopy = 2,
}

const REFUSALS: [&str; 3] = ["post-build sizes", "list writes", "title copies in memory"];

/// A write at a piece's address is refused: counted, the first of each
/// kind said.
pub(crate) fn refused(what: Refused, at: u64, len: u64) {
    add(REFUSED_WRITES + what as usize, 1);
    static SAID: [std::sync::Once; 3] = [const { std::sync::Once::new() }; 3];
    SAID[what as usize].call_once(|| {
        tracing::warn!(
            at = format_args!("{at:#x}"),
            len,
            "pieces: a write of the layer's own at a piece's address is refused ({}; said once per kind, counted)",
            REFUSALS[what as usize]
        )
    });
}

/// A write of ours into title memory the layer makes for the card's work.
#[cfg(feature = "diagnostics")]
#[derive(Clone, Copy)]
pub(crate) enum Ours {
    /// A list's bottom-of-pipe write (`crate::queue`).
    BottomOfPipe = 0,
    /// A title copy carried out in memory (`crate::host` `copy_mapped`).
    TitleCopy = 1,
}

/// Diagnostics: a write of ours into `[at, at + len)` that meets a live
/// piece's system copy is counted (none expected: the piece does not see
/// it).
#[cfg(feature = "diagnostics")]
pub(crate) fn ours(at: usize, len: usize, kind: Ours) {
    if RANGE[1].load(Relaxed) == 0 || !crate::pager::in_arena(at, len.max(1)) {
        return;
    }
    let meets = state().as_ref().is_some_and(|s| !s.meeting(at, at + len.max(1)).is_empty());
    if meets {
        add(OURS + kind as usize, 1);
    }
}

/// The compute graph's source object `object` (`gbuf_uav_alias_slot_create_q`,
/// replaced by the front end) asks for `size` bytes over its buffer: its
/// piece's address, the memory the title's new buffer is made at. None
/// (counted) for a source with no piece; a size past the piece's end is
/// counted and the piece's address given.
pub fn alias_source(object: usize, size: u64) -> Option<u64> {
    if RANGE[1].load(Relaxed) == 0 {
        return None;
    }
    if !OBJECT_FILTER.may_contain(object) {
        add(ALIAS_NO_PIECE, 1);
        return None;
    }
    let g = state();
    let s = g.as_ref()?;
    let Some(&address) = s.by_object.get(&object) else {
        add(ALIAS_NO_PIECE, 1);
        return None;
    };
    if s.at(address).is_some_and(|(a, p)| address - a + size > p.len) {
        add(ALIAS_PAST_END, 1);
    }
    Some(address)
}

/// Diagnostics: the ray-tracing input reads the 32 bytes before the vertex
/// buffer at `vb` from `header` (`crate::rt`): counted when `vb` is a
/// piece's and the header lies outside that piece (the format's header is
/// shorter than the input reads).
pub(crate) fn header(header: u64, vb: u64) {
    if !holds(vb, 1) {
        return;
    }
    let same = match (look(header), look(vb)) {
        (Some((a, _)), Some((b, _))) => a == b,
        _ => false,
    };
    if !same {
        add(HEADER_OUTSIDE, 1);
    }
}

// ---- counts (diagnostics) ----

mod at {
    pub(super) const MADE: usize = 0; // by kind, 3
    pub(super) const MADE_BYTES: usize = 3;
    #[cfg(feature = "diagnostics")]
    pub(super) const MADE_US: usize = 4;
    pub(super) const OVER_LIVE: usize = 5;
    pub(super) const REFUSED: usize = 6;
    pub(super) const NO_SLOT: usize = 7;
    pub(super) const NO_BUFFER: usize = 8;
    pub(super) const LARGE_MADE: usize = 9;
    pub(super) const OWN_MADE: usize = 10;
    pub(super) const RELEASED: usize = 11;
    pub(super) const SETTLED: usize = 12;
    pub(super) const FILLS: usize = 13;
    pub(super) const FILL_BYTES: usize = 14;
    pub(super) const FILLS_NO_PIECE: usize = 15;
    #[cfg(feature = "diagnostics")]
    pub(super) const FILLED_BOUND: usize = 16;
    pub(super) const NO_UPLOAD: usize = 17;
    pub(super) const UNREADABLE: usize = 18;
    pub(super) const WAITS: usize = 19;
    pub(super) const WAIT_TIMEOUTS: usize = 20;
    pub(super) const READS: usize = 21; // by reader, 6
    pub(super) const READS_WRITTEN: usize = 27; // by reader, 6
    pub(super) const READ_NO_PIECE: usize = 33;
    #[cfg(feature = "diagnostics")]
    pub(super) const WRITES: usize = 34; // by kind, 3
    #[cfg(feature = "diagnostics")]
    pub(super) const WRITE_BYTES: usize = 37;
    pub(super) const WRITES_NO_PIECE: usize = 38;
    pub(super) const REFUSED_WRITES: usize = 39; // by kind, 3
    #[cfg(feature = "diagnostics")]
    pub(super) const OURS: usize = 42; // by kind, 2
    pub(super) const ALIAS_NO_PIECE: usize = 44;
    pub(super) const ALIAS_PAST_END: usize = 45;
    pub(super) const HEADER_OUTSIDE: usize = 46;
    #[cfg(feature = "diagnostics")]
    pub(super) const VERTEX_CONSTANT: usize = 47;
    pub(super) const UPLOADED: usize = 48;
    pub(super) const UPLOADED_BYTES: usize = 49;
    pub(super) const REMADE: usize = 50;
    pub(super) const OVER_BYTES: usize = 51;
    pub(super) const ENDED: usize = 52;
    pub(super) const ENDED_NO_PIECE: usize = 53;
    pub(super) const COPY_WAITS: usize = 54;
    pub(super) const RECTS_GONE: usize = 55;
    pub(super) const COUNTS: usize = 56;
}
use at::*;

static FRAME: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];

#[inline]
fn add(i: usize, n: u64) {
    #[cfg(feature = "diagnostics")]
    FRAME[i].fetch_add(n, Relaxed);
    #[cfg(not(feature = "diagnostics"))]
    let _ = (i, n, &FRAME);
}

/// The copy queue was told to wait for tile mappings of the pieces'
/// buffers before a submission's copies (`Host::copies_behind_tiles`).
pub(crate) fn copies_waited() {
    add(COPY_WAITS, 1);
}

/// The rectangle expansion found a piece's system copy gone at submission
/// (`crate::draw`): its vertices were zeroed.
pub(crate) fn rects_gone() {
    add(RECTS_GONE, 1);
}

/// The copies a submission sent up (`Host::pieces_send`).
pub(crate) fn sent(copies: &[crate::host::CopyUp]) {
    add(UPLOADED, copies.len() as u64);
    add(UPLOADED_BYTES, copies.iter().map(|c| c.len).sum());
}

/// Counts by where in our code they were asked: the place (a `&'static
/// Location` as an address, 0 while free) and its count. No lock.
#[cfg(feature = "diagnostics")]
struct Askers([(AtomicUsize, AtomicU64); 32]);

#[cfg(feature = "diagnostics")]
impl Askers {
    const fn new() -> Askers {
        Askers([const { (AtomicUsize::new(0), AtomicU64::new(0)) }; 32])
    }

    fn note(&self, at: &'static std::panic::Location<'static>, n: u64) {
        let key = std::ptr::from_ref(at) as usize;
        for slot in &self.0 {
            let held = slot.0.load(Relaxed);
            let ours = held == key
                || (held == 0 && slot.0.compare_exchange(0, key, Relaxed, Relaxed).map_or_else(|now| now == key, |_| true));
            if ours {
                slot.1.fetch_add(n, Relaxed);
                return;
            }
        }
    }

    /// The counts since the last take, largest first, as "where n".
    fn take(&self, frames: f64) -> (f64, String) {
        let mut v: Vec<(String, u64)> = self
            .0
            .iter()
            .filter_map(|slot| {
                let (key, n) = (slot.0.load(Relaxed), slot.1.swap(0, Relaxed));
                // SAFETY: a key is the address of the `&'static Location` it was stored from.
                (key != 0 && n > 0).then(|| (unsafe { &*(key as *const std::panic::Location<'static>) }.to_string(), n))
            })
            .collect();
        v.sort_by(|x, y| y.1.cmp(&x.1));
        let all = v.iter().map(|a| a.1).sum::<u64>() as f64 / frames;
        let named = v.iter().take(8).map(|(at, n)| format!("{at} {:.1}", *n as f64 / frames)).collect::<Vec<_>>().join(", ");
        (all, named)
    }
}

#[cfg(feature = "diagnostics")]
static ANSWERED: Askers = Askers::new();
#[cfg(feature = "diagnostics")]
static ARENA_ASKERS: Askers = Askers::new();
#[cfg(feature = "diagnostics")]
static WRITERS: Askers = Askers::new();
/// The first 64 KiB blocks of the arena asked for with no piece since the
/// last line.
#[cfg(feature = "diagnostics")]
static FIRST_ARENA: Mutex<Vec<u64>> = Mutex::new(Vec::new());
/// Pieces made by bind bit, since the last line.
#[cfg(feature = "diagnostics")]
static BIND_BITS: [AtomicU64; 16] = [const { AtomicU64::new(0) }; 16];
/// Shader writes declared by the piece's bind, since the last line.
#[cfg(feature = "diagnostics")]
static WRITE_BINDS: Mutex<BTreeMap<u16, u64>> = Mutex::new(BTreeMap::new());
/// The classes of the pieces of kind "other" seen, each named once.
#[cfg(feature = "diagnostics")]
static OTHER_CLASSES: Mutex<Vec<usize>> = Mutex::new(Vec::new());

/// Diagnostics, since the start: buffer objects made over bytes of a live
/// piece, by whether the bytes are the first object's exactly or only meet
/// them, and by whether the first object's header is still as it was made.
#[cfg(feature = "diagnostics")]
static OVER: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
/// The first of them, named.
#[cfg(feature = "diagnostics")]
static OVER_NAMED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Diagnostics: buffer object `object` is made over bytes of the live
/// piece `old` at `address`: counted by what the two are, the first 24
/// named with the title's chain at the second making. A live piece's
/// object was not ended by the title (`ended`); whether it is still there
/// is read from its header: its memory (+0x18) the piece's system copy
/// and, unless it is a constant buffer (whose +0x38 is a view record), its
/// +0x38 the piece's address. A header that changed is a placed object
/// whose chunk was used again with no end.
#[cfg(feature = "diagnostics")]
#[allow(clippy::too_many_arguments)]
fn made_over(address: u64, old: &Piece, made: u64, object: usize, vtable: usize, system: usize, len: usize, bind: u16) {
    let word = |at: usize| {
        let mut held = [0u8; 8];
        crate::host::read_title((old.object + at) as *const u8, &mut held).then(|| u64::from_le_bytes(held))
    };
    let as_made = word(0x18) == Some(old.system as u64) && (old.bind & 4 != 0 || word(0x38) == Some(address));
    let same_bytes = old.system == system && old.used == len;
    let case = usize::from(!same_bytes) * 2 + usize::from(!as_made);
    OVER[case].fetch_add(1, Relaxed);
    static NAMED: AtomicU64 = AtomicU64::new(0);
    if NAMED.fetch_add(1, Relaxed) < 24 {
        OVER_NAMED.lock().unwrap_or_else(|e| e.into_inner()).push(format!(
            "first: object {:#x} {:?} bind {:#x} memory {:#x}+{:#x} made {} makings ago, its header {}; second: \
             object {object:#x} {:?} bind {bind:#x} memory {system:#x}+{len:#x}; by {}",
            old.object,
            old.kind,
            old.bind,
            old.system,
            old.used,
            made.saturating_sub(old.id),
            if as_made { "as it was made" } else { "changed" },
            kind_of(vtable),
            crate::writers::chain_text(&crate::writers::title_chain()),
        ));
    }
}

/// Diagnostics: a piece made with bind `bind`: counted by bit; one with a
/// vertex or index bit and the constant-buffer bit (its +0x38 a record,
/// which the rewritten loads would bind as an address) is named once; a
/// class of kind "other" is named once.
#[cfg(feature = "diagnostics")]
fn made_bind(bind: u16, kind: Kind, vtable: usize) {
    for (bit, n) in BIND_BITS.iter().enumerate() {
        if bind >> bit & 1 != 0 {
            n.fetch_add(1, Relaxed);
        }
    }
    if bind & 3 != 0 && bind & 4 != 0 {
        add(VERTEX_CONSTANT, 1);
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::warn!(
                bind = format_args!("{bind:#x}"),
                vtable = format_args!("{vtable:#x}"),
                "pieces: a buffer with a vertex or index bind and the constant-buffer bit has a piece; its +0x38 is a \
                 view record, which the root view loads take for an address (said once; counted)"
            )
        });
    }
    if kind == Kind::Other {
        let mut seen = OTHER_CLASSES.lock().unwrap_or_else(|e| e.into_inner());
        if !seen.contains(&vtable) {
            seen.push(vtable);
            tracing::debug!(
                vtable = format_args!("{vtable:#x}"),
                bind = format_args!("{bind:#x}"),
                "pieces: a piece of a buffer object of another class than placed buffers and vertex buffers (said once \
                 per class)"
            );
        }
    }
}

/// The frame lines (diagnostics), with the range open.
#[cfg(feature = "diagnostics")]
pub(crate) fn report(frames: f64) {
    if RANGE[1].load(Relaxed) == 0 {
        return;
    }
    let c: [u64; COUNTS] = std::array::from_fn(|i| FRAME[i].swap(0, Relaxed));
    let per = |i: usize| c[i] as f64 / frames;
    let mb = |i: usize| c[i] as f64 / 1e6 / frames;
    let (live, live_bytes, large, own, resting, waiting) = state().as_ref().map_or((0, 0, 0, 0, 0, 0), |s| {
        (
            s.pieces.len(),
            s.pieces.values().map(|p| p.len).sum::<u64>(),
            s.buffers.values().filter(|b| b.free.is_some()).count(),
            s.buffers.values().filter(|b| b.free.is_none()).count(),
            s.resting.len(),
            s.bytes,
        )
    });
    tracing::debug!(
        "  pieces per frame: made {:.2} placed, {:.2} vertex copies, {:.2} other ({:.2} MB, {:.2} ms on the making \
         threads); vertex copies' fills {:.2} ({:.3} MB), fills with no piece {:.2}; copies sent up {:.2} ({:.2} MB); \
         released by the allocator {:.2}, at their object's end {:.2} (ends of objects in the arena with no piece \
         {:.2}), at their object's making again {:.2}; spaces free again once the submissions started at their \
         release finished {:.2}; buffer objects made over bytes a live piece has {:.2} ({:.3} MB of such bytes); large \
         buffers made {:.3}, own buffers made {:.3}; now \
         {live} pieces ({} MB), {large} large buffers, {own} own buffers, {resting} spaces waiting, {:.1} MB up \
         waiting; refused (served from title memory) {}: no slot {}, no buffer {}; upload memory refused {}, reads \
         not all there {}, waits for upload memory {:.2} ({:.2} gave up after 1 s)",
        per(MADE),
        per(MADE + 1),
        per(MADE + 2),
        mb(MADE_BYTES),
        c[MADE_US] as f64 / 1e3 / frames,
        per(FILLS),
        mb(FILL_BYTES),
        per(FILLS_NO_PIECE),
        per(UPLOADED),
        mb(UPLOADED_BYTES),
        per(RELEASED),
        per(ENDED),
        per(ENDED_NO_PIECE),
        per(REMADE),
        per(SETTLED),
        per(OVER_LIVE),
        mb(OVER_BYTES),
        per(LARGE_MADE),
        per(OWN_MADE),
        live_bytes >> 20,
        waiting as f64 / 1e6,
        c[REFUSED],
        c[NO_SLOT],
        c[NO_BUFFER],
        c[NO_UPLOAD],
        c[UNREADABLE],
        per(WAITS),
        per(WAIT_TIMEOUTS),
    );
    let n = crate::sparse::counts(crate::sparse::Class::Geometry);
    let mib = |b: u64| b as f64 / (1 << 20) as f64;
    // What the live pieces would hold with memory in steps of each size:
    // the steps any piece lies on (the pieces are in address order).
    const STEPS: [u64; 4] = [64 << 10, 256 << 10, 1 << 20, 4 << 20];
    let on_steps: [u64; 4] = state().as_ref().map_or([0; 4], |s| {
        let mut held = [0u64; 4];
        let mut next = [0u64; 4];
        for (&address, p) in &s.pieces {
            for (i, step) in STEPS.iter().enumerate() {
                let first = (address / step).max(next[i]);
                let end = (address + p.len).div_ceil(*step);
                if end > first {
                    held[i] += (end - first) * step;
                    next[i] = end;
                }
            }
        }
        held
    });
    tracing::debug!(
        "  pieces, the large buffers as reserved buffers with memory where pieces lie (tiled resources tier {}; from \
         tier 2): {} alive ({:.0} MB reserved, {:.1} MB with memory in {} chunks mapped); per frame: chunks mapped \
         {:.2}, unmapped {:.2}, the copy queue told to wait for mappings {:.2}; since the start: pieces refused for \
         want of a chunk's memory {} (expected 0), large buffers made whole instead {}; the live pieces lie on {:.0} \
         MB in steps of 64 KiB, {:.0} of 256 KiB, {:.0} of 1 MiB, {:.0} of 4 MiB (own buffers with them)",
        n.tier,
        n.buffers,
        mib(n.reserved),
        mib(n.held),
        n.mapped,
        n.maps as f64 / frames,
        n.unmaps as f64 / frames,
        per(COPY_WAITS),
        n.refused,
        n.whole,
        mib(on_steps[0]),
        mib(on_steps[1]),
        mib(on_steps[2]),
        mib(on_steps[3]),
    );
    let (answered, answerers) = ANSWERED.take(frames);
    let (arena, arena_askers) = ARENA_ASKERS.take(frames);
    let first: Vec<u64> = std::mem::take(&mut *FIRST_ARENA.lock().unwrap_or_else(|e| e.into_inner()));
    tracing::debug!(
        "  pieces per frame, lookups answered from pieces {answered:.0} ({answerers}; a bind kept by a draw's memo or \
         a staged view asks once); arena addresses with no piece \
         answered as title memory {arena:.1} ({arena_askers}; the first blocks: {})",
        first.iter().map(|b| format!("{:#x}", b << 16)).collect::<Vec<_>>().join(", "),
    );
    let (writes, writers) = WRITERS.take(frames);
    let binds: BTreeMap<u16, u64> = std::mem::take(&mut *WRITE_BINDS.lock().unwrap_or_else(|e| e.into_inner()));
    tracing::debug!(
        "  pieces per frame, shader writes declared into pieces {writes:.2} ({writers}; {:.2} MB), by kind {}, by bind \
         {}; into the range with no piece {:.2}",
        mb(WRITE_BYTES),
        KINDS.iter().enumerate().map(|(i, k)| format!("{k} {:.2}", per(WRITES + i))).collect::<Vec<_>>().join(", "),
        binds.iter().map(|(b, n)| format!("{b:#x} {:.2}", *n as f64 / frames)).collect::<Vec<_>>().join(", "),
        per(WRITES_NO_PIECE),
    );
    tracing::debug!(
        "  pieces per frame, the layer's reads at a piece's address, from its system copy: {}; of pieces a program was \
         declared to write (the card's bytes differ): {}; at an address of the range with no piece {:.2}; rectangles \
         whose system copy was gone at submission (not drawn) {:.2}; writes of ours refused (expected 0): {}; \
         writes of ours into a live piece's system copy (expected 0): bottom-of-pipe \
         {:.2}, title copies {:.2}",
        READERS.iter().enumerate().map(|(i, r)| format!("{r} {:.2}", per(READS + i))).collect::<Vec<_>>().join(", "),
        READERS
            .iter()
            .enumerate()
            .map(|(i, r)| format!("{r} {:.2}", per(READS_WRITTEN + i)))
            .collect::<Vec<_>>()
            .join(", "),
        per(READ_NO_PIECE),
        per(RECTS_GONE),
        REFUSALS.iter().enumerate().map(|(i, r)| format!("{r} {:.2}", per(REFUSED_WRITES + i))).collect::<Vec<_>>().join(", "),
        per(OURS),
        per(OURS + 1),
    );
    let bits: Vec<String> = BIND_BITS
        .iter()
        .enumerate()
        .filter_map(|(bit, n)| {
            let n = n.swap(0, Relaxed);
            (n > 0).then(|| format!("{:#x} {:.2}", 1u32 << bit, n as f64 / frames))
        })
        .collect();
    tracing::debug!(
        "  pieces per frame, the title's premises: pieces made by bind bit {}; with a vertex or index bit and the \
         constant-buffer bit {:.2} (expected 0); vertex copies filled again after a lookup answered from them {:.2} (expected 0); \
         ray-tracing vertex headers outside the vertex buffer's piece {:.2}; compute graph sources with no piece \
         {:.2}, asking past their piece's end {:.2}",
        if bits.is_empty() { "none".to_owned() } else { bits.join(", ") },
        per(VERTEX_CONSTANT),
        per(FILLED_BOUND),
        per(HEADER_OUTSIDE),
        per(ALIAS_NO_PIECE),
        per(ALIAS_PAST_END),
    );
    let over: Vec<u64> = OVER.iter().map(|n| n.load(Relaxed)).collect();
    if over.iter().any(|&n| n > 0) {
        tracing::debug!(
            "  pieces, buffer objects made over bytes of a live piece since the start: over the same bytes, the first \
             object's header as it was made {}, changed {}; over other bytes that meet them, as it was made {}, \
             changed {}",
            over[0],
            over[1],
            over[2],
            over[3],
        );
        for line in std::mem::take(&mut *OVER_NAMED.lock().unwrap_or_else(|e| e.into_inner())).iter() {
            tracing::debug!("  pieces, a buffer object made over bytes of a live piece: {line}");
        }
    }
}

#[cfg(test)]
mod tests {
    /// What [`State::meeting`] and the readers' own table say is what the table of pieces says,
    /// through pieces made, written and released, over each other and over the index's parts.
    #[test]
    fn the_indexes_say_what_the_table_of_pieces_says() {
        const BASE: u64 = 0x79_0000_0000;
        let mut s = State::default();
        let mut random = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = |below: u64| {
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            random % below
        };
        for step in 0..4000_u64 {
            let address = BASE + next(300) * (UNIT * 64);
            if s.pieces.contains_key(&address) {
                if step % 3 == 0 {
                    s.release(address);
                    assert!(!own_index() || look(address).is_none());
                } else if let Some(p) = s.pieces.get_mut(&address) {
                    p.mark_written(address);
                }
            } else {
                let (system, used) = (0x66_0000_0000 + next(1 << 19) as usize, 1 + next(3 * REACH as u64) as usize);
                let len = (next(64) + 1) * UNIT;
                s.pieces.insert(
                    address,
                    Piece {
                        id: step,
                        slot: u32::MAX - 9,
                        offset: 0,
                        len,
                        system,
                        used,
                        object: 0x55_7770_0000 + step as usize * 16,
                        bind: 0,
                        kind: kind_of(0),
                        written: false,
                        span: None,
                        #[cfg(feature = "diagnostics")]
                        bound: false,
                    },
                );
                s.index(address, system, used);
                seen(address, Seen { len, system, written: false });
            }
            let a = 0x66_0000_0000 + next(1 << 20) as usize;
            let b = a + 1 + next(1 << 17) as usize;
            let whole: Vec<u64> = s.pieces.iter().filter(|(_, p)| p.meets(a, b)).map(|(a, _)| *a).collect();
            assert_eq!(s.meeting(a, b), whole);
            let at = BASE + next(300 * UNIT * 64);
            let there = s.at(at).map(|(a, p)| (*a, Seen { len: p.len, system: p.system, written: p.written }));
            // Without the readers' own table `look` asks the process's pieces, not these.
            assert!(!own_index() || look(at) == there);
        }
        for address in s.pieces.keys().copied().collect::<Vec<_>>() {
            s.release(address);
        }
        assert!(s.by_system.is_empty());
        assert_eq!(SEEN.read().unwrap().range(BASE..BASE + 300 * UNIT * 64).count(), 0);
    }

    /// A piece released under an unfinished list: the title's side of it is
    /// gone at once (its object and memory may be used anew), and its space
    /// begins to rest when the list has ended, not before.
    #[test]
    fn the_space_of_a_piece_rests_from_the_end_of_the_lists_that_may_name_it() {
        const SLOT: u32 = u32::MAX - 7;
        let (address, object) = (0x77_0000_0000_u64, 0x55_1230_usize);
        let resting = || {
            let g = state();
            g.as_ref().map_or(0, |s| s.resting.iter().filter(|r| matches!(r.1, Rest::Units(SLOT, 3, 1, _))).count())
        };
        let put = || {
            let mut g = state();
            let s = g.get_or_insert_with(State::default);
            let piece = Piece {
                id: 1,
                slot: SLOT,
                offset: 3 * UNIT,
                len: UNIT,
                system: 0x66_0000_0000,
                used: 64,
                object,
                bind: 0,
                kind: kind_of(0),
                written: false,
                span: None,
                #[cfg(feature = "diagnostics")]
                bound: false,
            };
            s.pieces.insert(address, piece);
            by_object_publish(&mut s.by_object, &OBJECT_FILTER, object, address);
        };
        for unfinished in [true, false] {
            put();
            let list = unfinished.then(crate::list::unfinished_for_test);
            unmade(address);
            {
                let g = state();
                let s = g.as_ref().unwrap();
                assert!(!s.pieces.contains_key(&address) && !s.by_object.contains_key(&object));
            }
            if unfinished {
                crate::list::give_back_for_test();
                assert_eq!(resting(), 0, "the space is given out again under a list that may read it");
            }
            drop(list);
            let from = std::time::Instant::now();
            while resting() == 0 && from.elapsed().as_secs() < 20 {
                crate::list::give_back_for_test();
            }
            assert_eq!(resting(), 1);
            state().as_mut().unwrap().resting.retain(|r| !matches!(r.1, Rest::Units(SLOT, ..)));
        }
    }

    #[test]
    fn a_piece_tries_each_free_run_at_its_start_and_its_end_and_takes_only_its_units() {
        use super::{FreeRuns, fit_tries, take_at};
        use std::collections::BTreeMap;
        // Runs: 0..4, 10..30, 40..42 (too short for 3).
        let mut free = FreeRuns::default();
        for (start, len) in [(0, 4), (10, 20), (40, 2)] {
            free.insert_run(start, len);
        }
        assert_eq!(fit_tries(&free, 3, 8), vec![(0, 0), (0, 1), (10, 10), (10, 27)]);
        assert_eq!(fit_tries(&free, 3, 1), vec![(0, 0), (0, 1)]);
        // Taken at a run's end: the start stays free; in its middle: both sides.
        take_at(&mut free, 10, 27, 3);
        assert_eq!(free.by_addr, BTreeMap::from([(0, 4), (10, 17), (40, 2)]));
        take_at(&mut free, 10, 12, 3);
        assert_eq!(free.by_addr, BTreeMap::from([(0, 4), (10, 2), (15, 12), (40, 2)]));
        take_at(&mut free, 0, 0, 4);
        assert_eq!(free.by_addr, BTreeMap::from([(10, 2), (15, 12), (40, 2)]));
    }

    use super::*;

    #[test]
    fn object_filter_tracks_inserts_collisions_and_removals() {
        let filter = ObjectFilter::new();
        let keys: Vec<usize> = (0..2_000usize).map(|i| 0x1_0000_0000 + i * 0x40).collect();

        for &k in &keys {
            filter.inc(k);
            assert!(filter.may_contain(k));
        }

        // Find two distinct keys that collide in the same bucket and verify
        // removing one does not clear the other.
        let k0 = keys[0];
        let b0 = ObjectFilter::bucket(k0);
        let collider = (1..1_000_000usize)
            .map(|i| 0x2_0000_0000 + i * 0x40)
            .find(|&k| ObjectFilter::bucket(k) == b0)
            .expect("pigeonhole guarantees a colliding key");
        filter.inc(collider);
        filter.dec(k0);
        assert!(filter.may_contain(collider));
        filter.dec(collider);
        filter.inc(k0);

        for &k in &keys {
            assert!(filter.may_contain(k));
            filter.dec(k);
        }
        assert!(filter.counts.iter().all(|c| c.load(Ordering::Acquire) == 0));
    }

    #[test]
    fn by_object_publish_and_remove_maintain_filter_ordering_under_concurrency() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicUsize};

        let map = Arc::new(Mutex::new(crate::host::FastMap::<usize, u64>::default()));
        let filter = Arc::new(ObjectFilter::new());

        // 1. Replace-in-place keeps bucket count balanced, mismatched address
        //    leaves the entry and filter intact, and colliding removals never
        //    drop a live key's bucket to 0.
        let k0 = 0x1_0000_0040usize;
        let b0 = ObjectFilter::bucket(k0);
        let collider = (1..1_000_000usize)
            .map(|i| 0x4_0000_0000 + i * 0x40)
            .find(|&c| c != k0 && ObjectFilter::bucket(c) == b0)
            .expect("pigeonhole guarantees bucket collision");

        {
            let mut m = map.lock().unwrap();
            by_object_publish(&mut m, &filter, k0, 0x100);
            by_object_publish(&mut m, &filter, k0, 0x200);
            by_object_publish(&mut m, &filter, collider, 0x300);
            assert!(!by_object_remove_if(&mut m, &filter, k0, Some(0x100)));
            assert!(filter.may_contain(k0));
            assert!(by_object_remove_if(&mut m, &filter, collider, Some(0x300)));
            assert!(filter.may_contain(k0));
            assert!(by_object_remove_if(&mut m, &filter, k0, Some(0x200)));
            assert!(!filter.may_contain(k0));
        }

        // 2. Concurrent first-time `by_object_publish` on fresh zero buckets
        //    vs. a map-observer thread: whenever a key is present in `map`,
        //    `filter.may_contain(key)` must already be true.
        let mut used = vec![false; OBJECT_FILTER_BUCKETS];
        let mut keys = Vec::with_capacity(1_500);
        let mut cand = 0x9_0000_0000usize;
        while keys.len() < 1_500 {
            let b = ObjectFilter::bucket(cand);
            if !used[b] {
                used[b] = true;
                keys.push(cand);
            }
            cand += 0x80;
        }
        let inflight = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let start = Arc::new(std::sync::Barrier::new(2));

        let observer = {
            let map = Arc::clone(&map);
            let filter = Arc::clone(&filter);
            let inflight = Arc::clone(&inflight);
            let stop = Arc::clone(&stop);
            let start = Arc::clone(&start);
            std::thread::spawn(move || {
                start.wait();
                let mut seen = 0u64;
                while !stop.load(Ordering::Acquire) || seen == 0 {
                    let k = inflight.load(Ordering::Acquire);
                    if k == 0 {
                        std::thread::yield_now();
                        continue;
                    }
                    if map.lock().unwrap().contains_key(&k) {
                        assert!(filter.may_contain(k), "key {k:#x} visible in by_object while filter reported 0");
                        seen += 1;
                    }
                }
                seen
            })
        };

        start.wait();
        for (idx, &k) in keys.iter().enumerate() {
            assert!(!filter.may_contain(k));
            inflight.store(k, Ordering::Release);
            by_object_publish(&mut map.lock().unwrap(), &filter, k, 0x10_0000 + idx as u64);
            if idx % 128 == 0 {
                std::thread::yield_now();
            }
        }
        stop.store(true, Ordering::Release);
        assert!(observer.join().unwrap() > 0);

        {
            let mut m = map.lock().unwrap();
            for &k in &keys {
                assert!(filter.may_contain(k));
                assert!(by_object_remove_if(&mut m, &filter, k, None));
            }
            assert!(m.is_empty());
        }
        assert!(filter.counts.iter().all(|c| c.load(Ordering::Acquire) == 0));
    }

    #[test]
    fn local_shadows_epoch_mismatch_clears_stale_slots() {
        let mut local: LocalShadows<u32> = LocalShadows::new();
        let live = Arc::new(42u32);
        local.store(1, 2, &live);
        assert_eq!(local.get_or_reset(1, 2).as_deref(), Some(&42));
        assert!(local.get_or_reset(2, 2).is_none());
        assert!(local.slots.is_empty());
        assert_eq!(local.epoch, 2);
    }

    #[test]
    fn local_shadows_idle_worker_does_not_pin_dropped_epoch_shadow() {
        use std::sync::Barrier;

        struct DropWatch(Arc<AtomicBool>);
        impl Drop for DropWatch {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
            }
        }

        let dropped = Arc::new(AtomicBool::new(false));
        let global_slot = Arc::new(Mutex::new(Some(Arc::new(DropWatch(Arc::clone(&dropped))))));
        let cached_ready = Arc::new(Barrier::new(2));
        let allow_exit = Arc::new(Barrier::new(2));

        let worker = {
            let global_slot = Arc::clone(&global_slot);
            let cached_ready = Arc::clone(&cached_ready);
            let allow_exit = Arc::clone(&allow_exit);
            std::thread::spawn(move || {
                let mut local: LocalShadows<DropWatch> = LocalShadows::new();
                {
                    let guard = global_slot.lock().unwrap();
                    let s = guard.as_ref().unwrap();
                    local.store(1, 0, s);
                    assert!(local.get_or_reset(1, 0).is_some());
                }
                // Signal main thread that slot 0 is cached in this worker's TLS,
                // then remain idle with `local` still alive (no further lookup).
                cached_ready.wait();
                allow_exit.wait();
                // Even within the same epoch, upgrading the Weak returns None once
                // the global strong Arc was dropped.
                assert!(local.get_or_reset(1, 0).is_none());
            })
        };

        cached_ready.wait();
        assert!(!dropped.load(Ordering::Acquire));

        // Simulate `open()` replacing/dropping the global `SHADOWS` table while
        // the worker thread stays idle and never calls `answer()` again.
        *global_slot.lock().unwrap() = None;
        assert!(
            dropped.load(Ordering::Acquire),
            "idle worker's LocalShadows pinned dropped epoch shadow"
        );

        allow_exit.wait();
        worker.join().unwrap();
    }

    /// The place found must be the old search's for every request: random
    /// free space (few large runs to thousands of small ones), random chunks
    /// with memory, space taken and given back as the title does.
    #[test]
    fn the_walk_finds_the_place_the_sorting_search_finds() {
        use super::{FreeRuns, first_held_fit, fit_tries, take_at};
        let mut s = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s
        };
        const CHUNK_UNITS: u32 = 4096;
        let (mut asked, mut found, mut later) = (0u64, 0u64, 0u64);
        for round in 0..60u64 {
            let mut free = FreeRuns::default();
            let (mut at, runs) = (0u32, [20, 300, 3_000, 12_000][round as usize % 4]);
            for _ in 0..runs {
                let len = ((1u64 << (next() % 13)) + next() % 64) as u32;
                if at + len + 40 > super::UNITS {
                    break;
                }
                free.insert_run(at, len);
                at += len + 1 + (next() % 20) as u32;
            }
            // From nothing held to everything held.
            let tenths = next() % 11;
            let chunks: Vec<bool> = (0..=super::UNITS / CHUNK_UNITS).map(|_| next() % 10 < tenths).collect();
            let mut live: Vec<(u32, u32)> = Vec::new();
            for _ in 0..500 {
                let n = match next() % 3 {
                    0 => 1 << (next() % 13),
                    _ => ((1u64 << (next() % 12)) + next() % 50) as u32,
                };
                let held = |at: u32| (at / CHUNK_UNITS..=(at + n - 1) / CHUNK_UNITS).all(|c| chunks[c as usize]);
                for most in [1, 7, super::FIT_LOOK] {
                    let old = free.first_n_fits(n, most);
                    let straight: Vec<(u32, u32)> =
                        free.by_addr.iter().filter(|&(_, &len)| len >= n).take(most).map(|(&a, &l)| (a, l)).collect();
                    assert_eq!(old, straight);
                    let mut walked = Vec::new();
                    free.walk_fits(n, most, |run, len| {
                        walked.push((run, len));
                        false
                    });
                    assert_eq!(walked, old);
                    let tries = fit_tries(&free, n, most);
                    let place = tries.iter().position(|&(_, at)| held(at));
                    assert_eq!(first_held_fit(&free, n, most, held), place.map(|i| tries[i]), "{n} units of {most} runs");
                    asked += 1;
                    found += u64::from(place.is_some());
                    later += u64::from(place.is_some_and(|i| i > 0));
                }
                let mut max_free = super::UNITS;
                if let Some((run, at)) = first_held_fit(&free, n, super::FIT_LOOK, held) {
                    take_at(&mut free, run, at, n);
                    live.push((at, n));
                } else if let Some(at) = super::take_units(&mut free, &mut max_free, n) {
                    live.push((at, n));
                }
                if next() % 2 == 0 && !live.is_empty() {
                    let (first, n) = live.swap_remove(next() as usize % live.len());
                    give(&mut free, &mut max_free, first, n);
                }
                // The classes hold every run once, with its length.
                let mut all: Vec<(u32, u32)> = free.bins.iter().flatten().map(|(&a, &l)| (a, l)).collect();
                all.sort_unstable();
                assert!(all.iter().copied().eq(free.by_addr.iter().map(|(&a, &l)| (a, l))));
            }
        }
        println!("{asked} requests, {found} with a place, {later} of them not the first tried");
        assert!(asked == 90_000 && found > 10_000 && later > 1_000 && found < asked);
    }

    /// Space taken (by both searches) and given back from four threads under
    /// one lock, as `STATE` has it: no unit is given out twice, none is lost,
    /// a place is refused only where there is none, and all of it joins to
    /// the one run it was.
    #[test]
    fn units_are_neither_given_twice_nor_lost_from_several_threads() {
        use super::{FreeRuns, first_held_fit, take_at};
        const ALL: u32 = 60_000;
        struct Shared {
            free: FreeRuns,
            max_free: u32,
            used: Vec<bool>,
        }
        let shared = std::sync::Mutex::new(Shared { free: FreeRuns::from_single(0, ALL), max_free: ALL, used: vec![false; ALL as usize] });
        let taken = std::sync::atomic::AtomicU64::new(0);
        std::thread::scope(|scope| {
            for t in 1..=4u64 {
                let (shared, taken) = (&shared, &taken);
                scope.spawn(move || {
                    let mut s = 0x9e37_79b9_7f4a_7c15u64.wrapping_mul(t);
                    let mut next = move || {
                        s ^= s << 13;
                        s ^= s >> 7;
                        s ^= s << 17;
                        s
                    };
                    let mut live: Vec<(u32, u32)> = Vec::new();
                    for i in 0..5_000u32 {
                        let mut g = shared.lock().unwrap();
                        let Shared { free, max_free, used } = &mut *g;
                        if next() % 9 < 5 {
                            let n = ((1u64 << (next() % 11)) + next() % 40) as u32;
                            let seed = next();
                            let held = |at: u32| (seed >> (at / 1_000 % 64)) & 1 != 0;
                            let at = match first_held_fit(free, n, super::FIT_LOOK, held) {
                                Some((run, at)) => {
                                    take_at(free, run, at, n);
                                    if free.is_empty() {
                                        *max_free = 0;
                                    }
                                    Some(at)
                                }
                                None if *max_free < n => None,
                                None => super::take_units(free, max_free, n),
                            };
                            if let Some(at) = at {
                                let units = &mut used[at as usize..(at + n) as usize];
                                assert!(units.iter().all(|u| !u), "{n} units at {at} were in use");
                                units.fill(true);
                                live.push((at, n));
                                taken.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            } else {
                                assert!(used.split(|&u| u).all(|run| run.len() < n as usize), "{n} units were free");
                            }
                        } else if !live.is_empty() {
                            let (at, n) = live.swap_remove(next() as usize % live.len());
                            used[at as usize..(at + n) as usize].fill(false);
                            give(free, max_free, at, n);
                        }
                        if i % 100 == 0 {
                            let free_units: u32 = free.bins.iter().flat_map(|b| b.values()).sum();
                            assert_eq!(free_units as usize, used.iter().filter(|&&u| !u).count());
                            for (b, bin) in free.bins.iter().enumerate() {
                                assert_eq!(free.non_empty >> b & 1 != 0, !bin.is_empty());
                                assert!(bin.iter().all(|(first, len)| FreeRuns::bin_of(*len) == b && free.by_addr.get(first) == Some(len)));
                            }
                        }
                    }
                    let mut g = shared.lock().unwrap();
                    let Shared { free, max_free, used } = &mut *g;
                    for (at, n) in live {
                        used[at as usize..(at + n) as usize].fill(false);
                        give(free, max_free, at, n);
                    }
                });
            }
        });
        let g = shared.into_inner().unwrap();
        assert_eq!((g.free.by_addr, g.max_free), (BTreeMap::from([(0, ALL)]), ALL));
        assert!(taken.into_inner() > 5_000);
    }

    /// Prints what a request costs either way (`--nocapture`).
    #[test]
    fn the_walk_costs_less_than_the_sorting_search() {
        use super::{FreeRuns, first_held_fit, fit_tries};
        let mut s = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s
        };
        let mut free = FreeRuns::default();
        let mut at = 0u32;
        for _ in 0..3_000 {
            let len = (((1u64 << (next() % 11)) + next() % 64) as u32).min(1 << 12);
            free.insert_run(at, len);
            at += len + 1 + (next() % 20) as u32;
        }
        let asked: Vec<u32> = (0..2_000).map(|_| ((1u64 << (next() % 10)) + next() % 50) as u32).collect();
        let time = |f: &dyn Fn(u32)| {
            (0..5)
                .map(|_| {
                    let start = std::time::Instant::now();
                    asked.iter().for_each(|&n| f(n));
                    start.elapsed().as_nanos() as u64 / asked.len() as u64
                })
                .min()
                .unwrap()
        };
        let sorting = time(&|n| drop(std::hint::black_box(fit_tries(&free, n, super::FIT_LOOK))));
        let first = time(&|n| _ = std::hint::black_box(first_held_fit(&free, n, super::FIT_LOOK, |_| true)));
        let none = time(&|n| _ = std::hint::black_box(first_held_fit(&free, n, super::FIT_LOOK, |_| false)));
        println!("3000 free runs: sorting {sorting} ns a request; walking {first} ns to the first place, {none} ns when none is held");
        assert!(first < sorting && none < sorting);
    }

    #[test]
    fn take_units_and_give_preserve_first_fit_and_max_free_bound() {
        let mut free = FreeRuns::from_single(0, 1024);
        let mut ref_free: BTreeMap<u32, u32> = free.by_addr.clone();
        let mut max_free = 1024u32;
        let mut live: Vec<(u32, u32)> = Vec::new();

        let ref_take = |map: &mut BTreeMap<u32, u32>, n: u32| -> Option<u32> {
            let (&first, &len) = map.iter().find(|&(_, &len)| len >= n)?;
            map.remove(&first);
            if len > n {
                map.insert(first + n, len - n);
            }
            Some(first)
        };
        let ref_give = |map: &mut BTreeMap<u32, u32>, mut first: u32, mut n: u32| {
            if let Some((&a, &len)) = map.range(..first).next_back()
                && a + len == first
            {
                map.remove(&a);
                first = a;
                n += len;
            }
            if let Some(&len) = map.get(&(first + n)) {
                map.remove(&(first + n));
                n += len;
            }
            map.insert(first, n);
        };

        let mut rng = 0x9e37_79b9u32;
        let mut next = || {
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            rng
        };

        for _ in 0..2_000 {
            if !live.is_empty() && next() % 3 == 0 {
                let idx = (next() as usize) % live.len();
                let (first, n) = live.swap_remove(idx);
                give(&mut free, &mut max_free, first, n);
                ref_give(&mut ref_free, first, n);
            } else {
                let n = 1 + (next() % 96);
                let got = if max_free < n {
                    None
                } else {
                    take_units(&mut free, &mut max_free, n)
                };
                let expected = ref_take(&mut ref_free, n);
                assert_eq!(got, expected);
                if let Some(first) = got {
                    live.push((first, n));
                } else {
                    // On failure, `max_free` must have been tightened to exact max run (or already < n).
                    let true_max = free.by_addr.values().copied().max().unwrap_or(0);
                    assert!(max_free >= true_max && max_free < n);
                }
            }
            assert_eq!(free.by_addr, ref_free);
            let true_max = free.by_addr.values().copied().max().unwrap_or(0);
            assert!(max_free >= true_max, "max_free {max_free} fell below true_max {true_max}");
        }

        // Fill completely -> `max_free` drops to 0 immediately.
        for (first, n) in live.drain(..) {
            give(&mut free, &mut max_free, first, n);
        }
        assert_eq!(free.by_addr, BTreeMap::from([(0, 1024)]));
        assert_eq!(take_units(&mut free, &mut max_free, 1024), Some(0));
        assert!(free.is_empty());
        assert_eq!(max_free, 0);
    }
}
