//! GPU opacity-micromap (OMM) alpha-slice bake shader generator.
//!
//! Produces a DirectX Shader Model 6.6 compute shader (`[numthreads(64, 1, 1)]`)
//! that evaluates a title's alpha test per micro-triangle along the DXR 1.2 /
//! `VK_EXT_opacity_micromap` bird curve (bit-for-bit identical to
//! [`super::omm::micro_triangle`]) and writes:
//!
//! - `OutData` (`RWByteAddressBuffer`): packed 1-bit (`Format::TwoState`) or
//!   2-bit (`Format::FourState`) micro-triangle states, 4-byte aligned per OMM.
//! - `OutDescs` (`RWStructuredBuffer<OmmDesc>`): one 8-byte
//!   `D3D12_RAYTRACING_OPACITY_MICROMAP_DESC` per triangle.
//! - `OutIndices` (`RWStructuredBuffer<int>`): per-triangle OMM index, or
//!   `special::FULLY_OPAQUE` (`-2`) / `special::FULLY_TRANSPARENT` (`-1`) when
//!   every micro-triangle in the triangle agrees.

use std::sync::OnceLock;

use super::omm::{self, Format};

/// Threadgroup width of the OMM bake compute shader.
pub const OMM_BAKE_THREADS: u32 = 64;

/// Default subdivision level when `LARP_RT_OMM_LEVEL` is unset (2 -> 16
/// micro-triangles/triangle, 4 bytes/tri in 2-state or 4-state; 64 samples/tri
/// instead of 1,024 at level 4 to avoid TDRs during deferred rebuild bursts).
pub const DEFAULT_OMM_LEVEL: u32 = 2;

/// Maximum subdivision level supported by the single-thread-per-triangle bake
/// kernel (`level <= 6` => at most 4,096 micro-triangles per triangle).
pub const MAX_GPU_BAKE_LEVEL: u32 = 6;

/// Packed UV vertex input encoding for [`BakeConstants::uv_format`].
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UvFormat {
    /// Two 32-bit floats (`R32G32_FLOAT`, `R32G32B32*_FLOAT`).
    #[default]
    F32x2 = 0,
    /// Two IEEE 754 binary16 floats (`R16G16_FLOAT`, `R16G16B16A16_FLOAT`).
    F16x2 = 1,
    /// Two normalized unsigned 16-bit ints (`R16G16_UNORM`, `R16G16B16A16_UNORM`).
    U16Unorm2 = 2,
    /// Two normalized signed 16-bit ints (`R16G16_SNORM`, `R16G16B16A16_SNORM`).
    I16Snorm2 = 3,
}

/// Flag bit 0: invert alpha test (`alpha < cutoff` is opaque).
pub const BAKE_FLAG_INVERT: u32 = 1 << 0;
/// Flag bit 1: UV quantization scale or per-material UV transform is uncertain;
/// never emit `STATE_TRANSPARENT` (`0`) or `SPECIAL_FULLY_TRANSPARENT` (`-1`),
/// emitting `STATE_UNKNOWN_TRANSPARENT` (`2`) in 4-state mode instead.
pub const BAKE_FLAG_NO_TRANSPARENT_CULL: u32 = 1 << 1;

