//! Shader bytes that need not stay in memory for the whole run
//! (`LARP_SHADER_BYTES`).
//!
//! The shader table (`super::SHADERS`) forgets no program, and until 1.3.58
//! it kept every program's bytes too: the console containers as the title
//! passed them (188 MB of 19,162 measured) for readers that almost never
//! come once a program is translated. Every container the title's pipelines
//! use is also in the store on disk (`created-shaders.bin`,
//! `super::created`), so its bytes are let go once the store has them and
//! the program's own translation no longer waits for them, and are read
//! back by their place in the store for the few later readers
//! ([`original`]): a variant's translation the pack lacks, the capture
//! metadata of an alpha-tested pipeline.
//!
//! What is never let go: a container the store does not hold (no cache
//! folder, the structure builder's programs, a save that has not run yet),
//! one whose own translation is in neither the pack nor memory yet (it is
//! about to be read), and one a pipeline keeps for good ([`kept`]).
//!
//! The translations' host code is the larger part (402 MB of 8,103
//! measured). A compute program's is read once, to make its one pipeline,
//! and the pack on disk (`super::pack`) holds the same bytes: it is let go
//! once that pipeline exists and the pack's file has it, and brought back
//! from the pack should a pipeline be made from it again ([`Code`]). The
//! graphics programs' stays: their pipelines are made again and again.
//!
//! `LARP_SHADER_BYTES=keep` lets nothing go and reads nothing back.
//!
//! Nothing here is part of a cache's identity: it changes where bytes wait,
//! not what is translated or made.

use std::ffi::OsStr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use super::Shader;

/// Why every byte stays in memory for the run, `None` when bytes are let
/// go. A word that is neither warns and means the default
/// (`larp_core::switch::word_in`).
///
/// A diagnostics build reads the containers again at every translation
/// (its counts of lanes and killed quads) and names pipelines by them, and
/// `LARP_SHADER_SAVE` writes each one out when it is translated: both
/// would read every container back.
fn keeps(value: Option<&OsStr>, diagnostics: bool, saving: bool) -> Option<&'static str> {
    if larp_core::switch::word_in("LARP_SHADER_BYTES", value, &["keep", "drop"]) == Some("keep") {
        Some("LARP_SHADER_BYTES=keep")
    } else if diagnostics {
        Some("a diagnostics build reads them again")
    } else if saving {
        Some("LARP_SHADER_SAVE writes them out")
    } else {
        None
    }
}

/// `LARP_SHADER_BYTES`, read once ([`keeps`]).
pub(crate) fn kept_why() -> Option<&'static str> {
    static KEEPS: OnceLock<Option<&'static str>> = OnceLock::new();
    *KEEPS.get_or_init(|| {
        let keeps = keeps(
            std::env::var_os("LARP_SHADER_BYTES").as_deref(),
            cfg!(feature = "diagnostics"),
            std::env::var_os("LARP_SHADER_SAVE").is_some(),
        );
        match keeps {
            None => tracing::info!(
                "shader bytes: let go once the store or the pack on disk gives them back (LARP_SHADER_BYTES=keep \
                 keeps them all in memory)"
            ),
            Some(why) => tracing::info!("shader bytes: all kept in memory for the whole run ({why})"),
        }
        keeps
    })
}

/// Whether shader bytes are let go where a way back exists.
pub(crate) fn let_go() -> bool {
    kept_why().is_none()
}

/// No place: the store has no record of the container.
const NOWHERE: u64 = u64::MAX;

/// A console container's bytes as the title passed them: in memory, or let
/// go and in the store on disk.
pub(crate) struct Original {
    len: usize,
    /// The bytes while they are in memory. A reader takes a reference of
    /// its own, so letting go never takes them from under one.
    held: Mutex<Option<Arc<[u8]>>>,
    /// Where the store on disk has them, as the offset of their record's
    /// length word (`created::Stored`), or [`NOWHERE`].
    place: AtomicU64,
    /// Never let go again ([`Original::keep`]).
    kept: AtomicBool,
}

