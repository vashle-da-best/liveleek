//! Host pipelines for title pipelines (decision 0007, step 3): the
//! title's graphics state with the translated shaders, under a root
//! signature of our own that the translated shaders' bindings define
//! (`larp_shader::emit`): per stage one block of root constants for the
//! user data, root views for the title's root views, static samplers for
//! the immediate samplers, and directly indexed heaps.

use std::ffi::{CStr, CString};
use std::sync::{Arc, OnceLock};

use larp_shader::emit::{ROOT_CBV_SPACE, SAMPLER_SPACE, USER_DATA_SPACE};
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::PCSTR;

use super::{Shader, Translated};
use crate::host::host;

#[cfg(test)]
#[path = "host/tests.rs"]
mod tests;

/// A stream's graphics state, owned (the title's stream lives only for the
/// creation call). Subobjects the stream leaves out keep D3D12's defaults.
pub(crate) struct GraphicsState {
    blend: D3D12_BLEND_DESC,
    sample_mask: u32,
    rasterizer: D3D12_RASTERIZER_DESC,
    depth: D3D12_DEPTH_STENCIL_DESC,
    depth_bounds: bool,
    /// Input elements, their names pointing into `names`.
    inputs: Vec<D3D12_INPUT_ELEMENT_DESC>,
    names: Vec<CString>,
    strip_cut: D3D12_INDEX_BUFFER_STRIP_CUT_VALUE,
    pub(crate) topology: D3D12_PRIMITIVE_TOPOLOGY_TYPE,
    pub(crate) targets: D3D12_RT_FORMAT_ARRAY,
    depth_format: DXGI_FORMAT,
    /// The title asked for one of the console's 16-bit depth formats (118..=120),
    /// which the host stands in for with 24-bit depth (`scale_depth_bias`).
    dsv_was_d16: bool,
    samples: DXGI_SAMPLE_DESC,
}

// SAFETY: `inputs`'s `SemanticName` pointers reference the `CString` heap buffers owned by
// `names`; after construction the state is only read.
unsafe impl Send for GraphicsState {}
// SAFETY: as above.
unsafe impl Sync for GraphicsState {}

impl Default for GraphicsState {
    fn default() -> Self {
        let target = D3D12_RENDER_TARGET_BLEND_DESC {
            SrcBlend: D3D12_BLEND_ONE,
            DestBlend: D3D12_BLEND_ZERO,
            BlendOp: D3D12_BLEND_OP_ADD,
            SrcBlendAlpha: D3D12_BLEND_ONE,
            DestBlendAlpha: D3D12_BLEND_ZERO,
            BlendOpAlpha: D3D12_BLEND_OP_ADD,
            LogicOp: D3D12_LOGIC_OP_NOOP,
            RenderTargetWriteMask: D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8,
            ..Default::default()
        };
        let keep = D3D12_DEPTH_STENCILOP_DESC {
            StencilFailOp: D3D12_STENCIL_OP_KEEP,
            StencilDepthFailOp: D3D12_STENCIL_OP_KEEP,
            StencilPassOp: D3D12_STENCIL_OP_KEEP,
            StencilFunc: D3D12_COMPARISON_FUNC_ALWAYS,
        };
        GraphicsState {
            blend: D3D12_BLEND_DESC {
                RenderTarget: [target; 8],
                ..Default::default()
            },
            sample_mask: u32::MAX,
            rasterizer: D3D12_RASTERIZER_DESC {
                FillMode: D3D12_FILL_MODE_SOLID,
                CullMode: D3D12_CULL_MODE_BACK,
                DepthClipEnable: true.into(),
                ..Default::default()
            },
            depth: D3D12_DEPTH_STENCIL_DESC {
                DepthEnable: true.into(),
                DepthWriteMask: D3D12_DEPTH_WRITE_MASK_ALL,
                DepthFunc: D3D12_COMPARISON_FUNC_LESS,
                StencilReadMask: 0xff,
                StencilWriteMask: 0xff,
                FrontFace: keep,
                BackFace: keep,
                ..Default::default()
            },
            depth_bounds: false,
            inputs: Vec::new(),
            names: Vec::new(),
            strip_cut: D3D12_INDEX_BUFFER_STRIP_CUT_VALUE_DISABLED,
            topology: D3D12_PRIMITIVE_TOPOLOGY_TYPE_UNDEFINED,
            targets: D3D12_RT_FORMAT_ARRAY::default(),
            depth_format: DXGI_FORMAT_UNKNOWN,
            dsv_was_d16: false,
            samples: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
        }
    }
}

/// Scales a title's constant depth bias when a 16-bit console depth format
/// (118..=120) stands in with 24-bit UNORM depth on the host (`DepthBias * 2^-bits`),
/// preventing shadow acne (ported from Victory Bogdy V2.5.0 / funk-larp).
fn scale_depth_bias(bias: i32, dsv_was_d16: bool) -> i32 {
    if dsv_was_d16 {
        bias.saturating_mul(256)
    } else {
        bias
    }
}

/// Integer render target formats: D3D12 cannot blend into them.
fn integer_format(f: DXGI_FORMAT) -> bool {
    matches!(
        f,
        DXGI_FORMAT_R32G32B32A32_UINT
            | DXGI_FORMAT_R32G32B32A32_SINT
            | DXGI_FORMAT_R32G32B32_UINT
            | DXGI_FORMAT_R32G32B32_SINT
            | DXGI_FORMAT_R16G16B16A16_UINT
            | DXGI_FORMAT_R16G16B16A16_SINT
            | DXGI_FORMAT_R32G32_UINT
            | DXGI_FORMAT_R32G32_SINT
            | DXGI_FORMAT_R10G10B10A2_UINT
            | DXGI_FORMAT_R8G8B8A8_UINT
            | DXGI_FORMAT_R8G8B8A8_SINT
            | DXGI_FORMAT_R16G16_UINT
            | DXGI_FORMAT_R16G16_SINT
            | DXGI_FORMAT_R32_UINT
            | DXGI_FORMAT_R32_SINT
            | DXGI_FORMAT_R8G8_UINT
            | DXGI_FORMAT_R8G8_SINT
            | DXGI_FORMAT_R16_UINT
            | DXGI_FORMAT_R16_SINT
            | DXGI_FORMAT_R8_UINT
            | DXGI_FORMAT_R8_SINT
    )
}

/// The title's blend state as the host takes it: blending off on integer
/// render targets. The console ignores blending there, and titles leave it
/// on (the world sets it on an `R8_UINT` target), but D3D12 does not allow
/// it: vkd3d-proton refuses such a pipeline with `E_INVALIDARG` ("using
/// integer format is not supported"), and its draws are lost. With one
/// description for every target, each target gets its own copy so the
/// others keep theirs.
fn host_blend(blend: &D3D12_BLEND_DESC, targets: &D3D12_RT_FORMAT_ARRAY) -> D3D12_BLEND_DESC {
    let count = (targets.NumRenderTargets as usize).min(8);
    let per_target = blend.IndependentBlendEnable.as_bool();
    let blends = |i: usize| {
        blend.RenderTarget[if per_target { i } else { 0 }]
            .BlendEnable
            .as_bool()
    };
    if !(0..count).any(|i| integer_format(targets.RTFormats[i]) && blends(i)) {
        return *blend;
    }
    let mut host = *blend;
    if !per_target {
        host.IndependentBlendEnable = true.into();
        host.RenderTarget = [blend.RenderTarget[0]; 8];
    }
    for i in 0..count {
        if integer_format(targets.RTFormats[i]) {
            host.RenderTarget[i].BlendEnable = false.into();
        }
    }
    host
}

impl GraphicsState {
    /// Whether a draw can set the quad sample mask with this pipeline (the
    /// title's dithered fade-in, `super::quad_pipeline`): depth-tested,
    /// depth format 20, triangles, one sample. Every quad mask variant seen
    /// in a catalog was of such a pipeline, but most pipelines of that kind
    /// never get one asked for.
    pub(crate) fn takes_quad_mask(&self) -> bool {
        self.depth.DepthEnable.as_bool() && self.depth_format.0 == 20 && self.topology.0 == 3 && self.samples.Count == 1
    }

    /// Takes in one subobject of a stream: its type, then its data at +4
    /// (+8 for those holding pointers). Whether it took anything from it.
    ///
    /// # Safety
    /// `at` points at a whole subobject of type `kind`.
    pub(crate) unsafe fn read(&mut self, kind: u32, at: *const u8) -> bool {
        // SAFETY: the caller passes a whole subobject.
        unsafe {
            let data = at.add(4);
            match kind {
                8 => self.blend = data.cast::<D3D12_BLEND_DESC>().read_unaligned(),
                9 => self.sample_mask = data.cast::<u32>().read_unaligned(),
                10 => self.rasterizer = data.cast::<D3D12_RASTERIZER_DESC>().read_unaligned(),
                11 => {
                    self.depth = data.cast::<D3D12_DEPTH_STENCIL_DESC>().read_unaligned();
                    self.depth_bounds = false;
                }
                21 => {
                    let d = data.cast::<D3D12_DEPTH_STENCIL_DESC1>().read_unaligned();
                    self.depth_bounds = d.DepthBoundsTestEnable.as_bool();
                    self.depth = D3D12_DEPTH_STENCIL_DESC {
                        DepthEnable: d.DepthEnable,
                        DepthWriteMask: d.DepthWriteMask,
                        DepthFunc: d.DepthFunc,
                        StencilEnable: d.StencilEnable,
                        StencilReadMask: d.StencilReadMask,
                        StencilWriteMask: d.StencilWriteMask,
                        FrontFace: d.FrontFace,
                        BackFace: d.BackFace,
                    };
                }
                12 => {
                    let layout = at.add(8).cast::<D3D12_INPUT_LAYOUT_DESC>().read_unaligned();
                    if layout.pInputElementDescs.is_null() {
                        return false;
                    }
                    let elements = std::slice::from_raw_parts(
                        layout.pInputElementDescs,
                        layout.NumElements as usize,
                    );
                    self.names = elements
                        .iter()
                        .map(|e| CStr::from_ptr(e.SemanticName.0.cast()).to_owned())
                        .collect();
                    self.inputs = elements
                        .iter()
                        .zip(&self.names)
                        .map(|(e, name)| D3D12_INPUT_ELEMENT_DESC {
                            SemanticName: PCSTR(name.as_ptr().cast()),
                            Format: DXGI_FORMAT(
                                crate::resource::pc_format(e.Format.0 as u32) as i32
                            ),
                            ..*e
                        })
                        .collect();
                }
                13 => {
                    self.strip_cut =
                        D3D12_INDEX_BUFFER_STRIP_CUT_VALUE(data.cast::<i32>().read_unaligned())
                }
                14 => {
                    self.topology =
                        D3D12_PRIMITIVE_TOPOLOGY_TYPE(data.cast::<i32>().read_unaligned())
                }
                15 => {
                    self.targets = data.cast::<D3D12_RT_FORMAT_ARRAY>().read_unaligned();
                    for f in &mut self.targets.RTFormats {
                        f.0 = crate::resource::target_format(crate::resource::pc_format(
                            f.0 as u32,
                        )) as i32;
                    }
                }
                16 => {
                    let f = data.cast::<u32>().read_unaligned();
                    self.dsv_was_d16 = matches!(f, 118..=120);
                    self.depth_format = DXGI_FORMAT(crate::resource::pc_format(f) as i32);
                }
                17 => self.samples = data.cast::<DXGI_SAMPLE_DESC>().read_unaligned(),
                _ => return false,
            }
        }
        true
    }

    /// Installs input layout elements directly from owned semantic names and
    /// `[semantic_index, format, input_slot, aligned_byte_offset, input_slot_class, instance_data_step_rate]`
    /// records (matching `read(12, ...)` without an intermediate copy).
    pub(crate) fn set_input_layout(
        &mut self,
        names: Vec<CString>,
        fields: impl IntoIterator<Item = [u32; 6]>,
    ) {
        self.names = names;
        self.inputs = self
            .names
            .iter()
            .zip(fields)
            .map(|(name, f)| D3D12_INPUT_ELEMENT_DESC {
                SemanticName: PCSTR(name.as_ptr().cast()),
                SemanticIndex: f[0],
                Format: DXGI_FORMAT(crate::resource::pc_format(f[1]) as i32),
                InputSlot: f[2],
                AlignedByteOffset: f[3],
                InputSlotClass: D3D12_INPUT_CLASSIFICATION(f[4] as i32),
                InstanceDataStepRate: f[5],
            })
            .collect();
    }

    /// Host rasterizer state with 16-bit console depth bias scaled for 24-bit host DSVs.
    fn host_rasterizer(&self) -> D3D12_RASTERIZER_DESC {
        let mut r = self.rasterizer;
        r.DepthBias = scale_depth_bias(r.DepthBias, self.dsv_was_d16);
        r
    }

    /// Everything the state holds, as text: part of a pipeline's name in
    /// its blob on disk and of the key a title pipeline has across runs.
    pub(crate) fn describe(&self) -> String {
        let inputs: Vec<String> = self
            .inputs
            .iter()
            .zip(&self.names)
            .map(|(e, name)| {
                format!(
                    "{name:?} {} {} {} {} {} {}",
                    e.SemanticIndex, e.Format.0, e.InputSlot, e.AlignedByteOffset, e.InputSlotClass.0, e.InstanceDataStepRate
                )
            })
            .collect();
        let bounds = if self.depth_bounds {
            " depth-bounds"
        } else {
            ""
        };
        format!(
            "{:?} {} {:?} {:?}{bounds} {inputs:?} {} {} {:?} {} {:?}",
            self.blend,
            self.sample_mask,
            self.host_rasterizer(),
            self.depth,
            self.strip_cut.0,
            self.topology.0,
            self.targets,
            self.depth_format.0,
            self.samples
        )
    }

