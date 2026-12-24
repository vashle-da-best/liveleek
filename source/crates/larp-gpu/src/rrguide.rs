//! DLSS Ray Reconstruction's guides from the title's G-buffer
//! (`LARP_RAY_RECONSTRUCTION`, [`crate::dlss`]).
//!
//! **Finding the G-buffer.** The title's G-buffer passes bind six targets
//! of fixed formats ([`SIGNATURE`]: found in the pipeline cache, 5,450
//! pipelines; `docs/ray-reconstruction.md`). Each bind of targets is
//! offered to [`note_targets`] (`crate::draw`, only while [`capturing`]):
//! a bind of that signature notes its targets 0 to 2 for the frame. What
//! is recorded later in the frame and writes one of them is noted and said
//! once for each target: a bind of another set, with its formats, and a
//! program that writes it through unordered access ([`note_unordered`]),
//! by its name. Decals may draw into a G-buffer and the title has compute
//! passes that write it; a pass that reuses a target for something else
//! would make the guides wrong. Which it is, the line lets one look up.
//! "Later" is by the order of recording, on whatever thread.
//!
//! **The guides.** At the upscaler's dispatch, [`prepare`] records a compute
//! pass (`rrguide.hlsl`) on the dispatch's host list that unpacks those
//! targets into what RR reads: normals with linear roughness in `.w`
//! (packed mode), diffuse and specular albedo, at the render size;
//! `crate::dlss` hands them to NGX's Ray Reconstruction feature in place of
//! Super Resolution.
//!
//! **`LARP_RR_GUIDES=1`** ([`corrected_wanted`]; off unless set). The
//! specular albedo is then the surface's own: its reflectance F0 in colour
//! from target 2, seen from the camera, by NVIDIA's approximation for RR
//! with the roughness squared; and where the upscaler's depth is at the far
//! plane the guides hold NVIDIA's defaults for the sky. Without it every
//! surface is described as plastic (F0 = 0.04) seen at one angle, and the
//! sky as whatever the G-buffer holds there. A frame whose target 2, depth
//! or camera is missing takes the guides as without the switch; the first
//! one for each reason is said, and `LARP_CARD_TIMES` counts them, by reason
//! ([`counted`]).
//!
//! **Reading the targets.** Nothing makes them readable for this pass: the
//! title may have left one as a target, in unordered access or with its
//! contents given up. So the pass asks what layout each it reads is in where
//! the list stands ([`crate::rrlayout::standing`]) and, where that does not
//! hold a shader's read, records a barrier there and one back ([`reach`]).
//! Where the layout is not known, no barrier is guessed: the frame takes the
//! guides as without the switch, targets 0 and 1 read with no barrier as
//! before 1.3.58. With target 0 or 1 given up there is nothing to read, and
//! the last guides made serve ([`reused`]), counted too.
//!
//! Not yet verified in the title (WET CLAY): that the targets still hold
//! the frame's G-buffer at the upscaler's dispatch (target 2 most of all,
//! which nothing read there before), and that the normals are in the axes
//! of the title's camera record (the title's own passes compare normals of
//! two frames without turning them, so they are the world's axes; that the
//! record's are the same is inferred).

use std::cell::Cell;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};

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
pub(crate) const REST: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;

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

/// Whether the corrected guides are asked for (`LARP_RR_GUIDES`, read once;
/// the module's docs). It changes this pass at run time and nothing a
/// pipeline of the title's is made of.
pub(crate) fn corrected_wanted() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| larp_core::switch::on("LARP_RR_GUIDES"))
}

/// The targets the guides are read from: the G-buffer's first ones.
const READ: usize = 3;

/// The frame's G-buffer targets 0 to 2 (title resources).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Noted {
    targets: [usize; READ],
    frame: u64,
    /// Its targets' size in pixels: of two G-buffer binds in a frame the
    /// larger is kept (the title also draws a 1024x1024 set of the same
    /// formats after its own, seen in the first RR run).
    area: u64,
    /// For each target, the formats of the first later bind (this frame)
    /// that has it as a target of another set.
    drawn: [Option<([DXGI_FORMAT; 8], usize)>; READ],
    /// For each target, the first program that wrote it later (this frame)
    /// through unordered access.
    written: [Option<&'static str>; READ],
}

static NOTED: Mutex<Option<Noted>> = Mutex::new(None);

/// The targets in [`NOTED`], for [`note_unordered`] to look at without its
/// lock.
static WATCHED: [AtomicUsize; READ] = [const { AtomicUsize::new(0) }; READ];

thread_local! {
    /// The program of the dispatch being bound on this thread
    /// ([`binding`]).
    static PROGRAM: Cell<&'static str> = const { Cell::new(NO_DISPATCH) };
}

/// What a draw's write through unordered access goes under.
const NO_DISPATCH: &str = "a draw";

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
        let targets = std::array::from_fn(|i| targets[i].0);
        return Some(Noted { targets, frame, area, drawn: [None; READ], written: [None; READ] });
    }
    let mut noted = noted?;
    if noted.frame == frame {
        for (target, drawn) in noted.targets.iter().zip(&mut noted.drawn) {
            if drawn.is_none() && targets.iter().any(|t| t.0 == *target) {
                let mut by = [DXGI_FORMAT(0); 8];
                let count = targets.len().min(8);
                for (at, t) in by.iter_mut().zip(targets) {
                    *at = t.1;
                }
                *drawn = Some((by, count));
            }
        }
    }
    Some(noted)
}

/// What a write of title texture `resource` through unordered access by
/// `program` does to the note.
fn noted_after_unordered(noted: Option<Noted>, resource: usize, program: &'static str, frame: u64) -> Option<Noted> {
    let mut noted = noted?;
    if noted.frame == frame {
        for (target, written) in noted.targets.iter().zip(&mut noted.written) {
            if *target == resource {
                written.get_or_insert(program);
            }
        }
    }
    Some(noted)
}

/// A bind of targets (`crate::draw`): its targets' title resources and view
/// formats, in slot order.
pub(crate) fn note_targets(targets: &[(usize, DXGI_FORMAT)]) {
    let frame = crate::frame::current();
    let gbuffer = targets.len() == SIGNATURE.len() && is_gbuffer(&targets.iter().map(|t| t.1).collect::<Vec<_>>());
    let area = if gbuffer {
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
    if gbuffer && let Some(n) = &*noted {
        for (watched, target) in WATCHED.iter().zip(n.targets) {
            watched.store(target, Relaxed);
        }
    }
}

/// A dispatch of `program` (or, `None`, a draw) is about to bind its views
/// on this thread: what [`note_unordered`] says wrote a target.
pub(crate) fn binding(program: Option<&'static str>) {
    PROGRAM.set(program.unwrap_or(NO_DISPATCH));
}

/// A draw or dispatch being bound on this thread has title texture
/// `resource` in an unordered access view (`crate::draw`).
#[inline]
pub(crate) fn note_unordered(resource: usize) {
    if resource == 0 || WATCHED.iter().all(|watched| watched.load(Relaxed) != resource) {
        return;
    }
    let frame = crate::frame::current();
    let mut noted = NOTED.lock().unwrap_or_else(|e| e.into_inner());
    *noted = noted_after_unordered(*noted, resource, PROGRAM.get(), frame);
}

/// Says what wrote the noted targets after the G-buffer's last bind, once
/// for each target and kind of write.
fn say_later_writes(noted: &Noted) {
    static SAID: AtomicU8 = AtomicU8::new(0);
    let first = |bit: usize| SAID.fetch_or(1 << bit, Relaxed) & (1 << bit) == 0;
    for target in 0..READ {
        if let Some((by, count)) = noted.drawn[target]
            && first(target)
        {
            let formats: Vec<i32> = by[..count].iter().map(|f| f.0).collect();
            tracing::info!(
                formats = ?formats,
                "DLSS Ray Reconstruction: a later bind drew into the G-buffer's target {target} before the upscaler \
                 (DXGI formats of its targets; said once for each target)"
            );
        }
        if let Some(program) = noted.written[target]
            && first(READ + target)
        {
            tracing::info!(
                program,
                "DLSS Ray Reconstruction: a later program had the G-buffer's target {target} in an unordered access \
                 view before the upscaler (said once for each target)"
            );
        }
    }
}

/// The G-buffer's targets 0 to 2 for `frame`, if a bind noted them.
fn taken(frame: u64) -> Result<[usize; READ], Missing> {
    let noted = *NOTED.lock().unwrap_or_else(|e| e.into_inner());
    match noted {
        None => Err("no G-buffer bind was seen yet".into()),
        Some(n) if n.frame + 1 < frame => Err("no G-buffer bind this frame".into()),
        Some(n) => {
            say_later_writes(&n);
            Ok(n.targets)
        }
    }
}

/// Why a frame goes without its guides, or without the corrected ones.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Missing {
    /// What such frames are counted under ([`Counts::why`]).
    why: &'static str,
    /// The whole of it, where there is more to say.
    detail: String,
}

impl From<&'static str> for Missing {
    fn from(why: &'static str) -> Missing {
        Missing { why, detail: String::new() }
    }
}

impl std::fmt::Display for Missing {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(if self.detail.is_empty() { self.why } else { &self.detail })
    }
}

/// The frames since the last [`counted`], by the guides they had.
struct Counts {
    /// The corrected ones.
    corrected: u64,
    /// This frame's, as without `LARP_RR_GUIDES`.
    before: u64,
    /// The last ones made ([`reused`]).
    older: u64,
    /// None: Super Resolution's frames.
    none: u64,
    /// Why, for those not corrected though asked for, and those with older
    /// guides or none.
    why: BTreeMap<&'static str, u64>,
}

