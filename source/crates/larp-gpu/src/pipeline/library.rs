//! Persistent native Windows `ID3D12PipelineLibrary1` cache (`compute.plib`
//! and `graphics.plib`), storing driver-compiled PSOs in two memory-mapped
//! files per adapter/driver/PIX identity instead of tens of thousands of
//! per-PSO `VICBLOB1` files.
//!
//! File layout (`VICPLIB1`):
//! - `[0..128]`  128-byte header:
//!   - `0..8`:   magic `b"VICPLIB1"`
//!   - `8..16`:  `d3d_blob_len: u64` (LE)
//!   - `16..32`: `d3d_blob_blake3_128: [u8; 16]`
//!   - `32..36`: `stored_count: u32` (LE)
//!   - `36..40`: `warm_count: u32` (LE)
//!   - `40..72`: `warm_stamp: [u8; 32]`
//!   - `72..88`: `index_blake3_128: [u8; 16]`
//!   - `88..128`: 40 zero reserved bytes
//! - `[128..128 + d3d_blob_len]`  128-byte aligned D3D12 serialized library blob
//!   inside a read-only `MapViewOfFile` (64 KiB aligned base).
//! - `stored_names: [[u8; 16]; stored_count]`
//! - `warm_keys: [[u8; 16]; warm_count]`

use std::collections::HashSet;
use std::io::{self, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    D3D12_ERROR_ADAPTER_NOT_FOUND, D3D12_ERROR_DRIVER_VERSION_MISMATCH, D3D12_ERROR_INVALID_REDIST,
    E_INVALIDARG, E_NOINTERFACE, ERROR_ALREADY_EXISTS,
};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter1, IDXGIFactory4,
};
use windows::core::{HRESULT, Interface, PCWSTR};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, PAGE_READONLY,
    FILE_MAP_WRITE, FlushViewOfFile, PAGE_READWRITE, UnmapViewOfFile,
};

use super::blobs::{Found, LibraryLoad};

#[cfg(test)]
#[path = "library/tests.rs"]
mod tests;

const MAGIC: &[u8; 8] = b"VICPLIB1";
const HEADER_SIZE: usize = 128;
const COMPUTE_FILE: &str = "compute.plib";
const GRAPHICS_FILE: &str = "graphics.plib";

/// `LARP_PIPELINE_LIBRARY`: `0` or `off` disables the pipeline library and
/// falls back to individual `VICBLOB1` entries.
pub(super) fn library_switch(value: Option<&str>) -> bool {
    !value
        .map(str::trim)
        .is_some_and(|v| v == "0" || v.eq_ignore_ascii_case("off"))
}

fn library_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = library_switch(std::env::var("LARP_PIPELINE_LIBRARY").ok().as_deref());
        if !on {
            tracing::info!(
                "pipeline library: off (LARP_PIPELINE_LIBRARY=0), using individual blobs"
            );
        }
        on
    })
}

/// `LARP_PIPELINE_LIBRARY_COMPACT`: `0` or `off` keeps a library file as it
/// is however many of its pipelines no run names any more ([`rebuild_due`]).
fn compact_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| library_switch(std::env::var("LARP_PIPELINE_LIBRARY_COMPACT").ok().as_deref()))
}

/// `LARP_PIPELINE_LIBRARY_REOPEN`: `0` or `off` keeps the library object a
/// run began with, and with it every pipeline stored in it since
/// ([`Domain::reopen`]).
fn reopen_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| library_switch(std::env::var("LARP_PIPELINE_LIBRARY_REOPEN").ok().as_deref()))
}

/// A library file of fewer pipelines than this is never rebuilt.
#[cfg(not(test))]
const COMPACT_MIN: usize = 4096;
#[cfg(test)]
const COMPACT_MIN: usize = 16;
/// Pipelines no run names allowed past twice the named ones before a rebuild.
#[cfg(not(test))]
const COMPACT_SLACK: usize = 2048;
#[cfg(test)]
const COMPACT_SLACK: usize = 4;
/// Stored pipelines after which a flush opens the library again.
#[cfg(not(test))]
const REOPEN_MIN: u64 = 1024;
#[cfg(test)]
const REOPEN_MIN: u64 = 8;
/// Stored pipelines after which a flush is asked for while many are made.
#[cfg(not(test))]
const REOPEN_EVERY: u64 = 16384;
#[cfg(test)]
const REOPEN_EVERY: u64 = u64::MAX;
/// No flush is asked for while many are made past this file size: each one
/// writes the whole library.
const BULK_FLUSH_MAX_FILE: u64 = 2 << 30;

/// Whether a library file holds so many pipelines no run names any more
/// that it is built again from the named ones: `stored` in the file against
/// the `named` ones of the last whole warm-up. A D3D12 pipeline library has
/// no call that removes a pipeline and `StorePipeline` does not overwrite
/// (Microsoft's `ID3D12PipelineLibrary` reference), so the one way to drop
/// them is a new library. Measured on 1.3.55: 524,486 stored, 87,545 named,
/// a 9.07 GB file that took 23 s to open and 16 s to write at each exit.
pub(super) fn rebuild_due(stored: usize, named: usize) -> bool {
    stored >= COMPACT_MIN && stored > named.saturating_mul(2).saturating_add(COMPACT_SLACK)
}

/// Set once the start's warm-up has named every pipeline it knows
/// ([`warm_up_over`]).
static WARM_OVER: AtomicBool = AtomicBool::new(false);

/// How many graphics pipelines the warm-up knows of are left to be made later
/// (`LARP_WARM=used`, `super::make::warm`): neither named nor made yet. They
/// count as named where a file is marked for a rebuild ([`Domain::mark_if_stale`]),
/// and a rebuild keeps its source until there are none ([`Domain::source_path`]).
static DEFERRED_LEFT: AtomicU64 = AtomicU64::new(0);

/// Stored since the library was opened, from which a flush opens it again once a
/// world can be near: that holds the gate through the write and the opening,
/// 4.5 to 4.9 s for a file of 2 GB on 23 December 2026 against 1.2 to 1.5 s for
/// the serialization alone, and no pipeline is loaded or stored meanwhile. The
/// price of leaving it is their memory, some 360 MB at 44 KB each.
const REOPEN_NEAR_WORLD: u64 = 8 * REOPEN_MIN;

/// Whether a flush opens the library again ([`Domain::reopen`]).
fn reopens(stored_since: u64, world_near: bool) -> bool {
    stored_since >= if world_near { REOPEN_NEAR_WORLD } else { REOPEN_MIN }
}

/// Opens a library file, for a second again while another program (a scanner,
/// a backup) has it to itself.
fn open_patiently(path: &Path) -> io::Result<MappedFile> {
    const SHARING_VIOLATION: i32 = 32;
    const LOCK_VIOLATION: i32 = 33;
    let mut tries = 10;
    loop {
        match MappedFile::open(path) {
            Err(e) if tries > 0 && matches!(e.raw_os_error(), Some(SHARING_VIOLATION | LOCK_VIOLATION)) => {
                tries -= 1;
                std::thread::sleep(Duration::from_millis(100));
            }
            opened => return opened,
        }
    }
}

/// Whether D3D12 refused a library for what it is (another driver, card or
/// runtime, or no library at all), and not for want of memory or the like,
/// which the next start may have.
fn refused_for_good(code: HRESULT) -> bool {
    [D3D12_ERROR_DRIVER_VERSION_MISMATCH, D3D12_ERROR_ADAPTER_NOT_FOUND, D3D12_ERROR_INVALID_REDIST, E_INVALIDARG]
        .contains(&code)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))]
pub(super) struct Header {
    pub(super) d3d_blob_len: u64,
    pub(super) d3d_blob_blake3_128: [u8; 16],
    pub(super) stored_count: u32,
    pub(super) warm_count: u32,
    pub(super) warm_stamp: [u8; 32],
    pub(super) index_blake3_128: [u8; 16],
}

pub(super) struct DecodedSlice<'a> {
    pub(super) header: Header,
    pub(super) d3d_blob: &'a [u8],
    pub(super) stored_names: Vec<[u8; 16]>,
    pub(super) warm_keys: Vec<[u8; 16]>,
}

pub(super) fn blake3_128(data: &[u8]) -> [u8; 16] {
    let mut out = [0u8; 16];
    out.copy_from_slice(&blake3::hash(data).as_bytes()[..16]);
    out
}

struct LibraryIndex {
    header: [u8; HEADER_SIZE],
    blob_len: usize,
    stored: Vec<[u8; 16]>,
    warm: Vec<[u8; 16]>,
}

impl LibraryIndex {
    fn write(&self, out: &mut (impl Write + Seek), blob: Option<&[u8]>) -> io::Result<usize> {
        out.write_all(&self.header)?;
        if let Some(blob) = blob {
            out.write_all(blob)?;
        } else {
            out.seek(SeekFrom::Start((HEADER_SIZE + self.blob_len) as u64))?;
        }
        for entry in self.stored.iter().chain(&self.warm) {
            out.write_all(entry)?;
        }
        Ok(HEADER_SIZE + self.blob_len + (self.stored.len() + self.warm.len()) * 16)
    }
}

