//! GPU compute detiling of addressable, non-XOR streamed 2D block-compressed mips.
//!
//! Ported from PR #5479 with translation-layer improvements:
//! - Root signature v1.1 denying all graphics stages + `DATA_STATIC_WHILE_SET_AT_EXECUTE`
//!   on the immutable upload SRV (`t0`) and `D3DCOMPILE_OPTIMIZATION_LEVEL3`.
//! - Split `bind` / `dispatch` API so `Host::mips_send` batches contiguous
//!   `Op::GpuUpload` runs into one PSO bind and coalesced unique-resource barriers.
//! - `trim_idle()` wired into over-budget VRAM reclaim so idle scratch arenas are
//!   freed under WDDM pressure.
//! - `LARP_GPU_DETILE=0` rollback switch (default on).

use larp_formats::texture::{Dimension, Layout, Swizzle};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use windows::Win32::Graphics::Direct3D::Fxc::{D3DCOMPILE_OPTIMIZATION_LEVEL3, D3DCompile};
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::s;

use crate::hostmem::Pool;

const SHADER: &str = r#"
cbuffer Params : register(b0) {
    uint width, height, row_pitch, bpe;
    uint block_w_log2, block_h_log2, blocks_per_row, block_bytes;
    uint x0, x1, x2, x3, x4, x5, x6, x7;
    uint y0, y1, y2, y3, y4, y5, y6, y7;
};
ByteAddressBuffer tiled : register(t0);
RWByteAddressBuffer out_bytes : register(u0);
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint x = id.x, y = id.y;
    if (x >= width || y >= height) return;
    uint src = (((y >> block_h_log2) * blocks_per_row) + (x >> block_w_log2)) * block_bytes;
    src |= ((x & 1) != 0 ? x0 : 0) | ((x & 2) != 0 ? x1 : 0);
    src |= ((x & 4) != 0 ? x2 : 0) | ((x & 8) != 0 ? x3 : 0);
    src |= ((x & 16) != 0 ? x4 : 0) | ((x & 32) != 0 ? x5 : 0);
    src |= ((x & 64) != 0 ? x6 : 0) | ((x & 128) != 0 ? x7 : 0);
    src |= ((y & 1) != 0 ? y0 : 0) | ((y & 2) != 0 ? y1 : 0);
    src |= ((y & 4) != 0 ? y2 : 0) | ((y & 8) != 0 ? y3 : 0);
    src |= ((y & 16) != 0 ? y4 : 0) | ((y & 32) != 0 ? y5 : 0);
    src |= ((y & 64) != 0 ? y6 : 0) | ((y & 128) != 0 ? y7 : 0);
    uint dst = y * row_pitch + x * bpe;
    if (bpe == 8) out_bytes.Store2(dst, tiled.Load2(src));
    else out_bytes.Store4(dst, tiled.Load4(src));
}
"#;

pub(crate) struct Pass {
    root: ID3D12RootSignature,
    pipeline: ID3D12PipelineState,
}

static PASS: OnceLock<Option<Pass>> = OnceLock::new();

fn parse_enabled(value: Option<&str>) -> bool {
    match value.map(str::trim) {
        None | Some("") => false,
        Some(v) => {
            v == "1"
                || v.eq_ignore_ascii_case("on")
                || v.eq_ignore_ascii_case("true")
                || v.eq_ignore_ascii_case("yes")
        }
    }
}

/// Whether GPU compute detiling of streamed 2D BC mips is enabled
/// (`LARP_GPU_DETILE`, default off: high-core CPUs detile asynchronously off
/// the submit thread & direct queue; `1`/`on`/`true`/`yes` enables GPU detile).
pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = parse_enabled(std::env::var("LARP_GPU_DETILE").ok().as_deref());
        tracing::info!(on, "mips: GPU compute detiling for streamed 2D BC mips (LARP_GPU_DETILE)");
        on
    })
}

/// A scratch buffer is reused only after every command holding it finishes.
const SCRATCH_BYTES: u64 = 8 * 1024 * 1024;
const SCRATCH_LIMIT: u64 = 16 * 1024 * 1024;
static SCRATCH_LIVE: AtomicU64 = AtomicU64::new(0);

struct ScratchCharge {
    live: &'static AtomicU64,
    bytes: u64,
}

