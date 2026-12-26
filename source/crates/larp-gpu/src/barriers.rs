//! The title's barrier groups and the layer's own waits on host lists.
//!
//! The title records its orderings as barrier groups only (`BarrierX`,
//! `crate::list` `barrier_groups`): PC `D3D12_BARRIER_GROUP`s of buffer and
//! texture barriers, the values PC sync, access and layout constants.
//! Each call goes to the host as one `Barrier` call: its buffer
//! entries as global barriers, one per entry with its four values
//! unchanged (those that order nothing on the host, SyncBefore or
//! SyncAfter NONE, are dropped), and its texture entries as texture
//! barriers on the host textures ([`Read::texture`]). A buffer barrier's
//! resource has no host counterpart: a title buffer's bytes are served by
//! whichever host buffer holds their address (its host copy,
//! `crate::shadow`; the graphics heap's one buffer, `crate::heapfeed`; a
//! piece's buffer, `crate::pieces`), so no one host
//! resource stands for it. The layer's own waits become global barriers
//! that name what follows them ([`Wait`]).
//!
//! # Textures
//!
//! A title texture's host texture is in the layout the title's records
//! state, subresource by subresource, at every point of the order in which
//! the lists are submitted. The title makes that true by itself: it creates
//! the texture with its initial layout (the host texture is made in it,
//! `crate::resource` `hosted`, at its first use or at the first barrier
//! that names it, so that none is recorded without it), records a barrier
//! wherever a use needs another layout, and states a list's first use of a
//! texture in a list of its own that it submits ahead.
//! The layer changes no title texture's
//! layout for a use that mirrors a title command (a draw's targets, a
//! table's views, a copy, a clear, a resolve): the title recorded the
//! layout each needs. A host texture named by enhanced barriers is named by
//! no legacy `ResourceBarrier` (the specification allows the two on one
//! texture only through the common state): a legacy transition of the
//! title's is recorded as the texture barrier it stands for
//! ([`title_transitions`]), its other legacy barriers of a texture name no
//! resource (`crate::list` `host_barrier`). The layer's own textures (a
//! depth texture's twins, an object at a loaded handle,
//! `crate::resource::HostTexture::rest`) keep legacy states, and an entry
//! of the title's that names one is not passed.
//!
//! An entry is translated by itself, so the layout before one entry is the
//! layout after the entry before it without the layer keeping any
//! ([`side`]):
//! - SHADER_RESOURCE becomes GENERIC_READ, and an access SHADER_RESOURCE
//!   in a read layout also has COPY_SOURCE, its sync COPY: a texture the
//!   title's shaders read is one the layer's copies read too (frame
//!   generation's copies of the upscaler's inputs, a cast view's copy),
//!   with no barrier of the layer's. A list cannot bracket such a read: it
//!   does not know the layout a texture has at its start.
//! - Layout 31, the back buffer handed to the display (state 22), becomes
//!   the common layout with any access: the layer reads the frame from it
//!   there (`crate::host` `present`).
//! - UNORDERED_ACCESS on a depth texture becomes the common layout with
//!   any access. The host gives a depth texture no unordered access: the
//!   shaders write its colour twin (`crate::resource::Twin`), and the
//!   common layout holds the reads and writes of the copies between the
//!   two, which stand at these entries: behind one that enters the layout
//!   the depth texture is copied to the twin, ahead of one that leaves it
//!   the twin to the depth texture ([`Read::twins`]). The entry's sync
//!   and access are also passed as a global barrier, which orders the
//!   twin's writes and reads: the texture barrier does not name the twin.
//! - A texture in the alias pool's heap (`crate::poolheap`) that an entry
//!   takes out of the undefined layout with the discard flag, for shaders,
//!   is given zeros at that entry ([`taken`]): the host's discard leaves in
//!   it what the last member to use that memory wrote.
//! - Everything else, the subresource range and the flags, is the title's.
//!
//! What the layer records of its own on a title texture outside these: at
//! a submission, ahead of or behind its lists (uploads, the copy back of
//! written textures, the capture, the present), bracketed from and to the
//! layout each subresource has there ([`bracket`]), which each list's
//! entries are applied to when the list is submitted
//! (`crate::host::HostList::layouts_submitted`).
//!
//! An indirect record is ordered before its fetch by the title's barriers
//! alone, passed through, wherever they stand on the one host queue, and by
//! its waits for memory values, which need no barrier: the write a queue
//! waits for ends its `ExecuteCommandLists` call
//! (`crate::host::Host::send_groups`), the waiter's list is sent after it,
//! and D3D12 finishes and flushes a call's work at its completion
//! (DirectX-Specs `D3D12EnhancedBarriers.md`). The layer orders only what it
//! writes itself, the clamp's scratch ([`Wait::ClampAfter`]).
//!
//! With diagnostics each call and each wait of the layer's own is a line of
//! the frame dump's ops file, and the diagnostics report counts them.

use windows::Win32::Graphics::Direct3D12::{
    D3D12_BARRIER_GROUP, D3D12_BARRIER_GROUP_0, D3D12_BARRIER_LAYOUT, D3D12_BARRIER_LAYOUT_COMMON,
    D3D12_BARRIER_LAYOUT_COMPUTE_QUEUE_COMMON, D3D12_BARRIER_LAYOUT_COMPUTE_QUEUE_COPY_DEST,
    D3D12_BARRIER_LAYOUT_COMPUTE_QUEUE_COPY_SOURCE, D3D12_BARRIER_LAYOUT_COMPUTE_QUEUE_GENERIC_READ,
    D3D12_BARRIER_LAYOUT_COMPUTE_QUEUE_SHADER_RESOURCE, D3D12_BARRIER_LAYOUT_COMPUTE_QUEUE_UNORDERED_ACCESS,
    D3D12_BARRIER_LAYOUT_COPY_DEST, D3D12_BARRIER_LAYOUT_COPY_SOURCE, D3D12_BARRIER_LAYOUT_GENERIC_READ,
    D3D12_BARRIER_LAYOUT_SHADER_RESOURCE, D3D12_BARRIER_LAYOUT_UNDEFINED,
    D3D12_BARRIER_LAYOUT_UNORDERED_ACCESS, D3D12_BARRIER_TYPE_BUFFER, D3D12_BARRIER_TYPE_GLOBAL,
    D3D12_BARRIER_TYPE_TEXTURE, D3D12_BUFFER_BARRIER, D3D12_GLOBAL_BARRIER, D3D12_RESOURCE_DIMENSION,
    D3D12_TEXTURE_BARRIER, ID3D12DescriptorHeap,
    ID3D12GraphicsCommandList, ID3D12GraphicsCommandList7, ID3D12Resource,
};
use windows::core::Interface;

use crate::host::HostList;

// D3D12_BARRIER_SYNC bits.
pub(crate) const SYNC_NONE: u32 = 0;
pub(crate) const SYNC_ALL: u32 = 0x1;
const SYNC_DRAW: u32 = 0x2;
const SYNC_DEPTH_STENCIL: u32 = 0x20;
const SYNC_COMPUTE_SHADING: u32 = 0x80;
pub(crate) const SYNC_COPY: u32 = 0x200;
pub(crate) const SYNC_EXECUTE_INDIRECT: u32 = 0x800;
pub(crate) const SYNC_ALL_SHADING: u32 = 0x1000;
const SYNC_CLEAR_UAV: u32 = 0x8000;
const SYNC_SPLIT: u32 = 0x8000_0000;
// D3D12_BARRIER_ACCESS bits.
pub(crate) const ACCESS_COMMON: u32 = 0;
const ACCESS_CONSTANT_BUFFER: u32 = 0x2;
pub(crate) const ACCESS_UNORDERED_ACCESS: u32 = 0x10;
const ACCESS_DEPTH_STENCIL_WRITE: u32 = 0x20;
const ACCESS_DEPTH_STENCIL_READ: u32 = 0x40;
pub(crate) const ACCESS_SHADER_RESOURCE: u32 = 0x80;
pub(crate) const ACCESS_INDIRECT_ARGUMENT: u32 = 0x200;
pub(crate) const ACCESS_COPY_DEST: u32 = 0x400;
pub(crate) const ACCESS_COPY_SOURCE: u32 = 0x800;
const ACCESS_RESOLVE_SOURCE: u32 = 0x2000;
const ACCESS_SHADING_RATE_SOURCE: u32 = 0x1_0000;
const ACCESS_NO_ACCESS: u32 = 0x8000_0000;
const BARRIER_FLAG_DISCARD: u32 = 0x1;
// D3D12_BARRIER_LAYOUT values; 31 is the console's for a back buffer handed
// to the display.
pub(crate) const LAYOUT_UNDEFINED: u32 = u32::MAX;
pub(crate) const LAYOUT_COMMON: u32 = 0;
const LAYOUT_GENERIC_READ: u32 = 1;
const LAYOUT_RENDER_TARGET: u32 = 2;
pub(crate) const LAYOUT_UNORDERED_ACCESS: u32 = 3;
const LAYOUT_DEPTH_STENCIL_WRITE: u32 = 4;
const LAYOUT_DEPTH_STENCIL_READ: u32 = 5;
const LAYOUT_SHADER_RESOURCE: u32 = 6;
pub(crate) const LAYOUT_COPY_SOURCE: u32 = 7;
pub(crate) const LAYOUT_COPY_DEST: u32 = 8;
const LAYOUT_RESOLVE_SOURCE: u32 = 9;
const LAYOUT_RESOLVE_DEST: u32 = 10;
const LAYOUT_SHADING_RATE_SOURCE: u32 = 11;
const LAYOUT_DIRECT_GENERIC_READ: u32 = 19;
const LAYOUT_DIRECT_UNORDERED_ACCESS: u32 = 20;
const LAYOUT_DISPLAYED: u32 = 31;

/// The sync bits the title's sync mapping gives (`gctx_state_code_to_barrier_sync`
/// 0x144E3A780; the title's global barrier ORs pending ones): ALL,
/// INDEX_INPUT, VERTEX_SHADING, PIXEL_SHADING, DEPTH_STENCIL, RENDER_TARGET,
/// COMPUTE_SHADING, COPY, RESOLVE, EXECUTE_INDIRECT, ALL_SHADING.
const SYNC_IMAGE: u32 = 0x1 | 0x4 | 0x8 | 0x10 | 0x20 | 0x40 | 0x80 | 0x200 | 0x400 | 0x800 | 0x1000;
/// The access bits its access mapping gives (`gctx_state_code_to_barrier_access`
/// 0x144E3A820); NO_ACCESS only alone.
const ACCESS_IMAGE: u32 =
    0x1 | 0x2 | 0x4 | 0x8 | 0x10 | 0x20 | 0x40 | 0x80 | 0x200 | 0x400 | 0x800 | 0x1000 | 0x2000 | 0x10000;

/// The accesses each texture layout allows, for the layouts no other
/// contains (the specification's "Layout Access Compatibility", a direct
/// queue's): COMMON (SHADER_RESOURCE, COPY_DEST, COPY_SOURCE,
/// UNORDERED_ACCESS), GENERIC_READ (SHADER_RESOURCE, COPY_SOURCE,
/// DEPTH_STENCIL_READ, RESOLVE_SOURCE, SHADING_RATE_SOURCE), RENDER_TARGET,
/// DEPTH_STENCIL_WRITE (with DEPTH_STENCIL_READ), RESOLVE_DEST. The other
/// access bits are a buffer's, which has no layout.
const LAYOUTS: [u32; 5] = [0x80 | 0x400 | 0x800 | 0x10, 0x80 | 0x800 | 0x40 | 0x2000 | 0x10000, 0x8, 0x20 | 0x40, 0x1000];

/// The most groups a title call has (its batch holds 256), and records of
/// one kind (1,024).
const MOST_GROUPS: u32 = 256;
const MOST_RECORDS: u32 = 1024;

const GROUP_TEXTURE: u32 = 1;
const GROUP_BUFFER: u32 = 2;

/// `D3D12_BARRIER_GROUP` as the title builds it.
#[repr(C)]
struct Group {
    kind: u32,
    count: u32,
    records: *const u8,
}

/// `D3D12_BUFFER_BARRIER`.
#[repr(C)]
struct BufferRecord {
    sync: [u32; 2],
    access: [u32; 2],
    resource: usize,
    offset: u64,
    size: u64,
}

/// `D3D12_TEXTURE_BARRIER`, with its `D3D12_BARRIER_SUBRESOURCE_RANGE`
/// (first mip, mips, first slice, slices, first plane, planes).
#[repr(C)]
struct TextureRecord {
    sync: [u32; 2],
    access: [u32; 2],
    layout: [u32; 2],
    resource: usize,
    sub: [u32; 6],
    flags: u32,
    _pad: u32,
}
/// A texture barrier's first mip level when it names every subresource.
const ALL_SUBRESOURCES: u32 = u32::MAX;
const _: () = assert!(size_of::<Group>() == 16);
const _: () = assert!(size_of::<BufferRecord>() == 40);
const _: () = assert!(size_of::<TextureRecord>() == 64);
const _: () = assert!(size_of::<Global>() == size_of::<D3D12_GLOBAL_BARRIER>());
const _: () = assert!(size_of::<Buffer>() == size_of::<D3D12_BUFFER_BARRIER>());
const _: () = assert!(size_of::<Buffer>() == size_of::<BufferRecord>());
const _: () = assert!(size_of::<Texture>() == size_of::<D3D12_TEXTURE_BARRIER>());
const _: () = assert!(size_of::<Texture>() == size_of::<TextureRecord>());

/// A buffer barrier on a host buffer (`D3D12_BUFFER_BARRIER`'s layout):
/// sync and access before and after, the buffer (borrowed: whoever
/// records the barrier holds it), and byte range (`0`, `u64::MAX` for the
/// whole buffer).
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Buffer {
    pub(crate) sync: [u32; 2],
    pub(crate) access: [u32; 2],
    resource: *mut core::ffi::c_void,
    pub(crate) offset: u64,
    pub(crate) size: u64,
}

impl Buffer {
    /// Whole-buffer enhanced barrier on a raw resource pointer.
    pub(crate) fn whole_raw(resource: *mut core::ffi::c_void, sync: [u32; 2], access: [u32; 2]) -> Self {
        Self {
            sync,
            access,
            resource,
            offset: 0,
            size: u64::MAX,
        }
    }

    /// Whole-buffer enhanced barrier on `resource`.
    pub(crate) fn whole(resource: &ID3D12Resource, sync: [u32; 2], access: [u32; 2]) -> Self {
        Self {
            sync,
            access,
            resource: resource.as_raw(),
            offset: 0,
            size: u64::MAX,
        }
    }

    const fn clamp_after_scopes() -> ([u32; 2], [u32; 2]) {
        ([SYNC_COMPUTE_SHADING, SYNC_EXECUTE_INDIRECT], [ACCESS_UNORDERED_ACCESS, ACCESS_INDIRECT_ARGUMENT])
    }

    pub(crate) fn clamp_after(dst: &ID3D12Resource) -> Self {
        let (sync, access) = Self::clamp_after_scopes();
        Self::whole(dst, sync, access)
    }

    const fn copy_before_scopes(access_after: u32) -> ([u32; 2], [u32; 2]) {
        ([SYNC_ALL, SYNC_COPY], [ACCESS_COMMON, access_after])
    }

    pub(crate) fn copy_before(resource: &ID3D12Resource, access_after: u32) -> Self {
        let (sync, access) = Self::copy_before_scopes(access_after);
        Self::whole(resource, sync, access)
    }

    const fn copy_between_scopes(access_before: u32, access_after: u32) -> ([u32; 2], [u32; 2]) {
        ([SYNC_COPY, SYNC_COPY], [access_before, access_after])
    }

    pub(crate) fn copy_between(resource: &ID3D12Resource, access_before: u32, access_after: u32) -> Self {
        let (sync, access) = Self::copy_between_scopes(access_before, access_after);
        Self::whole(resource, sync, access)
    }

    const fn copy_after_scopes(access_before: u32) -> ([u32; 2], [u32; 2]) {
        ([SYNC_COPY, SYNC_ALL], [access_before, ACCESS_COMMON])
    }

    pub(crate) fn copy_after(resource: &ID3D12Resource, access_before: u32) -> Self {
        let (sync, access) = Self::copy_after_scopes(access_before);
        Self::whole(resource, sync, access)
    }

    pub(crate) fn shader_uav_to_compute_srv(resource: &ID3D12Resource) -> Self {
        Self::whole(resource, [SYNC_ALL, SYNC_COMPUTE_SHADING], [ACCESS_COMMON, ACCESS_SHADER_RESOURCE])
    }

    pub(crate) fn compute_uav(resource: &ID3D12Resource) -> Self {
        Self::whole(
            resource,
            [SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING],
            [ACCESS_UNORDERED_ACCESS, ACCESS_UNORDERED_ACCESS],
        )
    }

    /// Scoped enhanced buffer barriers before a card-side snapshot copy from
    /// `src` into `dst` on a direct command list.
    ///
    /// Scopes `src` strictly to GPU buffer writers (`SYNC_ALL_SHADING |
    /// SYNC_CLEAR_UAV | SYNC_COPY` with `ACCESS_UNORDERED_ACCESS |
    /// ACCESS_COPY_DEST`) instead of `SYNC_ALL / ACCESS_COMMON`, avoiding
    /// RTV/DSV/OM/RT pipeline drains on every snapshot copy. Includes
    /// `SYNC_DRAW` on `dst` for `DATA_STATIC_WHILE_SET_AT_EXECUTE` root/table
    /// descriptors.
    fn card_copy_before_pair(
        src: *mut core::ffi::c_void,
        dst: *mut core::ffi::c_void,
        dst_was_readable: bool,
    ) -> ([Self; 2], usize) {
        let dst_read_sync = SYNC_DRAW | SYNC_ALL_SHADING;
        let writer_sync = SYNC_ALL_SHADING | SYNC_CLEAR_UAV | SYNC_COPY;
        let writer_access = ACCESS_UNORDERED_ACCESS | ACCESS_COPY_DEST;
        let zero = Self::whole_raw(std::ptr::null_mut(), [0, 0], [0, 0]);
        let mut barriers = [zero; 2];
        let mut count = 0;
        if dst_was_readable {
            barriers[count] = Self::whole_raw(
                dst,
                [dst_read_sync, SYNC_COPY],
                [ACCESS_CONSTANT_BUFFER | ACCESS_SHADER_RESOURCE, ACCESS_COPY_DEST],
            );
            count += 1;
        }
        barriers[count] = Self::whole_raw(src, [writer_sync, SYNC_COPY], [writer_access, ACCESS_COPY_SOURCE]);
        count += 1;
        (barriers, count)
    }

    /// Scoped enhanced buffer barriers after a card-side snapshot copy from
    /// `src` into `dst` on a direct command list.
    fn card_copy_after_pair(src: *mut core::ffi::c_void, dst: *mut core::ffi::c_void) -> [Self; 2] {
        let dst_read_sync = SYNC_DRAW | SYNC_ALL_SHADING;
        let writer_sync = SYNC_ALL_SHADING | SYNC_CLEAR_UAV | SYNC_COPY;
        let writer_access = ACCESS_UNORDERED_ACCESS | ACCESS_COPY_DEST;
        [
            Self::whole_raw(
                dst,
                [SYNC_COPY, dst_read_sync],
                [ACCESS_COPY_DEST, ACCESS_CONSTANT_BUFFER | ACCESS_SHADER_RESOURCE],
            ),
            Self::whole_raw(src, [SYNC_COPY, writer_sync], [ACCESS_COPY_SOURCE, writer_access]),
        ]
    }

    #[cfg(test)]
    pub(crate) fn raw_resource(self) -> *mut core::ffi::c_void {
        self.resource
    }
}

/// Emit scoped enhanced buffer barriers ahead of a card-side snapshot copy.
#[track_caller]
pub(crate) fn card_copy_before(
    list7: &ID3D12GraphicsCommandList7,
    src: &ID3D12Resource,
    dst: &ID3D12Resource,
    dst_was_readable: bool,
) {
    let (barriers, count) = Buffer::card_copy_before_pair(src.as_raw(), dst.as_raw(), dst_was_readable);
    record_buffers(list7, &barriers[..count]);
}

/// Emit scoped enhanced buffer barriers following a card-side snapshot copy.
#[track_caller]
pub(crate) fn card_copy_after(
    list7: &ID3D12GraphicsCommandList7,
    src: &ID3D12Resource,
    dst: &ID3D12Resource,
) {
    let barriers = Buffer::card_copy_after_pair(src.as_raw(), dst.as_raw());
    record_buffers(list7, &barriers);
}

/// A texture barrier on a host texture (`D3D12_TEXTURE_BARRIER`'s layout):
/// sync, access and layout before and after, the texture (borrowed: whoever
/// records the barrier holds it), the subresource range (an index with no
/// mip count, all of them for `u32::MAX`; or first mip, mips, first slice,
/// slices, first plane, planes) and the flags (1: discard).
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Texture {
    pub(crate) sync: [u32; 2],
    pub(crate) access: [u32; 2],
    pub(crate) layout: [u32; 2],
    resource: *mut core::ffi::c_void,
    pub(crate) sub: [u32; 6],
    flags: u32,
}

/// Every subresource of a texture, as a barrier's range.
pub(crate) const WHOLE: [u32; 6] = [ALL_SUBRESOURCES, 0, 0, 0, 0, 0];

/// The title layouts in which the title writes a texture (target,
/// unordered access, depth write, copy and resolve destination, the direct
/// queue's of these): a list whose entry takes a texture to one names it
/// as written for the order between the host queues
/// (`crate::host::HostList::stated`).
fn written_layout(layout: u32) -> bool {
    matches!(layout, 2 | 3 | 4 | 8 | 10 | 20 | 23)
}

/// One side of a title texture entry on the host: the layout, access and
/// sync of the title's `(layout, access, sync)` (the module's notes say why
/// each). `depth_unordered`: the texture is a depth texture the title also
/// asks unordered access for.
fn side(layout: u32, access: u32, sync: u32, depth_unordered: bool) -> (u32, u32, u32) {
    // (ALL names every stage: no other bit goes with it. NONE goes with no
    // access.)
    let with_copy = |sync: u32| if sync & SYNC_ALL != 0 || sync == SYNC_NONE { sync } else { sync | SYNC_COPY };
    let (layout, access, sync) = match layout {
        LAYOUT_DISPLAYED => (LAYOUT_COMMON, ACCESS_COMMON, SYNC_ALL),
        LAYOUT_UNORDERED_ACCESS if depth_unordered => {
            if access == ACCESS_NO_ACCESS {
                (LAYOUT_COMMON, access, sync)
            } else {
                (LAYOUT_COMMON, ACCESS_COMMON, with_copy(sync))
            }
        }
        LAYOUT_SHADER_RESOURCE | LAYOUT_GENERIC_READ | LAYOUT_DIRECT_GENERIC_READ => {
            let layout = if layout == LAYOUT_SHADER_RESOURCE { LAYOUT_GENERIC_READ } else { layout };
            if access != ACCESS_NO_ACCESS && access & ACCESS_SHADER_RESOURCE != 0 {
                (layout, access | ACCESS_COPY_SOURCE, with_copy(sync))
            } else {
                (layout, access, sync)
            }
        }
        _ => (layout, access, sync),
    };
    // The enhanced-barrier spec requires NONE to pair with NO_ACCESS and
    // ALL to stand alone. Widen malformed title scopes conservatively.
    let sync = if sync & SYNC_ALL != 0 {
        SYNC_ALL
    } else if sync == SYNC_NONE && access != ACCESS_NO_ACCESS {
        SYNC_ALL
    } else {
        sync
    };
    (layout, access, sync)
}

/// The layout a title texture's host texture is made in for the layout the
/// title creates it with ([`side`]'s; a texture the title creates in no
/// layout, a member of its alias pool, in the common one: the first
/// barrier that names it leaves UNDEFINED, which any layout may be left
/// as).
pub(crate) fn made_in(layout: u32, depth_unordered: bool) -> u32 {
    match side(layout, ACCESS_COMMON, SYNC_ALL, depth_unordered).0 {
        LAYOUT_UNDEFINED => LAYOUT_COMMON,
        layout => layout,
    }
}

/// A legacy resource state the title creates a texture in, as the layout
/// the enhanced barriers specification gives a texture created in it.
pub(crate) fn state_layout(state: u32) -> u32 {
    match crate::host::texture_state(state) {
        0 => LAYOUT_COMMON,
        0x4 => LAYOUT_RENDER_TARGET,
        0x8 => LAYOUT_UNORDERED_ACCESS,
        0x10 => LAYOUT_DEPTH_STENCIL_WRITE,
        0x20 => LAYOUT_DEPTH_STENCIL_READ,
        0x40 | 0x80 | 0xc0 => LAYOUT_SHADER_RESOURCE,
        0x400 => LAYOUT_COPY_DEST,
        0x800 => LAYOUT_COPY_SOURCE,
        0x1000 => LAYOUT_RESOLVE_DEST,
        0x2000 => LAYOUT_RESOLVE_SOURCE,
        0x100_0000 => LAYOUT_SHADING_RATE_SOURCE,
        // Several read states together: with the depth read, the direct
        // queue's (every host queue is one), which holds it.
        state if state & 0x20 != 0 => LAYOUT_DIRECT_GENERIC_READ,
        _ => LAYOUT_GENERIC_READ,
    }
}

/// Whether a texture in host layout `layout` may be used with `access`
/// (one of COPY_SOURCE, COPY_DEST, SHADER_RESOURCE) with no change of
/// layout, by the specification's table of the accesses each layout is
/// compatible with.
pub(crate) fn holds(layout: u32, access: u32) -> bool {
    match access {
        ACCESS_SHADER_RESOURCE => matches!(layout, 0 | 1 | 6 | 18 | 19 | 21),
        ACCESS_COPY_SOURCE => matches!(layout, 0 | 1 | 7 | 18 | 19 | 22),
        ACCESS_COPY_DEST => matches!(layout, 0 | 8 | 18 | 23),
        _ => false,
    }
}

/// The texture barriers that take host texture `texture` of a title
/// texture, at a submission (ahead of or behind its lists: the layouts it
/// has are those of the lists submitted, `HostTexture::layouts`), to a
/// layout in which a list of the layer's may use it with `access`
/// ([`ACCESS_COPY_SOURCE`], [`ACCESS_COPY_DEST`] or, for a shader of the
/// layer's that reads it, [`ACCESS_SHADER_RESOURCE`]), and those that take
/// it back: none for a subresource whose layout holds the access. One in
/// no layout (the title's last barrier left it UNDEFINED) is taken from
/// and back to UNDEFINED with no access, as the specification asks.
pub(crate) fn bracket(texture: &crate::resource::HostTexture, access: u32) -> (Vec<Texture>, Vec<Texture>) {
    let mut there = Vec::new();
    let mut back = Vec::new();
    for (sub, layout) in texture.layouts() {
        if holds(layout, access) {
            continue;
        }
        let [to, from] = around(&texture.texture, sub, layout, access);
        there.push(to);
        back.push(from);
    }
    #[cfg(feature = "diagnostics")]
    stats::add(stats::BRACKETS, there.len() as u64);
    (there, back)
}