fn library_index(
    d3d_blob: &[u8],
    stored_names: &[[u8; 16]],
    warm_keys: &[[u8; 16]],
    warm_stamp: Option<[u8; 32]>,
) -> LibraryIndex {
    let (stamp_bytes, effective_warm): ([u8; 32], &[[u8; 16]]) = match warm_stamp {
        Some(stamp) => (stamp, warm_keys),
        None => ([0u8; 32], &[]),
    };
    let mut sorted_stored = stored_names.to_vec();
    sorted_stored.sort_unstable();
    sorted_stored.dedup();
    let mut sorted_warm = effective_warm.to_vec();
    sorted_warm.sort_unstable();
    sorted_warm.dedup();

    let mut index_hasher = blake3::Hasher::new();
    for entry in &sorted_stored {
        index_hasher.update(entry);
    }
    for entry in &sorted_warm {
        index_hasher.update(entry);
    }
    let mut index_blake3_128 = [0u8; 16];
    index_blake3_128.copy_from_slice(&index_hasher.finalize().as_bytes()[..16]);

    let d3d_blob_blake3_128 = blake3_128(d3d_blob);
    let stored_count = u32::try_from(sorted_stored.len()).unwrap_or(u32::MAX);
    let warm_count = u32::try_from(sorted_warm.len()).unwrap_or(u32::MAX);

    let mut header = [0u8; HEADER_SIZE];
    header[..8].copy_from_slice(MAGIC);
    header[8..16].copy_from_slice(&(d3d_blob.len() as u64).to_le_bytes());
    header[16..32].copy_from_slice(&d3d_blob_blake3_128);
    header[32..36].copy_from_slice(&stored_count.to_le_bytes());
    header[36..40].copy_from_slice(&warm_count.to_le_bytes());
    header[40..72].copy_from_slice(&stamp_bytes);
    header[72..88].copy_from_slice(&index_blake3_128);

    LibraryIndex {
        header,
        blob_len: d3d_blob.len(),
        stored: sorted_stored,
        warm: sorted_warm,
    }
}

#[cfg(test)]
fn encode_library(
    d3d_blob: &[u8],
    stored_names: &[[u8; 16]],
    warm_keys: &[[u8; 16]],
    warm_stamp: Option<[u8; 32]>,
) -> Vec<u8> {
    let mut encoded = io::Cursor::new(Vec::new());
    library_index(d3d_blob, stored_names, warm_keys, warm_stamp)
        .write(&mut encoded, Some(d3d_blob)).unwrap();
    encoded.into_inner()
}

/// Above this size, always stream `ID3D12PipelineLibrary::Serialize` straight
/// into a file-backed `MapViewOfFile` instead of allocating a duplicate multi-GB
/// RAM buffer in Windows commit charge (e.g. a 5+ GB `graphics.plib`).
const MAX_RAM_SERIALIZE: usize = 512 * 1024 * 1024;

/// Keep commit available for the runtime and the driver's own serialization work.
fn reserve_serialization(size: usize, headroom: Option<u64>) -> std::io::Result<Vec<u8>> {
    const RESERVE: u64 = 256 * 1024 * 1024;
    if size > MAX_RAM_SERIALIZE {
        return Err(std::io::Error::other("blob exceeds in-memory serialization cap"));
    }
    if size != 0 && headroom.is_some_and(|free| (size as u64).saturating_add(RESERVE) > free) {
        return Err(std::io::Error::other("insufficient system commit"));
    }

    let mut buffer = Vec::new();
    buffer.try_reserve_exact(size).map_err(std::io::Error::other)?;
    buffer.resize(size, 0);
    Ok(buffer)
}

pub(super) fn decode_library(bytes: &[u8]) -> Result<DecodedSlice<'_>, &'static str> {
    if bytes.len() < HEADER_SIZE {
        return Err("file shorter than 128-byte header");
    }
    if &bytes[..8] != MAGIC {
        return Err("magic mismatch");
    }
    let d3d_blob_len = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
    let mut d3d_blob_blake3_128 = [0u8; 16];
    d3d_blob_blake3_128.copy_from_slice(&bytes[16..32]);
    let stored_count = u32::from_le_bytes(bytes[32..36].try_into().unwrap());
    let warm_count = u32::from_le_bytes(bytes[36..40].try_into().unwrap());
    let mut warm_stamp = [0u8; 32];
    warm_stamp.copy_from_slice(&bytes[40..72]);
    let mut index_blake3_128 = [0u8; 16];
    index_blake3_128.copy_from_slice(&bytes[72..88]);
    if bytes[88..128].iter().any(|&b| b != 0) {
        return Err("non-zero reserved header bytes");
    }

    let d3d_len_usize =
        usize::try_from(d3d_blob_len).map_err(|_| "d3d_blob_len exceeds address space")?;
    let d3d_end = HEADER_SIZE
        .checked_add(d3d_len_usize)
        .ok_or("d3d_blob_len overflow")?;
    let stored_bytes = (stored_count as usize)
        .checked_mul(16)
        .ok_or("stored_count overflow")?;
    let warm_bytes = (warm_count as usize)
        .checked_mul(16)
        .ok_or("warm_count overflow")?;
    let stored_end = d3d_end
        .checked_add(stored_bytes)
        .ok_or("stored_names offset overflow")?;
    let total_len = stored_end
        .checked_add(warm_bytes)
        .ok_or("warm_keys offset overflow")?;

    if bytes.len() < total_len {
        return Err("truncated pipeline library payload");
    }
    if bytes.len() != total_len {
        return Err("unexpected trailing bytes in pipeline library");
    }

    let d3d_blob = &bytes[HEADER_SIZE..d3d_end];
    if blake3_128(d3d_blob) != d3d_blob_blake3_128 {
        return Err("d3d_blob BLAKE3-128 checksum mismatch");
    }
    let index_slice = &bytes[d3d_end..total_len];
    if blake3_128(index_slice) != index_blake3_128 {
        return Err("index BLAKE3-128 checksum mismatch");
    }

    let mut stored_names = Vec::with_capacity(stored_count as usize);
    for chunk in bytes[d3d_end..stored_end].chunks_exact(16) {
        let mut entry = [0u8; 16];
        entry.copy_from_slice(chunk);
        stored_names.push(entry);
    }
    let mut warm_keys = Vec::with_capacity(warm_count as usize);
    for chunk in bytes[stored_end..total_len].chunks_exact(16) {
        let mut entry = [0u8; 16];
        entry.copy_from_slice(chunk);
        warm_keys.push(entry);
    }

    Ok(DecodedSlice {
        header: Header {
            d3d_blob_len,
            d3d_blob_blake3_128,
            stored_count,
            warm_count,
            warm_stamp,
            index_blake3_128,
        },
        d3d_blob,
        stored_names,
        warm_keys,
    })
}

/// Host capability bits included in `warm_stamp`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct HostStamp {
    pub(super) mesh_shaders: bool,
    pub(super) depth_bounds: bool,
    pub(super) is_amd: bool,
}

impl HostStamp {
    fn from_global_or_device(device: Option<&ID3D12Device>) -> Option<Self> {
        if let Some(host) = crate::host::host() {
            return Some(Self {
                mesh_shaders: host.mesh_shaders(),
                depth_bounds: host.depth_bounds(),
                is_amd: host.is_amd(),
            });
        }
        let device = device?;
        Some(Self::from_device(device))
    }

    fn from_device(device: &ID3D12Device) -> Self {
        let mut options7 = D3D12_FEATURE_DATA_D3D12_OPTIONS7::default();
        let mut model = D3D12_FEATURE_DATA_SHADER_MODEL {
            HighestShaderModel: D3D_SHADER_MODEL_6_6,
        };
        let mut options2 = D3D12_FEATURE_DATA_D3D12_OPTIONS2::default();
        // SAFETY: each feature query fills its own output struct of the exact size.
        let (mesh_ok, bounds_ok) = unsafe {
            let m = device
                .CheckFeatureSupport(
                    D3D12_FEATURE_D3D12_OPTIONS7,
                    (&raw mut options7).cast(),
                    size_of_val(&options7) as u32,
                )
                .is_ok()
                && device
                    .CheckFeatureSupport(
                        D3D12_FEATURE_SHADER_MODEL,
                        (&raw mut model).cast(),
                        size_of_val(&model) as u32,
                    )
                    .is_ok();
            let b = device
                .CheckFeatureSupport(
                    D3D12_FEATURE_D3D12_OPTIONS2,
                    (&raw mut options2).cast(),
                    size_of_val(&options2) as u32,
                )
                .is_ok();
            (m, b)
        };
        let mesh_shaders = mesh_ok
            && options7.MeshShaderTier != D3D12_MESH_SHADER_TIER_NOT_SUPPORTED
            && model.HighestShaderModel.0 >= D3D_SHADER_MODEL_6_6.0;
        let depth_bounds = bounds_ok && options2.DepthBoundsTestSupported.as_bool();
        // SAFETY: queries DXGI adapter vendor ID from the device's own LUID.
        let is_amd = unsafe {
            CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0))
                .and_then(|f| f.EnumAdapterByLuid::<IDXGIAdapter1>(device.GetAdapterLuid()))
                .and_then(|a| a.GetDesc1())
                .is_ok_and(|d| d.VendorId == 0x1002)
        };
        Self {
            mesh_shaders,
            depth_bounds,
            is_amd,
        }
    }
}