impl Counts {
    const fn new() -> Counts {
        Counts { corrected: 0, before: 0, older: 0, none: 0, why: BTreeMap::new() }
    }

    fn said(&self) -> Option<String> {
        let Counts { corrected, before, older, none, why } = self;
        if [corrected, before, older, none] == [&0; 4] {
            return None;
        }
        let mut said = format!(
            "Ray Reconstruction's guides made {corrected} times corrected (LARP_RR_GUIDES=1) and {before} times as \
             without that switch; {older} frames on older guides, {none} with none"
        );
        if !why.is_empty() {
            let why: Vec<String> = why.iter().map(|(why, n)| format!("{why} {n}")).collect();
            said += &format!(" (why: {})", why.join(", "));
        }
        Some(said)
    }
}

static COUNTS: Mutex<Counts> = Mutex::new(Counts::new());

/// Counts a frame: which it is, and why if there is a reason.
fn count(which: impl FnOnce(&mut Counts) -> &mut u64, why: Option<&'static str>) {
    let mut counts = COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    *which(&mut counts) += 1;
    if let Some(why) = why {
        *counts.why.entry(why).or_default() += 1;
    }
}

/// For the card's times (`crate::cardzones`): what guides the frames since
/// the last call had, and how the layouts gone by held; `None` if no
/// dispatch asked for guides.
pub(crate) fn counted() -> Option<String> {
    let counts = std::mem::replace(&mut *COUNTS.lock().unwrap_or_else(|e| e.into_inner()), Counts::new());
    let layouts = crate::rrlayout::counted().map_or(String::new(), |said| format!("; {said}"));
    counts.said().map(|said| said + &layouts)
}

/// What the card's time in the unpacking pass goes under
/// (`crate::cardzones`).
pub(crate) const CARD_GUIDES: &str = "layer: RR guides";

/// The guides of one dispatch, made by [`prepare`]: host resources in
/// [`REST`], alive while the shared state keeps them (the caller's list
/// holds a clone).
#[derive(Clone)]
pub(crate) struct Guides {
    pub(crate) normals: ID3D12Resource,
    pub(crate) diffuse: ID3D12Resource,
    pub(crate) specular: ID3D12Resource,
    /// Of this frame and corrected ([`corrected_wanted`]).
    pub(crate) corrected: bool,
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

/// The views a pass takes: four read (targets 0 to 2 and the depth) and the
/// guides written.
const READS: u32 = 4;
const TABLE: u32 = READS + 3;

/// `rrguide.hlsl`'s constants, in its packing: a `float3` starts a register
/// of four, and what follows it fills the fourth.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Constants {
    size: [u32; 2],
    flags: u32,
    unused: u32,
    /// The direction to the camera ([`Rays`]).
    view: [[f32; 4]; 3],
}

const CONSTANTS: u32 = (size_of::<Constants>() / 4) as u32;

/// The shader's flags.
const DECODE_SRGB: u32 = 1;
const CORRECTED: u32 = 2;
const DEPTH_INVERTED: u32 = 4;

static SHARED: OnceLock<Result<Shared, String>> = OnceLock::new();

fn shared() -> Result<&'static Shared, &'static str> {
    SHARED
        .get_or_init(|| {
            let made = crate::host::host().ok_or_else(|| "no host device".to_owned()).and_then(|h| make_shared(&h.device));
            match &made {
                Ok(_) => tracing::info!("DLSS Ray Reconstruction: the G-buffer unpacking pass is compiled"),
                Err(e) => tracing::warn!("DLSS Ray Reconstruction: the G-buffer unpacking pass could not be made: {e}"),
            }
            made
        })
        .as_ref()
        .map_err(String::as_str)
}

fn make_shared(device: &ID3D12Device) -> Result<Shared, String> {
    let range = |kind, count, base| D3D12_DESCRIPTOR_RANGE {
        RangeType: kind,
        NumDescriptors: count,
        BaseShaderRegister: 0,
        RegisterSpace: 0,
        OffsetInDescriptorsFromTableStart: base,
    };
    let ranges = [range(D3D12_DESCRIPTOR_RANGE_TYPE_SRV, READS, 0), range(D3D12_DESCRIPTOR_RANGE_TYPE_UAV, TABLE - READS, READS)];
    let params = [
        crate::host::root_param_constants(0, CONSTANTS),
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
/// its format allows (else UNORM, and the shader undoes the curve), targets 1
/// and 2 as UNORM.
fn read_view(format: DXGI_FORMAT, srgb: bool) -> (DXGI_FORMAT, bool) {
    match (format, srgb) {
        (DXGI_FORMAT_R8G8B8A8_TYPELESS | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB, true) => (DXGI_FORMAT_R8G8B8A8_UNORM_SRGB, false),
        (DXGI_FORMAT_R8G8B8A8_UNORM, true) => (DXGI_FORMAT_R8G8B8A8_UNORM, true),
        (DXGI_FORMAT_R8G8B8A8_TYPELESS, false) => (DXGI_FORMAT_R8G8B8A8_UNORM, false),
        (f, _) => (f, false),
    }
}

/// The guides last made, if they were made for `render`: what a frame that
/// has none of its own, because of `why`, evaluates with (one frame old, or
/// older after several such). Counted, with or without them.
pub(crate) fn reused(render: [u32; 2], why: &Missing) -> Option<Guides> {
    let last = || {
        let shared = SHARED.get()?.as_ref().ok()?;
        let made = shared.made.lock().unwrap_or_else(|e| e.into_inner());
        made.as_ref().filter(|(size, _)| *size == render).map(|(_, guides)| guides.clone())
    };
    let guides = last();
    count(|c| if guides.is_some() { &mut c.older } else { &mut c.none }, Some(why.why));
    guides
}

/// The direction from a surface to the camera over the picture, in the
/// world's axes and not of length one: `start + x * across + y * down` at
/// the point (x, y) in pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Rays {
    start: [f32; 3],
    across: [f32; 3],
    down: [f32; 3],
}

impl Rays {
    /// For a picture of `render` pixels, from the camera's world-to-view and
    /// view-to-clip matrices as NGX is given them
    /// (`crate::dlssfg::ray_reconstruction_matrices`: vectors are rows). The
    /// camera looks down its third axis from behind, so its forward is that
    /// axis negated. (The frame's jitter, under a pixel, is left out: it
    /// turns the ray by less than a thousandth.)
    fn of([from_world, to_clip]: &[[[f32; 4]; 4]; 2], render: [u32; 2]) -> Rays {
        // The world-to-view matrix's columns are the camera's axes.
        let axis = |i: usize, scale: f32| [0, 1, 2].map(|j| from_world[j][i] * scale);
        // The ray at (u, v) of the clip square goes to back - u * right / sx
        // - v * up / sy, with u from -1 at the left and v from 1 at the top.
        let (right, up, back) = (axis(0, 1.0 / to_clip[0][0]), axis(1, 1.0 / to_clip[1][1]), axis(2, 1.0));
        let [w, h] = render.map(|n| n.max(1) as f32);
        Rays {
            start: [0, 1, 2].map(|i| back[i] + right[i] - up[i]),
            across: right.map(|v| -2.0 * v / w),
            down: up.map(|v| 2.0 * v / h),
        }
    }
}

/// What the corrected guides read besides targets 0 and 1.
struct Corrected<'a> {
    gbuffer2: &'a ID3D12Resource,
    gbuffer2_format: DXGI_FORMAT,
    depth: &'a ID3D12Resource,
    depth_format: DXGI_FORMAT,
    depth_inverted: bool,
    rays: Rays,
}

/// What a dispatch of the upscaler gives the corrected guides.
pub(crate) struct Seen<'a> {
    /// The host copy of its depth, readable where the list stands.
    pub(crate) depth: &'a ID3D12Resource,
    pub(crate) depth_inverted: bool,
    /// The title's camera
    /// (`crate::dlssfg::ray_reconstruction_matrices`), if it reads as one.
    pub(crate) camera: Option<[[[f32; 4]; 4]; 2]>,
}

/// The corrected guides' reads, from target 2's host copy and what the
/// dispatch gives, or what is missing.
fn corrected<'a>(gbuffer2: Option<&'a ID3D12Resource>, seen: &Seen<'a>, render: [u32; 2]) -> Result<Corrected<'a>, Missing> {
    let rays = Rays::of(seen.camera.as_ref().ok_or("the title's camera does not read as the dispatch's")?, render);
    let gbuffer2 = gbuffer2.ok_or("target 2 has no host copy")?;
    // SAFETY: plain queries of live resources.
    let (g, d) = unsafe { (gbuffer2.GetDesc(), seen.depth.GetDesc()) };
    for (what, why, desc) in [
        ("target 2", "target 2 does not cover the render size", &g),
        ("the upscaler's depth", "the upscaler's depth does not cover the render size", &d),
    ] {
        if u64::from(render[0]) > desc.Width || render[1] > desc.Height || desc.SampleDesc.Count != 1 {
            let detail = format!(
                "{what} ({}x{}, {} samples) does not cover the render size {}x{}",
                desc.Width, desc.Height, desc.SampleDesc.Count, render[0], render[1]
            );
            return Err(Missing { why, detail });
        }
    }
    let depth_format = crate::ambient::depth_read(d.Format).ok_or_else(|| Missing {
        why: "the upscaler's depth has a format no read is known for",
        detail: format!("the upscaler's depth has a format no read is known for (DXGI {})", d.Format.0),
    })?;
    Ok(Corrected {
        gbuffer2,
        gbuffer2_format: read_view(g.Format, false).0,
        depth: seen.depth,
        depth_format,
        depth_inverted: seen.depth_inverted,
        rays,
    })
}