/// Whether `layout` is legal on a `D3D12_COMMAND_LIST_TYPE_COMPUTE` command list.
pub(crate) fn is_compute_legal_layout(layout: D3D12_BARRIER_LAYOUT) -> bool {
    matches!(
        layout,
        D3D12_BARRIER_LAYOUT_UNDEFINED
            | D3D12_BARRIER_LAYOUT_COMMON
            | D3D12_BARRIER_LAYOUT_GENERIC_READ
            | D3D12_BARRIER_LAYOUT_UNORDERED_ACCESS
            | D3D12_BARRIER_LAYOUT_SHADER_RESOURCE
            | D3D12_BARRIER_LAYOUT_COPY_SOURCE
            | D3D12_BARRIER_LAYOUT_COPY_DEST
            | D3D12_BARRIER_LAYOUT_COMPUTE_QUEUE_COMMON
            | D3D12_BARRIER_LAYOUT_COMPUTE_QUEUE_GENERIC_READ
            | D3D12_BARRIER_LAYOUT_COMPUTE_QUEUE_UNORDERED_ACCESS
            | D3D12_BARRIER_LAYOUT_COMPUTE_QUEUE_SHADER_RESOURCE
            | D3D12_BARRIER_LAYOUT_COMPUTE_QUEUE_COPY_SOURCE
            | D3D12_BARRIER_LAYOUT_COMPUTE_QUEUE_COPY_DEST
    )
}

/// The two barriers that take the subresources `sub` of `texture` from
/// `layout` to the layout of `access` ([`ACCESS_COPY_SOURCE`],
/// [`ACCESS_COPY_DEST`] or [`ACCESS_SHADER_RESOURCE`]) and back.
pub(crate) fn around(texture: &ID3D12Resource, sub: [u32; 6], layout: u32, access: u32) -> [Texture; 2] {
    around_for(texture, sub, layout, access, false)
}

/// [`around`] with `compute = true` for `D3D12_COMMAND_LIST_TYPE_COMPUTE`
/// lists (`SYNC_COMPUTE_SHADING` instead of `SYNC_ALL_SHADING`).
pub(crate) fn around_for(
    texture: &ID3D12Resource,
    sub: [u32; 6],
    layout: u32,
    access: u32,
    compute: bool,
) -> [Texture; 2] {
    use windows::core::Interface;
    let (to, used) = match access {
        ACCESS_COPY_DEST => (LAYOUT_COPY_DEST, SYNC_COPY),
        ACCESS_SHADER_RESOURCE => (
            LAYOUT_SHADER_RESOURCE,
            if compute { SYNC_COMPUTE_SHADING } else { SYNC_ALL_SHADING },
        ),
        _ => (LAYOUT_COPY_SOURCE, SYNC_COPY),
    };
    let resource = texture.as_raw();
    // (UNDEFINED holds no access, and is left and entered with no sync.)
    let (sync, held) = if layout == LAYOUT_UNDEFINED { (SYNC_NONE, ACCESS_NO_ACCESS) } else { (SYNC_ALL, ACCESS_COMMON) };
    [
        Texture { sync: [sync, used], access: [held, access], layout: [layout, to], resource, sub, flags: 0 },
        Texture { sync: [used, sync], access: [access, held], layout: [to, layout], resource, sub, flags: 0 },
    ]
}

/// Diagnostics (the pass recorder's and the capture's copies inside a
/// title list): the two barriers around a copy out of the first
/// subresource of title texture `texture` where a command of the title's
/// in the list just used it with legacy state `last`
/// (`crate::host::HostList::last_use`), by the layout that use needs: a
/// target's, an unordered access view's, a written depth plane's. None
/// where the layout holds the copy's read: any use that reads the texture
/// through a shader's view ([`side`]), and unordered access to a depth
/// texture, which is its twin's. (Not told apart: a depth view that
/// writes the stencil plane alone, which has the depth plane in a read
/// layout; a depth view that writes no plane and is not sampled, whose
/// layout, DEPTH_STENCIL_READ, does not hold the copy's read.)
#[cfg(feature = "diagnostics")]
pub(crate) fn read_first(texture: &ID3D12Resource, last: u32, depth: bool) -> Option<[Texture; 2]> {
    let layout = match last {
        0x4 => LAYOUT_RENDER_TARGET,
        0x8 if !depth => LAYOUT_UNORDERED_ACCESS,
        0x10 => LAYOUT_DEPTH_STENCIL_WRITE,
        _ => return None,
    };
    Some(around(texture, [0, 0, 0, 0, 0, 0], layout, ACCESS_COPY_SOURCE))
}

/// One `Barrier` call of the texture barriers `barriers` into `list`, a
/// list of the layer's own (nothing for none).
#[track_caller]
pub(crate) fn record_textures(list: &ID3D12GraphicsCommandList, barriers: &[Texture]) {
    if barriers.is_empty() {
        return;
    }
    match list.cast::<ID3D12GraphicsCommandList7>() {
        Ok(list7) => record(&list7, &[], barriers),
        Err(e) => crate::host::fail(format_args!("a host list is no ID3D12GraphicsCommandList7 ({e})")),
    }
}

/// The barriers that take the whole of a depth texture from the common
/// layout to DEPTH_STENCIL_WRITE and back: around the pass that draws a
/// depth plane's twin into the plane (`crate::host::HostList::twin_out`),
/// where an entry takes the whole texture out of UNORDERED_ACCESS.
pub(crate) fn depth_written(texture: &crate::resource::HostTexture) -> [Texture; 2] {
    use windows::core::Interface;
    let resource = texture.texture.as_raw();
    let (common, write) = (LAYOUT_COMMON, LAYOUT_DEPTH_STENCIL_WRITE);
    [
        Texture {
            sync: [SYNC_ALL, SYNC_DEPTH_STENCIL],
            access: [ACCESS_COMMON, ACCESS_DEPTH_STENCIL_WRITE],
            layout: [common, write],
            resource,
            sub: WHOLE,
            flags: 0,
        },
        Texture {
            sync: [SYNC_DEPTH_STENCIL, SYNC_ALL],
            access: [ACCESS_DEPTH_STENCIL_WRITE, ACCESS_COMMON],
            layout: [write, common],
            resource,
            sub: WHOLE,
            flags: 0,
        },
    ]
}

/// A global barrier: sync before and after, access before and after
/// (`D3D12_GLOBAL_BARRIER`'s layout).
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct Global {
    pub(crate) sync: [u32; 2],
    pub(crate) access: [u32; 2],
}

/// What a group of an unknown type or an entry with a value outside the
/// title's mappings becomes: everything before, everything after.
pub(crate) const FULL: Global = Global { sync: [SYNC_ALL, SYNC_ALL], access: [ACCESS_COMMON, ACCESS_COMMON] };

impl Global {
    /// Whether what follows it reads indirect arguments behind it: SyncAfter
    /// covers execute-indirect and AccessAfter names indirect arguments or
    /// any access (the test vkd3d-proton makes,
    /// `d3d12_barrier_invalidates_indirect_arguments`).
    pub(crate) fn orders_indirect(&self) -> bool {
        self.sync[1] & (SYNC_ALL | SYNC_EXECUTE_INDIRECT) != 0
            && (self.access[1] == ACCESS_COMMON || self.access[1] & ACCESS_INDIRECT_ARGUMENT != 0)
    }

    /// Whether D3D12 takes its access pair in a global barrier. A global
    /// barrier changes no texture's layout, so it "may not be used in
    /// transitions that otherwise would require a layout change"
    /// (Microsoft's D3D12EnhancedBarriers.md, "Global Barriers"; the debug
    /// layer's id 1331, and the list does not close): the accesses a
    /// texture can be given, before and after together, must be ones a
    /// single layout allows ([`LAYOUTS`]; that this is the runtime's test
    /// is read from its two refusals, DEPTH_STENCIL_WRITE to
    /// SHADER_RESOURCE and the rule for COMMON, not from the
    /// specification). Any access before (COMMON) goes with any after
    /// alone, and NO_ACCESS is no global barrier's.
    fn global_takes(&self) -> bool {
        let [before, after] = self.access;
        if before == ACCESS_COMMON || after == ACCESS_COMMON {
            return after == ACCESS_COMMON && before != ACCESS_NO_ACCESS;
        }
        if before == ACCESS_NO_ACCESS || after == ACCESS_NO_ACCESS {
            return false;
        }
        let textures = (before | after) & LAYOUTS.iter().fold(0, |all, l| all | l);
        LAYOUTS.iter().any(|layout| textures & !layout == 0)
    }

    /// Whether its values are in the image of the title's mappings.
    fn known(&self) -> bool {
        let access = |a: u32| a == ACCESS_NO_ACCESS || a & !ACCESS_IMAGE == 0;
        self.sync.iter().all(|&s| s & !SYNC_IMAGE == 0) && self.access.iter().all(|&a| access(a))
    }

    /// Whether `self` enforces every synchronization and cache-visibility edge
    /// that `other` enforces when both appear in the same `Barrier` call (after
    /// [`Read::host_access`] has normalized access pairs).
    fn subsumes(self, other: Global) -> bool {
        let sync_covers = |a: u32, b: u32| (a & SYNC_ALL != 0) || (b & !a) == 0;
        let access_covers = |a: u32, b: u32| a == ACCESS_COMMON || (b != ACCESS_COMMON && (b & !a) == 0);
        sync_covers(self.sync[0], other.sync[0])
            && sync_covers(self.sync[1], other.sync[1])
            && access_covers(self.access[0], other.access[0])
            && access_covers(self.access[1], other.access[1])
    }

    #[cfg(feature = "diagnostics")]
    pub(crate) fn text(&self) -> String {
        format!(
            "sync {}>{} access {}>{}",
            sync_name(self.sync[0]),
            sync_name(self.sync[1]),
            access_name(self.access[0]),
            access_name(self.access[1])
        )
    }
}

#[cfg(feature = "diagnostics")]
const SYNC_NAMES: [(u32, &str); 19] = [
    (0x1, "ALL"),
    (0x2, "DRAW"),
    (0x4, "INDEX_INPUT"),
    (0x8, "VERTEX_SHADING"),
    (0x10, "PIXEL_SHADING"),
    (0x20, "DEPTH_STENCIL"),
    (0x40, "RENDER_TARGET"),
    (0x80, "COMPUTE_SHADING"),
    (0x100, "RAYTRACING"),
    (0x200, "COPY"),
    (0x400, "RESOLVE"),
    (0x800, "EXECUTE_INDIRECT"),
    (0x1000, "ALL_SHADING"),
    (0x2000, "NON_PIXEL_SHADING"),
    (0x4000, "EMIT_RTAS_POSTBUILD_INFO"),
    (0x8000, "CLEAR_UAV"),
    (0x80_0000, "BUILD_RTAS"),
    (0x100_0000, "COPY_RTAS"),
    (0x8000_0000, "SPLIT"),
];

#[cfg(feature = "diagnostics")]
const ACCESS_NAMES: [(u32, &str); 18] = [
    (0x1, "VERTEX_BUFFER"),
    (0x2, "CONSTANT_BUFFER"),
    (0x4, "INDEX_BUFFER"),
    (0x8, "RENDER_TARGET"),
    (0x10, "UNORDERED_ACCESS"),
    (0x20, "DEPTH_STENCIL_WRITE"),
    (0x40, "DEPTH_STENCIL_READ"),
    (0x80, "SHADER_RESOURCE"),
    (0x100, "STREAM_OUTPUT"),
    (0x200, "INDIRECT_ARGUMENT"),
    (0x400, "COPY_DEST"),
    (0x800, "COPY_SOURCE"),
    (0x1000, "RESOLVE_DEST"),
    (0x2000, "RESOLVE_SOURCE"),
    (0x4000, "RTAS_READ"),
    (0x8000, "RTAS_WRITE"),
    (0x1_0000, "SHADING_RATE_SOURCE"),
    (0x8000_0000, "NO_ACCESS"),
];

/// The names of the bits of `value`, joined by `|`; bits without a name in
/// hex; `zero` for none.
#[cfg(feature = "diagnostics")]
fn bit_names(value: u32, names: &[(u32, &str)], zero: &str) -> String {
    if value == 0 {
        return zero.to_owned();
    }
    let mut text = String::new();
    let mut left = value;
    for &(bit, name) in names {
        if value & bit != 0 {
            if !text.is_empty() {
                text.push('|');
            }
            text.push_str(name);
            left &= !bit;
        }
    }
    if left != 0 {
        if !text.is_empty() {
            text.push('|');
        }
        text.push_str(&format!("{left:#x}"));
    }
    text
}

#[cfg(feature = "diagnostics")]
fn sync_name(sync: u32) -> String {
    bit_names(sync, &SYNC_NAMES, "NONE")
}

#[cfg(feature = "diagnostics")]
fn access_name(access: u32) -> String {
    bit_names(access, &ACCESS_NAMES, "COMMON")
}

#[cfg(feature = "diagnostics")]
fn layout_name(layout: u32) -> String {
    if layout == u32::MAX { "UNDEFINED".to_owned() } else { layout.to_string() }
}

/// What a title call states, read.
#[derive(Default)]
pub(crate) struct Read {
    /// Entries kept, as global barriers, in the title's order.
    pub(crate) kept: Vec<Global>,
    /// Entries dropped: SyncBefore NONE; SyncAfter NONE (SyncBefore not).
    pub(crate) dropped: [u32; 2],
    /// Whether a kept entry orders execute-indirect after it
    /// ([`Global::orders_indirect`]).
    pub(crate) orders_indirect: bool,
    /// Kept entries given the clamp's read ([`Read::widen`]).
    widened: u32,
    /// Kept entries given any access ([`Read::host_access`]).
    any_access: u32,
    /// The call's texture entries as barriers on the host textures, in the
    /// title's order ([`Read::texture`]), and the host textures they
    /// borrow.
    textures: Vec<Texture>,
    copies: Vec<std::sync::Arc<crate::resource::HostTexture>>,
    /// What each of `textures` says of its texture to the list
    /// (`crate::host::HostList::stated`): its place in `copies`, and
    /// whether the entry goes to a layout the title writes it in (or the
    /// layer gives it zeros there, [`taken`]).
    says: Vec<(usize, bool)>,
    /// The entries that take a depth texture with a colour twin into
    /// UNORDERED_ACCESS (true) or out of it: the texture's place in
    /// `copies`, its twin and the entry's subresource range. The twin is
    /// given what the depth texture holds behind the first kind, the depth
    /// texture what the twin holds ahead of the second (not where the
    /// other layout is UNDEFINED: nothing is held).
    twins: Vec<(bool, usize, std::sync::Arc<crate::resource::Twin>, [u32; 6])>,
    /// Texture entries whose texture has no host texture (the host refused
    /// it): not passed.
    refused: u32,
    /// The places in `textures` of the entries whose texture is
    /// [`Taken::Cleared`]: each is recorded first as a barrier to
    /// RENDER_TARGET, its subresources cleared to zero, then taken on to the
    /// layout the title named ([`title_groups`]).
    zeroed: Vec<usize>,
    /// As `zeroed`, of those that are [`Taken::Copied`]: recorded as the
    /// title states them, the zeros copied in behind ([`copied_batch`]).
    copied: Vec<usize>,
    /// The call is on a direct list, the only kind a target can be cleared
    /// on.
    direct: bool,
    /// Diagnostics: what the call's texture entries that name a whole
    /// texture state of its layout, one entry a texture in the title's
    /// order: the resource and the layout its last entry goes to; and the
    /// textures of the entries that name a range ([`stated`]).
    #[cfg(feature = "diagnostics")]
    told: Vec<(usize, u32)>,
    #[cfg(feature = "diagnostics")]
    ranged_named: Vec<usize>,
}

/// The groups of a title call `(count, groups)`, read into `read` (emptied
/// first). A group of an unknown type or with a record count outside
/// 1..=1024, a call of more than 256 groups, and an entry with a value
/// outside the title's mappings, become [`FULL`] (counted).
pub(crate) fn read(count: u32, groups: *const u8, read: &mut Read) {
    read.kept.clear();
    read.dropped = [0; 2];
    read.orders_indirect = false;
    read.widened = 0;
    read.any_access = 0;
    read.textures.clear();
    read.copies.clear();
    read.says.clear();
    read.twins.clear();
    read.refused = 0;
    read.zeroed.clear();
    read.copied.clear();
    #[cfg(feature = "diagnostics")]
    {
        read.told.clear();
        read.ranged_named.clear();
    }
    if groups.is_null() || count > MOST_GROUPS {
        #[cfg(feature = "diagnostics")]
        stats::add(stats::UNKNOWN_GROUPS, 1);
        read.keep(FULL);
    } else {
        // SAFETY: the title passes `count` groups.
        let groups = unsafe { std::slice::from_raw_parts(groups.cast::<Group>(), count as usize) };
        #[cfg(feature = "diagnostics")]
        let mut pairs = stats::PAIRS.lock().unwrap_or_else(|e| e.into_inner());
        #[cfg(feature = "diagnostics")]
        let pairs = pairs.get_or_insert_with(Default::default);
        #[cfg(feature = "diagnostics")]
        let mut objects = stats::OBJECTS.lock().unwrap_or_else(|e| e.into_inner());
        #[cfg(feature = "diagnostics")]
        let objects = objects.get_or_insert_with(Default::default);
        for group in groups {
            if group.records.is_null() || group.count == 0 || group.count > MOST_RECORDS {
                #[cfg(feature = "diagnostics")]
                stats::add(stats::UNKNOWN_GROUPS, 1);
                read.keep(FULL);
                continue;
            }
            match group.kind {
                GROUP_BUFFER => {
                    // SAFETY: the group holds `count` buffer barriers.
                    let records = unsafe {
                        std::slice::from_raw_parts(group.records.cast::<BufferRecord>(), group.count as usize)
                    };
                    #[cfg(feature = "diagnostics")]
                    stats::add(stats::BUFFER_ENTRIES, u64::from(group.count));
                    for r in records {
                        let g = Global { sync: r.sync, access: r.access };
                        #[cfg(feature = "diagnostics")]
                        {
                            *pairs.entry(g).or_insert(0) += 1;
                            *objects.entry(r.resource).or_insert(0) += 1;
                        }
                        read.take(g);
                    }
                }
                GROUP_TEXTURE => {
                    // SAFETY: the group holds `count` texture barriers.
                    let records = unsafe {
                        std::slice::from_raw_parts(group.records.cast::<TextureRecord>(), group.count as usize)
                    };
                    #[cfg(feature = "diagnostics")]
                    stats::add(stats::TEXTURE_ENTRIES, u64::from(group.count));
                    for r in records {
                        #[cfg(feature = "diagnostics")]
                        {
                            *pairs.entry(Global { sync: r.sync, access: r.access }).or_insert(0) += 1;
                            if r.sub[1] != 0 || r.sub[0] != ALL_SUBRESOURCES {
                                read.ranged_named.push(r.resource);
                            } else if let Some(t) = read.told.iter_mut().find(|t| t.0 == r.resource) {
                                t.1 = r.layout[1];
                            } else {
                                read.told.push((r.resource, r.layout[1]));
                            }
                        }
                        read.texture(r);
                    }
                }
                _ => {
                    #[cfg(feature = "diagnostics")]
                    stats::add(stats::UNKNOWN_GROUPS, 1);
                    read.keep(FULL);
                }
            }
        }
    }
    #[cfg(feature = "diagnostics")]
    {
        stats::add(stats::PASSED, read.kept.len() as u64);
        stats::add(stats::DROPPED_BEFORE, u64::from(read.dropped[0]));
        stats::add(stats::DROPPED_AFTER, u64::from(read.dropped[1]));
        stats::add(stats::CALLS, 1);
        stats::add(stats::TEXTURES_PASSED, read.textures.len() as u64);
        stats::add(stats::TEXTURES_REFUSED, u64::from(read.refused));
        if read.kept.is_empty() && read.textures.is_empty() {
            stats::add(stats::EMPTY_CALLS, 1);
        }
        if read.orders_indirect {
            stats::add(stats::CALLS_ORDERING_INDIRECT, 1);
        }
    }
}

impl Read {
    /// The kept entries that order execute-indirect after them also order
    /// the clamp's read of the record, a compute shader's (`crate::indirect`)
    /// that stands between them and the fetch: SyncAfter EXECUTE_INDIRECT gets
    /// COMPUTE_SHADING, AccessAfter INDIRECT_ARGUMENT gets SHADER_RESOURCE.
    /// (vkd3d-proton's mapping of the two has both already; D3D12 does not
    /// promise it.)
    fn widen(&mut self) {
        if kinds::on() && self.kept.iter().any(|g| kinds::only_indirect(g.sync[1])) {
            kinds::add(kinds::INDIRECT);
        }
        for g in &mut self.kept {
            let before = *g;
            if g.sync[1] & SYNC_EXECUTE_INDIRECT != 0 {
                g.sync[1] |= SYNC_COMPUTE_SHADING;
            }
            if g.access[1] & ACCESS_INDIRECT_ARGUMENT != 0 {
                g.access[1] |= ACCESS_SHADER_RESOURCE;
            }
            self.widened += u32::from(*g != before);
        }
    }

    /// The kept entries whose access pair D3D12 refuses in a global barrier
    /// ([`Global::global_takes`]: the title states them of one buffer)
    /// keep their syncs, which order, and name any access before and
    /// after.
    fn host_access(&mut self) {
        for g in &mut self.kept {
            if !g.global_takes() {
                g.access = [ACCESS_COMMON, ACCESS_COMMON];
                self.any_access += 1;
            }
        }
        if kinds::on() && self.any_access > 0 {
            kinds::add(kinds::ANY_ACCESS);
        }
        #[cfg(feature = "diagnostics")]
        stats::add(stats::ANY_ACCESS, u64::from(self.any_access));
    }

    /// Removes duplicate and strictly subsumed global barriers within a single
    /// `Barrier` call in place.
    ///
    /// Title `GROUP_BUFFER` batches commonly carry many per-buffer barriers with
    /// identical `(sync, access)` masks, all of which map to global barriers on
    /// the host. Coalescing them after [`Self::widen`] and [`Self::host_access`]
    /// sends only the minimal incomparable set to `ID3D12GraphicsCommandList7::Barrier`.
    fn coalesce_globals(&mut self) {
        if self.kept.len() <= 1 {
            return;
        }
        if self.kept.contains(&FULL) {
            self.kept.clear();
            self.kept.push(FULL);
            return;
        }
        let mut write = 0usize;
        for read in 0..self.kept.len() {
            let g = self.kept[read];
            if self.kept[..write].iter().any(|prev| prev.subsumes(g)) {
                continue;
            }
            let mut keep = 0usize;
            for i in 0..write {
                if !g.subsumes(self.kept[i]) {
                    self.kept[keep] = self.kept[i];
                    keep += 1;
                }
            }
            self.kept[keep] = g;
            write = keep + 1;
        }
        self.kept.truncate(write);
    }

    /// One texture entry of a group, as a barrier on the texture's host
    /// texture (made now if it is not: the module's notes), with what it
    /// says to the list and to the texture's twin.
    fn texture(&mut self, r: &TextureRecord) {
        use windows::core::Interface;
        let resource = r.resource as crate::object::This;
        let Some((copy, twin)) = (!resource.is_null()).then(|| crate::resource::host_side(resource)).flatten() else {
            self.refused += 1;
            return;
        };
        // A texture of the layer's own (an object at a loaded handle,
        // `crate::resource::HostTexture::rest`): its uses move it.
        if copy.rest().is_some() {
            return;
        }
        let depth_unordered = crate::resource::depth_and_unordered(resource);
        let [before, after] = [0, 1].map(|i| side(r.layout[i], r.access[i], r.sync[i], depth_unordered));
        let at = match self.copies.iter().position(|c| std::sync::Arc::ptr_eq(c, &copy)) {
            Some(at) => at,
            None => {
                self.copies.push(copy.clone());
                self.copies.len() - 1
            }
        };
        if let Some(twin) = twin {
            let [from, to] = r.layout;
            // The twin is only read/written in UNORDERED_ACCESS (and its
            // entry/exit copies); skip emitting a global barrier for non-UAV
            // depth transitions (e.g. DEPTH_STENCIL_WRITE <-> SHADER_RESOURCE)
            // that otherwise widen to ACCESS_COMMON full-GPU cache flushes.
            if from == LAYOUT_UNORDERED_ACCESS || to == LAYOUT_UNORDERED_ACCESS {
                self.take(Global { sync: r.sync, access: r.access });
            }
            if to == LAYOUT_UNORDERED_ACCESS && !matches!(from, LAYOUT_UNORDERED_ACCESS | LAYOUT_UNDEFINED) {
                self.twins.push((true, at, twin, r.sub));
            } else if from == LAYOUT_UNORDERED_ACCESS && !matches!(to, LAYOUT_UNORDERED_ACCESS | LAYOUT_UNDEFINED) {
                self.twins.push((false, at, twin, r.sub));
            }
        }
        let mut zeros = false;
        // (Only an entry out of the undefined layout takes a texture into
        // use: the others cost no query of the resource.)
        if self.direct && r.layout[0] == LAYOUT_UNDEFINED && r.layout[1] != LAYOUT_UNDEFINED && copy.pooled() {
            // SAFETY: a plain query on a live resource.
            let desc = unsafe { copy.texture.GetDesc() };
            if let Some(taken) = taken(r.layout, r.flags, desc.Flags, desc.Format.0 as u32, desc.SampleDesc.Count) {
                note_taken(taken);
                let list = match taken {
                    Taken::Cleared => Some(&mut self.zeroed),
                    Taken::Copied => Some(&mut self.copied),
                    _ => None,
                };
                zeros = list.is_some();
                list.into_iter().for_each(|list| list.push(self.textures.len()));
            }
        }
        self.textures.push(Texture {
            sync: [before.2, after.2],
            access: [before.1, after.1],
            layout: [before.0, after.0],
            resource: copy.texture.as_raw(),
            sub: r.sub,
            flags: r.flags,
        });
        self.says.push((at, zeros || written_layout(r.layout[1])));
    }

    fn keep(&mut self, g: Global) {
        self.orders_indirect |= g.orders_indirect();
        self.kept.push(g);
    }

    /// One entry of a group: kept, dropped, or made [`FULL`].
    fn take(&mut self, g: Global) {
        if !g.known() {
            #[cfg(feature = "diagnostics")]
            stats::add(stats::UNKNOWN_VALUES, 1);
            self.keep(FULL);
        } else if g.sync[0] == SYNC_NONE {
            self.dropped[0] += 1;
        } else if g.sync[1] == SYNC_NONE {
            self.dropped[1] += 1;
        } else {
            self.keep(g);
        }
    }
}