fn normalize_shader_list(value: &str) -> Vec<String> {
    let mut items: Vec<String> = value
        .split(',')
        .map(|h| h.trim().to_ascii_lowercase())
        .filter(|h| h.len() == 16 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        .collect();
    items.sort();
    items.dedup();
    items
}

pub(super) fn compute_warm_stamp(
    translator: Option<[u8; 32]>,
    replace_fingerprint: [u8; 32],
    host: HostStamp,
    leave_out: &str,
    amd_glass_prepass: bool,
    skip_pipelines: &str,
) -> Option<[u8; 32]> {
    let translator = translator?;
    let mut h = blake3::Hasher::new();
    h.update(b"VICPLIB1-WARM-STAMP-v1");
    h.update(&translator);
    h.update(&replace_fingerprint);
    h.update(&[
        u8::from(host.mesh_shaders),
        u8::from(host.depth_bounds),
        u8::from(host.is_amd),
        u8::from(amd_glass_prepass),
    ]);
    for list in [normalize_shader_list(leave_out), normalize_shader_list(skip_pipelines)] {
        h.update(&(list.len() as u64).to_le_bytes());
        for item in list {
            h.update(&(item.len() as u64).to_le_bytes());
            h.update(item.as_bytes());
        }
    }
    Some(*h.finalize().as_bytes())
}

/// What the layer itself reads that gives pipelines blobs of other names, and whether it is
/// away from its default now. Without it in the stamp, a start that turns `LARP_TRIM_OUTPUTS` on
/// passed over the warm ones as made (80,707 on 24 December 2026) and they were made in play.
const NAMED_BY: [(&str, fn() -> bool); 4] = [
    ("LARP_TRIM_OUTPUTS", super::host::trim_outputs),
    ("LARP_ROOT_STATIC_CBV", || !super::host::root_static_cbv_enabled()),
    ("LARP_ROOT_DENY_FLAGS", || !super::host::root_deny_flags_enabled()),
    // No switch: this start had a static sampler refused, and names every blob with one for
    // itself. The keys of earlier starts are of other names then.
    ("this run's sampler places", super::samplers::all_run_own),
];

/// `translator` with `name` in it if that is `changed` from its default; a default leaves the
/// stamp as it was.
pub(super) fn stamp_with(name: &str, translator: [u8; 32], changed: bool) -> [u8; 32] {
    if !changed {
        return translator;
    }
    let mut h = blake3::Hasher::new();
    h.update(name.as_bytes());
    h.update(&translator);
    *h.finalize().as_bytes()
}

/// The layer's own sources a blob's name follows from; `super::blobs::name` itself is not among
/// them (change `VICPLIB1-WARM-STAMP-v1` with it).
fn naming_sources() -> impl Iterator<Item = &'static str> {
    [
        include_str!("host.rs"),
        include_str!("make.rs"),
        include_str!("samplers.rs"),
        include_str!("../shader_replace.rs"),
    ]
    .into_iter()
    // The rectangles' geometry stage: made by the translator's crate, outside its translations.
    .chain(larp_shader::aux_sources().iter().filter(|(name, _)| *name == "emit/rect.rs").map(|(_, source)| *source))
}

fn current_warm_stamp(device: Option<&ID3D12Device>) -> Option<[u8; 32]> {
    let host = HostStamp::from_global_or_device(device)?;
    static PIPELINES: OnceLock<[u8; 32]> = OnceLock::new();
    let translator = PIPELINES.get_or_init(|| {
        let mut hash = blake3::Hasher::new();
        hash.update(&super::pack::translator_stamp());
        for source in naming_sources() {
            super::pack::hash_source(&mut hash, source);
        }
        *hash.finalize().as_bytes()
    });
    let translator = NAMED_BY.iter().fold(*translator, |stamp, (name, changed)| stamp_with(name, stamp, changed()));
    let replace = crate::shader_replace::fingerprint();
    let leave_out = std::env::var("LARP_LEAVE_OUT").unwrap_or_default();
    let amd_glass_prepass =
        std::env::var_os("LARP_AMD_GLASS_PREPASS").is_some_and(|v| v == "1");
    let skip_pipelines = std::env::var("LARP_SKIP_PIPELINES").unwrap_or_default();
    compute_warm_stamp(
        Some(translator),
        replace,
        host,
        &leave_out,
        amd_glass_prepass,
        &skip_pipelines,
    )
}

/// Read-only memory-mapped view of a `.plib` file, kept alive for the lifetime
/// of the `ID3D12PipelineLibrary` created from its `d3d_blob` slice.
struct MappedFile {
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    len: usize,
    mapping: HANDLE,
    _file: std::fs::File,
}

// SAFETY: opened with PAGE_READONLY and FILE_MAP_READ; immutable until Drop.
unsafe impl Send for MappedFile {}
// SAFETY: as above.
unsafe impl Sync for MappedFile {}

impl Drop for MappedFile {
    fn drop(&mut self) {
        // SAFETY: `view` and `mapping` were created together in `MappedFile::open`.
        unsafe {
            let _ = UnmapViewOfFile(self.view);
            let _ = CloseHandle(self.mapping);
        }
    }
}

impl MappedFile {
    fn open(path: &Path) -> std::io::Result<Self> {
        use std::os::windows::fs::OpenOptionsExt;
        use std::os::windows::io::AsRawHandle;

        // FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE
        const SHARE_ALL: u32 = 0x1 | 0x2 | 0x4;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(SHARE_ALL)
            .open(path)?;
        let len_u64 = file.metadata()?.len();
        if len_u64 < HEADER_SIZE as u64 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "pipeline library file shorter than 128-byte header",
            ));
        }
        let len = usize::try_from(len_u64).map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "pipeline library exceeds address space",
            )
        })?;
        // SAFETY: `file` is open for reading; null security/name creates an anonymous mapping.
        let mapping = unsafe {
            CreateFileMappingW(
                file.as_raw_handle(),
                std::ptr::null(),
                PAGE_READONLY,
                0,
                0,
                std::ptr::null(),
            )
        };
        if mapping.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: offset 0 maps the full file (64 KiB aligned base, so offset 128 is 128-byte aligned).
        let view = unsafe { MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 0) };
        if view.Value.is_null() {
            let err = std::io::Error::last_os_error();
            // SAFETY: `mapping` was created above and has no view.
            unsafe {
                let _ = CloseHandle(mapping);
            }
            return Err(err);
        }
        Ok(Self {
            view,
            len,
            mapping,
            _file: file,
        })
    }

    fn as_slice(&self) -> &[u8] {
        // SAFETY: `view.Value` is mapped read-only for `len` bytes and outlives `&self`.
        unsafe { std::slice::from_raw_parts(self.view.Value.cast::<u8>(), self.len) }
    }
}

/// A writable view of a fresh temporary file, backed by disk instead of
/// Windows page-file commit. The header is left for the regular writer.
struct WritableBlob {
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    len: usize,
}

