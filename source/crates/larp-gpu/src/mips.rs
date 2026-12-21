//! Streamed mip levels held on the card only, under handles.
//!
//! The title's mip streaming kept the address of a range of its memory in a
//! texture's memory field (+0x18) and in a job entry, read the levels' bytes
//! into that range and made its views at the address. Its functions that did
//! so are replaced whole (`apps/larp` `mips.rs`) and ask this module for a
//! handle where they asked the pager for a range: the levels' bytes pass
//! through a buffer of this module's for the time of their read, are detiled
//! into upload memory and copied into a host texture, and the title's views
//! of the texture are host views of the handle's texture.
//!
//! A mip handle is one range of the title's: a level set the title loads whole
//! into a range of its own ([`Kind::Whole`]: one handle per load), or a
//! texture's in-place memory from its first in-place residency to its
//! release ([`Kind::InPlace`]: the handle stays while the level set changes
//! under it, [`set_levels`]). A piece of a range is named by its offset from
//! the value the title's memory field held for the range; nothing is added
//! to a handle.
//!
//! Every function here may be called on any thread and takes no lock of the
//! title's; none calls into the title. The title's mip functions call them
//! on the stream tick's thread under `g_tex_mip_lock`, the view writers on
//! whatever thread makes or views a texture.
//!
//! **Handles.** Bit 62 ([`HANDLE`]), a generation of 16 bits and an index of
//! 24 bits (bits 24-39 and 0-23); the bits between are 0, as a view's
//! record carries the 40 below them where a placed view has its address
//! (`crate::descriptor` `MIP`). An index goes back to the end of a queue at
//! its handle's release and its generation moves on (never to 0), so a
//! handle used after its release names no record (counted), and generation
//! 0 names none ever: a value of another shape is recorded so.
//!
//! **Changes.** A handle's level set changes only through a change: the
//! hand-out's (the levels from `first`), or one [`set_levels`] opens. Each
//! has a host texture of its own (`crate::texevents::Hosted`, made by the
//! first that needs it) of the levels from its first on, and the new levels
//! (those the handle did not hold before it: all of a hand-out's). A read
//! of the change ([`read_into`]) gets a buffer of the read's size; when all
//! its bytes have landed, the levels of the change whose bytes lie whole in
//! it (by the class layout's offsets, slice after slice) are detiled into
//! upload memory and their uploads into the change's texture queued, on the
//! thread that landed the last bytes. A change is resolved once it was
//! [`issued`] and all its buffers are retired, in the order the changes
//! were opened. It can replace the handle's texture only if every required
//! piece has an upload queued or can be copied from the last successful change.
//! The inherited copies are queued before the exchange, and the slots
//! showing the handle are made again at the next drain, after the copies.
//! A failed change leaves the handle's texture and its level set available
//! for subsequent requests.
//!
//! A texture per change, where the console mapped pages into one range: a
//! host texture whose levels come and go in place would be a reserved
//! (tiled) one, which Direct3D 12 guarantees at this layer's floor only for
//! a single 2D texture (an array or cube with a full chain needs tier 4, a
//! volume tier 3; vkd3d-proton refuses the same). One path serves every
//! kind. The bytes are detiled on the CPU: detiling on the card would save
//! the CPU's second pass over them, not the buffer.
//!
//! **Completion.** A buffer's bytes land in pieces (a read is cut into
//! requests that finish on several workers in any order): each request
//! that names memory in a buffer says so when it ends ([`landed`], with the
//! bytes of its destination), and the buffer is complete when every byte of
//! it has landed. A byte two requests bring (requests that overlap, or one
//! said twice) counts once, and is said: the sizes said adding up to the
//! buffer's is no completion, as bytes no request has written yet would be
//! detiled. The storage queue writes a request's status entry after that
//! call, so a change is resolved, and its copies queued if it succeeds,
//! before the title's poll can see its reads done.
//!
//! **Order.** The uploads, card copies and exchanges are one list in the
//! order they were queued (`Host::texture_send`, ahead of the submission's
//! lists): a change's uploads come before its completion, which comes after
//! the completion of the change before it, so a card copy follows its
//! source's uploads. Until the drain that sends a new texture's copies, a
//! making of a slot showing the handle finds the texture before it
//! (`crate::texevents::handle_shows`), whose copies are ahead of every list
//! sent since; a slot made again is held on its old texture until the
//! new one's copies run before every list that can read it
//! (`crate::texevents::hold`).
//!
//! **Locks.** One lock over the handles and their buffers, taken before the
//! registry's and the upload queue's, never under either. The detiling runs
//! with no lock; what it made is queued under the handles' lock, with the
//! completion that may follow.
//!
//! **Release.** The record goes, and the entry with it
//! (`crate::texevents::handle_released`): the slots showing its texture keep
//! it until their lists have finished (`crate::texevents::linger`), and the
//! texture is retired when no list, slot or queued copy holds it
//! (`crate::host::retire`). Buffers of a released handle are kept until
//! their bytes have landed, and dropped then.
//!
//! A buffer's memory is not dropped with the buffer: what holds it is the
//! buffer (until every byte has landed) and each storage request that names
//! memory in it, from the request's enqueue, where its destination is asked
//! ([`destination`], a [`Hold`]), to its end ([`landed`], or the request
//! dropped unrun). It is freed with the last of them, so a request still to
//! start or still writing never writes memory that is gone, whatever the
//! bytes said landed; and while a request holds it no other buffer is made
//! at its address, so a request's end names its own buffer.
//!
//! **Kept textures.** A mip handle's texture is named by its content
//! ([`Name`]): the hash of its mip file's path (the file record's +36), the
//! texinfo's index in that file, and the first title level it holds; what
//! names the bytes of a level set for the whole run.
//! Not the file's index or the texinfo's address (reused
//! after an unregister), not the texture's key alone (two files may hold
//! it). The name has no kind: a level's texels on the card are the same
//! whichever read brought them, whole or in place, shifted or not (the
//! host texture of a description and first level is one shape,
//! `crate::texevents::handle_shape`; the kind and `shifted` change only
//! where the read's bytes lie, which the detiling undoes). That is a
//! premise, checked by `LARP_KEPT_CHECK` ([`kept_check`]).
//!
//! The store ([`Store`], under the handles' lock) indexes every complete
//! such texture on the card by its name, with its users: the handles that
//! show it and the open changes that took it. A texture enters it when a
//! change that made it completes with every piece of its levels in it (its
//! own reads and the card copies of the levels it keeps, from a texture
//! that was whole too); one of a name whose texture a handle shows already
//! is shown, not indexed, and retired as before. A texture whose users are
//! gone is kept (the kept side): where it was retired before, at its
//! handle's release and when a completed change puts another texture in
//! its place. One the host never made is not kept; one the title's CPU
//! reads (`cpu_read`) is never named. Loaded handles have no name.
//!
//! Where a change is opened ([`hand_out`], [`set_levels`]) the store is
//! asked for the name at the change's first level. Found (shown, or kept:
//! the kept one goes back to the shown side), the change takes that
//! texture as a user: no buffer, no read, no detiling, no upload, no card
//! copy, and it is complete when it is [`issued`] (in its turn among the
//! handle's changes, as a drop in place is). The front end asks
//! ([`wants_reads`]) and makes no storage read for such a change; the
//! job's stamp, lists and the pool's count stay the title's. Not found, the
//! change is as before.
//!
//! The order that makes a found texture safe to show: a texture is in the
//! store only once the change that made it completed, and that change
//! queued every op that writes the texture (its uploads, the card copies
//! into it) before its own exchange, under the queue's lock; nothing writes
//! a texture after that. The found change's exchange is queued after them,
//! so the drain sends the texture's copies (if they are still queued: a
//! texture shown, or kept, before its first drain) ahead of the exchange
//! and of the slots it makes again; the texture's `sent` is its first
//! drain's, kept (`crate::texevents::Hosted::set_sent`), so a slot made
//! to show a texture drained long ago is not held, and one drained in the
//! same submission is held until that submission's lists are behind it, as
//! any new texture. A texture shown by two handles is two registry entries
//! of one `Hosted` (`crate::texevents::handle_shows`): the `Arc` is the
//! card resource and its drain state, shared; what is per entry (its
//! slots, their holds and lingers) is the registry's, by handle.
//!
//! **The limit.** The kept textures are a cache of the card's budget
//! (`crate::cardmem`): they may hold what the target leaves. While the
//! card's use is far under the target nothing is dropped, and the host
//! textures' heaps grow as they fill (`crate::texheap`). Near it they stop
//! growing, and the kept side is dropped least recently kept first until
//! the heaps' free space is the budget's reserve and what the use is past
//! the target less the reserve: `free >= use + reserve - target`, so that
//! what is in use and not free space fits under the target with the
//! reserve, which the next textures take. With the use past the target
//! from other pools that asks for more free space than the reserve, down
//! to nothing kept: a heap all of whose textures went is given back to the
//! system by the allocator. The measure is the heaps' free space and not
//! the system's figure alone, because a dropped texture's piece goes back
//! to its heap and the heap stays while a texture is in it: the memory in
//! use does not fall at once, and dropping while it is above a limit
//! emptied the store (in a driven run with a limit of 15 GB, 3.4 GB of kept
//! textures went in six seconds with the use unchanged, and nothing was
//! kept after). Looked
//! at once a frame, where a texture is kept or a submission is sent
//! ([`submission`]); the bytes dropped count as free until their textures
//! can have gone. Nothing a user holds is dropped. The title's pool count never holds a kept texture: the release
//! counts as before.
//!
//! **Loaded handles.** A third kind beside the two above: a loaded
//! texture's (one whose place constructor is `tex_init_loaded_q`, replaced
//! whole in the front end), from its place to its release. Its bytes come
//! with its resource's physical chunk, read into the arena before the place,
//! so the handle is handed out with them ([`hand_out_loaded`]): they are
//! detiled there, on the placing thread, by the full layout of the
//! description, its upload queued with the handle's exchange, and the handle
//! is complete at once and never changes its level set (the mip handles'
//! calls refuse it, counted). Its views are the handle's as for the other
//! kinds. Its texture rests in the shader-read and copy-source states
//! (`crate::texevents::Hosted::for_loaded`): a view and a copy out of it
//! both read it there with no move.
//!
//! The handle lives while the texture's memory field or a resource object
//! of the layer's names it: the field by the front end's word
//! ([`field_names`]: once `tex_create_d3d_resource` returned, and at the
//! replaced `tex_release`), an object from its making at the handle
//! ([`object_asked`], `crate::resource` `at_handle`: its texture is the
//! handle's, which a list moves for a use its resting state does not hold
//! and back before it closes, `HostList::own_use`) to its last Release
//! ([`object_gone`]). One that nothing names when the field is first said
//! is released there, counted.
//!
//! A CPU reader's image of a level ([`level_image`]) is made when it
//! asks, since which textures are read is known only then: from the
//! upload memory while the upload has not gone to the queue, else by a copy
//! on the card into a read-back buffer that the asking thread waits for. A
//! texture with an object is refused there (said): its state between lists
//! is the title's lists' to change.
//!
//! The arena pages that hold nothing but loaded textures' bytes are given
//! up at the end of the place ([`placed_pages`], `crate::streamed::placed`):
//! the ranges handed out on the placing thread are noted until then.
//!
//! **Premises.** What the design takes from the title and could be wrong is
//! counted and said once per kind in every build, with the counts in the
//! periodic line ([`line`]): a handle not known, or used after its release;
//! a view or object of another description than the handle's; bytes
//! landing past a buffer, at a handle, or twice in a buffer (requests that
//! overlap); a buffer never completed (a view naming levels whose
//! reads have not landed, a release with reads still to land, a read that
//! failed); a level's place in the layout disagreeing with a read's or a
//! loaded texture's bytes or size; a read with no change open; a handle of
//! one kind used as the other; an object at a loaded handle in a layout
//! that writes, or mapped; a texture view or object in a resource's chunk
//! of the streaming arena;
//! a CPU reader's texture with an object; a level not read back; pages the
//! system would not take back; of the kept textures: a mip texture with no
//! name; a name found with another description than the change's (the name
//! does not name one texture); a read made for a change answered from the
//! store; levels detiled again that differ from what filled the found
//! texture (`LARP_KEPT_CHECK`); no budget reported for the card.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::sync::mpsc;

use windows::Win32::Graphics::Direct3D12::*;

use crate::descriptor::View;
use crate::texevents::{Hosted, Shape};

#[cfg(test)]
mod gpu_readback;
#[cfg(test)]
mod tests;

/// The bit every handle has set and no address has.
pub const HANDLE: u64 = 1 << 62;

/// Whether `value`, read where the title keeps a texture's memory, is a
/// handle (of this module's making or not: [`view`] and the others count one
/// they do not know).
pub const fn is_handle(value: u64) -> bool {
    value & HANDLE != 0
}

/// Bits of a handle's index, and of its generation above it.
const INDEX_BITS: u32 = 24;
const GENERATION_BITS: u32 = 16;
/// The bits of a handle a view's record carries (`crate::descriptor`).
pub(crate) const RECORD_BITS: u32 = INDEX_BITS + GENERATION_BITS;
const RECORD_MASK: u64 = (1 << RECORD_BITS) - 1;

fn handle_of(index: u32, generation: u16) -> u64 {
    HANDLE | u64::from(generation) << INDEX_BITS | u64::from(index)
}

/// The index and generation of `value`, if it has a handle's shape.
fn parts(value: u64) -> Option<(u32, u16)> {
    if !is_handle(value) || value & !(HANDLE | RECORD_MASK) != 0 {
        return None;
    }
    Some(((value & ((1 << INDEX_BITS) - 1)) as u32, (value >> INDEX_BITS) as u16))
}

/// The bits a view's record carries for `value` (a handle where a view's
/// address was): a value of another shape is recorded with generation 0,
/// which no handle has.
pub(crate) fn to_record(value: u64) -> u64 {
    match parts(value) {
        Some(_) => value & RECORD_MASK,
        None => value & ((1 << INDEX_BITS) - 1),
    }
}

/// The handle a view's record names by [`to_record`]'s bits.
pub(crate) fn from_record(bits: u64) -> u64 {
    HANDLE | bits & RECORD_MASK
}

/// What a handle stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A level set read whole into a range of its own (the title's fresh
    /// range): the levels from `first` on, laid out from offset 0.
    Whole,
    /// A texture's in-place memory: every level at its place in the full
    /// layout, per slice, of which the levels from `first` on are resident.
    InPlace,
}

/// A range the title asks for.
#[derive(Clone, Copy, Debug)]
pub struct Range {
    pub kind: Kind,
    /// The title's texinfo (its address: a name for the diagnostics).
    pub texinfo: usize,
    /// The class's key (the class table entry's first qword).
    pub class: u64,
    /// The console description of the class's full texture, as the title's
    /// `tex_desc_to_d3d_desc_thunk(class + 8, bind 8, allow_swizzle 1)`
    /// writes it and as the title's views of the texture carry it.
    pub desc: [u32; 14],
    /// The first title level (of `desc`'s levels) the range will hold when
    /// its reads have landed.
    pub first: u32,
    /// The bytes the title asked its allocator for.
    pub size: u64,
    /// The title's CPU reads this texture's finest level
    /// ([`cpu_image`]): a plain image of level 0 is kept when it is detiled.
    pub cpu_read: bool,
    /// A whole range whose bytes are the image of the description shifted
    /// to start at `first` (width and height halved `first` times, `first`
    /// levels fewer), not a prefix of the full description's image: the
    /// title's cube view of a whole range (`desc_rewrite_texture_srv_mip_range`
    /// 0x144ECC6C6), whose faces lie one such image apart.
    pub shifted: bool,
    /// What names its content but the first level ([`Name`]); none where
    /// the front end found no file record for the texinfo.
    pub content: Option<Content>,
    /// Verified title slot hint for kept-texture eviction.
    pub slot: Option<TitleSlot>,
}

/// A texinfo's mip slot in the title's array (`g_tex_mip_slots`): its index
/// (the u16 at texinfo+6) and the class's level entries (a level count `k`
/// starts at entry `entries - k`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TitleSlot {
    pub index: u16,
    pub entries: u32,
}

pub(crate) mod cause;
mod keptorder;

pub fn title_slot(index: u16, entries: u32) -> Option<TitleSlot> {
    keptorder::mode().map(|_| TitleSlot { index, entries })
}
pub use keptorder::order_signals;

pub fn finish_kept_order() {
    keptorder::finish();
}

/// A mip texture's content but its first level: the hash of its mip file's
/// path (the file record's +36) and the texinfo's index in that file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Content {
    pub path: u32,
    pub index: u32,
}

/// What names a mip handle's texture: its content and the first title level
/// it holds (module comment, "Kept textures").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Name {
    path: u32,
    index: u32,
    first: u32,
}

/// With [`kept_check`]: a hash of the detiled bytes of each (level, slice)
/// piece of a texture, with the kind and `shifted` of the handle whose read
/// brought it.
type Hashes = BTreeMap<(u32, u32), (u64, Kind, bool)>;

/// A change of a handle's level set ([`hand_out`], [`set_levels`]).
struct Change {
    /// Its number in the handle's changes.
    id: u64,
    /// The first title level the handle holds once it is complete.
    first: u32,
    /// The title levels it brings, `[from, to)`: those the handle did not
    /// hold before it (none for a drop).
    new: (u32, u32),
    /// The texture of its levels; none where the layout library does not
    /// know the description, or the host makes no such texture.
    shape: Option<Arc<Shape>>,
    hosted: Option<Arc<Hosted>>,
    /// Its buffers not yet landed and detiled.
    open: u32,
    issued: bool,
    /// At least one of its storage reads failed.
    read_failed: bool,
    /// The new levels' pieces detiled from its buffers, (level, slice).
    done: BTreeSet<(u32, u32)>,
    /// With `range.cpu_read`: level 0's slices detiled for this change.
    cpu_slices: BTreeMap<u32, Vec<u8>>,
    /// The name of its texture, if the handle's content has one.
    name: Option<Name>,
    /// Its texture was found in the store ([`Store::find`]): the change is
    /// one of its users and reads nothing (but with [`kept_check`]); with
    /// the texture's hashes.
    found: bool,
    found_hashes: Option<Arc<Hashes>>,
    /// With [`kept_check`]: the hashes of the pieces its reads brought.
    hashes: Hashes,
}

/// A handle's record.
struct Record {
    range: Range,
    /// `range.desc` as the views' descriptions are compared
    /// (`crate::resource::placed_desc_key`).
    key: [u32; 14],
    /// The texture the handle shows (the registry's entry at the handle):
    /// its first title level, shape and texture. None before the first
    /// change is complete.
    shown: Option<(u32, Arc<Shape>, Arc<Hosted>)>,
    /// The name under which the store has the texture shown, if it is the
    /// store's (the handle is one of its users); with [`kept_check`], its
    /// pieces' hashes.
    shown_name: Option<Name>,
    shown_hashes: Option<Arc<Hashes>>,
    /// Whether the texture shown holds every piece of its levels (always,
    /// with [`keep_last_complete`]).
    shown_whole: bool,
    /// The first level of the last change opened (what the change after it
    /// keeps, without [`keep_last_complete`]).
    target: u32,
    /// Changes not resolved, oldest first.
    changes: VecDeque<Change>,
    next_change: u64,
    /// With `range.cpu_read`: the first successfully uploaded image of level 0.
    cpu_image: Option<CpuImage>,
    /// A loaded handle's own ([`hand_out_loaded`]); none for a mip handle.
    /// A loaded handle's `range` is its texture as one load: the texture
    /// object for the texinfo, no class, kind [`Kind::Whole`] from level 0,
    /// its bytes' size; it has no changes, and shows its one texture from
    /// its hand-out on.
    loaded: Option<Box<Loading>>,
}

/// A transient buffer: the destination of one read of a handle.
struct Buffer {
    handle: u64,
    /// The change it was asked for; none: its bytes are dropped (a handle
    /// not known, or with no change open).
    change: Option<u64>,
    /// Its place in the range's image (from the value of the memory field).
    offset: u64,
    /// Its bytes: the map's reference, given up when every byte has landed
    /// (module comment, "Release").
    memory: Arc<Memory>,
    /// The pieces said landed ([`landed`]): disjoint ranges from its start,
    /// start to end, those that meet or touch joined; the bytes they cover;
    /// whether a request into it failed.
    landed: BTreeMap<usize, usize>,
    covered: usize,
    failed: bool,
    /// With [`kept_check`], a read of a change answered from the store:
    /// what its bytes are compared with.
    check: Option<Box<Check>>,
}

/// A transient buffer's bytes, freed with the last reference to them: the
/// map's, and one per storage request that names memory in them, from the
/// request's enqueue to its end ([`Hold`]).
struct Memory {
    at: *mut u8,
    len: usize,
}

// SAFETY: plain heap memory, written by the storage workers through their
// requests' destinations (each request its own bytes) and read by the
// detiling once every byte has landed.
unsafe impl Send for Memory {}
unsafe impl Sync for Memory {}

impl Memory {
    /// `len` zeroed bytes.
    fn zeroed(len: usize) -> Arc<Memory> {
        let at = Box::into_raw(vec![0u8; len].into_boxed_slice()).cast::<u8>();
        Arc::new(Memory { at, len })
    }

    /// The bytes, to read.
    ///
    /// # Safety
    /// Every byte has landed: no request writes them but one that brings
    /// bytes already landed again (said, [`OUTSIDE`]).
    unsafe fn bytes(&self) -> &[u8] {
        // SAFETY: `zeroed`'s allocation, live while `self` is; the caller's.
        unsafe { std::slice::from_raw_parts(self.at, self.len) }
    }
}

impl Drop for Memory {
    fn drop(&mut self) {
        // SAFETY: the box `zeroed` made, freed only here.
        drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(self.at, self.len)) });
    }
}

/// What a storage request whose destination lies in a transient buffer
/// holds, from its enqueue ([`destination`]) to its end ([`landed`], or the
/// request dropped unrun): the buffer's memory, and the bytes of it the
/// request writes, `[from, from + len)` from its start.
pub struct Hold {
    memory: Arc<Memory>,
    from: usize,
    len: usize,
}

/// A read made only for [`kept_check`]: the found texture and what filled
/// it, and what the read brings had the change not been found.
struct Check {
    name: Name,
    key: [u32; 14],
    kind: Kind,
    shifted: bool,
    first: u32,
    new: (u32, u32),
    shape: Arc<Shape>,
    hosted: Arc<Hosted>,
    expected: Option<Arc<Hashes>>,
}

/// An index of handles: its next handle's generation and its record.
struct Slot {
    generation: u16,
    record: Option<Record>,
}

#[derive(Default)]
struct Mips {
    slots: Vec<Slot>,
    free: VecDeque<u32>,
    /// By the address of their bytes.
    buffers: BTreeMap<usize, Buffer>,
    store: Store,
}

static MIPS: Mutex<Option<Mips>> = Mutex::new(None);

fn with_mips<R>(f: impl FnOnce(&mut Mips) -> R) -> R {
    let mut g = MIPS.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(Mips::default))
}

/// Buffers registered and not landed: with none, a request's destination
/// is title memory, with no look at the map ([`destination`]).
static BUFFERS: AtomicU64 = AtomicU64::new(0);

/// What a drain puts on the queue for the handles (`Host::texture_send`),
/// in the order queued.
pub(crate) enum Op {
    /// Detiled levels into a change's texture: per subresource, the
    /// footprint of its bytes in `buffer`.
    Upload { into: Arc<Hosted>, buffer: ID3D12Resource, copies: Vec<(u32, D3D12_PLACED_SUBRESOURCE_FOOTPRINT)> },
    /// Raw tiled bytes detiled by GPU compute into a copy-ready scratch footprint.
    GpuUpload { into: Arc<Hosted>, subresource: u32, prepared: crate::detile_gpu::Prepared },
    /// Levels a change keeps, from the texture the handle showed into the
    /// change's: (source subresource, destination subresource).
    Copy { from: Arc<Hosted>, into: Arc<Hosted>, subresources: Vec<(u32, u32)> },
    /// `hosted` is the handle's texture from now on: the copies before
    /// this go ahead of the submission whose drain has it, and the slots
    /// showing the handle are made again after them.
    Shows { handle: u64, hosted: Arc<Hosted> },
}
// SAFETY: D3D12 resources are free-threaded.
unsafe impl Send for Op {}

static OPS: Mutex<Vec<Op>> = Mutex::new(Vec::new());

/// Whether [`OPS`] may hold something (larp-xmem 038a587): set under the
/// lock by every site that extends it, so [`take`] skips the lock on the
/// submit thread when nothing was queued. A push that races a `take` is
/// taken by the next submission, never lost.
static OPS_NONEMPTY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn queue(ops: impl IntoIterator<Item = Op>) {
    let mut queued = OPS.lock().unwrap_or_else(|e| e.into_inner());
    let before = queued.len();
    queued.extend(ops);
    if queued.len() > before {
        queued_now();
    }
}

/// What waits for the submission about to start, in order. (Unused since
/// 1.3.19: submissions take with [`take_capped`]; kept as the plain form.)
#[allow(dead_code)]
pub(crate) fn take() -> Vec<Op> {
    if !OPS_NONEMPTY.swap(false, std::sync::atomic::Ordering::AcqRel) {
        return Vec::new();
    }
    std::mem::take(&mut *OPS.lock().unwrap_or_else(|e| e.into_inner()))
}

/// The most copies one submission records before the rest wait for the
/// next (`LARP_MIP_COPY_CAP`, default 256; 0: no cap). 1.3.18: a batch of
/// hundreds of copies recorded in one submission was a frame's spike;
/// Unreal's streamer caps its per-frame uploads the same way.
fn copy_cap() -> usize {
    static CAP: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *CAP.get_or_init(|| {
        std::env::var("LARP_MIP_COPY_CAP").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(256)
    })
}

/// Copies left for a later submission by [`take_capped`], so far.
static CARRIED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Copies [`take_capped`] left for a later submission, so far (never
/// emptied: `crate::hitch`).
pub(crate) fn carried() -> u64 {
    CARRIED.load(std::sync::atomic::Ordering::Relaxed)
}

/// The copies an op records.
fn copies_of(op: &Op) -> usize {
    match op {
        Op::Upload { copies, .. } => copies.len(),
        Op::GpuUpload { .. } => 1,
        Op::Copy { subresources, .. } => subresources.len(),
        Op::Shows { .. } => 0,
    }
}

/// Where [`take_capped`] cuts `ops`: just after the first [`Op::Shows`]
/// at or past `cap` copies, so that each handle's copies go with its
/// `Shows` and in order; `None`: all of it (no cap, or no such place
/// before the end).
fn cut_at(ops: &[Op], cap: usize) -> Option<usize> {
    if cap == 0 {
        return None;
    }
    let mut copies = 0;
    for (i, op) in ops.iter().enumerate() {
        copies += copies_of(op);
        if copies >= cap && matches!(op, Op::Shows { .. }) {
            return (i + 1 < ops.len()).then_some(i + 1);
        }
    }
    None
}

/// [`take`], at most about [`copy_cap`] copies of it: the rest goes back
/// ahead of anything queued since, for the next submission. 1.3.19:
/// nothing while the mip stream holds what it took ([`take_for_stream`]):
/// what was queued after it waits until that is sent.
pub(crate) fn take_capped() -> Vec<Op> {
    if !OPS_NONEMPTY.load(std::sync::atomic::Ordering::Acquire) {
        return Vec::new();
    }
    let mut queued = OPS.lock().unwrap_or_else(|e| e.into_inner());
    if STREAMING.load(std::sync::atomic::Ordering::Relaxed) {
        return Vec::new();
    }
    // 1.3.20: what the mip stream would take is left to it while it runs
    // (1.3.21: by the rule the stream itself uses, with a backstop).
    if leave_to_stream(&queued, true) {
        return Vec::new();
    }
    DECLINED.store(false, std::sync::atomic::Ordering::Relaxed);
    OPS_NONEMPTY.store(false, std::sync::atomic::Ordering::Relaxed);
    let mut ops = std::mem::take(&mut *queued);
    if !ops.is_empty() {
        TAKES.fetch_add(1, std::sync::atomic::Ordering::Release);
    }
    if let Some(cut) = cut_at(&ops, copy_cap()) {
        let rest = ops.split_off(cut);
        CARRIED.fetch_add(rest.iter().map(copies_of).sum::<usize>() as u64, std::sync::atomic::Ordering::Relaxed);
        *queued = rest;
        OPS_NONEMPTY.store(true, std::sync::atomic::Ordering::Release);
    }
    ops
}

/// 1.3.19: the mip stream (`crate::host`'s, `LARP_MIP_STREAM`) holds ops
/// it took ([`take_for_stream`]) until [`stream_done`]; set and cleared
/// under [`OPS`]'s lock.
static STREAMING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Ops queued so far (each queueing, not each op): the mip stream tries
/// again when it changes.
static QUEUED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The mip stream's thread, woken when ops are queued.
static STREAM: std::sync::OnceLock<std::thread::Thread> = std::sync::OnceLock::new();

/// Under [`OPS`]'s lock, after ops were queued: [`OPS_NONEMPTY`], and the
/// mip stream woken.
fn queued_now() {
    OPS_NONEMPTY.store(true, std::sync::atomic::Ordering::Release);
    QUEUED.fetch_add(1, std::sync::atomic::Ordering::Release);
    if let Some(stream) = STREAM.get() {
        stream.unpark();
    }
}

/// 1.3.19: the mip stream's thread, to be woken when ops are queued.
pub(crate) fn set_stream(thread: std::thread::Thread) {
    let _ = STREAM.set(thread);
}

/// Times ops were queued so far ([`QUEUED`]).
pub(crate) fn queued_count() -> u64 {
    QUEUED.load(std::sync::atomic::Ordering::Acquire)
}

/// Whether ops may be waiting.
pub(crate) fn waiting() -> bool {
    OPS_NONEMPTY.load(std::sync::atomic::Ordering::Acquire)
}

/// Whether the mip stream holds ops it took.
pub(crate) fn streaming() -> bool {
    STREAMING.load(std::sync::atomic::Ordering::Relaxed)
}

/// 1.3.19, for the mip stream: what waits (at most about [`copy_cap`]
/// copies of it, cut as [`take_capped`] cuts), held by the stream until
/// [`stream_done`]: [`take_capped`] takes nothing meanwhile, so what is
/// queued after it never goes ahead of it. `None`: nothing waits.
pub(crate) fn take_for_stream() -> Option<Vec<Op>> {
    let mut queued = OPS.lock().unwrap_or_else(|e| e.into_inner());
    if queued.is_empty() || STREAMING.load(std::sync::atomic::Ordering::Relaxed) {
        return None;
    }
    STREAMING.store(true, std::sync::atomic::Ordering::Relaxed);
    let mut ops = std::mem::take(&mut *queued);
    if let Some(cut) = cut_at(&ops, copy_cap().saturating_mul(4)) {
        *queued = ops.split_off(cut);
    }
    OPS_NONEMPTY.store(!queued.is_empty(), std::sync::atomic::Ordering::Release);
    Some(ops)
}

/// 1.3.20: the ops the mip stream sends: CPU uploads into textures no
/// graphics-queue list has had (not `ready`), and their handles' `Shows`.
pub(crate) fn stream_takes(op: &Op) -> bool {
    match op {
        Op::Upload { into, .. } => !into.ready(),
        Op::Shows { hosted, .. } => !hosted.ready(),
        _ => false,
    }
}

/// Times a submission took ops ([`take_capped`]).
static TAKES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// When the mip stream last looked in (milliseconds of [`clock_ms`]; 0:
/// never).
static STREAM_BEAT_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The mip stream gave back what it took and cannot send: the next
/// submission takes it, whatever it is.
static DECLINED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn clock_ms() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64 + 1
}

