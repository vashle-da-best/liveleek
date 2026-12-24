//! Pipeline states. Both descriptions start as on PC: the root signature,
//! then the shader stages (five for graphics, one for compute); streams
//! carry the rest of the graphics state as subobjects of the standard
//! types.
//!
//! Host pipelines are made on a pipeline's first draw, not at creation:
//! The title creates some 60,000 pipelines in its first 20
//! seconds and draws with a few dozen (decision 0007, step 3). Shader
//! containers are shared by content hash and translated once, on first
//! use (decision 0003).
//!
//! shortcut: only vertex plus pixel pipelines from streams and compute
//! pipelines get host pipelines; mesh, tessellation and geometry stages,
//! and the plain graphics description, keep their containers only. The 32-byte
//! packet after the header stays zero: titles only copy it inline, which
//! our null command-list limits keep from running.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::collections::HashMap;
use std::mem::offset_of;
use std::sync::{Arc, Mutex, OnceLock};

use crate::object::{self, E_INVALIDARG, HRESULT, Iid, Object, PIPELINE, Table, This, guid};
use crate::resource::PAGEABLE_IIDS;

const PIPELINE_IIDS: [Iid; 4] = [
    guid(
        0x765a30f3,
        0xf624,
        0x4c6f,
        [0xa8, 0x28, 0xac, 0xe9, 0x48, 0x62, 0x24, 0x45],
    ),
    PAGEABLE_IIDS[0],
    PAGEABLE_IIDS[1],
    PAGEABLE_IIDS[2],
];

#[repr(C)]
pub(crate) struct Bytecode {
    code: *const u8,
    size: usize,
}

#[repr(C)]
pub(crate) struct GraphicsHead {
    root: This,
    /// Vertex, pixel, domain, hull, geometry.
    stages: [Bytecode; 5],
}

#[repr(C)]
pub(crate) struct ComputeHead {
    root: This,
    stage: Bytecode,
}

/// A shader container a title passed, shared by every pipeline with the
/// same bytes.
pub(crate) struct Shader {
    pub(crate) stage: &'static str,
    /// The first 8 bytes of its BLAKE3, as logged.
    pub(crate) hash: String,
    pub(crate) full_hash: [u8; 32],
    /// The container's bytes: in memory, or let go and read back from the
    /// store on disk ([`Shader::original`]).
    original: bytes::Original,
    translated: OnceLock<Option<Translated>>,
    /// A pixel program's quad mask variant ([`Shader::quad_translated`]).
    quad: OnceLock<Option<Translated>>,
    /// A compute program the stand-in for the indirect light follows
    /// (`crate::ambient`).
    pub(crate) ambient: Option<crate::ambient::Role>,
    /// Precomputed diffuse-light descriptor slot for `Role::Resolve` (Series S
    /// checkerboard variants use `(1, 184)` instead of `(1, 176)`).
    pub(crate) ambient_light: (u8, u32),
    /// Part of the title's culling chain, by its program's name (`crate::cullfirst`).
    pub(crate) cull: bool,
    /// Whether this compute shader is one of the ray-tracing structure builder's
    /// ([`of_builder`]). Read from its bytes when it is first seen
    /// ([`shader_hashed`]), like the flags above: the bytes may be let go later.
    builder: bool,
    /// Whether this compute shader fills the title's blend shape mappings
    /// (`make::initializes_mappings`), read as [`Shader::builder`] is.
    pub(crate) initializer: bool,
    /// Its translation that reads every table constant view through the lists
    /// ([`Shader::lists_translated`]).
    lists: OnceLock<Option<Translated>>,
}

impl std::fmt::Debug for Shader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.stage, self.hash)
    }
}

/// Every container seen, by full content hash.
static SHADERS: Mutex<Option<HashMap<[u8; 32], Arc<Shader>>>> = Mutex::new(None);

/// For the memory lines: containers seen and their bytes, translations
/// made and the bytes of their host code. They only go up: what is let go
/// since (`bytes`) is counted by a walk of the table (`pack::Census`).
static KEPT: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// What the shader table keeps in memory: containers and their bytes,
/// translations and their bytes.
#[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
pub(crate) fn kept() -> [u64; 4] {
    use std::sync::atomic::Ordering::Relaxed;
    [
        KEPT[0].load(Relaxed),
        KEPT[1].load(Relaxed),
        KEPT[2].load(Relaxed),
        KEPT[3].load(Relaxed),
    ]
}

/// The shared container for `bytes`.
fn shader(stage: &'static str, bytes: &[u8]) -> Arc<Shader> {
    shader_hashed(stage, bytes, blake3::hash(bytes), None)
}

/// Whether the container `bytes` holds a compute program with a spilled
/// user-data table: one of the structure builder's ([`of_builder`]).
fn spilled(bytes: &[u8]) -> bool {
    use larp_shader::{Container, FourCC};
    let Ok(c) = Container::parse(bytes) else {
        return false;
    };
    c.part(FourCC::DXIL)
        .and_then(|part| larp_shader::native_programs(part.data).ok())
        .is_some_and(|programs| programs.iter().any(larp_shader::spill::is_spilled))
}

/// `full` was computed from these bytes, not from a pipeline's short recorded name.
/// `place` is where the run's store on disk has them, for bytes read from it
/// (`created::ListedShaders::resolve`): the way back that lets them go
/// (`bytes::Original`).
fn shader_hashed(stage: &'static str, bytes: &[u8], full: blake3::Hash, place: Option<u64>) -> Arc<Shader> {
    let key = *full.as_bytes();
    let known = SHADERS.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|shaders| shaders.get(&key).cloned());
    let shader = known.unwrap_or_else(|| {
        // Everything its bytes say is read now, while they are at hand, and
        // outside the table's lock: a compute program's are parsed.
        let began = std::time::Instant::now();
        let compute = stage == "compute";
        let fresh = Arc::new(Shader {
            stage,
            hash: full.to_hex()[..16].to_owned(),
            full_hash: key,
            original: bytes::Original::seen(bytes, place, || bytes::let_go() && pack::holds(&key)),
            translated: OnceLock::new(),
            quad: OnceLock::new(),
            ambient: compute.then(|| crate::ambient::role(bytes)).flatten(),
            ambient_light: crate::ambient::light_at(bytes),
            cull: crate::cullfirst::of_container(stage, bytes),
            builder: compute && spilled(bytes),
            initializer: compute && make::initializes_mappings(bytes),
            lists: OnceLock::new(),
        });
        if compute {
            let ns = u64::try_from(began.elapsed().as_nanos()).unwrap_or(u64::MAX);
            bytes::FLAGS_NS.fetch_add(ns, std::sync::atomic::Ordering::Relaxed);
        }
        let mut shaders = SHADERS.lock().unwrap_or_else(|e| e.into_inner());
        // (Another thread may have put the same container in meanwhile: its entry stands.)
        let entry = shaders.get_or_insert_with(HashMap::new).entry(key).or_insert_with(|| {
            KEPT[0].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            KEPT[1].fetch_add(bytes.len() as u64, std::sync::atomic::Ordering::Relaxed);
            fresh
        });
        Arc::clone(entry)
    });
    // Also for one the title passed before the store's copy was resolved.
    if let Some(place) = place {
        bytes::stored(&shader, place);
    }
    shader
}

/// A translated shader and the console resources its code reads.
pub(crate) struct Translated {
    pub(crate) host: larp_shader::emit::HostShader,
    pub(crate) used: Vec<larp_shader::UsedResource>,
    /// Whether the shader's code can store to buffer memory ([`stores`]);
    /// true when its code is not known.
    pub(crate) stores: bool,
    /// Whether it can store through raw addresses ([`stores_by_address`]);
    /// true when its code is not known.
    pub(crate) stores_by_address: bool,
    /// Whether it can store to textures through unordered access
    /// ([`stores_images`]); true when its code is not known.
    pub(crate) stores_images: bool,
    /// A compute program's thread-group size on the console (`numthreads`;
    /// a host group runs one console group, whatever its own size).
    pub(crate) threads: Option<[u32; 3]>,
    /// Its code is a replacement's (`crate::shader_replace`), not the translation's.
    pub(crate) replaced: bool,
    /// Pixel shader uses `discard` (`db_shader_control` kill bit).
    pub(crate) kills: bool,
    /// Whether any native program declares `RootType::ResourceHeap`.
    pub(crate) resource_heap: bool,
    /// Lazily analyzed IR/stream-header metadata for OMM capture.
    pub(crate) omm_meta: OnceLock<omm_meta::OmmStageMeta>,
    /// Binding plan derived from this translated shader, initialized lazily
    /// after any `shader_replace::apply` mutation and shared across pipelines.
    plan: OnceLock<Arc<host::Plan>>,
    /// Where `host.dxil` went if this is a translation whose host code may
    /// be let go once its pipeline is made (`bytes::Code`); `host.dxil` is
    /// then empty, and [`Translated::code`] is how the code is read.
    code: bytes::Code,
}

impl Translated {
    /// The host code, held by the reader for as long as it uses it:
    /// `host.dxil`, or for a translation whose code may be let go
    /// (`bytes::Code`) a share of it, brought back from the pack if it went.
    /// `None`, said there, when it cannot be had.
    pub(crate) fn code(&self) -> Option<bytes::Held<'_>> {
        self.code.get(&self.host.dxil)
    }

    /// Whether its host code is in memory, and the code's length
    /// (`bytes::Code::sizes`).
    pub(crate) fn code_sizes(&self) -> (bool, u64) {
        self.code.sizes(self.host.dxil.len())
    }

    /// Returns the shared binding [`host::Plan`] for this shader, building it
    /// once on first use (after any `shader_replace::apply` mutation).
    pub(crate) fn plan(&self) -> Arc<host::Plan> {
        Arc::clone(self.plan.get_or_init(|| Arc::new(host::Plan::of(self))))
    }
}