impl Original {
    /// Of `bytes`, copied into memory; `place` where the store has them.
    pub(crate) fn held(bytes: &[u8], place: Option<u64>) -> Original {
        Original {
            len: bytes.len(),
            held: Mutex::new(Some(Arc::from(bytes))),
            place: AtomicU64::new(place.unwrap_or(NOWHERE)),
            kept: AtomicBool::new(false),
        }
    }

    /// Of `len` bytes the store has at `place`, none of them in memory.
    pub(crate) fn stored(len: usize, place: u64) -> Original {
        Original { len, held: Mutex::new(None), place: AtomicU64::new(place), kept: AtomicBool::new(false) }
    }

    /// For a container just seen, `bytes` at hand: no copy of them is made
    /// when they would be let go at once (`spare`), the store having them at
    /// `place`.
    pub(crate) fn seen(bytes: &[u8], place: Option<u64>, spare: impl FnOnce() -> bool) -> Original {
        match place {
            Some(place) if spare() => Original::stored(bytes.len(), place),
            _ => Original::held(bytes, place),
        }
    }

    /// The container's length, in memory or not.
    pub(crate) fn len(&self) -> usize {
        self.len
    }

    /// The bytes if they are in memory.
    pub(crate) fn in_memory(&self) -> Option<Arc<[u8]>> {
        self.held.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Where the store has them.
    pub(crate) fn place(&self) -> Option<u64> {
        Some(self.place.load(Relaxed)).filter(|&place| place != NOWHERE)
    }

    /// The store has them at `place`.
    pub(crate) fn stored_at(&self, place: u64) {
        self.place.store(place, Relaxed);
    }

    /// Lets the bytes go, if the store has them and nothing keeps them.
    /// Whether they were in memory until now.
    fn release(&self) -> bool {
        if self.kept.load(Relaxed) || self.place().is_none() {
            return false;
        }
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        // Asked again under the lock, where `keep` sets it.
        !self.kept.load(Relaxed) && held.take().is_some()
    }

    /// Keeps `bytes` in memory from here on, whatever [`Original::release`]
    /// is asked later.
    fn keep(&self, bytes: &Arc<[u8]>) {
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        self.kept.store(true, Relaxed);
        held.get_or_insert_with(|| Arc::clone(bytes));
    }
}

/// Containers read back from the store: how many times, their bytes, the
/// time in all and the longest single read, in ns.
static READ_BACK: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// Readers that went without: the bytes were let go and neither their place
/// in the store nor a walk of it gave them back.
static REFUSED: AtomicU64 = AtomicU64::new(0);

/// Walks of the whole store for a container not found at its place
/// (`created::Stored::rescan`).
static RESCANS: AtomicU64 = AtomicU64::new(0);

/// Time spent reading the two flags of a compute program from its bytes when
/// it is first seen (`super::shader_hashed`), in ns: paid lazily before 1.3.58, at
/// the title's first pipeline with it.
pub(crate) static FLAGS_NS: AtomicU64 = AtomicU64::new(0);

/// A walk of the store was needed.
pub(crate) fn rescanned() {
    RESCANS.fetch_add(1, Relaxed);
}

/// What reading containers back has cost so far, for the minute's memory
/// line: reads, their bytes, ns in all, the longest in ns, refusals, walks of
/// the store, and the ns spent on flags when programs were first seen.
pub(crate) fn read_back_counts() -> [u64; 7] {
    [
        READ_BACK[0].load(Relaxed),
        READ_BACK[1].load(Relaxed),
        READ_BACK[2].load(Relaxed),
        READ_BACK[3].load(Relaxed),
        REFUSED.load(Relaxed),
        RESCANS.load(Relaxed),
        FLAGS_NS.load(Relaxed),
    ]
}

/// The bytes of `shader`'s container: from memory, or read back from the
/// run's store by their place there, checked against the program's full
/// hash. `None` when they cannot be had, which is said: what asked goes
/// without (each reader says what that means for it).
///
/// Never from the title's own memory (it may have freed or reused what it
/// passed), and never from the per-entry shader cache (that holds
/// translations, not containers).
pub(crate) fn original(shader: &Shader) -> Option<Arc<[u8]>> {
    original_from(shader, super::created::stored())
}

/// [`original`] with the store named (`None`: the run has no cache folder).
pub(crate) fn original_from(shader: &Shader, store: Option<&super::created::Stored>) -> Option<Arc<[u8]>> {
    if let Some(bytes) = shader.original.in_memory() {
        return Some(bytes);
    }
    let began = Instant::now();
    let read = shader
        .original
        .place()
        .zip(store)
        .and_then(|(place, store)| store.read(&shader.full_hash, shader.original.len(), place));
    let Some((bytes, place)) = read else {
        // Not once for each of thousands if the store itself is gone: the
        // minute's line counts every one.
        const SAID: u64 = 64;
        let refused = REFUSED.fetch_add(1, Relaxed);
        if refused < SAID {
            tracing::warn!(
                stage = shader.stage,
                hash = %shader.hash,
                length = shader.original.len(),
                "shader bytes: this program's console bytes were let go and the store on disk does not give them \
                 back (changed or removed since?); what asked for them goes without. LARP_SHADER_BYTES=keep keeps \
                 them all in memory"
            );
        }
        if refused + 1 == SAID {
            tracing::warn!("shader bytes: further refusals are only counted, in the minute's memory line");
        }
        return None;
    };
    // (A walk may have found them elsewhere in the file.)
    shader.original.stored_at(place);
    let ns = u64::try_from(began.elapsed().as_nanos()).unwrap_or(u64::MAX);
    READ_BACK[0].fetch_add(1, Relaxed);
    READ_BACK[1].fetch_add(bytes.len() as u64, Relaxed);
    READ_BACK[2].fetch_add(ns, Relaxed);
    READ_BACK[3].fetch_max(ns, Relaxed);
    Some(bytes)
}

/// [`original`], and the bytes stay in memory from here on: for the stages
/// of a pipeline whose making reads them every time (a mesh program whose
/// outputs are linked to its pixel program's inputs, and that pixel
/// program).
pub(crate) fn kept(shader: &Shader) -> Option<Arc<[u8]>> {
    let bytes = original(shader)?;
    shader.original.keep(&bytes);
    Some(bytes)
}

/// The store has `shader`'s container at `place` (it was found there at the
/// start, or a save has written and synced it there).
pub(crate) fn stored(shader: &Shader, place: u64) {
    shader.original.stored_at(place);
    release(shader);
}

/// Lets `shader`'s console bytes go if a way back exists and nothing is
/// about to read them: asked when the store is known to have them
/// ([`stored`]) and when the program's own translation is decided
/// (`Shader::translated`).
pub(crate) fn release(shader: &Shader) {
    release_in(shader, let_go(), || super::pack::holds(&shader.full_hash));
}

/// [`release`], with the switch and the pack's answer given: `in_pack` says
/// whether the pack on disk holds the program's own translation, which then
/// never reads the container.
pub(crate) fn release_in(shader: &Shader, let_go: bool, in_pack: impl FnOnce() -> bool) -> bool {
    if !let_go || shader.original.place().is_none() {
        return false;
    }
    // Decided either way: a program that does not translate is not tried again.
    (shader.translated.get().is_some() || in_pack()) && shader.original.release()
}

/// A translation's host code where it may be let go: a compute program's
/// own, about 249 MB of the 402 MB of translations measured. The host reads
/// it once, to make the program's one pipeline (compute pipelines are kept
/// for the run once made, `make::Pending`), and the pack on disk holds the
/// same bytes, so it goes once that pipeline exists and the pack is known to
/// give it back ([`pipeline_made`], [`pack_written`]).
///
/// Every other translation keeps its code in `host.dxil` for the run, and
/// this is then empty ([`Code::default`]): a graphics program's (its
/// pipelines are made again after eviction, and linked or rewritten from
/// it), a replaced program's and one read through the lists (the pack holds
/// neither), a variant's, and anything translated with the pack off, with
/// no cache folder or under `LARP_SHADER_BYTES=keep`.
#[derive(Default)]
pub(crate) struct Code {
    /// The program's full hash, by which the pack gives the code back;
    /// `None` where the code is not managed here.
    key: Option<[u8; 32]>,
    len: usize,
    /// The code while it is in memory. A reader takes a reference of its
    /// own ([`Held`]), so it never goes from under a creation call.
    held: Mutex<Option<Arc<Vec<u8>>>>,
    /// The hash of the code, taken as it is let go: what the pack gives
    /// back later is handed on only if it is still these bytes.
    sum: OnceLock<blake3::Hash>,
    /// The program's pipeline exists.
    made: AtomicBool,
}

/// Host code held for as long as a reader uses it: a translation's own,
/// which stays for the run, or a share of code that may be let go meanwhile.
pub(crate) enum Held<'a> {
    Own(&'a [u8]),
    Shared(Arc<Vec<u8>>),
}

impl std::ops::Deref for Held<'_> {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match self {
            Held::Own(code) => code,
            Held::Shared(code) => code,
        }
    }
}