/// Root-constant payload bound at `b0` (`register(b0, space0)`) for the bake
/// compute dispatch. Every field is 32-bit so it binds directly via
/// `SetComputeRoot32BitConstants`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BakeConstants {
    /// Number of triangles in the geometry.
    pub tri_count: u32,
    /// Number of vertices in the UV stream (used to clamp out-of-range indices).
    pub vertex_count: u32,
    /// Index element width in bytes: `0` (non-indexed), `2` (`R16_UINT`), or
    /// `4` (`R32_UINT`).
    pub index_width: u32,
    /// Byte offset from the 4-byte-aligned index SRV base to the first index.
    pub index_byte_offset: u32,
    /// Stride in bytes between consecutive vertices in the UV buffer.
    pub uv_stride: u32,
    /// Byte offset of the UV attribute within each vertex.
    pub uv_offset: u32,
    /// Subdivision level (`0..=MAX_GPU_BAKE_LEVEL`).
    pub level: u32,
    /// `Format::TwoState as u32` (`1`) or `Format::FourState as u32` (`2`).
    pub format: u32,
    /// 4-byte-aligned byte stride of one OMM in `OutData`.
    pub omm_stride_bytes: u32,
    /// Alpha threshold (opaque when `alpha >= cutoff`).
    pub cutoff: f32,
    /// Alpha channel selector (`0=r, 1=g, 2=b, 3=a`; default `3`).
    pub alpha_channel: u32,
    /// Bit 0: invert test (`alpha < cutoff` is opaque); bit 1: [`BAKE_FLAG_NO_TRANSPARENT_CULL`].
    pub flags: u32,
    /// [`UvFormat`] encoding selector (`0=F32x2`, `1=F16x2`, `2=U16Unorm2`, `3=I16Snorm2`).
    pub uv_format: u32,
    /// Valid byte extent of `UvBuf` (`t1`) starting from its bound base; used by
    /// `load_uv` alongside the bounded SRV descriptor to prevent OOB UV reads.
    pub uv_buf_bytes: u32,
    /// Stream-header quantization scale for `I16Snorm2` (`uv_header + 124`).
    pub uv_quant_scale: f32,
    /// Per-material affine UV transform `(scale_u, scale_v, offset_u, offset_v)`.
    pub uv_xform: [f32; 4],
}

impl BakeConstants {
    /// Number of 32-bit root constants in [`BakeConstants`].
    pub const NUM_32BIT_VALUES: u32 = (std::mem::size_of::<Self>() / 4) as u32;

    /// Builds constants for a geometry bake, clamping `level` to
    /// [`MAX_GPU_BAKE_LEVEL`].
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        tri_count: u32,
        vertex_count: u32,
        index_width: u32,
        index_byte_offset: u32,
        uv_stride: u32,
        uv_offset: u32,
        level: u32,
        format: Format,
        cutoff: f32,
    ) -> Self {
        let level = level.min(MAX_GPU_BAKE_LEVEL);
        let omm_stride_bytes = omm::omm_bytes(level, format).next_multiple_of(4) as u32;
        Self {
            tri_count,
            vertex_count: vertex_count.max(1),
            index_width,
            index_byte_offset,
            uv_stride,
            uv_offset,
            level,
            format: format as u32,
            omm_stride_bytes,
            cutoff,
            alpha_channel: 3,
            flags: 0,
            uv_format: UvFormat::F32x2 as u32,
            uv_buf_bytes: 0,
            uv_quant_scale: 1.0,
            uv_xform: [1.0, 1.0, 0.0, 0.0],
        }
    }

    /// Reinterprets the constants as a slice of `u32` for
    /// `SetComputeRoot32BitConstants`.
    pub fn as_u32_slice(&self) -> [u32; 19] {
        [
            self.tri_count,
            self.vertex_count,
            self.index_width,
            self.index_byte_offset,
            self.uv_stride,
            self.uv_offset,
            self.level,
            self.format,
            self.omm_stride_bytes,
            self.cutoff.to_bits(),
            self.alpha_channel,
            self.flags,
            self.uv_format,
            self.uv_buf_bytes,
            self.uv_quant_scale.to_bits(),
            self.uv_xform[0].to_bits(),
            self.uv_xform[1].to_bits(),
            self.uv_xform[2].to_bits(),
            self.uv_xform[3].to_bits(),
        ]
    }
}

/// Default `eval_opaque` HLSL body: samples `AlphaTex` at `uv` using
/// `AlphaSamp`, selects the configured channel, and compares against `Cutoff`.
pub const DEFAULT_ALPHA_EVAL_HLSL: &str = r#"
bool eval_opaque_mip(float2 uv, float lod) {
    float4 texel = AlphaTex.SampleLevel(AlphaSamp, uv, lod);
    float a = (AlphaChannel == 0u) ? texel.r
            : (AlphaChannel == 1u) ? texel.g
            : (AlphaChannel == 2u) ? texel.b
            : texel.a;
    bool pass = (a >= Cutoff);
    return ((Flags & 1u) != 0u) ? !pass : pass;
}
bool eval_opaque(float2 uv) {
    return eval_opaque_mip(uv, 0.0f);
}
"#;