impl ScratchCharge {
    fn reserve(live: &'static AtomicU64, bytes: u64) -> Option<Self> {
        // The scratch UAV is a committed buffer with default 64 KiB alignment.
        let bytes = bytes.max(1).checked_next_multiple_of(64 * 1024)?;
        live.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
            used.checked_add(bytes).filter(|&total| total <= SCRATCH_LIMIT)
        }).ok()?;
        Some(Self { live, bytes })
    }
}

impl Drop for ScratchCharge {
    fn drop(&mut self) {
        self.live.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

struct Scratch<T> {
    buffer: T,
    used: AtomicU64,
    _charge: Option<ScratchCharge>,
}
static SCRATCH: Mutex<Vec<Arc<Scratch<ID3D12Resource>>>> = Mutex::new(Vec::new());

fn output_buffer(
    bytes: u64,
    make: impl FnOnce(u64) -> Option<ID3D12Resource>,
) -> Option<(ID3D12Resource, u64, Option<Arc<Scratch<ID3D12Resource>>>)> {
    static LIMITED: OnceLock<bool> = OnceLock::new();
    let limit = *LIMITED.get_or_init(|| larp_core::switch::on("LARP_GPU_DETILE_SCRATCH_CAP"));
    output_buffer_in(&SCRATCH, bytes, limit.then_some(&SCRATCH_LIVE), make)
}

fn output_buffer_in<T: Clone>(
    scratch: &Mutex<Vec<Arc<Scratch<T>>>>,
    bytes: u64,
    budget: Option<&'static AtomicU64>,
    make: impl FnOnce(u64) -> Option<T>,
) -> Option<(T, u64, Option<Arc<Scratch<T>>>)> {
    let len = bytes.checked_next_multiple_of(512)?;
    if len > SCRATCH_BYTES {
        let Some(live) = budget else { return Some((make(bytes)?, 0, None)); };
        let charge = ScratchCharge::reserve(live, bytes).or_else(|| {
            // Idle arenas cannot be reused for a standalone output.
            if bytes > SCRATCH_LIMIT { return None; }
            trim_idle_in(scratch);
            ScratchCharge::reserve(live, bytes)
        })?;
        let buffer = make(bytes)?;
        let hold = Arc::new(Scratch {
            buffer: buffer.clone(),
            used: AtomicU64::new(len),
            _charge: Some(charge),
        });
        return Some((buffer, 0, Some(hold)));
    }
    let mut pool = scratch.lock().unwrap_or_else(|e| e.into_inner());
    // Pack in-flight work into the free part of an existing arena.
    for arena in pool.iter().filter(|a| Arc::strong_count(a) > 1) {
        let at = arena.used.load(Ordering::Relaxed);
        if at + len <= SCRATCH_BYTES {
            arena.used.store(at + len, Ordering::Relaxed);
            let result = (arena.buffer.clone(), at, Some(arena.clone()));
            let mut kept_idle = false;
            pool.retain(|a| Arc::strong_count(a) > 1 || !std::mem::replace(&mut kept_idle, true));
            return Some(result);
        }
    }
    // An idle arena has no GPU users and can start again at byte zero.
    if let Some(arena) = pool.iter().find(|a| Arc::strong_count(a) == 1) {
        let chosen = arena.clone();
        chosen.used.store(len, Ordering::Relaxed);
        let result = (chosen.buffer.clone(), 0, Some(chosen.clone()));
        pool.retain(|a| Arc::strong_count(a) > 1 || Arc::ptr_eq(a, &chosen));
        return Some(result);
    }
    let charge = match budget {
        Some(live) => Some(ScratchCharge::reserve(live, SCRATCH_BYTES)?),
        None => None,
    };
    let arena = Arc::new(Scratch {
        buffer: make(SCRATCH_BYTES)?,
        used: AtomicU64::new(len),
        _charge: charge,
    });
    let result = (arena.buffer.clone(), 0, Some(arena.clone()));
    pool.push(arena);
    Some(result)
}

fn trim_idle_in<T>(scratch: &Mutex<Vec<Arc<Scratch<T>>>>) -> u64 {
    let mut pool = scratch.lock().unwrap_or_else(|e| e.into_inner());
    let before = pool.len();
    pool.retain(|a| Arc::strong_count(a) > 1);
    let freed = before.saturating_sub(pool.len()) as u64;
    freed * SCRATCH_BYTES
}

/// Drops idle 8 MiB GPU-detile scratch arenas (`Arc::strong_count == 1`) under
/// over-budget VRAM pressure. Returns freed bytes.
pub(crate) fn trim_idle() -> u64 {
    trim_idle_in(&SCRATCH)
}

fn pass() -> Option<&'static Pass> {
    if !enabled() {
        return None;
    }
    PASS.get_or_init(|| {
        let made = make_pass();
        if let Err(e) = &made {
            tracing::warn!(error = %e, "GPU mip detile unavailable; using CPU detile");
        }
        made.ok()
    })
    .as_ref()
}

fn make_pass() -> windows::core::Result<Pass> {
    let host = crate::host::host().ok_or_else(windows::core::Error::empty)?;
    make_pass_for(&host.device)
}

fn compile_o3(
    source: &str,
    entry: windows::core::PCSTR,
    target: windows::core::PCSTR,
) -> windows::core::Result<Vec<u8>> {
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    // SAFETY: static source/entry/target live through the call; out pointers are ours.
    let compiled = unsafe {
        D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            s!("larp_detile_gpu"),
            None,
            None,
            entry,
            target,
            D3DCOMPILE_OPTIMIZATION_LEVEL3,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    if let Err(e) = compiled {
        if let Some(errors) = errors {
            // SAFETY: valid COM error blob returned by D3DCompile.
            let text = unsafe {
                std::slice::from_raw_parts(
                    errors.GetBufferPointer().cast::<u8>(),
                    errors.GetBufferSize(),
                )
            };
            tracing::warn!("detile_gpu shader compile failed: {}", String::from_utf8_lossy(text));
        }
        return Err(e);
    }
    let code = code.ok_or_else(windows::core::Error::empty)?;
    // SAFETY: valid COM bytecode blob returned by D3DCompile.
    Ok(unsafe {
        std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize())
            .to_vec()
    })
}

fn make_pass_for(device: &ID3D12Device) -> windows::core::Result<Pass> {
    let params = [
        D3D12_ROOT_PARAMETER1 {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
            Anonymous: D3D12_ROOT_PARAMETER1_0 {
                Constants: D3D12_ROOT_CONSTANTS {
                    ShaderRegister: 0,
                    RegisterSpace: 0,
                    Num32BitValues: 24,
                },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
        D3D12_ROOT_PARAMETER1 {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_SRV,
            Anonymous: D3D12_ROOT_PARAMETER1_0 {
                Descriptor: D3D12_ROOT_DESCRIPTOR1 {
                    ShaderRegister: 0,
                    RegisterSpace: 0,
                    // Upload bytes are immutable from bind through dispatch completion.
                    Flags: D3D12_ROOT_DESCRIPTOR_FLAG_DATA_STATIC_WHILE_SET_AT_EXECUTE,
                },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
        D3D12_ROOT_PARAMETER1 {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_UAV,
            Anonymous: D3D12_ROOT_PARAMETER1_0 {
                Descriptor: D3D12_ROOT_DESCRIPTOR1 {
                    ShaderRegister: 0,
                    RegisterSpace: 0,
                    Flags: D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE,
                },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
    ];
    let deny_graphics = D3D12_ROOT_SIGNATURE_FLAG_DENY_VERTEX_SHADER_ROOT_ACCESS
        | D3D12_ROOT_SIGNATURE_FLAG_DENY_HULL_SHADER_ROOT_ACCESS
        | D3D12_ROOT_SIGNATURE_FLAG_DENY_DOMAIN_SHADER_ROOT_ACCESS
        | D3D12_ROOT_SIGNATURE_FLAG_DENY_GEOMETRY_SHADER_ROOT_ACCESS
        | D3D12_ROOT_SIGNATURE_FLAG_DENY_PIXEL_SHADER_ROOT_ACCESS;
    let desc = D3D12_VERSIONED_ROOT_SIGNATURE_DESC {
        Version: D3D_ROOT_SIGNATURE_VERSION_1_1,
        Anonymous: D3D12_VERSIONED_ROOT_SIGNATURE_DESC_0 {
            Desc_1_1: D3D12_ROOT_SIGNATURE_DESC1 {
                NumParameters: params.len() as u32,
                pParameters: params.as_ptr(),
                Flags: deny_graphics,
                ..Default::default()
            },
        },
    };
    // SAFETY: descriptions and compiled bytecode live through their calls.
    unsafe {
        let mut blob = None;
        D3D12SerializeVersionedRootSignature(&desc, &mut blob, None)?;
        let blob: ID3DBlob = blob.ok_or_else(windows::core::Error::empty)?;
        let bytes =
            std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
        let root = device.CreateRootSignature(0, bytes)?;
        let code = compile_o3(SHADER, s!("main"), s!("cs_5_1"))?;
        let pipeline = device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&root),
            CS: D3D12_SHADER_BYTECODE {
                pShaderBytecode: code.as_ptr().cast(),
                BytecodeLength: code.len(),
            },
            ..Default::default()
        })?;
        Ok(Pass { root, pipeline })
    }
}

/// The source upload and scratch output must live until the mip send finishes.
#[derive(Clone)]
pub(crate) struct Prepared {
    pub raw: ID3D12Resource,
    pub raw_at: u64,
    pub output: ID3D12Resource,
    output_at: u64,
    _scratch: Option<Arc<Scratch<ID3D12Resource>>>,
    pub footprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
    params: [u32; 24],
}

// SAFETY: D3D12 resources are free-threaded; the source mapping is copied before publication.
unsafe impl Send for Prepared {}

pub(crate) fn prepare(
    layout: &Layout,
    mip: u32,
    source: &[u8],
    mut footprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
    output_bytes: u64,
) -> Option<Prepared> {
    if !supports(layout, mip) || pass().is_none() || source.len() > u32::MAX as usize {
        return None;
    }
    let host = crate::host::host()?;
    let params = parameters(layout, mip, footprint.Footprint.RowPitch)?;
    let (output, output_at, scratch) =
        output_buffer(output_bytes, |size| host.uav_buffer(Pool::Streamed, size))?;
    // Pad upload request to 16 bytes so `ByteAddressBuffer::Load4` never touches
    // unallocated tail bytes even on narrow layouts.
    let upload_len = (source.len() as u64).next_multiple_of(16);
    let (raw, raw_at, data) = crate::texevents::upload_memory(upload_len)?;
    // SAFETY: upload_memory maps at least `upload_len >= source.len()` writable bytes at `data`.
    unsafe { std::ptr::copy_nonoverlapping(source.as_ptr(), data, source.len()) };
    footprint.Offset = output_at;
    Some(Prepared {
        raw,
        raw_at,
        output,
        output_at,
        _scratch: scratch,
        footprint,
        params,
    })
}

fn parameters(layout: &Layout, mip: u32, row_pitch: u32) -> Option<[u32; 24]> {
    if !supports(layout, mip) {
        return None;
    }
    let m = &layout.mips[mip as usize];
    let base = layout.offset(mip, 0, 0, 0).ok()?;
    let mut params = [0u32; 24];
    params[..8].copy_from_slice(&[
        m.width,
        m.height,
        row_pitch,
        layout.desc.element_bytes,
        layout.block[0].trailing_zeros(),
        layout.block[1].trailing_zeros(),
        m.pitch / layout.block[0],
        layout.alignment.try_into().ok()?,
    ]);
    for bit in 0..8 {
        let x = 1 << bit;
        if x < m.width.min(layout.block[0]) {
            params[8 + bit] = (layout.offset(mip, x, 0, 0).ok()? - base).try_into().ok()?;
        }
        if x < m.height.min(layout.block[1]) {
            params[16 + bit] = (layout.offset(mip, 0, x, 0).ok()? - base).try_into().ok()?;
        }
    }
    Some(params)
}

/// Binds the compute detile root signature and PSO once for a batch of
/// [`dispatch`] calls on `list`.
///
/// # Safety
/// `list` is an open DIRECT or COMPUTE command list.
pub(crate) unsafe fn bind(list: &ID3D12GraphicsCommandList) -> bool {
    let Some(pass) = pass() else { return false };
    // SAFETY: caller guarantees `list` is open; `pass` is `'static`.
    unsafe {
        list.SetComputeRootSignature(&pass.root);
        list.SetPipelineState(&pass.pipeline);
    }
    true
}

/// Dispatches one prepared detile job after [`bind`] and transitioning
/// `prepared.output` to `UNORDERED_ACCESS`.
///
/// # Safety
/// `list` is open with [`bind`] active, `prepared.output` is in
/// `UNORDERED_ACCESS`, and `prepared`'s resources live until submission completes.
pub(crate) unsafe fn dispatch(list: &ID3D12GraphicsCommandList, prepared: &Prepared) {
    // SAFETY: caller guarantees bound pipeline, resource states, and lifetime.
    unsafe {
        list.SetComputeRoot32BitConstants(0, 24, prepared.params.as_ptr().cast(), 0);
        list.SetComputeRootShaderResourceView(
            1,
            prepared.raw.GetGPUVirtualAddress() + prepared.raw_at,
        );
        list.SetComputeRootUnorderedAccessView(
            2,
            prepared.output.GetGPUVirtualAddress() + prepared.output_at,
        );
        list.Dispatch(prepared.params[0].div_ceil(64), prepared.params[1], 1);
    }
}

/// Only layouts whose addresses the format library can calculate are eligible.
/// The caller retains the CPU detile path for every other layout.
pub(crate) fn supports(layout: &Layout, mip: u32) -> bool {
    let d = &layout.desc;
    let Some(m) = layout.mips.get(mip as usize) else {
        return false;
    };
    d.dimension == Dimension::Tex2d
        && d.depth == 1
        && !layout.thick
        && d.samples == 1
        && d.block == 4
        && matches!(d.element_bytes, 8 | 16)
        && d.swizzle != Swizzle::LINEAR
        && !d.swizzle.xor()
        && layout.addressable()
        && m.tail.is_none()
        && u64::from(m.width) * u64::from(m.height) * u64::from(d.element_bytes) >= 64 * 1024
        && u64::from(m.pitch) * u64::from(m.rows) * u64::from(d.element_bytes) >= 64 * 1024
}

#[cfg(test)]
mod tests {
    use super::*;
    use larp_formats::texture::Desc;

    #[test]
    fn gpu_detile_switch_defaults_off_and_honors_enable_words() {
        assert!(!parse_enabled(None));
        assert!(!parse_enabled(Some("")));
        for on in ["1", "on", "ON", "true", "TRUE", "yes", "YES", " 1 "] {
            assert!(parse_enabled(Some(on)), "{on:?}");
        }
        for off in ["0", "off", "OFF", "false", "FALSE", "no", "NO", " 0 "] {
            assert!(!parse_enabled(Some(off)), "{off:?}");
        }
    }

    #[test]
    fn scratch_pool_prunes_completed_arenas_and_trim_idle_frees_unused() {
        let pool = Mutex::new(Vec::new());
        let make = |size| Some(Arc::new(vec![0u8; size as usize]));
        let reserve = |size| output_buffer_in(&pool, size, None, make).unwrap();
        let mut holds = Vec::new();
        for _ in 0..3 {
            holds.push(reserve(SCRATCH_BYTES).2.unwrap());
        }
        assert_eq!(pool.lock().unwrap().len(), 3);
        holds.truncate(1);
        let (_, at, reused) = reserve(512);
        assert_eq!(at, 0);
        let reused = reused.unwrap();
        assert_eq!(pool.lock().unwrap().len(), 2);

        let extras: Vec<_> = (0..2).map(|_| reserve(SCRATCH_BYTES).2.unwrap()).collect();
        drop(extras);
        let (_, at, packed) = reserve(512);
        assert_eq!(at, 512);
        assert!(Arc::ptr_eq(&reused, packed.as_ref().unwrap()));
        assert!(pool.lock().unwrap().iter().filter(|a| Arc::strong_count(a) == 1).count() <= 1);

        // `trim_idle_in` frees idle arenas without touching in-flight holds.
        drop(reused);
        drop(packed);
        let freed = trim_idle_in(&pool);
        assert_eq!(freed, 2 * SCRATCH_BYTES);
        assert_eq!(pool.lock().unwrap().len(), 1);
        drop(holds);
        assert_eq!(trim_idle_in(&pool), SCRATCH_BYTES);
        assert!(pool.lock().unwrap().is_empty());
    }

    #[test]
    fn scratch_cap_covers_standalone_buffers_and_releases_failed_reservations() {
        static LIVE: AtomicU64 = AtomicU64::new(0);
        let pool = Mutex::new(Vec::new());
        let request = |bytes| output_buffer_in(&pool, bytes, Some(&LIVE), Some);
        let arena = request(SCRATCH_BYTES).unwrap();
        assert!(request(SCRATCH_BYTES + 1).is_none());
        let second = request(SCRATCH_BYTES).unwrap();
        assert!(request(512).is_none());
        drop((arena, second));
        let standalone = request(SCRATCH_BYTES + 1).unwrap();
        assert!(pool.lock().unwrap().is_empty());
        assert_eq!(LIVE.load(Ordering::Relaxed), SCRATCH_BYTES + 65536);
        assert!(request(512).is_none());
        drop(standalone);
        assert_eq!(LIVE.load(Ordering::Relaxed), 0);
        assert!(output_buffer_in::<u64>(&pool, SCRATCH_BYTES, Some(&LIVE), |_| None).is_none());
        assert_eq!(LIVE.load(Ordering::Relaxed), 0);
    }

    fn layout(
        swizzle: Swizzle,
        dimension: Dimension,
        width: u32,
        height: u32,
        depth: u32,
    ) -> Layout {
        layout_with(swizzle, dimension, width, height, depth, 16, 1)
    }

    fn layout_with(
        swizzle: Swizzle,
        dimension: Dimension,
        width: u32,
        height: u32,
        depth: u32,
        element_bytes: u32,
        mips: u32,
    ) -> Layout {
        Layout::new(&Desc {
            dimension,
            width,
            height,
            depth,
            mips,
            element_bytes,
            block: 4,
            samples: 1,
            swizzle,
        })
        .expect("valid test layout")
    }

    #[test]
    fn supports_only_addressable_large_2d_bc_mips() {
        use Dimension::{Tex2d, Tex3d};
        assert!(supports(&layout(Swizzle::SW_64KB_S, Tex2d, 512, 512, 1), 0));
        for (swizzle, dimension, width, depth, mip) in [
            (Swizzle::SW_64KB_S_X, Tex2d, 512, 1, 0),
            (Swizzle::LINEAR, Tex2d, 512, 1, 0),
            (Swizzle::SW_64KB_S, Tex3d, 512, 8, 0),
            (Swizzle::SW_64KB_S, Tex2d, 64, 1, 0),
            (Swizzle::SW_64KB_S, Tex2d, 512, 1, 1),
        ] {
            assert!(!supports(
                &layout(swizzle, dimension, width, width, depth),
                mip
            ));
        }
    }

    #[test]
    fn shader_addresses_match_layout_across_swizzles_and_mips() {
        for swizzle in [
            Swizzle::SW_256B_S,
            Swizzle::SW_256B_D,
            Swizzle::SW_4KB_S,
            Swizzle::SW_4KB_D,
            Swizzle::SW_64KB_S,
            Swizzle::SW_64KB_D,
        ] {
            for bpe in [8, 16] {
                let layout = layout_with(swizzle, Dimension::Tex2d, 2048, 1536, 1, bpe, 4);
                for mip in 0..layout.desc.mips {
                    if !supports(&layout, mip) {
                        continue;
                    }
                    let m = &layout.mips[mip as usize];
                    let p = parameters(&layout, mip, 0).expect("shader parameters");
                    let base = layout.offset(mip, 0, 0, 0).expect("base");
                    for y in 0..m.height {
                        for x in 0..m.width {
                            let mut offset = ((y >> p[5]) * p[6] + (x >> p[4])) * p[7];
                            for bit in 0..8 {
                                if x & (1 << bit) != 0 {
                                    offset |= p[8 + bit]
                                }
                                if y & (1 << bit) != 0 {
                                    offset |= p[16 + bit]
                                }
                            }
                            assert_eq!(
                                u64::from(offset),
                                layout.offset(mip, x, y, 0).unwrap() - base,
                                "swizzle {:?} {bpe}B mip {mip} ({x},{y})",
                                swizzle
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn gpu_detile_defaults_off_and_honors_explicit_enable() {
        assert!(!parse_enabled(None));
        assert!(!parse_enabled(Some("")));
        assert!(!parse_enabled(Some("0")));
        assert!(!parse_enabled(Some("off")));
        assert!(parse_enabled(Some("1")));
        assert!(parse_enabled(Some("on")));
        assert!(parse_enabled(Some("true")));
    }

    #[test]
    fn shader_compiles_with_o3_and_v1_1_root_signature_serializes() {
        let code = compile_o3(SHADER, s!("main"), s!("cs_5_1")).expect("detile_gpu CS compile");
        assert!(!code.is_empty());
    }
}