/// Host code brought back from the pack for another pipeline: times, bytes,
/// ns in all.
static BROUGHT_BACK: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// Pipelines not made because their program's code was let go and the pack
/// did not give it back.
static CODE_REFUSED: AtomicU64 = AtomicU64::new(0);

/// Compute programs whose pipeline is made but whose code the pack on disk
/// does not hold yet: it only waits for the pack's next write
/// (`pack::flush`), after which [`pack_written`] asks again.
static WAITING: Mutex<Vec<Arc<Shader>>> = Mutex::new(Vec::new());

/// For the minute's memory line: host code brought back from the pack
/// (times, bytes, ns), pipelines refused for want of it, and programs
/// waiting for the pack's write to let theirs go.
pub(crate) fn code_counts() -> [u64; 5] {
    [
        BROUGHT_BACK[0].load(Relaxed),
        BROUGHT_BACK[1].load(Relaxed),
        BROUGHT_BACK[2].load(Relaxed),
        CODE_REFUSED.load(Relaxed),
        WAITING.lock().unwrap_or_else(|e| e.into_inner()).len() as u64,
    ]
}

impl Code {
    /// The host code for a reader: `own` (the translation's `host.dxil`)
    /// where it is not managed here; else from memory, or brought back from
    /// the pack by the program's hash. `None`, which is said, when the pack
    /// does not give it back: the pipeline that asked is not made.
    pub(crate) fn get<'a>(&self, own: &'a [u8]) -> Option<Held<'a>> {
        self.get_from(own, super::pack::code)
    }

    /// [`Code::get`], with the pack's answer given by `bring`.
    pub(crate) fn get_from<'a>(
        &self,
        own: &'a [u8],
        bring: impl FnOnce(&[u8; 32]) -> Option<Vec<u8>>,
    ) -> Option<Held<'a>> {
        let Some(key) = &self.key else {
            return Some(Held::Own(own));
        };
        if let Some(code) = self.held.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            return Some(Held::Shared(code));
        }
        let began = Instant::now();
        // The pack checks its payload's digest. That it is still the code that was let go
        // (a pack written again since, by another start of the game, say) is ours to check.
        let same = |code: &Vec<u8>| code.len() == self.len && self.sum.get() == Some(&blake3::hash(code));
        let Some(code) = bring(key).filter(same) else {
            // (Said for the first of them, counted for all, as for the containers.)
            if CODE_REFUSED.fetch_add(1, Relaxed) < 64 {
                let hash = blake3::Hash::from_bytes(*key).to_hex();
                tracing::warn!(
                    hash = &hash[..16],
                    length = self.len,
                    "shader bytes: this compute program's host code was let go and the pack on disk does not give \
                     it back (changed or removed since?); the pipeline that needs it is not made. \
                     LARP_SHADER_BYTES=keep keeps it all in memory"
                );
            }
            return None;
        };
        let ns = u64::try_from(began.elapsed().as_nanos()).unwrap_or(u64::MAX);
        BROUGHT_BACK[0].fetch_add(1, Relaxed);
        BROUGHT_BACK[1].fetch_add(code.len() as u64, Relaxed);
        BROUGHT_BACK[2].fetch_add(ns, Relaxed);
        // Not kept: the pipeline it is for is the rare second one.
        Some(Held::Shared(Arc::new(code)))
    }

    /// Whether the host code is in memory, and its length; `own` is the
    /// length of the translation's `host.dxil`, where it is when it is not
    /// managed here.
    pub(crate) fn sizes(&self, own: usize) -> (bool, u64) {
        match &self.key {
            None => (true, own as u64),
            Some(_) => (self.held.lock().unwrap_or_else(|e| e.into_inner()).is_some(), self.len as u64),
        }
    }

    /// The program's pipeline exists: the code is let go if `in_pack` says
    /// the pack on disk holds these very bytes ([`Code::release`]). False
    /// when it has to wait for the pack's write; true also for code that is
    /// not managed here, and for a pipeline said to be made before.
    pub(crate) fn made(&self, in_pack: impl FnOnce(&[u8; 32], &[u8]) -> bool) -> bool {
        if self.key.is_none() || self.made.swap(true, Relaxed) {
            return true;
        }
        self.release(in_pack)
    }

    /// Lets the code go if the program's pipeline exists and `in_pack` says
    /// the pack on disk holds these very bytes. Whether nothing is left to
    /// do for it: false only while the pack's write is still to come.
    pub(crate) fn release(&self, in_pack: impl FnOnce(&[u8; 32], &[u8]) -> bool) -> bool {
        let Some(key) = &self.key else { return true };
        if !self.made.load(Relaxed) {
            return true;
        }
        // A share of our own over the comparison, not the lock.
        let Some(code) = self.held.lock().unwrap_or_else(|e| e.into_inner()).clone() else {
            return true;
        };
        if !in_pack(key, &code) {
            return false;
        }
        // Before it goes, so that a reader never finds neither.
        self.sum.get_or_init(|| blake3::hash(&code));
        drop(code);
        // (Counted by the walk of the shader table, `pack::Census`.)
        self.held.lock().unwrap_or_else(|e| e.into_inner()).take();
        true
    }
}