/// 1.3.20: the mip stream is running (looked in within the last 300 ms).
pub(crate) fn stream_beat() {
    STREAM_BEAT_MS.store(clock_ms(), std::sync::atomic::Ordering::Relaxed);
}

fn stream_alive() -> bool {
    let beat = STREAM_BEAT_MS.load(std::sync::atomic::Ordering::Relaxed);
    beat != 0 && clock_ms().saturating_sub(beat) < 300
}

/// Times a submission took ops so far.
pub(crate) fn takes() -> u64 {
    TAKES.load(std::sync::atomic::Ordering::Acquire)
}

/// 1.3.20: the mip stream cannot send what it took (given back with
/// [`stream_done`]): the next submission takes it.
pub(crate) fn stream_declined() {
    DECLINED.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// 1.3.21: what the mip stream makes of what waits, by the one rule the
/// stream and the submissions both go by.
pub(crate) enum StreamPrefix {
    /// It sends the first `n` ops: whole handles' ops, each ending at its
    /// `Shows`, all [`stream_takes`].
    Ready(usize),
    /// What comes first is its, but no handle's `Shows` has come yet (a
    /// change still under way): it waits for more to be queued.
    Waiting,
    /// What comes first is not its: a submission takes it.
    NotMine,
}

/// [`StreamPrefix`] of `ops`.
pub(crate) fn stream_prefix(ops: &[Op]) -> StreamPrefix {
    prefix_of(ops.iter().map(|op| (stream_takes(op), matches!(op, Op::Shows { .. }))))
}

/// [`stream_prefix`] of ops given as (the stream's, a `Shows`).
fn prefix_of(ops: impl Iterator<Item = (bool, bool)>) -> StreamPrefix {
    let mut cut = 0;
    let mut any = false;
    for (k, (takes, shows)) in ops.enumerate() {
        if !takes {
            return if cut > 0 { StreamPrefix::Ready(cut) } else { StreamPrefix::NotMine };
        }
        any = true;
        if shows {
            cut = k + 1;
        }
    }
    if cut > 0 {
        StreamPrefix::Ready(cut)
    } else if any {
        StreamPrefix::Waiting
    } else {
        StreamPrefix::NotMine
    }
}

#[cfg(test)]
mod stream_prefix_tests {
    use super::{prefix_of, StreamPrefix};

    fn of(ops: &[(bool, bool)]) -> StreamPrefix {
        prefix_of(ops.iter().copied())
    }

    /// 1.3.20 stalled on uploads queued ahead of their `Shows`: the stream
    /// must wait for more (not leave them to the submissions, which left
    /// them to it), while what is not its goes to a submission.
    #[test]
    fn uploads_ahead_of_their_shows_wait_for_the_stream() {
        const UP: (bool, bool) = (true, false);
        const SHOWS: (bool, bool) = (true, true);
        const NOT: (bool, bool) = (false, false);
        assert!(matches!(of(&[UP, UP]), StreamPrefix::Waiting));
        assert!(matches!(of(&[UP, SHOWS, UP]), StreamPrefix::Ready(2)));
        assert!(matches!(of(&[UP, SHOWS, UP, SHOWS]), StreamPrefix::Ready(4)));
        assert!(matches!(of(&[UP, SHOWS, NOT, UP, SHOWS]), StreamPrefix::Ready(2)));
        assert!(matches!(of(&[NOT, UP, SHOWS]), StreamPrefix::NotMine));
        assert!(matches!(of(&[UP, NOT, SHOWS]), StreamPrefix::NotMine));
        assert!(matches!(of(&[]), StreamPrefix::NotMine));
    }

    /// 1.3.21's backstop fired on the eighth submission: many submissions
    /// in one frame must never trip it, only work waiting `frames`
    /// presented frames (or 500 ms) with no stream batch; a batch resets it.
    #[test]
    fn the_backstop_ages_by_frames_not_submissions() {
        let mut a = super::Aging::default();
        for _ in 0..100 {
            assert!(!a.left(10, 1000, 4));
        }
        assert!(!a.left(13, 1100, 4));
        assert!(a.left(14, 1130, 4));
        // The wait starts again after a take.
        assert!(!a.left(15, 1160, 4));
        assert!(a.left(18, 1250, 4));
        // A stream batch resets it.
        a.sent();
        assert!(!a.left(30, 2000, 4));
        assert!(!a.left(33, 2100, 4));
        a.sent();
        assert!(!a.left(34, 2130, 4));
        assert!(!a.left(37, 2230, 4));
        // No frames presented (loading): 500 ms.
        a.sent();
        assert!(!a.left(50, 3000, 4));
        assert!(!a.left(50, 3499, 4));
        assert!(a.left(50, 3500, 4));
    }
}

/// 1.3.22: how long work left to the mip stream has waited with no batch
/// of its sent: aging, the usual cure for starvation, goes by how long
/// work waited, not how often it was passed over. 1.3.21 counted
/// submissions (eight in a row), and a frame has several, so the backstop
/// took the stream's work back to the frame every frame or two (1,343
/// times in six minutes) while the stream was sending once a frame.
#[derive(Default)]
struct Aging {
    /// The presented frame and the clock (ms) when work was first left to
    /// the stream since its last batch.
    since: Option<(u64, u64)>,
}

impl Aging {
    /// A submission leaves work to the stream at presented frame `frame`,
    /// clock `ms`: whether it should take it all the same, the work having
    /// waited `frames` presented frames (or 500 ms, should frames not be
    /// presented) with no batch of the stream's. Then the wait starts again,
    /// so a stalled stream costs a submission one capped take each time.
    fn left(&mut self, frame: u64, ms: u64, frames: u64) -> bool {
        match self.since {
            None => {
                self.since = Some((frame, ms));
                false
            }
            Some((f, t)) if frame.saturating_sub(f) >= frames || ms.saturating_sub(t) >= 500 => {
                self.since = Some((frame, ms));
                true
            }
            Some(_) => false,
        }
    }

    /// The stream sent a batch.
    fn sent(&mut self) {
        self.since = None;
    }
}

static AGING: std::sync::Mutex<Aging> = std::sync::Mutex::new(Aging { since: None });

/// Presented frames work left to the mip stream may wait with no batch of
/// its sent before a submission takes it (`LARP_MIP_STREAM_BACKSTOP_FRAMES`,
/// default 4, 1 to 120).
fn backstop_frames() -> u64 {
    static FRAMES: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *FRAMES.get_or_init(|| {
        let frames = std::env::var("LARP_MIP_STREAM_BACKSTOP_FRAMES")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(4)
            .clamp(1, 120);
        tracing::info!(frames, "mip stream: a submission takes what waited this many frames with no stream batch (LARP_MIP_STREAM_BACKSTOP_FRAMES)");
        frames
    })
}

/// Times a submission took what it had left to the mip stream
/// ([`leave_to_stream`]'s backstop, [`Aging`]).
static BACKSTOPS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 1.3.21: the mip stream sent a batch.
pub(crate) fn stream_sent() {
    AGING.lock().unwrap_or_else(|e| e.into_inner()).sent();
}

/// Times the backstop took what was left to the mip stream, so far.
pub(crate) fn backstops() -> u64 {
    BACKSTOPS.load(std::sync::atomic::Ordering::Relaxed)
}

/// Whether a submission leaves `queued` to the mip stream: it runs, and by
/// [`stream_prefix`] what comes first is its. With `count` (a submission's
/// take), once it has waited [`backstop_frames`] with no batch of the
/// stream's sent it is taken all the same ([`Aging`]; 1.3.20 stalled with
/// the stream and the submissions each leaving it to the other).
fn leave_to_stream(queued: &[Op], count: bool) -> bool {
    if !stream_alive() || DECLINED.load(std::sync::atomic::Ordering::Relaxed) {
        return false;
    }
    if matches!(stream_prefix(queued), StreamPrefix::NotMine) {
        return false;
    }
    if count
        && AGING.lock().unwrap_or_else(|e| e.into_inner()).left(crate::queue::presented(), clock_ms(), backstop_frames())
    {
        BACKSTOPS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        return false;
    }
    true
}

/// Whether what waits is left to the mip stream ([`take_capped`] takes
/// nothing).
pub(crate) fn left_for_stream() -> bool {
    leave_to_stream(&OPS.lock().unwrap_or_else(|e| e.into_inner()), false)
}

/// 1.3.19: the mip stream is done with what it took: `back` (what it did
/// not send, in order) goes ahead of anything queued since.
pub(crate) fn stream_done(back: Vec<Op>) {
    let mut queued = OPS.lock().unwrap_or_else(|e| e.into_inner());
    if !back.is_empty() {
        let newer = std::mem::replace(&mut *queued, back);
        queued.extend(newer);
    }
    if !queued.is_empty() {
        OPS_NONEMPTY.store(true, std::sync::atomic::Ordering::Release);
    }
    STREAMING.store(false, std::sync::atomic::Ordering::Relaxed);
}

/// The record of `handle`, or the premise its use breaks: not of a
/// handle's shape or never handed out ([`UNKNOWN`]), released ([`STALE`]).
fn record(m: &mut Mips, handle: u64) -> Result<&mut Record, usize> {
    record_in(&mut m.slots, handle)
}

/// [`record`], in the handles' slots alone (beside the store).
fn record_in(slots: &mut [Slot], handle: u64) -> Result<&mut Record, usize> {
    let (index, generation) = parts(handle).ok_or(UNKNOWN)?;
    let slot = slots.get_mut(index as usize).ok_or(UNKNOWN)?;
    if generation == 0 {
        return Err(UNKNOWN);
    }
    if slot.generation != generation {
        return Err(STALE);
    }
    slot.record.as_mut().ok_or(STALE)
}

/// Opens a change of `r` to the levels from `first` on, bringing `new`:
/// with the store's texture of its name if it has one (no read), else a
/// texture of its own.
fn open_change(store: &mut Store, r: &mut Record, first: u32, new: (u32, u32)) {
    let shape = crate::texevents::handle_shape(&r.key, first);
    let name = r.range.content.filter(|_| !r.range.cpu_read).map(|c| Name { path: c.path, index: c.index, first });
    let found = match (&shape, name) {
        (Some(_), Some(name)) => {
            // (A record's first change is its handle's hand-out.)
            let way = store.seen.entry((name.path, name.index)).or_default().asked(first, r.next_change == 0);
            store.find(name, &r.key, r.range.texinfo, way)
        }
        _ => None,
    };
    let (hosted, found, found_hashes) = match found {
        Some((hosted, hashes)) => (Some(hosted), true, hashes),
        None => (shape.as_deref().and_then(Hosted::for_handle), false, None),
    };
    if shape.is_none() {
        premise(PLACE, || {
            format!(
                "the layout library knows no console layout of texinfo {:#x}'s description (class {:#x}): its levels \
                 are not uploaded",
                r.range.texinfo, r.range.class
            )
        });
    }
    let id = r.next_change;
    r.next_change += 1;
    r.target = first;
    r.changes.push_back(Change {
        id,
        first,
        new,
        shape,
        hosted,
        open: 0,
        issued: false,
        read_failed: false,
        done: BTreeSet::new(),
        cpu_slices: BTreeMap::new(),
        name,
        found,
        found_hashes,
        hashes: Hashes::new(),
    });
}

/// The levels of `r`'s description.
fn levels_of(r: &Record) -> u32 {
    crate::texevents::handle_shape(&r.key, 0).map_or(0, |s| s.layout().desc.mips)
}

/// A handle for `range`, with a host texture of its levels being filled: the
/// change is open until [`issued`]. Never 0.
pub fn hand_out(range: &Range) -> u64 {
    add(if range.kind == Kind::Whole { HANDED_WHOLE } else { HANDED_IN_PLACE }, 1);
    let key = crate::resource::placed_desc_key(&range.desc);
    if range.content.is_none() && !range.cpu_read {
        let texinfo = range.texinfo;
        premise(KEPT_UNNAMED, || format!("texinfo {texinfo:#x} handed out with no name: its textures are not kept"));
    }
    let mut record = Record {
        range: *range,
        key,
        shown: None,
        shown_name: None,
        shown_hashes: None,
        shown_whole: false,
        target: TARGET_INIT,
        changes: VecDeque::new(),
        next_change: 0,
        cpu_image: None,
        loaded: None,
    };
    let mips = levels_of(&record);
    let inputs = TrimInputs::gather(false);
    let mut evicted = Vec::new();
    let mut need_retry = false;
    let handle = with_mips(|m| {
        open_change(&mut m.store, &mut record, range.first, (range.first, mips.max(range.first)));
        let handle = insert(m, record, &inputs, &mut evicted, &mut need_retry);
        if handle != HANDLE && keep_last_complete() {
            crate::texevents::handle_created(handle);
        }
        handle
    });
    drop(evicted);
    if need_retry {
        trim_outside_lock(true);
    }
    handle
}

/// `record` under a handle of its own: [`HANDLE`] (no record's) when every
/// index is in use.
fn insert(
    m: &mut Mips,
    record: Record,
    inputs: &TrimInputs,
    evicted: &mut Vec<Stored>,
    need_retry: &mut bool,
) -> u64 {
    let index = match m.free.pop_front() {
        Some(i) => i,
        None if m.slots.len() < 1 << INDEX_BITS => {
            m.slots.push(Slot { generation: 1, record: None });
            m.slots.len() as u32 - 1
        }
        None => {
            premise(UNKNOWN, || "every handle index is in use: a handle of no record is handed out".into());
            let_go(&mut m.store, &record, inputs, evicted, need_retry);
            return HANDLE;
        }
    };
    let slot = &mut m.slots[index as usize];
    slot.record = Some(record);
    handle_of(index, slot.generation)
}

/// The record of a mip handle, or the premise its use breaks ([`record`]'s,
/// or [`OTHER_KIND`] for a loaded handle).
fn mip_record(m: &mut Mips, handle: u64) -> Result<&mut Record, usize> {
    record(m, handle).and_then(|r| if r.loaded.is_some() { Err(OTHER_KIND) } else { Ok(r) })
}

/// `handle`'s record goes and its index is free: a handle used from now on
/// names no record. Its registry entry leaves with it
/// (`crate::texevents::handle_released`, under the handles' lock: a change
/// that completes on a worker finds the record gone, and shows nothing at
/// the handle again).
fn free(m: &mut Mips, handle: u64) {
    let Some((index, _)) = parts(handle) else { return };
    let Some(slot) = m.slots.get_mut(index as usize) else { return };
    slot.record = None;
    slot.generation = slot.generation.wrapping_add(1).max(1);
    m.free.push_back(index);
    crate::texevents::handle_released(handle);
}

/// The in-place handle's level set becomes the levels from `first` on
/// (fewer than it holds: a growth, whose new levels' reads follow; more: a
/// drop, with no read). The change is open until [`issued`]; the handle
/// shows its levels as before until the change is complete. A change may be
/// opened while an earlier one of the handle still waits for its reads: they
/// resolve in the order they were opened. Returns the exclusive end of the
/// mip interval to read, or `None` if the handle is invalid.
pub fn set_levels(handle: u64, first: u32) -> Option<u32> {
    with_mips(|m| {
        if let Err(kind) = mip_record(m, handle).map(|_| ()) {
            premise(kind, || format!("set_levels({handle:#x}, {first})"));
            return None;
        }
        let r = record_in(&mut m.slots, handle).ok()?;
        // A queued change can supply the next one's inherited levels only
        // if it succeeds. With no predecessor pending, use the level set
        // actually shown, or request every level if none ever succeeded.
        let before = if keep_last_complete() {
            r.changes.back()
                .map(|c| c.first)
                .or_else(|| r.shown.as_ref().map(|(first, ..)| *first))
                .unwrap_or_else(|| levels_of(r))
        } else {
            r.target
        };
        add(if first < before { GROWN } else { SHRUNK }, 1);
        let end = before.max(first);
        open_change(&mut m.store, r, first, (first, end));
        Some(end)
    })
}

/// Whether a change replaces its handle's texture only whole (#403,
/// `LARP_KEEP_LAST_COMPLETE`): the front end then reads from the end
/// [`set_levels`] gives, not from the levels it believes held.
pub fn keep_last_complete() -> bool {
    crate::perf_flags::keep_last_complete()
}

/// A record's `target` before its first change opens (set by it).
const TARGET_INIT: u32 = 0;

/// Whether the front end makes the storage reads of the handle's open
/// change: not for one whose texture was found in the store (but with
/// [`kept_check`], which reads it to compare). A handle not known reads, as
/// before ([`read_into`] counts it).
pub fn wants_reads(handle: u64) -> bool {
    with_mips(|m| match mip_record(m, handle) {
        Ok(r) => kept_check() || !r.changes.back().is_some_and(|c| !c.issued && c.found),
        Err(_) => true,
    })
}

/// The front end made no read of `len` bytes for a change answered from
/// the store (counted).
pub fn not_read(len: u64) {
    add(READS_SAVED, 1);
    add(READ_BYTES_SAVED, len);
}

/// The destination of one read of the handle's open change: real memory of
/// `len` bytes, for the bytes the title's memory held from `offset` (from
/// the value of the memory field) on. The title's read is issued with this
/// address; the bytes that land in it are this module's. Never null: for a
/// handle not known, or with no open change, the bytes are dropped when they
/// have landed (counted, said once).
pub fn read_into(handle: u64, offset: u64, len: u64) -> *mut u8 {
    if len == 0 {
        return std::ptr::NonNull::<u8>::dangling().as_ptr();
    }
    add(READS, 1);
    add(READ_BYTES, len);
    // Made (and zeroed) before the lock: every way through below keeps it,
    // and zeroing megabytes under `MIPS` held up the other threads.
    let memory = Memory::zeroed(len as usize);
    with_mips(move |m| {
        let mut check = None;
        let change = match mip_record(m, handle) {
            Err(kind) => {
                premise(kind, || format!("read_into({handle:#x}, {offset:#x}, {len:#x})"));
                None
            }
            Ok(r) => {
                if offset.saturating_add(len) > r.range.size {
                    let size = r.range.size;
                    premise(PLACE, || {
                        format!("a read {offset:#x}+{len:#x} of handle {handle:#x} runs past its range of {size:#x} bytes")
                    });
                }
                let (key, kind, shifted) = (r.key, r.range.kind, r.range.shifted);
                match r.changes.back_mut().filter(|c| !c.issued) {
                    // A change answered from the store: read only for the
                    // check, which the change does not wait for.
                    Some(c) if c.found => {
                        if let (true, Some(name), Some(shape), Some(hosted)) =
                            (kept_check(), c.name, c.shape.clone(), c.hosted.clone())
                        {
                            check = Some(Box::new(Check {
                                name,
                                key,
                                kind,
                                shifted,
                                first: c.first,
                                new: c.new,
                                shape,
                                hosted,
                                expected: c.found_hashes.clone(),
                            }));
                        } else {
                            premise(KEPT_READ, || {
                                format!("read_into({handle:#x}, {offset:#x}, {len:#x}) of a change answered from the store")
                            });
                        }
                        None
                    }
                    Some(c) => {
                        c.open += 1;
                        Some(c.id)
                    }
                    None => {
                        premise(NO_CHANGE, || format!("read_into({handle:#x}, {offset:#x}, {len:#x}) with no change open"));
                        None
                    }
                }
            }
        };
        let at = memory.at;
        m.buffers.insert(
            at as usize,
            Buffer { handle, change, offset, memory, landed: BTreeMap::new(), covered: 0, failed: false, check },
        );
        BUFFERS.fetch_add(1, Relaxed);
        at
    })
}

/// Every read of the handle's open change has been asked for
/// ([`read_into`]): the change is resolved when they have all landed, at
/// once if there is none.
pub fn issued(handle: u64) {
    // When a change has no pending storage reads (e.g. a mip-level drop that
    // only copies kept levels on the GPU), its host texture is given to the
    // thread that makes them ahead ([`made_ahead`], larpcity/larp #3092)
    // before `advance` queues `Op::Copy`, so `Host::mips_send` does not stall
    // on D3D12MA / CreateHeap (larpcity/larp #2694). Not made here: this is
    // the title's thread, and `Hosted::texture` keeps a failure for good,
    // where a making ahead that finds no memory is not kept and the drain
    // tries again (#2694's point); within the bytes made ahead may hold.
    let precreate = with_mips(|m| {
        let Ok(r) = record_in(&mut m.slots, handle) else { return None };
        let c = r.changes.iter().rev().find(|c| !c.issued)?;
        if c.open == 0 && !c.found {
            c.hosted.as_ref().filter(|h| h.made().is_none()).cloned()
        } else {
            None
        }
    });
    if let Some(hosted) = precreate {
        made_ahead(&hosted);
    }
    let inputs = TrimInputs::gather(false);
    let mut evicted = Vec::new();
    let mut need_retry = false;
    with_mips(|m| {
        if let Err(kind) = mip_record(m, handle).map(|_| ()) {
            return premise(kind, || format!("issued({handle:#x})"));
        }
        let Ok(r) = record_in(&mut m.slots, handle) else { return };
        match r.changes.iter_mut().rev().find(|c| !c.issued) {
            Some(c) => c.issued = true,
            None => return premise(NO_CHANGE, || format!("issued({handle:#x}) with no change open")),
        }
        advance(&mut m.store, handle, r, &inputs, &mut evicted, &mut need_retry);
    });
    drop(evicted);
    if need_retry {
        trim_outside_lock(true);
    }
}

/// Whether a read into the handle is still to land (the title's question
/// before it releases or drops: `tex_mip_release_ready_q`,
/// `tex_mip_drop_ready_q` are true when this is false).
pub fn reads_pending(handle: u64) -> bool {
    with_mips(|m| match mip_record(m, handle) {
        Ok(r) => r.changes.iter().any(|c| c.open > 0),
        Err(kind) => {
            premise(kind, || format!("reads_pending({handle:#x})"));
            false
        }
    })
}

/// The handle is the title's no longer. Its texture is freed when no
/// submission in flight can read it and no slot shows it.
pub fn release(handle: u64) {
    let inputs = TrimInputs::gather(false);
    let mut evicted = Vec::new();
    let mut need_retry = false;
    with_mips(|m| {
        let pending = match mip_record(m, handle) {
            Ok(r) => r.changes.iter().any(|c| c.open > 0),
            Err(kind) => return premise(kind, || format!("release({handle:#x})")),
        };
        if pending {
            premise(UNLANDED, || format!("handle {handle:#x} released with reads still to land (dropped as they land)"));
        }
        add(RELEASED, 1);
        if let Ok(r) = record_in(&mut m.slots, handle) {
            if let Some(c) = r.range.content.filter(|_| !r.range.cpu_read)
                && let Some(seen) = m.store.seen.get_mut(&(c.path, c.index))
            {
                seen.released();
            }
            let_go(&mut m.store, r, &inputs, &mut evicted, &mut need_retry);
        }
        free(m, handle);
    });
    drop(evicted);
    if need_retry {
        trim_outside_lock(true);
    }
}

/// The store's textures `r` uses (its found changes', the one it shows) are
/// let go: those no other user holds are kept ([`Store::release`]).
fn let_go(
    store: &mut Store,
    r: &Record,
    inputs: &TrimInputs,
    evicted: &mut Vec<Stored>,
    need_retry: &mut bool,
) {
    for c in r.changes.iter().filter(|c| c.found) {
        if let (Some(name), Some(hosted)) = (c.name, &c.hosted) {
            *need_retry |= store.release(name, hosted, inputs, evicted);
        }
    }
    if let (Some(name), Some((_, _, hosted))) = (r.shown_name, &r.shown) {
        *need_retry |= store.release(name, hosted, inputs, evicted);
    }
}

/// The title's view write for a texture whose memory field is a handle: the
/// arguments of the console's device method 0x230 as the title's view writer
/// built them (`resource` the texture's description, `desc` the view's, with
/// the handle where the address was: words 10 and 11), and the slot. The
/// slot is made at the next submission after the texture's copies; a handle
/// with no texture yet, or not known, gets a null slot.
///
/// # Safety
/// `resource` and `desc` are readable for the call; `slot` is a descriptor
/// slot the title owns, or 0.
pub unsafe extern "system" fn view(resource: *const [u32; 14], desc: *const [u32; 16], slot: u64) {
    if resource.is_null() || desc.is_null() {
        premise(UNKNOWN, || "a view of a handle with no description".into());
        return;
    }
    // SAFETY: the caller's descriptions.
    let (resource, desc) = unsafe { (resource.read_unaligned(), desc.read_unaligned()) };
    view_of(&resource, &desc, slot, false);
}

/// [`view`], also for device method 0x230 called with a handle
/// (`via_device`: a view writer the front end does not replace; counted).
pub(crate) fn view_of(resource: &[u32; 14], desc: &[u32; 16], slot: u64, via_device: bool) {
    let _zone = larp_tracy::zone_fine!("mips: a view of a handle");
    let handle = u64::from(desc[10]) | u64::from(desc[11]) << 32;
    add(if via_device { VIEWS_DEVICE } else { VIEWS }, 1);
    let first = crate::resource::first_mip(desc);
    with_mips(|m| match record(m, handle) {
        Err(kind) => premise(kind, || format!("a view of {handle:#x} at slot {slot:#x}")),
        Ok(r) => {
            if crate::resource::placed_desc_key(resource) != r.key {
                let (texinfo, class) = (r.range.texinfo, r.range.class);
                premise(OTHER_DESC, || {
                    format!(
                        "a view of handle {handle:#x} (texinfo {texinfo:#x}, class {class:#x}) with description \
                         {resource:x?}, not the handle's {:x?}",
                        r.key
                    )
                });
            }
            // Levels below those shown that a change still on its way
            // brings: the title swapped them in before their reads landed.
            if let Some((shown, ..)) = r.shown
                && first < shown
                && r.changes.iter().any(|c| c.first <= first)
            {
                premise(UNLANDED, || {
                    format!("a view of handle {handle:#x} from level {first}, whose reads have not all landed (shown from {shown})")
                });
            }
        }
    });
    if slot != 0 {
        crate::descriptor::write_mip_view(slot, View::Placed(false, *resource, *desc));
    }
}


/// Where a storage request's destination `[at, at + len)` lies.
pub enum Destination {
    /// In title memory (none of this module's).
    Title,
    /// Inside a transient buffer ([`read_into`]): written there, in the
    /// memory the hold keeps until the request has ended ([`landed`]).
    Buffer(Hold),
    /// At a handle, or partly inside a buffer: no memory to write (counted,
    /// said once).
    Refused,
}

/// Where the storage queue writes a request's bytes, asked when the request
/// is enqueued and kept with it to its end (`larp_hle` dstorage
/// `enqueue_request`, `into_destination`, [`landed`]): from then on the
/// request names the memory, so a buffer's memory is held from then on.
pub fn destination(at: usize, len: usize) -> Destination {
    if is_handle(at as u64) {
        premise(OUTSIDE, || format!("a read names {at:#x}+{len:#x}: a handle, as its destination"));
        return Destination::Refused;
    }
    if BUFFERS.load(Relaxed) == 0 {
        return Destination::Title;
    }
    let end = at.saturating_add(len);
    let found = with_mips(|m| {
        let before = m.buffers.range(..=at).next_back().filter(|&(&a, b)| a + b.memory.len > at);
        let after = m.buffers.range(at..end).next().filter(|&(&a, _)| a > at);
        match (before, after) {
            (Some((&a, b)), None) if end <= a + b.memory.len => {
                Some(Destination::Buffer(Hold { memory: b.memory.clone(), from: at - a, len }))
            }
            (None, None) => Some(Destination::Title),
            _ => None,
        }
    });
    found.unwrap_or_else(|| {
        premise(OUTSIDE, || format!("a read into {at:#x}+{len:#x} runs past a mip handle's buffer"));
        Destination::Refused
    })
}

/// Adds `[from, to)` to `landed` (a buffer's pieces landed: disjoint ranges,
/// start to end), joined with those it meets or touches: the bytes it adds
/// to those covered, and whether it meets bytes already landed.
fn cover(landed: &mut BTreeMap<usize, usize>, from: usize, to: usize) -> (usize, bool) {
    let joined: Vec<(usize, usize)> =
        landed.range(..=to).rev().take_while(|&(_, &end)| end >= from).map(|(&s, &e)| (s, e)).collect();
    let (mut start, mut end, mut before, mut twice) = (from, to, 0, false);
    for (s, e) in joined {
        landed.remove(&s);
        twice |= s < to && e > from;
        before += e - s;
        start = start.min(s);
        end = end.max(e);
    }
    landed.insert(start, end);
    (end - start - before, twice)
}

/// A storage request into `into` ended, `ok` or failed (`larp_hle`
/// dstorage, on the worker, before the status entry after it is written).
/// If that lies in a transient buffer, the bytes it names are landed; the
/// buffer whose every byte has then landed is detiled here and its uploads
/// queued, and any changes ready to resolve are resolved here. The request's
/// hold on the buffer's memory goes at the end.
pub fn landed(into: Destination, ok: bool) {
    let Destination::Buffer(hold) = into else { return };
    if hold.len == 0 {
        return;
    }
    // The buffer, once all its bytes have landed, with what its change
    // needs for the detiling (or, a read for the check, the found texture).
    enum Work {
        Change { id: u64, shape: Arc<Shape>, hosted: Arc<Hosted>, new: (u32, u32), cpu: bool, image: Image, origin: (Kind, bool) },
        Check(Box<Check>, Image),
    }
    type Image = Option<(Option<larp_formats::texture::Layout>, u32)>;
    let inputs = TrimInputs::gather(false);
    let mut evicted = Vec::new();
    let mut need_retry = false;
    let complete = with_mips(|m| {
        // The hold keeps the memory, so no other buffer starts at its
        // address: the entry there, if any, is the hold's buffer. None: every
        // byte of it had landed before, all this request's among them.
        let start = hold.memory.at as usize;
        let (from, len) = (hold.from, hold.len);
        let Some(b) = m.buffers.get_mut(&start) else {
            premise(OUTSIDE, || {
                format!("a request of {len:#x} bytes at {from:#x} of a buffer at {start:#x} landed after all its bytes had")
            });
            return None;
        };
        let size = b.memory.len;
        if from + len > size {
            // (Not by `destination`, which refuses it: its bytes are not
            // counted.)
            let handle = b.handle;
            premise(OUTSIDE, || {
                format!("a request of {len:#x} bytes at {from:#x} of handle {handle:#x}'s buffer of {size:#x} runs past it")
            });
            return None;
        }
        let (added, twice) = cover(&mut b.landed, from, from + len);
        b.covered += added;
        b.failed |= !ok;
        if twice {
            let handle = b.handle;
            premise(OUTSIDE, || {
                format!(
                    "a request of {len:#x} bytes at {from:#x} of handle {handle:#x}'s buffer of {size:#x} brings bytes \
                     that had landed (requests that overlap): counted once"
                )
            });
        }
        if b.covered < size {
            return None;
        }
        let mut b = m.buffers.remove(&start)?;
        BUFFERS.fetch_sub(1, Relaxed);
        let handle = b.handle;
        if b.failed {
            premise(UNLANDED, || format!("a read into handle {handle:#x}'s buffer failed: its levels are not uploaded"));
        }
        // A read for the check alone: compared whether the handle lives or
        // not, with no change to wait for it.
        if let Some(check) = b.check.take() {
            if b.failed {
                return None;
            }
            let image = (check.shifted && check.first > 0).then(|| (shifted_layout(&check.key, check.first), check.first));
            return Some((b, Work::Check(check, image)));
        }
        let Ok(r) = record_in(&mut m.slots, handle) else { return None };
        let id = b.change?;
        let cpu = r.range.cpu_read;
        let origin = (r.range.kind, r.range.shifted);
        let c = r.changes.iter_mut().find(|c| c.id == id)?;
        if keep_last_complete() {
            c.read_failed |= b.failed;
        }
        if let (Some(shape), Some(hosted), false) = (c.shape.clone(), c.hosted.clone(), b.failed || c.read_failed) {
            let image = (r.range.shifted && c.first > 0).then(|| (shifted_layout(&r.key, c.first), c.first));
            return Some((b, Work::Change { id, shape, hosted, new: c.new, cpu, image, origin }));
        }
        // Retire this buffer even when the change cannot publish.
        c.open -= 1;
        advance(&mut m.store, handle, r, &inputs, &mut evicted, &mut need_retry);
        None
    });
    drop(evicted);
    if need_retry {
        trim_outside_lock(true);
    }
    let Some((b, work)) = complete else { return };
    let handle = b.handle;
    let shifted_image = |image: Image| match image {
        Some((Some(layout), first)) => Some((layout, first)),
        Some((None, first)) => {
            premise(PLACE, || {
                format!(
                    "the layout library knows no console layout of handle {handle:#x}'s description shifted to level \
                     {first}: its read is detiled by the full one"
                )
            });
            None
        }
        None => None,
    };
    // SAFETY: every byte of it has landed.
    let bytes = unsafe { b.memory.bytes() };
    let (id, d, shape, new, origin) = match work {
        Work::Check(check, image) => {
            let image = shifted_image(image);
            let d = detile(&check.shape, &check.hosted, check.new, b.offset, bytes, false, image.as_ref(), DETILED_BYTES, true, false);
            // (Its upload is not queued: the found texture stays as it is.)
            compare(&check, handle, &d.hashes);
            return;
        }
        Work::Change { id, shape, hosted, new, cpu, image, origin } => {
            // Pre-create the host texture here on the IO completion thread
            // (outside `MIPS` and `Host::submit`) so `Host::mips_send` never
            // stalls the submit thread on D3D12MA / CreateHeap for streamed
            // mip upgrades.
            if crate::host::planned_mip_recording_enabled() {
                // Let host allocation overlap this read's detile work. The bounded worker
                // can leave the request for the drain, which keeps the original fallback.
                made_ahead(&hosted);
            } else if hosted.made().is_none() {
                let _ = hosted.texture(crate::texevents::Maker::Thread);
            }
            let image = shifted_image(image);
            let d = detile(&shape, &hosted, new, b.offset, bytes, cpu, image.as_ref(), DETILED_BYTES, kept_check(), true);
            if d.upload.is_some() || !d.gpu.is_empty() {
                made_ahead(&hosted);
            }
            (id, d, shape, new, origin)
        }
    };
    if d.misplaced {
        let (offset, size) = (b.offset, b.memory.len);
        premise(PLACE, || {
            format!(
                "a read {offset:#x}+{size:#x} of handle {handle:#x} does not hold whole the levels {}..{} it brings where \
                 the layout puts them (size {:#x}, slice size {:#x}, {} slices, {:?}, thick {}, {} samples): what it \
                 does not hold whole is not uploaded",
                new.0,
                new.1,
                shape.layout().size,
                shape.layout().slice_size,
                shape.layout().slices,
                shape.layout().desc.dimension,
                shape.layout().thick,
                shape.layout().desc.samples,
            )
        });
    }
    // The buffer goes here, its bytes in upload memory: the map's reference
    // to its memory with it, which the memory outlives while a request still
    // holds it.
    drop(b);
    let inputs = TrimInputs::gather(false);
    let mut evicted = Vec::new();
    let mut need_retry = false;
    with_mips(|m| {
        let Ok(r) = record_in(&mut m.slots, handle) else { return };
        let Some(c) = r.changes.iter_mut().find(|c| c.id == id) else { return };
        // Queued under the handles' lock, before a completion it allows.
        if !c.read_failed && (d.upload.is_some() || !d.gpu.is_empty()) {
            if let Some(upload) = d.upload {
                queue([upload]);
            }
            if !d.gpu.is_empty() {
                queue(d.gpu);
            }
            c.cpu_slices.extend(d.cpu);
            c.done.extend(d.done);
            c.hashes.extend(d.hashes.into_iter().map(|(piece, hash)| (piece, (hash, origin.0, origin.1))));
        }
        c.open -= 1;
        advance(&mut m.store, handle, r, &inputs, &mut evicted, &mut need_retry);
    });
    drop(evicted);
    if need_retry {
        trim_outside_lock(true);
    }
}

/// Has `hosted`'s host texture made ahead of the drain that records its
/// upload (`Host::mips_send`), which would otherwise make it on the submit
/// thread in the middle of recording its list: tens of microseconds each,
/// thousands at once while the city streams in. Made on one thread of its
/// own ([`Ahead`]), not here: the threads that detile reads are the
/// storage threads, sixteen of them, and all making textures at once they
/// wait on the allocator's lock (`crate::texheap`) about five times as
/// long as one alone.
///
/// Each is given once, and at most [`EARLY_MOST`] wait to be made, or
/// wait for their drain once made early; past that, and if there is no
/// thread, it is left to the drain. One not made yet when the drain needs
/// it is made (or waited for) there, as before. A making early that the
/// host has no memory for is not kept: the drain tries again.
fn made_ahead(hosted: &Arc<Hosted>) {
    if hosted.made().is_some() || hosted.unmade() || !hosted.give_early() {
        return;
    }
    static MAKER: OnceLock<Option<Ahead<Arc<Hosted>>>> = OnceLock::new();
    let maker = MAKER.get_or_init(|| Ahead::start("larp-mips-textures", EARLY_MOST as usize, make_early));
    let given = maker.as_ref().map_or(Given::Stopped, |maker| maker.give(hosted.clone()));
    if given != Given::Queued {
        add(if given == Given::Full { EARLY_FULL } else { EARLY_NO_THREAD }, 1);
        hosted.not_given_early();
    }
}

/// Makes the texture of one given to [`made_ahead`], on its thread.
fn make_early(hosted: Arc<Hosted>) {
    use crate::texevents::MadeEarly;
    // (Given once, the queue held one reference: one no change or op holds
    // any more needs none.)
    if Arc::strong_count(&hosted) <= 1 {
        add(EARLY_UNHELD, 1);
        hosted.early_dealt_with();
        return;
    }
    // (As many, or as many bytes, made early wait for their drain already,
    // or its size is not known: the drain makes this one, as it would
    // with none made early. Only this thread adds to them: what it lets
    // in stays within both.)
    let room = hosted
        .bytes_estimate()
        .is_some_and(|bytes| {
            crate::texevents::early_has_room(bytes, EARLY_MOST, EARLY_BYTES_MOST)
                && crate::cardmem::figures().is_none_or(|f| bytes <= f.target().saturating_sub(f.used))
        });
    if !room {
        let full = crate::texevents::early_undrained().count >= EARLY_MOST;
        add(if full { EARLY_HELD_BACK } else { EARLY_HELD_BYTES }, 1);
        hosted.not_given_early();
        return;
    }
    let made = hosted.make_early();
    add(
        match made {
            MadeEarly::Made => EARLY_MADE,
            MadeEarly::NotMade => EARLY_NOT_MADE,
            MadeEarly::Already => EARLY_ALREADY,
        },
        1,
    );
    hosted.early_dealt_with();
}

/// Textures that wait to be made early, or made early wait for their
/// drain, at most ([`made_ahead`]): bounds what making early puts on the
/// card ahead of the drain. The drive that streamed the city in drained
/// about 56 a frame.
const EARLY_MOST: u64 = 512;

/// Bytes of textures made early and waiting for their drain, at most
/// ([`made_ahead`]): what making early may put on the card ahead of the
/// drain, whatever their sizes (the count above alone would let 256 large
/// ones through). Under 1% of a card of 8 GB.
const EARLY_BYTES_MOST: u64 = 64 << 20;

/// What [`Ahead::give`] did with a thing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Given {
    /// It is done after what was given before it.
    Queued,
    /// As many as the queue holds wait already: not taken.
    Full,
    /// The thread is not running: not taken.
    Stopped,
}