    /// Hashes the exact same bytes as [`Self::describe`] without allocating a `String`.
    pub(crate) fn hash_description(&self, h: &mut blake3::Hasher) {
        use std::fmt::Write as _;

        struct HashWriter<'a>(&'a mut blake3::Hasher);
        impl std::fmt::Write for HashWriter<'_> {
            fn write_str(&mut self, s: &str) -> std::fmt::Result {
                self.0.update(s.as_bytes());
                Ok(())
            }
        }

        struct EscapedWriter<'a>(&'a mut blake3::Hasher);
        impl std::fmt::Write for EscapedWriter<'_> {
            fn write_str(&mut self, s: &str) -> std::fmt::Result {
                let bytes = s.as_bytes();
                let mut start = 0;
                for (idx, ch) in s.char_indices() {
                    if matches!(ch, '"' | '\\') || !(' '..='~').contains(&ch) {
                        if idx > start {
                            self.0.update(&bytes[start..idx]);
                        }
                        let mut buf = [0u8; 4];
                        for escaped in s[idx..idx + ch.len_utf8()].escape_debug() {
                            self.0.update(escaped.encode_utf8(&mut buf).as_bytes());
                        }
                        start = idx + ch.len_utf8();
                    }
                }
                if start < bytes.len() {
                    self.0.update(&bytes[start..]);
                }
                Ok(())
            }
        }

        let bounds = if self.depth_bounds { " depth-bounds" } else { "" };
        let mut w = HashWriter(h);
        let _ = write!(
            w,
            "{:?} {} {:?} {:?}{bounds} [",
            self.blend, self.sample_mask, self.host_rasterizer(), self.depth,
        );
        for (i, (e, name)) in self.inputs.iter().zip(&self.names).enumerate() {
            if i > 0 {
                w.0.update(b", ");
            }
            w.0.update(b"\"");
            let mut ew = EscapedWriter(w.0);
            let _ = write!(
                ew,
                "{name:?} {} {} {} {} {} {}",
                e.SemanticIndex,
                e.Format.0,
                e.InputSlot,
                e.AlignedByteOffset,
                e.InputSlotClass.0,
                e.InstanceDataStepRate
            );
            w.0.update(b"\"");
        }
        let _ = write!(
            w,
            "] {} {} {:?} {} {:?}",
            self.strip_cut.0, self.topology.0, self.targets, self.depth_format.0, self.samples
        );
    }

    fn depth1(&self) -> D3D12_DEPTH_STENCIL_DESC1 {
        let d = &self.depth;
        D3D12_DEPTH_STENCIL_DESC1 {
            DepthEnable: d.DepthEnable,
            DepthWriteMask: d.DepthWriteMask,
            DepthFunc: d.DepthFunc,
            StencilEnable: d.StencilEnable,
            StencilReadMask: d.StencilReadMask,
            StencilWriteMask: d.StencilWriteMask,
            FrontFace: d.FrontFace,
            BackFace: d.BackFace,
            DepthBoundsTestEnable: self.depth_bounds.into(),
        }
    }

    /// The vertex buffer slots the input layout reads.
    fn slots(&self) -> u32 {
        self.inputs
            .iter()
            .fold(0, |m, e| m | 1 << e.InputSlot.min(31))
    }

    /// The input elements with their byte offsets worked out.
    fn elements(&self) -> Vec<Input> {
        let mut next = [0u32; 32];
        self.inputs
            .iter()
            .map(|e| {
                let slot = e.InputSlot.min(31) as usize;
                let format = e.Format.0 as u32;
                let offset = if e.AlignedByteOffset == D3D12_APPEND_ALIGNED_ELEMENT {
                    next[slot]
                } else {
                    e.AlignedByteOffset
                };
                let bytes = crate::resource::element(format).map_or(0, |(b, _)| b as u32);
                // Saturating: a catalog record can name an offset near
                // u32::MAX, which wrapped (or panicked in debug) here.
                next[slot] = offset.saturating_add(bytes);
                Input {
                    slot: slot as u32,
                    offset,
                    format,
                    per_instance: e.InputSlotClass == D3D12_INPUT_CLASSIFICATION_PER_INSTANCE_DATA,
                }
            })
            .collect()
    }
}

/// One input element: vertex buffer slot, byte offset, format.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Input {
    pub(crate) slot: u32,
    pub(crate) offset: u32,
    pub(crate) format: u32,
    pub(crate) per_instance: bool,
}

/// Keep per-vertex inputs contiguous by slot so rectangle draws can borrow
/// each slot's inputs without rebuilding a filtered heap vector. D3D12 limits
/// input layouts to 32 elements, so compact byte ranges are sufficient.
fn input_layout(mut inputs: Vec<Input>) -> (Arc<[Input]>, [(u8, u8); 32]) {
    inputs.retain(|input| !input.per_instance);
    inputs.sort_by_key(|input| input.slot);

    let mut ranges = [(0, 0); 32];
    let mut cursor = 0;
    for (slot, range) in ranges.iter_mut().enumerate() {
        let start = cursor;
        while cursor < inputs.len() && inputs[cursor].slot == slot as u32 {
            cursor += 1;
        }
        *range = (start as u8, cursor as u8);
    }

    (inputs.into(), ranges)
}

/// The console's own primitive topology types.
const RECTANGLES: i32 = 19;
const QUADS: i32 = 32;

/// One stage of a host pipeline and where its bindings go.
pub(crate) struct Stage {
    pub(crate) shader: Arc<Shader>,
    /// The root parameter of its user data, and its size in dwords.
    pub(crate) user_data: Option<(u32, u32)>,
    /// Root parameters of its root views: (title root parameter, ours).
    pub(crate) root_cbvs: Vec<(u8, u32)>,
    pub(crate) root_srvs: Vec<(u8, u32)>,
    /// Root UAVs: one-view tables.
    pub(crate) root_uavs: Vec<(u8, u32)>,
    /// The program walks structures by the sites table
    /// (`larp_shader::emit::sites::listed`) and binds no host structure
    /// view: what `crate::rt::walks_bound` is told of at each bind.
    pub(crate) walks_listed: bool,
    /// Its replacement picks structures from the view heap
    /// (`crate::shader_replace::heap_structures`): each bind keeps what the
    /// heap's structure slots show (`crate::rt::heap_structures`).
    pub(crate) heap_structures: bool,
    /// The stage runs its program's quad mask variant (`Shader::quad_translated`).
    pub(crate) quad: bool,
    /// It runs the translation that reads every table constant view through the
    /// lists (`Shader::lists_translated`): its pipeline's root SRVs of them passed 64 dwords.
    pub(crate) lists: bool,
    /// What a bind reads of the stage's program ([`Plan`]), shared across all
    /// pipelines using the same translated shader.
    pub(crate) plan: Arc<Plan>,
}

/// What a bind of a stage reads of its program alone, laid out once when
/// the host pipeline is made (`crate::draw`'s `bind` and `table_lists`).
pub(crate) struct Plan {
    /// It reads its view tables through lists (`t<SLOT_TABLES>`).
    pub(crate) lists: bool,
    /// It reads title memory by address (`t<SLOT_MEMORY>`); it traces a
    /// host structure (a structure view's root SRV).
    pub(crate) memory: bool,
    pub(crate) structures: bool,
    /// The root SRV slots whose raw view's early bytes the shader adds
    /// (`USER_VIEW_BIAS`), one bit per slot.
    pub(crate) biased: [u64; 4],
    /// The user-data entry that holds structure view k's title address:
    /// (root parameter, dword).
    pub(crate) structure_user: [Option<(u8, u32)>; larp_shader::emit::sites::RTAS_VIEWS as usize],
    /// The used-resource entries read through tables.
    pub(crate) table_used: Vec<larp_shader::UsedResource>,
    /// The tables whose user-data dword the stage reads or whose entries it
    /// names, by root parameter in order.
    pub(crate) tables: Vec<TablePlan>,
    /// The table constant views it reads through root SRVs of their own
    /// (`direct_constants`): their entries are in no list of `tables`.
    pub(crate) direct: Vec<larp_shader::emit::DirectConstant>,
}

/// One table of a [`Plan`].
pub(crate) struct TablePlan {
    pub(crate) slot: u8,
    /// Its used-resource entries.
    pub(crate) used: Vec<larp_shader::UsedResource>,
    /// The kind the stage names entry k as (its first used-resource entry
    /// there), for k up to the highest entry it names.
    pub(crate) named: Vec<Option<larp_shader::ResourceType>>,
    /// The entries it names, a bit each (entry k: bit k % 64 of word
    /// k / 64): what a bind tests a list's owed entries against.
    pub(crate) named_bits: Vec<u64>,
    /// The views it picks by a root constant (`root_indexed_views`).
    pub(crate) indexed: Vec<larp_shader::resource::RootIndexedView>,
    /// The entries the shader moves halves through (`half_views`), in order,
    /// each once; and their dwords as the shader gives them.
    pub(crate) halves: Vec<u32>,
    pub(crate) half_dwords: Vec<u32>,
    /// The entries whose dword the shader takes as a view's slot alone
    /// (`slot_views`), as bits (entry k is bit k % 64 of word k / 64);
    /// `every_slot`: every entry of the table. At the others a buffer
    /// view's bytes may be named by their place.
    pub(crate) slot_bits: Vec<u64>,
    pub(crate) every_slot: bool,
    /// The constant views in the table the shader reads (`constant_reads`):
    /// dword of the view, end of its reads at fixed offsets, reads at
    /// computed ones. Diagnostics builds.
    #[cfg(feature = "diagnostics")]
    pub(crate) constant_reads: Vec<(u32, u32, u32)>,
}

impl Plan {
    pub(super) fn of(t: &Translated) -> Plan {
        use larp_shader::RootType;
        use larp_shader::emit::{SLOT_MEMORY, SLOT_TABLES, USER_VIEW_BIAS, sites};
        let host = &t.host;
        let mut biased = [0u64; 4];
        for u in host.user_data.iter().filter(|u| u.root == RootType::Other(USER_VIEW_BIAS)) {
            biased[usize::from(u.slot / 64)] |= 1 << (u.slot % 64);
        }
        let mut structure_user = [None; sites::RTAS_VIEWS as usize];
        for (k, user) in structure_user.iter_mut().enumerate() {
            *user = host
                .user_data
                .iter()
                .find(|u| u.root == RootType::Other(sites::USER_RTAS + k as u32))
                .map(|u| (u.slot, u.dword));
        }
        // (A constant view read through a root SRV of its own is no list's.)
        let direct = |u: &larp_shader::UsedResource| {
            u.kind == larp_shader::ResourceType::Cbv
                && host.direct_constants.iter().any(|d| (d.table_param, d.entry) == (u.slot, u.table_offset_dwords / 8))
        };
        let table_used: Vec<_> = t.used.iter().filter(|u| u.root == RootType::Table && !direct(u)).copied().collect();
        let mut slots: Vec<u8> = host
            .user_data
            .iter()
            .filter(|u| u.root == RootType::Table)
            .map(|u| u.slot)
            .chain(table_used.iter().map(|u| u.slot))
            .collect();
        slots.sort_unstable();
        slots.dedup();
        let tables = slots
            .into_iter()
            .map(|slot| {
                let used: Vec<_> = table_used.iter().filter(|u| u.slot == slot).copied().collect();
                let mut named = Vec::new();
                for u in &used {
                    let k = (u.table_offset_dwords / 8) as usize;
                    if named.len() <= k {
                        named.resize(k + 1, None);
                    }
                    named[k].get_or_insert(u.kind);
                }
                let mut named_bits = vec![0u64; named.len().div_ceil(64)];
                for (k, _) in named.iter().enumerate().filter(|(_, kind)| kind.is_some()) {
                    named_bits[k / 64] |= 1 << (k % 64);
                }
                let half_dwords: Vec<u32> = host.half_views.iter().filter(|h| h.0 == slot).map(|h| h.1).collect();
                let mut halves: Vec<u32> = half_dwords.iter().map(|d| d / 8).collect();
                halves.sort_unstable();
                halves.dedup();
                TablePlan {
                    slot,
                    used,
                    named,
                    named_bits,
                    indexed: host.root_indexed_views.iter().filter(|v| v.table_slot == slot).copied().collect(),
                    halves,
                    half_dwords,
                    slot_bits: {
                        let mut bits = Vec::new();
                        for v in host.slot_views.iter().filter(|v| v.0 == slot && v.1 != larp_shader::emit::EVERY_ENTRY) {
                            let at = v.1 as usize / 64;
                            if bits.len() <= at {
                                bits.resize(at + 1, 0u64);
                            }
                            bits[at] |= 1 << (v.1 % 64);
                        }
                        bits
                    },
                    every_slot: host.slot_views.contains(&(slot, larp_shader::emit::EVERY_ENTRY)),
                    #[cfg(feature = "diagnostics")]
                    constant_reads: host
                        .constant_reads
                        .iter()
                        .filter(|r| r.0 == slot)
                        .map(|&(_, dword, end, computed)| (dword, end, computed))
                        .collect(),
                }
            })
            .collect();
        Plan {
            lists: host.root_srvs.contains(&SLOT_TABLES),
            memory: host.root_srvs.contains(&SLOT_MEMORY),
            structures: host.root_srvs.iter().any(|&s| sites::is_rtas_slot(s)),
            biased,
            structure_user,
            table_used,
            tables,
            direct: host.direct_constants.clone(),
        }
    }

    /// Whether the shader adds the early bytes of root SRV `slot`'s raw view.
    pub(crate) fn biased(&self, slot: u8) -> bool {
        self.biased[usize::from(slot / 64)] & 1 << (slot % 64) != 0
    }
}

impl Stage {
    pub(crate) fn translated(&self) -> &Translated {
        translation(&self.shader, self.quad, self.lists).expect("host pipelines are made from translated shaders")
    }
}

pub(crate) struct HostPipeline {
    /// A compute pipeline (else graphics).
    pub(crate) compute: bool,
    /// A mesh pipeline (graphics without vertex input).
    pub(crate) mesh: bool,
    pub(crate) pso: ID3D12PipelineState,
    pub(crate) root: ID3D12RootSignature,
    /// Vertex, then pixel stage, or the compute stage.
    pub(crate) stages: Vec<Stage>,
    /// The vertex buffer slots it reads (bit per slot).
    pub(crate) slots: u32,
    pub(crate) inputs: Arc<[Input]>,
    pub(crate) input_ranges: [(u8, u8); 32],
    /// Has the geometry stage that completes the console's rectangles
    /// (`larp_shader::emit::rect_list_gs`): its rectangle draws go out
    /// as the title gives them, three vertices a rectangle.
    pub(crate) rects: bool,
    /// Its shaders, for reports of slow submissions.
    pub(crate) name: Arc<str>,
    /// On-disk pipeline cache blob key (graphics & mesh pipelines) for safe LRU eviction.
    pub(crate) blob_name: Option<String>,
    /// Its depth, stencil, cull and blend state in short, for the frame
    /// listing (empty for compute).
    #[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
    pub(crate) state: String,
    /// The title's sample count and sample mask for it (1 and all enabled for
    /// compute): what the quad sample mask is compared with
    /// (`crate::draw::State::quad_class`).
    pub(crate) samples: u32,
    pub(crate) sample_mask: u32,
    /// A quad mask variant (`super::quad_pipeline`) of a title pipeline with
    /// no pixel stage, which it was given (`super::quad_mask_stage`).
    pub(crate) quad_stage: bool,
    /// What the card's time spent in it goes under (`crate::cardzones::pipeline`): made at its
    /// first mark and kept for the run.
    pub(crate) card_name: std::sync::OnceLock<&'static str>,
    /// Precomputed draw/mesh->OMM alpha-source metadata when `Shader` kills or blends.
    pub(crate) omm_hook: Option<OmmHookBinding>,
    /// Per-pipeline OMM capture attempt / registration counters and give-up frame stamp.
    pub(crate) omm_tries: std::sync::atomic::AtomicU32,
    pub(crate) omm_regs: std::sync::atomic::AtomicU32,
    pub(crate) omm_giveup_frame: std::sync::atomic::AtomicU32,
}

/// Vertex input element mapping for IA alpha-tested UV streams.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OmmIaUv {
    pub(crate) uv_slot: u32,
    pub(crate) uv_offset: u32,
    pub(crate) uv_format: u32,
}

/// Candidate descriptor-table SRV slot statically used by a shader stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OmmTableSlot {
    pub(crate) root_param: u8,
    pub(crate) table_offset: u32,
    pub(crate) stride: u32,
}

/// Precomputed draw/mesh->OMM alpha-source extraction metadata cached once per
/// graphics or mesh pipeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OmmHookBinding {
    pub(crate) is_mesh: bool,
    pub(crate) ia_uv: Option<OmmIaUv>,
    pub(crate) ps_tables: Vec<OmmTableSlot>,
    pub(crate) ps_bindless: bool,
    pub(crate) geom_tables: Vec<OmmTableSlot>,
    pub(crate) geom_root_srvs: Vec<u8>,
    pub(crate) geom_bindless: bool,
    /// IR-derived stream-header & skinned-position metadata for the VS/MS stage.
    pub(crate) geom_meta: Option<super::omm_meta::OmmGeomMeta>,
    /// IR-derived alpha texture source hints for the PS stage.
    pub(crate) ps_meta: Option<super::omm_meta::OmmPsMeta>,
}

