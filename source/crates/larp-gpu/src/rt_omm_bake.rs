//! Runtime GPU opacity-micromap (OMM) alpha-slice bake pass for DXR 1.2.
//!
//! - **Persistent `BakeWorker`**: reuses one private `ID3D12CommandQueue`,
//!   `ID3D12CommandAllocator`, `ID3D12GraphicsCommandList4`, `ID3D12Fence`, and
//!   Win32 event handle across standalone test bakes.
//! - **Inline `HostList` recording**: records compute dispatches and OMM array
//!   builds inline before BLAS builds (`record_prepared_on_host`), avoiding
//!   secondary-queue stalls.
//! - **VRAM reclamation**: transient `inputs_slab` (`out_data` + `out_descs`) and
//!   `scratch_slab` drop as soon as the recording list resets/retires; only
//!   `array` and `out_indices` remain linked with the BLAS.
//! - **Content-hashed DXIL cache**: avoids spawning `dxc.exe` on repeat runs.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use larp_shader::emit::omm::{self, Format, d3d12 as ommd};
use larp_shader::emit::omm_bake::{self, BakeConstants, OMM_BAKE_THREADS};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};
use windows::core::Interface;

/// Maximum per-vertex-VA mesh alpha sources retained in `VERTEX_SOURCES`.
const MAX_VERTEX_SOURCES: usize = 65536;
/// Maximum long-lived (`Bindless` / `Ia`) alpha sources retained separately from mesh churn.
const MAX_LONG_LIVED_SOURCES: usize = 16384;
/// Maximum span entries retained per span table.
const MAX_SPAN_SOURCES: usize = 65536;

/// Maximum vertex-buffer span size indexed in `VertexRegistry::spans` (64 MiB).
/// Larger buffers are keyed by exact VA only and reverse scans stop past this distance.
pub(crate) const MAX_SPAN_BYTES: u64 = 64 << 20;

/// `LARP_RT_OMM_DIAG=1`: enables per-draw `note_observed_draw_buffer` tracking.
pub(crate) fn omm_diag() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("LARP_RT_OMM_DIAG").is_some_and(|v| v == "1"))
}

/// Default maximum deferred BLAS rebuilds drained per frame.
#[allow(dead_code)]
const DEFAULT_REBUILD_BUDGET: usize = 16;
/// Maximum scaled deferred BLAS rebuilds drained per frame when a backlog builds up
/// and `LARP_RT_OMM_REBUILD_BUDGET` is unset.
const MAX_SCALED_REBUILD_BUDGET: usize = 32;
/// Backlog size at which the default rebuild budget scales up.
const REBUILD_BACKLOG_SCALE_THRESHOLD: usize = 64;

/// Maximum entries retained in the diagnostic draw-buffer span tracker.
const MAX_OBSERVED_DRAW_BUFFERS: usize = 4096;

/// Opaque GPU-fence-retired RAII guard carried alongside an [`OmmLink`].
pub(crate) type OmmGuard = Arc<dyn std::any::Any + Send + Sync>;

/// What a BLAS geometry linked with a baked opacity micromap array retains.
#[derive(Clone)]
pub(crate) struct OmmLink {
    pub array: ID3D12Resource,
    pub linkage: ommd::Linkage,
    pub tri_count: u32,
    ready: Arc<AtomicBool>,
    #[allow(dead_code)]
    keep: Vec<ID3D12Resource>,
    #[allow(dead_code)]
    keep_guards: Vec<OmmGuard>,
}

impl OmmLink {
    #[allow(dead_code)]
    pub(crate) fn new(array: ID3D12Resource, linkage: ommd::Linkage, keep: Vec<ID3D12Resource>) -> Self {
        Self {
            array,
            linkage,
            tri_count: 0,
            ready: Arc::new(AtomicBool::new(true)),
            keep,
            keep_guards: Vec::new(),
        }
    }

    pub(crate) fn with_guards(
        array: ID3D12Resource,
        linkage: ommd::Linkage,
        tri_count: u32,
        ready: Arc<AtomicBool>,
        keep: Vec<ID3D12Resource>,
        keep_guards: Vec<OmmGuard>,
    ) -> Self {
        Self {
            array,
            linkage,
            tri_count,
            ready,
            keep,
            keep_guards,
        }
    }

    /// True once the GPU submission that baked this OMM array and its index buffer has finished.
    pub(crate) fn is_ready(&self) -> bool {
        self.ready.load(Ordering::Acquire)
    }
}

struct OmmReadyGuard(Arc<AtomicBool>);

impl Drop for OmmReadyGuard {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

// SAFETY: COM resources are free-threaded; `Linkage` contains GPU VAs and POD fields only.
unsafe impl Send for OmmLink {}
// SAFETY: same as `Send`.
unsafe impl Sync for OmmLink {}

static OMMS: Mutex<Option<HashMap<(u64, u32), OmmLink>>> = Mutex::new(None);

/// Links (or clears) a baked `OmmLink` for `(dest, geometry)`.
pub(crate) fn link_omm(dest: u64, geometry: u32, link: Option<OmmLink>) {
    let old = {
        let mut guard = OMMS.lock().unwrap_or_else(|e| e.into_inner());
        let map = guard.get_or_insert_with(HashMap::new);
        match link {
            Some(l) => {
                let prev = map.insert((dest, geometry), l);
                omm::note_linked();
                prev
            }
            None => map.remove(&(dest, geometry)),
        }
    };
    if let Some(prev) = old {
        crate::host::retire(prev);
    }
}

/// Returns a cloned `OmmLink` linked to `(dest, geometry)`, if any.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn omm_of(dest: u64, geometry: u32) -> Option<OmmLink> {
    let guard = OMMS.lock().unwrap_or_else(|e| e.into_inner());
    guard.as_ref()?.get(&(dest, geometry)).cloned()
}

/// Returns whether `(dest, geometry)` currently has a linked `OmmLink`.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn has_omm(dest: u64, geometry: u32) -> bool {
    omm_of(dest, geometry).is_some()
}

/// Clears all linked OMM entries for evicted/destroyed BLAS `dest` (keeping
/// retired links alive inside `retired` until GPU work finishes if needed).
#[allow(dead_code)]
pub(crate) fn take_blas_omms(dest: u64, retired: &mut Vec<OmmLink>) {
    let mut guard = OMMS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(map) = guard.as_mut() else { return };
    let keys: Vec<(u64, u32)> = map.keys().copied().filter(|&(d, _)| d == dest).collect();
    for k in keys {
        if let Some(l) = map.remove(&k) {
            retired.push(l);
        }
    }
}

/// Moves linked OMM entries when a BLAS is copied/compacted from `from` to `to`.
#[allow(dead_code)]
pub(crate) fn move_blas_omms(from: u64, to: u64) {
    if from == to {
        return;
    }
    let mut guard = OMMS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(map) = guard.as_mut() else { return };
    let geoms: Vec<u32> = map.keys().filter(|&&(d, _)| d == from).map(|&(_, g)| g).collect();
    for g in geoms {
        if let Some(v) = map.get(&(from, g)).cloned() {
            map.insert((to, g), v);
        }
    }
}

/// Where an [`AlphaSource`] capture originated.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SourceKind {
    #[default]
    Ia,
    Mesh,
    Bindless,
}

/// Per-geometry alpha inputs captured from the title's draw/material state.
#[derive(Clone)]
pub(crate) struct AlphaSource {
    /// Host GPU virtual address of the vertex buffer containing UVs.
    pub uv_gpu_va: u64,
    /// Remaining valid byte length of the backing UV buffer starting at `uv_gpu_va`.
    pub uv_buf_bytes: u64,
    /// Stride in bytes between consecutive vertices in the UV stream.
    pub uv_stride: u32,
    /// Byte offset of the UV attribute inside each vertex.
    pub uv_offset: u32,
    /// UV element encoding (`larp_shader::emit::omm_bake::UvFormat as u32`).
    pub uv_format: u32,
    /// Descriptor heap holding `alpha_srv`.
    #[allow(dead_code)]
    pub srv_heap: ID3D12DescriptorHeap,
    /// GPU descriptor handle for the alpha `Texture2D<float4>` SRV (`t2`).
    pub alpha_srv: D3D12_GPU_DESCRIPTOR_HANDLE,
    /// Alpha cutoff threshold (opaque when `alpha >= cutoff`).
    pub cutoff: f32,
    /// Channel index (`0=r, 1=g, 2=b, 3=a`).
    pub alpha_channel: u32,
    /// Bit 0: invert comparison (`alpha < cutoff` is opaque).
    pub flags: u32,
    /// Subdivision level (`0..=6`).
    pub level: u32,
    /// 2-state or 4-state OMM format.
    pub format: Format,
    /// Stream-header quantization scale for `I16Snorm2` (`uv_header + 124`).
    pub uv_quant_scale: f32,
    /// Per-material affine UV transform `(scale_u, scale_v, offset_u, offset_v)`.
    pub uv_xform: [f32; 4],
    /// Monotonic generation bumped whenever the source's texture/UVs change.
    pub generation: u64,
    /// Capture path that discovered this source (`Ia`, `Mesh`, or `Bindless`).
    pub source_kind: SourceKind,
    /// Optional descriptor-slot check (`(kept_table, slot_index, expected_raw_ptr)`).
    pub slot_check: Option<(Weak<Vec<Mutex<Option<ID3D12Resource>>>>, u32, usize)>,
    /// Optional `(shadow, title_va)` for refreshing the UV backing buffer before dispatch.
    pub uv_refresh: Option<(Weak<crate::shadow::Shadow>, u64)>,
    /// Optional tracked host texture copy for `alpha_srv`.
    pub alpha_host_tex: Option<Weak<crate::resource::HostTexture>>,
    /// Backing resources to keep alive during standalone/test bakes.
    pub keep: Vec<ID3D12Resource>,
}

impl std::fmt::Debug for AlphaSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AlphaSource")
            .field("uv_gpu_va", &format_args!("{:#x}", self.uv_gpu_va))
            .field("uv_buf_bytes", &self.uv_buf_bytes)
            .field("uv_stride", &self.uv_stride)
            .field("uv_offset", &self.uv_offset)
            .field("srv_heap", &format_args!("{:#x}", self.srv_heap.as_raw() as usize))
            .field("alpha_srv", &format_args!("{:#x}", self.alpha_srv.ptr))
            .field("generation", &self.generation)
            .field("source_kind", &self.source_kind)
            .field("keep_len", &self.keep.len())
            .finish()
    }
}

/// Maps a `Texture2D` resource's DXGI format to a concrete SRV format valid for
/// `Texture2D<float4>` sampling (`SampleLevel`).
pub(crate) fn valid_texture2d_srv_format(fmt: DXGI_FORMAT) -> Option<DXGI_FORMAT> {
    Some(match fmt {
        DXGI_FORMAT_R32G32B32A32_TYPELESS => DXGI_FORMAT_R32G32B32A32_FLOAT,
        DXGI_FORMAT_R32G32B32_TYPELESS => DXGI_FORMAT_R32G32B32_FLOAT,
        DXGI_FORMAT_R16G16B16A16_TYPELESS => DXGI_FORMAT_R16G16B16A16_FLOAT,
        DXGI_FORMAT_R32G32_TYPELESS => DXGI_FORMAT_R32G32_FLOAT,
        DXGI_FORMAT_R10G10B10A2_TYPELESS => DXGI_FORMAT_R10G10B10A2_UNORM,
        DXGI_FORMAT_R8G8B8A8_TYPELESS => DXGI_FORMAT_R8G8B8A8_UNORM,
        DXGI_FORMAT_B8G8R8A8_TYPELESS => DXGI_FORMAT_B8G8R8A8_UNORM,
        DXGI_FORMAT_B8G8R8X8_TYPELESS => DXGI_FORMAT_B8G8R8X8_UNORM,
        DXGI_FORMAT_R16G16_TYPELESS => DXGI_FORMAT_R16G16_UNORM,
        DXGI_FORMAT_R8G8_TYPELESS => DXGI_FORMAT_R8G8_UNORM,
        DXGI_FORMAT_R8_TYPELESS => DXGI_FORMAT_R8_UNORM,
        DXGI_FORMAT_BC1_TYPELESS => DXGI_FORMAT_BC1_UNORM,
        DXGI_FORMAT_BC2_TYPELESS => DXGI_FORMAT_BC2_UNORM,
        DXGI_FORMAT_BC3_TYPELESS => DXGI_FORMAT_BC3_UNORM,
        DXGI_FORMAT_BC4_TYPELESS => DXGI_FORMAT_BC4_UNORM,
        DXGI_FORMAT_BC5_TYPELESS => DXGI_FORMAT_BC5_UNORM,
        DXGI_FORMAT_BC6H_TYPELESS => DXGI_FORMAT_BC6H_UF16,
        DXGI_FORMAT_BC7_TYPELESS => DXGI_FORMAT_BC7_UNORM,
        DXGI_FORMAT_R32G32B32A32_FLOAT
        | DXGI_FORMAT_R32G32B32_FLOAT
        | DXGI_FORMAT_R16G16B16A16_FLOAT
        | DXGI_FORMAT_R16G16B16A16_UNORM
        | DXGI_FORMAT_R16G16B16A16_SNORM
        | DXGI_FORMAT_R32G32_FLOAT
        | DXGI_FORMAT_R10G10B10A2_UNORM
        | DXGI_FORMAT_R11G11B10_FLOAT
        | DXGI_FORMAT_R8G8B8A8_UNORM
        | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB
        | DXGI_FORMAT_R8G8B8A8_SNORM
        | DXGI_FORMAT_B8G8R8A8_UNORM
        | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB
        | DXGI_FORMAT_B8G8R8X8_UNORM
        | DXGI_FORMAT_B8G8R8X8_UNORM_SRGB
        | DXGI_FORMAT_R16G16_FLOAT
        | DXGI_FORMAT_R16G16_UNORM
        | DXGI_FORMAT_R16G16_SNORM
        | DXGI_FORMAT_R32_FLOAT
        | DXGI_FORMAT_R8G8_UNORM
        | DXGI_FORMAT_R8G8_SNORM
        | DXGI_FORMAT_R16_FLOAT
        | DXGI_FORMAT_R16_UNORM
        | DXGI_FORMAT_R16_SNORM
        | DXGI_FORMAT_R8_UNORM
        | DXGI_FORMAT_R8_SNORM
        | DXGI_FORMAT_A8_UNORM
        | DXGI_FORMAT_B5G6R5_UNORM
        | DXGI_FORMAT_B5G5R5A1_UNORM
        | DXGI_FORMAT_B4G4R4A4_UNORM
        | DXGI_FORMAT_R9G9B9E5_SHAREDEXP
        | DXGI_FORMAT_BC1_UNORM
        | DXGI_FORMAT_BC1_UNORM_SRGB
        | DXGI_FORMAT_BC2_UNORM
        | DXGI_FORMAT_BC2_UNORM_SRGB
        | DXGI_FORMAT_BC3_UNORM
        | DXGI_FORMAT_BC3_UNORM_SRGB
        | DXGI_FORMAT_BC4_UNORM
        | DXGI_FORMAT_BC4_SNORM
        | DXGI_FORMAT_BC5_UNORM
        | DXGI_FORMAT_BC5_SNORM
        | DXGI_FORMAT_BC6H_UF16
        | DXGI_FORMAT_BC6H_SF16
        | DXGI_FORMAT_BC7_UNORM
        | DXGI_FORMAT_BC7_UNORM_SRGB => fmt,
        _ => return None,
    })
}

/// Validates that `desc` can safely back a `D3D12_SRV_DIMENSION_TEXTURE2D`
/// `Texture2D<float4>` SRV (non-array, non-MSAA, shader-readable, valid format).
pub(crate) fn validate_texture2d_srv_desc(desc: &D3D12_RESOURCE_DESC) -> Option<DXGI_FORMAT> {
    if desc.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
        || desc.DepthOrArraySize != 1
        || desc.SampleDesc.Count != 1
        || (desc.Flags.0 & D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL.0) != 0
        || (desc.Flags.0 & D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE.0) != 0
    {
        return None;
    }
    valid_texture2d_srv_format(desc.Format)
}

impl AlphaSource {
    /// Returns true if the alpha texture can be safely bound during bake:
    /// when `alpha_host_tex` is present and upgrades, `prepare_pending` creates a
    /// dedicated SRV directly from that resource onto the bake's own heap (so title descriptor
    /// slot reuse does not invalidate it). Otherwise falls back to `slot_is_valid()`.
    fn has_live_alpha_resource(&self) -> bool {
        match &self.alpha_host_tex {
            Some(weak) => weak.upgrade().is_some(),
            None => self.slot_is_valid(),
        }
    }

    fn slot_is_valid(&self) -> bool {
        let Some((weak, slot, expected)) = &self.slot_check else {
            return true;
        };
        let Some(table) = weak.upgrade() else {
            return false;
        };
        table
            .get(*slot as usize)
            .and_then(|m| {
                m.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_ref()
                    .map(|r| r.as_raw() as usize)
            })
            == Some(*expected)
    }
}

/// Whether runtime OMM GPU baking is on: by default on a ray tracing tier 1.2 device,
/// off with `LARP_RT_OMM=0`.
pub(crate) fn active() -> bool {
    larp_shader::emit::rt_omm_bake_enabled()
}

struct RegisteredSource {
    source: AlphaSource,
    baked_generation: u64,
}

static SOURCES: Mutex<Option<HashMap<(u64, u32), RegisteredSource>>> = Mutex::new(None);

struct SpanEntry {
    end: u64,
    pos_stride: u32,
    key: u64,
}

#[derive(Default)]
struct LruTracker {
    tick: u64,
    last_used: HashMap<u64, u64>,
    queue: VecDeque<(u64, u64)>,
}

impl LruTracker {
    fn touch(&mut self, key: u64) {
        self.tick = self.tick.wrapping_add(1);
        let t = self.tick;
        self.last_used.insert(key, t);
        self.queue.push_back((key, t));
        let limit = self.last_used.len().saturating_mul(4).max(1024);
        if self.queue.len() > limit {
            self.queue.retain(|(k, ts)| self.last_used.get(k) == Some(ts));
        }
    }

    fn remove(&mut self, key: u64) {
        self.last_used.remove(&key);
    }

    fn pop_lru(&mut self) -> Option<u64> {
        while let Some((k, t)) = self.queue.pop_front() {
            if self.last_used.get(&k) == Some(&t) {
                self.last_used.remove(&k);
                return Some(k);
            }
        }
        None
    }
}

struct VertexRegistry {
    max_mesh: usize,
    max_long_lived: usize,
    max_spans: usize,
    mesh_map: HashMap<u64, AlphaSource>,
    mesh_lru: LruTracker,
    long_lived_map: HashMap<u64, AlphaSource>,
    long_lived_lru: LruTracker,
    mesh_spans: BTreeMap<u64, SpanEntry>,
    mesh_span_lru: LruTracker,
    long_lived_spans: BTreeMap<u64, SpanEntry>,
    long_lived_span_lru: LruTracker,
    pending_rebuilds: VecDeque<u64>,
    pending_set: HashSet<u64>,
}

impl VertexRegistry {
    fn new() -> Self {
        Self::with_caps(MAX_VERTEX_SOURCES, MAX_LONG_LIVED_SOURCES, MAX_SPAN_SOURCES)
    }

    fn with_caps(max_mesh: usize, max_long_lived: usize, max_spans: usize) -> Self {
        Self {
            max_mesh,
            max_long_lived,
            max_spans,
            mesh_map: HashMap::new(),
            mesh_lru: LruTracker::default(),
            long_lived_map: HashMap::new(),
            long_lived_lru: LruTracker::default(),
            mesh_spans: BTreeMap::new(),
            mesh_span_lru: LruTracker::default(),
            long_lived_spans: BTreeMap::new(),
            long_lived_span_lru: LruTracker::default(),
            pending_rebuilds: VecDeque::new(),
            pending_set: HashSet::new(),
        }
    }

    fn contains_key(&self, key: u64) -> bool {
        self.long_lived_map.contains_key(&key) || self.mesh_map.contains_key(&key)
    }

    fn has_source(&mut self, vertex_va: u64, generation: u64) -> bool {
        if self
            .long_lived_map
            .get(&vertex_va)
            .is_some_and(|s| s.generation == generation)
        {
            self.long_lived_lru.touch(vertex_va);
            return true;
        }
        if self
            .mesh_map
            .get(&vertex_va)
            .is_some_and(|s| s.generation == generation)
        {
            self.mesh_lru.touch(vertex_va);
            return true;
        }
        false
    }

    fn register_span(
        &mut self,
        vertex_va: u64,
        span_bytes: u64,
        pos_stride: u32,
        source: AlphaSource,
    ) -> bool {
        let is_long_lived = !matches!(source.source_kind, SourceKind::Mesh);
        let same_gen = if is_long_lived {
            self.long_lived_map
                .get(&vertex_va)
                .is_some_and(|cur| cur.generation == source.generation)
        } else {
            self.mesh_map
                .get(&vertex_va)
                .is_some_and(|cur| cur.generation == source.generation)
        };
        if same_gen {
            if is_long_lived {
                self.long_lived_lru.touch(vertex_va);
            } else {
                self.mesh_lru.touch(vertex_va);
            }
            if span_bytes > 0 && span_bytes <= MAX_SPAN_BYTES {
                let end = vertex_va.saturating_add(span_bytes);
                if is_long_lived {
                    self.long_lived_spans
                        .entry(vertex_va)
                        .or_insert(SpanEntry { end, pos_stride, key: vertex_va });
                    self.long_lived_span_lru.touch(vertex_va);
                    while self.long_lived_spans.len() > self.max_long_lived {
                        let Some(old) = self.long_lived_span_lru.pop_lru() else { break };
                        self.long_lived_spans.remove(&old);
                    }
                } else {
                    self.mesh_spans
                        .entry(vertex_va)
                        .or_insert(SpanEntry { end, pos_stride, key: vertex_va });
                    self.mesh_span_lru.touch(vertex_va);
                    while self.mesh_spans.len() > self.max_spans {
                        let Some(old) = self.mesh_span_lru.pop_lru() else { break };
                        self.mesh_spans.remove(&old);
                    }
                }
            }
            return false;
        }

        if span_bytes > 0 && span_bytes <= MAX_SPAN_BYTES {
            let entry = SpanEntry {
                end: vertex_va.saturating_add(span_bytes),
                pos_stride,
                key: vertex_va,
            };
            if is_long_lived {
                self.mesh_spans.remove(&vertex_va);
                self.mesh_span_lru.remove(vertex_va);
                self.long_lived_spans.insert(vertex_va, entry);
                self.long_lived_span_lru.touch(vertex_va);
                while self.long_lived_spans.len() > self.max_long_lived {
                    let Some(old) = self.long_lived_span_lru.pop_lru() else { break };
                    self.long_lived_spans.remove(&old);
                }
            } else {
                self.long_lived_spans.remove(&vertex_va);
                self.long_lived_span_lru.remove(vertex_va);
                self.mesh_spans.insert(vertex_va, entry);
                self.mesh_span_lru.touch(vertex_va);
                while self.mesh_spans.len() > self.max_spans {
                    let Some(old) = self.mesh_span_lru.pop_lru() else { break };
                    self.mesh_spans.remove(&old);
                }
            }
        }

        if is_long_lived {
            self.mesh_map.remove(&vertex_va);
            self.mesh_lru.remove(vertex_va);
            self.long_lived_map.insert(vertex_va, source);
            self.long_lived_lru.touch(vertex_va);
            while self.long_lived_map.len() > self.max_long_lived {
                let Some(old) = self.long_lived_lru.pop_lru() else { break };
                self.long_lived_map.remove(&old);
                self.long_lived_spans.remove(&old);
                self.long_lived_span_lru.remove(old);
                if !self.contains_key(old) {
                    self.pending_set.remove(&old);
                }
            }
        } else {
            self.long_lived_map.remove(&vertex_va);
            self.long_lived_lru.remove(vertex_va);
            self.mesh_map.insert(vertex_va, source);
            self.mesh_lru.touch(vertex_va);
            while self.mesh_map.len() > self.max_mesh {
                let Some(old) = self.mesh_lru.pop_lru() else { break };
                self.mesh_map.remove(&old);
                self.mesh_spans.remove(&old);
                self.mesh_span_lru.remove(old);
                if !self.contains_key(old) {
                    self.pending_set.remove(&old);
                }
            }
        }

        if self.pending_set.insert(vertex_va) {
            while self.pending_rebuilds.len() >= self.max_mesh {
                if let Some(evicted) = self.pending_rebuilds.pop_front() {
                    self.pending_set.remove(&evicted);
                } else {
                    break;
                }
            }
            self.pending_rebuilds.push_back(vertex_va);
        }
        true
    }

    fn has_source_with_header(
        &mut self,
        vertex_va: u64,
        header_bytes: u64,
        blas_pos_stride: u32,
    ) -> bool {
        if self.long_lived_map.contains_key(&vertex_va) || self.mesh_map.contains_key(&vertex_va) {
            return true;
        }
        let header_va = (header_bytes > 0)
            .then(|| vertex_va.checked_sub(header_bytes))
            .flatten();
        if let Some(hva) = header_va
            && (self.long_lived_map.contains_key(&hva) || self.mesh_map.contains_key(&hva))
        {
            return true;
        }
        self.lookup_with_header(vertex_va, header_bytes, blas_pos_stride)
            .is_some()
    }

    fn span_for(&self, vertex_va: u64) -> Option<(u64, u64)> {
        let ll = self
            .long_lived_spans
            .range(..=vertex_va)
            .rev()
            .take_while(|&(&start, _)| vertex_va.saturating_sub(start) < MAX_SPAN_BYTES)
            .find(|&(_, entry)| vertex_va < entry.end)
            .map(|(&start, entry)| (start, entry.end));
        let mesh = self
            .mesh_spans
            .range(..=vertex_va)
            .rev()
            .take_while(|&(&start, _)| vertex_va.saturating_sub(start) < MAX_SPAN_BYTES)
            .find(|&(_, entry)| vertex_va < entry.end)
            .map(|(&start, entry)| (start, entry.end));
        match (ll, mesh) {
            (Some(a), Some(b)) => Some(if a.0 >= b.0 { a } else { b }),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }

    fn take_matching_rebuilds(
        &mut self,
        max_matches: usize,
        max_scan: usize,
        mut matches: impl FnMut(u64, Option<(u64, u64)>) -> bool,
    ) -> Vec<u64> {
        if max_matches == 0 || max_scan == 0 {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(max_matches.min(self.pending_rebuilds.len()));
        let mut scanned = 0usize;
        while out.len() < max_matches && scanned < max_scan {
            let Some(va) = self.pending_rebuilds.pop_front() else {
                break;
            };
            self.pending_set.remove(&va);
            scanned += 1;
            if !self.contains_key(va) {
                continue;
            }
            let span = self.span_for(va);
            if matches(va, span) {
                out.push(va);
            }
        }
        out
    }

    fn lookup_with_header(
        &mut self,
        vertex_va: u64,
        header_bytes: u64,
        blas_pos_stride: u32,
    ) -> Option<AlphaSource> {
        if let Some(exact) = self.long_lived_map.get(&vertex_va).cloned() {
            self.long_lived_lru.touch(vertex_va);
            return Some(exact);
        }
        if let Some(exact) = self.mesh_map.get(&vertex_va).cloned() {
            self.mesh_lru.touch(vertex_va);
            return Some(exact);
        }
        let header_va = (header_bytes > 0)
            .then(|| vertex_va.checked_sub(header_bytes))
            .flatten();
        if let Some(hva) = header_va {
            if let Some(exact) = self.long_lived_map.get(&hva).cloned() {
                self.long_lived_lru.touch(hva);
                return Some(exact);
            }
            if let Some(exact) = self.mesh_map.get(&hva).cloned() {
                self.mesh_lru.touch(hva);
                return Some(exact);
            }
        }

        let match_span = |start: u64, entry: &SpanEntry, map: &HashMap<u64, AlphaSource>| -> Option<AlphaSource> {
            if vertex_va.saturating_sub(start) >= MAX_SPAN_BYTES || vertex_va >= entry.end {
                return None;
            }
            let mut src = map.get(&entry.key)?.clone();
            let eff_pos_stride = if entry.pos_stride > 0 { entry.pos_stride } else { blas_pos_stride };
            let stream_base = if header_bytes > 0 { start.saturating_add(header_bytes) } else { start };
            let skip_shift = header_va == Some(start);
            if !skip_shift && eff_pos_stride > 0 && src.uv_stride > 0 && vertex_va >= stream_base {
                let vertex_delta = (vertex_va - stream_base) / u64::from(eff_pos_stride);
                let uv_byte_delta = vertex_delta.checked_mul(u64::from(src.uv_stride))?;
                let remaining = src.uv_buf_bytes.checked_sub(uv_byte_delta)?;
                let uv_elem_bytes = if src.uv_format == omm_bake::UvFormat::F32x2 as u32 {
                    8u64
                } else {
                    4u64
                };
                let uv_need = u64::from(src.uv_offset).saturating_add(uv_elem_bytes);
                if remaining < u64::from(src.uv_stride) || remaining < uv_need {
                    return None;
                }
                let new_uv_va = src.uv_gpu_va.checked_add(uv_byte_delta)?;
                if let Some((_, ref mut title_va)) = src.uv_refresh {
                    let new_title_va = title_va.checked_add(uv_byte_delta)?;
                    *title_va = new_title_va;
                }
                src.uv_gpu_va = new_uv_va;
                src.uv_buf_bytes = remaining;
            }
            Some(src)
        };

        let ll_hit = self
            .long_lived_spans
            .range(..=vertex_va)
            .rev()
            .take_while(|&(&start, _)| vertex_va.saturating_sub(start) < MAX_SPAN_BYTES)
            .find_map(|(&start, entry)| match_span(start, entry, &self.long_lived_map).map(|src| (start, entry.key, src)));
        let mesh_hit = self
            .mesh_spans
            .range(..=vertex_va)
            .rev()
            .take_while(|&(&start, _)| vertex_va.saturating_sub(start) < MAX_SPAN_BYTES)
            .find_map(|(&start, entry)| match_span(start, entry, &self.mesh_map).map(|src| (start, entry.key, src)));

        match (ll_hit, mesh_hit) {
            (Some((ls, lk, lsrc)), Some((ms, mk, msrc))) => {
                if ls >= ms {
                    self.long_lived_span_lru.touch(ls);
                    self.long_lived_lru.touch(lk);
                    Some(lsrc)
                } else {
                    self.mesh_span_lru.touch(ms);
                    self.mesh_lru.touch(mk);
                    Some(msrc)
                }
            }
            (Some((ls, lk, lsrc)), None) => {
                self.long_lived_span_lru.touch(ls);
                self.long_lived_lru.touch(lk);
                Some(lsrc)
            }
            (None, Some((ms, mk, msrc))) => {
                self.mesh_span_lru.touch(ms);
                self.mesh_lru.touch(mk);
                Some(msrc)
            }
            (None, None) => None,
        }
    }
}

static VERTEX_SOURCES: Mutex<Option<VertexRegistry>> = Mutex::new(None);

#[derive(Default)]
struct BakeCounts {
    dispatched: AtomicU64,
    skipped_cached: AtomicU64,
    failed: AtomicU64,
    deferred_rebuilds: AtomicU64,
    pool_hits: AtomicU64,
    pool_allocs: AtomicU64,
    mip_disagree: AtomicU64,
}

static BAKE_COUNTS: BakeCounts = BakeCounts {
    dispatched: AtomicU64::new(0),
    skipped_cached: AtomicU64::new(0),
    failed: AtomicU64::new(0),
    deferred_rebuilds: AtomicU64::new(0),
    pool_hits: AtomicU64::new(0),
    pool_allocs: AtomicU64::new(0),
    mip_disagree: AtomicU64::new(0),
};

fn configured_rebuild_budget() -> Option<usize> {
    static BUDGET: OnceLock<Option<usize>> = OnceLock::new();
    *BUDGET.get_or_init(|| {
        std::env::var("LARP_RT_OMM_REBUILD_BUDGET")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
    })
}

/// Computes the deferred BLAS rebuild budget for a given backlog depth.
/// Honors an explicit `LARP_RT_OMM_REBUILD_BUDGET` verbatim; otherwise uses
/// [`DEFAULT_REBUILD_BUDGET`] and scales up to [`MAX_SCALED_REBUILD_BUDGET`] when
/// `deferred_queued >= REBUILD_BACKLOG_SCALE_THRESHOLD`.
pub(crate) fn effective_rebuild_budget_for(
    configured: Option<usize>,
    deferred_queued: usize,
) -> usize {
    if let Some(explicit) = configured {
        return explicit;
    }
    if deferred_queued >= REBUILD_BACKLOG_SCALE_THRESHOLD {
        MAX_SCALED_REBUILD_BUDGET
    } else {
        DEFAULT_REBUILD_BUDGET
    }
}

/// Maximum deferred BLAS rebuilds to drain per frame (`LARP_RT_OMM_REBUILD_BUDGET`).
#[allow(dead_code)]
pub(crate) fn rebuild_budget() -> usize {
    configured_rebuild_budget().unwrap_or(DEFAULT_REBUILD_BUDGET)
}

/// Effective deferred BLAS rebuilds to drain this call given current `deferred_queued` depth.
pub(crate) fn effective_rebuild_budget(deferred_queued: usize) -> usize {
    effective_rebuild_budget_for(configured_rebuild_budget(), deferred_queued)
}

/// Registers (or updates) the alpha source for geometry `geometry` of BLAS `dest`.
#[allow(dead_code)]
pub(crate) fn register_alpha_source(dest: u64, geometry: u32, source: AlphaSource) {
    let mut guard = SOURCES.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    match map.get_mut(&(dest, geometry)) {
        Some(entry) => {
            if source.generation != entry.source.generation {
                entry.source = source;
            }
        }
        None => {
            map.insert((dest, geometry), RegisteredSource { source, baked_generation: 0 });
        }
    }
}

/// Removes any registered alpha source for `(dest, geometry)`.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn clear_alpha_source(dest: u64, geometry: u32) {
    let mut guard = SOURCES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(map) = guard.as_mut() {
        map.remove(&(dest, geometry));
    }
}

/// Removes all registered alpha sources belonging to evicted BLAS `dest`.
#[allow(dead_code)]
pub(crate) fn clear_blas_sources(dest: u64) {
    let mut guard = SOURCES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(map) = guard.as_mut() {
        map.retain(|&(d, _), _| d != dest);
    }
}

/// Rekeys registered alpha sources when a BLAS moves from `from` to `to`.
#[allow(dead_code)]
pub(crate) fn move_blas_sources(from: u64, to: u64) {
    if from == to {
        return;
    }
    let mut guard = SOURCES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(map) = guard.as_mut() {
        let geoms: Vec<u32> = map
            .keys()
            .filter(|&&(d, _)| d == from)
            .map(|&(_, g)| g)
            .collect();
        for g in geoms {
            if let Some(v) = map.get(&(from, g)).map(|r| RegisteredSource {
                source: r.source.clone(),
                baked_generation: r.baked_generation,
            }) {
                map.entry((to, g)).or_insert(v);
            }
        }
    }
}

/// A source told apart by `generation`, for tests; `None` without a device.
#[cfg(test)]
pub(crate) fn source_for_test(generation: u64) -> Option<AlphaSource> {
    static HEAP: OnceLock<Option<ID3D12DescriptorHeap>> = OnceLock::new();
    let heap = HEAP.get_or_init(|| {
        let desc = D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
            NumDescriptors: 1,
            Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
            NodeMask: 0,
        };
        // SAFETY: a valid heap description.
        unsafe { crate::host::host()?.device.CreateDescriptorHeap(&desc).ok() }
    });
    let srv_heap = heap.clone()?;
    // SAFETY: a live heap.
    let alpha_srv = unsafe { srv_heap.GetGPUDescriptorHandleForHeapStart() };
    Some(AlphaSource {
        uv_gpu_va: 0x9000_0000,
        uv_buf_bytes: 800,
        uv_stride: 8,
        uv_offset: 0,
        uv_format: 1,
        srv_heap,
        alpha_srv,
        cutoff: 0.5,
        alpha_channel: 3,
        flags: 0,
        level: 2,
        format: Format::TwoState,
        uv_quant_scale: 1.0,
        uv_xform: [1.0, 1.0, 0.0, 0.0],
        source_kind: SourceKind::Ia,
        generation,
        slot_check: None,
        uv_refresh: None,
        alpha_host_tex: None,
        keep: Vec::new(),
    })
}