/// Work given from any thread and done on one thread of its own, in the
/// order given, with at most a set number waiting ([`made_ahead`]).
struct Ahead<T> {
    to: std::sync::mpsc::SyncSender<T>,
    name: &'static str,
    /// It was said that the thread stopped.
    stop_said: std::sync::atomic::AtomicBool,
}

impl<T: Send + 'static> Ahead<T> {
    /// The thread, named `name`, doing `work` with each thing given, at
    /// most `most` waiting; `None`, said once, if it could not be started.
    /// A panic in `work` is said once and counted, and the thread goes on
    /// to the next thing.
    fn start(name: &'static str, most: usize, work: impl Fn(T) + Send + 'static) -> Option<Ahead<T>> {
        let (to, from) = std::sync::mpsc::sync_channel::<T>(most);
        let run = move || {
            larp_tracy::thread_name(name);
            let mut panics = 0u64;
            while let Ok(thing) = from.recv() {
                if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(thing))).is_err() {
                    panics += 1;
                    if panics == 1 {
                        tracing::error!("{name}: its work panicked; it goes on with the next (said once; counted)");
                    }
                    add(EARLY_PANICKED, 1);
                }
            }
        };
        match std::thread::Builder::new().name(name.into()).spawn(run) {
            Ok(_) => Some(Ahead { to, name, stop_said: Default::default() }),
            Err(e) => {
                tracing::warn!(error = %e, "{name}: no thread of its own: its work is left undone");
                None
            }
        }
    }

    /// `thing` is done after what was given before it, if it was taken.
    fn give(&self, thing: T) -> Given {
        match self.to.try_send(thing) {
            Ok(()) => Given::Queued,
            Err(std::sync::mpsc::TrySendError::Full(_)) => Given::Full,
            Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {
                if !self.stop_said.swap(true, Relaxed) {
                    let name = self.name;
                    tracing::error!("{name}: its thread stopped: its work is left undone from here on (said once)");
                }
                Given::Stopped
            }
        }
    }
}

/// `D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT`.
const PLACEMENT: u64 = 512;

/// What a buffer's detiling made.
struct Detiled {
    upload: Option<Op>,
    gpu: Vec<Op>,
    /// The upload memory's mapping, from the start of its buffer (the
    /// footprints' offsets are from there): null with no upload.
    base: *const u8,
    /// The pieces detiled, (level, slice).
    done: Vec<(u32, u32)>,
    /// A level the change brings lies partly in the buffer, or none whole.
    misplaced: bool,
    /// Level 0's slices as plain images, for [`cpu_image`].
    cpu: Vec<(u32, Vec<u8>)>,
    /// Asked for ([`kept_check`]): a hash of each piece detiled, (level,
    /// slice).
    hashes: Vec<((u32, u32), u64)>,
}

/// A hash of a piece detiled into upload memory at `data` (its footprint's
/// offset from there): the bytes of its rows, not the rows' padding.
///
/// # Safety
/// `data` holds the footprint.
unsafe fn piece_hash(data: *const u8, f: &D3D12_PLACED_SUBRESOURCE_FOOTPRINT, rows: u32, row_bytes: u64) -> u64 {
    let mut h = blake3::Hasher::new();
    let (rows, pitch) = (rows as usize, f.Footprint.RowPitch as usize);
    for row in 0..f.Footprint.Depth as usize * rows {
        // SAFETY: the caller's.
        h.update(unsafe { std::slice::from_raw_parts(data.add(f.Offset as usize + row * pitch), row_bytes as usize) });
    }
    let bytes = h.finalize();
    u64::from_le_bytes(bytes.as_bytes()[..8].try_into().expect("eight bytes"))
}

/// The console layout of the description `key` shifted to start at level
/// `first`, as the title shifts it (`desc_rewrite_texture_srv_mip_range`
/// 0x144ECC6C6: the width and the height shifted right by `first`, `first`
/// levels fewer).
fn shifted_layout(key: &[u32; 14], first: u32) -> Option<larp_formats::texture::Layout> {
    let mut k = *key;
    let width = ((u64::from(k[5]) << 32) | u64::from(k[4])) >> (first & 0x3F);
    k[4] = width as u32;
    k[5] = (width >> 32) as u32;
    k[6] >>= first & 0x1F;
    let levels = ((k[7] >> 16) as u16).wrapping_sub(first as u16);
    k[7] = (k[7] & 0xFFFF) | (u32::from(levels) << 16);
    crate::resource::placed_layout(&k)
}

/// Where the layout puts level `level` of slice `slice` in the range's
/// image: `[start, end)`.
fn place(layout: &larp_formats::texture::Layout, level: u32, slice: u32) -> (u64, u64) {
    let m = &layout.mips[level as usize];
    let start = u64::from(slice) * layout.slice_size + m.offset;
    let extent = match m.tail {
        Some(_) => layout.alignment,
        None => u64::from(m.pitch) * u64::from(m.rows) * u64::from(layout.desc.element_bytes),
    };
    (start, start + extent)
}

/// The subresource of `hosted` (of `shape`) that holds title level `level`
/// of slice `slice`, if it holds it.
fn subresource(shape: &Shape, hosted: &Hosted, level: u32, slice: u32) -> Option<u32> {
    let (base, held) = shape.levels();
    if level < held.max(base) {
        return None;
    }
    let d = hosted.desc();
    let mips = u32::from(d.MipLevels).max(1);
    let slices = if d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D { 1 } else { u32::from(d.DepthOrArraySize).max(1) };
    (level - base < mips && slice < slices).then_some(slice * mips + level - base)
}

/// The footprint of subresource `sub` of a texture of description `d`, its
/// rows, the bytes of a row with no padding, and its bytes.
fn footprint(d: &D3D12_RESOURCE_DESC, sub: u32) -> Option<(D3D12_PLACED_SUBRESOURCE_FOOTPRINT, u32, u64, u64)> {
    let host = crate::host::host()?;
    let mut footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
    let (mut rows, mut row_bytes, mut bytes) = (0u32, 0u64, 0u64);
    // SAFETY: outputs for one subresource.
    unsafe {
        host.device.GetCopyableFootprints(
            d,
            sub,
            1,
            0,
            Some(&mut footprint),
            Some(&mut rows),
            Some(&mut row_bytes),
            Some(&mut bytes),
        );
    }
    (bytes != u64::MAX && bytes > 0).then_some((footprint, rows, row_bytes, bytes))
}

/// `layout` with the levels `pieces` names of slice `slice` placed where they
/// lie in a buffer that holds the range's image from `offset`, `len` bytes:
/// one slice of the buffer's size, those levels at their offsets in it (the
/// others at 0, never detiled from it). Its detiling of a level reads the
/// level's bytes where the full layout's would read them in the image.
fn relocated(
    layout: &larp_formats::texture::Layout,
    slice: u32,
    offset: u64,
    len: u64,
    pieces: &[(u32, u32)],
    shift: u32,
) -> larp_formats::texture::Layout {
    let mut r = layout.clone();
    r.slices = 1;
    r.slice_size = len;
    r.size = len;
    for (level, m) in r.mips.iter_mut().enumerate() {
        m.offset = if pieces.contains(&(level as u32 + shift, slice)) { place(layout, level as u32, slice).0 - offset } else { 0 };
    }
    r
}

/// Detiles the levels of `new` whose bytes lie whole in a buffer holding the
/// range's image from `offset` (`bytes`) into upload memory, as uploads into
/// `hosted`, of `shape`. A buffer that holds the whole image is detiled by
/// the layout as it is, whatever its kind (a volume's one level set, read
/// whole). A buffer that holds a part of it is cut by the levels' places,
/// for which the layout's slices must be the title's: one after the other,
/// every level of a slice in it (not 3D, thick or several samples).
///
/// `image`: the layout the range's bytes are in and the title level its
/// level 0 is, where that is not the texture's own ([`Range::shifted`]).
/// The bytes detiled are counted in `count`. With `hashes`, each piece
/// detiled is hashed ([`Detiled::hashes`]).
#[allow(clippy::too_many_arguments)]
fn detile(
    shape: &Shape,
    hosted: &Arc<Hosted>,
    new: (u32, u32),
    offset: u64,
    bytes: &[u8],
    cpu: bool,
    image: Option<&(larp_formats::texture::Layout, u32)>,
    count: usize,
    hashes: bool,
    gpu: bool,
) -> Detiled {
    let _zone = larp_tracy::zone!("mips: detile a read");
    let mut d = Detiled {
        upload: None,
        gpu: Vec::new(),
        base: std::ptr::null(),
        done: Vec::new(),
        misplaced: false,
        cpu: Vec::new(),
        hashes: Vec::new(),
    };
    let (layout, shift) = match image {
        Some((layout, shift)) => (layout, *shift),
        None => (shape.layout(), 0),
    };
    let three_d = layout.desc.dimension == larp_formats::texture::Dimension::Tex3d;
    let len = bytes.len() as u64;
    let end = offset + len;
    let whole = offset == 0 && len >= layout.size;
    if !whole && (layout.thick || three_d || layout.desc.samples != 1) {
        d.misplaced = true;
        return d;
    }
    let slices = if three_d { 1 } else { layout.slices };
    let mut pieces = Vec::new();
    for level in new.0.max(shift)..new.1.min(layout.desc.mips + shift) {
        for slice in 0..slices {
            if whole {
                pieces.push((level, slice));
                continue;
            }
            let (a, b) = place(layout, level - shift, slice);
            if a >= offset && b <= end {
                pieces.push((level, slice));
            } else if a < end && b > offset {
                d.misplaced = true;
            }
        }
    }
    if pieces.is_empty() {
        d.misplaced = true;
        return d;
    }
    // Each piece's footprint in the upload memory, from its start.
    let mut parts = Vec::with_capacity(pieces.len());
    let mut total = 0u64;
    for &(level, slice) in &pieces {
        let Some(sub) = subresource(shape, hosted, level, slice) else {
            d.misplaced = true;
            continue;
        };
        let Some((mut f, rows, row_bytes, n)) = footprint(hosted.desc(), sub) else {
            d.misplaced = true;
            continue;
        };
        total = total.next_multiple_of(PLACEMENT);
        f.Offset = total;
        total += n;
        parts.push((level, slice, sub, f, rows, row_bytes, n));
    }
    if parts.is_empty() {
        return d;
    }
    // Loaded textures retain CPU pointers into their upload buffer. Streamed
    // changes need those pointers only for CPU reads or kept-texture hashes.
    let mut cpu_parts = Vec::new();
    for (level, slice, sub, f, rows, row_bytes, n) in parts {
        let source = (|| {
            if !gpu || cpu || hashes {
                return None;
            }
            let m = &layout.mips[(level - shift) as usize];
            if rows != m.height
                || row_bytes != u64::from(m.width) * u64::from(layout.desc.element_bytes)
                || f.Footprint.Depth != 1
            {
                return None;
            }
            let (start, end) = place(layout, level - shift, slice);
            let start = usize::try_from(start.checked_sub(offset)?).ok()?;
            let end = usize::try_from(end.checked_sub(offset)?).ok()?;
            let source = bytes.get(start..end)?;
            crate::detile_gpu::prepare(layout, level - shift, source, f, n)
        })();
        if let Some(prepared) = source {
            d.done.push((level, slice));
            add(count, u64::from(f.Footprint.RowPitch) * u64::from(rows) * u64::from(f.Footprint.Depth));
            d.gpu.push(Op::GpuUpload { into: hosted.clone(), subresource: sub, prepared });
        } else {
            cpu_parts.push((level, slice, sub, f, rows, row_bytes, n));
        }
    }
    if cpu_parts.is_empty() {
        if !d.gpu.is_empty() && !crate::host::planned_mip_recording_enabled() {
            let _ = hosted.texture(crate::texevents::Maker::Thread);
        }
        return d;
    }
    total = 0;
    for p in &mut cpu_parts {
        total = total.next_multiple_of(PLACEMENT);
        p.3.Offset = total;
        total += p.6;
    }
    let Some((buffer, at, data)) = crate::texevents::upload_memory(total) else {
        add(NO_UPLOAD, 1);
        return d;
    };
    let mut copies = Vec::with_capacity(cpu_parts.len());
    // Reuse per-slice scratch vectors for the whole read.
    let mut these = Vec::new();
    let mut detile_parts = Vec::new();
    let slices: BTreeSet<u32> = cpu_parts.iter().map(|p| p.1).collect();

    for slice in slices {
        // (The title's slice in the layout as it is; the one slice of a
        // relocated one.)
        // Whole reads already use the full layout. Borrow it instead of
        // cloning its mip metadata once per array/cube slice.
        let relocated_layout;
        let (r, in_layout) = if whole {
            (layout, slice)
        } else {
            relocated_layout = relocated(layout, slice, offset, len, &pieces, shift);
            (&relocated_layout, 0)
        };
        these.clear();
        these.extend(cpu_parts.iter().filter(|p| p.1 == slice));
        detile_parts.clear();
        detile_parts.extend(these.iter().map(|&&(mip, _, _, footprint, rows, _, _)| {
            crate::texture::Part { mip: mip - shift, slice: in_layout, footprint, rows }
        }));
        if !crate::texture::detile_into(r, bytes, data, &detile_parts) {
            add(NOT_DETILED, 1);
            continue;
        }
        for &&(level, slice, sub, f, rows, row_bytes, _) in &these {
            d.done.push((level, slice));
            if hashes {
                // SAFETY: the upload memory holds the footprint, written by
                // the detiling just now.
                d.hashes.push(((level, slice), unsafe { piece_hash(data, &f, rows, row_bytes) }));
            }
            add(count, u64::from(f.Footprint.RowPitch) * u64::from(rows) * u64::from(f.Footprint.Depth));
            let mut f = f;
            f.Offset += at;
            copies.push((sub, f));
        }
        // The title's CPU reads level 0: a plain image of it, tight rows.
        if cpu && these.iter().any(|p| p.0 == 0) {
            let m = &layout.mips[0];
            let row_bytes = m.width as usize * layout.desc.element_bytes as usize;
            let mut image = vec![0u8; row_bytes * m.height as usize];
            let slice_bytes = image.len();
            if r.detile(bytes, 0, in_layout, &mut image, row_bytes, slice_bytes).is_ok() {
                d.cpu.push((slice, image));
            }
        }
    }
    if !copies.is_empty() {
        // Pre-create the host D3D12 placed texture on this background
        // streaming/detile thread (unlocked) so `Host::mips_send` on the GPU
        // submit thread never stalls on `CreatePlacedResource` / `CreateHeap`.
        if !gpu || !crate::host::planned_mip_recording_enabled() {
            let _ = hosted.texture(crate::texevents::Maker::Thread);
        }
        d.upload = Some(Op::Upload { into: hosted.clone(), buffer, copies });
        d.base = data.wrapping_sub(at as usize).cast_const();
    }
    d
}

/// The plain image of level 0 of `shape`, once each of its slices was detiled.
fn cpu_image_of(slices: BTreeMap<u32, Vec<u8>>, shape: &Shape) -> Option<CpuImage> {
    let layout = shape.layout();
    if (slices.len() as u32) < layout.slices {
        return None;
    }
    let m = layout.mips.first()?;
    let bytes: Vec<u8> = slices.into_values().flatten().collect();
    Some(CpuImage {
        bytes: bytes.into(),
        width: layout.desc.width,
        height: layout.desc.height,
        depth: layout.slices,
        row_bytes: m.width * layout.desc.element_bytes,
        rows: m.height,
    })
}

/// Resolves `r`'s changes whose reads have retired, oldest first.
fn advance(
    store: &mut Store,
    handle: u64,
    r: &mut Record,
    inputs: &TrimInputs,
    evicted: &mut Vec<Stored>,
    need_retry: &mut bool,
) {
    while r.changes.front().is_some_and(|c| c.issued && c.open == 0) {
        let Some(c) = r.changes.pop_front() else { break };
        complete(store, handle, r, c, inputs, evicted, need_retry);
    }
}