/// Maps DXGI UV element formats (both 2-component and 4-component packed) to
/// the shader `UvFormat` enum used by OMM baking.
pub(crate) fn omm_uv_format(dxgi: u32) -> Option<u32> {
    use larp_shader::emit::omm_bake::UvFormat;
    if dxgi == DXGI_FORMAT_R32G32_FLOAT.0 as u32
        || dxgi == DXGI_FORMAT_R32G32B32_FLOAT.0 as u32
        || dxgi == DXGI_FORMAT_R32G32B32A32_FLOAT.0 as u32
    {
        Some(UvFormat::F32x2 as u32)
    } else if dxgi == DXGI_FORMAT_R16G16_FLOAT.0 as u32
        || dxgi == DXGI_FORMAT_R16G16B16A16_FLOAT.0 as u32
    {
        Some(UvFormat::F16x2 as u32)
    } else if dxgi == DXGI_FORMAT_R16G16_UNORM.0 as u32
        || dxgi == DXGI_FORMAT_R16G16B16A16_UNORM.0 as u32
    {
        Some(UvFormat::U16Unorm2 as u32)
    } else if dxgi == DXGI_FORMAT_R16G16_SNORM.0 as u32
        || dxgi == DXGI_FORMAT_R16G16B16A16_SNORM.0 as u32
    {
        Some(UvFormat::I16Snorm2 as u32)
    } else {
        None
    }
}

/// Unambiguous 2-component UV formats.
pub(crate) fn is_two_comp_uv(dxgi: u32) -> bool {
    dxgi == DXGI_FORMAT_R32G32_FLOAT.0 as u32
        || dxgi == DXGI_FORMAT_R16G16_FLOAT.0 as u32
        || dxgi == DXGI_FORMAT_R16G16_UNORM.0 as u32
        || dxgi == DXGI_FORMAT_R16G16_SNORM.0 as u32
}

fn collect_omm_stage_tables(t: &Translated) -> (Vec<OmmTableSlot>, bool) {
    use larp_shader::{ResourceType, RootType, emit::EVERY_ENTRY};
    let mut slots: Vec<OmmTableSlot> = Vec::new();
    for u in &t.used {
        if u.root != RootType::Table || u.kind != ResourceType::Srv {
            continue;
        }
        let table_offset = u.table_offset_dwords / 8;
        if !slots.iter().any(|s| s.root_param == u.slot && s.table_offset == table_offset) {
            slots.push(OmmTableSlot {
                root_param: u.slot,
                table_offset,
                stride: u.stride,
            });
        }
    }
    let unknown_table = t.host.slot_views.iter().any(|&(_, entry)| entry == EVERY_ENTRY);
    let bindless = unknown_table
        || t.resource_heap
        || t.omm_meta.get().is_some_and(|m| m.resource_heap)
        || t.used.iter().any(|u| u.root == RootType::ResourceHeap)
        || !t.host.root_indexed_views.is_empty()
        || t.host.root_srvs.contains(&larp_shader::emit::SLOT_STRIDES);
    (slots, bindless)
}

fn compute_omm_hook_from_translated(
    stages: &[&Translated],
    inputs: &[Input],
    alpha_to_coverage: bool,
    allow_all: bool,
) -> Option<OmmHookBinding> {
    use larp_shader::{HwStage, ResourceType, RootType, emit};
    let ps_t = stages.iter().copied().find(|t| t.host.stage == HwStage::Ps)?;
    if !allow_all && !ps_t.kills && !alpha_to_coverage {
        return None;
    }
    let geom = stages
        .iter()
        .copied()
        .find(|t| t.host.stage == HwStage::Ms)
        .or_else(|| stages.iter().copied().find(|t| t.host.stage == HwStage::Vs));
    let is_mesh = geom.is_some_and(|t| t.host.stage == HwStage::Ms);
    let (ps_tables, ps_bindless) = collect_omm_stage_tables(ps_t);
    let ia_uv = inputs
        .iter()
        .filter(|i| !i.per_instance && (i.offset > 0 || i.slot > 0) && is_two_comp_uv(i.format))
        .find_map(|i| {
            omm_uv_format(i.format).map(|uv_format| OmmIaUv {
                uv_slot: i.slot,
                uv_offset: i.offset,
                uv_format,
            })
        })
        .or_else(|| {
            inputs
                .iter()
                .filter(|i| !i.per_instance && is_two_comp_uv(i.format))
                .find_map(|i| {
                    omm_uv_format(i.format).map(|uv_format| OmmIaUv {
                        uv_slot: i.slot,
                        uv_offset: i.offset,
                        uv_format,
                    })
                })
        })
        .or_else(|| {
            inputs
                .iter()
                .filter(|i| !i.per_instance && (i.offset > 0 || i.slot > 0))
                .find_map(|i| {
                    omm_uv_format(i.format).map(|uv_format| OmmIaUv {
                        uv_slot: i.slot,
                        uv_offset: i.offset,
                        uv_format,
                    })
                })
        });
    let (geom_tables, geom_root_srvs, geom_bindless) = if let Some(gt) = geom {
        let (tables, bindless) = collect_omm_stage_tables(gt);
        let is_ours = |slot: u8| {
            slot == emit::SLOT_STRIDES
                || slot == emit::SLOT_SHIFTS
                || slot == emit::SLOT_TABLES
                || slot == emit::SLOT_MEMORY
                || slot == emit::SLOT_FAULTS
        };
        let mut root_srvs: Vec<u8> = gt
            .host
            .root_srvs
            .iter()
            .copied()
            .filter(|&slot| !is_ours(slot))
            .collect();
        for u in &gt.used {
            if u.kind == ResourceType::Srv
                && u.root == RootType::Descriptor
                && !is_ours(u.slot)
                && !root_srvs.contains(&u.slot)
            {
                root_srvs.push(u.slot);
            }
        }
        (tables, root_srvs, bindless)
    } else {
        (Vec::new(), Vec::new(), false)
    };
    let geom_meta = geom.and_then(|gt| gt.omm_meta.get().and_then(|m| m.geom.clone()));
    let ps_meta = ps_t.omm_meta.get().and_then(|m| m.ps.clone());
    let is_ps_ours = |slot: u8| slot == emit::SLOT_STRIDES || slot == emit::SLOT_MEMORY;
    let mut ps_root_srvs: Vec<u8> = ps_t
        .host
        .root_srvs
        .iter()
        .copied()
        .filter(|&slot| !is_ps_ours(slot))
        .collect();
    for u in &ps_t.used {
        if u.kind == ResourceType::Srv
            && u.root == RootType::Descriptor
            && !is_ps_ours(u.slot)
            && !ps_root_srvs.contains(&u.slot)
        {
            ps_root_srvs.push(u.slot);
        }
    }
    let has_ps_source = !ps_tables.is_empty()
        || ps_bindless
        || !ps_root_srvs.is_empty()
        || !ps_t.host.root_indexed_views.is_empty()
        || ps_meta.as_ref().is_some_and(|m| {
            !m.kill_table_textures.is_empty()
                || !m.heap_slot_sources.is_empty()
                || !m.kill_srv_tables.is_empty()
        })
        || ps_t.kills
        || alpha_to_coverage;
    let has_geom_source = ia_uv.is_some()
        || !geom_tables.is_empty()
        || !geom_root_srvs.is_empty()
        || geom_bindless
        || geom_meta.as_ref().is_some_and(|m| {
            !m.stream_headers.is_empty() || !m.skinned_positions.is_empty()
        })
        || !inputs.is_empty();
    if !has_ps_source || !has_geom_source {
        return None;
    }
    Some(OmmHookBinding {
        is_mesh,
        ia_uv,
        ps_tables,
        ps_bindless,
        geom_tables,
        geom_root_srvs,
        geom_bindless,
        geom_meta,
        ps_meta,
    })
}

fn compute_omm_hook(stages: &[Stage], inputs: &[Input], alpha_to_coverage: bool) -> Option<OmmHookBinding> {
    static ALL: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let allow_all = *ALL.get_or_init(|| {
        std::env::var_os("LARP_RT_OMM_ALL").is_some_and(|v| v == "1")
    });
    let translated: Vec<&Translated> = stages.iter().map(Stage::translated).collect();
    let ps_active = translated
        .iter()
        .find(|t| t.host.stage == larp_shader::HwStage::Ps)
        .is_some_and(|ps| ps.kills || alpha_to_coverage || allow_all);
    if ps_active {
        for s in stages {
            let _ = s.shader.omm_meta();
        }
    }
    compute_omm_hook_from_translated(&translated, inputs, alpha_to_coverage, allow_all)
}

/// How [`with_rect_fallback`] ended.
#[derive(Debug)]
enum Fallback<T> {
    /// Made, with the rectangle geometry stage if the `bool`.
    Made(T, bool),
    /// Its blob is on disk: not made now (`super::blobs::unless_on_disk`),
    /// and not refused.
    PassedOver,
    /// The host refused it.
    Refused(windows::core::Error),
}

/// A graphics pipeline by `make(with_gs)`: with the rectangle geometry
/// stage if `gs`, once more without it (after `retrying`) if the host
/// refused that. A creation `passed_over` says was passed over, the first
/// or the one without the geometry stage, is neither tried again nor
/// refused.
fn with_rect_fallback<T>(
    gs: bool,
    mut make: impl FnMut(bool) -> windows::core::Result<T>,
    passed_over: impl Fn() -> bool,
    retrying: impl FnOnce(),
) -> Fallback<T> {
    let made = make(gs);
    if made.is_err() && passed_over() {
        return Fallback::PassedOver;
    }
    let (made, gs) = match made {
        Err(_) if gs => {
            retrying();
            (make(false), false)
        }
        made => (made, gs),
    };
    match made {
        Ok(pso) => Fallback::Made(pso, gs),
        Err(_) if passed_over() => Fallback::PassedOver,
        Err(e) => Fallback::Refused(e),
    }
}

/// Logs a pipeline that gets no host pipeline, once per reason.
fn refuse(reason: &'static str, shaders: &[Arc<Shader>]) -> Option<HostPipeline> {
    static SEEN: std::sync::Mutex<Vec<&str>> = std::sync::Mutex::new(Vec::new());
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if !seen.contains(&reason) {
        seen.push(reason);
        tracing::warn!(?shaders, "host pipeline: none for this pipeline, {reason}");
    }
    None
}