/// Fast-path check used before cloning COM heaps or building an [`AlphaSource`].
pub(crate) fn has_vertex_source(vertex_va: u64, generation: u64) -> bool {
    let mut guard = VERTEX_SOURCES.lock().unwrap_or_else(|e| e.into_inner());
    guard
        .as_mut()
        .is_some_and(|reg| reg.has_source(vertex_va, generation))
}

/// Registers an alpha source with an optional enclosing vertex buffer span
/// (`[vertex_va .. vertex_va + span_bytes)`).
pub(crate) fn register_vertex_span(
    vertex_va: u64,
    span_bytes: u64,
    pos_stride: u32,
    source: AlphaSource,
) -> bool {
    let mut guard = VERTEX_SOURCES.lock().unwrap_or_else(|e| e.into_inner());
    let reg = guard.get_or_insert_with(VertexRegistry::new);
    reg.register_span(vertex_va, span_bytes, pos_stride, source)
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn source_for_vertex(vertex_va: u64) -> Option<AlphaSource> {
    source_for_vertex_with_header(vertex_va, 0, 0)
}

/// Resolves an alpha source for BLAS geometry at `vertex_va`.
#[allow(dead_code)]
pub(crate) fn source_for_vertex_with_header(
    vertex_va: u64,
    header_bytes: u64,
    blas_pos_stride: u32,
) -> Option<AlphaSource> {
    let mut guard = VERTEX_SOURCES.lock().unwrap_or_else(|e| e.into_inner());
    guard
        .as_mut()?
        .lookup_with_header(vertex_va, header_bytes, blas_pos_stride)
}

const MAX_COMPUTE_UAV_RANGES: usize = 256;
static COMPUTE_UAV_SEQ: AtomicU64 = AtomicU64::new(1);

struct ComputeUavRing {
    /// `(base, end) -> most recent write sequence`. O(1) update on repeated dispatches
    /// instead of an O(N) `VecDeque::iter().position()` + `remove()` shift.
    map: crate::host::FastMap<(u64, u64), u64>,
    /// Every note in order, as (sequence, range): the least recently noted range is the
    /// first whose sequence the map still has. Notes a later one of the same range
    /// replaced go when they come to the front, or all at once past [`NOTES_MOST`].
    notes: VecDeque<(u64, (u64, u64))>,
}

/// The most notes [`ComputeUavRing::notes`] holds before the replaced ones are taken out.
const NOTES_MOST: usize = 4 * MAX_COMPUTE_UAV_RANGES;

impl ComputeUavRing {
    fn new() -> Self {
        Self {
            map: crate::host::FastMap::with_capacity_and_hasher(MAX_COMPUTE_UAV_RANGES, Default::default()),
            notes: VecDeque::with_capacity(NOTES_MOST + 1),
        }
    }

    /// `[base, end)` was written, `seq` past every sequence noted before.
    fn note(&mut self, base: u64, end: u64, seq: u64) {
        let range = (base, end);
        if self.map.insert(range, seq).is_none() && self.map.len() > MAX_COMPUTE_UAV_RANGES {
            while let Some((old, range)) = self.notes.pop_front() {
                if self.map.get(&range) == Some(&old) {
                    self.map.remove(&range);
                    break;
                }
            }
        }
        self.notes.push_back((seq, range));
        if self.notes.len() > NOTES_MOST {
            let map = &self.map;
            self.notes.retain(|(seq, range)| map.get(range) == Some(seq));
        }
    }

    fn recent_seq(&self, base: u64, end: u64) -> Option<u64> {
        self.map
            .iter()
            .filter(|&(&(ub, ue), _)| base < ue && ub < end)
            .map(|(_, &seq)| seq)
            .max()
    }
}

static COMPUTE_UAV_RANGES: std::sync::RwLock<Option<ComputeUavRing>> = std::sync::RwLock::new(None);

/// Records a compute UAV buffer range written during dispatch (`>= 4 KiB`) so
/// double-buffered skinning draw hooks can prefer the active ring buffer.
pub(crate) fn note_compute_uav_range(base: u64, len: u64) {
    if base == 0 || len < 4096 {
        return;
    }
    let end = base.saturating_add(len);
    let mut guard = COMPUTE_UAV_RANGES.write().unwrap_or_else(|e| e.into_inner());
    // Under the lock: the ring's notes are in the order of their sequences.
    let seq = COMPUTE_UAV_SEQ.fetch_add(1, Ordering::Relaxed);
    guard.get_or_insert_with(ComputeUavRing::new).note(base, end, seq);
}

/// Returns the most recent write sequence touching `[base, base + len)`, if any.
pub(crate) fn recent_compute_uav_seq(base: u64, len: u64) -> Option<u64> {
    if base == 0 || len == 0 {
        return None;
    }
    let end = base.saturating_add(len);
    let guard = COMPUTE_UAV_RANGES.read().unwrap_or_else(|e| e.into_inner());
    guard.as_ref()?.recent_seq(base, end)
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn vertex_span_for(vertex_va: u64) -> Option<(u64, u64)> {
    let guard = VERTEX_SOURCES.lock().unwrap_or_else(|e| e.into_inner());
    guard.as_ref()?.span_for(vertex_va)
}

pub(crate) fn has_vertex_source_with_header(
    vertex_va: u64,
    header_bytes: u64,
    blas_pos_stride: u32,
) -> bool {
    let mut guard = VERTEX_SOURCES.lock().unwrap_or_else(|e| e.into_inner());
    guard
        .as_mut()
        .is_some_and(|reg| reg.has_source_with_header(vertex_va, header_bytes, blas_pos_stride))
}

#[derive(Clone, Copy)]
#[allow(dead_code)]
struct ObservedDrawBuf {
    end: u64,
    dxgi_fmt: u32,
    stride: u32,
    mesh: bool,
}

static OBSERVED_DRAW_BUFFERS: Mutex<Option<BTreeMap<u64, ObservedDrawBuf>>> = Mutex::new(None);

pub(crate) fn note_observed_draw_buffer(va: u64, len: u64, dxgi_fmt: u32, stride: u32, mesh: bool) {
    if va == 0 || len == 0 {
        return;
    }
    let end = va.saturating_add(len);
    let mut guard = OBSERVED_DRAW_BUFFERS.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(BTreeMap::new);
    if let Some(cur) = map.get_mut(&va) {
        cur.end = cur.end.max(end);
        if cur.stride == 0 && stride > 0 {
            cur.stride = stride;
        }
        if cur.dxgi_fmt == 0 && dxgi_fmt > 0 {
            cur.dxgi_fmt = dxgi_fmt;
        }
        cur.mesh |= mesh;
        return;
    }
    if map.len() >= MAX_OBSERVED_DRAW_BUFFERS {
        return;
    }
    map.insert(va, ObservedDrawBuf { end, dxgi_fmt, stride, mesh });
}

#[allow(dead_code)]
pub(crate) fn observed_draw_buffer_for(va: u64) -> Option<(u64, u64, u32, u32, bool)> {
    let guard = OBSERVED_DRAW_BUFFERS.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.as_ref()?;
    map.range(..=va)
        .rev()
        .find(|&(&start, b)| va >= start && va < b.end)
        .map(|(&start, b)| (start, b.end, b.dxgi_fmt, b.stride, b.mesh))
}

#[allow(dead_code)]
pub(crate) fn vertex_source_counts() -> (usize, usize, usize, usize) {
    let guard = VERTEX_SOURCES.lock().unwrap_or_else(|e| e.into_inner());
    let Some(reg) = guard.as_ref() else {
        return (0, 0, 0, 0);
    };
    let (mut ia, mut mesh, mut bindless) = (0usize, 0usize, 0usize);
    for s in reg.long_lived_map.values().chain(reg.mesh_map.values()) {
        match s.source_kind {
            SourceKind::Ia => ia += 1,
            SourceKind::Mesh => mesh += 1,
            SourceKind::Bindless => bindless += 1,
        }
    }
    (reg.long_lived_map.len() + reg.mesh_map.len(), ia, mesh, bindless)
}

pub(crate) fn requeue_pending_vertex_rebuilds(vas: &[u64]) {
    if vas.is_empty() {
        return;
    }
    let mut guard = VERTEX_SOURCES.lock().unwrap_or_else(|e| e.into_inner());
    let Some(reg) = guard.as_mut() else {
        return;
    };
    for &va in vas.iter().rev() {
        if reg.contains_key(va) && reg.pending_set.insert(va) {
            reg.pending_rebuilds.push_front(va);
        }
    }
}

#[allow(dead_code)]
pub(crate) fn take_pending_vertex_rebuilds(max: usize) -> Vec<u64> {
    if max == 0 {
        return Vec::new();
    }
    let mut guard = VERTEX_SOURCES.lock().unwrap_or_else(|e| e.into_inner());
    let Some(reg) = guard.as_mut() else {
        return Vec::new();
    };
    reg.take_matching_rebuilds(max, max, |_, _| true)
}

/// Drains up to `max_matches` pending vertex VAs that satisfy `matches(va, span)`,
/// scanning at most `max_scan` queued entries so non-matching mesh draws cannot starve
/// matching deferred BLAS rebuilds.
pub(crate) fn take_matching_vertex_rebuilds(
    max_matches: usize,
    max_scan: usize,
    matches: impl FnMut(u64, Option<(u64, u64)>) -> bool,
) -> Vec<u64> {
    if max_matches == 0 || max_scan == 0 {
        return Vec::new();
    }
    let mut guard = VERTEX_SOURCES.lock().unwrap_or_else(|e| e.into_inner());
    let Some(reg) = guard.as_mut() else {
        return Vec::new();
    };
    reg.take_matching_rebuilds(max_matches, max_scan, matches)
}

pub(crate) fn clear_pending_vertex_rebuilds() {
    let mut guard = VERTEX_SOURCES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(reg) = guard.as_mut() {
        reg.pending_rebuilds.clear();
        reg.pending_set.clear();
    }
}

#[allow(dead_code)]
pub(crate) fn note_deferred_rebuild() {
    BAKE_COUNTS.deferred_rebuilds.fetch_add(1, Ordering::Relaxed);
}

struct BakePipeline {
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
}

static PIPELINE: OnceLock<Option<BakePipeline>> = OnceLock::new();

pub(crate) fn init_pipeline(device: &ID3D12Device, dxil_bytecode: &[u8]) -> bool {
    PIPELINE
        .get_or_init(|| create_pipeline(device, dxil_bytecode))
        .is_some()
}

fn create_pipeline(device: &ID3D12Device, dxil: &[u8]) -> Option<BakePipeline> {
    let srv_range = D3D12_DESCRIPTOR_RANGE1 {
        RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
        NumDescriptors: 2,
        BaseShaderRegister: 1,
        RegisterSpace: 0,
        Flags: D3D12_DESCRIPTOR_RANGE_FLAG_DATA_VOLATILE,
        OffsetInDescriptorsFromTableStart: 0,
    };
    let samp_range = D3D12_DESCRIPTOR_RANGE1 {
        RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SAMPLER,
        NumDescriptors: 1,
        BaseShaderRegister: 0,
        RegisterSpace: 0,
        Flags: D3D12_DESCRIPTOR_RANGE_FLAG_NONE,
        OffsetInDescriptorsFromTableStart: 0,
    };

    let root_srv = |reg| D3D12_ROOT_PARAMETER1 {
        ParameterType: D3D12_ROOT_PARAMETER_TYPE_SRV,
        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        Anonymous: D3D12_ROOT_PARAMETER1_0 {
            Descriptor: D3D12_ROOT_DESCRIPTOR1 {
                ShaderRegister: reg,
                RegisterSpace: 0,
                Flags: D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE,
            },
        },
    };
    let root_uav = |reg| D3D12_ROOT_PARAMETER1 {
        ParameterType: D3D12_ROOT_PARAMETER_TYPE_UAV,
        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        Anonymous: D3D12_ROOT_PARAMETER1_0 {
            Descriptor: D3D12_ROOT_DESCRIPTOR1 {
                ShaderRegister: reg,
                RegisterSpace: 0,
                Flags: D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE,
            },
        },
    };

    let params = [
        D3D12_ROOT_PARAMETER1 {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            Anonymous: D3D12_ROOT_PARAMETER1_0 {
                Constants: D3D12_ROOT_CONSTANTS {
                    ShaderRegister: 0,
                    RegisterSpace: 0,
                    Num32BitValues: BakeConstants::NUM_32BIT_VALUES,
                },
            },
        },
        root_srv(0),
        D3D12_ROOT_PARAMETER1 {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            Anonymous: D3D12_ROOT_PARAMETER1_0 {
                DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE1 {
                    NumDescriptorRanges: 1,
                    pDescriptorRanges: &srv_range,
                },
            },
        },
        D3D12_ROOT_PARAMETER1 {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            Anonymous: D3D12_ROOT_PARAMETER1_0 {
                DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE1 {
                    NumDescriptorRanges: 1,
                    pDescriptorRanges: &samp_range,
                },
            },
        },
        root_uav(0),
        root_uav(1),
        root_uav(2),
        root_uav(3),
    ];

    let versioned = D3D12_VERSIONED_ROOT_SIGNATURE_DESC {
        Version: D3D_ROOT_SIGNATURE_VERSION_1_1,
        Anonymous: D3D12_VERSIONED_ROOT_SIGNATURE_DESC_0 {
            Desc_1_1: D3D12_ROOT_SIGNATURE_DESC1 {
                NumParameters: params.len() as u32,
                pParameters: params.as_ptr(),
                NumStaticSamplers: 0,
                pStaticSamplers: std::ptr::null(),
                Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
            },
        },
    };

    let mut blob = None;
    // SAFETY: valid versioned root signature description.
    unsafe { D3D12SerializeVersionedRootSignature(&versioned, &mut blob, None).ok()? };
    let blob = blob?;

    // SAFETY: serialized root signature blob and DXIL compute shader bytes.
    unsafe {
        let root: ID3D12RootSignature = device
            .CreateRootSignature(
                0,
                std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize()),
            )
            .ok()?;

        let pso_desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::ManuallyDrop::new(Some(root.clone())),
            CS: D3D12_SHADER_BYTECODE {
                pShaderBytecode: dxil.as_ptr().cast(),
                BytecodeLength: dxil.len(),
            },
            NodeMask: 0,
            CachedPSO: D3D12_CACHED_PIPELINE_STATE::default(),
            Flags: D3D12_PIPELINE_STATE_FLAG_NONE,
        };
        let pso: ID3D12PipelineState = device.CreateComputePipelineState(&pso_desc).ok()?;
        let _ = std::mem::ManuallyDrop::into_inner(pso_desc.pRootSignature);
        Some(BakePipeline { root, pso })
    }
}

#[cfg_attr(not(test), allow(dead_code))]
struct BakeWorker {
    queue: ID3D12CommandQueue,
    alloc: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList4,
    fence: ID3D12Fence,
    event: HANDLE,
    fence_value: u64,
}

unsafe impl Send for BakeWorker {}

impl Drop for BakeWorker {
    fn drop(&mut self) {
        if !self.event.is_invalid() {
            // SAFETY: owned Win32 event handle.
            unsafe {
                let _ = CloseHandle(self.event);
            }
        }
    }
}

#[cfg_attr(not(test), allow(dead_code))]
impl BakeWorker {
    fn create(device: &ID3D12Device) -> Option<Self> {
        // SAFETY: plain D3D12 object creation + Win32 auto-reset event.
        unsafe {
            let queue: ID3D12CommandQueue = device
                .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                    ..Default::default()
                })
                .ok()?;
            let alloc: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).ok()?;
            let raw_list: ID3D12GraphicsCommandList = device
                .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None::<&ID3D12PipelineState>)
                .ok()?;
            let list: ID3D12GraphicsCommandList4 = raw_list.cast().ok()?;
            list.Close().ok()?;
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).ok()?;
            let event = CreateEventW(None, false, false, None).ok()?;
            Some(Self { queue, alloc, list, fence, event, fence_value: 0 })
        }
    }

    fn wait_for_fence(&mut self, device: &ID3D12Device) -> bool {
        self.fence_value += 1;
        let target = self.fence_value;
        // SAFETY: live queue, fence, and Win32 event handle.
        unsafe {
            if self.queue.Signal(&self.fence, target).is_err() {
                return false;
            }
            if self.fence.GetCompletedValue() >= target {
                return true;
            }
            if self.fence.SetEventOnCompletion(target, self.event).is_err() {
                while self.fence.GetCompletedValue() < target {
                    if device.GetDeviceRemovedReason().is_err() {
                        return false;
                    }
                    std::thread::yield_now();
                }
                return true;
            }
            WaitForSingleObject(self.event, INFINITE);
            device.GetDeviceRemovedReason().is_ok()
        }
    }
}

#[cfg_attr(not(test), allow(dead_code))]
static WORKER: Mutex<Option<BakeWorker>> = Mutex::new(None);

/// `LARP_RT_OMM_PLACED` (on unless `0`): the bakes' buffers are pieces of our heaps, and their
/// views lie in one descriptor heap ([`BakeViews`]). In a drive a bake cost the frame about 1 ms
/// for making a committed buffer and a descriptor heap; where many trees came at once, 60-90 ms.
fn placed_buffers() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("LARP_RT_OMM_PLACED").is_none_or(|v| v != "0"))
}

/// Descriptors a place in the shared heap holds: two for each geometry of a bake.
const BAKE_VIEWS: u32 = 32;
/// Places in the shared heap; a bake that finds none free gets a heap of its own.
const BAKE_PLACES: usize = 512;

/// The free places of the shared heap, a bit each.
struct Places([u64; BAKE_PLACES / 64]);

impl Places {
    const fn new() -> Self {
        Self([u64::MAX; BAKE_PLACES / 64])
    }

    fn take(&mut self) -> Option<usize> {
        let (i, word) = self.0.iter_mut().enumerate().find(|(_, w)| **w != 0)?;
        let bit = word.trailing_zeros() as usize;
        *word &= *word - 1;
        Some(i * 64 + bit)
    }

    fn give(&mut self, place: usize) {
        debug_assert_eq!(self.0[place / 64] & 1 << (place % 64), 0, "a place given back twice");
        self.0[place / 64] |= 1 << (place % 64);
    }
}

static BAKE_FREE: Mutex<Places> = Mutex::new(Places::new());

/// A bake's descriptors. Those in the shared heap are given back when the last clone goes:
/// the list that uses them holds one until it has run, as it does the pooled buffers.
struct BakeViews {
    heap: ID3D12DescriptorHeap,
    first: u32,
    place: Option<usize>,
}

impl BakeViews {
    fn new(device: &ID3D12Device, count: u32) -> Option<Self> {
        static SHARED: OnceLock<Option<ID3D12DescriptorHeap>> = OnceLock::new();
        if placed_buffers()
            && count <= BAKE_VIEWS
            && crate::host::host().is_some_and(|h| h.device == *device)
            && let Some(heap) = SHARED.get_or_init(|| Self::heap(device, BAKE_VIEWS * BAKE_PLACES as u32))
            && let Some(place) = BAKE_FREE.lock().unwrap_or_else(|e| e.into_inner()).take()
        {
            return Some(Self { heap: heap.clone(), first: place as u32 * BAKE_VIEWS, place: Some(place) });
        }
        Some(Self { heap: Self::heap(device, count)?, first: 0, place: None })
    }

    fn heap(device: &ID3D12Device, count: u32) -> Option<ID3D12DescriptorHeap> {
        // SAFETY: plain shader-visible CBV/SRV/UAV descriptor heap creation.
        unsafe {
            device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: count,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })
        }
        .ok()
    }
}

impl Drop for BakeViews {
    fn drop(&mut self) {
        if let Some(place) = self.place {
            BAKE_FREE.lock().unwrap_or_else(|e| e.into_inner()).give(place);
        }
    }
}

fn default_uav_buffer(
    device: &ID3D12Device,
    size: u64,
    initial_state: D3D12_RESOURCE_STATES,
) -> Option<ID3D12Resource> {
    let width = size.max(omm::ARRAY_ALIGNMENT).next_multiple_of(omm::ARRAY_ALIGNMENT);
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Alignment: 0,
        Width: width,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
    };
    // A piece of a heap of ours where the device is the title's: a committed buffer is a heap of
    // its own, made and made resident on the recording thread while the frame waits. The builds'
    // other buffers already lie there (`crate::rt::buffer_in`). Nothing here reads bytes it has
    // not written: these buffers are used again as they are ([`OmmBufferRing`]).
    if placed_buffers()
        && crate::host::host().is_some_and(|h| h.device == *device)
        && let Some(made) = crate::heaps::buffer(
            device,
            crate::heaps::Kind::CardLasting,
            crate::hostmem::Pool::RayTracing,
            width,
            initial_state,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        )
    {
        return Some(made);
    }
    let mut r: Option<ID3D12Resource> = None;
    // SAFETY: plain default-heap buffer creation.
    unsafe {
        device
            .CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                D3D12_HEAP_FLAG_NONE,
                &desc,
                initial_state,
                None,
                &mut r,
            )
            .ok()?;
    }
    r
}

/// Bucket granularity matching D3D12 default-heap committed resource page size (64 KiB).
const OMM_POOL_MIN_BUCKET: u64 = 64 << 10;
const MAX_INPUTS_POOL_IDLE_BYTES: u64 = 128 << 20;
const MAX_SCRATCH_POOL_IDLE_BYTES: u64 = 128 << 20;
const MAX_OUT_INDICES_POOL_IDLE_BYTES: u64 = 64 << 20;
const MAX_SLAB_POOL_ENTRIES: usize = 64;
const MAX_OUT_INDICES_POOL_ENTRIES: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OmmPoolKind {
    InputsSlab,
    ScratchSlab,
    OutIndices,
}

/// Rounds requested buffer bytes up to reusable size buckets to keep ring hits high
/// while keeping wasted memory small.
fn omm_pool_bucket_size(bytes: u64) -> u64 {
    let min_aligned = bytes.max(omm::ARRAY_ALIGNMENT).next_multiple_of(omm::ARRAY_ALIGNMENT);
    if min_aligned <= (1 << 20) {
        min_aligned.max(OMM_POOL_MIN_BUCKET).next_power_of_two()
    } else {
        min_aligned.next_multiple_of(1 << 20)
    }
}

struct PooledSlot<T> {
    res: T,
    cap: u64,
    in_npsr: bool,
}

struct OmmBufferRing<T> {
    free: VecDeque<PooledSlot<T>>,
    free_bytes: u64,
    max_bytes: u64,
    max_entries: usize,
    max_retain_cap: u64,
}

impl<T> OmmBufferRing<T> {
    const fn new(max_bytes: u64, max_entries: usize, max_retain_cap: u64) -> Self {
        Self {
            free: VecDeque::new(),
            free_bytes: 0,
            max_bytes,
            max_entries,
            max_retain_cap,
        }
    }

    /// Takes the smallest idle buffer with capacity `>= min_bytes`.
    fn take(&mut self, min_bytes: u64) -> Option<(T, u64, bool)> {
        let idx = self
            .free
            .iter()
            .enumerate()
            .filter(|(_, s)| s.cap >= min_bytes)
            .min_by_key(|(_, s)| s.cap)
            .map(|(i, _)| i)?;
        let slot = self.free.remove(idx)?;
        self.free_bytes = self.free_bytes.saturating_sub(slot.cap);
        Some((slot.res, slot.cap, slot.in_npsr))
    }

    /// Returns a retired buffer to the ring, evicting older entries when over budget.
    fn give(&mut self, res: T, cap: u64, in_npsr: bool) {
        if cap > self.max_retain_cap || cap > self.max_bytes {
            return;
        }
        while (self.free_bytes.saturating_add(cap) > self.max_bytes
            || self.free.len() >= self.max_entries)
            && !self.free.is_empty()
        {
            if let Some(evicted) = self.free.pop_front() {
                self.free_bytes = self.free_bytes.saturating_sub(evicted.cap);
            }
        }
        if self.free_bytes.saturating_add(cap) <= self.max_bytes && self.free.len() < self.max_entries {
            self.free_bytes += cap;
            self.free.push_back(PooledSlot { res, cap, in_npsr });
        }
    }
}

static INPUTS_POOL: Mutex<OmmBufferRing<ID3D12Resource>> =
    Mutex::new(OmmBufferRing::new(MAX_INPUTS_POOL_IDLE_BYTES, MAX_SLAB_POOL_ENTRIES, 64 << 20));
static SCRATCH_POOL: Mutex<OmmBufferRing<ID3D12Resource>> =
    Mutex::new(OmmBufferRing::new(MAX_SCRATCH_POOL_IDLE_BYTES, MAX_SLAB_POOL_ENTRIES, 64 << 20));
static OUT_INDICES_POOL: Mutex<OmmBufferRing<ID3D12Resource>> =
    Mutex::new(OmmBufferRing::new(MAX_OUT_INDICES_POOL_IDLE_BYTES, MAX_OUT_INDICES_POOL_ENTRIES, 32 << 20));

fn pool_for(kind: OmmPoolKind) -> &'static Mutex<OmmBufferRing<ID3D12Resource>> {
    match kind {
        OmmPoolKind::InputsSlab => &INPUTS_POOL,
        OmmPoolKind::ScratchSlab => &SCRATCH_POOL,
        OmmPoolKind::OutIndices => &OUT_INDICES_POOL,
    }
}

/// Fence-synchronized RAII lease for a pooled OMM UAV/scratch resource; drops back
/// into its idle ring once every host command list / `OmmLink` referencing it retires.
struct PooledOmmBuffer {
    kind: OmmPoolKind,
    res: Option<ID3D12Resource>,
    cap: u64,
    in_npsr: AtomicBool,
}

impl PooledOmmBuffer {
    fn resource(&self) -> &ID3D12Resource {
        self.res.as_ref().expect("live pooled OMM buffer")
    }

    fn is_npsr(&self) -> bool {
        self.in_npsr.load(Ordering::Relaxed)
    }

    fn set_npsr(&self, v: bool) {
        self.in_npsr.store(v, Ordering::Relaxed);
    }
}

impl Drop for PooledOmmBuffer {
    fn drop(&mut self) {
        if let Some(res) = self.res.take() {
            pool_for(self.kind)
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .give(res, self.cap, self.is_npsr());
        }
    }
}

fn acquire_pooled_uav(
    device: &ID3D12Device,
    kind: OmmPoolKind,
    min_bytes: u64,
) -> Option<Arc<PooledOmmBuffer>> {
    let min_bytes = min_bytes.max(omm::ARRAY_ALIGNMENT).next_multiple_of(omm::ARRAY_ALIGNMENT);
    if let Some((res, cap, in_npsr)) =
        pool_for(kind).lock().unwrap_or_else(|e| e.into_inner()).take(min_bytes)
    {
        BAKE_COUNTS.pool_hits.fetch_add(1, Ordering::Relaxed);
        return Some(Arc::new(PooledOmmBuffer {
            kind,
            res: Some(res),
            cap,
            in_npsr: AtomicBool::new(in_npsr),
        }));
    }
    let bucket = omm_pool_bucket_size(min_bytes);
    // Start in UNORDERED_ACCESS rather than COMMON: resources written via UAV or
    // explicitly transitioned to NPSR do not decay back to COMMON across ExecuteCommandLists,
    // and starting in UNORDERED_ACCESS guarantees `scratch_slab` is always build-ready.
    let res = default_uav_buffer(device, bucket, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)?;
    BAKE_COUNTS.pool_allocs.fetch_add(1, Ordering::Relaxed);
    Some(Arc::new(PooledOmmBuffer {
        kind,
        res: Some(res),
        cap: bucket,
        in_npsr: AtomicBool::new(false),
    }))
}

fn transition_barrier(
    r: &ID3D12Resource,
    before: D3D12_RESOURCE_STATES,
    after: D3D12_RESOURCE_STATES,
) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                // SAFETY: borrowed pointer for immediate ResourceBarrier call.
                pResource: unsafe { std::mem::transmute_copy(r) },
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
    }
}

fn uav_barrier(r: &ID3D12Resource) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                // SAFETY: borrowed pointer for immediate ResourceBarrier call.
                pResource: unsafe { std::mem::transmute_copy(r) },
            }),
        },
    }
}

/// Geometry descriptor subset passed from `rt` for each triangle geometry.
#[derive(Clone, Copy)]
pub(crate) struct BakeGeometryInput {
    pub geometry_index: u32,
    pub tri_count: u32,
    pub vertex_count: u32,
    /// Host GPU VA of the index buffer (`0` if non-indexed or deferred to `decoded_first`).
    pub index_gpu_va: u64,
    /// `0` (non-indexed), `2` (`R16_UINT`), or `4` (`R32_UINT`).
    pub index_width: u32,
    /// When `Some(first)`, indices come from the BLAS's decoded 32-bit index buffer.
    pub decoded_first: Option<u64>,
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Finds the PC `dxc.exe` (`CLANCY_PC_DXC` / `DXC`, else newest Windows SDK).
fn dxc() -> Option<PathBuf> {
    for var in ["CLANCY_PC_DXC", "DXC"] {
        if let Some(p) = std::env::var_os(var) {
            let p = PathBuf::from(p);
            if p.exists() {
                return Some(p);
            }
        }
    }
    let kits = std::env::var_os("ProgramFiles(x86)")?;
    let kits = PathBuf::from(kits).join("Windows Kits").join("10").join("bin");
    let mut best: Option<(u64, PathBuf)> = None;
    for e in std::fs::read_dir(kits).ok()? {
        let p = e.ok()?.path();
        let Some(v) = p
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.split('.').next())
            .and_then(|n| n.parse::<u64>().ok())
        else {
            continue;
        };
        let d = p.join("x64").join("dxc.exe");
        if d.exists() && best.as_ref().is_none_or(|(b, _)| v > *b) {
            best = Some((v, d));
        }
    }
    best.map(|(_, p)| p)
}