/// Publishes `c` once its own uploads and inherited copies cover every
/// required piece. The drain makes the slots again after those copies.
/// The prior texture loses its handle at the exchange ([`Store::release`]).
/// A change found in the store already has all its pieces (module comment,
/// "Kept textures": the order).
fn complete(
    store: &mut Store,
    handle: u64,
    r: &mut Record,
    c: Change,
    inputs: &TrimInputs,
    evicted: &mut Vec<Stored>,
    need_retry: &mut bool,
) {
    // With `LARP_KEEP_LAST_COMPLETE` (#403) a change that cannot be whole
    // is not published: the handle keeps its last complete texture, and the
    // next change asks again for what this one failed to bring
    // ([`set_levels`]). Without it, a change publishes with what it has, and
    // its texture enters the store only if whole (as before #403).
    let keep = keep_last_complete();
    if c.read_failed {
        return;
    }
    let (Some(shape), Some(hosted)) = (c.shape, c.hosted) else { return };
    if c.found {
        let Some(name) = c.name else { return };
        // The texture it shows already: the change's hold is let go.
        if r.shown.as_ref().is_some_and(|(_, _, h)| Arc::ptr_eq(h, &hosted)) {
            *need_retry |= store.release(name, &hosted, inputs, evicted);
            return;
        }
        exchange(handle, r, c.first, shape.clone(), hosted.clone(), Vec::new());
        if let (Some(old_name), Some((_, _, old))) = (r.shown_name, &r.shown) {
            *need_retry |= store.release(old_name, old, inputs, evicted);
        }
        r.shown = Some((c.first, shape, hosted));
        (r.shown_name, r.shown_whole, r.shown_hashes) = (Some(name), true, c.found_hashes);
        return;
    }
    let layout = shape.layout();
    if keep && c.first >= layout.desc.mips {
        premise(PLACE, || format!("handle {handle:#x}: first level {} is outside its texture", c.first));
        return;
    }
    let slices = if layout.desc.dimension == larp_formats::texture::Dimension::Tex3d { 1 } else { layout.slices };
    let missing = (c.new.0..c.new.1.min(layout.desc.mips))
        .flat_map(|level| (0..slices).map(move |slice| (level, slice)))
        .filter(|p| !c.done.contains(p))
        .count();
    if missing > 0 {
        premise(PLACE, || {
            format!(
                "handle {handle:#x}: {missing} of the (level, slice) pieces of levels {}..{} it brings were in no read \
                 whole: not uploaded",
                c.new.0, c.new.1
            )
        });
        if keep {
            return;
        }
    }
    // The levels it holds already, with nothing brought: no change.
    if c.new.0 == c.new.1 && r.shown.as_ref().is_some_and(|(first, ..)| *first == c.first) {
        return;
    }
    // Whether it will hold every piece of its levels, and their hashes. With
    // `keep`, every inherited piece is checked before any copy is queued.
    let mut whole = missing == 0;
    let mut hashes = c.hashes;
    let mut ops = Vec::new();
    let mut copied_bytes = 0;
    let kept: Vec<u32> = (c.first..layout.desc.mips).filter(|l| !(c.new.0..c.new.1).contains(l)).collect();
    if !kept.is_empty() {
        match &r.shown {
            Some((_, old_shape, old)) => {
                whole &= r.shown_whole;
                let mut subresources = Vec::new();
                let mut lacking = 0;
                for &level in &kept {
                    for slice in 0..slices {
                        match (subresource(old_shape, old, level, slice), subresource(&shape, &hosted, level, slice)) {
                            (Some(from), Some(to)) => {
                                subresources.push((from, to));
                                copied_bytes += footprint(hosted.desc(), to).map_or(0, |f| f.3);
                                if let Some(&h) = r.shown_hashes.as_ref().and_then(|h| h.get(&(level, slice))) {
                                    hashes.insert((level, slice), h);
                                }
                            }
                            _ => lacking += 1,
                        }
                    }
                }
                if lacking > 0 {
                    whole = false;
                    premise(PLACE, || format!("handle {handle:#x}: {lacking} pieces of the levels it keeps are not in its texture"));
                    if keep {
                        return;
                    }
                }
                add(CARD_COPIES, subresources.len() as u64);
                add(CARD_BYTES, copied_bytes);
                if !subresources.is_empty() {
                    ops.push(Op::Copy { from: old.clone(), into: hosted.clone(), subresources });
                }
            }
            None => {
                whole = false;
                premise(PLACE, || {
                    format!("handle {handle:#x} keeps levels {kept:?} it never held (its first change brought none): not uploaded")
                });
                if keep {
                    return;
                }
            }
        }
    }
    // (#403 merged with #2694/#3092: a texture the host could not make is
    // not published; one not made yet is made off this storage thread, by
    // the early maker or at the drain, not forced here.)
    if keep && hosted.unmade() {
        premise(PLACE, || format!("handle {handle:#x}: the host had no memory for its new texture: the last stays shown"));
        return;
    }
    exchange(handle, r, c.first, shape.clone(), hosted.clone(), ops);
    let hashes = kept_check().then(|| Arc::new(hashes));
    let indexed = match c.name {
        Some(name) if whole => store.enter(name, r.key, &hosted, hashes.clone(), r.range.slot, evicted).then_some(name),
        _ => None,
    };
    if let (Some(old_name), Some((_, _, old))) = (r.shown_name, &r.shown) {
        *need_retry |= store.release(old_name, old, inputs, evicted);
    }
    if r.range.cpu_read && r.cpu_image.is_none() {
        r.cpu_image = cpu_image_of(c.cpu_slices, &shape);
    }
    r.shown = Some((c.first, shape, hosted));
    (r.shown_name, r.shown_whole, r.shown_hashes) = (indexed, whole, hashes);
}

/// `hosted` (of `shape`, from title level `first`) is `handle`'s texture
/// from now on, after `ops`: the registry's entry and the ops under the
/// queue's lock, so a drain takes both or neither (its making of the
/// handle's slots finds the new entry). An unsent texture waits until the
/// drain that takes these ops has sent them (`crate::texevents::handle_shows`,
/// `handle_sent`): the registry has the waiting entry before the ops are queued.
fn exchange(handle: u64, r: &Record, first: u32, shape: Arc<Shape>, hosted: Arc<Hosted>, mut ops: Vec<Op>) {
    ops.push(Op::Shows { handle, hosted: hosted.clone() });
    add(EXCHANGED, 1);
    let mut queued = OPS.lock().unwrap_or_else(|e| e.into_inner());
    crate::texevents::handle_shows(handle, r.key, first, shape, hosted);
    queued.extend(ops);
    if !queued.is_empty() {
        queued_now();
    }
}

/// A plain image of a texture's level ([`cpu_image`]: level 0;
/// [`level_image`]: the level asked for): tight rows (of blocks for a
/// block-compressed format), slices in order.
#[derive(Clone, Debug)]
pub struct CpuImage {
    pub bytes: std::sync::Arc<[u8]>,
    /// The level's width and height in texels, and its depth (a volume's)
    /// or slices.
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    /// The bytes of one row (of blocks) in `bytes`, and the rows of a slice.
    pub row_bytes: u32,
    pub rows: u32,
}

/// The plain image of level 0 kept for a handle handed out with
/// [`Range::cpu_read`]; none while level 0 has not been detiled for it.
pub fn cpu_image(handle: u64) -> Option<CpuImage> {
    with_mips(|m| match mip_record(m, handle) {
        Ok(r) => r.cpu_image.clone(),
        Err(kind) => {
            premise(kind, || format!("cpu_image({handle:#x})"));
            None
        }
    })
}

// ---------------------------------------------------------------------------
// Kept textures (module comment).

/// Frames after a drop when its bytes are taken to be free space of the
/// heaps by the allocator's own count: the slots that showed the texture keep it for up to
/// `crate::texevents`' two frames of linger, and its memory goes when the
/// submissions running at the drop have finished (`crate::host::retire`).
const GOING_FRAMES: u64 = 3;

/// A texture of the store.
struct Stored {
    hosted: Arc<Hosted>,
    /// The description it is of: a name found with another is not taken.
    key: [u32; 14],
    /// The handles that show it and the open changes that took it; none:
    /// kept, at `since` in [`Store::kept`], of `bytes`.
    users: u32,
    since: u64,
    /// When it was last kept ([`clock_ms`], for `cause`).
    kept_ms: u64,
    bytes: u64,
    /// With [`kept_check`]: its pieces' hashes.
    hashes: Option<Arc<Hashes>>,
    slot: Option<TitleSlot>,
}

static KEPT_NONEMPTY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// The kept textures' bytes at the store's last look (`Store::sync_flags`),
/// read with no lock by the texture pressure (`crate::cardmem`).
static KEPT_SEEN: AtomicU64 = AtomicU64::new(0);

/// The kept textures' bytes at the store's last look, with no lock.
pub(crate) fn kept_bytes_seen() -> u64 {
    KEPT_SEEN.load(Relaxed)
}
static LAST_TRIM_FRAME: AtomicU64 = AtomicU64::new(u64::MAX);

#[derive(Clone, Copy)]
struct TrimInputs {
    frame: u64,
    finished: u64,
    started: u64,
    figures: Option<Option<crate::cardmem::Figures>>,
    texheap: Option<[u64; 2]>,
}

impl TrimInputs {
    /// Gathers card-memory and texheap figures outside `MIPS.lock()`.
    fn gather(force: bool) -> Self {
        let frame = crate::frame::current();
        let finished = crate::host::finished();
        let started = crate::host::started();
        let (figures, texheap) = if force || (KEPT_NONEMPTY.load(Relaxed) && LAST_TRIM_FRAME.load(Relaxed) != frame) {
            let figures = crate::cardmem::figures();
            let texheap = if figures.is_some_and(|f| f.used.saturating_add(f.reserve()) > f.target()) {
                crate::texheap::bytes()
            } else {
                None
            };
            (Some(figures), texheap)
        } else {
            (None, None)
        };
        TrimInputs { frame, finished, started, figures, texheap }
    }
}

/// How many of the last dropped names [`Dropped`] remembers.
const DROPPED_REMEMBERED: usize = 1 << 17;

/// The names of the last [`DROPPED_REMEMBERED`] kept textures dropped, to
/// distinguish textures re-created after eviction (`crate::cardmem::MADE_AGAIN`).
#[derive(Default)]
struct Dropped {
    /// By name, its number and when it had been kept ([`clock_ms`]).
    at: HashMap<Name, (u64, u64)>,
    order: VecDeque<(u64, Name)>,
    count: u64,
}

impl Dropped {
    fn push(&mut self, name: Name, kept_ms: u64) {
        self.count += 1;
        self.at.insert(name, (self.count, kept_ms));
        self.order.push_back((self.count, name));
        while self.order.len() > DROPPED_REMEMBERED {
            let Some((count, old)) = self.order.pop_front() else { break };
            if self.at.get(&old).is_some_and(|&(c, _)| c == count) {
                self.at.remove(&old);
            }
        }
    }

    /// When `name` had been kept, if it is remembered (once).
    fn take(&mut self, name: Name) -> Option<u64> {
        self.at.remove(&name).map(|(_, kept_ms)| kept_ms)
    }
}

/// Every complete mip texture on the card by its name (module comment,
/// "Kept textures"). Under the handles' lock.
#[derive(Default)]
struct Store {
    by_name: HashMap<Name, Stored>,
    /// The kept side, least recently kept first: by when, the name.
    kept: BTreeMap<u64, Name>,
    tick: u64,
    kept_bytes: u64,
    /// Bytes dropped that the system may count still: submissions started
    /// and the frame at the drop, the bytes.
    going: VecDeque<(u64, u64, u64)>,
    /// The frame of the last look at the card's memory ([`Store::trim`]).
    looked: Option<u64>,
    /// The kept-side ceiling at that look (zero without a budget).
    limit: u64,
    /// The names dropped last ([`Dropped`]).
    dropped: Dropped,
    /// What each content was last asked for at (`cause`), for the counts.
    seen: HashMap<(u32, u32), cause::Seen>,
}

impl Store {
    fn sync_flags(&self) {
        KEPT_NONEMPTY.store(!self.kept.is_empty(), Relaxed);
        KEPT_SEEN.store(self.kept_bytes, Relaxed);
    }

    /// The texture of `name` for a change of a handle of description `key`
    /// (texinfo `texinfo`, for the premise), now one of its users, with its
    /// hashes; none: not on the card (counted).
    fn find(&mut self, name: Name, key: &[u32; 14], texinfo: usize, way: cause::Way) -> Option<(Arc<Hosted>, Option<Arc<Hashes>>)> {
        let Some(s) = self.by_name.get_mut(&name) else {
            keptorder::asked(name, false, 0);
            add(NOT_FOUND, 1);
            crate::cardmem::add(crate::cardmem::NOT_FOUND, 1);
            let kept_ms = self.dropped.take(name);
            if kept_ms.is_some() {
                crate::cardmem::add(crate::cardmem::MADE_AGAIN, 1);
            }
            cause::made(way, kept_ms.map(|ms| clock_ms().saturating_sub(ms)));
            return None;
        };
        if s.key != *key {
            let other = s.key;
            premise(KEPT_OTHER_DESC, || {
                format!("{name:?} (texinfo {texinfo:#x}) asked for with description {key:x?}; the store's is of {other:x?}")
            });
            cause::made(way, None);
            keptorder::asked(name, false, 0);
            add(NOT_FOUND, 1);
            crate::cardmem::add(crate::cardmem::NOT_FOUND, 1);
            return None;
        }
        if s.hosted.unmade() {
            cause::made(way, None);
            keptorder::asked(name, false, 0);
            add(NOT_FOUND, 1);
            crate::cardmem::add(crate::cardmem::NOT_FOUND, 1);
            return None;
        }
        let sync = s.users == 0;
        if s.users == 0 {
            self.kept.remove(&s.since);
            self.kept_bytes = self.kept_bytes.saturating_sub(s.bytes);
            keptorder::asked(name, true, s.bytes);
            cause::kept(way, clock_ms().saturating_sub(s.kept_ms));
            add(FROM_KEPT, 1);
            crate::cardmem::add(crate::cardmem::KEPT_FOUND, 1);
        } else {
            cause::shown(way);
            add(FROM_SHOWN, 1);
        }
        s.users += 1;
        let found = (s.hosted.clone(), s.hashes.clone());
        if sync {
            self.sync_flags();
        }
        Some(found)
    }

    /// `hosted`, a complete texture of `name` that a handle shows from now
    /// on, made by a change that was not found: the store's, with that
    /// handle its user, unless a texture of the name has users already (it
    /// was read again while another was on its way: shown, not indexed). A
    /// kept one of the name is dropped for it (into `evicted`).
    fn enter(
        &mut self,
        name: Name,
        key: [u32; 14],
        hosted: &Arc<Hosted>,
        hashes: Option<Arc<Hashes>>,
        slot: Option<TitleSlot>,
        evicted: &mut Vec<Stored>,
    ) -> bool {
        if let Some(s) = self.by_name.get(&name) {
            if s.users > 0 {
                add(NOT_INDEXED, 1);
                return false;
            }
            self.kept.remove(&s.since);
            self.kept_bytes = self.kept_bytes.saturating_sub(s.bytes);
            keptorder::gone(name);
            self.sync_flags();
            add(SUPERSEDED, 1);
        }
        if let Some(prev) =
            self.by_name.insert(name, Stored { hosted: hosted.clone(), key, users: 1, since: 0, kept_ms: 0, bytes: 0, hashes, slot })
        {
            evicted.push(prev);
        }
        true
    }

    /// One user of `name`'s texture `hosted` lets it go (a handle released,
    /// another texture shown in its place, a found change discarded). With
    /// none left it is kept, if the host made it; else it leaves the store.
    fn release(
        &mut self,
        name: Name,
        hosted: &Arc<Hosted>,
        inputs: &TrimInputs,
        evicted: &mut Vec<Stored>,
    ) -> bool {
        let Some(s) = self.by_name.get_mut(&name).filter(|s| Arc::ptr_eq(&s.hosted, hosted)) else { return false };
        s.users = s.users.saturating_sub(1);
        if s.users > 0 {
            return false;
        }
        let Some(bytes) = s.hosted.bytes() else {
            if let Some(removed) = self.by_name.remove(&name) {
                evicted.push(removed);
            }
            return false;
        };
        self.tick += 1;
        (s.since, s.kept_ms, s.bytes) = (self.tick, clock_ms(), bytes);
        self.kept.insert(self.tick, name);
        self.kept_bytes += bytes;
        keptorder::kept(name, bytes, s.slot, self.kept_bytes);
        self.sync_flags();
        add(KEPT_ENTERED, 1);
        self.trim(inputs, evicted)
    }

    /// Drops kept textures, least recently kept first, until the host
    /// textures' heaps have the free space the card's budget asks for
    /// (module comment, "The limit"; the bytes dropped whose textures may
    /// not have gone yet count as free). With no budget reported, nothing
    /// is kept. The card is queried once a frame outside `MIPS.lock()`.
    /// Evicted entries are collected into `evicted` so their drops happen
    /// after `MIPS.lock()` is released. Returns `true` if a per-frame query
    /// was skipped before lock acquisition and must be retried.
    fn trim(&mut self, inputs: &TrimInputs, evicted: &mut Vec<Stored>) -> bool {
        if self.kept.is_empty() {
            self.sync_flags();
            return false;
        }
        if self.looked == Some(inputs.frame) {
            // Mid-frame hysteresis (4 MiB): avoid running an O(N) keptorder scan
            // under MIPS.lock() on every tiny mip release when kept_bytes hovers
            // at `self.limit`, while keeping each burst small enough to stay well
            // inside `keptorder::SCAN_MAX` (64).
            // Once per frame we still trim back down to exact `self.limit`.
            const MIDFRAME_HYSTERESIS: u64 = 4 << 20;
            if self.limit == 0 || self.kept_bytes > self.limit.saturating_add(MIDFRAME_HYSTERESIS) {
                self.trim_to_limit(inputs.frame, inputs.started, evicted);
            }
            self.sync_flags();
            return false;
        }
        let Some(figures) = inputs.figures else {
            self.trim_to_limit(inputs.frame, inputs.started, evicted);
            self.sync_flags();
            return !self.kept.is_empty();
        };
        self.looked = Some(inputs.frame);
        LAST_TRIM_FRAME.store(inputs.frame, Relaxed);
        self.going
            .retain(|&(started, at, _)| inputs.finished < started || inputs.frame < at + GOING_FRAMES);
        let Some(f) = figures else {
            premise(KEPT_NO_BUDGET, || {
                "the system reports no budget for the card's memory: nothing is kept, or up to LARP_KEPT_MIPS_MB if set"
                    .into()
            });
            self.limit = kept_limit(None, kept_cap());
            self.trim_to_limit(inputs.frame, inputs.started, evicted);
            self.sync_flags();
            return false;
        };
        let going: u64 = self.going.iter().map(|g| g.2).sum();
        // Asked only near the target ([`TrimInputs::gather`]); under that the
        // free space would only raise a ceiling nothing presses on.
        let free = inputs.texheap.map_or(0, |[heaps, taken]| heaps.saturating_sub(taken)) + going;
        self.limit =
            kept_ceiling(ceiling_fixed(), f.target(), f.used, f.reserve(), self.kept_bytes, free, kept_cap());
        self.trim_to_limit(inputs.frame, inputs.started, evicted);
        if should_drain_kept_on_overbudget(crate::cardmem::overbudget_reclaim_enabled(), f) {
            self.drain_all_kept(inputs.frame, inputs.started, evicted);
            self.sync_flags();
            return false;
        }
        if !ceiling_fixed() && kept_cap().is_none() && f.used.saturating_add(f.reserve()) > f.target() {
            self.drop_stale(clock_ms(), inputs.frame, inputs.started, evicted);
        }
        let asked = f.trim_asked(crate::cardmem::trim_capped());
        if asked == 0 {
            self.sync_flags();
            return false;
        }
        let Some([heaps, taken]) = inputs.texheap else {
            self.sync_flags();
            return false;
        };
        let free = heaps.saturating_sub(taken) + going;
        // WDDM over-budget safety valve: only hold the v2 kept-mip floor while
        // within budget (`used <= budget`); past budget shed cache uncapped.
        let v2 = crate::cardmem::trim_v2() && !crate::cardmem::is_over_budget(f);
        let floor = trim_floor(asked, f.reserve(), self.limit);
        let (goal, in_reach) = trim_goal(free, self.kept_bytes, asked, floor, v2);
        if !in_reach {
            crate::cardmem::add(crate::cardmem::OUT_OF_REACH, 1);
        }
        let need = goal.saturating_sub(free);
        let (freed, _) = self.drop_for(need, inputs.frame, inputs.started, evicted);
        if freed < need {
            crate::cardmem::add(crate::cardmem::TRIM_SHORT, 1);
        }
        self.sync_flags();
        false
    }

    /// Near the target, kept textures nobody asked for in [`STALE_MS`] go,
    /// oldest first, [`STALE_A_LOOK`] bytes a look at most.
    ///
    /// In the 1.3.49 drive the kept side stood at 1.0-1.47 GB with the use up
    /// to 304 MB over the target, and of what was asked for again some nine in
    /// ten had been let go under 20 s before: the older part held card memory
    /// for a tenth of the finds. The ceiling alone does not see it (the heaps'
    /// free space counts as room). After funk-larp's age trim (b4447b1c),
    /// with one age, taken from that drive.
    fn drop_stale(&mut self, now_ms: u64, frame: u64, started: u64, evicted: &mut Vec<Stored>) -> u64 {
        let mut dropped = 0;
        while dropped < STALE_A_LOOK {
            let Some((&since, name)) = self.kept.first_key_value() else { break };
            if self.by_name.get(name).is_some_and(|s| now_ms.saturating_sub(s.kept_ms) < STALE_MS) {
                break;
            }
            let Some(bytes) = self.drop_at(since, frame, started, None, evicted) else { break };
            dropped += bytes;
        }
        dropped
    }

    fn drain_all_kept(&mut self, frame: u64, started: u64, evicted: &mut Vec<Stored>) -> u64 {
        let mut dropped = 0u64;
        while let Some(bytes) = self.drop_oldest(frame, started, evicted) {
            dropped += bytes;
        }
        keptorder::drained();
        self.sync_flags();
        dropped
    }

    fn trim_to_limit(&mut self, frame: u64, started: u64, evicted: &mut Vec<Stored>) {
        self.drop_for(self.kept_bytes.saturating_sub(self.limit), frame, started, evicted);
    }

    /// Drops kept textures until `need` bytes went or nothing is kept: in
    /// the title's order with `LARP_KEPT_ORDER=1` and its signals
    /// ([`keptorder`]), else (and past the order's scan) least recently
    /// kept first. The bytes and textures dropped.
    fn drop_for(&mut self, need: u64, frame: u64, started: u64, evicted: &mut Vec<Stored>) -> (u64, u64) {
        if need == 0 { return (0, 0); }
        let from = keptorder::begin();
        let (mut freed, mut n, mut ordered, mut fell_back, mut requested) = (0u64, 0u64, 0u64, 0u64, 0u64);
        if let Some(base) = keptorder::use_base() {
            let by_name = &self.by_name;
            let order = keptorder::victims(
                base,
                self.kept.iter().filter_map(|(&since, &name)| by_name.get(&name).map(|s| (since, s.bytes, s.slot, name))),
                need,
            );
            for (tier, since) in order {
                if freed >= need {
                    break;
                }
                let Some(bytes) = self.drop_at(since, frame, started, Some(tier), evicted) else { continue };
                freed += bytes;
                n += 1;
                ordered += 1;
                requested += u64::from(tier == keptorder::REQUESTED);
            }
        }
        while freed < need {
            let Some(bytes) = self.drop_oldest(frame, started, evicted) else { break };
            freed += bytes;
            n += 1;
            fell_back += u64::from(ordered > 0);
        }
        keptorder::decided(from, n, ordered, fell_back, requested, self.kept_bytes);
        (freed, n)
    }

    /// The least recently kept texture leaves the store (counted): its
    /// bytes, none with nothing kept.
    fn drop_oldest(&mut self, frame: u64, started: u64, evicted: &mut Vec<Stored>) -> Option<u64> {
        let (&since, _) = self.kept.first_key_value()?;
        self.drop_at(since, frame, started, None, evicted)
    }

    /// The kept texture kept at `since` leaves the store (counted): its
    /// bytes, none with no such texture. `tier`: the one the title's order
    /// gave it, for the report.
    fn drop_at(
        &mut self,
        since: u64,
        frame: u64,
        started: u64,
        tier: Option<u8>,
        evicted: &mut Vec<Stored>,
    ) -> Option<u64> {
        let name = self.kept.remove(&since)?;
        let s = self.by_name.remove(&name)?;
        let bytes = s.bytes;
        self.kept_bytes = self.kept_bytes.saturating_sub(bytes);
        self.dropped.push(name, s.kept_ms);
        self.going.push_back((started, frame, bytes));
        add(DROPPED, 1);
        add(DROPPED_BYTES, bytes);
        crate::cardmem::add(crate::cardmem::KEPT_DROPPED, 1);
        crate::cardmem::add(crate::cardmem::KEPT_DROPPED_BYTES, bytes);
        keptorder::dropped(name, bytes, s.slot, tier);
        evicted.push(s);
        Some(bytes)
    }
}

/// How long a kept texture stays with nobody asking for it once the use is
/// near the target ([`Store::drop_stale`]).
const STALE_MS: u64 = 30_000;
/// The most stale bytes that go at a look (one a frame).
const STALE_A_LOOK: u64 = 8 << 20;

/// The free space the trim drops kept textures to (`Store::trim`), with
/// `free` the heaps' free space, `kept` the kept textures' bytes, `asked` the
/// trim's ask and `floor` its floor ([`trim_floor`]); and whether the ask is
/// in reach (`free + kept >= asked`).
fn trim_goal(free: u64, kept: u64, asked: u64, floor: u64, v2: bool) -> (u64, bool) {
    let in_reach = free.saturating_add(kept) >= asked;
    if in_reach || !v2 { (asked, in_reach) } else { (floor.min(asked), false) }
}

/// The trim's floor for an ask of `asked` with the budget's `reserve` and the
/// kept textures' `limit` ([`trim_goal`]): at least one heap (`texheap::BLOCK`),
/// at most `asked`.
fn trim_floor(asked: u64, reserve: u64, limit: u64) -> u64 {
    asked.min(reserve).saturating_sub(limit).max(crate::texheap::BLOCK).min(asked)
}

/// The trim's floor at `f` (for `crate::cardmem::line`).
pub(crate) fn trim_floor_now(f: &crate::cardmem::Figures) -> u64 {
    let asked = f.trim_asked(crate::cardmem::trim_capped());
    trim_floor(asked, f.reserve(), kept_limit(Some(f.target()), kept_cap()))
}

/// An explicit launch limit takes precedence over the target-based ceiling,
/// with a budget for the card's memory (`target`) or without one (then
/// nothing is kept unless the limit asks for it).
/// The kept side's ceiling at a look: which of the two is asked for
/// (`LARP_KEPT_CEILING`, [`ceiling_fixed`]). An explicit `LARP_KEPT_MIPS_MB`
/// wins over both.
fn kept_ceiling(fixed: bool, target: u64, used: u64, reserve: u64, kept: u64, free: u64, cap: Option<u64>) -> u64 {
    if let Some(cap) = cap {
        return cap;
    }
    if fixed { kept_limit_for_headroom(target, used, None) } else { kept_limit_in_budget(target, used, reserve, kept, free) }
}

/// `LARP_KEPT_CEILING=fixed`: the ceiling of 1.3.47 and before
/// ([`kept_limit_for_headroom`]) in place of the budget's
/// ([`kept_limit_in_budget`]).
fn ceiling_fixed() -> bool {
    static FIXED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *FIXED.get_or_init(|| {
        let fixed = parse_ceiling_fixed(std::env::var("LARP_KEPT_CEILING").ok().as_deref());
        tracing::info!(fixed, "kept mip levels: the ceiling (LARP_KEPT_CEILING: budget, what the card's target leaves; fixed, as 1.3.47)");
        fixed
    })
}

fn parse_ceiling_fixed(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.trim().eq_ignore_ascii_case("fixed"))
}

/// The kept side as a cache of the budget: what the target leaves once
/// everything that is not cache, and the reserve, are taken from it. `used`
/// counts the kept textures and the heaps' `free` space, which are not
/// others' use, so both are added back. At most a quarter of the target.
///
/// Microsoft's residency guidance and NVIDIA's ("Advanced API Performance:
/// Memory and Resources") both have a cache sized by what the budget leaves
/// and given back as other use grows. 1.3.48 meant this and did not do it:
/// its room was `target - reserve - used` held at zero, so with the use past
/// `target - reserve` the ceiling was whatever was kept, never less, and the
/// 4 MiB of mid-frame slack ([`Store::trim`]) raised it from frame to frame.
/// In the 1.3.48 drive the kept side stood at 1.0-1.36 GB with the use 250-320
/// MB under the target (the reserve is 327 MB), and what other pools then took
/// put the use over it. Here the ceiling falls by what the others take.
fn kept_limit_in_budget(target: u64, used: u64, reserve: u64, kept: u64, free: u64) -> u64 {
    let others = used.saturating_sub(kept).saturating_sub(free);
    target.saturating_sub(reserve).saturating_sub(others).min(target / 4)
}

/// Adaptive headroom-aware kept-mip ceiling: expands smoothly up to 768 MiB
/// when local VRAM sits comfortably below `target` (eliminating texture churn
/// and 250+ texture recreations/s while VRAM has headroom), and shrinks back to
/// the base target ceiling (`target / 24`, 128–512 MiB) near `target`.
///
/// Kept mip textures are placed inside already-allocated GPU VRAM `texheap`
/// blocks, so Windows commit pressure must NOT halve this ceiling (doing so
/// saves zero commit charge while causing 50k+/min texture re-decompression
/// churn). Always honors explicit `LARP_KEPT_MIPS_MB`.
fn kept_limit_for_headroom(
    target: u64,
    used: u64,
    cap: Option<u64>,
) -> u64 {
    if let Some(cap) = cap {
        return cap;
    }
    let base = kept_limit(Some(target), None);
    let headroom = target.saturating_sub(used);
    const EXPAND_ABOVE: u64 = 512 << 20;
    const ADAPTIVE_MAX: u64 = 768 << 20;
    if headroom > EXPAND_ABOVE {
        let bonus = (headroom - EXPAND_ABOVE) / 2;
        base.saturating_add(bonus).min(ADAPTIVE_MAX)
    } else {
        base
    }
}

