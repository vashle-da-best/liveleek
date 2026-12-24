//! Memory-mapped shader translation pack (`shaders-pack-v1.bin`).
//!
//! Stores raw [`Translated`](super::Translated) results (after
//! [`native_half`](super::native_half), before `shader_replace::apply` and
//! `LARP_SHADER_SAVE`) indexed by `(full_hash, quad_masked)` in one
//! read-only mapped file (`CreateFileMappingW` + `MapViewOfFile`, 0 MB
//! private RAM commit on warm runs).
//!
//! File layout:
//! - 64-byte header:
//!   - `0..8`: magic `b"VSHPACK1"`
//!   - `8..40`: `translator_stamp` (`[u8; 32]`)
//!   - `40..44`: `entry_count` (`u32`, little-endian)
//!   - `44..48`: `reserved` (`u32`, must be `0`)
//!   - `48..64`: `index_blake3_128` (`[u8; 16]`, BLAKE3-128 of index bytes)
//! - Sorted index (`entry_count * 64` bytes, sorted strictly by
//!   `(full_hash, quad_masked)`):
//!   - `0..32`: `full_hash` (`[u8; 32]`)
//!   - `32`: `quad_masked` (`0` or `1`)
//!   - `33..36`: `reserved` (`[0; 3]`)
//!   - `36..40`: `len` (`u32`, payload byte length)
//!   - `40..48`: `offset` (`u64`, file byte offset of payload)
//!   - `48..64`: `payload_blake3_128` (`[u8; 16]`, BLAKE3-128 of payload)
//! - Payload bytes at `[offset..offset + len]`.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use larp_shader::emit::{DirectConstant, HostShader, StaticSampler, UserData};
use larp_shader::resource::RootIndexedView;
use larp_shader::{HwStage, ResourceType, RootType, UsedResource};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, PAGE_READONLY,
    UnmapViewOfFile,
};

use super::Translated;

const PACK_FILE: &str = "shaders-pack-v1.bin";
const MAGIC: &[u8; 8] = b"VSHPACK1";
const HEADER_LEN: usize = 64;
const ENTRY_LEN: usize = 64;
const ENCODING_VERSION: u32 = 3;

const FILE_SHARE_READ: u32 = 1;
const FILE_SHARE_WRITE: u32 = 2;
const FILE_SHARE_DELETE: u32 = 4;

const STAGES: [HwStage; 8] = [
    HwStage::Ls,
    HwStage::Hs,
    HwStage::Es,
    HwStage::Gs,
    HwStage::Vs,
    HwStage::Ps,
    HwStage::Ms,
    HwStage::Cs,
];

/// The pack stores complete translations, including their native metadata.
pub(super) fn translator_stamp() -> [u8; 32] {
    static STAMP: OnceLock<[u8; 32]> = OnceLock::new();
    *STAMP.get_or_init(|| {
        let mut hash = blake3::Hasher::new();
        hash.update(b"LARP-TRANSLATION-PACK");
        hash.update(&ENCODING_VERSION.to_le_bytes());
        // (Makes the host first, which knows whether the card has ray queries.)
        hash.update(crate::shader_cache::build());
        // Without ray queries (`LARP_NO_RT=1`, `LARP_RT=0`, a card below tier 1.1) a
        // traversal instruction is translated as a miss (`larp_shader::emit::set_host_queries`).
        if !crate::rt::host_queries() {
            hash.update(b"no host ray queries");
        }
        hash.update(&[u8::from(cfg!(feature = "diagnostics"))]);
        for source in larp_shader::pack_rule_sources().chain([include_str!("../pipeline.rs")]) {
            hash_source(&mut hash, source);
        }
        for name in [
            "LARP_CLASSIFIER_UINT",
            "LARP_NO_VIGNETTE",
            "LARP_NO_SCREEN_GRADIENT",
            "LARP_NO_SCREEN_OVERLAY",
            "LARP_NO_DOF",
        ] {
            let value = std::env::var_os(name);
            hash.update(&[u8::from(value.is_some())]);
            if let Some(value) = value {
                let bytes = value.as_encoded_bytes();
                hash.update(&(bytes.len() as u64).to_le_bytes());
                hash.update(bytes);
            }
        }
        *hash.finalize().as_bytes()
    })
}

pub(super) fn hash_source(hash: &mut blake3::Hasher, source: &str) {
    let normalized = larp_shader::identity::normalized(source);
    hash.update(&(normalized.len() as u64).to_le_bytes());
    hash.update(normalized.as_bytes());
}

fn pack_switch(value: Option<&str>) -> bool {
    !value
        .map(str::trim)
        .is_some_and(|v| v == "0" || v.eq_ignore_ascii_case("off"))
}

fn pack_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = pack_switch(std::env::var("LARP_SHADER_PACK").ok().as_deref());
        if !on {
            tracing::info!("shader pack: off (LARP_SHADER_PACK=0), shader pack is disabled");
        }
        on
    })
}

struct MappingHandle(HANDLE);

impl Drop for MappingHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: valid handle created by `CreateFileMappingW`.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

struct MappedPack {
    view: *const u8,
    len: usize,
    entry_count: usize,
    _mapping: MappingHandle,
}

// SAFETY: Read-only memory mapping (`PAGE_READONLY` / `FILE_MAP_READ`) is immutable
// for its entire lifetime and unmapped only on `Drop` when no borrows remain.
unsafe impl Send for MappedPack {}
// SAFETY: As above.
unsafe impl Sync for MappedPack {}

impl Drop for MappedPack {
    fn drop(&mut self) {
        if !self.view.is_null() {
            // SAFETY: `self.view` was returned by `MapViewOfFile` and is unmapped once here.
            unsafe {
                let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                    Value: self.view.cast_mut().cast(),
                });
            }
        }
    }
}

impl MappedPack {
    fn open(path: &Path, expected_stamp: [u8; 32]) -> Option<Self> {
        let file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .open(path)
            .ok()?;
        let file_len = file.metadata().ok()?.len();
        if file_len < HEADER_LEN as u64 || file_len > isize::MAX as u64 {
            return None;
        }
        let len = usize::try_from(file_len).ok()?;
        // SAFETY: `file` is open for reading and `len > 0`.
        let mapping = unsafe {
            CreateFileMappingW(
                file.as_raw_handle() as HANDLE,
                std::ptr::null(),
                PAGE_READONLY,
                0,
                0,
                std::ptr::null(),
            )
        };
        if mapping.is_null() {
            return None;
        }
        let mapping = MappingHandle(mapping);
        // SAFETY: `mapping` is a valid read-only file mapping handle.
        let view = unsafe { MapViewOfFile(mapping.0, FILE_MAP_READ, 0, 0, 0) };
        if view.Value.is_null() {
            return None;
        }
        let mut pack = Self {
            view: view.Value.cast::<u8>(),
            len,
            entry_count: 0,
            _mapping: mapping,
        };
        let bytes = pack.bytes();
        if &bytes[..8] != MAGIC {
            tracing::debug!(path = %path.display(), "shader pack: ignoring pack with bad magic");
            return None;
        }
        if bytes[8..40] != expected_stamp {
            tracing::info!(path = %path.display(), "shader pack: translator stamp changed, rebuilding pack");
            return None;
        }
        let entry_count = u32::from_le_bytes(bytes[40..44].try_into().ok()?) as usize;
        let reserved = u32::from_le_bytes(bytes[44..48].try_into().ok()?);
        if reserved != 0 {
            return None;
        }
        let index_bytes = entry_count.checked_mul(ENTRY_LEN)?;
        let index_end = HEADER_LEN.checked_add(index_bytes)?;
        if bytes.len() < index_end {
            tracing::warn!(path = %path.display(), "shader pack: truncated index, ignoring pack");
            return None;
        }
        let index_slice = &bytes[HEADER_LEN..index_end];
        if blake3::hash(index_slice).as_bytes()[..16] != bytes[48..64] {
            tracing::warn!(path = %path.display(), "shader pack: corrupt index digest, ignoring pack");
            return None;
        }

        let mut prev_key: Option<([u8; 32], u8)> = None;
        for i in 0..entry_count {
            let entry = &index_slice[i * ENTRY_LEN..(i + 1) * ENTRY_LEN];
            let key_hash: [u8; 32] = entry[..32].try_into().ok()?;
            let quad = entry[32];
            if quad > 1 || entry[33..36] != [0, 0, 0] {
                return None;
            }
            let payload_len = u32::from_le_bytes(entry[36..40].try_into().ok()?) as usize;
            let offset = usize::try_from(u64::from_le_bytes(entry[40..48].try_into().ok()?)).ok()?;
            let end = offset.checked_add(payload_len)?;
            if offset < index_end || end > bytes.len() {
                tracing::warn!(path = %path.display(), "shader pack: truncated payload entry, ignoring pack");
                return None;
            }
            let key = (key_hash, quad);
            if prev_key.is_some_and(|prev| prev >= key) {
                tracing::warn!(path = %path.display(), "shader pack: unsorted index, ignoring pack");
                return None;
            }
            prev_key = Some(key);
        }

        pack.entry_count = entry_count;
        Some(pack)
    }