/// Emits the complete SM 6.6 HLSL compute shader for the OMM alpha-slice bake
/// pass.
pub fn emit_bake_hlsl(alpha_eval_hlsl: Option<&str>) -> String {
    let eval_fn = alpha_eval_hlsl.unwrap_or(DEFAULT_ALPHA_EVAL_HLSL);
    let eval_at_fn = if alpha_eval_hlsl.is_none() {
        "bool eval_opaque_at(float2 uv, float lod) {\n    return eval_opaque_mip(uv, lod);\n}"
    } else {
        "bool eval_opaque_at(float2 uv, float lod) {\n    return eval_opaque(uv);\n}"
    };
    format!(
        r#"// Auto-generated OMM alpha-slice bake compute shader (SM 6.6).
// Matches `larp_shader::emit::omm::micro_triangle` and `omm::bake`.

cbuffer BakeConstants : register(b0, space0) {{
    uint  TriCount;
    uint  VertexCount;
    uint  IndexWidth;
    uint  IndexByteOffset;
    uint  UvStride;
    uint  UvOffset;
    uint  Level;
    uint  Format;           // 1 = OC1_2_STATE, 2 = OC1_4_STATE
    uint  OmmStrideBytes;   // 4-byte aligned bytes per triangle OMM
    float Cutoff;
    uint  AlphaChannel;
    uint  Flags;
    uint  UvFormat;         // 0 = F32x2, 1 = F16x2, 2 = U16Unorm2, 3 = I16Snorm2
    uint  UvBufBytes;       // Valid byte length of UvBuf from its bound base
    float UvQuantScale;     // I16Snorm2 quantization multiplier (vb[124])
    float UvScaleU;         // Per-material UV transform scale U
    float UvScaleV;         // Per-material UV transform scale V
    float UvOffsetU;        // Per-material UV transform offset U
    float UvOffsetV;        // Per-material UV transform offset V
}};

ByteAddressBuffer              IndexBuf   : register(t0, space0);
ByteAddressBuffer              UvBuf      : register(t1, space0);
Texture2D<float4>              AlphaTex   : register(t2, space0);
SamplerState                   AlphaSamp  : register(s0, space0);

RWByteAddressBuffer            OutData    : register(u0, space0);
RWStructuredBuffer<uint2>      OutDescs   : register(u1, space0);
RWStructuredBuffer<int>        OutIndices : register(u2, space0);
RWByteAddressBuffer            OutStats   : register(u3, space0);

static const uint STATE_TRANSPARENT         = 0u;
static const uint STATE_OPAQUE              = 1u;
static const uint STATE_UNKNOWN_TRANSPARENT = 2u;
static const uint STATE_UNKNOWN_OPAQUE      = 3u;

static const int  SPECIAL_FULLY_TRANSPARENT = -1;
static const int  SPECIAL_FULLY_OPAQUE      = -2;

uint extract_even_bits(uint x) {{
    x &= 0x55555555u;
    x = (x | (x >> 1)) & 0x33333333u;
    x = (x | (x >> 2)) & 0x0f0f0f0fu;
    x = (x | (x >> 4)) & 0x00ff00ffu;
    x = (x | (x >> 8)) & 0x0000ffffu;
    return x;
}}

uint prefix_eor(uint x) {{
    x ^= x >> 1;
    x ^= x >> 2;
    x ^= x >> 4;
    x ^= x >> 8;
    return x;
}}

void index_to_dbary(uint index, out uint u, out uint v, out uint w) {{
    uint b0 = extract_even_bits(index);
    uint b1 = extract_even_bits(index >> 1);
    uint fx = prefix_eor(b0);
    uint fy = prefix_eor(b0 & ~b1);
    uint t  = fy ^ b1;
    u = (fx & ~t) | (b0 & ~t) | (~b0 & ~fx & t);
    v = fy ^ b0;
    w = (~fx & ~t) | (b0 & ~t) | (~b0 & fx & t);
}}

void micro_triangle(uint index, uint mask, float scale, out float2 p0, out float2 p1, out float2 p2) {{
    if (mask == 0u) {{
        p0 = float2(0.0f, 0.0f);
        p1 = float2(1.0f, 0.0f);
        p2 = float2(0.0f, 1.0f);
        return;
    }}
    uint u, v, w;
    index_to_dbary(index, u, v, w);
    uint iu = u & mask;
    uint iv = v & mask;
    uint iw = w & mask;
    bool upright = (((iu & 1u) ^ (iv & 1u) ^ (iw & 1u)) != 0u);
    if (!upright) {{
        iu += 1u;
        iv += 1u;
    }}
    float d = upright ? scale : -scale;
    float fu = (float)iu * scale;
    float fv = (float)iv * scale;
    p0 = float2(fu, fv);
    p1 = float2(fu + d, fv);
    p2 = float2(fu, fv + d);
}}

uint load_vertex_index(uint elem) {{
    uint idx = elem;
    if (IndexWidth == 4u) {{
        idx = IndexBuf.Load(IndexByteOffset + elem * 4u);
    }} else if (IndexWidth == 2u) {{
        uint byte_pos = IndexByteOffset + elem * 2u;
        uint word = IndexBuf.Load(byte_pos & ~3u);
        idx = ((byte_pos & 2u) != 0u) ? (word >> 16) : (word & 0xffffu);
    }}
    return min(idx, VertexCount - 1u);
}}

float2 load_uv(uint vertex_idx) {{
    uint elem_bytes = (UvFormat == 0u) ? 8u : 4u;
    if (UvStride == 0u || UvOffset > UvBufBytes || elem_bytes > (UvBufBytes - UvOffset)) {{
        return float2(0.0f, 0.0f);
    }}
    uint max_vert = (UvBufBytes - UvOffset - elem_bytes) / UvStride;
    uint clamped_idx = min(vertex_idx, max_vert);
    uint off = clamped_idx * UvStride + UvOffset;
    uint aligned = off & ~3u;
    bool odd = (off & 2u) != 0u;
    uint read_end = aligned + elem_bytes + (odd ? 4u : 0u);
    if (read_end < aligned || read_end > UvBufBytes) {{
        return float2(0.0f, 0.0f);
    }}
    if (UvFormat == 0u) {{
        uint2 raw = UvBuf.Load2(aligned);
        if (odd) {{
            uint tail = UvBuf.Load(aligned + 8u);
            raw = uint2((raw.x >> 16) | (raw.y << 16), (raw.y >> 16) | (tail << 16));
        }}
        return asfloat(raw);
    }}
    uint w0 = UvBuf.Load(aligned);
    uint packed = odd ? ((w0 >> 16) | (UvBuf.Load(aligned + 4u) << 16)) : w0;
    uint u0 = packed & 0xffffu;
    uint u1 = packed >> 16;
    if (UvFormat == 1u) {{
        return float2(f16tof32(u0), f16tof32(u1));
    }}
    if (UvFormat == 2u) {{
        return float2(u0, u1) * (1.0f / 65535.0f);
    }}
    int s0 = ((int)(u0 << 16)) >> 16;
    int s1 = ((int)(u1 << 16)) >> 16;
    float2 snorm_uv = max(float2(s0, s1) * (1.0f / 32767.0f), -1.0f);
    float q_scale = (UvQuantScale > 0.0f && !isnan(UvQuantScale) && !isinf(UvQuantScale)) ? UvQuantScale : 1.0f;
    return snorm_uv * q_scale;
}}

{eval_fn}

{eval_at_fn}

[numthreads({threads}, 1, 1)]
void main(uint3 dtid : SV_DispatchThreadID) {{
    uint tri = dtid.x;
    if (tri >= TriCount) {{
        return;
    }}

    uint i0 = load_vertex_index(tri * 3u + 0u);
    uint i1 = load_vertex_index(tri * 3u + 1u);
    uint i2 = load_vertex_index(tri * 3u + 2u);

    float2 uv_scale = float2(UvScaleU, UvScaleV);
    float2 uv_bias  = float2(UvOffsetU, UvOffsetV);
    float2 uv0 = load_uv(i0) * uv_scale + uv_bias;
    float2 uv1 = load_uv(i1) * uv_scale + uv_bias;
    float2 uv2 = load_uv(i2) * uv_scale + uv_bias;
    float2 e1 = uv1 - uv0;
    float2 e2 = uv2 - uv0;

    bool uv_uncertain = ((Flags & 2u) != 0u)
        || (UvFormat == 3u && (!(UvQuantScale > 0.0f) || isnan(UvQuantScale) || isinf(UvQuantScale)))
        || isnan(UvScaleU) || isnan(UvScaleV) || isnan(UvOffsetU) || isnan(UvOffsetV)
        || isinf(UvScaleU) || isinf(UvScaleV) || isinf(UvOffsetU) || isinf(UvOffsetV)
        || (UvScaleU == 0.0f) || (UvScaleV == 0.0f);

    uint  count          = 1u << (2u * Level);
    uint  mask           = (1u << Level) - 1u;
    float scale          = rcp((float)(1u << Level));
    bool  four_state     = (Format == 2u);
    uint  bits_per_state = four_state ? 2u : 1u;
    uint  base_byte      = tri * OmmStrideBytes;

    uint  tex_w = 1u, tex_h = 1u, tex_mips = 1u;
    AlphaTex.GetDimensions(0, tex_w, tex_h, tex_mips);
    float texel_span = max(length(e1), length(e2)) * (float)max(tex_w, tex_h) * scale;
    float max_mip    = (float)max(tex_mips, 1u) - 1.0f;
    float coarse_mip = min(max_mip, max(3.0f, log2(max(texel_span, 1.0f))));
    uint  local_mip_disagree = 0u;

    bool all_opaque = true;
    bool all_clear  = true;

    uint cur_word     = 0u;
    uint cur_word_idx = 0u;

    for (uint m = 0u; m < count; ++m) {{
        float2 b0, b1, b2;
        micro_triangle(m, mask, scale, b0, b1, b2);
        float2 bc = (b0 + b1 + b2) * (1.0f / 3.0f);

        float2 p_c = uv0 + e1 * bc.x + e2 * bc.y;
        float2 p_0 = uv0 + e1 * b0.x + e2 * b0.y;
        float2 p_1 = uv0 + e1 * b1.x + e2 * b1.y;
        float2 p_2 = uv0 + e1 * b2.x + e2 * b2.y;

        bool oc = eval_opaque_at(p_c, 0.0f);
        bool o0 = eval_opaque_at(p_0, 0.0f);
        bool o1 = eval_opaque_at(p_1, 0.0f);
        bool o2 = eval_opaque_at(p_2, 0.0f);

        bool m0_opaque = oc && o0 && o1 && o2;
        bool m0_clear  = !oc && !o0 && !o1 && !o2;

        bool cc = four_state ? eval_opaque_at(p_c, coarse_mip) : oc;
        bool c0 = four_state ? eval_opaque_at(p_0, coarse_mip) : o0;
        bool c1 = four_state ? eval_opaque_at(p_1, coarse_mip) : o1;
        bool c2 = four_state ? eval_opaque_at(p_2, coarse_mip) : o2;

        bool mc_opaque = cc && c0 && c1 && c2;
        bool mc_clear  = !cc && !c0 && !c1 && !c2;

        bool both_opaque = m0_opaque && mc_opaque;
        bool both_clear  = m0_clear && mc_clear;

        uint s;
        if (uv_uncertain && four_state) {{
            s = oc ? STATE_UNKNOWN_OPAQUE : STATE_UNKNOWN_TRANSPARENT;
        }} else if (both_opaque) {{
            s = STATE_OPAQUE;
        }} else if (both_clear) {{
            s = STATE_TRANSPARENT;
        }} else if (four_state) {{
            if ((m0_opaque && !mc_opaque) || (m0_clear && !mc_clear)) {{
                ++local_mip_disagree;
            }}
            s = oc ? STATE_UNKNOWN_OPAQUE : STATE_UNKNOWN_TRANSPARENT;
        }} else {{
            s = oc ? STATE_OPAQUE : STATE_TRANSPARENT;
        }}

        all_opaque = all_opaque && (s == STATE_OPAQUE);
        all_clear  = all_clear  && (s == STATE_TRANSPARENT);

        uint bit_pos  = m * bits_per_state;
        uint word_idx = bit_pos >> 5;
        uint bit_off  = bit_pos & 31u;

        if (word_idx != cur_word_idx) {{
            OutData.Store(base_byte + cur_word_idx * 4u, cur_word);
            cur_word = 0u;
            cur_word_idx = word_idx;
        }}
        cur_word |= (s << bit_off);
    }}
    OutData.Store(base_byte + cur_word_idx * 4u, cur_word);

    uint level_and_format = (Level & 0xffffu) | ((Format & 0xffffu) << 16);
    OutDescs[tri] = uint2(base_byte, level_and_format);

    if (all_opaque && !uv_uncertain) {{
        OutIndices[tri] = SPECIAL_FULLY_OPAQUE;
    }} else if (all_clear && !uv_uncertain) {{
        OutIndices[tri] = SPECIAL_FULLY_TRANSPARENT;
    }} else {{
        OutIndices[tri] = (int)tri;
    }}

    uint wave_disagree = WaveActiveSum(local_mip_disagree);
    if (WaveIsFirstLane() && wave_disagree != 0u) {{
        OutStats.InterlockedAdd(0u, wave_disagree);
    }}
}}
"#,
        eval_fn = eval_fn,
        eval_at_fn = eval_at_fn,
        threads = OMM_BAKE_THREADS,
    )
}