fn kept_limit(target: Option<u64>, cap: Option<u64>) -> u64 {
    match (cap, target) {
        (Some(cap), _) => cap,
        (None, Some(target)) => (target / 24).clamp(128 << 20, 512 << 20),
        (None, None) => 0,
    }
}

#[inline]
fn should_drain_kept_on_overbudget(enabled: bool, f: crate::cardmem::Figures) -> bool {
    enabled && crate::cardmem::is_over_budget(f)
}

/// `LARP_KEPT_MIPS_MB=<n>`: an optional override of [`kept_limit`], in MiB.
fn kept_cap() -> Option<u64> {
    static CAP: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    *CAP.get_or_init(|| {
        let cap = parse_kept_cap(std::env::var("LARP_KEPT_MIPS_MB").ok().as_deref());
        if let Some(bytes) = cap {
            tracing::info!(mb = bytes >> 20, "kept mip levels: no more than this kept (LARP_KEPT_MIPS_MB)");
        }
        cap
    })
}

fn parse_kept_cap(value: Option<&str>) -> Option<u64> {
    let mb: u64 = value?.trim().parse().ok()?;
    Some(mb.min(1 << 20) << 20)
}

#[cfg(test)]
mod ahead_tests {
    use super::{Ahead, Given};
    use std::sync::{Arc, Mutex, mpsc};

    /// What threads give is done on the one thread, each giver's in the
    /// order it gave them, none lost: the storage threads hand the mip
    /// handles' textures to be made there, off the allocator's lock they
    /// would otherwise all wait on at once.
    #[test]
    fn work_given_from_many_threads_is_done_on_one_in_each_givers_order() {
        let done: Arc<Mutex<Vec<(std::thread::ThreadId, usize, usize)>>> = Arc::default();
        let (finished, all_done) = mpsc::channel();
        let ahead = {
            let done = done.clone();
            Ahead::start("ahead-test", 16 * 500, move |(giver, n): (usize, usize)| {
                let mut done = done.lock().unwrap();
                done.push((std::thread::current().id(), giver, n));
                if done.len() == 16 * 500 {
                    finished.send(()).unwrap();
                }
            })
            .expect("a thread")
        };
        let ahead = Arc::new(ahead);
        let givers: Vec<_> = (0..16)
            .map(|giver| {
                let ahead = ahead.clone();
                std::thread::spawn(move || {
                    for n in 0..500 {
                        assert_eq!(ahead.give((giver, n)), Given::Queued);
                    }
                    std::thread::current().id()
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|t| t.join().unwrap())
            .collect();
        all_done.recv_timeout(std::time::Duration::from_secs(10)).expect("all done");
        let done = done.lock().unwrap();
        assert_eq!(done.len(), 16 * 500);
        let worker = done[0].0;
        assert!(done.iter().all(|&(t, _, _)| t == worker), "all on one thread");
        assert!(!givers.contains(&worker) && worker != std::thread::current().id(), "not a giver's thread");
        for giver in 0..16 {
            let order: Vec<usize> = done.iter().filter(|d| d.1 == giver).map(|d| d.2).collect();
            assert_eq!(order, (0..500).collect::<Vec<_>>(), "giver {giver} in order");
        }
    }

    /// No more than the most given wait: past that a thing is not taken
    /// (the drain makes its texture), and what was taken is still done.
    #[test]
    fn past_the_most_waiting_a_thing_is_not_taken() {
        let (go, wait) = mpsc::channel::<()>();
        let wait = Mutex::new(wait);
        let (done, all_done) = mpsc::channel();
        let ahead = Ahead::start("ahead-test-most", 2, move |n: u32| {
            wait.lock().unwrap().recv().unwrap();
            done.send(n).unwrap();
        })
        .expect("a thread");
        let given: Vec<Given> = (0..8).map(|n| ahead.give(n)).collect();
        // One may be taken off the queue already: at most 3 in all.
        let queued = given.iter().filter(|&&g| g == Given::Queued).count();
        assert!((2..=3).contains(&queued), "{given:?}");
        assert!(given[queued..].iter().all(|&g| g == Given::Full), "{given:?}");
        for _ in 0..queued {
            go.send(()).unwrap();
        }
        let ten = std::time::Duration::from_secs(10);
        let got: Vec<u32> = (0..queued).map(|_| all_done.recv_timeout(ten).unwrap()).collect();
        assert_eq!(got, (0..queued as u32).collect::<Vec<_>>());
    }

    /// A panic in the work is not the thread's end: it goes on with the
    /// next thing, and takes more.
    #[test]
    fn a_panic_in_the_work_does_not_stop_the_thread() {
        let (done, all_done) = mpsc::channel();
        let ahead = Ahead::start("ahead-test-panic", 4, move |n: u32| {
            if n == 0 {
                panic!("the work panics");
            }
            done.send(n).unwrap();
        })
        .expect("a thread");
        assert_eq!(ahead.give(0), Given::Queued);
        assert_eq!(ahead.give(1), Given::Queued);
        assert_eq!(all_done.recv_timeout(std::time::Duration::from_secs(10)).unwrap(), 1);
        assert_eq!(ahead.give(2), Given::Queued);
        assert_eq!(all_done.recv_timeout(std::time::Duration::from_secs(10)).unwrap(), 2);
    }
}

#[cfg(test)]
mod kept_cap_tests {
    use super::{
        kept_ceiling, kept_limit, kept_limit_for_headroom, kept_limit_in_budget, parse_ceiling_fixed, parse_kept_cap,
    };

    /// The figures of the 1.3.48 drive, MB: a target of 8938, a reserve of 327.
    #[test]
    fn the_budgets_ceiling_gives_back_what_others_take() {
        const MB: u64 = 1 << 20;
        let at = |used: u64, kept: u64, free: u64| kept_limit_in_budget(8938 * MB, used * MB, 327 * MB, kept * MB, free * MB) / MB;
        // Room under the target: the cache may grow into it, to a quarter.
        assert_eq!(at(8000, 500, 0), 1111);
        assert_eq!(at(3000, 500, 0), 8938 / 4);
        // Past the target less the reserve 1.3.48 held what was kept (1273).
        assert_eq!(at(8627, 1273, 0), 1257);
        // As the others take 300 MB more, the cache gives 300 MB back.
        assert_eq!(at(8927, 1273, 0), 957);
        // The heaps' free space is not others' use: dropping a texture whose
        // heap stays does not lower the ceiling again.
        assert_eq!(at(8927, 973, 300), 957);
        // Others past the target: nothing is kept.
        assert_eq!(at(9400, 100, 0), 0);
        // No step of the ceiling lets the cache grow while the use stands.
        let mut kept = 1273;
        for _ in 0..100 {
            // What the others use stands: 8627 - 1273.
            kept = at(7354 + kept, kept, 0) + 4;
        }
        assert!(kept <= 1261, "{kept}");
    }

    #[test]
    fn the_ceiling_is_the_budgets_unless_fixed_or_a_limit_is_asked() {
        const MB: u64 = 1 << 20;
        let at = |fixed, cap| kept_ceiling(fixed, 9020 * MB, 8600 * MB, 327 * MB, 400 * MB, 0, cap);
        assert_eq!(at(false, None), 493 * MB);
        assert_eq!(at(true, None), kept_limit_for_headroom(9020 * MB, 8600 * MB, None));
        assert_eq!(at(true, Some(MB)), MB);
        assert_eq!(at(false, Some(0)), 0);
        for (value, fixed) in [(None, false), (Some("budget"), false), (Some(""), false), (Some(" Fixed "), true)] {
            assert_eq!(parse_ceiling_fixed(value), fixed, "{value:?}");
        }
    }

    #[test]
    fn the_mip_ceiling_scales_with_the_target_and_honours_explicit_limits() {
        assert_eq!(kept_limit(Some(0), None), 128 << 20);
        assert_eq!(kept_limit(Some(7680 << 20), None), 320 << 20);
        assert_eq!(kept_limit(Some(u64::MAX), None), 512 << 20);
        assert_eq!(kept_limit(Some(7680 << 20), Some(0)), 0);
        assert_eq!(kept_limit(Some(7680 << 20), Some(1024 << 20)), 1024 << 20);
    }

    #[test]
    fn adaptive_kept_limit_expands_with_headroom_and_shrinks_near_target() {
        let target = 9020 << 20;
        let base = kept_limit(Some(target), None); // 375 MiB
        // Plenty of headroom (8060 / 9020 -> 960 MiB free -> +224 MiB bonus = ~599 MiB)
        let expanded = kept_limit_for_headroom(target, 8060 << 20, None);
        assert!(expanded > base + (200 << 20) && expanded <= (768 << 20));
        // Huge headroom clamps at 768 MiB
        assert_eq!(kept_limit_for_headroom(target, 5000 << 20, None), 768 << 20);
        // Near target (<= 512 MiB headroom) returns exact base ceiling
        assert_eq!(kept_limit_for_headroom(target, 8600 << 20, None), base);
        // Over target returns base ceiling (over-budget drain handles full shed)
        assert_eq!(kept_limit_for_headroom(target, 9500 << 20, None), base);
        // Explicit LARP_KEPT_MIPS_MB always wins
        assert_eq!(kept_limit_for_headroom(target, 7000 << 20, Some(256 << 20)), 256 << 20);
    }

    #[test]
    fn with_no_card_budget_only_an_explicit_limit_keeps_anything() {
        assert_eq!(kept_limit(None, None), 0);
        // LARP_KEPT_MIPS_MB still takes precedence (#2470 item 7).
        assert_eq!(kept_limit(None, Some(256 << 20)), 256 << 20);
        assert_eq!(kept_limit(None, Some(0)), 0);
    }

    #[test]
    fn the_cap_is_megabytes_and_unset_or_unreadable_is_no_cap() {
        assert_eq!(parse_kept_cap(None), None);
        assert_eq!(parse_kept_cap(Some("")), None);
        assert_eq!(parse_kept_cap(Some("lots")), None);
        assert_eq!(parse_kept_cap(Some("-1")), None);
        assert_eq!(parse_kept_cap(Some(" 512 ")), Some(512 << 20));
        assert_eq!(parse_kept_cap(Some("0")), Some(0));
        // Never overflows.
        assert_eq!(parse_kept_cap(Some("18446744073709551615")), Some(1 << 40));
    }

    #[test]
    fn overbudget_kept_drain_triggers_only_when_enabled_and_over_budget() {
        use super::{Store, should_drain_kept_on_overbudget};
        use crate::cardmem::Figures;

        assert!(should_drain_kept_on_overbudget(true, Figures { budget: 1000, system: 1000, used: 1001, small: false }));
        assert!(!should_drain_kept_on_overbudget(true, Figures { budget: 1000, system: 1000, used: 1000, small: false }));
        assert!(!should_drain_kept_on_overbudget(false, Figures { budget: 1000, system: 1000, used: 1001, small: false }));
        let mut empty = Store::default();
        let mut evicted = Vec::new();
        assert_eq!(empty.drain_all_kept(1, 0, &mut evicted), 0);
        assert_eq!(empty.kept_bytes, 0);
    }

    #[test]
    fn store_trim_collects_evicted_entries_until_dropped_outside_lock() {
        let mut desc = [0u32; 14];
        desc[0] = 3;
        desc[2] = 4;
        desc[4] = 4;
        desc[6] = 1;
        desc[7] = 1;
        desc[8] = 87;
        let shape = crate::texevents::handle_shape(&crate::resource::placed_desc_key(&desc), 0);
        let _ = shape;

        // Construct empty `Hosted` instances (no GPU device needed) wrapped in `Arc`.
        let mut store = super::Store::default();
        let make_name = |i: u32| super::Name { path: i, index: i, first: 0 };
        let key = [0u32; 14];
        let dummy_desc = windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_DESC::default();
        let mut weaks = Vec::new();
        for i in 1..=3u32 {
            let hosted = std::sync::Arc::new(crate::texevents::Hosted::for_test(dummy_desc, key));
            weaks.push(std::sync::Arc::downgrade(&hosted));
            store.tick += 1;
            let name = make_name(i);
            store.kept.insert(store.tick, name);
            store.kept_bytes += 100 << 20;
            store.by_name.insert(
                name,
                super::Stored {
                    hosted,
                    key,
                    users: 0,
                    since: store.tick,
                    kept_ms: 0,
                    bytes: 100 << 20,
                    hashes: None,
                    slot: None,
                },
            );
        }
        store.sync_flags();
        assert_eq!(store.kept.len(), 3);

        // 1. Trim under `budget = 1 GiB` (`kept_limit = 128 MiB`):
        //    evicts the 2 oldest entries (300 MiB -> 100 MiB) into `evicted` without
        //    dropping `Hosted` inside `Store::trim`.
        let inputs = super::TrimInputs {
            frame: 10,
            finished: 0,
            started: 1,
            figures: Some(Some(crate::cardmem::Figures { budget: 1 << 30, system: 1 << 30, used: 256 << 20, small: false })),
            texheap: None,
        };
        let mut evicted = Vec::new();
        assert!(!store.trim(&inputs, &mut evicted));
        assert_eq!(evicted.len(), 2);
        assert_eq!(store.kept.len(), 1);
        assert_eq!(store.kept_bytes, 100 << 20);
        // Evicted `Hosted` arcs must still stay alive in `evicted` until dropped after unlock.
        assert!(weaks[0].strong_count() == 1 && weaks[1].strong_count() == 1);
        drop(evicted);
        assert!(weaks[0].strong_count() == 0 && weaks[1].strong_count() == 0);
        assert_eq!(weaks[2].strong_count(), 1);

        // 2. Later frame after `GOING_FRAMES` with texheap pressure (`asked > free`): evicts the remaining entry.
        let inputs_pressure = super::TrimInputs {
            frame: 15,
            finished: 1,
            started: 2,
            figures: Some(Some(crate::cardmem::Figures { budget: 1 << 30, system: 1 << 30, used: 900 << 20, small: false })),
            texheap: Some([100 << 20, 100 << 20]),
        };
        let mut evicted = Vec::new();
        assert!(!store.trim(&inputs_pressure, &mut evicted));
        assert_eq!(evicted.len(), 1);
        assert_eq!(store.kept.len(), 0);
        assert_eq!(store.kept_bytes, 0);
        assert_eq!(weaks[2].strong_count(), 1);
        drop(evicted);
        assert_eq!(weaks[2].strong_count(), 0);
    }

    #[test]
    fn stale_kept_textures_go_oldest_first_and_so_many_bytes_a_look() {
        use super::{Name, STALE_A_LOOK, STALE_MS, Store, Stored};
        const MB: u64 = 1 << 20;
        let mut store = Store::default();
        // Kept at 0, 1, 2, ... s, 3 MB each.
        for i in 0..6u32 {
            let name = Name { path: 0x5A1E, index: i, first: 0 };
            let since = u64::from(i) + 1;
            store.kept.insert(since, name);
            store.kept_bytes += 3 * MB;
            let hosted = std::sync::Arc::new(crate::texevents::Hosted::for_test(Default::default(), [0; 14]));
            let entry =
                Stored { hosted, key: [0; 14], users: 0, since, kept_ms: u64::from(i) * 1000, bytes: 3 * MB, hashes: None, slot: None };
            store.by_name.insert(name, entry);
        }
        let mut evicted = Vec::new();
        assert_eq!(store.drop_stale(STALE_MS - 1, 1, 1, &mut evicted), 0);
        assert_eq!(store.drop_stale(STALE_MS + 1000, 2, 1, &mut evicted), 6 * MB, "the two past the age");
        // All past it: the look's most, to the texture that passes it.
        assert_eq!(store.drop_stale(STALE_MS * 9, 3, 1, &mut evicted), 9 * MB);
        assert!(9 * MB >= STALE_A_LOOK);
        assert_eq!((store.kept.len(), store.kept_bytes, evicted.len()), (1, 3 * MB, 5));
    }

    #[test]
    fn trim_goal_holds_floor_when_out_of_reach_and_dropped_tracks_recreations() {
        use super::{DROPPED_REMEMBERED, Dropped, Name, trim_floor, trim_goal};
        const MB: u64 = 1 << 20;

        // 12 GB class (reserve=329 MB, limit=412 MB): floor clamps at BLOCK (64 MB).
        let asked = 329 * MB;
        let floor = trim_floor(asked, 329 * MB, 412 * MB);
        assert_eq!(floor, crate::texheap::BLOCK);

        // Free=120 MB, kept=100 MB -> 220 MB < 329 MB (out of reach).
        // v2 keeps the store since free (120 MB) already exceeds floor (64 MB).
        let (goal_v2, in_reach) = trim_goal(120 * MB, 100 * MB, asked, floor, true);
        assert!(!in_reach);
        assert_eq!(goal_v2, floor);
        // v1 asks for full 329 MB, emptying the store.
        let (goal_v1, in_reach_v1) = trim_goal(120 * MB, 100 * MB, asked, floor, false);
        assert!(!in_reach_v1);
        assert_eq!(goal_v1, asked);

        // In reach (free=200 MB, kept=200 MB >= 329 MB): both v1 and v2 ask for 329 MB.
        assert_eq!(trim_goal(200 * MB, 200 * MB, asked, floor, true), (asked, true));

        // Dropped ring remembers evicted names once and bounds size.
        let mut dropped = Dropped::default();
        let n0 = Name { path: 1, index: 2, first: 0 };
        dropped.push(n0, 40);
        assert_eq!(dropped.take(n0), Some(40));
        assert_eq!(dropped.take(n0), None);
        for i in 0..(DROPPED_REMEMBERED as u32 + 4) {
            dropped.push(Name { path: i, index: 0, first: 0 }, 1);
        }
        assert_eq!(dropped.take(Name { path: 0, index: 0, first: 0 }), None);
        assert!(dropped.take(Name { path: DROPPED_REMEMBERED as u32 + 3, index: 0, first: 0 }).is_some());
    }
}
/// The bytes of the kept textures (`crate::hostmem`'s line), under the
/// handles' lock.
pub(crate) fn kept_bytes() -> u64 {
    with_mips(|m| m.store.kept_bytes)
}

// ---------------------------------------------------------------------------
// Moves: packing the streamed textures' heaps.

/// Since the start: handles' textures moved into fuller heaps and their
/// bytes; tries that found no room in a heap there is; moves given up as the
/// heap found was no fuller: skipped before a texture was made (3: no fuller
/// heap with its room, or the piece the allocator found was in no fuller
/// heap and went back) and made, then thrown away (4, a heap's count that
/// changed between the piece and the texture).
static MOVES: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// [`MOVES`], for the packer's line.
pub(crate) fn moves() -> [u64; 5] {
    std::array::from_fn(|i| MOVES[i].load(Relaxed))
}

/// Moves the textures of handles that lie in heaps of the streamed
/// textures under half full into fuller heaps, the emptiest heaps first,
/// up to `most` bytes: a heap goes back only once empty, and on long drives
/// 0.5-0.8 GB sat free in part-used heaps, which put the card past its
/// budget for good. A move is a change of the handle with no new
/// level ([`complete`]'s path): a texture of the same shape, placed only
/// in a heap there is ([`crate::texheap::strict`]), all of its levels
/// copied on the card from the one shown, then shown in its place
/// ([`exchange`]); the one shown before goes once no list, slot or copy
/// holds it, and with it, at last, its heap. Only a handle with no change
/// open, whose texture has had a drain and is no other handle's too.
///
/// On its own thread ([`packer`]), in three steps, so that the handles'
/// lock, which the title's stream tick waits for, is held only for plain
/// scans and the exchanges (with the textures made under it, a test run had
/// micro stutters as a scene with new textures came in): the candidates
/// under the lock; where they lie, and the new textures, without it; the
/// exchanges under it, each only if the handle still shows the texture
/// picked and has no change open. Nothing while the title streams: more
/// than `BUSY_CHANGES` changes open, and for `QUIET` after.
///
/// A call tries up to `TRIES` candidates, going on from where the call
/// before stopped ([`pass`]), so the same few that cannot move do not hold
/// up the rest. A kept texture of an under-half-full heap is dropped only
/// when the moves leave its heap with nothing else ([`emptied`]): then the
/// heap goes.
///
/// `pressed`: the use is at the target or over it. While driving there are
/// always changes open, and with the quiet rule above the packer moved 288 MB
/// in the 10 minutes of the 1.3.49 drive while the heaps' free space grew to
/// 615 MB with the use over the target. Pressed, it stands aside only for a
/// burst (`BUSY_PRESSED`), and half a second after; how often is counted
/// ([`STOOD_ASIDE`]).
pub(crate) fn compact(most: u64, pressed: bool) {
    use crate::texheap::{strict, where_is};
    /// The most candidates a call tries.
    const TRIES: usize = 32;
    /// Changes open at once that mean the title is streaming.
    const BUSY_CHANGES: usize = 4;
    const BUSY_PRESSED: usize = 64;
    let busy_changes = if pressed { BUSY_PRESSED } else { BUSY_CHANGES };
    let quiet = std::time::Duration::from_millis(if pressed { 500 } else { 2_000 });
    static BUSY_AT: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    /// Where the last pass stopped in its sorted candidates: the next one
    /// starts after it ([`pass`]).
    static CURSOR: Mutex<Option<(u64, u64)>> = Mutex::new(None);
    let sparse = |w: &crate::texheap::Where| w.size > 0 && w.used * 2 <= w.size;
    // 1. Under the lock: kept textures, and the handles that may move.
    let Some((kept, candidates)) = with_mips(|m| {
        let busy = m.slots.iter()
            .filter(|slot| slot.record.as_ref().is_some_and(|r| !r.changes.is_empty()))
            .nth(busy_changes)
            .is_some();
        {
            let mut at = BUSY_AT.lock().unwrap_or_else(|e| e.into_inner());
            if busy {
                *at = Some(std::time::Instant::now());
            }
            if at.is_some_and(|t| t.elapsed() < quiet) {
                STOOD_ASIDE.fetch_add(1, Relaxed);
                return None;
            }
        }
        let kept: Vec<(u64, Name, Arc<Hosted>)> =
            m.store.kept.iter().filter_map(|(&since, &name)| Some((since, name, m.store.by_name.get(&name)?.hosted.clone()))).collect();
        let mut candidates: Vec<(u64, Arc<Hosted>)> = Vec::new();
        for (index, slot) in m.slots.iter().enumerate() {
            let Some(r) = &slot.record else { continue };
            if !r.changes.is_empty() {
                continue;
            }
            if r.loaded.is_some() {
                continue;
            }
            let Some((_, _, old)) = &r.shown else { continue };
            if !old.ready() {
                continue;
            }
            if let Some(name) = r.shown_name
                && m.store.by_name.get(&name).is_some_and(|s| s.users != 1 || !Arc::ptr_eq(&s.hosted, old))
            {
                continue;
            }
            candidates.push((handle_of(index as u32, slot.generation), old.clone()));
        }
        Some((kept, candidates))
    }) else {
        return;
    };
    // 2. Without the lock: find where the textures lie and prepare moves.
    // Kept textures in under-half-full heaps (whether they go is decided
    // after the moves, step 3).
    let sparse_kept: Vec<(u64, Name, Arc<Hosted>)> =
        kept.into_iter().filter(|(_, _, h)| h.made().and_then(|t| where_is(t, false)).is_some_and(|w| sparse(&w))).collect();
    let mut made: Vec<(u64, Arc<Hosted>, Arc<Hosted>, u64, u64)> = Vec::new();
    let mut picks: Vec<((u64, u64), Arc<Hosted>)> = candidates
        .into_iter()
        .filter_map(|(handle, old)| {
            let w = old.made().and_then(|t| where_is(t, false))?;
            sparse(&w).then(|| ((w.used * 1000 / w.size, handle), old))
        })
        .collect();
    picks.sort_unstable_by_key(|p| p.0);
    let from_key = *CURSOR.lock().unwrap_or_else(|e| e.into_inner());
    let next = pass(&picks, from_key, TRIES, most, |&(_, handle), old| {
        let Some(from) = old.made().and_then(|t| where_is(t, true)) else { return Tried::Passed };
        // No heap of its pool fuller with its room (in all, perhaps in
        // pieces): none to make.
        if !from.fuller {
            MOVES[3].fetch_add(1, Relaxed);
            return Tried::Passed;
        }
        let Some(shape) = with_mips(|m| {
            let r = record_in(&mut m.slots, handle).ok()?;
            r.shown.as_ref().filter(|(_, _, h)| Arc::ptr_eq(h, old)).map(|(_, s, _)| s.clone())
        }) else {
            return Tried::Passed;
        };
        let Some(new) = Hosted::for_handle(&shape) else { return Tried::Passed };
        // No room in a heap there is, for this one: the next may be of
        // another pool, or smaller.
        let Some(texture) = strict((from.heap, from.used), || new.texture(crate::texevents::Maker::Drain).cloned()) else {
            // The piece found was in the heap it leaves or one no fuller:
            // given back before a texture was made in it.
            if crate::texheap::not_fuller() {
                MOVES[3].fetch_add(1, Relaxed);
                return Tried::Passed;
            }
            MOVES[2].fetch_add(1, Relaxed);
            return Tried::NoRoom;
        };
        let Some(to) = where_is(&texture, false) else { return Tried::Passed };
        // The heap it went to held more than the one it leaves (before it).
        if to.heap == from.heap || to.used.saturating_sub(to.len) <= from.used {
            MOVES[4].fetch_add(1, Relaxed);
            return Tried::Passed;
        }
        made.push((handle, old.clone(), new, from.len, from.heap));
        Tried::Moved(from.len)
    });
    *CURSOR.lock().unwrap_or_else(|e| e.into_inner()) = next;
    if sparse_kept.is_empty() && made.is_empty() {
        return;
    }
    // 3. Under the lock: the exchanges; then the kept ones of the heaps
    // that are then empty.
    let started = crate::host::started();
    let mut evicted = Vec::new();
    with_mips(|m| {
        let frame = crate::frame::current();
        let mut moved_out: HashMap<u64, u64> = HashMap::new();
        for (handle, old, new, bytes, from_heap) in made {
            let Ok(r) = record_in(&mut m.slots, handle) else { continue };
            if !r.changes.is_empty() {
                continue;
            }
            let Some((first, shape, shown)) = r.shown.clone() else { continue };
            if !Arc::ptr_eq(&shown, &old) {
                continue;
            }
            if let Some(name) = r.shown_name
                && m.store.by_name.get(&name).is_some_and(|s| s.users != 1 || !Arc::ptr_eq(&s.hosted, &old))
            {
                continue;
            }
            let Some(texture) = new.made() else { continue };
            // SAFETY: a plain query of a live texture.
            let d = unsafe { texture.GetDesc() };
            let slices = if d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D { 1 } else { u32::from(d.DepthOrArraySize) };
            let subresources: Vec<(u32, u32)> = (0..u32::from(d.MipLevels) * slices).map(|s| (s, s)).collect();
            exchange(handle, r, first, shape.clone(), new.clone(), vec![Op::Copy { from: old.clone(), into: new.clone(), subresources }]);
            if let Some(name) = r.shown_name
                && let Some(s) = m.store.by_name.get_mut(&name)
                && Arc::ptr_eq(&s.hosted, &old)
            {
                s.hosted = new.clone();
            }
            r.shown = Some((first, shape, new));
            *moved_out.entry(from_heap).or_default() += bytes;
            MOVES[0].fetch_add(1, Relaxed);
            MOVES[1].fetch_add(bytes, Relaxed);
        }
        // A kept texture is dropped only where that lets its heap go: of the
        // textures still kept, where their heaps stand now (after this
        // pass's new textures were placed, some perhaps in those heaps),
        // the heap's other pieces all moved out.
        let still: Vec<(u64, Name, crate::texheap::Where)> = sparse_kept
            .into_iter()
            .filter(|(since, name, hosted)| {
                m.store.kept.get(since) == Some(name) && m.store.by_name.get(name).is_some_and(|s| Arc::ptr_eq(&s.hosted, hosted))
            })
            .filter_map(|(since, name, hosted)| Some((since, name, hosted.made().and_then(|t| where_is(t, false))?)))
            .collect();
        let pieces: Vec<(u64, u64, u64)> = still.iter().map(|(_, _, w)| (w.heap, w.len, w.used)).collect();
        let empty = emptied(&pieces, &moved_out);
        // (Through the store's own drop, so the kept order's report and the
        // budget line count it as every other drop.)
        for (since, name, w) in still {
            if empty.contains(&w.heap) && m.store.kept.get(&since) == Some(&name) {
                m.store.drop_at(since, frame, started, None, &mut evicted);
            }
        }
    });
    drop(evicted);
}

/// Passes of [`compact`] not made as the title streamed, since the start.
static STOOD_ASIDE: AtomicU64 = AtomicU64::new(0);
/// Heaps [`drain_kept_heaps`] emptied since the start, and their bytes taken.
static DRAINED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Lets go the kept textures of heaps that hold nothing else, the least taken
/// heaps first, until heaps of `most` bytes are on their way back: a kept
/// texture dropped alone leaves a hole in a heap that stays, so the least
/// recently kept order frees space and gives none back. After LarpCity's
/// #210 (e20f8f16), without its marks in the allocator: a texture placed in
/// such a heap meanwhile keeps the heap, and costs what the drop would have.
/// Heaps with a texture kept under [`RESTS_MS`] ago are left (it is likely
/// asked for again). On the packer's thread; the handles' lock is held for
/// the two plain scans only.
fn drain_kept_heaps(most: u64) {
    let now_ms = clock_ms();
    let kept: Vec<(u64, Name, Arc<Hosted>)> = with_mips(|m| {
        let store = &m.store;
        store
            .kept
            .iter()
            .filter_map(|(&since, &name)| Some((since, name, store.by_name.get(&name)?)))
            .take_while(|(_, _, s)| now_ms.saturating_sub(s.kept_ms) >= RESTS_MS)
            .map(|(since, name, s)| (since, name, s.hosted.clone()))
            .collect()
    });
    let placed: Vec<(u64, Name, crate::texheap::Where)> = kept
        .iter()
        .filter_map(|(since, name, h)| Some((*since, *name, h.made().and_then(|t| crate::texheap::where_is(t, false))?)))
        .collect();
    let pieces: Vec<(u64, u64, u64, u64)> = placed.iter().map(|(_, _, w)| (w.heap, w.len, w.used, w.size)).collect();
    let heaps = kept_only_heaps(&pieces, most);
    if heaps.is_empty() {
        return;
    }
    let started = crate::host::started();
    let mut evicted = Vec::new();
    with_mips(|m| {
        let frame = crate::frame::current();
        for (since, name, w) in placed {
            // (Still kept, and since the same time: not taken meanwhile.)
            if heaps.contains(&w.heap) && m.store.kept.get(&since) == Some(&name) {
                DRAINED[1].fetch_add(w.len, Relaxed);
                m.store.drop_at(since, frame, started, None, &mut evicted);
            }
        }
        m.store.sync_flags();
    });
    DRAINED[0].fetch_add(heaps.len() as u64, Relaxed);
    drop(evicted);
    drop(kept);
}

/// How long a kept texture is left before its heap may be drained.
const RESTS_MS: u64 = 10_000;

/// The heaps whose taken bytes are all kept textures', the least taken first,
/// until their sizes come to `most`: `kept` is each kept texture's (heap,
/// piece, heap's bytes taken, heap's size).
fn kept_only_heaps(kept: &[(u64, u64, u64, u64)], most: u64) -> BTreeSet<u64> {
    let mut by_heap: BTreeMap<u64, [u64; 3]> = BTreeMap::new();
    for &(heap, len, used, size) in kept {
        let e = by_heap.entry(heap).or_insert([0, used, size]);
        e[0] += len;
    }
    let mut whole: Vec<(u64, u64, u64)> =
        by_heap.into_iter().filter(|(_, [len, used, _])| len >= used).map(|(heap, [_, used, size])| (used, heap, size)).collect();
    whole.sort_unstable();
    let mut back = 0;
    whole
        .into_iter()
        .take_while(|&(_, _, size)| {
            let more = back < most;
            back += size;
            more
        })
        .map(|(_, heap, _)| heap)
        .collect()
}

/// What a try to move one candidate came to ([`pass`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tried {
    /// Moved: its bytes.
    Moved(u64),
    /// No heap there is had room for it.
    NoRoom,
    /// Not moved for another reason (no fuller heap, changed meanwhile).
    Passed,
}

/// One pass of [`compact`] over its `picks` (sorted by key), from just
/// after the key `after` (where the pass before stopped) round to the
/// front: up to `tries` tries, until `most` bytes moved. A candidate with
/// no room ends nothing: the next may be of another pool, or smaller.
/// The key to start after next time; `None` when every pick was tried.
fn pass<K: Ord + Copy, T>(
    picks: &[(K, T)],
    after: Option<K>,
    tries: usize,
    most: u64,
    mut try_one: impl FnMut(&K, &T) -> Tried,
) -> Option<K> {
    let start = after.map_or(0, |k| picks.partition_point(|p| p.0 <= k));
    let mut moved = 0u64;
    let mut last = None;
    for (n, (key, pick)) in picks[start..].iter().chain(&picks[..start]).enumerate() {
        if n == tries || moved >= most {
            return last;
        }
        last = Some(*key);
        if let Tried::Moved(bytes) = try_one(key, pick) {
            moved += bytes;
        }
    }
    None
}

/// The heaps that a pass leaves empty once their kept textures go:
/// `kept` is each kept texture's (heap, piece, heap's bytes taken after
/// the pass placed its new textures), `moved_out` the bytes moved out of
/// each heap.
fn emptied(kept: &[(u64, u64, u64)], moved_out: &HashMap<u64, u64>) -> BTreeSet<u64> {
    let mut by_heap: BTreeMap<u64, (u64, u64)> = BTreeMap::new();
    for &(heap, len, used) in kept {
        let e = by_heap.entry(heap).or_insert((0, used));
        e.0 += len;
    }
    by_heap
        .into_iter()
        .filter(|&(heap, (kept_len, used))| kept_len + moved_out.get(&heap).copied().unwrap_or(0) >= used)
        .map(|(heap, _)| heap)
        .collect()
}

#[cfg(test)]
mod packer_tests {
    use super::{HashMap, Tried, emptied, kept_only_heaps, pass};

    #[test]
    fn only_heaps_of_nothing_but_kept_textures_are_drained_the_thinnest_first() {
        // Heap 1: 30 of 64 taken, all kept. Heap 2: a texture shown too.
        // Heap 3: 10 of 64, all kept. Heap 4: full, all kept.
        let kept = [(1, 20, 30, 64), (2, 20, 50, 64), (1, 10, 30, 64), (3, 10, 10, 64), (4, 64, 64, 64)];
        let heaps = |most| kept_only_heaps(&kept, most).into_iter().collect::<Vec<_>>();
        assert_eq!(heaps(0), []);
        assert_eq!(heaps(1), [3]);
        assert_eq!(heaps(65), [1, 3]);
        assert_eq!(heaps(u64::MAX), [1, 3, 4]);
    }

    #[test]
    fn a_pool_with_no_room_does_not_stop_the_pass() {
        // Pool A is full: its candidate finds no room. The next, of pool B,
        // moves all the same.
        let picks = [((1u64, 10u64), 'A'), ((2, 11), 'B')];
        let mut moved = Vec::new();
        let next = pass(&picks, None, 32, u64::MAX, |_, &pool| {
            if pool == 'A' {
                Tried::NoRoom
            } else {
                moved.push(pool);
                Tried::Moved(1 << 20)
            }
        });
        assert_eq!(moved, ['B']);
        assert_eq!(next, None, "all tried: the next pass starts at the front");
    }

    #[test]
    fn the_next_pass_starts_after_the_last_tried() {
        let picks: Vec<(u64, u64)> = (0..10).map(|k| (k, k)).collect();
        let mut tried = Vec::new();
        // Three tries a pass, none moving: the first pass tries 0..3.
        let next = pass(&picks, None, 3, u64::MAX, |&k, _| {
            tried.push(k);
            Tried::NoRoom
        });
        assert_eq!((tried.clone(), next), (vec![0, 1, 2], Some(2)));
        // The next one goes on from 3, not the same three again.
        tried.clear();
        let next = pass(&picks, next, 3, u64::MAX, |&k, _| {
            tried.push(k);
            Tried::Passed
        });
        assert_eq!((tried.clone(), next), (vec![3, 4, 5], Some(5)));
        // Near the end it goes round to the front.
        tried.clear();
        let next = pass(&picks, Some(8), 3, u64::MAX, |&k, _| {
            tried.push(k);
            Tried::Passed
        });
        assert_eq!((tried, next), (vec![9, 0, 1], Some(1)));
    }

    #[test]
    fn a_pass_stops_at_its_bytes() {
        let picks: Vec<(u64, u64)> = (0..10).map(|k| (k, k)).collect();
        let mut tried = 0;
        let next = pass(&picks, None, 32, 2 << 20, |_, _| {
            tried += 1;
            Tried::Moved(1 << 20)
        });
        assert_eq!((tried, next), (2, Some(1)));
    }

    #[test]
    fn kept_textures_go_only_where_their_heap_then_empties() {
        let mb = 1u64 << 20;
        // Heap 1: 10 MB taken, 4 kept, 6 moved out: empties.
        // Heap 2: 10 MB taken, 4 kept, nothing moved: stays (kept stay too).
        // Heap 3: only kept textures (3 + 2 of 5): empties.
        let kept = [(1, 4 * mb, 10 * mb), (2, 4 * mb, 10 * mb), (3, 3 * mb, 5 * mb), (3, 2 * mb, 5 * mb)];
        let moved_out = HashMap::from([(1, 6 * mb)]);
        assert_eq!(emptied(&kept, &moved_out).into_iter().collect::<Vec<_>>(), [1, 3]);
    }

    #[test]
    fn a_kept_only_heap_that_receives_a_move_keeps_its_mips() {
        let mb = 1u64 << 20;
        // Heap 1 held only 12 MB of kept mips; the pass moved a 4 MB live
        // texture into it from heap 2. Counted after the placement, heap 1
        // holds 16 MB: it stays, and so do its mips.
        let kept = [(1, 8 * mb, 16 * mb), (1, 4 * mb, 16 * mb)];
        let moved_out = HashMap::from([(2, 4 * mb)]);
        assert!(emptied(&kept, &moved_out).is_empty());
        // Counted before it (the old way), the mips would have gone.
        let before = [(1, 8 * mb, 12 * mb), (1, 4 * mb, 12 * mb)];
        assert_eq!(emptied(&before, &moved_out).into_iter().collect::<Vec<_>>(), [1]);
    }
}

/// `LARP_TEX_COMPACT=1`: the packer ([`packer`]) runs, and the allocator
/// places pooled textures best fit (`texheap`). Unset, neither changes
/// anything.
pub(crate) fn packer_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_TEX_COMPACT").as_deref() == Ok("1"))
}

/// Starts the thread that packs the streamed textures' heaps ([`compact`],
/// #4113, over this tree's pools: a move stays in the pool of the heap it
/// leaves, each pool's heaps of their own size)
/// once a second near the card's budget target while those heaps have enough
/// unused space to consolidate. Opt-in until measured on more cards:
/// `LARP_TEX_COMPACT=1`.
pub(crate) fn packer() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        if !packer_on() {
            return;
        }
        tracing::info!("texture packer: on, pooled textures placed best fit (LARP_TEX_COMPACT=1)");
        let spawned = std::thread::Builder::new().name("larp texture packer".into()).spawn(|| {
            let mut said = ([0u64; 5], 0u64);
            for second in 1u64.. {
                std::thread::sleep(std::time::Duration::from_secs(1));
                // As in Vodka's packer, check pressure before sampling heaps. 1.3.48: also
                // under the target, once the heaps' free space passes the budget's reserve
                // by a heap ([`packs_under_target`]): in the 1.3.47 drive the use never
                // reached the target, the packer never ran, and 408 MB stood free in them.
                if let Some(figures) = crate::cardmem::figures()
                    && figures.budget > 0
                {
                    let at_target = figures.used >= figures.target();
                    let over = crate::cardmem::overbudget_reclaim_enabled() && crate::cardmem::is_over_budget(figures);
                    let (min_free, move_cap) = if over {
                        (96 << 20, 128 << 20)
                    } else if at_target {
                        (192 << 20, 64 << 20)
                    } else {
                        (packs_under_target(figures.reserve()), 32 << 20)
                    };
                    if crate::texheap::layer_bytes().is_some_and(|[heaps, taken]| heaps.saturating_sub(taken) > min_free) {
                        // Over the target: first the heaps only the cache holds,
                        // as many as the use is past it.
                        if at_target && !ceiling_fixed() {
                            drain_kept_heaps(figures.used - figures.target());
                        }
                        compact(move_cap, at_target);
                    }
                }
                // A line a minute while it moves.
                let now = moves();
                let aside = STOOD_ASIDE.load(Relaxed);
                if second % 60 == 0 && (now, aside) != said {
                    said = (now, aside);
                    tracing::info!(
                        moved = now[0],
                        moved_mb = now[1] >> 20,
                        no_room = now[2],
                        skipped_no_fuller = now[3],
                        thrown_away = now[4],
                        passes_stood_aside = aside,
                        kept_only_heaps_emptied = DRAINED[0].load(Relaxed),
                        kept_only_mb = DRAINED[1].load(Relaxed) >> 20,
                        "texture packer: streamed textures moved out of under-half-full heaps since the start"
                    );
                }
            }
        });
        if let Err(e) = spawned {
            tracing::error!(error = %e, "texture packer: no thread: the streamed textures' heaps are not packed");
        }
    });
}