    fn bytes(&self) -> &[u8] {
        // SAFETY: `self.view` maps `self.len` immutable bytes for `self`'s lifetime.
        unsafe { std::slice::from_raw_parts(self.view, self.len) }
    }

    fn entry_at(&self, index: usize) -> ([u8; 32], u8, &[u8], [u8; 16]) {
        let base = HEADER_LEN + index * ENTRY_LEN;
        let bytes = self.bytes();
        let entry = &bytes[base..base + ENTRY_LEN];
        let hash: [u8; 32] = entry[..32].try_into().expect("32 bytes");
        let quad = entry[32];
        let len = u32::from_le_bytes(entry[36..40].try_into().expect("4 bytes")) as usize;
        let offset = u64::from_le_bytes(entry[40..48].try_into().expect("8 bytes")) as usize;
        let digest: [u8; 16] = entry[48..64].try_into().expect("16 bytes");
        (hash, quad, &bytes[offset..offset + len], digest)
    }

    fn find(&self, full_hash: &[u8; 32], quad_masked: bool) -> Option<(&[u8], [u8; 16])> {
        let target = (*full_hash, u8::from(quad_masked));
        let mut lo = 0usize;
        let mut hi = self.entry_count;
        let bytes = self.bytes();
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let base = HEADER_LEN + mid * ENTRY_LEN;
            let entry = &bytes[base..base + ENTRY_LEN];
            let mid_hash = &entry[..32];
            let mid_quad = entry[32];
            let cmp = mid_hash.cmp(target.0.as_slice()).then_with(|| mid_quad.cmp(&target.1));
            match cmp {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => {
                    let len = u32::from_le_bytes(entry[36..40].try_into().ok()?) as usize;
                    let offset = u64::from_le_bytes(entry[40..48].try_into().ok()?) as usize;
                    let digest: [u8; 16] = entry[48..64].try_into().ok()?;
                    return Some((&bytes[offset..offset + len], digest));
                }
            }
        }
        None
    }

    fn get(&self, full_hash: &[u8; 32], quad_masked: bool) -> Option<Translated> {
        let (payload, digest) = self.find(full_hash, quad_masked)?;
        if blake3::hash(payload).as_bytes()[..16] != digest {
            return None;
        }
        decode_translated(payload)
    }

    /// The host code alone of the program's own translation, its payload
    /// checked against its digest as [`MappedPack::get`] checks it.
    fn code(&self, full_hash: &[u8; 32]) -> Option<&[u8]> {
        let (payload, digest) = self.find(full_hash, false)?;
        if blake3::hash(payload).as_bytes()[..16] != digest {
            return None;
        }
        payload_code(payload)
    }
}

/// The host code in an encoded translation: [`encode_translated`] writes it
/// first, behind the encoding's version, the stage and its length.
fn payload_code(payload: &[u8]) -> Option<&[u8]> {
    let word = |at: usize| Some(u32::from_le_bytes(payload.get(at..at + 4)?.try_into().ok()?));
    if word(0)? != ENCODING_VERSION {
        return None;
    }
    payload.get(12..)?.get(..word(8)? as usize)
}

struct PackStore {
    dir: Option<PathBuf>,
    stamp: Option<[u8; 32]>,
    enabled: bool,
    mapped: RwLock<Option<MappedPack>>,
    loaded: OnceLock<()>,
    pending: RwLock<HashMap<([u8; 32], bool), Arc<[u8]>>>,
    dirty: AtomicBool,
    flush_lock: Mutex<()>,
}

impl PackStore {
    fn new(dir: Option<PathBuf>, stamp: Option<[u8; 32]>, enabled: bool) -> Self {
        Self {
            dir,
            stamp,
            enabled,
            mapped: RwLock::new(None),
            loaded: OnceLock::new(),
            pending: RwLock::new(HashMap::new()),
            dirty: AtomicBool::new(false),
            flush_lock: Mutex::new(()),
        }
    }

    fn active(&self) -> Option<(&Path, [u8; 32])> {
        if !self.enabled {
            return None;
        }
        Some((self.dir.as_deref()?, self.stamp?))
    }

    fn ensure_loaded(&self) {
        let Some((dir, stamp)) = self.active() else {
            return;
        };
        self.loaded.get_or_init(|| {
            let opened = MappedPack::open(&dir.join(PACK_FILE), stamp);
            *self.mapped.write().unwrap_or_else(|e| e.into_inner()) = opened;
        });
    }

    fn get(&self, full_hash: &[u8; 32], quad_masked: bool) -> Option<Translated> {
        self.active()?;
        let key = (*full_hash, quad_masked);
        if let Some(bytes) = self.pending.read().unwrap_or_else(|e| e.into_inner()).get(&key).cloned() {
            return decode_translated(&bytes);
        }
        self.ensure_loaded();
        let mapped = self.mapped.read().unwrap_or_else(|e| e.into_inner());
        mapped.as_ref()?.get(full_hash, quad_masked)
    }

    /// Whether the pack on disk, as mapped now, has the program's own
    /// translation in its index. Not what only waits for the next write
    /// (`pending`): that is no way back yet.
    fn on_disk(&self, full_hash: &[u8; 32]) -> bool {
        if self.active().is_none() {
            return false;
        }
        self.ensure_loaded();
        let mapped = self.mapped.read().unwrap_or_else(|e| e.into_inner());
        mapped.as_ref().is_some_and(|pack| pack.find(full_hash, false).is_some())
    }

    /// Whether the pack on disk, as mapped now, gives back exactly `code`
    /// for the program's own translation: the payload passes its digest and
    /// holds these bytes. What only waits for the next write is no way back
    /// yet, and neither is an entry that holds other code (a spoiled one,
    /// its fresh translation still waiting for that write).
    fn holds_code(&self, full_hash: &[u8; 32], code: &[u8]) -> bool {
        if self.active().is_none() {
            return false;
        }
        self.ensure_loaded();
        let mapped = self.mapped.read().unwrap_or_else(|e| e.into_inner());
        mapped.as_ref().and_then(|pack| pack.code(full_hash)) == Some(code)
    }

    /// The host code of the program's own translation, copied from the pack
    /// on disk ([`MappedPack::code`]).
    fn code(&self, full_hash: &[u8; 32]) -> Option<Vec<u8>> {
        let (dir, stamp) = self.active()?;
        self.ensure_loaded();
        if let Some(pack) = self.mapped.read().unwrap_or_else(|e| e.into_inner()).as_ref() {
            return Some(pack.code(full_hash)?.to_vec());
        }
        // No view of the pack: a write that could not map the file again
        // leaves none (`flush`). It is mapped again for this, since code
        // that was let go is nowhere else.
        let mut mapped = self.mapped.write().unwrap_or_else(|e| e.into_inner());
        if mapped.is_none() {
            *mapped = MappedPack::open(&dir.join(PACK_FILE), stamp);
        }
        Some(mapped.as_ref()?.code(full_hash)?.to_vec())
    }