impl HostPipeline {
    /// A host pipeline for vertex and pixel shaders with the graphics
    /// state `g`, or for one compute shader. With `quad`, the quad mask
    /// variant of the graphics one (`super::quad_pipeline`).
    pub(crate) fn new(shaders: &[Arc<Shader>], g: Option<&GraphicsState>, quad: bool) -> Option<HostPipeline> {
        let _zone = larp_tracy::zone!("host pipeline", "{shaders:?}");
        // For the report when the host device is removed: what this thread
        // has on disk from here on.
        super::blobs::label(format!("{shaders:?}"));
        let find = |stage| shaders.iter().find(|s| s.stage == stage);
        let compute = match shaders {
            [cs] if cs.stage == "compute" => Some(cs),
            _ => None,
        };
        if compute.is_none()
            && shaders
                .iter()
                .any(|s| !matches!(s.stage, "vertex" | "pixel" | "mesh"))
        {
            return refuse(
                "only vertex, mesh, pixel and compute stages are translated",
                shaders,
            );
        }
        let mesh = find("mesh");
        if quad && compute.is_some() {
            return refuse("a quad mask variant of a compute pipeline", shaders);
        }
        // The variant's pixel stage where the pipeline has none.
        let quad_stage = match (quad, find("pixel"), mesh.or(find("vertex"))) {
            (true, None, Some(first)) => Some(super::quad_mask_stage(first)?),
            _ => None,
        };
        // Each stage, and whether it runs its program's quad mask variant.
        let stages = if let Some(cs) = compute {
            vec![(cs, D3D12_SHADER_VISIBILITY_ALL, false)]
        } else {
            let first = match (mesh, find("vertex")) {
                (Some(ms), _) => (ms, D3D12_SHADER_VISIBILITY_MESH, false),
                (None, Some(vs)) => (vs, D3D12_SHADER_VISIBILITY_VERTEX, false),
                (None, None) => return refuse("no vertex or mesh shader", shaders),
            };
            let mut stages = vec![first];
            stages.extend(find("pixel").map(|ps| (ps, D3D12_SHADER_VISIBILITY_PIXEL, quad)));
            stages.extend(quad_stage.as_ref().map(|ps| (ps, D3D12_SHADER_VISIBILITY_PIXEL, false)));
            stages
        };
        if mesh.is_some() && !host()?.mesh_shaders() {
            return refuse("the host GPU has no mesh shaders (or no shader model 6.6)", shaders);
        }
        for &(s, _, quad) in &stages {
            translation(s, quad, false)?;
        }
        let host = host()?;

        let (params, _ranges, bound) = bindings(&stages)?;
        // The translation each stage runs.
        let picked: Vec<&Translated> = stages
            .iter()
            .zip(&bound)
            .map(|(&(s, _, quad), b)| translation(s, quad, b.lists))
            .collect::<Option<_>>()?;
        let mut samplers = Vec::new();
        // Where the driver keeps the static samplers (`super::samplers`).
        let mut places = Vec::new();
        for (translated, &(_, visibility, _)) in picked.iter().zip(&stages) {
            let t = &translated.host;
            places.extend(super::samplers::places(&host.device, &t.static_samplers));
            for (n, s) in t.static_samplers.iter().enumerate() {
                samplers.push(D3D12_STATIC_SAMPLER_DESC {
                    Filter: D3D12_FILTER(s.filter as i32),
                    AddressU: D3D12_TEXTURE_ADDRESS_MODE(s.address[0] as i32),
                    AddressV: D3D12_TEXTURE_ADDRESS_MODE(s.address[1] as i32),
                    AddressW: D3D12_TEXTURE_ADDRESS_MODE(s.address[2] as i32),
                    MipLODBias: s.mip_lod_bias,
                    MaxAnisotropy: s.max_anisotropy,
                    ComparisonFunc: D3D12_COMPARISON_FUNC(s.comparison as i32),
                    BorderColor: D3D12_STATIC_BORDER_COLOR(s.border as i32),
                    MinLOD: s.min_lod,
                    MaxLOD: s.max_lod,
                    ShaderRegister: n as u32,
                    RegisterSpace: SAMPLER_SPACE,
                    ShaderVisibility: visibility,
                });
            }
        }
        // (Each stage keeps its root SRVs of table constant views within its share,
        // `larp_shader::emit::DirectConstant`; past 64 `bindings` read them through the lists,
        // so only stages that passed 64 before they had them still pass.)
        let dwords = root_dwords(&params);
        if dwords > 64 {
            let direct = bound.iter().map(|s| s.plan.direct.len()).sum::<usize>();
            tracing::warn!(dwords, direct, ?shaders, "host root signature: refused, its stages' bindings pass 64 dwords");
            return None;
        }
        let (root, serialized_root) = match root_signature(host, &params, &samplers, compute.is_some()) {
            Ok(root) => root,
            Err(e) => {
                tracing::warn!(error = %e, ?shaders, "host root signature: refused");
                return None;
            }
        };
        // Only names the cached blobs from here on.
        let root_blob = if places.is_empty() {
            std::borrow::Cow::Borrowed(serialized_root.as_ref())
        } else {
            let mut key = Vec::with_capacity(serialized_root.len() + places.len());
            key.extend_from_slice(&serialized_root);
            key.extend_from_slice(&places);
            std::borrow::Cow::Owned(key)
        };
        let linked = if let Some(mesh) = mesh
            && picked.iter().all(|stage| !stage.replaced)
            // Asked first with no console bytes: linking reads them only for a mesh
            // program whose outputs pass the limit, which most do not (it answers
            // `Ok(None)` from the translation alone), and theirs may have been let go.
            && !matches!(larp_shader::emit::link_mesh_pipeline((&[], &picked[0].host), None, quad), Ok(None))
        {
            // Every pipeline of such a mesh program reads them again: kept from here on.
            let pixel = find("pixel").and_then(|ps| picked.get(1).map(|t| (ps.original_kept(), &t.host)));
            let sources = mesh.original_kept().zip(match &pixel {
                Some((bytes, host)) => bytes.as_deref().map(|bytes| Some((bytes, *host))),
                None => Some(None),
            });
            match sources {
                Some((mesh, pixel)) => match larp_shader::emit::link_mesh_pipeline((&mesh, &picked[0].host), pixel, quad) {
                    Ok(stages) => stages,
                    Err(error) => {
                        tracing::warn!(%error, ?shaders, "mesh output linking failed; using original stages");
                        None
                    }
                },
                // (`Shader::original` has said which stage's bytes cannot be had.)
                None => {
                    tracing::warn!(?shaders, "mesh output linking failed; using original stages");
                    None
                }
            }
        } else { None };
        let linked = match linked {
            None if trim_outputs()
                && !quad
                && picked.iter().all(|stage| !stage.replaced)
                // (The rectangle stage passes on every output of the first.)
                && g.is_some_and(|g| g.topology.0 != RECTANGLES) =>
            {
                without_unread(&stages, &picked, &bound)
            }
            linked => linked,
        };
        // Each stage's host code, held here until this pipeline is made: a compute
        // program's is let go once its pipeline exists, and comes back from the pack
        // for another (`Translated::code`). Every pointer handed to the host below
        // points into these, a linked stage or a rectangle stage.
        let Some(codes) = picked.iter().map(|t| t.code()).collect::<Option<Vec<_>>>() else {
            return refuse("a stage's host code was let go and the pack does not give it back", shaders);
        };
        let dxil = |index: usize| {
            match (&linked, index) {
                (Some((mesh, _)), 0) => mesh.as_slice(),
                (Some((_, Some(pixel))), 1) => pixel.as_slice(),
                _ => codes.get(index).map_or(&[][..], |code| &**code),
            }
        };
        let code = |index: usize| {
            let bytes = dxil(index);
            if bytes.is_empty() { D3D12_SHADER_BYTECODE::default() } else {
                D3D12_SHADER_BYTECODE { pShaderBytecode: bytes.as_ptr().cast(), BytecodeLength: bytes.len() }
            }
        };
        if compute.is_some() {
            let wants_omm = crate::rt_hw::omm_pipelines()
                && (bound[0].plan.structures || bound[0].heap_structures);
            let make_pso = |flags: D3D12_PIPELINE_STATE_FLAGS, tag: &str| {
                let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    // SAFETY: a borrowed pointer the description never releases.
                    pRootSignature: unsafe { std::mem::transmute_copy(&root) },
                    CS: code(0),
                    Flags: flags,
                    ..Default::default()
                };
                let name = super::blobs::name("compute", &root_blob, &[code_slice(&code(0))], tag);
                // Before the host compiles it: a crash in the driver's compiler
                // leaves this line without the "made" line after it.
                tracing::trace!(?shaders, "host pipeline: creating");
                super::blobs::pipeline_with_library(
                    &name,
                    "compute",
                    super::blobs::LibraryLoad::Compute(&host.device, &desc),
                    // SAFETY: the description points at live data; the cached
                    // blob outlives the call.
                    |cached| unsafe {
                        host.device.CreateComputePipelineState(&*with_cached(&desc, cached, |d, c| d.CachedPSO = c))
                    },
                )
            };
            let omm_flag = D3D12_PIPELINE_STATE_FLAGS(
                larp_shader::emit::omm::d3d12::PIPELINE_FLAG_RAYQUERY_ALLOW_OMM_PRE_SM69,
            );
            let mut made = if wants_omm {
                make_pso(omm_flag, "omm")
            } else {
                make_pso(D3D12_PIPELINE_STATE_FLAG_NONE, "")
            };
            if wants_omm
                && let Err(ref e) = made
                && e.code() == windows::Win32::Foundation::E_INVALIDARG
            {
                static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
                if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                    tracing::warn!(
                        error = %e,
                        "D3D12 refused RAYQUERY_ALLOW_OMM_PRE_SM69 (0x80) — Agility SDK 1.620 D3D12Core.dll missing or older; retrying compute pipelines without OMM flag"
                    );
                }
                made = make_pso(D3D12_PIPELINE_STATE_FLAG_NONE, "");
            }
            let pso = match made {
                Ok(pso) => pso,
                Err(_) if super::blobs::passed_over() => return None,
                Err(e) => {
                    tracing::warn!(error = %e, ?shaders, "host pipeline: refused");
                    host.log_messages();
                    return None;
                }
            };
            tracing::trace!(?shaders, "host pipeline: made");
            crate::host::name(&pso, || format!("{shaders:?}"));
            return Some(HostPipeline {
                compute: true,
                mesh: false,
                pso,
                root,
                stages: bound,
                name: format!("{shaders:?}").into(),
                blob_name: None,
                slots: 0,
                inputs: Vec::new().into(),
                input_ranges: [(0, 0); 32],
                rects: false,
                state: String::new(),
                samples: 1,
                sample_mask: u32::MAX,
                quad_stage: false,
                card_name: std::sync::OnceLock::new(),
                omm_hook: None,
                omm_tries: std::sync::atomic::AtomicU32::new(0),
                omm_regs: std::sync::atomic::AtomicU32::new(0),
                omm_giveup_frame: std::sync::atomic::AtomicU32::new(0),
            });
        }
        let Some(g) = g else {
            return refuse("graphics state not kept (plain description)", shaders);
        };
        let depth_bounds = if g.depth_bounds {
            if host.depth_bounds() {
                true
            } else {
                static SEEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                if SEEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 4 {
                    tracing::warn!(
                        "depth bounds test: a pipeline enables it and the host GPU does not support it, its draws pass \
                         at every depth"
                    );
                }
                false
            }
        } else {
            false
        };
        // The variant's sample mask: all enabled, the quad mask in its place.
        let sample_mask = if quad { u32::MAX } else { g.sample_mask };
        let state = if quad { format!("{} quad mask", g.describe()) } else { g.describe() };
        let wants_omm_gfx = crate::rt_hw::omm_pipelines()
            && bound.iter().any(|s| s.plan.structures || s.heap_structures);
        let omm_flag = D3D12_PIPELINE_STATE_FLAGS(
            larp_shader::emit::omm::d3d12::PIPELINE_FLAG_RAYQUERY_ALLOW_OMM_PRE_SM69,
        );
        let state_with_omm = |omm: bool| {
            if !omm {
                state.clone()
            } else if state.is_empty() {
                "omm".to_owned()
            } else {
                format!("{state} omm")
            }
        };
        if mesh.is_some() {
            // "triangles": the stream names its topology (`mesh_pipeline`).
            let name = super::blobs::name(
                "mesh triangles",
                &root_blob,
                &[code_slice(&code(0)), code_slice(&code(1))],
                &state_with_omm(wants_omm_gfx),
            );
            // Its blob is on disk: skip before building the D3D12 mesh PSO stream
            // (`super::blobs::unless_on_disk`).
            if super::blobs::skip_if_on_disk(&name) {
                return None;
            }
            // Before the host compiles it: a crash in the driver's compiler
            // leaves this line without the "made" line after it.
            tracing::trace!(?shaders, "host pipeline: creating");
            let initial_flags = if wants_omm_gfx { omm_flag } else { D3D12_PIPELINE_STATE_FLAG_NONE };
            let mut blob_name = name.clone();
            let mut made = mesh_pipeline(&host.device, &root, code(0), code(1), g, sample_mask, depth_bounds, initial_flags, &name);
            if wants_omm_gfx
                && let Err(ref e) = made
                && e.code() == windows::Win32::Foundation::E_INVALIDARG
            {
                warn_omm_flag_unsupported(e);
                let plain_name = super::blobs::name(
                    "mesh triangles",
                    &root_blob,
                    &[code_slice(&code(0)), code_slice(&code(1))],
                    &state,
                );
                made = mesh_pipeline(
                    &host.device,
                    &root,
                    code(0),
                    code(1),
                    g,
                    sample_mask,
                    depth_bounds,
                    D3D12_PIPELINE_STATE_FLAG_NONE,
                    &plain_name,
                );
                blob_name = plain_name;
            }
            let pso = match made {
                Ok(pso) => pso,
                // Its blob is on disk: not made now (`super::blobs::unless_on_disk`).
                Err(_) if super::blobs::passed_over() => return None,
                Err(e) => {
                    tracing::warn!(error = %e, ?shaders, "host mesh pipeline: refused");
                    host.log_messages();
                    return None;
                }
            };
            tracing::trace!(?shaders, "host mesh pipeline: made");
            crate::host::name(&pso, || format!("{shaders:?}"));
            let omm_hook = compute_omm_hook(&bound, &[], g.blend.AlphaToCoverageEnable.as_bool());
            return Some(HostPipeline {
                compute: false,
                mesh: true,
                pso,
                root,
                stages: bound,
                name: format!("{shaders:?}").into(),
                blob_name: Some(blob_name),
                slots: 0,
                inputs: Vec::new().into(),
                input_ranges: [(0, 0); 32],
                rects: false,
                state: String::new(),
                samples: g.samples.Count.max(1),
                sample_mask,
                quad_stage: quad_stage.is_some(),
                card_name: std::sync::OnceLock::new(),
                omm_hook,
                omm_tries: std::sync::atomic::AtomicU32::new(0),
                omm_regs: std::sync::atomic::AtomicU32::new(0),
                omm_giveup_frame: std::sync::atomic::AtomicU32::new(0),
            });
        }

        // A pipeline the title makes for rectangles gets a geometry stage
        // that completes each one from the three vertices the vertex
        // shader made. Without it (refused here or by the host) the draws
        // fall back on what `draw` does for rectangles.
        let mut rect_gs: Option<Arc<[u8]>> = None;
        if g.topology.0 == RECTANGLES {
            let vs_t = picked[0];
            let ps_t = picked.get(1).copied();
            let replaced = vs_t.replaced || ps_t.is_some_and(|t| t.replaced);
            let cacheable = !replaced && !bound.iter().any(|b| b.lists);
            let cache_key = (stages[0].0.full_hash, stages.get(1).map(|(s, _, _)| s.full_hash), quad);
            if cacheable
                && let Some(cached) = rect_gs_cache()
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&cache_key)
                    .cloned()
            {
                rect_gs = Some(cached);
            } else {
                match larp_shader::emit::rect_list_gs(
                    &codes[0],
                    codes.get(1).map(|code| &**code),
                ) {
                    Ok(gs) => {
                        let gs: Arc<[u8]> = Arc::from(gs);
                        if cacheable {
                            rect_gs_cache()
                                .write()
                                .unwrap_or_else(|e| e.into_inner())
                                .insert(cache_key, gs.clone());
                        }
                        rect_gs = Some(gs);
                    }
                    Err(e) => tracing::warn!(error = %e, ?shaders, "rectangle geometry stage: not made, the draws fall back"),
                }
            }
        }
        // A pipeline with the geometry stage has a name of its own on
        // disk; the others keep theirs.
        let name = |gs: Option<&Arc<[u8]>>, omm: bool| {
            let s = state_with_omm(omm);
            match gs {
                Some(gs) => super::blobs::name(
                    "graphics rectangles",
                    &root_blob,
                    &[code_slice(&code(0)), code_slice(&code(1)), &gs[..]],
                    &s,
                ),
                None => super::blobs::name(
                    "graphics",
                    &root_blob,
                    &[code_slice(&code(0)), code_slice(&code(1))],
                    &s,
                ),
            }
        };
        let primary_name = name(rect_gs.as_ref(), wants_omm_gfx);
        let fallback_name = rect_gs.as_ref().map(|_| name(None, wants_omm_gfx));
        // Skip before building the graphics PSO description only when every
        // variant this pipeline can need is on disk (for rectangle pipelines,
        // both the GS variant and its non-GS fallback; mixed states fall
        // through to `with_rect_fallback` and per-variant checks in `blobs::pipeline`).
        let early_skip = match fallback_name.as_deref() {
            Some(fallback) => super::blobs::skip_if_all_on_disk(&[&primary_name, fallback]),
            None => super::blobs::skip_if_on_disk(&primary_name),
        };
        if early_skip {
            return None;
        }
        let mut desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
            // SAFETY: a borrowed pointer the description never releases.
            pRootSignature: unsafe { std::mem::transmute_copy(&root) },
            VS: code(0),
            PS: code(1),
            GS: rect_gs.as_ref().map_or(D3D12_SHADER_BYTECODE::default(), |gs| {
                D3D12_SHADER_BYTECODE {
                    pShaderBytecode: gs.as_ptr().cast(),
                    BytecodeLength: gs.len(),
                }
            }),
            BlendState: host_blend(&g.blend, &g.targets),
            SampleMask: sample_mask,
            RasterizerState: g.host_rasterizer(),
            DepthStencilState: g.depth,
            InputLayout: D3D12_INPUT_LAYOUT_DESC {
                pInputElementDescs: g.inputs.as_ptr(),
                NumElements: g.inputs.len() as u32,
            },
            IBStripCutValue: g.strip_cut,
            // The console's rectangle and quad types draw as triangles on
            // the host (see `draw`).
            PrimitiveTopologyType: match g.topology.0 {
                RECTANGLES | QUADS => D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
                _ => g.topology,
            },
            NumRenderTargets: g.targets.NumRenderTargets,
            RTVFormats: g.targets.RTFormats,
            DSVFormat: g.depth_format,
            SampleDesc: g.samples,
            ..Default::default()
        };
        let make = |desc: &mut D3D12_GRAPHICS_PIPELINE_STATE_DESC, gs_slice: Option<&Arc<[u8]>>| {
            let make_with_flags = |desc: &mut D3D12_GRAPHICS_PIPELINE_STATE_DESC, flags: D3D12_PIPELINE_STATE_FLAGS, n: &str| {
                desc.Flags = flags;
                if depth_bounds {
                    return graphics_depth_bounds_pipeline(&host.device, &root, desc, g.depth1(), n);
                }
                super::blobs::pipeline_with_library(
                    n,
                    "graphics",
                    super::blobs::LibraryLoad::Graphics(&host.device, desc),
                    // SAFETY: the description points at live data; the cached
                    // blob outlives the call.
                    |cached| unsafe {
                        host.device.CreateGraphicsPipelineState(&*with_cached(desc, cached, |d, c| d.CachedPSO = c))
                    },
                )
            };
            let initial_flags = if wants_omm_gfx { omm_flag } else { D3D12_PIPELINE_STATE_FLAG_NONE };
            let n = if gs_slice.is_some() {
                primary_name.as_str()
            } else {
                fallback_name.as_deref().unwrap_or(&primary_name)
            };
            let res = make_with_flags(desc, initial_flags, n);
            if wants_omm_gfx
                && let Err(ref e) = res
                && e.code() == windows::Win32::Foundation::E_INVALIDARG
            {
                warn_omm_flag_unsupported(e);
                let plain_name = name(gs_slice, false);
                return make_with_flags(desc, D3D12_PIPELINE_STATE_FLAG_NONE, &plain_name)
                    .map(|pso| (pso, plain_name));
            }
            res.map(|pso| (pso, n.to_owned()))
        };
        // Before the host compiles it: a crash in the driver's compiler
        // leaves this line without the "made" line after it.
        tracing::trace!(?shaders, "host pipeline: creating");
        let made = with_rect_fallback(
            rect_gs.is_some(),
            |with_gs| {
                if !with_gs {
                    desc.GS = D3D12_SHADER_BYTECODE::default();
                }
                make(&mut desc, rect_gs.as_ref().filter(|_| with_gs))
            },
            super::blobs::passed_over,
            || {
                tracing::warn!(?shaders, "host pipeline: refused with the rectangle geometry stage, made again without it");
                host.log_messages();
            },
        );
        let (pso, blob_name) = match made {
            Fallback::Made((pso, blob_name), with_gs) => {
                if !with_gs {
                    rect_gs = None;
                }
                (pso, blob_name)
            }
            // Its blob is on disk: not made now (`super::blobs::unless_on_disk`).
            Fallback::PassedOver => return None,
            Fallback::Refused(e) => {
                tracing::warn!(error = %e, ?shaders, "host pipeline: refused");
                host.log_messages();
                return None;
            }
        };
        tracing::trace!(?shaders, "host pipeline: made");
        crate::host::name(&pso, || format!("{shaders:?}"));
        tracing::trace!(
            ?shaders,
            depth = ?g.depth,
            depth_bounds,
            dsv = g.depth_format.0,
            targets = ?&g.targets.RTFormats[..g.targets.NumRenderTargets.min(8) as usize],
            blend = ?g.blend.RenderTarget[0],
            cull = g.rasterizer.CullMode.0,
            "host pipeline: graphics state"
        );
        let (inputs, input_ranges) = input_layout(g.elements());
        let omm_hook = compute_omm_hook(&bound, &inputs, g.blend.AlphaToCoverageEnable.as_bool());
        Some(HostPipeline {
            compute: false,
            mesh: false,
            pso,
            root,
            stages: bound,
            name: format!("{shaders:?}").into(),
            blob_name: Some(blob_name),
            slots: g.slots(),
            inputs,
            input_ranges,
            rects: rect_gs.is_some(),
            samples: g.samples.Count.max(1),
            sample_mask,
            quad_stage: quad_stage.is_some(),
            card_name: std::sync::OnceLock::new(),
            omm_hook,
            omm_tries: std::sync::atomic::AtomicU32::new(0),
            omm_regs: std::sync::atomic::AtomicU32::new(0),
            omm_giveup_frame: std::sync::atomic::AtomicU32::new(0),
            state: {
                let (d, r, b) = (&g.depth, &g.rasterizer, &g.blend.RenderTarget[0]);
                let face = |f: &D3D12_DEPTH_STENCILOP_DESC| {
                    format!(
                        "fail {} depth-fail {} pass {} func {}",
                        f.StencilFailOp.0, f.StencilDepthFailOp.0, f.StencilPassOp.0, f.StencilFunc.0
                    )
                };
                let bounds = if depth_bounds { " bounds true" } else { "" };
                format!(
                    "depth {} write {} func {}{bounds}; stencil {} read {:#x} write {:#x} front [{}] back [{}]; cull {} front-ccw {}; blend {} src {} dst {} op {} mask {:#x}",
                    d.DepthEnable.as_bool(),
                    d.DepthWriteMask.0,
                    d.DepthFunc.0,
                    d.StencilEnable.as_bool(),
                    d.StencilReadMask,
                    d.StencilWriteMask,
                    face(&d.FrontFace),
                    face(&d.BackFace),
                    r.CullMode.0,
                    r.FrontCounterClockwise.as_bool(),
                    b.BlendEnable.as_bool(),
                    b.SrcBlend.0,
                    b.DestBlend.0,
                    b.BlendOp.0,
                    b.RenderTargetWriteMask
                )
            },
        })
    }
}