impl Shader {
    /// The container's bytes as the title passed them: from memory, or read
    /// back from the store on disk once they were let go
    /// (`bytes::original`). `None`, said there, when they cannot be had.
    /// The reader holds them for as long as it uses them.
    pub(crate) fn original(&self) -> Option<Arc<[u8]>> {
        bytes::original(self)
    }

    /// [`Shader::original`], and the bytes stay in memory from here on
    /// (`bytes::kept`).
    pub(crate) fn original_kept(&self) -> Option<Arc<[u8]>> {
        bytes::kept(self)
    }

    /// Static IR-based OMM capture metadata, computed on demand when an
    /// alpha-tested pipeline builds its [`host::OmmHookBinding`].
    pub(crate) fn omm_meta(&self) -> Option<&omm_meta::OmmStageMeta> {
        self.translated().map(|t| {
            t.omm_meta.get_or_init(|| {
                // Without its bytes: what a container that does not parse gets.
                self.original()
                    .map_or_else(omm_meta::OmmStageMeta::default, |container| omm_meta::analyze_container(&container))
            })
        })
    }
    /// The translation, made on first use; a shader that does not
    /// translate is logged once.
    #[inline(always)]
    pub(crate) fn translated(&self) -> Option<&Translated> {
        if let Some(t) = self.translated.get() {
            return t.as_ref();
        }
        self.translated_slow()
    }

    #[cold]
    #[inline(never)]
    fn translated_slow(&self) -> Option<&Translated> {
        let translated = timed(
            &self.translated,
            || {
                let zone = larp_tracy::zone!("shader translation", "{} {}", self.stage, self.hash);
                // A program with a replacement: its views read as the replacement's code reads
                // them, through the lists (`shader_replace::has`).
                let lists = crate::shader_replace::has(&self.hash, self.stage);
                let mut done = translate_shader(self, false, lists);
                drop(zone);
                // A program that does not translate, with a replacement whose interface is made
                // from the console layout (`shader_replace::without_translation`).
                let mut without = false;
                if let Err(e) = &done
                    && let Some(t) =
                        self.original().and_then(|container| untranslated(&container, &self.hash, self.stage))
                {
                    tracing::debug!(
                        stage = self.stage,
                        hash = %self.hash,
                        error = %e,
                        "shader: does not translate, its replacement is used without a translation"
                    );
                    done = Ok(t);
                    without = true;
                }
                // `LARP_SHADER_SAVE=<dir>`: each shader as the title gave it (`.cdxil`) and as
                // translated (`.dxil`), by the hash crash reports name it with
                if let Some(dir) = std::env::var_os("LARP_SHADER_SAVE") {
                    let dir = std::path::PathBuf::from(dir);
                    let _ = std::fs::create_dir_all(&dir);
                    let stem = format!("{}.{}", self.hash, self.stage);
                    // (In memory: with this set no container is let go, `bytes::kept_why`.)
                    if let Some(container) = self.original() {
                        let _ = std::fs::write(dir.join(format!("{stem}.cdxil")), &container);
                    }
                    if let Ok(t) = &done {
                        let _ = std::fs::write(dir.join(format!("{stem}.dxil")), &t.host.dxil);
                    }
                }
                // Our own code for the program in place of the translation's, its bindings the
                // translation's (`shader_replace`); after the save, which keeps the translator's
                // output.
                match &mut done {
                    Ok(t) => {
                        let applied = crate::shader_replace::apply(&self.hash, self.stage, &mut t.host);
                        t.replaced = applied.is_some();
                        if without && applied.is_none() {
                            done = Err("it does not translate, and its replacement was refused".to_owned());
                        }
                    }
                    Err(_) => crate::shader_replace::untranslated(&self.hash, self.stage),
                }
                if let Ok(t) = &done {
                    crate::halves::translated(&self.hash, self.stage, &t.host);
                    #[cfg(feature = "diagnostics")]
                    if let [made, left] = t.host.lds_meetings
                        && made + left > 0
                    {
                        use std::sync::atomic::Ordering::Relaxed;
                        LDS_MEETINGS[0].fetch_add(1, Relaxed);
                        LDS_MEETINGS[1].fetch_add(u64::from(made), Relaxed);
                        LDS_MEETINGS[2].fetch_add(u64::from(left), Relaxed);
                        tracing::debug!(
                            hash = %self.hash,
                            made,
                            left,
                            "console waves in two host waves: LDS meetings made, and left out where no LDS write lies \
                             since they met"
                        );
                    }
                    KEPT[2].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    KEPT[3].fetch_add(t.host.dxil.len() as u64, std::sync::atomic::Ordering::Relaxed);
                }
                match &done {
                    Ok(t) => tracing::trace!(
                        stage = self.stage,
                        hash = %self.hash,
                        user_data = t.host.user_data.len(),
                        samplers = t.host.samplers.len(),
                        "shader: translated"
                    ),
                    Err(e) => tracing::warn!(
                        stage = self.stage,
                        hash = %self.hash,
                        error = %e,
                        "shader: does not translate, its pipelines' draws are dropped"
                    ),
                }
                if let Some(e) = larp_shader::emit::live_quads_fell_back() {
                    tracing::debug!(
                        hash = %self.hash,
                        error = %e,
                        "killed lanes: leave at the kill in this program, which does not translate with them going on \
                         with their quad"
                    );
                }
                // (A diagnostics build lets no container go, `bytes::kept_why`: both reads below are from memory.)
                #[cfg(feature = "diagnostics")]
                if done.is_ok() && self.stage == "pixel" {
                    let kills = self.original().map_or(0, |container| larp_shader::emit::live_quad_kills(&container));
                    if kills > 0 {
                        use std::sync::atomic::Ordering::Relaxed;
                        LIVE_QUADS[0].fetch_add(1, Relaxed);
                        LIVE_QUADS[1].fetch_add(kills as u64, Relaxed);
                        tracing::trace!(hash = %self.hash, kills, "killed lanes go on with their quad");
                    }
                }
                #[cfg(feature = "diagnostics")]
                if done.is_ok()
                    && let Some(container) = self.original()
                {
                    use std::sync::atomic::Ordering::Relaxed;
                    for (k, n) in larp_shader::emit::lane_reads(&container).into_iter().enumerate() {
                        if n > 0 {
                            LANE_READS[2 * k].fetch_add(1, Relaxed);
                            LANE_READS[2 * k + 1].fetch_add(n as u64, Relaxed);
                        }
                    }
                }
                // From here its host code can be let go once its pipeline is made, if it is a
                // compute program's as the pack holds it (`bytes::manage`): not one read through
                // the lists, which the pack never holds.
                if !lists && let Ok(t) = &mut done {
                    bytes::manage(self.stage, self.full_hash, t);
                }
                done.ok()
            },
        );
        // Its own translation is decided: nothing is about to read the container.
        bytes::release(self);
        translated
    }

    /// A pixel program's quad mask variant, made on first use: its translation
    /// that begins by killing the pixels the draw's quad sample mask leaves out
    /// and is depth-tested after it runs
    /// (`larp_shader::emit::translate_quad_masked`). None for other stages, for
    /// a program that does not translate, and for one whose code is a
    /// replacement's (a replacement has no variant): its draws with a quad
    /// sample mask are drawn whole. Each is said once.
    #[inline(always)]
    pub(crate) fn quad_translated(&self) -> Option<&Translated> {
        if let Some(t) = self.quad.get() {
            return t.as_ref();
        }
        self.quad_translated_slow()
    }

    #[cold]
    #[inline(never)]
    fn quad_translated_slow(&self) -> Option<&Translated> {
        timed(
            &self.quad,
            || {
                if self.stage != "pixel" || self.translated()?.replaced {
                    if self.stage == "pixel" {
                        tracing::warn!(
                            hash = %self.hash,
                            "quad mask variant: none for a replaced pixel program, its draws with a quad sample \
                             mask are drawn whole"
                        );
                    }
                    return None;
                }
                let zone = larp_tracy::zone!("shader translation (quad mask variant)", "{}", self.hash);
                let done = translate_shader(self, true, false);
                drop(zone);
                match done {
                    Ok(t) => {
                        // Only for the two counts below: a variant served from the pack reads
                        // no container, and none is read back for a line nobody prints.
                        let first = (cfg!(feature = "diagnostics") || tracing::enabled!(tracing::Level::TRACE))
                            && self.original().is_some_and(|container| depth_first(&container));
                        let stores = t.stores || t.stores_images;
                        tracing::trace!(
                            hash = %self.hash,
                            depth_tested_first_on_the_console = first,
                            stores,
                            "quad mask variant: translated"
                        );
                        #[cfg(feature = "diagnostics")]
                        crate::draw::quad_variant_translated(first, stores);
                        Some(t)
                    }
                    Err(e) => {
                        tracing::warn!(
                            hash = %self.hash,
                            error = %e,
                            "quad mask variant: does not translate, draws with a quad sample mask are drawn whole"
                        );
                        None
                    }
                }
            },
        )
    }

    /// The translation that reads every table constant view through the lists
    /// (`larp_shader::emit::translate_with_lists`), made on first use: for a
    /// pipeline whose stages' root SRVs of those views pass the root signature's
    /// 64 dwords (`host::bindings`).
    #[inline(always)]
    pub(crate) fn lists_translated(&self) -> Option<&Translated> {
        if let Some(t) = self.lists.get() {
            return t.as_ref();
        }
        self.lists_translated_slow()
    }

    #[cold]
    #[inline(never)]
    fn lists_translated_slow(&self) -> Option<&Translated> {
        timed(&self.lists, || {
            translate_shader(self, false, true)
                .inspect_err(|e| tracing::warn!(hash = %self.hash, error = %e, "shader: no translation through the lists"))
                .ok()
        })
    }
}