    fn put(&self, full_hash: [u8; 32], quad_masked: bool, translated: &Translated) {
        if self.active().is_none() {
            return;
        }
        let encoded: Arc<[u8]> = Arc::from(encode_translated(translated));
        self.pending
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert((full_hash, quad_masked), encoded);
        self.dirty.store(true, Ordering::Release);
    }

    fn flush(&self) {
        let Some((dir, stamp)) = self.active() else {
            return;
        };
        if !self.dirty.load(Ordering::Acquire) {
            return;
        }
        let _flush_guard = self.flush_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.ensure_loaded();

        let snapshot: HashMap<([u8; 32], bool), Arc<[u8]>> = self
            .pending
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(&k, v)| (k, v.clone()))
            .collect();
        if snapshot.is_empty() {
            self.dirty.store(false, Ordering::Release);
            return;
        }

        if let Err(e) = std::fs::create_dir_all(dir) {
            tracing::warn!(error = %e, dir = %dir.display(), "shader pack: cannot create directory");
            return;
        }

        static SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let target = dir.join(PACK_FILE);
        let tmp = dir.join(format!("{PACK_FILE}.{}.{seq}.tmp", std::process::id()));

        let write_ok = {
            let mapped = self.mapped.read().unwrap_or_else(|e| e.into_inner());
            write_pack_file(&tmp, stamp, mapped.as_ref(), &snapshot)
        };
        if let Err(e) = write_ok {
            let _ = std::fs::remove_file(&tmp);
            tracing::warn!(error = %e, path = %tmp.display(), "shader pack: failed to write pack");
            return;
        }

        let mut mapped = self.mapped.write().unwrap_or_else(|e| e.into_inner());
        // Drop this process's read-only view before renaming the target out of the way.
        *mapped = None;

        let old = dir.join(format!("{PACK_FILE}.{}.{seq}.old", std::process::id()));
        let moved_old = match std::fs::rename(&target, &old) {
            Ok(()) => true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                *mapped = MappedPack::open(&target, stamp);
                tracing::warn!(error = %e, path = %target.display(), "shader pack: failed to move old pack aside");
                return;
            }
        };
        if let Err(e) = std::fs::rename(&tmp, &target) {
            let _ = std::fs::remove_file(&tmp);
            if moved_old {
                let _ = std::fs::rename(&old, &target);
            }
            *mapped = MappedPack::open(&target, stamp);
            tracing::warn!(error = %e, path = %target.display(), "shader pack: failed to swap new pack into place");
            return;
        }
        if moved_old {
            let _ = std::fs::remove_file(&old);
        }

        *mapped = MappedPack::open(&target, stamp);

        let mut pending = self.pending.write().unwrap_or_else(|e| e.into_inner());
        for (k, snap_arc) in &snapshot {
            if pending.get(k).is_some_and(|cur| Arc::ptr_eq(cur, snap_arc)) {
                pending.remove(k);
            }
        }
        self.dirty.store(!pending.is_empty(), Ordering::Release);
    }
}

fn write_pack_file(
    tmp: &Path,
    stamp: [u8; 32],
    mapped: Option<&MappedPack>,
    snapshot: &HashMap<([u8; 32], bool), Arc<[u8]>>,
) -> std::io::Result<()> {
    enum Payload<'a> {
        Mapped(&'a [u8]),
        Pending(&'a [u8]),
    }
    impl Payload<'_> {
        fn as_slice(&self) -> &[u8] {
            match self {
                Payload::Mapped(b) | Payload::Pending(b) => b,
            }
        }
    }

    let mut items: Vec<(([u8; 32], u8), Payload<'_>, [u8; 16])> = Vec::new();
    if let Some(m) = mapped {
        items.reserve(m.entry_count + snapshot.len());
        for i in 0..m.entry_count {
            let (hash, quad, payload, digest) = m.entry_at(i);
            let key = (hash, quad != 0);
            if snapshot.contains_key(&key) {
                continue;
            }
            if blake3::hash(payload).as_bytes()[..16] != digest {
                continue;
            }
            items.push(((hash, quad), Payload::Mapped(payload), digest));
        }
    } else {
        items.reserve(snapshot.len());
    }
    for (&(hash, quad_masked), bytes) in snapshot {
        let digest: [u8; 16] = blake3::hash(bytes).as_bytes()[..16]
            .try_into()
            .expect("16 bytes");
        items.push(((hash, u8::from(quad_masked)), Payload::Pending(bytes), digest));
    }
    items.sort_unstable_by_key(|a| a.0);

    let entry_count = u32::try_from(items.len())
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "too many shader pack entries"))?;
    let index_bytes = items
        .len()
        .checked_mul(ENTRY_LEN)
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "shader pack index overflow"))?;
    let mut offset = u64::try_from(HEADER_LEN + index_bytes)
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "shader pack header overflow"))?;

    let mut index = Vec::with_capacity(index_bytes);
    for ((hash, quad), payload, digest) in &items {
        let slice = payload.as_slice();
        let len = u32::try_from(slice.len())
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "shader pack entry exceeds u32"))?;
        index.extend_from_slice(hash);
        index.push(*quad);
        index.extend_from_slice(&[0u8; 3]);
        index.extend_from_slice(&len.to_le_bytes());
        index.extend_from_slice(&offset.to_le_bytes());
        index.extend_from_slice(digest);
        offset = offset
            .checked_add(u64::from(len))
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "shader pack size overflow"))?;
    }
    let index_digest: [u8; 16] = blake3::hash(&index).as_bytes()[..16]
        .try_into()
        .expect("16 bytes");

    let mut header = [0u8; HEADER_LEN];
    header[..8].copy_from_slice(MAGIC);
    header[8..40].copy_from_slice(&stamp);
    header[40..44].copy_from_slice(&entry_count.to_le_bytes());
    header[48..64].copy_from_slice(&index_digest);

    let file = File::create(tmp)?;
    let mut writer = BufWriter::with_capacity(256 * 1024, file);
    writer.write_all(&header)?;
    writer.write_all(&index)?;
    for (_, payload, _) in &items {
        writer.write_all(payload.as_slice())?;
    }
    writer.flush()?;
    let file = writer.into_inner().map_err(std::io::IntoInnerError::into_error)?;
    file.sync_data()?;
    Ok(())
}

fn global_store() -> Option<&'static PackStore> {
    static STORE: OnceLock<PackStore> = OnceLock::new();
    let dir = super::blobs::dir()?;
    if !pack_on() {
        return None;
    }
    Some(STORE.get_or_init(|| PackStore::new(Some(dir.clone()), Some(translator_stamp()), true)))
}

pub(crate) fn get(full_hash: &[u8; 32], quad_masked: bool) -> Option<Translated> {
    global_store()?.get(full_hash, quad_masked)
}

pub(crate) fn put(full_hash: [u8; 32], quad_masked: bool, translated: &Translated) {
    if let Some(store) = global_store() {
        store.put(full_hash, quad_masked, translated);
    }
}

/// Whether the pack on disk holds the program's own translation, by its
/// index alone: such a program is translated without its container being
/// read, so the container's bytes need not wait in memory for it
/// (`super::bytes::release`). (A payload that then fails its digest is
/// translated from the container after all, read back from the store.)
pub(crate) fn holds(full_hash: &[u8; 32]) -> bool {
    global_store().is_some_and(|store| store.on_disk(full_hash))
}

pub(crate) fn flush() {
    if let Some(store) = global_store() {
        store.flush();
        // What the write put on disk is a way back from here on: compute
        // programs that waited for it let their host code go.
        super::bytes::pack_written();
    }
}

/// Whether translations are kept in a pack this run (a cache folder, and
/// `LARP_SHADER_PACK` not off): without one nothing gives host code back.
pub(crate) fn active() -> bool {
    global_store().is_some()
}

/// Whether the pack on disk gives back exactly `code` for the program's own
/// translation (`PackStore::holds_code`).
pub(crate) fn holds_code(full_hash: &[u8; 32], code: &[u8]) -> bool {
    global_store().is_some_and(|store| store.holds_code(full_hash, code))
}