/// The ops line of a title call `(count, groups)` that [`read`] read into
/// `read`: each entry in the title's order, then what was kept, and what the
/// host was given (`recorded`).
#[cfg(feature = "diagnostics")]
pub(crate) fn describe(count: u32, groups: *const u8, read: &Read, recorded: &str) -> String {
    let mut text = String::from("title barriers:");
    if groups.is_null() || count > MOST_GROUPS {
        text.push_str(&format!(" {count} groups at {groups:?}: not read"));
    } else {
        // SAFETY: as in `read`.
        let groups = unsafe { std::slice::from_raw_parts(groups.cast::<Group>(), count as usize) };
        let mut first = true;
        for group in groups {
            let mut entry = |s: String| {
                text.push_str(if first { " " } else { "; " });
                text.push_str(&s);
                first = false;
            };
            match group.kind {
                _ if group.records.is_null() || group.count == 0 || group.count > MOST_RECORDS => {
                    entry(format!("group of type {} with {} records: not read", group.kind, group.count))
                }
                GROUP_BUFFER => {
                    // SAFETY: as in `read`.
                    let records = unsafe {
                        std::slice::from_raw_parts(group.records.cast::<BufferRecord>(), group.count as usize)
                    };
                    for r in records {
                        let range = if (r.offset, r.size) == (0, u64::MAX) {
                            String::new()
                        } else {
                            format!(" range {:#x}+{:#x}", r.offset, r.size)
                        };
                        entry(format!(
                            "buffer {:#x}{range} {}",
                            r.resource,
                            Global { sync: r.sync, access: r.access }.text()
                        ));
                    }
                }
                GROUP_TEXTURE => {
                    // SAFETY: as in `read`.
                    let records = unsafe {
                        std::slice::from_raw_parts(group.records.cast::<TextureRecord>(), group.count as usize)
                    };
                    for r in records {
                        let s = r.sub;
                        entry(format!(
                            "texture {:#x} sub {}+{} {}+{} plane {}+{} {} layout {}>{} flags {:#x}",
                            r.resource,
                            s[0],
                            s[1],
                            s[2],
                            s[3],
                            s[4],
                            s[5],
                            Global { sync: r.sync, access: r.access }.text(),
                            layout_name(r.layout[0]),
                            layout_name(r.layout[1]),
                            r.flags
                        ));
                    }
                }
                kind => entry(format!("group of unknown type {kind} with {} records", group.count)),
            }
        }
    }
    let widened = if read.widened > 0 {
        format!(" ({} given COMPUTE_SHADING / SHADER_RESOURCE for the clamp's read)", read.widened)
    } else {
        String::new()
    };
    let widened = if read.any_access > 0 {
        format!("{widened} ({} given any access: pairs no global barrier takes)", read.any_access)
    } else {
        widened
    };
    text.push_str(&format!(
        " -> {} global{widened}, {} dropped (SyncBefore NONE {}, SyncAfter NONE {}){}; {recorded}",
        read.kept.len(),
        read.dropped[0] + read.dropped[1],
        read.dropped[0],
        read.dropped[1],
        if read.orders_indirect { ", orders execute-indirect" } else { "" },
    ));
    text
}

/// A wait of the layer's own: what follows it, and why.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Wait {
    /// After the clamp's dispatch, before the executions read its scratch
    /// (`crate::indirect`).
    ClampAfter,
    /// Before a copy on the card (`crate::list` `copy_owned`, the texture
    /// and buffer copies of memory the GPU owns).
    CopyBefore,
    /// Between the two copies through a list buffer of `copy_owned`.
    #[allow(dead_code)]
    CopyBetween,
    /// After a copy on the card.
    CopyAfter,
    /// Before the byte dump's copies (`LARP_DUMP_DRAW_BYTES`).
    #[cfg(feature = "diagnostics")]
    Dump,
}

impl Wait {
    /// The global barrier it is: from the accesses that may have written
    /// what follows reads, to the access that follows.
    /// - After the clamp: its compute writes before; the fetch after.
    /// - Before a copy: earlier accesses, including copies and uploads
    ///   recorded outside this helper; the copy after, named by its sync.
    /// - Between the two copies through a list buffer: the first copy's
    ///   read of a range the second writes.
    /// - After a copy: its reads and writes before; anything after.
    /// - Before the dump's copies: anything before; the copies after.
    ///
    /// A global barrier whose access before is any (COMMON) has any after:
    /// D3D12 refuses another (the list does not close; vkd3d-proton takes
    /// it), so such a wait names what follows by its sync.
    #[cfg(feature = "diagnostics")]
    fn global(self) -> Global {
        match self {
            Wait::ClampAfter => Global {
                sync: [SYNC_COMPUTE_SHADING, SYNC_EXECUTE_INDIRECT],
                access: [ACCESS_UNORDERED_ACCESS, ACCESS_INDIRECT_ARGUMENT],
            },
            Wait::CopyBefore => Global { sync: [SYNC_ALL, SYNC_COPY], access: [ACCESS_COMMON, ACCESS_COMMON] },
            Wait::CopyBetween => Global { sync: [SYNC_COPY, SYNC_COPY], access: [ACCESS_COPY_SOURCE, ACCESS_COPY_DEST] },
            Wait::CopyAfter => Global { sync: [SYNC_COPY, SYNC_ALL], access: [ACCESS_COPY_SOURCE | ACCESS_COPY_DEST, ACCESS_COMMON] },
            Wait::Dump => Global { sync: [SYNC_ALL, SYNC_COPY], access: [ACCESS_COMMON, ACCESS_COMMON] },
        }
    }

    #[cfg(feature = "diagnostics")]
    fn name(self) -> &'static str {
        match self {
            Wait::ClampAfter => "after a clamp",
            Wait::CopyBefore => "before a copy on the card",
            Wait::CopyBetween => "between the copies through a list buffer",
            Wait::CopyAfter => "after a copy on the card",
            Wait::Dump => "before the dump's copies of the draw above",
        }
    }

    #[cfg(feature = "diagnostics")]
    fn site(self) -> usize {
        match self {
            Wait::ClampAfter => stats::SITE_CLAMP_AFTER,
            Wait::CopyBefore => stats::SITE_COPY_BEFORE,
            Wait::CopyBetween => stats::SITE_COPY_BETWEEN,
            Wait::CopyAfter => stats::SITE_COPY_AFTER,
            Wait::Dump => stats::SITE_DUMP,
        }
    }
}

/// Records the wait `wait` of the layer's own into `list`: its global
/// barrier ([`Wait::global`]).
#[cfg(feature = "diagnostics")]
#[track_caller]
pub(crate) fn wait(list: &HostList, wait: Wait) {
    list.noted_barrier();
    #[cfg(feature = "diagnostics")]
    {
        let line = || format!("wait (ours, {}): global {}", wait.name(), wait.global().text());
        if wait == Wait::Dump {
            // (Not the dump's draw's number for what follows.)
            crate::capture::keep_last_op(|| list.note_op(line));
        } else {
            list.note_op(line);
        }
        recorded(list, wait.site());
    }
    #[cfg(feature = "diagnostics")]
    crate::passes::by(wait.site());
    record(&list.list7, &[wait.global()], &[]);
}

/// Records the wait `wait` of the layer's own into `list` using targeted
/// buffer barriers on `buffers` (`D3D12_BARRIER_TYPE_BUFFER`).
#[track_caller]
pub(crate) fn wait_buffers(
    list: &HostList,
    #[cfg_attr(not(feature = "diagnostics"), allow(unused_variables))] wait: Wait,
    buffers: &[Buffer],
) {
    if buffers.is_empty() {
        return;
    }
    list.noted_barrier();
    #[cfg(feature = "diagnostics")]
    {
        list.note_op(|| format!("wait (ours, {}): {} buffer barriers", wait.name(), buffers.len()));
        recorded(list, wait.site());
        crate::passes::by(wait.site());
    }
    record_buffers(&list.list7, buffers);
}

/// One `Barrier` call of the buffer barriers `buffers` into `list7`.
#[track_caller]
pub(crate) fn record_buffers(list7: &ID3D12GraphicsCommandList7, buffers: &[Buffer]) {
    if buffers.is_empty() {
        return;
    }
    record_groups(list7, &[], buffers, &[]);
}

/// One `Barrier` call of the global barriers `globals` and the texture
/// barriers `textures` (not both empty), a group of each kind there is.
#[track_caller]
fn record(list7: &ID3D12GraphicsCommandList7, globals: &[Global], textures: &[Texture]) {
    counted(list7, globals);
    if kinds::on() {
        kinds::call(globals, textures);
    }
    record_ordered(globals, textures, 0, |groups| {
        if !groups.is_empty() {
            // SAFETY: an open list; `Global` and `Texture` have the native D3D12
            // layouts, the groups live through the call, and resources are held.
            unsafe { list7.Barrier(groups) };
        }
    });
}

/// `LARP_BARRIER_KINDS=1`: how many `Barrier` calls a frame wait for more
/// than the title asked, by why, in one line every thousand frames.
mod kinds {
    use super::{Global, SYNC_ALL, SYNC_ALL_SHADING, SYNC_COMPUTE_SHADING, SYNC_COPY, SYNC_EXECUTE_INDIRECT, SYNC_NONE, Texture};
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    /// Every call of [`super::record`].
    const CALLS: usize = 0;
    /// Title calls with an entry [`only_indirect`].
    pub(super) const INDIRECT: usize = 1;
    /// Title calls with an entry given any access.
    pub(super) const ANY_ACCESS: usize = 2;
    /// Calls made of the title's legacy transitions, all behind all.
    pub(super) const LEGACY: usize = 3;
    /// Calls [`pixel_only`] but for the copy stage.
    const PIXEL: usize = 4;
    /// Calls with a texture entry of ALL on either side.
    const ALL_TEXTURES: usize = 5;
    static N: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];
    static SAID: AtomicU64 = AtomicU64::new(0);

    pub(super) fn on() -> bool {
        static ON: OnceLock<bool> = OnceLock::new();
        *ON.get_or_init(|| std::env::var("LARP_BARRIER_KINDS").is_ok_and(|v| v.trim() == "1"))
    }

    pub(super) fn add(kind: usize) {
        N[kind].fetch_add(1, Relaxed);
    }

    /// An after side that names the indirect arguments and no stage that has
    /// compute in it: [`super::Read::widen`] adds a wait of all later compute.
    pub(super) fn only_indirect(sync: u32) -> bool {
        sync & SYNC_EXECUTE_INDIRECT != 0 && sync & (SYNC_ALL | SYNC_ALL_SHADING | SYNC_COMPUTE_SHADING) == 0
    }

    /// A call after which nothing but pixel shaders waits, had [`super::side`]
    /// not added the copy stage to at least one of its textures.
    pub(super) fn pixel_only(globals: &[Global], textures: &[Texture]) -> bool {
        const PIXEL_SHADING: u32 = 0x10;
        let quiet = |s: u32| s == SYNC_NONE || s & !(PIXEL_SHADING | SYNC_COPY) == 0;
        globals.iter().all(|g| g.sync[1] == SYNC_NONE || g.sync[1] == PIXEL_SHADING)
            && textures.iter().all(|t| quiet(t.sync[1]))
            && textures.iter().any(|t| t.sync[1] == PIXEL_SHADING | SYNC_COPY)
    }

    pub(super) fn call(globals: &[Global], textures: &[Texture]) {
        add(CALLS);
        if pixel_only(globals, textures) {
            add(PIXEL);
        }
        if textures.iter().any(|t| (t.sync[0] | t.sync[1]) & SYNC_ALL != 0) {
            add(ALL_TEXTURES);
        }
        let (frame, said) = (crate::frame::current(), SAID.load(Relaxed));
        if frame < said + 1000 || SAID.compare_exchange(said, frame, Relaxed, Relaxed).is_err() {
            return;
        }
        let a_frame = |k: usize| N[k].swap(0, Relaxed) as f64 / (frame - said) as f64;
        let [calls, indirect, any, legacy, pixel, all] = std::array::from_fn(a_frame);
        tracing::info!(
            "barrier kinds, calls a frame over {} frames: {calls:.1} in all; {indirect:.1} of the title's guard only indirect \
             arguments and make compute wait as well; {any:.1} given any access; {legacy:.1} legacy transitions; {pixel:.1} make \
             copies wait beside pixel shaders alone; {all:.1} with a texture behind or ahead of everything",
            frame - said,
        );
    }
}

/// Counts one of our `Barrier` calls for the card's timing.
#[inline(always)]
#[track_caller]
fn counted(list7: &ID3D12GraphicsCommandList7, globals: &[Global]) {
    use crate::cardzones::Wait;
    crate::cardzones::waited(list7, || match globals {
        [] => Wait::Named,
        g if g.iter().any(|g| g.sync[0] & SYNC_ALL != 0) => Wait::All,
        _ => Wait::Global,
    });
}

fn env_enabled_by_default(name: &str) -> bool {
    !std::env::var(name).is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
}

/// Compact adjacent identical-tuple texture barriers covering contiguous mip or
/// array-slice ranges into single `D3D12_TEXTURE_BARRIER` entries.
fn compact_texture_runs(textures: &[Texture], enabled: bool) -> std::borrow::Cow<'_, [Texture]> {
    if !enabled || textures.len() < 2 {
        return std::borrow::Cow::Borrowed(textures);
    }
    let can_merge = |prev: &Texture, next: &Texture| -> bool {
        prev.resource == next.resource
            && prev.sync == next.sync
            && prev.access == next.access
            && prev.layout == next.layout
            && prev.flags == next.flags
            && prev.sub[1] > 0
            && next.sub[1] > 0
            && prev.sub[4] == next.sub[4]
            && prev.sub[5] == next.sub[5]
            && ((prev.sub[0] == next.sub[0]
                && prev.sub[1] == next.sub[1]
                && prev.sub[2].checked_add(prev.sub[3]) == Some(next.sub[2]))
                || (prev.sub[2] == next.sub[2]
                    && prev.sub[3] == next.sub[3]
                    && prev.sub[0].checked_add(prev.sub[1]) == Some(next.sub[0])))
    };
    if !textures.windows(2).any(|w| can_merge(&w[0], &w[1])) {
        return std::borrow::Cow::Borrowed(textures);
    }
    let mut out = Vec::with_capacity(textures.len());
    for &t in textures {
        if let Some(last) = out.last_mut()
            && can_merge(last, &t)
        {
            if last.sub[0] == t.sub[0] && last.sub[1] == t.sub[1] {
                last.sub[3] += t.sub[3];
            } else {
                last.sub[1] += t.sub[1];
            }
            continue;
        }
        out.push(t);
    }
    std::borrow::Cow::Owned(out)
}

/// D3D12 Enhanced Barriers, "Barrier Ordering": group indices are part of
/// queue order. Keep a texture prefix *before* a subsequent global, even
/// when both calls can share one Barrier. Compact each texture run alone.
fn record_ordered(globals: &[Global], textures: &[Texture], prefix: usize, emit: impl FnOnce(&[D3D12_BARRIER_GROUP])) {
    static RUNS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let enabled = textures.len() > 1 && *RUNS.get_or_init(|| env_enabled_by_default("LARP_TRANSITION_RUNS"));
    let (before, after) = textures.split_at(prefix);
    let before = compact_texture_runs(before, enabled);
    let after = compact_texture_runs(after, enabled);
    let texture_group = |run: &[Texture]| D3D12_BARRIER_GROUP {
        Type: D3D12_BARRIER_TYPE_TEXTURE,
        NumBarriers: run.len() as u32,
        Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: run.as_ptr().cast() },
    };
    let mut groups = [D3D12_BARRIER_GROUP::default(); 3];
    let mut count = 0;
    if !before.is_empty() {
        groups[count] = texture_group(&before);
        count += 1;
    }
    if !globals.is_empty() {
        groups[count] = D3D12_BARRIER_GROUP {
            Type: D3D12_BARRIER_TYPE_GLOBAL,
            NumBarriers: globals.len() as u32,
            Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: globals.as_ptr().cast() },
        };
        count += 1;
    }
    if !after.is_empty() {
        groups[count] = texture_group(&after);
        count += 1;
    }
    emit(&groups[..count]);
}

/// Finalized barriers from one or more consecutive title calls.
#[derive(Default)]
pub(crate) struct Batch {
    globals: Vec<Global>,
    textures: Vec<Texture>,
    /// Number of textures queued before the single contiguous global group.
    prefix: usize,
}

// SAFETY: texture pointers reference free-threaded D3D12 resources held by the
// originating HostList via `HostList::stated`.
unsafe impl Send for Batch {}

fn subresources_overlap(a: [u32; 6], b: [u32; 6]) -> bool {
    let whole_a = a[1] == 0 && a[0] == ALL_SUBRESOURCES;
    let whole_b = b[1] == 0 && b[0] == ALL_SUBRESOURCES;
    if whole_a || whole_b {
        return true;
    }
    if a[1] == 0 || b[1] == 0 {
        return a[1] != b[1] || a[0] == b[0];
    }
    let span = |s: u32, n: u32| (s, s.saturating_add(n));
    let overlaps = |(a0, a1): (u32, u32), (b0, b1): (u32, u32)| a0 < b1 && b0 < a1;
    overlaps(span(a[0], a[1]), span(b[0], b[1]))
        && overlaps(span(a[2], a[3]), span(b[2], b[3]))
        && overlaps(span(a[4], a[5]), span(b[4], b[5]))
}

fn global_ordering_boundary(g: &Global) -> bool {
    *g == FULL
        || g.sync[0] == SYNC_SPLIT
        || g.sync[1] == SYNC_SPLIT
        || g.access[0] == ACCESS_NO_ACCESS
        || g.access[1] == ACCESS_NO_ACCESS
}

fn texture_ordering_boundary(t: &Texture) -> bool {
    t.sync[0] == SYNC_SPLIT
        || t.sync[1] == SYNC_SPLIT
        || t.access[0] == ACCESS_NO_ACCESS
        || t.access[1] == ACCESS_NO_ACCESS
        || t.layout[0] == LAYOUT_UNDEFINED
        || t.layout[1] == LAYOUT_UNDEFINED
        || t.flags & BARRIER_FLAG_DISCARD != 0
}

fn ordering_boundary(globals: &[Global], textures: &[Texture]) -> bool {
    globals.iter().any(global_ordering_boundary) || textures.iter().any(texture_ordering_boundary)
}

fn mixed_barriers_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| env_enabled_by_default("LARP_COALESCE_MIXED_BARRIERS"))
}

/// A global names no resource. Unless it is buffer-only, keep a separate
/// call for any possible read/write or write/write handoff when coalescing
/// a texture prefix ahead of a global barrier. COMMON can include writes,
/// and unrecognized masks do not prove independence.
fn mixed_hazard(textures: &[Texture], globals: &[Global]) -> bool {
    const BUFFER_ONLY: u32 = 0x1 | ACCESS_CONSTANT_BUFFER | 0x4 | ACCESS_INDIRECT_ARGUMENT;
    const READS: u32 = BUFFER_ONLY
        | ACCESS_DEPTH_STENCIL_READ
        | ACCESS_SHADER_RESOURCE
        | ACCESS_COPY_SOURCE
        | ACCESS_RESOLVE_SOURCE
        | ACCESS_SHADING_RATE_SOURCE;
    let read = |access: u32| access != ACCESS_COMMON && access & !READS == 0;
    globals.iter().any(|g| {
        if g.access.iter().all(|&a| a != ACCESS_COMMON && a & !BUFFER_ONLY == 0) {
            return false;
        }
        !read(g.access[0]) || textures.iter().any(|t| !read(t.access[1]))
    })
}

/// The stages a barrier's sync names, each of the collective ones with those
/// it stands for.
fn stages(sync: u32) -> u32 {
    const NON_PIXEL: u32 = 0x8 | SYNC_COMPUTE_SHADING | 0x100;
    let mut all = sync;
    for (collective, holds) in [
        (SYNC_ALL, u32::MAX),
        (SYNC_DRAW, 0x4 | 0x8 | 0x10 | SYNC_DEPTH_STENCIL | SYNC_RENDER_TARGET),
        (SYNC_ALL_SHADING, NON_PIXEL | 0x10 | 0x2000),
        (0x2000, NON_PIXEL),
    ] {
        if sync & collective != 0 {
            all |= holds;
        }
    }
    all
}

/// Whether a barrier of sync `then`, recorded in a call of its own behind one of
/// sync `first`, waits by it for work it does not name itself. In one call the
/// two would have no order (the enhanced barriers' specification, on aliasing:
/// barriers on different subresources have none), and the two resources may
/// share memory (`crate::poolheap`).
fn waits_through(first: [u32; 2], then: [u32; 2]) -> bool {
    let waits = stages(then[0]);
    stages(first[1]) & waits != 0 && stages(first[0]) & !waits != 0
}

impl Batch {
    pub(crate) fn is_empty(&self) -> bool {
        self.globals.is_empty() && self.textures.is_empty()
    }

    fn full(&self) -> bool {
        self.globals == [FULL] && self.textures.is_empty()
    }

    pub(crate) fn clear(&mut self) {
        self.globals.clear();
        self.textures.clear();
        self.prefix = 0;
        if self.globals.capacity() > MOST_RECORDS as usize {
            self.globals.shrink_to(MOST_RECORDS as usize);
        }
        if self.textures.capacity() > MOST_RECORDS as usize {
            self.textures.shrink_to(MOST_RECORDS as usize);
        }
    }

    pub(crate) fn try_merge(&mut self, globals: &[Global], textures: &[Texture]) -> bool {
        self.try_merge_with(globals, textures, mixed_barriers_enabled())
    }

    fn try_merge_with(&mut self, globals: &[Global], textures: &[Texture], mixed: bool) -> bool {
        if globals.is_empty() && textures.is_empty() {
            return true;
        }
        if !self.is_empty() {
            if self.full() && globals == [FULL] && textures.is_empty() {
                return true;
            }
            if self.globals.len() + globals.len() > MOST_RECORDS as usize
                || self.textures.len() + textures.len() > MOST_RECORDS as usize
                || ordering_boundary(&self.globals, &self.textures)
                || ordering_boundary(globals, textures)
                || textures.iter().any(|b| {
                    self.textures.iter().any(|a| {
                        if a.resource == b.resource {
                            subresources_overlap(a.sub, b.sub)
                        } else {
                            waits_through(a.sync, b.sync)
                        }
                    }) || self.globals.iter().any(|a| waits_through(a.sync, b.sync))
                })
                || globals.iter().any(|b| {
                    let before = self.textures.iter().map(|a| a.sync).chain(self.globals.iter().map(|a| a.sync));
                    before.into_iter().any(|a| waits_through(a, b.sync))
                })
            {
                return false;
            }
            if !self.textures.is_empty() && !globals.is_empty() {
                // G,T,G needs two distinct global groups. Never deduplicate
                // globals across intervening transitions.
                if !mixed
                    || (!self.globals.is_empty() && self.prefix != self.textures.len())
                    || mixed_hazard(&self.textures, globals)
                {
                    return false;
                }
                self.prefix = self.textures.len();
            }
        }
        if !globals.is_empty() {
            let had_globals = !self.globals.is_empty();
            for &g in globals {
                if !had_globals || !self.globals.contains(&g) {
                    self.globals.push(g);
                }
            }
        }
        self.textures.extend_from_slice(textures);
        true
    }

    #[track_caller]
    pub(crate) fn flush(&mut self, list: &HostList) {
        if !self.is_empty() {
            if !self.globals.is_empty() {
                list.noted_barrier();
            }
            #[cfg(feature = "diagnostics")]
            crate::passes::by(stats::SITE_TITLE);
            counted(&list.list7, &self.globals);
            record_ordered(&self.globals, &self.textures, self.prefix, |groups| {
                if !groups.is_empty() {
                    // SAFETY: open list, textures held by HostList::stated.
                    unsafe { list.list7.Barrier(groups) };
                }
            });
            #[cfg(feature = "diagnostics")]
            recorded(list, stats::SITE_TITLE);
            self.clear();
        }
    }
}

/// Coalescing variant of [`title_groups`] for consecutive `BARRIER_GROUPS` calls
/// on a deferred command stream. Calls with twins or pool-clear work flush
/// `pending` first and run immediately to preserve exact command order.
pub(crate) fn title_groups_batched(list: &HostList, count: u32, groups: *const u8, pending: &mut Batch) -> bool {
    static MERGE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*MERGE.get_or_init(|| env_enabled_by_default("LARP_BARRIER_MERGE")) {
        pending.flush(list);
        return title_groups(list, count, groups);
    }
    thread_local! {
        static READ: std::cell::RefCell<Read> = Default::default();
    }
    READ.with_borrow_mut(|read| {
        // SAFETY: a plain query on a live list.
        read.direct = unsafe { list.list7.GetType() }
            == windows::Win32::Graphics::Direct3D12::D3D12_COMMAND_LIST_TYPE_DIRECT;
        self::read(count, groups, read);
        read.widen();
        read.host_access();
        read.coalesce_globals();
        #[cfg(feature = "diagnostics")]
        stated(list, read);
        for (texture, &(at, says)) in read.textures.iter().zip(&read.says) {
            list.stated(&read.copies[at], texture.sub, texture.layout[1], says);
        }
        let has_side_work = !read.twins.is_empty() || !read.zeroed.is_empty() || !read.copied.is_empty();
        if has_side_work {
            pending.flush(list);
            for (_, at, twin, sub) in read.twins.iter().filter(|t| !t.0) {
                list.twin_out(&read.copies[*at], twin, *sub);
            }
            if !(read.kept.is_empty() && read.textures.is_empty()) {
                if !read.kept.is_empty() {
                    list.noted_barrier();
                }
                #[cfg(feature = "diagnostics")]
                crate::passes::by(stats::SITE_TITLE);
                if read.zeroed.is_empty() && read.copied.is_empty() {
                    record(&list.list7, &read.kept, &read.textures);
                } else {
                    zero_textures(list, read);
                }
                #[cfg(feature = "diagnostics")]
                recorded(list, stats::SITE_TITLE);
            }
            for (_, at, twin, sub) in read.twins.iter().filter(|t| t.0) {
                list.twin_in(&read.copies[*at], twin, *sub);
            }
        } else if !(read.kept.is_empty() && read.textures.is_empty()) {
            if !pending.try_merge(&read.kept, &read.textures) {
                pending.flush(list);
                let merged = pending.try_merge(&read.kept, &read.textures);
                debug_assert!(merged);
            }
        }
        read.textures.clear();
        read.copies.clear();
        read.twins.clear();
        read.orders_indirect
    })
}