/// The host's cached pipeline in `cached` (none: an empty one), as a
/// description or a stream gives it at creation (`pipeline::blobs`).
fn cached_pso(cached: Option<&[u8]>) -> D3D12_CACHED_PIPELINE_STATE {
    cached.map_or(D3D12_CACHED_PIPELINE_STATE::default(), |bytes| D3D12_CACHED_PIPELINE_STATE {
        pCachedBlob: bytes.as_ptr().cast(),
        CachedBlobSizeInBytes: bytes.len(),
    })
}

/// A copy of `desc` with `cached` set in it by `set` (`pipeline::blobs`).
/// Bit for bit, and never dropped: the description's root signature is a
/// borrowed pointer that neither copy releases.
fn with_cached<D>(
    desc: &D,
    cached: Option<&[u8]>,
    set: impl FnOnce(&mut D, D3D12_CACHED_PIPELINE_STATE),
) -> std::mem::ManuallyDrop<D> {
    // SAFETY: a plain description; the copy is never dropped (above).
    let mut copy = std::mem::ManuallyDrop::new(unsafe { std::ptr::read(desc) });
    set(&mut copy, cached_pso(cached));
    copy
}

fn warn_omm_flag_unsupported(e: &windows::core::Error) {
    static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        tracing::warn!(
            error = %e,
            "D3D12 refused RAYQUERY_ALLOW_OMM_PRE_SM69 (0x80) — Agility SDK 1.620 D3D12Core.dll missing or older; retrying graphics/mesh pipelines without OMM flag"
        );
    }
}

/// Appends a `FLAGS` subobject to a pipeline-state stream when non-empty.
fn stream_pipeline_flagged<S>(
    device: &ID3D12Device,
    stream: &mut S,
    flags: D3D12_PIPELINE_STATE_FLAGS,
    name: &str,
    kind: &str,
) -> windows::core::Result<ID3D12PipelineState> {
    if flags == D3D12_PIPELINE_STATE_FLAG_NONE {
        return stream_pipeline(device, stream, name, kind);
    }
    #[repr(C)]
    struct WithFlags<S> {
        base: std::mem::ManuallyDrop<S>,
        flags: Sub<D3D12_PIPELINE_STATE_FLAGS>,
    }
    let mut with = WithFlags {
        // SAFETY: `stream` holds plain subobjects with borrowed pointers, copied once for the call.
        base: std::mem::ManuallyDrop::new(unsafe { std::ptr::read(stream) }),
        flags: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_FLAGS, flags),
    };
    stream_pipeline(device, &mut with, name, kind)
}

/// A stream subobject: its type, then its description, pointer-aligned.
#[repr(C, align(8))]
struct Sub<T>(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE, T);

fn stream_pipeline<S>(
    device: &ID3D12Device,
    stream: &mut S,
    name: &str,
    kind: &str,
) -> windows::core::Result<ID3D12PipelineState> {
    use windows::core::Interface;
    /// The stream with a cached pipeline after its subobjects
    /// (`pipeline::blobs`).
    #[repr(C)]
    struct Cached<S> {
        stream: std::mem::ManuallyDrop<S>,
        cached: Sub<D3D12_CACHED_PIPELINE_STATE>,
    }
    let desc = D3D12_PIPELINE_STATE_STREAM_DESC {
        SizeInBytes: size_of::<S>(),
        pPipelineStateSubobjectStream: std::ptr::from_mut(stream).cast(),
    };
    let device_base = device;
    let cast;
    let device = match device2(device) {
        Some(device) => device,
        None => {
            cast = device.cast::<ID3D12Device2>()?;
            &cast
        }
    };
    super::blobs::pipeline_with_library(
        name,
        kind,
        super::blobs::LibraryLoad::Stream(device_base, desc),
        |cached| match cached {
            // SAFETY: the stream holds whole subobjects pointing at live data.
            None => unsafe { device.CreatePipelineState(&desc) },
            Some(_) => {
                let mut with = Cached {
                    // SAFETY: subobjects of plain data and borrowed
                    // pointers, copied bit for bit and never dropped.
                    stream: std::mem::ManuallyDrop::new(unsafe { std::ptr::read(&*stream) }),
                    cached: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_CACHED_PSO, cached_pso(cached)),
                };
                let desc = D3D12_PIPELINE_STATE_STREAM_DESC {
                    SizeInBytes: size_of::<Cached<S>>(),
                    pPipelineStateSubobjectStream: std::ptr::from_mut(&mut with).cast(),
                };
                // SAFETY: as above; the cached blob outlives the call.
                unsafe { device.CreatePipelineState(&desc) }
            }
        },
    )
}

/// The host device's `ID3D12Device2`, asked of it once rather than at each
/// stream pipeline (mesh pipelines and those with the depth bounds test).
/// Shared between threads: D3D12 devices are free-threaded (as `make`'s
/// `Pending` relies on), and the binding marks the interface `Send + Sync`.
struct Device2(ID3D12Device2);

/// The `ID3D12Device2` of `device` if it is the device the first stream
/// pipeline was made on and has one; `None` for any other (a test's second
/// device), whose caller asks it afresh. The kept interface holds a
/// reference on that device, so its address is never reused by another.
fn device2(device: &ID3D12Device) -> Option<&'static ID3D12Device2> {
    use windows::core::Interface;
    static DEVICE2: OnceLock<(usize, Option<Device2>)> = OnceLock::new();
    let raw = device.as_raw() as usize;
    let (saved, device2) = DEVICE2.get_or_init(|| (raw, device.cast::<ID3D12Device2>().ok().map(Device2)));
    if *saved == raw { device2.as_ref().map(|d| &d.0) } else { None }
}

/// A graphics pipeline enabling the depth bounds test: `D3D12_GRAPHICS_PIPELINE_STATE_DESC`
/// has no field for `DepthBoundsTestEnable`, so it is created and loaded as a
/// pipeline-state stream with `DEPTH_STENCIL1`.
fn graphics_depth_bounds_pipeline(
    device: &ID3D12Device,
    root: &ID3D12RootSignature,
    d: &D3D12_GRAPHICS_PIPELINE_STATE_DESC,
    depth: D3D12_DEPTH_STENCIL_DESC1,
    name: &str,
) -> windows::core::Result<ID3D12PipelineState> {
    use windows::core::Interface;
    #[repr(C)]
    struct Stream {
        root: Sub<*mut std::ffi::c_void>,
        vs: Sub<D3D12_SHADER_BYTECODE>,
        ps: Sub<D3D12_SHADER_BYTECODE>,
        blend: Sub<D3D12_BLEND_DESC>,
        mask: Sub<u32>,
        raster: Sub<D3D12_RASTERIZER_DESC>,
        depth: Sub<D3D12_DEPTH_STENCIL_DESC1>,
        input: Sub<D3D12_INPUT_LAYOUT_DESC>,
        strip_cut: Sub<D3D12_INDEX_BUFFER_STRIP_CUT_VALUE>,
        topology: Sub<D3D12_PRIMITIVE_TOPOLOGY_TYPE>,
        targets: Sub<D3D12_RT_FORMAT_ARRAY>,
        dsv: Sub<DXGI_FORMAT>,
        samples: Sub<DXGI_SAMPLE_DESC>,
    }
    #[repr(C)]
    struct StreamGs {
        base: Stream,
        gs: Sub<D3D12_SHADER_BYTECODE>,
    }
    let targets = D3D12_RT_FORMAT_ARRAY {
        RTFormats: d.RTVFormats,
        NumRenderTargets: d.NumRenderTargets,
    };
    let base = Stream {
        root: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE, root.as_raw()),
        vs: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_VS, d.VS),
        ps: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS, d.PS),
        blend: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_BLEND, d.BlendState),
        mask: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_MASK, d.SampleMask),
        raster: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER, d.RasterizerState),
        depth: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL1, depth),
        input: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_INPUT_LAYOUT, d.InputLayout),
        strip_cut: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_IB_STRIP_CUT_VALUE, d.IBStripCutValue),
        topology: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY, d.PrimitiveTopologyType),
        targets: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RENDER_TARGET_FORMATS, targets),
        dsv: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL_FORMAT, d.DSVFormat),
        samples: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_DESC, d.SampleDesc),
    };
    if d.GS.pShaderBytecode.is_null() {
        let mut stream = base;
        stream_pipeline_flagged(device, &mut stream, d.Flags, name, "graphics")
    } else {
        let mut stream = StreamGs {
            base,
            gs: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_GS, d.GS),
        };
        stream_pipeline_flagged(device, &mut stream, d.Flags, name, "graphics")
    }
}

/// A mesh pipeline from the title's graphics state: the pipeline-state
/// stream form (no input layout).
///
/// The stream names a triangle topology, which D3D12 does not need for a
/// mesh shader but the debug layer wants to agree with the shader (1323).
/// The translation makes triangle mesh shaders only (`mesh_prologue`
/// refuses others).
#[allow(clippy::too_many_arguments)]
fn mesh_pipeline(
    device: &ID3D12Device,
    root: &ID3D12RootSignature,
    ms: D3D12_SHADER_BYTECODE,
    ps: D3D12_SHADER_BYTECODE,
    g: &GraphicsState,
    sample_mask: u32,
    depth_bounds: bool,
    flags: D3D12_PIPELINE_STATE_FLAGS,
    name: &str,
) -> windows::core::Result<ID3D12PipelineState> {
    use windows::core::Interface;
    #[repr(C)]
    struct Stream<D> {
        root: Sub<*mut std::ffi::c_void>,
        ms: Sub<D3D12_SHADER_BYTECODE>,
        ps: Sub<D3D12_SHADER_BYTECODE>,
        blend: Sub<D3D12_BLEND_DESC>,
        mask: Sub<u32>,
        raster: Sub<D3D12_RASTERIZER_DESC>,
        depth: Sub<D>,
        targets: Sub<D3D12_RT_FORMAT_ARRAY>,
        dsv: Sub<DXGI_FORMAT>,
        samples: Sub<DXGI_SAMPLE_DESC>,
        topology: Sub<D3D12_PRIMITIVE_TOPOLOGY_TYPE>,
    }
    let build = |depth: Sub<_>| {
        let mut stream = Stream {
            root: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE, root.as_raw()),
            ms: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS, ms),
            ps: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS, ps),
            blend: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_BLEND, host_blend(&g.blend, &g.targets)),
            mask: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_MASK, sample_mask),
            raster: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER, g.host_rasterizer()),
            depth,
            targets: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RENDER_TARGET_FORMATS, g.targets),
            dsv: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL_FORMAT, g.depth_format),
            samples: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_DESC, g.samples),
            topology: Sub(
                D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY,
                D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
            ),
        };
        stream_pipeline_flagged(device, &mut stream, flags, name, "mesh")
    };
    if depth_bounds {
        let mut stream = Stream {
            root: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE, root.as_raw()),
            ms: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS, ms),
            ps: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS, ps),
            blend: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_BLEND, host_blend(&g.blend, &g.targets)),
            mask: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_MASK, sample_mask),
            raster: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER, g.host_rasterizer()),
            depth: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL1, g.depth1()),
            targets: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RENDER_TARGET_FORMATS, g.targets),
            dsv: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL_FORMAT, g.depth_format),
            samples: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_DESC, g.samples),
            topology: Sub(
                D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY,
                D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
            ),
        };
        stream_pipeline_flagged(device, &mut stream, flags, name, "mesh")
    } else {
        build(Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL, g.depth))
    }
}

type RectGsCache = std::sync::RwLock<std::collections::HashMap<([u8; 32], Option<[u8; 32]>, bool), Arc<[u8]>>>;

fn rect_gs_cache() -> &'static RectGsCache {
    static CACHE: std::sync::OnceLock<RectGsCache> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::RwLock::new(std::collections::HashMap::new()))
}

/// The rectangle-list geometry stages kept for the run, and their bytes: for
/// the minute's memory line, beside the translations they are made from.
pub(crate) fn rect_stages() -> [u64; 2] {
    let cache = rect_gs_cache().read().unwrap_or_else(|e| e.into_inner());
    [cache.len() as u64, cache.values().map(|gs| gs.len() as u64).sum()]
}