/// The host code of the program's own translation, from the pack
/// (`PackStore::code`).
pub(crate) fn code(full_hash: &[u8; 32]) -> Option<Vec<u8>> {
    global_store()?.code(full_hash)
}

pub(crate) fn flush_soon() {
    let Some(store) = global_store() else {
        return;
    };
    if !store.dirty.load(Ordering::Acquire) {
        return;
    }
    static SENDER: OnceLock<Option<SyncSender<()>>> = OnceLock::new();
    let sender = SENDER.get_or_init(|| {
        let (tx, rx) = sync_channel::<()>(1);
        let spawned = std::thread::Builder::new()
            .name("larp-shader-pack".into())
            .spawn(move || {
                // SAFETY: plain priority adjustment on our own background thread.
                unsafe {
                    use windows::Win32::System::Threading::*;
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                }
                for () in rx {
                    flush();
                }
            });
        match spawned {
            Ok(_) => Some(tx),
            Err(e) => {
                tracing::warn!(error = %e, "shader pack: failed to spawn background flush thread");
                None
            }
        }
    });
    if let Some(tx) = sender {
        let _ = tx.try_send(());
    }
}

/// What the shader table holds in memory, counted by one walk of it
/// ([`census`]): the sums are exact, where the counters they replace
/// (`super::kept`) left out the variants and never went down, and they
/// follow what is let go (`super::bytes`).
///
/// A pair is a count and its bytes. A pair of pairs is the compute programs'
/// and then the others' ("graphics": vertex, pixel and mesh).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Census {
    /// The console containers seen, and their bytes.
    pub(crate) containers: [u64; 2],
    /// Those whose bytes are in memory now, and those bytes: the others'
    /// were let go (`super::bytes`).
    pub(crate) held: [u64; 2],
    /// Those the store on disk is known to hold.
    pub(crate) placed: u64,
    /// The programs' own translations whose host code is in memory, and
    /// that code.
    pub(crate) main: [[u64; 2]; 2],
    /// Compute programs' own translations whose host code was let go, and
    /// its bytes (`super::bytes::Code`): the pack on disk gives it back.
    pub(crate) let_go: [u64; 2],
    /// Quad mask variants (`Shader::quad_translated`).
    pub(crate) quad: [[u64; 2]; 2],
    /// The translations that read through the lists (`Shader::lists_translated`).
    pub(crate) lists: [[u64; 2]; 2],
    /// The host code of the largest translation in memory, variants included.
    pub(crate) largest: u64,
    /// Translations encoded a second time for the pack's next write
    /// (`PackStore::pending`), and those bytes.
    pub(crate) pending: [u64; 2],
}

impl Census {
    /// Counts `shaders`. It reads lengths only, and waits for no translation.
    fn of<'a>(shaders: impl Iterator<Item = &'a super::Shader>) -> Census {
        let mut census = Census::default();
        for shader in shaders {
            let len = shader.original.len() as u64;
            census.containers[0] += 1;
            census.containers[1] += len;
            if shader.original.in_memory().is_some() {
                census.held[0] += 1;
                census.held[1] += len;
            }
            census.placed += u64::from(shader.original.place().is_some());
            let kind = usize::from(shader.stage != "compute");
            let cells = [
                (&shader.translated, &mut census.main),
                (&shader.quad, &mut census.quad),
                (&shader.lists, &mut census.lists),
            ];
            for (cell, sums) in cells {
                // A translation being made now is counted by the next walk.
                let Some(Some(translated)) = cell.get() else { continue };
                let (in_memory, code) = translated.code_sizes();
                if !in_memory {
                    census.let_go[0] += 1;
                    census.let_go[1] += code;
                    continue;
                }
                sums[kind][0] += 1;
                sums[kind][1] += code;
                census.largest = census.largest.max(code);
            }
        }
        census
    }
}

/// Whether a walk is due at `now_ms`, and if so not again for a minute. The
/// caller's own clock reading, so that a caller on the same minute's beat
/// (`crate::shadow::memory_line`) is never a moment early.
fn census_due(next: &AtomicU64, now_ms: u64) -> bool {
    const EVERY_MS: u64 = 60_000;
    let at = next.load(Ordering::Relaxed);
    now_ms >= at && next.compare_exchange(at, now_ms + EVERY_MS, Ordering::Relaxed, Ordering::Relaxed).is_ok()
}

/// The shader table counted, for the minute's memory line; `None` when a
/// walk ran less than a minute before `now_ms` (the caller's clock).
///
/// The table's lock is held only to copy its references out: every creation
/// call of the title takes it (`super::shader_hashed`), and the walk reads
/// some 19,000 entries.
pub(crate) fn census(now_ms: u64) -> Option<Census> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    if !census_due(&NEXT, now_ms) {
        return None;
    }
    let shaders: Vec<Arc<super::Shader>> = {
        let table = super::SHADERS.lock().unwrap_or_else(|e| e.into_inner());
        table.as_ref().map(|shaders| shaders.values().cloned().collect()).unwrap_or_default()
    };
    let mut census = Census::of(shaders.iter().map(|shader| &**shader));
    if let Some(store) = global_store() {
        let pending = store.pending.read().unwrap_or_else(|e| e.into_inner());
        census.pending = [pending.len() as u64, pending.values().map(|bytes| bytes.len() as u64).sum()];
    }
    Some(census)
}

fn encode_root(r: RootType, out: &mut Vec<u8>) {
    match r {
        RootType::Constants => out.push(0),
        RootType::Descriptor => out.push(1),
        RootType::Table => out.push(2),
        RootType::ImmediateSampler => out.push(3),
        RootType::ResourceHeap => out.push(4),
        RootType::SamplerHeap => out.push(5),
        RootType::Other(x) => {
            out.push(6);
            out.extend_from_slice(&x.to_le_bytes());
        }
    }
}

fn encode_resource_type(k: ResourceType, out: &mut Vec<u8>) {
    match k {
        ResourceType::Srv => out.push(0),
        ResourceType::Sampler => out.push(1),
        ResourceType::Cbv => out.push(2),
        ResourceType::Uav => out.push(3),
        ResourceType::Other(x) => {
            out.push(4);
            out.push(x);
        }
    }
}

fn encode_translated(t: &Translated) -> Vec<u8> {
    let mut out = Vec::with_capacity(t.host.dxil.len() + 512);
    let word = |out: &mut Vec<u8>, v: u32| out.extend_from_slice(&v.to_le_bytes());

    word(&mut out, ENCODING_VERSION);

    let s = &t.host;
    let stage = STAGES.iter().position(|&x| x == s.stage).unwrap_or(0) as u32;
    word(&mut out, stage);
    word(&mut out, s.dxil.len() as u32);
    out.extend_from_slice(&s.dxil);

    word(&mut out, s.user_data.len() as u32);
    for u in &s.user_data {
        word(&mut out, u.index);
        out.push(u.slot);
        encode_root(u.root, &mut out);
        word(&mut out, u.dword);
    }

    word(&mut out, s.samplers.len() as u32);
    for sampler in &s.samplers {
        for &v in sampler {
            word(&mut out, v);
        }
    }

    word(&mut out, s.static_samplers.len() as u32);
    for st in &s.static_samplers {
        let [u, v, w] = st.address;
        for val in [
            st.filter,
            u,
            v,
            w,
            st.mip_lod_bias.to_bits(),
            st.max_anisotropy,
            st.comparison,
            st.border,
            st.min_lod.to_bits(),
            st.max_lod.to_bits(),
        ] {
            word(&mut out, val);
        }
    }

    for slots in [&s.root_cbvs, &s.root_srvs, &s.root_uavs] {
        word(&mut out, slots.len() as u32);
        out.extend_from_slice(slots);
    }

    word(&mut out, s.root_indexed_views.len() as u32);
    for view in &s.root_indexed_views {
        out.push(view.table_slot);
        out.push(view.constant_slot);
        word(&mut out, view.constant_dword);
        word(&mut out, view.byte_offset);
        out.push(view.shift);
    }

    word(&mut out, s.half_views.len() as u32);
    for &(slot, dword) in &s.half_views {
        out.push(slot);
        word(&mut out, dword);
    }

    word(&mut out, s.half_accesses);
    for n in s.lds_meetings {
        word(&mut out, n);
    }

    word(&mut out, s.constant_reads.len() as u32);
    for &(slot, dword, end, computed) in &s.constant_reads {
        out.push(slot);
        word(&mut out, dword);
        word(&mut out, end);
        word(&mut out, computed);
    }

    word(&mut out, s.slot_views.len() as u32);
    for &(slot, entry) in &s.slot_views {
        out.push(slot);
        word(&mut out, entry);
    }

    word(&mut out, s.direct_constants.len() as u32);
    for d in &s.direct_constants {
        out.push(d.root_slot);
        out.push(d.table_param);
        word(&mut out, d.entry);
        word(&mut out, d.end);
    }

    word(&mut out, t.used.len() as u32);
    for u in &t.used {
        encode_resource_type(u.kind, &mut out);
        encode_root(u.root, &mut out);
        word(&mut out, u.table_offset_dwords);
        word(&mut out, u.lower_bound);
        word(&mut out, u.stride);
        out.push(u.dwords);
        out.push(u.user_data);
        out.push(u.slot);
    }

    let flags = u8::from(t.stores)
        | (u8::from(t.stores_by_address) << 1)
        | (u8::from(t.stores_images) << 2)
        | (u8::from(t.kills) << 3)
        | (u8::from(t.resource_heap) << 4);
    out.push(flags);

    match t.threads {
        None => out.push(0),
        Some([x, y, z]) => {
            out.push(1);
            word(&mut out, x);
            word(&mut out, y);
            word(&mut out, z);
        }
    }

    out
}