/// The time taken to have a shader's translation (or its quad mask
/// variant's), in ns since the start: by the thread that made it (with the
/// cache's read and the console program's parse; a variant's includes its
/// program's translation where that was made for it), and by threads that
/// waited for another's to be made. Read by the "host pipelines: all made" line.
pub(crate) static TRANSLATION_NS: [std::sync::atomic::AtomicU64; 2] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// `cell`'s translation, made by `init` on first use, its time counted in
/// [`TRANSLATION_NS`] unless it was there already.
fn timed(cell: &OnceLock<Option<Translated>>, init: impl FnOnce() -> Option<Translated>) -> Option<&Translated> {
    if let Some(t) = cell.get() {
        return t.as_ref();
    }
    let began = std::time::Instant::now();
    let mut made_here = false;
    let t = cell.get_or_init(|| {
        made_here = true;
        init()
    });
    let ns = u64::try_from(began.elapsed().as_nanos()).unwrap_or(u64::MAX);
    TRANSLATION_NS[usize::from(!made_here)].fetch_add(ns, std::sync::atomic::Ordering::Relaxed);
    t.as_ref()
}

/// Whether the console depth-tests the pixel program of `container` before it
/// runs (its depth control's test-before-the-program bit, 12, with no depth,
/// stencil or coverage export, bits 0 to 2 and 8). For the diagnostics'
/// counts: the translation declares such a program early depth and stencil
/// to the host unless its outputs' kinds forbid it (`larp_shader`
/// `lower::early_depth`), and its quad mask variant does not.
fn depth_first(container: &[u8]) -> bool {
    use larp_shader::{Container, FourCC, HwStage, native::StageIo};
    let Some(programs) = Container::parse(container)
        .ok()
        .and_then(|c| larp_shader::native_programs(c.part(FourCC::DXIL)?.data).ok())
    else {
        return false;
    };
    programs.iter().any(|p| {
        matches!((p.stage, &p.io), (HwStage::Ps, StageIo::Ps { db_shader_control, .. })
            if db_shader_control & 1 << 12 != 0 && db_shader_control & (0b111 | 1 << 8) == 0)
    })
}

/// The pixel stage of the quad mask variant of a pipeline that has none, for
/// its first stage `first` (`larp_shader::emit::quad_mask_ps`): it reads
/// nothing of the title's and stores nothing.
pub(crate) fn quad_mask_stage(first: &Shader) -> Option<Arc<Shader>> {
    let host = match larp_shader::emit::quad_mask_ps(&first.translated()?.code()?) {
        Ok(host) => host,
        Err(e) => {
            tracing::warn!(first = %first.hash, error = %e, "quad mask variant: no pixel stage made");
            return None;
        }
    };
    let translated = OnceLock::new();
    let _ = translated.set(Some(Translated {
        host,
        used: Vec::new(),
        stores: false,
        stores_by_address: false,
        stores_images: false,
        threads: None,
        replaced: false,
        kills: false,
        resource_heap: false,
        omm_meta: OnceLock::new(),
        plan: OnceLock::new(),
        code: Default::default(),
    }));
    Some(Arc::new(Shader {
        stage: "pixel",
        // (not a program's hash: nothing is found by it)
        hash: format!("{}-quad-mask", first.hash),
        full_hash: [0; 32],
        original: bytes::Original::held(&[], None),
        translated,
        quad: OnceLock::new(),
        ambient: None,
        ambient_light: crate::ambient::LIGHT,
        cull: first.cull,
        builder: false,
        initializer: false,
        lists: OnceLock::new(),
    }))
}

/// For a program that does not translate, what its replacement binds when
/// the folder has one with an interface (`shader_replace::without_translation`),
/// and the console resources its code reads, as [`translate`] gives them.
fn untranslated(container: &[u8], hash: &str, stage: &str) -> Option<Translated> {
    use larp_shader::{Container, FourCC};
    let c = Container::parse(container).ok()?;
    let programs = larp_shader::native_programs(c.part(FourCC::DXIL)?.data).ok()?;
    use larp_shader::HwStage;
    let native = programs.iter().find(|p| matches!(p.stage, HwStage::Vs | HwStage::Ps | HwStage::Ms | HwStage::Cs))?;
    let host = crate::shader_replace::without_translation(hash, stage, native)?;
    Some(native_half(host, programs))
}

/// The translation of `shader`, or with `quad_masked` its quad mask variant
/// (`larp_shader::emit::translate_quad_masked`), or with `lists` the one that
/// reads every table constant view through the lists
/// (`larp_shader::emit::translate_with_lists`); served from [`pack`] when `!lists`.
fn translate_shader(shader: &Shader, quad_masked: bool, lists: bool) -> Result<Translated, String> {
    use larp_shader::{Container, FourCC};
    // The translation depends on it (a view index past a capped heap).
    crate::descriptor::host::probe_view_limit();
    if !lists && let Some(translated) = pack::get(&shader.full_hash, quad_masked) {
        return Ok(translated);
    }
    // Held until the translation is made (`Shader::original` says why they could be missing).
    let container = shader.original().ok_or_else(|| "its console bytes cannot be had".to_owned())?;
    let c = Container::parse(&container).map_err(|e| e.to_string())?;
    let programs = match c.part(FourCC::DXIL) {
        Some(part) => larp_shader::native_programs(part.data).map_err(|e| e.to_string())?,
        None => Vec::new(),
    };
    let host = if quad_masked {
        crate::shader_cache::host_shader_quad_masked(&container)?
    } else if lists {
        crate::shader_cache::host_shader_with_lists(&container)?
    } else {
        crate::shader_cache::host_shader(&container)?
    };
    let translated = native_half(host, programs);
    if !lists {
        pack::put(shader.full_hash, quad_masked, &translated);
    }
    Ok(translated)
}

/// [`Translated`] of `host` and the console programs of its container.
fn native_half(host: larp_shader::emit::HostShader, programs: Vec<larp_shader::NativeProgram>) -> Translated {
    use larp_shader::HwStage;
    let (stores, stores_by_address, stores_images) = classify_stores(&programs);
    let kills = programs.iter().any(|p| {
        matches!(p.io, larp_shader::native::StageIo::Ps { db_shader_control, .. } if db_shader_control & (1 << 6) != 0)
    });
    let resource_heap = programs.iter().any(|p| {
        p.layout
            .iter()
            .any(|rp| rp.root == larp_shader::RootType::ResourceHeap)
    });
    let threads = programs.iter().find_map(|p| match p.io {
        larp_shader::native::StageIo::Cs(cs) => Some(cs.threads),
        _ => None,
    });
    let used = programs
        .into_iter()
        .find(|p| {
            matches!(
                p.stage,
                HwStage::Vs | HwStage::Ps | HwStage::Ms | HwStage::Cs
            )
        })
        .map(|p| p.used)
        .unwrap_or_default();
    Translated {
        host,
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
    }
}

/// The console's ray-tracing structure builder (`XboxBvhBuilder.dll`; its programs are the
/// ones with a spilled user-data table) never runs: its calls are answered by host structures
/// (`crate::bvh`), so its stages are dispatched only when those calls are not hooked. Its
/// pipelines are created by the DLL as any other; none gets a host pipeline, and a dispatch of
/// one is dropped (`draw.rs`).
/// Whether `shaders` are a pipeline of the structure builder.
fn of_builder(shaders: &[Arc<Shader>]) -> bool {
    // (Read from its bytes when the program was first seen, [`spilled`].)
    matches!(shaders, [shader] if shader.stage == "compute" && shader.builder)
}

/// Whether the title's pipeline `this` is one of the structure builder's.
pub(crate) fn is_builder(this: This) -> bool {
    !this.is_null() && pipeline(this).builder
}

/// Single-pass classification of all three write properties across a container's
/// console programs: `(stores, stores_by_address, stores_images)`.
///
/// Decodes each program's GFX10 bytecode once (instead of three separate full
/// decodes), skips opcode-name lookup on encodings that can never store, and
/// short-circuits as soon as all three flags are `true`.
///
/// - `stores`: buffer, typed-buffer, scalar-memory, flat or global store/atomic
///   (excluding scratch), an indirect jump (`s_setpc_b64` / `s_swappc_b64`), or
///   unknown/undecodable instructions.
/// - `stores_by_address`: scalar-memory, flat or global store/atomic (excluding
///   scratch), an indirect jump, or unknown/undecodable instructions.
/// - `stores_images`: image (`Mimg`) store/atomic, or unknown/undecodable
///   instructions.
fn classify_stores(programs: &[larp_shader::NativeProgram]) -> (bool, bool, bool) {
    if programs.is_empty() {
        return (true, true, true);
    }
    let (mut buf_stores, mut addr_stores, mut img_stores) = (false, false, false);
    for program in programs {
        let (b, a, im) = classify_program_stores(&program.code);
        buf_stores |= b;
        addr_stores |= a;
        img_stores |= im;
        if buf_stores && addr_stores && img_stores {
            break;
        }
    }
    (buf_stores, addr_stores, img_stores)
}

fn classify_program_stores(code: &[u8]) -> (bool, bool, bool) {
    use larp_shader::gfx10::{Encoding, decode};
    let Ok(decoded) = decode(code) else {
        return (true, true, true);
    };
    let (mut buf_stores, mut addr_stores, mut img_stores) = (false, false, false);
    for i in &decoded {
        match i.encoding {
            Encoding::Smem | Encoding::Flat | Encoding::Global if !addr_stores => {
                let writes = i.name().is_none_or(|n| {
                    (n.contains("store") || n.contains("atomic")) && !n.contains("scratch")
                });
                if writes {
                    buf_stores = true;
                    addr_stores = true;
                }
            }
            Encoding::Mubuf | Encoding::Mtbuf if !buf_stores => {
                let writes = i.name().is_none_or(|n| {
                    (n.contains("store") || n.contains("atomic")) && !n.contains("scratch")
                });
                if writes {
                    buf_stores = true;
                }
            }
            Encoding::Sop1 if !addr_stores => {
                let indirect = i.name().is_none_or(|n| matches!(n, "s_setpc_b64" | "s_swappc_b64"));
                if indirect {
                    buf_stores = true;
                    addr_stores = true;
                }
            }
            Encoding::Mimg if !img_stores => {
                let writes = i.name().is_none_or(|n| n.contains("store") || n.contains("atomic"));
                if writes {
                    img_stores = true;
                }
            }
            _ => {}
        }
        if buf_stores && addr_stores && img_stores {
            break;
        }
    }
    (buf_stores, addr_stores, img_stores)
}

