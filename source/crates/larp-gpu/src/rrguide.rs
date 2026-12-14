//! DLSS Ray Reconstruction's guides from the title's G-buffer
//! (`LARP_RAY_RECONSTRUCTION`, [`crate::dlss`]).
//!
//! **Finding the G-buffer.** The title's G-buffer passes bind six targets
//! of fixed formats ([`SIGNATURE`]: found in the pipeline cache, 5,450
//! pipelines; `docs/ray-reconstruction.md`). Each bind of targets is
//! offered to [`note_targets`] (`crate::draw`, only while [`capturing`]):
//! a bind of that signature notes its targets 0 and 1 for the frame; a
//! later bind that writes either of them as a target of another set is
//! noted with its formats and said once (decals may draw into a G-buffer;
//! a pass that reuses the targets for something else would make the guides
//! wrong: which it is, is not yet known).
//!
//! **The guides.** At the upscaler's dispatch, [`prepare`] records a compute
//! pass (`rrguide.hlsl`) on the dispatch's host list that unpacks those two
//! targets into what RR reads: normals with linear roughness in `.w`
//! (packed mode), diffuse and specular albedo, at the render size;
//! `crate::dlss` hands them to NGX's Ray Reconstruction feature in place of
//! Super Resolution.
//!
//! Not yet verified in the title (WET CLAY): that targets 0 and 1 still hold
//! the frame's G-buffer at the upscaler's dispatch, the normal's space
//! (world, as the decode gives it), and the specular albedo (a dielectric
//! estimate: no metalness channel is known).

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::object::This;

const SOURCE: &str = include_str!("rrguide.hlsl");

/// The G-buffer's targets, by their views' formats.
const SIGNATURE: [DXGI_FORMAT; 6] = [
    DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
    DXGI_FORMAT_R8G8B8A8_UNORM,
    DXGI_FORMAT_R8G8B8A8_UNORM,
    DXGI_FORMAT_R8G8B8A8_UNORM,
    DXGI_FORMAT_R16G16_FLOAT,
    DXGI_FORMAT_R8G8B8A8_UNORM,
];

/// The state the guides rest in between passes: what NGX reads inputs in.
const REST: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;

static CAPTURING: AtomicBool = AtomicBool::new(false);

/// Starts noting the G-buffer's targets ([`crate::dlss`], once NGX said RR
/// can be made and it was asked for).
pub(crate) fn enable() {
    CAPTURING.store(true, Relaxed);
}

/// Stops noting the G-buffer: NGX refused the RR feature ([`crate::dlss`]),
/// and Super Resolution answers from then on.
pub(crate) fn disable() {
    CAPTURING.store(false, Relaxed);
}

/// Whether binds of targets are to be offered to [`note_targets`].
#[inline]
pub(crate) fn capturing() -> bool {
    CAPTURING.load(Relaxed)
}

/// The frame's G-buffer targets 0 and 1 (title resources).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Noted {
    albedo: usize,
    gbuffer1: usize,
    frame: u64,
    /// Its targets' size in pixels: of two G-buffer binds in a frame the
    /// larger is kept (the title also draws a 1024x1024 set of the same
    /// formats after its own, seen in the first RR run).
    area: u64,
    /// The formats of the first later bind (this frame) that wrote into them.
    overwritten: Option<([DXGI_FORMAT; 8], usize)>,
}

static NOTED: Mutex<Option<Noted>> = Mutex::new(None);

/// Whether `formats` (a bind's targets' view formats, in slot order) are the
/// G-buffer's.
fn is_gbuffer(formats: &[DXGI_FORMAT]) -> bool {
    formats == SIGNATURE
}

/// What a bind of `targets` (title resource, view format) of `area` pixels
/// does to the note.
fn noted_after(noted: Option<Noted>, targets: &[(usize, DXGI_FORMAT)], area: u64, frame: u64) -> Option<Noted> {
    let formats: Vec<DXGI_FORMAT> = targets.iter().map(|t| t.1).collect();
    if is_gbuffer(&formats) {
        if let Some(n) = noted
            && n.frame == frame
            && n.area > area
        {
            // A smaller set of the same formats: not the frame's G-buffer.
            return Some(n);
        }
        return Some(Noted { albedo: targets[0].0, gbuffer1: targets[1].0, frame, area, overwritten: None });
    }
    let mut noted = noted?;
    if noted.frame == frame
        && noted.overwritten.is_none()
        && targets.iter().any(|t| t.0 == noted.albedo || t.0 == noted.gbuffer1)
    {
        let mut by = [DXGI_FORMAT(0); 8];
        let count = targets.len().min(8);
        for (at, t) in by.iter_mut().zip(targets) {
            *at = t.1;
        }
        noted.overwritten = Some((by, count));
    }
    Some(noted)
}