impl WritableBlob {
    fn new(file: &std::fs::File, bytes: usize) -> io::Result<Self> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ALLOCATION_INFO, FileAllocationInfo, SetFileInformationByHandle,
        };

        let len = HEADER_SIZE.checked_add(bytes)
            .filter(|&len| len <= isize::MAX as usize)
            .ok_or_else(|| io::Error::other("pipeline library exceeds address space"))?;
        // Reserve the disk blocks before the driver faults pages into memory.
        let allocation = FILE_ALLOCATION_INFO { AllocationSize: len as i64 };
        // SAFETY: the temporary file handle and the allocation record are live.
        if unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle(), FileAllocationInfo, (&raw const allocation).cast(),
                size_of::<FILE_ALLOCATION_INFO>() as u32,
            )
        } == 0 {
            return Err(io::Error::last_os_error());
        }
        file.set_len(len as u64)?;
        // SAFETY: the temporary file is open for reading and writing and sized
        // for the entire view. The mapping is unnamed and private to this writer.
        let view = unsafe {
            let mapping = CreateFileMappingW(
                file.as_raw_handle(), std::ptr::null(), PAGE_READWRITE, 0, 0, std::ptr::null(),
            );
            if mapping.is_null() {
                return Err(io::Error::last_os_error());
            }
            let view = MapViewOfFile(mapping, FILE_MAP_WRITE, 0, 0, len);
            let error = view.Value.is_null().then(io::Error::last_os_error);
            let _ = CloseHandle(mapping);
            if let Some(error) = error {
                return Err(error);
            }
            view
        };
        Ok(Self { view, len })
    }

    fn bytes_mut(&mut self) -> &mut [u8] {
        // SAFETY: the view is writable and exclusive to this object, with a
        // committed file-backed span of len bytes and an aligned blob offset.
        unsafe { &mut std::slice::from_raw_parts_mut(self.view.Value.cast::<u8>(), self.len)[HEADER_SIZE..] }
    }

    fn flush(&self) -> io::Result<()> {
        // SAFETY: the view covers len bytes and remains live during the flush.
        if unsafe { FlushViewOfFile(self.view.Value, self.len) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl Drop for WritableBlob {
    fn drop(&mut self) {
        // SAFETY: this object owns the view returned by MapViewOfFile.
        unsafe { let _ = UnmapViewOfFile(self.view); }
    }
}

enum Serialization {
    Memory(Vec<u8>),
    File(WritableBlob),
}

impl Serialization {
    fn bytes_mut(&mut self) -> &mut [u8] {
        match self {
            Self::Memory(bytes) => bytes,
            Self::File(mapped) => mapped.bytes_mut(),
        }
    }
}

struct LoadedMapping {
    mapping: MappedFile,
    d3d_end: usize,
    /// The file is a rebuild's source, not the run's library ([`rebuild_due`]).
    rebuild: bool,
    /// The source of a rebuild an earlier run began and did not end
    /// ([`Domain::source_path`]); this file is the library so far.
    source: Option<Box<LoadedMapping>>,
}

impl LoadedMapping {
    fn d3d_blob(&self) -> &[u8] {
        &self.mapping.as_slice()[HEADER_SIZE..self.d3d_end]
    }
}

enum PrewarmState {
    Unloaded,
    NoFile,
    NeedsRebuild,
    /// There is a file and it cannot be read now: the run goes without a
    /// library (each pipeline by its own file) and leaves it to the next one.
    Unreadable,
    Mapped(LoadedMapping),
}

struct LiveLibrary {
    lib1: Option<ID3D12PipelineLibrary1>,
    lib: ID3D12PipelineLibrary,
    /// The library's device: a flush opens the library again from the file
    /// it wrote ([`Domain::reopen`]).
    device1: ID3D12Device1,
    // Declared last so `lib1` and `lib` are released BEFORE `_mapping` unmaps.
    _mapping: Option<MappedFile>,
}

// SAFETY: D3D12 pipeline libraries are free-threaded; serialization is gated by
// `Domain::serialize_gate`.
unsafe impl Send for LiveLibrary {}
// SAFETY: as above.
unsafe impl Sync for LiveLibrary {}

pub(super) struct Domain {
    kind_name: &'static str,
    file_name: &'static str,
    dir: Option<PathBuf>,
    is_graphics: bool,
    fixed_warm_stamp: Option<Option<[u8; 32]>>,
    cached_warm_stamp: OnceLock<Option<[u8; 32]>>,
    serialize_gate: RwLock<()>,
    stripes: [Mutex<()>; 256],
    stored_names: RwLock<HashSet<[u8; 16]>>,
    warm_keys: RwLock<HashSet<[u8; 16]>>,
    has_warm_keys: AtomicBool,
    dirty: AtomicBool,
    prewarm: Mutex<PrewarmState>,
    /// The run's library. Replaced under `serialize_gate` held for writing
    /// ([`Domain::reopen`]); read with the gate held ([`Domain::live`]).
    live: RwLock<Option<Arc<LiveLibrary>>>,
    opened: OnceLock<()>,
    /// A rebuild's source: the library of the file found, read only. Its
    /// pipelines move into `live` as the run names them, and what no one
    /// named is left behind when `live` is written ([`rebuild_due`]).
    source: RwLock<Option<Arc<LiveLibrary>>>,
    source_names: RwLock<HashSet<[u8; 16]>>,
    rebuilding: AtomicBool,
    /// The rebuild's source is still the library's own file, which no flush
    /// has replaced.
    source_in_place: AtomicBool,
    /// The stored pipelines this run named (not kept during a rebuild,
    /// where `stored_names` is that set).
    touched: Mutex<HashSet<[u8; 16]>>,
    /// Pipelines stored since `live` was made or last opened again.
    stored_since_open: AtomicU64,
    /// The bytes of the file `live` is mapped from (0: none).
    mapped_len: AtomicU64,
    write_lock: Mutex<()>,
    write_seq: AtomicU64,
    pending_deletes: Mutex<Vec<PathBuf>>,
}

impl Drop for Domain {
    fn drop(&mut self) {
        // Drop live COM objects and their file mapping before removing `.old` files.
        *self.live.get_mut().unwrap_or_else(|e| e.into_inner()) = None;
        *self.source.get_mut().unwrap_or_else(|e| e.into_inner()) = None;
        *self.prewarm.get_mut().unwrap_or_else(|e| e.into_inner()) = PrewarmState::Unloaded;
        let deletes = std::mem::take(
            self.pending_deletes
                .get_mut()
                .unwrap_or_else(|e| e.into_inner()),
        );
        for path in deletes {
            let _ = std::fs::remove_file(path);
        }
    }
}

impl Domain {
    fn new(
        kind_name: &'static str,
        file_name: &'static str,
        dir: Option<PathBuf>,
        is_graphics: bool,
        fixed_warm_stamp: Option<Option<[u8; 32]>>,
    ) -> Self {
        Self {
            kind_name,
            file_name,
            dir,
            is_graphics,
            fixed_warm_stamp,
            cached_warm_stamp: OnceLock::new(),
            serialize_gate: RwLock::new(()),
            stripes: [const { Mutex::new(()) }; 256],
            stored_names: RwLock::new(HashSet::new()),
            warm_keys: RwLock::new(HashSet::new()),
            has_warm_keys: AtomicBool::new(false),
            dirty: AtomicBool::new(false),
            prewarm: Mutex::new(PrewarmState::Unloaded),
            live: RwLock::new(None),
            opened: OnceLock::new(),
            source: RwLock::new(None),
            source_names: RwLock::new(HashSet::new()),
            rebuilding: AtomicBool::new(false),
            source_in_place: AtomicBool::new(false),
            touched: Mutex::new(HashSet::new()),
            stored_since_open: AtomicU64::new(0),
            mapped_len: AtomicU64::new(0),
            write_lock: Mutex::new(()),
            write_seq: AtomicU64::new(0),
            pending_deletes: Mutex::new(Vec::new()),
        }
    }

    fn effective_warm_stamp(&self, device: Option<&ID3D12Device>) -> Option<[u8; 32]> {
        if let Some(fixed) = self.fixed_warm_stamp {
            return fixed;
        }
        if let Some(&cached) = self.cached_warm_stamp.get() {
            return cached;
        }
        let stamp = current_warm_stamp(device);
        if crate::host::host().is_some() || device.is_some() {
            return *self.cached_warm_stamp.get_or_init(|| stamp);
        }
        stamp
    }

    fn load_file_into_prewarm(
        &self,
        prewarm: &mut PrewarmState,
        device: Option<&ID3D12Device>,
    ) {
        if !matches!(prewarm, PrewarmState::Unloaded) {
            return;
        }
        let Some(dir) = &self.dir else {
            *prewarm = PrewarmState::NoFile;
            return;
        };
        cleanup_stale_temps(dir, self.file_name);
        let path = dir.join(self.file_name);
        let source_path = self.source_path(dir);
        if source_path.exists() {
            if !path.exists() {
                // A run ended between the two renames of a rebuild's first flush.
                let _ = std::fs::rename(&source_path, &path);
            } else if !self.marker(dir).exists() {
                // The rebuild it was kept for is whole.
                let _ = std::fs::remove_file(&source_path);
            }
        }
        // A rebuild's library so far that is damaged: its source still has what
        // it was made from.
        let put_source_back = || {
            source_path.exists()
                && std::fs::remove_file(&path).is_ok()
                && std::fs::rename(&source_path, &path).is_ok()
        };
        let mapping = match open_patiently(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                *prewarm = PrewarmState::NoFile;
                return;
            }
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                tracing::warn!(
                    domain = self.kind_name,
                    path = %path.display(),
                    error = %e,
                    "pipeline library: failed to map existing file, rebuilding"
                );
                if put_source_back() {
                    self.load_file_into_prewarm(prewarm, device);
                    return;
                }
                *prewarm = PrewarmState::NeedsRebuild;
                return;
            }
            Err(e) => {
                tracing::warn!(
                    domain = self.kind_name,
                    path = %path.display(),
                    error = %e,
                    "pipeline library: the file cannot be opened now; this run goes without it and leaves it as it is"
                );
                *prewarm = PrewarmState::Unreadable;
                return;
            }
        };
        let decoded = match decode_library(mapping.as_slice()) {
            Ok(d) => d,
            Err(reason) => {
                tracing::warn!(
                    domain = self.kind_name,
                    path = %path.display(),
                    reason,
                    "pipeline library: corrupt or truncated file, rebuilding"
                );
                drop(mapping);
                if put_source_back() {
                    self.load_file_into_prewarm(prewarm, device);
                    return;
                }
                *prewarm = PrewarmState::NeedsRebuild;
                return;
            }
        };
        let warm_stamp = self.effective_warm_stamp(device);
        let source = self.load_source(dir, &source_path);
        // A rebuild is asked for by the last run's mark alone
        // ([`Domain::mark_if_stale`]). The file's own counts do not tell: its
        // warm keys are those of the pipelines the last run named, which with
        // `LARP_WARM=used` can be the drawn ones only (some 6,800 of 90,000 after
        // a change of the stamp), and a rebuild from them loses the rest. None
        // begins beside a source that could not be opened this time: it would
        // take its place.
        let rebuild = source.is_none()
            && !source_path.exists()
            && compact_on()
            && decoded.stored_names.len() >= COMPACT_MIN
            && self.marker(dir).exists();
        self.rebuilding.store(rebuild || source.is_some(), Ordering::Release);
        self.source_in_place.store(rebuild, Ordering::Release);
        {
            // During a rebuild the file's names are the source's: the run's
            // own library starts empty. (One that goes on has both files, and
            // the source's names from [`Domain::load_source`].)
            let mut names = if rebuild { &self.source_names } else { &self.stored_names }
                .write()
                .unwrap_or_else(|e| e.into_inner());
            names.clear();
            names.extend(decoded.stored_names.iter().copied());
        }
        if rebuild {
            self.stored_names.write().unwrap_or_else(|e| e.into_inner()).clear();
            tracing::info!(
                domain = self.kind_name,
                stored = decoded.stored_names.len(),
                named_last = decoded.warm_keys.len(),
                bytes = mapping.len,
                "pipeline library: rebuilding from the pipelines this run names; the rest are left behind (LARP_PIPELINE_LIBRARY_COMPACT=0 keeps the file as it is)"
            );
        }
        if self.is_graphics {
            let mut warm = self.warm_keys.write().unwrap_or_else(|e| e.into_inner());
            warm.clear();
            if let Some(expected_stamp) = warm_stamp {
                // A rebuild's warm-up must name every pipeline, so none counts
                // as warm on disk.
                if rebuild {
                } else if decoded.header.warm_stamp == expected_stamp {
                    warm.extend(decoded.warm_keys.iter().copied());
                } else if !decoded.warm_keys.is_empty() {
                    tracing::info!(
                        domain = self.kind_name,
                        stored = decoded.stored_names.len(),
                        cleared_warm = decoded.warm_keys.len(),
                        "pipeline library: warm_stamp changed, clearing warm_keys while keeping stored_names"
                    );
                }
            }
            self.has_warm_keys
                .store(!warm.is_empty(), Ordering::Release);
        }
        let d3d_end = HEADER_SIZE + decoded.d3d_blob.len();
        *prewarm = PrewarmState::Mapped(LoadedMapping { mapping, d3d_end, rebuild, source: source.map(Box::new) });
    }

    /// The source of a rebuild that an earlier run began and left with
    /// pipelines not moved yet: mapped, and its names taken.
    fn load_source(&self, dir: &Path, path: &Path) -> Option<LoadedMapping> {
        self.source_names.write().unwrap_or_else(|e| e.into_inner()).clear();
        if !path.exists() || !self.marker(dir).exists() {
            return None;
        }
        let opened = open_patiently(path);
        if let Err(error) = &opened
            && error.kind() != io::ErrorKind::InvalidData
        {
            tracing::warn!(domain = self.kind_name, %error,
                "pipeline library: a rebuild's old file cannot be opened now; it stays for the next start");
            return None;
        }
        let read = || -> Result<(LoadedMapping, usize), String> {
            let mapping = opened.map_err(|e| e.to_string())?;
            let decoded = decode_library(mapping.as_slice())?;
            let d3d_end = HEADER_SIZE + decoded.d3d_blob.len();
            let mut names = self.source_names.write().unwrap_or_else(|e| e.into_inner());
            names.extend(decoded.stored_names.iter().copied());
            let count = names.len();
            Ok((LoadedMapping { mapping, d3d_end, rebuild: true, source: None }, count))
        };
        match read() {
            Ok((source, stored)) => {
                tracing::info!(
                    domain = self.kind_name, stored, bytes = source.mapping.len,
                    "pipeline library: the rebuild of an earlier run goes on; its old file is read until every pipeline left for later has moved"
                );
                Some(source)
            }
            Err(error) => {
                tracing::warn!(domain = self.kind_name, %error, "pipeline library: a rebuild's old file is not readable, going on without it");
                self.drop_source_file(dir);
                None
            }
        }
    }

    /// Where a rebuild's source is kept once the library has taken its
    /// place with pipelines still to move ([`DEFERRED_LEFT`]). Read again at
    /// the next start while the mark is there, deleted without it.
    fn source_path(&self, dir: &Path) -> PathBuf {
        dir.join(format!("{}.source", self.file_name))
    }

    /// The rebuild is whole, or its source of no use: the mark goes first, so
    /// that a run that ends in between finds a source without one.
    fn drop_source_file(&self, dir: &Path) {
        let _ = std::fs::remove_file(self.marker(dir));
        let path = self.source_path(dir);
        if path.exists() && std::fs::remove_file(&path).is_err() {
            let mut pending = self.pending_deletes.lock().unwrap_or_else(|e| e.into_inner());
            if !pending.contains(&path) {
                pending.push(path);
            }
        }
    }

    /// How many graphics pipelines the warm-up knows of are still to be made
    /// ([`DEFERRED_LEFT`]). Compute is never left for later.
    fn deferred_left(&self) -> usize {
        if self.is_graphics { usize::try_from(DEFERRED_LEFT.load(Ordering::SeqCst)).unwrap_or(usize::MAX) } else { 0 }
    }

    /// Whether this run rebuilds the file and has not named every pipeline yet,
    /// so that the rebuild's source may still have some no one else has.
    fn rebuild_unfinished(&self) -> bool {
        self.rebuilding.load(Ordering::Acquire) && (!WARM_OVER.load(Ordering::Acquire) || self.deferred_left() != 0)
    }

    /// The warm-up is over, or those left for later are all made: ends a
    /// rebuild with none left (also one that went on and had nothing more to
    /// move, which no flush would write), or marks the file for one.
    fn all_named(&self) {
        if !self.rebuilding.load(Ordering::Acquire) {
            self.mark_if_stale();
        } else if self.deferred_left() == 0 {
            self.dirty.store(true, Ordering::Release);
        }
    }

    /// The file whose presence asks the next run for a rebuild.
    fn marker(&self, dir: &Path) -> PathBuf {
        dir.join(format!("{}.compact", self.file_name))
    }

    /// The run's library. Callers hold `serialize_gate`, so that the one
    /// they have is the one a flush serializes or replaces.
    fn live(&self) -> Option<Arc<LiveLibrary>> {
        self.live.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn source(&self) -> Option<Arc<LiveLibrary>> {
        self.source.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn in_source(&self, name_id: &[u8; 16]) -> bool {
        self.rebuilding.load(Ordering::Acquire)
            && self.source_names.read().unwrap_or_else(|e| e.into_inner()).contains(name_id)
    }

    /// A stored pipeline this run named: what the next rebuild keeps.
    fn note_touched(&self, name_id: &[u8; 16]) {
        if !self.rebuilding.load(Ordering::Acquire) {
            self.touched.lock().unwrap_or_else(|e| e.into_inner()).insert(*name_id);
        }
    }

    /// Once the warm-up has named every pipeline it knows: when the file
    /// holds far more than those, the next run rebuilds it. Those left for
    /// later count as named (not named yet is not named by no one), and the
    /// rebuild keeps its source until they are, so none is lost by it.
    fn mark_if_stale(&self) {
        let Some(dir) = &self.dir else { return };
        if !compact_on()
            || self.rebuilding.load(Ordering::Acquire)
            || self.opened.get().is_none()
            || self.marker(dir).exists()
        {
            return;
        }
        let stored = self.stored_names.read().unwrap_or_else(|e| e.into_inner()).len();
        // A graphics pipeline warm on disk is passed over before the library
        // is asked (`blobs::warm_graphics_on_disk`), so the warm keys count
        // the named ones there.
        let named = self
            .touched
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
            .max(self.warm_keys.read().unwrap_or_else(|e| e.into_inner()).len());
        let left_for_later = self.deferred_left();
        if !rebuild_due(stored, named.saturating_add(left_for_later)) {
            return;
        }
        match std::fs::write(self.marker(dir), b"") {
            Ok(()) => tracing::info!(
                domain = self.kind_name, stored, named, left_for_later,
                "pipeline library: far more pipelines stored than this run knows of; the next start rebuilds the file from the named ones"
            ),
            Err(error) => tracing::warn!(domain = self.kind_name, %error,
                "pipeline library: the rebuild mark was not written"),
        }
    }

    fn is_warm_key(&self, key: &[u8; 16]) -> bool {
        if !self.is_graphics || self.dir.is_none() {
            return false;
        }
        if self.opened.get().is_none() {
            if self.fixed_warm_stamp.is_none()
                && let Some(host) = crate::host::host_if_initialized()
            {
                // Opened before a key is answered for: D3D12 may refuse the file
                // (another runtime), and what was passed over by then would be
                // made in play. One thread opens, the others wait for it.
                self.open(&host.device);
            } else {
                let mut prewarm = self.prewarm.lock().unwrap_or_else(|e| e.into_inner());
                self.load_file_into_prewarm(&mut prewarm, None);
            }
        }
        if !self.has_warm_keys.load(Ordering::Acquire) {
            return false;
        }
        self.warm_keys
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains(key)
    }

    /// Makes the run's library once; whether there is one.
    fn open(&self, device: &ID3D12Device) -> bool {
        if self.dir.is_none() {
            return false;
        }
        self.opened.get_or_init(|| {
            let (live, source) = self.open_first(device);
            self.mapped_len.store(
                live.as_ref().and_then(|l| l._mapping.as_ref()).map_or(0, |m| m.len as u64),
                Ordering::Relaxed,
            );
            *self.source.write().unwrap_or_else(|e| e.into_inner()) = source.map(Arc::new);
            *self.live.write().unwrap_or_else(|e| e.into_inner()) = live.map(Arc::new);
        });
        self.live.read().unwrap_or_else(|e| e.into_inner()).is_some()
    }

    /// The run's library and, for a rebuild, its source.
    fn open_first(&self, device: &ID3D12Device) -> (Option<LiveLibrary>, Option<LiveLibrary>) {
        let device1 = match device.cast::<ID3D12Device1>() {
            Ok(d) => d,
            Err(e) => {
                tracing::warn!(
                    domain = self.kind_name,
                    error = %e,
                    "pipeline library: ID3D12Device1 unavailable, falling back to blobs"
                );
                return (None, None);
            }
        };
        let prewarm_state = {
            let mut prewarm = self.prewarm.lock().unwrap_or_else(|e| e.into_inner());
            self.load_file_into_prewarm(&mut prewarm, Some(device));
            std::mem::replace(&mut *prewarm, PrewarmState::NoFile)
        };
        match prewarm_state {
            PrewarmState::Mapped(mut loaded) => {
                let kept_source = loaded.source.take();
                let began = Instant::now();
                // SAFETY: the mapping outlives the library made from it.
                let res = unsafe {
                    device1.CreatePipelineLibrary::<ID3D12PipelineLibrary>(loaded.d3d_blob())
                };
                match res {
                    Ok(lib) => {
                        let lib1 = lib.cast::<ID3D12PipelineLibrary1>().ok();
                        let rebuild = loaded.rebuild;
                        let stored_count = if rebuild { &self.source_names } else { &self.stored_names }
                            .read()
                            .unwrap_or_else(|e| e.into_inner())
                            .len();
                        let warm_count = self
                            .warm_keys
                            .read()
                            .unwrap_or_else(|e| e.into_inner())
                            .len();
                        tracing::info!(
                            domain = self.kind_name,
                            stored_count,
                            warm_count,
                            has_lib1 = lib1.is_some(),
                            rebuild,
                            open_ms = began.elapsed().as_millis() as u64,
                            "pipeline library: opened"
                        );
                        let opened = LiveLibrary {
                            lib1,
                            lib,
                            device1: device1.clone(),
                            _mapping: Some(loaded.mapping),
                        };
                        if !rebuild {
                            return (Some(opened), self.open_source(&device1, kept_source));
                        }
                        match Self::create_empty(&device1, self.kind_name) {
                            Some(live) => {
                                self.dirty.store(true, Ordering::Release);
                                (Some(live), Some(opened))
                            }
                            None => {
                                // No library to rebuild into: the file as it is.
                                self.rebuilding.store(false, Ordering::Release);
                                let names = std::mem::take(
                                    &mut *self.source_names.write().unwrap_or_else(|e| e.into_inner()),
                                );
                                *self.stored_names.write().unwrap_or_else(|e| e.into_inner()) = names;
                                (Some(opened), None)
                            }
                        }
                    }
                    Err(e) if !refused_for_good(e.code()) => {
                        tracing::warn!(
                            domain = self.kind_name,
                            error = %e,
                            "pipeline library: CreatePipelineLibrary failed; this run goes without the file and leaves it as it is"
                        );
                        self.rebuilding.store(false, Ordering::Release);
                        self.source_names.write().unwrap_or_else(|e| e.into_inner()).clear();
                        self.clear_indexes();
                        (None, None)
                    }
                    Err(e) => {
                        tracing::warn!(
                            domain = self.kind_name,
                            reason = describe_open_error(e.code()),
                            error = %e,
                            "pipeline library: CreatePipelineLibrary refused blob, rebuilding clean library"
                        );
                        // Drop old mapping before creating a fresh empty library.
                        drop(loaded);
                        self.source_in_place.store(false, Ordering::Release);
                        self.clear_indexes();
                        self.dirty.store(true, Ordering::Release);
                        let source = self.open_source(&device1, kept_source);
                        if source.is_none() {
                            self.rebuilding.store(false, Ordering::Release);
                            self.source_names.write().unwrap_or_else(|e| e.into_inner()).clear();
                        }
                        (Self::create_empty(&device1, self.kind_name), source)
                    }
                }
            }
            PrewarmState::NeedsRebuild => {
                self.clear_indexes();
                self.dirty.store(true, Ordering::Release);
                (Self::create_empty(&device1, self.kind_name), None)
            }
            PrewarmState::Unreadable => (None, None),
            PrewarmState::NoFile | PrewarmState::Unloaded => {
                (Self::create_empty(&device1, self.kind_name), None)
            }
        }
    }

    /// Opens the source of a rebuild that goes on ([`Domain::load_source`]).
    fn open_source(&self, device1: &ID3D12Device1, source: Option<Box<LoadedMapping>>) -> Option<LiveLibrary> {
        let loaded = source?;
        // SAFETY: the mapping outlives the library made from it.
        match unsafe { device1.CreatePipelineLibrary::<ID3D12PipelineLibrary>(loaded.d3d_blob()) } {
            Ok(lib) => Some(LiveLibrary {
                lib1: lib.cast::<ID3D12PipelineLibrary1>().ok(),
                lib,
                device1: device1.clone(),
                _mapping: Some(loaded.mapping),
            }),
            Err(error) => {
                let for_good = refused_for_good(error.code());
                tracing::warn!(domain = self.kind_name, %error, for_good,
                    "pipeline library: a rebuild's old file was refused, going on without it (kept for the next start unless for good)");
                drop(loaded);
                self.rebuilding.store(false, Ordering::Release);
                self.source_names.write().unwrap_or_else(|e| e.into_inner()).clear();
                if for_good && let Some(dir) = &self.dir {
                    self.drop_source_file(dir);
                }
                None
            }
        }
    }

    fn create_empty(device1: &ID3D12Device1, kind_name: &'static str) -> Option<LiveLibrary> {
        // SAFETY: empty slice creates a fresh empty pipeline library.
        match unsafe { device1.CreatePipelineLibrary::<ID3D12PipelineLibrary>(&[]) } {
            Ok(lib) => {
                let lib1 = lib.cast::<ID3D12PipelineLibrary1>().ok();
                tracing::debug!(
                    domain = kind_name,
                    has_lib1 = lib1.is_some(),
                    "pipeline library: created empty"
                );
                Some(LiveLibrary {
                    lib1,
                    lib,
                    device1: device1.clone(),
                    _mapping: None,
                })
            }
            Err(e) => {
                tracing::warn!(
                    domain = kind_name,
                    error = %e,
                    "pipeline library: CreatePipelineLibrary(&[]) failed, disabling library"
                );
                None
            }
        }
    }

    fn clear_indexes(&self) {
        self.stored_names
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.warm_keys
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.has_warm_keys.store(false, Ordering::Release);
    }

    fn has_stored(&self, name_id: &[u8; 16]) -> bool {
        self.stored_names
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains(name_id)
    }

    fn record_stored(&self, name_id: [u8; 16]) {
        let mut stored = self.stored_names.write().unwrap_or_else(|e| e.into_inner());
        if stored.insert(name_id) {
            self.dirty.store(true, Ordering::Release);
            self.stored_since_open.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// After a store: while pipelines are made by the thousand, a flush is
    /// asked for every [`REOPEN_EVERY`] of them, which lets the stored ones
    /// go ([`Domain::reopen`]).
    fn after_store(&self) {
        if !reopen_on()
            || self.stored_since_open.load(Ordering::Relaxed) < REOPEN_EVERY
            || self.mapped_len.load(Ordering::Relaxed) >= BULK_FLUSH_MAX_FILE
        {
            return;
        }
        flush_soon();
    }

    fn record_warm_key(&self, key: [u8; 16]) {
        if !self.is_graphics {
            return;
        }
        // Only record warm keys when a warm stamp is available.
        if self.effective_warm_stamp(None).is_none() {
            return;
        }
        let mut warm = self.warm_keys.write().unwrap_or_else(|e| e.into_inner());
        if warm.insert(key) {
            self.has_warm_keys.store(true, Ordering::Release);
            self.dirty.store(true, Ordering::Release);
        }
    }

    fn is_dirty(&self) -> bool {
        self.dirty.load(Ordering::Acquire)
    }

    fn flush(&self) {
        self.flush_with_headroom(crate::host::available_commit_headroom);
    }

    fn flush_with_headroom(&self, headroom: impl FnOnce() -> Option<u64>) {
        let Some(dir) = &self.dir else { return };
        if !self.is_dirty() || self.opened.get().is_none() {
            return;
        }

        let _write_guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        if !self.is_dirty() {
            return;
        }
        // Many pipelines stored since the library was opened: it is opened
        // again from the file written, with the gate held throughout so that
        // the file holds every pipeline the library does.
        let bulk = reopen_on() && reopens(self.stored_since_open.load(Ordering::Relaxed), super::make::world_near());
        // A rebuild with pipelines still to be named, in its warm-up or left
        // for later, keeps its source and its mark: what is made is saved as it
        // is without a rebuild, and a run that ends anywhere leaves both files
        // for the next one to go on with ([`Domain::source_path`]).
        let unfinished = self.rebuild_unfinished();
        let place = if unfinished && self.source_in_place.load(Ordering::Acquire) {
            Place::KeepOld
        } else {
            Place::Whole
        };
        let gate_wait = Instant::now();
        let mut gate = Some(self.serialize_gate.write().unwrap_or_else(|e| e.into_inner()));
        let Some(live) = self.live() else { return };

        let result = self.write_atomic_to(dir, place, |file| {
            let gate_held = Instant::now();
            // SAFETY: exclusive serialize_gate prevents concurrent StorePipeline.
            let size = unsafe { live.lib.GetSerializedSize() };
            let headroom = headroom();
            let mut backing = match reserve_serialization(size, headroom) {
                Ok(buffer) => Serialization::Memory(buffer),
                Err(error) => {
                    tracing::info!(domain = self.kind_name, bytes = size,
                        commit_headroom_bytes = ?headroom, %error,
                        "pipeline library: serializing into a file-backed view");
                    Serialization::File(WritableBlob::new(file.get_ref(), size)?)
                }
            };
            let serialize_started = Instant::now();
            if size > 0 {
                // SAFETY: the writable buffer has exactly GetSerializedSize bytes
                // and the exclusive gate still protects the live library.
                unsafe { live.lib.Serialize(backing.bytes_mut()) }.map_err(io::Error::other)?;
            }
            let serialize_ms = serialize_started.elapsed().as_millis() as u64;
            let stored: Vec<[u8; 16]> = self.stored_names.read()
                .unwrap_or_else(|e| e.into_inner()).iter().copied().collect();
            let warm: Vec<[u8; 16]> = self.warm_keys.read()
                .unwrap_or_else(|e| e.into_inner()).iter().copied().collect();
            let stamp = self.effective_warm_stamp(None);
            self.dirty.store(false, Ordering::Release);
            if !bulk {
                drop(gate.take());
            }
            tracing::info!(
                domain = self.kind_name, bytes = size, serialize_ms,
                gate_wait_ms = gate_held.duration_since(gate_wait).as_millis() as u64,
                gate_held_ms = gate_held.elapsed().as_millis() as u64,
                stored = stored.len(), reopening = bulk,
                "pipeline library: serialization timings"
            );
            let index = library_index(backing.bytes_mut(), &stored, &warm, stamp);
            let bytes = match backing {
                Serialization::File(mapped) => {
                    mapped.flush()?;
                    drop(mapped);
                    index.write(file, None)
                }
                Serialization::Memory(bytes) => index.write(file, Some(&bytes)),
            }?;
            Ok((bytes, size))
        });

        match result {
            Ok(((bytes, d3d_len), path)) => {
                tracing::info!(
                    domain = self.kind_name, bytes, rebuild_goes_on = unfinished, "pipeline library: flushed"
                );
                if self.rebuilding.load(Ordering::Acquire) {
                    self.source_in_place.store(false, Ordering::Release);
                    if !unfinished {
                        self.drop_source_file(dir);
                    } else if !self.rebuild_unfinished() {
                        // The last one was made during the write, which cleared
                        // what [`Domain::all_named`] had set: the next flush ends it.
                        self.dirty.store(true, Ordering::Release);
                    }
                }
                if bulk && gate.is_some() {
                    self.reopen(&live, &path, d3d_len);
                }
                drop(live);
                drop(gate);
                self.delete_pending();
            }
            Err(error) => {
                self.dirty.store(true, Ordering::Release);
                tracing::warn!(domain = self.kind_name, %error,
                    "pipeline library: cache write failed, prior cache kept");
            }
        }
    }

    /// Opens the run's library again from the file a flush just wrote, in
    /// place of the one that was serialized. `serialize_gate` is held for
    /// writing by the caller, so no one else holds the old library and the
    /// file has all of it.
    ///
    /// A library holds every pipeline stored in it: 1,500 pipelines made,
    /// stored and let go by their maker kept 65.6 MB committed on an RTX
    /// 5070, and letting the library go gave 32.5 MB of it back
    /// (`probe_what_a_library_keeps_alive`). A library made from its
    /// serialized bytes holds none (+0.7 MB): Microsoft's
    /// `CreatePipelineLibrary` reference has that the bytes are not copied,
    /// and its pipelines are made when loaded. After a start that made
    /// 74,955 pipelines the run kept 4 to 6 GB more committed than a start
    /// that found them stored.
    fn reopen(&self, old: &Arc<LiveLibrary>, path: &Path, d3d_len: usize) {
        let began = Instant::now();
        let mapping = match MappedFile::open(path) {
            Ok(m) if m.len >= HEADER_SIZE + d3d_len => m,
            Ok(_) => {
                tracing::warn!(domain = self.kind_name, "pipeline library: the file written is short, the library is kept as it is");
                return;
            }
            Err(error) => {
                tracing::warn!(domain = self.kind_name, %error, "pipeline library: the file written was not mapped, the library is kept as it is");
                return;
            }
        };
        let blob = &mapping.as_slice()[HEADER_SIZE..HEADER_SIZE + d3d_len];
        // SAFETY: the mapping outlives the library made from it.
        let lib = match unsafe { old.device1.CreatePipelineLibrary::<ID3D12PipelineLibrary>(blob) } {
            Ok(lib) => lib,
            Err(error) => {
                tracing::warn!(domain = self.kind_name, %error, "pipeline library: the file written was not opened, the library is kept as it is");
                return;
            }
        };
        let commit_before = crate::host::private_bytes();
        let mapped_len = mapping.len as u64;
        let next = Arc::new(LiveLibrary {
            lib1: lib.cast::<ID3D12PipelineLibrary1>().ok(),
            lib,
            device1: old.device1.clone(),
            _mapping: Some(mapping),
        });
        let previous = self.live.write().unwrap_or_else(|e| e.into_inner()).replace(next);
        let let_go = self.stored_since_open.swap(0, Ordering::Relaxed);
        self.mapped_len.store(mapped_len, Ordering::Relaxed);
        // The caller's `old` is the last other holder; the library goes when
        // the caller drops it, right after this.
        drop(previous);
        tracing::info!(
            domain = self.kind_name,
            stored_since = let_go,
            bytes = mapped_len,
            reopen_ms = began.elapsed().as_millis() as u64,
            commit_mb = commit_before >> 20,
            "pipeline library: opened again from the file written; the pipelines stored since are let go"
        );
    }

    /// Files a flush left because they were still mapped: tried again.
    fn delete_pending(&self) {
        let mut pending = self.pending_deletes.lock().unwrap_or_else(|e| e.into_inner());
        pending.retain(|path| std::fs::remove_file(path).is_err() && path.exists());
    }

    /// At the end of the run: the libraries and their mappings go, so that
    /// the files a rebuild or a flush replaced are deleted now and not at
    /// the next start.
    fn close(&self) {
        let gate = self.serialize_gate.write().unwrap_or_else(|e| e.into_inner());
        *self.live.write().unwrap_or_else(|e| e.into_inner()) = None;
        *self.source.write().unwrap_or_else(|e| e.into_inner()) = None;
        drop(gate);
        self.delete_pending();
    }

    #[cfg_attr(not(test), allow(dead_code))]
    fn write_atomic<T>(
        &self,
        dir: &Path,
        write: impl FnOnce(&mut std::io::BufWriter<std::fs::File>) -> std::io::Result<T>,
    ) -> std::io::Result<T> {
        self.write_atomic_to(dir, Place::Whole, write).map(|(result, _)| result)
    }

    /// Writes a file whole and puts it at its [`Place`]. The path it ends at
    /// is returned.
    fn write_atomic_to<T>(
        &self,
        dir: &Path,
        place: Place,
        write: impl FnOnce(&mut std::io::BufWriter<std::fs::File>) -> std::io::Result<T>,
    ) -> std::io::Result<(T, PathBuf)> {
        std::fs::create_dir_all(dir)?;
        let seq = self.write_seq.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let tmp = dir.join(format!("{}.{pid}.{seq}.tmp", self.file_name));
        let plib = dir.join(self.file_name);
        let default_old = dir.join(format!("{}.old", self.file_name));

        let temp = std::fs::OpenOptions::new().read(true).write(true).create_new(true).open(&tmp)?;
        let write_res = (|| {
            let mut file = io::BufWriter::with_capacity(64 * 1024, temp);
            let result = write(&mut file)?;
            file.flush()?;
            file.get_ref().sync_all()?;
            Ok(result)
        })();
        let result = match write_res {
            Ok(result) => result,
            Err(error) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(error);
            }
        };
        if place == Place::KeepOld {
            // The old file is moved to its own name or nothing is replaced: it
            // has pipelines the new one lacks.
            let kept = self.source_path(dir);
            if let Err(error) = std::fs::rename(&plib, &kept) {
                let _ = std::fs::remove_file(&tmp);
                return Err(error);
            }
            if let Err(error) = std::fs::rename(&tmp, &plib) {
                let _ = std::fs::rename(&kept, &plib);
                let _ = std::fs::remove_file(&tmp);
                return Err(error);
            }
            return Ok((result, plib));
        }

        // Move any live `.plib` out of the way before swapping `.tmp` into place.
        // If `default_old` is still memory-mapped by this process from an earlier
        // flush, fall back to a unique `.old` name and track it for cleanup on Drop.
        let moved_old = if plib.exists() {
            let _ = std::fs::remove_file(&default_old);
            if std::fs::rename(&plib, &default_old).is_ok() {
                Some(default_old)
            } else {
                let unique_old = dir.join(format!("{}.{pid}.{seq}.old", self.file_name));
                if let Err(error) = std::fs::rename(&plib, &unique_old) {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(error);
                }
                Some(unique_old)
            }
        } else {
            None
        };

        if let Err(e) = std::fs::rename(&tmp, &plib) {
            if let Some(old) = &moved_old {
                let _ = std::fs::rename(old, &plib);
            }
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }

        if let Some(old) = moved_old
            && std::fs::remove_file(&old).is_err()
        {
            self.pending_deletes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(old);
        }
        Ok((result, plib))
    }
}

/// Where [`Domain::write_atomic_to`] puts the file it wrote.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    /// In the library's place; the old file is deleted.
    Whole,
    /// In the library's place; the old file is a rebuild's source with
    /// pipelines no one has moved, and stays ([`Domain::source_path`]).
    KeepOld,
}

fn cleanup_stale_temps(dir: &Path, file_name: &str) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let prefix = format!("{file_name}.");
    for entry in entries.flatten() {
        let name_os = entry.file_name();
        let Some(name) = name_os.to_str() else {
            continue;
        };
        if name.starts_with(&prefix) && (name.ends_with(".tmp") || name.ends_with(".old")) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

pub(super) fn describe_open_error(code: HRESULT) -> &'static str {
    if code == D3D12_ERROR_DRIVER_VERSION_MISMATCH {
        "D3D12_ERROR_DRIVER_VERSION_MISMATCH"
    } else if code == D3D12_ERROR_ADAPTER_NOT_FOUND {
        "D3D12_ERROR_ADAPTER_NOT_FOUND"
    } else if code == D3D12_ERROR_INVALID_REDIST {
        "D3D12_ERROR_INVALID_REDIST"
    } else if code == E_INVALIDARG {
        "E_INVALIDARG"
    } else {
        "D3D12 CreatePipelineLibrary error"
    }
}

/// Pair of independent `compute.plib` and `graphics.plib` domains for a single
/// native Windows adapter/driver/mode directory (or `None` when identity is
/// unavailable, meaning no disk access).
pub(super) struct LibraryBackend {
    compute: Domain,
    graphics: Domain,
}

impl LibraryBackend {
    pub(super) fn new(dir: Option<PathBuf>, fixed_warm_stamp: Option<Option<[u8; 32]>>) -> Self {
        Self {
            compute: Domain::new(
                "compute",
                COMPUTE_FILE,
                dir.clone(),
                false,
                fixed_warm_stamp,
            ),
            graphics: Domain::new("graphics", GRAPHICS_FILE, dir, true, fixed_warm_stamp),
        }
    }

    pub(super) fn warm_graphics_on_disk(&self, key: &[u8; 16]) -> bool {
        self.graphics.is_warm_key(key)
    }

    pub(super) fn any_dirty(&self) -> bool {
        self.compute.is_dirty() || self.graphics.is_dirty()
    }

    pub(super) fn flush(&self) {
        self.compute.flush();
        self.graphics.flush();
    }

    fn warm_up_over(&self) {
        self.compute.all_named();
        self.graphics.all_named();
    }

    fn close(&self) {
        self.compute.close();
        self.graphics.close();
    }
}

static BACKEND: OnceLock<Option<LibraryBackend>> = OnceLock::new();

pub(super) fn backend() -> Option<&'static LibraryBackend> {
    if !library_on() {
        return None;
    }
    let dir = super::blobs::windows_library_dir()?;
    BACKEND
        .get_or_init(|| Some(LibraryBackend::new(Some(dir), None)))
        .as_ref()
}

pub(crate) fn warm_graphics_on_disk(key: [u8; 16]) -> bool {
    backend().is_some_and(|b| b.warm_graphics_on_disk(&key))
}

pub(crate) fn any_dirty() -> bool {
    BACKEND
        .get()
        .and_then(Option::as_ref)
        .is_some_and(LibraryBackend::any_dirty)
}

pub(crate) fn flush() {
    if let Some(Some(b)) = BACKEND.get() {
        b.flush();
    }
}

/// The start's warm-up has named every pipeline it knows: from here a
/// rebuild with none left for later may end (else [`deferred_over`] ends it),
/// and a file that holds far more than is known is marked for the next start.
pub(crate) fn warm_up_over() {
    if WARM_OVER.swap(true, Ordering::SeqCst) {
        return;
    }
    if let Some(Some(b)) = BACKEND.get() {
        b.warm_up_over();
    }
}

/// How many pipelines the warm-up knows of are left to be made later
/// (`super::make::warm`).
pub(crate) fn deferred(left: u64) {
    DEFERRED_LEFT.store(left, Ordering::SeqCst);
}

/// Every pipeline left for later is made, after `deferred(0)`: the graphics
/// file may be marked now, or a rebuild ends. (Before the warm-up is over that
/// is [`warm_up_over`]'s to do.)
pub(crate) fn deferred_over() {
    if !WARM_OVER.load(Ordering::SeqCst) {
        return;
    }
    if let Some(Some(b)) = BACKEND.get() {
        b.graphics.all_named();
        flush_soon();
    }
}

/// At the end of the run, after the last flush.
pub(crate) fn close() {
    if let Some(Some(b)) = BACKEND.get() {
        b.close();
    }
}

pub(crate) fn flush_soon() {
    if !any_dirty() {
        return;
    }
    static SENDER: OnceLock<Option<std::sync::mpsc::SyncSender<()>>> = OnceLock::new();
    let sender = SENDER.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::sync_channel::<()>(1);
        let spawned = std::thread::Builder::new()
            .name("larp-pipeline-library-flush".into())
            .spawn(move || {
                // SAFETY: plain priority adjustment on our own background thread.
                unsafe {
                    use windows::Win32::System::Threading::*;
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                }
                let defer = larp_core::switch::on("LARP_DEFER_PIPELINE_FLUSH");
                let mut last_deferred = None;
                while rx.recv().is_ok() {
                    if defer {
                        let now = Instant::now();
                        if last_deferred.is_some_and(|last| now.duration_since(last) < Duration::from_secs(30)) {
                            continue;
                        }
                        let headroom = crate::host::available_commit_headroom();
                        if headroom.is_some_and(|bytes| bytes < (2 << 30)) {
                            last_deferred = Some(now);
                            tracing::info!(?headroom, "pipeline library: background flush deferred for system commit");
                            continue;
                        }
                        last_deferred = None;
                    }
                    flush();
                }
            });
        match spawned {
            Ok(_) => Some(tx),
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    "pipeline library: failed to start background flush thread"
                );
                None
            }
        }
    });
    if let Some(tx) = sender {
        let _ = tx.try_send(());
    }
}