/// The bytes of shader code (none for an absent stage).
fn code_slice<'a>(code: &D3D12_SHADER_BYTECODE) -> &'a [u8] {
    if code.pShaderBytecode.is_null() {
        return &[];
    }
    // SAFETY: a stage's host code as `HostPipeline::new` holds it (`codes`, a linked
    // stage): alive until that call returns, which is as long as its callers use this.
    unsafe { std::slice::from_raw_parts(code.pShaderBytecode.cast::<u8>(), code.BytecodeLength) }
}

fn encode_root_signature_key(
    params: &[D3D12_ROOT_PARAMETER1],
    samplers: &[D3D12_STATIC_SAMPLER_DESC],
    compute: bool,
) -> Vec<u8> {
    let mut key = Vec::with_capacity(9 + params.len() * 20 + samplers.len() * 52);
    key.push(u8::from(compute));
    key.extend_from_slice(&(params.len() as u32).to_le_bytes());
    key.extend_from_slice(&(samplers.len() as u32).to_le_bytes());
    for p in params {
        key.extend_from_slice(&p.ParameterType.0.to_le_bytes());
        key.extend_from_slice(&p.ShaderVisibility.0.to_le_bytes());
        // SAFETY: `p.ParameterType` identifies which union arm is active and
        // `pDescriptorRanges` points at `NumDescriptorRanges` live entries.
        unsafe {
            match p.ParameterType {
                D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS => {
                    let c = p.Anonymous.Constants;
                    key.extend_from_slice(&c.ShaderRegister.to_le_bytes());
                    key.extend_from_slice(&c.RegisterSpace.to_le_bytes());
                    key.extend_from_slice(&c.Num32BitValues.to_le_bytes());
                }
                D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE => {
                    let t = p.Anonymous.DescriptorTable;
                    key.extend_from_slice(&t.NumDescriptorRanges.to_le_bytes());
                    let ranges = if t.NumDescriptorRanges == 0 || t.pDescriptorRanges.is_null() {
                        &[]
                    } else {
                        std::slice::from_raw_parts(t.pDescriptorRanges, t.NumDescriptorRanges as usize)
                    };
                    for r in ranges {
                        key.extend_from_slice(&r.RangeType.0.to_le_bytes());
                        key.extend_from_slice(&r.NumDescriptors.to_le_bytes());
                        key.extend_from_slice(&r.BaseShaderRegister.to_le_bytes());
                        key.extend_from_slice(&r.RegisterSpace.to_le_bytes());
                        key.extend_from_slice(&r.Flags.0.to_le_bytes());
                        key.extend_from_slice(&r.OffsetInDescriptorsFromTableStart.to_le_bytes());
                    }
                }
                _ => {
                    let d = p.Anonymous.Descriptor;
                    key.extend_from_slice(&d.ShaderRegister.to_le_bytes());
                    key.extend_from_slice(&d.RegisterSpace.to_le_bytes());
                    key.extend_from_slice(&d.Flags.0.to_le_bytes());
                }
            }
        }
    }
    for s in samplers {
        key.extend_from_slice(&s.Filter.0.to_le_bytes());
        key.extend_from_slice(&s.AddressU.0.to_le_bytes());
        key.extend_from_slice(&s.AddressV.0.to_le_bytes());
        key.extend_from_slice(&s.AddressW.0.to_le_bytes());
        key.extend_from_slice(&s.MipLODBias.to_bits().to_le_bytes());
        key.extend_from_slice(&s.MaxAnisotropy.to_le_bytes());
        key.extend_from_slice(&s.ComparisonFunc.0.to_le_bytes());
        key.extend_from_slice(&s.BorderColor.0.to_le_bytes());
        key.extend_from_slice(&s.MinLOD.to_bits().to_le_bytes());
        key.extend_from_slice(&s.MaxLOD.to_bits().to_le_bytes());
        key.extend_from_slice(&s.ShaderRegister.to_le_bytes());
        key.extend_from_slice(&s.RegisterSpace.to_le_bytes());
        key.extend_from_slice(&s.ShaderVisibility.0.to_le_bytes());
    }
    key
}

/// `LARP_TRIM_OUTPUTS` (off unless `1`/`on`): the first stage of a pipeline does not write the
/// attributes its pixel program does not read ([`without_unread`]). It changes the code a
/// pipeline is made of, and so its blob's name: not one of the warm manifest's runtime knobs, and
/// part of the warm keys' stamp (`super::library`).
pub(super) fn trim_outputs() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = larp_core::switch::word("LARP_TRIM_OUTPUTS", &["1", "on", "0", "off"])
            .is_some_and(|word| matches!(word, "1" | "on"));
        if on {
            tracing::info!("pipelines: attributes no pixel program reads are not written (LARP_TRIM_OUTPUTS)");
        }
        on
    })
}

/// Pipelines [`without_unread`] was asked for, those it made stages for, and its time in ns.
pub(crate) static TRIMMED: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];

/// The stages of a graphics pipeline without the attributes its pixel program does not read,
/// from the shader cache or translated once more for that set. None where every one is read, or
/// where a stage cannot be had so: the pipeline is then made of its programs' translations.
fn without_unread(
    stages: &[(&Arc<Shader>, D3D12_SHADER_VISIBILITY, bool)],
    picked: &[&Translated],
    bound: &[Stage],
) -> Option<larp_shader::emit::LinkedMeshStages> {
    use std::sync::atomic::Ordering::Relaxed;
    let began = std::time::Instant::now();
    let make = || -> Result<Option<larp_shader::emit::LinkedMeshStages>, String> {
        let (first, pixel) = (&picked[0].host, picked.get(1).map(|t| &t.host));
        let reads = larp_shader::emit::PixelReads::of(pixel).map_err(|e| e.to_string())?;
        if !reads.spares(first).map_err(|e| e.to_string())? {
            return Ok(None);
        }
        let stage = |index: usize| -> Result<Vec<u8>, String> {
            let container = stages[index].0.original().ok_or("its console bytes cannot be had")?;
            let linked = crate::shader_cache::host_shader_linked(&container, bound[index].lists, &reads)?;
            larp_shader::emit::same_bindings(linked, &picked[index].host).map_err(|e| e.to_string())
        };
        let first = stage(0)?;
        // (One that names an attribute without reading it would ask for an output now gone.)
        let pixel = match pixel {
            Some(pixel) if reads.spares(pixel).map_err(|e| e.to_string())? => Some(stage(1)?),
            _ => None,
        };
        Ok(Some((first, pixel)))
    };
    let made = make().unwrap_or_else(|error| {
        tracing::warn!(%error, shaders = ?stages.iter().map(|s| s.0).collect::<Vec<_>>(), "unread attributes: the pipeline keeps them");
        None
    });
    TRIMMED[0].fetch_add(1, Relaxed);
    TRIMMED[1].fetch_add(u64::from(made.is_some()), Relaxed);
    TRIMMED[2].fetch_add(u64::try_from(began.elapsed().as_nanos()).unwrap_or(u64::MAX), Relaxed);
    made
}

/// A stage's translation: its program's quad mask variant, the one that reads
/// every table constant view through the lists, or its own.
fn translation(s: &Shader, quad: bool, lists: bool) -> Option<&Translated> {
    if quad {
        s.quad_translated()
    } else if lists {
        s.lists_translated()
    } else {
        s.translated()
    }
}

/// The root parameters of `stages`' bindings, the ranges their tables point at
/// (alive until the root signature is made) and the stages bound. Past 64 dwords
/// the stages with root SRVs of table constant views read those through the
/// lists instead, as before they had them: a pipeline that fit then still fits.
fn bindings(
    stages: &[(&Arc<Shader>, D3D12_SHADER_VISIBILITY, bool)],
) -> Option<(Vec<D3D12_ROOT_PARAMETER1>, Vec<Box<D3D12_DESCRIPTOR_RANGE1>>, Vec<Stage>)> {
    let made = bindings_as(stages, &vec![false; stages.len()])?;
    let promoted: Vec<bool> = made.2.iter().map(|s| !s.plan.direct.is_empty()).collect();
    if root_dwords(&made.0) <= 64 || !promoted.contains(&true) {
        return Some(made);
    }
    bindings_as(stages, &promoted).or(Some(made))
}

/// [`bindings`] with the stages `lists` names reading through the lists.
fn bindings_as(
    stages: &[(&Arc<Shader>, D3D12_SHADER_VISIBILITY, bool)],
    lists: &[bool],
) -> Option<(Vec<D3D12_ROOT_PARAMETER1>, Vec<Box<D3D12_DESCRIPTOR_RANGE1>>, Vec<Stage>)> {
    // The root signature the translated shaders' bindings define.
    let mut params: Vec<D3D12_ROOT_PARAMETER1> = Vec::new();
    let mut ranges: Vec<Box<D3D12_DESCRIPTOR_RANGE1>> = Vec::new();
    let mut bound = Vec::new();
    for (&(shader, visibility, quad), &lists) in stages.iter().zip(lists) {
        let translated = translation(shader, quad, lists)?;
        let t = &translated.host;
        let mut stage = Stage {
            shader: shader.clone(),
            user_data: None,
            root_cbvs: Vec::new(),
            root_srvs: Vec::new(),
            root_uavs: Vec::new(),
            walks_listed: !t.root_srvs.iter().any(|&s| larp_shader::emit::sites::is_rtas_slot(s))
                && u64::from_str_radix(&shader.hash, 16).is_ok_and(larp_shader::emit::sites::listed),
            heap_structures: crate::shader_replace::heap_structures(&shader.hash),
            quad,
            lists,
            plan: translated.plan(),
        };
        let dwords = t.user_data_dwords();
        if dwords > 0 {
            stage.user_data = Some((params.len() as u32, dwords));
            params.push(D3D12_ROOT_PARAMETER1 {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                Anonymous: D3D12_ROOT_PARAMETER1_0 {
                    Constants: D3D12_ROOT_CONSTANTS {
                        ShaderRegister: 0,
                        RegisterSpace: USER_DATA_SPACE,
                        Num32BitValues: dwords,
                    },
                },
                ShaderVisibility: visibility,
            });
        }
        for (slots, kind, out) in [
            (
                &t.root_cbvs,
                D3D12_ROOT_PARAMETER_TYPE_CBV,
                &mut stage.root_cbvs,
            ),
            (
                &t.root_srvs,
                D3D12_ROOT_PARAMETER_TYPE_SRV,
                &mut stage.root_srvs,
            ),
            (
                &t.root_uavs,
                D3D12_ROOT_PARAMETER_TYPE_UAV,
                &mut stage.root_uavs,
            ),
        ] {
            for &slot in slots {
                let uav = kind == D3D12_ROOT_PARAMETER_TYPE_UAV;
                // A one-view table: the title's root UAVs, a view of
                // the buffer's host copy whose size bounds the shader's
                // writes, and our table lists (`SLOT_TABLES`), which the
                // view of the scratch chunk bounds. Everything else is a
                // root descriptor: the title's root SRVs and constant
                // views, at their bytes in the host copy
                // (`crate::draw`), and ours (the tables of strides and
                // of raw view shifts, the directory of title memory by
                // address and its fault notes, ray tracing's).
                let tabled = if uav {
                    !(slot == larp_shader::emit::SLOT_FAULTS
                        || slot == larp_shader::emit::sites::SLOT_RT_COUNTS
                        || crate::rt::is_positions_slot(slot))
                } else {
                    kind == D3D12_ROOT_PARAMETER_TYPE_SRV && slot == larp_shader::emit::SLOT_TABLES
                };
                if tabled {
                    let range_flags = if !uav
                        && slot == larp_shader::emit::SLOT_TABLES
                        && root_static_cbv_enabled()
                    {
                        D3D12_DESCRIPTOR_RANGE_FLAG_DESCRIPTORS_VOLATILE
                            | windows::Win32::Graphics::Direct3D12::D3D12_DESCRIPTOR_RANGE_FLAG_DATA_STATIC_WHILE_SET_AT_EXECUTE
                    } else {
                        D3D12_DESCRIPTOR_RANGE_FLAG_DESCRIPTORS_VOLATILE
                            | D3D12_DESCRIPTOR_RANGE_FLAG_DATA_VOLATILE
                    };
                    ranges.push(Box::new(D3D12_DESCRIPTOR_RANGE1 {
                        RangeType: if uav {
                            D3D12_DESCRIPTOR_RANGE_TYPE_UAV
                        } else {
                            D3D12_DESCRIPTOR_RANGE_TYPE_SRV
                        },
                        NumDescriptors: 1,
                        BaseShaderRegister: u32::from(slot),
                        RegisterSpace: ROOT_CBV_SPACE,
                        Flags: range_flags,
                        OffsetInDescriptorsFromTableStart: 0,
                    }));
                    let range: *const D3D12_DESCRIPTOR_RANGE1 = &**ranges.last()?;
                    out.push((slot, params.len() as u32));
                    params.push(D3D12_ROOT_PARAMETER1 {
                        ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                        Anonymous: D3D12_ROOT_PARAMETER1_0 {
                            DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE1 {
                                NumDescriptorRanges: 1,
                                pDescriptorRanges: range,
                            },
                        },
                        ShaderVisibility: visibility,
                    });
                    continue;
                }
                out.push((slot, params.len() as u32));
                params.push(D3D12_ROOT_PARAMETER1 {
                    ParameterType: kind,
                    Anonymous: D3D12_ROOT_PARAMETER1_0 {
                        Descriptor: D3D12_ROOT_DESCRIPTOR1 {
                            ShaderRegister: u32::from(slot),
                            RegisterSpace: ROOT_CBV_SPACE,
                            Flags: root_descriptor_flags(kind, slot),
                        },
                    },
                    ShaderVisibility: visibility,
                });
            }
        }
        bound.push(stage);
    }
    Some((params, ranges, bound))
}

pub(super) fn root_static_cbv_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var_os("LARP_ROOT_STATIC_CBV").is_none()
            || larp_core::switch::on("LARP_ROOT_STATIC_CBV")
    })
}

/// Root-descriptor flags for a non-tabled root parameter:
/// - Provably read-only layer metadata root SRVs (`SLOT_STRIDES`, `SLOT_SHIFTS`),
///   direct-constant root SRVs (`is_direct_constant_slot`), and Root CBVs use
///   `DATA_STATIC_WHILE_SET_AT_EXECUTE` (default on, opt-out `LARP_ROOT_STATIC_CBV=0`)
///   so NVIDIA drivers can promote constant loads to the hardware constant cache (`LDC`).
/// - `SLOT_MEMORY`, general title/RTAS root SRVs, and all UAVs stay `DATA_VOLATILE`.
fn root_descriptor_flags(
    kind: D3D12_ROOT_PARAMETER_TYPE,
    slot: u8,
) -> D3D12_ROOT_DESCRIPTOR_FLAGS {
    root_descriptor_flags_for(kind, slot, root_static_cbv_enabled())
}

fn root_descriptor_flags_for(
    kind: D3D12_ROOT_PARAMETER_TYPE,
    slot: u8,
    static_cbv: bool,
) -> D3D12_ROOT_DESCRIPTOR_FLAGS {
    match kind {
        D3D12_ROOT_PARAMETER_TYPE_CBV if static_cbv => {
            D3D12_ROOT_DESCRIPTOR_FLAG_DATA_STATIC_WHILE_SET_AT_EXECUTE
        }
        D3D12_ROOT_PARAMETER_TYPE_SRV
            if matches!(
                slot,
                larp_shader::emit::SLOT_STRIDES | larp_shader::emit::SLOT_SHIFTS
            ) || (static_cbv && larp_shader::emit::is_direct_constant_slot(slot)) =>
        {
            D3D12_ROOT_DESCRIPTOR_FLAG_DATA_STATIC_WHILE_SET_AT_EXECUTE
        }
        _ => D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE,
    }
}