/// A bind of targets (`crate::draw`): its targets' title resources and view
/// formats, in slot order.
pub(crate) fn note_targets(targets: &[(usize, DXGI_FORMAT)]) {
    let frame = crate::frame::current();
    let area = if targets.len() == SIGNATURE.len() && is_gbuffer(&targets.iter().map(|t| t.1).collect::<Vec<_>>()) {
        crate::resource::host_resource(targets[0].0 as This).map_or(0, |r| {
            // SAFETY: a plain query of a live resource.
            let d = unsafe { r.GetDesc() };
            d.Width * u64::from(d.Height)
        })
    } else {
        0
    };
    let mut noted = NOTED.lock().unwrap_or_else(|e| e.into_inner());
    *noted = noted_after(*noted, targets, area, frame);
}

/// The G-buffer's targets 0 and 1 for `frame`, if a bind noted them.
fn taken(frame: u64) -> Result<(usize, usize), &'static str> {
    let noted = *NOTED.lock().unwrap_or_else(|e| e.into_inner());
    match noted {
        None => Err("no G-buffer bind was seen yet"),
        Some(n) if n.frame + 1 < frame => Err("no G-buffer bind this frame"),
        Some(n) => {
            if let Some((by, count)) = n.overwritten {
                static SAID: AtomicBool = AtomicBool::new(false);
                if !SAID.swap(true, Relaxed) {
                    let formats: Vec<i32> = by[..count].iter().map(|f| f.0).collect();
                    tracing::info!(
                        formats = ?formats,
                        "DLSS Ray Reconstruction: a later bind drew into the G-buffer's targets 0/1 before the \
                         upscaler (DXGI formats of its targets; said once)"
                    );
                }
            }
            Ok((n.albedo, n.gbuffer1))
        }
    }
}

/// The guides of one dispatch, made by [`prepare`]: host resources in
/// [`REST`], alive while the shared state keeps them (the caller's list
/// holds a clone).
#[derive(Clone)]
pub(crate) struct Guides {
    pub(crate) normals: ID3D12Resource,
    pub(crate) diffuse: ID3D12Resource,
    pub(crate) specular: ID3D12Resource,
}