#[repr(C)]
struct Pipeline {
    object: Object,
    packet: [u32; 8],
    /// Each used stage's container.
    shaders: Vec<Arc<Shader>>,
    /// Whether a list has bound it yet (its shaders are logged then).
    bound: std::sync::atomic::AtomicBool,
    /// What its host pipeline is made from, and the host pipeline once made
    /// (by a worker: the title may release the pipeline meanwhile).
    host: Arc<make::Pending>,
    /// Its quad mask variant's ([`quad_pipeline`]): the one queued at the
    /// start if the list had it (`make::listed`), else queued when a draw
    /// first asks for it.
    quad: OnceLock<Arc<make::Pending>>,
    /// One of the ray-tracing structure builder's ([`of_builder`]): never made nor run.
    builder: bool,
}
const _: () = assert!(offset_of!(Pipeline, packet) == 0x10);

/// Stage names, in description order.
const GRAPHICS_STAGES: [&str; 5] = ["vertex", "pixel", "domain", "hull", "geometry"];

fn pipeline<'a>(this: This) -> &'a Pipeline {
    // SAFETY: the title passes one of our pipelines.
    unsafe { &*this.cast::<Pipeline>() }
}

/// List method: logs each pipeline's shaders the first time a list binds
/// it, so a run lists the shaders its frames need first.
pub(crate) fn bound(this: This) {
    if this.is_null() {
        return;
    }
    let p = pipeline(this);
    if p.bound.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let frame = crate::frame::current();
    for shader in &p.shaders {
        tracing::trace!(pipeline = ?this, frame, stage = shader.stage, size = shader.original.len(), hash = %shader.hash, "pipeline: first bind");
    }
}

/// The host pipeline of a title pipeline; `None` if one of its shaders does
/// not translate, the host refuses it, or it is still being made (its first
/// use starts that, see [`make`]).
pub(crate) fn host_pipeline(this: This) -> Option<Arc<host::HostPipeline>> {
    if this.is_null() {
        return None;
    }
    make::ready(&pipeline(this).host)
}

/// A completed host pipeline for observational callers.
pub(crate) fn peek_host_pipeline(this: This) -> Option<Arc<host::HostPipeline>> {
    if this.is_null() {
        return None;
    }
    make::peek(&pipeline(this).host)
}

/// The quad mask variant of a title pipeline's host pipeline: its pixel
/// program's variant in place of the program (`Shader::quad_translated`), or a
/// pixel stage that kills by the mask where it has none, and the sample mask
/// all enabled (the quad mask takes the pipeline's place). Queued on first use;
/// `None` while it is being made, or if it cannot be made.
pub(crate) fn quad_pipeline(this: This) -> Option<Arc<host::HostPipeline>> {
    if this.is_null() {
        return None;
    }
    let p = pipeline(this);
    make::ready(p.quad.get_or_init(|| make::shared(make::Pending::quad_of(&p.host))))
}

/// Host pipelines queued and not made yet.
pub(crate) fn making() -> u64 {
    make::waiting()
}

/// Evicts cold drawn graphics PSOs back to their warm disk `.pso` blobs.
pub(crate) fn evict_cold_graphics(now_ms: u64, pressured: bool) -> usize {
    make::evict_cold_graphics(now_ms, pressured)
}

/// Host pipelines, for the performance panel: made (compiled by the
/// driver) and loaded from the library since the start; being made now (our
/// translation and the driver's compile), and queued and not made yet.
pub(crate) fn host_counts() -> [u64; 4] {
    use std::sync::atomic::Ordering::Relaxed;
    [blobs::MADE.load(Relaxed), blobs::LOADED.load(Relaxed), make::making_now(), make::waiting()]
}

/// Draws and dispatches dropped since the last [`take_drops`], by reason
/// (diagnostics).
#[cfg(feature = "diagnostics")]
static DROPS: Mutex<Option<HashMap<String, u64>>> = Mutex::new(None);

/// Shader hashes as printed in the pipeline diagnostics.
fn parse_skip_hashes(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|hash| !hash.is_empty())
        .filter_map(|hash| {
            if hash.len() == 16 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                Some(hash.to_ascii_lowercase())
            } else {
                tracing::warn!(
                    hash,
                    "LARP_SKIP_PIPELINES: expects 16-digit shader hashes, this one is ignored"
                );
                None
            }
        })
        .collect()
}

fn skipped_shader(shaders: &[Arc<Shader>]) -> Option<&str> {
    static HASHES: OnceLock<Vec<String>> = OnceLock::new();
    let hashes = HASHES.get_or_init(|| {
        let value = std::env::var("LARP_SKIP_PIPELINES").unwrap_or_default();
        parse_skip_hashes(&value)
    });
    if hashes.is_empty() {
        return None;
    }
    // (`LARP_CULL_FIRST`) The culling chain is never skipped: draws would read another frame's counts.
    if crate::cullfirst::on() && shaders.iter().any(|shader| shader.cull) {
        return None;
    }
    shaders
        .iter()
        .find(|shader| hashes.contains(&shader.hash))
        .map(|shader| shader.hash.as_str())
}

pub(crate) fn is_skipped(this: This) -> bool {
    !this.is_null() && skipped_shader(&pipeline(this).shaders).is_some()
}

/// Counts a draw or dispatch of `this` intentionally skipped or dropped
/// for want of a host pipeline (diagnostics).
#[cfg(feature = "diagnostics")]
pub(crate) fn note_drop(this: This) {
    let why = if this.is_null() {
        Some("no pipeline set".to_owned())
    } else {
        let p = pipeline(this);
        skipped_shader(&p.shaders)
            .map(|hash| format!("skipped shader {hash}"))
            .or_else(|| {
                let why = make::missing(&p.host);
                if why.as_deref() == Some("being made") {
                    make::note_dropped(&p.host);
                }
                why
            })
    };
    if let Some(why) = why {
        note_why_of(this, why);
    }
}

/// Counts a draw or dispatch dropped for `why` (diagnostics).
#[cfg(feature = "diagnostics")]
pub(crate) fn note_why(why: String) {
    note_why_of(std::ptr::null_mut(), why);
}

/// [`note_why`] for a draw or dispatch of `this`: its listing line names
/// the pipeline's programs (and whether they are the structure builder's).
#[cfg(feature = "diagnostics")]
pub(crate) fn note_why_of(this: This, why: String) {
    crate::capture::op(0, || {
        let mut line = format!("DROPPED {why}");
        if !this.is_null() {
            let p = pipeline(this);
            for shader in &p.shaders {
                line.push_str(" | ");
                line.push_str(&shader.hash);
                if p.builder {
                    line.push_str(" (the structure builder's)");
                }
            }
        }
        line
    });
    let mut drops = DROPS.lock().unwrap_or_else(|e| e.into_inner());
    *drops.get_or_insert_with(HashMap::new).entry(why).or_default() += 1;
}

/// The drops counted since the last call, most first (diagnostics).
#[cfg(feature = "diagnostics")]
pub(crate) fn take_drops() -> Vec<(String, u64)> {
    let drops = DROPS.lock().unwrap_or_else(|e| e.into_inner()).take();
    let mut drops: Vec<(String, u64)> = drops.into_iter().flatten().collect();
    // Frame reports only show the first 40 reasons. Keep ties ordered so
    // a HashMap iteration order change cannot change which reasons appear.
    drops.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    drops
}

/// The stage's container, if it has one.
fn copy(stage: &'static str, code: &Bytecode) -> Option<Arc<Shader>> {
    if code.code.is_null() || code.size == 0 {
        return None;
    }
    // SAFETY: the title passes `size` bytes of shader code.
    Some(shader(stage, unsafe {
        std::slice::from_raw_parts(code.code, code.size)
    }))
}

fn hand_out(
    shaders: Vec<Arc<Shader>>,
    graphics: Option<Arc<host::GraphicsState>>,
    mut record: created::Record,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    tracing::trace!(?shaders, "pipeline: created");
    let host = make::Pending::new(shaders.clone(), graphics);
    let builder = of_builder(&shaders);
    // The structure builder's are never made; every other is queued for
    // the workers now, and listed for the next start.
    let host = if builder || shaders.is_empty() {
        Arc::new(host)
    } else {
        for s in &shaders {
            record.shader(s);
        }
        created::note(host.key(), &record, &shaders);
        make::created(host)
    };
    let quad = OnceLock::new();
    let pipeline = Box::new(Pipeline {
        object: Object::new(&FUNCTIONS),
        packet: [0; 8],
        host,
        quad,
        builder,
        shaders,
        bound: std::sync::atomic::AtomicBool::new(false),
    });
    object::hand_out(PIPELINE, pipeline, iid, &PIPELINE_IIDS, out)
}

/// Device method.
pub(crate) extern "system" fn create_graphics(
    _: This,
    desc: *const GraphicsHead,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    // SAFETY: the title passes a description (null is tolerated).
    let Some(desc) = (unsafe { desc.as_ref() }) else {
        return E_INVALIDARG;
    };
    let stages = GRAPHICS_STAGES.iter().zip(&desc.stages);
    let shaders = stages.filter_map(|(s, c)| copy(s, c)).collect();
    hand_out(shaders, None, created::Record::new(false), iid, out)
}

/// Device method.
pub(crate) extern "system" fn create_compute(
    _: This,
    desc: *const ComputeHead,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    // SAFETY: the title passes a description (null is tolerated).
    let Some(desc) = (unsafe { desc.as_ref() }) else {
        return E_INVALIDARG;
    };
    hand_out(
        copy("compute", &desc.stage).into_iter().collect(),
        None,
        created::Record::new(false),
        iid,
        out,
    )
}