/// The bake shader compiled ahead (`dxc -T cs_6_6 -E main -O3` on `emit_bake_hlsl(None)`, dxc
/// 1.9.2602), so a player needs no dxc.exe; a changed source falls back to dxc.
const SHIPPED_BAKE: &[u8] = include_bytes!("rt_omm_bake/bake.dxil");
/// `fnv1a64` of the source [`SHIPPED_BAKE`] was compiled from.
const SHIPPED_BAKE_SOURCE: u64 = 0x900c_e123_de72_9c00;

struct StatsSlot {
    uav: ID3D12Resource,
    uav_va: u64,
    mapped_ptr: usize,
}

struct StatsUav {
    direct: StatsSlot,
    compute: StatsSlot,
}

static STATS_UAV: OnceLock<Option<StatsUav>> = OnceLock::new();

fn create_stats_slot(device: &ID3D12Device) -> Option<StatsSlot> {
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_CUSTOM,
        CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
        MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
        ..Default::default()
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Alignment: 0,
        Width: 256,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
    };
    let mut uav: Option<ID3D12Resource> = None;
    let mut ptr: *mut std::ffi::c_void = std::ptr::null_mut();
    // SAFETY: plain `CUSTOM` `WRITE_BACK` `POOL_L0` UAV buffer creation and persistent map.
    unsafe {
        device
            .CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &desc,
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut uav,
            )
            .ok()?;
        let res = uav.as_ref()?;
        res.Map(0, None, Some(&mut ptr)).ok()?;
        if ptr.is_null() {
            return None;
        }
        std::ptr::write_bytes(ptr.cast::<u8>(), 0, 256);
        let uav_va = res.GetGPUVirtualAddress();
        Some(StatsSlot {
            uav: uav?,
            uav_va,
            mapped_ptr: ptr as usize,
        })
    }
}

fn stats_uav(device: &ID3D12Device) -> Option<&'static StatsUav> {
    STATS_UAV
        .get_or_init(|| {
            Some(StatsUav {
                direct: create_stats_slot(device)?,
                compute: create_stats_slot(device)?,
            })
        })
        .as_ref()
}

fn refresh_mip_disagree_from_mapped() -> u64 {
    let Some(stats) = STATS_UAV.get().and_then(|s| s.as_ref()) else {
        return BAKE_COUNTS.mip_disagree.load(Ordering::Relaxed);
    };
    // SAFETY: `mapped_ptr` points to 256-byte `CUSTOM` `WRITE_BACK` `L0` buffer kept alive for `'static`.
    let total = unsafe {
        let d = (&*(stats.direct.mapped_ptr as *const std::sync::atomic::AtomicU32))
            .load(Ordering::Relaxed);
        let c = (&*(stats.compute.mapped_ptr as *const std::sync::atomic::AtomicU32))
            .load(Ordering::Relaxed);
        u64::from(d) + u64::from(c)
    };
    BAKE_COUNTS.mip_disagree.store(total, Ordering::Relaxed);
    total
}

fn ensure_pipeline(device: &ID3D12Device) {
    static TRIED: OnceLock<()> = OnceLock::new();
    if PIPELINE.get().is_some() {
        return;
    }
    TRIED.get_or_init(|| {
        let src = omm_bake::emit_bake_hlsl(None);
        let hash = fnv1a64(src.as_bytes());
        if hash == SHIPPED_BAKE_SOURCE && init_pipeline(device, SHIPPED_BAKE) {
            tracing::info!(bytes = SHIPPED_BAKE.len(), "LARP_RT_OMM_BAKE: shipped bake pipeline loaded");
            return;
        }
        let dir = std::env::var_os("CLANCY_CACHE")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join("larp-omm-bake");
        let cached = dir.join(format!("bake_{hash:016x}.dxil"));
        if let Ok(bytes) = std::fs::read(&cached)
            && !bytes.is_empty()
            && init_pipeline(device, &bytes)
        {
            tracing::info!(bytes = bytes.len(), "LARP_RT_OMM_BAKE: loaded cached bake pipeline");
            return;
        }
        let Some(dxc) = dxc() else {
            tracing::warn!("LARP_RT_OMM_BAKE: no dxc.exe (set CLANCY_PC_DXC); GPU OMM bake is off");
            return;
        };
        if std::fs::create_dir_all(&dir).is_err() {
            return;
        }
        let pid = std::process::id();
        let hlsl = dir.join(format!("bake_{hash:016x}.{pid}.hlsl"));
        let tmp_dxil = dir.join(format!("bake_{hash:016x}.{pid}.dxil.tmp"));
        if std::fs::write(&hlsl, &src).is_err() {
            return;
        }
        let status = std::process::Command::new(&dxc)
            .args(["-nologo", "-T", "cs_6_6", "-E", "main", "-O3", "-Fo"])
            .arg(&tmp_dxil)
            .arg(&hlsl)
            .status();
        let _ = std::fs::remove_file(&hlsl);
        if !status.is_ok_and(|s| s.success()) {
            let _ = std::fs::remove_file(&tmp_dxil);
            tracing::warn!(dxc = %dxc.display(), "LARP_RT_OMM_BAKE: dxc failed; GPU OMM bake is off");
            return;
        }
        let Ok(bytes) = std::fs::read(&tmp_dxil) else {
            let _ = std::fs::remove_file(&tmp_dxil);
            return;
        };
        let _ = std::fs::rename(&tmp_dxil, &cached);
        if init_pipeline(device, &bytes) {
            tracing::info!(bytes = bytes.len(), "LARP_RT_OMM_BAKE: bake pipeline compiled");
        } else {
            tracing::warn!("LARP_RT_OMM_BAKE: the bake pipeline was refused");
        }
    });
}

static SAMPLER: OnceLock<Option<(ID3D12DescriptorHeap, D3D12_GPU_DESCRIPTOR_HANDLE)>> = OnceLock::new();

fn sampler(device: &ID3D12Device) -> Option<&'static (ID3D12DescriptorHeap, D3D12_GPU_DESCRIPTOR_HANDLE)> {
    SAMPLER
        .get_or_init(|| {
            let clamp = std::env::var_os("LARP_RT_OMM_CLAMP")
                .is_some_and(|v| v == "1");
            let addr = if clamp {
                D3D12_TEXTURE_ADDRESS_MODE_CLAMP
            } else {
                D3D12_TEXTURE_ADDRESS_MODE_WRAP
            };
            // SAFETY: valid sampler heap and description.
            unsafe {
                let heap: ID3D12DescriptorHeap = device
                    .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                        Type: D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER,
                        NumDescriptors: 1,
                        Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                        NodeMask: 0,
                    })
                    .ok()?;
                let desc = D3D12_SAMPLER_DESC {
                    Filter: D3D12_FILTER_MIN_MAG_MIP_POINT,
                    AddressU: addr,
                    AddressV: addr,
                    AddressW: addr,
                    ComparisonFunc: D3D12_COMPARISON_FUNC_NEVER,
                    MaxLOD: f32::MAX,
                    ..Default::default()
                };
                device.CreateSampler(&desc, heap.GetCPUDescriptorHandleForHeapStart());
                let gpu = heap.GetGPUDescriptorHandleForHeapStart();
                Some((heap, gpu))
            }
        })
        .as_ref()
}

/// Where the raw view of the texture coordinates starts, and how many bytes later they do.
fn uv_view_start(va: u64, alignment: u64) -> (u64, u32) {
    (va & !(alignment - 1), (va & (alignment - 1)) as u32)
}

/// D3D12 wants a raw buffer view to start on 16 bytes (D3D12_RAW_UAV_SRV_BYTE_ALIGNMENT); one on 4 is
/// refused, its slot keeps what it held and the bake reads that. It starts there
/// unless `LARP_RT_OMM_UV_VIEW=0`.
fn uv_view_alignment() -> u64 {
    static AT: OnceLock<u64> = OnceLock::new();
    *AT.get_or_init(|| if std::env::var_os("LARP_RT_OMM_UV_VIEW").is_some_and(|v| v == "0") { 4 } else { 16 })
}

pub(crate) struct PreparedItem {
    pub(crate) geometry_index: u32,
    pub(crate) generation: u64,
    tri_count: u32,
    constants: BakeConstants,
    idx_srv: u64,
    decoded_first: Option<u64>,
    #[allow(dead_code)]
    uv_gpu_va: u64,
    srv_table: D3D12_GPU_DESCRIPTOR_HANDLE,
    data_va: u64,
    descs_va: u64,
    scratch_va: u64,
    out_indices: Arc<PooledOmmBuffer>,
    array: ID3D12Resource,
    linkage: ommd::Linkage,
    histogram: [ommd::HistogramEntry; 1],
    uv_refresh: Option<(Arc<crate::shadow::Shadow>, u64, u64)>,
    alpha_host_tex: Option<Arc<crate::resource::HostTexture>>,
    #[cfg_attr(not(test), allow(dead_code))]
    alpha_srv_mip_levels: u32,
    source_keep: Vec<ID3D12Resource>,
}

impl PreparedItem {
    fn as_omm_link(&self, ready: Arc<AtomicBool>) -> OmmLink {
        let keep = vec![self.out_indices.resource().clone()];
        let keep_guards: Vec<OmmGuard> = vec![self.out_indices.clone()];
        OmmLink::with_guards(
            self.array.clone(),
            self.linkage,
            self.tri_count,
            ready,
            keep,
            keep_guards,
        )
    }
}

pub(crate) struct PreparedBake {
    dest: u64,
    pipe: &'static BakePipeline,
    views: Arc<BakeViews>,
    sampler_heap: &'static ID3D12DescriptorHeap,
    sampler_gpu: D3D12_GPU_DESCRIPTOR_HANDLE,
    inputs_slab: Arc<PooledOmmBuffer>,
    scratch_slab: Arc<PooledOmmBuffer>,
    stats_direct_va: u64,
    stats_compute_va: u64,
    ready: Arc<AtomicBool>,
    pub(crate) items: Vec<PreparedItem>,
}

#[allow(dead_code)]
impl PreparedBake {
    pub(crate) fn link_for(&self, geometry_index: u32) -> Option<(OmmLink, u64)> {
        let item = self.items.iter().find(|i| i.geometry_index == geometry_index)?;
        Some((item.as_omm_link(self.ready.clone()), item.generation))
    }

    pub(crate) fn patch_decoded_index_vas(&mut self, indices_va: u64) {
        if indices_va == 0 {
            return;
        }
        for item in &mut self.items {
            if let Some(first) = item.decoded_first {
                item.idx_srv = indices_va + 4 * first;
            }
        }
    }

    pub(crate) fn note_aborted(&self) {
        BAKE_COUNTS.failed.fetch_add(self.items.len() as u64, Ordering::Relaxed);
    }
}

/// Outcome of preparing pending OMM bakes for a BLAS build.
pub(crate) enum PrepareOutcome {
    Prepared(PreparedBake),
    AllCached,
    StagingFailed,
}

/// Allocates buffers and builds D3D12 descriptors for pending `(dest, geometry)`
/// alpha sources without touching any command queue yet.
pub(crate) fn prepare_pending(
    device: &ID3D12Device,
    dest: u64,
    geometries: &[BakeGeometryInput],
) -> PrepareOutcome {
    let candidates: Vec<(BakeGeometryInput, AlphaSource, u64)> = {
        let guard = SOURCES.lock().unwrap_or_else(|e| e.into_inner());
        let Some(map) = guard.as_ref() else {
            return PrepareOutcome::StagingFailed;
        };
        geometries
            .iter()
            .filter(|g| g.tri_count > 0)
            .filter_map(|g| {
                let entry = map.get(&(dest, g.geometry_index))?;
                if !entry.source.has_live_alpha_resource() {
                    return None;
                }
                Some((*g, entry.source.clone(), entry.baked_generation))
            })
            .collect()
    };
    let mut cached_hits = 0usize;
    let pending: Vec<(BakeGeometryInput, AlphaSource)> = candidates
        .into_iter()
        .filter_map(|(g, source, baked_gen)| {
            if baked_gen == source.generation
                && baked_gen != 0
                && omm_of(dest, g.geometry_index)
                    .is_some_and(|l| l.tri_count == g.tri_count && l.is_ready())
            {
                BAKE_COUNTS.skipped_cached.fetch_add(1, Ordering::Relaxed);
                cached_hits += 1;
                return None;
            }
            Some((g, source))
        })
        .collect();
    if pending.is_empty() {
        return if cached_hits > 0 {
            PrepareOutcome::AllCached
        } else {
            PrepareOutcome::StagingFailed
        };
    }
    ensure_pipeline(device);
    let Some(pipe) = PIPELINE.get().and_then(|p| p.as_ref()) else {
        return PrepareOutcome::StagingFailed;
    };
    let Some(stats) = stats_uav(device) else {
        return PrepareOutcome::StagingFailed;
    };
    let Ok(device5) = device.cast::<ID3D12Device5>() else {
        return PrepareOutcome::StagingFailed;
    };
    let Some((sampler_heap, sampler_gpu)) = sampler(device) else {
        return PrepareOutcome::StagingFailed;
    };

    struct StagedGeom {
        geom: BakeGeometryInput,
        source: AlphaSource,
        constants: BakeConstants,
        uv_res: ID3D12Resource,
        uv_byte_offset: u64,
        bound_uv_bytes: u64,
        uv_refresh: Option<(Arc<crate::shadow::Shadow>, u64, u64)>,
        alpha_host_tex: Option<Arc<crate::resource::HostTexture>>,
        validated_alpha: Option<(ID3D12Resource, DXGI_FORMAT, u32)>,
        data_offset: u64,
        descs_offset: u64,
        scratch_offset: u64,
        array_bytes: u64,
        out_indices: Arc<PooledOmmBuffer>,
        histogram: [ommd::HistogramEntry; 1],
    }

    let align = omm::ARRAY_ALIGNMENT.max(256);
    let mut staged: Vec<StagedGeom> = Vec::with_capacity(pending.len());
    let mut total_inputs_bytes: u64 = 0;
    let mut total_scratch_bytes: u64 = 0;

    for (geom, source) in pending {
        let uv_uncertain = (source.flags & omm_bake::BAKE_FLAG_NO_TRANSPARENT_CULL) != 0
            || (source.uv_format == omm_bake::UvFormat::I16Snorm2 as u32
                && !(source.uv_quant_scale > 0.0 && source.uv_quant_scale.is_finite()));
        if uv_uncertain && source.format != Format::FourState {
            BAKE_COUNTS.failed.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        if geom.vertex_count == 0
            || source.uv_stride == 0
            || source.uv_gpu_va == 0
            || (geom.index_width > 0 && geom.index_gpu_va == 0)
        {
            BAKE_COUNTS.failed.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        let upgraded_uv_shadow = match &source.uv_refresh {
            Some((weak, title_va)) => {
                let Some(shadow) = weak.upgrade() else {
                    BAKE_COUNTS.failed.fetch_add(1, Ordering::Relaxed);
                    continue;
                };
                Some((shadow, *title_va))
            }
            None => None,
        };
        let upgraded_alpha_tex = match &source.alpha_host_tex {
            Some(weak) => {
                let Some(tex) = weak.upgrade() else {
                    BAKE_COUNTS.failed.fetch_add(1, Ordering::Relaxed);
                    continue;
                };
                Some(tex)
            }
            None => None,
        };
        let (aligned_uv_va, uv_align_bias) = uv_view_start(source.uv_gpu_va, uv_view_alignment());
        let Some(aligned_uv_offset) = source.uv_offset.checked_add(uv_align_bias) else {
            BAKE_COUNTS.failed.fetch_add(1, Ordering::Relaxed);
            continue;
        };
        let uv_res_match = upgraded_uv_shadow
            .as_ref()
            .map(|(s, _)| &s.buffer)
            .into_iter()
            .chain(source.keep.iter())
            .find_map(|r| {
                // SAFETY: live COM resource pinned by `upgraded_uv_shadow` or `keep`.
                let desc = unsafe { r.GetDesc() };
                if desc.Dimension != D3D12_RESOURCE_DIMENSION_BUFFER || desc.Width == 0 {
                    return None;
                }
                // SAFETY: live buffer resource.
                let base = unsafe { r.GetGPUVirtualAddress() };
                let byte_off = aligned_uv_va.checked_sub(base)?;
                let remaining = desc.Width.checked_sub(byte_off)?;
                (remaining >= 4).then(|| (r.clone(), byte_off, remaining))
            });
        let Some((uv_res, uv_byte_offset, uv_res_remaining)) = uv_res_match else {
            BAKE_COUNTS.failed.fetch_add(1, Ordering::Relaxed);
            continue;
        };
        let declared_uv_bytes = source.uv_buf_bytes.saturating_add(u64::from(uv_align_bias));
        let avail_uv_bytes = declared_uv_bytes.min(uv_res_remaining);
        let bound_uv_bytes = (avail_uv_bytes & !3).min(u64::from(u32::MAX) & !3);
        let uv_elem_bytes: u64 = if source.uv_format == omm_bake::UvFormat::F32x2 as u32 { 8 } else { 4 };
        let last_vertex = u64::from(geom.vertex_count.saturating_sub(1));
        let Some(last_off) = last_vertex
            .checked_mul(u64::from(source.uv_stride))
            .and_then(|v| v.checked_add(u64::from(aligned_uv_offset)))
            .and_then(|v| v.checked_add(uv_elem_bytes))
        else {
            BAKE_COUNTS.failed.fetch_add(1, Ordering::Relaxed);
            continue;
        };
        let needed_uv_bytes = last_off.next_multiple_of(4);
        if bound_uv_bytes < 4 || needed_uv_bytes > bound_uv_bytes {
            BAKE_COUNTS.failed.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        let bound_uv_bytes = needed_uv_bytes.min(bound_uv_bytes);

        let alpha_tex_res: Option<ID3D12Resource> = upgraded_alpha_tex
            .as_ref()
            .map(|h| h.texture.clone())
            .or_else(|| {
                source
                    .keep
                    .iter()
                    .find(|r| unsafe { r.GetDesc() }.Dimension != D3D12_RESOURCE_DIMENSION_BUFFER)
                    .cloned()
            });
        let validated_alpha = match alpha_tex_res {
            Some(tex) => {
                // SAFETY: live COM resource.
                let tdesc = unsafe { tex.GetDesc() };
                let Some(srv_fmt) = validate_texture2d_srv_desc(&tdesc) else {
                    BAKE_COUNTS.failed.fetch_add(1, Ordering::Relaxed);
                    continue;
                };
                Some((tex, srv_fmt, u32::from(tdesc.MipLevels.max(1))))
            }
            None => {
                if source.alpha_srv.ptr == 0 {
                    BAKE_COUNTS.failed.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                None
            }
        };

        let mut aligned_source = source;
        aligned_source.uv_gpu_va = aligned_uv_va;
        aligned_source.uv_offset = aligned_uv_offset;
        let mut constants = BakeConstants::new(
            geom.tri_count,
            geom.vertex_count,
            geom.index_width,
            (geom.index_gpu_va & 3) as u32,
            aligned_source.uv_stride,
            aligned_source.uv_offset,
            aligned_source.level,
            aligned_source.format,
            aligned_source.cutoff,
        );
        constants.alpha_channel = aligned_source.alpha_channel;
        constants.flags = aligned_source.flags;
        constants.uv_format = aligned_source.uv_format;
        constants.uv_buf_bytes = bound_uv_bytes as u32;
        constants.uv_quant_scale = aligned_source.uv_quant_scale;
        constants.uv_xform = aligned_source.uv_xform;

        // Guard against single-shot Dispatch(min(65_535)) leaving trailing triangles uninitialized
        // in pooled VRAM when tri_count exceeds 65_535 * OMM_BAKE_THREADS (4,194,240).
        if geom.tri_count == 0 || geom.tri_count > 65_535 * OMM_BAKE_THREADS {
            BAKE_COUNTS.failed.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        let data_bytes = u64::from(geom.tri_count) * u64::from(constants.omm_stride_bytes);
        let desc_bytes = u64::from(geom.tri_count) * (std::mem::size_of::<ommd::OmmDesc>() as u64);
        let idx_bytes = u64::from(geom.tri_count) * 4;

        let histogram = [ommd::HistogramEntry {
            count: geom.tri_count,
            level: constants.level,
            format: constants.format,
        }];
        let array_desc = ommd::ArrayDesc {
            histogram_entries: 1,
            histogram: histogram.as_ptr(),
            input: 0,
            per_omm: 0,
            per_omm_stride: std::mem::size_of::<ommd::OmmDesc>() as u64,
        };
        let array_inputs = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
            Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE(ommd::TYPE_OPACITY_MICROMAP_ARRAY),
            Flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE,
            NumDescs: 1,
            DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
            Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 {
                pGeometryDescs: (&raw const array_desc).cast(),
            },
        };
        let mut sizes = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
        // SAFETY: CPU-only prebuild query.
        unsafe { device5.GetRaytracingAccelerationStructurePrebuildInfo(&array_inputs, &mut sizes) };
        if sizes.ResultDataMaxSizeInBytes == 0 {
            BAKE_COUNTS.failed.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        let Some(out_indices) = acquire_pooled_uav(device, OmmPoolKind::OutIndices, idx_bytes) else {
            BAKE_COUNTS.failed.fetch_add(1, Ordering::Relaxed);
            continue;
        };

        let data_offset = total_inputs_bytes;
        total_inputs_bytes += data_bytes.max(align).next_multiple_of(align);
        let descs_offset = total_inputs_bytes;
        total_inputs_bytes += desc_bytes.max(align).next_multiple_of(align);
        let scratch_offset = total_scratch_bytes;
        total_scratch_bytes += sizes.ScratchDataSizeInBytes.max(align).next_multiple_of(align);
        let uv_refresh_len = needed_uv_bytes.min(aligned_source.uv_buf_bytes);
        let uv_refresh = upgraded_uv_shadow.map(|(shadow, title_va)| (shadow, title_va, uv_refresh_len));

        staged.push(StagedGeom {
            geom,
            source: aligned_source,
            constants,
            uv_res,
            uv_byte_offset,
            bound_uv_bytes,
            uv_refresh,
            alpha_host_tex: upgraded_alpha_tex,
            validated_alpha,
            data_offset,
            descs_offset,
            scratch_offset,
            array_bytes: sizes.ResultDataMaxSizeInBytes,
            out_indices,
            histogram,
        });
    }

    if staged.is_empty() {
        return PrepareOutcome::StagingFailed;
    }

    let (Some(inputs_slab), Some(scratch_slab)) = (
        acquire_pooled_uav(device, OmmPoolKind::InputsSlab, total_inputs_bytes),
        acquire_pooled_uav(device, OmmPoolKind::ScratchSlab, total_scratch_bytes),
    ) else {
        BAKE_COUNTS.failed.fetch_add(staged.len() as u64, Ordering::Relaxed);
        return PrepareOutcome::StagingFailed;
    };

    let Some(views) = BakeViews::new(device, (staged.len() * 2) as u32) else {
        BAKE_COUNTS.failed.fetch_add(staged.len() as u64, Ordering::Relaxed);
        return PrepareOutcome::StagingFailed;
    };
    // SAFETY: live descriptor heap and plain descriptor increment query.
    let (mut heap_cpu0, mut heap_gpu0, desc_step) = unsafe {
        (
            views.heap.GetCPUDescriptorHandleForHeapStart(),
            views.heap.GetGPUDescriptorHandleForHeapStart(),
            device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize,
        )
    };
    heap_cpu0.ptr += views.first as usize * desc_step;
    heap_gpu0.ptr += u64::from(views.first) * desc_step as u64;
    let mut pair_idx = 0usize;

    // SAFETY: live default-heap slab buffers.
    let (inputs_base, scratch_base) = unsafe {
        (
            inputs_slab.resource().GetGPUVirtualAddress(),
            scratch_slab.resource().GetGPUVirtualAddress(),
        )
    };

    let mut items = Vec::with_capacity(staged.len());
    for g in staged {
        let Some(array) = default_uav_buffer(
            device,
            g.array_bytes,
            D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE,
        ) else {
            BAKE_COUNTS.failed.fetch_add(1, Ordering::Relaxed);
            continue;
        };

        let base_off = pair_idx * 2 * desc_step;
        let uv_cpu = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: heap_cpu0.ptr + base_off };
        let tex_cpu = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: heap_cpu0.ptr + base_off + desc_step };
        let srv_table = D3D12_GPU_DESCRIPTOR_HANDLE { ptr: heap_gpu0.ptr + base_off as u64 };
        pair_idx += 1;

        let uv_srv_desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_R32_TYPELESS,
            ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Buffer: D3D12_BUFFER_SRV {
                    FirstElement: g.uv_byte_offset / 4,
                    NumElements: (g.bound_uv_bytes / 4) as u32,
                    StructureByteStride: 0,
                    Flags: D3D12_BUFFER_SRV_FLAG_RAW,
                },
            },
        };
        if views.place.is_some() {
            // A refused view leaves its slot as it was, and in a used place that is a view of a
            // buffer which may be gone: nothing is there instead.
            let mut nothing = uv_srv_desc;
            nothing.Anonymous.Buffer.FirstElement = 0;
            nothing.Anonymous.Buffer.NumElements = 1;
            let no_texture = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D12_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1, PlaneSlice: 0, ResourceMinLODClamp: 0.0 },
                },
            };
            // SAFETY: null views into the two slots of this bake's place.
            unsafe {
                device.CreateShaderResourceView(None::<&ID3D12Resource>, Some(&nothing), uv_cpu);
                device.CreateShaderResourceView(None::<&ID3D12Resource>, Some(&no_texture), tex_cpu);
            }
        }
        crate::byteviews::srv(device, &g.uv_res, &uv_srv_desc, 4, uv_cpu);

        let alpha_srv_mip_levels = g.validated_alpha.as_ref().map_or(1, |(_, _, mips)| (*mips).max(1));
        match &g.validated_alpha {
            Some((tex, fmt, mips)) => {
                let tex_srv_desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                    Format: *fmt,
                    ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                    Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                    Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                        Texture2D: D3D12_TEX2D_SRV {
                            MostDetailedMip: 0,
                            MipLevels: (*mips).max(1),
                            PlaneSlice: 0,
                            ResourceMinLODClamp: 0.0,
                        },
                    },
                };
                // SAFETY: validated Texture2D resource and CPU descriptor of `views`.
                unsafe { device.CreateShaderResourceView(tex, Some(&tex_srv_desc), tex_cpu) };
            }
            None => {
                let null_tex_desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                    Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                    ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                    Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                    Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                        Texture2D: D3D12_TEX2D_SRV {
                            MostDetailedMip: 0,
                            MipLevels: 1,
                            PlaneSlice: 0,
                            ResourceMinLODClamp: 0.0,
                        },
                    },
                };
                // SAFETY: null Texture2D SRV for custom-eval tests.
                unsafe { device.CreateShaderResourceView(None::<&ID3D12Resource>, Some(&null_tex_desc), tex_cpu) };
            }
        }

        // SAFETY: live default-heap buffers.
        let (indices_va, array_va) =
            unsafe { (g.out_indices.resource().GetGPUVirtualAddress(), array.GetGPUVirtualAddress()) };
        let data_va = inputs_base + g.data_offset;
        let descs_va = inputs_base + g.descs_offset;
        let scratch_va = scratch_base + g.scratch_offset;
        let idx_srv = if g.geom.index_width > 0 { g.geom.index_gpu_va & !3 } else { g.source.uv_gpu_va & !3 };
        let linkage = ommd::Linkage {
            index_buffer: indices_va,
            index_stride: 4,
            index_format: DXGI_FORMAT_R32_UINT.0,
            base_location: 0,
            array: array_va,
        };
        let mut source_keep = g.source.keep;
        source_keep.push(g.uv_res);
        if let Some((tex, _, _)) = g.validated_alpha {
            source_keep.push(tex);
        }
        items.push(PreparedItem {
            geometry_index: g.geom.geometry_index,
            generation: g.source.generation,
            tri_count: g.geom.tri_count,
            constants: g.constants,
            idx_srv,
            decoded_first: g.geom.decoded_first,
            uv_gpu_va: g.source.uv_gpu_va,
            srv_table,
            data_va,
            descs_va,
            scratch_va,
            out_indices: g.out_indices,
            array,
            linkage,
            histogram: g.histogram,
            uv_refresh: g.uv_refresh,
            alpha_host_tex: g.alpha_host_tex,
            alpha_srv_mip_levels,
            source_keep,
        });
    }

    if items.is_empty() {
        return PrepareOutcome::StagingFailed;
    }

    PrepareOutcome::Prepared(PreparedBake {
        dest,
        pipe,
        views: Arc::new(views),
        sampler_heap,
        sampler_gpu: *sampler_gpu,
        inputs_slab,
        scratch_slab,
        stats_direct_va: stats.direct.uav_va,
        stats_compute_va: stats.compute.uav_va,
        ready: Arc::new(AtomicBool::new(false)),
        items,
    })
}

/// Records all compute alpha-eval dispatches, barriers, and OMM array builds in
/// `prepared` onto `list4`.
///
/// # Safety
/// Caller must ensure `list4` is open for recording, every resource in `prepared`
/// outlives GPU execution of `list4`, and all sampled alpha textures are in a
/// compute-readable SRV layout/state.
unsafe fn record_prepared_commands(
    host: Option<&crate::host::HostList>,
    list4: &ID3D12GraphicsCommandList4,
    prepared: &PreparedBake,
    is_compute: bool,
) {
    // SAFETY: caller upholds list state, resource lifetimes, and SRV states.
    unsafe {
        let npsr = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
        let uav = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;

        let mut pre_barriers = Vec::new();
        if prepared.inputs_slab.is_npsr() {
            pre_barriers.push(transition_barrier(prepared.inputs_slab.resource(), npsr, uav));
        }
        for item in &prepared.items {
            if item.out_indices.is_npsr() {
                pre_barriers.push(transition_barrier(item.out_indices.resource(), npsr, uav));
            }
        }
        if !pre_barriers.is_empty() {
            list4.ResourceBarrier(&pre_barriers);
        }

        list4.SetComputeRootSignature(&prepared.pipe.root);
        list4.SetPipelineState(&prepared.pipe.pso);
        let heaps = [Some(prepared.views.heap.clone()), Some(prepared.sampler_heap.clone())];
        list4.SetDescriptorHeaps(&heaps);
        if let Some(host) = host {
            // (No later pass or clear may name a slot of the title's heap
            // before the next draw or dispatch sets it again.)
            host.set_bound_view_heap(0);
        }
        list4.SetComputeRootDescriptorTable(3, prepared.sampler_gpu);
        for item in &prepared.items {
            let raw_consts = item.constants.as_u32_slice();
            list4.SetComputeRoot32BitConstants(0, BakeConstants::NUM_32BIT_VALUES, raw_consts.as_ptr().cast(), 0);
            list4.SetComputeRootShaderResourceView(1, item.idx_srv);
            list4.SetComputeRootDescriptorTable(2, item.srv_table);
            list4.SetComputeRootUnorderedAccessView(4, item.data_va);
            list4.SetComputeRootUnorderedAccessView(5, item.descs_va);
            list4.SetComputeRootUnorderedAccessView(6, item.linkage.index_buffer);
            let stats_va = if is_compute { prepared.stats_compute_va } else { prepared.stats_direct_va };
            list4.SetComputeRootUnorderedAccessView(7, stats_va);
            let groups = item.tri_count.div_ceil(OMM_BAKE_THREADS).min(65_535);
            #[cfg(not(feature = "diagnostics"))]
            if let Some(host) = host {
                host.note_program(|| {
                    format!(
                        "rt omm_bake [g={} tri={} lvl={} groups={groups}]",
                        item.geometry_index, item.tri_count, item.constants.level
                    )
                });
            }
            list4.Dispatch(groups, 1, 1);
        }

        let mut barriers = Vec::with_capacity(1 + prepared.items.len());
        barriers.push(transition_barrier(prepared.inputs_slab.resource(), uav, npsr));
        for item in &prepared.items {
            barriers.push(transition_barrier(item.out_indices.resource(), uav, npsr));
        }
        list4.ResourceBarrier(&barriers);

        for item in &prepared.items {
            let array_desc = ommd::ArrayDesc {
                histogram_entries: 1,
                histogram: item.histogram.as_ptr(),
                input: item.data_va,
                per_omm: item.descs_va,
                per_omm_stride: std::mem::size_of::<ommd::OmmDesc>() as u64,
            };
            let array_inputs = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
                Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE(ommd::TYPE_OPACITY_MICROMAP_ARRAY),
                Flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE,
                NumDescs: 1,
                DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
                Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 {
                    pGeometryDescs: (&raw const array_desc).cast(),
                },
            };
            #[cfg(not(feature = "diagnostics"))]
            if let Some(host) = host {
                host.note_program(|| {
                    format!("rt omm_array [g={} tri={}]", item.geometry_index, item.tri_count)
                });
            }
            list4.BuildRaytracingAccelerationStructure(
                &D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
                    DestAccelerationStructureData: item.linkage.array,
                    Inputs: array_inputs,
                    SourceAccelerationStructureData: 0,
                    ScratchAccelerationStructureData: item.scratch_va,
                },
                None,
            );
        }

        // Transition `inputs_slab` back to UAV right after the OMM array builds so it returns
        // to the pool ready for compute writes. Leave `out_indices` in NPSR because the BLAS
        // build immediately following `record_prepared_on_host` reads it as NPSR.
        let mut post_barriers = Vec::with_capacity(prepared.items.len() + 1);
        for item in &prepared.items {
            post_barriers.push(uav_barrier(&item.array));
        }
        post_barriers.push(transition_barrier(prepared.inputs_slab.resource(), npsr, uav));
        list4.ResourceBarrier(&post_barriers);
    }
}