/// What a frame is counted under where the layout of a target is not known,
/// and where one's contents are given up.
const LAYOUT_UNKNOWN: &str = "a target's layout not known";
const GIVEN_UP: &str = "a target's contents given up";

/// The barriers that make the targets readable for the pass, and those back
/// to the layouts the title has them in.
#[derive(Default)]
struct Around {
    there: Vec<crate::barriers::Texture>,
    back: Vec<crate::barriers::Texture>,
}

/// Has target `target`, `copy`, readable by the pass on `list` in frame
/// `frame`, with what that takes added to `around`; or why it is not to be
/// read.
fn reach(
    list: &crate::host::HostList,
    target: usize,
    copy: &Arc<crate::resource::HostTexture>,
    frame: u64,
    around: &mut Around,
) -> Result<(), Missing> {
    use crate::rrlayout::Standing;
    match crate::rrlayout::standing(list, target, copy, frame) {
        Standing::Readable => {}
        Standing::Bracket(layout) => {
            static SAID: AtomicU8 = AtomicU8::new(0);
            if SAID.fetch_or(1 << target, Relaxed) & (1 << target) == 0 {
                tracing::info!(
                    layout,
                    "DLSS Ray Reconstruction: the title leaves the G-buffer's target {target} in a layout no shader reads; \
                     the pass takes it out and back (host layout; said once for each target)"
                );
            }
            // (Its first subresource, the one the pass reads.)
            let [there, back] = crate::barriers::around_for(
                &copy.texture,
                [0; 6],
                layout,
                crate::barriers::ACCESS_SHADER_RESOURCE,
                list.is_compute(),
            );
            around.there.push(there);
            around.back.push(back);
        }
        Standing::Undefined => {
            return Err(Missing { why: GIVEN_UP, detail: format!("the title gave up the contents of target {target}") });
        }
        Standing::Unknown(submitted, others) => {
            return Err(Missing {
                why: LAYOUT_UNKNOWN,
                detail: format!(
                    "the layout of target {target} is not known (host layouts: {submitted:?} after the lists submitted; \
                     lists recorded and not submitted leave it in {others:?})"
                ),
            });
        }
    }
    Ok(())
}

/// Says why a frame goes without the corrected guides, once for each reason.
fn say_uncorrected(missing: &Missing) {
    static SAID: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    if !said.contains(&missing.why) {
        said.push(missing.why);
        tracing::warn!(
            "DLSS Ray Reconstruction: a frame without the corrected guides LARP_RR_GUIDES=1 asks for: {missing}; \
             such a frame takes the guides as without the switch (said once for each reason; LARP_CARD_TIMES counts them)"
        );
    }
}