/// Device method 0x1f0: the plain compute description plus console
/// extensions `(desc, extension count, extensions, iid, out)`.
/// shortcut: the extensions (console shader settings) are ignored, as is
/// the rest of the description.
pub(crate) extern "system" fn create_compute_x(
    this: This,
    desc: *const ComputeHead,
    _extensions: u32,
    _extended: *const u8,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    create_compute(this, desc, iid, out)
}

/// A pipeline described as a stream: its size and the subobjects, each a
/// type then its data, padded to 8 bytes before the next subobject.
#[repr(C)]
pub(crate) struct StreamDesc {
    size: usize,
    stream: *const u8,
}

/// A subobject type's size (type included), and the stage it is if it is a
/// shader. The console numbers amplification and mesh shaders 23 and 24
/// (PC: 24 and 25); its own types from 25 on are not sized yet.
fn subobject(kind: u32) -> Option<(usize, Option<&'static str>)> {
    let stage = |name| Some((24, Some(name)));
    match kind {
        1 => stage("vertex"),
        2 => stage("pixel"),
        3 => stage("domain"),
        4 => stage("hull"),
        5 => stage("geometry"),
        6 => stage("compute"),
        23 => stage("amplification"),
        24 => stage("mesh"),
        0 => Some((16, None)),
        12 | 19 => Some((24, None)),
        7 | 15 => Some((40, None)),
        8 => Some((336, None)),
        10 => Some((48, None)),
        11 => Some((56, None)),
        17 => Some((16, None)),
        21 => Some((64, None)),
        22 => Some((32, None)),
        9 | 13 | 14 | 16 | 18 | 20 => Some((8, None)),
        _ => None,
    }
}

/// Bytes of a subobject the reader uses, excluding its trailing alignment.
/// Blend and sample-description subobjects are padded to 8 bytes for the next
/// subobject, but the final subobject need not include that padding.
fn subobject_data_size(kind: u32, padded_size: usize) -> usize {
    let data_size = match kind {
        8 => std::mem::size_of::<windows::Win32::Graphics::Direct3D12::D3D12_BLEND_DESC>(),
        17 => std::mem::size_of::<windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC>(),
        _ => return padded_size,
    };
    4 + data_size
}

/// The exclusive end of a subobject. A missing alignment tail is allowed
/// only when the subobject's data ends exactly at the end of the stream.
fn subobject_end(at: usize, padded_size: usize, data_size: usize, total: usize) -> Option<usize> {
    let data_end = at.checked_add(data_size)?;
    let padded_end = at.checked_add(padded_size)?;
    if padded_end <= total {
        Some(padded_end)
    } else {
        (data_end == total).then_some(data_end)
    }
}
/// Device method: a pipeline from a stream; the shaders are kept, and the
/// graphics state for the host pipeline.
pub(crate) extern "system" fn create_stream(
    _: This,
    desc: *const StreamDesc,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    // SAFETY: the title passes a description (null is tolerated).
    let Some(desc) = (unsafe { desc.as_ref() }) else {
        return E_INVALIDARG;
    };
    if desc.stream.is_null() {
        return E_INVALIDARG;
    }
    let mut shaders = Vec::new();
    let mut graphics = host::GraphicsState::default();
    let mut record = created::Record::new(true);
    let mut at = 0;
    while desc
        .size
        .checked_sub(at)
        .is_some_and(|remaining| remaining >= 8)
    {
        // SAFETY: inside the stream the title passes.
        let kind = unsafe { desc.stream.add(at).cast::<u32>().read_unaligned() };
        let Some((size, stage)) = subobject(kind) else {
            tracing::warn!(
                kind,
                at,
                "pipeline subobject: of unknown size, the rest of the description is ignored"
            );
            break;
        };
        let data_size = subobject_data_size(kind, size);
        let Some(end) = subobject_end(at, size, data_size, desc.size) else {
            tracing::warn!(
                kind,
                at,
                size,
                data_size,
                total = desc.size,
                "pipeline subobject: truncated, the description is rejected"
            );
            return E_INVALIDARG;
        };
        if let Some(stage) = stage {
            // SAFETY: `subobject_end` checked that the 24-byte shader
            // subobject fits in `desc.stream`, with its `Bytecode` at +8.
            let code = unsafe { desc.stream.add(at + 8).cast::<Bytecode>().read_unaligned() };
            shaders.extend(copy(stage, &code));
        }
        // SAFETY: the subobject's data bytes, `data_size`, were checked above.
        unsafe {
            if graphics.read(kind, desc.stream.add(at)) {
                record.subobject(kind, desc.stream.add(at), data_size);
            }
        }
        at = end;
    }
    hand_out(shaders, Some(Arc::new(graphics)), record, iid, out)
}

extern "system" fn query(this: This, iid: *const Iid, out: *mut This) -> HRESULT {
    let found = object::is(iid, &PIPELINE_IIDS).then_some(this);
    object::answer(PIPELINE, iid, found, out)
}
struct DeferredPipeline(#[allow(dead_code)] Box<Pipeline>);
// SAFETY: `Pipeline` is only dropped after its COM refcount reached 0, after
// at least two frames have elapsed (all async thin-list recordings finished),
// and after all in-flight GPU submissions have retired.
unsafe impl Send for DeferredPipeline {}

/// Title pipelines released by the title (`ID3D12PipelineState::Release`) are
/// held for at least two frames before handing their `HostPipeline` to
/// `host::retire`, preventing async `list::thin` recording workers from
/// dereferencing a freed `Pipeline` or racing `SetPipelineState` against
/// `~NvPipelineState()` (`nvwgf2umx.dll` `_purecall` / `0xc0000409`).
static DEFERRED_RELEASES: std::sync::Mutex<Vec<(u64, DeferredPipeline)>> = std::sync::Mutex::new(Vec::new());
static DEFERRED_PENDING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Retires released title pipelines whose 2-frame grace period has elapsed.
/// Called once per frame on `Host::present`; lock-free no-op when empty.
pub(crate) fn drain_deferred_releases(current_frame: u64) {
    if DEFERRED_PENDING.load(std::sync::atomic::Ordering::Acquire) == 0 {
        return;
    }
    let mut ready = Vec::new();
    {
        let mut q = DEFERRED_RELEASES.lock().unwrap_or_else(|e| e.into_inner());
        let mut i = 0;
        while i < q.len() {
            if q[i].0 <= current_frame {
                ready.push(q.swap_remove(i).1);
            } else {
                i += 1;
            }
        }
        DEFERRED_PENDING.store(q.len(), std::sync::atomic::Ordering::Release);
    }
    if !ready.is_empty() {
        crate::host::retire(ready);
    }
}

extern "system" fn release(this: This) -> u32 {
    let (refs, boxed) = object::take_boxed_on_release::<Pipeline>(this);
    if let Some(p) = boxed {
        let retire_at = crate::frame::current().saturating_add(2);
        let mut q = DEFERRED_RELEASES.lock().unwrap_or_else(|e| e.into_inner());
        q.push((retire_at, DeferredPipeline(p)));
        DEFERRED_PENDING.store(q.len(), std::sync::atomic::Ordering::Release);
    }
    refs
}

/// IUnknown 3, object 4, device child 1, pipeline 3.
static FUNCTIONS: Table<24> = {
    let mut f = object::d3d12_object(object::missing_table::<PIPELINE, 24>());
    f[0] = query as *const ();
    f[2] = release as *const ();
    f[7] = object::parent_device as *const (); // 0x38
    Table(f)
};

mod blobs;
pub(crate) use blobs::{WindowsIdentity, set_windows_identity};
pub(crate) mod bytes;
mod catalog;
mod created;
pub(crate) mod host;
pub(crate) mod omm_meta;
mod library;
mod make;

/// See `make::kept_counts`.
pub(crate) fn kept_counts() -> [u64; 5] {
    make::kept_counts()
}
mod manifest;
pub(crate) mod samplers;
pub(crate) mod pack;

/// Has the blobs' writer append to the lists of the title's creations
/// (`blobs::save_soon`); called by the host's sweep.
pub(crate) fn save_lists_soon() {
    blobs::save_soon();
}

/// The pipelines' part of the report when the host device is removed
/// (`blobs::removal_note`).
pub(crate) fn removal_note() -> String {
    blobs::removal_note()
}

/// `dump` prints every thread's stack (`larp_loader::dump_stacks`); the
/// stall observer calls it once a run, at its second report of a stall
/// (`crate::stall`).
pub fn stacks_at_stall(dump: fn()) {
    crate::stall::stacks_with(dump);
}

pub use make::configure_graphics_pipeline_residency;

/// Keeps compiled host pipelines, and the list of the pipelines the title
/// creates, in `dir` (a folder of the cache) across runs.
pub fn use_pipeline_cache(dir: std::path::PathBuf) {
    make::prefetch::start(&dir);
    blobs::use_pipeline_cache(dir);
}

/// The title's watchdog heartbeat is at `at` (`larp_loader::watchdog_heartbeat`):
/// while the title's threads wait for pipelines it is fed ([`make`]).
pub fn feed_watchdog_at(at: usize) {
    make::feed_watchdog_at(at);
}

/// Whether the title is kept at its menu while its pipelines are made
/// (`make::holding_input`).
pub fn holding_input() -> bool {
    make::holding_input()
}

/// Holds the calling title thread until every queued pipeline is made
/// (`make::wait_until_all_made`).
pub fn wait_until_all_made() {
    make::wait_until_all_made();
}

/// The detour that calls [`wait_until_all_made`] is placed
/// (`make::render_phases_hooked`).
pub fn render_phases_hooked() {
    make::render_phases_hooked();
}

/// Before the host device is made (`blobs::prepare_host`).
pub(crate) fn prepare_host() {
    blobs::prepare_host();
}

/// At the end of a run: the pipelines' blobs still queued are written
/// (`blobs::end`), and the title's creations the lists on disk lack
/// (`created::save`).
pub fn save_pipeline_cache() {
    make::prefetch::stop();
    blobs::end();
    pack::flush();
    blobs::save_created();
}

/// The diagnostics report's line of the pipeline blobs (`blobs::report`).
#[cfg(feature = "diagnostics")]
pub(crate) fn blobs_report() {
    blobs::report();
}

/// Pixel programs translated (or taken from the cache) whose killed lanes go on with their
/// quad, and their kills (`larp_shader::emit::live_quad_kills`).
#[cfg(feature = "diagnostics")]
static LIVE_QUADS: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// Compute programs translated (or taken from the cache), not replaced, whose console waves run
/// as two host waves that meet around their LDS accesses, with their meetings made and left out
/// (`larp_shader::emit::HostShader::lds_meetings`).
#[cfg(feature = "diagnostics")]
static LDS_MEETINGS: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];