pub(super) enum LibraryOutcome {
    PassedOver,
    LoadedFromLibrary {
        pso: ID3D12PipelineState,
        elapsed: Duration,
    },
    MigratedFromBlob {
        pso: ID3D12PipelineState,
        blob_len: usize,
        elapsed: Duration,
    },
    Compiled {
        pso: ID3D12PipelineState,
        note: String,
        refused_code: Option<i32>,
        damaged_blob: bool,
        absent_blob: bool,
        elapsed: Duration,
    },
    Fallback,
}

pub(super) fn hex_utf16(id: &[u8; 16]) -> [u16; 33] {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = [0u16; 33];
    for (i, &byte) in id.iter().enumerate() {
        out[i * 2] = u16::from(HEX[usize::from(byte >> 4)]);
        out[i * 2 + 1] = u16::from(HEX[usize::from(byte & 0xf)]);
    }
    out
}

#[allow(clippy::too_many_arguments)]
pub(super) fn execute_with_library(
    backend: &LibraryBackend,
    name_id: [u8; 16],
    name: &str,
    kind: &str,
    load: &LibraryLoad<'_>,
    warming: bool,
    pending_key: Option<[u8; 16]>,
    read_legacy_blob: impl FnOnce() -> Found,
    create: impl Fn(Option<&[u8]>) -> windows::core::Result<ID3D12PipelineState>,
) -> windows::core::Result<LibraryOutcome> {
    let domain = if kind == "compute" {
        &backend.compute
    } else {
        &backend.graphics
    };
    let device = match load {
        LibraryLoad::Compute(dev, _)
        | LibraryLoad::Graphics(dev, _)
        | LibraryLoad::Stream(dev, _) => *dev,
    };
    if !domain.open(device) {
        return Ok(LibraryOutcome::Fallback);
    }

    let _gate = domain
        .serialize_gate
        .read()
        .unwrap_or_else(|e| e.into_inner());
    // Taken with the gate held: a flush replaces the library with the gate
    // held for writing ([`Domain::reopen`]).
    let Some(live) = domain.live() else {
        return Ok(LibraryOutcome::Fallback);
    };
    let live = &*live;

    if warming && kind != "compute" && domain.has_stored(&name_id) {
        if let Some(pk) = pending_key {
            domain.record_warm_key(pk);
        }
        domain.note_touched(&name_id);
        return Ok(LibraryOutcome::PassedOver);
    }

    let _stripe = domain.stripes[usize::from(name_id[0])]
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    let name_w = hex_utf16(&name_id);

    if domain.has_stored(&name_id) {
        let began = Instant::now();
        let loaded = {
            let _call = super::blobs::call("load", name);
            load_from(live, &name_w, load)
        };
        match loaded {
            Ok(pso) => {
                if let Some(pk) = pending_key {
                    domain.record_warm_key(pk);
                }
                domain.note_touched(&name_id);
                return Ok(LibraryOutcome::LoadedFromLibrary {
                    pso,
                    elapsed: began.elapsed(),
                });
            }
            Err(e) => {
                if matches!(load, LibraryLoad::Stream(..)) && live.lib1.is_none() {
                    return Ok(LibraryOutcome::Fallback);
                }
                tracing::debug!(
                    domain = domain.kind_name,
                    name,
                    error = %e,
                    "pipeline library: Load*Pipeline missed, recreating"
                );
            }
        }
    } else if matches!(load, LibraryLoad::Stream(..)) && live.lib1.is_none() {
        return Ok(LibraryOutcome::Fallback);
    }

    // A rebuild: a pipeline of the file found moves into the run's library
    // the first time it is named.
    if domain.in_source(&name_id)
        && let Some(source) = domain.source()
    {
        let began = Instant::now();
        let loaded = {
            let _call = super::blobs::call("load", name);
            load_from(&source, &name_w, load)
        };
        match loaded {
            Ok(pso) => {
                let stored = store_pipeline(&live.lib, &name_id, &name_w, &pso, domain);
                if stored && let Some(pk) = pending_key {
                    domain.record_warm_key(pk);
                }
                return Ok(LibraryOutcome::LoadedFromLibrary {
                    pso,
                    elapsed: began.elapsed(),
                });
            }
            Err(e) => tracing::debug!(
                domain = domain.kind_name,
                name,
                error = %e,
                "pipeline library: the rebuild's source did not load it, recreating"
            ),
        }
    }

    let (refused_code, note, damaged_blob, absent_blob) = match read_legacy_blob() {
        Found::Blob(blob) => {
            let began = Instant::now();
            let made = {
                let _call = super::blobs::call("load", name);
                create(Some(&blob))
            };
            match made {
                Ok(pso) => {
                    let stored = store_pipeline(&live.lib, &name_id, &name_w, &pso, domain);
                    if stored && let Some(pk) = pending_key {
                        domain.record_warm_key(pk);
                    }
                    return Ok(LibraryOutcome::MigratedFromBlob {
                        pso,
                        blob_len: blob.len(),
                        elapsed: began.elapsed(),
                    });
                }
                Err(e) => (
                    Some(e.code().0),
                    format!("its blob refused: {e}"),
                    false,
                    false,
                ),
            }
        }
        Found::Damaged => (None, "its blob damaged".to_owned(), true, false),
        Found::Absent => (None, "no blob".to_owned(), false, true),
    };

    let began = Instant::now();
    let pso = {
        let _call = super::blobs::call("make", name);
        create(None)?
    };
    let elapsed = began.elapsed();
    let stored = store_pipeline(&live.lib, &name_id, &name_w, &pso, domain);
    if stored && let Some(pk) = pending_key {
        domain.record_warm_key(pk);
    }
    Ok(LibraryOutcome::Compiled {
        pso,
        note,
        refused_code,
        damaged_blob,
        absent_blob,
        elapsed,
    })
}