/// Records the unpacking pass on `list` for a dispatch of `render` size:
/// the guides, or why there are none of this frame's (the dispatch then
/// takes the last ones, [`reused`], or Super Resolution). Changes the list's
/// heaps, root signature and pipeline; the caller restores the title's state
/// after NGX's evaluation.
pub(crate) fn prepare(list: &crate::host::HostList, render: [u32; 2], seen: &Seen) -> Result<Guides, Missing> {
    let frame = crate::frame::current();
    let targets = taken(frame)?;
    let shared = shared()?;
    let host = crate::host::host().ok_or("no host device")?;
    let [albedo, gbuffer1, gbuffer2] = targets.map(|target| crate::dlss::input_resource(list, target as This));
    let albedo = albedo.ok_or("target 0 has no host copy")?;
    let gbuffer1 = gbuffer1.ok_or("target 1 has no host copy")?;
    // SAFETY: plain queries of live resources.
    let (a, g) = unsafe { (albedo.GetDesc(), gbuffer1.GetDesc()) };
    if (a.Width, a.Height) != (g.Width, g.Height) || u64::from(render[0]) > a.Width || render[1] > a.Height {
        let detail = format!(
            "the G-buffer's targets ({}x{}, {}x{}) do not cover the render size {}x{}",
            a.Width, a.Height, g.Width, g.Height, render[0], render[1]
        );
        return Err(Missing { why: "the G-buffer's targets do not cover the render size", detail });
    }
    let mut around = Around::default();
    let mut reached = |target: usize| match crate::resource::made_copy(targets[target] as This) {
        Some(copy) => reach(list, target, &copy, frame, &mut around),
        None => Err("a target has no host copy".into()),
    };
    // Targets 0 and 1: every kind of guide reads them.
    let mut unknown = None;
    for target in [0, 1] {
        match reached(target) {
            Ok(()) => {}
            Err(missing) if missing.why == LAYOUT_UNKNOWN => unknown = unknown.or(Some(missing)),
            Err(missing) => return Err(missing),
        }
    }
    let found = if !corrected_wanted() {
        Err(None)
    } else if let Some(missing) = &unknown {
        Err(Some(missing.clone()))
    } else {
        corrected(gbuffer2, seen, render).and_then(|found| reached(2).map(|()| found)).map_err(Some)
    };
    let guides = {
        let mut made = shared.made.lock().unwrap_or_else(|e| e.into_inner());
        match &*made {
            Some((size, guides)) if *size == render => Guides { corrected: found.is_ok(), ..guides.clone() },
            _ => {
                let guide = |what| guide(render, what).map_err(|detail| Missing { why: "a guide could not be made", detail });
                let guides = Guides {
                    normals: guide("normals")?,
                    diffuse: guide("diffuse albedo")?,
                    specular: guide("specular albedo")?,
                    corrected: found.is_ok(),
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
    match &found {
        Ok(found) => {
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Relaxed) {
                tracing::info!(
                    depth_inverted = found.depth_inverted,
                    "DLSS Ray Reconstruction: corrected guides (LARP_RR_GUIDES=1): each surface's own reflectance \
                     from the G-buffer's target 2 at its angle to the camera, and the sky by depth (said once)"
                );
            }
            count(|c| &mut c.corrected, None);
        }
        Err(missing) => {
            if let Some(missing) = missing {
                say_uncorrected(missing);
            }
            // (Without the switch too, a target read in a layout not known is
            // counted as that.)
            count(|c| &mut c.before, missing.as_ref().or(unknown.as_ref()).map(|m| m.why));
        }
    }
    let reads = Reads { albedo, albedo_format: a.Format, gbuffer1, gbuffer1_format: g.Format, corrected: found.ok() };
    crate::cardzones::own(list, CARD_GUIDES);
    record_between(&host.device, shared, list, &around, &reads, &guides, render);
    Ok(guides)
}

/// [`record`] on `list`, between the barriers of `around`.
fn record_between(
    device: &ID3D12Device,
    shared: &Shared,
    list: &crate::host::HostList,
    around: &Around,
    reads: &Reads,
    guides: &Guides,
    render: [u32; 2],
) {
    crate::barriers::record_textures(&list.list, &around.there);
    record(device, shared, &list.list, reads, guides, render);
    crate::barriers::record_textures(&list.list, &around.back);
}

/// What the pass reads.
struct Reads<'a> {
    albedo: &'a ID3D12Resource,
    albedo_format: DXGI_FORMAT,
    gbuffer1: &'a ID3D12Resource,
    gbuffer1_format: DXGI_FORMAT,
    corrected: Option<Corrected<'a>>,
}

/// Records the pass itself: `reads`, readable where the list stands, into
/// `guides` of `render` size, in [`REST`] before and after.
fn record(
    device: &ID3D12Device,
    shared: &Shared,
    raw: &ID3D12GraphicsCommandList,
    reads: &Reads,
    guides: &Guides,
    render: [u32; 2],
) {
    let (albedo_format, decode_srgb) = read_view(reads.albedo_format, true);
    let (gbuffer1_format, _) = read_view(reads.gbuffer1_format, false);
    let mut constants = Constants { size: render, ..Default::default() };
    if decode_srgb {
        constants.flags |= DECODE_SRGB;
    }
    // (Without the corrected guides: null views, which the shader leaves
    // alone then.)
    let (mut gbuffer2, mut gbuffer2_format) = (None, DXGI_FORMAT_R8G8B8A8_UNORM);
    let (mut depth, mut depth_format) = (None, DXGI_FORMAT_R32_FLOAT);
    if let Some(c) = &reads.corrected {
        (gbuffer2, gbuffer2_format) = (Some(c.gbuffer2), c.gbuffer2_format);
        (depth, depth_format) = (Some(c.depth), c.depth_format);
        constants.flags |= CORRECTED | if c.depth_inverted { DEPTH_INVERTED } else { 0 };
        constants.view = [c.rays.start, c.rays.across, c.rays.down].map(|[x, y, z]| [x, y, z, 0.0]);
    }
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
    let outputs = [&guides.normals, &guides.diffuse, &guides.specular];
    let slot = NEXT_TABLE.fetch_add(1, Relaxed) % TABLES * TABLE;
    let cpu = |at: u32| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: shared.cpu + ((slot + at) * shared.step) as usize };
    // SAFETY: live resources (or null ones, with a description) and slots of
    // our heap.
    unsafe {
        device.CreateShaderResourceView(reads.albedo, Some(&srv(albedo_format)), cpu(0));
        device.CreateShaderResourceView(reads.gbuffer1, Some(&srv(gbuffer1_format)), cpu(1));
        device.CreateShaderResourceView(gbuffer2, Some(&srv(gbuffer2_format)), cpu(2));
        device.CreateShaderResourceView(depth, Some(&srv(depth_format)), cpu(3));
        for (at, output) in (READS..).zip(outputs) {
            device.CreateUnorderedAccessView(output, None::<&ID3D12Resource>, Some(&uav), cpu(at));
        }
    }
    let table = D3D12_GPU_DESCRIPTOR_HANDLE { ptr: shared.gpu + u64::from(slot * shared.step) };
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
    let to_write = outputs.map(|r| barrier(r, REST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS));
    let to_read = outputs.map(|r| barrier(r, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, REST));
    // SAFETY: an open list; our heap, root signature and pipeline, alive for
    // the program; the table written above. The title's targets live until
    // the list has run (`input_resource` names them on it; it records no
    // barrier). They are readable by the barriers of [`record_between`], or
    // in a layout that holds the read ([`reach`]); only a target 0 or 1 whose
    // layout is not known is read as the title left it, which is then not
    // shown to be legal and is counted ([`LAYOUT_UNKNOWN`]). The depth is an
    // input the title hands its upscaler readable. The caller holds the
    // guides with the list.
    unsafe {
        raw.ResourceBarrier(&to_write);
        raw.SetDescriptorHeaps(&[Some(shared.views.clone())]);
        raw.SetComputeRootSignature(&shared.root);
        raw.SetPipelineState(&shared.pipeline);
        raw.SetComputeRoot32BitConstants(0, CONSTANTS, (&raw const constants).cast(), 0);
        raw.SetComputeRootDescriptorTable(1, table);
        raw.Dispatch(render[0].div_ceil(8), render[1].div_ceil(8), 1);
        raw.ResourceBarrier(&to_read);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RGBA8: DXGI_FORMAT = DXGI_FORMAT_R8G8B8A8_UNORM;

    fn gbuffer() -> Vec<(usize, DXGI_FORMAT)> {
        SIGNATURE.iter().enumerate().map(|(i, &f)| (0x1000 + i, f)).collect()
    }

    #[test]
    fn a_gbuffer_bind_notes_targets_0_to_2() {
        let n = noted_after(None, &gbuffer(), 100, 7).unwrap();
        assert_eq!((n.targets, n.frame), ([0x1000, 0x1001, 0x1002], 7));
        assert_eq!((n.drawn, n.written), ([None; READ], [None; READ]));
    }

    #[test]
    fn other_binds_leave_the_note_unless_they_write_its_targets() {
        let n = noted_after(None, &gbuffer(), 100, 7);
        let other = [(0x2000, RGBA8)];
        assert_eq!(noted_after(n, &other, 0, 7), n);
        let over = noted_after(n, &[(0x2000, RGBA8), (0x1001, RGBA8)], 0, 7).unwrap();
        let (by, count) = over.drawn[1].unwrap();
        assert_eq!((count, by[0], by[1]), (2, RGBA8, RGBA8));
        assert_eq!((over.drawn[0], over.drawn[2]), (None, None));
        // For each target the first overwriting bind is the one kept.
        let half = DXGI_FORMAT_R16G16_FLOAT;
        let again = noted_after(Some(over), &[(0x1001, half), (0x1002, half)], 0, 7).unwrap();
        assert_eq!(again.drawn[1], over.drawn[1]);
        assert_eq!(again.drawn[2].unwrap().0[..2], [half, half]);
        // Targets past the third are not read, and not watched.
        assert_eq!(noted_after(n, &[(0x1003, RGBA8)], 0, 7), n);
        // The next frame's G-buffer bind starts anew.
        assert_eq!(noted_after(Some(over), &gbuffer(), 100, 8).unwrap().drawn, [None; READ]);
        // A write in a later frame does not mark an older note.
        assert_eq!(noted_after(n, &[(0x1000, RGBA8)], 0, 9), n);
    }

    #[test]
    fn a_program_that_writes_a_target_is_noted_by_name() {
        let n = noted_after(None, &gbuffer(), 100, 7);
        assert_eq!(noted_after_unordered(None, 0x1002, "cs a", 7), None);
        assert_eq!(noted_after_unordered(n, 0x2000, "cs a", 7), n);
        assert_eq!(noted_after_unordered(n, 0x1002, "cs a", 8), n, "another frame's");
        let over = noted_after_unordered(n, 0x1002, "cs a", 7);
        assert_eq!(over.unwrap().written, [None, None, Some("cs a")]);
        assert_eq!(over.unwrap().drawn, [None; READ]);
        // The first is the one kept; the next G-buffer bind starts anew.
        assert_eq!(noted_after_unordered(over, 0x1002, "cs b", 7), over);
        assert_eq!(noted_after(over, &gbuffer(), 100, 7).unwrap().written, [None; READ]);
    }

    #[test]
    fn a_smaller_gbuffer_bind_later_in_the_frame_does_not_replace_the_note() {
        let main = noted_after(None, &gbuffer(), 1728 * 720, 7);
        let probe: Vec<_> = SIGNATURE.iter().enumerate().map(|(i, &f)| (0x3000 + i, f)).collect();
        assert_eq!(noted_after(main, &probe, 1024 * 1024, 7), main);
        // A larger one does, and the next frame starts anew whatever its size.
        assert_eq!(noted_after(main, &probe, 3440 * 1440, 7).unwrap().targets[0], 0x3000);
        assert_eq!(noted_after(main, &probe, 1024 * 1024, 8).unwrap().targets[0], 0x3000);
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
    fn every_frame_is_counted_with_its_reason() {
        assert_eq!(Counts::new().said(), None);
        let mut counts = Counts { corrected: 290, before: 3, older: 6, none: 1, ..Counts::new() };
        counts.why.insert(LAYOUT_UNKNOWN, 3);
        counts.why.insert("no G-buffer bind this frame", 7);
        let said = counts.said().unwrap();
        for part in ["290 times corrected", "3 times as without", "6 frames on older guides, 1 with none"] {
            assert!(said.contains(part), "{said}");
        }
        assert!(said.ends_with("(why: a target's layout not known 3, no G-buffer bind this frame 7)"), "{said}");
        // Frames on old guides alone are said too.
        assert!(Counts { older: 2, ..Counts::new() }.said().is_some());
        // (No guides were made in this process: the size of no picture.)
        COUNTS.lock().unwrap().why.clear();
        assert!(reused([0, 0], &"a test's reason".into()).is_none());
        let counts = COUNTS.lock().unwrap();
        assert!(counts.none >= 1 && counts.why["a test's reason"] == 1);
    }

    #[test]
    fn the_unpacking_shader_compiles() {
        crate::host::compile(SOURCE, windows::core::s!("main"), windows::core::s!("cs_5_1"))
            .unwrap_or_else(|e| panic!("rrguide.hlsl: {e}"));
    }
}

/// The unpacking pass run on WARP, Windows' own software device, on known
/// surfaces: what it writes against the formulas worked out here in double
/// precision, and those against numbers worked out by hand outside this
/// program from NVIDIA's guide.
#[cfg(test)]
mod pass_tests {
    use super::*;
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter, IDXGIFactory4};
    use windows::core::Interface;

    type V3 = [f64; 3];

    fn dot(a: V3, b: V3) -> f64 {
        a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
    }

    fn scaled(a: V3, s: f64) -> V3 {
        a.map(|v| v * s)
    }

    fn plus(a: V3, b: V3) -> V3 {
        [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
    }

    fn unit(a: V3) -> V3 {
        scaled(a, 1.0 / dot(a, a).sqrt())
    }

    fn cross(a: V3, b: V3) -> V3 {
        [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
    }

    /// NVIDIA's approximation for one channel, its matrices multiplied out
    /// into polynomials in the view angle `n` for each power of `a`, the
    /// roughness squared. `green`: the reflectance of the green channel.
    fn nvidia(f0: f64, green: f64, roughness: f64, n: f64) -> f64 {
        let (a, n) = (roughness * roughness, n.abs());
        let (n2, n3, a3) = (n * n, n * n * n, a * a * a);
        let bias = ((0.99044 - 1.28514 * n) + a * (1.29678 - 0.755907 * n))
            / ((1.0 + 2.92338 * n + 59.4188 * n3)
                + a * (20.3225 - 27.0302 * n + 222.592 * n3)
                + a3 * (121.563 + 626.13 * n + 316.627 * n3));
        let scale = ((0.0365463 + 3.32707 * n) + a * (9.0632 - 9.04756 * n))
            / ((1.0 + 3.59685 * n2 - 1.36772 * n3)
                + a * (9.04401 - 16.3174 * n2 + 9.22949 * n3)
                + a3 * (5.56589 + 19.7886 * n2 - 20.2123 * n3));
        f0 * scale.max(0.0) + (bias * (green * 50.0).clamp(0.0, 1.0)).max(0.0)
    }

    /// The guide before `LARP_RR_GUIDES`: one reflectance and one angle.
    fn before(roughness: f64) -> f64 {
        let (x, y) = (1.0 - roughness, 0.0425 - 0.0275 * roughness);
        let (z, w) = (1.04 - 0.572 * roughness, 0.022 * roughness - 0.04);
        let a = (x * x).min((-9.28f64 * 0.5).exp2()) * x + y;
        0.04 * (-1.04 * a + z) + 1.04 * a + w
    }

    /// Worked out outside this program from the guide's text.
    #[test]
    fn the_formulas_the_pass_is_compared_with_give_the_numbers_worked_out_by_hand() {
        for (f0, roughness, n, wanted) in [
            (0.9, 0.1, 0.8, 0.9278270),
            (0.9, 0.1, 0.05, 0.9353324),
            (0.04, 0.5, 0.7, 0.0403681),
            (0.04, 0.5, 0.05, 0.1777914),
            (0.04, 0.0, 1.0, 0.0416659),
            (0.04, 1.0, 0.5, 0.0182051),
            (1.0, 1.0, 0.5, 0.3965216),
            (0.0, 0.5, 0.5, 0.0),
        ] {
            let got = nvidia(f0, f0, roughness, n);
            assert!((got - wanted).abs() < 1e-6, "F0 {f0}, roughness {roughness}, N.V {n}: {got}, not {wanted}");
        }
        for (roughness, wanted) in [(0.1, 0.0772370), (0.5, 0.0498854), (1.0, 0.0156960)] {
            assert!((before(roughness) - wanted).abs() < 1e-6, "{roughness}: {}", before(roughness));
        }
    }

    /// The camera of these tests: turned about all three axes, off the
    /// origin, 55 degrees high.
    struct Eye {
        right: V3,
        up: V3,
        back: V3,
        at: V3,
        fov: f64,
        aspect: f64,
    }

    const RENDER: [u32; 2] = [40, 20];

    impl Eye {
        fn new() -> Eye {
            let back = unit([0.48, -0.6, 0.64]);
            let right = unit(cross([0.1, 0.2, 1.0], back));
            Eye {
                right,
                up: cross(back, right),
                back,
                at: [120.0, -45.0, 30.0],
                fov: 55f64.to_radians(),
                aspect: f64::from(RENDER[0]) / f64::from(RENDER[1]),
            }
        }

        /// From the surface under the middle of pixel (x, y) to the camera.
        fn to_camera(&self, x: u32, y: u32) -> V3 {
            let half = (self.fov / 2.0).tan();
            let across = ((f64::from(x) + 0.5) / f64::from(RENDER[0]) * 2.0 - 1.0) * half * self.aspect;
            let high = (1.0 - (f64::from(y) + 0.5) / f64::from(RENDER[1]) * 2.0) * half;
            unit(plus(self.back, plus(scaled(self.right, -across), scaled(self.up, -high))))
        }

        /// As NGX and the pass are given it: read as the title's record is.
        fn matrices(&self, depth_inverted: bool) -> [[[f32; 4]; 4]; 2] {
            let row = |v: V3, w: f32| [v[0] as f32, v[1] as f32, v[2] as f32, w];
            let camera = crate::dlssfg::Camera {
                matrix: [row(self.right, 0.0), row(self.up, 0.0), row(self.back, 0.0), row(self.at, 1.0)],
                near: 0.1,
                far: 9000.0,
                fov_degrees: self.fov.to_degrees() as f32,
                aspect: self.aspect as f32,
            };
            crate::dlssfg::matrices_of(&camera, [0.1, 9000.0], self.fov as f32, depth_inverted).expect("a camera")
        }
    }

    /// The rays the pass goes by are the camera's own, and a point along one
    /// is projected back to its pixel by the matrices NGX is given.
    #[test]
    fn the_rays_are_those_of_the_matrices_ngx_is_given() {
        let eye = Eye::new();
        let matrices = eye.matrices(true);
        let rays = Rays::of(&matrices, RENDER);
        for (x, y) in [(0, 0), (39, 0), (0, 19), (39, 19), (20, 10), (7, 13)] {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let ray = [0, 1, 2].map(|i| f64::from(rays.start[i] + fx * rays.across[i] + fy * rays.down[i]));
            let wanted = eye.to_camera(x, y);
            assert!(dot(unit(ray), wanted) > 1.0 - 1e-9, "({x}, {y}): {:?}, not {wanted:?}", unit(ray));
            let mut point = [0.0, 0.0, 0.0, 1.0];
            point[..3].copy_from_slice(&plus(eye.at, scaled(wanted, -25.0)));
            for m in &matrices {
                point = std::array::from_fn(|j| (0..4).map(|i| point[i] * f64::from(m[i][j])).sum());
            }
            let pixel = [(point[0] / point[3] + 1.0) / 2.0 * 40.0, (1.0 - point[1] / point[3]) / 2.0 * 20.0];
            assert!((pixel[0] - f64::from(fx)).abs() < 1e-3 && (pixel[1] - f64::from(fy)).abs() < 1e-3, "{pixel:?}");
        }
    }

    /// A surface at a pixel: its reflectance, roughness and the angle it is
    /// seen at (N.V).
    struct Surface {
        name: &'static str,
        pixel: [u32; 2],
        f0: V3,
        roughness: f64,
        nov: f64,
        sky: bool,
    }

    const fn surface(name: &'static str, pixel: [u32; 2], f0: V3, roughness: f64, nov: f64) -> Surface {
        Surface { name, pixel, f0, roughness, nov, sky: false }
    }

    const SURFACES: [Surface; 10] = [
        surface("chrome", [3, 2], [0.9; 3], 0.1, 0.8),
        surface("chrome at a grazing angle", [38, 2], [0.9; 3], 0.1, 0.05),
        surface("plastic", [20, 10], [0.04; 3], 0.5, 0.7),
        surface("plastic at a grazing angle", [1, 18], [0.04; 3], 0.5, 0.05),
        surface("gold", [31, 15], [1.0, 0.71, 0.29], 0.3, 0.6),
        surface("a wet road at a grazing angle", [12, 19], [0.02; 3], 0.05, 0.03),
        surface("a normal turned away, as normal maps give", [39, 19], [0.04; 3], 0.4, -0.3),
        surface("no reflectance", [0, 0], [0.0; 3], 0.5, 0.5),
        surface("fully rough", [25, 4], [0.04; 3], 1.0, 0.9),
        // An earlier frame's chrome left in the targets where the sky is now.
        Surface { name: "sky over an old surface", pixel: [16, 8], f0: [0.9; 3], roughness: 0.1, nov: 0.8, sky: true },
    ];

    /// The normal at the angle of `s` to the view `v`.
    fn normal(s: &Surface, v: V3) -> V3 {
        let side = unit(cross(v, if v[0].abs() < 0.8 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] }));
        plus(scaled(v, s.nov), scaled(side, (1.0 - s.nov * s.nov).sqrt()))
    }

    /// Target 1's bytes, as the title's G-buffer shaders pack them.
    fn gbuffer1(s: &Surface, n: V3) -> [u8; 4] {
        let sum = n[0].abs() + n[1].abs() + n[2].abs();
        let (mut x, mut y) = (n[0] / sum, n[1] / sum);
        if n[2] < 0.0 {
            (x, y) = ((1.0 - y.abs()) * x.signum(), (1.0 - x.abs()) * y.signum());
        }
        let bits = |v: f64| (v * 2047.5 + 2047.5).round().clamp(0.0, 4095.0) as u32;
        let packed = bits(x) | bits(y) << 12;
        [((1.0 - s.roughness) * 255.0).round() as u8, packed as u8, (packed >> 8) as u8, (packed >> 16) as u8]
    }

    /// The normal in target 1's bytes.
    fn unpacked(b: [u8; 4]) -> V3 {
        let bits = u32::from(b[1]) | u32::from(b[2]) << 8 | u32::from(b[3]) << 16;
        let of = |v: u32| f64::from(v & 0xFFF) / 2047.5 - 1.0;
        let (x, y) = (of(bits), of(bits >> 12));
        let z = 1.0 - x.abs() - y.abs();
        if z >= 0.0 {
            return unit([x, y, z]);
        }
        // (`signum` of 0 is 1, as the fold takes it.)
        unit([(1.0 - y.abs()) * x.signum(), (1.0 - x.abs()) * y.signum(), z])
    }

    /// Target 2's bytes, by the title's encoding.
    fn gbuffer2(s: &Surface) -> [u8; 4] {
        let [r, g, b] = s.f0.map(|f0| ((1.0 - (1.0 - f0).sqrt()).sqrt() * 255.0).round() as u8);
        [r, g, b, 255]
    }

    fn reflectance(byte: u8) -> f64 {
        let x = f64::from(byte) / 255.0;
        1.0 - (1.0 - x * x) * (1.0 - x * x)
    }

    const ALBEDO: [u8; 4] = [188, 64, 5, 7];

    fn linear(byte: u8) -> f64 {
        let c = f64::from(byte) / 255.0;
        if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    }

    fn half(bits: u16) -> f64 {
        let sign = if bits & 0x8000 != 0 { -1.0 } else { 1.0 };
        let (e, m) = (i32::from(bits >> 10 & 31), f64::from(bits & 1023));
        sign * if e == 0 { m * (-24f64).exp2() } else { (1024.0 + m) * f64::from(e - 25).exp2() }
    }

    /// A texture the CPU writes and reads in place (a software device's
    /// memory is the system's).
    fn texture(device: &ID3D12Device, size: [u32; 2], format: DXGI_FORMAT, state: D3D12_RESOURCE_STATES) -> ID3D12Resource {
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_CUSTOM,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
            MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
            ..Default::default()
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: u64::from(size[0]),
            Height: size[1],
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let mut made: Option<ID3D12Resource> = None;
        // SAFETY: plain creation of a resource.
        unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made) }.expect("a texture");
        made.expect("a texture")
    }

    fn write(texture: &ID3D12Resource, size: [u32; 2], texels: &[[u8; 4]]) {
        // SAFETY: a CPU-visible texture of this size, and as many texels.
        unsafe {
            texture.Map(0, None, None).expect("mapped");
            texture.WriteToSubresource(0, None, texels.as_ptr().cast(), size[0] * 4, 0).expect("written");
            texture.Unmap(0, None);
        }
    }

    /// The title's sizes are its largest render size; the dispatch's is less.
    const TARGETS: [u32; 2] = [48, 32];

    /// The guides' texels, by pixel.
    type Guided = [Vec<[f64; 4]>; 3];

    struct Bench {
        device: ID3D12Device,
        shared: Shared,
        reads: [ID3D12Resource; 4],
        guides: Guides,
        depth_views: ID3D12DescriptorHeap,
        /// The value of the depth buffer over a surface.
        depth: f32,
    }

    impl Bench {
        fn new(albedo: DXGI_FORMAT) -> Bench {
            let mut device: Option<ID3D12Device> = None;
            // SAFETY: plain DXGI and D3D12 calls.
            let device = unsafe {
                let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).expect("a DXGI factory");
                let adapter: IDXGIAdapter = factory.EnumWarpAdapter().expect("the WARP adapter");
                D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut device).expect("a WARP device");
                device.expect("a WARP device")
            };
            let shared = make_shared(&device).unwrap_or_else(|e| panic!("the pass: {e}"));
            let eye = Eye::new();
            // Rubbish everywhere but at the surfaces.
            let mut texels = [vec![ALBEDO; 48 * 32], vec![[9, 1, 200, 77]; 48 * 32], vec![[250; 4]; 48 * 32]];
            for s in &SURFACES {
                let at = (s.pixel[1] * TARGETS[0] + s.pixel[0]) as usize;
                texels[1][at] = gbuffer1(s, normal(s, eye.to_camera(s.pixel[0], s.pixel[1])));
                texels[2][at] = gbuffer2(s);
            }
            let colour = [albedo, DXGI_FORMAT_R8G8B8A8_TYPELESS, DXGI_FORMAT_R8G8B8A8_UNORM];
            let [a, b, c] = std::array::from_fn(|i| {
                let t = texture(&device, TARGETS, colour[i], REST);
                write(&t, TARGETS, &texels[i]);
                t
            });
            // The depth as the title has it: 32 bits and a stencil.
            let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: u64::from(TARGETS[0]),
                Height: TARGETS[1],
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: DXGI_FORMAT_R32G8X24_TYPELESS,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Flags: D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL,
                ..Default::default()
            };
            let views = D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_DSV, NumDescriptors: 1, ..Default::default() };
            let view = D3D12_DEPTH_STENCIL_VIEW_DESC {
                Format: DXGI_FORMAT_D32_FLOAT_S8X24_UINT,
                ViewDimension: D3D12_DSV_DIMENSION_TEXTURE2D,
                ..Default::default()
            };
            let mut depth: Option<ID3D12Resource> = None;
            // SAFETY: plain creations; the view is of a live texture.
            let depth_views: ID3D12DescriptorHeap = unsafe {
                device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, REST, None, &mut depth).expect("a depth texture");
                let views: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&views).expect("a heap");
                device.CreateDepthStencilView(depth.as_ref(), Some(&view), views.GetCPUDescriptorHandleForHeapStart());
                views
            };
            let output = || texture(&device, RENDER, DXGI_FORMAT_R16G16B16A16_FLOAT, REST);
            let guides = Guides { normals: output(), diffuse: output(), specular: output(), corrected: true };
            let reads = [a, b, c, depth.expect("a depth texture")];
            Bench { device, shared, reads, guides, depth_views, depth: 0.25 }
        }

        /// The corrected guides' reads, as [`prepare`] finds them.
        fn seen(&self, depth_inverted: bool) -> Corrected<'_> {
            let camera = Some(Eye::new().matrices(depth_inverted));
            let seen = Seen { depth: &self.reads[3], depth_inverted, camera };
            corrected(Some(&self.reads[2]), &seen, RENDER).expect("all there")
        }

        /// Runs the pass as the title's list would, the sky's pixels at
        /// depth `far`.
        fn run(&self, corrected: Option<Corrected>, far: f32) -> Guided {
            self.run_by(corrected, far, |list, reads| {
                record(&self.device, &self.shared, list, reads, &self.guides, RENDER);
            })
        }

        /// As [`Bench::run`], the pass recorded by `pass`.
        fn run_by(
            &self,
            corrected: Option<Corrected>,
            far: f32,
            pass: impl FnOnce(&ID3D12GraphicsCommandList, &Reads),
        ) -> Guided {
            let device = &self.device;
            let formats = [0, 1].map(|i| {
                // SAFETY: a plain query.
                unsafe { self.reads[i].GetDesc() }.Format
            });
            let reads = Reads {
                albedo: &self.reads[0],
                albedo_format: formats[0],
                gbuffer1: &self.reads[1],
                gbuffer1_format: formats[1],
                corrected,
            };
            let depth_state = |from, to| D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                Anonymous: D3D12_RESOURCE_BARRIER_0 {
                    Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                        // SAFETY: a borrowed pointer, not released (ManuallyDrop).
                        pResource: unsafe { std::mem::transmute_copy(&self.reads[3]) },
                        StateBefore: from,
                        StateAfter: to,
                        Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                    }),
                },
            };
            // SAFETY: objects of this device, alive until the wait below ends.
            unsafe {
                let kind = D3D12_COMMAND_LIST_TYPE_DIRECT;
                let queue: ID3D12CommandQueue =
                    device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: kind, ..Default::default() }).expect("a queue");
                let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(kind).expect("an allocator");
                let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, kind, &allocator, None).expect("a list");
                let view = self.depth_views.GetCPUDescriptorHandleForHeapStart();
                list.ResourceBarrier(&[depth_state(REST, D3D12_RESOURCE_STATE_DEPTH_WRITE)]);
                let clear = D3D12_CLEAR_FLAG_DEPTH | D3D12_CLEAR_FLAG_STENCIL;
                list.ClearDepthStencilView(view, clear, self.depth, 0x5A, None);
                for s in SURFACES.iter().filter(|s| s.sky) {
                    let [left, top] = s.pixel.map(|p| p as i32);
                    let pixel = windows::Win32::Foundation::RECT { left, top, right: left + 1, bottom: top + 1 };
                    list.ClearDepthStencilView(view, D3D12_CLEAR_FLAG_DEPTH, far, 0, Some(&[pixel]));
                }
                list.ResourceBarrier(&[depth_state(D3D12_RESOURCE_STATE_DEPTH_WRITE, REST)]);
                pass(&list, &reads);
                list.Close().expect("closed");
                queue.ExecuteCommandLists(&[Some(list.cast().expect("a command list"))]);
                let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).expect("a fence");
                queue.Signal(&fence, 1).expect("a signal");
                let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
                while fence.GetCompletedValue() < 1 {
                    assert!(std::time::Instant::now() < until, "the pass did not run");
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
            }
            [&self.guides.normals, &self.guides.diffuse, &self.guides.specular].map(|guide| {
                let mut texels = vec![[0u16; 4]; (RENDER[0] * RENDER[1]) as usize];
                // SAFETY: a CPU-visible texture of this size, and as many texels.
                unsafe {
                    guide.Map(0, None, None).expect("mapped");
                    guide.ReadFromSubresource(texels.as_mut_ptr().cast(), RENDER[0] * 8, 0, 0, None).expect("read");
                    guide.Unmap(0, None);
                }
                texels.into_iter().map(|t| t.map(half)).collect()
            })
        }
    }

    const COMMON: D3D12_BARRIER_LAYOUT = D3D12_BARRIER_LAYOUT_COMMON;

    /// Takes `texture` from one layout to another, everything before it and
    /// after it waiting: the title's barrier.
    fn move_layout(list: &ID3D12GraphicsCommandList, texture: &ID3D12Resource, from: D3D12_BARRIER_LAYOUT, to: D3D12_BARRIER_LAYOUT) {
        let barrier = D3D12_TEXTURE_BARRIER {
            SyncBefore: D3D12_BARRIER_SYNC_ALL,
            SyncAfter: D3D12_BARRIER_SYNC_ALL,
            AccessBefore: D3D12_BARRIER_ACCESS_COMMON,
            AccessAfter: D3D12_BARRIER_ACCESS_COMMON,
            LayoutBefore: from,
            LayoutAfter: to,
            // SAFETY: a borrowed pointer, not released (ManuallyDrop).
            pResource: unsafe { std::mem::transmute_copy(texture) },
            Subresources: D3D12_BARRIER_SUBRESOURCE_RANGE { IndexOrFirstMipLevel: u32::MAX, ..Default::default() },
            Flags: D3D12_TEXTURE_BARRIER_FLAG_NONE,
        };
        let group = D3D12_BARRIER_GROUP {
            Type: D3D12_BARRIER_TYPE_TEXTURE,
            NumBarriers: 1,
            Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: &raw const barrier },
        };
        let list: ID3D12GraphicsCommandList7 = list.cast().expect("a list with enhanced barriers");
        // SAFETY: an open list, a live texture, a barrier alive past the call.
        unsafe { list.Barrier(&[group]) };
    }

    /// The layer's list around `raw`.
    fn host_list(raw: &ID3D12GraphicsCommandList) -> crate::host::HostList {
        let (mut list, _log) = crate::host::pix_test_support::mock_host_list();
        list.list = raw.clone();
        list.list7 = raw.cast().expect("a list with enhanced barriers");
        list
    }

    /// How the title says the layout it left the targets in.
    #[derive(Clone, Copy, PartialEq)]
    enum Says {
        /// In lists submitted ahead.
        Ahead,
        /// In the upscaler's own list.
        InTheList,
    }

    /// A bench whose targets 0 to 2 are textures as the title makes them
    /// (targets, unordered access allowed, enhanced barriers' layouts), in
    /// the common layout.
    fn titles_bench() -> Bench {
        let mut bench = Bench::new(DXGI_FORMAT_R8G8B8A8_TYPELESS);
        let device: ID3D12Device10 = bench.device.cast().expect("a device with enhanced barriers");
        for read in &mut bench.reads[..READ] {
            let heap = D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_CUSTOM,
                CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
                MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
                ..Default::default()
            };
            let mut texels = vec![[0u8; 4]; (TARGETS[0] * TARGETS[1]) as usize];
            let mut made: Option<ID3D12Resource> = None;
            // SAFETY: a CPU-visible texture read into as many texels, and a
            // plain creation of one of the same size.
            unsafe {
                read.Map(0, None, None).expect("mapped");
                read.ReadFromSubresource(texels.as_mut_ptr().cast(), TARGETS[0] * 4, 0, 0, None).expect("read");
                read.Unmap(0, None);
                let d = read.GetDesc();
                let desc = D3D12_RESOURCE_DESC1 {
                    Dimension: d.Dimension,
                    Width: d.Width,
                    Height: d.Height,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    Format: d.Format,
                    SampleDesc: d.SampleDesc,
                    Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                    ..Default::default()
                };
                device
                    .CreateCommittedResource3(&heap, D3D12_HEAP_FLAG_NONE, &desc, COMMON, None, None, None, &mut made)
                    .expect("a texture in a layout");
            }
            let made = made.expect("a texture");
            write(&made, TARGETS, &texels);
            *read = made;
        }
        bench
    }

    /// The pass over targets the title left in `layouts`, by the way
    /// [`prepare`] goes; behind it they are taken back from those layouts,
    /// which the debug layer refuses if the pass left one in another.
    fn run_in(bench: &Bench, layouts: [u32; READ], says: Says) -> Guided {
        const FRAME: u64 = 1000;
        let layout = |i: usize| D3D12_BARRIER_LAYOUT(layouts[i] as i32);
        bench.run_by(Some(bench.seen(true)), 0.0, |raw, reads| {
            let list = host_list(raw);
            let copies: Vec<_> = (0..READ)
                .map(|i| {
                    move_layout(raw, &bench.reads[i], COMMON, layout(i));
                    let before = if says == Says::Ahead { layouts[i] } else { crate::barriers::LAYOUT_COMMON };
                    Arc::new(crate::resource::HostTexture::titles_for_test(bench.reads[i].clone(), before))
                })
                .collect();
            for (copy, layout) in copies.iter().zip(layouts).filter(|_| says == Says::InTheList) {
                list.stated(copy, crate::barriers::WHOLE, layout, true);
            }
            let mut around = Around::default();
            for (target, copy) in copies.iter().enumerate() {
                if says == Says::Ahead {
                    // Not trusted until watched for some frames.
                    let early = reach(&list, target, copy, FRAME, &mut Around::default());
                    assert_eq!(early.unwrap_err().why, LAYOUT_UNKNOWN);
                    if !crate::barriers::holds(layouts[target], crate::barriers::ACCESS_SHADER_RESOURCE) {
                        // Then no barrier from the submitted lists' word
                        // alone; the list's own makes it known.
                        let mut none = Around::default();
                        let late = reach(&list, target, copy, FRAME + 3, &mut none);
                        assert_eq!(late.unwrap_err().why, LAYOUT_UNKNOWN);
                        assert!(none.there.is_empty() && none.back.is_empty(), "no barrier is guessed");
                        list.stated(copy, crate::barriers::WHOLE, layouts[target], true);
                    }
                }
                reach(&list, target, copy, FRAME + 3, &mut around).expect("a known layout");
            }
            let held = |&layout: &u32| crate::barriers::holds(layout, crate::barriers::ACCESS_SHADER_RESOURCE);
            let moved = layouts.iter().filter(|l| !held(l)).count();
            assert_eq!((around.there.len(), around.back.len()), (moved, moved), "{layouts:?}");
            record_between(&bench.device, &bench.shared, &list, &around, reads, &bench.guides, RENDER);
            for i in 0..READ {
                move_layout(raw, &bench.reads[i], layout(i), COMMON);
            }
            crate::rrlayout::gone(list.id());
        })
    }

    /// Host layouts: a render target, unordered access, a shader's read, and
    /// the read of anything.
    const LEFT_IN: [[u32; READ]; 4] = [[2, 2, 2], [3, 3, 3], [6, 1, 2], [2, 3, 0]];

    #[test]
    fn targets_left_as_render_targets_or_in_unordered_access_are_read_right_on_warp() {
        let bench = titles_bench();
        for layouts in LEFT_IN {
            for says in [Says::Ahead, Says::InTheList] {
                check_corrected(&run_in(&bench, layouts, says));
            }
        }
    }

    #[test]
    fn a_target_given_up_or_in_doubt_is_not_read() {
        let bench = titles_bench();
        let list = crate::host::pix_test_support::mock_host_list().0;
        let title = |layout| Arc::new(crate::resource::HostTexture::titles_for_test(bench.reads[2].clone(), layout));
        let mut around = Around::default();
        let mut why = |copy: &Arc<_>, frame| reach(&list, 2, copy, frame, &mut around).err();
        // Given up by the lists submitted, and by this list.
        let given_up = title(crate::barriers::LAYOUT_UNDEFINED);
        why(&given_up, 10);
        assert_eq!(why(&given_up, 13).unwrap().why, GIVEN_UP);
        let here = title(6);
        list.stated(&here, crate::barriers::WHOLE, crate::barriers::LAYOUT_UNDEFINED, false);
        assert_eq!(why(&here, 10).unwrap().why, GIVEN_UP);
        // Another list, recorded and not submitted, leaves it a target: which
        // runs first is not known, until that one is submitted.
        let doubt = title(6);
        let other = u64::MAX - 5;
        why(&doubt, 10);
        crate::rrlayout::note_stated(other, &doubt, 2);
        let missing = why(&doubt, 13).unwrap();
        assert_eq!(missing.why, LAYOUT_UNKNOWN);
        assert!(missing.to_string().contains("Some(6) after the lists submitted") && missing.to_string().contains("[2]"), "{missing}");
        crate::rrlayout::gone(other);
        assert_eq!(why(&doubt, 13), None);
        assert!(around.there.is_empty() && around.back.is_empty(), "no barrier is guessed");
    }

    /// The pictures of `LARP_RR_GUIDES_SAVE`, from the card to the files.
    #[test]
    fn the_guides_are_saved_as_pictures_on_warp() {
        let bench = Bench::new(DXGI_FORMAT_R8G8B8A8_TYPELESS);
        let folder = std::env::temp_dir().join(format!("larp-rr-guides-{}", std::process::id()));
        std::fs::create_dir_all(&folder).expect("a folder");
        let colour = texture(&bench.device, TARGETS, DXGI_FORMAT_R11G11B10_FLOAT, D3D12_RESOURCE_STATE_COPY_SOURCE);
        let mut save = None;
        let guided = bench.run_by(Some(bench.seen(true)), 0.0, |raw, reads| {
            record(&bench.device, &bench.shared, raw, reads, &bench.guides, RENDER);
            let list7 = raw.cast().expect("a list");
            save = Some(crate::rrsave::record_for_test(&bench.device, &list7, &bench.guides, Some(&colour), RENDER, &folder));
        });
        save.expect("recorded")();
        let picture = |kind: &str| {
            let png = std::fs::read(folder.join(format!("test-{kind}.png"))).unwrap_or_else(|e| panic!("{kind}: {e}"));
            assert_eq!(png[16..24], [0, 0, 0, RENDER[0] as u8, 0, 0, 0, RENDER[1] as u8], "{kind}: its size");
            let len = u32::from_be_bytes(png[33..37].try_into().unwrap()) as usize;
            let mut raw = vec![0u8; ((RENDER[0] * 3 + 1) * RENDER[1]) as usize];
            let (out, rc) = zlib_rs::decompress_slice(&mut raw, &png[41..41 + len], zlib_rs::InflateConfig::default());
            assert_eq!((out.len(), rc), (((RENDER[0] * 3 + 1) * RENDER[1]) as usize, zlib_rs::ReturnCode::Ok), "{kind}");
            raw
        };
        let pictures = ["specular", "diffuse", "normals", "roughness", "colour"].map(picture);
        let _ = std::fs::remove_dir_all(&folder);
        for s in &SURFACES {
            let [x, y] = s.pixel.map(|p| p as usize);
            let texel = (y * RENDER[0] as usize) + x;
            for channel in 0..3 {
                let shown = |picture: usize| f64::from(pictures[picture][y * (RENDER[0] as usize * 3 + 1) + 1 + x * 3 + channel]);
                let specular = guided[2][texel][channel].clamp(0.0, 1.0);
                assert!((linear(shown(0) as u8) - specular).abs() < 0.006, "{}: {} for {specular}", s.name, shown(0));
                assert!((shown(2) / 127.5 - 1.0 - guided[0][texel][channel]).abs() < 0.006, "{}: the normal", s.name);
                assert!((shown(3) / 255.0 - guided[0][texel][3]).abs() < 0.003, "{}: the roughness", s.name);
            }
        }
    }

    fn near(got: &[f64], wanted: &[f64], what: &str) {
        for (g, w) in got.iter().zip(wanted) {
            // (A half's step just under 1 is 0.0005.)
            assert!((g - w).abs() < 1.2e-3, "{what}: {got:?}, not {wanted:?}");
        }
    }

    /// The diffuse albedo, normal and roughness of `s` in `guided`.
    fn check_surface(s: &Surface, guided: &Guided) -> (f64, f64) {
        let at = (s.pixel[1] * RENDER[0] + s.pixel[0]) as usize;
        let view = Eye::new().to_camera(s.pixel[0], s.pixel[1]);
        let bytes = gbuffer1(s, normal(s, view));
        let (n, roughness) = (unpacked(bytes), 1.0 - f64::from(bytes[0]) / 255.0);
        near(&guided[0][at], &[n[0], n[1], n[2], roughness], s.name);
        near(&guided[1][at], &[linear(ALBEDO[0]), linear(ALBEDO[1]), linear(ALBEDO[2]), 1.0], s.name);
        (roughness, dot(n, view))
    }

    fn check_corrected(guided: &Guided) {
        for s in &SURFACES {
            let at = (s.pixel[1] * RENDER[0] + s.pixel[0]) as usize;
            if s.sky {
                assert_eq!(guided[0][at], [0.0; 4], "{}: normal and roughness", s.name);
                assert_eq!(guided[1][at], [0.5, 0.5, 0.5, 1.0], "{}: diffuse albedo", s.name);
                assert_eq!(guided[2][at], [0.0, 0.0, 0.0, 1.0], "{}: specular albedo", s.name);
                continue;
            }
            let (roughness, nov) = check_surface(s, guided);
            assert!((nov - s.nov).abs() < 2e-3, "{}: the packed normal is seen at {nov}", s.name);
            let f0 = [0, 1, 2].map(|i| reflectance(gbuffer2(s)[i]));
            let [r, g, b] = f0.map(|f| nvidia(f, f0[1], roughness, nov));
            eprintln!(
                "{}: specular albedo {:.4} {:.4} {:.4}, by the formula {r:.4} {g:.4} {b:.4}; before {:.4}",
                s.name, guided[2][at][0], guided[2][at][1], guided[2][at][2], before(roughness)
            );
            near(&guided[2][at], &[r, g, b, 1.0], s.name);
        }
    }

    #[test]
    fn the_corrected_guides_are_nvidias_formula_on_known_surfaces_on_warp() {
        let bench = Bench::new(DXGI_FORMAT_R8G8B8A8_TYPELESS);
        check_corrected(&bench.run(Some(bench.seen(true)), 0.0));
        // The far plane at 1, and target 0 in a format with no sRGB view.
        let bench = Bench::new(DXGI_FORMAT_R8G8B8A8_UNORM);
        check_corrected(&bench.run(Some(bench.seen(false)), 1.0));
    }

    #[test]
    fn without_them_the_guides_are_as_before_on_warp() {
        let bench = Bench::new(DXGI_FORMAT_R8G8B8A8_TYPELESS);
        let guided = bench.run(None, 0.0);
        for s in &SURFACES {
            // The sky too: as the G-buffer has it.
            let (roughness, _) = check_surface(s, &guided);
            let at = (s.pixel[1] * RENDER[0] + s.pixel[0]) as usize;
            let v = before(roughness);
            near(&guided[2][at], &[v, v, v, 1.0], s.name);
        }
    }

    #[test]
    fn a_frame_without_target_2_or_the_camera_says_what_is_missing() {
        let bench = Bench::new(DXGI_FORMAT_R8G8B8A8_TYPELESS);
        let depth = &bench.reads[3];
        let camera = Some(Eye::new().matrices(true));
        let why = |gbuffer2, seen: &Seen, render| corrected(gbuffer2, seen, render).err().expect("something is missing").to_string();
        let target = Some(&bench.reads[2]);
        let seen = Seen { depth, depth_inverted: true, camera };
        assert_eq!(why(None, &seen, RENDER), "target 2 has no host copy");
        let why_small = why(target, &seen, [49, 20]);
        assert!(why_small.contains("target 2 (48x32, 1 samples) does not cover the render size 49x20"), "{why_small}");
        let blind = Seen { depth, depth_inverted: true, camera: None };
        assert!(why(target, &blind, RENDER).contains("camera"));
        let colour = Seen { depth: &bench.reads[1], depth_inverted: true, camera };
        assert!(why(target, &colour, RENDER).contains("depth has a format no read is known for"));
    }

    /// The pass on WARP under the D3D12 debug layer, which must find
    /// nothing wrong; a dispatch with no pipeline set is what it is shown to
    /// see.
    #[test]
    #[ignore = "the D3D12 debug layer (Graphics Tools), for the whole process; run by name"]
    fn the_pass_is_legal_by_the_debug_layer_on_warp() {
        let mut debug: Option<ID3D12Debug> = None;
        // SAFETY: before this process makes a device (run by name).
        unsafe {
            D3D12GetDebugInterface(&mut debug).expect("the D3D12 debug layer (install Graphics Tools)");
            let debug = debug.expect("the debug interface");
            debug.EnableDebugLayer();
            // (The layouts the shader reads through its table are looked at
            // on the card alone.)
            debug.cast::<ID3D12Debug1>().expect("validation on the card").SetEnableGPUBasedValidation(true);
        }
        let bench = Bench::new(DXGI_FORMAT_R8G8B8A8_TYPELESS);
        let errors_of = |device: &ID3D12Device| {
            let info: ID3D12InfoQueue = device.cast().expect("the debug layer's messages");
            let mut found = Vec::new();
            // SAFETY: each message is read into a buffer of the length asked.
            unsafe {
                for i in 0..info.GetNumStoredMessages() {
                    let mut len = 0usize;
                    let _ = info.GetMessage(i, None, &mut len);
                    let mut bytes = vec![0u64; len.div_ceil(8).max(1)];
                    let message = bytes.as_mut_ptr().cast::<D3D12_MESSAGE>();
                    if info.GetMessage(i, Some(message), &mut len).is_ok()
                        && ((*message).Severity == D3D12_MESSAGE_SEVERITY_ERROR
                            || (*message).Severity == D3D12_MESSAGE_SEVERITY_CORRUPTION)
                    {
                        let text = std::slice::from_raw_parts((*message).pDescription, (*message).DescriptionByteLength);
                        found.push(String::from_utf8_lossy(text).into_owned());
                    }
                }
                info.ClearStoredMessages();
            }
            found
        };
        let errors = || errors_of(&bench.device);
        check_corrected(&bench.run(Some(bench.seen(true)), 0.0));
        bench.run(None, 0.0);
        assert_eq!(errors(), Vec::<String>::new());
        // SAFETY: a live device; the list is only recorded and closed.
        unsafe {
            let kind = D3D12_COMMAND_LIST_TYPE_COMPUTE;
            let allocator: ID3D12CommandAllocator = bench.device.CreateCommandAllocator(kind).expect("an allocator");
            let list: ID3D12GraphicsCommandList = bench.device.CreateCommandList(0, kind, &allocator, None).expect("a list");
            list.SetComputeRootSignature(&bench.shared.root);
            list.Dispatch(1, 1, 1);
            let _ = list.Close();
        }
        assert!(!errors().is_empty(), "the debug layer did not see a dispatch without a pipeline");
        // Targets the title left as render targets, in unordered access and
        // in layouts that hold the read.
        let titles = titles_bench();
        for layouts in LEFT_IN {
            for says in [Says::Ahead, Says::InTheList] {
                check_corrected(&run_in(&titles, layouts, says));
                assert_eq!(errors_of(&titles.device), Vec::<String>::new(), "{layouts:?}");
            }
        }
        // And the same with no barrier around the pass, which it is to see:
        // what the pass did before it looked at the layout.
        for left in [D3D12_BARRIER_LAYOUT_RENDER_TARGET, D3D12_BARRIER_LAYOUT_UNORDERED_ACCESS] {
            let titles = titles_bench();
            titles.run_by(Some(titles.seen(true)), 0.0, |raw, reads| {
                move_layout(raw, &titles.reads[2], COMMON, left);
                record(&titles.device, &titles.shared, raw, reads, &titles.guides, RENDER);
                move_layout(raw, &titles.reads[2], left, COMMON);
            });
            let seen = errors_of(&titles.device);
            eprintln!("without a barrier, target 2 left in layout {}: {seen:?}", left.0);
            assert!(!seen.is_empty(), "the debug layer did not see a target read in layout {}", left.0);
        }
        // The copies for the pictures.
        let bench = Bench::new(DXGI_FORMAT_R8G8B8A8_TYPELESS);
        bench.run_by(Some(bench.seen(true)), 0.0, |raw, reads| {
            record(&bench.device, &bench.shared, raw, reads, &bench.guides, RENDER);
            let list7 = raw.cast().expect("a list");
            // (Kept past the run by the closure's caller: forgotten.)
            let folder = std::env::temp_dir();
            std::mem::forget(crate::rrsave::record_for_test(&bench.device, &list7, &bench.guides, None, RENDER, &folder));
        });
        assert_eq!(errors_of(&bench.device), Vec::<String>::new(), "the copies");
    }
}