/// The dwords `params` take of a root signature (D3D12 allows 64): a table
/// one, a root view two, root constants their count.
fn root_dwords(params: &[D3D12_ROOT_PARAMETER1]) -> u32 {
    params
        .iter()
        .map(|p| match p.ParameterType {
            D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE => 1,
            // SAFETY: the member of the union a parameter of that type has.
            D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS => unsafe { p.Anonymous.Constants.Num32BitValues },
            _ => 2,
        })
        .sum()
}

pub(super) fn root_deny_flags_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var_os("LARP_ROOT_DENY_FLAGS").is_none()
            || larp_core::switch::on("LARP_ROOT_DENY_FLAGS")
    })
}

/// Computes root signature flags: unused graphics shader stages are denied per
/// NVIDIA's D3D12 guidance (on by default; `LARP_ROOT_DENY_FLAGS=0` leaves them
/// out). The flags are in the serialized root signature and so in a blob's name:
/// the switch is part of the warm keys' stamp (`super::library`).
fn compute_root_signature_flags(
    params: &[D3D12_ROOT_PARAMETER1],
    samplers: &[D3D12_STATIC_SAMPLER_DESC],
    compute: bool,
    deny_unused: bool,
) -> D3D12_ROOT_SIGNATURE_FLAGS {
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_ROOT_SIGNATURE_FLAG_DENY_AMPLIFICATION_SHADER_ROOT_ACCESS,
        D3D12_ROOT_SIGNATURE_FLAG_DENY_DOMAIN_SHADER_ROOT_ACCESS,
        D3D12_ROOT_SIGNATURE_FLAG_DENY_GEOMETRY_SHADER_ROOT_ACCESS,
        D3D12_ROOT_SIGNATURE_FLAG_DENY_HULL_SHADER_ROOT_ACCESS,
        D3D12_ROOT_SIGNATURE_FLAG_DENY_MESH_SHADER_ROOT_ACCESS,
        D3D12_SHADER_VISIBILITY_ALL, D3D12_SHADER_VISIBILITY_AMPLIFICATION,
        D3D12_SHADER_VISIBILITY_DOMAIN, D3D12_SHADER_VISIBILITY_GEOMETRY,
        D3D12_SHADER_VISIBILITY_HULL, D3D12_SHADER_VISIBILITY_MESH,
    };
    let mut flags = if compute {
        D3D12_ROOT_SIGNATURE_FLAG_NONE
    } else {
        D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT
    } | D3D12_ROOT_SIGNATURE_FLAG_CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED
        | D3D12_ROOT_SIGNATURE_FLAG_SAMPLER_HEAP_DIRECTLY_INDEXED;
    if !compute && deny_unused {
        let mut all = false;
        let mut hull = false;
        let mut domain = false;
        let mut geom = false;
        let mut amp = false;
        let mut mesh = false;
        let mut mark = |vis| {
            if vis == D3D12_SHADER_VISIBILITY_ALL {
                all = true;
            } else if vis == D3D12_SHADER_VISIBILITY_HULL {
                hull = true;
            } else if vis == D3D12_SHADER_VISIBILITY_DOMAIN {
                domain = true;
            } else if vis == D3D12_SHADER_VISIBILITY_GEOMETRY {
                geom = true;
            } else if vis == D3D12_SHADER_VISIBILITY_AMPLIFICATION {
                amp = true;
            } else if vis == D3D12_SHADER_VISIBILITY_MESH {
                mesh = true;
            }
        };
        for p in params {
            mark(p.ShaderVisibility);
        }
        for s in samplers {
            mark(s.ShaderVisibility);
        }
        if !all {
            if !hull {
                flags |= D3D12_ROOT_SIGNATURE_FLAG_DENY_HULL_SHADER_ROOT_ACCESS;
            }
            if !domain {
                flags |= D3D12_ROOT_SIGNATURE_FLAG_DENY_DOMAIN_SHADER_ROOT_ACCESS;
            }
            if !geom {
                flags |= D3D12_ROOT_SIGNATURE_FLAG_DENY_GEOMETRY_SHADER_ROOT_ACCESS;
            }
            if !amp {
                flags |= D3D12_ROOT_SIGNATURE_FLAG_DENY_AMPLIFICATION_SHADER_ROOT_ACCESS;
            }
            if !mesh {
                flags |= D3D12_ROOT_SIGNATURE_FLAG_DENY_MESH_SHADER_ROOT_ACCESS;
            }
        }
    }
    flags
}

fn root_signature(
    host: &crate::host::Host,
    params: &[D3D12_ROOT_PARAMETER1],
    samplers: &[D3D12_STATIC_SAMPLER_DESC],
    compute: bool,
) -> windows::core::Result<(ID3D12RootSignature, Arc<[u8]>)> {
    let deny = root_deny_flags_enabled();
    let flags = compute_root_signature_flags(params, samplers, compute, deny);
    let mut key = encode_root_signature_key(params, samplers, compute);
    if deny {
        key.extend_from_slice(&flags.0.to_le_bytes());
    }
    if let Some(hit) = host
        .root_signatures
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .cloned()
    {
        return Ok(hit);
    }
    let desc = D3D12_VERSIONED_ROOT_SIGNATURE_DESC {
        Version: windows::Win32::Graphics::Direct3D12::D3D_ROOT_SIGNATURE_VERSION_1_1,
        Anonymous: D3D12_VERSIONED_ROOT_SIGNATURE_DESC_0 {
            Desc_1_1: D3D12_ROOT_SIGNATURE_DESC1 {
                NumParameters: params.len() as u32,
                pParameters: params.as_ptr(),
                NumStaticSamplers: samplers.len() as u32,
                pStaticSamplers: samplers.as_ptr(),
                Flags: flags,
            },
        },
    };
    // SAFETY: the description points at live arrays; the blob is read in
    // full before it is released.
    let (root, blob_bytes): (ID3D12RootSignature, Arc<[u8]>) = unsafe {
        let mut blob: Option<ID3DBlob> = None;
        let mut error: Option<ID3DBlob> = None;
        if let Err(e) = D3D12SerializeVersionedRootSignature(&desc, &mut blob, Some(&mut error)) {
            if let Some(error) = error {
                let text = std::slice::from_raw_parts(
                    error.GetBufferPointer().cast::<u8>(),
                    error.GetBufferSize(),
                );
                tracing::warn!("host root signature: not serialized: {}", String::from_utf8_lossy(text));
            }
            return Err(e);
        }
        let blob = blob.ok_or_else(windows::core::Error::empty)?;
        let bytes =
            std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
        (host.device.CreateRootSignature(0, bytes)?, Arc::from(bytes))
    };
    let entry = host
        .root_signatures
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .entry(key)
        .or_insert_with(|| (root, blob_bytes))
        .clone();
    Ok(entry)
}

#[cfg(test)]
mod description_tests {
    use super::*;

    fn assert_hash_matches_describe(g: &GraphicsState) {
        let expected = blake3::hash(g.describe().as_bytes());
        let mut h = blake3::Hasher::new();
        g.hash_description(&mut h);
        assert_eq!(h.finalize(), expected);
    }