/// One `Barrier` call of `globals`, `buffers`, and `textures`.
#[track_caller]
fn record_groups(
    list7: &ID3D12GraphicsCommandList7,
    globals: &[Global],
    buffers: &[Buffer],
    textures: &[Texture],
) {
    let mut groups = [D3D12_BARRIER_GROUP::default(); 3];
    let mut count = 0;
    if !globals.is_empty() {
        groups[count] = D3D12_BARRIER_GROUP {
            Type: D3D12_BARRIER_TYPE_GLOBAL,
            NumBarriers: globals.len() as u32,
            Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: globals.as_ptr().cast() },
        };
        count += 1;
    }
    if !buffers.is_empty() {
        groups[count] = D3D12_BARRIER_GROUP {
            Type: D3D12_BARRIER_TYPE_BUFFER,
            NumBarriers: buffers.len() as u32,
            Anonymous: D3D12_BARRIER_GROUP_0 { pBufferBarriers: buffers.as_ptr().cast() },
        };
        count += 1;
    }
    if !textures.is_empty() {
        groups[count] = D3D12_BARRIER_GROUP {
            Type: D3D12_BARRIER_TYPE_TEXTURE,
            NumBarriers: textures.len() as u32,
            Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: textures.as_ptr().cast() },
        };
        count += 1;
    }
    if count == 0 {
        return;
    }
    counted(list7, globals);
    // SAFETY: an open list; `Global` has `D3D12_GLOBAL_BARRIER`'s layout,
    // `Buffer` `D3D12_BUFFER_BARRIER`'s, and `Texture` `D3D12_TEXTURE_BARRIER`'s,
    // the barriers outlive the call, and the resources they borrow are held
    // by the caller.
    unsafe { list7.Barrier(&groups[..count]) };
}

/// A title call `(count, groups)` on `list`: read, and recorded as one
/// `Barrier` call of its buffer entries as global barriers (those
/// ordering execute-indirect widened for the clamp's read,
/// [`Read::widen`]) and its texture entries as texture barriers (nothing
/// when no entry is left), with the copies of depth textures' twins ahead
/// of and behind it ([`Read::twins`]). The list is told what the entries
/// say of each texture (`HostList::stated`). Whether an entry orders
/// execute-indirect after it.
pub(crate) fn title_groups(list: &HostList, count: u32, groups: *const u8) -> bool {
    thread_local! {
        static READ: std::cell::RefCell<Read> = Default::default();
    }
    READ.with_borrow_mut(|read| {
        // SAFETY: a plain query on a live list.
        read.direct = unsafe { list.list7.GetType() } == windows::Win32::Graphics::Direct3D12::D3D12_COMMAND_LIST_TYPE_DIRECT;
        self::read(count, groups, read);
        read.widen();
        read.host_access();
        read.coalesce_globals();
        #[cfg(feature = "diagnostics")]
        list.note_op(|| {
            let recorded = if read.kept.is_empty() && read.textures.is_empty() {
                "nothing recorded".to_owned()
            } else {
                format!(
                    "one Barrier call of {} global and {} texture barriers ({} twins given their depth textures, {} depth textures their twins)",
                    read.kept.len(),
                    read.textures.len(),
                    read.twins.iter().filter(|t| t.0).count(),
                    read.twins.iter().filter(|t| !t.0).count(),
                )
            };
            describe(count, groups, read, &recorded)
        });
        #[cfg(feature = "diagnostics")]
        stated(list, read);
        for (texture, &(at, says)) in read.textures.iter().zip(&read.says) {
            list.stated(&read.copies[at], texture.sub, texture.layout[1], says);
        }
        for (_, at, twin, sub) in read.twins.iter().filter(|t| !t.0) {
            list.twin_out(&read.copies[*at], twin, *sub);
        }
        if !(read.kept.is_empty() && read.textures.is_empty()) {
            if !read.kept.is_empty() {
                list.noted_barrier();
            }
            #[cfg(feature = "diagnostics")]
            crate::passes::by(stats::SITE_TITLE);
            if read.zeroed.is_empty() && read.copied.is_empty() {
                record(&list.list7, &read.kept, &read.textures);
            } else {
                zero_textures(list, read);
            }
            #[cfg(feature = "diagnostics")]
            recorded(list, stats::SITE_TITLE);
        }
        for (_, at, twin, sub) in read.twins.iter().filter(|t| t.0) {
            list.twin_in(&read.copies[*at], twin, *sub);
        }
        // (The list holds the textures from here: `HostList::stated`.)
        read.textures.clear();
        read.copies.clear();
        read.twins.clear();
        read.orders_indirect
    })
}

/// A legacy transition of the title's (`ResourceBarrier`): title texture
/// `resource`, of one subresource or all (`u32::MAX`), from state `before`
/// to `after` ([`title_transitions`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Transition {
    pub(crate) resource: usize,
    pub(crate) subresource: u32,
    pub(crate) before: u32,
    pub(crate) after: u32,
}

/// The legacy transitions `transitions` of one title call, in order: each
/// the texture barrier between the layouts the specification gives the two
/// states, with every access either holds (sync ALL to ALL), recorded as a
/// title entry is ([`title_groups`]), in as few `Barrier` calls as
/// [`transition_runs`] allows. A title texture is driven by enhanced
/// barriers alone.
pub(crate) fn title_transitions(list: &HostList, transitions: &[Transition]) {
    thread_local! {
        static SCRATCH: std::cell::RefCell<(Vec<TextureRecord>, crate::host::FastSet<usize>)> =
            Default::default();
    }
    if transitions.is_empty() {
        return;
    }
    SCRATCH.with_borrow_mut(|(records, seen)| {
        for run in transition_runs(transitions, seen) {
            if kinds::on() {
                kinds::add(kinds::LEGACY);
            }
            records.clear();
            records.extend(run.iter().map(|t| TextureRecord {
                sync: [SYNC_ALL, SYNC_ALL],
                access: [ACCESS_COMMON, ACCESS_COMMON],
                layout: [state_layout(t.before), state_layout(t.after)],
                resource: t.resource,
                sub: [t.subresource, 0, 0, 0, 0, 0],
                flags: 0,
                _pad: 0,
            }));
            let group = Group {
                kind: GROUP_TEXTURE,
                count: records.len() as u32,
                records: records.as_ptr().cast(),
            };
            title_groups(list, 1, std::ptr::from_ref(&group).cast());
        }
    });
}

const SYNC_RENDER_TARGET: u32 = 0x40;
const ACCESS_RENDER_TARGET: u32 = 0x8;

/// What becomes of a texture in the alias pool's heap
/// (`crate::poolheap::pooled`) at a title entry that takes it into use out
/// of the undefined layout ([`taken`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Taken {
    /// Given zeros, by a clear of it as a render target.
    Cleared,
    /// Given zeros, by a copy: one that shaders write and that is no render
    /// target.
    Copied,
    // Left as it is, holding what shares its memory, and counted
    // ([`note_taken`]).
    /// Discarded into a layout only draws, clears, copies or resolves
    /// write it in.
    Written,
    /// With no discard flag.
    Kept,
    /// Of several samples.
    Samples,
    /// A depth texture, a render target of a typeless format (no view of it
    /// clears it, and D3D12 takes only a copy of a whole subresource as a
    /// target's initialisation, not [`copy_zeros`]' parts), or one that
    /// neither draws nor shaders write.
    Other,
}

/// What becomes of a pooled texture of resource flags `made`, `format` and
/// `samples` at a title entry of `layout` (before and after) and `flags`;
/// `None` where the entry does not take it into use.
///
/// The title discards textures straight into a layout its shaders read,
/// or read and write, and then reads texels it has not written (the Series
/// S profile's focus view samples two 1920x1080 targets so every frame; its
/// water reads a target a compute shader wrote part of): the console's
/// discard of a compressed target leaves its metadata saying cleared, and
/// the reads give zero. The host's discard leaves the memory as it is, here
/// other members' last writes: the focus view drew them as green and yellow
/// blocks, the water as fringes. A texture of memory of its own came out
/// right only because nothing else wrote that memory. So such a texture is
/// given zeros on the host instead.
fn taken(
    layout: [u32; 2],
    flags: u32,
    made: windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_FLAGS,
    format: u32,
    samples: u32,
) -> Option<Taken> {
    use windows::Win32::Graphics::Direct3D12::{D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS};
    if layout[0] != LAYOUT_UNDEFINED || layout[1] == LAYOUT_UNDEFINED {
        return None;
    }
    let unordered = matches!(layout[1], LAYOUT_UNORDERED_ACCESS | LAYOUT_DIRECT_UNORDERED_ACCESS);
    let target = made.contains(D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET);
    Some(if flags & 1 == 0 {
        Taken::Kept
    } else if written_layout(layout[1]) && !unordered {
        Taken::Written
    } else if samples > 1 {
        Taken::Samples
    } else if target && !typeless(format) {
        Taken::Cleared
    } else if !target && made.contains(D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS) {
        Taken::Copied
    } else {
        Taken::Other
    })
}

/// Counts what became of pooled textures taken into use, and says the
/// counts once, some way into play: what is left as it is then names what a
/// picture still wrong with the pool shared may come from. Once the line is
/// said nothing is counted: a load, and no write to the shared counters.
fn note_taken(taken: Taken) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    /// A few hundred a frame: about half a minute.
    const SAID_AT: u64 = 1 << 17;
    static SEEN: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];
    static ALL: AtomicU64 = AtomicU64::new(0);
    if ALL.load(Relaxed) >= SAID_AT {
        return;
    }
    SEEN[taken as usize].fetch_add(1, Relaxed);
    if ALL.fetch_add(1, Relaxed) + 1 == SAID_AT {
        let n = |taken: Taken| SEEN[taken as usize].load(Relaxed);
        tracing::info!(
            "alias pool: of the first {SAID_AT} times the title took a texture that shares memory into use, {} were given \
             zeros by a clear and {} by a copy; left holding what shares their memory: {} discarded to be drawn, cleared or \
             copied into, {} with no discard, {} of several samples, {} depth textures, typeless targets and others (said once)",
            n(Taken::Cleared),
            n(Taken::Copied),
            n(Taken::Written),
            n(Taken::Kept),
            n(Taken::Samples),
            n(Taken::Other),
        );
    }
}

/// A typeless format (`DXGI_FORMAT_*_TYPELESS`), which a render target view
/// cannot be made in.
fn typeless(format: u32) -> bool {
    matches!(format, 1 | 5 | 9 | 15 | 19 | 23 | 27 | 33 | 39 | 44 | 48 | 53 | 60 | 70 | 73 | 76 | 79 | 82 | 90 | 92 | 94 | 97)
}

/// The batches [`zero_textures`] records: the call's entries with each
/// picked entry (one per resource and subresource range) sent to
/// RENDER_TARGET in place, the clears' entries, and the transitions back.
///
/// A picked entry's own later entries in the same call naming the same
/// resource and range are dropped from the first batch: the resource is
/// in RENDER_TARGET then, not in the layout the picked entry named, so
/// recording them there would transition it out of RENDER_TARGET before
/// the clear (and from a layout it is not in). They collapse into the
/// picked entry: cleared once in RENDER_TARGET, then restored straight
/// to the last such entry's layout — the layout the title's chain ends
/// in.
///
/// An entry of the same resource, earlier or later, whose range overlaps
/// the picked entry's without being equal to it leaves the batch as the
/// title stated, with no clear ([`ranges_overlap`]): recording it against
/// the resource the clear has put in RENDER_TARGET would name a state it
/// is no longer in, and its own after layout could move the overlapping
/// part out of RENDER_TARGET before the clear. The check is symmetric, so
/// when both overlapping entries are picked neither is injected and the
/// whole conflicting set stands as the title stated it.
fn zeroed_batch(textures: &[Texture], zeroed: &[usize], scratch: &mut BatchScratch) {
    scratch.split(textures.len(), zeroed.len());
    for &i in zeroed {
        let t = textures[i];
        if scratch.cleared.iter().any(|&c| textures[c].resource == t.resource && textures[c].sub == t.sub) {
            continue;
        }
        // Where the chain ends is where the restore lands.
        let Some(last) = chain_end(textures, i) else { continue };
        scratch.cleared.push(i);
        let fin = textures[last];
        scratch.then.push(Texture {
            sync: [SYNC_RENDER_TARGET, fin.sync[1]],
            access: [ACCESS_RENDER_TARGET, fin.access[1]],
            layout: [LAYOUT_RENDER_TARGET, fin.layout[1]],
            resource: t.resource,
            sub: t.sub,
            flags: 0,
        });
        for j in i + 1..=last {
            if textures[j].resource == t.resource && textures[j].sub == t.sub {
                scratch.dropped[j] = true;
            }
        }
    }
    for (idx, t) in textures.iter().enumerate() {
        if scratch.dropped[idx] {
            continue;
        }
        let mut e = *t;
        if scratch.cleared.contains(&idx) {
            e.layout[1] = LAYOUT_RENDER_TARGET;
            e.access[1] = ACCESS_RENDER_TARGET;
            e.sync[1] = SYNC_RENDER_TARGET;
        }
        scratch.first.push(e);
    }
}

/// [`zeroed_batch`]'s working storage, kept per thread across calls
/// ([`BatchScratch`]): each call clears what the last left and reuses the
/// capacity, so no call allocates.
struct BatchScratch {
    cleared: Vec<usize>,
    dropped: Vec<bool>,
    then: Vec<Texture>,
    first: Vec<Texture>,
}

impl BatchScratch {
    fn new() -> Self {
        BatchScratch { cleared: Vec::new(), dropped: Vec::new(), then: Vec::new(), first: Vec::new() }
    }

    /// Clears the buffers and sizes them for this call: `dropped` one flag
    /// per entry, `then` room for the `zeroed` picks, `cleared` and `first`
    /// empty. [`zeroed_batch`] fills them through `scratch`.
    fn split(&mut self, textures: usize, zeroed: usize) {
        self.cleared.clear();
        self.dropped.clear();
        self.dropped.resize(textures, false);
        self.then.clear();
        self.then.reserve(zeroed);
        self.first.clear();
        self.first.reserve(textures);
    }
}

/// The last of the call's entries of picked entry `i`'s resource and range:
/// its layout is the one the title's chain ends in, so the one zeros given
/// at `i` must leave the texture in. `None` where the texture is given none
/// and the entries stand as the title stated them: another entry's range
/// overlaps the picked one without being equal to it ([`zeroed_batch`]), or
/// the chain ends in the undefined layout. There the call has let the
/// texture go, and may have taken another that shares its memory into use:
/// zeros written behind the call would land in that one.
fn chain_end(textures: &[Texture], i: usize) -> Option<usize> {
    let t = textures[i];
    let of = |e: &Texture| e.resource == t.resource;
    if textures.iter().any(|e| of(e) && e.sub != t.sub && ranges_overlap(t.sub, e.sub)) {
        return None;
    }
    let last = textures.iter().rposition(|e| of(e) && e.sub == t.sub)?;
    (textures[last].layout[1] != LAYOUT_UNDEFINED).then_some(last)
}

/// The barriers around the copies of zeros into the entries `copied`,
/// recorded behind the title's own batch: out of the layout that batch
/// leaves each texture in ([`chain_end`]) to where a copy writes it, and
/// back, one pair per resource and range. The title's entry stands as it
/// is, so its discard has made the texture's metadata valid before copies
/// that each write a part of it ([`zero_boxes`]). The first waits for
/// everything: what used the memory last may be any member of the pool.
fn copied_batch(textures: &[Texture], copied: &[usize]) -> (Vec<Texture>, Vec<Texture>) {
    let (mut there, mut back) = (Vec::<Texture>::new(), Vec::new());
    for &i in copied {
        let Some(last) = chain_end(textures, i) else { continue };
        let t = textures[last];
        if there.iter().any(|e| e.resource == t.resource && e.sub == t.sub) {
            continue;
        }
        there.push(Texture {
            sync: [SYNC_ALL, SYNC_COPY],
            access: [t.access[1], ACCESS_COPY_DEST],
            layout: [t.layout[1], LAYOUT_COPY_DEST],
            flags: 0,
            ..t
        });
        back.push(Texture {
            sync: [SYNC_COPY, t.sync[1]],
            access: [ACCESS_COPY_DEST, t.access[1]],
            layout: [LAYOUT_COPY_DEST, t.layout[1]],
            flags: 0,
            ..t
        });
    }
    (there, back)
}

/// One mip of a texture that [`zero_textures`] clears through an unordered
/// access view: the entry of the batch it belongs to, its view in the list's
/// heap and in this thread's own, and whether it is the entry's last.
struct ViewClear {
    entry: usize,
    gpu: windows::Win32::Graphics::Direct3D12::D3D12_GPU_DESCRIPTOR_HANDLE,
    cpu: windows::Win32::Graphics::Direct3D12::D3D12_CPU_DESCRIPTOR_HANDLE,
    last: bool,
}

/// The fewest texels of a mip for which a clear is no dearer than a copy
/// (measured: 64x64 about even, 16x16 dearer).
const LEAST_CLEARED: u64 = 64 * 64;

/// Which of the textures [`copied_batch`] sends to a copy are cleared
/// through unordered access views instead, their entries of `there` and
/// `back` changed to that layout and the views made. The card clears a large
/// texture of 32 bits a texel or more by its metadata, in a tenth of the
/// copy's time (the title's 200 MB a frame: 0.16 ms against 0.40), and the
/// bytes read are the same zeros. A clear needs its view in the heap the
/// list has set, the title's; where none is, as at the start of a list, one
/// of the layer's is set, and the next draw or dispatch sets the title's as it
/// would have. Formats the host does not store to through a typed view stay
/// copies. `LARP_ZERO_CLEAR=0`:
/// all stay copies, as before.
fn views_cleared(list: &HostList, there: &mut [Texture], back: &mut [Texture]) -> Vec<ViewClear> {
    use windows::Win32::Graphics::Direct3D12::*;
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if there.is_empty() || !*ON.get_or_init(|| !std::env::var("LARP_ZERO_CLEAR").is_ok_and(|v| matches!(v.trim(), "0" | "off"))) {
        return Vec::new();
    }
    let Some(host) = crate::host::host() else { return Vec::new() };
    let mut views = Vec::new();
    let mut kept = 0;
    for (entry, t) in there.iter().enumerate() {
        // SAFETY: the texture is borrowed from the call's `copies`, live for it.
        let Some(texture) = (unsafe { ID3D12Resource::from_raw_borrowed(&t.resource) }) else { continue };
        // SAFETY: a plain query on a live resource.
        let desc = unsafe { texture.GetDesc() };
        let had = views.len();
        if stored_typed(&host.device, desc.Format) {
            views.extend(clear_views(&desc, t.sub).map(|view| (entry, texture, view, false)));
        }
        match views[had..].last_mut() {
            Some(last) => last.3 = true,
            None => kept += 1,
        }
    }
    let asked = there.len() as u64;
    if views.is_empty() {
        note_view_clears(asked, [kept, 0, 0]);
        return Vec::new();
    }
    let n = views.len() as u32;
    let slots = list.pass_views(n).or_else(|unset| if unset { list.own_views(n).ok_or(true) } else { Err(false) });
    let own = if slots.is_ok() { clear_heap(n) } else { None };
    let (Ok((cpu, gpu, step)), Some(own)) = (slots, own) else {
        let unset = slots == Err(true);
        note_view_clears(asked, [kept, if unset { asked - kept } else { 0 }, if unset { 0 } else { asked - kept }]);
        return Vec::new();
    };
    note_view_clears(asked, [kept, 0, 0]);
    let made = views
        .iter()
        .enumerate()
        .map(|(i, (entry, texture, view, last))| {
            let at = i * step as usize;
            let c = ViewClear {
                entry: *entry,
                gpu: D3D12_GPU_DESCRIPTOR_HANDLE { ptr: gpu.ptr + at as u64 },
                cpu: D3D12_CPU_DESCRIPTOR_HANDLE { ptr: own.ptr + at },
                last: *last,
            };
            // SAFETY: a slot of this thread's heap, read when the clear is
            // recorded; a view of subresources the live texture has.
            unsafe { host.device.CreateUnorderedAccessView(*texture, None, Some(view), c.cpu) };
            crate::shows::wrote(D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu.ptr + at }, Some(*texture), "as a clear's view");
            c
        })
        .collect::<Vec<_>>();
    // SAFETY: `n` slots this list holds until it has run, from the `n` just
    // written of a heap no shader sees.
    unsafe { host.device.CopyDescriptorsSimple(n, cpu, own, D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) };
    for c in &made {
        by_clear(&mut there[c.entry], &mut back[c.entry]);
    }
    made
}

/// Changes a copy's pair of entries ([`copied_batch`]) into those of a clear
/// through an unordered access view.
fn by_clear(there: &mut Texture, back: &mut Texture) {
    (there.sync[1], there.access[1], there.layout[1]) = (SYNC_CLEAR_UAV, ACCESS_UNORDERED_ACCESS, LAYOUT_UNORDERED_ACCESS);
    (back.sync[0], back.access[0], back.layout[0]) = (SYNC_CLEAR_UAV, ACCESS_UNORDERED_ACCESS, LAYOUT_UNORDERED_ACCESS);
}

/// The views that together hold the range `sub` (a [`Texture::sub`]) of a
/// texture as `desc`, one a mip with all of its named slices; none for one
/// that stays a copy: a typeless format, several samples, a small texture
/// ([`LEAST_CLEARED`]), one of up to 2 megatexels with as many small mips as
/// others (measured: 1024x1024 with ten mips 16 us, copied 13), or no texture.
fn clear_views(
    desc: &windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_DESC,
    sub: [u32; 6],
) -> impl Iterator<Item = windows::Win32::Graphics::Direct3D12::D3D12_UNORDERED_ACCESS_VIEW_DESC> {
    use windows::Win32::Graphics::Direct3D12::*;
    let (dimension, format) = (desc.Dimension, desc.Format);
    let volume = desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D;
    let layers = u32::from(desc.DepthOrArraySize).max(1);
    let mips = u32::from(desc.MipLevels).max(1);
    let (mip_range, slices) = clear_ranges(mips, if volume { 1 } else { layers }, sub);
    let count = slices.len() as u32;
    let texels = |mip: u32| {
        (desc.Width >> mip).max(1)
            * u64::from((desc.Height >> mip).max(1))
            * u64::from(if volume { (layers >> mip).max(1) } else { count })
    };
    let small = mip_range.clone().filter(|&mip| texels(mip) < LEAST_CLEARED).count();
    let copied = format.0 == 0
        || typeless(format.0 as u32)
        || desc.SampleDesc.Count > 1
        || count == 0
        || small == mip_range.len()
        || (2 * small >= mip_range.len() && small > 0 && texels(mip_range.start) <= 2 << 20);
    mip_range
        .filter(move |_| !copied)
        .filter_map(move |mip| {
            let mut view = D3D12_UNORDERED_ACCESS_VIEW_DESC { Format: format, ..Default::default() };
            match rtv_kind(dimension, layers > 1)? {
                RtvKind::Texture3D => {
                    view.ViewDimension = D3D12_UAV_DIMENSION_TEXTURE3D;
                    view.Anonymous.Texture3D = D3D12_TEX3D_UAV { MipSlice: mip, FirstWSlice: 0, WSize: u32::MAX };
                }
                RtvKind::Texture2DArray => {
                    view.ViewDimension = D3D12_UAV_DIMENSION_TEXTURE2DARRAY;
                    view.Anonymous.Texture2DArray =
                        D3D12_TEX2D_ARRAY_UAV { MipSlice: mip, FirstArraySlice: slices.start, ArraySize: count, PlaneSlice: 0 };
                }
                RtvKind::Texture2D => {
                    view.ViewDimension = D3D12_UAV_DIMENSION_TEXTURE2D;
                    view.Anonymous.Texture2D = D3D12_TEX2D_UAV { MipSlice: mip, PlaneSlice: 0 };
                }
                RtvKind::Texture1DArray => {
                    view.ViewDimension = D3D12_UAV_DIMENSION_TEXTURE1DARRAY;
                    view.Anonymous.Texture1DArray = D3D12_TEX1D_ARRAY_UAV { MipSlice: mip, FirstArraySlice: slices.start, ArraySize: count };
                }
                RtvKind::Texture1D => {
                    view.ViewDimension = D3D12_UAV_DIMENSION_TEXTURE1D;
                    view.Anonymous.Texture1D = D3D12_TEX1D_UAV { MipSlice: mip };
                }
            }
            Some(view)
        })
}

/// Whether the host stores to `format` through a typed view, asked of the
/// device once a format: only such a view can be cleared.
fn stored_typed(
    device: &windows::Win32::Graphics::Direct3D12::ID3D12Device,
    format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
) -> bool {
    use std::sync::atomic::{AtomicU8, Ordering::Relaxed};
    use windows::Win32::Graphics::Direct3D12::*;
    static KNOWN: [AtomicU8; 256] = [const { AtomicU8::new(0) }; 256];
    let Some(known) = KNOWN.get(format.0 as usize) else { return false };
    match known.load(Relaxed) {
        0 => {
            let mut support = D3D12_FEATURE_DATA_FORMAT_SUPPORT { Format: format, ..Default::default() };
            // SAFETY: a plain query into our own structure.
            let asked = unsafe {
                device.CheckFeatureSupport(D3D12_FEATURE_FORMAT_SUPPORT, (&raw mut support).cast(), size_of_val(&support) as u32)
            };
            let stores = asked.is_ok()
                && support.Support1.0 & D3D12_FORMAT_SUPPORT1_TYPED_UNORDERED_ACCESS_VIEW.0 != 0
                && support.Support2.0 & D3D12_FORMAT_SUPPORT2_UAV_TYPED_STORE.0 != 0;
            known.store(1 + u8::from(stores), Relaxed);
            stores
        }
        k => k == 2,
    }
}

/// This thread's heap of `n` views or more that no shader sees, from which a
/// clear is recorded: read then, so free again once the call returns. Its
/// first slot, good until this thread asks again.
fn clear_heap(n: u32) -> Option<windows::Win32::Graphics::Direct3D12::D3D12_CPU_DESCRIPTOR_HANDLE> {
    use windows::Win32::Graphics::Direct3D12::*;
    thread_local! {
        static VIEWS: std::cell::RefCell<Option<(ID3D12DescriptorHeap, u32)>> = const { std::cell::RefCell::new(None) };
    }
    VIEWS.with_borrow_mut(|views| {
        if views.as_ref().is_none_or(|&(_, held)| held < n) {
            let desc = D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: n.max(64),
                ..Default::default()
            };
            // SAFETY: a plain creation on our device.
            *views = Some((unsafe { crate::host::host()?.device.CreateDescriptorHeap(&desc) }.ok()?, n.max(64)));
        }
        // SAFETY: a plain query of a live heap.
        views.as_ref().map(|(heap, _)| unsafe { heap.GetCPUDescriptorHandleForHeapStart() })
    })
}