/// Reads the optional `LARP_RT_OMM_LEVEL`
/// environment override once and caches it.
pub fn configured_level() -> u32 {
    static LEVEL: OnceLock<u32> = OnceLock::new();
    *LEVEL.get_or_init(|| {
        std::env::var("LARP_RT_OMM_LEVEL")
            .ok()
            .and_then(|v| v.parse::<u32>().ok())
            .map_or(DEFAULT_OMM_LEVEL, |l| l.min(MAX_GPU_BAKE_LEVEL))
    })
}

/// Reads the optional `LARP_RT_OMM_FORMAT`
/// environment override once and caches it (`"2"` / `"2state"` =>
/// `Format::TwoState`, default `Format::FourState`: a micro-triangle whose samples
/// disagree stays unknown and the shader tests its texture as without micromaps, so
/// the picture is the same; two states settle it by one sample).
pub fn configured_format() -> Format {
    static FORMAT: OnceLock<Format> = OnceLock::new();
    *FORMAT.get_or_init(|| {
        let val = std::env::var("LARP_RT_OMM_FORMAT")
            .ok();
        match val.as_deref() {
            Some("2" | "2state" | "two") => Format::TwoState,
            _ => Format::FourState,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bake_constants_match_root_constant_count() {
        assert_eq!(DEFAULT_OMM_LEVEL, 2);
        assert_eq!(std::mem::size_of::<BakeConstants>(), 76);
        assert_eq!(BakeConstants::NUM_32BIT_VALUES, 19);
        let mut c = BakeConstants::new(100, 300, 2, 0, 32, 12, DEFAULT_OMM_LEVEL, Format::TwoState, 0.5);
        c.uv_buf_bytes = 9600;
        c.uv_quant_scale = 8.0;
        c.uv_xform = [2.0, 3.0, 0.25, -0.5];
        assert_eq!(c.omm_stride_bytes, 4);
        assert_eq!(c.as_u32_slice()[9], 0.5f32.to_bits());
        assert_eq!(c.as_u32_slice()[12], UvFormat::F32x2 as u32);
        assert_eq!(c.as_u32_slice()[13], 9600);
        assert_eq!(c.as_u32_slice()[14], 8.0f32.to_bits());
        assert_eq!(c.as_u32_slice()[15], 2.0f32.to_bits());
        assert_eq!(c.as_u32_slice()[16], 3.0f32.to_bits());
        assert_eq!(c.as_u32_slice()[17], 0.25f32.to_bits());
        assert_eq!(c.as_u32_slice()[18], (-0.5f32).to_bits());
    }

    #[test]
    fn emitted_hlsl_supports_packed_uv_formats() {
        let src = emit_bake_hlsl(None);
        assert!(src.contains("uint  UvFormat;"));
        assert!(src.contains("uint  UvBufBytes;"));
        assert!(src.contains("float UvQuantScale;"));
        assert!(src.contains("float UvScaleU;"));
        assert!(src.contains("float UvScaleV;"));
        assert!(src.contains("float UvOffsetU;"));
        assert!(src.contains("float UvOffsetV;"));
        assert!(src.contains("read_end > UvBufBytes"));
        assert!(src.contains("f16tof32"));
        assert!(src.contains("oc ? STATE_UNKNOWN_OPAQUE : STATE_UNKNOWN_TRANSPARENT"));
        assert!(src.contains("all_opaque && !uv_uncertain"));
        assert!(src.contains("all_clear && !uv_uncertain"));
    }

    #[test]
    fn cbuffer_uses_only_32bit_scalars_matching_rust_constants() {
        let src = emit_bake_hlsl(None);
        let start = src.find("cbuffer BakeConstants").expect("cbuffer start");
        let open = src[start..].find('{').expect("cbuffer open") + start + 1;
        let close = src[open..].find("};").expect("cbuffer close") + open;
        let body = &src[open..close];
        let mut fields = 0u32;
        for raw_line in body.lines() {
            let line = raw_line.split("//").next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            assert!(
                line.starts_with("uint ") || line.starts_with("float "),
                "non-32-bit scalar cbuffer member risks HLSL 16-byte padding: {line}"
            );
            assert!(
                !line.contains("float2")
                    && !line.contains("float3")
                    && !line.contains("float4")
                    && !line.contains("uint2")
                    && !line.contains("uint3")
                    && !line.contains("uint4"),
                "vector cbuffer member breaks tight dword packing: {line}"
            );
            fields += 1;
        }
        assert_eq!(fields, BakeConstants::NUM_32BIT_VALUES);
    }

    #[test]
    fn emitted_hlsl_contains_bird_curve_and_entry_point() {
        let src = emit_bake_hlsl(None);
        assert!(src.contains("void index_to_dbary"));
        assert!(src.contains("void micro_triangle"));
        assert!(src.contains("void main(uint3 dtid : SV_DispatchThreadID)"));
        assert!(src.contains("SPECIAL_FULLY_OPAQUE"));
        assert!(src.contains("SPECIAL_FULLY_TRANSPARENT"));
    }

    #[test]
    fn two_state_never_emits_unknown_states() {
        let src = emit_bake_hlsl(None);
        let four_idx = src.find("} else if (four_state) {").expect("four_state branch");
        let else_idx = src[four_idx..].find("} else {").expect("two_state branch") + four_idx;
        let end_idx = src[else_idx..].find("all_opaque").expect("end of state match") + else_idx;
        assert!(src[four_idx..else_idx].contains("STATE_UNKNOWN_OPAQUE"));
        assert!(src[else_idx..end_idx].contains("STATE_OPAQUE : STATE_TRANSPARENT"));
        assert!(!src[else_idx..end_idx].contains("STATE_UNKNOWN"));
    }

    #[test]
    fn custom_alpha_slice_hook_is_inlined() {
        let custom = "bool eval_opaque(float2 uv) { return uv.x < Cutoff; }";
        let src = emit_bake_hlsl(Some(custom));
        assert!(src.contains("return uv.x < Cutoff;"));
        assert!(!src.contains("AlphaTex.SampleLevel"));
    }

    #[test]
    fn dual_mip_check_emits_coarse_lod_and_mip_disagree_stats() {
        let src = emit_bake_hlsl(None);
        assert!(src.contains("AlphaTex.GetDimensions(0, tex_w, tex_h, tex_mips);"));
        assert!(src.contains("float coarse_mip = min(max_mip, max(3.0f, log2(max(texel_span, 1.0f))));"));
        assert!(src.contains("eval_opaque_at(p_c, 0.0f)"));
        assert!(src.contains("eval_opaque_at(p_c, coarse_mip)"));
        assert!(src.contains("OutStats.InterlockedAdd(0u, wave_disagree);"));
        assert_eq!(BakeConstants::NUM_32BIT_VALUES, 19);
    }
}