/// Puts the host code of `translated`, the own translation of the `stage`
/// program with `full_hash`, where it can be let go later ([`Code`]), if it
/// is one the pack gives back: a compute program's, its code the
/// translator's (not a replacement's), made with the pack in use.
pub(crate) fn manage(stage: &str, full_hash: [u8; 32], translated: &mut super::Translated) {
    manage_in(stage, full_hash, translated, let_go() && super::pack::active());
}

/// [`manage`], with the switch and the pack's state given.
pub(crate) fn manage_in(stage: &str, full_hash: [u8; 32], translated: &mut super::Translated, on: bool) {
    if !on || stage != "compute" || translated.replaced {
        return;
    }
    let code = std::mem::take(&mut translated.host.dxil);
    translated.code = Code {
        key: Some(full_hash),
        len: code.len(),
        held: Mutex::new(Some(Arc::new(code))),
        sum: OnceLock::new(),
        made: AtomicBool::new(false),
    };
}

/// The compute pipeline of `shader` is made and kept: its translation's
/// host code is let go now if the pack on disk holds it, or when the pack
/// has been written with it ([`pack_written`]).
pub(crate) fn pipeline_made(shader: &Arc<Shader>) {
    pipeline_made_in(shader, &WAITING, super::pack::holds_code);
}