/// The free space of the streamed textures' heaps past which the packer moves while the use
/// is under the target (1.3.48): the budget's reserve, which the next textures take with no
/// heap made, and a heap more (`texheap::BLOCK`), so that it does not move what the next
/// frames would fill. Half the moves a second of a look at the target.
fn packs_under_target(reserve: u64) -> u64 {
    reserve.saturating_add(crate::texheap::BLOCK)
}

/// Drops all unused kept mip textures immediately (used under over-budget pressure).
pub(crate) fn drain_kept_now() -> u64 {
    let frame = crate::frame::current();
    let started = crate::host::started();
    let mut evicted = Vec::new();
    let dropped = with_mips(|m| m.store.drain_all_kept(frame, started, &mut evicted));
    drop(evicted);
    dropped
}

fn trim_outside_lock(force_query: bool) {
    let inputs = TrimInputs::gather(force_query);
    let mut evicted = Vec::new();
    let need_retry = with_mips(|m| m.store.trim(&inputs, &mut evicted));
    drop(evicted);
    if need_retry && !force_query {
        let inputs = TrimInputs::gather(true);
        let mut evicted = Vec::new();
        let _ = with_mips(|m| m.store.trim(&inputs, &mut evicted));
        drop(evicted);
    }
}

/// The latest title frame checked by a submission, plus one (#3035). Zero means
/// no submission has checked the store yet.
static SUBMISSION_TRIMMED: AtomicU64 = AtomicU64::new(0);

/// The store's look at the card's memory once per title frame
/// (`Host::mips_send`, #3035).
pub(crate) fn submission() {
    let frame = crate::frame::current();
    keptorder::frame_sample(frame);
    let checked = frame.saturating_add(1);
    if SUBMISSION_TRIMMED.load(Relaxed) >= checked || LAST_TRIM_FRAME.load(Relaxed) == frame {
        return;
    }
    let inputs = TrimInputs::gather(false);
    let mut evicted = Vec::new();
    let need_retry = {
        let Ok(mut guard) = MIPS.try_lock() else {
            return;
        };
        guard.as_mut().is_some_and(|m| m.store.trim(&inputs, &mut evicted))
    };
    drop(evicted);
    if need_retry {
        let inputs = TrimInputs::gather(true);
        let mut evicted = Vec::new();
        {
            let Ok(mut guard) = MIPS.try_lock() else {
                return;
            };
            if let Some(m) = guard.as_mut() {
                let _ = m.store.trim(&inputs, &mut evicted);
            }
        }
        drop(evicted);
    }
    SUBMISSION_TRIMMED.fetch_max(checked, Relaxed);
}

/// Diagnostics builds with `LARP_KEPT_CHECK=1` (read once): a change
/// answered from the store is still read and detiled as before, and the
/// hash of each piece it detiles is compared with the hash of what filled
/// the found texture there ([`Stored::hashes`], made at its fill and
/// carried through the card copies of the levels a change keeps). The
/// found texture is the one shown all the same.
fn kept_check() -> bool {
    #[cfg(feature = "diagnostics")]
    {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| std::env::var_os("LARP_KEPT_CHECK").is_some_and(|v| v == "1"))
    }
    #[cfg(not(feature = "diagnostics"))]
    false
}

/// How many differences [`compare`] says, each with its piece.
const DIFFERENCES_SAID: u64 = 8;
static DIFFERENCES: AtomicU64 = AtomicU64::new(0);

/// The pieces a read for the check detiled (`hashes`) against what filled
/// the found texture: counted compared and different, the first few said.
fn compare(check: &Check, handle: u64, hashes: &[((u32, u32), u64)]) {
    for &((level, slice), hash) in hashes {
        let Some(&(expected, kind, shifted)) = check.expected.as_ref().and_then(|e| e.get(&(level, slice))) else {
            add(CHECK_UNCOMPARED, 1);
            continue;
        };
        add(CHECK_COMPARED, 1);
        if expected == hash {
            continue;
        }
        add(CHECK_DIFFERENT, 1);
        let what = || {
            format!(
                "{:?}: level {level} slice {slice} read by handle {handle:#x} ({:?}, shifted {}) differs from what filled \
                 the found texture there (read by a handle {kind:?}, shifted {shifted})",
                check.name, check.kind, check.shifted
            )
        };
        if DIFFERENCES.fetch_add(1, Relaxed) < DIFFERENCES_SAID {
            tracing::debug!("kept mip textures: the check: {}", what());
        }
        premise(KEPT_DIFFERENT, what);
    }
}

// ---------------------------------------------------------------------------
// Loaded handles.

/// A loaded texture at its place (`tex_init_loaded_q`, replaced whole in
/// the front end): what [`hand_out_loaded`] takes.
#[derive(Clone, Copy, Debug)]
pub struct Loaded {
    /// The title's texture object (its address: a name for the
    /// diagnostics).
    pub texture: usize,
    /// The console description as it stands when the title creates the
    /// texture's resource (the level count cut to what its bytes hold).
    pub desc: [u32; 14],
    /// The texture's bytes in title memory, whole there (a resource's
    /// chunks are read before its place), and their size.
    pub memory: usize,
    pub size: u64,
    /// Maximum prefix the title's CPU row reader can address for this width.
    pub row_prefix_len: usize,
}

/// A loaded handle's own part of its record.
struct Loading {
    /// The texture's memory field names the handle ([`field_names`]), and
    /// whether the front end has said so once (before that the handle lives
    /// whatever names it: the title is creating its resource).
    field: bool,
    told: bool,
    /// The layer's resource objects at the handle that live
    /// (`crate::resource` `at_handle`).
    objects: u32,
    /// Original bytes, including tile padding that no GPU readback can supply.
    /// Discarded when a resource object can start changing the texture.
    row_prefix: Option<Arc<[u8]>>,
    /// Its upload while the drain has not sent it ([`sent`]): where
    /// [`level_image`] reads its levels; and whether the drain has sent its
    /// upload and exchange (its texture is in its resting state from then).
    unsent: Option<Unsent>,
    sent: bool,
    /// Its detile is on the detile thread ([`send_detile`]) and has not
    /// landed: [`level_image`] waits for that landing (outside the handles'
    /// lock) before it reads. None when the detile ran on the placing
    /// thread ([`FALLBACK`], or the older synchronous way).
    landing: Option<Arc<Land>>,
}

/// A deferred detile's landing: its thread sets the flag once its job is
/// over — landed, skipped, or lost to a panic — and every waiter is woken.
/// A waiter takes its own `Arc` of this out of the record and waits
/// without the handles' lock ([`level_image`]), so the record can go
/// before the job does ([`run_detile`]'s liveness check) without a lost
/// wake.
struct Land(Mutex<bool>, Condvar);

impl Land {
    fn fresh() -> Self {
        Land(Mutex::new(false), Condvar::new())
    }

    /// Tells the landing. Idempotent: the job's thread and its loop may
    /// both tell it.
    fn land(&self) {
        let mut done = self.0.lock().unwrap_or_else(|e| e.into_inner());
        *done = true;
        self.1.notify_all();
    }

    /// Waits for the landing. Unbounded on purpose: a detile always lands
    /// (the thread signals every end of every job), and a timeout here
    /// would hand `None` to front-end readers that take a live shown
    /// handle's `None` as unreachable (`unreached`, apps/larp mips.rs).
    fn wait(&self) {
        let mut done = self.0.lock().unwrap_or_else(|e| e.into_inner());
        while !*done {
            done = self.1.wait(done).unwrap_or_else(|e| e.into_inner());
        }
    }
}

/// A loaded handle's upload memory, kept until its upload is on the queue.
struct Unsent {
    /// Keeps the memory mapped.
    _buffer: ID3D12Resource,
    /// The mapping's start: the footprints' offsets are from there.
    base: *const u8,
    copies: Vec<(u32, D3D12_PLACED_SUBRESOURCE_FOOTPRINT)>,
}
// SAFETY: the mapping of a live upload buffer the card only reads; it is
// read under the handles' lock.
unsafe impl Send for Unsent {}

thread_local! {
    /// The loaded textures handed out on this thread since its last place
    /// ended ([`placed_pages`]): handle, memory, bytes.
    static NOTES: std::cell::RefCell<Vec<(u64, usize, usize)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// A handle for loaded texture `l`: the bytes at `l.memory` are detiled by
/// the full layout of `l.desc` (the levels and places the texture events
/// take for the description, `crate::texevents::handle_shape`) into upload
/// memory, whose upload is queued for a submission's drain; the handle
/// shows that texture from now on, and its level set never changes. The
/// texture rests in the shader-read and copy-source states
/// (`crate::texevents::Hosted::for_loaded`). Its range is noted for this
/// thread's place ([`placed_pages`]). Never 0.
///
/// The detile runs off this thread where it can: the placing thread takes
/// a snapshot of the bytes (the pages they lie in are given up to the
/// system at the place's end, `crate::streamed::give_up`) and hands it to
/// the detile thread, so a world traversal's place no longer stalls on the
/// swizzle. The handle is live and its texture shown at once, as before;
/// its bytes arrive with a later drain than they used to — the same
/// visible-but-empty window a hand-out already has until its first drain,
/// now a few submissions long. Over the snapshot budget, or where no
/// thread took the job, the detile runs here, as it always did (counted
/// by `FALLBACK`).
pub fn hand_out_loaded(l: &Loaded) -> u64 {
    let _zone = larp_tracy::zone!("mips: a loaded texture handed out");
    add(LOADED_HANDED, 1);
    let key = crate::resource::placed_desc_key(&l.desc);
    let shape = crate::texevents::handle_shape(&key, 0);
    let hosted = shape.as_deref().and_then(Hosted::for_loaded);
    let texture = l.texture;
    let bytes: &[u8] = if l.memory == 0 || l.size == 0 {
        &[]
    } else {
        // SAFETY: the title's storage read filled this range before placement.
        unsafe { std::slice::from_raw_parts(l.memory as *const u8, l.size as usize) }
    };
    let prefix_len = l.row_prefix_len.min(bytes.len());
    let row_prefix = (prefix_len != 0).then(|| Arc::from(&bytes[..prefix_len]));
    // The detile goes to the detile thread where it can (see this
    // function's doc): the snapshot's bytes are reserved against the
    // budget first, so one over-busy stretch falls back whole, and the
    // reserve is given back at every end of the job — its thread's, the
    // send's failure, and the refusals below.
    let detile_possible = hosted.is_some() && !bytes.is_empty();
    let cap = staged_cap();
    let staged = detile_possible.then(|| STAGED.fetch_add(bytes.len(), Relaxed)).unwrap_or(0);
    let defer = detile_possible && staged_fits(staged, bytes.len(), cap);
    if detile_possible && !defer {
        STAGED.fetch_sub(bytes.len(), Relaxed);
    }
    let land = defer.then(Land::fresh).map(Arc::new);
    let range = Range {
        kind: Kind::Whole,
        texinfo: l.texture,
        class: 0,
        desc: l.desc,
        first: 0,
        size: l.size,
        cpu_read: false,
        shifted: false,
        content: None,
        slot: None,
    };
    let mut record = Record {
        range,
        key,
        shown: None,
        shown_name: None,
        shown_hashes: None,
        shown_whole: false,
        target: TARGET_INIT,
        changes: VecDeque::new(),
        next_change: 0,
        cpu_image: None,
        loaded: Some(Box::new(Loading {
            field: false,
            told: false,
            objects: 0,
            row_prefix,
            unsent: None,
            sent: false,
            landing: land.clone(),
        })),
    };
    // The detile's job, made where the detile would have run: the thread
    // detiles a snapshot of the bytes; the fallback path keeps the
    // placing thread's slice and detiles below, as always.
    let mut job = defer.then(|| {
        let shape = shape.as_ref().expect("a deferred detile's shape");
        let hosted = hosted.as_ref().expect("a deferred detile's texture");
        Job {
            handle: 0,
            named: texture,
            shape: shape.clone(),
            hosted: hosted.clone(),
            bytes: Arc::from(bytes),
            mips: shape.layout().desc.mips,
            size: bytes.len(),
            land: land.expect("a deferred detile's landing"),
        }
    });
    let mut ops = Vec::new();
    match (&shape, &hosted) {
        (Some(shape), Some(hosted)) if !bytes.is_empty() => {
            record.shown = Some((0, shape.clone(), hosted.clone()));
            if job.is_none() {
                // The placing thread's own detile: the shape's whole level
                // set, from the bytes where the layout puts them.
                let mips = shape.layout().desc.mips;
                let d = detile(shape, hosted, (0, mips), 0, bytes, false, None, LOADED_BYTES, false, false);
                if d.upload.is_some() {
                    made_ahead(hosted);
                }
                let layout = shape.layout();
                let slices = if layout.desc.dimension == larp_formats::texture::Dimension::Tex3d { 1 } else { layout.slices };
                let missing = (mips * slices) as usize - d.done.len().min((mips * slices) as usize);
                if d.misplaced || missing > 0 {
                    premise(PLACE, || {
                        format!(
                            "loaded texture {texture:#x}: {missing} of its (level, slice) pieces are not in its {:#x} bytes \
                             where the layout puts them (size {:#x}): not uploaded",
                            l.size, layout.size
                        )
                    });
                }
                if let Some(Op::Upload { buffer, copies, .. }) = &d.upload
                    && let Some(loading) = record.loaded.as_mut()
                {
                    loading.unsent = Some(Unsent { _buffer: buffer.clone(), base: d.base, copies: copies.clone() });
                }
                if d.upload.is_none()
                    && let Some(loading) = record.loaded.as_mut()
                {
                    // No upload memory was cut for this detile: tell sent
                    // at once, the same telling [`publish_detiled`] makes
                    // — a reader before the first drain must not find the
                    // record with neither `unsent` nor `sent`
                    // ([`level_image`]'s readers take the card, which
                    // holds what a NO_UPLOAD hand-out's holds).
                    loading.sent = true;
                }
                ops.extend(d.upload);
                ops.push(Op::Shows { handle: 0, hosted: hosted.clone() });
            }
        }
        _ => premise(PLACE, || {
            format!(
                "the layout library knows no console layout of loaded texture {texture:#x}'s description, or it has \
                 no bytes: it is not uploaded"
            )
        }),
    }
    let inputs = TrimInputs::gather(false);
    let mut evicted = Vec::new();
    let mut need_retry = false;
    let handle = with_mips(|m| {
        let handle = insert(m, record, &inputs, &mut evicted, &mut need_retry);
        if handle == HANDLE {
            return handle;
        }
        if let (Some(shape), Some(hosted)) = (&shape, &hosted) {
            if job.is_some() {
                // The entry is the registry's at once: a view resolves to
                // the texture, whose bytes the detile thread is bringing.
                // Its upload and Shows queue with the landing's publish
                // ([`run_detile`]); a drain without them loses nothing —
                // a drain of no ops, and a handle's texture waits for no
                // op at its entry (`texevents`).
                crate::texevents::handle_shows(handle, key, 0, shape.clone(), hosted.clone());
            } else if let Some(Op::Shows { handle: h, .. }) = ops.last_mut() {
                // The entry and the ops under the queue's lock, as at a
                // change's completion: a drain takes both or neither.
                *h = handle;
                let mut queued = OPS.lock().unwrap_or_else(|e| e.into_inner());
                crate::texevents::handle_shows(handle, key, 0, shape.clone(), hosted.clone());
                queued.extend(ops);
                if !queued.is_empty() {
                    queued_now();
                }
            }
        }
        handle
    });
    drop(evicted);
    if need_retry {
        trim_outside_lock(true);
    }
    if handle == HANDLE {
        // No record was stored, so a job would find nothing: its staged
        // bytes come back here.
        if let Some(job) = job.take() {
            STAGED.fetch_sub(job.size, Relaxed);
            job.land.land();
        }
        return HANDLE;
    }
    if let Some(job) = job.as_mut() {
        job.handle = handle;
    }
    NOTES.with(|n| n.borrow_mut().push((handle, l.memory, l.size as usize)));
    if let Some(job) = job.take() {
        match send_detile(job) {
            Ok(()) => add(DEFERRED, 1),
            Err(job) => {
                // No thread took it: the old path, right here. A panic
                // of the detile does not unwind into the title's thread:
                // the record stops sending readers to wait
                // ([`detile_failed`]), the staged bytes come back, and
                // the landing is told.
                add(FALLBACK, 1);
                let landed =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_detile(&job))).is_ok();
                if !landed {
                    detile_failed(job.handle);
                }
                STAGED.fetch_sub(job.size, Relaxed);
                job.land.land();
            }
        }
    }
    NOTES.with(|n| n.borrow_mut().push((handle, l.memory, l.size as usize)));
    handle
}