/// Loads the named pipeline from one library.
fn load_from(
    library: &LiveLibrary,
    name_w: &[u16; 33],
    load: &LibraryLoad<'_>,
) -> windows::core::Result<ID3D12PipelineState> {
    match load {
        // SAFETY (all three): a NUL-terminated name and the caller's live description.
        LibraryLoad::Compute(_, desc) => unsafe {
            library
                .lib
                .LoadComputePipeline::<_, ID3D12PipelineState>(PCWSTR(name_w.as_ptr()), *desc)
        },
        LibraryLoad::Graphics(_, desc) => unsafe {
            library
                .lib
                .LoadGraphicsPipeline::<_, ID3D12PipelineState>(PCWSTR(name_w.as_ptr()), *desc)
        },
        LibraryLoad::Stream(_, desc) => match &library.lib1 {
            Some(lib1) => unsafe {
                lib1.LoadPipeline::<_, ID3D12PipelineState>(PCWSTR(name_w.as_ptr()), desc)
            },
            None => Err(windows::core::Error::from(E_NOINTERFACE)),
        },
    }
}

fn store_pipeline(
    lib: &ID3D12PipelineLibrary,
    name_id: &[u8; 16],
    name_w: &[u16; 33],
    pso: &ID3D12PipelineState,
    domain: &Domain,
) -> bool {
    // SAFETY: `name_w` is NUL-terminated UTF-16 and `pso` is a live COM object.
    match unsafe { lib.StorePipeline(PCWSTR(name_w.as_ptr()), pso) } {
        Ok(()) => {
            domain.record_stored(*name_id);
            domain.note_touched(name_id);
            domain.after_store();
            true
        }
        Err(e) if e.code() == HRESULT::from(ERROR_ALREADY_EXISTS) => {
            domain.record_stored(*name_id);
            true
        }
        Err(e) if e.code() == E_INVALIDARG => {
            tracing::trace!(
                domain = domain.kind_name,
                error = %e,
                "pipeline library: StorePipeline returned E_INVALIDARG"
            );
            domain.has_stored(name_id)
        }
        Err(e) => {
            static WARNED: AtomicBool = AtomicBool::new(false);
            if !WARNED.swap(true, Ordering::Relaxed) {
                tracing::warn!(
                    domain = domain.kind_name,
                    error = %e,
                    "pipeline library: StorePipeline failed"
                );
            }
            false
        }
    }
}