/// The diagnostics report's line of [`LDS_MEETINGS`].
#[cfg(feature = "diagnostics")]
pub(crate) fn lds_meetings_report() {
    use std::sync::atomic::Ordering::Relaxed;
    tracing::debug!(
        "compute programs whose console waves are two host waves meeting around their LDS accesses: {} \
         translated since the start, {} meetings made in them and {} left out where no LDS write lies since \
         they met (each named in a line \"console waves in two host waves\")",
        LDS_MEETINGS[0].load(Relaxed),
        LDS_MEETINGS[1].load(Relaxed),
        LDS_MEETINGS[2].load(Relaxed)
    );
}

/// Programs translated (or taken from the cache) that read other lanes as the console's lanes, and
/// those instructions, by kind (`larp_shader::emit::lane_reads`): pixel reads within a quad,
/// compute samples with implicit derivatives, `ds_bpermute_b32` in a compute wave of 64.
#[cfg(feature = "diagnostics")]
static LANE_READS: [std::sync::atomic::AtomicU64; 6] = [const { std::sync::atomic::AtomicU64::new(0) }; 6];

/// The diagnostics report's line of [`LANE_READS`].
#[cfg(feature = "diagnostics")]
pub(crate) fn lane_reads_report() {
    use std::sync::atomic::Ordering::Relaxed;
    let n = |k: usize| LANE_READS[k].load(Relaxed);
    tracing::debug!(
        "cross-lane reads as the console's, translated since the start: pixel programs reading within their \
         quads through quad operations (helper lanes included) {} ({} reads); compute programs sampling by \
         gradients from their quads {} ({} samples); compute programs permuting within each half of a wave of \
         64 {} ({} permutes)",
        n(0),
        n(1),
        n(2),
        n(3),
        n(4),
        n(5)
    );
}

/// The diagnostics report's line of [`LIVE_QUADS`].
#[cfg(feature = "diagnostics")]
pub(crate) fn live_quads_report() {
    use std::sync::atomic::Ordering::Relaxed;
    tracing::debug!(
        "pixel programs whose killed lanes go on with their quad (structure::live_quad_sources): {} \
         translated since the start, {} kills in them (each named in a line \"killed lanes go on \
         with their quad\")",
        LIVE_QUADS[0].load(Relaxed),
        LIVE_QUADS[1].load(Relaxed)
    );
}

pub(crate) fn note_gameplay_frames(frames: u64) {
    make::note_gameplay_frames(frames);
}

pub(crate) fn note_non_gameplay_window() {
    make::note_non_gameplay_window();
}

#[cfg(test)]
mod stream_tests {
    use std::sync::{Arc, OnceLock};

    use super::{
        PIPELINE_IIDS, StreamDesc, Translated, blobs, classify_program_stores, classify_stores,
        create_stream, host, release, subobject_data_size, subobject_end,
    };

    #[test]
    fn create_stream_reads_unaligned_shader_bytecode_without_ub() {
        // Place a 24-byte vertex shader subobject (kind = 1, empty Bytecode at +8)
        // at unaligned offsets (+1 and +4) inside an aligned backing buffer.
        #[repr(align(8))]
        struct Backing([u8; 32]);

        for offset in [1usize, 4usize] {
            let mut backing = Backing([0u8; 32]);
            let subobject = &mut backing.0[offset..offset + 24];
            subobject[0..4].copy_from_slice(&1u32.to_le_bytes()); // vertex shader

            let desc = StreamDesc { size: 24, stream: subobject.as_ptr() };
            let mut out = std::ptr::null();
            let hr = create_stream(std::ptr::null(), &desc, &PIPELINE_IIDS[0], &mut out);
            assert_eq!(hr, 0, "offset {offset}: expected S_OK");
            assert!(!out.is_null());
            assert_eq!(release(out), 0);
        }
    }

    #[test]
    fn stream_subobject_bounds_allow_only_missing_final_padding() {
        // Blend (336 padded, 332 read) and sample description (16 padded,
        // 12 read) may omit their final 4-byte alignment tail.
        assert_eq!(subobject_data_size(8, 336), 332);
        assert_eq!(subobject_data_size(17, 16), 12);
        assert_eq!(subobject_end(0, 336, 332, 336), Some(336));
        assert_eq!(subobject_end(0, 336, 332, 332), Some(332));
        assert_eq!(subobject_end(0, 16, 12, 12), Some(12));

        // Rasterizer's 48 bytes are its 4-byte type plus 44-byte data, not
        // trailing padding; other subobjects have no optional tail either.
        assert_eq!(subobject_data_size(10, 48), 48);
        assert_eq!(subobject_data_size(9, 8), 8);
        assert_eq!(subobject_end(0, 48, 48, 48), Some(48));
        assert_eq!(subobject_end(0, 8, 8, 8), Some(8));
        assert_eq!(subobject_end(8, 8, 8, 16), Some(16));

        // Partial padding is not enough to start another subobject.
        assert_eq!(subobject_end(0, 336, 332, 333), None);
        assert_eq!(subobject_end(0, 336, 332, 335), None);
        assert_eq!(subobject_end(0, 336, 332, 331), None);
        assert_eq!(subobject_end(0, 16, 12, 13), None);
        assert_eq!(subobject_end(0, 16, 12, 15), None);

        // Checked arithmetic still rejects wrapped offsets and ends.
        assert_eq!(subobject_end(usize::MAX, 8, 4, usize::MAX), None);
        assert_eq!(subobject_end(usize::MAX - 3, 8, 4, usize::MAX), None);
    }

    fn words_to_bytes(words: &[u32]) -> Vec<u8> {
        let mut out = Vec::with_capacity(words.len() * 4);
        for &w in words {
            out.extend_from_slice(&w.to_le_bytes());
        }
        out
    }

    fn reference_three_pass(code: &[u8]) -> (bool, bool, bool) {
        use larp_shader::gfx10::{Encoding, decode};
        let stores = decode(code).map_or(true, |decoded| {
            decoded.iter().any(|i| {
                let name = i.name();
                match i.encoding {
                    Encoding::Mubuf
                    | Encoding::Mtbuf
                    | Encoding::Smem
                    | Encoding::Flat
                    | Encoding::Global => name.is_none_or(|n| {
                        (n.contains("store") || n.contains("atomic")) && !n.contains("scratch")
                    }),
                    Encoding::Sop1 => {
                        name.is_none_or(|n| matches!(n, "s_setpc_b64" | "s_swappc_b64"))
                    }
                    _ => false,
                }
            })
        });
        let stores_by_address = decode(code).map_or(true, |decoded| {
            decoded.iter().any(|i| {
                let name = i.name();
                match i.encoding {
                    Encoding::Smem | Encoding::Flat | Encoding::Global => name.is_none_or(|n| {
                        (n.contains("store") || n.contains("atomic")) && !n.contains("scratch")
                    }),
                    Encoding::Sop1 => {
                        name.is_none_or(|n| matches!(n, "s_setpc_b64" | "s_swappc_b64"))
                    }
                    _ => false,
                }
            })
        });
        let stores_images = decode(code).map_or(true, |decoded| {
            decoded.iter().any(|i| {
                matches!(i.encoding, Encoding::Mimg)
                    && i.name()
                        .is_none_or(|n| n.contains("store") || n.contains("atomic"))
            })
        });
        (stores, stores_by_address, stores_images)
    }