/// The bytes of detiles the detile thread owes ([`send_detile`]): over the
/// budget, the detile stays on the placing thread ([`hand_out_loaded`]),
/// so one busy stretch cannot grow the snapshot backlog without bound. A
/// job's bytes come back at every end of it (its thread's loop); the
/// placing thread takes its own back wherever it does the detile itself.
static STAGED: AtomicUsize = AtomicUsize::new(0);

/// The staged-snapshot budget's ceiling, as `texevents` `BOUND` is for its
/// own queue's uploads.
const STAGED_BUDGET_MAX: usize = 256 << 20;

/// The share of the memory the host still has free that the snapshots may
/// take: an eighth of the lesser of the free physical RAM and the commit
/// headroom, so the cap is bound by what was measured, all the way to
/// zero (a 4 GiB machine with 1 GiB free stages 128 MiB; with 64 MiB
/// free, 8; with none, nothing defers), and a texture bigger than the
/// cap's room detiles on the placing thread whole ([`staged_fits`]).
const STAGED_BUDGET_SHARE: u64 = 8;

/// The staged budget now: an eighth of the lesser of the host's available
/// physical RAM and its commit headroom (`crate::host::
/// available_physical_ram` and `crate::host::available_commit_headroom`;
/// `GlobalMemoryStatusEx` under Wine numbers both — the same probe
/// `ram_idle_ms` scales its timeouts by), under the ceiling
/// [`STAGED_BUDGET_MAX`]. Physical free RAM alone would miss a commit
/// charge already standing against it, which is what pushes a host into
/// the pagefile. A probe that failed measures nothing, and nothing is
/// reserved on a measurement that failed: where neither probe answered,
/// the budget is zero — the detile stays on the placing thread, as on
/// `main`.
fn staged_cap() -> usize {
    staged_cap_for(
        crate::host::available_physical_ram(),
        crate::host::available_commit_headroom(),
    )
}

/// [`staged_cap`]'s arithmetic, pure, so the bounds hold in a test: an
/// eighth of the least the probes measured, under the ceiling — no
/// floor — and zero where nothing was measured, which stages nothing.
fn staged_cap_for(phys: Option<u64>, commit: Option<u64>) -> usize {
    let measured = match (phys, commit) {
        (Some(p), Some(c)) => p.min(c),
        (Some(p), None) => p,
        (None, Some(c)) => c,
        (None, None) => 0,
    };
    usize::try_from(measured / STAGED_BUDGET_SHARE)
        .unwrap_or(STAGED_BUDGET_MAX)
        .min(STAGED_BUDGET_MAX)
}

/// Whether `add` staged bytes fit (`staged`: the total staged now, `cap`:
/// [`staged_cap`] at the caller). A pure read: the taking back of an
/// over-budget reserve is the caller's.
fn staged_fits(staged: usize, add: usize, cap: usize) -> bool {
    staged.saturating_add(add) <= cap
}

/// A loaded detile for the detile thread: everything [`detile`] needs, the
/// snapshot instead of the title's bytes (which are given up at the
/// place's end), and the landing to tell when it is over.
struct Job {
    /// The handle, as [`insert`] made it; the job is made with 0 and the
    /// handle is written after the record is in.
    handle: u64,
    /// The texture's address, as the hand-out's premises name it.
    named: usize,
    shape: Arc<Shape>,
    hosted: Arc<Hosted>,
    bytes: Arc<[u8]>,
    mips: u32,
    /// The staged bytes to give back to the budget at the job's end.
    size: usize,
    land: Arc<Land>,
}

/// Sends a job to the detile thread (`larp-detile`, started at the first
/// one), or gives it back (`Err`) where the thread never started or the
/// send failed: the caller runs it itself, on the placing thread. (The
/// thread never leaves its `for` loop — its body catches panics and its
/// sender lives for the process — so a failure here is a spawn that
/// failed after all, or none at all; no job of a living thread is ever
/// stranded, and with it no landing is never told.)
fn send_detile(job: Job) -> Result<(), Job> {
    static THREAD: OnceLock<Option<Mutex<mpsc::Sender<Job>>>> = OnceLock::new();
    let thread = THREAD.get_or_init(|| {
        let (send, receive) = mpsc::channel::<Job>();
        let work = move || {
            crate::host::frame_thread();
            for job in receive {
                // One job's panic must not take the thread down: the jobs
                // behind it would strand their landings, and their staged
                // bytes would never come back to the budget. Whatever
                // became of the job — landed, skipped, or lost to a panic
                // — its record stops sending readers to wait
                // ([`detile_failed`]), its bytes are back, and its
                // landing is told.
                let landed =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_detile(&job))).is_ok();
                if !landed {
                    detile_failed(job.handle);
                }
                STAGED.fetch_sub(job.size, Relaxed);
                job.land.land();
            }
        };
        match std::thread::Builder::new().name("larp-detile".into()).spawn(work) {
            Ok(_) => Some(Mutex::new(send)),
            Err(e) => {
                tracing::warn!("mips: no detile thread, loaded textures detile on the placing thread: {e}");
                None
            }
        }
    });
    match thread {
        Some(send) => send_or_take(send, job),
        None => Err(job),
    }
}

/// Sends `value`, or gives it back (`Err`) where the receiver is gone.
fn send_or_take<T>(send: &Mutex<mpsc::Sender<T>>, value: T) -> Result<(), T> {
    let send = send.lock().unwrap_or_else(|e| e.into_inner());
    send.send(value).map_err(|e| e.0)
}

/// A job's detile, on the detile thread or the placing thread
/// ([`send_detile`]'s fallback): the shape's whole level set from the
/// snapshot, its upload queued with its Shows, and the `unsent` published
/// in the record for [`level_image`] until the drain. The loop that calls
/// this gives the staged bytes back and tells the landing.
fn run_detile(job: &Job) {
    // The handle may be gone already (nothing names it any more:
    // `field_names` false, or `object_gone`): then nothing is owed it —
    // not the detile, not its ops. (A hand-out's ops were queued at once
    // and could land after a free; a job runs later and knows.)
    let live = with_mips(|m| record(m, job.handle).is_ok());
    if !live {
        return;
    }
    let d = detile(&job.shape, &job.hosted, (0, job.mips), 0, &job.bytes, false, None, LOADED_BYTES, false, false);
    if d.upload.is_some() {
        made_ahead(&job.hosted);
    }
    let layout = job.shape.layout();
    let slices = if layout.desc.dimension == larp_formats::texture::Dimension::Tex3d { 1 } else { layout.slices };
    let missing = (job.mips * slices) as usize - d.done.len().min((job.mips * slices) as usize);
    if d.misplaced || missing > 0 {
        premise(PLACE, || {
            format!(
                "loaded texture {:#x}: {missing} of its (level, slice) pieces are not in its {:#x} bytes \
                 where the layout puts them (size {:#x}): not uploaded",
                job.named, job.bytes.len(), layout.size
            )
        });
    }
    let base = d.base;
    let (ops, unsent) = loaded_ops(job.handle, d.upload, base, &job.hosted);
    publish_detiled(job.handle, ops, unsent);
}

/// A finished job's publication, on the detile thread or the placing
/// thread's fallback: `unsent` into the record with its landing gone — a
/// job with no upload told sent at once, in the same step, so no reader
/// the landing wakes finds a record with neither `unsent` nor `sent`
/// (the Shows only tells the registry at its later drain) — and its ops
/// queued, and only while the same live loaded record is still
/// there. The pre-check at [`run_detile`]'s start is a cheap skip; this
/// is the guarantee: a handle released while its detile ran is owed
/// nothing (its record can no longer be found), so its ops are dropped —
/// the upload memory with them — and its staged bytes come back at the
/// caller's end of the job, as at any other. True when published.
fn publish_detiled(handle: u64, ops: Vec<Op>, unsent: Option<Unsent>) -> bool {
    with_mips(|m| match record(m, handle) {
        Ok(r) => match r.loaded.as_mut() {
            Some(l) => {
                let no_upload = unsent.is_none();
                if let Some(u) = unsent {
                    l.unsent = Some(u);
                }
                // The landing is told: no later reader of the record
                // waits for it (a waiter that took the landing's `Arc`
                // before is woken by the caller's telling all the same).
                l.landing = None;
                // With an upload, the reader goes to the record's
                // `unsent` from here. Without one — the upload could not
                // be cut, or no piece of the level set was in the
                // snapshot — the drain's `sent` is what moves a reader
                // of [`level_image`] to the card, and the Shows only
                // drains at a later submission: a reader woken by the
                // landing's telling would, before then, find nothing to
                // wait for and no upload to read. So a job with no
                // upload is told sent in the same step its landing goes:
                // from this moment the record always says one of the
                // two things a reader acts on (`unsent`, or `sent`), and
                // the undrained stretch is never observable. What such
                // a texture on the card holds is what a NO_UPLOAD
                // hand-out's holds — the defined result of a detile
                // whose upload could not be made. The drain's later
                // `sent` says the same twice.
                if no_upload {
                    l.sent = true;
                }
                // The Shows is always among the ops (with no upload
                // too): at the drain it tells the registry
                // (`texevents::handle_sent`) and remakes the showing
                // slots — there its `sent` is a second telling of what
                // the record was already told above.
                queue(ops);
                true
            }
            // Not a loaded record (a handle's kind never changes; this
            // cannot happen): nothing is owed it.
            None => false,
        },
        // The handle is gone: nothing is owed it.
        Err(_) => false,
    })
}

/// A job was lost to a panic (the detile thread's `catch_unwind`, or the
/// placing thread's own fallback): its record — if it still lives — must
/// stop sending readers to wait, and must say what they read instead.
/// Its landing goes and, its `unsent` never having been published (the
/// publication and the landing's going are one step under the lock), it
/// counts as sent with no upload: [`level_image`]'s readers take the
/// handle's texture on the card from then on, which holds what a
/// NO_UPLOAD hand-out's holds — the defined result of a detile that did
/// not land, the same class as an upload that cannot be made, and never
/// a wait.
fn detile_failed(handle: u64) {
    with_mips(|m| {
        if let Ok(r) = record(m, handle)
            && let Some(l) = r.loaded.as_mut()
        {
            l.landing = None;
            if l.unsent.is_none() {
                l.sent = true;
            }
        }
    });
}

/// The ops a loaded detile queues, and what of it goes in the record: its
/// upload first where upload memory was cut for it (with the `Unsent` the
/// record keeps until the drain), and its `Shows` always — with no upload
/// too, whose Shows at the drain tells the registry and remakes the
/// showing slots (the record itself is told sent at its publication,
/// [`publish_detiled`]).
fn loaded_ops(handle: u64, upload: Option<Op>, base: *const u8, hosted: &Arc<Hosted>) -> (Vec<Op>, Option<Unsent>) {
    let unsent = match &upload {
        Some(Op::Upload { buffer, copies, .. }) => Some(Unsent { _buffer: buffer.clone(), base, copies: copies.clone() }),
        _ => None,
    };
    let mut ops = Vec::with_capacity(2);
    if let Some(op) = upload {
        ops.push(op);
    }
    ops.push(Op::Shows { handle, hosted: hosted.clone() });
    (ops, unsent)
}

#[cfg(test)]
mod loaded_detile_tests {
    use super::{
        detile_failed, publish_detiled, send_or_take, staged_cap, staged_cap_for, staged_fits, Land, STAGED,
        STAGED_BUDGET_MAX,
    };
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    /// The budget admits a reserve up to the whole budget, refuses one
    /// byte more, and the caller's taking back leaves no trace: a refused
    /// detile must not push every later one onto the placing thread.
    #[test]
    fn the_snapshot_budget_refuses_only_what_does_not_fit() {
        let cap = STAGED_BUDGET_MAX;
        assert!(staged_fits(0, 256 << 20, cap));
        assert!(!staged_fits(1, 256 << 20, cap));
        assert!(staged_fits((256 << 20) - 1, 1, cap));
        assert!(!staged_fits((256 << 20) - 1, 2, cap));
        // One byte more than a whole budget's worth never fits.
        assert!(!staged_fits(0, (256 << 20) + 1, cap));
    }

    /// The reserve-and-give-back contract on the real budget: a fitting
    /// reserve shows in the total, a refused one is given back whole, and
    /// the budget ends where it began.
    #[test]
    fn the_snapshot_budget_leaves_no_trace_behind_a_refusal() {
        let cap = STAGED_BUDGET_MAX;
        let was = STAGED.load(Relaxed);
        let staged = STAGED.fetch_add(1 << 20, Relaxed);
        assert!(staged_fits(staged, 1 << 20, cap));
        let staged = STAGED.fetch_add((256 << 20) + 1, Relaxed);
        assert!(!staged_fits(staged, (256 << 20) + 1, cap));
        STAGED.fetch_sub((256 << 20) + 1, Relaxed);
        STAGED.fetch_sub(1 << 20, Relaxed);
        assert_eq!(STAGED.load(Relaxed), was);
    }

    /// A told landing wakes waiters that come after it (a job's thread
    /// and its loop may both tell it), and its waiters that arrived
    /// first are woken by a later telling, not before it.
    #[test]
    fn a_landing_is_told_once_and_wakes_every_waiter() {
        let land = Arc::new(Land::fresh());
        land.land();
        land.land();
        for _ in 0..4 {
            let land = land.clone();
            std::thread::spawn(move || land.wait()).join().expect("a waiter of a told landing");
        }
    }

    #[test]
    fn waiters_wait_until_a_later_landing_wakes_them() {
        let land = Arc::new(Land::fresh());
        let waiters: Vec<_> = (0..4)
            .map(|_| {
                let land = land.clone();
                std::thread::spawn(move || land.wait())
            })
            .collect();
        // A moment for the waiters to reach their wait (not needed for
        // the result: one that has not reached it yet reads the told
        // flag at once), then the landing — told twice, as the job's
        // thread and its loop both would.
        std::thread::sleep(Duration::from_millis(50));
        land.land();
        land.land();
        for waiter in waiters {
            waiter.join().expect("a woken waiter");
        }
    }

    /// A send succeeds while a receiver lives, and gives the value back
    /// (`Err`) once it does not — the caller's inline fallback, which
    /// must then give the staged bytes back and tell the landing itself.
    #[test]
    fn a_send_fails_whole_when_the_receiver_is_gone() {
        let (send, receive) = std::sync::mpsc::channel::<usize>();
        let send = Mutex::new(send);
        assert_eq!(send_or_take(&send, 7), Ok(()));
        assert_eq!(receive.recv(), Ok(7));
        drop(receive);
        assert_eq!(send_or_take(&send, 9), Err(9));
    }

    /// The next synthetic handle: a map's key is the address, and tests
    /// must not collide on it.
    static NEXT: AtomicU64 = AtomicU64::new(0xE000_0000);

    /// A synthetic loaded record, in the map: its handle (never
    /// [`super::HANDLE`]). The caller releases it with
    /// [`super::field_names`] `false` when done.
    fn a_loaded_record(landing: Option<Arc<Land>>) -> u64 {
        let desc = [7u32; 14];
        let record = super::Record {
            range: super::Range {
                kind: super::Kind::Whole,
                texinfo: NEXT.fetch_add(1 << 20, Relaxed) as usize,
                class: 0,
                desc,
                first: 0,
                size: 1 << 20,
                cpu_read: false,
                shifted: false,
                content: None,
                slot: None,
            },
            key: crate::resource::placed_desc_key(&desc),
            shown: None,
            shown_name: None,
            shown_hashes: None,
            shown_whole: false,
            target: 0,
            changes: std::collections::VecDeque::new(),
            next_change: 0,
            cpu_image: None,
            loaded: Some(Box::new(super::Loading {
                field: false,
                told: false,
                objects: 0,
                row_prefix: None,
                unsent: None,
                sent: false,
                landing,
            })),
        };
        let inputs = super::TrimInputs::gather(false);
        let mut evicted = Vec::new();
        let mut need_retry = false;
        let handle = super::with_mips(|m| super::insert(m, record, &inputs, &mut evicted, &mut need_retry));
        drop(evicted);
        assert_ne!(handle, super::HANDLE, "the synthetic record is in");
        handle
    }

    /// A detile lost to a panic stops the record's wait and says what its
    /// readers read instead: the landing gone and `sent` with no upload —
    /// the defined no-upload result, never a wait.
    #[test]
    fn a_failed_detile_stops_the_wait_and_says_what_is_read() {
        let handle = a_loaded_record(Some(Arc::new(Land::fresh())));
        let land = super::with_mips(|m| {
            let r = super::record(m, handle).expect("the record");
            r.loaded.as_ref().expect("the loaded record").landing.clone().expect("the landing")
        });
        let waiter = {
            let land = land.clone();
            std::thread::spawn(move || land.wait())
        };
        // A moment for the waiter to reach its wait (not needed for the
        // result: a waiter that has not reached it reads the told flag at
        // once), then the failure the loop's catch raises, and the
        // telling after it.
        std::thread::sleep(Duration::from_millis(50));
        detile_failed(handle);
        land.land();
        waiter.join().expect("a woken waiter");
        let seen = super::with_mips(|m| {
            let r = super::record(m, handle).expect("the record");
            let l = r.loaded.as_ref().expect("the loaded record");
            (l.landing.is_some(), l.sent, l.unsent.is_some())
        });
        assert_eq!(seen, (false, true, false), "no wait, and the defined no-upload read");
        super::field_names(handle, false);
    }

    /// A no-upload job leaves its reader no gap: its publication tells
    /// sent in the same step it tells the landing, so a waiter the
    /// landing wakes reads the card from then on — never a record with
    /// neither `unsent` nor `sent`, though the drain holding its Shows
    /// may still be submissions away.
    #[test]
    fn a_no_upload_publication_leaves_no_gap_for_its_reader() {
        let handle = a_loaded_record(Some(Arc::new(Land::fresh())));
        let land = super::with_mips(|m| {
            let r = super::record(m, handle).expect("the record");
            r.loaded.as_ref().expect("the loaded record").landing.clone().expect("the landing")
        });
        let waiter = {
            let land = land.clone();
            std::thread::spawn(move || land.wait())
        };
        // A moment for the waiter to reach its wait (not needed for the
        // result: a waiter that has not reached it reads the told flag
        // at once), then the publication of a job whose detile made no
        // upload, and the telling after it — no drain in between.
        std::thread::sleep(Duration::from_millis(50));
        assert!(publish_detiled(handle, Vec::new(), None), "published while it lives");
        land.land();
        waiter.join().expect("a woken waiter");
        let seen = super::with_mips(|m| {
            let r = super::record(m, handle).expect("the record");
            let l = r.loaded.as_ref().expect("the loaded record");
            (l.landing.is_some(), l.unsent.is_some(), l.sent)
        });
        assert_eq!(seen, (false, false, true), "no gap: the woken reader reads the card");
        super::field_names(handle, false);
    }

    /// A handle released while its detile ran is owed nothing: the
    /// publication finds no loaded record and drops the job's ops.
    #[test]
    fn a_gone_handle_is_owed_no_publication() {
        let handle = a_loaded_record(Some(Arc::new(Land::fresh())));
        assert!(publish_detiled(handle, Vec::new(), None), "published while it lives");
        super::field_names(handle, false);
        assert!(!publish_detiled(handle, Vec::new(), None), "a gone handle is owed nothing");
    }

    /// The cap's arithmetic: an eighth of the least the probes measured,
    /// under the ceiling — never past it, and bound all the way down: a
    /// small measurement makes a small cap (no floor), none at all makes
    /// a zero cap, and a zero cap stages nothing.
    #[test]
    fn the_cap_is_an_eighth_of_the_least_measurement_under_the_ceiling() {
        let m = 1u64 << 20;
        assert_eq!(staged_cap_for(Some(4 * 1024 * m), Some(2 * 1024 * m)) as u64, 256 * m, "the ceiling");
        assert_eq!(staged_cap_for(Some(2 * 1024 * m), Some(4 * 1024 * m)) as u64, 256 * m, "the ceiling");
        assert_eq!(
            staged_cap_for(Some(2 * 1024 * m), Some(2 * 1024 * m)) as u64,
            256 * m,
            "the ceiling"
        );
        assert_eq!(staged_cap_for(Some(1024 * m), Some(1024 * m)) as u64, 128 * m);
        // The low end is bound too: under pressure the cap shrinks to the
        // measurement, and nothing is owed a floor.
        assert_eq!(staged_cap_for(Some(64 * m), Some(64 * m)) as u64, 8 * m);
        assert_eq!(staged_cap_for(Some(16 * m), Some(512 * m)) as u64, 2 * m);
        assert_eq!(staged_cap_for(Some(0), Some(1 << 30)), 0, "nothing free, nothing stages");
        // The lesser of the two probes leads: commit pressure bounds the
        // reserve as physical pressure does.
        assert_eq!(staged_cap_for(Some(1 << 30), Some(128 * m)) as u64, 16 * m);
        // A probe that failed measures nothing: what the other measured
        // still bounds, and what neither measured reserves nothing — the
        // detile stays on the placing thread, as on main.
        assert_eq!(staged_cap_for(Some(1 << 30), None) as u64, 128 * m);
        assert_eq!(staged_cap_for(None, Some(512 * m)) as u64, 64 * m);
        assert_eq!(staged_cap_for(None, None), 0, "no measurement, no reserve");
        // The fits arithmetic agrees with a zero cap.
        assert!(!staged_fits(0, 1, staged_cap_for(None, None)));
        assert!(!staged_fits(0, 1, 0));
    }

    /// The live probes, on this host: whatever it has free, the cap never
    /// passes the ceiling.
    #[test]
    fn the_live_cap_never_passes_the_ceiling() {
        assert!(staged_cap() <= STAGED_BUDGET_MAX);
    }
}

/// Whether `handle` is a loaded handle that lives.
pub fn is_loaded(handle: u64) -> bool {
    with_mips(|m| record(m, handle).is_ok_and(|r| r.loaded.is_some()))
}

/// Whether the texture's memory field names loaded handle `handle`: true
/// when `tex_create_d3d_resource` has returned and kept it there, false
/// when it has not (it kept 0, or took a committed way) and from the
/// replaced `tex_release`. The handle is released when neither the field
/// nor an object of the layer's names it any more; one that nothing names
/// when the front end first says is counted. Idempotent; a handle of the
/// other kind, or one not known, is left alone.
pub fn field_names(handle: u64, names: bool) {
    with_mips(|m| {
        let Ok(r) = record(m, handle) else { return };
        let Some(l) = r.loaded.as_mut() else { return };
        let first = !l.told;
        l.told = true;
        l.field = names;
        if l.field || l.objects > 0 {
            return;
        }
        if first {
            add(UNNAMED, 1);
        }
        add(LOADED_RELEASED, 1);
        free(m, handle);
    });
}

/// The answer to an object asked for at a handle (`crate::resource`
/// `create_at_address`, device method 0x428).
pub(crate) enum AtHandle {
    /// A mip handle, or one not known: success with no object, as before.
    Mip,
    /// A loaded handle: an object whose texture is this one, in this
    /// resting state (a host resource state).
    Loaded(ID3D12Resource, u32),
    /// Refused (said).
    Refused,
}

/// An object of description `words` in initial layout `layout` (the title's
/// barrier layout) asked for at `handle`. At a loaded handle the object
/// names the handle from here until [`object_gone`] (also when its texture
/// cannot be made: then it is gone here).
pub(crate) fn object_asked(handle: u64, words: &[u32; 14], layout: u32) -> AtHandle {
    let hosted = with_mips(|m| {
        let r = match record(m, handle) {
            Ok(r) => r,
            Err(kind) => {
                add(OBJECTS_ASKED, 1);
                premise(kind, || format!("a resource object asked for at {handle:#x}"));
                return Err(AtHandle::Mip);
            }
        };
        if r.loaded.is_none() {
            add(OBJECTS_ASKED, 1);
            return Err(AtHandle::Mip);
        }
        let texinfo = r.range.texinfo;
        // The description's layout word (11) names how the memory at the
        // address is tiled. The title leaves it 0 where the place named
        // one, in the place's own tracked path (`tex_create_d3d_resource`,
        // its description made with no swizzle allowed, 0x14193E066) and in
        // the promotion of a placed texture
        // (`tex_ensure_d3d_resource_at_address` 0x1456F7FC0): the object is
        // of the same texels, which the handle's texture holds detiled, so
        // a 0 there is the handle's own.
        let mut asked = crate::resource::placed_desc_key(words);
        if asked[11] == 0 {
            asked[11] = r.key[11];
        }
        if asked != r.key {
            premise(OTHER_DESC, || {
                format!(
                    "a resource object asked for at loaded handle {handle:#x} (texture {texinfo:#x}) with description \
                     {words:x?}, not the handle's {:x?}: refused",
                    r.key
                )
            });
            return Err(AtHandle::Refused);
        }
        // The layouts that write: render target, unordered access, depth
        // write, copy and resolve destination, and the queue-specific
        // unordered access and copy destination ones.
        const WRITES: [u32; 9] = [2, 3, 4, 8, 10, 20, 23, 26, 29];
        if WRITES.contains(&layout) {
            premise(LAYOUT, || {
                format!(
                    "a resource object asked for at loaded handle {handle:#x} (texture {texinfo:#x}) in layout {layout}, \
                     which writes"
                )
            });
        }
        let Some((_, _, hosted)) = r.shown.clone() else {
            premise(PLACE, || format!("a resource object asked for at loaded handle {handle:#x}, which has no texture: refused"));
            return Err(AtHandle::Refused);
        };
        if let Some(l) = r.loaded.as_mut() {
            l.objects += 1;
        }
        Ok(hosted)
    });
    let hosted = match hosted {
        Ok(hosted) => hosted,
        Err(answer) => return answer,
    };
    // Made outside the handles' lock (the object names the handle already,
    // so it lives meanwhile).
    match hosted.texture(crate::texevents::Maker::Slot) {
        Some(texture) => {
            // The reference acquired above pins the record. Invalidate before
            // publishing the object, even if it starts in a read-only layout.
            with_mips(|m| {
                if let Ok(r) = record(m, handle)
                    && let Some(l) = r.loaded.as_mut()
                {
                    l.row_prefix = None;
                }
            });
            add(OBJECTS_MADE, 1);
            AtHandle::Loaded(texture.clone(), hosted.rest().0 as u32)
        }
        None => {
            premise(PLACE, || format!("a resource object asked for at loaded handle {handle:#x}, whose texture the host did not make: refused"));
            object_gone(handle);
            AtHandle::Refused
        }
    }
}

/// The layer's object at loaded handle `handle` is gone (the title's last
/// Release landed, or the object was refused): it names the handle no
/// more.
pub(crate) fn object_gone(handle: u64) {
    with_mips(|m| {
        let Ok(r) = record(m, handle) else { return };
        let Some(l) = r.loaded.as_mut() else { return };
        l.objects = l.objects.saturating_sub(1);
        if !l.told || l.field || l.objects > 0 {
            return;
        }
        add(LOADED_RELEASED, 1);
        free(m, handle);
    });
}

/// The title mapped the layer's object at loaded handle `handle`: it is
/// given the handle, which faults where it is used as an address.
pub(crate) fn object_mapped(handle: u64) {
    premise(MAPPED, || format!("the resource object at loaded handle {handle:#x} was mapped: given the handle"));
}

/// A texture view (`view`) or object of the title's, of description `desc`,
/// at `address` in the streaming arena. A resource's texture there is a
/// loaded texture, at its handle; the title's kind-3 external allocations
/// are in the arena too and hold textures of their own at their address
/// (the video planes, the composed sets, the render targets made in them),
/// which no place
/// covers. So the premise is broken by a texture in a resource's physical
/// chunk: one already placed (a streamed final range,
/// `crate::streamed::placed`), or one this thread's place is making, which
/// is known only at its end ([`placed_arena_textures`]): the texture is
/// noted for this thread until then.
pub(crate) fn arena_texture(address: u64, view: bool, desc: &[u32; 14]) {
    if crate::finals::in_class(crate::finals::Class::Streamed, address as usize) {
        in_chunk(address, view, desc);
        return;
    }
    ARENA_NOTES.with(|n| {
        let mut n = n.borrow_mut();
        if n.len() == ARENA_NOTED {
            n.pop_front();
        }
        n.push_back((address, view, *desc));
    });
}

/// At the end of a place on this thread (`crate::streamed::placed`, with
/// the place's physical chunks): the arena textures noted on this thread
/// since its last place that lie in one of them break the premise; the
/// notes go, whatever they were.
pub(crate) fn placed_arena_textures(chunks: &[(usize, usize)]) {
    let notes = ARENA_NOTES.with(|n| std::mem::take(&mut *n.borrow_mut()));
    for (address, view, desc) in notes {
        let at = address as usize;
        if chunks.iter().any(|&(c, n)| at >= c && at - c < n) {
            in_chunk(address, view, &desc);
        }
    }
}

/// A texture of the title's in a resource's chunk ([`arena_texture`]).
/// Beside the premise's count, each kind and description is said the first
/// time it is seen, so a run names what the title makes there (the first
/// [`ARENA_SAID`] of them).
fn in_chunk(address: u64, view: bool, desc: &[u32; 14]) {
    let kind = if view { "view" } else { "object" };
    premise(ARENA, || format!("a texture {kind} at {address:#x}, in a resource's chunk, of description {desc:x?}"));
    let mut seen = ARENA_SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if seen.len() < ARENA_SAID && seen.insert((view, *desc)) {
        tracing::debug!(
            "mip handles: a texture {kind} in a resource's chunk of a description not seen there before \
             (number {} of at most {ARENA_SAID} said): at {address:#x}, description {desc:x?}",
            seen.len()
        );
    }
}