    /// The root signature cache's key (`encode_root_signature_key`) tells
    /// apart two layouts that differ in any one field: the compute flag (the
    /// signature's flags follow it), each root parameter's type, visibility
    /// and contents (constants, descriptor, every range of a table) and every
    /// field of a static sampler. It reads the ranges through their pointer,
    /// never the pointer itself: the same ranges elsewhere give the same key.
    #[test]
    fn root_signature_key_differs_by_every_single_field() {
        fn range() -> D3D12_DESCRIPTOR_RANGE1 {
            D3D12_DESCRIPTOR_RANGE1 {
                RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
                NumDescriptors: 4,
                BaseShaderRegister: 1,
                RegisterSpace: 2,
                Flags: D3D12_DESCRIPTOR_RANGE_FLAG_DATA_VOLATILE,
                OffsetInDescriptorsFromTableStart: 3,
            }
        }
        fn sampler() -> D3D12_STATIC_SAMPLER_DESC {
            D3D12_STATIC_SAMPLER_DESC {
                Filter: D3D12_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D12_TEXTURE_ADDRESS_MODE_WRAP,
                AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                AddressW: D3D12_TEXTURE_ADDRESS_MODE_MIRROR,
                MipLODBias: 0.5,
                MaxAnisotropy: 4,
                ComparisonFunc: D3D12_COMPARISON_FUNC_LESS,
                BorderColor: D3D12_STATIC_BORDER_COLOR_OPAQUE_BLACK,
                MinLOD: 1.0,
                MaxLOD: 8.0,
                ShaderRegister: 5,
                RegisterSpace: 6,
                ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
            }
        }
        type Params = [D3D12_ROOT_PARAMETER1; 3];
        fn key(
            ranges: &[D3D12_DESCRIPTOR_RANGE1],
            tweak: impl FnOnce(&mut Params),
            samplers: &[D3D12_STATIC_SAMPLER_DESC],
            compute: bool,
        ) -> Vec<u8> {
            let mut params: Params = [
                D3D12_ROOT_PARAMETER1 {
                    ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                    Anonymous: D3D12_ROOT_PARAMETER1_0 {
                        Constants: D3D12_ROOT_CONSTANTS { ShaderRegister: 7, RegisterSpace: 8, Num32BitValues: 9 },
                    },
                    ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
                },
                D3D12_ROOT_PARAMETER1 {
                    ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                    Anonymous: D3D12_ROOT_PARAMETER1_0 {
                        DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE1 {
                            NumDescriptorRanges: ranges.len() as u32,
                            pDescriptorRanges: ranges.as_ptr(),
                        },
                    },
                    ShaderVisibility: D3D12_SHADER_VISIBILITY_VERTEX,
                },
                D3D12_ROOT_PARAMETER1 {
                    ParameterType: D3D12_ROOT_PARAMETER_TYPE_CBV,
                    Anonymous: D3D12_ROOT_PARAMETER1_0 {
                        Descriptor: D3D12_ROOT_DESCRIPTOR1 {
                            ShaderRegister: 10,
                            RegisterSpace: 11,
                            Flags: D3D12_ROOT_DESCRIPTOR_FLAG_DATA_STATIC,
                        },
                    },
                    ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
                },
            ];
            tweak(&mut params);
            encode_root_signature_key(&params, samplers, compute)
        }

        let ranges = [range()];
        let base = key(&ranges, |_| {}, &[sampler()], false);
        // The same ranges at another address.
        let elsewhere = vec![range()];
        assert_eq!(key(&elsewhere, |_| {}, &[sampler()], false), base);

        // Opt-in stage-deny flags preserve exact legacy flags when disabled and
        // deny unused Hull/Domain/Geometry/Amp/Mesh stages on VS+PS when enabled.
        let vs_param = D3D12_ROOT_PARAMETER1 {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
            Anonymous: D3D12_ROOT_PARAMETER1_0 {
                Constants: D3D12_ROOT_CONSTANTS { ShaderRegister: 0, RegisterSpace: 0, Num32BitValues: 4 },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_VERTEX,
        };
        let legacy = compute_root_signature_flags(&[vs_param], &[], false, false);
        assert_eq!(
            legacy,
            D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT
                | D3D12_ROOT_SIGNATURE_FLAG_CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED
                | D3D12_ROOT_SIGNATURE_FLAG_SAMPLER_HEAP_DIRECTLY_INDEXED
        );
        let denied = compute_root_signature_flags(&[vs_param], &[], false, true);
        assert!(denied.0 & windows::Win32::Graphics::Direct3D12::D3D12_ROOT_SIGNATURE_FLAG_DENY_HULL_SHADER_ROOT_ACCESS.0 != 0);
        assert!(denied.0 & windows::Win32::Graphics::Direct3D12::D3D12_ROOT_SIGNATURE_FLAG_DENY_GEOMETRY_SHADER_ROOT_ACCESS.0 != 0);
        assert!(denied.0 & windows::Win32::Graphics::Direct3D12::D3D12_ROOT_SIGNATURE_FLAG_DENY_MESH_SHADER_ROOT_ACCESS.0 != 0);

        let mut variants: Vec<(&str, Vec<u8>)> = vec![("compute", key(&ranges, |_| {}, &[sampler()], true))];
        // Root parameters.
        // SAFETY (the `unsafe` reads below): the arm read is the one its
        // parameter's type names.
        let tweaks: [(&str, fn(&mut Params)); 11] = [
            ("constants type", |p| p[0].ParameterType = D3D12_ROOT_PARAMETER_TYPE_CBV),
            ("constants visibility", |p| p[0].ShaderVisibility = D3D12_SHADER_VISIBILITY_PIXEL),
            ("constants register", |p| unsafe { p[0].Anonymous.Constants.ShaderRegister += 1 }),
            ("constants space", |p| unsafe { p[0].Anonymous.Constants.RegisterSpace += 1 }),
            ("constants count", |p| unsafe { p[0].Anonymous.Constants.Num32BitValues += 1 }),
            ("table visibility", |p| p[1].ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL),
            ("descriptor type", |p| p[2].ParameterType = D3D12_ROOT_PARAMETER_TYPE_SRV),
            ("descriptor visibility", |p| p[2].ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL),
            ("descriptor register", |p| unsafe { p[2].Anonymous.Descriptor.ShaderRegister += 1 }),
            ("descriptor space", |p| unsafe { p[2].Anonymous.Descriptor.RegisterSpace += 1 }),
            ("descriptor flags", |p| p[2].Anonymous.Descriptor.Flags = D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE),
        ];
        for (what, tweak) in tweaks {
            variants.push((what, key(&ranges, tweak, &[sampler()], false)));
        }
        // Table ranges.
        let range_variants: [(&str, D3D12_DESCRIPTOR_RANGE1); 6] = [
            ("range type", D3D12_DESCRIPTOR_RANGE1 { RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_UAV, ..range() }),
            ("range count", D3D12_DESCRIPTOR_RANGE1 { NumDescriptors: 5, ..range() }),
            ("range register", D3D12_DESCRIPTOR_RANGE1 { BaseShaderRegister: 2, ..range() }),
            ("range space", D3D12_DESCRIPTOR_RANGE1 { RegisterSpace: 3, ..range() }),
            ("range flags", D3D12_DESCRIPTOR_RANGE1 { Flags: D3D12_DESCRIPTOR_RANGE_FLAG_NONE, ..range() }),
            ("range offset", D3D12_DESCRIPTOR_RANGE1 { OffsetInDescriptorsFromTableStart: 4, ..range() }),
        ];
        for (what, r) in range_variants {
            variants.push((what, key(&[r], |_| {}, &[sampler()], false)));
        }
        variants.push(("ranges", key(&[range(), range()], |_| {}, &[sampler()], false)));
        // Static samplers.
        let sampler_variants: [(&str, D3D12_STATIC_SAMPLER_DESC); 13] = [
            ("filter", D3D12_STATIC_SAMPLER_DESC { Filter: D3D12_FILTER_MIN_MAG_MIP_POINT, ..sampler() }),
            ("address u", D3D12_STATIC_SAMPLER_DESC { AddressU: D3D12_TEXTURE_ADDRESS_MODE_BORDER, ..sampler() }),
            ("address v", D3D12_STATIC_SAMPLER_DESC { AddressV: D3D12_TEXTURE_ADDRESS_MODE_BORDER, ..sampler() }),
            ("address w", D3D12_STATIC_SAMPLER_DESC { AddressW: D3D12_TEXTURE_ADDRESS_MODE_BORDER, ..sampler() }),
            ("mip bias", D3D12_STATIC_SAMPLER_DESC { MipLODBias: -0.5, ..sampler() }),
            ("anisotropy", D3D12_STATIC_SAMPLER_DESC { MaxAnisotropy: 8, ..sampler() }),
            ("comparison", D3D12_STATIC_SAMPLER_DESC { ComparisonFunc: D3D12_COMPARISON_FUNC_GREATER, ..sampler() }),
            ("border", D3D12_STATIC_SAMPLER_DESC { BorderColor: D3D12_STATIC_BORDER_COLOR_OPAQUE_WHITE, ..sampler() }),
            ("min lod", D3D12_STATIC_SAMPLER_DESC { MinLOD: 2.0, ..sampler() }),
            ("max lod", D3D12_STATIC_SAMPLER_DESC { MaxLOD: 9.0, ..sampler() }),
            ("sampler register", D3D12_STATIC_SAMPLER_DESC { ShaderRegister: 6, ..sampler() }),
            ("sampler space", D3D12_STATIC_SAMPLER_DESC { RegisterSpace: 7, ..sampler() }),
            ("sampler visibility", D3D12_STATIC_SAMPLER_DESC { ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL, ..sampler() }),
        ];
        for (what, sv) in sampler_variants {
            variants.push((what, key(&ranges, |_| {}, &[sv], false)));
        }
        variants.push(("samplers", key(&ranges, |_| {}, &[sampler(), sampler()], false)));
        variants.push(("no sampler", key(&ranges, |_| {}, &[], false)));

        for (i, (what, k)) in variants.iter().enumerate() {
            assert_ne!(k, &base, "{what} does not change the key");
            for (other, k2) in &variants[i + 1..] {
                assert_ne!(k, k2, "{what} and {other} give the same key");
            }
        }
    }

    #[test]
    fn hash_description_matches_describe_across_variants() {
        assert_hash_matches_describe(&GraphicsState::default());

        let mut blend_var = GraphicsState::default();
        blend_var.blend.AlphaToCoverageEnable = true.into();
        blend_var.blend.IndependentBlendEnable = true.into();
        blend_var.blend.RenderTarget[0].BlendEnable = true.into();
        blend_var.blend.RenderTarget[0].SrcBlend = D3D12_BLEND_SRC_ALPHA;
        blend_var.blend.RenderTarget[0].DestBlend = D3D12_BLEND_INV_SRC_ALPHA;
        blend_var.blend.RenderTarget[2].RenderTargetWriteMask = 0x3;
        blend_var.sample_mask = 0x0f0f_0f0f;
        assert_hash_matches_describe(&blend_var);

        let mut depth_bounds_var = GraphicsState {
            depth_bounds: true,
            ..GraphicsState::default()
        };
        depth_bounds_var.depth.DepthFunc = D3D12_COMPARISON_FUNC_GREATER_EQUAL;
        depth_bounds_var.depth.StencilEnable = true.into();
        depth_bounds_var.rasterizer.CullMode = D3D12_CULL_MODE_NONE;
        assert_hash_matches_describe(&depth_bounds_var);

        let mut input_var = GraphicsState::default();
        input_var.names = vec![
            CString::new("POSITION").unwrap(),
            CString::new("TEXCOORD\"'\\0").unwrap(),
        ];
        input_var.inputs = vec![
            D3D12_INPUT_ELEMENT_DESC {
                SemanticName: PCSTR(input_var.names[0].as_ptr().cast()),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R32G32B32_FLOAT,
                InputSlot: 0,
                AlignedByteOffset: 0,
                InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
            D3D12_INPUT_ELEMENT_DESC {
                SemanticName: PCSTR(input_var.names[1].as_ptr().cast()),
                SemanticIndex: 2,
                Format: DXGI_FORMAT_R16G16_FLOAT,
                InputSlot: 1,
                AlignedByteOffset: D3D12_APPEND_ALIGNED_ELEMENT,
                InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_INSTANCE_DATA,
                InstanceDataStepRate: 1,
            },
        ];
        assert_hash_matches_describe(&input_var);

        let target_var = GraphicsState {
            topology: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
            strip_cut: D3D12_INDEX_BUFFER_STRIP_CUT_VALUE_0xFFFF,
            targets: D3D12_RT_FORMAT_ARRAY {
                RTFormats: [
                    DXGI_FORMAT_R8G8B8A8_UNORM,
                    DXGI_FORMAT_R16G16B16A16_FLOAT,
                    DXGI_FORMAT_R32_FLOAT,
                    DXGI_FORMAT_UNKNOWN,
                    DXGI_FORMAT_UNKNOWN,
                    DXGI_FORMAT_UNKNOWN,
                    DXGI_FORMAT_UNKNOWN,
                    DXGI_FORMAT_UNKNOWN,
                ],
                NumRenderTargets: 3,
            },
            depth_format: DXGI_FORMAT_D32_FLOAT_S8X24_UINT,
            samples: DXGI_SAMPLE_DESC { Count: 4, Quality: 1 },
            ..GraphicsState::default()
        };
        assert_hash_matches_describe(&target_var);
    }
}

#[cfg(test)]
mod quad_mask_tests {
    use super::*;

    /// A state that takes the quad mask: depth test on, depth format 20
    /// (`DXGI_FORMAT_D32_FLOAT_S8X24_UINT`), triangles, one sample.
    fn eligible() -> GraphicsState {
        let mut g = GraphicsState::default();
        g.depth.DepthEnable = true.into();
        g.depth_format = DXGI_FORMAT(20);
        g.topology = D3D12_PRIMITIVE_TOPOLOGY_TYPE(3);
        g.samples.Count = 1;
        g
    }

    #[test]
    fn takes_quad_mask_accepts_depth_tested_single_sample_triangles() {
        assert!(eligible().takes_quad_mask());
    }

    #[test]
    fn takes_quad_mask_rejects_each_other_case() {
        let mut g = eligible();
        g.depth.DepthEnable = false.into();
        assert!(!g.takes_quad_mask(), "depth test off");

        let mut g = eligible();
        g.depth_format = DXGI_FORMAT(40); // D32_FLOAT
        assert!(!g.takes_quad_mask(), "other depth format");
        g.depth_format = DXGI_FORMAT(0);
        assert!(!g.takes_quad_mask(), "no depth format");

        for topology in [0, 1, 2, 4] {
            let mut g = eligible();
            g.topology = D3D12_PRIMITIVE_TOPOLOGY_TYPE(topology);
            assert!(!g.takes_quad_mask(), "topology type {topology}");
        }

        for count in [2, 4, 8] {
            let mut g = eligible();
            g.samples.Count = count;
            assert!(!g.takes_quad_mask(), "{count} samples");
        }
    }

    #[test]
    fn the_default_state_does_not_take_the_quad_mask() {
        // Topology undefined and no depth format: not prewarmed.
        assert!(!GraphicsState::default().takes_quad_mask());
    }
}

#[cfg(test)]
mod input_layout_tests {
    use super::{input_layout, Input};

    #[test]
    fn groups_per_vertex_inputs_by_slot_and_preserves_order() {
        let (inputs, ranges) = input_layout(vec![
            Input {
                slot: 2,
                offset: 20,
                format: 1,
                per_instance: false,
            },
            Input {
                slot: 0,
                offset: 0,
                format: 1,
                per_instance: false,
            },
            Input {
                slot: 1,
                offset: 8,
                format: 1,
                per_instance: true,
            },
            Input {
                slot: 2,
                offset: 24,
                format: 1,
                per_instance: false,
            },
            Input {
                slot: 1,
                offset: 12,
                format: 1,
                per_instance: false,
            },
        ]);

        assert_eq!(ranges[0], (0, 1));
        assert_eq!(ranges[1], (1, 2));
        assert_eq!(ranges[2], (2, 4));
        assert_eq!(ranges[3], (4, 4));
        let slot_two = usize::from(ranges[2].0);
        assert_eq!(inputs[slot_two].offset, 20);
        assert_eq!(inputs[slot_two + 1].offset, 24);
    }
}

#[cfg(test)]
mod direct_tests {
    use super::*;
    use larp_shader::emit::{DirectConstant, SLOT_DIRECT_BASE, SLOT_TABLES};
    use larp_shader::{ResourceType, UsedResource};

    #[test]
    fn root_dwords_count_constants_tables_and_root_views() {
        let param = |kind, values| D3D12_ROOT_PARAMETER1 {
            ParameterType: kind,
            Anonymous: D3D12_ROOT_PARAMETER1_0 {
                Constants: D3D12_ROOT_CONSTANTS { ShaderRegister: 0, RegisterSpace: 0, Num32BitValues: values },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        };
        let params = [
            param(D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS, 8),
            param(D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE, 0),
            param(D3D12_ROOT_PARAMETER_TYPE_SRV, 0),
            param(D3D12_ROOT_PARAMETER_TYPE_CBV, 0),
            param(D3D12_ROOT_PARAMETER_TYPE_UAV, 0),
        ];
        assert_eq!(root_dwords(&params), 8 + 1 + 2 + 2 + 2);
    }

    /// A stage's plan keeps its root SRVs of table constant views, and names
    /// their entries in no table's list: a table read only so has none.
    #[test]
    fn a_plan_lists_no_entry_read_through_a_root_srv_of_its_own() {
        let used = |slot, dwords, kind| UsedResource {
            kind,
            root: larp_shader::RootType::Table,
            table_offset_dwords: dwords,
            lower_bound: 0,
            stride: 0,
            dwords: 4,
            user_data: slot,
            slot,
        };
        let mut host = larp_shader::emit::host::stub_ps();
        let d = DirectConstant { root_slot: SLOT_DIRECT_BASE, table_param: 1, entry: 2, end: 48 };
        host.root_srvs = vec![SLOT_TABLES, SLOT_DIRECT_BASE];
        host.direct_constants = vec![d];
        let t = Translated {
            host,
            used: vec![used(1, 0, ResourceType::Srv), used(1, 16, ResourceType::Cbv), used(2, 16, ResourceType::Cbv)],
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
        let plan = Plan::of(&t);
        assert_eq!(plan.direct, [d]);
        assert!(plan.lists);
        assert_eq!(plan.tables.iter().map(|t| t.slot).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(plan.tables[0].named, [Some(ResourceType::Srv)]);
        assert_eq!(plan.tables[1].named, [None, None, Some(ResourceType::Cbv)]);
        // Read through its root SRV alone: no table to list.
        let mut t = t;
        t.used.retain(|u| u.slot == 1 && u.kind == ResourceType::Cbv);
        t.host.root_srvs = vec![SLOT_DIRECT_BASE];
        let plan = Plan::of(&t);
        assert!(!plan.lists && plan.tables.is_empty() && plan.table_used.is_empty());
        assert_eq!(plan.direct, [d]);
    }

    /// A stage of 40 dwords beside one whose root SRVs of table constant views
    /// take 30 passes 64: that one reads them through the lists instead, as
    /// before they had root SRVs, and the pipeline fits. One that fits keeps them.
    #[test]
    fn stages_past_64_dwords_read_their_constant_views_through_the_lists() {
        let translated = |host| {
            let cell = OnceLock::new();
            let _ = cell.set(Some(Translated {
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
            cell
        };
        let shader = |stage, host, lists| {
            Arc::new(Shader {
                stage,
                hash: stage.to_owned(),
                full_hash: [0; 32],
                ambient: None,
                ambient_light: crate::ambient::LIGHT,
                cull: false,
                original: super::super::bytes::Original::held(&[], None),
                translated: translated(host),
                quad: OnceLock::new(),
                builder: false,
                initializer: false,
                lists: translated(lists),
            })
        };
        let user_data = |dwords: u32| {
            let mut s = larp_shader::emit::host::stub_ps();
            s.user_data = vec![larp_shader::emit::UserData {
                index: dwords - 1,
                slot: 0,
                root: larp_shader::RootType::Constants,
                dword: dwords - 1,
            }];
            s
        };
        let mut promoted = larp_shader::emit::host::stub_ps();
        promoted.root_srvs = (0..15).map(|k| SLOT_DIRECT_BASE + k).collect();
        promoted.direct_constants = (0..15)
            .map(|k| DirectConstant { root_slot: SLOT_DIRECT_BASE + k, table_param: 0, entry: u32::from(k), end: 16 })
            .collect();
        let mut lists = larp_shader::emit::host::stub_ps();
        lists.root_srvs = vec![SLOT_TABLES];
        let ps = shader("pixel", promoted, lists);

        let vs = shader("vertex", user_data(40), larp_shader::emit::host::stub_ps());
        let (params, _ranges, bound) =
            bindings(&[(&vs, D3D12_SHADER_VISIBILITY_VERTEX, false), (&ps, D3D12_SHADER_VISIBILITY_PIXEL, false)]).expect("translated");
        assert_eq!(root_dwords(&params), 40 + 1);
        assert_eq!(bound.iter().map(|s| s.lists).collect::<Vec<_>>(), [false, true]);
        assert!(bound[1].plan.direct.is_empty() && bound[1].translated().host.root_srvs == [SLOT_TABLES]);

        let vs = shader("vertex", user_data(32), larp_shader::emit::host::stub_ps());
        let (params, _ranges, bound) =
            bindings(&[(&vs, D3D12_SHADER_VISIBILITY_VERTEX, false), (&ps, D3D12_SHADER_VISIBILITY_PIXEL, false)]).expect("translated");
        assert_eq!(root_dwords(&params), 32 + 30);
        assert!(!bound[1].lists && bound[1].plan.direct.len() == 15);
    }

    #[test]
    fn root_descriptor_flags_promote_constants_but_keep_mutable_views_volatile() {
        use larp_shader::emit::{SLOT_MEMORY, SLOT_SHIFTS, SLOT_STRIDES};
        let static_exec = D3D12_ROOT_DESCRIPTOR_FLAG_DATA_STATIC_WHILE_SET_AT_EXECUTE;
        let volatile = D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE;
        // Static-CBV mode ON: Root CBVs and direct-constant root SRVs promote to hardware constant cache.
        assert_eq!(root_descriptor_flags_for(D3D12_ROOT_PARAMETER_TYPE_CBV, 0, true), static_exec);
        assert_eq!(root_descriptor_flags_for(D3D12_ROOT_PARAMETER_TYPE_SRV, SLOT_DIRECT_BASE, true), static_exec);
        assert_eq!(root_descriptor_flags_for(D3D12_ROOT_PARAMETER_TYPE_SRV, SLOT_STRIDES, true), static_exec);
        assert_eq!(root_descriptor_flags_for(D3D12_ROOT_PARAMETER_TYPE_SRV, SLOT_SHIFTS, true), static_exec);
        // Mutable/general SRVs, SLOT_MEMORY, and all UAVs stay DATA_VOLATILE.
        assert_eq!(root_descriptor_flags_for(D3D12_ROOT_PARAMETER_TYPE_SRV, 0, true), volatile);
        assert_eq!(root_descriptor_flags_for(D3D12_ROOT_PARAMETER_TYPE_SRV, SLOT_MEMORY, true), volatile);
        assert_eq!(root_descriptor_flags_for(D3D12_ROOT_PARAMETER_TYPE_UAV, 0, true), volatile);
        // Static-CBV mode OFF (opt-out): only STRIDES/SHIFTS stay static, CBVs & direct constants revert to volatile.
        assert_eq!(root_descriptor_flags_for(D3D12_ROOT_PARAMETER_TYPE_CBV, 0, false), volatile);
        assert_eq!(root_descriptor_flags_for(D3D12_ROOT_PARAMETER_TYPE_SRV, SLOT_DIRECT_BASE, false), volatile);
        assert_eq!(root_descriptor_flags_for(D3D12_ROOT_PARAMETER_TYPE_SRV, SLOT_STRIDES, false), static_exec);
    }
}