/// Checks whether all sampled alpha textures in `prepared` are in layouts that can
/// legally be transitioned and sampled on `host` (rejects `LAYOUT_UNDEFINED` on both
/// Direct and Compute lists so `around_for` never emits an invalid `LayoutAfter = UNDEFINED`
/// barrier, and uses same-list subresource-0 layout tracking).
pub(crate) fn compute_textures_legal(host: &crate::host::HostList, prepared: &PreparedBake) -> bool {
    let compute = host.is_compute();
    for item in &prepared.items {
        let Some(ref copy) = item.alpha_host_tex else { continue };
        if copy.rest().is_some() {
            if compute && !host.own_can_read_compute(copy) {
                return false;
            }
            continue;
        }
        let Some(layout_now) = host.layout_of_now(copy, 0) else {
            return false;
        };
        if layout_now == crate::barriers::LAYOUT_UNDEFINED {
            return false;
        }
        if compute
            && !crate::barriers::holds(layout_now, crate::barriers::ACCESS_SHADER_RESOURCE)
            && !crate::barriers::is_compute_legal_layout(D3D12_BARRIER_LAYOUT(layout_now as i32))
        {
            return false;
        }
    }
    true
}

/// Records `prepared` inline on `host.list` before the BLAS build.
#[allow(dead_code)]
pub(crate) fn record_prepared_on_host(
    host: &crate::host::HostList,
    state: &mut crate::draw::State,
    prepared: &PreparedBake,
) -> bool {
    let Ok(list4) = host.list.cast::<ID3D12GraphicsCommandList4>() else {
        return false;
    };
    let compute = host.is_compute();
    let mut there_all: Vec<crate::barriers::Texture> = Vec::new();
    let mut back_all: Vec<crate::barriers::Texture> = Vec::new();
    let mut own_reads: Vec<Arc<crate::resource::HostTexture>> = Vec::new();
    let mut seen_tex: HashSet<usize> = HashSet::new();
    for item in &prepared.items {
        let Some(ref copy) = item.alpha_host_tex else { continue };
        let key = Arc::as_ptr(copy) as usize;
        if !seen_tex.insert(key) {
            continue;
        }
        if copy.rest().is_some() {
            if compute && !host.own_can_read_compute(copy) {
                return false;
            }
            own_reads.push(copy.clone());
            continue;
        }
        let Some(layout_now) = host.layout_of_now(copy, 0) else {
            return false;
        };
        if layout_now == crate::barriers::LAYOUT_UNDEFINED {
            return false;
        }
        if !crate::barriers::holds(layout_now, crate::barriers::ACCESS_SHADER_RESOURCE) {
            if compute
                && !crate::barriers::is_compute_legal_layout(D3D12_BARRIER_LAYOUT(layout_now as i32))
            {
                static ONCE: std::sync::Once = std::sync::Once::new();
                ONCE.call_once(|| {
                    tracing::warn!(
                        layout = layout_now,
                        "rt_omm_bake: aborting bake on compute list due to Direct-only texture layout (said once)"
                    );
                });
                return false;
            }
            let [to, from] = crate::barriers::around_for(
                &copy.texture,
                [0, 0, 0, 0, 0, 0],
                layout_now,
                crate::barriers::ACCESS_SHADER_RESOURCE,
                compute,
            );
            there_all.push(to);
            back_all.push(from);
        }
    }
    for item in &prepared.items {
        if let Some((ref shadow, title_va, len)) = item.uv_refresh {
            let (start, span) = shadow.span();
            if title_va >= start && title_va < start.saturating_add(span) {
                let refresh_len = len.min(shadow.left(title_va));
                if refresh_len > 0 {
                    shadow.refresh(
                        host,
                        title_va,
                        refresh_len,
                        crate::askwhy::Ask::sized(crate::askwhy::Who::RtRange, refresh_len),
                    );
                }
            }
        }
    }
    for copy in &own_reads {
        host.own_use(copy, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE.0 as u32);
    }
    if !there_all.is_empty() {
        crate::barriers::record_textures(&host.list, &there_all);
    }
    // SAFETY: `host.list` is open, `state.host_heaps_and_compute_lost()` invalidates cached
    // compute PSO/root and heaps for subsequent draws, sampled alpha textures were transitioned,
    // and all resources below are pinned via `host.keep`.
    unsafe { record_prepared_commands(Some(host), &list4, prepared, compute) };
    if let Some(stats) = STATS_UAV.get().and_then(|s| s.as_ref()) {
        let slot_uav = if compute { &stats.compute.uav } else { &stats.direct.uav };
        host.keep(slot_uav);
    }
    if !back_all.is_empty() {
        crate::barriers::record_textures(&host.list, &back_all);
    }
    state.host_heaps_and_compute_lost();
    host.keep(&prepared.views.heap);
    host.hold(Box::new(prepared.views.clone()));
    host.keep(prepared.inputs_slab.resource());
    host.hold(Box::new(prepared.inputs_slab.clone()));
    host.keep(prepared.scratch_slab.resource());
    host.hold(Box::new(prepared.scratch_slab.clone()));
    for item in &prepared.items {
        host.keep(&item.array);
        host.keep(item.out_indices.resource());
        host.hold(Box::new(item.out_indices.clone()));
        if let Some(ref tex) = item.alpha_host_tex {
            host.keep(&tex.texture);
        }
        for r in &item.source_keep {
            host.keep(r);
        }
    }
    let ready = prepared.ready.clone();
    let inputs_slab = prepared.inputs_slab.clone();
    let out_indices: Vec<Arc<PooledOmmBuffer>> =
        prepared.items.iter().map(|i| i.out_indices.clone()).collect();
    host.defer_host(move || {
        inputs_slab.set_npsr(false);
        for buf in &out_indices {
            buf.set_npsr(true);
        }
        crate::host::retire(OmmReadyGuard(ready.clone()));
    });
    true
}