    #[test]
    fn classify_program_stores_matches_three_pass_reference() {
        const END: u32 = 0xBF81_0000; // s_endpgm
        const V_ADD_F32: u32 = 3 << 25; // VOP2 op 3
        const S_MOV_B32: u32 = (0x17D << 23) | (3 << 8);
        const S_SETPC_B64: u32 = (0x17D << 23) | (0x20 << 8);
        const S_SWAPPC_B64: u32 = (0x17D << 23) | (0x21 << 8);
        const S_LOAD_DWORD: [u32; 2] = [0x3D << 26, 0];
        const S_STORE_DWORD: [u32; 2] = [(0x3D << 26) | (0x10 << 18), 0];
        const S_SCRATCH_STORE: [u32; 2] = [(0x3D << 26) | (0x15 << 18), 0];
        const BUF_LOAD: [u32; 2] = [(0x38 << 26) | (0x0C << 18), 0];
        const BUF_STORE: [u32; 2] = [(0x38 << 26) | (0x1C << 18), 0];
        const TBUF_LOAD: [u32; 2] = [0x3A << 26, 0];
        const TBUF_STORE: [u32; 2] = [(0x3A << 26) | (0x04 << 16), 0];
        const GLOBAL_LOAD: [u32; 2] = [(0x37 << 26) | (0x0C << 18) | (2 << 14), 0];
        const GLOBAL_STORE: [u32; 2] = [(0x37 << 26) | (0x1C << 18) | (2 << 14), 0];
        const SCRATCH_STORE: [u32; 2] = [(0x37 << 26) | (0x1C << 18) | (1 << 14), 0];
        const IMG_LOAD: [u32; 2] = [0x3C << 26, 0];
        const IMG_STORE: [u32; 2] = [(0x3C << 26) | (0x08 << 18), 0];
        const IMG_ATOMIC: [u32; 2] = [(0x3C << 26) | (0x11 << 18), 0];
        const UNKNOWN_MUBUF: [u32; 2] = [(0x38 << 26) | (0x7F << 18), 0];

        let cases: &[(&str, Vec<u32>, (bool, bool, bool))] = &[
            ("pure valu/salu", vec![V_ADD_F32, S_MOV_B32, END], (false, false, false)),
            (
                "loads and scratch stores only",
                vec![
                    S_LOAD_DWORD[0], S_LOAD_DWORD[1],
                    S_SCRATCH_STORE[0], S_SCRATCH_STORE[1],
                    BUF_LOAD[0], BUF_LOAD[1],
                    TBUF_LOAD[0], TBUF_LOAD[1],
                    GLOBAL_LOAD[0], GLOBAL_LOAD[1],
                    SCRATCH_STORE[0], SCRATCH_STORE[1],
                    IMG_LOAD[0], IMG_LOAD[1],
                    END,
                ],
                (false, false, false),
            ),
            ("mubuf store", vec![V_ADD_F32, BUF_STORE[0], BUF_STORE[1], END], (true, false, false)),
            ("mtbuf store", vec![TBUF_STORE[0], TBUF_STORE[1], END], (true, false, false)),
            ("smem store", vec![S_STORE_DWORD[0], S_STORE_DWORD[1], END], (true, true, false)),
            ("global store", vec![GLOBAL_STORE[0], GLOBAL_STORE[1], END], (true, true, false)),
            ("indirect s_setpc_b64", vec![S_SETPC_B64, END], (true, true, false)),
            ("indirect s_swappc_b64", vec![S_SWAPPC_B64, END], (true, true, false)),
            ("mimg store", vec![IMG_STORE[0], IMG_STORE[1], END], (false, false, true)),
            ("mimg atomic", vec![IMG_ATOMIC[0], IMG_ATOMIC[1], END], (false, false, true)),
            (
                "mubuf + mimg store",
                vec![BUF_STORE[0], BUF_STORE[1], IMG_STORE[0], IMG_STORE[1], END],
                (true, false, true),
            ),
            (
                "global + mimg store (early break)",
                vec![GLOBAL_STORE[0], GLOBAL_STORE[1], IMG_STORE[0], IMG_STORE[1], V_ADD_F32, END],
                (true, true, true),
            ),
            (
                "unknown mubuf opcode is conservative",
                vec![UNKNOWN_MUBUF[0], UNKNOWN_MUBUF[1], END],
                (true, false, false),
            ),
        ];

        for (label, words, expected) in cases {
            let bytes = words_to_bytes(words);
            let got = classify_program_stores(&bytes);
            let ref_got = reference_three_pass(&bytes);
            assert_eq!(got, *expected, "unexpected classification for {label}");
            assert_eq!(got, ref_got, "mismatch vs 3-pass reference for {label}");
        }

        // Truncated / undecodable bytecode must conservatively return all-true.
        let truncated = &[0xFFu8, 0xFF];
        assert_eq!(classify_program_stores(truncated), (true, true, true));
        assert_eq!(classify_program_stores(truncated), reference_three_pass(truncated));

        // Empty program list must conservatively return all-true.
        assert_eq!(classify_stores(&[]), (true, true, true));
    }

    #[test]
    fn translated_plan_is_built_once_and_shared() {
        use larp_shader::emit::{HostShader, SLOT_MEMORY, SLOT_TABLES, UserData};
        use larp_shader::{HwStage, ResourceType, RootType, UsedResource};

        let translated = Translated {
            host: HostShader {
                stage: HwStage::Ps,
                dxil: vec![0x44, 0x58, 0x42, 0x43],
                user_data: vec![
                    UserData { index: 0, slot: 2, root: RootType::Table, dword: 0 },
                    UserData { index: 1, slot: 5, root: RootType::Table, dword: 0 },
                ],
                samplers: Vec::new(),
                static_samplers: Vec::new(),
                root_cbvs: Vec::new(),
                root_srvs: vec![SLOT_TABLES, SLOT_MEMORY],
                root_uavs: Vec::new(),
                root_indexed_views: Vec::new(),
                half_views: vec![(2, 16), (2, 8)],
                half_accesses: 2,
                constant_reads: Vec::new(),
                slot_views: vec![(2, 4), (5, larp_shader::emit::EVERY_ENTRY)],
                lds_meetings: [0; 2],
                direct_constants: Vec::new(),
            },
            used: vec![
                UsedResource {
                    root: RootType::Table,
                    slot: 2,
                    table_offset_dwords: 16,
                    kind: ResourceType::Srv,
                    lower_bound: 0,
                    stride: 0,
                    dwords: 8,
                    user_data: 0,
                },
                UsedResource {
                    root: RootType::Table,
                    slot: 5,
                    table_offset_dwords: 0,
                    kind: ResourceType::Uav,
                    lower_bound: 0,
                    stride: 16,
                    dwords: 4,
                    user_data: 1,
                },
            ],
            stores: false,
            stores_by_address: false,
            stores_images: false,
            threads: None,
            replaced: false,
            kills: false,
            resource_heap: false,
            omm_meta: OnceLock::new(),
            plan: OnceLock::new(),
            code: Default::default(),
        };

        let p1 = translated.plan();
        let p2 = translated.plan();
        assert!(Arc::ptr_eq(&p1, &p2), "plan() must reuse a single shared Arc<Plan>");
        let direct = host::Plan::of(&translated);
        assert_eq!(p1.lists, direct.lists);
        assert_eq!(p1.memory, direct.memory);
        assert_eq!(p1.structures, direct.structures);
        assert_eq!(p1.tables.len(), direct.tables.len());
        assert_eq!(p1.tables[0].halves, direct.tables[0].halves);
        assert_eq!(p1.tables[1].every_slot, direct.tables[1].every_slot);
    }

    #[test]
    #[ignore = "release microbenchmark"]
    fn benchmark_pipeline_warm_startup_paths() {
        use std::hint::black_box;
        use std::time::Instant;

        use larp_shader::emit::{HostShader, SLOT_MEMORY, SLOT_TABLES, UserData};
        use larp_shader::{HwStage, ResourceType, RootType, UsedResource};

        // 1) Store classification: 300 realistic ~2,000-inst GFX10 programs
        //    (85% VALU/SALU + buffer/image loads, no stores -> full scan).
        const END: u32 = 0xBF81_0000;
        const V_ADD_F32: u32 = 3 << 25;
        const S_MOV_B32: u32 = (0x17D << 23) | (3 << 8);
        const BUF_LOAD: [u32; 2] = [(0x38 << 26) | (0x0C << 18), 0];
        const IMG_LOAD: [u32; 2] = [0x3C << 26, 0];

        let mut words = Vec::with_capacity(2_200);
        for i in 0..1_800u32 {
            match i % 10 {
                0 => words.extend_from_slice(&BUF_LOAD),
                5 => words.extend_from_slice(&IMG_LOAD),
                2 | 7 => words.push(S_MOV_B32 | (i & 0x3F)),
                _ => words.push(V_ADD_F32 | ((i & 0x3F) << 17) | ((i & 0x3F) << 9) | (i & 0x3F)),
            }
        }
        words.push(END);
        let prog = words_to_bytes(&words);
        let n_progs = 300usize;

        let t0 = Instant::now();
        let mut old_acc = 0usize;
        for _ in 0..n_progs {
            let (a, b, c) = reference_three_pass(black_box(&prog));
            old_acc += usize::from(a) + usize::from(b) + usize::from(c);
        }
        let old_cls = t0.elapsed();

        let t1 = Instant::now();
        let mut new_acc = 0usize;
        for _ in 0..n_progs {
            let (a, b, c) = classify_program_stores(black_box(&prog));
            new_acc += usize::from(a) + usize::from(b) + usize::from(c);
        }
        let new_cls = t1.elapsed();
        assert_eq!(old_acc, new_acc);

        // 2) Plan::of rebuilt per pipeline vs cached Arc<Plan> reuse (20,000 stages)
        let mut used = Vec::new();
        for s in 0..4u8 {
            for k in 0..12u32 {
                used.push(UsedResource {
                    root: RootType::Table,
                    slot: s,
                    table_offset_dwords: k * 8,
                    kind: ResourceType::Srv,
                    lower_bound: k,
                    stride: 0,
                    dwords: 8,
                    user_data: s,
                });
            }
        }
        let translated = Translated {
            host: HostShader {
                stage: HwStage::Ps,
                dxil: vec![0x5Au8; 128 * 1024],
                user_data: (0..4u8)
                    .map(|s| UserData { index: u32::from(s), slot: s, root: RootType::Table, dword: 0 })
                    .collect(),
                samplers: Vec::new(),
                static_samplers: Vec::new(),
                root_cbvs: Vec::new(),
                root_srvs: vec![SLOT_TABLES, SLOT_MEMORY],
                root_uavs: Vec::new(),
                root_indexed_views: Vec::new(),
                half_views: vec![(0, 8), (0, 24), (1, 16), (2, 32)],
                half_accesses: 4,
                constant_reads: Vec::new(),
                slot_views: vec![(0, 1), (0, 7), (1, 3), (3, 10)],
                lds_meetings: [0; 2],
                direct_constants: Vec::new(),
            },
            used,
            stores: false,
            stores_by_address: false,
            stores_images: false,
            threads: None,
            replaced: false,
            kills: false,
            resource_heap: false,
            omm_meta: OnceLock::new(),
            plan: OnceLock::new(),
            code: Default::default(),
        };
        let n_plans = 20_000usize;
        let t2 = Instant::now();
        let mut old_plan_sum = 0usize;
        for _ in 0..n_plans {
            let p = host::Plan::of(black_box(&translated));
            old_plan_sum += p.tables.len();
        }
        let old_plan = t2.elapsed();

        let _ = translated.plan(); // warm once per unique shader
        let t3 = Instant::now();
        let mut new_plan_sum = 0usize;
        for _ in 0..n_plans {
            let p = black_box(&translated).plan();
            new_plan_sum += p.tables.len();
        }
        let new_plan = t3.elapsed();
        assert_eq!(old_plan_sum, new_plan_sum);

        // 3) blobs::name hashing: Vec::to_vec() copy vs zero-copy slice (4,000 × 2 × 128 KiB = 1 GiB)
        let root_blob = vec![0x33u8; 256];
        let vs = vec![0xAAu8; 128 * 1024];
        let ps = vec![0xBBu8; 128 * 1024];
        let state = "depth true write 1 func 4; cull 3; blend false";
        let n_hashes = 4_000usize;

        let t4 = Instant::now();
        let mut old_hash_acc = 0usize;
        for _ in 0..n_hashes {
            let v = black_box(&vs).to_vec();
            let p = black_box(&ps).to_vec();
            let name = blobs::name("graphics", &root_blob, &[&v, &p], state);
            old_hash_acc += name.len();
        }
        let old_hash = t4.elapsed();

        let t5 = Instant::now();
        let mut new_hash_acc = 0usize;
        for _ in 0..n_hashes {
            let name = blobs::name("graphics", &root_blob, &[black_box(&vs), black_box(&ps)], state);
            new_hash_acc += name.len();
        }
        let new_hash = t5.elapsed();
        assert_eq!(old_hash_acc, new_hash_acc);

        println!(
            "classify_stores ({n_progs} x 1800 insts): old={:.2}ms new={:.2}ms ({:.2}x)",
            old_cls.as_secs_f64() * 1e3,
            new_cls.as_secs_f64() * 1e3,
            old_cls.as_secs_f64() / new_cls.as_secs_f64()
        );
        println!(
            "plan reuse ({n_plans} stages): old={:.2}ms new={:.2}ms ({:.2}x)",
            old_plan.as_secs_f64() * 1e3,
            new_plan.as_secs_f64() * 1e3,
            old_plan.as_secs_f64() / new_plan.as_secs_f64()
        );
        println!(
            "blobs::name ({n_hashes} x 256 KiB): old={:.2}ms new={:.2}ms ({:.2}x)",
            old_hash.as_secs_f64() * 1e3,
            new_hash.as_secs_f64() * 1e3,
            old_hash.as_secs_f64() / new_hash.as_secs_f64()
        );
    }
}