/// [`pipeline_made`], with the list of those that wait and the pack's
/// answer given.
pub(crate) fn pipeline_made_in(
    shader: &Arc<Shader>,
    waiting: &Mutex<Vec<Arc<Shader>>>,
    in_pack: impl FnOnce(&[u8; 32], &[u8]) -> bool,
) {
    let Some(Some(translated)) = shader.translated.get() else { return };
    if !translated.code.made(in_pack) {
        waiting.lock().unwrap_or_else(|e| e.into_inner()).push(Arc::clone(shader));
    }
}

/// The pack was written (`pack::flush`): what waited for it is asked again.
/// One that still is not in the pack (translated after the write began, or
/// the write failed) waits for the next.
pub(crate) fn pack_written() {
    pack_written_in(&WAITING, super::pack::holds_code);
}

/// [`pack_written`], with the list of those that wait and the pack's answer
/// given.
pub(crate) fn pack_written_in(waiting: &Mutex<Vec<Arc<Shader>>>, in_pack: impl Fn(&[u8; 32], &[u8]) -> bool) {
    let asked = std::mem::take(&mut *waiting.lock().unwrap_or_else(|e| e.into_inner()));
    if asked.is_empty() {
        return;
    }
    // Outside the lock: each is compared with the pack's bytes.
    let still: Vec<Arc<Shader>> = asked
        .into_iter()
        .filter(|shader| {
            let Some(Some(translated)) = shader.translated.get() else { return false };
            !translated.code.release(&in_pack)
        })
        .collect();
    waiting.lock().unwrap_or_else(|e| e.into_inner()).extend(still);
}