fn decode_translated(bytes: &[u8]) -> Option<Translated> {
    struct Reader<'a>(&'a [u8]);
    impl<'a> Reader<'a> {
        fn take(&mut self, n: usize) -> Option<&'a [u8]> {
            let (head, rest) = self.0.split_at_checked(n)?;
            self.0 = rest;
            Some(head)
        }
        fn byte(&mut self) -> Option<u8> {
            Some(self.take(1)?[0])
        }
        fn word(&mut self) -> Option<u32> {
            Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
        }
        fn list(&mut self) -> Option<Vec<u8>> {
            let n = self.word()? as usize;
            Some(self.take(n)?.to_vec())
        }
        fn root(&mut self) -> Option<RootType> {
            match self.byte()? {
                0 => Some(RootType::Constants),
                1 => Some(RootType::Descriptor),
                2 => Some(RootType::Table),
                3 => Some(RootType::ImmediateSampler),
                4 => Some(RootType::ResourceHeap),
                5 => Some(RootType::SamplerHeap),
                6 => Some(RootType::Other(self.word()?)),
                _ => None,
            }
        }
        fn resource_type(&mut self) -> Option<ResourceType> {
            match self.byte()? {
                0 => Some(ResourceType::Srv),
                1 => Some(ResourceType::Sampler),
                2 => Some(ResourceType::Cbv),
                3 => Some(ResourceType::Uav),
                4 => Some(ResourceType::Other(self.byte()?)),
                _ => None,
            }
        }
    }

    let mut r = Reader(bytes);
    if r.word()? != ENCODING_VERSION {
        return None;
    }

    let stage = *STAGES.get(r.word()? as usize)?;
    let dxil = r.list()?;

    let n = r.word()? as usize;
    let mut user_data = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        user_data.push(UserData {
            index: r.word()?,
            slot: r.byte()?,
            root: r.root()?,
            dword: r.word()?,
        });
    }

    let n = r.word()? as usize;
    let mut samplers = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        samplers.push([r.word()?, r.word()?, r.word()?, r.word()?]);
    }

    let n = r.word()? as usize;
    let mut static_samplers = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        static_samplers.push(StaticSampler {
            filter: r.word()?,
            address: [r.word()?, r.word()?, r.word()?],
            mip_lod_bias: f32::from_bits(r.word()?),
            max_anisotropy: r.word()?,
            comparison: r.word()?,
            border: r.word()?,
            min_lod: f32::from_bits(r.word()?),
            max_lod: f32::from_bits(r.word()?),
        });
    }

    let root_cbvs = r.list()?;
    let root_srvs = r.list()?;
    let root_uavs = r.list()?;

    let n = r.word()? as usize;
    let mut root_indexed_views = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        let table_slot = r.byte()?;
        let constant_slot = r.byte()?;
        let constant_dword = r.word()?;
        let byte_offset = r.word()?;
        let shift = r.byte()?;
        if shift >= 32 {
            return None;
        }
        root_indexed_views.push(RootIndexedView {
            table_slot,
            constant_slot,
            constant_dword,
            byte_offset,
            shift,
        });
    }

    let n = r.word()? as usize;
    let mut half_views = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        half_views.push((r.byte()?, r.word()?));
    }

    let half_accesses = r.word()?;
    let lds_meetings = [r.word()?, r.word()?];

    let n = r.word()? as usize;
    let mut constant_reads = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        constant_reads.push((r.byte()?, r.word()?, r.word()?, r.word()?));
    }

    let n = r.word()? as usize;
    let mut slot_views = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        slot_views.push((r.byte()?, r.word()?));
    }

    let n = r.word()? as usize;
    let mut direct_constants = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        let root_slot = r.byte().filter(|&s| larp_shader::emit::is_direct_constant_slot(s))?;
        let table_param = r.byte()?;
        let entry = r.word()?;
        let end = r.word().filter(|end| (1..=1 << 16).contains(end))?;
        direct_constants.push(DirectConstant { root_slot, table_param, entry, end });
    }

    let n = r.word()? as usize;
    let mut used = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        used.push(UsedResource {
            kind: r.resource_type()?,
            root: r.root()?,
            table_offset_dwords: r.word()?,
            lower_bound: r.word()?,
            stride: r.word()?,
            dwords: r.byte()?,
            user_data: r.byte()?,
            slot: r.byte()?,
        });
    }

    let flags = r.byte()?;
    if flags & !0b1_1111 != 0 {
        return None;
    }
    let stores = flags & 1 != 0;
    let stores_by_address = flags & 2 != 0;
    let stores_images = flags & 4 != 0;
    let kills = flags & 8 != 0;
    let resource_heap = flags & 16 != 0;

    let threads = match r.byte()? {
        0 => None,
        1 => Some([r.word()?, r.word()?, r.word()?]),
        _ => return None,
    };

    r.0.is_empty().then_some(Translated {
        host: HostShader {
            stage,
            dxil,
            user_data,
            samplers,
            static_samplers,
            root_cbvs,
            root_srvs,
            root_uavs,
            root_indexed_views,
            half_views,
            half_accesses,
            lds_meetings,
            constant_reads,
            slot_views,
            direct_constants,
        },
        used,
        stores,
        stores_by_address,
        stores_images,
        threads,
        replaced: false,
        kills,
        resource_heap,
        omm_meta: OnceLock::new(),
        plan: OnceLock::new(),
        code: Default::default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NONCE: AtomicU64 = AtomicU64::new(0);
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let seq = NONCE.fetch_add(1, Ordering::Relaxed);
            let path = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../target")
                .join(format!("larp-pack-test-{}-{nonce}-{seq}", std::process::id()));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn sample_translated(stage: HwStage, dxil_tag: &[u8]) -> Translated {
        Translated {
            host: HostShader {
                stage,
                dxil: dxil_tag.to_vec(),
                user_data: vec![
                    UserData { index: 0, slot: 1, root: RootType::Constants, dword: 2 },
                    UserData { index: 4, slot: 3, root: RootType::Other(u32::MAX), dword: 0 },
                ],
                samplers: vec![[0x1122_3344, 0x5566_7788, 0x99aa_bbcc, 0xddee_ff00]],
                static_samplers: vec![StaticSampler {
                    filter: 0x55,
                    address: [1, 2, 3],
                    mip_lod_bias: -0.25,
                    max_anisotropy: 16,
                    comparison: 4,
                    border: 2,
                    min_lod: 0.0,
                    max_lod: 12.5,
                }],
                root_cbvs: vec![0, 2],
                root_srvs: vec![1, 252],
                root_uavs: vec![3, 253],
                root_indexed_views: vec![RootIndexedView {
                    table_slot: 2,
                    constant_slot: 0,
                    constant_dword: 3,
                    byte_offset: 64,
                    shift: 4,
                }],
                half_views: vec![(1, 16)],
                half_accesses: 7,
                lds_meetings: [2, 5],
                constant_reads: vec![(1, 8, 64, 3)],
                slot_views: vec![(1, u32::MAX)],
                direct_constants: vec![DirectConstant {
                    root_slot: larp_shader::emit::SLOT_DIRECT_BASE,
                    table_param: 2,
                    entry: 5,
                    end: 64,
                }],
            },
            used: vec![
                UsedResource {
                    kind: ResourceType::Srv,
                    root: RootType::Table,
                    table_offset_dwords: 16,
                    lower_bound: 0,
                    stride: 32,
                    dwords: 8,
                    user_data: 1,
                    slot: 2,
                },
                UsedResource {
                    kind: ResourceType::Other(42),
                    root: RootType::Other(99),
                    table_offset_dwords: 0,
                    lower_bound: 4,
                    stride: 16,
                    dwords: 4,
                    user_data: 0,
                    slot: 5,
                },
            ],
            stores: true,
            stores_by_address: false,
            stores_images: true,
            threads: Some([8, 8, 1]),
            replaced: false,
            kills: true,
            resource_heap: true,
            omm_meta: OnceLock::new(),
            plan: OnceLock::new(),
            code: Default::default(),
        }
    }

    fn assert_translated_eq(a: &Translated, b: &Translated) {
        assert_eq!(a.host, b.host);
        assert_eq!(a.used, b.used);
        assert_eq!(a.stores, b.stores);
        assert_eq!(a.stores_by_address, b.stores_by_address);
        assert_eq!(a.stores_images, b.stores_images);
        assert_eq!(a.kills, b.kills);
        assert_eq!(a.resource_heap, b.resource_heap);
        assert_eq!(a.threads, b.threads);
        assert_eq!(a.replaced, b.replaced);
    }

    #[test]
    fn roundtrip_encode_decode_and_pack_persistence() {
        let scratch = Scratch::new();
        let stamp = [0xA5; 32];
        let hash_vs = *blake3::hash(b"vs").as_bytes();
        let hash_ps = *blake3::hash(b"ps").as_bytes();
        let vs = sample_translated(HwStage::Vs, b"DXIL_VS_PAYLOAD");
        let ps = sample_translated(HwStage::Ps, b"DXIL_PS_QUAD_PAYLOAD");

        let direct = decode_translated(&encode_translated(&vs)).expect("direct roundtrip");
        assert_translated_eq(&direct, &vs);

        let writer = PackStore::new(Some(scratch.0.clone()), Some(stamp), true);
        writer.flush();
        assert!(!scratch.0.join(PACK_FILE).exists(), "clean flush is a no-op");

        writer.put(hash_vs, false, &vs);
        writer.put(hash_ps, true, &ps);
        assert_translated_eq(&writer.get(&hash_vs, false).unwrap(), &vs);
        assert!(writer.get(&hash_ps, false).is_none());

        writer.flush();
        assert!(scratch.0.join(PACK_FILE).exists());
        drop(writer);

        let reader = PackStore::new(Some(scratch.0.clone()), Some(stamp), true);
        assert_translated_eq(&reader.get(&hash_vs, false).unwrap(), &vs);
        assert_translated_eq(&reader.get(&hash_ps, true).unwrap(), &ps);
        assert!(reader.get(&hash_vs, true).is_none());

        // Incremental flush merges existing mapped entries with newly added ones.
        let hash_cs = *blake3::hash(b"cs").as_bytes();
        let cs = sample_translated(HwStage::Cs, b"DXIL_CS_PAYLOAD");
        reader.put(hash_cs, false, &cs);
        reader.flush();
        drop(reader);

        let reopened = PackStore::new(Some(scratch.0.clone()), Some(stamp), true);
        assert_translated_eq(&reopened.get(&hash_vs, false).unwrap(), &vs);
        assert_translated_eq(&reopened.get(&hash_ps, true).unwrap(), &ps);
        assert_translated_eq(&reopened.get(&hash_cs, false).unwrap(), &cs);
    }

    /// A rebuild that cannot be published leaves the last valid pack as it
    /// was. Here another process holds the pack open without delete sharing,
    /// so it cannot be moved aside: the pack on disk keeps its bytes (it is
    /// written only through a temporary file and a rename, never truncated),
    /// is mapped and read again, no temporary or old file is left behind, and
    /// the new entry stays pending until a later flush publishes it.
    #[test]
    fn failed_rebuild_keeps_the_last_valid_pack() {
        let scratch = Scratch::new();
        let stamp = [0x5A; 32];
        let hash_vs = *blake3::hash(b"vs-kept").as_bytes();
        let hash_cs = *blake3::hash(b"cs-new").as_bytes();
        let vs = sample_translated(HwStage::Vs, b"DXIL_KEPT");
        let cs = sample_translated(HwStage::Cs, b"DXIL_NEW");
        let path = scratch.0.join(PACK_FILE);

        let store = PackStore::new(Some(scratch.0.clone()), Some(stamp), true);
        store.put(hash_vs, false, &vs);
        store.flush();
        let before = std::fs::read(&path).unwrap();

        let holder = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(&path)
            .unwrap();
        store.put(hash_cs, false, &cs);
        store.flush();
        assert_eq!(std::fs::read(&path).unwrap(), before, "the last valid pack keeps its bytes");
        {
            let mapped = store.mapped.read().unwrap();
            let mapped = mapped.as_ref().expect("the last valid pack is mapped again");
            assert_translated_eq(&mapped.get(&hash_vs, false).unwrap(), &vs);
            assert!(mapped.get(&hash_cs, false).is_none());
        }
        assert!(store.dirty.load(Ordering::Acquire), "the new entry waits for the next flush");
        let leftovers: Vec<_> = std::fs::read_dir(&scratch.0)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .filter(|name| name.as_os_str() != PACK_FILE)
            .collect();
        assert!(leftovers.is_empty(), "left behind: {leftovers:?}");
        drop(holder);

        store.flush();
        drop(store);
        let reopened = PackStore::new(Some(scratch.0.clone()), Some(stamp), true);
        assert_translated_eq(&reopened.get(&hash_vs, false).unwrap(), &vs);
        assert_translated_eq(&reopened.get(&hash_cs, false).unwrap(), &cs);
    }

    #[test]
    fn stamp_mismatch_invalidates_pack() {
        let scratch = Scratch::new();
        let stamp_a = [0x11; 32];
        let stamp_b = [0x22; 32];
        let hash = *blake3::hash(b"shader").as_bytes();
        let vs = sample_translated(HwStage::Vs, b"DXIL_STAMP_A");

        let store_a = PackStore::new(Some(scratch.0.clone()), Some(stamp_a), true);
        store_a.put(hash, false, &vs);
        store_a.flush();
        drop(store_a);

        let store_b = PackStore::new(Some(scratch.0.clone()), Some(stamp_b), true);
        assert!(store_b.get(&hash, false).is_none(), "mismatched stamp must miss");
    }

    #[test]
    fn truncated_and_corrupt_pack_fail_open() {
        let scratch = Scratch::new();
        let stamp = [0x33; 32];
        let hash = *blake3::hash(b"corrupt").as_bytes();
        let cs = sample_translated(HwStage::Cs, b"DXIL_CORRUPT_TEST");

        let store = PackStore::new(Some(scratch.0.clone()), Some(stamp), true);
        store.put(hash, false, &cs);
        store.flush();
        drop(store);

        let pack_path = scratch.0.join(PACK_FILE);
        let original = std::fs::read(&pack_path).unwrap();

        // Corrupt last payload byte -> payload digest check fails open.
        let mut bad_payload = original.clone();
        *bad_payload.last_mut().unwrap() ^= 0xFF;
        std::fs::write(&pack_path, &bad_payload).unwrap();
        let reader = PackStore::new(Some(scratch.0.clone()), Some(stamp), true);
        assert!(reader.get(&hash, false).is_none());
        drop(reader);

        // Corrupt index byte -> index digest check fails open.
        let mut bad_index = original.clone();
        bad_index[HEADER_LEN + 5] ^= 0xFF;
        std::fs::write(&pack_path, &bad_index).unwrap();
        let reader = PackStore::new(Some(scratch.0.clone()), Some(stamp), true);
        assert!(reader.get(&hash, false).is_none());
        drop(reader);

        // Truncate file -> fails open without panic.
        std::fs::write(&pack_path, &original[..original.len() - 1]).unwrap();
        let reader = PackStore::new(Some(scratch.0.clone()), Some(stamp), true);
        assert!(reader.get(&hash, false).is_none());
        drop(reader);

        // Truncate header -> fails open without panic.
        std::fs::write(&pack_path, &original[..32]).unwrap();
        let reader = PackStore::new(Some(scratch.0.clone()), Some(stamp), true);
        assert!(reader.get(&hash, false).is_none());
    }

    #[test]
    fn pack_switch_off_disables_pack_and_writes_nothing() {
        assert!(!pack_switch(Some("0")));
        assert!(!pack_switch(Some(" 0 ")));
        assert!(!pack_switch(Some("off")));
        assert!(!pack_switch(Some("OFF")));
        assert!(pack_switch(Some("1")));
        assert!(pack_switch(None));

        let scratch = Scratch::new();
        let stamp = [0x44; 32];
        let hash = *blake3::hash(b"disabled").as_bytes();
        let vs = sample_translated(HwStage::Vs, b"DXIL_DISABLED");

        let disabled = PackStore::new(Some(scratch.0.clone()), Some(stamp), pack_switch(Some("0")));
        disabled.put(hash, false, &vs);
        assert!(disabled.get(&hash, false).is_none());
        disabled.flush();
        assert!(!scratch.0.join(PACK_FILE).exists());
    }

    /// A container of `len` bytes in the shader table, its content its own.
    fn table_shader(stage: &'static str, tag: &str, len: usize) -> Arc<super::super::Shader> {
        let mut bytes = format!("pack census test: {tag} ").into_bytes();
        assert!(bytes.len() <= len);
        bytes.resize(len, 0x5c);
        super::super::shader(stage, &bytes)
    }

    #[test]
    fn census_sums_are_exact_and_split_by_kind() {
        let compute = table_shader("compute", "compute", 100);
        let pixel = table_shader("pixel", "pixel", 200);
        let vertex = table_shader("vertex", "vertex", 300);
        let untranslated = table_shader("mesh", "never translated", 400);
        let refused = table_shader("compute", "does not translate", 500);
        assert!(compute.translated.set(Some(sample_translated(HwStage::Cs, &[1; 1000]))).is_ok());
        assert!(compute.lists.set(Some(sample_translated(HwStage::Cs, &[2; 70]))).is_ok());
        assert!(pixel.translated.set(Some(sample_translated(HwStage::Ps, &[3; 2000]))).is_ok());
        assert!(pixel.quad.set(Some(sample_translated(HwStage::Ps, &[4; 2500]))).is_ok());
        assert!(vertex.translated.set(Some(sample_translated(HwStage::Vs, &[5; 30]))).is_ok());
        assert!(vertex.lists.set(Some(sample_translated(HwStage::Vs, &[6; 40]))).is_ok());
        assert!(refused.translated.set(None).is_ok());

        let all = [&compute, &pixel, &vertex, &untranslated, &refused];
        let census = Census::of(all.iter().map(|shader| &***shader));
        assert_eq!(
            census,
            Census {
                containers: [5, 100 + 200 + 300 + 400 + 500],
                held: [5, 100 + 200 + 300 + 400 + 500],
                placed: 0,
                main: [[1, 1000], [2, 2000 + 30]],
                let_go: [0, 0],
                quad: [[0, 0], [1, 2500]],
                lists: [[1, 70], [1, 40]],
                largest: 2500,
                pending: [0, 0],
            }
        );
        assert_eq!(Census::of(std::iter::empty()), Census::default());
    }

    #[test]
    fn census_walks_at_most_once_a_minute_by_the_callers_clock() {
        let next = AtomicU64::new(0);
        assert!(census_due(&next, 5_000), "the first report walks");
        assert!(!census_due(&next, 5_001));
        assert!(!census_due(&next, 64_999));
        // The caller's next beat is a minute after its last, by the same reading.
        assert!(census_due(&next, 65_000));
        assert!(!census_due(&next, 65_000));
        assert!(census_due(&next, 500_000));
    }

    /// A compute program's host code goes only once the pack on disk gives
    /// the same bytes back, and comes back from it unchanged.
    #[test]
    fn compute_code_is_let_go_only_after_the_packs_write_and_comes_back_identical() {
        let scratch = Scratch::new();
        let stamp = [0x3C; 32];
        let hash = *blake3::hash(b"let go: compute").as_bytes();
        let dxil: Vec<u8> = (0..70_000u32).map(|i| (i * 31 % 251) as u8).collect();
        let store = PackStore::new(Some(scratch.0.clone()), Some(stamp), true);
        let in_pack = |key: &[u8; 32], code: &[u8]| store.holds_code(key, code);

        // As `Shader::translated` does: into the pack's next write, then managed.
        let mut t = sample_translated(HwStage::Cs, &dxil);
        store.put(hash, false, &t);
        super::super::bytes::manage_in("compute", hash, &mut t, true);
        assert!(t.host.dxil.is_empty(), "moved to where it can be let go");
        assert_eq!(t.code_sizes(), (true, dxil.len() as u64));
        assert!(*t.code.get_from(&t.host.dxil, |_| unreachable!("in memory")).unwrap() == *dxil);

        // Before its pipeline exists nothing goes, whatever the pack holds.
        assert!(t.code.release(|_, _| true));
        assert_eq!(t.code_sizes(), (true, dxil.len() as u64));

        // The pipeline is made while the pack has the translation only for
        // its next write: that is no way back, the code stays and waits.
        assert!(store.code(&hash).is_none() && !store.holds_code(&hash, &dxil));
        assert!(!t.code.made(in_pack), "waits for the pack's write");
        assert!(!t.code.release(in_pack));
        assert_eq!(t.code_sizes(), (true, dxil.len() as u64));
        // A reader meanwhile shares it, and keeps its share past the letting go.
        let reader = t.code.get_from(&t.host.dxil, |_| unreachable!("in memory")).unwrap();

        // Written: asked again, as after `flush`, it goes.
        store.flush();
        assert!(store.holds_code(&hash, &dxil));
        assert!(t.code.release(in_pack));
        assert_eq!(t.code_sizes(), (false, dxil.len() as u64));
        assert!(*reader == *dxil, "a reader's share outlives the letting go");
        drop(reader);

        // A second pipeline: brought back from the pack, the same bytes, and
        // not kept in memory again.
        let back = t.code.get_from(&t.host.dxil, |key| store.code(key)).expect("the pack gives it back");
        assert!(*back == *dxil, "other bytes than were let go");
        assert_eq!(t.code_sizes(), (false, dxil.len() as u64));
        drop(store);
        // Also from the pack as another start maps it.
        let reopened = PackStore::new(Some(scratch.0.clone()), Some(stamp), true);
        assert!(reopened.code(&hash).as_deref() == Some(&dxil[..]));
        assert!(*t.code.get_from(&t.host.dxil, |key| reopened.code(key)).unwrap() == *dxil);

        // A pack that no longer has it, or has code of another length: the
        // reader goes without, it is not handed other bytes.
        assert!(t.code.get_from(&t.host.dxil, |_| None).is_none());
        assert!(t.code.get_from(&t.host.dxil, |_| Some(dxil[1..].to_vec())).is_none());
        let mut changed = dxil.clone();
        changed[40_000] ^= 1;
        assert!(t.code.get_from(&t.host.dxil, |_| Some(changed)).is_none(), "other code of the same length");

        // A write that could not map the pack again leaves no view of it:
        // it is mapped again for code that is nowhere else.
        *reopened.mapped.write().unwrap() = None;
        assert!(reopened.get(&hash, false).is_none());
        assert!(reopened.code(&hash).as_deref() == Some(&dxil[..]));
        let other = PackStore::new(Some(scratch.0.clone()), Some([0x3D; 32]), true);
        assert!(other.code(&hash).is_none(), "a pack of another translator is not read");
    }

    /// What the pack cannot give back is never managed, so it cannot go:
    /// `keep`, no pack, other stages, replaced programs. And code the pack
    /// holds differently is never let go.
    #[test]
    fn code_the_pack_cannot_give_back_is_never_let_go() {
        let scratch = Scratch::new();
        let stamp = [0x4C; 32];
        let hash = *blake3::hash(b"let go: never").as_bytes();
        let dxil = b"let go: the translator's code".to_vec();
        let store = PackStore::new(Some(scratch.0.clone()), Some(stamp), true);
        let stays = |t: &Translated| {
            // Nothing was moved, the pipeline's making changes nothing, and a
            // reader gets the translation's own bytes without asking the pack.
            assert!(t.host.dxil == dxil);
            assert!(t.code.made(|_, _| true) && t.code.release(|_, _| true));
            assert_eq!(t.code_sizes(), (true, dxil.len() as u64));
            assert!(matches!(
                t.code.get_from(&t.host.dxil, |_| unreachable!("never asked")),
                Some(super::super::bytes::Held::Own(code)) if code == &dxil[..]
            ));
        };

        // `LARP_SHADER_BYTES=keep`, the pack off, no cache folder.
        let mut kept = sample_translated(HwStage::Cs, &dxil);
        super::super::bytes::manage_in("compute", hash, &mut kept, false);
        stays(&kept);
        // Graphics stages: their pipelines are made again, linked and rewritten from this.
        for (name, stage) in [("vertex", HwStage::Vs), ("pixel", HwStage::Ps), ("mesh", HwStage::Ms)] {
            let mut graphics = sample_translated(stage, &dxil);
            super::super::bytes::manage_in(name, hash, &mut graphics, true);
            stays(&graphics);
        }
        // A replaced program: the pack holds the translator's code, not the replacement's.
        let mut replaced = sample_translated(HwStage::Cs, &dxil);
        replaced.replaced = true;
        super::super::bytes::manage_in("compute", hash, &mut replaced, true);
        stays(&replaced);

        // The pack on disk holds other code under this hash, or only the
        // quad mask variant's: managed, but it stays in memory for the run.
        let stale = sample_translated(HwStage::Cs, b"let go: what an earlier run stored");
        let other = *blake3::hash(b"let go: variant only").as_bytes();
        store.put(hash, false, &stale);
        store.put(other, true, &sample_translated(HwStage::Cs, &dxil));
        store.flush();
        for key in [hash, other] {
            let mut t = sample_translated(HwStage::Cs, &dxil);
            super::super::bytes::manage_in("compute", key, &mut t, true);
            assert!(!t.code.made(|key, code| store.holds_code(key, code)));
            assert!(!t.code.release(|key, code| store.holds_code(key, code)));
            assert_eq!(t.code_sizes(), (true, dxil.len() as u64));
        }
        // With the pack switched off nothing on disk counts.
        let off = PackStore::new(Some(scratch.0.clone()), Some(stamp), false);
        assert!(!off.holds_code(&hash, b"let go: what an earlier run stored") && off.code(&hash).is_none());
        assert!(store.holds_code(&hash, b"let go: what an earlier run stored"));
    }

    /// The census follows what is let go.
    #[test]
    fn census_counts_let_go_code_and_containers_apart() {
        let compute = table_shader("compute", "let go, counted", 600);
        let mut t = sample_translated(HwStage::Cs, &[9; 4000]);
        super::super::bytes::manage_in("compute", compute.full_hash, &mut t, true);
        assert!(compute.translated.set(Some(t)).is_ok());
        let pixel = table_shader("pixel", "kept, counted", 50);
        assert!(pixel.translated.set(Some(sample_translated(HwStage::Ps, &[8; 70]))).is_ok());
        let all = [&compute, &pixel];
        let count = || Census::of(all.iter().map(|shader| &***shader));
        let before = Census {
            containers: [2, 650],
            held: [2, 650],
            main: [[1, 4000], [1, 70]],
            largest: 4000,
            ..Census::default()
        };
        assert_eq!(count(), before);

        // The store has the compute program's container and its translation
        // is decided; its pipeline is made and the pack holds its code.
        compute.original.stored_at(8);
        assert!(super::super::bytes::release_in(&compute, true, || false));
        assert!(compute.translated.get().unwrap().as_ref().unwrap().code.made(|_, _| true));
        assert_eq!(
            count(),
            Census {
                held: [1, 50],
                placed: 1,
                main: [[0, 0], [1, 70]],
                let_go: [1, 4000],
                largest: 70,
                ..before
            }
        );
    }
    /// A program whose pipeline is made before the pack's write waits for
    /// that write, and is asked again after it.
    #[test]
    fn a_pipeline_made_before_the_packs_write_waits_for_it() {
        let scratch = Scratch::new();
        let store = PackStore::new(Some(scratch.0.clone()), Some([0x5C; 32]), true);
        let in_pack = |key: &[u8; 32], code: &[u8]| store.holds_code(key, code);
        let waiting = Mutex::new(Vec::new());
        let waits = || waiting.lock().unwrap().len();
        let dxil = [7u8; 3000];

        let shader = table_shader("compute", "wait: for the write", 64);
        let mut t = sample_translated(HwStage::Cs, &dxil);
        store.put(shader.full_hash, false, &t);
        super::super::bytes::manage_in("compute", shader.full_hash, &mut t, true);
        assert!(shader.translated.set(Some(t)).is_ok());
        let in_memory = || shader.translated.get().unwrap().as_ref().unwrap().code_sizes().0;

        // Made while the pack has it only for its next write: it waits, once.
        super::super::bytes::pipeline_made_in(&shader, &waiting, in_pack);
        super::super::bytes::pipeline_made_in(&shader, &waiting, in_pack);
        assert!(in_memory() && waits() == 1);
        // Asked with the pack unchanged (a write that failed): it still waits.
        super::super::bytes::pack_written_in(&waiting, in_pack);
        assert!(in_memory() && waits() == 1);
        // Written: it goes, and no longer waits.
        store.flush();
        super::super::bytes::pack_written_in(&waiting, in_pack);
        assert!(!in_memory() && waits() == 0);

        // One the pack on disk has already goes when its pipeline is made.
        let later = table_shader("compute", "wait: already written", 64);
        let mut t = sample_translated(HwStage::Cs, &dxil);
        let reader = PackStore::new(Some(scratch.0.clone()), Some([0x5C; 32]), true);
        reader.put(later.full_hash, false, &t);
        reader.flush();
        super::super::bytes::manage_in("compute", later.full_hash, &mut t, true);
        assert!(later.translated.set(Some(t)).is_ok());
        super::super::bytes::pipeline_made_in(&later, &waiting, |key, code| reader.holds_code(key, code));
        assert!(!later.translated.get().unwrap().as_ref().unwrap().code_sizes().0 && waits() == 0);

        // Nothing waits for a program with no translation, or with code that is not managed.
        let none = table_shader("compute", "wait: does not translate", 64);
        assert!(none.translated.set(None).is_ok());
        super::super::bytes::pipeline_made_in(&none, &waiting, |_, _| false);
        let kept = table_shader("compute", "wait: kept", 64);
        assert!(kept.translated.set(Some(sample_translated(HwStage::Cs, &dxil))).is_ok());
        super::super::bytes::pipeline_made_in(&kept, &waiting, |_, _| false);
        assert!(waits() == 0 && kept.translated.get().unwrap().as_ref().unwrap().code_sizes() == (true, 3000));
    }
}