/// Commits `prepared`'s `OmmLink`s and `baked_generation` after recording succeeded.
#[allow(dead_code)]
pub(crate) fn commit_prepared(prepared: &PreparedBake) {
    for item in &prepared.items {
        link_omm(
            prepared.dest,
            item.geometry_index,
            Some(item.as_omm_link(prepared.ready.clone())),
        );
        {
            let mut guard = SOURCES.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = guard
                .as_mut()
                .and_then(|m| m.get_mut(&(prepared.dest, item.geometry_index)))
            {
                entry.baked_generation = item.generation;
            }
        }
        BAKE_COUNTS.dispatched.fetch_add(1, Ordering::Relaxed);
    }
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn bake_pending(device: &ID3D12Device, dest: u64, geometries: &[BakeGeometryInput]) -> bool {
    let prepared = match prepare_pending(device, dest, geometries) {
        PrepareOutcome::Prepared(p) => p,
        PrepareOutcome::AllCached => return true,
        PrepareOutcome::StagingFailed => return false,
    };
    let mut worker_guard = WORKER.lock().unwrap_or_else(|e| e.into_inner());
    if worker_guard.is_none() {
        *worker_guard = BakeWorker::create(device);
    }
    let Some(worker) = worker_guard.as_mut() else {
        prepared.note_aborted();
        return false;
    };
    // SAFETY: worker fence completed before the previous return.
    let ok = unsafe {
        if worker.alloc.Reset().is_err() || worker.list.Reset(&worker.alloc, None).is_err() {
            false
        } else {
            record_prepared_commands(None, &worker.list, &prepared, false);
            if worker.list.Close().is_err() {
                false
            } else if let Ok(command) = worker.list.cast::<ID3D12CommandList>() {
                crate::queues::run(&worker.queue, &[Some(command)]);
                worker.wait_for_fence(device)
            } else {
                false
            }
        }
    };
    if !ok {
        prepared.note_aborted();
        return false;
    }
    prepared.inputs_slab.set_npsr(false);
    for item in &prepared.items {
        item.out_indices.set_npsr(true);
    }
    prepared.ready.store(true, Ordering::Release);
    commit_prepared(&prepared);
    true
}

#[allow(dead_code)]
pub(crate) fn mip_disagree_count() -> u64 {
    refresh_mip_disagree_from_mapped()
}

#[derive(Default)]
struct RtMatFunnel {
    obs: AtomicU64,
    miss_r: AtomicU64,
    miss_tlas: AtomicU64,
    tlas: AtomicU64,
    rb_enq: AtomicU64,
    rb_done: AtomicU64,
    cpu: AtomicU64,
    rej_inst: AtomicU64,
    rej_flags: AtomicU64,
    rej_cutoff: AtomicU64,
    rej_uv: AtomicU64,
    rej_alpha: AtomicU64,
    rej_conf: AtomicU64,
    ready: AtomicU64,
}

static RT_MAT_FUNNEL: RtMatFunnel = RtMatFunnel {
    obs: AtomicU64::new(0),
    miss_r: AtomicU64::new(0),
    miss_tlas: AtomicU64::new(0),
    tlas: AtomicU64::new(0),
    rb_enq: AtomicU64::new(0),
    rb_done: AtomicU64::new(0),
    cpu: AtomicU64::new(0),
    rej_inst: AtomicU64::new(0),
    rej_flags: AtomicU64::new(0),
    rej_cutoff: AtomicU64::new(0),
    rej_uv: AtomicU64::new(0),
    rej_alpha: AtomicU64::new(0),
    rej_conf: AtomicU64::new(0),
    ready: AtomicU64::new(0),
};

pub(crate) fn note_rt_mat_obs() {
    RT_MAT_FUNNEL.obs.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn note_rt_mat_miss_r() {
    RT_MAT_FUNNEL.miss_r.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn note_rt_mat_miss_tlas() {
    RT_MAT_FUNNEL.miss_tlas.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn note_rt_mat_rej_uv() {
    RT_MAT_FUNNEL.rej_uv.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn note_rt_mat_rej_alpha() {
    RT_MAT_FUNNEL.rej_alpha.fetch_add(1, Ordering::Relaxed);
}

/// Lock-free OMM telemetry snapshot for the F9 Full stats overlay:
/// `(dispatched, cached, failed, ready)`.
pub(crate) fn overlay_counts() -> (u64, u64, u64, u64) {
    (
        BAKE_COUNTS.dispatched.load(Ordering::Relaxed),
        BAKE_COUNTS.skipped_cached.load(Ordering::Relaxed),
        BAKE_COUNTS.failed.load(Ordering::Relaxed),
        RT_MAT_FUNNEL.ready.load(Ordering::Relaxed),
    )
}

#[allow(dead_code)]
pub(crate) fn summary() -> String {
    let (total, ia, mesh, bindless) = vertex_source_counts();
    let mip_disagree = refresh_mip_disagree_from_mapped();
    format!(
        "omm_sources={total} (ia={ia} mesh={mesh} bindless={bindless}) omm_bake_dispatched={} omm_bake_cached={} omm_bake_failed={} omm_deferred_rebuilds={} omm_pool_hits={} omm_pool_allocs={} omm_mip_disagree={mip_disagree} rt_mat_obs={} rt_mat_miss_r={} rt_mat_miss_tlas={} rt_mat_tlas={} rt_mat_rb_enq={} rt_mat_rb_done={} rt_mat_cpu={} rt_mat_rej_inst={} rt_mat_rej_flags={} rt_mat_rej_cutoff={} rt_mat_rej_uv={} rt_mat_rej_alpha={} rt_mat_rej_conf={} rt_mat_ready={}",
        BAKE_COUNTS.dispatched.load(Ordering::Relaxed),
        BAKE_COUNTS.skipped_cached.load(Ordering::Relaxed),
        BAKE_COUNTS.failed.load(Ordering::Relaxed),
        BAKE_COUNTS.deferred_rebuilds.load(Ordering::Relaxed),
        BAKE_COUNTS.pool_hits.load(Ordering::Relaxed),
        BAKE_COUNTS.pool_allocs.load(Ordering::Relaxed),
        RT_MAT_FUNNEL.obs.load(Ordering::Relaxed),
        RT_MAT_FUNNEL.miss_r.load(Ordering::Relaxed),
        RT_MAT_FUNNEL.miss_tlas.load(Ordering::Relaxed),
        RT_MAT_FUNNEL.tlas.load(Ordering::Relaxed),
        RT_MAT_FUNNEL.rb_enq.load(Ordering::Relaxed),
        RT_MAT_FUNNEL.rb_done.load(Ordering::Relaxed),
        RT_MAT_FUNNEL.cpu.load(Ordering::Relaxed),
        RT_MAT_FUNNEL.rej_inst.load(Ordering::Relaxed),
        RT_MAT_FUNNEL.rej_flags.load(Ordering::Relaxed),
        RT_MAT_FUNNEL.rej_cutoff.load(Ordering::Relaxed),
        RT_MAT_FUNNEL.rej_uv.load(Ordering::Relaxed),
        RT_MAT_FUNNEL.rej_alpha.load(Ordering::Relaxed),
        RT_MAT_FUNNEL.rej_conf.load(Ordering::Relaxed),
        RT_MAT_FUNNEL.ready.load(Ordering::Relaxed),
    )
}

/// Stride in bytes of one record in the title's ray-tracing material table `R`.
pub(crate) const RT_MATERIAL_RECORD_STRIDE: usize = 116;
/// Number of `u32` dwords per `R` record (`116 / 4 = 29`).
pub(crate) const RT_MATERIAL_RECORD_WORDS: usize = 29;
/// Material flag bits at `R[r] + 0` that require `Proceed()` and must never be bypassed by OMMs:
/// `0x1000`, `0x800`, `0x200` (hit bookkeeping), `0x3C000` (reject), `0x40000` (dual alpha test 2).
pub(crate) const FORBIDDEN_RT_MAT_FLAGS: u32 = 0x1000 | 0x800 | 0x200 | 0x3C000 | 0x40000;
/// `D3D12_RAYTRACING_INSTANCE_DESC::InstanceID` bit 23 (`0x80_0000`): reflection alpha-test gate.
pub(crate) const INSTANCE_ALPHA_TEST_BIT23: u32 = 1 << 23;
/// `InstanceContributionToHitGroupIndex` upper bits `14..23` (`0x00FF_C000`):
/// when set, `r1` (`& 0xFFFFFF`) and `r2` (`& 0x3FFF`) diverge.
pub(crate) const INSTANCE_CONTRIB_UPPER_MASK: u32 = 0x00FF_C000;
/// Maximum `R` records copied in one async readback (`16384 * 116 = 1,900,544` B).
pub(crate) const MAX_RT_READBACK_RECORDS: u32 = 16384;
/// Maximum `D3D12_HEAP_TYPE_READBACK` slots in `SubmissionRing`.
const MAX_READBACK_RING_SLOTS: usize = 32;
const MAX_TLAS_SNAPSHOTS: usize = 256;
const MAX_TEAR_GUARD_ENTRIES: usize = 65536;
const MAX_PENDING_BLAS_REBUILDS: usize = 8192;
const PASS_VERDICT_STALE_FRAMES: u64 = 180;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum RtPassKind {
    Reflection,
    Shadow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RtRecordReject {
    InstGate,
    Flags,
    Cutoff,
    UvXform,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ParsedRtMaterial {
    pub mat_flags: u32,
    pub uv_hdr_slot: u32,
    pub alpha_slot: u32,
    pub uv_xform: [f32; 4],
    pub cutoff: f32,
}

/// [`ParsedRtMaterial`] as a key: its slots, flags, transform and cutoff.
type MaterialWords = (u32, u32, u32, [u32; 4], u32);

impl ParsedRtMaterial {
    fn words(&self) -> MaterialWords {
        (self.alpha_slot, self.uv_hdr_slot, self.mat_flags, self.uv_xform.map(f32::to_bits), self.cutoff.to_bits())
    }
}

pub(crate) fn parse_rt_material_record_checked(
    words: &[u32; RT_MATERIAL_RECORD_WORDS],
    require_bit23: bool,
    alpha_bit23: bool,
) -> Result<ParsedRtMaterial, RtRecordReject> {
    if require_bit23 && !alpha_bit23 {
        return Err(RtRecordReject::InstGate);
    }
    let mat_flags = words[0];
    if (mat_flags & FORBIDDEN_RT_MAT_FLAGS) != 0 {
        return Err(RtRecordReject::Flags);
    }
    let uv_hdr_slot = (words[4] << 5) >> 5;
    let alpha_slot = (words[13] << 5) >> 5;
    let uv_xform = [
        f32::from_bits(words[17]),
        f32::from_bits(words[18]),
        f32::from_bits(words[19]),
        f32::from_bits(words[20]),
    ];
    if uv_xform.iter().any(|v| !v.is_finite()) || uv_xform[0] == 0.0 || uv_xform[1] == 0.0 {
        return Err(RtRecordReject::UvXform);
    }
    let cutoff = f32::from_bits(words[21]);
    if !cutoff.is_finite() || cutoff <= 0.0 || (cutoff - 0.1).abs() >= 1e-4 {
        return Err(RtRecordReject::Cutoff);
    }
    Ok(ParsedRtMaterial {
        mat_flags,
        uv_hdr_slot,
        alpha_slot,
        uv_xform,
        cutoff,
    })
}

#[cfg(test)]
pub(crate) fn parse_rt_material_record(
    words: &[u32; RT_MATERIAL_RECORD_WORDS],
    alpha_bit23: bool,
) -> Option<ParsedRtMaterial> {
    parse_rt_material_record_checked(words, true, alpha_bit23).ok()
}

pub(crate) fn decode_uv_stream_header(
    hdr_word12: u32,
    quant_scale_f32: Option<f32>,
) -> Option<(u32, u32, u32, f32)> {
    let fmt_tag = hdr_word12 & 0xF;
    let uv_stride = (hdr_word12 >> 3) & 60;
    let uv_byte_off = (hdr_word12 >> 7) & 0x1FF_FFFC;
    if uv_stride == 0 {
        return None;
    }
    let (uv_format, uv_quant_scale) = if fmt_tag == 2 {
        (omm_bake::UvFormat::F32x2 as u32, 1.0f32)
    } else {
        let q = quant_scale_f32?;
        if !q.is_finite() || q <= 0.0 {
            return None;
        }
        (omm_bake::UvFormat::I16Snorm2 as u32, q)
    };
    Some((uv_format, uv_stride, uv_byte_off, uv_quant_scale))
}

#[derive(Clone)]
pub(crate) struct ResolvedRtResources {
    pub alpha_host_tex: Option<Weak<crate::resource::HostTexture>>,
    pub alpha_res: Option<ID3D12Resource>,
    pub alpha_srv: D3D12_GPU_DESCRIPTOR_HANDLE,
    pub slot_check: Option<(Weak<Vec<Mutex<Option<ID3D12Resource>>>>, u32, usize)>,
    pub srv_heap: ID3D12DescriptorHeap,
    pub uv_hdr_va: u64,
    pub uv_gpu_va: u64,
    pub uv_buf_bytes: u64,
    pub uv_format: u32,
    pub uv_stride: u32,
    pub uv_offset: u32,
    pub uv_quant_scale: f32,
    pub uv_refresh: Weak<crate::shadow::Shadow>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ResolvedMaterialKey {
    pub alpha_res_ptr: usize,
    pub uv_hdr_res_ptr: usize,
    pub uv_hdr_va: u64,
    pub uv_xform_bits: [u32; 4],
    pub cutoff_bits: u32,
    pub mat_flags: u32,
}

impl ResolvedMaterialKey {
    pub(crate) fn from_parts(
        alpha_res_ptr: usize,
        uv_hdr_res_ptr: usize,
        uv_hdr_va: u64,
        mat: &ParsedRtMaterial,
    ) -> Self {
        Self {
            alpha_res_ptr,
            uv_hdr_res_ptr,
            uv_hdr_va,
            uv_xform_bits: mat.uv_xform.map(f32::to_bits),
            cutoff_bits: mat.cutoff.to_bits(),
            mat_flags: mat.mat_flags,
        }
    }
}

#[derive(Clone)]
pub(crate) struct ResolvedRtMaterial {
    pub key: ResolvedMaterialKey,
    pub mat: ParsedRtMaterial,
    pub resources: Option<ResolvedRtResources>,
}

impl ResolvedRtMaterial {
    fn to_alpha_source(&self, generation: u64) -> Option<AlphaSource> {
        let res = self.resources.as_ref()?;
        Some(AlphaSource {
            uv_gpu_va: res.uv_gpu_va,
            uv_buf_bytes: res.uv_buf_bytes,
            uv_stride: res.uv_stride,
            uv_offset: res.uv_offset,
            uv_format: res.uv_format,
            srv_heap: res.srv_heap.clone(),
            alpha_srv: res.alpha_srv,
            cutoff: self.mat.cutoff,
            alpha_channel: 3,
            flags: 0,
            level: omm_bake::configured_level(),
            format: Format::FourState,
            uv_quant_scale: res.uv_quant_scale,
            uv_xform: self.mat.uv_xform,
            generation,
            source_kind: SourceKind::Bindless,
            slot_check: res.slot_check.clone(),
            uv_refresh: Some((res.uv_refresh.clone(), res.uv_hdr_va)),
            alpha_host_tex: res.alpha_host_tex.clone(),
            keep: res.alpha_res.iter().cloned().collect(),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct TlasInstanceEntry {
    pub title_blas_va: u64,
    pub alpha_bit23: bool,
    pub contrib_upper_nonzero: bool,
    pub contrib_base: u32,
}

#[derive(Clone)]
struct TlasSnapshot {
    count: u32,
    hash: u64,
    rehyd_epoch: u64,
    entries: Vec<TlasInstanceEntry>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TearStatus {
    PendingFirstFrame,
    Stable,
}

struct TearEntry {
    words: [u32; RT_MATERIAL_RECORD_WORDS],
    frame: u64,
    promoted: bool,
}

#[derive(Clone)]
enum PassGeomVerdict {
    Agreed(ResolvedRtMaterial),
    Pending,
    Conflict,
}

#[derive(Clone)]
struct ValidatedRtEntry {
    key: ResolvedMaterialKey,
    source: Option<AlphaSource>,
}

#[derive(Default)]
pub(crate) struct RtMaterialRegistry {
    non_opaque_rehyd: HashMap<u64, Vec<u32>>,
    rehyd_epoch: u64,
    /// The epoch each of `non_opaque_rehyd` was last made or changed in.
    marked: HashMap<u64, u64>,
    tlas_snapshots: HashMap<u64, TlasSnapshot>,
    tlas_order: VecDeque<u64>,
    tear_guard: HashMap<(u64, u64, u32), TearEntry>,
    pass_verdicts: HashMap<(u64, u32), HashMap<(u64, u64), (PassGeomVerdict, u64)>>,
    validated: HashMap<(u64, u32), ValidatedRtEntry>,
    conflicts: HashSet<(u64, u32)>,
    last_queued_key: HashMap<(u64, u32), ResolvedMaterialKey>,
    pending_blas_rebuilds: VecDeque<u64>,
    pending_blas_set: HashSet<u64>,
    last_cpu_obs_frame: HashMap<(u64, u64, RtPassKind), (u64, u64)>,
    next_generation: u64,
}

impl RtMaterialRegistry {
    fn queue_pending_rebuild(&mut self, dest: u64) {
        if self.pending_blas_set.contains(&dest) {
            return;
        }
        if self.pending_blas_rebuilds.len() >= MAX_PENDING_BLAS_REBUILDS
            && let Some(evicted) = self.pending_blas_rebuilds.pop_front()
        {
            self.pending_blas_set.remove(&evicted);
        }
        self.pending_blas_set.insert(dest);
        self.pending_blas_rebuilds.push_back(dest);
    }

    fn take_pending_rebuilds(&mut self, max: usize) -> Vec<u64> {
        if max == 0 {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(max.min(self.pending_blas_rebuilds.len()));
        while out.len() < max {
            let Some(dest) = self.pending_blas_rebuilds.pop_front() else {
                break;
            };
            self.pending_blas_set.remove(&dest);
            if self.non_opaque_rehyd.contains_key(&dest) {
                out.push(dest);
            }
        }
        out
    }

    fn requeue_pending_rebuilds(&mut self, dests: &[u64]) {
        for &dest in dests.iter().rev() {
            if self.non_opaque_rehyd.contains_key(&dest) && self.pending_blas_set.insert(dest) {
                self.pending_blas_rebuilds.push_front(dest);
            }
        }
    }

    pub(crate) fn mark_non_opaque_rehyd(&mut self, dest: u64, geoms: Vec<u32>) {
        if dest == 0 || geoms.is_empty() {
            return;
        }
        let changed = match self.non_opaque_rehyd.get(&dest) {
            Some(prev) => *prev != geoms,
            None => true,
        };
        if changed {
            self.non_opaque_rehyd.insert(dest, geoms);
            self.rehyd_epoch = self.rehyd_epoch.wrapping_add(1);
            self.marked.insert(dest, self.rehyd_epoch);
        }
        // Clear stale queued-key suppression when a BLAS is freshly rehydrated.
        let keys: Vec<(u64, u32)> = self
            .last_queued_key
            .keys()
            .copied()
            .filter(|&(d, _)| d == dest)
            .collect();
        for k in keys {
            self.last_queued_key.remove(&k);
        }
    }

    pub(crate) fn clear_blas(&mut self, dest: u64) {
        self.marked.remove(&dest);
        if self.non_opaque_rehyd.remove(&dest).is_some() {
            self.rehyd_epoch = self.rehyd_epoch.wrapping_add(1);
        }
        self.pending_blas_set.remove(&dest);
        self.pending_blas_rebuilds.retain(|&d| d != dest);
        self.pass_verdicts.retain(|&(d, _), _| d != dest);
        self.validated.retain(|&(d, _), _| d != dest);
        self.conflicts.retain(|&(d, _)| d != dest);
        self.last_queued_key.retain(|&(d, _), _| d != dest);
    }

    /// Fast 64-bit word hash of ONLY bytes `48..64` (`d12..d15`, i.e., instance flags,
    /// contribution mask, and BLAS address) per 64-byte `D3D12_RAYTRACING_INSTANCE_DESC`.
    /// Ignores the 48-byte transform matrix (`0..48`) so moving cars/peds do not bust
    /// `tlas_snapshots` on every frame, and runs outside the registry mutex.
    pub(crate) fn hash_tlas_instance_meta(raw_bytes: &[u8]) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64 ^ (raw_bytes.len() as u64);
        for chunk in raw_bytes.chunks_exact(64) {
            let w0 = u64::from_le_bytes([
                chunk[48], chunk[49], chunk[50], chunk[51], chunk[52], chunk[53], chunk[54], chunk[55],
            ]);
            let w1 = u64::from_le_bytes([
                chunk[56], chunk[57], chunk[58], chunk[59], chunk[60], chunk[61], chunk[62], chunk[63],
            ]);
            h = (h ^ w0).wrapping_mul(0x9e37_79b9_7f4a_7c15);
            h = (h.rotate_left(27) ^ w1).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        }
        h ^ (h >> 31)
    }

    pub(crate) fn observe_tlas_instances(&mut self, tlas_va: u64, count: u32, raw_bytes: &[u8]) {
        let hash = Self::hash_tlas_instance_meta(raw_bytes);
        self.observe_tlas_instances_with_hash(tlas_va, count, raw_bytes, hash);
    }

    pub(crate) fn observe_tlas_instances_with_hash(
        &mut self,
        tlas_va: u64,
        count: u32,
        raw_bytes: &[u8],
        hash: u64,
    ) {
        if tlas_va == 0 || count == 0 || self.non_opaque_rehyd.is_empty() {
            return;
        }
        if let Some(snap) = self.tlas_snapshots.get(&tlas_va)
            && snap.count == count
            && snap.hash == hash
            && snap.rehyd_epoch == self.rehyd_epoch
        {
            return;
        }
        let mut seen: HashSet<(u64, bool, bool, u32)> = HashSet::new();
        let mut entries: Vec<TlasInstanceEntry> = Vec::new();
        for chunk in raw_bytes.chunks_exact(64) {
            let d12 = u32::from_le_bytes([chunk[48], chunk[49], chunk[50], chunk[51]]);
            let d13 = u32::from_le_bytes([chunk[52], chunk[53], chunk[54], chunk[55]]);
            let d14 = u32::from_le_bytes([chunk[56], chunk[57], chunk[58], chunk[59]]);
            let d15 = u32::from_le_bytes([chunk[60], chunk[61], chunk[62], chunk[63]]);
            let title_blas_va = u64::from(d14) | (u64::from(d15) << 32);
            if !self.non_opaque_rehyd.contains_key(&title_blas_va) {
                continue;
            }
            let alpha_bit23 = (d12 & INSTANCE_ALPHA_TEST_BIT23) != 0;
            let contrib_upper_nonzero = (d13 & INSTANCE_CONTRIB_UPPER_MASK) != 0;
            let contrib_base = d13 & 0x3FFF;
            let dedup_contrib = if contrib_upper_nonzero { 0 } else { contrib_base };
            if seen.insert((title_blas_va, alpha_bit23, contrib_upper_nonzero, dedup_contrib)) {
                entries.push(TlasInstanceEntry {
                    title_blas_va,
                    alpha_bit23,
                    contrib_upper_nonzero,
                    contrib_base,
                });
            }
        }
        if !self.tlas_snapshots.contains_key(&tlas_va) {
            if self.tlas_snapshots.len() >= MAX_TLAS_SNAPSHOTS
                && let Some(evicted) = self.tlas_order.pop_front()
            {
                self.tlas_snapshots.remove(&evicted);
            }
            self.tlas_order.push_back(tlas_va);
        }
        self.tlas_snapshots.insert(
            tlas_va,
            TlasSnapshot {
                count,
                hash,
                rehyd_epoch: self.rehyd_epoch,
                entries,
            },
        );
    }

    fn plan_for_tlas(
        &self,
        tlas_va: u64,
        r_bytes: u64,
        pass_kind: RtPassKind,
    ) -> (Vec<(u64, Vec<u32>, Vec<TlasInstanceEntry>)>, Option<u32>) {
        let Some(snap) = self.tlas_snapshots.get(&tlas_va) else {
            return (Vec::new(), None);
        };
        if snap.entries.is_empty() || self.non_opaque_rehyd.is_empty() {
            return (Vec::new(), None);
        }
        let mut by_blas: HashMap<u64, Vec<TlasInstanceEntry>> = HashMap::new();
        for &entry in &snap.entries {
            if self.non_opaque_rehyd.contains_key(&entry.title_blas_va) {
                by_blas.entry(entry.title_blas_va).or_default().push(entry);
            }
        }
        let mut blases = Vec::with_capacity(by_blas.len());
        let mut max_r: Option<u32> = None;
        for (blas_va, entries) in by_blas {
            let Some(geoms) = self.non_opaque_rehyd.get(&blas_va) else {
                continue;
            };
            for &entry in &entries {
                if pass_kind == RtPassKind::Reflection
                    && (entry.contrib_upper_nonzero || !entry.alpha_bit23)
                {
                    continue;
                }
                for &g in geoms {
                    if let Some(r) = entry.contrib_base.checked_add(g)
                        && r < MAX_RT_READBACK_RECORDS
                        && (u64::from(r) + 1) * (RT_MATERIAL_RECORD_STRIDE as u64) <= r_bytes
                    {
                        max_r = Some(max_r.map_or(r, |m| m.max(r)));
                    }
                }
            }
            blases.push((blas_va, geoms.clone(), entries));
        }
        (blases, max_r)
    }

    fn observe_tear(
        &mut self,
        tlas_va: u64,
        r_va: u64,
        r: u32,
        words: [u32; RT_MATERIAL_RECORD_WORDS],
        frame: u64,
    ) -> TearStatus {
        if self.tear_guard.len() >= MAX_TEAR_GUARD_ENTRIES {
            let cutoff = frame.saturating_sub(600);
            self.tear_guard.retain(|_, v| v.frame >= cutoff);
            if self.tear_guard.len() >= MAX_TEAR_GUARD_ENTRIES {
                self.tear_guard.clear();
            }
        }
        let key = (tlas_va, r_va, r);
        match self.tear_guard.get_mut(&key) {
            Some(prev) => {
                if prev.words != words {
                    prev.words = words;
                    prev.frame = frame;
                    prev.promoted = false;
                    TearStatus::PendingFirstFrame
                } else if frame > prev.frame {
                    prev.promoted = true;
                    TearStatus::Stable
                } else if prev.promoted {
                    TearStatus::Stable
                } else {
                    TearStatus::PendingFirstFrame
                }
            }
            None => {
                self.tear_guard.insert(
                    key,
                    TearEntry {
                        words,
                        frame,
                        promoted: false,
                    },
                );
                TearStatus::PendingFirstFrame
            }
        }
    }

    #[cfg(test)]
    fn already_observed_cpu_frame(
        &self,
        tlas_va: u64,
        r_va: u64,
        pass_kind: RtPassKind,
        frame: u64,
    ) -> bool {
        self.last_cpu_obs_frame
            .get(&(tlas_va, r_va, pass_kind))
            .is_some_and(|&(f, epoch)| f == frame && epoch == self.rehyd_epoch)
    }

    fn mark_cpu_obs_frame(
        &mut self,
        tlas_va: u64,
        r_va: u64,
        pass_kind: RtPassKind,
        frame: u64,
        epoch: u64,
    ) {
        if self.last_cpu_obs_frame.len() >= 256 {
            let cutoff = frame.saturating_sub(4);
            self.last_cpu_obs_frame.retain(|_, (f, _)| *f >= cutoff);
            if self.last_cpu_obs_frame.len() >= 256 {
                self.last_cpu_obs_frame.clear();
            }
        }
        self.last_cpu_obs_frame
            .insert((tlas_va, r_va, pass_kind), (frame, epoch));
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn evaluate_pass_and_reconcile(
        &mut self,
        tlas_va: u64,
        r_va: u64,
        r_bytes: u64,
        frame: u64,
        apply_tear_guard: bool,
        pass_kind: RtPassKind,
        blases: &[(u64, Vec<u32>, Vec<TlasInstanceEntry>)],
        read_record: impl FnMut(u32) -> Option<[u32; RT_MATERIAL_RECORD_WORDS]>,
        resolve_material: impl FnMut(&ParsedRtMaterial) -> Option<ResolvedRtMaterial>,
    ) -> Vec<(u64, u32)> {
        self.evaluate_pass_and_reconcile_with_limit(
            tlas_va,
            r_va,
            r_bytes,
            frame,
            apply_tear_guard,
            pass_kind,
            MAX_RT_READBACK_RECORDS,
            blases,
            read_record,
            resolve_material,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn evaluate_pass_and_reconcile_with_limit(
        &mut self,
        tlas_va: u64,
        r_va: u64,
        r_bytes: u64,
        frame: u64,
        apply_tear_guard: bool,
        pass_kind: RtPassKind,
        max_records: u32,
        blases: &[(u64, Vec<u32>, Vec<TlasInstanceEntry>)],
        mut read_record: impl FnMut(u32) -> Option<[u32; RT_MATERIAL_RECORD_WORDS]>,
        mut resolve_material: impl FnMut(&ParsedRtMaterial) -> Option<ResolvedRtMaterial>,
    ) -> Vec<(u64, u32)> {
        let mut parsed_cache: HashMap<MaterialWords, Option<ResolvedRtMaterial>> = HashMap::new();
        let mut cleared_omms: Vec<(u64, u32)> = Vec::new();
        let require_bit23 = pass_kind == RtPassKind::Reflection;

        for (blas_va, geoms, entries) in blases {
            for &g in geoms {
                let mut agreed: Option<ResolvedRtMaterial> = None;
                let mut conflict = false;
                let mut saw_pending = false;

                for &entry in entries {
                    if require_bit23 && (entry.contrib_upper_nonzero || !entry.alpha_bit23) {
                        RT_MAT_FUNNEL.rej_inst.fetch_add(1, Ordering::Relaxed);
                        conflict = true;
                        break;
                    }
                    let Some(r) = entry.contrib_base.checked_add(g) else {
                        RT_MAT_FUNNEL.rej_inst.fetch_add(1, Ordering::Relaxed);
                        saw_pending = true;
                        continue;
                    };
                    if r >= max_records
                        || (u64::from(r) + 1) * (RT_MATERIAL_RECORD_STRIDE as u64) > r_bytes
                    {
                        RT_MAT_FUNNEL.rej_inst.fetch_add(1, Ordering::Relaxed);
                        saw_pending = true;
                        continue;
                    }
                    let Some(words) = read_record(r) else {
                        saw_pending = true;
                        continue;
                    };
                    if apply_tear_guard
                        && self.observe_tear(tlas_va, r_va, r, words, frame) == TearStatus::PendingFirstFrame
                    {
                        saw_pending = true;
                        continue;
                    }
                    let parsed = match parse_rt_material_record_checked(&words, require_bit23, entry.alpha_bit23) {
                        Ok(p) => p,
                        Err(rej) => {
                            match rej {
                                RtRecordReject::InstGate => RT_MAT_FUNNEL.rej_inst.fetch_add(1, Ordering::Relaxed),
                                RtRecordReject::Flags => RT_MAT_FUNNEL.rej_flags.fetch_add(1, Ordering::Relaxed),
                                RtRecordReject::Cutoff => RT_MAT_FUNNEL.rej_cutoff.fetch_add(1, Ordering::Relaxed),
                                RtRecordReject::UvXform => RT_MAT_FUNNEL.rej_uv.fetch_add(1, Ordering::Relaxed),
                            };
                            conflict = true;
                            break;
                        }
                    };
                    let resolved = parsed_cache
                        .entry(parsed.words())
                        .or_insert_with(|| resolve_material(&parsed))
                        .clone();
                    let Some(mat) = resolved else {
                        conflict = true;
                        break;
                    };
                    match &agreed {
                        Some(first) if first.key != mat.key => {
                            RT_MAT_FUNNEL.rej_conf.fetch_add(1, Ordering::Relaxed);
                            conflict = true;
                            break;
                        }
                        Some(_) => {}
                        None => agreed = Some(mat),
                    }
                }

                let verdict = if conflict {
                    PassGeomVerdict::Conflict
                } else if saw_pending {
                    PassGeomVerdict::Pending
                } else if let Some(mat) = agreed {
                    PassGeomVerdict::Agreed(mat)
                } else {
                    PassGeomVerdict::Pending
                };

                let pass_map = self.pass_verdicts.entry((*blas_va, g)).or_default();
                pass_map.insert((tlas_va, r_va), (verdict, frame));
                let stale_before = frame.saturating_sub(PASS_VERDICT_STALE_FRAMES);
                if pass_map.len() > 1 {
                    pass_map.retain(|_, (_, f)| *f >= stale_before);
                }

                let mut unanimous: Option<ResolvedRtMaterial> = None;
                let mut any_conflict = false;
                let mut any_pending = false;
                let mut cross_pass_mismatch = false;
                for (v, _) in pass_map.values() {
                    match v {
                        PassGeomVerdict::Conflict => {
                            any_conflict = true;
                            break;
                        }
                        PassGeomVerdict::Pending => {
                            any_pending = true;
                        }
                        PassGeomVerdict::Agreed(mat) => match &unanimous {
                            Some(first) if first.key != mat.key => {
                                any_conflict = true;
                                cross_pass_mismatch = true;
                                break;
                            }
                            Some(_) => {}
                            None => unanimous = Some(mat.clone()),
                        },
                    }
                }
                if cross_pass_mismatch {
                    RT_MAT_FUNNEL.rej_conf.fetch_add(1, Ordering::Relaxed);
                }

                if any_conflict {
                    self.conflicts.insert((*blas_va, g));
                    let had_validated = self.validated.remove(&(*blas_va, g)).is_some();
                    self.last_queued_key.remove(&(*blas_va, g));
                    if had_validated || has_omm(*blas_va, g) {
                        cleared_omms.push((*blas_va, g));
                        self.queue_pending_rebuild(*blas_va);
                    }
                } else if !any_pending && let Some(mat) = unanimous {
                    self.conflicts.remove(&(*blas_va, g));
                    let unchanged = self
                        .validated
                        .get(&(*blas_va, g))
                        .is_some_and(|prev| prev.key == mat.key);
                    if !unchanged {
                        self.next_generation = self.next_generation.wrapping_add(1).max(1);
                        let source = mat.to_alpha_source(self.next_generation);
                        self.validated.insert(
                            (*blas_va, g),
                            ValidatedRtEntry {
                                key: mat.key,
                                source,
                            },
                        );
                        RT_MAT_FUNNEL.ready.fetch_add(1, Ordering::Relaxed);
                    }
                    let need_queue = self.last_queued_key.get(&(*blas_va, g)) != Some(&mat.key)
                        && !has_omm(*blas_va, g);
                    if need_queue {
                        self.last_queued_key.insert((*blas_va, g), mat.key);
                        self.queue_pending_rebuild(*blas_va);
                    }
                }
            }
        }

        cleared_omms
    }

    pub(crate) fn validated_source(&self, dest: u64, geometry: u32) -> Option<AlphaSource> {
        if !self.non_opaque_rehyd.contains_key(&dest) || self.conflicts.contains(&(dest, geometry)) {
            return None;
        }
        self.validated.get(&(dest, geometry))?.source.clone()
    }

    pub(crate) fn has_conflict(&self, dest: u64, geometry: u32) -> bool {
        self.conflicts.contains(&(dest, geometry))
    }

    #[cfg(test)]
    pub(crate) fn validated_key(&self, dest: u64, geometry: u32) -> Option<ResolvedMaterialKey> {
        if !self.non_opaque_rehyd.contains_key(&dest) || self.conflicts.contains(&(dest, geometry)) {
            return None;
        }
        self.validated.get(&(dest, geometry)).map(|e| e.key)
    }
}

static RT_MATERIAL_REG: Mutex<Option<RtMaterialRegistry>> = Mutex::new(None);
/// Whether [`RT_MATERIAL_REG`]'s `non_opaque_rehyd` holds anything, stored under its lock by
/// the two that change it ([`mark_non_opaque_rehyd_blas`], [`clear_non_opaque_rehyd_blas`]):
/// every dispatch asks, on every recording thread, with no lock. As with the lock, the answer
/// is of the moment it is asked.
static ANY_NON_OPAQUE_REHYD: AtomicBool = AtomicBool::new(false);

pub(crate) struct ReadbackReadyGuard {
    ready: Arc<AtomicBool>,
}

impl Drop for ReadbackReadyGuard {
    fn drop(&mut self) {
        self.ready.store(true, Ordering::Release);
    }
}

struct PendingReadback {
    tlas_title_va: u64,
    r_title_va: u64,
    r_bytes: u64,
    copy_bytes: u64,
    pass_kind: RtPassKind,
    blases: Vec<(u64, Vec<u32>, Vec<TlasInstanceEntry>)>,
}

struct SubmissionRingSlot {
    buffer: Option<ID3D12Resource>,
    cap: u64,
    ready: Arc<AtomicBool>,
    pending: Option<PendingReadback>,
}

#[derive(Default)]
pub(crate) struct SubmissionRing {
    slots: Vec<SubmissionRingSlot>,
    last_enqueued_frame: HashMap<(u64, u64), u64>,
}

impl SubmissionRing {
    fn has_in_flight_or_same_frame(&self, tlas_va: u64, r_va: u64, frame: u64) -> bool {
        if self.last_enqueued_frame.get(&(tlas_va, r_va)) == Some(&frame) {
            return true;
        }
        self.slots.iter().any(|s| {
            !s.ready.load(Ordering::Acquire)
                && s.pending
                    .as_ref()
                    .is_some_and(|p| p.tlas_title_va == tlas_va && p.r_title_va == r_va)
        })
    }

    fn take_ready_pending(&mut self) -> Vec<(usize, Arc<AtomicBool>, PendingReadback, Option<ID3D12Resource>)> {
        let mut out = Vec::new();
        for (idx, slot) in self.slots.iter_mut().enumerate() {
            if slot.ready.load(Ordering::Acquire)
                && let Some(pending) = slot.pending.take()
            {
                out.push((idx, slot.ready.clone(), pending, slot.buffer.clone()));
            }
        }
        out
    }

    fn acquire_slot_with(
        &mut self,
        need_bytes: u64,
        mut alloc_buffer: impl FnMut(u64) -> Option<ID3D12Resource>,
    ) -> Option<(usize, Option<ID3D12Resource>, ReadbackReadyGuard)> {
        let cap_bytes = need_bytes.max(RT_MATERIAL_RECORD_STRIDE as u64).next_multiple_of(64 << 10);
        if let Some((idx, slot)) = self
            .slots
            .iter_mut()
            .enumerate()
            .find(|(_, s)| {
                s.ready.load(Ordering::Acquire)
                    && s.pending.is_none()
                    && s.buffer.is_some()
                    && s.cap >= need_bytes
            })
        {
            slot.ready.store(false, Ordering::Release);
            return Some((
                idx,
                slot.buffer.clone(),
                ReadbackReadyGuard {
                    ready: slot.ready.clone(),
                },
            ));
        }
        if let Some((idx, slot)) = self
            .slots
            .iter_mut()
            .enumerate()
            .find(|(_, s)| s.ready.load(Ordering::Acquire) && s.pending.is_none())
        {
            let new_buf = alloc_buffer(cap_bytes);
            if let Some(ref b) = new_buf {
                if let Some(old) = slot.buffer.take() {
                    crate::host::retire(old);
                }
                slot.buffer = Some(b.clone());
                slot.cap = cap_bytes;
            }
            slot.ready.store(false, Ordering::Release);
            return Some((
                idx,
                new_buf,
                ReadbackReadyGuard {
                    ready: slot.ready.clone(),
                },
            ));
        }
        if self.slots.len() >= MAX_READBACK_RING_SLOTS {
            return None;
        }
        let buf = alloc_buffer(cap_bytes);
        let ready = Arc::new(AtomicBool::new(false));
        let idx = self.slots.len();
        self.slots.push(SubmissionRingSlot {
            buffer: buf.clone(),
            cap: cap_bytes,
            ready: ready.clone(),
            pending: None,
        });
        Some((idx, buf, ReadbackReadyGuard { ready }))
    }
}

static RT_READBACK_RING: Mutex<Option<SubmissionRing>> = Mutex::new(None);

fn create_readback_buffer(device: &ID3D12Device, size: u64) -> Option<ID3D12Resource> {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Alignment: 0,
        Width: size.max(256),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_NONE,
    };
    let mut buf: Option<ID3D12Resource> = None;
    // SAFETY: plain `D3D12_HEAP_TYPE_READBACK` committed buffer creation.
    unsafe {
        device
            .CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES {
                    Type: D3D12_HEAP_TYPE_READBACK,
                    ..Default::default()
                },
                D3D12_HEAP_FLAG_NONE,
                &desc,
                D3D12_RESOURCE_STATE_COPY_DEST,
                None,
                &mut buf,
            )
            .ok()?;
    }
    buf
}

pub(crate) fn mark_non_opaque_rehyd_blas(dest: u64, geoms: Vec<u32>) {
    let mut guard = RT_MATERIAL_REG.lock().unwrap_or_else(|e| e.into_inner());
    let reg = guard.get_or_insert_with(RtMaterialRegistry::default);
    reg.mark_non_opaque_rehyd(dest, geoms);
    ANY_NON_OPAQUE_REHYD.store(!reg.non_opaque_rehyd.is_empty(), Ordering::Release);
}

pub(crate) fn clear_non_opaque_rehyd_blas(dest: u64) {
    let mut guard = RT_MATERIAL_REG.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(reg) = guard.as_mut() {
        reg.clear_blas(dest);
        ANY_NON_OPAQUE_REHYD.store(!reg.non_opaque_rehyd.is_empty(), Ordering::Release);
    }
}

pub(crate) fn has_non_opaque_rehyd_blases() -> bool {
    ANY_NON_OPAQUE_REHYD.load(Ordering::Acquire)
}

pub(crate) fn observe_tlas_instances(tlas_title_va: u64, count: u32, raw_bytes: &[u8]) {
    if tlas_title_va == 0 || count == 0 {
        return;
    }
    let hash = RtMaterialRegistry::hash_tlas_instance_meta(raw_bytes);
    let mut guard = RT_MATERIAL_REG.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(reg) = guard.as_mut() {
        reg.observe_tlas_instances_with_hash(tlas_title_va, count, raw_bytes, hash);
    }
}

pub(crate) fn rt_material_source(dest: u64, geometry: u32) -> Option<AlphaSource> {
    let guard = RT_MATERIAL_REG.lock().unwrap_or_else(|e| e.into_inner());
    guard.as_ref()?.validated_source(dest, geometry)
}

pub(crate) fn has_rt_material_conflict(dest: u64, geometry: u32) -> bool {
    let guard = RT_MATERIAL_REG.lock().unwrap_or_else(|e| e.into_inner());
    guard.as_ref().is_some_and(|r| r.has_conflict(dest, geometry))
}

pub(crate) fn take_pending_blas_rebuilds(max: usize) -> Vec<u64> {
    let mut guard = RT_MATERIAL_REG.lock().unwrap_or_else(|e| e.into_inner());
    let Some(reg) = guard.as_mut() else {
        return Vec::new();
    };
    reg.take_pending_rebuilds(max)
}

pub(crate) fn requeue_pending_blas_rebuilds(dests: &[u64]) {
    if dests.is_empty() {
        return;
    }
    let mut guard = RT_MATERIAL_REG.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(reg) = guard.as_mut() {
        reg.requeue_pending_rebuilds(dests);
    }
}

pub(crate) fn poll_rt_readbacks(
    frame: u64,
    mut resolve_material: impl FnMut(&ParsedRtMaterial) -> Option<ResolvedRtMaterial>,
) {
    let completed = {
        let mut guard = RT_READBACK_RING.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ring) = guard.as_mut() else {
            return;
        };
        ring.take_ready_pending()
    };
    for (_idx, _ready, pending, buf_opt) in completed {
        let Some(buf) = buf_opt else { continue };
        let mut snapshot = vec![0u8; pending.copy_bytes as usize];
        let mut ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        let range = D3D12_RANGE {
            Begin: 0,
            End: pending.copy_bytes as usize,
        };
        // SAFETY: `ReadbackReadyGuard` dropped on post-submission reset, so GPU writes finished.
        let copied = unsafe {
            if buf.Map(0, Some(&range), Some(&mut ptr)).is_ok() && !ptr.is_null() {
                std::ptr::copy_nonoverlapping(ptr.cast::<u8>(), snapshot.as_mut_ptr(), snapshot.len());
                let empty = D3D12_RANGE { Begin: 0, End: 0 };
                buf.Unmap(0, Some(&empty));
                true
            } else {
                false
            }
        };
        if !copied {
            continue;
        }
        RT_MAT_FUNNEL.rb_done.fetch_add(1, Ordering::Relaxed);
        let cleared = {
            let mut guard = RT_MATERIAL_REG.lock().unwrap_or_else(|e| e.into_inner());
            let Some(reg) = guard.as_mut() else { continue };
            reg.evaluate_pass_and_reconcile_with_limit(
                pending.tlas_title_va,
                pending.r_title_va,
                pending.r_bytes,
                frame,
                false,
                pending.pass_kind,
                MAX_RT_READBACK_RECORDS,
                &pending.blases,
                |r| {
                    let off = (r as usize).checked_mul(RT_MATERIAL_RECORD_STRIDE)?;
                    let slice = snapshot.get(off..off + RT_MATERIAL_RECORD_STRIDE)?;
                    let mut words = [0u32; RT_MATERIAL_RECORD_WORDS];
                    for (i, w) in words.iter_mut().enumerate() {
                        let b = i * 4;
                        *w = u32::from_le_bytes([slice[b], slice[b + 1], slice[b + 2], slice[b + 3]]);
                    }
                    Some(words)
                },
                &mut resolve_material,
            )
        };
        for (blas_va, g) in cleared {
            clear_alpha_source(blas_va, g);
            link_omm(blas_va, g, None);
        }
    }
}

/// A ray pass's look at the materials of a scene in a frame: once for each.
#[derive(Clone, Copy)]
struct LookKey {
    tlas_title_va: u64,
    r_title_va: u64,
    pass_kind: RtPassKind,
    frame: u64,
    /// The structures' state the look was taken at (`rehyd_epoch`).
    epoch: u64,
}

impl LookKey {
    /// Whether it was made; and it in words, with the structures' state a new
    /// look is worth its while at.
    fn made(self) -> (bool, [u64; 4]) {
        let LookKey { tlas_title_va, r_title_va, pass_kind, frame, epoch } = self;
        let guard = RT_MATERIAL_REG.lock().unwrap_or_else(|e| e.into_inner());
        let reg = guard.as_ref();
        let made = reg.is_some_and(|reg| {
            // (One of a later state saw all that this one would, but what is gone.)
            reg.last_cpu_obs_frame.get(&(tlas_title_va, r_title_va, pass_kind)).is_some_and(|&(f, at)| f == frame && at >= epoch)
        });
        // (The kind's bit is past every address of the title's.)
        let shadow = u64::from(pass_kind == RtPassKind::Shadow) << 63;
        (made, [tlas_title_va, r_title_va | shadow, frame, epoch])
    }
}

/// Materials the processor writes, as a ray pass's dispatch found them: their
/// words. Nothing is recorded for it; what it says of the opacity maps goes by
/// which pass looked before ([`RtMaterialRegistry`]) and is made of it by
/// [`Self::made`], in the order of the lists.
pub(crate) struct CpuLook {
    key: LookKey,
    r_bytes: u64,
    blases: Vec<(u64, Vec<u32>, Vec<TlasInstanceEntry>)>,
    records: HashMap<u32, Option<[u32; RT_MATERIAL_RECORD_WORDS]>>,
    /// What the records name, looked up at the dispatch ([`Self::name`]).
    names: Option<HashMap<MaterialWords, Option<ResolvedRtMaterial>>>,
}

impl CpuLook {
    fn read(key: LookKey, r_bytes: u64, blases: Vec<(u64, Vec<u32>, Vec<TlasInstanceEntry>)>) -> Self {
        let mut records = HashMap::new();
        for (_, geoms, entries) in &blases {
            for &g in geoms {
                for &entry in entries {
                    if key.pass_kind == RtPassKind::Reflection
                        && (entry.contrib_upper_nonzero || !entry.alpha_bit23)
                    {
                        // (No record after it is asked for.)
                        break;
                    }
                    let Some(r) = entry.contrib_base.checked_add(g) else {
                        continue;
                    };
                    if (u64::from(r) + 1) * (RT_MATERIAL_RECORD_STRIDE as u64) > r_bytes {
                        continue;
                    }
                    records.entry(r).or_insert_with(|| Self::record(key.r_title_va, r));
                }
            }
        }
        CpuLook { key, r_bytes, blases, records, names: None }
    }

    /// Before it is put by: looks up now what its records name in the heap. The
    /// title may write those slots anew, or use the memory of what they show for
    /// something else, before it is made.
    pub(crate) fn name(&mut self, mut resolve_material: impl FnMut(&ParsedRtMaterial) -> Option<ResolvedRtMaterial>) {
        let bit23 = self.key.pass_kind == RtPassKind::Reflection;
        let mut names = HashMap::new();
        for (_, geoms, entries) in &self.blases {
            for &g in geoms {
                for &entry in entries {
                    let words = entry.contrib_base.checked_add(g).and_then(|r| self.records.get(&r).copied().flatten());
                    let Some(words) = words else { continue };
                    if let Ok(parsed) = parse_rt_material_record_checked(&words, bit23, entry.alpha_bit23) {
                        names.entry(parsed.words()).or_insert_with(|| resolve_material(&parsed));
                    }
                }
            }
        }
        self.names = Some(names);
    }

    /// Record `r` of those at `from`, as it is now.
    fn record(from: u64, r: u32) -> Option<[u32; RT_MATERIAL_RECORD_WORDS]> {
        let mut raw = [0u8; RT_MATERIAL_RECORD_STRIDE];
        let addr = from.checked_add(u64::from(r) * (RT_MATERIAL_RECORD_STRIDE as u64))?;
        if !crate::host::read_into(addr as *const u8, &mut raw) {
            return None;
        }
        let mut words = [0u32; RT_MATERIAL_RECORD_WORDS];
        for (i, w) in words.iter_mut().enumerate() {
            let b = i * 4;
            *w = u32::from_le_bytes([raw[b], raw[b + 1], raw[b + 2], raw[b + 3]]);
        }
        Some(words)
    }

    /// Makes of it what it says. `put_by`: other lists' looks were made since it
    /// was read, and one of them may have been this.
    pub(crate) fn made(
        self,
        put_by: bool,
        mut resolve_material: impl FnMut(&ParsedRtMaterial) -> Option<ResolvedRtMaterial>,
    ) {
        let CpuLook { key, r_bytes, mut blases, records, names } = self;
        let LookKey { tlas_title_va, r_title_va, pass_kind, frame, epoch } = key;
        if put_by {
            if key.made().0 {
                return;
            }
            if crate::list::split_checked() {
                let changed = records.iter().filter(|&(&r, words)| Self::record(r_title_va, r) != *words).count();
                crate::list::records_read_again(records.len() as u64, changed as u64);
            }
        }
        RT_MAT_FUNNEL.cpu.fetch_add(1, Ordering::Relaxed);
        let cleared = {
            let mut guard = RT_MATERIAL_REG.lock().unwrap_or_else(|e| e.into_inner());
            let Some(reg) = guard.as_mut() else {
                return;
            };
            reg.mark_cpu_obs_frame(tlas_title_va, r_title_va, pass_kind, frame, epoch);
            // (A structure let go of or made anew since is not the one looked at.)
            blases.retain(|(blas, ..)| reg.marked.get(blas).is_some_and(|&at| at <= epoch));
            reg.evaluate_pass_and_reconcile_with_limit(
                tlas_title_va,
                r_title_va,
                r_bytes,
                frame,
                true,
                pass_kind,
                u32::MAX,
                &blases,
                |r| records.get(&r).copied().flatten(),
                |parsed| match &names {
                    Some(names) => names.get(&parsed.words()).cloned().flatten(),
                    None => resolve_material(parsed),
                },
            )
        };
        for (blas_va, g) in cleared {
            clear_alpha_source(blas_va, g);
            link_omm(blas_va, g, None);
        }
    }
}

/// A ray pass's dispatch reads the materials at `r_title_va`. Those the card
/// writes are copied for the processor in `list`, and looked at some frames
/// later; those the processor writes are read here, and what follows from them is
/// the caller's to make ([`CpuLook`]).
#[allow(clippy::too_many_arguments)]
#[must_use]
pub(crate) fn observe_rt_material_pass(
    list: &crate::host::HostList,
    device: &ID3D12Device,
    tlas_title_va: u64,
    r_title_va: u64,
    r_bytes: u64,
    r_shadow: &Arc<crate::shadow::Shadow>,
    frame: u64,
    pass_kind: RtPassKind,
    mut resolve_material: impl FnMut(&ParsedRtMaterial) -> Option<ResolvedRtMaterial>,
) -> Option<CpuLook> {
    let r_owned = r_shadow.owned();
    if r_owned {
        crate::list::order_missed();
        poll_rt_readbacks(frame, &mut resolve_material);
    }

    let (blases, max_r, epoch) = {
        let guard = RT_MATERIAL_REG.lock().unwrap_or_else(|e| e.into_inner());
        let Some(reg) = guard.as_ref() else {
            RT_MAT_FUNNEL.miss_tlas.fetch_add(1, Ordering::Relaxed);
            return None;
        };
        let (blases, max_r) = reg.plan_for_tlas(tlas_title_va, r_bytes, pass_kind);
        (blases, max_r, reg.rehyd_epoch)
    };
    if blases.is_empty() {
        RT_MAT_FUNNEL.miss_tlas.fetch_add(1, Ordering::Relaxed);
        return None;
    }
    RT_MAT_FUNNEL.tlas.fetch_add(1, Ordering::Relaxed);

    if !r_owned {
        let key = LookKey { tlas_title_va, r_title_va, pass_kind, frame, epoch };
        // (Of the lists before, those that have ended: the others are asked when it is made.)
        let (made, words) = key.made();
        if made || crate::list::looks_again(words) {
            return None;
        }
        return Some(CpuLook::read(key, r_bytes, blases));
    }

    let Some(max_r) = max_r else {
        // Evaluate without GPU readback: reflection `!bit23` / `contrib_upper` stays `Conflict`,
        // while `r >= MAX_RT_READBACK_RECORDS` or OOB stays unknown (`saw_pending`) without poisoning.
        let cleared = {
            let mut guard = RT_MATERIAL_REG.lock().unwrap_or_else(|e| e.into_inner());
            let Some(reg) = guard.as_mut() else {
                return None;
            };
            reg.evaluate_pass_and_reconcile_with_limit(
                tlas_title_va,
                r_title_va,
                r_bytes,
                frame,
                false,
                pass_kind,
                MAX_RT_READBACK_RECORDS,
                &blases,
                |_| None,
                &mut resolve_material,
            )
        };
        for (blas_va, g) in cleared {
            clear_alpha_source(blas_va, g);
            link_omm(blas_va, g, None);
        }
        return None;
    };
    let copy_bytes = ((u64::from(max_r) + 1) * (RT_MATERIAL_RECORD_STRIDE as u64))
        .min(r_bytes)
        .min(u64::from(MAX_RT_READBACK_RECORDS) * (RT_MATERIAL_RECORD_STRIDE as u64));
    if copy_bytes == 0 {
        return None;
    }
    let offset_in_res = r_shadow.offset(r_title_va);
    // SAFETY: live buffer resource pinned by `r_shadow`.
    let res_width = unsafe { r_shadow.buffer.GetDesc().Width };
    if offset_in_res.saturating_add(copy_bytes) > res_width {
        return None;
    }

    let acquired = {
        let mut guard = RT_READBACK_RING.lock().unwrap_or_else(|e| e.into_inner());
        let ring = guard.get_or_insert_with(SubmissionRing::default);
        if ring.has_in_flight_or_same_frame(tlas_title_va, r_title_va, frame) {
            None
        } else {
            ring.acquire_slot_with(copy_bytes, |sz| create_readback_buffer(device, sz))
                .and_then(|(idx, buf_opt, read_guard)| Some((idx, buf_opt?, read_guard)))
        }
    };
    let Some((slot_idx, rb_buf, read_guard)) = acquired else {
        return None;
    };

    crate::barriers::wait_buffers(
        list,
        crate::barriers::Wait::CopyBefore,
        &[
            crate::barriers::Buffer::copy_before(&r_shadow.buffer, crate::barriers::ACCESS_COPY_SOURCE),
            crate::barriers::Buffer::copy_before(&rb_buf, crate::barriers::ACCESS_COPY_DEST),
        ],
    );
    // SAFETY: an open list, `r_shadow.buffer` & `rb_buf` remain live and bounds were verified above.
    unsafe {
        list.list
            .CopyBufferRegion(&rb_buf, 0, &r_shadow.buffer, offset_in_res, copy_bytes);
    }
    crate::barriers::wait_buffers(
        list,
        crate::barriers::Wait::CopyAfter,
        &[
            crate::barriers::Buffer::copy_after(&r_shadow.buffer, crate::barriers::ACCESS_COPY_SOURCE),
            crate::barriers::Buffer::copy_after(&rb_buf, crate::barriers::ACCESS_COPY_DEST),
        ],
    );
    list.keep(&r_shadow.buffer);
    list.keep(&rb_buf);
    list.hold_copy(r_shadow);
    list.hold(Box::new(read_guard));

    let mut guard = RT_READBACK_RING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(ring) = guard.as_mut()
        && let Some(slot) = ring.slots.get_mut(slot_idx)
    {
        slot.pending = Some(PendingReadback {
            tlas_title_va,
            r_title_va,
            r_bytes,
            copy_bytes,
            pass_kind,
            blases,
        });
        if ring.last_enqueued_frame.len() > 1024 {
            let cutoff = frame.saturating_sub(4);
            ring.last_enqueued_frame.retain(|_, &mut f| f >= cutoff);
        }
        ring.last_enqueued_frame.insert((tlas_title_va, r_title_va), frame);
        RT_MAT_FUNNEL.rb_enq.fetch_add(1, Ordering::Relaxed);
    }
    None
}

#[cfg(test)]
mod tests {
    /// The shipped bake shader is compiled from today's source: after a change to
    /// `emit_bake_hlsl`, compile it again into `rt_omm_bake/bake.dxil` and update
    /// `SHIPPED_BAKE_SOURCE` (players have no dxc.exe).
    #[test]
    fn the_shipped_bake_is_this_source() {
        let src = larp_shader::emit::omm_bake::emit_bake_hlsl(None);
        assert_eq!(super::fnv1a64(src.as_bytes()), super::SHIPPED_BAKE_SOURCE, "bake.dxil is stale");
        assert_eq!(&super::SHIPPED_BAKE[..4], b"DXBC");
        if let Some(host) = crate::host::host() {
            assert!(
                super::create_pipeline(&host.device, super::SHIPPED_BAKE).is_some(),
                "shipped bake.dxil must create a valid D3D12 root signature + PSO"
            );
        }
    }

    use super::*;
    use larp_shader::emit::omm;

    fn upload(device: &ID3D12Device, bytes: &[u8]) -> Option<ID3D12Resource> {
        let size = (bytes.len() as u64).max(256).next_multiple_of(256);
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: size,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let mut r: Option<ID3D12Resource> = None;
        // SAFETY: valid descriptions and out pointer; an upload heap.
        unsafe {
            device
                .CreateCommittedResource(
                    &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() },
                    D3D12_HEAP_FLAG_NONE,
                    &desc,
                    D3D12_RESOURCE_STATE_GENERIC_READ,
                    None,
                    &mut r,
                )
                .ok()?;
        }
        let r = r?;
        let mut at: *mut core::ffi::c_void = std::ptr::null_mut();
        // SAFETY: an upload buffer mapped for its whole extent.
        unsafe {
            r.Map(0, None, Some(&mut at)).ok()?;
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), at.cast::<u8>(), bytes.len());
            r.Unmap(0, None);
        }
        Some(r)
    }

    fn compile(src: &str) -> Option<Vec<u8>> {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let dxc = dxc()?;
        let dir = std::env::temp_dir().join("larp-omm-bake-test");
        std::fs::create_dir_all(&dir).ok()?;
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let (hlsl, out) = (
            dir.join(format!("t_{pid}_{id}.hlsl")),
            dir.join(format!("t_{pid}_{id}.dxil")),
        );
        std::fs::write(&hlsl, src).ok()?;
        let ok = std::process::Command::new(dxc)
            .args(["-nologo", "-T", "cs_6_6", "-E", "main", "-Fo"])
            .arg(&out)
            .arg(&hlsl)
            .status()
            .ok()?
            .success();
        let bytes = ok.then(|| std::fs::read(&out).ok()).flatten();
        let _ = std::fs::remove_file(&hlsl);
        let _ = std::fs::remove_file(&out);
        bytes
    }

    fn heap(device: &ID3D12Device, kind: D3D12_DESCRIPTOR_HEAP_TYPE) -> Option<ID3D12DescriptorHeap> {
        // SAFETY: a valid heap description and out pointer.
        unsafe {
            device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: kind,
                    NumDescriptors: 1,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .ok()
        }
    }

    #[test]
    fn a_registered_source_bakes_and_links() {
        let Some(host) = crate::host::host() else { return };
        let device = &host.device;
        if !crate::rt_hw::tier_1_2_supported(device) {
            eprintln!("no ray tracing tier 1.2; skipped");
            return;
        }
        let src = omm_bake::emit_bake_hlsl(Some("bool eval_opaque(float2 uv) { return uv.x < Cutoff; }"));
        let Some(bytes) = compile(&src) else {
            eprintln!("no dxc; skipped");
            return;
        };
        if !init_pipeline(device, &bytes) {
            eprintln!("no bake pipeline; skipped");
            return;
        }
        let uvs: [f32; 12] = [0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 1.0, 0.0, 1.0, 1.0, 0.0];
        // SAFETY: the array's bytes.
        let Some(uv_buf) = upload(device, unsafe {
            std::slice::from_raw_parts(uvs.as_ptr().cast::<u8>(), std::mem::size_of_val(&uvs))
        }) else {
            return;
        };
        let Some(srv_heap) = heap(device, D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) else { return };
        // SAFETY: live buffer and heap.
        let (uv_gpu_va, alpha_srv) =
            unsafe { (uv_buf.GetGPUVirtualAddress(), srv_heap.GetGPUDescriptorHandleForHeapStart()) };
        let source = AlphaSource {
            uv_gpu_va,
            uv_buf_bytes: std::mem::size_of_val(&uvs) as u64,
            uv_stride: 8,
            uv_offset: 0,
            uv_format: 0,
            srv_heap,
            alpha_srv,
            cutoff: 0.5,
            alpha_channel: 0,
            flags: 0,
            level: omm_bake::DEFAULT_OMM_LEVEL,
            format: Format::TwoState,
            uv_quant_scale: 1.0,
            uv_xform: [1.0, 1.0, 0.0, 0.0],
            generation: 1,
            source_kind: SourceKind::Ia,
            slot_check: None,
            uv_refresh: None,
            alpha_host_tex: None,
            keep: vec![uv_buf],
        };
        let dest = 0x7E_0000_2000;
        register_alpha_source(dest, 0, source);
        let input = BakeGeometryInput { geometry_index: 0, tri_count: 2, vertex_count: 6, index_gpu_va: 0, index_width: 0, decoded_first: None };
        let before = omm::linked();
        assert!(bake_pending(device, dest, &[input]), "the bake should have linked");
        assert!(has_omm(dest, 0));
        assert!(omm::linked() > before);
        clear_alpha_source(dest, 0);
    }

    #[test]
    fn slot_check_rejects_overwritten_descriptor_slots() {
        let Some(host) = crate::host::host() else { return };
        let device = &host.device;
        let Some(srv_heap) = heap(device, D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) else { return };
        let Some(buf_a) = upload(device, &[0u8; 64]) else { return };
        let Some(buf_b) = upload(device, &[0u8; 64]) else { return };
        let raw_a = buf_a.as_raw() as usize;
        // SAFETY: live heap.
        let alpha_srv = unsafe { srv_heap.GetGPUDescriptorHandleForHeapStart() };
        let kept: Arc<Vec<Mutex<Option<ID3D12Resource>>>> = Arc::new(vec![Mutex::new(Some(buf_a.clone()))]);
        let mut src = AlphaSource {
            uv_gpu_va: 0x1000,
            uv_buf_bytes: 64,
            uv_stride: 8,
            uv_offset: 0,
            uv_format: 0,
            srv_heap,
            alpha_srv,
            cutoff: 0.5,
            alpha_channel: 3,
            flags: 0,
            level: 2,
            format: Format::TwoState,
            uv_quant_scale: 1.0,
            uv_xform: [1.0, 1.0, 0.0, 0.0],
            generation: 1,
            source_kind: SourceKind::Ia,
            slot_check: Some((Arc::downgrade(&kept), 0, raw_a)),
            uv_refresh: None,
            alpha_host_tex: None,
            keep: vec![buf_a],
        };
        assert!(src.slot_is_valid());
        *kept[0].lock().unwrap() = Some(buf_b);
        assert!(!src.slot_is_valid());
        src.slot_check = None;
        assert!(src.slot_is_valid());
    }

    #[test]
    fn span_lookup_matches_sub_allocated_vertex_slices() {
        let Some(host) = crate::host::host() else { return };
        let device = &host.device;
        let Some(srv_heap) = heap(device, D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) else { return };
        let Some(buf) = upload(device, &[0u8; 64]) else { return };
        // SAFETY: live heap.
        let alpha_srv = unsafe { srv_heap.GetGPUDescriptorHandleForHeapStart() };
        let base_va = 0x7A_0000_1000u64;
        let src = AlphaSource {
            uv_gpu_va: 0x9000_0000,
            uv_buf_bytes: 8 * 100,
            uv_stride: 8,
            uv_offset: 0,
            uv_format: 1,
            srv_heap,
            alpha_srv,
            cutoff: 0.5,
            alpha_channel: 3,
            flags: 0,
            level: 2,
            format: Format::TwoState,
            uv_quant_scale: 1.0,
            uv_xform: [1.0, 1.0, 0.0, 0.0],
            source_kind: SourceKind::Ia,
            generation: 42,
            slot_check: None,
            uv_refresh: None,
            alpha_host_tex: None,
            keep: vec![buf],
        };
        assert!(register_vertex_span(base_va, 16 * 100, 16, src));
        assert_eq!(vertex_span_for(base_va), Some((base_va, base_va + 16 * 100)));
        assert_eq!(vertex_span_for(base_va + 80), Some((base_va, base_va + 16 * 100)));
        let hit = source_for_vertex(base_va + 80).expect("sub-slice inside span should resolve");
        assert_eq!(hit.uv_gpu_va, 0x9000_0000 + 40);
        assert_eq!(hit.uv_buf_bytes, 8 * 100 - 40);
        assert!(source_for_vertex(base_va + 16 * 100).is_none());
    }

    #[test]
    fn validate_texture2d_srv_desc_rejects_arrays_msaa_depth_and_int() {
        let mut desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Alignment: 0,
            Width: 64,
            Height: 64,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_BC7_TYPELESS,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            Flags: D3D12_RESOURCE_FLAG_NONE,
        };
        assert_eq!(validate_texture2d_srv_desc(&desc), Some(DXGI_FORMAT_BC7_UNORM));
        let mut array_desc = desc;
        array_desc.DepthOrArraySize = 6;
        assert_eq!(validate_texture2d_srv_desc(&array_desc), None);
        let mut msaa_desc = desc;
        msaa_desc.SampleDesc.Count = 4;
        assert_eq!(validate_texture2d_srv_desc(&msaa_desc), None);
        let mut tex3d_desc = desc;
        tex3d_desc.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE3D;
        assert_eq!(validate_texture2d_srv_desc(&tex3d_desc), None);
        let mut deny_desc = desc;
        deny_desc.Flags = D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE;
        assert_eq!(validate_texture2d_srv_desc(&deny_desc), None);
        let mut depth_desc = desc;
        depth_desc.Format = DXGI_FORMAT_D32_FLOAT;
        assert_eq!(validate_texture2d_srv_desc(&depth_desc), None);
        let mut uint_desc = desc;
        uint_desc.Format = DXGI_FORMAT_R32_UINT;
        assert_eq!(validate_texture2d_srv_desc(&uint_desc), None);
        desc.Format = DXGI_FORMAT_R8G8B8A8_UNORM_SRGB;
        assert_eq!(validate_texture2d_srv_desc(&desc), Some(DXGI_FORMAT_R8G8B8A8_UNORM_SRGB));
    }

    #[test]
    fn span_lookup_ignores_oversized_spans_and_bounds_reverse_scan() {
        let Some(host) = crate::host::host() else { return };
        let device = &host.device;
        let Some(srv_heap) = heap(device, D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) else { return };
        let Some(buf) = upload(device, &[0u8; 64]) else { return };
        // SAFETY: live heap.
        let alpha_srv = unsafe { srv_heap.GetGPUDescriptorHandleForHeapStart() };
        let make_src = |generation: u64| AlphaSource {
            uv_gpu_va: 0x9000_0000,
            uv_buf_bytes: 8 * 100,
            uv_stride: 8,
            uv_offset: 0,
            uv_format: 1,
            srv_heap: srv_heap.clone(),
            alpha_srv,
            cutoff: 0.5,
            alpha_channel: 3,
            flags: 0,
            level: 2,
            format: Format::TwoState,
            uv_quant_scale: 1.0,
            uv_xform: [1.0, 1.0, 0.0, 0.0],
            source_kind: SourceKind::Mesh,
            generation,
            slot_check: None,
            uv_refresh: None,
            alpha_host_tex: None,
            keep: vec![buf.clone()],
        };
        let big_va = 0x7E00_0000_0000u64;
        assert!(register_vertex_span(big_va, MAX_SPAN_BYTES + 4096, 12, make_src(501)));
        assert!(source_for_vertex_with_header(big_va, 0, 12).is_some());
        assert!(source_for_vertex_with_header(big_va + 0x1000, 0, 12).is_none());
        assert_eq!(vertex_span_for(big_va + 0x1000), None);

        let ok_va = 0x7E10_0000_0000u64;
        assert!(register_vertex_span(ok_va, 4096, 12, make_src(502)));
        assert_eq!(vertex_span_for(ok_va + 512), Some((ok_va, ok_va + 4096)));
        assert_eq!(vertex_span_for(ok_va + MAX_SPAN_BYTES + 128), None);
    }

    #[test]
    fn a_bakes_place_is_nobody_elses_until_given_back() {
        let mut p = Places::new();
        let mut had: Vec<usize> = (0..BAKE_PLACES).map(|_| p.take().unwrap()).collect();
        had.sort_unstable();
        assert_eq!(had, (0..BAKE_PLACES).collect::<Vec<_>>());
        assert_eq!(p.take(), None);
        p.give(300);
        p.give(7);
        assert_eq!((p.take(), p.take(), p.take()), (Some(7), Some(300), None));
    }

    #[test]
    fn omm_pool_bucket_size_aligns_and_rounds_tiers() {
        assert_eq!(omm_pool_bucket_size(1), 64 << 10);
        assert_eq!(omm_pool_bucket_size(64 << 10), 64 << 10);
        assert_eq!(omm_pool_bucket_size((64 << 10) + 1), 128 << 10);
        assert_eq!(omm_pool_bucket_size(300 << 10), 512 << 10);
        assert_eq!(omm_pool_bucket_size(1 << 20), 1 << 20);
        assert_eq!(omm_pool_bucket_size((1 << 20) + 1), 2 << 20);
        assert_eq!(omm_pool_bucket_size((4 << 20) + 512), 5 << 20);
    }

    #[test]
    fn omm_pool_ring_reuses_retired_buffers_with_best_fit() {
        let mut ring: OmmBufferRing<u32> = OmmBufferRing::new(4 << 20, 8, 2 << 20);
        assert!(ring.take(64 << 10).is_none());
        ring.give(10, 256 << 10, false);
        ring.give(20, 64 << 10, true);
        ring.give(30, 512 << 10, false);
        assert_eq!(ring.free_bytes, (256 + 64 + 512) << 10);
        assert_eq!(ring.take(100 << 10), Some((10, 256 << 10, false)));
        assert_eq!(ring.take(64 << 10), Some((20, 64 << 10, true)));
        assert_eq!(ring.take(256 << 10), Some((30, 512 << 10, false)));
        assert_eq!(ring.free_bytes, 0);
    }

    #[test]
    fn omm_pool_ring_evicts_lru_and_drops_oversized_when_over_budget() {
        let mut ring: OmmBufferRing<u32> = OmmBufferRing::new(256 << 10, 2, 256 << 10);
        ring.give(99, 512 << 10, false);
        assert_eq!(ring.free.len(), 0);
        assert_eq!(ring.free_bytes, 0);
        ring.give(1, 128 << 10, false);
        ring.give(2, 128 << 10, true);
        ring.give(3, 128 << 10, false);
        assert_eq!(ring.free.len(), 2);
        assert!(ring.take(64 << 10).is_some_and(|(id, _, in_npsr)| id == 2 && in_npsr));
        assert!(ring.take(64 << 10).is_some_and(|(id, _, in_npsr)| id == 3 && !in_npsr));
    }

    #[test]
    fn omm_pool_arc_lease_returns_buffer_only_after_last_guard_drops() {
        struct Lease {
            id: Option<u32>,
            cap: u64,
            in_npsr: AtomicBool,
            ring: Arc<Mutex<OmmBufferRing<u32>>>,
        }
        impl Drop for Lease {
            fn drop(&mut self) {
                if let Some(id) = self.id.take() {
                    self.ring.lock().unwrap().give(id, self.cap, self.in_npsr.load(Ordering::Relaxed));
                }
            }
        }
        let ring = Arc::new(Mutex::new(OmmBufferRing::new(1 << 20, 4, 1 << 20)));
        let lease = Arc::new(Lease {
            id: Some(7),
            cap: 128 << 10,
            in_npsr: AtomicBool::new(true),
            ring: ring.clone(),
        });
        let host_guard = lease.clone();
        let omm_link_guard = lease.clone();
        drop(lease);
        assert!(ring.lock().unwrap().take(64 << 10).is_none());
        drop(host_guard);
        assert!(ring.lock().unwrap().take(64 << 10).is_none());
        drop(omm_link_guard);
        assert_eq!(ring.lock().unwrap().take(64 << 10), Some((7, 128 << 10, true)));
    }

    #[test]
    fn omm_pool_ring_preserves_npsr_state_across_reuse() {
        let mut ring: OmmBufferRing<u32> = OmmBufferRing::new(1 << 20, 4, 1 << 20);
        ring.give(1, 64 << 10, true);
        ring.give(2, 128 << 10, false);
        assert_eq!(ring.take(64 << 10), Some((1, 64 << 10, true)));
        assert_eq!(ring.take(64 << 10), Some((2, 128 << 10, false)));
    }

    /// The ring as it was: every eviction looks at every range.
    struct LookingRing(HashMap<(u64, u64), u64>);

    impl LookingRing {
        fn note(&mut self, base: u64, end: u64, seq: u64) {
            if let Some(slot) = self.0.get_mut(&(base, end)) {
                *slot = seq;
                return;
            }
            if self.0.len() >= MAX_COMPUTE_UAV_RANGES
                && let Some((&oldest_key, _)) = self.0.iter().min_by_key(|&(_, &s)| s)
            {
                self.0.remove(&oldest_key);
            }
            self.0.insert((base, end), seq);
        }
    }

    /// ns a call on each of 8 threads at once: the question every dispatch asks, by the lock
    /// and by the flag; ns a note on one thread, of ranges in turn past the ring's most.
    #[test]
    #[ignore = "benchmark: run alone, optimised"]
    fn bench_material_question_and_uav_ring() {
        const CALLS: u32 = 200_000;
        fn threads(f: impl Fn() -> bool + Sync) -> f64 {
            let start = std::sync::Barrier::new(8);
            let ns: Vec<f64> = std::thread::scope(|s| {
                let all: Vec<_> = (0..8)
                    .map(|_| {
                        s.spawn(|| {
                            start.wait();
                            let t = std::time::Instant::now();
                            for _ in 0..CALLS {
                                std::hint::black_box(f());
                            }
                            t.elapsed().as_nanos() as f64 / f64::from(CALLS)
                        })
                    })
                    .collect();
                all.into_iter().map(|t| t.join().unwrap()).collect()
            });
            ns.iter().sum::<f64>() / 8.0
        }
        let spread = |mut v: Vec<f64>| {
            v.sort_by(f64::total_cmp);
            format!("{:.1} ({:.1} to {:.1})", v[v.len() / 2], v[0], v[v.len() - 1])
        };
        let locked = || {
            let guard = RT_MATERIAL_REG.lock().unwrap_or_else(|e| e.into_inner());
            guard.as_ref().is_some_and(|r| !r.non_opaque_rehyd.is_empty())
        };
        let (mut a, mut b) = (Vec::new(), Vec::new());
        for _ in 0..11 {
            a.push(threads(locked));
            b.push(threads(has_non_opaque_rehyd_blases));
        }
        println!("material question, 8 threads: by the lock {} ns, by the flag {} ns", spread(a), spread(b));
        for ranges in [200u64, 400] {
            let (mut a, mut b) = (Vec::new(), Vec::new());
            for _ in 0..11 {
                let (mut old, mut new) = (LookingRing(HashMap::new()), ComputeUavRing::new());
                let t = std::time::Instant::now();
                for seq in 1..=u64::from(CALLS) {
                    old.note(seq % ranges << 16, (seq % ranges << 16) + 4096, seq);
                }
                a.push(t.elapsed().as_nanos() as f64 / f64::from(CALLS));
                let t = std::time::Instant::now();
                for seq in 1..=u64::from(CALLS) {
                    new.note(seq % ranges << 16, (seq % ranges << 16) + 4096, seq);
                }
                b.push(t.elapsed().as_nanos() as f64 / f64::from(CALLS));
                assert_eq!(old.0.len(), new.map.len());
            }
            println!("compute UAV ring, {ranges} ranges in turn: before {} ns a note, now {} ns", spread(a), spread(b));
        }
    }

    /// 100,000 notes at random: the ring keeps the ranges, with their sequences, that the
    /// one that looked at every range at each eviction kept.
    #[test]
    fn the_ring_keeps_what_looking_at_every_range_kept() {
        let (mut old, mut new) = (LookingRing(HashMap::new()), ComputeUavRing::new());
        let mut seed = 0x1234_5678_9ABC_DEF1u64;
        for seq in 1..=100_000u64 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            // By turns a few ranges again and again, about the ring's most, and far more.
            let base = (seed % [40, 270, 5000][(seq / 3000 % 3) as usize]) << 16;
            let end = base + 4096 * (1 + (seed >> 40) % 2);
            old.note(base, end, seq);
            new.note(base, end, seq);
            assert!(new.notes.len() <= NOTES_MOST);
            if seq % 37 == 0 {
                assert!(old.0.len() == new.map.len() && old.0.iter().all(|(k, v)| new.map.get(k) == Some(v)), "{seq}");
            }
        }
    }

    /// A test that marks structures in the one registry there is: a look is made
    /// again in its frame if any was marked since, by another test too.
    static ONE_AT_THE_REGISTRY: Mutex<()> = Mutex::new(());

    /// The flag the dispatches ask is the set's emptiness after each change of it.
    #[test]
    fn the_flag_says_whether_any_blas_is_marked() {
        let _one = ONE_AT_THE_REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
        let same = || {
            let guard = RT_MATERIAL_REG.lock().unwrap_or_else(|e| e.into_inner());
            let any = guard.as_ref().is_some_and(|r| !r.non_opaque_rehyd.is_empty());
            assert_eq!(has_non_opaque_rehyd_blases(), any);
            any
        };
        same();
        let (a, b) = (0x7E51_0000_0000u64, 0x7E52_0000_0000u64);
        mark_non_opaque_rehyd_blas(0, vec![0]);
        same();
        mark_non_opaque_rehyd_blas(a, vec![0]);
        assert!(same());
        mark_non_opaque_rehyd_blas(b, vec![1, 2]);
        clear_non_opaque_rehyd_blas(a);
        assert!(same());
        std::thread::spawn(move || clear_non_opaque_rehyd_blas(b)).join().unwrap();
        same();
        clear_non_opaque_rehyd_blas(b);
        same();
    }

    #[test]
    fn compute_uav_ring_tracks_recent_overlaps_and_evicts_lru() {
        let small = 0x7F00_1000_0000u64;
        note_compute_uav_range(small, 2048);
        assert_eq!(recent_compute_uav_seq(small, 2048), None);

        let base_a = 0x7F00_2000_0000u64;
        let base_b = 0x7F00_3000_0000u64;
        note_compute_uav_range(base_a, 0x1_0000);
        let seq_a1 = recent_compute_uav_seq(base_a + 0x2000, 0x1000).expect("overlap inside A");
        note_compute_uav_range(base_b, 0x1_0000);
        let seq_b = recent_compute_uav_seq(base_b, 0x1000).expect("overlap inside B");
        assert!(seq_b > seq_a1);
        assert_eq!(recent_compute_uav_seq(0x7F00_4000_0000, 0x1000), None);

        note_compute_uav_range(base_a, 0x1_0000);
        let seq_a2 = recent_compute_uav_seq(base_a, 128).expect("refreshed A");
        assert!(seq_a2 > seq_b);

        for i in 0..MAX_COMPUTE_UAV_RANGES {
            let va = 0x7F01_0000_0000u64 + (i as u64) * 0x1_0000;
            note_compute_uav_range(va, 4096);
        }
        assert_eq!(recent_compute_uav_seq(base_a, 0x1000), None);
        assert_eq!(recent_compute_uav_seq(base_b, 0x1000), None);
        let last = 0x7F01_0000_0000u64 + ((MAX_COMPUTE_UAV_RANGES - 1) as u64) * 0x1_0000;
        assert!(recent_compute_uav_seq(last, 4096).is_some());
    }

    #[test]
    fn sub_buffer_stream_header_join_subtracts_header_and_checks_uv_bounds() {
        let Some(host) = crate::host::host() else { return };
        let device = &host.device;
        let Some(srv_heap) = heap(device, D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) else { return };
        let Some(buf) = upload(device, &[0u8; 64]) else { return };
        // SAFETY: live heap.
        let alpha_srv = unsafe { srv_heap.GetGPUDescriptorHandleForHeapStart() };
        let span_base = 0x7A_1000_0000u64;
        let uv_base = 0x7A_2000_0000u64;
        let src = AlphaSource {
            uv_gpu_va: uv_base,
            uv_buf_bytes: 16, // 4 UVs * 4 bytes
            uv_stride: 4,
            uv_offset: 0,
            uv_format: omm_bake::UvFormat::I16Snorm2 as u32,
            srv_heap,
            alpha_srv,
            cutoff: 0.5,
            alpha_channel: 3,
            flags: 0,
            level: 2,
            format: Format::FourState,
            uv_quant_scale: 1.0,
            uv_xform: [1.0, 1.0, 0.0, 0.0],
            generation: 77,
            source_kind: SourceKind::Mesh,
            slot_check: None,
            uv_refresh: None,
            alpha_host_tex: None,
            keep: vec![buf],
        };
        // Register 32-byte STREAM_HEADER + 8 vertices * 16B stride.
        assert!(register_vertex_span(span_base, 32 + 16 * 8, 16, src));
        // Vertex at `span_base + 32` is vertex 0 (`skip_shift == true`): no UV shift.
        let v0 = source_for_vertex_with_header(span_base + 32, 32, 16).expect("first vertex after header");
        assert_eq!(v0.uv_gpu_va, uv_base);
        assert_eq!(v0.uv_buf_bytes, 16);
        // Vertex at `span_base + 32 + 2 * 16` is vertex 2: shifts by 2 * 4 = 8 bytes.
        let v2 = source_for_vertex_with_header(span_base + 32 + 32, 32, 16).expect("vertex 2 after header");
        assert_eq!(v2.uv_gpu_va, uv_base + 8);
        assert_eq!(v2.uv_buf_bytes, 8);
        // Vertex at `span_base + 32 + 4 * 16` would shift past 16-byte UV buffer -> rejected.
        assert!(source_for_vertex_with_header(span_base + 32 + 64, 32, 16).is_none());
    }

    #[test]
    fn omm_link_tri_count_and_ready_guard_lifecycle() {
        let Some(host) = crate::host::host() else { return };
        let Some(array) = default_uav_buffer(&host.device, 256, D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE) else {
            return;
        };
        let ready = Arc::new(AtomicBool::new(false));
        let link = OmmLink::with_guards(
            array,
            ommd::Linkage::default(),
            42,
            ready.clone(),
            Vec::new(),
            Vec::new(),
        );
        assert_eq!(link.tri_count, 42);
        assert!(!link.is_ready());
        let guard = OmmReadyGuard(ready);
        assert!(!link.is_ready());
        drop(guard);
        assert!(link.is_ready());
    }

    #[test]
    fn vertex_registry_lru_preserves_hot_entries_and_protects_bindless_and_spans() {
        assert_eq!(MAX_VERTEX_SOURCES, 65536);
        assert_eq!(MAX_COMPUTE_UAV_RANGES, 256);
        let Some(host) = crate::host::host() else { return };
        let device = &host.device;
        let Some(srv_heap) = heap(device, D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) else { return };
        let Some(buf) = upload(device, &[0u8; 64]) else { return };
        // SAFETY: live heap.
        let alpha_srv = unsafe { srv_heap.GetGPUDescriptorHandleForHeapStart() };
        let make_src = |kind: SourceKind, generation: u64| AlphaSource {
            uv_gpu_va: 0x9000_0000,
            uv_buf_bytes: 8 * 100,
            uv_stride: 8,
            uv_offset: 0,
            uv_format: 0,
            srv_heap: srv_heap.clone(),
            alpha_srv,
            cutoff: 0.1,
            alpha_channel: 3,
            flags: omm_bake::BAKE_FLAG_NO_TRANSPARENT_CULL,
            level: 2,
            format: Format::FourState,
            uv_quant_scale: 1.0,
            uv_xform: [1.0, 1.0, 0.0, 0.0],
            generation,
            source_kind: kind,
            slot_check: None,
            uv_refresh: None,
            alpha_host_tex: None,
            keep: vec![buf.clone()],
        };

        let mut reg = VertexRegistry::with_caps(3, 4, 8);
        let bindless_va = 0x10_0000_0000u64;
        assert!(reg.register_span(bindless_va, 4096, 12, make_src(SourceKind::Bindless, 10)));

        let m1 = 0x20_0000_1000u64;
        let m2 = 0x20_0000_2000u64;
        let m3 = 0x20_0000_3000u64;
        let m4 = 0x20_0000_4000u64;
        assert!(reg.register_span(m1, 0, 12, make_src(SourceKind::Mesh, 1)));
        assert!(reg.register_span(m2, 0, 12, make_src(SourceKind::Mesh, 2)));
        assert!(reg.register_span(m3, 0, 12, make_src(SourceKind::Mesh, 3)));
        // Touch `m1` so `m2` becomes the LRU entry.
        assert!(reg.has_source(m1, 1));
        assert!(reg.register_span(m4, 0, 12, make_src(SourceKind::Mesh, 4)));

        assert!(reg.has_source(m1, 1), "LRU-touched mesh entry should remain");
        assert!(!reg.has_source(m2, 2), "coldest mesh entry should be evicted");
        assert!(reg.has_source(m3, 3));
        assert!(reg.has_source(m4, 4));

        // Mesh churn must never evict Bindless entries or Bindless spans.
        for i in 0..20u64 {
            let va = 0x30_0000_0000u64 + i * 0x1000;
            reg.register_span(va, 512, 12, make_src(SourceKind::Mesh, 100 + i));
        }
        // Same-gen re-registration must also enforce `max_spans`.
        let mut reg_spans = VertexRegistry::with_caps(4, 4, 2);
        let s1 = 0x40_0000_1000u64;
        let s2 = 0x40_0000_2000u64;
        let s3 = 0x40_0000_3000u64;
        assert!(reg_spans.register_span(s1, 0, 12, make_src(SourceKind::Mesh, 1)));
        assert!(reg_spans.register_span(s2, 0, 12, make_src(SourceKind::Mesh, 2)));
        assert!(reg_spans.register_span(s3, 0, 12, make_src(SourceKind::Mesh, 3)));
        assert!(!reg_spans.register_span(s1, 256, 12, make_src(SourceKind::Mesh, 1)));
        assert!(!reg_spans.register_span(s2, 256, 12, make_src(SourceKind::Mesh, 2)));
        assert!(!reg_spans.register_span(s3, 256, 12, make_src(SourceKind::Mesh, 3)));
        assert_eq!(reg_spans.mesh_spans.len(), 2);

        assert!(reg.has_source(bindless_va, 10));
        assert!(reg.lookup_with_header(bindless_va + 120, 0, 12).is_some());
    }

    #[test]
    fn prepare_pending_distinguishes_all_cached_from_staging_failed() {
        let Some(host) = crate::host::host() else { return };
        let device = &host.device;
        if !crate::rt_hw::tier_1_2_supported(device) {
            return;
        }
        let src_hlsl = omm_bake::emit_bake_hlsl(Some("bool eval_opaque(float2 uv) { return uv.x < Cutoff; }"));
        let Some(bytes) = compile(&src_hlsl) else { return };
        if !init_pipeline(device, &bytes) {
            return;
        }
        let uvs: [f32; 12] = [0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 1.0, 0.0, 1.0, 1.0, 0.0];
        // SAFETY: slice bytes.
        let Some(uv_buf) = upload(device, unsafe {
            std::slice::from_raw_parts(uvs.as_ptr().cast::<u8>(), std::mem::size_of_val(&uvs))
        }) else {
            return;
        };
        let Some(srv_heap) = heap(device, D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) else { return };
        // SAFETY: live heap & buffer.
        let (uv_gpu_va, alpha_srv) =
            unsafe { (uv_buf.GetGPUVirtualAddress(), srv_heap.GetGPUDescriptorHandleForHeapStart()) };

        let dest = 0x7E_0000_3000u64;
        let input = BakeGeometryInput {
            geometry_index: 0,
            tri_count: 2,
            vertex_count: 6,
            index_gpu_va: 0,
            index_width: 0,
            decoded_first: None,
        };
        // Unregistered dest => StagingFailed.
        assert!(matches!(prepare_pending(device, dest, &[input]), PrepareOutcome::StagingFailed));

        let source = AlphaSource {
            uv_gpu_va,
            uv_buf_bytes: std::mem::size_of_val(&uvs) as u64,
            uv_stride: 8,
            uv_offset: 0,
            uv_format: 0,
            srv_heap: srv_heap.clone(),
            alpha_srv,
            cutoff: 0.1,
            alpha_channel: 0,
            flags: 0,
            level: omm_bake::DEFAULT_OMM_LEVEL,
            format: Format::FourState,
            uv_quant_scale: 1.0,
            uv_xform: [1.0, 1.0, 0.0, 0.0],
            generation: 1,
            source_kind: SourceKind::Ia,
            slot_check: None,
            uv_refresh: None,
            alpha_host_tex: None,
            keep: vec![uv_buf.clone()],
        };
        register_alpha_source(dest, 0, source);
        assert!(bake_pending(device, dest, &[input]));
        assert!(matches!(prepare_pending(device, dest, &[input]), PrepareOutcome::AllCached));

        // Uncertain UV flags in TwoState mode must be skipped rather than emitting STATE_TRANSPARENT.
        let dest_two = 0x7E_0000_3001u64;
        let uncertain_two = AlphaSource {
            uv_gpu_va,
            uv_buf_bytes: std::mem::size_of_val(&uvs) as u64,
            uv_stride: 8,
            uv_offset: 0,
            uv_format: omm_bake::UvFormat::I16Snorm2 as u32,
            srv_heap,
            alpha_srv,
            cutoff: 0.1,
            alpha_channel: 0,
            flags: omm_bake::BAKE_FLAG_NO_TRANSPARENT_CULL,
            level: omm_bake::DEFAULT_OMM_LEVEL,
            format: Format::TwoState,
            uv_quant_scale: 0.0,
            uv_xform: [1.0, 1.0, 0.0, 0.0],
            generation: 2,
            source_kind: SourceKind::Mesh,
            slot_check: None,
            uv_refresh: None,
            alpha_host_tex: None,
            keep: vec![uv_buf],
        };
        register_alpha_source(dest_two, 0, uncertain_two);
        assert!(matches!(prepare_pending(device, dest_two, &[input]), PrepareOutcome::StagingFailed));
        clear_alpha_source(dest, 0);
        clear_alpha_source(dest_two, 0);
    }

    #[test]
    fn prepare_pending_succeeds_on_slot_reuse_when_alpha_host_tex_is_live() {
        let Some(host) = crate::host::host() else { return };
        let device = &host.device;
        if !crate::rt_hw::tier_1_2_supported(device) {
            return;
        }
        let src_hlsl = omm_bake::emit_bake_hlsl(Some("bool eval_opaque(float2 uv) { return uv.x < Cutoff; }"));
        let Some(bytes) = compile(&src_hlsl) else { return };
        if !init_pipeline(device, &bytes) {
            return;
        }
        let uvs: [f32; 12] = [0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 1.0, 0.0, 1.0, 1.0, 0.0];
        // SAFETY: slice bytes.
        let Some(uv_buf) = upload(device, unsafe {
            std::slice::from_raw_parts(uvs.as_ptr().cast::<u8>(), std::mem::size_of_val(&uvs))
        }) else {
            return;
        };
        let tex_desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 16,
            Height: 16,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            ..Default::default()
        };
        let mut tex_res: Option<ID3D12Resource> = None;
        // SAFETY: default-heap 2D texture creation.
        if unsafe {
            device.CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                D3D12_HEAP_FLAG_NONE,
                &tex_desc,
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut tex_res,
            )
        }
        .is_err()
        {
            return;
        }
        let Some(tex_res) = tex_res else { return };
        let Some(other_buf) = upload(device, &[0u8; 64]) else { return };
        let Some(srv_heap) = heap(device, D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) else { return };
        // SAFETY: live heap & buffer.
        let (uv_gpu_va, alpha_srv) =
            unsafe { (uv_buf.GetGPUVirtualAddress(), srv_heap.GetGPUDescriptorHandleForHeapStart()) };

        let kept: Arc<Vec<Mutex<Option<ID3D12Resource>>>> =
            Arc::new(vec![Mutex::new(Some(tex_res.clone()))]);
        let raw_orig = tex_res.as_raw() as usize;
        // Simulate title overwriting the descriptor slot before BLAS rebuild.
        *kept[0].lock().unwrap() = Some(other_buf);

        let host_tex = Arc::new(crate::resource::HostTexture::for_test(tex_res));
        let input = BakeGeometryInput {
            geometry_index: 0,
            tri_count: 2,
            vertex_count: 6,
            index_gpu_va: 0,
            index_width: 0,
            decoded_first: None,
        };

        // 1. With no `alpha_host_tex`, overwritten `slot_check` must fail staging.
        let dest_no_tex = 0x7E_0000_4000u64;
        let src_no_tex = AlphaSource {
            uv_gpu_va,
            uv_buf_bytes: std::mem::size_of_val(&uvs) as u64,
            uv_stride: 8,
            uv_offset: 0,
            uv_format: 0,
            srv_heap: srv_heap.clone(),
            alpha_srv,
            cutoff: 0.1,
            alpha_channel: 3,
            flags: 0,
            level: omm_bake::DEFAULT_OMM_LEVEL,
            format: Format::FourState,
            uv_quant_scale: 1.0,
            uv_xform: [1.0, 1.0, 0.0, 0.0],
            generation: 1,
            source_kind: SourceKind::Mesh,
            slot_check: Some((Arc::downgrade(&kept), 0, raw_orig)),
            uv_refresh: None,
            alpha_host_tex: None,
            keep: vec![uv_buf.clone()],
        };
        register_alpha_source(dest_no_tex, 0, src_no_tex);
        assert!(matches!(prepare_pending(device, dest_no_tex, &[input]), PrepareOutcome::StagingFailed));
        clear_alpha_source(dest_no_tex, 0);

        // 2. With live `alpha_host_tex`, `prepare_pending` creates a staging SRV from `host_tex.texture`
        //    directly onto the bake's own heap and succeeds despite `slot_check` reuse.
        let dest_live = 0x7E_0000_4001u64;
        let src_live = AlphaSource {
            uv_gpu_va,
            uv_buf_bytes: std::mem::size_of_val(&uvs) as u64,
            uv_stride: 8,
            uv_offset: 0,
            uv_format: 0,
            srv_heap,
            alpha_srv,
            cutoff: 0.1,
            alpha_channel: 3,
            flags: 0,
            level: omm_bake::DEFAULT_OMM_LEVEL,
            format: Format::FourState,
            uv_quant_scale: 1.0,
            uv_xform: [1.0, 1.0, 0.0, 0.0],
            generation: 2,
            source_kind: SourceKind::Mesh,
            slot_check: Some((Arc::downgrade(&kept), 0, raw_orig)),
            uv_refresh: None,
            alpha_host_tex: Some(Arc::downgrade(&host_tex)),
            keep: vec![uv_buf],
        };
        register_alpha_source(dest_live, 0, src_live);
        assert!(matches!(prepare_pending(device, dest_live, &[input]), PrepareOutcome::Prepared(_)));

        // 3. Once `HostTexture` is dropped, `Weak::upgrade()` fails and staging rejects it cleanly.
        drop(host_tex);
        assert!(matches!(prepare_pending(device, dest_live, &[input]), PrepareOutcome::StagingFailed));
        clear_alpha_source(dest_live, 0);
    }

    fn make_tlas_desc(blas_va: u64, instance_id: u32, contrib: u32) -> [u8; 64] {
        let mut out = [0u8; 64];
        out[48..52].copy_from_slice(&instance_id.to_le_bytes());
        out[52..56].copy_from_slice(&contrib.to_le_bytes());
        out[56..60].copy_from_slice(&(blas_va as u32).to_le_bytes());
        out[60..64].copy_from_slice(&((blas_va >> 32) as u32).to_le_bytes());
        out
    }

    fn make_rt_record(
        mat_flags: u32,
        uv_hdr_slot: u32,
        alpha_slot: u32,
        uv_xform: [f32; 4],
        cutoff: f32,
    ) -> [u32; super::RT_MATERIAL_RECORD_WORDS] {
        let mut w = [0u32; super::RT_MATERIAL_RECORD_WORDS];
        w[0] = mat_flags;
        w[4] = uv_hdr_slot;
        w[13] = alpha_slot;
        w[17] = uv_xform[0].to_bits();
        w[18] = uv_xform[1].to_bits();
        w[19] = uv_xform[2].to_bits();
        w[20] = uv_xform[3].to_bits();
        w[21] = cutoff.to_bits();
        w
    }

    fn fake_resolved(
        alpha_ptr: usize,
        uv_ptr: usize,
        uv_va: u64,
        parsed: &super::ParsedRtMaterial,
    ) -> super::ResolvedRtMaterial {
        super::ResolvedRtMaterial {
            key: super::ResolvedMaterialKey::from_parts(alpha_ptr, uv_ptr, uv_va, parsed),
            mat: *parsed,
            resources: None,
        }
    }

    #[test]
    fn rt_material_record_and_contrib_mask_guards() {
        let valid = make_rt_record(0x1, 10, 20, [1.0, 1.0, 0.0, 0.0], 0.1);
        assert!(super::parse_rt_material_record(&valid, true).is_some());
        // Missing InstanceID bit 23 must reject.
        assert!(super::parse_rt_material_record(&valid, false).is_none());

        // Any forbidden flag bit in (0x1000 | 0x800 | 0x200 | 0x3C000 | 0x40000) must reject.
        for bad_bit in [0x1000u32, 0x800, 0x200, 0x4000, 0x8000, 0x1_0000, 0x2_0000, 0x4_0000] {
            let rec = make_rt_record(bad_bit, 10, 20, [1.0, 1.0, 0.0, 0.0], 0.1);
            assert!(
                super::parse_rt_material_record(&rec, true).is_none(),
                "forbidden bit {bad_bit:#x} must reject"
            );
        }

        // Cutoff parity: must be > 0 and within 1e-4 of 0.1.
        assert!(super::parse_rt_material_record(&make_rt_record(0, 10, 20, [1.0, 1.0, 0.0, 0.0], 0.0), true).is_none());
        assert!(super::parse_rt_material_record(&make_rt_record(0, 10, 20, [1.0, 1.0, 0.0, 0.0], 0.5), true).is_none());
        assert!(super::parse_rt_material_record(&make_rt_record(0, 10, 20, [1.0, 1.0, 0.0, 0.0], f32::NAN), true).is_none());

        // Zero or non-finite uv_xform scales must reject.
        assert!(super::parse_rt_material_record(&make_rt_record(0, 10, 20, [0.0, 1.0, 0.0, 0.0], 0.1), true).is_none());
        assert!(super::parse_rt_material_record(&make_rt_record(0, 10, 20, [1.0, f32::INFINITY, 0.0, 0.0], 0.1), true).is_none());

        // UV stream header decoding for F32x2 vs I16Snorm2 + vb[124].
        let hdr_f32 = 2u32 | (32u32 << 3) | (128u32 << 7); // fmt=2, stride=32, off=128
        assert_eq!(
            super::decode_uv_stream_header(hdr_f32, None),
            Some((omm_bake::UvFormat::F32x2 as u32, 32, 128, 1.0))
        );
        let hdr_snorm = 1u32 | (16u32 << 3) | (128u32 << 7); // fmt!=2, stride=16, off=128
        assert!(super::decode_uv_stream_header(hdr_snorm, Some(0.0)).is_none());
        assert!(super::decode_uv_stream_header(hdr_snorm, Some(f32::NAN)).is_none());
        assert_eq!(
            super::decode_uv_stream_header(hdr_snorm, Some(8.0)),
            Some((omm_bake::UvFormat::I16Snorm2 as u32, 16, 128, 8.0))
        );

        // Contrib mask guard (d[13] & 0x00FF_C000) != 0 rejects instance in TLAS join.
        let mut reg = super::RtMaterialRegistry::default();
        let blas_va = 0x10_0000_1000u64;
        reg.mark_non_opaque_rehyd(blas_va, vec![0]);
        let tlas_bytes = make_tlas_desc(blas_va, super::INSTANCE_ALPHA_TEST_BIT23, 0x0010_0004);
        reg.observe_tlas_instances(0x20_0000, 1, &tlas_bytes);
        let (blases, max_r) = reg.plan_for_tlas(0x20_0000, 16384 * 116, super::RtPassKind::Reflection);
        assert!(max_r.is_none());
        reg.evaluate_pass_and_reconcile(
            0x20_0000,
            0x30_0000,
            16384 * 116,
            1,
            true,
            super::RtPassKind::Reflection,
            &blases,
            |_| Some(valid),
            |p| Some(fake_resolved(0xAA, 0xBB, 0xCC00, p)),
        );
        assert!(reg.has_conflict(blas_va, 0));
        assert!(reg.validated_key(blas_va, 0).is_none());
    }

    #[test]
    fn two_frame_cpu_tear_guard_and_owned_exclusion() {
        let mut reg = super::RtMaterialRegistry::default();
        let blas_va = 0x10_0000_2000u64;
        reg.mark_non_opaque_rehyd(blas_va, vec![0]);
        let tlas_bytes = make_tlas_desc(blas_va, super::INSTANCE_ALPHA_TEST_BIT23, 2);
        reg.observe_tlas_instances(0x20_1000, 1, &tlas_bytes);
        let (blases, max_r) = reg.plan_for_tlas(0x20_1000, 4096, super::RtPassKind::Reflection);
        assert_eq!(max_r, Some(2));

        let rec_v1 = make_rt_record(0, 11, 22, [1.0, 1.0, 0.0, 0.0], 0.1);
        let rec_v2 = make_rt_record(0, 12, 22, [1.0, 1.0, 0.0, 0.0], 0.1);

        // Frame 1: first observation stays pending.
        reg.evaluate_pass_and_reconcile(
            0x20_1000,
            0x30_1000,
            4096,
            10,
            true,
            super::RtPassKind::Reflection,
            &blases,
            |r| (r == 2).then_some(rec_v1),
            |p| Some(fake_resolved(0x11, 0x22, 0x3300, p)),
        );
        assert!(reg.validated_key(blas_va, 0).is_none());
        assert!(!reg.has_conflict(blas_va, 0));

        // Same frame 10 second call still stays pending.
        reg.evaluate_pass_and_reconcile(
            0x20_1000,
            0x30_1000,
            4096,
            10,
            true,
            super::RtPassKind::Reflection,
            &blases,
            |r| (r == 2).then_some(rec_v1),
            |p| Some(fake_resolved(0x11, 0x22, 0x3300, p)),
        );
        assert!(reg.validated_key(blas_va, 0).is_none());

        // Frame 11 torn read (`rec_v2 != rec_v1`) resets tear guard -> still pending.
        reg.evaluate_pass_and_reconcile(
            0x20_1000,
            0x30_1000,
            4096,
            11,
            true,
            super::RtPassKind::Reflection,
            &blases,
            |r| (r == 2).then_some(rec_v2),
            |p| Some(fake_resolved(0x11, 0x22, 0x3300, p)),
        );
        assert!(reg.validated_key(blas_va, 0).is_none());

        // Frame 12 matches `rec_v2` -> promotes cleanly.
        reg.evaluate_pass_and_reconcile(
            0x20_1000,
            0x30_1000,
            4096,
            12,
            true,
            super::RtPassKind::Reflection,
            &blases,
            |r| (r == 2).then_some(rec_v2),
            |p| Some(fake_resolved(0x11, 0x22, 0x3300, p)),
        );
        assert!(reg.validated_key(blas_va, 0).is_some());

        // `SubmissionRing` slot release happens ONLY when `ReadbackReadyGuard` drops (never before).
        let mut ring = super::SubmissionRing::default();
        let (idx0, _, guard0) = ring.acquire_slot_with(1024, |_| None).unwrap();
        assert_eq!(idx0, 0);
        ring.slots[idx0].pending = Some(super::PendingReadback {
            tlas_title_va: 1,
            r_title_va: 2,
            r_bytes: 4096,
            copy_bytes: 1024,
            pass_kind: super::RtPassKind::Reflection,
            blases: Vec::new(),
        });
        assert!(ring.has_in_flight_or_same_frame(1, 2, 13));
        assert!(ring.take_ready_pending().is_empty());
        // Acquiring while `guard0` is alive allocates slot 1 instead of overwriting slot 0.
        let (idx1, _, guard1) = ring.acquire_slot_with(1024, |_| None).unwrap();
        assert_eq!(idx1, 1);

        drop(guard0);
        assert!(!ring.has_in_flight_or_same_frame(1, 2, 13));
        let completed = ring.take_ready_pending();
        assert_eq!(completed.len(), 1);
        assert_eq!(completed[0].0, 0);
        // Now slot 0 can be cleanly reused.
        let (idx_reuse, _, guard_reuse) = ring.acquire_slot_with(1024, |_| None).unwrap();
        assert_eq!(idx_reuse, 0);
        drop(guard1);
        drop(guard_reuse);
    }

    #[test]
    fn multi_instance_and_multi_pass_conflict_clears_omm() {
        let mut reg = super::RtMaterialRegistry::default();
        let blas_va = 0x10_0000_3000u64;
        reg.mark_non_opaque_rehyd(blas_va, vec![0]);

        // Two passes: reflection (tlas_a, r_a) and shadow (tlas_b, r_b).
        let mut tlas_a = Vec::new();
        tlas_a.extend_from_slice(&make_tlas_desc(blas_va, super::INSTANCE_ALPHA_TEST_BIT23, 0));
        reg.observe_tlas_instances(0x20_2000, 1, &tlas_a);
        let (blases_a, _) = reg.plan_for_tlas(0x20_2000, 4096, super::RtPassKind::Reflection);

        let rec_a = make_rt_record(0, 10, 20, [1.0, 1.0, 0.0, 0.0], 0.1);
        let rec_b = make_rt_record(0, 10, 21, [1.0, 1.0, 0.0, 0.0], 0.1);

        // Pass A validates material with alpha_slot=20 (ptr 0xAA).
        for frame in [1, 2] {
            reg.evaluate_pass_and_reconcile(
                0x20_2000,
                0x30_2000,
                4096,
                frame,
                true,
                super::RtPassKind::Reflection,
                &blases_a,
                |_| Some(rec_a),
                |p| Some(fake_resolved(usize::try_from(p.alpha_slot).unwrap(), 0xBB, 0xCC00, p)),
            );
        }
        assert!(reg.validated_key(blas_va, 0).is_some());

        // Pass B disagrees (alpha_slot=21) -> must clear validated and emit `(blas_va, 0)` for `link_omm(None)`.
        let mut cleared = Vec::new();
        for frame in [1, 2] {
            cleared = reg.evaluate_pass_and_reconcile(
                0x20_2001,
                0x30_2001,
                4096,
                frame,
                true,
                super::RtPassKind::Shadow,
                &blases_a,
                |_| Some(rec_b),
                |p| Some(fake_resolved(usize::try_from(p.alpha_slot).unwrap(), 0xBB, 0xCC00, p)),
            );
        }
        assert_eq!(cleared, vec![(blas_va, 0)]);
        assert!(reg.has_conflict(blas_va, 0));
        assert!(reg.validated_key(blas_va, 0).is_none());

        // Multi-instance disagreement inside one TLAS also conflicts immediately.
        let blas_multi = 0x10_0000_4000u64;
        reg.mark_non_opaque_rehyd(blas_multi, vec![0]);
        let mut tlas_multi = Vec::new();
        tlas_multi.extend_from_slice(&make_tlas_desc(blas_multi, super::INSTANCE_ALPHA_TEST_BIT23, 0));
        tlas_multi.extend_from_slice(&make_tlas_desc(blas_multi, super::INSTANCE_ALPHA_TEST_BIT23, 1));
        reg.observe_tlas_instances(0x20_3000, 2, &tlas_multi);
        let (blases_m, _) = reg.plan_for_tlas(0x20_3000, 4096, super::RtPassKind::Reflection);
        for frame in [1, 2] {
            reg.evaluate_pass_and_reconcile(
                0x20_3000,
                0x30_3000,
                4096,
                frame,
                true,
                super::RtPassKind::Reflection,
                &blases_m,
                |r| Some(if r == 0 { rec_a } else { rec_b }),
                |p| Some(fake_resolved(usize::try_from(p.alpha_slot).unwrap(), 0xBB, 0xCC00, p)),
            );
        }
        assert!(reg.has_conflict(blas_multi, 0));
        assert!(reg.validated_key(blas_multi, 0).is_none());
    }

    #[test]
    fn rehydrate_only_filter_ignores_dynamic_built_blas() {
        let mut reg = super::RtMaterialRegistry::default();
        let rehyd_va = 0x10_0000_5000u64;
        let dynamic_va = 0x10_0000_6000u64;
        reg.mark_non_opaque_rehyd(rehyd_va, vec![0]);

        let mut tlas_bytes = Vec::new();
        tlas_bytes.extend_from_slice(&make_tlas_desc(rehyd_va, super::INSTANCE_ALPHA_TEST_BIT23, 0));
        tlas_bytes.extend_from_slice(&make_tlas_desc(dynamic_va, super::INSTANCE_ALPHA_TEST_BIT23, 1));
        reg.observe_tlas_instances(0x20_4000, 2, &tlas_bytes);

        // TLAS filtering must exclude `dynamic_va` completely.
        let (blases, _) = reg.plan_for_tlas(0x20_4000, 4096, super::RtPassKind::Reflection);
        assert_eq!(blases.len(), 1);
        assert_eq!(blases[0].0, rehyd_va);

        let rec = make_rt_record(0, 10, 20, [1.0, 1.0, 0.0, 0.0], 0.1);
        for frame in [1, 2] {
            reg.evaluate_pass_and_reconcile(
                0x20_4000,
                0x30_4000,
                4096,
                frame,
                true,
                super::RtPassKind::Reflection,
                &blases,
                |_| Some(rec),
                |p| Some(fake_resolved(0xAA, 0xBB, 0xCC00, p)),
            );
        }
        assert!(reg.validated_key(rehyd_va, 0).is_some());
        assert!(reg.validated_key(dynamic_va, 0).is_none());

        // Simulating `built()` / `ended()` on `rehyd_va` removes `non_opaque_rehyd` status.
        reg.clear_blas(rehyd_va);
        assert!(reg.validated_key(rehyd_va, 0).is_none());
    }

    #[test]
    fn shadow_pass_accepts_upper_contrib_and_clear_bit23_while_reflection_conflicts() {
        let mut reg = super::RtMaterialRegistry::default();
        let blas_va = 0x10_0000_7000u64;
        reg.mark_non_opaque_rehyd(blas_va, vec![0]);

        // Shadow pass encodes owner bits in contrib[20..23] (`0x0050_0000`) and leaves `InstanceID` bit 23 clear.
        let tlas_shadow = make_tlas_desc(blas_va, 0, 0x0050_0003);
        reg.observe_tlas_instances(0x20_7000, 1, &tlas_shadow);
        let (blases_s, max_r_s) = reg.plan_for_tlas(0x20_7000, 4096, super::RtPassKind::Shadow);
        assert_eq!(max_r_s, Some(3));

        let rec = make_rt_record(0x1, 10, 20, [1.0, 1.0, 0.0, 0.0], 0.1);
        for frame in [1, 2] {
            reg.evaluate_pass_and_reconcile(
                0x20_7000,
                0x30_7000,
                4096,
                frame,
                true,
                super::RtPassKind::Shadow,
                &blases_s,
                |r| (r == 3).then_some(rec),
                |p| Some(fake_resolved(0xAA, 0xBB, 0xCC00, p)),
            );
        }
        assert!(reg.validated_key(blas_va, 0).is_some(), "shadow pass must validate without bit 23");
        assert!(!reg.has_conflict(blas_va, 0));

        // Reflection pass with identical material (bit 23 set, upper contrib 0) joins cleanly.
        let tlas_refl_ok = make_tlas_desc(blas_va, super::INSTANCE_ALPHA_TEST_BIT23, 3);
        reg.observe_tlas_instances(0x20_7001, 1, &tlas_refl_ok);
        let (blases_r, max_r_r) = reg.plan_for_tlas(0x20_7001, 4096, super::RtPassKind::Reflection);
        assert_eq!(max_r_r, Some(3));
        for frame in [1, 2] {
            reg.evaluate_pass_and_reconcile(
                0x20_7001,
                0x30_7001,
                4096,
                frame,
                true,
                super::RtPassKind::Reflection,
                &blases_r,
                |r| (r == 3).then_some(rec),
                |p| Some(fake_resolved(0xAA, 0xBB, 0xCC00, p)),
            );
        }
        assert!(reg.validated_key(blas_va, 0).is_some());

        // Same instance descriptor evaluated as `RtPassKind::Reflection` MUST conflict.
        let blas_refl_bad = 0x10_0000_7100u64;
        reg.mark_non_opaque_rehyd(blas_refl_bad, vec![0]);
        let tlas_refl_bad = make_tlas_desc(blas_refl_bad, 0, 0x0050_0003);
        reg.observe_tlas_instances(0x20_7100, 1, &tlas_refl_bad);
        let (blases_bad, max_r_bad) = reg.plan_for_tlas(0x20_7100, 4096, super::RtPassKind::Reflection);
        assert!(max_r_bad.is_none());
        reg.evaluate_pass_and_reconcile(
            0x20_7100,
            0x30_7100,
            4096,
            1,
            true,
            super::RtPassKind::Reflection,
            &blases_bad,
            |_| Some(rec),
            |p| Some(fake_resolved(0xAA, 0xBB, 0xCC00, p)),
        );
        assert!(reg.has_conflict(blas_refl_bad, 0));
        assert!(reg.validated_key(blas_refl_bad, 0).is_none());
    }

    #[test]
    fn max_r_none_splits_unknown_from_reflection_rejection_and_no_clamp_stall() {
        let mut reg = super::RtMaterialRegistry::default();
        let rec = make_rt_record(0, 10, 20, [1.0, 1.0, 0.0, 0.0], 0.1);

        // Case 1: `r >= MAX_RT_READBACK_RECORDS` (e.g. `contrib_base=16380 + g=5 = 16385` with valid bit 23 and upper contrib 0)
        // yields `max_r == None`, does NOT clamp/stall, and treats verdict as unknown (`!has_conflict`, `!validated_key`).
        let blas_oob = 0x10_0000_8000u64;
        reg.mark_non_opaque_rehyd(blas_oob, vec![5]);
        let tlas_oob = make_tlas_desc(blas_oob, super::INSTANCE_ALPHA_TEST_BIT23, 16380);
        reg.observe_tlas_instances(0x20_8000, 1, &tlas_oob);
        let r_bytes_big = 20_000 * (super::RT_MATERIAL_RECORD_STRIDE as u64);
        let (blases_oob, max_r_oob) = reg.plan_for_tlas(0x20_8000, r_bytes_big, super::RtPassKind::Reflection);
        assert!(max_r_oob.is_none(), "r >= MAX_RT_READBACK_RECORDS must not inflate max_r");
        reg.evaluate_pass_and_reconcile(
            0x20_8000,
            0x30_8000,
            r_bytes_big,
            1,
            true,
            super::RtPassKind::Reflection,
            &blases_oob,
            |_| Some(rec),
            |p| Some(fake_resolved(0xAA, 0xBB, 0xCC00, p)),
        );
        assert!(!reg.has_conflict(blas_oob, 5), "unknown/OOB r must not poison Conflict");
        assert!(reg.validated_key(blas_oob, 5).is_none());

        // Case 1b: `r` outside `r_bytes` also yields `max_r == None` and unknown (`!has_conflict`).
        let blas_small_r = 0x10_0000_8050u64;
        reg.mark_non_opaque_rehyd(blas_small_r, vec![0]);
        let tlas_small_r = make_tlas_desc(blas_small_r, super::INSTANCE_ALPHA_TEST_BIT23, 10);
        reg.observe_tlas_instances(0x20_8050, 1, &tlas_small_r);
        let (blases_sr, max_r_sr) = reg.plan_for_tlas(0x20_8050, 512, super::RtPassKind::Reflection);
        assert!(max_r_sr.is_none());
        reg.evaluate_pass_and_reconcile(
            0x20_8050,
            0x30_8050,
            512,
            1,
            true,
            super::RtPassKind::Reflection,
            &blases_sr,
            |_| Some(rec),
            |p| Some(fake_resolved(0xAA, 0xBB, 0xCC00, p)),
        );
        assert!(!reg.has_conflict(blas_small_r, 0), "r outside r_bytes must not poison Conflict");
        assert!(reg.validated_key(blas_small_r, 0).is_none());

        // Case 2: Reflection `!alpha_bit23` also yields `max_r == None`, but MUST mark `Conflict` immediately.
        let blas_no_bit23 = 0x10_0000_8100u64;
        reg.mark_non_opaque_rehyd(blas_no_bit23, vec![0]);
        let tlas_no_bit23 = make_tlas_desc(blas_no_bit23, 0, 2);
        reg.observe_tlas_instances(0x20_8100, 1, &tlas_no_bit23);
        let (blases_nb, max_r_nb) = reg.plan_for_tlas(0x20_8100, 4096, super::RtPassKind::Reflection);
        assert!(max_r_nb.is_none());
        reg.evaluate_pass_and_reconcile(
            0x20_8100,
            0x30_8100,
            4096,
            1,
            true,
            super::RtPassKind::Reflection,
            &blases_nb,
            |_| Some(rec),
            |p| Some(fake_resolved(0xAA, 0xBB, 0xCC00, p)),
        );
        assert!(reg.has_conflict(blas_no_bit23, 0), "missing bit 23 in reflection must mark Conflict");
        assert!(reg.validated_key(blas_no_bit23, 0).is_none());
    }

    #[test]
    fn funnel_counters_record_rejections_and_ready() {
        let mut reg = super::RtMaterialRegistry::default();
        let snap = || {
            (
                super::RT_MAT_FUNNEL.rej_inst.load(Ordering::Relaxed),
                super::RT_MAT_FUNNEL.rej_flags.load(Ordering::Relaxed),
                super::RT_MAT_FUNNEL.rej_cutoff.load(Ordering::Relaxed),
                super::RT_MAT_FUNNEL.rej_uv.load(Ordering::Relaxed),
                super::RT_MAT_FUNNEL.rej_conf.load(Ordering::Relaxed),
                super::RT_MAT_FUNNEL.ready.load(Ordering::Relaxed),
            )
        };
        let b0 = snap();

        // 1. Instance gate rejection (`!alpha_bit23` in Reflection)
        let blas_inst = 0x10_0000_9000u64;
        reg.mark_non_opaque_rehyd(blas_inst, vec![0]);
        let tlas_inst = make_tlas_desc(blas_inst, 0, 0);
        reg.observe_tlas_instances(0x20_9000, 1, &tlas_inst);
        let (b_inst, _) = reg.plan_for_tlas(0x20_9000, 4096, super::RtPassKind::Reflection);
        reg.evaluate_pass_and_reconcile(
            0x20_9000, 0x30_9000, 4096, 1, false, super::RtPassKind::Reflection,
            &b_inst, |_| Some(make_rt_record(0, 1, 2, [1.0, 1.0, 0.0, 0.0], 0.1)),
            |p| Some(fake_resolved(0xAA, 0xBB, 0xCC00, p)),
        );

        // 2. Flags rejection
        let blas_flags = 0x10_0000_9001u64;
        reg.mark_non_opaque_rehyd(blas_flags, vec![0]);
        let tlas_flags = make_tlas_desc(blas_flags, super::INSTANCE_ALPHA_TEST_BIT23, 0);
        reg.observe_tlas_instances(0x20_9001, 1, &tlas_flags);
        let (b_flags, _) = reg.plan_for_tlas(0x20_9001, 4096, super::RtPassKind::Reflection);
        reg.evaluate_pass_and_reconcile(
            0x20_9001, 0x30_9001, 4096, 1, false, super::RtPassKind::Reflection,
            &b_flags, |_| Some(make_rt_record(0x1000, 1, 2, [1.0, 1.0, 0.0, 0.0], 0.1)),
            |p| Some(fake_resolved(0xAA, 0xBB, 0xCC00, p)),
        );

        // 3. Cutoff rejection
        let blas_cut = 0x10_0000_9002u64;
        reg.mark_non_opaque_rehyd(blas_cut, vec![0]);
        let tlas_cut = make_tlas_desc(blas_cut, super::INSTANCE_ALPHA_TEST_BIT23, 0);
        reg.observe_tlas_instances(0x20_9002, 1, &tlas_cut);
        let (b_cut, _) = reg.plan_for_tlas(0x20_9002, 4096, super::RtPassKind::Reflection);
        reg.evaluate_pass_and_reconcile(
            0x20_9002, 0x30_9002, 4096, 1, false, super::RtPassKind::Reflection,
            &b_cut, |_| Some(make_rt_record(0, 1, 2, [1.0, 1.0, 0.0, 0.0], 0.5)),
            |p| Some(fake_resolved(0xAA, 0xBB, 0xCC00, p)),
        );

        // 4. UV xform rejection
        let blas_uv = 0x10_0000_9003u64;
        reg.mark_non_opaque_rehyd(blas_uv, vec![0]);
        let tlas_uv = make_tlas_desc(blas_uv, super::INSTANCE_ALPHA_TEST_BIT23, 0);
        reg.observe_tlas_instances(0x20_9003, 1, &tlas_uv);
        let (b_uv, _) = reg.plan_for_tlas(0x20_9003, 4096, super::RtPassKind::Reflection);
        reg.evaluate_pass_and_reconcile(
            0x20_9003, 0x30_9003, 4096, 1, false, super::RtPassKind::Reflection,
            &b_uv, |_| Some(make_rt_record(0, 1, 2, [0.0, 1.0, 0.0, 0.0], 0.1)),
            |p| Some(fake_resolved(0xAA, 0xBB, 0xCC00, p)),
        );

        // 5. Conflict rejection (two instances disagree)
        let blas_conf = 0x10_0000_9004u64;
        reg.mark_non_opaque_rehyd(blas_conf, vec![0]);
        let mut tlas_conf = Vec::new();
        tlas_conf.extend_from_slice(&make_tlas_desc(blas_conf, super::INSTANCE_ALPHA_TEST_BIT23, 0));
        tlas_conf.extend_from_slice(&make_tlas_desc(blas_conf, super::INSTANCE_ALPHA_TEST_BIT23, 1));
        reg.observe_tlas_instances(0x20_9004, 2, &tlas_conf);
        let (b_conf, _) = reg.plan_for_tlas(0x20_9004, 4096, super::RtPassKind::Reflection);
        reg.evaluate_pass_and_reconcile(
            0x20_9004, 0x30_9004, 4096, 1, false, super::RtPassKind::Reflection,
            &b_conf,
            |r| Some(make_rt_record(0, 1, if r == 0 { 2 } else { 3 }, [1.0, 1.0, 0.0, 0.0], 0.1)),
            |p| Some(fake_resolved(usize::try_from(p.alpha_slot).unwrap(), 0xBB, 0xCC00, p)),
        );

        // 6. Ready promotion
        let blas_ok = 0x10_0000_9005u64;
        reg.mark_non_opaque_rehyd(blas_ok, vec![0]);
        let tlas_ok = make_tlas_desc(blas_ok, super::INSTANCE_ALPHA_TEST_BIT23, 0);
        reg.observe_tlas_instances(0x20_9005, 1, &tlas_ok);
        let (b_ok, _) = reg.plan_for_tlas(0x20_9005, 4096, super::RtPassKind::Reflection);
        reg.evaluate_pass_and_reconcile(
            0x20_9005, 0x30_9005, 4096, 1, false, super::RtPassKind::Reflection,
            &b_ok,
            |_| Some(make_rt_record(0, 1, 2, [1.0, 1.0, 0.0, 0.0], 0.1)),
            |p| Some(fake_resolved(0xAA, 0xBB, 0xCC00, p)),
        );

        let b1 = snap();
        assert!(b1.0 > b0.0, "rej_inst must increment");
        assert!(b1.1 > b0.1, "rej_flags must increment");
        assert!(b1.2 > b0.2, "rej_cutoff must increment");
        assert!(b1.3 > b0.3, "rej_uv must increment");
        assert!(b1.4 > b0.4, "rej_conf must increment");
        assert!(b1.5 > b0.5, "ready must increment");
        let s = super::summary();
        assert!(s.contains("rt_mat_obs="));
        assert!(s.contains("rt_mat_ready="));
    }

    #[test]
    fn prepare_pending_alpha_srv_preserves_mip_levels() {
        let Some(host) = crate::host::host() else {
            return;
        };
        let device = &host.device;
        if !crate::rt_hw::tier_1_2_supported(device) {
            return;
        }
        let tex_desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 16,
            Height: 16,
            DepthOrArraySize: 1,
            MipLevels: 4,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            Flags: D3D12_RESOURCE_FLAG_NONE,
            Alignment: 0,
        };
        let mut tex: Option<ID3D12Resource> = None;
        // SAFETY: valid default-heap texture creation.
        if unsafe {
            device.CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                D3D12_HEAP_FLAG_NONE,
                &tex_desc,
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut tex,
            )
        }
        .is_err()
        {
            return;
        }
        let Some(tex) = tex else { return };

        // Upload mip 0 as transparent (0x00 alpha) and mips 1..4 as opaque (0xFF alpha)
        // so dual-mip evaluation in `SHIPPED_BAKE` sees disagreement when `MipLevels > 1`.
        let mut footprints = [D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); 4];
        let mut num_rows = [0u32; 4];
        let mut row_sizes = [0u64; 4];
        let mut total_bytes = 0u64;
        // SAFETY: valid texture description and 4-element arrays for 4 subresources.
        unsafe {
            device.GetCopyableFootprints(
                &tex_desc,
                0,
                4,
                0,
                Some(footprints.as_mut_ptr()),
                Some(num_rows.as_mut_ptr()),
                Some(row_sizes.as_mut_ptr()),
                Some(&mut total_bytes),
            );
        }
        let Some(up) = upload(device, &vec![0u8; total_bytes as usize]) else { return };
        let mut up_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        // SAFETY: upload buffer mapped on CPU to initialize all 4 mips cleanly.
        unsafe {
            if up.Map(0, None, Some(&mut up_ptr)).is_err() || up_ptr.is_null() {
                return;
            }
            let base = up_ptr.cast::<u8>();
            for (mip, fp) in footprints.iter().enumerate() {
                let alpha = if mip == 0 { 0x00u8 } else { 0xFFu8 };
                let w = fp.Footprint.Width as usize;
                let h = fp.Footprint.Height as usize;
                let pitch = fp.Footprint.RowPitch as usize;
                for y in 0..h {
                    let row = base.add(fp.Offset as usize + y * pitch);
                    for x in 0..w {
                        std::ptr::copy_nonoverlapping([255u8, 255, 255, alpha].as_ptr(), row.add(x * 4), 4);
                    }
                }
            }
            up.Unmap(0, None);
        }

        let uvs: [[f32; 2]; 3] = [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]];
        // SAFETY: `uvs` is plain data of 24 bytes.
        let uv_bytes = unsafe { std::slice::from_raw_parts(uvs.as_ptr().cast::<u8>(), std::mem::size_of_val(&uvs)) };
        let Some(uv_up) = upload(device, uv_bytes) else { return };
        let Some(uv_buf) = super::default_uav_buffer(device, 256, D3D12_RESOURCE_STATE_COMMON) else { return };
        let Some(srv_heap) = heap(device, D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) else { return };
        let mut worker_guard = super::WORKER.lock().unwrap_or_else(|e| e.into_inner());
        if worker_guard.is_none() {
            *worker_guard = super::BakeWorker::create(device);
        }
        let Some(worker) = worker_guard.as_mut() else { return };
        // SAFETY: worker fence completed before previous return.
        unsafe {
            if worker.alloc.Reset().is_err() || worker.list.Reset(&worker.alloc, None).is_err() {
                return;
            }
            for (mip, fp) in footprints.iter().enumerate() {
                let dst_loc = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::ManuallyDrop::new(Some(tex.clone())),
                    Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: mip as u32 },
                };
                let src_loc = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::ManuallyDrop::new(Some(up.clone())),
                    Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: *fp },
                };
                worker.list.CopyTextureRegion(&dst_loc, 0, 0, 0, &src_loc, None);
                let _ = std::mem::ManuallyDrop::into_inner(dst_loc.pResource);
                let _ = std::mem::ManuallyDrop::into_inner(src_loc.pResource);
            }
            worker.list.CopyBufferRegion(&uv_buf, 0, &uv_up, 0, std::mem::size_of_val(&uvs) as u64);
            worker.list.ResourceBarrier(&[
                super::transition_barrier(
                    &tex,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                ),
                super::transition_barrier(
                    &uv_buf,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                ),
            ]);
            if worker.list.Close().is_err() {
                return;
            }
            let cmd: ID3D12CommandList = worker.list.cast().unwrap();
            crate::queues::run(&worker.queue, &[Some(cmd)]);
            assert!(worker.wait_for_fence(device));
        }

        // SAFETY: live default-heap buffer GPU VA.
        let uv_gpu_va = unsafe { uv_buf.GetGPUVirtualAddress() };
        let alpha_srv = unsafe { srv_heap.GetGPUDescriptorHandleForHeapStart() };
        let host_tex = Arc::new(crate::resource::HostTexture::for_test(tex));
        let dest = 0x7E_0000_5555u64;
        register_alpha_source(
            dest,
            0,
            AlphaSource {
                uv_gpu_va,
                uv_buf_bytes: std::mem::size_of_val(&uvs) as u64,
                uv_stride: 8,
                uv_offset: 0,
                uv_format: 0,
                srv_heap,
                alpha_srv,
                cutoff: 0.1,
                alpha_channel: 3,
                flags: 0,
                level: omm_bake::DEFAULT_OMM_LEVEL,
                format: Format::FourState,
                uv_quant_scale: 1.0,
                uv_xform: [1.0, 1.0, 0.0, 0.0],
                generation: 1,
                source_kind: SourceKind::Bindless,
                slot_check: None,
                uv_refresh: None,
                alpha_host_tex: Some(Arc::downgrade(&host_tex)),
                keep: vec![uv_buf],
            },
        );
        let input = BakeGeometryInput {
            geometry_index: 0,
            tri_count: 1,
            vertex_count: 3,
            index_gpu_va: 0,
            index_width: 0,
            decoded_first: None,
        };
        let PrepareOutcome::Prepared(mut prepared) = prepare_pending(device, dest, &[input]) else {
            panic!("prepare_pending must succeed on 4-mip texture");
        };
        assert_eq!(prepared.items[0].alpha_srv_mip_levels, 4);
        assert!(prepared.items[0].alpha_srv_mip_levels > 1);

        // Execute using a standalone `SHIPPED_BAKE` pipeline so test order vs custom-eval tests cannot interfere.
        let Some(shipped_pipe) = super::create_pipeline(device, super::SHIPPED_BAKE) else { return };
        prepared.pipe = Box::leak(Box::new(shipped_pipe));
        let before = mip_disagree_count();
        // SAFETY: worker fence completed, all resources are live and in shader-readable states.
        unsafe {
            if worker.alloc.Reset().is_ok() && worker.list.Reset(&worker.alloc, None).is_ok() {
                super::record_prepared_commands(None, &worker.list, &prepared, false);
                if worker.list.Close().is_ok() {
                    let cmd: ID3D12CommandList = worker.list.cast().unwrap();
                    crate::queues::run(&worker.queue, &[Some(cmd)]);
                    assert!(worker.wait_for_fence(device));
                }
            }
        }
        let after = mip_disagree_count();
        assert!(after > before, "dual-mip check must report mip disagreement on mip 0 vs coarse mip");
        clear_alpha_source(dest, 0);
        link_omm(dest, 0, None);
    }

    #[test]
    fn the_view_of_texture_coordinates_starts_where_d3d12_takes_it() {
        for va in 0x9000_0000u64..0x9000_0040 {
            for alignment in [4, u64::from(D3D12_RAW_UAV_SRV_BYTE_ALIGNMENT)] {
                let (start, bias) = super::uv_view_start(va, alignment);
                assert_eq!(start % alignment, 0);
                assert!(u64::from(bias) < alignment);
                assert_eq!(start + u64::from(bias), va);
            }
        }
    }

    #[test]
    fn pending_verdict_blocks_premature_bake_until_all_passes_agree() {
        let mut reg = super::RtMaterialRegistry::default();
        let blas_va = 0x10_0000_A000u64;
        reg.mark_non_opaque_rehyd(blas_va, vec![5]);
        let rec = make_rt_record(0, 10, 20, [1.0, 1.0, 0.0, 0.0], 0.1);

        // Pass A (Reflection) sees valid r=10 and agrees.
        let tlas_a = make_tlas_desc(blas_va, super::INSTANCE_ALPHA_TEST_BIT23, 5);
        reg.observe_tlas_instances(0x20_A000, 1, &tlas_a);
        let (blases_a, _) = reg.plan_for_tlas(0x20_A000, 4096, super::RtPassKind::Reflection);

        // Pass B (Shadow) has one instance whose r = 16380 + 5 >= MAX_RT_READBACK_RECORDS (pending/unknown)
        // plus one readable instance r = 5.
        let mut tlas_b = Vec::new();
        tlas_b.extend_from_slice(&make_tlas_desc(blas_va, 0, 5));
        tlas_b.extend_from_slice(&make_tlas_desc(blas_va, 0, 16380));
        reg.observe_tlas_instances(0x20_A001, 2, &tlas_b);
        let (blases_b, _) = reg.plan_for_tlas(0x20_A001, 20_000 * 116, super::RtPassKind::Shadow);

        // Pass B runs first with an unknown instance -> records `PassGeomVerdict::Pending`.
        reg.evaluate_pass_and_reconcile(
            0x20_A001,
            0x30_A001,
            20_000 * 116,
            1,
            false,
            super::RtPassKind::Shadow,
            &blases_b,
            |_| Some(rec),
            |p| Some(fake_resolved(0xAA, 0xBB, 0xCC00, p)),
        );
        assert!(reg.validated_key(blas_va, 5).is_none());

        // Pass A runs next and agrees -> Pass B's `Pending` verdict MUST block premature bake.
        reg.evaluate_pass_and_reconcile(
            0x20_A000,
            0x30_A000,
            4096,
            1,
            false,
            super::RtPassKind::Reflection,
            &blases_a,
            |_| Some(rec),
            |p| Some(fake_resolved(0xAA, 0xBB, 0xCC00, p)),
        );
        assert!(
            reg.validated_key(blas_va, 5).is_none(),
            "active Pending pass must prevent another pass from prematurely baking an unchecked BLAS"
        );
        assert!(!reg.has_conflict(blas_va, 5));

        // Once Pass B resolves cleanly without any unknown instance, BLAS promotes cleanly.
        let tlas_b_ok = make_tlas_desc(blas_va, 0, 5);
        reg.observe_tlas_instances(0x20_A001, 1, &tlas_b_ok);
        let (blases_b_ok, _) = reg.plan_for_tlas(0x20_A001, 4096, super::RtPassKind::Shadow);
        reg.evaluate_pass_and_reconcile(
            0x20_A001,
            0x30_A001,
            4096,
            2,
            false,
            super::RtPassKind::Shadow,
            &blases_b_ok,
            |_| Some(rec),
            |p| Some(fake_resolved(0xAA, 0xBB, 0xCC00, p)),
        );
        assert!(reg.validated_key(blas_va, 5).is_some());
    }

    #[test]
    fn resolved_rt_material_to_alpha_source_supports_kept_resource_without_host_tex() {
        let Some(host) = crate::host::host() else { return };
        let device = &host.device;
        let Some(srv_heap) = heap(device, D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) else { return };
        let tex_desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 8,
            Height: 8,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            Flags: D3D12_RESOURCE_FLAG_NONE,
            Alignment: 0,
        };
        let mut tex: Option<ID3D12Resource> = None;
        // SAFETY: valid default-heap texture creation.
        if unsafe {
            device.CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                D3D12_HEAP_FLAG_NONE,
                &tex_desc,
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut tex,
            )
        }
        .is_err()
        {
            return;
        }
        let Some(tex) = tex else { return };
        let alpha_raw = tex.as_raw() as usize;
        // SAFETY: live descriptor heap.
        let alpha_srv = unsafe { srv_heap.GetGPUDescriptorHandleForHeapStart() };
        let kept_table = Arc::new(vec![std::sync::Mutex::new(Some(tex.clone()))]);

        let parsed = super::parse_rt_material_record(
            &make_rt_record(0, 10, 20, [1.0, 1.0, 0.0, 0.0], 0.1),
            true,
        )
        .unwrap();
        let mat = super::ResolvedRtMaterial {
            key: super::ResolvedMaterialKey::from_parts(alpha_raw, 0xBB, 0xCC00, &parsed),
            mat: parsed,
            resources: Some(super::ResolvedRtResources {
                alpha_host_tex: None,
                alpha_res: Some(tex.clone()),
                alpha_srv,
                slot_check: Some((Arc::downgrade(&kept_table), 0, alpha_raw)),
                srv_heap,
                uv_hdr_va: 0xCC00,
                uv_gpu_va: 0xDD00,
                uv_buf_bytes: 256,
                uv_format: omm_bake::UvFormat::F32x2 as u32,
                uv_stride: 32,
                uv_offset: 16,
                uv_quant_scale: 1.0,
                uv_refresh: std::sync::Weak::new(),
            }),
        };

        let src = mat.to_alpha_source(77).expect("to_alpha_source must succeed with alpha_res");
        assert!(src.alpha_host_tex.is_none());
        assert_eq!(src.keep.len(), 1);
        assert_eq!(src.keep[0].as_raw() as usize, alpha_raw);
        assert_eq!(src.alpha_srv.ptr, alpha_srv.ptr);
        assert!(src.has_live_alpha_resource(), "slot_check must report live while kept matches");

        // Overwriting the slot in `kept_table` must invalidate `has_live_alpha_resource()`.
        *kept_table[0].lock().unwrap() = None;
        assert!(!src.has_live_alpha_resource(), "slot_check must detect cleared/reused kept slot");
    }

    #[test]
    fn effective_rebuild_budget_scales_with_backlog_and_honors_explicit_override() {
        assert_eq!(super::DEFAULT_REBUILD_BUDGET, 16);
        assert_eq!(super::effective_rebuild_budget_for(None, 0), 16);
        assert_eq!(super::effective_rebuild_budget_for(None, 63), 16);
        assert_eq!(super::effective_rebuild_budget_for(None, 64), 32);
        assert_eq!(super::effective_rebuild_budget_for(None, 385), 32);
        assert_eq!(super::effective_rebuild_budget_for(Some(4), 500), 4);
        assert_eq!(super::effective_rebuild_budget_for(Some(0), 500), 0);
    }

    #[test]
    fn take_matching_rebuilds_skips_non_matching_mesh_churn() {
        let Some(host) = crate::host::host() else {
            return;
        };
        let device = &host.device;
        let Some(srv_heap) = heap(device, D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) else {
            return;
        };
        let Some(buf) = upload(device, &[0u8; 64]) else {
            return;
        };
        // SAFETY: live heap.
        let alpha_srv = unsafe { srv_heap.GetGPUDescriptorHandleForHeapStart() };
        let make_src = |generation: u64| AlphaSource {
            uv_gpu_va: 0x9000_0000,
            uv_buf_bytes: 8 * 100,
            uv_stride: 8,
            uv_offset: 0,
            uv_format: 1,
            srv_heap: srv_heap.clone(),
            alpha_srv,
            cutoff: 0.5,
            alpha_channel: 3,
            flags: 0,
            level: 2,
            format: Format::TwoState,
            uv_quant_scale: 1.0,
            uv_xform: [1.0, 1.0, 0.0, 0.0],
            source_kind: SourceKind::Mesh,
            generation,
            slot_check: None,
            uv_refresh: None,
            alpha_host_tex: None,
            keep: vec![buf.clone()],
        };

        let mut reg = super::VertexRegistry::with_caps(64, 16, 64);
        // Simulate 20 transient/non-deferred mesh VAs queued ahead of 2 deferred ones.
        for i in 0..20u64 {
            let va = 0x7A00_0000_0000u64 + i * 0x1000;
            reg.register_span(va, 0, 12, make_src(i + 1));
        }
        let target_exact = 0x7B00_0000_1000u64;
        let target_span = 0x7B00_1000_0000u64;
        reg.register_span(target_exact, 0, 12, make_src(100));
        reg.register_span(target_span, 4096, 12, make_src(101));

        let taken = reg.take_matching_rebuilds(4, 128, |va, span| {
            va == target_exact || span.is_some_and(|(s, e)| target_span >= s && target_span < e)
        });
        assert_eq!(taken, vec![target_exact, target_span]);
        assert!(reg.pending_rebuilds.is_empty());
    }

    #[test]
    fn cpu_path_limit_and_same_frame_dedup_plus_ring_alloc_failure() {
        // 1. CPU path passes `u32::MAX` so `r = contrib_base + g >= MAX_RT_READBACK_RECORDS` (16384)
        //    succeeds as long as `r_bytes` covers it, while `MAX_RT_READBACK_RECORDS` rejects it.
        let mut reg = super::RtMaterialRegistry::default();
        let blas = 0x10_0000_9100u64;
        let geom_idx = 4u32;
        reg.mark_non_opaque_rehyd(blas, vec![geom_idx]);
        let contrib_base = super::MAX_RT_READBACK_RECORDS - 2; // 16382 (fits in 14-bit `0x3FFF`)
        let high_r_idx = contrib_base + geom_idx; // 16386 >= MAX_RT_READBACK_RECORDS
        let tlas = make_tlas_desc(blas, super::INSTANCE_ALPHA_TEST_BIT23, contrib_base);
        reg.observe_tlas_instances(0x20_9100, 1, &tlas);
        let r_bytes = (u64::from(high_r_idx) + 1) * (super::RT_MATERIAL_RECORD_STRIDE as u64);
        let (planned, _) = reg.plan_for_tlas(0x20_9100, r_bytes, super::RtPassKind::Reflection);

        reg.evaluate_pass_and_reconcile_with_limit(
            0x20_9100,
            0x30_9100,
            r_bytes,
            10,
            false,
            super::RtPassKind::Reflection,
            super::MAX_RT_READBACK_RECORDS,
            &planned,
            |_| Some(make_rt_record(0, 1, 2, [1.0, 1.0, 0.0, 0.0], 0.1)),
            |p| Some(fake_resolved(0xAA, 0xBB, 0xCC00, p)),
        );
        assert!(reg.validated_key(blas, geom_idx).is_none());

        reg.evaluate_pass_and_reconcile_with_limit(
            0x20_9100,
            0x30_9100,
            r_bytes,
            10,
            false,
            super::RtPassKind::Reflection,
            u32::MAX,
            &planned,
            |_| Some(make_rt_record(0, 1, 2, [1.0, 1.0, 0.0, 0.0], 0.1)),
            |p| Some(fake_resolved(0xAA, 0xBB, 0xCC00, p)),
        );
        assert!(reg.validated_key(blas, geom_idx).is_some());

        // 2. Same-frame + same-rehyd-epoch CPU dedup cache prevents redundant re-evaluations
        //    on repeated dispatches, and invalidates on next frame or new `mark_non_opaque_rehyd`.
        assert!(!reg.already_observed_cpu_frame(0x20_9100, 0x30_9100, super::RtPassKind::Reflection, 10));
        reg.mark_cpu_obs_frame(0x20_9100, 0x30_9100, super::RtPassKind::Reflection, 10, reg.rehyd_epoch);
        assert!(reg.already_observed_cpu_frame(0x20_9100, 0x30_9100, super::RtPassKind::Reflection, 10));
        assert!(!reg.already_observed_cpu_frame(0x20_9100, 0x30_9100, super::RtPassKind::Shadow, 10));
        assert!(!reg.already_observed_cpu_frame(0x20_9100, 0x30_9100, super::RtPassKind::Reflection, 11));
        reg.mark_non_opaque_rehyd(0x10_0000_9101u64, vec![0]);
        assert!(!reg.already_observed_cpu_frame(0x20_9100, 0x30_9100, super::RtPassKind::Reflection, 10));

        // 3. `SubmissionRing::acquire_slot_with` with a `None` buffer never re-hits the
        //    no-alloc fast path; subsequent retry re-runs `alloc_buffer` and populates the slot.
        let mut ring = super::SubmissionRing::default();
        let (idx, buf0, g0) = ring.acquire_slot_with(4096, |_| None).unwrap();
        assert_eq!(idx, 0);
        assert!(buf0.is_none());
        drop(g0);
        if let Some(host) = crate::host::host() {
            let device = &host.device;
            if let Some(buf) = upload(device, &[0u8; 64 << 10]) {
                let (idx_retry, buf1, g1) = ring.acquire_slot_with(4096, |_| Some(buf.clone())).unwrap();
                assert_eq!(idx_retry, 0);
                assert!(buf1.is_some());
                drop(g1);
            }
        }
    }

    /// What the processor wrote for a dispatch is read at the dispatch, however
    /// much later something is made of it; and one look put by is not made
    /// where a list before has made the same.
    #[test]
    fn a_look_put_by_goes_by_the_records_at_its_dispatch() {
        let _one = ONE_AT_THE_REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
        let (blas, tlas, geometry) = (0x10_0000_B100u64, 0x20_B100u64, 3u32);
        let mut records = vec![[0u32; super::RT_MATERIAL_RECORD_WORDS]; 8];
        records[5] = make_rt_record(0, 1, 2, [1.0, 1.0, 0.0, 0.0], 0.1);
        let at = records.as_ptr() as u64;
        let bytes = std::mem::size_of_val(&*records) as u64;
        super::mark_non_opaque_rehyd_blas(blas, vec![geometry]);
        super::observe_tlas_instances(tlas, 1, &make_tlas_desc(blas, super::INSTANCE_ALPHA_TEST_BIT23, 2));
        let look = |frame| {
            let guard = super::RT_MATERIAL_REG.lock().unwrap_or_else(|e| e.into_inner());
            let (blases, _) = guard.as_ref().unwrap().plan_for_tlas(tlas, bytes, super::RtPassKind::Reflection);
            let epoch = guard.as_ref().unwrap().rehyd_epoch;
            drop(guard);
            assert_eq!(blases.len(), 1);
            let key = super::LookKey { tlas_title_va: tlas, r_title_va: at, pass_kind: super::RtPassKind::Reflection, frame, epoch };
            super::CpuLook::read(key, bytes, blases)
        };
        let seen = std::cell::RefCell::new(Vec::new());
        let resolve = |p: &super::ParsedRtMaterial| {
            seen.borrow_mut().push(p.alpha_slot);
            Some(fake_resolved(0xAA, 0xBB, 0xCC00, p))
        };
        // (A record is taken from its second frame on.)
        look(10).made(false, resolve);
        let (one, same) = (look(12), look(12));
        let was = records[5];
        // SAFETY: the test's own memory, which the looks read as the title's.
        unsafe { std::ptr::write_volatile(&mut records[5], make_rt_record(0, 1, 77, [1.0, 1.0, 0.0, 0.0], 0.1)) };
        seen.borrow_mut().clear();
        one.made(true, resolve);
        let first = seen.borrow().clone();
        assert_eq!(first.len(), 1, "the record at the dispatch is the one of the frame before");
        assert_ne!(first[0], super::parse_rt_material_record_checked(&records[5], true, true).ok().unwrap().alpha_slot);
        assert_eq!(first[0], super::parse_rt_material_record_checked(&was, true, true).ok().unwrap().alpha_slot);
        same.made(true, resolve);
        assert_eq!(seen.borrow().len(), 1, "looked at twice in a frame");
        super::clear_non_opaque_rehyd_blas(blas);
    }

    /// A structure whose memory the title gave back between a dispatch
    /// and what is made of its look must not come back with its old material.
    #[test]
    fn look_a_structure_gone_meanwhile_leaves_nothing_behind() {
        let _one = ONE_AT_THE_REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
        let (blas, tlas, geometry) = (0x10_0000_C100u64, 0x20_C100u64, 3u32);
        let mut records = vec![[0u32; super::RT_MATERIAL_RECORD_WORDS]; 8];
        records[5] = make_rt_record(0, 1, 2, [1.0, 1.0, 0.0, 0.0], 0.1);
        let at = records.as_ptr() as u64;
        let bytes = std::mem::size_of_val(&*records) as u64;
        super::mark_non_opaque_rehyd_blas(blas, vec![geometry]);
        super::observe_tlas_instances(tlas, 1, &make_tlas_desc(blas, super::INSTANCE_ALPHA_TEST_BIT23, 2));
        let look = |frame| {
            let guard = super::RT_MATERIAL_REG.lock().unwrap_or_else(|e| e.into_inner());
            let (blases, _) = guard.as_ref().unwrap().plan_for_tlas(tlas, bytes, super::RtPassKind::Reflection);
            let epoch = guard.as_ref().unwrap().rehyd_epoch;
            drop(guard);
            let key = super::LookKey { tlas_title_va: tlas, r_title_va: at, pass_kind: super::RtPassKind::Reflection, frame, epoch };
            super::CpuLook::read(key, bytes, blases)
        };
        let resolve = |p: &super::ParsedRtMaterial| Some(fake_resolved(0xAA, 0xBB, 0xCC00, p));
        look(10).made(false, resolve);
        let put_by = look(12);
        // The title gives the structure's memory back, then the look is made.
        super::clear_non_opaque_rehyd_blas(blas);
        put_by.made(true, resolve);
        // Another structure is made at the address.
        super::mark_non_opaque_rehyd_blas(blas, vec![geometry]);
        let key = {
            let guard = super::RT_MATERIAL_REG.lock().unwrap_or_else(|e| e.into_inner());
            guard.as_ref().unwrap().validated_key(blas, geometry)
        };
        super::clear_non_opaque_rehyd_blas(blas);
        assert!(key.is_none(), "the new structure has the material of the one before it");
    }

    /// Two looks of a frame, a structure made between them: the second
    /// sees it, with one thread; so it must when both are put by.
    #[test]
    fn look_the_second_look_of_a_frame_sees_a_structure_made_since_the_first() {
        let _one = ONE_AT_THE_REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
        let (one, two, tlas, geometry) = (0x10_0000_D100u64, 0x10_0000_D900u64, 0x20_D100u64, 3u32);
        let mut records = vec![[0u32; super::RT_MATERIAL_RECORD_WORDS]; 16];
        records[5] = make_rt_record(0, 1, 2, [1.0, 1.0, 0.0, 0.0], 0.1);
        records[9] = make_rt_record(0, 1, 7, [1.0, 1.0, 0.0, 0.0], 0.1);
        let at = records.as_ptr() as u64;
        let bytes = std::mem::size_of_val(&*records) as u64;
        let mut both = make_tlas_desc(one, super::INSTANCE_ALPHA_TEST_BIT23, 2).to_vec();
        both.extend_from_slice(&make_tlas_desc(two, super::INSTANCE_ALPHA_TEST_BIT23, 6));
        let look = |frame| {
            let guard = super::RT_MATERIAL_REG.lock().unwrap_or_else(|e| e.into_inner());
            let (blases, _) = guard.as_ref().unwrap().plan_for_tlas(tlas, bytes, super::RtPassKind::Reflection);
            let epoch = guard.as_ref().unwrap().rehyd_epoch;
            drop(guard);
            let key = super::LookKey { tlas_title_va: tlas, r_title_va: at, pass_kind: super::RtPassKind::Reflection, frame, epoch };
            super::CpuLook::read(key, bytes, blases)
        };
        let resolve = |p: &super::ParsedRtMaterial| Some(fake_resolved(0xAA, 0xBB, 0xCC00, p));
        let seen = || {
            let guard = super::RT_MATERIAL_REG.lock().unwrap_or_else(|e| e.into_inner());
            guard.as_ref().unwrap().pass_verdicts.contains_key(&(two, geometry))
        };
        let mut found = Vec::new();
        for put_by in [false, true] {
            super::mark_non_opaque_rehyd_blas(one, vec![geometry]);
            super::observe_tlas_instances(tlas, 2, &both);
            let frame = 20 + u64::from(put_by);
            let first = look(frame);
            let mut first = Some(first);
            if !put_by {
                first.take().unwrap().made(false, resolve);
            }
            super::mark_non_opaque_rehyd_blas(two, vec![geometry]);
            super::observe_tlas_instances(tlas, 2, &both);
            let second = look(frame);
            if let Some(first) = first {
                first.made(true, resolve);
            }
            second.made(put_by, resolve);
            found.push(seen());
            super::clear_non_opaque_rehyd_blas(one);
            super::clear_non_opaque_rehyd_blas(two);
        }
        assert_eq!(found, [true, true], "(at once, put by)");
    }

    /// The title writes a heap slot anew between a dispatch and what is made of
    /// its look: the look goes by what the slot showed at the dispatch.
    #[test]
    fn look_a_look_put_by_goes_by_the_slots_at_its_dispatch() {
        let _one = ONE_AT_THE_REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
        let (blas, tlas, geometry) = (0x10_0000_E100u64, 0x20_E100u64, 3u32);
        let mut records = vec![[0u32; super::RT_MATERIAL_RECORD_WORDS]; 8];
        records[5] = make_rt_record(0, 1, 2, [1.0, 1.0, 0.0, 0.0], 0.1);
        let at = records.as_ptr() as u64;
        let bytes = std::mem::size_of_val(&*records) as u64;
        super::mark_non_opaque_rehyd_blas(blas, vec![geometry]);
        super::observe_tlas_instances(tlas, 1, &make_tlas_desc(blas, super::INSTANCE_ALPHA_TEST_BIT23, 2));
        let look = |frame| {
            let guard = super::RT_MATERIAL_REG.lock().unwrap_or_else(|e| e.into_inner());
            let (blases, _) = guard.as_ref().unwrap().plan_for_tlas(tlas, bytes, super::RtPassKind::Reflection);
            let epoch = guard.as_ref().unwrap().rehyd_epoch;
            drop(guard);
            let key = super::LookKey { tlas_title_va: tlas, r_title_va: at, pass_kind: super::RtPassKind::Reflection, frame, epoch };
            super::CpuLook::read(key, bytes, blases)
        };
        // What the slot shows: a texture, by its address.
        let slot = std::cell::Cell::new(0xAA);
        let resolve = |p: &super::ParsedRtMaterial| Some(fake_resolved(slot.get(), 0xBB, 0xCC00, p));
        look(10).made(false, resolve);
        let mut put_by = look(12);
        put_by.name(resolve);
        slot.set(0xEE);
        put_by.made(true, resolve);
        let found = {
            let guard = super::RT_MATERIAL_REG.lock().unwrap_or_else(|e| e.into_inner());
            guard.as_ref().unwrap().validated_key(blas, geometry)
        };
        super::clear_non_opaque_rehyd_blas(blas);
        let parsed = super::parse_rt_material_record_checked(&records[5], true, true).ok().unwrap();
        assert!(found == Some(fake_resolved(0xAA, 0xBB, 0xCC00, &parsed).key), "not what the slot showed at the dispatch");
    }
}