/// Counts what [`views_cleared`] did with the textures of a call, and says it
/// once, some way into play. `copied`: how many stay copies for what they
/// are, for want of a view heap, and for want of room for the views.
fn note_view_clears(textures: u64, copied: [u64; 3]) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    const SAID_AT: u64 = 1 << 16;
    static ALL: AtomicU64 = AtomicU64::new(0);
    static N: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
    if ALL.load(Relaxed) >= SAID_AT {
        return;
    }
    let [kept, unset, full] = std::array::from_fn(|i| N[i].fetch_add(copied[i], Relaxed) + copied[i]);
    let before = ALL.fetch_add(textures, Relaxed);
    if before < SAID_AT && before + textures >= SAID_AT {
        tracing::info!(
            "alias pool: of {} textures that were copied full of zeros before 1.3.61, {kept} still are for their size or format, \
             {unset} because their list could be given no view heap, {full} for want of room for their views; the rest are cleared \
             (said once)",
            before + textures,
        );
    }
}

/// A picked entry that waits for nothing (the title waits for the memory's
/// last use elsewhere, or not at all) waits for everything ahead of it:
/// the zeros are a write the title does not know of, and must not run
/// before the member that had the memory is done with it.
fn wait_for_the_memory(entry: &mut Texture) {
    if entry.sync[0] == SYNC_NONE {
        entry.sync[0] = SYNC_ALL;
    }
}

/// Whether two entries' subresource ranges of one resource can name a
/// subresource in common: the whole range meets every range; the single
/// form names one index and ignores the rest of its array
/// ([`subresource_in_range`]), so two singles meet when their indices are
/// equal; a single index cannot be placed against a range of mips and
/// slices without the texture's mip count, so it is always taken to meet
/// it; two ranges meet where their mip spans and slice spans cross.
/// Planes are not told apart (a clear takes plane 0 of each mip and slice
/// it names), so ranges differing only in planes are taken to meet.
fn ranges_overlap(a: [u32; 6], b: [u32; 6]) -> bool {
    if a == b {
        return true;
    }
    if a[0] == ALL_SUBRESOURCES || b[0] == ALL_SUBRESOURCES {
        return true;
    }
    let a_single = a[1] == 0;
    let b_single = b[1] == 0;
    if a_single && b_single {
        return a[0] == b[0];
    }
    if a_single || b_single {
        return true;
    }
    a[0] < b[0].saturating_add(b[1])
        && b[0] < a[0].saturating_add(a[1])
        && a[2] < b[2].saturating_add(b[3].max(1))
        && b[2] < a[2].saturating_add(a[3].max(1))
}

/// Records the call's barriers with the entries to clear ([`taken`]) sent to
/// RENDER_TARGET, clears what those name to zero, and takes them on to the
/// layout the title named (see [`zeroed_batch`] for a resource the call
/// names again after a picked entry); and behind them copies zeros into the
/// textures that cannot be cleared so ([`copied_batch`]). The clears' view slots are reserved
/// before any barrier is recorded: when they cannot be, the title's own
/// batch is recorded with nothing cleared and nothing restored, never a
/// transition through RENDER_TARGET as though the clear had happened
/// ([`zero_plan`]).
fn zero_textures(list: &HostList, read: &mut Read) {
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
    // One-time notices. Each flag is read before it is taken, so once set the
    // steady path only reads the flag — no shared cache-line write per call —
    // and the first event takes it, so each line is said exactly once.
    static SAID: AtomicBool = AtomicBool::new(false);
    static SKIPPED: AtomicBool = AtomicBool::new(false);
    for &i in read.zeroed.iter().chain(&read.copied) {
        wait_for_the_memory(&mut read.textures[i]);
    }
    // The most one clear of the picked entries takes, from each one's
    // texture: one reservation of this thread's view heap covers every
    // clear of the call ([`reserve_views`], [`clear_range`]).
    let needed = cleared_slots(&read.textures, &read.zeroed);
    // The batches live in this thread's scratch across calls: no call
    // allocates for its clears, the largest a call has needed is kept
    // ([`BatchScratch`]). A call that copies zeros makes those two batches
    // anew ([`copied_batch`]).
    SCRATCH.with(|scratch| {
        let mut scratch = scratch.borrow_mut();
        let scratch = scratch.get_or_insert_with(BatchScratch::new);
        let planned = zero_plan(&read.textures, &read.zeroed, needed, reserve_views, scratch);
        // Said once, and the flag is only read on the steady path: once it
        // is set, no write touches the shared cache line per call.
        if planned.is_none() && !SKIPPED.load(Relaxed) {
            SKIPPED.store(true, Relaxed);
            tracing::warn!("alias pool: render target clears skipped, the view heap could not be grown (said once)");
        }
        // A failed plan leaves the title's own batch standing (nothing
        // cleared, nothing restored): `read.textures` is recorded as it is,
        // no clone. A planned one records the scratch's rewritten entries.
        let first: &[Texture] = if planned.is_some() { &scratch.first } else { &read.textures };
        record(&list.list7, &read.kept, first);
        // (The title's batch is above, so what it waits for is not booked here.)
        crate::cardzones::own(list, crate::cardzones::ZEROS);
        for &i in &scratch.cleared {
            let t = &read.textures[i];
            // SAFETY: the texture is borrowed from `read.copies`, live for the call.
            let Some(texture) = (unsafe { ID3D12Resource::from_raw_borrowed(&t.resource) }) else { continue };
            clear_range(&list.list7, texture, t.sub);
            crate::cardzones::zeroed(texture, t.sub, false);
        }
        // (Behind the title's batch and the clears, whose textures are others.)
        if !read.copied.is_empty() {
            let (mut there, mut back) = copied_batch(&read.textures, &read.copied);
            let cleared = views_cleared(list, &mut there, &mut back);
            // The buffer of zeros is made for a copy only; without it the
            // entries of copies go, both ways, and the textures stay as they are.
            let copies = there.iter().any(|t| t.layout[1] == LAYOUT_COPY_DEST);
            let zeros = if copies { zero_texels() } else { None };
            if copies && zeros.is_none() {
                there.iter_mut().zip(&mut back).filter(|(t, _)| t.layout[1] == LAYOUT_COPY_DEST).for_each(|(t, b)| {
                    (t.resource, b.resource) = (std::ptr::null_mut(), std::ptr::null_mut());
                });
                back.retain(|t| !t.resource.is_null());
            }
            if !there.is_empty() {
                crate::cardzones::own(list, if cleared.is_empty() { crate::cardzones::ZEROS_COPIED } else { crate::cardzones::ZEROS });
                if copies && zeros.is_none() {
                    let left = there.iter().filter(|t| !t.resource.is_null()).copied().collect::<Vec<_>>();
                    if !left.is_empty() {
                        record(&list.list7, &[], &left);
                    }
                } else {
                    record(&list.list7, &[], &there);
                }
                for c in &cleared {
                    let t = &there[c.entry];
                    // SAFETY: as above.
                    let Some(texture) = (unsafe { ID3D12Resource::from_raw_borrowed(&t.resource) }) else { continue };
                    // SAFETY: an open list with the view heap of `c.gpu` set
                    // ([`HostList::pass_views`]), a live texture in
                    // UNORDERED_ACCESS and its view in both heaps.
                    unsafe { list.list7.ClearUnorderedAccessViewUint(c.gpu, c.cpu, texture, &[0; 4], &[]) };
                    if c.last {
                        crate::cardzones::zeroed(texture, t.sub, false);
                    }
                }
                if !cleared.is_empty() && copies {
                    crate::cardzones::own(list, crate::cardzones::ZEROS_COPIED);
                }
                for t in there.iter().filter(|t| t.layout[1] == LAYOUT_COPY_DEST) {
                    // SAFETY: as above.
                    let Some(texture) = (unsafe { ID3D12Resource::from_raw_borrowed(&t.resource) }) else { continue };
                    let Some(zeros) = zeros else { continue };
                    copy_zeros(&list.list7, texture, t.sub, zeros);
                    crate::cardzones::zeroed(texture, t.sub, true);
                }
                scratch.then.extend(back);
            }
        }
        if !scratch.then.is_empty() {
            record(&list.list7, &[], &scratch.then);
        }
        crate::cardzones::own(list, crate::cardzones::AFTER_ZEROS);
        // Said once, and only when a clear was really recorded: a plan
        // with nothing picked (every candidate rejected) clears nothing.
        // The flag is only read on the steady path: once set, no write
        // touches the shared cache line per call.
        if !scratch.cleared.is_empty() && !SAID.load(Relaxed) {
            SAID.store(true, Relaxed);
            tracing::info!(
                "alias pool: a render target the title takes into use for its shaders with discard is cleared to zero, as the \
                 console's discard leaves it (said once)"
            );
        }
    });
}

/// `transitions` cut, in order, into runs that each name a texture at most
/// once and hold at most [`MOST_RECORDS`]: the entries of one `Barrier`
/// call are not ordered among themselves, so a texture named again (A to B,
/// then B to C) starts a new call, behind the one before. `seen` holds the
/// textures of the run being cut, so each transition is looked at once.
fn transition_runs<'a>(
    transitions: &'a [Transition],
    seen: &mut crate::host::FastSet<usize>,
) -> impl Iterator<Item = &'a [Transition]> {
    let mut rest = transitions;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        seen.clear();
        let end = rest
            .iter()
            .take(MOST_RECORDS as usize)
            .take_while(|t| seen.insert(t.resource))
            .count();
        let (run, tail) = rest.split_at(end);
        rest = tail;
        Some(run)
    })
}

// This thread's scratch for [`zeroed_batch`], kept across calls and grown
// to the largest a call has needed: the batches are cleared and reused, so
// a call on the recording thread's barrier path allocates nothing.
thread_local! {
    static SCRATCH: std::cell::RefCell<Option<BatchScratch>> = const { std::cell::RefCell::new(None) };
}

/// The bytes of [`zero_texels`].
const ZERO_TEXELS: u64 = 8 << 20;

/// [`ZERO_TEXELS`] bytes of zeros in the card's memory, the source of
/// [`copy_zeros`]: a committed buffer as the system made it, which nothing
/// writes. Made at the first call, for the run.
fn zero_texels() -> Option<&'static ID3D12Resource> {
    static ZEROS: std::sync::OnceLock<Option<ID3D12Resource>> = std::sync::OnceLock::new();
    ZEROS
        .get_or_init(|| {
            let zeros = crate::host::host()?.uav_buffer(crate::hostmem::Pool::Copies, ZERO_TEXELS)?;
            crate::host::name(&zeros, || "zeros for the alias pool's textures".to_owned());
            Some(zeros)
        })
        .as_ref()
}

/// The boxes `[y, z, height, depth]` in which a subresource of `height`
/// rows of `pitch` bytes and `depth` slices is filled from a buffer of
/// [`ZERO_TEXELS`] bytes: whole slices, as many as it holds, or rows of one
/// slice. (A 3840x2160 texture of 8 bytes a texel is 63 MB: a buffer as
/// large would take memory from the card the pool is shared to save.)
fn zero_boxes(height: u32, depth: u32, pitch: u32) -> impl Iterator<Item = [u32; 4]> {
    let slice = u64::from(height) * u64::from(pitch);
    let (rows, slices) = if slice <= ZERO_TEXELS {
        (height, ZERO_TEXELS / slice.max(1))
    } else {
        ((ZERO_TEXELS / u64::from(pitch)) as u32, 1)
    };
    (0..depth)
        .step_by(slices as usize)
        .flat_map(move |z| (0..height).step_by(rows as usize).map(move |y| [y, z, rows.min(height - y), depth.min(z + slices as u32) - z]))
}

/// What a texture's copy layout depends on: every field of its description,
/// and the subresource. Its content, never its address: another texture made
/// at the same address has its own.
type LayoutKey = ([u64; 4], [u32; 6], u32);

fn layout_key(d: &windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_DESC, index: u32) -> LayoutKey {
    (
        [d.Alignment, d.Width, u64::from(d.Height), u64::from(d.DepthOrArraySize) << 16 | u64::from(d.MipLevels)],
        [
            d.Dimension.0 as u32,
            d.Format.0 as u32,
            d.SampleDesc.Count,
            d.SampleDesc.Quality,
            d.Layout.0 as u32,
            d.Flags.0 as u32,
        ],
        index,
    )
}

/// The most layouts a thread keeps ([`zero_footprint`]); at one more it
/// starts again.
const MOST_LAYOUTS: usize = 1024;

/// The copy layout of subresource `index` of a texture as `desc`, asked of
/// the device (`ask`) once a thread: the same few hundred textures are given
/// zeros every frame, and the question cost the title's render thread
/// 0.2 ms of each. `LARP_ZERO_LAYOUTS=0`: asked every time, as before.
fn zero_footprint(
    desc: &windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_DESC,
    index: u32,
    ask: impl FnOnce(&mut windows::Win32::Graphics::Direct3D12::D3D12_PLACED_SUBRESOURCE_FOOTPRINT),
) -> windows::Win32::Graphics::Direct3D12::D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
    use windows::Win32::Graphics::Direct3D12::D3D12_PLACED_SUBRESOURCE_FOOTPRINT as Layout;
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    thread_local! {
        static LAYOUTS: std::cell::RefCell<crate::host::FastMap<LayoutKey, Layout>> = std::cell::RefCell::default();
    }
    let asked = || {
        let mut whole = Layout::default();
        ask(&mut whole);
        whole
    };
    if !*ON.get_or_init(|| !std::env::var("LARP_ZERO_LAYOUTS").is_ok_and(|v| matches!(v.trim(), "0" | "off"))) {
        return asked();
    }
    let key = layout_key(desc, index);
    LAYOUTS.with_borrow_mut(|kept| {
        if let Some(whole) = kept.get(&key) {
            return *whole;
        }
        let whole = asked();
        if kept.len() >= MOST_LAYOUTS {
            kept.clear();
        }
        kept.insert(key, whole);
        whole
    })
}

#[test]
fn a_zeroed_textures_layout_is_asked_once_and_told_apart_by_its_description() {
    use windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_DESC;
    let mut asked = 0;
    let mut of = |desc: &D3D12_RESOURCE_DESC, index: u32, says: u64| {
        zero_footprint(desc, index, |w| {
            asked += 1;
            w.Offset = says;
        })
        .Offset
    };
    let a = D3D12_RESOURCE_DESC { Width: 64, Height: 32, DepthOrArraySize: 1, MipLevels: 2, ..Default::default() };
    assert_eq!((of(&a, 0, 1), of(&a, 0, 9), of(&a, 1, 2), of(&a, 1, 9)), (1, 1, 2, 2));
    // One field apart, each asked anew (depth and mips lie in one word).
    let others = [
        D3D12_RESOURCE_DESC { Width: 65, ..a },
        D3D12_RESOURCE_DESC { Height: 33, ..a },
        D3D12_RESOURCE_DESC { DepthOrArraySize: 2, ..a },
        D3D12_RESOURCE_DESC { MipLevels: 1, ..a },
        D3D12_RESOURCE_DESC { Alignment: 4096, ..a },
        D3D12_RESOURCE_DESC { Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT(10), ..a },
        D3D12_RESOURCE_DESC { Flags: windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_FLAGS(4), ..a },
    ];
    for (k, d) in others.iter().enumerate() {
        assert_eq!((of(d, 0, 10 + k as u64), of(d, 0, 99)), (10 + k as u64, 10 + k as u64));
    }
    // Past the most, the table starts again and still answers right.
    for i in 0..MOST_LAYOUTS as u32 + 8 {
        assert_eq!(of(&a, 100 + i, u64::from(i)), u64::from(i));
    }
    assert_eq!(asked, 2 + others.len() + MOST_LAYOUTS + 8);
}

/// Copies zeros from `zeros` ([`zero_texels`]) into subresource range `sub`
/// (a [`Texture::sub`]) of colour texture `texture`, in COPY_DEST.
fn copy_zeros(list: &ID3D12GraphicsCommandList7, texture: &ID3D12Resource, sub: [u32; 6], zeros: &ID3D12Resource) {
    use windows::Win32::Graphics::Direct3D12::*;
    let Some(host) = crate::host::host() else { return };
    // SAFETY: a plain query on a live resource.
    let desc = unsafe { texture.GetDesc() };
    let mips = u32::from(desc.MipLevels).max(1);
    let slices = if desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D { 1 } else { u32::from(desc.DepthOrArraySize).max(1) };
    let (mip_range, slice_range) = clear_ranges(mips, slices, sub);
    for index in slice_range.flat_map(|slice| mip_range.clone().map(move |mip| mip + slice * mips)) {
        let whole = zero_footprint(&desc, index, |whole| {
            // SAFETY: a plain query of the device for one subresource.
            unsafe { host.device.GetCopyableFootprints(&desc, index, 1, 0, Some(whole), None, None, None) }
        });
        let to = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: a borrowed pointer the location never releases.
            pResource: unsafe { std::mem::transmute_copy(texture) },
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: index },
        };
        for [y, z, height, depth] in zero_boxes(whole.Footprint.Height, whole.Footprint.Depth, whole.Footprint.RowPitch) {
            let from = D3D12_TEXTURE_COPY_LOCATION {
                // SAFETY: as above.
                pResource: unsafe { std::mem::transmute_copy(zeros) },
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Height: height, Depth: depth, ..whole.Footprint },
                    },
                },
            };
            // SAFETY: an open list, a live texture the list holds
            // (`HostList::stated`) and a buffer that is never let go.
            unsafe { list.CopyTextureRegion(&to, 0, y, z, &from, None) };
        }
    }
}

/// The bytes of the range `sub` (a [`Texture::sub`]) of a texture as
/// `desc`, as a copy lays them out (`crate::cardzones::zeroed`).
pub(crate) fn zeroed_bytes(desc: &windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_DESC, sub: [u32; 6]) -> u64 {
    let Some(host) = crate::host::host() else { return 0 };
    let mips = u32::from(desc.MipLevels).max(1);
    let volume = desc.Dimension == windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_DIMENSION_TEXTURE3D;
    let slices = if volume { 1 } else { u32::from(desc.DepthOrArraySize).max(1) };
    let (mip_range, slice_range) = clear_ranges(mips, slices, sub);
    let mut sum = 0;
    for index in slice_range.flat_map(|slice| mip_range.clone().map(move |mip| mip + slice * mips)) {
        let mut bytes = 0u64;
        // SAFETY: a plain query of the device for one subresource.
        unsafe { host.device.GetCopyableFootprints(desc, index, 1, 0, None, None, None, Some(&mut bytes)) };
        sum += bytes;
    }
    sum
}

/// The batches [`zero_textures`] records: [`zeroed_batch`] of the call's
/// entries when the clears' `needed` view slots can be reserved, or `None`
/// when they cannot — then the title's own batch is recorded with nothing
/// cleared and nothing restored, never a transition through RENDER_TARGET
/// as though the clear had happened. Nothing to reserve (`needed` zero):
/// the injection stands without a reservation. The batches live in
/// `scratch`, reused across calls.
fn zero_plan(
    textures: &[Texture],
    zeroed: &[usize],
    needed: usize,
    reserve: impl FnOnce(usize) -> Result<(), ()>,
    scratch: &mut BatchScratch,
) -> Option<()> {
    if needed > 0 && reserve(needed).is_err() {
        // The caller records the title's own batch; the scratch's buffers
        // must not carry the last call's clears or restores into it.
        scratch.cleared.clear();
        scratch.then.clear();
        scratch.first.clear();
        return None;
    }
    zeroed_batch(textures, zeroed, scratch);
    Some(())
}

/// The render target view slots the most one of the clears of `zeroed`
/// takes: each picked entry's range cut to its texture's mips and slices,
/// as [`clear_range`] clears it. Entries the batch leaves (deduped, or
/// left as the title stated) are counted as well: the reservation is the
/// most a clear of the call could take.
fn cleared_slots(textures: &[Texture], zeroed: &[usize]) -> usize {
    use windows::Win32::Graphics::Direct3D12::*;
    let mut needed = 0usize;
    for &i in zeroed {
        // SAFETY: the texture is borrowed from `read.copies`, live for the call.
        let Some(texture) = (unsafe { ID3D12Resource::from_raw_borrowed(&textures[i].resource) }) else { continue };
        // SAFETY: a plain query on a live resource.
        let desc = unsafe { texture.GetDesc() };
        let mips = u32::from(desc.MipLevels).max(1);
        let slices = if desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D {
            1
        } else {
            u32::from(desc.DepthOrArraySize).max(1)
        };
        let (mip_range, slice_range) = clear_ranges(mips, slices, textures[i].sub);
        needed = needed.max(mip_range.len() * slice_range.len());
    }
    needed
}

/// Grows this thread's render target view heap to `capacity` slots, as the
/// clears of a call take them ([`RTV_VIEWS`], [`clear_range`]). Fails when
/// the host has no device or the heap cannot be made.
fn reserve_views(capacity: usize) -> Result<(), ()> {
    use windows::Win32::Graphics::Direct3D12::*;
    let Some(host) = crate::host::host() else { return Err(()) };
    RTV_VIEWS.with(|views| {
        let mut views = views.borrow_mut();
        if views.as_ref().is_none_or(|(_, held)| *held < capacity as u32) {
            // SAFETY: a plain creation on our device.
            let made = unsafe {
                host.device.CreateDescriptorHeap::<ID3D12DescriptorHeap>(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                    NumDescriptors: capacity.max(16) as u32,
                    ..Default::default()
                })
            };
            let Ok(made) = made else { return Err(()) };
            *views = Some((made, capacity.max(16) as u32));
        }
        Ok(())
    })
}

// This thread's render target view heap for the clears of a call
// ([`clear_range`]), grown to the most a call has needed
// ([`reserve_views`]). (A clear's view is read when the clear is
// recorded, as for every non-shader-visible view, so the slots are free
// again once the call returns.)
thread_local! {
    static RTV_VIEWS: std::cell::RefCell<Option<(ID3D12DescriptorHeap, u32)>> = const { std::cell::RefCell::new(None) };
}

/// The kind of render target view a clear's view of a texture takes:
/// every texture dimension the allocator places a render target in (its
/// `d3d12ma` resource classes) has one, so no pooled target's clear is
/// silently skipped. `array`: more than one array slice.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum RtvKind {
    Texture1D,
    Texture1DArray,
    Texture2D,
    Texture2DArray,
    Texture3D,
}

/// The [`RtvKind`] of a texture of `dimension`, which has more than one
/// array slice: none for a buffer, which is no render target.
fn rtv_kind(dimension: D3D12_RESOURCE_DIMENSION, array: bool) -> Option<RtvKind> {
    use windows::Win32::Graphics::Direct3D12::*;
    match dimension {
        D3D12_RESOURCE_DIMENSION_TEXTURE1D => Some(if array { RtvKind::Texture1DArray } else { RtvKind::Texture1D }),
        D3D12_RESOURCE_DIMENSION_TEXTURE2D => Some(if array { RtvKind::Texture2DArray } else { RtvKind::Texture2D }),
        D3D12_RESOURCE_DIMENSION_TEXTURE3D => Some(RtvKind::Texture3D),
        _ => None,
    }
}

/// Clears subresource range `sub` (a [`Texture::sub`]) of render target
/// `texture`, in RENDER_TARGET, to zero.
fn clear_range(list: &ID3D12GraphicsCommandList7, texture: &ID3D12Resource, sub: [u32; 6]) {
    use windows::Win32::Graphics::Direct3D12::*;
    // SAFETY: a plain query on a live resource.
    let desc = unsafe { texture.GetDesc() };
    let mips = u32::from(desc.MipLevels).max(1);
    let slices = if desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D { 1 } else { u32::from(desc.DepthOrArraySize).max(1) };
    let (mip_range, slice_range) = clear_ranges(mips, slices, sub);
    let count = mip_range.len() as u32 * slice_range.len() as u32;
    if count == 0 {
        return;
    }
    let Some(host) = crate::host::host() else { return };
    RTV_VIEWS.with(|views| {
        let held = views.borrow();
        let Some((heap, _)) = held.as_ref() else { return };
        // SAFETY: plain queries of a live heap and device.
        let (start, step) = unsafe {
            (heap.GetCPUDescriptorHandleForHeapStart(), host.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV))
        };
        let mut slot = 0usize;
        for mip in mip_range {
            for slice in slice_range.clone() {
                let handle = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start.ptr + slot * step as usize };
                slot += 1;
                let mut view = D3D12_RENDER_TARGET_VIEW_DESC { Format: desc.Format, ..Default::default() };
                match rtv_kind(desc.Dimension, desc.DepthOrArraySize > 1) {
                    Some(RtvKind::Texture3D) => {
                        view.ViewDimension = D3D12_RTV_DIMENSION_TEXTURE3D;
                        view.Anonymous.Texture3D = D3D12_TEX3D_RTV { MipSlice: mip, FirstWSlice: 0, WSize: u32::MAX };
                    }
                    Some(RtvKind::Texture2DArray) => {
                        view.ViewDimension = D3D12_RTV_DIMENSION_TEXTURE2DARRAY;
                        view.Anonymous.Texture2DArray =
                            D3D12_TEX2D_ARRAY_RTV { MipSlice: mip, FirstArraySlice: slice, ArraySize: 1, PlaneSlice: 0 };
                    }
                    Some(RtvKind::Texture2D) => {
                        view.ViewDimension = D3D12_RTV_DIMENSION_TEXTURE2D;
                        view.Anonymous.Texture2D = D3D12_TEX2D_RTV { MipSlice: mip, PlaneSlice: 0 };
                    }
                    Some(RtvKind::Texture1DArray) => {
                        view.ViewDimension = D3D12_RTV_DIMENSION_TEXTURE1DARRAY;
                        view.Anonymous.Texture1DArray = D3D12_TEX1D_ARRAY_RTV { MipSlice: mip, FirstArraySlice: slice, ArraySize: 1 };
                    }
                    Some(RtvKind::Texture1D) => {
                        view.ViewDimension = D3D12_RTV_DIMENSION_TEXTURE1D;
                        view.Anonymous.Texture1D = D3D12_TEX1D_RTV { MipSlice: mip };
                    }
                    None => return,
                }
                // SAFETY: a slot of our heap no other clear of this call
                // uses, a live resource and a view of a subresource it has.
                unsafe {
                    host.device.CreateRenderTargetView(texture, Some(&view), handle);
                    list.ClearRenderTargetView(handle, &[0.0; 4], None);
                }
            }
        }
    });
}

/// The mips and slices [`clear_range`] clears for a barrier's subresource
/// range `sub` of a texture of `mips` levels and `slices` slices: all, one
/// subresource by index (`sub[1] == 0`), or a range of each, cut to the
/// texture's.
fn clear_ranges(mips: u32, slices: u32, sub: [u32; 6]) -> (std::ops::Range<u32>, std::ops::Range<u32>) {
    if sub[0] == ALL_SUBRESOURCES {
        (0..mips, 0..slices)
    } else if sub[1] == 0 {
        let (mip, slice) = (sub[0] % mips, (sub[0] / mips) % slices);
        (mip..mip + 1, slice..slice + 1)
    } else {
        // (A count may be `u32::MAX`, all that remain: as `twin_copy_indices`.)
        (sub[0]..sub[0].saturating_add(sub[1]).min(mips), sub[2]..sub[2].saturating_add(sub[3].max(1)).min(slices))
    }
}