/// How many distinct textures in a resource's chunk [`in_chunk`] says.
const ARENA_SAID: usize = 64;
static ARENA_SEEN: Mutex<BTreeSet<(bool, [u32; 14])>> = Mutex::new(BTreeSet::new());

/// The arena textures a thread notes at most until its next place ends:
/// the oldest go first (a thread that never places, a view writer, holds
/// no more).
const ARENA_NOTED: usize = 256;

thread_local! {
    /// The arena textures not in a placed chunk made on this thread since
    /// its last place ended ([`arena_texture`]): address, view, description.
    static ARENA_NOTES: std::cell::RefCell<VecDeque<(u64, bool, [u32; 14])>> =
        const { std::cell::RefCell::new(VecDeque::new()) };
}

/// The drain sent the uploads queued ahead of `handle`'s exchange
/// (`Host::mips_send`, after its list is on the graphics queue): a loaded
/// handle's levels are read on the card from here on ([`level_image`]),
/// and its upload memory goes.
pub(crate) fn sent(handle: u64) {
    with_mips(|m| {
        if let Ok(r) = record(m, handle)
            && let Some(l) = r.loaded.as_mut()
        {
            l.unsent = None;
            l.sent = true;
        }
    });
}

/// A reader's plain image of title level `level` of loaded handle
/// `handle`'s texture: tight rows (of blocks), slices in order. From its
/// upload memory while the drain has not sent its upload; else copied on
/// the card into a read-back buffer by a list of the layer's own on the
/// graphics queue, behind the upload, with a fence of its own, which this
/// thread waits for (`Host::read_now`). The texture is in its resting
/// state, which a copy reads, as no list moves a texture with no object.
/// None, with the premise said: not a live loaded handle, a texture with a
/// resource object (its state is the title's lists'), a level not held.
pub fn level_image(handle: u64, level: u32) -> Option<CpuImage> {
    let _zone = larp_tracy::zone!("mips: a loaded level's image");
    enum Got {
        Image(CpuImage),
        Card(Arc<Hosted>, Plan),
    }
    let got = loop {
        let looked = with_mips(|m| -> Result<Option<Got>, Arc<Land>> {
            let r = match record(m, handle) {
                Ok(r) => r,
                Err(kind) => {
                    premise(kind, || format!("level_image({handle:#x}, {level})"));
                    return Ok(None);
                }
            };
            let texinfo = r.range.texinfo;
            let Some(l) = r.loaded.as_ref() else {
                premise(OTHER_KIND, || format!("level_image({handle:#x}, {level}) of a mip handle"));
                return Ok(None);
            };
            if l.objects > 0 {
                premise(READ_OBJECT, || {
                    format!("level {level} of loaded texture {texinfo:#x} (handle {handle:#x}) asked for: it has a resource object")
                });
                return Ok(None);
            }
            let Some((_, shape, hosted)) = r.shown.clone() else {
                premise(NOT_READ, || format!("level {level} of loaded handle {handle:#x} asked for: it has no texture"));
                return Ok(None);
            };
            let Some(plan) = plan(&shape, &hosted, level) else {
                premise(NOT_READ, || format!("level {level} of loaded handle {handle:#x} asked for: it does not hold it"));
                return Ok(None);
            };
            // A deferred detile ([`hand_out_loaded`]) may still be running:
            // take its landing out and wait for it outside the handles'
            // lock, then look again.
            if let Some(land) = l.landing.clone() {
                return Err(land);
            }
            match &l.unsent {
                Some(u) => {
                    // Each piece where the detiling put it.
                    let mut at = Vec::with_capacity(plan.parts.len());
                    for &(sub, _) in &plan.parts {
                        let Some(&(_, f)) = u.copies.iter().find(|c| c.0 == sub) else {
                            premise(NOT_READ, || {
                                format!("level {level} of loaded handle {handle:#x} asked for: subresource {sub} was not detiled")
                            });
                            return Ok(None);
                        };
                        at.push((sub, f));
                    }
                    // SAFETY: the upload memory's mapping holds each footprint
                    // (the buffer is kept under the lock held here).
                    let bytes = unsafe { tight(u.base, &at, plan.rows, plan.row_bytes) };
                    add(IMAGES_UPLOAD, 1);
                    Ok(Some(Got::Image(plan.image(bytes))))
                }
                None if l.sent => Ok(Some(Got::Card(hosted, plan))),
                None => {
                    premise(NOT_READ, || format!("level {level} of loaded handle {handle:#x} asked for: it had no upload memory"));
                    Ok(None)
                }
            }
        });
        match looked {
            Ok(got) => break got,
            Err(land) => {
                // The wait is unbounded on purpose: a job always lands (its
                // thread tells every end of every job — landed, skipped, or
                // lost to a panic), and a timeout here would hand `None` to
                // front-end readers that take a live shown handle's `None`
                // as unreachable (`unreached`, apps/larp mips.rs).
                let began = std::time::Instant::now();
                land.wait();
                add(LANDING_US, u64::try_from(began.elapsed().as_micros()).unwrap_or(u64::MAX));
            }
        }
    };
    let Some(got) = got else { return None };
    let (hosted, plan) = match got {
        Got::Image(image) => return Some(image),
        Got::Card(hosted, plan) => (hosted, plan),
    };
    let began = std::time::Instant::now();
    let read = crate::host::host()
        .zip(hosted.made())
        .and_then(|(host, texture)| host.read_now(texture, &plan.parts, plan.total));
    add(WAIT_US, began.elapsed().as_micros() as u64);
    let Some(bytes) = read else {
        premise(NOT_READ, || format!("level {level} of loaded handle {handle:#x} could not be read back from the card"));
        return None;
    };
    add(IMAGES_CARD, 1);
    // SAFETY: the read-back buffer's bytes hold each footprint.
    let bytes = unsafe { tight(bytes.as_ptr(), &plan.parts, plan.rows, plan.row_bytes) };
    Some(plan.image(bytes))
}

/// Share the original row prefix if it covers the request (or the entire
/// placement, for a short texture). A resource object permanently invalidates
/// this snapshot even after its last Release. Readers keep their own reference.
pub fn placed_row_prefix(handle: u64, len: usize) -> Option<Arc<[u8]>> {
    with_mips(|m| {
        let r = record(m, handle).ok()?;
        let bytes = r.loaded.as_ref()?.row_prefix.as_ref()?;
        (bytes.len() >= len.min(r.range.size as usize)).then(|| bytes.clone())
    })
}

/// The first `len` bytes of loaded handle `handle`'s memory as the title
/// placed them (fewer where the texture is smaller), for title code that
/// reads a texture's memory itself, with no layout object (`apps/larp`
/// `mips.rs` `rows_from_memory`): the plain images ([`level_image`]) of the
/// levels that begin there, each put back by the layout the bytes came in
/// (`larp_formats::texture::Layout::tile`). What the layout leaves
/// between levels is zero. None, with the premise said: not a live loaded
/// handle, a level's image not to be had, a layout with no address for an
/// element.
pub fn memory_start(handle: u64, len: usize) -> Option<Vec<u8>> {
    let _zone = larp_tracy::zone!("mips: a loaded texture's memory rebuilt");
    let layout = with_mips(|m| match record(m, handle) {
        Ok(r) if r.loaded.is_some() => r.shown.as_ref().map(|(_, shape, _)| shape.layout().clone()),
        _ => None,
    });
    let Some(layout) = layout else {
        premise(NOT_READ, || format!("the memory of loaded handle {handle:#x} asked for: it has no texture"));
        return None;
    };
    let len = len.min(layout.size as usize);
    let three_d = layout.desc.dimension == larp_formats::texture::Dimension::Tex3d;
    let slices = if three_d { 1 } else { layout.slices };
    let mut tiled = vec![0u8; layout.size as usize];
    for level in 0..layout.desc.mips.min(layout.mips.len() as u32) {
        let mut image = None;
        for slice in 0..slices {
            if place(&layout, level, slice).0 >= len as u64 {
                continue;
            }
            if image.is_none() {
                image = Some(level_image(handle, level)?);
            }
            let i = image.as_ref()?;
            let slice_bytes = i.row_bytes as usize * i.rows as usize;
            let rows = if three_d { i.bytes.get(..) } else { i.bytes.get(slice as usize * slice_bytes..) };
            let put = rows.map(|rows| layout.tile(&mut tiled, level, slice, rows, i.row_bytes as usize, slice_bytes));
            if !matches!(put, Some(Ok(()))) {
                premise(NOT_READ, || {
                    format!("the memory of loaded handle {handle:#x} asked for: level {level} of slice {slice} is not put back by its layout ({put:?})")
                });
                return None;
            }
        }
    }
    tiled.truncate(len);
    Some(tiled)
}

/// A level's subresources, one per slice, and their footprints packed in a
/// read-back buffer of `total` bytes; the rows of each depth slice of a
/// subresource and the bytes of a row with no padding; the level's size.
struct Plan {
    parts: Vec<(u32, D3D12_PLACED_SUBRESOURCE_FOOTPRINT)>,
    total: u64,
    rows: u32,
    row_bytes: u32,
    width: u32,
    height: u32,
    depth: u32,
}

impl Plan {
    fn image(&self, bytes: Vec<u8>) -> CpuImage {
        CpuImage {
            bytes: bytes.into(),
            width: self.width,
            height: self.height,
            depth: self.depth,
            row_bytes: self.row_bytes,
            rows: self.rows,
        }
    }
}

/// The [`Plan`] of title level `level` of `hosted` (of `shape`).
fn plan(shape: &Shape, hosted: &Hosted, level: u32) -> Option<Plan> {
    let host = crate::host::host()?;
    let d = hosted.desc();
    let three_d = d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D;
    let slices = if three_d { 1 } else { u32::from(d.DepthOrArraySize).max(1) };
    let (base, _) = shape.levels();
    let mut parts = Vec::with_capacity(slices as usize);
    let (mut total, mut rows, mut row_bytes) = (0u64, 0u32, 0u64);
    for slice in 0..slices {
        let sub = subresource(shape, hosted, level, slice)?;
        let mut f = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
        let mut bytes = 0u64;
        total = total.next_multiple_of(PLACEMENT);
        // SAFETY: outputs for one subresource.
        unsafe {
            host.device.GetCopyableFootprints(d, sub, 1, total, Some(&mut f), Some(&mut rows), Some(&mut row_bytes), Some(&mut bytes));
        }
        if bytes == u64::MAX || bytes == 0 {
            return None;
        }
        total += bytes;
        parts.push((sub, f));
    }
    let host_level = level.checked_sub(base)?;
    let depth = if three_d { (u32::from(d.DepthOrArraySize) >> host_level).max(1) } else { slices };
    Some(Plan {
        parts,
        total,
        rows,
        row_bytes: u32::try_from(row_bytes).ok()?,
        width: u32::try_from((d.Width >> host_level).max(1)).ok()?,
        height: (d.Height >> host_level).max(1),
        depth,
    })
}

/// The pieces `parts` (footprints from `base`) as one plain image: per
/// piece, per depth slice, `rows` rows of `row_bytes`.
///
/// # Safety
/// `base` holds every footprint.
unsafe fn tight(base: *const u8, parts: &[(u32, D3D12_PLACED_SUBRESOURCE_FOOTPRINT)], rows: u32, row_bytes: u32) -> Vec<u8> {
    let (rows, row_bytes) = (rows as usize, row_bytes as usize);
    let mut out = Vec::with_capacity(parts.iter().map(|(_, f)| f.Footprint.Depth as usize * rows * row_bytes).sum());
    for (_, f) in parts {
        let pitch = f.Footprint.RowPitch as usize;
        for row in 0..f.Footprint.Depth as usize * rows {
            // SAFETY: the caller's.
            let from = unsafe { std::slice::from_raw_parts(base.add(f.Offset as usize + row * pitch), row_bytes) };
            out.extend_from_slice(from);
        }
    }
    out
}

/// At the end of a place on this thread (`crate::streamed::placed`, with
/// the place's chunks, title addresses and bytes): the 4 KiB pages of the
/// streaming arena that lie wholly inside the ranges of the loaded
/// textures handed out on this thread since its last place, ranges that
/// touch taken as one, sorted and apart. A range is taken only while its
/// handle lives and when it lies inside one of the chunks and the arena;
/// the thread's notes go here whatever they were.
pub(crate) fn placed_pages(chunks: &[(usize, usize)]) -> Vec<(usize, usize)> {
    const SMALL: usize = 4096;
    let notes = NOTES.with(|n| std::mem::take(&mut *n.borrow_mut()));
    if notes.is_empty() {
        return Vec::new();
    }
    let live: Vec<bool> = with_mips(|m| notes.iter().map(|&(h, ..)| record(m, h).is_ok_and(|r| r.loaded.is_some())).collect());
    let mut ranges = Vec::with_capacity(notes.len());
    for (&(_, at, len), live) in notes.iter().zip(live) {
        if !crate::pager::in_arena(at, len.max(1)) {
            add(OUTSIDE_ARENA, 1);
            add(OUTSIDE_BYTES, len as u64);
            continue;
        }
        if !live || !chunks.iter().any(|&(c, n)| at >= c && at + len <= c + n) {
            add(NOTES_UNUSED, 1);
            continue;
        }
        ranges.push((at, at + len));
    }
    ranges.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());
    for (a, b) in ranges {
        match merged.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => merged.push((a, b)),
        }
    }
    let noted: usize = merged.iter().map(|&(a, b)| b - a).sum();
    let pages: Vec<(usize, usize)> = merged
        .into_iter()
        .filter_map(|(a, b)| {
            let (a, b) = (a.next_multiple_of(SMALL), b / SMALL * SMALL);
            (a < b).then_some((a, b))
        })
        .collect();
    let given: usize = pages.iter().map(|&(a, b)| b - a).sum();
    add(SHARED_BYTES, (noted - given) as u64);
    pages
}

/// Bytes of loaded textures' pages given up since the start ([`given_up`]),
/// in every build.
static GIVEN_UP: AtomicU64 = AtomicU64::new(0);

/// The pages [`placed_pages`] gave were given up to the system: `discarded`
/// bytes by `DiscardVirtualMemory`, `reset` by `MEM_RESET`, `refused` by
/// neither (said once).
pub(crate) fn given_up(discarded: u64, reset: u64, refused: u64) {
    GIVEN_UP.fetch_add(discarded + reset, Relaxed);
    add(DISCARDED_BYTES, discarded);
    add(RESET_BYTES, reset);
    if refused > 0 {
        premise(NOT_GIVEN, || format!("{refused:#x} bytes of loaded textures' pages the system would not take back"));
    }
}

/// [`GIVEN_UP`].
pub(crate) fn given_up_bytes() -> u64 {
    GIVEN_UP.load(Relaxed)
}

/// The premises ([`premise`]): a handle not known (not of a handle's
/// shape, or never handed out); used after its release; a view or object
/// of another description than the handle's; bytes landing past a
/// buffer, at a handle, or twice in a buffer (requests that overlap); a
/// buffer never completed; a level's place in the layout disagreeing with a read
/// or a loaded texture's bytes; a read or issue with no change open; a
/// handle of one kind used as the other; an object at a loaded handle in a
/// layout that writes; a loaded handle's object mapped; a texture view or
/// object in the streaming arena; a CPU reader's texture with an object; a
/// level not read back; pages the system would not take back; of the kept
/// textures (module comment): a mip texture with no name; a name found
/// with another description; a read of a change answered from the store; a
/// piece detiled again that differs from what filled the found texture; no
/// budget reported for the card.
const UNKNOWN: usize = 0;
const STALE: usize = 1;
const OTHER_DESC: usize = 2;
const OUTSIDE: usize = 3;
const UNLANDED: usize = 4;
const PLACE: usize = 5;
const NO_CHANGE: usize = 6;
const OTHER_KIND: usize = 7;
const LAYOUT: usize = 8;
const MAPPED: usize = 9;
const ARENA: usize = 10;
const READ_OBJECT: usize = 11;
const NOT_READ: usize = 12;
const NOT_GIVEN: usize = 13;
const KEPT_UNNAMED: usize = 14;
const KEPT_OTHER_DESC: usize = 15;
const KEPT_READ: usize = 16;
const KEPT_DIFFERENT: usize = 17;
const KEPT_NO_BUDGET: usize = 18;
const PREMISES: usize = 19;
const PREMISE_NAMES: [&str; PREMISES] = [
    "a handle not known",
    "a handle used after its release",
    "a view or an object of another description than the handle's",
    "bytes landing past a transient buffer, at a handle, or twice in a buffer",
    "a buffer never completed (a view of levels whose reads have not landed, a release with reads to land, a failed read)",
    "a level's place in the layout disagreeing with a read's or a loaded texture's bytes or size",
    "a read or an issue with no change open",
    "a handle of one kind used as the other (a mip handle's call with a loaded handle, or the reverse)",
    "a resource object at a loaded handle asked for in a layout that writes",
    "a loaded handle's resource object mapped",
    "a texture view or object in a resource's chunk of the streaming arena (must be none: loaded textures are at their handles)",
    "a CPU reader's loaded texture with a resource object (its state is the title's lists')",
    "a loaded texture's level not read back",
    "loaded textures' pages the system would not take back",
    "a mip texture with no name (no file record for its texinfo, or the texinfo before its file's table): never kept",
    "a name found in the store with another description than the change's (the name does not name one texture)",
    "a read made for a change answered from the store",
    "a piece of a found texture detiled again differs from what filled it (LARP_KEPT_CHECK; expected 0)",
    "no budget reported for the card's memory (nothing is kept)",
];
/// Since the start, in every build.
static WRONG: [AtomicU64; PREMISES] = [const { AtomicU64::new(0) }; PREMISES];

/// A premise of the design found wrong: counted, said once per kind (with
/// `what`), in every build.
fn premise(kind: usize, what: impl FnOnce() -> String) {
    if WRONG[kind].fetch_add(1, Relaxed) == 0 {
        tracing::warn!(
            "mip handles: a premise is wrong: {}: {} (said once; counted in the line \"mip handles: premises\")",
            PREMISE_NAMES[kind],
            what()
        );
    }
}

// Per-frame counts (diagnostics builds).
const HANDED_WHOLE: usize = 0;
const HANDED_IN_PLACE: usize = 1;
const GROWN: usize = 2;
const SHRUNK: usize = 3;
const RELEASED: usize = 4;
const READS: usize = 5;
const READ_BYTES: usize = 6;
const DETILED_BYTES: usize = 7;
const CARD_COPIES: usize = 8;
const CARD_BYTES: usize = 9;
const VIEWS: usize = 10;
const VIEWS_DEVICE: usize = 11;
const EXCHANGED: usize = 12;
const SLOTS_REMADE: usize = 13;
const OBJECTS_ASKED: usize = 14;
const NO_UPLOAD: usize = 15;
const NOT_DETILED: usize = 16;
const LOADED_HANDED: usize = 17;
const LOADED_RELEASED: usize = 18;
const LOADED_BYTES: usize = 19;
const UNNAMED: usize = 20;
const OBJECTS_MADE: usize = 21;
const IMAGES_UPLOAD: usize = 22;
const IMAGES_CARD: usize = 23;
const WAIT_US: usize = 24;
const DISCARDED_BYTES: usize = 25;
const RESET_BYTES: usize = 26;
const SHARED_BYTES: usize = 27;
const OUTSIDE_ARENA: usize = 28;
const OUTSIDE_BYTES: usize = 29;
const NOTES_UNUSED: usize = 30;
const FROM_SHOWN: usize = 31;
const FROM_KEPT: usize = 32;
const NOT_FOUND: usize = 33;
const READS_SAVED: usize = 34;
const READ_BYTES_SAVED: usize = 35;
const KEPT_ENTERED: usize = 36;
const DROPPED: usize = 37;
const DROPPED_BYTES: usize = 38;
const SUPERSEDED: usize = 39;
const NOT_INDEXED: usize = 40;
const CHECK_COMPARED: usize = 41;
const CHECK_DIFFERENT: usize = 42;
const CHECK_UNCOMPARED: usize = 43;
/// Loaded textures whose detile went to the detile thread
/// ([`send_detile`]).
const DEFERRED: usize = 44;
/// Loaded textures detiled on the placing thread: over the staged budget
/// ([`staged_fits`]), or where the thread did not take the job.
const FALLBACK: usize = 45;
/// Microseconds title threads spent waiting for a deferred detile to land
/// ([`level_image`]).
const LANDING_US: usize = 46;
const EARLY_MADE: usize = 47;
const EARLY_NOT_MADE: usize = 48;
const EARLY_ALREADY: usize = 49;
const EARLY_UNHELD: usize = 50;
const EARLY_HELD_BACK: usize = 51;
const EARLY_FULL: usize = 52;
const EARLY_NO_THREAD: usize = 53;
const EARLY_PANICKED: usize = 54;
const EARLY_HELD_BYTES: usize = 55;
const COUNTS: usize = 56;

static FRAME: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];

#[inline]
fn add(i: usize, n: u64) {
    #[cfg(feature = "diagnostics")]
    FRAME[i].fetch_add(n, Relaxed);
    #[cfg(not(feature = "diagnostics"))]
    let _ = (i, n, &FRAME);
}

/// The drain made `n` slots showing a handle again (`Host::texture_send`).
pub(crate) fn remade(n: u64) {
    add(SLOTS_REMADE, n);
}

/// The periodic line, beside the allocator's (`crate::host`): in a
/// diagnostics build the handles' counts per frame; in every build the
/// premises found wrong since the start, when one of the counts moved since
/// the line last said them.
pub(crate) fn line(frames: f64) {
    #[cfg(feature = "diagnostics")]
    {
        let c: [f64; COUNTS] = std::array::from_fn(|i| FRAME[i].swap(0, Relaxed) as f64 / frames);
        let mb = |i: usize| c[i] / 1e6;
        if c.iter().any(|&n| n > 0.0) {
            let (live, buffers) = with_mips(|m| (m.slots.iter().filter(|s| s.record.is_some()).count(), m.buffers.len()));
            tracing::debug!(
                "mip handles per frame: handed out {:.2} whole, {:.2} in place; level sets grown {:.2}, shrunk {:.2}; \
                 released {:.2}; reads into transient buffers {:.2}, {:.2} MB; detiled {:.2} MB (reads with no upload \
                 memory {:.2}, slices not detiled {:.2}); card copies {:.1} subresources, {:.2} MB; views of handles \
                 {:.1}, through device 0x230 {:.2}; textures exchanged {:.2}, slots made again {:.1}; resource \
                 objects asked for at a handle {:.2}; now {live} handles, {buffers} buffers waiting for bytes",
                c[HANDED_WHOLE],
                c[HANDED_IN_PLACE],
                c[GROWN],
                c[SHRUNK],
                c[RELEASED],
                c[READS],
                mb(READ_BYTES),
                mb(DETILED_BYTES),
                c[NO_UPLOAD],
                c[NOT_DETILED],
                c[CARD_COPIES],
                mb(CARD_BYTES),
                c[VIEWS],
                c[VIEWS_DEVICE],
                c[EXCHANGED],
                c[SLOTS_REMADE],
                c[OBJECTS_ASKED],
            );
            let images = c[IMAGES_CARD].max(f64::MIN_POSITIVE);
            tracing::debug!(
                "loaded handles per frame: handed out {:.2}, released {:.2} ({:.2} named by nothing when made); detiled at the place {:.2} MB ({:.2} handed to the detile thread, {:.2} on the placing thread, {:.3} ms spent at landings); staged at the detile thread {:.3} MB of a {:.3} MB cap; resource objects made at a handle {:.2}; level images from upload memory {:.2}, read back from the card {:.2} (waited {:.3} ms each); pages given up {:.3} MB (discarded {:.3}, reset {:.3}); texture bytes on shared pages {:.3} MB; textures outside the arena {:.2} ({:.3} MB); noted textures not taken (released, or outside the place's chunks) {:.2}",
                c[LOADED_HANDED],
                c[LOADED_RELEASED],
                c[UNNAMED],
                mb(LOADED_BYTES),
                c[DEFERRED],
                c[FALLBACK],
                c[LANDING_US] / 1e3,
                STAGED.load(Relaxed) as f64 / 1e6,
                staged_cap() as f64 / 1e6,
                c[OBJECTS_MADE],
                c[IMAGES_UPLOAD],
                c[IMAGES_CARD],
                c[WAIT_US] / 1e3 / images,
                mb(DISCARDED_BYTES) + mb(RESET_BYTES),
                mb(DISCARDED_BYTES),
                mb(RESET_BYTES),
                mb(SHARED_BYTES),
                c[OUTSIDE_ARENA],
                mb(OUTSIDE_BYTES),
                c[NOTES_UNUSED],
            );
        }
        let [waits, wait_ns, wait_most_ns] = crate::texevents::early_waits();
        if (EARLY_MADE..=EARLY_HELD_BYTES).any(|i| c[i] > 0.0) || waits > 0 {
            let u = crate::texevents::early_undrained();
            tracing::debug!(
                "mip handles' textures made early per frame: made {:.2}, the host had no memory for {:.2} (left to the \
                 drain), made already {:.2}, held by nothing {:.2}; not made early: {EARLY_MOST} made early waiting \
                 for their drain {:.2}, {} MB of them {:.2}, the queue full {:.2}, no thread {:.2}; panics {:.2}; made \
                 early and not drained now {} ({:.1} MB), at most {} and {:.1} MB; drains that waited for one being \
                 made early {:.3} ({waits} in all, {:.1} us each, at most {:.1} us)",
                c[EARLY_MADE],
                c[EARLY_NOT_MADE],
                c[EARLY_ALREADY],
                c[EARLY_UNHELD],
                c[EARLY_HELD_BACK],
                EARLY_BYTES_MOST >> 20,
                c[EARLY_HELD_BYTES],
                c[EARLY_FULL],
                c[EARLY_NO_THREAD],
                c[EARLY_PANICKED],
                u.count,
                u.bytes as f64 / 1048576.0,
                u.count_most,
                u.bytes_most as f64 / 1048576.0,
                waits as f64 / frames,
                wait_ns as f64 / 1e3 / waits.max(1) as f64,
                wait_most_ns as f64 / 1e3,
            );
        }
        let (kept, kept_bytes, stored) = with_mips(|m| (m.store.kept.len(), m.store.kept_bytes, m.store.by_name.len()));
        let found = [FROM_SHOWN, FROM_KEPT, NOT_FOUND, KEPT_ENTERED, DROPPED, CHECK_COMPARED, CHECK_UNCOMPARED];
        if kept > 0 || found.iter().any(|&i| c[i] > 0.0) {
            let card = crate::cardmem::figures().map_or("not reported".to_owned(), |f| {
                let heaps = crate::texheap::bytes().map_or(String::new(), |[heaps, taken]| {
                    format!(
                        "; the host textures' heaps: {} MB, {} MB of them free ({} MB asked free by the budget now)",
                        heaps >> 20,
                        heaps.saturating_sub(taken) >> 20,
                        f.trim_asked(crate::cardmem::trim_capped()) >> 20
                    )
                });
                format!(
                    "{} MB in use against a target of {} MB (a budget of {} MB, the reserve {} MB){heaps}",
                    f.used >> 20,
                    f.target() >> 20,
                    f.budget >> 20,
                    f.reserve() >> 20
                )
            });
            tracing::debug!(
                "kept mip textures per frame: changes answered from a shown texture {:.2}, from a kept one {:.2}, not \
                 found {:.2}; reads not made {:.2}, {:.2} MB; textures kept {:.2}, dropped for the limit {:.2} ({:.2} \
                 MB), kept ones replaced by a new texture of their name {:.2}, new textures of a name shown elsewhere \
                 (not indexed) {:.2}; the check: pieces compared {:.1}, different {:.2} (expected 0), with nothing to \
                 compare {:.1}; now {kept} kept textures, {:.1} MB, {} shown; the card: {card}",
                c[FROM_SHOWN],
                c[FROM_KEPT],
                c[NOT_FOUND],
                c[READS_SAVED],
                mb(READ_BYTES_SAVED),
                c[KEPT_ENTERED],
                c[DROPPED],
                mb(DROPPED_BYTES),
                c[SUPERSEDED],
                c[NOT_INDEXED],
                c[CHECK_COMPARED],
                c[CHECK_DIFFERENT],
                c[CHECK_UNCOMPARED],
                kept_bytes as f64 / 1e6,
                stored - kept,
            );
        }
    }
    #[cfg(not(feature = "diagnostics"))]
    let _ = frames;
    // Said when a count moved since the line last said them: the counts
    // only rise, so their sum tells.
    static SAID: AtomicU64 = AtomicU64::new(0);
    let wrong: [u64; PREMISES] = std::array::from_fn(|i| WRONG[i].load(Relaxed));
    let sum: u64 = wrong.iter().sum();
    if sum != SAID.swap(sum, Relaxed) {
        let all: Vec<String> =
            wrong.iter().zip(PREMISE_NAMES).filter(|(n, _)| **n > 0).map(|(n, name)| format!("{name} {n}")).collect();
        tracing::warn!("mip handles: premises found wrong since the start (each said once): {}", all.join("; "));
    }
}