struct Shared {
    root: ID3D12RootSignature,
    pipeline: ID3D12PipelineState,
    views: ID3D12DescriptorHeap,
    cpu: usize,
    gpu: u64,
    step: u32,
    /// The guides and the size they were made for.
    made: Mutex<Option<([u32; 2], Guides)>>,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Guides {}

// SAFETY: D3D12 objects are free-threaded; the guides are behind their lock.
unsafe impl Send for Shared {}
// SAFETY: as above.
unsafe impl Sync for Shared {}

const TABLE: u32 = 5;

static SHARED: OnceLock<Result<Shared, String>> = OnceLock::new();

fn shared() -> Result<&'static Shared, &'static str> {
    SHARED
        .get_or_init(|| {
            let made = make_shared();
            match &made {
                Ok(_) => tracing::info!("DLSS Ray Reconstruction: the G-buffer unpacking pass is compiled"),
                Err(e) => tracing::warn!("DLSS Ray Reconstruction: the G-buffer unpacking pass could not be made: {e}"),
            }
            made
        })
        .as_ref()
        .map_err(String::as_str)
}

fn make_shared() -> Result<Shared, String> {
    let host = crate::host::host().ok_or("no host device")?;
    let device = &host.device;
    let range = |kind, count, base| D3D12_DESCRIPTOR_RANGE {
        RangeType: kind,
        NumDescriptors: count,
        BaseShaderRegister: 0,
        RegisterSpace: 0,
        OffsetInDescriptorsFromTableStart: base,
    };
    let ranges = [range(D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 2, 0), range(D3D12_DESCRIPTOR_RANGE_TYPE_UAV, 3, 2)];
    let params = [
        crate::host::root_param_constants(0, 4),
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                    NumDescriptorRanges: ranges.len() as u32,
                    pDescriptorRanges: ranges.as_ptr(),
                },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
    ];
    let desc = D3D12_ROOT_SIGNATURE_DESC {
        NumParameters: params.len() as u32,
        pParameters: params.as_ptr(),
        NumStaticSamplers: 0,
        pStaticSamplers: std::ptr::null(),
        Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
    };
    let code = crate::host::compile(SOURCE, windows::core::s!("main"), windows::core::s!("cs_5_1"))
        .map_err(|e| format!("its shader did not compile ({e})"))?;
    let kind = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
    // SAFETY: the description points at the live parameters and ranges; the
    // blob's bytes are used before it is dropped; plain creations and queries.
    unsafe {
        let mut blob: Option<windows::Win32::Graphics::Direct3D::ID3DBlob> = None;
        D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)
            .map_err(|e| format!("its root signature ({e})"))?;
        let blob = blob.ok_or("its root signature (no blob)")?;
        let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
        let root: ID3D12RootSignature =
            device.CreateRootSignature(0, bytes).map_err(|e| format!("its root signature ({e})"))?;
        let pipeline: ID3D12PipelineState = device
            .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            })
            .map_err(|e| format!("its pipeline ({e})"))?;
        let views: ID3D12DescriptorHeap = device
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: kind,
                NumDescriptors: TABLE * TABLES,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })
            .map_err(|e| format!("its heap ({e})"))?;
        Ok(Shared {
            cpu: views.GetCPUDescriptorHandleForHeapStart().ptr,
            gpu: views.GetGPUDescriptorHandleForHeapStart().ptr,
            step: device.GetDescriptorHandleIncrementSize(kind),
            views,
            root,
            pipeline,
            made: Mutex::new(None),
        })
    }
}

/// Tables in the heap, used in turn: a frame's table is not rewritten while
/// lists in flight may still read it.
const TABLES: u32 = 8;
static NEXT_TABLE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn guide(size: [u32; 2], what: &str) -> Result<ID3D12Resource, String> {
    let host = crate::host::host().ok_or("no host device")?;
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(size[0].max(1)),
        Height: size[1].max(1),
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: plain creation of a resource.
    unsafe { host.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, REST, None, &mut made) }
        .map_err(|e| format!("its {what} guide ({e})"))?;
    let made = made.ok_or_else(|| format!("its {what} guide"))?;
    // (Counted with the frame generator's own textures: the upscaler's side.)
    crate::hostmem::committed(crate::hostmem::Pool::FrameGen, &heap, &made);
    Ok(made)
}

/// A typed view of a G-buffer target's host texture: target 0 as sRGB where
/// its format allows (else UNORM, and the shader undoes the curve), target 1
/// as UNORM.
fn read_view(format: DXGI_FORMAT, srgb: bool) -> (DXGI_FORMAT, bool) {
    match (format, srgb) {
        (DXGI_FORMAT_R8G8B8A8_TYPELESS | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB, true) => (DXGI_FORMAT_R8G8B8A8_UNORM_SRGB, false),
        (DXGI_FORMAT_R8G8B8A8_UNORM, true) => (DXGI_FORMAT_R8G8B8A8_UNORM, true),
        (DXGI_FORMAT_R8G8B8A8_TYPELESS, false) => (DXGI_FORMAT_R8G8B8A8_UNORM, false),
        (f, _) => (f, false),
    }
}

/// The guides last made, if they were made for `render`: what a frame whose
/// G-buffer was not found evaluates with (one frame old).
pub(crate) fn existing(render: [u32; 2]) -> Option<Guides> {
    let shared = SHARED.get()?.as_ref().ok()?;
    let made = shared.made.lock().unwrap_or_else(|e| e.into_inner());
    made.as_ref().filter(|(size, _)| *size == render).map(|(_, guides)| guides.clone())
}