#[cfg(test)]
impl Shader {
    /// The container's bytes, for the tests that compare them with a file's.
    pub(crate) fn container(&self) -> Arc<[u8]> {
        self.original().expect("the test's shader has its bytes, in memory or in its store")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A console compute container with one root parameter of four dwords
    /// at user-data index `user_data`, `user_sgprs` user registers, and
    /// `name` among its bytes. Written out by the layouts `larp_shader`'s
    /// `native.rs` reads (no fixture of the title's is kept in the tree).
    fn compute_container(user_data: u8, user_sgprs: u32, name: &[u8]) -> Vec<u8> {
        fn word(bytes: &mut [u8], at: usize, value: u32) {
            bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        fn qword(bytes: &mut [u8], at: usize, value: u64) {
            bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
        }
        // The FSSM payload: six graphics slots (absent), the compute record,
        // its stage data, one layout entry, then the code (one `s_endpgm`).
        const RECORD: usize = 0x68;
        const STAGE_DATA: usize = RECORD + 0x54;
        const LAYOUT: usize = STAGE_DATA + 0x34;
        const CODE: usize = LAYOUT + 20;
        let code = 0xBF81_0000_u32.to_le_bytes();
        let mut payload = vec![0; CODE];
        qword(&mut payload, 0, 6);
        for slot in [0x08, 0x10, 0x18, 0x20, 0x28, 0x30, 0x48] {
            qword(&mut payload, slot, 0xDEAD_BEEF_DEAD_BEEF);
        }
        qword(&mut payload, 0x60, RECORD as u64);
        qword(&mut payload, RECORD, CODE as u64);
        qword(&mut payload, RECORD + 8, code.len() as u64);
        word(&mut payload, RECORD + 0x14, 1 << 5);
        qword(&mut payload, RECORD + 0x28, LAYOUT as u64);
        word(&mut payload, RECORD + 0x38, 1);
        word(&mut payload, RECORD + 0x50, 4);
        // `COMPUTE_PGM_RSRC2`: the user registers are its bits 1 to 5.
        word(&mut payload, STAGE_DATA + 0x24, user_sgprs << 1);
        for axis in 0..3 {
            word(&mut payload, STAGE_DATA + 0x28 + 4 * axis, 8);
        }
        word(&mut payload, LAYOUT + 8, 4);
        payload[LAYOUT + 16] = user_data;
        payload.extend(code);

        let mut fssm = b"FSSM".to_vec();
        fssm.extend(0x101_u32.to_le_bytes());
        fssm.extend((payload.len() as u64).to_le_bytes());
        fssm.extend(payload);
        let mut compressed = vec![0; zlib_rs::compress_bound(fssm.len())];
        let (packed, status) = zlib_rs::compress_slice(&mut compressed, &fssm, zlib_rs::DeflateConfig::new(3));
        assert_eq!(status, zlib_rs::ReturnCode::Ok);

        // The container: one `DXIL` part, whose `XDAT` table has one entry of
        // native code (`XBCH`, the packed payload).
        const PART: usize = 36;
        const DATA: usize = PART + 8;
        const XDAT: usize = DATA + 24;
        const BLOB: usize = XDAT + 24;
        let mut container = vec![0; BLOB];
        container[..4].copy_from_slice(b"DXBC");
        word(&mut container, 20, 1);
        word(&mut container, 28, 1);
        word(&mut container, 32, PART as u32);
        container[PART..PART + 4].copy_from_slice(b"DXIL");
        word(&mut container, DATA, 0x50066);
        container[DATA + 8..DATA + 12].copy_from_slice(b"DXIL");
        word(&mut container, DATA + 12, 0x106);
        container[XDAT..XDAT + 4].copy_from_slice(b"XDAT");
        word(&mut container, XDAT + 4, 1);
        word(&mut container, XDAT + 8, 0x24);
        word(&mut container, XDAT + 12, 0x0d);
        word(&mut container, XDAT + 16, (BLOB - DATA) as u32);
        word(&mut container, XDAT + 20, (24 + packed.len()) as u32);
        container.extend(b"XBCH");
        container.extend(3_u32.to_le_bytes());
        container.extend((packed.len() as u64).to_le_bytes());
        container.extend((fssm.len() as u64).to_le_bytes());
        container.extend_from_slice(packed);
        container.extend_from_slice(name);
        let size = container.len().next_multiple_of(4);
        container.resize(size, 0);
        word(&mut container, 24, size as u32);
        word(&mut container, PART + 4, (size - DATA) as u32);
        word(&mut container, DATA + 4, ((size - DATA) / 4) as u32);
        container
    }

    /// Both flags were read lazily from the container before 1.3.58, each
    /// time a pipeline was created with it; now once, when it is first seen.
    /// The answers are the ones the lazy readers gave, also after the bytes
    /// are gone.
    #[test]
    fn flags_read_when_a_program_is_first_seen_are_the_lazy_ones() {
        const MAPPINGS: &[u8] = b"\0CS_ComputeBlendshapeMappings_1234_Wrapped\0";
        // The structure builder's arrangement: two registers hold the table's
        // address, the parameter is at user-data index 16 (`larp_shader::spill`).
        let builders = compute_container(16, 2, b"\0flags test: spilled\0");
        let plain = compute_container(0, 4, b"\0flags test: in registers\0");
        let mappings = compute_container(0, 4, MAPPINGS);
        let as_vertex = compute_container(16, 2, b"\0flags test: spilled, passed as a vertex stage\0");
        let junk = b"flags test: not a container, CS_ComputeBlendshapeMappings".to_vec();
        // The containers are what they are meant to be: parsed as the lazy reader parsed them.
        assert!(super::super::spilled(&builders) && super::super::spilled(&as_vertex));
        assert!(!super::super::spilled(&plain) && !super::super::spilled(&mappings) && !super::super::spilled(&junk));

        for (stage, bytes, builder, initializer) in [
            ("compute", &builders, true, false),
            ("compute", &plain, false, false),
            ("compute", &mappings, false, true),
            ("compute", &junk, false, true),
            // Only a compute program is asked either question.
            ("vertex", &as_vertex, false, false),
        ] {
            let shader = super::super::shader(stage, bytes);
            // What the lazy readers computed, from the same bytes.
            let lazy_builder = stage == "compute" && super::super::spilled(bytes);
            let lazy_initializer = stage == "compute" && super::super::make::initializes_mappings(bytes);
            assert_eq!((lazy_builder, lazy_initializer), (builder, initializer), "{stage} {}", shader.hash);
            assert_eq!((shader.builder, shader.initializer), (builder, initializer), "{stage} {}", shader.hash);
            assert_eq!(super::super::of_builder(std::slice::from_ref(&shader)), builder);
            // With its bytes let go the answers stand: nothing reads them again.
            shader.original.stored_at(8);
            assert!(shader.original.release());
            assert!(shader.original.in_memory().is_none());
            assert_eq!(super::super::of_builder(std::slice::from_ref(&shader)), builder);
            assert_eq!(shader.initializer, initializer);
        }
    }

    #[test]
    fn the_switch_keeps_everything_only_when_asked_or_when_something_reads_every_container() {
        let said = |word: &str| keeps(Some(OsStr::new(word)), false, false);
        assert_eq!(said("keep"), Some("LARP_SHADER_BYTES=keep"));
        assert_eq!(said(" Keep "), Some("LARP_SHADER_BYTES=keep"));
        assert_eq!(said("drop"), None);
        assert_eq!(said(""), None);
        // Neither word: warned about, and the default.
        assert_eq!(said("1"), None);
        assert_eq!(keeps(None, false, false), None);
        assert!(keeps(None, true, false).is_some(), "a diagnostics build");
        assert!(keeps(None, false, true).is_some(), "LARP_SHADER_SAVE");
        assert_eq!(keeps(Some(OsStr::new("drop")), true, true), Some("a diagnostics build reads them again"));
    }

    #[test]
    fn keep_never_lets_go_and_the_default_only_with_a_way_back() {
        let bytes = b"bytes test: a container that may be let go";
        let shader = super::super::shader("pixel", bytes);
        // No cache folder, or not saved yet: the store has no place for it.
        assert!(!release_in(&shader, true, || true));
        shader.original.stored_at(8);
        // `LARP_SHADER_BYTES=keep`: as before, whatever else holds.
        assert!(!release_in(&shader, false, || true));
        assert!(shader.original.in_memory().as_deref() == Some(&bytes[..]));
        // Its own translation is in neither the pack nor memory: about to be read.
        assert!(!release_in(&shader, true, || false));
        assert!(shader.original.in_memory().is_some());
        // The pack on disk has its translation: let go, once.
        assert!(release_in(&shader, true, || true));
        assert!(!release_in(&shader, true, || true));
        assert!(shader.original.in_memory().is_none());
        assert_eq!((shader.original.len(), shader.original.place()), (bytes.len(), Some(8)));

        // Its translation decided this run (here: it does not translate) is
        // as good as the pack's: nothing will read the container for it.
        let decided = super::super::shader("pixel", b"bytes test: translated this run");
        decided.original.stored_at(8);
        assert!(!release_in(&decided, true, || false));
        assert!(decided.translated.set(None).is_ok());
        assert!(!release_in(&decided, false, || false), "keep");
        assert!(release_in(&decided, true, || false));
    }

    #[test]
    fn bytes_a_pipeline_keeps_are_never_let_go_again() {
        let held = Original::held(b"kept", Some(8));
        let bytes = held.in_memory().unwrap();
        held.keep(&bytes);
        assert!(!held.release());
        assert!(held.in_memory().is_some());
        // Let go already when the pipeline asks: what it read back stays.
        let gone = Original::stored(4, 8);
        assert!(gone.in_memory().is_none());
        gone.keep(&bytes);
        assert!(gone.in_memory().as_deref() == Some(&b"kept"[..]));
        assert!(!gone.release());
        assert!(gone.in_memory().is_some());
    }

    #[test]
    fn a_container_seen_with_a_way_back_is_not_copied() {
        // Read from the store, its translation in the pack: nothing in memory.
        let spared = Original::seen(b"seen", Some(12), || true);
        assert!(spared.in_memory().is_none());
        assert_eq!((spared.len(), spared.place()), (4, Some(12)));
        // Read from the store, still to be translated: in memory, place known.
        let waits = Original::seen(b"seen", Some(12), || false);
        assert!(waits.in_memory().as_deref() == Some(&b"seen"[..]));
        assert_eq!(waits.place(), Some(12));
        // Passed by the title: in memory, and the pack is not even asked.
        let passed = Original::seen(b"seen", None, || unreachable!("no place, nothing to spare"));
        assert!(passed.in_memory().is_some());
        assert_eq!(passed.place(), None);
        // A reader's bytes outlive the letting go.
        let reader = waits.in_memory().unwrap();
        assert!(waits.release());
        assert_eq!(&*reader, b"seen");
    }
}