/// The title's wait for earlier work (pipeline sync 0x420) on `list`: a
/// global barrier ALL / COMMON to ALL / COMMON.
pub(crate) fn sync_wait(list: &HostList) {
    list.noted_barrier();
    list.note_global_wait();
    #[cfg(feature = "diagnostics")]
    crate::passes::by(stats::SITE_SYNC);
    record(&list.list7, &[FULL], &[]);
    #[cfg(feature = "diagnostics")]
    recorded(list, stats::SITE_SYNC);
}

/// The title's wait for earlier work as [`sync_wait`] records it, into
/// `list`, a list of ours; the error of its cast to
/// `ID3D12GraphicsCommandList7` if that fails (the host device's lists
/// have the interface, `crate::host` `enhanced_barriers`).
pub(crate) fn sync_on(list: &ID3D12GraphicsCommandList) -> windows::core::Result<()> {
    record(&list.cast()?, &[FULL], &[]);
    Ok(())
}

/// What `crate::barriers` keeps of a host list's draws and barrier calls
/// (`crate::host::HostList::barrier_marks`), for the list numbered `id`
/// ([`HostList::id`]): taken anew when the number is not the list's now.
#[cfg(feature = "diagnostics")]
#[derive(Default)]
pub(crate) struct Marks {
    id: u64,
    /// A key of the target set of the list's last draw, and the barrier
    /// calls recorded since ([`drawn`]).
    targets: u64,
    since_draw: u32,
    /// Barrier calls of any kind recorded into the list ([`recorded`],
    /// [`other_barrier`]).
    calls: u64,
    /// The title's barrier calls ordering execute-indirect after them, and
    /// its syncs 0x420 ([`title_ordered_indirect`]).
    ordering: u64,
    /// The layout the title's barriers in this list last stated of each
    /// texture they named ([`stated`]): of the whole texture, or none where
    /// its last entry named a range of subresources.
    stated: std::collections::HashMap<usize, Option<u32>>,
    /// The uses in this list of textures no barrier of the list had named,
    /// each its texture, the host state the use needs and the use's place
    /// in the code: counted when the list is submitted ([`submitted`]).
    pending: Vec<(usize, u32, (&'static str, u32))>,
}

#[cfg(feature = "diagnostics")]
fn marks(list: &HostList) -> std::sync::MutexGuard<'_, Marks> {
    let mut marks = list.barrier_marks();
    let id = list.id();
    if marks.id != id {
        *marks = Marks { id, ..Default::default() };
    }
    marks
}

/// Diagnostics: the layouts a title call states of its textures are kept
/// for the list ([`Marks::stated`]), for [`used`] and
/// [`submitted`]. (A texture a call names both whole and by a range counts
/// as named by the range: the call's order between the two is not kept.)
#[cfg(feature = "diagnostics")]
fn stated(list: &HostList, read: &Read) {
    if read.told.is_empty() && read.ranged_named.is_empty() {
        return;
    }
    let mut marks = marks(list);
    for &(resource, after) in &read.told {
        marks.stated.insert(resource, Some(after));
    }
    for &resource in &read.ranged_named {
        marks.stated.insert(resource, None);
    }
}

/// The host states a texture in layout `layout` (a `D3D12_BARRIER_LAYOUT`)
/// may be used in, by the enhanced barriers specification's table of the
/// accesses each layout is compatible with: shader reads 0x40 | 0x80, depth
/// read 0x20 and write 0x10, render target 0x4, unordered access 0x8, copy
/// destination 0x400 and source 0x800, resolve destination 0x1000 and
/// source 0x2000; as the host has the title's layout ([`side`]). A layout
/// not in the table holds none.
#[cfg(feature = "diagnostics")]
fn layout_holds(layout: u32) -> u32 {
    const SHADER: u32 = 0x40 | 0x80;
    match layout {
        // COMMON; GENERIC_READ.
        0 => SHADER | 0x400 | 0x800,
        1 => SHADER | 0x800,
        // RENDER_TARGET, UNORDERED_ACCESS, DEPTH_STENCIL_WRITE and _READ,
        // SHADER_RESOURCE, COPY_SOURCE, COPY_DEST, RESOLVE_SOURCE and _DEST.
        2 => 0x4,
        3 => 0x8,
        4 => 0x10 | 0x20,
        5 => 0x20,
        // (GENERIC_READ on the host, [`side`].)
        6 => SHADER | 0x800,
        7 => 0x800,
        8 => 0x400,
        9 => 0x2000,
        10 => 0x1000,
        // The back buffer handed to the display: the common layout on the
        // host ([`side`]).
        31 => SHADER | 0x400 | 0x800,
        // The direct queue's COMMON, GENERIC_READ, UNORDERED_ACCESS,
        // SHADER_RESOURCE, COPY_SOURCE, COPY_DEST.
        18 => SHADER | 0x400 | 0x800 | 0x8,
        19 => SHADER | 0x800 | 0x20 | 0x2000,
        20 => 0x8,
        21 => SHADER,
        22 => 0x800,
        23 => 0x400,
        _ => 0,
    }
}

/// Diagnostics: a command of the title's in `list` uses title texture
/// `resource` in a way that needs host state `wanted` (the legacy state of
/// the use: a target, a depth target read or written, a shader's read or
/// unordered access, a copy's or resolve's side), at `at` in the code.
/// Counted by what the title's own barriers said of the texture
/// ([`stats::Moved`]): the layer records no layout change for the use, so
/// the layout the title states must hold it. With a barrier of the texture
/// in the list already, by that; else when the list is submitted
/// ([`submitted`]), by the barriers of the lists submitted before it: the
/// title states a list's first use of a texture in a list of its own,
/// recorded when the lists are submitted and submitted ahead of them
/// (`gctx_barrier_record_transition`'s first uses).
#[cfg(feature = "diagnostics")]
pub(crate) fn used(list: &HostList, resource: usize, wanted: u32, at: &'static std::panic::Location<'static>) {
    use stats::Moved;
    let site = (at.file(), at.line());
    let said = {
        let mut marks = marks(list);
        let Some(&said) = marks.stated.get(&resource) else {
            marks.pending.push((resource, wanted, site));
            return;
        };
        said
    };
    count_move(said, wanted, site, [Moved::Stated, Moved::Other, Moved::Ranged]);
}

/// Diagnostics: `list` is submitted, in the title's order. Its uses of
/// textures no barrier of its own had named ([`used`]) are counted
/// by what the lists submitted before it said, and what its own barriers
/// say is kept for the lists after it ([`stats::NAMED`]).
#[cfg(feature = "diagnostics")]
pub(crate) fn submitted(list: &HostList) {
    use stats::Moved;
    let (pending, stated) = {
        let mut marks = marks(list);
        let stated: Vec<(usize, Option<u32>)> = marks.stated.iter().map(|(&r, &s)| (r, s)).collect();
        (std::mem::take(&mut marks.pending), stated)
    };
    if pending.is_empty() && stated.is_empty() {
        return;
    }
    let said: Vec<Option<Option<u32>>> = {
        let mut named = stats::NAMED.lock().unwrap_or_else(|e| e.into_inner());
        let named = named.get_or_insert_with(Default::default);
        let said = pending.iter().map(|p| named.get(&p.0).copied()).collect();
        named.extend(stated);
        said
    };
    for (&(_, wanted, site), said) in pending.iter().zip(said) {
        match said {
            Some(said) => count_move(said, wanted, site, [Moved::EarlierStated, Moved::EarlierOther, Moved::EarlierRanged]),
            None => count_move(None, wanted, site, [Moved::Never; 3]),
        }
    }
}

/// One use counted ([`stats::MOVED`]): `said`, the layout
/// the title's last barrier left the whole texture in (none: it named a
/// range), holds host state `wanted`, does not, or is none, as `classes`.
#[cfg(feature = "diagnostics")]
fn count_move(said: Option<u32>, wanted: u32, site: (&'static str, u32), classes: [stats::Moved; 3]) {
    // (The common state, no bit: held by the common layouts alone.)
    let holds = |layout: u32| {
        if wanted == 0 { matches!(layout, 0 | 18) } else { layout_holds(layout) & wanted == wanted }
    };
    let class = match said {
        Some(layout) if holds(layout) => classes[0],
        Some(layout) => {
            let mut other = stats::MOVED_OTHER.lock().unwrap_or_else(|e| e.into_inner());
            *other.get_or_insert_with(Default::default).entry((layout, wanted)).or_insert(0) += 1;
            classes[1]
        }
        None => classes[2],
    };
    let mut moved = stats::MOVED.lock().unwrap_or_else(|e| e.into_inner());
    moved.get_or_insert_with(Default::default).entry(site).or_insert([0; 7])[class as usize] += 1;
}

/// A host barrier call of site `site` was recorded into `list`.
#[cfg(feature = "diagnostics")]
pub(crate) fn recorded(list: &HostList, site: usize) {
    stats::add(site, 1);
    let mut marks = marks(list);
    marks.since_draw += 1;
    marks.calls += 1;
}

/// A barrier call of no site above was recorded into `list` (the title's
/// legacy barriers): for [`epochs`] only.
#[cfg(feature = "diagnostics")]
pub(crate) fn other_barrier(list: &HostList) {
    marks(list).calls += 1;
}

/// A title barrier call with an entry ordering execute-indirect after it,
/// or a sync 0x420, was recorded into `list`: for [`epochs`].
#[cfg(feature = "diagnostics")]
pub(crate) fn title_ordered_indirect(list: &HostList) {
    marks(list).ordering += 1;
}

/// The barrier calls of any kind recorded into `list` so far, and the
/// title's calls ordering execute-indirect ([`Marks`]): what
/// `crate::draw::State`'s count of unordered views compares.
#[cfg(feature = "diagnostics")]
pub(crate) fn epochs(list: &HostList) -> (u64, u64) {
    let marks = marks(list);
    (marks.calls, marks.ordering)
}

/// A draw into the target set `targets` (a key of its handles) is
/// recorded into `list`: the barrier calls recorded since the list's last
/// draw into the same set are counted (each may end a render pass that
/// the draws could have shared).
#[cfg(feature = "diagnostics")]
pub(crate) fn drawn(list: &HostList, targets: u64) {
    let mut marks = marks(list);
    if marks.targets == targets {
        stats::add(stats::BETWEEN_DRAWS, u64::from(marks.since_draw));
    }
    marks.targets = targets;
    marks.since_draw = 0;
}

/// What orders the record of an indirect execution of the title's own
/// record on the host (counted).
#[cfg(feature = "diagnostics")]
pub(crate) enum Execution {
    /// Unclamped, the record in an unordered access range bound earlier in
    /// its host list; whether a title barrier ordering execute-indirect
    /// stands after the last such bind.
    Bound(bool),
    /// Unclamped, the record bound as a UAV nowhere earlier in its host
    /// list (written in another list, or not by a shader).
    Elsewhere,
    /// Clamped (the clamp reads the record in a shader).
    Clamped,
}

/// An indirect execution of the title's record, `first` of its host list.
#[cfg(feature = "diagnostics")]
pub(crate) fn execution(e: Execution, first: bool) {
    stats::add(
        match e {
            Execution::Bound(true) => stats::INDIRECT_BOUND_ORDERED,
            Execution::Bound(false) => stats::INDIRECT_BOUND_OPEN,
            Execution::Elsewhere => stats::INDIRECT_ELSEWHERE,
            Execution::Clamped => stats::INDIRECT_CLAMPED,
        },
        1,
    );
    if first {
        stats::add(stats::INDIRECT_FIRST, 1);
    }
}

/// A command binding an unordered access view that a command which may
/// store bound earlier in its host list, with no barrier call between
/// (`indirect`: an indirect execution), counted.
#[cfg(feature = "diagnostics")]
pub(crate) fn unordered(indirect: bool) {
    stats::add(if indirect { stats::UNORDERED_INDIRECT } else { stats::UNORDERED_OTHER }, 1);
}

/// A pipeline sync of the title's: vt+0x418 (`cache`, a cache write-back
/// or invalidate) or vt+0x420 (a wait for earlier work), counted and noted.
#[cfg(feature = "diagnostics")]
pub(crate) fn sync_seen(list: &HostList, cache: bool, flags: u32, control: u32, recorded: &str) {
    stats::add(if cache { stats::SYNC_418 } else { stats::SYNC_420 }, 1);
    list.note_op(|| {
        format!(
            "pipeline sync {} flags {flags:#x} control {control:#x}: {recorded}",
            if cache { "0x418 (caches)" } else { "0x420 (wait for earlier work)" }
        )
    });
}

#[cfg(test)]
mod coalesce_tests {
    use super::{
        ACCESS_COMMON, ACCESS_COPY_DEST, ACCESS_COPY_SOURCE, ACCESS_INDIRECT_ARGUMENT,
        ACCESS_SHADER_RESOURCE, ACCESS_UNORDERED_ACCESS, FULL, Global, Read, SYNC_ALL,
        SYNC_ALL_SHADING, SYNC_COMPUTE_SHADING, SYNC_COPY, SYNC_EXECUTE_INDIRECT,
    };

    #[test]
    fn duplicate_global_barriers_collapse_to_one() {
        let g = Global {
            sync: [SYNC_COMPUTE_SHADING, SYNC_ALL_SHADING],
            access: [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE],
        };
        let mut read = Read { kept: vec![g; 32], ..Default::default() };
        read.coalesce_globals();
        assert_eq!(read.kept, vec![g]);
    }

    #[test]
    fn full_barrier_subsumes_all_others() {
        let narrow = Global {
            sync: [SYNC_COMPUTE_SHADING, SYNC_COPY],
            access: [ACCESS_UNORDERED_ACCESS, ACCESS_COPY_SOURCE],
        };
        let mut read = Read { kept: vec![narrow, FULL, narrow], ..Default::default() };
        read.coalesce_globals();
        assert_eq!(read.kept, vec![FULL]);
    }

    #[test]
    fn broader_barrier_subsumes_narrower_in_either_order() {
        let narrow = Global {
            sync: [SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING],
            access: [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE],
        };
        let broad = Global {
            sync: [SYNC_COMPUTE_SHADING | SYNC_COPY, SYNC_ALL],
            access: [ACCESS_COMMON, ACCESS_COMMON],
        };

        let mut forward = Read { kept: vec![broad, narrow], ..Default::default() };
        forward.coalesce_globals();
        assert_eq!(forward.kept, vec![broad]);

        let mut reverse = Read { kept: vec![narrow, broad], ..Default::default() };
        reverse.coalesce_globals();
        assert_eq!(reverse.kept, vec![broad]);
    }

    #[test]
    fn incomparable_barriers_are_both_preserved() {
        let a = Global {
            sync: [SYNC_COPY, SYNC_COMPUTE_SHADING],
            access: [ACCESS_COPY_DEST, ACCESS_SHADER_RESOURCE],
        };
        let b = Global {
            sync: [SYNC_COMPUTE_SHADING, SYNC_COPY],
            access: [ACCESS_UNORDERED_ACCESS, ACCESS_COPY_SOURCE],
        };
        let mut read = Read { kept: vec![a, b, a, b], ..Default::default() };
        read.coalesce_globals();
        assert_eq!(read.kept, vec![a, b]);
    }

    #[test]
    fn specific_access_never_subsumes_access_common_and_widen_coalesces() {
        let specific = Global {
            sync: [SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING | SYNC_EXECUTE_INDIRECT],
            access: [ACCESS_UNORDERED_ACCESS, ACCESS_INDIRECT_ARGUMENT],
        };
        let common = Global {
            sync: [SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING | SYNC_EXECUTE_INDIRECT],
            access: [ACCESS_COMMON, ACCESS_COMMON],
        };
        assert!(!specific.subsumes(common));
        assert!(common.subsumes(specific));

        // After widen(), an execute-indirect barrier and an already-widened one match and merge.
        let raw_indirect = Global {
            sync: [SYNC_COMPUTE_SHADING, SYNC_EXECUTE_INDIRECT],
            access: [ACCESS_UNORDERED_ACCESS, ACCESS_INDIRECT_ARGUMENT],
        };
        let pre_widened = Global {
            sync: [SYNC_COMPUTE_SHADING, SYNC_EXECUTE_INDIRECT | SYNC_COMPUTE_SHADING],
            access: [ACCESS_UNORDERED_ACCESS, ACCESS_INDIRECT_ARGUMENT | ACCESS_SHADER_RESOURCE],
        };
        let mut read = Read { kept: vec![raw_indirect, pre_widened], ..Default::default() };
        read.widen();
        read.host_access();
        read.coalesce_globals();
        assert_eq!(read.kept, vec![pre_widened]);
    }
}

#[cfg(feature = "diagnostics")]
pub(crate) mod stats {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    use super::Global;

    pub(crate) const CALLS: usize = 0;
    pub(crate) const BUFFER_ENTRIES: usize = 1;
    pub(crate) const TEXTURE_ENTRIES: usize = 2;
    pub(crate) const PASSED: usize = 3;
    pub(crate) const DROPPED_BEFORE: usize = 4;
    pub(crate) const DROPPED_AFTER: usize = 5;
    pub(crate) const EMPTY_CALLS: usize = 6;
    pub(crate) const UNKNOWN_GROUPS: usize = 7;
    pub(crate) const UNKNOWN_VALUES: usize = 8;
    pub(crate) const CALLS_ORDERING_INDIRECT: usize = 9;
    pub(crate) const INDIRECT_FIRST: usize = 10;
    pub(crate) const INDIRECT_BOUND_ORDERED: usize = 11;
    pub(crate) const INDIRECT_BOUND_OPEN: usize = 12;
    pub(crate) const INDIRECT_ELSEWHERE: usize = 13;
    pub(crate) const INDIRECT_CLAMPED: usize = 14;
    pub(crate) const SITE_TITLE: usize = 15;
    pub(crate) const SITE_COPY_BEFORE: usize = 16;
    pub(crate) const SITE_COPY_BETWEEN: usize = 17;
    pub(crate) const SITE_COPY_AFTER: usize = 18;
    pub(crate) const SITE_DUMP: usize = 19;
    pub(crate) const SITE_SYNC: usize = 20;
    pub(crate) const BETWEEN_DRAWS: usize = 21;
    pub(crate) const SYNC_418: usize = 22;
    pub(crate) const SYNC_420: usize = 23;
    pub(crate) const SITE_CLAMP_AFTER: usize = 24;
    pub(crate) const UNORDERED_INDIRECT: usize = 25;
    pub(crate) const UNORDERED_OTHER: usize = 26;
    pub(crate) const ANY_ACCESS: usize = 27;
    pub(crate) const TEXTURES_PASSED: usize = 28;
    pub(crate) const TEXTURES_REFUSED: usize = 29;
    pub(crate) const BRACKETS: usize = 30;
    pub(crate) const TWINS_IN: usize = 31;
    pub(crate) const TWINS_OUT: usize = 32;
    pub(crate) const TWINS_NOT: usize = 33;
    const COUNTERS: usize = 34;

    static COUNT: [AtomicU64; COUNTERS] = [const { AtomicU64::new(0) }; COUNTERS];
    /// Entries by their four values (all read, kept or not).
    pub(crate) static PAIRS: Mutex<Option<HashMap<Global, u64>>> = Mutex::new(None);
    /// Buffer entries by the object they name.
    pub(crate) static OBJECTS: Mutex<Option<HashMap<usize, u64>>> = Mutex::new(None);

    pub(crate) fn add(c: usize, n: u64) {
        COUNT[c].fetch_add(n, Relaxed);
    }

    /// What the title's barriers said of a texture a command of the
    /// title's uses (`super::used`). The last one in the same list: left the
    /// whole texture in a layout that holds the use; in one that does not;
    /// named a range of its subresources. With none in the list yet, the
    /// last one of the lists submitted before it (`super::submitted`), the
    /// same three. Or no barrier of the title's in a list submitted before
    /// named the texture.
    #[derive(Clone, Copy)]
    pub(crate) enum Moved {
        Stated = 0,
        Other = 1,
        Ranged = 2,
        EarlierStated = 3,
        EarlierOther = 4,
        EarlierRanged = 5,
        Never = 6,
    }
    /// The uses by their place in the code and [`Moved`].
    pub(crate) static MOVED: Mutex<Option<HashMap<(&'static str, u32), [u64; 7]>>> = Mutex::new(None);
    /// Those of [`Moved::Other`] and [`Moved::EarlierOther`] by the
    /// title's layout and the host state the use needs.
    pub(crate) static MOVED_OTHER: Mutex<Option<HashMap<(u32, u32), u64>>> = Mutex::new(None);
    /// The textures a title barrier named in a list submitted so far, each
    /// with the layout the last one left the whole of it in (none: it named
    /// a range), in the order of submission. By the resource object's
    /// address: one made again at an address has what was said of the one
    /// before.
    pub(crate) static NAMED: Mutex<Option<HashMap<usize, Option<u32>>>> = Mutex::new(None);

    /// The barrier lines of the diagnostics report, per frame.
    pub(crate) fn report(frames: f64) {
        let c: Vec<f64> = COUNT.iter().map(|a| a.swap(0, Relaxed) as f64 / frames).collect();
        let pairs = PAIRS.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default();
        let objects = OBJECTS.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default();
        let mut objects: Vec<(usize, u64)> = objects.into_iter().collect();
        objects.sort_by_key(|&(_, n)| std::cmp::Reverse(n));
        let most = objects.first().map_or_else(
            || "none".to_owned(),
            |&(object, n)| {
                let size = crate::resource::buffer_bytes(object as crate::object::This)
                    .map_or_else(|| "not a title buffer now".to_owned(), |(_, size)| format!("{size:#x} bytes"));
                format!("{:.1} name the most-named object {object:#x} ({size})", n as f64 / frames)
            },
        );
        let others: u64 = objects.iter().skip(1).map(|&(_, n)| n).sum();
        tracing::debug!(
            "  title barriers per frame: {:.1} calls ({:.1} with nothing passed to the host, {:.1} with an entry \
             ordering execute-indirect after it); entries {:.1} buffer, {:.1} texture; of the buffer entries {:.1} \
             kept as global barriers ({:.1} of them given any access, their pair being none a global barrier takes), \
             dropped {:.1} with SyncBefore NONE and {:.1} with SyncAfter NONE; of the texture entries {:.1} passed as \
             texture barriers on their host textures and {:.1} not (the host refused the texture; must be 0); {:.1} \
             groups of an unknown type or count and {:.1} entries with a value outside the title's mappings, each \
             made a full barrier; of the buffer entries {most}, {:.1} name {} other objects",
            c[CALLS],
            c[EMPTY_CALLS],
            c[CALLS_ORDERING_INDIRECT],
            c[BUFFER_ENTRIES],
            c[TEXTURE_ENTRIES],
            c[PASSED],
            c[ANY_ACCESS],
            c[DROPPED_BEFORE],
            c[DROPPED_AFTER],
            c[TEXTURES_PASSED],
            c[TEXTURES_REFUSED],
            c[UNKNOWN_GROUPS],
            c[UNKNOWN_VALUES],
            others as f64 / frames,
            objects.len().saturating_sub(1),
        );
        tracing::debug!(
            "  the layer's own on title textures per frame: {:.1} subresource ranges taken to a copy layout and back at \
             a submission (uploads, the copy back, the capture, the present); at the title's barriers of depth \
             textures with a colour twin, {:.1} twins given what the depth texture holds (entering UNORDERED_ACCESS) \
             and {:.1} depth textures what the twin holds (leaving it), {:.1} not given (a range of a depth texture \
             with a stencil plane; must be 0)",
            c[BRACKETS],
            c[TWINS_IN],
            c[TWINS_OUT],
            c[TWINS_NOT],
        );
        {
            let moved = MOVED.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default();
            let other = MOVED_OTHER.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default();
            let mut sites: Vec<((&'static str, u32), [u64; 7])> = moved.into_iter().collect();
            sites.sort_by_key(|(_, n)| std::cmp::Reverse(n.iter().sum::<u64>()));
            let mut all = [0u64; 7];
            for (_, n) in &sites {
                for (a, n) in all.iter_mut().zip(n) {
                    *a += n;
                }
            }
            let per = |n: u64| n as f64 / frames;
            let row = |n: &[u64; 7]| {
                let n: Vec<String> = n.iter().map(|&n| format!("{:.1}", per(n))).collect();
                n.join(" / ")
            };
            let by_site: Vec<String> = sites
                .iter()
                .take(16)
                .map(|((file, line), n)| format!("{}:{line} {}", file.rsplit(['/', '\\']).next().unwrap_or(file), row(n)))
                .collect();
            let mut other: Vec<((u32, u32), u64)> = other.into_iter().collect();
            other.sort_by_key(|&(_, n)| std::cmp::Reverse(n));
            let other: Vec<String> = other
                .iter()
                .take(8)
                .map(|((layout, wanted), n)| {
                    format!("layout {} for state {wanted:#x} {:.1}", super::layout_name(*layout), per(*n))
                })
                .collect();
            tracing::debug!(
                "  uses of title textures by the title's commands per frame (once a list and texture and kind of use), by \
                 what the title's barriers said of the texture (its last one in the same list left the whole texture \
                 in a layout that holds the use / in one that does not / named a range of it / none in the list yet, \
                 and the last one of the lists submitted before it left it in a layout that holds the use / in one \
                 that does not / named a range of it / no title barrier submitted before named it: a texture the \
                 title does not track, in the common layout): {} in all; by the use's place in the code: {}; those \
                 in a layout that does not hold the use (must be none): {}",
                row(&all),
                by_site.join("; "),
                if other.is_empty() { "none".to_owned() } else { other.join(", ") },
            );
        }
        let mut pairs: Vec<(Global, u64)> = pairs.into_iter().collect();
        pairs.sort_by_key(|&(_, n)| std::cmp::Reverse(n));
        let all = pairs.len();
        let top: Vec<String> =
            pairs.iter().take(10).map(|(g, n)| format!("{} {:.1}", g.text(), *n as f64 / frames)).collect();
        tracing::debug!(
            "  title barrier entries per frame by their values, the ten most frequent of {all}: {}",
            top.join(", ")
        );
        tracing::debug!(
            "  indirect executions of the title's own record per frame, by what orders the record: {:.1} unclamped \
             with the record in a UAV range bound earlier in its host list, {:.1} of them with a title barrier \
             ordering execute-indirect after the last such bind and {:.1} with none; {:.1} unclamped with the record \
             bound as a UAV nowhere earlier in its host list (written in another list or not by a shader: the dump's \
             scan places them); {:.1} clamped; {:.1} the first of their host list",
            c[INDIRECT_BOUND_ORDERED] + c[INDIRECT_BOUND_OPEN],
            c[INDIRECT_BOUND_ORDERED],
            c[INDIRECT_BOUND_OPEN],
            c[INDIRECT_ELSEWHERE],
            c[INDIRECT_CLAMPED],
            c[INDIRECT_FIRST],
        );
        tracing::debug!(
            "  commands per frame binding an unordered access view that a command which may store bound earlier in \
             the same host list, with no barrier call between: {:.1} indirect executions, {:.1} draws and dispatches \
             (views: textures by resource, buffers by title range, root views by address and set size, a table \
             entry's first view; views a program picks from the heap by index are not seen)",
            c[UNORDERED_INDIRECT],
            c[UNORDERED_OTHER],
        );
        tracing::debug!(
            "  host barrier calls per frame by site: {:.1} for the title's groups, {:.1} before, {:.1} between and \
             {:.1} after copies on the card, {:.1} before the dump's copies, {:.1} for pipeline syncs, {:.1} after a \
             clamp; {:.1} of these between \
             two draws of one target set in a host list (an upper bound on the render passes they end); pipeline \
             syncs seen: {:.1} 0x420, {:.1} 0x418",
            c[SITE_TITLE],
            c[SITE_COPY_BEFORE],
            c[SITE_COPY_BETWEEN],
            c[SITE_COPY_AFTER],
            c[SITE_DUMP],
            c[SITE_SYNC],
            c[SITE_CLAMP_AFTER],
            c[BETWEEN_DRAWS],
            c[SYNC_420],
            c[SYNC_418],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The clears of a barrier's range: each named subresource once (each
    /// takes its own view slot in [`clear_range`], in this order), for all, one
    /// by index, and a range of mips and slices of an array.
    #[test]
    fn each_subresource_of_a_range_is_cleared_once() {
        let pairs = |(m, s): (std::ops::Range<u32>, std::ops::Range<u32>)| {
            m.flat_map(move |mip| s.clone().map(move |slice| (mip, slice))).collect::<Vec<_>>()
        };
        let all = pairs(clear_ranges(4, 3, [ALL_SUBRESOURCES, 0, 0, 0, 0, 0]));
        assert_eq!(all.len(), 12);
        let mut unique = all.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), 12, "a subresource cleared twice: {all:?}");
        // Subresource 5 of 4 mips: mip 1 of slice 1.
        assert_eq!(pairs(clear_ranges(4, 3, [5, 0, 0, 0, 0, 0])), [(1, 1)]);
        // Mips 1-2 of slices 0-2, and a range cut to the texture's.
        assert_eq!(pairs(clear_ranges(4, 3, [1, 2, 0, 3, 0, 0])), [(1, 0), (1, 1), (1, 2), (2, 0), (2, 1), (2, 2)]);
        assert_eq!(pairs(clear_ranges(4, 3, [3, 5, 2, 9, 0, 0])), [(3, 2)]);
    }

    /// A range's counts may name all that remain: neither runs past its
    /// type nor names nothing.
    #[test]
    fn a_range_of_all_that_remains_is_cut_to_the_texture() {
        assert_eq!(clear_ranges(4, 3, [1, u32::MAX, 2, u32::MAX, 0, 1]), (1..4, 2..3));
    }

    /// Which entries give a pooled texture zeros, and how: those that
    /// discard it into a layout its shaders read it in, or read and write
    /// it in. The others are told apart for the count.
    #[test]
    fn a_pooled_texture_discarded_for_shaders_is_given_zeros() {
        use windows::Win32::Graphics::Direct3D12::{
            D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL as DEPTH, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET as TARGET,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS as UNORDERED, D3D12_RESOURCE_FLAG_NONE as NONE,
        };
        const R11G11B10: u32 = 26;
        const RGBA8_TYPELESS: u32 = 27;
        let u = LAYOUT_UNDEFINED;
        for to in [
            LAYOUT_UNORDERED_ACCESS,
            LAYOUT_DIRECT_UNORDERED_ACCESS,
            LAYOUT_SHADER_RESOURCE,
            LAYOUT_COPY_SOURCE,
            LAYOUT_DIRECT_GENERIC_READ,
        ] {
            let taken = |flags, made, format, samples| taken([u, to], flags, made, format, samples);
            assert_eq!(taken(1, TARGET | UNORDERED, R11G11B10, 1), Some(Taken::Cleared), "layout {to}");
            assert_eq!(taken(1, UNORDERED, R11G11B10, 1), Some(Taken::Copied), "layout {to}");
            assert_eq!(taken(1, UNORDERED, RGBA8_TYPELESS, 1), Some(Taken::Copied), "layout {to}");
            assert_eq!(taken(1, TARGET | UNORDERED, RGBA8_TYPELESS, 1), Some(Taken::Other), "layout {to}");
            assert_eq!(taken(0, TARGET | UNORDERED, R11G11B10, 1), Some(Taken::Kept), "layout {to}");
            assert_eq!(taken(1, TARGET, R11G11B10, 4), Some(Taken::Samples), "layout {to}");
            assert_eq!(taken(1, DEPTH, 40, 1), Some(Taken::Other), "layout {to}");
            assert_eq!(taken(1, NONE, R11G11B10, 1), Some(Taken::Other), "layout {to}");
        }
        for to in [LAYOUT_RENDER_TARGET, LAYOUT_DEPTH_STENCIL_WRITE, LAYOUT_COPY_DEST, LAYOUT_RESOLVE_DEST] {
            assert_eq!(taken([u, to], 1, TARGET | UNORDERED, R11G11B10, 1), Some(Taken::Written), "layout {to}");
        }
        // Not taken into use: it was before, or is let go.
        assert_eq!(taken([LAYOUT_RENDER_TARGET, LAYOUT_UNORDERED_ACCESS], 1, TARGET, R11G11B10, 1), None);
        assert_eq!(taken([LAYOUT_SHADER_RESOURCE, u], 1, TARGET, R11G11B10, 1), None);
        // The host's own constants for the clear's barriers (D3D12's).
        assert_eq!((SYNC_RENDER_TARGET, ACCESS_RENDER_TARGET), (0x40, 0x8));
    }

    #[test]
    fn coalesce_globals_removes_exact_duplicates_preserving_order() {
        let a = Global { sync: [SYNC_COMPUTE_SHADING, SYNC_ALL_SHADING], access: [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE] };
        let b = Global { sync: [SYNC_COPY, SYNC_COMPUTE_SHADING], access: [ACCESS_COPY_DEST, ACCESS_SHADER_RESOURCE] };
        let mut read = Read::default();
        read.kept = vec![a, b, a, b, a];
        read.coalesce_globals();
        assert_eq!(read.kept, vec![a, b]);
    }

    #[test]
    fn coalesce_globals_collapses_to_full_when_present() {
        let a = Global { sync: [SYNC_COMPUTE_SHADING, SYNC_ALL_SHADING], access: [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE] };
        let mut read = Read::default();
        read.kept = vec![a, FULL, a];
        read.coalesce_globals();
        assert_eq!(read.kept, vec![FULL]);
    }

    #[test]
    fn coalesce_globals_keeps_empty_and_single() {
        let a = Global { sync: [SYNC_COMPUTE_SHADING, SYNC_ALL_SHADING], access: [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE] };
        let mut read = Read::default();
        read.coalesce_globals();
        assert!(read.kept.is_empty());

        read.kept.push(a);
        read.coalesce_globals();
        assert_eq!(read.kept, vec![a]);
    }

    #[test]
    fn sync_none_is_kept_only_with_no_access() {
        let cases = [
            (LAYOUT_SHADER_RESOURCE, ACCESS_SHADER_RESOURCE, false),
            (LAYOUT_UNORDERED_ACCESS, ACCESS_UNORDERED_ACCESS, true),
            (LAYOUT_COPY_DEST, ACCESS_COPY_DEST, false),
            (LAYOUT_RENDER_TARGET, ACCESS_COMMON, false),
        ];
        for (layout, access, depth_unordered) in cases {
            let (_, actual_access, sync) = side(layout, access, SYNC_NONE, depth_unordered);
            assert_ne!(actual_access, ACCESS_NO_ACCESS);
            assert_eq!(sync, SYNC_ALL);
        }

        assert_eq!(
            side(LAYOUT_SHADER_RESOURCE, ACCESS_NO_ACCESS, SYNC_NONE, false),
            (LAYOUT_GENERIC_READ, ACCESS_NO_ACCESS, SYNC_NONE),
        );
        assert_eq!(
            side(LAYOUT_UNDEFINED, ACCESS_NO_ACCESS, SYNC_NONE, false),
            (LAYOUT_UNDEFINED, ACCESS_NO_ACCESS, SYNC_NONE),
        );
    }

    #[test]
    fn sync_all_is_never_combined_with_other_scopes() {
        let (_, _, sync) = side(
            LAYOUT_SHADER_RESOURCE,
            ACCESS_SHADER_RESOURCE,
            SYNC_ALL | SYNC_COPY,
            false,
        );
        assert_eq!(sync, SYNC_ALL);
    }

    fn t(resource: usize) -> Transition {
        Transition {
            resource,
            subresource: u32::MAX,
            before: 0,
            after: 0x80,
        }
    }

    #[test]
    fn transition_runs_batch_distinct_textures_into_one_call() {
        let all = [t(1), t(2), t(3)];
        let runs: Vec<&[Transition]> = transition_runs(&all, &mut Default::default()).collect();
        assert_eq!(runs, vec![&all[..]]);
    }

    #[test]
    fn transition_runs_cut_where_a_texture_is_named_again() {
        let all = [t(1), t(2), t(1), t(3), t(2), t(2)];
        let runs: Vec<&[Transition]> = transition_runs(&all, &mut Default::default()).collect();
        assert_eq!(runs, vec![&all[..2], &all[2..5], &all[5..]]);
        assert_eq!(transition_runs(&[], &mut Default::default()).count(), 0);
    }

    #[test]
    fn transition_runs_hold_at_most_most_records() {
        let all: Vec<Transition> = (0..MOST_RECORDS as usize + 5).map(t).collect();
        let runs: Vec<usize> = transition_runs(&all, &mut Default::default())
            .map(<[Transition]>::len)
            .collect();
        assert_eq!(runs, vec![MOST_RECORDS as usize, 5]);
    }

    #[test]
    fn transition_runs_start_each_call_with_no_texture_seen() {
        let mut seen = Default::default();
        assert_eq!(transition_runs(&[t(1), t(2)], &mut seen).count(), 1);
        assert_eq!(transition_runs(&[t(2), t(1)], &mut seen).count(), 1);
    }

    #[test]
    fn buffer_barriers_encode_expected_layout_and_scopes() {
        assert_eq!(size_of::<Buffer>(), size_of::<D3D12_BUFFER_BARRIER>());
        assert_eq!(align_of::<Buffer>(), align_of::<D3D12_BUFFER_BARRIER>());

        let fake: *mut core::ffi::c_void = std::ptr::dangling_mut::<u8>().cast();
        let (clamp_sync, clamp_access) = Buffer::clamp_after_scopes();
        let clamp = Buffer::whole_raw(fake, clamp_sync, clamp_access);
        assert_eq!(clamp.sync, [SYNC_COMPUTE_SHADING, SYNC_EXECUTE_INDIRECT]);
        assert_eq!(clamp.access, [ACCESS_UNORDERED_ACCESS, ACCESS_INDIRECT_ARGUMENT]);
        assert_eq!(clamp.offset, 0);
        assert_eq!(clamp.size, u64::MAX);
        assert_eq!(clamp.raw_resource(), fake);

        assert_eq!(
            Buffer::copy_before_scopes(ACCESS_COPY_DEST),
            ([SYNC_ALL, SYNC_COPY], [ACCESS_COMMON, ACCESS_COPY_DEST])
        );
        assert_eq!(
            Buffer::copy_between_scopes(ACCESS_COPY_DEST, ACCESS_COPY_SOURCE),
            ([SYNC_COPY, SYNC_COPY], [ACCESS_COPY_DEST, ACCESS_COPY_SOURCE])
        );
        assert_eq!(
            Buffer::copy_after_scopes(ACCESS_COPY_SOURCE),
            ([SYNC_COPY, SYNC_ALL], [ACCESS_COPY_SOURCE, ACCESS_COMMON])
        );

        // Verify our raw Enhanced Barrier bit values match D3D12 headers.
        use windows::Win32::Graphics::Direct3D12::{
            D3D12_BARRIER_ACCESS_CONSTANT_BUFFER, D3D12_BARRIER_SYNC_CLEAR_UNORDERED_ACCESS_VIEW,
            D3D12_BARRIER_SYNC_DRAW,
        };
        assert_eq!(SYNC_DRAW, D3D12_BARRIER_SYNC_DRAW.0 as u32);
        assert_eq!(SYNC_CLEAR_UAV, D3D12_BARRIER_SYNC_CLEAR_UNORDERED_ACCESS_VIEW.0 as u32);
        assert_eq!(ACCESS_CONSTANT_BUFFER, D3D12_BARRIER_ACCESS_CONSTANT_BUFFER.0 as u32);

        let src_ptr: *mut core::ffi::c_void = std::ptr::dangling_mut::<u16>().cast();
        let dst_ptr: *mut core::ffi::c_void = std::ptr::dangling_mut::<u32>().cast();
        let writer_sync = SYNC_ALL_SHADING | SYNC_CLEAR_UAV | SYNC_COPY;
        let writer_access = ACCESS_UNORDERED_ACCESS | ACCESS_COPY_DEST;
        let dst_read_sync = SYNC_DRAW | SYNC_ALL_SHADING;
        let dst_read_access = ACCESS_CONSTANT_BUFFER | ACCESS_SHADER_RESOURCE;

        let (before_first, n_first) = Buffer::card_copy_before_pair(src_ptr, dst_ptr, false);
        assert_eq!(n_first, 1);
        assert_eq!(before_first[0].raw_resource(), src_ptr);
        assert_eq!(before_first[0].sync, [writer_sync, SYNC_COPY]);
        assert_eq!(before_first[0].access, [writer_access, ACCESS_COPY_SOURCE]);

        let (before_reuse, n_reuse) = Buffer::card_copy_before_pair(src_ptr, dst_ptr, true);
        assert_eq!(n_reuse, 2);
        assert_eq!(before_reuse[0].raw_resource(), dst_ptr);
        assert_eq!(before_reuse[0].sync, [dst_read_sync, SYNC_COPY]);
        assert_eq!(before_reuse[0].access, [dst_read_access, ACCESS_COPY_DEST]);
        assert_eq!(before_reuse[1].raw_resource(), src_ptr);
        assert_eq!(before_reuse[1].sync, [writer_sync, SYNC_COPY]);
        assert_eq!(before_reuse[1].access, [writer_access, ACCESS_COPY_SOURCE]);

        let after = Buffer::card_copy_after_pair(src_ptr, dst_ptr);
        assert_eq!(after[0].raw_resource(), dst_ptr);
        assert_eq!(after[0].sync, [SYNC_COPY, dst_read_sync]);
        assert_eq!(after[0].access, [ACCESS_COPY_DEST, dst_read_access]);
        assert_eq!(after[1].raw_resource(), src_ptr);
        assert_eq!(after[1].sync, [SYNC_COPY, writer_sync]);
        assert_eq!(after[1].access, [ACCESS_COPY_SOURCE, writer_access]);
    }

    #[test]
    #[ignore = "requires a D3D12 device with enhanced barriers and debug layer"]
    fn targeted_buffer_barriers_pass_debug_layer() {
        use windows::Win32::Graphics::Direct3D12::{
            D3D12_HEAP_FLAG_NONE, D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_DESC,
            D3D12_RESOURCE_DIMENSION_BUFFER, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON,
            D3D12_TEXTURE_LAYOUT_ROW_MAJOR, ID3D12InfoQueue, ID3D12Resource,
        };
        use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
        use windows::core::Interface;

        const CHILD: &str = "TEST_BUFFER_BARRIERS_DEBUG_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let out = std::process::Command::new(std::env::current_exe().expect("this test binary"))
                .args([
                    "--exact",
                    "barriers::tests::targeted_buffer_barriers_pass_debug_layer",
                    "--ignored",
                    "--test-threads=1",
                ])
                .env(CHILD, "1")
                .env("LARP_D3D12_DEBUG", "1")
                .output()
                .expect("child process started");
            let said = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(out.status.success() && said.contains("1 passed;"), "{said}");
            return;
        }

        let host = crate::host::host().expect("D3D12 host with enhanced barriers");
        let queue: ID3D12InfoQueue = host.device.cast().expect("the debug layer's info queue");
        // SAFETY: self-contained D3D12 debug-layer validation on a fresh host list.
        unsafe {
            queue.ClearStoredMessages();
            let make_buf = || -> ID3D12Resource {
                let mut res: Option<ID3D12Resource> = None;
                host.device
                    .CreateCommittedResource(
                        &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                        D3D12_HEAP_FLAG_NONE,
                        &D3D12_RESOURCE_DESC {
                            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                            Width: 4096,
                            Height: 1,
                            DepthOrArraySize: 1,
                            MipLevels: 1,
                            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                            ..Default::default()
                        },
                        D3D12_RESOURCE_STATE_COMMON,
                        None,
                        &mut res,
                    )
                    .expect("a default buffer");
                res.expect("a default buffer")
            };
            let buf_a = make_buf();
            let buf_b = make_buf();

            let list = host.new_list().expect("a host list with enhanced barriers");
            record_buffers(
                &list.list7,
                &[Buffer::copy_before(&buf_a, ACCESS_COPY_DEST), Buffer::copy_before(&buf_b, ACCESS_COPY_SOURCE)],
            );
            record_buffers(&list.list7, &[Buffer::copy_between(&buf_a, ACCESS_COPY_DEST, ACCESS_COPY_SOURCE)]);
            record_buffers(
                &list.list7,
                &[Buffer::copy_after(&buf_a, ACCESS_COPY_SOURCE), Buffer::copy_after(&buf_b, ACCESS_COPY_SOURCE)],
            );
            record_buffers(&list.list7, &[Buffer::shader_uav_to_compute_srv(&buf_a)]);
            record_buffers(&list.list7, &[Buffer::compute_uav(&buf_a)]);
            record_buffers(&list.list7, &[Buffer::clamp_after(&buf_a)]);
            list.list.Close().expect("list closed cleanly");

            let n = queue.GetNumStoredMessages();
            let mut texts = Vec::new();
            for i in 0..n {
                let mut len = 0usize;
                let _ = queue.GetMessage(i, None, &mut len);
                let mut storage = vec![0u8; len];
                let ptr = storage.as_mut_ptr().cast();
                if queue.GetMessage(i, Some(ptr), &mut len).is_ok() {
                    let msg = &*ptr;
                    let desc = std::slice::from_raw_parts(msg.pDescription, msg.DescriptionByteLength.saturating_sub(1));
                    texts.push(String::from_utf8_lossy(desc).into_owned());
                }
            }
            assert_eq!(n, 0, "D3D12 debug layer reported messages: {texts:#?}");
        }
    }

    fn tex(resource: usize, sub: u32, from: u32, to: u32, flags: u32) -> Texture {
        Texture {
            sync: [from, to],
            access: [from, to],
            layout: [from, to],
            resource: resource as *mut core::ffi::c_void,
            sub: [sub, 0, 0, 0, 0, 0],
            flags,
        }
    }

    /// [`tex`] with a whole subresource range of its own.
    fn ranged(resource: usize, sub: [u32; 6], from: u32, to: u32, flags: u32) -> Texture {
        Texture {
            sync: [from, to],
            access: [from, to],
            layout: [from, to],
            resource: resource as *mut core::ffi::c_void,
            sub,
            flags,
        }
    }

    /// Runs [`zeroed_batch`] on a fresh scratch and hands out copies of its
    /// three outputs, so the assertions read typed values.
    fn batch(textures: &[Texture], zeroed: &[usize]) -> (Vec<Texture>, Vec<Texture>, Vec<usize>) {
        let mut scratch = BatchScratch::new();
        zeroed_batch(textures, zeroed, &mut scratch);
        (scratch.first.clone(), scratch.then.clone(), scratch.cleared.clone())
    }

    /// A resource named again after its discard-into-read entry: cleared
    /// once in RENDER_TARGET, the intermediate entries dropped (they would
    /// transition it out of RENDER_TARGET, from a layout it is not in),
    /// and restored straight to the layout its last entry names.
    /// Unrelated entries pass through untouched; a different subresource
    /// range of the same resource never collapses.
    #[test]
    fn a_resource_named_twice_is_cleared_once_and_restored_to_its_final_layout() {
        let textures = [
            tex(0x1000, 0, LAYOUT_UNDEFINED, LAYOUT_SHADER_RESOURCE, 1),
            tex(0x1000, 0, LAYOUT_SHADER_RESOURCE, LAYOUT_COPY_SOURCE, 0),
            tex(0x2000, 0, LAYOUT_UNDEFINED, 4, 0),
            tex(0x1000, 0, LAYOUT_COPY_SOURCE, LAYOUT_GENERIC_READ, 0),
            tex(0x1000, 1, LAYOUT_SHADER_RESOURCE, LAYOUT_COPY_SOURCE, 0),
        ];
        let (first, then, cleared) = batch(&textures, &[0]);
        assert_eq!(cleared, [0], "one clear, at the picked entry");
        assert_eq!(first.len(), 3, "both later same-range entries dropped, the rest kept");
        assert_eq!(first[0].layout, [LAYOUT_UNDEFINED, LAYOUT_RENDER_TARGET]);
        assert_eq!(first[0].access[1], ACCESS_RENDER_TARGET);
        assert_eq!(first[0].sync[1], SYNC_RENDER_TARGET);
        assert_eq!(first[1].resource as usize, 0x2000, "the unrelated entry passes through");
        assert_eq!(first[1].layout, textures[2].layout);
        assert_eq!(first[2].sub, textures[4].sub, "another subresource range is not collapsed");
        assert_eq!(first[2].layout, textures[4].layout);
        assert_eq!(then.len(), 1);
        assert_eq!(then[0].layout, [LAYOUT_RENDER_TARGET, LAYOUT_GENERIC_READ], "restored to the final layout");
        assert_eq!(then[0].sync[1], textures[3].sync[1]);
        assert_eq!(then[0].access[1], textures[3].access[1]);
    }

    /// The common case is unchanged: a picked entry named nowhere else is
    /// retargeted, cleared, and restored to its own layout.
    #[test]
    fn a_resource_named_once_keeps_its_whole_batch() {
        let textures = [
            tex(0x1000, 0, LAYOUT_UNDEFINED, LAYOUT_SHADER_RESOURCE, 1),
            tex(0x2000, 0, LAYOUT_UNDEFINED, LAYOUT_COPY_SOURCE, 0),
        ];
        let (first, then, cleared) = batch(&textures, &[0]);
        assert_eq!(cleared, [0]);
        assert_eq!(first.len(), 2);
        assert_eq!(first[0].layout, [LAYOUT_UNDEFINED, LAYOUT_RENDER_TARGET]);
        assert_eq!(first[1].layout, textures[1].layout);
        assert_eq!(then.len(), 1);
        assert_eq!(then[0].layout, [LAYOUT_RENDER_TARGET, LAYOUT_SHADER_RESOURCE]);
    }

    /// The overlap predicate: the whole meets every range; two singles meet
    /// only at the same index; a single meets a range without the mip count;
    /// two ranges meet where their mip and slice spans cross.
    #[test]
    fn ranges_overlap_is_whole_and_index_and_span() {
        let whole = WHOLE;
        let s0 = [0, 0, 0, 0, 0, 0];
        let s1 = [1, 0, 0, 0, 0, 0];
        let r12 = [1, 2, 0, 2, 0, 1];
        assert!(ranges_overlap(whole, s1));
        assert!(ranges_overlap(s1, whole));
        assert!(!ranges_overlap(s0, s1), "two different singles are different subresources");
        assert!(ranges_overlap([0, 0, 0, 1, 0, 1], s0), "singles of one index meet whatever the rest of their arrays carry");
        assert!(!ranges_overlap(s0, [1, 0, 0, 1, 0, 1]), "singles of distinct indices do not meet");
        assert!(ranges_overlap(s1, s1));
        assert!(ranges_overlap(s1, r12), "a single cannot be placed against a range without the mip count");
        assert!(ranges_overlap(r12, [2, 2, 1, 2, 0, 1]), "mips 1-2 slices 0-1 meet mips 2-3 slices 1-2");
        assert!(!ranges_overlap(r12, [3, 1, 2, 1, 0, 1]), "mips 1-2 slices 0-1 meet neither mip 3 slice 2");
        assert!(ranges_overlap(r12, r12));
    }

    /// A whole range picked, named again later by a single subresource: the
    /// ranges overlap without being equal, so the batch stays as the title
    /// stated it — no clear, no rewrite, no restore ([`zeroed_batch`]).
    #[test]
    fn an_overlapping_later_range_leaves_the_batch_as_the_title_stated() {
        let textures = [
            ranged(0x1000, WHOLE, LAYOUT_UNDEFINED, LAYOUT_SHADER_RESOURCE, 1),
            tex(0x1000, 0, LAYOUT_SHADER_RESOURCE, LAYOUT_COPY_SOURCE, 0),
            tex(0x2000, 0, LAYOUT_UNDEFINED, LAYOUT_COPY_SOURCE, 0),
        ];
        let (first, then, cleared) = batch(&textures, &[0]);
        assert!(cleared.is_empty(), "the overlap leaves no clear");
        assert!(then.is_empty(), "the overlap leaves no restore");
        assert_eq!(first.len(), 3);
        for (kept, stated) in first.iter().zip(&textures) {
            assert_eq!(kept.layout, stated.layout, "the batch is as the title stated it");
            assert_eq!(kept.access, stated.access);
            assert_eq!(kept.sync, stated.sync);
            assert_eq!(kept.resource, stated.resource);
            assert_eq!(kept.sub, stated.sub);
        }
    }

    /// Two ranges of one resource that cross — mips 1-2 of slices 0-1 and
    /// mips 2-3 of slices 1-2 meet at mip 2, slice 1 — leave the batch as
    /// the title stated it; ranges that do not cross still collapse into
    /// the picked entry.
    #[test]
    fn crossing_ranges_leave_the_batch_and_disjoint_ones_collapse() {
        let crossing = [2, 2, 1, 2, 0, 1];
        let apart = [3, 1, 2, 1, 0, 1];
        let picked = [1, 2, 0, 2, 0, 1];
        let textures = [
            ranged(0x1000, picked, LAYOUT_UNDEFINED, LAYOUT_SHADER_RESOURCE, 1),
            ranged(0x1000, crossing, LAYOUT_SHADER_RESOURCE, LAYOUT_COPY_SOURCE, 0),
        ];
        let (first, then, cleared) = batch(&textures, &[0]);
        assert!(cleared.is_empty(), "the crossing leaves no clear");
        assert!(then.is_empty(), "the crossing leaves no restore");
        assert_eq!(first.len(), 2);
        assert_eq!(first[0].layout, textures[0].layout);
        assert_eq!(first[1].layout, textures[1].layout);
        let textures = [
            ranged(0x1000, picked, LAYOUT_UNDEFINED, LAYOUT_SHADER_RESOURCE, 1),
            ranged(0x1000, apart, LAYOUT_SHADER_RESOURCE, LAYOUT_COPY_SOURCE, 0),
            ranged(0x1000, picked, LAYOUT_COPY_SOURCE, LAYOUT_GENERIC_READ, 0),
        ];
        let (first, then, cleared) = batch(&textures, &[0]);
        assert_eq!(cleared, vec![0], "the disjoint range does not leave the batch");
        assert_eq!(first.len(), 2, "the equal later entry dropped, the disjoint one kept");
        assert_eq!(first[0].layout, [LAYOUT_UNDEFINED, LAYOUT_RENDER_TARGET]);
        assert_eq!(first[1].sub, apart, "the disjoint range passes through");
        assert_eq!(then.len(), 1);
        assert_eq!(then[0].layout, [LAYOUT_RENDER_TARGET, LAYOUT_GENERIC_READ]);
    }

    /// A single subresource against a later range of mips and slices: the
    /// index cannot be placed against the range without the texture's mip
    /// count, so it is taken to meet it and the batch stays as stated.
    #[test]
    fn a_single_subresource_against_a_later_range_is_taken_to_meet_it() {
        let textures = [
            tex(0x1000, 5, LAYOUT_UNDEFINED, LAYOUT_SHADER_RESOURCE, 1),
            ranged(0x1000, [1, 2, 0, 2, 0, 1], LAYOUT_SHADER_RESOURCE, LAYOUT_COPY_SOURCE, 0),
        ];
        let (first, then, cleared) = batch(&textures, &[0]);
        assert!(cleared.is_empty());
        assert!(then.is_empty());
        assert_eq!(first.len(), 2);
        assert_eq!(first[0].layout, textures[0].layout);
        assert_eq!(first[1].layout, textures[1].layout);
    }

    /// The single form names one index and ignores the rest of its array
    /// ([`subresource_in_range`]), so two singles of one resource with
    /// different arrays but the same index meet: the pick is not injected,
    /// the batch stands as the title stated it — no clear, no restore, and
    /// the later entry's shader-read-to-copy-source stands against the
    /// layout the resource is actually in ([`zeroed_batch`]).
    #[test]
    fn two_singles_of_one_index_leave_the_batch_as_the_title_stated() {
        let textures = [
            tex(0x1000, 0, LAYOUT_UNDEFINED, LAYOUT_SHADER_RESOURCE, 1),
            ranged(0x1000, [0, 0, 0, 1, 0, 1], LAYOUT_SHADER_RESOURCE, LAYOUT_COPY_SOURCE, 0),
        ];
        let (first, then, cleared) = batch(&textures, &[0]);
        assert!(cleared.is_empty(), "the same-index single leaves no clear");
        assert!(then.is_empty(), "the same-index single leaves no restore");
        assert_eq!(first.len(), 2);
        for (kept, stated) in first.iter().zip(&textures) {
            assert_eq!(kept.layout, stated.layout, "the batch is as the title stated it");
            assert_eq!(kept.access, stated.access);
            assert_eq!(kept.sync, stated.sync);
            assert_eq!(kept.resource, stated.resource);
            assert_eq!(kept.sub, stated.sub);
        }
    }

    /// The boundary: singles of distinct indices are different
    /// subresources, so the pick still collapses — index 0 cleared in
    /// RENDER_TARGET and restored to its own layout, index 1's entry
    /// passing through as stated ([`zeroed_batch`]).
    #[test]
    fn singles_of_distinct_indices_still_collapse() {
        let textures = [
            tex(0x1000, 0, LAYOUT_UNDEFINED, LAYOUT_SHADER_RESOURCE, 1),
            ranged(0x1000, [1, 0, 0, 1, 0, 1], LAYOUT_SHADER_RESOURCE, LAYOUT_COPY_SOURCE, 0),
        ];
        let (first, then, cleared) = batch(&textures, &[0]);
        assert_eq!(cleared, [0], "distinct indices do not meet: the pick stands");
        assert_eq!(first.len(), 2);
        assert_eq!(first[0].layout, [LAYOUT_UNDEFINED, LAYOUT_RENDER_TARGET]);
        assert_eq!(first[1].layout, textures[1].layout);
        assert_eq!(then.len(), 1);
        assert_eq!(then[0].layout, [LAYOUT_RENDER_TARGET, LAYOUT_SHADER_RESOURCE]);
    }

    /// Both overlapping entries picked: a whole range and a single
    /// subresource of one resource, both discarded into a read layout.
    /// The first sees the later overlap and the second sees the earlier
    /// one, so neither is injected — no clear, no restore, and every
    /// barrier stands as the title stated it ([`zeroed_batch`]).
    #[test]
    fn both_overlapping_entries_in_the_set_leave_the_batch_as_the_title_stated() {
        let textures = [
            ranged(0x1000, WHOLE, LAYOUT_UNDEFINED, LAYOUT_SHADER_RESOURCE, 1),
            tex(0x1000, 0, LAYOUT_UNDEFINED, LAYOUT_SHADER_RESOURCE, 1),
        ];
        let (first, then, cleared) = batch(&textures, &[0, 1]);
        assert!(cleared.is_empty(), "the overlap leaves no clear");
        assert!(then.is_empty(), "the overlap leaves no restore");
        assert_eq!(first.len(), 2);
        for (kept, stated) in first.iter().zip(&textures) {
            assert_eq!(kept.layout, stated.layout, "the batch is as the title stated it");
            assert_eq!(kept.access, stated.access);
            assert_eq!(kept.sync, stated.sync);
            assert_eq!(kept.resource, stated.resource);
            assert_eq!(kept.sub, stated.sub);
        }
    }

    /// A picked entry whose overlapping range comes first and is no
    /// candidate itself: the symmetric check still sees it, so the batch
    /// stays as the title stated it.
    #[test]
    fn an_overlapping_earlier_range_leaves_the_batch_as_the_title_stated() {
        let textures = [
            ranged(0x1000, WHOLE, LAYOUT_UNDEFINED, LAYOUT_COPY_SOURCE, 0),
            tex(0x1000, 0, LAYOUT_UNDEFINED, LAYOUT_SHADER_RESOURCE, 1),
        ];
        let (first, then, cleared) = batch(&textures, &[1]);
        assert!(cleared.is_empty(), "the earlier overlap leaves no clear");
        assert!(then.is_empty(), "the earlier overlap leaves no restore");
        assert_eq!(first.len(), 2);
        for (kept, stated) in first.iter().zip(&textures) {
            assert_eq!(kept.layout, stated.layout, "the batch is as the title stated it");
            assert_eq!(kept.access, stated.access);
            assert_eq!(kept.sync, stated.sync);
            assert_eq!(kept.resource, stated.resource);
            assert_eq!(kept.sub, stated.sub);
        }
    }

    /// When the clears' view slots cannot be reserved, the injection drops:
    /// the title's own batch stands with nothing cleared and nothing
    /// restored, never a transition through RENDER_TARGET as though the
    /// clear had happened ([`zero_plan`]). Nothing to reserve: the
    /// injection stands without a reservation.
    #[test]
    fn a_failed_view_reserve_leaves_the_batch_as_the_title_stated() {
        let textures = [
            tex(0x1000, 0, LAYOUT_UNDEFINED, LAYOUT_SHADER_RESOURCE, 1),
            tex(0x2000, 0, LAYOUT_UNDEFINED, LAYOUT_COPY_SOURCE, 0),
        ];
        let mut scratch = BatchScratch::new();
        assert!(
            zero_plan(&textures, &[0], 16, |_| Err(()), &mut scratch).is_none(),
            "the reserve failure drops the injection"
        );
        assert!(zero_plan(&textures, &[0], 16, |_| Ok(()), &mut scratch).is_some());
        assert_eq!(scratch.cleared, vec![0]);
        assert_eq!(scratch.then.len(), 1);
        assert_eq!(scratch.first[0].layout, [LAYOUT_UNDEFINED, LAYOUT_RENDER_TARGET]);
        let calls = std::cell::Cell::new(0);
        zero_plan(&textures, &[0], 0, |_| {
            calls.set(calls.get() + 1);
            Ok(())
        }, &mut scratch)
        .unwrap();
        assert_eq!(calls.get(), 0, "nothing to reserve: no reservation is made");
    }

    /// A failed plan after a planned one carries no stale state: the failure
    /// empties the scratch's clears and restores, so the caller's "nothing
    /// cleared, nothing restored" does not pick up the last call's
    /// ([`zero_plan`]). Without that emptying the next call would clear the
    /// last call's picks a second time and record its restores.
    #[test]
    fn a_failed_plan_after_a_planned_one_carries_no_stale_state() {
        let planned = [tex(0x1000, 0, LAYOUT_UNDEFINED, LAYOUT_SHADER_RESOURCE, 1)];
        let failed = [tex(0x2000, 0, LAYOUT_UNDEFINED, LAYOUT_COPY_SOURCE, 0)];
        let mut scratch = BatchScratch::new();
        assert!(zero_plan(&planned, &[0], 0, |_| Ok(()), &mut scratch).is_some());
        assert_eq!(scratch.cleared, vec![0], "the planned call clears its pick");
        assert!(zero_plan(&failed, &[0], 16, |_| Err(()), &mut scratch).is_none());
        assert!(scratch.cleared.is_empty(), "the failure leaves no clear behind");
        assert!(scratch.then.is_empty(), "the failure leaves no restore behind");
        assert!(scratch.first.is_empty(), "the failure leaves no rewritten entries behind");
    }

    /// A call that takes a texture into use and lets it go again may take
    /// another of the same memory into use behind it: the first is given no
    /// zeros, which would land in the second.
    #[test]
    fn a_texture_the_call_lets_go_again_is_given_no_zeros() {
        let textures = [
            tex(0x1000, 0, LAYOUT_UNDEFINED, LAYOUT_SHADER_RESOURCE, 1),
            tex(0x1000, 0, LAYOUT_SHADER_RESOURCE, LAYOUT_UNDEFINED, 0),
            tex(0x2000, 0, LAYOUT_UNDEFINED, LAYOUT_UNORDERED_ACCESS, 1),
        ];
        let (first, then, cleared) = batch(&textures, &[0, 2]);
        assert_eq!(cleared, [2]);
        assert_eq!(first.iter().map(|t| t.layout).collect::<Vec<_>>(), [
            [LAYOUT_UNDEFINED, LAYOUT_SHADER_RESOURCE],
            [LAYOUT_SHADER_RESOURCE, LAYOUT_UNDEFINED],
            [LAYOUT_UNDEFINED, LAYOUT_RENDER_TARGET],
        ]);
        assert_eq!(then.iter().map(|t| t.resource as usize).collect::<Vec<_>>(), [0x2000]);
        let (there, back) = copied_batch(&textures, &[0, 2]);
        assert_eq!(there.iter().map(|t| t.resource as usize).collect::<Vec<_>>(), [0x2000]);
        assert_eq!(back.len(), 1);
    }

    /// The copies' barriers leave from and return to where the title's
    /// chain of the texture ends, once for a texture named twice, and wait
    /// for all work ahead; a range that overlaps another gets none.
    #[test]
    fn zeros_are_copied_in_behind_the_titles_batch() {
        let textures = [
            tex(0x1000, 0, LAYOUT_UNDEFINED, LAYOUT_UNORDERED_ACCESS, 1),
            tex(0x1000, 0, LAYOUT_UNORDERED_ACCESS, LAYOUT_GENERIC_READ, 0),
            tex(0x2000, 0, LAYOUT_UNDEFINED, LAYOUT_UNORDERED_ACCESS, 1),
            ranged(0x2000, WHOLE, LAYOUT_UNORDERED_ACCESS, LAYOUT_GENERIC_READ, 0),
            tex(0x1000, 0, LAYOUT_UNDEFINED, LAYOUT_GENERIC_READ, 1),
        ];
        let (there, back) = copied_batch(&textures, &[0, 2, 4]);
        assert_eq!((there.len(), back.len()), (1, 1));
        let (there, back) = (there[0], back[0]);
        assert_eq!((there.resource as usize, back.resource as usize), (0x1000, 0x1000));
        assert_eq!((there.layout, back.layout), ([LAYOUT_GENERIC_READ, LAYOUT_COPY_DEST], [LAYOUT_COPY_DEST, LAYOUT_GENERIC_READ]));
        assert_eq!((there.sync, back.sync), ([SYNC_ALL, SYNC_COPY], [SYNC_COPY, textures[4].sync[1]]));
        assert_eq!((there.access[1], back.access), (ACCESS_COPY_DEST, [ACCESS_COPY_DEST, textures[4].access[1]]));
        assert_eq!((there.flags, back.flags), (0, 0), "the zeros are not discarded");
    }

    /// A clear's pair leaves from and returns to where the copy's did, by
    /// way of UNORDERED_ACCESS, and what it waits for and what waits for it
    /// stay the same.
    #[test]
    fn a_clears_barriers_are_the_copys_by_another_way() {
        let textures = [tex(0x1000, 0, LAYOUT_UNDEFINED, LAYOUT_GENERIC_READ, 1)];
        let (there, back) = copied_batch(&textures, &[0]);
        let (mut a, mut b) = (there[0], back[0]);
        by_clear(&mut a, &mut b);
        assert_eq!((a.layout, b.layout), ([LAYOUT_GENERIC_READ, LAYOUT_UNORDERED_ACCESS], [LAYOUT_UNORDERED_ACCESS, LAYOUT_GENERIC_READ]));
        assert_eq!((a.sync, b.sync), ([SYNC_ALL, SYNC_CLEAR_UAV], [SYNC_CLEAR_UAV, back[0].sync[1]]));
        assert_eq!((a.access[0], a.access[1]), (there[0].access[0], ACCESS_UNORDERED_ACCESS));
        assert_eq!((b.access[0], b.access[1]), (ACCESS_UNORDERED_ACCESS, back[0].access[1]));
    }

    /// One view a mip with every named slice; none for a small texture, a
    /// typeless or multisampled one, or a buffer.
    #[test]
    fn the_views_of_a_clear_hold_the_named_range_once() {
        use windows::Win32::Graphics::Direct3D12::*;
        use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_SAMPLE_DESC};
        let of = |dimension, size: [u32; 3], mips, format, samples, sub| {
            clear_views(
                &D3D12_RESOURCE_DESC {
                    Dimension: dimension,
                    Width: u64::from(size[0]),
                    Height: size[1],
                    DepthOrArraySize: size[2] as u16,
                    MipLevels: mips,
                    Format: DXGI_FORMAT(format),
                    SampleDesc: DXGI_SAMPLE_DESC { Count: samples, Quality: 0 },
                    ..Default::default()
                },
                sub,
            )
            .collect::<Vec<_>>()
        };
        let flat = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
        assert!(of(flat, [1024, 1024, 1], 10, 51, 1, WHOLE).is_empty(), "a long chain of small mips");
        assert_eq!(of(flat, [2048, 2048, 1], 12, 42, 1, WHOLE).len(), 12);
        let v = of(flat, [1024, 4096, 1], 3, 54, 1, WHOLE);
        // SAFETY: the member the view's dimension names.
        let mips = v.iter().map(|v| unsafe { v.Anonymous.Texture2D.MipSlice }).collect::<Vec<_>>();
        assert_eq!((mips, v[0].ViewDimension), (vec![0, 1, 2], D3D12_UAV_DIMENSION_TEXTURE2D));
        let v = of(flat, [256, 256, 6], 4, 10, 1, [1, 2, 2, 3, 0, 1]);
        // SAFETY: as above.
        let named = v.iter().map(|v| unsafe { v.Anonymous.Texture2DArray }).map(|a| (a.MipSlice, a.FirstArraySlice, a.ArraySize));
        assert_eq!(named.collect::<Vec<_>>(), [(1, 2, 3), (2, 2, 3)]);
        let v = of(D3D12_RESOURCE_DIMENSION_TEXTURE3D, [64, 64, 64], 1, 10, 1, WHOLE);
        assert_eq!((v.len(), v[0].ViewDimension), (1, D3D12_UAV_DIMENSION_TEXTURE3D));
        assert!(of(flat, [32, 32, 1], 1, 10, 1, WHOLE).is_empty(), "small");
        assert!(of(flat, [1024, 1024, 1], 1, 9, 1, WHOLE).is_empty(), "typeless");
        assert!(of(flat, [1024, 1024, 1], 1, 10, 4, WHOLE).is_empty(), "several samples");
        assert!(of(D3D12_RESOURCE_DIMENSION_BUFFER, [1 << 20, 1, 1], 1, 10, 1, WHOLE).is_empty(), "a buffer");
    }

    /// What the count of waits wider than the title's takes for each kind.
    #[test]
    fn the_kinds_of_wider_waits_are_told_apart() {
        assert!(kinds::only_indirect(SYNC_EXECUTE_INDIRECT) && kinds::only_indirect(SYNC_EXECUTE_INDIRECT | SYNC_DRAW));
        for has in [SYNC_ALL, SYNC_ALL_SHADING, SYNC_COMPUTE_SHADING] {
            assert!(!kinds::only_indirect(SYNC_EXECUTE_INDIRECT | has));
        }
        assert!(!kinds::only_indirect(SYNC_DRAW));
        let read = |sync| Texture { sync: [SYNC_ALL, sync], ..tex(0x1000, 0, LAYOUT_RENDER_TARGET, LAYOUT_GENERIC_READ, 0) };
        let global = |sync| Global { sync: [SYNC_COPY, sync], access: [ACCESS_COMMON; 2] };
        assert!(kinds::pixel_only(&[], &[read(0x10 | SYNC_COPY)]));
        assert!(kinds::pixel_only(&[global(0x10)], &[read(0x10 | SYNC_COPY), read(0x10)]));
        assert!(!kinds::pixel_only(&[], &[read(0x10)]), "no copy added");
        assert!(!kinds::pixel_only(&[], &[read(0x10 | SYNC_COPY), read(SYNC_COMPUTE_SHADING)]));
        assert!(!kinds::pixel_only(&[global(SYNC_COPY)], &[read(0x10 | SYNC_COPY)]));
    }

    /// Zeros wait for the memory's last use where the title's entry waits
    /// for nothing; a wait the title states stays as it is.
    #[test]
    fn zeros_wait_for_what_used_the_memory_before() {
        let mut entry = tex(0x1000, 0, LAYOUT_UNDEFINED, LAYOUT_UNORDERED_ACCESS, 1);
        for (stated, waits) in [(SYNC_NONE, SYNC_ALL), (SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING)] {
            entry.sync = [stated, SYNC_COMPUTE_SHADING];
            entry.access[0] = ACCESS_NO_ACCESS;
            wait_for_the_memory(&mut entry);
            assert_eq!((entry.sync, entry.access[0]), ([waits, SYNC_COMPUTE_SHADING], ACCESS_NO_ACCESS));
        }
    }

    /// The boxes of a subresource cover each row of each slice once, none
    /// taking more than the buffer of zeros holds.
    #[test]
    fn boxes_of_zeros_cover_a_subresource_once() {
        // 3840x2160 and 160x90x128 of 8 bytes a texel, one row past a
        // buffer, slices larger than it, and a single texel.
        for (height, depth, pitch) in [(2160, 1, 30720), (90, 128, 1280), (1025, 1, 8192), (1100, 3, 8192), (1, 1, 256)] {
            let mut seen = vec![0u8; (height * depth) as usize];
            for [y, z, rows, slices] in zero_boxes(height, depth, pitch) {
                assert!(u64::from(rows) * u64::from(slices) * u64::from(pitch) <= ZERO_TEXELS);
                for z in z..z + slices {
                    for y in y..y + rows {
                        seen[(z * height + y) as usize] += 1;
                    }
                }
            }
            assert!(seen.iter().all(|&n| n == 1), "{height} rows, {depth} slices of {pitch} bytes a row");
        }
        assert_eq!(zero_boxes(2160, 1, 30720).count(), 8);
        assert_eq!(zero_boxes(90, 128, 1280).count(), 2);
    }

    /// Every texture dimension the allocator places a render target in has
    /// a view kind, so no pooled target's clear is silently skipped; a
    /// buffer is no render target.
    #[test]
    fn every_texture_dimension_has_a_render_target_view_kind() {
        use windows::Win32::Graphics::Direct3D12::*;
        assert_eq!(rtv_kind(D3D12_RESOURCE_DIMENSION_TEXTURE1D, false), Some(RtvKind::Texture1D));
        assert_eq!(rtv_kind(D3D12_RESOURCE_DIMENSION_TEXTURE1D, true), Some(RtvKind::Texture1DArray));
        assert_eq!(rtv_kind(D3D12_RESOURCE_DIMENSION_TEXTURE2D, false), Some(RtvKind::Texture2D));
        assert_eq!(rtv_kind(D3D12_RESOURCE_DIMENSION_TEXTURE2D, true), Some(RtvKind::Texture2DArray));
        assert_eq!(rtv_kind(D3D12_RESOURCE_DIMENSION_TEXTURE3D, true), Some(RtvKind::Texture3D));
        assert_eq!(rtv_kind(D3D12_RESOURCE_DIMENSION_BUFFER, false), None);
    }

    #[test]
    fn mixed_barrier_constants_match_d3d12_headers() {
        use windows::Win32::Graphics::Direct3D12::*;
        assert_eq!(SYNC_SPLIT, D3D12_BARRIER_SYNC_SPLIT.0 as u32);
        assert_eq!(ACCESS_DEPTH_STENCIL_READ, D3D12_BARRIER_ACCESS_DEPTH_STENCIL_READ.0 as u32);
        assert_eq!(ACCESS_RESOLVE_SOURCE, D3D12_BARRIER_ACCESS_RESOLVE_SOURCE.0 as u32);
        assert_eq!(ACCESS_SHADING_RATE_SOURCE, D3D12_BARRIER_ACCESS_SHADING_RATE_SOURCE.0 as u32);
        assert_eq!(BARRIER_FLAG_DISCARD, D3D12_TEXTURE_BARRIER_FLAG_DISCARD.0 as u32);
    }

    /// The title's own calls in a row, on textures that may share memory: the
    /// second waits by the first for work it does not name. In one call they
    /// would have no order, so they stay two.
    #[test]
    fn a_barrier_that_waits_through_another_stays_behind_it() {
        let of = |res: usize, sync: [u32; 2]| Texture {
            sync,
            access: [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE],
            layout: [LAYOUT_UNORDERED_ACCESS, LAYOUT_SHADER_RESOURCE],
            resource: res as *mut core::ffi::c_void,
            sub: [0, 1, 0, 1, 0, 1],
            flags: 0,
        };
        let merged = |first: [u32; 2], then: [u32; 2]| {
            let mut batch = Batch::default();
            assert!(batch.try_merge_with(&[], &[of(0x1000, first)], true));
            batch.try_merge_with(&[], &[of(0x2000, then)], true)
        };
        const PIXEL: u32 = 0x10;
        for (first, then, one) in [
            ([SYNC_COMPUTE_SHADING, PIXEL], [PIXEL, SYNC_RENDER_TARGET], false),
            ([SYNC_COMPUTE_SHADING, SYNC_ALL_SHADING], [PIXEL, SYNC_RENDER_TARGET], false),
            ([SYNC_ALL, SYNC_COPY], [SYNC_COPY, PIXEL], false),
            ([SYNC_RENDER_TARGET, SYNC_ALL], [SYNC_COMPUTE_SHADING, PIXEL], false),
            // Both wait for the same work, or the second for all, or not for
            // what the first held up.
            ([SYNC_COMPUTE_SHADING, SYNC_ALL_SHADING], [SYNC_COMPUTE_SHADING, SYNC_ALL_SHADING], true),
            ([SYNC_RENDER_TARGET, PIXEL], [SYNC_RENDER_TARGET, PIXEL], true),
            ([SYNC_COMPUTE_SHADING, PIXEL], [SYNC_ALL, PIXEL], true),
            ([SYNC_COMPUTE_SHADING, PIXEL], [SYNC_COPY, PIXEL], true),
            ([SYNC_COMPUTE_SHADING, PIXEL], [SYNC_NONE, PIXEL], true),
        ] {
            assert_eq!(merged(first, then), one, "{first:x?} then {then:x?}");
        }
    }

    #[test]
    fn batch_merges_ordered_mixed_barriers_and_compacts_contiguous_subresources() {
        let tex = |res: usize, sub: [u32; 6], access: [u32; 2]| Texture {
            sync: [SYNC_COMPUTE_SHADING, SYNC_ALL_SHADING],
            access,
            layout: [LAYOUT_RENDER_TARGET, LAYOUT_SHADER_RESOURCE],
            resource: res as *mut core::ffi::c_void,
            sub,
            flags: 0,
        };
        let a0 = tex(0x1000, [0, 1, 0, 1, 0, 1], [ACCESS_RENDER_TARGET, ACCESS_SHADER_RESOURCE]);
        let a1 = tex(0x1000, [1, 1, 0, 1, 0, 1], [ACCESS_RENDER_TARGET, ACCESS_SHADER_RESOURCE]);
        let b0 = tex(0x2000, [0, 1, 0, 1, 0, 1], [ACCESS_RENDER_TARGET, ACCESS_SHADER_RESOURCE]);
        let g = Global {
            sync: [SYNC_COMPUTE_SHADING, SYNC_ALL_SHADING],
            access: [ACCESS_SHADER_RESOURCE, ACCESS_SHADER_RESOURCE],
        };

        let mut batch = Batch::default();
        assert!(batch.try_merge_with(&[], &[a0, a1], true));
        assert!(!batch.try_merge_with(&[g], &[], false));
        assert!(batch.try_merge_with(&[g], &[b0], true));
        assert!(!batch.try_merge_with(&[g], &[], true), "cannot fold G across second T");
        assert_eq!(batch.prefix, 2);

        record_ordered(&batch.globals, &batch.textures, batch.prefix, |groups| {
            assert_eq!(groups.len(), 3);
            assert_eq!(groups[0].Type, D3D12_BARRIER_TYPE_TEXTURE);
            assert_eq!(groups[0].NumBarriers, 1);
            assert_eq!(groups[1].Type, D3D12_BARRIER_TYPE_GLOBAL);
            assert_eq!(groups[1].NumBarriers, 1);
            assert_eq!(groups[2].Type, D3D12_BARRIER_TYPE_TEXTURE);
            assert_eq!(groups[2].NumBarriers, 1);
            // SAFETY: native layout borrowed for callback.
            let compacted = unsafe { *groups[0].Anonymous.pTextureBarriers.cast::<Texture>() };
            assert_eq!(compacted.sub, [0, 2, 0, 1, 0, 1]);
        });

        let mut hazard = Batch::default();
        let tw = tex(0x1000, [0, 1, 0, 1, 0, 1], [ACCESS_SHADER_RESOURCE, ACCESS_UNORDERED_ACCESS]);
        assert!(hazard.try_merge_with(&[], &[tw], true));
        assert!(!hazard.try_merge_with(&[g], &[], true));
    }
}