/// Records the unpacking pass on `list` for a dispatch of `render` size:
/// the guides, or why there are none (the dispatch then takes Super
/// Resolution). Changes the list's heaps, root signature and pipeline; the
/// caller restores the title's state after NGX's evaluation.
pub(crate) fn prepare(list: &crate::host::HostList, render: [u32; 2]) -> Result<Guides, String> {
    let (albedo, gbuffer1) = taken(crate::frame::current())?;
    let shared = shared()?;
    let host = crate::host::host().ok_or("no host device")?;
    let device = &host.device;
    let albedo = crate::dlss::input_resource(list, albedo as This).ok_or("target 0 has no host copy")?;
    let gbuffer1 = crate::dlss::input_resource(list, gbuffer1 as This).ok_or("target 1 has no host copy")?;
    // SAFETY: plain queries of live resources.
    let (a, g) = unsafe { (albedo.GetDesc(), gbuffer1.GetDesc()) };
    if (a.Width, a.Height) != (g.Width, g.Height) || u64::from(render[0]) > a.Width || render[1] > a.Height {
        return Err(format!(
            "the G-buffer's targets ({}x{}, {}x{}) do not cover the render size {}x{}",
            a.Width, a.Height, g.Width, g.Height, render[0], render[1]
        ));
    }
    let guides = {
        let mut made = shared.made.lock().unwrap_or_else(|e| e.into_inner());
        match &*made {
            Some((size, guides)) if *size == render => guides.clone(),
            _ => {
                let guides = Guides {
                    normals: guide(render, "normals")?,
                    diffuse: guide(render, "diffuse albedo")?,
                    specular: guide(render, "specular albedo")?,
                };
                tracing::info!(
                    render = format_args!("{}x{}", render[0], render[1]),
                    "DLSS Ray Reconstruction: guides made (3 x RGBA16F)"
                );
                *made = Some((render, guides.clone()));
                guides
            }
        }
    };
    let (albedo_format, decode_srgb) = read_view(a.Format, true);
    let (gbuffer1_format, _) = read_view(g.Format, false);
    let srv = |format| D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: format,
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1, ..Default::default() },
        },
    };
    let uav = D3D12_UNORDERED_ACCESS_VIEW_DESC {
        Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
        ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
        Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_UAV { MipSlice: 0, PlaneSlice: 0 } },
    };
    let slot = NEXT_TABLE.fetch_add(1, Relaxed) % TABLES * TABLE;
    let cpu = |at: u32| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: shared.cpu + ((slot + at) * shared.step) as usize };
    // SAFETY: live resources and slots of our heap.
    unsafe {
        device.CreateShaderResourceView(albedo, Some(&srv(albedo_format)), cpu(0));
        device.CreateShaderResourceView(gbuffer1, Some(&srv(gbuffer1_format)), cpu(1));
        device.CreateUnorderedAccessView(&guides.normals, None::<&ID3D12Resource>, Some(&uav), cpu(2));
        device.CreateUnorderedAccessView(&guides.diffuse, None::<&ID3D12Resource>, Some(&uav), cpu(3));
        device.CreateUnorderedAccessView(&guides.specular, None::<&ID3D12Resource>, Some(&uav), cpu(4));
    }
    let table = D3D12_GPU_DESCRIPTOR_HANDLE { ptr: shared.gpu + u64::from(slot * shared.step) };
    let constants: [u32; 4] = [render[0], render[1], u32::from(decode_srgb), 0];
    let barrier = |r: &ID3D12Resource, from, to| D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                // SAFETY: a borrowed pointer, not released (ManuallyDrop).
                pResource: unsafe { std::mem::transmute_copy(r) },
                StateBefore: from,
                StateAfter: to,
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
            }),
        },
    };
    let outputs = [&guides.normals, &guides.diffuse, &guides.specular];
    let to_write = outputs.map(|r| barrier(r, REST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS));
    let to_read = outputs.map(|r| barrier(r, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, REST));
    let raw = &list.list;
    // SAFETY: an open list; our heap, root signature and pipeline, alive for
    // the program; the table written above; the title's targets are made
    // readable by `input_resource` and live until the list has run (the
    // caller holds the guides with it).
    unsafe {
        raw.ResourceBarrier(&to_write);
        raw.SetDescriptorHeaps(&[Some(shared.views.clone())]);
        raw.SetComputeRootSignature(&shared.root);
        raw.SetPipelineState(&shared.pipeline);
        raw.SetComputeRoot32BitConstants(0, 4, constants.as_ptr().cast(), 0);
        raw.SetComputeRootDescriptorTable(1, table);
        raw.Dispatch(render[0].div_ceil(8), render[1].div_ceil(8), 1);
        raw.ResourceBarrier(&to_read);
    }
    Ok(guides)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RGBA8: DXGI_FORMAT = DXGI_FORMAT_R8G8B8A8_UNORM;

    fn gbuffer() -> Vec<(usize, DXGI_FORMAT)> {
        SIGNATURE.iter().enumerate().map(|(i, &f)| (0x1000 + i, f)).collect()
    }

    #[test]
    fn a_gbuffer_bind_notes_targets_0_and_1() {
        let n = noted_after(None, &gbuffer(), 100, 7).unwrap();
        assert_eq!((n.albedo, n.gbuffer1, n.frame, n.overwritten), (0x1000, 0x1001, 7, None));
    }

    #[test]
    fn other_binds_leave_the_note_unless_they_write_its_targets() {
        let n = noted_after(None, &gbuffer(), 100, 7);
        let other = [(0x2000, RGBA8)];
        assert_eq!(noted_after(n, &other, 0, 7), n);
        let over = noted_after(n, &[(0x2000, RGBA8), (0x1001, RGBA8)], 0, 7).unwrap();
        let (by, count) = over.overwritten.unwrap();
        assert_eq!((count, by[0], by[1]), (2, RGBA8, RGBA8));
        // The first overwriting bind is the one kept.
        let again = noted_after(Some(over), &[(0x1000, DXGI_FORMAT_R16G16_FLOAT)], 0, 7).unwrap();
        assert_eq!(again.overwritten, over.overwritten);
        // The next frame's G-buffer bind starts anew.
        assert!(noted_after(Some(over), &gbuffer(), 100, 8).unwrap().overwritten.is_none());
        // A write in a later frame does not mark an older note.
        assert!(noted_after(n, &[(0x1000, RGBA8)], 0, 9).unwrap().overwritten.is_none());
    }

    #[test]
    fn a_smaller_gbuffer_bind_later_in_the_frame_does_not_replace_the_note() {
        let main = noted_after(None, &gbuffer(), 1728 * 720, 7);
        let probe: Vec<_> = SIGNATURE.iter().enumerate().map(|(i, &f)| (0x3000 + i, f)).collect();
        assert_eq!(noted_after(main, &probe, 1024 * 1024, 7), main);
        // A larger one does, and the next frame starts anew whatever its size.
        assert_eq!(noted_after(main, &probe, 3440 * 1440, 7).unwrap().albedo, 0x3000);
        assert_eq!(noted_after(main, &probe, 1024 * 1024, 8).unwrap().albedo, 0x3000);
    }

    #[test]
    fn only_the_exact_signature_is_the_gbuffer() {
        assert!(is_gbuffer(&SIGNATURE));
        let mut five = SIGNATURE.to_vec();
        five.pop();
        assert!(!is_gbuffer(&five));
        let mut other = SIGNATURE.to_vec();
        other[4] = RGBA8;
        assert!(!is_gbuffer(&other));
    }

    #[test]
    fn views_read_albedo_as_srgb_where_the_format_allows() {
        assert_eq!(read_view(DXGI_FORMAT_R8G8B8A8_TYPELESS, true), (DXGI_FORMAT_R8G8B8A8_UNORM_SRGB, false));
        assert_eq!(read_view(DXGI_FORMAT_R8G8B8A8_UNORM_SRGB, true), (DXGI_FORMAT_R8G8B8A8_UNORM_SRGB, false));
        assert_eq!(read_view(RGBA8, true), (RGBA8, true));
        assert_eq!(read_view(DXGI_FORMAT_R8G8B8A8_TYPELESS, false), (RGBA8, false));
        assert_eq!(read_view(RGBA8, false), (RGBA8, false));
    }

    #[test]
    fn the_unpacking_shader_compiles() {
        crate::host::compile(SOURCE, windows::core::s!("main"), windows::core::s!("cs_5_1"))
            .unwrap_or_else(|e| panic!("rrguide.hlsl: {e}"));
    }
}