#[cfg(test)]
mod store_flags_tests {
    use larp_shader::gfx10::{Encoding, decode};
    use larp_shader::{HwStage, NativeProgram, native::StageIo};

    use super::classify_program_stores;

    fn ref_stores(program: &NativeProgram) -> bool {
        let Ok(code) = decode(&program.code) else {
            return true;
        };
        code.iter().any(|i| {
            let name = i.name();
            match i.encoding {
                Encoding::Mubuf | Encoding::Mtbuf | Encoding::Smem | Encoding::Flat | Encoding::Global => {
                    name.is_none_or(|n| (n.contains("store") || n.contains("atomic")) && !n.contains("scratch"))
                }
                Encoding::Sop1 => name.is_none_or(|n| matches!(n, "s_setpc_b64" | "s_swappc_b64")),
                _ => false,
            }
        })
    }

    fn ref_stores_by_address(program: &NativeProgram) -> bool {
        let Ok(code) = decode(&program.code) else {
            return true;
        };
        code.iter().any(|i| {
            let name = i.name();
            match i.encoding {
                Encoding::Smem | Encoding::Flat | Encoding::Global => {
                    name.is_none_or(|n| (n.contains("store") || n.contains("atomic")) && !n.contains("scratch"))
                }
                Encoding::Sop1 => name.is_none_or(|n| matches!(n, "s_setpc_b64" | "s_swappc_b64")),
                _ => false,
            }
        })
    }

    fn ref_stores_images(program: &NativeProgram) -> bool {
        let Ok(code) = decode(&program.code) else {
            return true;
        };
        code.iter().any(|i| {
            matches!(i.encoding, Encoding::Mimg) && i.name().is_none_or(|n| n.contains("store") || n.contains("atomic"))
        })
    }

    fn program_of(words: &[u32]) -> NativeProgram {
        let mut code = Vec::with_capacity(words.len() * 4);
        for w in words {
            code.extend_from_slice(&w.to_le_bytes());
        }
        NativeProgram {
            postfx: Vec::new(),
            stage: HwStage::Cs,
            wave64: false,
            vgprs: 4,
            layout: Vec::new(),
            used: Vec::new(),
            io: StageIo::None,
            code,
        }
    }

    #[test]
    fn unified_store_flags_match_three_separate_checks() {
        const S_ENDPGM: u32 = (0x17F << 23) | (0x001 << 16);
        const S_MOV_B32: u32 = (0x17D << 23) | (0x003 << 8) | 0x80;
        const S_SETPC_B64: u32 = (0x17D << 23) | (0x020 << 8);
        const S_SWAPPC_B64: u32 = (0x17D << 23) | (0x021 << 8);

        let mubuf_load = [(0x38 << 26) | (0x00c << 18), 0];
        let mubuf_store = [(0x38 << 26) | (0x01c << 18), 0];
        let mtbuf_store = [(0x3A << 26) | (0x004 << 16), 0];
        let smem_load = [0x3D << 26, 0];
        let smem_store = [(0x3D << 26) | (0x010 << 18), 0];
        let smem_scratch_store = [(0x3D << 26) | (0x015 << 18), 0];
        let global_load = [(0x37 << 26) | (2 << 14) | (0x00c << 18), 0];
        let global_store = [(0x37 << 26) | (2 << 14) | (0x01c << 18), 0];
        let scratch_store = [(0x37 << 26) | (1 << 14) | (0x01c << 18), 0];
        let mimg_load = [0x3C << 26, 0];
        let mimg_store = [(0x3C << 26) | (0x008 << 18), 0];
        let unknown_mubuf = [(0x38 << 26) | (0x07f << 18), 0];
        let unknown_mimg = [(0x3C << 26) | (0x07f << 18), 0];

        let samples: &[(&[u32], (bool, bool, bool))] = &[
            (&[S_MOV_B32, S_ENDPGM], (false, false, false)),
            (&[mubuf_load[0], mubuf_load[1], S_ENDPGM], (false, false, false)),
            (&[mubuf_store[0], mubuf_store[1], S_ENDPGM], (true, false, false)),
            (&[mtbuf_store[0], mtbuf_store[1], S_ENDPGM], (true, false, false)),
            (&[smem_load[0], smem_load[1], S_ENDPGM], (false, false, false)),
            (&[smem_store[0], smem_store[1], S_ENDPGM], (true, true, false)),
            (&[smem_scratch_store[0], smem_scratch_store[1], S_ENDPGM], (false, false, false)),
            (&[global_load[0], global_load[1], S_ENDPGM], (false, false, false)),
            (&[global_store[0], global_store[1], S_ENDPGM], (true, true, false)),
            (&[scratch_store[0], scratch_store[1], S_ENDPGM], (false, false, false)),
            (&[mimg_load[0], mimg_load[1], S_ENDPGM], (false, false, false)),
            (&[mimg_store[0], mimg_store[1], S_ENDPGM], (false, false, true)),
            (&[mubuf_store[0], mubuf_store[1], mimg_store[0], mimg_store[1], S_ENDPGM], (true, false, true)),
            (&[S_SETPC_B64], (true, true, false)),
            (&[S_SWAPPC_B64, S_ENDPGM], (true, true, false)),
            (&[unknown_mubuf[0], unknown_mubuf[1], S_ENDPGM], (true, false, false)),
            (&[unknown_mimg[0], unknown_mimg[1], S_ENDPGM], (false, false, true)),
            // Truncated / undecodable (runs past end without s_endpgm)
            (&[S_MOV_B32], (true, true, true)),
        ];

        for &(words, expected) in samples {
            let prog = program_of(words);
            let actual = classify_program_stores(&prog.code);
            let reference = (ref_stores(&prog), ref_stores_by_address(&prog), ref_stores_images(&prog));
            assert_eq!(actual, reference, "mismatch for {words:x?}");
            assert_eq!(actual, expected, "unexpected flags for {words:x?}");
        }

        // Unaligned byte length -> decode error -> (true, true, true).
        let mut unaligned = program_of(&[S_ENDPGM]);
        unaligned.code.push(0);
        assert_eq!(classify_program_stores(&unaligned.code), (true, true, true));
        assert_eq!(
            classify_program_stores(&unaligned.code),
            (ref_stores(&unaligned), ref_stores_by_address(&unaligned), ref_stores_images(&unaligned))
        );
    }

    #[test]
    fn deferred_pipeline_release_waits_two_frames_before_draining() {
        let now = crate::frame::current();
        super::drain_deferred_releases(u64::MAX);
        assert_eq!(super::DEFERRED_PENDING.load(std::sync::atomic::Ordering::Acquire), 0);

        let dummy: [u8; 8] = [0; 8];
        let desc = super::StreamDesc { size: 0, stream: dummy.as_ptr() };
        let mut out: crate::object::This = std::ptr::null();
        let hr = super::create_stream(std::ptr::null(), &desc, &super::PIPELINE_IIDS[0], &mut out);
        assert_eq!(hr, 0);
        assert!(!out.is_null());
        assert_eq!(super::release(out), 0);
        assert!(super::DEFERRED_PENDING.load(std::sync::atomic::Ordering::Acquire) >= 1);

        // Must stay alive across current frame and next frame while thin workers drain.
        super::drain_deferred_releases(now.saturating_add(1));
        assert!(super::DEFERRED_PENDING.load(std::sync::atomic::Ordering::Acquire) >= 1);

        // Retires cleanly once 2 frames have elapsed.
        super::drain_deferred_releases(now.saturating_add(2));
        assert_eq!(super::DEFERRED_PENDING.load(std::sync::atomic::Ordering::Acquire), 0);
    }
}
