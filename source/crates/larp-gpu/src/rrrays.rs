//! The title's raw reflection rays for DLSS Ray Reconstruction
//! (`LARP_RR_RAW_REFLECTIONS=1`, off by default; only while Ray
//! Reconstruction answers the upscaler, [`crate::rrguide::capturing`]).
//!
//! **Why.** Ray Reconstruction (RR) replaces a renderer's own noise filters
//! and is to be given their input. The title traces one reflection ray for
//! each block of 2x2 pixels, spreads and averages the rays, and lights the
//! picture with the result, so RR gets a reflection already filtered twice.
//! Here RR alone is given a picture with the rays themselves:
//!
//! `colour + kept * strength * specular albedo * (ray - title's reflection)`
//!
//! The title's own passes, textures and constants stay as they are: glass,
//! exposure, bloom and the title's history read what they always read, and
//! handing RR the title's colour again is all there is to going back.
//!
//! **What is taken** (on the title's lists, right behind its dispatches,
//! [`after`]; programs by the first 8 bytes of their hash):
//!
//! * behind the first of the two spatial filters ([`Step::Filter`]):
//!   the rays' light (t387) and records (t330), and which pixels have a
//!   reflection (t242), into a buffer of the layer's;
//! * behind the history copy ([`Step::History`]): the finished reflection
//!   (u36, R9G9B9E5 in 32-bit integers).
//!
//! **The sizes** are those of the textures the title's own dispatch has bound:
//! the grid is the rays' light's (t387), the picture the filter's output's
//! (u31). The title fills its constants (b17, 0x00 and 0x30) from just such
//! two textures (read in its code, 1.0.2.1: 0x358DF90 takes each texture's
//! sides as they are, no part of one). So a grid is never smaller than its
//! texture, and a side that is odd is rounded up. That these textures are
//! those two is not taken on trust: the first pass compares the sizes with
//! b17 **on the card**, and where they differ it refuses the picture and
//! leaves what the constants named for the log. b17 lies in a buffer the GPU
//! owns (`crate::wcheap`): the title's memory there holds whatever was there
//! before, and read for the constants it gave no picture its rays in a whole
//! flight. What a pass here reads of a title buffer, it reads on the card
//! ([`card_copy`]).
//!
//! **What became of the pictures** is counted, each of them ([`Tally`]), and
//! said in one line after 120 and then every 300: how many got the rays, how
//! many did not and why.
//!
//! Nothing of the title's changes state: its dispatch has just used these
//! textures as ours reads them.
//!
//! **The swap** ([`swapped`]), on the upscaler's list before NGX's
//! evaluation: `rrrays.hlsl`. A block's ray went to one of its reflecting
//! pixels by chance and stands for all of them: that pixel shows the ray's
//! light times their number, the others none, which has the ray's own
//! average. `kept` is 1, or less where the title's colour holds less than
//! `strength * specular albedo * title's reflection` in a channel: there the
//! title dimmed its reflection by more than the albedo says (occlusion, fog
//! in front), and the ray is dimmed alike. Without it the pixels with no ray
//! stop at black, the one with the ray gets all of it, and the surface gets
//! brighter. A pixel keeps the title's colour, bit for bit, where its block
//! has no live ray, where it has no reflection, on the sky, and on surfaces
//! under [`SMOOTH`] roughness. Whole pictures keep it where the captures are
//! not this picture's: the card marks them fresh as it runs them and the
//! swap unmarks them, so what decides is the card's order, not the order the
//! title's threads recorded in.
//!
//! **How many blocks have a ray** is counted on the card now and then and
//! said in the log ([`Share`]), also with `LARP_REFL_KEEP_RAYS=1` alone: that
//! switch has the title cancel no ray for its surface's angle (`apps/larp`
//! `hooks.rs` `reflection_rays`), and is for both runs of a comparison.
//!
//! **Not verified in the title** (what [`Save`] is for): that u36 is the
//! texture its lighting reads (t40), and that the exposure pair in t90 are
//! inverses, so that ray, reflection and colour have one scale. The specular
//! albedo is [`crate::rrguide`]'s: where that is only an estimate
//! ([`guides_corrected`]), the noise RR is given is of the wrong strength,
//! and the log says so.
//!
//! The switch goes once flights and pictures have judged it: either this is
//! what RR gets, or the module is removed.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};

use larp_shader::ResourceType;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::askwhy::{Ask, Who};
use crate::descriptor::View;
use crate::host::HostList;

const SOURCE: &str = include_str!("rrrays.hlsl");

/// What these passes go under in the card's times (`crate::cardzones`).
pub(crate) const CARD_CAPTURE: &str = "layer: Ray Reconstruction's raw reflections, taken";
pub(crate) const CARD_SWAP: &str = "layer: Ray Reconstruction's raw reflections, put in";

/// The most light a weighted ray may bring, in the picture's units, so that
/// one ray that met a lamp does not become a spark over its neighbours. By
/// seven frames saved in flight: 32 took 6 to 62% of all the rays' light, as
/// the title's exposure puts daylight at 8 and more; 128 took 1 to 20%, 256
/// none to 2%. (`tools/measure/rr_raw_figures.py` has the same number.)
const CAP: f32 = 256.0;
/// Surfaces smoother than this keep the title's reflection: a mirror at one
/// ray in four pixels is where the title's rebuilding does best.
const SMOOTH: f32 = 0.05;

/// The state the picture for NGX rests in ([`crate::rrguide`]'s, too).
const REST: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;

// ----------------------------------------------------------------------------
// The switch

struct Settings {
    on: bool,
    strength: f32,
    saves: Vec<u64>,
    /// `saves` are seconds since the process was made, not frames.
    by_clock: bool,
    /// `LARP_REFL_KEEP_RAYS`: only counted here ([`Share`]).
    keep_rays: bool,
}

fn settings() -> &'static Settings {
    static SET: OnceLock<Settings> = OnceLock::new();
    SET.get_or_init(|| {
        let text = |name: &str| std::env::var_os(name).map(|v| v.to_string_lossy().into_owned());
        let set = Settings {
            on: larp_core::switch::on("LARP_RR_RAW_REFLECTIONS"),
            strength: strength(text("LARP_RR_RAW_STRENGTH").as_deref()),
            saves: saves(text("LARP_RR_RAW_SAVE").as_deref()),
            by_clock: by_clock(text("LARP_RR_RAW_SAVE").as_deref()),
            keep_rays: larp_core::switch::on("LARP_REFL_KEEP_RAYS"),
        };
        if set.on {
            tracing::info!(
                strength = set.strength,
                saves = ?set.saves,
                saves_by_clock = set.by_clock,
                keep_rays = set.keep_rays,
                "DLSS Ray Reconstruction: to be given the title's raw reflection rays (LARP_RR_RAW_REFLECTIONS)"
            );
        }
        set
    })
}

/// `LARP_RR_RAW_STRENGTH`: 0 to 1, 1 where it is unset or no number.
fn strength(set: Option<&str>) -> f32 {
    let Some(text) = set.map(str::trim).filter(|t| !t.is_empty()) else { return 1.0 };
    match text.parse::<f32>() {
        Ok(v) if v.is_finite() => v.clamp(0.0, 1.0),
        _ => {
            tracing::warn!("LARP_RR_RAW_STRENGTH: {text:?} is no number from 0 to 1; read as 1");
            1.0
        }
    }
}

/// Whether `LARP_RR_RAW_SAVE` names seconds (`200s,240s`): its first word
/// ends in an `s`.
fn by_clock(set: Option<&str>) -> bool {
    set.unwrap_or_default().split(',').next().is_some_and(|w| w.trim().ends_with('s'))
}

/// `LARP_RR_RAW_SAVE`: frame numbers or seconds, lowest first, eight at most.
fn saves(set: Option<&str>) -> Vec<u64> {
    let mut frames = Vec::new();
    for word in set.unwrap_or_default().split(',').map(str::trim).filter(|w| !w.is_empty()) {
        match word.strip_suffix('s').unwrap_or(word).parse() {
            Ok(frame) => frames.push(frame),
            Err(_) => tracing::warn!("LARP_RR_RAW_SAVE: {word:?} is no frame number and no second; ignored"),
        }
    }
    frames.sort_unstable();
    frames.dedup();
    frames.truncate(8);
    frames
}

/// Whether the title's reflection programs are to be shown to [`after`]: for
/// the rays, or only to count them. Nothing here runs otherwise.
#[inline]
pub(crate) fn on() -> bool {
    let settings = settings();
    settings.keep_rays || (settings.on && crate::rrguide::capturing())
}

/// Whether the rays are to be taken: asked for, and RR answers the upscaler
/// (or is about to).
fn taking() -> bool {
    settings().on && crate::rrguide::capturing()
}

/// Whether `guides` say each surface's own reflectance, which the swap is
/// weighted by, or one estimate for all.
fn guides_corrected(guides: &crate::rrguide::Guides) -> bool {
    guides.corrected
}

/// What the log says of a run whose swaps went by estimated guides:
/// `estimated` of `swaps`. Nothing where all were corrected.
fn guides_warning(estimated: u64, swaps: u64) -> Option<String> {
    (estimated > 0).then(|| {
        format!(
            "DLSS Ray Reconstruction: LARP_RR_RAW_REFLECTIONS is on WITHOUT the corrected guides for {estimated} of \
             {swaps} pictures: their rays are weighted by one estimated reflectance for every surface, so this run \
             does not show what raw reflections are worth. Set LARP_RR_GUIDES=1 (a build without that switch \
             cannot judge them)"
        )
    })
}

// ----------------------------------------------------------------------------
// The title's programs

/// What is taken behind a program of the title's reflection chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// `CS_SpatialFilter_Std` and `CS_SpatialFilter`: the rays. Both read
    /// the same rays; the see-through surfaces' chain has a filter of its
    /// own (`CS_SpatialFilterAlpha`), so the rays here are the opaque ones'.
    Filter,
    /// `CS_UpdateHistory`: the finished reflection.
    History,
}

/// The step behind the compute program `hash`, by the title's 1.0.2.1
/// programs. Another version of the title has other hashes: nothing is
/// taken, and RR gets the title's colour.
pub(crate) fn step(hash: &str) -> Option<Step> {
    match hash {
        "63381c3250b287fa" | "ff6fdf23ce0b9048" => Some(Step::Filter),
        "6fad2980c2774c90" => Some(Step::History),
        _ => None,
    }
}

/// The lighting pass that was read: its t40 should be u36 ([`light_reads`]).
pub(crate) const LIGHTING: &str = "1cd9bc634417a981";
/// The register it reads the finished reflection at.
pub(crate) const LIT_BY: u32 = 40;

/// The registers read: the chain's constants (b), the light's exposure, the
/// rays' light, their records, the mask (t), the filter's output and the
/// history (u).
const CHAIN: u32 = 17;
const CHAIN_BYTES: u64 = 0x340;
const EXPOSURE: u32 = 90;
const LIGHT: u32 = 387;
const RECORD: u32 = 330;
const MASK: u32 = 242;
const FILTERED: u32 = 31;
const HISTORY: u32 = 36;

/// The chain's sizes: the rays' grid, the picture, and how many pixels wide
/// a ray's block is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Sizes {
    traced: [u32; 2],
    full: [u32; 2],
    scale: u32,
}

impl Sizes {
    fn words(&self, strength: f32, sky: f32) -> Words {
        let Sizes { traced, full, scale } = *self;
        [
            traced[0],
            traced[1],
            full[0],
            full[1],
            scale,
            strength.to_bits(),
            CAP.to_bits(),
            SMOOTH.to_bits(),
            sky.to_bits(),
            0,
            0,
            0,
        ]
    }

    /// Counts the blocks into `into` (four words, zeros before), from the
    /// light, record and mask views of `table`; `constants`: the card's b17.
    fn count(&self, passes: &Passes, l: &ID3D12GraphicsCommandList, table: u32, constants: u64, into: &ID3D12Resource) {
        // SAFETY: a plain query of a live buffer.
        let to = unsafe { into.GetGPUVirtualAddress() };
        let bound = Bound { buffers: [to; 3], bytes: constants };
        passes.run(l, Program::Count, &self.words(0.0, 0.0), table, bound, self.traced.map(|v| v.div_ceil(8)));
    }
}

/// The chain's sizes from its textures', by the title's own rule: blocks of
/// 2x2 where the grid is smaller than the picture, else one ray a pixel.
fn sizes(traced: [u32; 2], full: [u32; 2]) -> Result<Sizes, String> {
    let scale = if traced[0] < full[0] { 2 } else { 1 };
    let sound = |v: &u32| (1..=8192).contains(v);
    // (A picture of an odd width has a last block that is half outside or,
    // rounded down, a last column of pixels without one.)
    if !traced.iter().chain(&full).all(sound) || (0..2).any(|i| (traced[i] * scale).abs_diff(full[i]) >= 2) {
        return Err(format!("a ray grid of {traced:?} is not one or half of the picture's {full:?}"));
    }
    Ok(Sizes { traced, full, scale })
}

// ----------------------------------------------------------------------------
// The passes

/// The passes' programs, by the define that picks each out of the source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Program {
    TakeRays,
    TakeClean,
    Swap,
    Clear,
    Count,
    Tell,
    DumpFloat,
    DumpFloatUnordered,
    DumpUint,
    DumpUintUnordered,
    DumpBuffer,
}

/// The programs the swap and the counts need; the rest are the save's.
const ALWAYS: usize = 6;
/// In the order of [`Program`].
const PROGRAMS: [(Program, &str, windows::core::PCSTR); 11] = [
    (Program::TakeRays, "#define TAKE_RAYS\n", windows::core::s!("take_rays")),
    (Program::TakeClean, "#define TAKE_CLEAN\n", windows::core::s!("take_clean")),
    (Program::Swap, "#define SWAP\n", windows::core::s!("swap")),
    (Program::Clear, "#define CLEAR\n", windows::core::s!("clear")),
    (Program::Count, "#define COUNT\n", windows::core::s!("count")),
    (Program::Tell, "#define TELL\n", windows::core::s!("tell")),
    (Program::DumpFloat, "#define DUMP_FLOAT\n", windows::core::s!("dump")),
    (Program::DumpFloatUnordered, "#define DUMP_FLOAT\n#define FROM_UAV\n", windows::core::s!("dump")),
    (Program::DumpUint, "#define DUMP_UINT\n", windows::core::s!("dump")),
    (Program::DumpUintUnordered, "#define DUMP_UINT\n#define FROM_UAV\n", windows::core::s!("dump")),
    (Program::DumpBuffer, "#define DUMP_BUFFER\n", windows::core::s!("dump")),
];

/// A table's descriptors: four shader views, then one unordered.
const TABLE: u32 = 5;
const UNORDERED: u32 = 4;
/// Tables in the heap, used in turn: three a frame, fifteen where a frame is
/// saved, so none is written again while a list in flight may read it.
const TABLES: u32 = 128;

/// The root constants (`Sizes` in the source).
type Words = [u32; 12];

struct Passes {
    root: ID3D12RootSignature,
    pipelines: Vec<ID3D12PipelineState>,
    views: ID3D12DescriptorHeap,
    cpu: usize,
    gpu: u64,
    step: u32,
    next: AtomicU32,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Passes {}
// SAFETY: as above; the counter is atomic.
unsafe impl Sync for Passes {}

/// What a run binds besides its table: the three buffers the layer's passes
/// write, and the title's buffer (its constants, or what a dump reads), on
/// the card, by address.
#[derive(Clone, Copy)]
struct Bound {
    buffers: [u64; 3],
    bytes: u64,
}

impl Passes {
    fn new(device: &ID3D12Device, saving: bool) -> Result<Passes, String> {
        let range = |kind, count, register, base| D3D12_DESCRIPTOR_RANGE {
            RangeType: kind,
            NumDescriptors: count,
            BaseShaderRegister: register,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: base,
        };
        let ranges = [
            range(D3D12_DESCRIPTOR_RANGE_TYPE_SRV, UNORDERED, 0, 0),
            range(D3D12_DESCRIPTOR_RANGE_TYPE_UAV, 1, 4, UNORDERED),
        ];
        let view = |kind, register| D3D12_ROOT_PARAMETER {
            ParameterType: kind,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                Descriptor: D3D12_ROOT_DESCRIPTOR { ShaderRegister: register, RegisterSpace: 0 },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        };
        let params = [
            crate::host::root_param_constants(0, size_of::<Words>() as u32 / 4),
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
            view(D3D12_ROOT_PARAMETER_TYPE_UAV, 0),
            view(D3D12_ROOT_PARAMETER_TYPE_UAV, 1),
            view(D3D12_ROOT_PARAMETER_TYPE_UAV, 2),
            view(D3D12_ROOT_PARAMETER_TYPE_SRV, 8),
        ];
        let desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: params.len() as u32,
            pParameters: params.as_ptr(),
            NumStaticSamplers: 0,
            pStaticSamplers: std::ptr::null(),
            Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
        };
        let kind = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
        // SAFETY: the description points at the live parameters and ranges;
        // each blob's bytes are used before it is dropped; plain creations
        // and queries.
        unsafe {
            let mut blob: Option<windows::Win32::Graphics::Direct3D::ID3DBlob> = None;
            D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)
                .map_err(|e| format!("the root signature ({e})"))?;
            let blob = blob.ok_or("the root signature (no blob)")?;
            let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
            let root: ID3D12RootSignature =
                device.CreateRootSignature(0, bytes).map_err(|e| format!("the root signature ({e})"))?;
            let mut pipelines = Vec::new();
            for (program, define, entry) in &PROGRAMS[..if saving { PROGRAMS.len() } else { ALWAYS }] {
                let code = crate::host::compile(&format!("{define}{SOURCE}"), *entry, windows::core::s!("cs_5_1"))
                    .map_err(|e| format!("the program {program:?} did not compile ({e})"))?;
                let pipeline: ID3D12PipelineState = device
                    .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                        pRootSignature: std::mem::transmute_copy(&root),
                        CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                        ..Default::default()
                    })
                    .map_err(|e| format!("the pipeline of {program:?} ({e})"))?;
                pipelines.push(pipeline);
            }
            let views: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: kind,
                    NumDescriptors: TABLE * TABLES,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .map_err(|e| format!("the heap ({e})"))?;
            Ok(Passes {
                cpu: views.GetCPUDescriptorHandleForHeapStart().ptr,
                gpu: views.GetGPUDescriptorHandleForHeapStart().ptr,
                step: device.GetDescriptorHandleIncrementSize(kind),
                next: AtomicU32::new(0),
                views,
                root,
                pipelines,
            })
        }
    }

    /// The next table's first slot.
    fn table(&self) -> u32 {
        self.next.fetch_add(1, Relaxed) % TABLES * TABLE
    }

    fn slot(&self, table: u32, at: u32) -> D3D12_CPU_DESCRIPTOR_HANDLE {
        D3D12_CPU_DESCRIPTOR_HANDLE { ptr: self.cpu + ((table + at) * self.step) as usize }
    }

    /// Records one run of `program`, after everything before it on the list
    /// has written, and before what follows reads. Leaves our heap, root
    /// signature and pipeline set: the caller restores the title's.
    fn run(&self, l: &ID3D12GraphicsCommandList, program: Program, words: &Words, table: u32, bound: Bound, groups: [u32; 2]) {
        let Some(pipeline) = self.pipelines.get(program as usize) else { return };
        let table = D3D12_GPU_DESCRIPTOR_HANDLE { ptr: self.gpu + u64::from(table * self.step) };
        // SAFETY: an open list; our heap, root signature and pipelines live
        // for the program; the table's slots the program reads were written
        // by the caller, and the buffers are held by the list.
        unsafe {
            l.ResourceBarrier(&[unordered_barrier()]);
            l.SetDescriptorHeaps(&[Some(self.views.clone())]);
            l.SetComputeRootSignature(&self.root);
            l.SetPipelineState(pipeline);
            l.SetComputeRoot32BitConstants(0, words.len() as u32, words.as_ptr().cast(), 0);
            l.SetComputeRootDescriptorTable(1, table);
            for (i, at) in bound.buffers.into_iter().enumerate() {
                l.SetComputeRootUnorderedAccessView(2 + i as u32, at);
            }
            l.SetComputeRootShaderResourceView(5, bound.bytes);
            l.Dispatch(groups[0], groups[1], 1);
            l.ResourceBarrier(&[unordered_barrier()]);
        }
    }
}

/// Whatever was written as unordered access is seen by what follows.
fn unordered_barrier() -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        ..Default::default()
    }
}

fn transition(r: &ID3D12Resource, from: D3D12_RESOURCE_STATES, to: D3D12_RESOURCE_STATES) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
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
    }
}

fn passes(device: &ID3D12Device) -> Result<&'static Passes, &'static str> {
    static MADE: OnceLock<Result<Passes, String>> = OnceLock::new();
    MADE.get_or_init(|| Passes::new(device, !settings().saves.is_empty())).as_ref().map_err(String::as_str)
}

/// What one size of picture is kept in: made anew where the sizes change, so
/// a capture of another size is never found fresh (new memory is zeros).
struct Set {
    /// Which of the run's sets this is, for the [`Tally`].
    number: u64,
    sizes: Sizes,
    /// Rays, Clean and State of the source.
    buffers: [ID3D12Resource; 3],
    /// The picture for NGX, in [`REST`] between lists.
    picture: ID3D12Resource,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Set {}
// SAFETY: as above.
unsafe impl Sync for Set {}

/// The bytes of a set's State (nine words, on 16).
const STATE_BYTES: u64 = 48;

static SET: Mutex<Option<Arc<Set>>> = Mutex::new(None);

fn current() -> Option<Arc<Set>> {
    SET.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Lets the captures' memory go: RR will not answer the upscaler after all.
/// Lists that use it hold it until they have run.
pub(crate) fn let_go() {
    if settings().on {
        tracing::warn!(
            "LARP_RR_RAW_REFLECTIONS does nothing from here on: Ray Reconstruction does not answer the upscaler, and \
             only it is given the title's raw reflection rays"
        );
    }
    *SET.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

fn buffer(device: &ID3D12Device, bytes: u64, readback: bool) -> Result<ID3D12Resource, String> {
    let heap = D3D12_HEAP_PROPERTIES {
        Type: if readback { D3D12_HEAP_TYPE_READBACK } else { D3D12_HEAP_TYPE_DEFAULT },
        ..Default::default()
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes.max(16),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: if readback { D3D12_RESOURCE_FLAG_NONE } else { D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS },
        ..Default::default()
    };
    let state = if readback { D3D12_RESOURCE_STATE_COPY_DEST } else { D3D12_RESOURCE_STATE_COMMON };
    committed(device, &heap, &desc, state)
}

fn committed(
    device: &ID3D12Device,
    heap: &D3D12_HEAP_PROPERTIES,
    desc: &D3D12_RESOURCE_DESC,
    state: D3D12_RESOURCE_STATES,
) -> Result<ID3D12Resource, String> {
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: plain creation of a resource.
    unsafe { device.CreateCommittedResource(heap, D3D12_HEAP_FLAG_NONE, desc, state, None, &mut made) }
        .map_err(|e| format!("no memory for the reflection rays ({e})"))?;
    let made = made.ok_or("no memory for the reflection rays")?;
    // Counted with RR's guides (`crate::rrguide`), the way back apart.
    let pool = if heap.Type == D3D12_HEAP_TYPE_READBACK {
        crate::hostmem::Pool::ReadBack
    } else {
        crate::hostmem::Pool::FrameGen
    };
    crate::hostmem::committed(pool, heap, &made);
    Ok(made)
}

impl Set {
    fn new(device: &ID3D12Device, sizes: Sizes) -> Result<Set, String> {
        let texels = |s: [u32; 2]| u64::from(s[0]) * u64::from(s[1]);
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: u64::from(sizes.full[0]),
            Height: sizes.full[1],
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        static MADE: AtomicU64 = AtomicU64::new(0);
        Ok(Set {
            number: MADE.fetch_add(1, Relaxed),
            sizes,
            buffers: [
                buffer(device, texels(sizes.traced) * 8, false)?,
                buffer(device, texels(sizes.full) * 4, false)?,
                buffer(device, STATE_BYTES, false)?,
            ],
            picture: committed(device, &heap, &desc, REST)?,
        })
    }

    fn bound(&self) -> Bound {
        // SAFETY: plain queries of live buffers.
        let buffers = self.buffers.each_ref().map(|b| unsafe { b.GetGPUVirtualAddress() });
        Bound { buffers, bytes: 0 }
    }

    fn words(&self, strength: f32, sky: f32) -> Words {
        self.sizes.words(strength, sky)
    }

    /// The rays, from the light, record and mask views of `table`; fresh only
    /// if `constants` (the card's b17, by address) name these sizes.
    fn take_rays(&self, passes: &Passes, l: &ID3D12GraphicsCommandList, table: u32, constants: u64) {
        let groups = self.sizes.traced.map(|v| v.div_ceil(8));
        let bound = Bound { bytes: constants, ..self.bound() };
        passes.run(l, Program::TakeRays, &self.words(0.0, 0.0), table, bound, groups);
    }

    /// The state's words as they are where the list stands, into `into`
    /// ([`STATE_BYTES`]).
    fn tell(&self, passes: &Passes, l: &ID3D12GraphicsCommandList, into: &ID3D12Resource) {
        let mut bound = self.bound();
        // SAFETY: a plain query of a live buffer.
        bound.buffers[0] = unsafe { into.GetGPUVirtualAddress() };
        passes.run(l, Program::Tell, &self.words(0.0, 0.0), passes.table(), bound, [1, 1]);
    }

    /// The finished reflection, from the unordered view of `table`.
    fn take_clean(&self, passes: &Passes, l: &ID3D12GraphicsCommandList, table: u32) {
        let groups = self.sizes.full.map(|v| v.div_ceil(8));
        passes.run(l, Program::TakeClean, &self.words(0.0, 0.0), table, self.bound(), groups);
    }

    /// The picture, from the views [`Set::views`] made in `table`; the
    /// captures are used up.
    fn swap(&self, passes: &Passes, l: &ID3D12GraphicsCommandList, table: u32, strength: f32, sky: f32) {
        let words = self.words(strength, sky);
        let groups = self.sizes.full.map(|v| v.div_ceil(8));
        // SAFETY: an open list and a live texture, in the state it rests in.
        unsafe { l.ResourceBarrier(&[transition(&self.picture, REST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)]) };
        passes.run(l, Program::Swap, &words, table, self.bound(), groups);
        passes.run(l, Program::Clear, &words, table, self.bound(), [1, 1]);
        // SAFETY: as above.
        unsafe { l.ResourceBarrier(&[transition(&self.picture, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, REST)]) };
    }

    /// The swap's views in `table`: the colour, the guides' normals and
    /// specular albedo, the depth (each with the format it is read in), and
    /// the picture.
    fn views(&self, device: &ID3D12Device, passes: &Passes, table: u32, reads: [(&ID3D12Resource, DXGI_FORMAT); 4]) {
        for (i, (r, format)) in reads.into_iter().enumerate() {
            // SAFETY: a live resource and a slot of our heap.
            unsafe { device.CreateShaderResourceView(r, Some(&srv(format)), passes.slot(table, i as u32)) };
        }
        let view = uav(DXGI_FORMAT_R16G16B16A16_FLOAT);
        let at = passes.slot(table, UNORDERED);
        // SAFETY: as above.
        unsafe { device.CreateUnorderedAccessView(&self.picture, None::<&ID3D12Resource>, Some(&view), at) };
    }
}

fn srv(format: DXGI_FORMAT) -> D3D12_SHADER_RESOURCE_VIEW_DESC {
    D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: format,
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1, ..Default::default() },
        },
    }
}

fn uav(format: DXGI_FORMAT) -> D3D12_UNORDERED_ACCESS_VIEW_DESC {
    D3D12_UNORDERED_ACCESS_VIEW_DESC {
        Format: format,
        ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
        Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_UAV { MipSlice: 0, PlaneSlice: 0 } },
    }
}

/// The format a colour of `format` is read in, if its every value fits the
/// picture's halves: only then is an untouched pixel the title's own.
fn colour_read(format: DXGI_FORMAT) -> Option<DXGI_FORMAT> {
    match format {
        DXGI_FORMAT_R16G16B16A16_FLOAT | DXGI_FORMAT_R16G16B16A16_TYPELESS => Some(DXGI_FORMAT_R16G16B16A16_FLOAT),
        DXGI_FORMAT_R11G11B10_FLOAT => Some(DXGI_FORMAT_R11G11B10_FLOAT),
        _ => None,
    }
}

// ----------------------------------------------------------------------------
// On the title's lists

/// Why a frame's rays were not taken or put in: each reason once, eight of
/// them at most ([`Tally`] has their numbers).
fn say(why: &str) {
    static SAID: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    if said.len() < 8 && !said.iter().any(|s| s == why) {
        said.push(why.to_owned());
        tracing::warn!("DLSS Ray Reconstruction: it gets the title's own reflections: {why} (each reason said once)");
    }
}

/// What became of every picture the upscaler was given while the rays are
/// asked for: refused here, by reason, or left to the card, which counts what
/// it found ([`Set::tell`]). Without it a run whose rays never came would pass
/// for one in which they made no difference.
struct Tally {
    pictures: u64,
    refused: Vec<(String, u64)>,
    /// What is wrong with the captures, while something is: why there are
    /// none, or no fresh ones.
    fault: Option<String>,
    /// By set: the pictures given the rays, without a fresh capture, and of
    /// other sizes on the card.
    card: Vec<(u64, [u64; 3])>,
    /// The sizes the card named at the last picture of other sizes.
    named: [f32; 4],
}

static TALLY: Mutex<Tally> = Mutex::new(Tally::NONE);

fn tally() -> std::sync::MutexGuard<'static, Tally> {
    TALLY.lock().unwrap_or_else(|e| e.into_inner())
}

/// The pictures up to one, for the line said once the card has run it.
#[derive(Clone, Debug, Default, PartialEq)]
struct Until {
    pictures: u64,
    refused: Vec<(String, u64)>,
}

impl Tally {
    const NONE: Tally = Tally { pictures: 0, refused: Vec::new(), fault: None, card: Vec::new(), named: [0.0; 4] };
    /// Distinct reasons kept; the rest go under one name.
    const REASONS: usize = 8;

    /// Another picture, and why it was refused if it was; the count to say
    /// now and then: after 120 pictures and every 300.
    fn picture(&mut self, refused: Option<&str>) -> Option<Until> {
        self.pictures += 1;
        if let Some(why) = refused {
            let known = self.refused.iter().any(|(r, _)| r == why);
            let why = if known || self.refused.len() < Tally::REASONS { why } else { "other reasons" };
            match self.refused.iter_mut().find(|(r, _)| r == why) {
                Some((_, n)) => *n += 1,
                None => self.refused.push((why.to_owned(), 1)),
            }
        }
        (self.pictures == 120 || self.pictures.is_multiple_of(300))
            .then(|| Until { pictures: self.pictures, refused: self.refused.clone() })
    }

    /// How the captures fare: `fault` of a capture at `step`, or none. (With
    /// no rays the finished reflection has no place either: the first of the
    /// two is the reason.)
    fn captured(&mut self, step: Step, fault: Option<&str>) {
        match fault {
            Some(why) if step == Step::Filter || self.fault.is_none() => self.fault = Some(why.to_owned()),
            None if step == Step::Filter => self.fault = None,
            _ => {}
        }
    }

    /// The state of set `number` as the card had it (its words): counts that
    /// only grow, whichever list lands first.
    fn landed(&mut self, number: u64, state: &[u32; 9]) {
        let counts = [state[2], state[3], state[4]].map(u64::from);
        if counts[2] > 0 {
            self.named = [state[5], state[6], state[7], state[8]].map(f32::from_bits);
        }
        match self.card.iter_mut().find(|(n, _)| *n == number) {
            Some((_, had)) => *had = std::array::from_fn(|i| had[i].max(counts[i])),
            None => self.card.push((number, counts)),
        }
    }

    /// The log's line, and whether it is a warning: no picture got the rays.
    fn line(&self, until: &Until) -> (String, bool) {
        let [given, stale, other] = [0, 1, 2].map(|i| self.card.iter().map(|(_, c)| c[i]).sum::<u64>());
        let mut why: Vec<String> = until.refused.iter().map(|(why, n)| format!("{n}: {why}")).collect();
        if stale > 0 {
            why.push(format!("{stale}: no fresh capture of the rays and the finished reflection"));
        }
        if other > 0 {
            let [a, b, c, d] = self.named;
            why.push(format!(
                "{other}: the chain's constants on the card name other sizes than its textures have (a ray grid of \
                 {a}x{b}, a picture of {c}x{d})"
            ));
        }
        let refused: u64 = until.refused.iter().map(|(_, n)| n).sum();
        let told = refused + given + stale + other;
        if told < until.pictures {
            why.push(format!("{}: not told by the card yet", until.pictures - told));
        }
        if let Some(fault) = &self.fault {
            why.push(format!("the last capture failed: {fault}"));
        }
        let all = until.pictures;
        let mut line = if given == 0 {
            format!("raw reflections for Ray Reconstruction: NONE of the {all} pictures so far got the title's rays")
        } else {
            format!(
                "raw reflections for Ray Reconstruction: {given} of the {all} pictures so far got the title's rays, {} \
                 did not",
                all.saturating_sub(given)
            )
        };
        if !why.is_empty() {
            line = format!("{line}. Why: {}", why.join("; "));
        }
        (line, given == 0)
    }

    fn say(&self, until: &Until) {
        match self.line(until) {
            (line, true) => tracing::warn!("{line}"),
            (line, false) => tracing::info!("{line}"),
        }
        if let Some(warning) = guides_warning(ESTIMATED.load(Relaxed), SWAPS.load(Relaxed)) {
            tracing::warn!("{warning}");
        }
    }
}

/// The upscaler got a picture that no swap was tried for, and why. Nothing
/// where the rays are not asked for.
pub(crate) fn missed(list: &HostList, why: &str) {
    if settings().on {
        ended(list, Some(why));
    }
}

/// Counts a picture and, when it is time, has the line said once `list` has
/// run (at once where the card has nothing to tell).
fn ended(list: &HostList, refused: Option<&str>) {
    let Some(until) = tally().picture(refused) else { return };
    let asked = current().is_some_and(|set| {
        let asked = ask(list, &set, Some(until.clone()));
        asked.map_err(|why| say(&why)).is_ok()
    });
    if !asked {
        tally().say(&until);
    }
}

/// Has the card tell the state of `set` as it is where `list` stands, for the
/// [`Tally`] and, with `until`, for its line. Sets our heap, root signature
/// and pipeline.
fn ask(list: &HostList, set: &Arc<Set>, until: Option<Until>) -> Result<(), String> {
    let host = crate::host::host().ok_or("no host device")?;
    let passes = passes(&host.device)?;
    let into = buffer(&host.device, STATE_BYTES, false)?;
    set.tell(passes, &list.list, &into);
    list.hold(Box::new(set.clone()));
    list.keep(&into);
    land(&host.device, list, &into, STATE_BYTES, Landing::Counts(set.number, until))
}

/// The view a program names at a register of this kind.
pub(crate) type Find<'a> = &'a dyn Fn(ResourceType, u32) -> Option<View>;

/// Behind a dispatch of the title's on `list`, of the program `hash` that
/// `step` is behind: takes what it read or wrote. Whether anything was
/// recorded: the title's state is then to be set again.
pub(crate) fn after(list: &HostList, step: Step, hash: &str, find: Find) -> bool {
    // Both filters read the same rays: the picture's first takes them.
    static LAST: Mutex<Option<Filtered>> = Mutex::new(None);
    let first = {
        use windows::core::Interface;
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        first_of_picture(&mut last, list.list.as_raw() as usize, step, hash)
    };
    let raw = taking();
    let save = match step {
        _ if !raw => None,
        Step::Filter if first => save_begun(crate::frame::current()),
        _ => saving(),
    };
    let count = first && step == Step::Filter && Share::due();
    if !(first && raw) && save.is_none() && !count {
        return false;
    }
    crate::cardzones::own(list, CARD_CAPTURE);
    if first && raw {
        let fault = take(list, step, hash, find).err();
        tally().captured(step, fault.as_deref());
        if let Some(why) = fault {
            say(&why);
        }
    }
    if count && let Err(why) = Share::count(list, hash, find) {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            tracing::warn!("reflection rays: not counted: {why} (said once)");
        }
    }
    if let Some(save) = save {
        save.behind(list, step, hash, first, find);
    }
    true
}

/// The list a filter was last seen on, and its program.
type Filtered = (usize, String);

/// Whether this dispatch is where its picture's capture is taken: any history
/// copy, and the first of the two filters, which the title records one behind
/// the other on one list. Not told by the frame's number: the title's threads
/// record while that changes, and a change between the two filters had the
/// next picture's pass for the second of a picture already taken. A doubt
/// (another list) takes the same rays twice, which costs a pass and no more.
fn first_of_picture(last: &mut Option<Filtered>, list: usize, step: Step, program: &str) -> bool {
    let before = last.take();
    if step == Step::History {
        return true;
    }
    if before.is_some_and(|(at, other)| at == list && other != program) {
        return false;
    }
    *last = Some((list, program.to_owned()));
    true
}

/// How many of the blocks that have a reflection have a live ray, on the
/// title's own textures: a first look after 60 pictures, then one in 300.
struct Share;

/// The looks' sums: blocks with a reflection, then of them those with a live
/// ray, a cancelled one and none.
static SHARES: Mutex<([u64; 4], u64)> = Mutex::new(([0; 4], 0));

impl Share {
    fn due() -> bool {
        static PICTURES: AtomicU64 = AtomicU64::new(0);
        PICTURES.fetch_add(1, Relaxed) % 300 == 60
    }

    fn count(list: &HostList, hash: &str, find: Find) -> Result<(), String> {
        let host = crate::host::host().ok_or("no host device")?;
        let passes = passes(&host.device)?;
        let table = passes.table();
        let (sizes, constants) = ray_views(list, passes, table, hash, find)?;
        let into = buffer(&host.device, 16, false)?;
        sizes.count(passes, &list.list, table, constants, &into);
        list.keep(&into);
        land(&host.device, list, &into, 16, Landing::Share)
    }

    /// The log's line for a look, given the sums of all so far.
    fn line(now: [u32; 4], all: [u64; 4], looks: u64, keep_rays: bool) -> String {
        let of = |part: u64, blocks: u64| 100.0 * part as f64 / blocks.max(1) as f64;
        let [blocks, live, cancelled, none] = now.map(u64::from);
        format!(
            "reflection rays: {:.1}% of the {blocks} blocks with a reflection have a live ray in this picture \
             (cancelled {:.1}%, never traced {:.1}%); {:.1}% over the {looks} pictures looked at so far \
             (LARP_REFL_KEEP_RAYS {})",
            of(live, blocks),
            of(cancelled, blocks),
            of(none, blocks),
            of(all[1], all[0]),
            if keep_rays { "on" } else { "off" }
        )
    }

    fn landed(now: [u32; 4]) {
        if now[0] == u32::MAX {
            tracing::warn!(
                "reflection rays: not counted in this picture: the chain's constants on the card name other sizes than \
                 its textures have"
            );
            return;
        }
        let mut shares = SHARES.lock().unwrap_or_else(|e| e.into_inner());
        for (sum, n) in shares.0.iter_mut().zip(now) {
            *sum += u64::from(n);
        }
        shares.1 += 1;
        tracing::info!("{}", Share::line(now, shares.0, shares.1, settings().keep_rays));
    }
}

/// The views of the rays' light, their records and the mask in the first
/// slots of `table`; the chain's sizes, by its textures, and its constants on
/// the card, which the passes hold those against.
fn ray_views(list: &HostList, passes: &Passes, table: u32, hash: &str, find: Find) -> Result<(Sizes, u64), String> {
    let view = checked_view(list, passes, table, hash, find);
    let traced = view(ResourceType::Srv, LIGHT, 0, false, [1, 1])?;
    let full = view(ResourceType::Uav, FILTERED, UNORDERED, false, [1, 1])?;
    let sizes = sizes(traced, full)?;
    view(ResourceType::Srv, RECORD, 1, true, sizes.traced)?;
    view(ResourceType::Srv, MASK, 2, true, sizes.full)?;
    let on_card = |address, len| card_copy(list, address, len, Who::TableCbv);
    Ok((sizes, chain_constants(find, 0x40, &on_card)?))
}

/// Where the card has the title's `len` bytes at `address`: its own copy,
/// brought up to date like for the title's dispatches and held by the list.
/// Never the title's memory, which may be a buffer the GPU owns.
#[track_caller]
fn card_copy(list: &HostList, address: u64, len: u64, who: Who) -> Result<u64, String> {
    let copy = crate::shadow::find(address, len).ok_or("no copy on the card")?;
    if copy.left(address) < len {
        return Err("its copy on the card is shorter".to_owned());
    }
    copy.refresh(list, address, len, Ask::sized(who, len));
    list.keep(&copy.buffer);
    let gpu = copy.gpu(address);
    if gpu.is_multiple_of(4) { Ok(gpu) } else { Err("its copy on the card is not on 4 bytes".to_owned()) }
}

/// Makes the title's view at a register in slot `at` of `table`: a texture of
/// integers or of floats that covers `needed`. The size it is seen in.
fn checked_view<'a>(
    list: &'a HostList,
    passes: &'a Passes,
    table: u32,
    hash: &'a str,
    find: Find<'a>,
) -> impl Fn(ResourceType, u32, u32, bool, [u32; 2]) -> Result<[u32; 2], String> + 'a {
    move |kind, register, at, integer, needed| {
        let name = format!("{hash}'s {}{register}", if kind == ResourceType::Uav { "u" } else { "t" });
        let view = find(kind, register).ok_or_else(|| format!("{name} is not in its tables"))?;
        let (texture, format) = title_view(passes, table, at, &view).ok_or_else(|| format!("{name} has no host texture"))?;
        if is_integer(format) != integer {
            return Err(format!("{name} has a format this does not read ({})", format.0));
        }
        // SAFETY: a plain query of a live resource.
        let d = unsafe { texture.GetDesc() };
        let size = [d.Width as u32, d.Height].map(|side| side.checked_shr(level(&view)).unwrap_or(0).max(1));
        if (0..2).any(|i| size[i] < needed[i]) {
            return Err(format!("{name} ({}x{}) does not cover {needed:?}", size[0], size[1]));
        }
        list.keep(&texture);
        Ok(size)
    }
}

fn take(list: &HostList, step: Step, hash: &str, find: Find) -> Result<(), String> {
    let host = crate::host::host().ok_or("no host device")?;
    let passes = passes(&host.device)?;
    let table = passes.table();
    match step {
        Step::Filter => {
            let (sizes, constants) = ray_views(list, passes, table, hash, find)?;
            let mut before = None;
            let set = {
                let mut set = SET.lock().unwrap_or_else(|e| e.into_inner());
                match &*set {
                    Some(set) if set.sizes == sizes => set.clone(),
                    _ => {
                        let made = Arc::new(Set::new(&host.device, sizes)?);
                        tracing::info!(?sizes, "DLSS Ray Reconstruction: the title's reflection rays are taken");
                        before = set.replace(made.clone());
                        made
                    }
                }
            };
            // What the card counted at the size before stays in the count.
            if let Some(before) = before
                && let Err(why) = ask(list, &before, None)
            {
                say(&why);
            }
            set.take_rays(passes, &list.list, table, constants);
            list.hold(Box::new(set));
        }
        Step::History => {
            let set = current().ok_or("the finished reflection came before any rays")?;
            checked_view(list, passes, table, hash, find)(ResourceType::Uav, HISTORY, UNORDERED, true, set.sizes.full)?;
            set.take_clean(passes, &list.list, table);
            list.hold(Box::new(set));
        }
    }
    Ok(())
}

/// Makes the title's `view` in a slot of ours: its host texture and the
/// format it is seen in. Buffers and views without a host texture: none.
fn title_view(passes: &Passes, table: u32, at: u32, view: &View) -> Option<(ID3D12Resource, DXGI_FORMAT)> {
    let format: Option<u32> = match view {
        View::Shader(_, desc) | View::Unordered(_, _, desc) => desc.map(|d| d[0]),
        View::Placed(_, _, desc) => Some(desc[0]),
        _ => return None,
    };
    let texture = crate::descriptor::host::make(view, passes.slot(table, at))?.0?;
    // SAFETY: a plain query of a live resource.
    let desc = unsafe { texture.GetDesc() };
    if desc.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D || desc.SampleDesc.Count != 1 {
        return None;
    }
    let format = format.map(|f| DXGI_FORMAT(crate::resource::pc_format(f) as i32)).filter(|f| f.0 != 0);
    Some((texture, format.unwrap_or(desc.Format)))
}

/// The level of its texture a view begins at.
fn level(view: &View) -> u32 {
    match view {
        View::Shader(_, Some(desc)) => desc[4],
        View::Unordered(_, _, Some(desc)) => desc[2],
        View::Placed(unordered, _, desc) => desc[if *unordered { 2 } else { 4 }],
        _ => 0,
    }
}

/// Whether shaders read `format` as integers.
fn is_integer(format: DXGI_FORMAT) -> bool {
    matches!(
        format,
        DXGI_FORMAT_R32G32B32A32_UINT
            | DXGI_FORMAT_R16G16B16A16_UINT
            | DXGI_FORMAT_R32G32_UINT
            | DXGI_FORMAT_R10G10B10A2_UINT
            | DXGI_FORMAT_R8G8B8A8_UINT
            | DXGI_FORMAT_R16G16_UINT
            | DXGI_FORMAT_R32_UINT
            | DXGI_FORMAT_R8G8_UINT
            | DXGI_FORMAT_R16_UINT
            | DXGI_FORMAT_R8_UINT
            | DXGI_FORMAT_X32_TYPELESS_G8X24_UINT
            | DXGI_FORMAT_X24_TYPELESS_G8_UINT
    )
}

/// The chain's constants on the card, `len` bytes of them or more, by address;
/// `on_card` finds the card's copy of the title's bytes ([`card_copy`]).
fn chain_constants(find: Find, len: u64, on_card: &dyn Fn(u64, u64) -> Result<u64, String>) -> Result<u64, String> {
    let Some(View::Constant(address, size)) = find(ResourceType::Cbv, CHAIN) else {
        return Err(format!("the chain's constants (b{CHAIN}) are not in its tables"));
    };
    if u64::from(size) < len {
        return Err(format!("the chain's constants (b{CHAIN}) have {size} bytes"));
    }
    on_card(address, len).map_err(|why| format!("the chain's constants (b{CHAIN}): {why}"))
}

/// Before NGX's evaluation of a picture of `render` size on `list`: records
/// the swap and gives the picture for RR, held by the list and readable as
/// NGX's inputs are; none where the title's colour is to be used. The state
/// it leaves on the list is restored with NGX's.
pub(crate) fn swapped(
    list: &HostList,
    colour: &ID3D12Resource,
    depth: &ID3D12Resource,
    depth_inverted: bool,
    guides: &crate::rrguide::Guides,
    render: [u32; 2],
) -> Option<ID3D12Resource> {
    if !taking() {
        return None;
    }
    let made = swap(list, colour, depth, depth_inverted, guides, render);
    if let Some(save) = save_ended() {
        save.given(list, colour, depth, guides, made.as_ref().ok().map(|(picture, _)| picture));
        if let Ok((_, set)) = &made
            && let Err(why) = save.used(list, set)
        {
            tracing::warn!("LARP_RR_RAW_SAVE: what the swap read: {why}");
        }
    }
    if let Err(why) = &made {
        say(why);
    }
    ended(list, made.as_ref().err().map(String::as_str));
    made.ok().map(|(picture, _)| picture)
}

/// Swaps recorded, and those of them by guides that are not corrected.
static SWAPS: AtomicU64 = AtomicU64::new(0);
static ESTIMATED: AtomicU64 = AtomicU64::new(0);

fn swap(
    list: &HostList,
    colour: &ID3D12Resource,
    depth: &ID3D12Resource,
    depth_inverted: bool,
    guides: &crate::rrguide::Guides,
    render: [u32; 2],
) -> Result<(ID3D12Resource, Arc<Set>), String> {
    let host = crate::host::host().ok_or("no host device")?;
    let set = current().ok_or_else(|| {
        let fault = tally().fault.clone();
        fault.map_or("no reflection rays were taken yet".to_owned(), |f| format!("no reflection rays were taken: {f}"))
    })?;
    if set.sizes.full != render {
        return Err(format!("the rays are of a picture of {:?}, the upscaler's is {render:?}", set.sizes.full));
    }
    // SAFETY: plain queries of live resources.
    let (c, d) = unsafe { (colour.GetDesc(), depth.GetDesc()) };
    for (what, d) in [("colour", &c), ("depth", &d)] {
        if d.Width < u64::from(render[0]) || d.Height < render[1] {
            let (w, h) = (d.Width, d.Height);
            return Err(format!("the upscaler's {what} ({w}x{h}) does not cover its picture of {render:?}"));
        }
    }
    let colour_format = colour_read(c.Format).ok_or_else(|| format!("a colour of format {}", c.Format.0))?;
    let depth_format = crate::ambient::depth_read(d.Format).ok_or_else(|| format!("a depth of format {}", d.Format.0))?;
    let passes = passes(&host.device)?;
    let table = passes.table();
    let half = DXGI_FORMAT_R16G16B16A16_FLOAT;
    set.views(
        &host.device,
        passes,
        table,
        [(colour, colour_format), (&guides.normals, half), (&guides.specular, half), (depth, depth_format)],
    );
    crate::cardzones::own(list, CARD_SWAP);
    set.swap(passes, &list.list, table, settings().strength, if depth_inverted { 0.0 } else { 1.0 });
    list.hold(Box::new(set.clone()));
    // Whether they were weighted by guides worth judging them with: said at
    // the first swap, and with the count.
    let swaps = SWAPS.fetch_add(1, Relaxed);
    if !guides_corrected(guides) && ESTIMATED.fetch_add(1, Relaxed) == 0 {
        tracing::warn!("{}", guides_warning(1, swaps + 1).unwrap_or_default());
    }
    Ok((set.picture.clone(), set))
}

// ----------------------------------------------------------------------------
// The save

/// `LARP_RR_RAW_SAVE`: one frame's rays, reflection, guides and pictures in
/// files, for `tools/measure/rr_raw_figures.py`. A diagnostic: a saved frame
/// is some 150 MB and a stall, never for a timed run.
///
/// A save begins at the first filter dispatch of the frame asked for or a
/// later one, and ends at the next upscaler dispatch recorded. The programs
/// copy into a buffer of ours, so nothing of the title's changes state.
///
/// The title can record a picture's upscaler before its filters (the first
/// flight's log looks like it): the colour, the guides and the picture for RR
/// are then the next picture's, not that of the rays taken from the title's
/// textures. So what the swap itself read goes into files beside them
/// ([`Save::used`]), and the figures are made of those.
struct Save {
    frame: u64,
    folder: PathBuf,
}

static SAVING: Mutex<Option<Arc<Save>>> = Mutex::new(None);
static SAVES_BEGUN: AtomicUsize = AtomicUsize::new(0);

fn saving() -> Option<Arc<Save>> {
    if settings().saves.is_empty() {
        return None;
    }
    SAVING.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn save_ended() -> Option<Arc<Save>> {
    if settings().saves.is_empty() {
        return None;
    }
    SAVING.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// The save that begins at `frame`, if one is due.
fn save_begun(frame: u64) -> Option<Arc<Save>> {
    let begun = SAVES_BEGUN.load(Relaxed);
    let now = |set: &Settings| if set.by_clock { crate::rrsave::seconds() as u64 } else { frame };
    if settings().saves.get(begun).is_none_or(|&due| now(settings()) < due) {
        return None;
    }
    let mut saving = SAVING.lock().unwrap_or_else(|e| e.into_inner());
    if saving.is_some() || SAVES_BEGUN.compare_exchange(begun, begun + 1, Relaxed, Relaxed).is_err() {
        return saving.clone();
    }
    let base = std::env::var_os("LARP_DATA_DIR").map_or_else(|| PathBuf::from("."), PathBuf::from);
    let folder = base.join("rr-raw").join(format!("frame-{frame}"));
    if let Err(e) = std::fs::create_dir_all(&folder) {
        tracing::warn!("LARP_RR_RAW_SAVE: no folder {} ({e})", folder.display());
        return None;
    }
    tracing::info!("LARP_RR_RAW_SAVE: frame {frame} is saved into {}", folder.display());
    *saving = Some(Arc::new(Save { frame, folder }));
    saving.clone()
}

/// A saved file: this, the size, how its texels are written and the view's
/// DXGI format; then the texels.
const MAGIC: &[u8; 8] = b"RRRAW\0\0\x01";
/// How texels are written: four halves, two floats, two integers, bytes, and
/// one integer of 4 bytes (all others have 8 a texel).
const HALVES: u32 = 0;
const FLOATS: u32 = 1;
const INTEGERS: u32 = 2;
const BYTES: u32 = 3;
const WORDS: u32 = 4;

impl Save {
    fn file(&self, name: &str, size: [u32; 2], kind: u32, format: u32) -> Landing {
        let mut header = MAGIC.to_vec();
        for word in [size[0], size[1], kind, format] {
            header.extend(word.to_le_bytes());
        }
        Landing::File(self.folder.join(format!("{name}.bin")), header)
    }

    /// What is saved behind the title's dispatches.
    fn behind(&self, list: &HostList, step: Step, hash: &str, first: bool, find: Find) {
        let title = |name: &str, kind: ResourceType, register: u32| {
            if let Err(why) = self.title_texture(list, name, kind, register, find) {
                tracing::warn!("LARP_RR_RAW_SAVE: {name} (register {register} of {hash}): {why}");
            }
        };
        match step {
            Step::Filter => {
                title(&format!("filtered-{hash}"), ResourceType::Uav, FILTERED);
                if !first {
                    return;
                }
                title("rays", ResourceType::Srv, LIGHT);
                title("records", ResourceType::Srv, RECORD);
                title("mask", ResourceType::Srv, MASK);
                // (The card's bytes and nothing else in the file.)
                let on_card = |address, len| card_copy(list, address, len, Who::TableCbv);
                let file = Landing::File(self.folder.join("b17.bin"), Vec::new());
                if let Err(why) = chain_constants(find, CHAIN_BYTES, &on_card)
                    .and_then(|gpu| self.buffer(list, gpu, CHAIN_BYTES, file))
                {
                    tracing::warn!("LARP_RR_RAW_SAVE: {why}");
                }
                if let Err(why) = self.exposure(list, find) {
                    tracing::warn!("LARP_RR_RAW_SAVE: t{EXPOSURE}: {why}");
                }
            }
            Step::History => {
                title("clean", ResourceType::Uav, HISTORY);
                let taken = find(ResourceType::Uav, HISTORY).map(|v| identity(&v, &title_memory));
                let frame = crate::frame::current();
                let wanted = taken.map(|taken| Wanted { taken, frame, read: Vec::new() });
                LOOKING.store(wanted.is_some(), Relaxed);
                *LIGHT_WANTED.lock().unwrap_or_else(|e| e.into_inner()) = wanted;
            }
        }
    }

    /// The texture a program of the title's names at a register.
    fn title_texture(&self, list: &HostList, name: &str, kind: ResourceType, register: u32, find: Find) -> Result<(), String> {
        let host = crate::host::host().ok_or("no host device")?;
        let passes = passes(&host.device)?;
        let table = passes.table();
        let view = find(kind, register).ok_or("not in the program's tables")?;
        let unordered = kind == ResourceType::Uav;
        let at = if unordered { UNORDERED } else { 0 };
        let (texture, format) = title_view(passes, table, at, &view).ok_or("no host texture")?;
        let seen = Seen { table, texture: &texture, format, unordered, words: HALVES };
        self.record(list, &host.device, passes, name, &seen)
    }

    /// A texture of ours or of the upscaler's inputs, readable by shaders.
    fn texture(&self, list: &HostList, name: &str, texture: &ID3D12Resource, format: DXGI_FORMAT, words: u32) {
        let made = (|| {
            let host = crate::host::host().ok_or("no host device")?;
            let passes = passes(&host.device)?;
            let table = passes.table();
            // SAFETY: a live resource and a slot of our heap.
            unsafe { host.device.CreateShaderResourceView(texture, Some(&srv(format)), passes.slot(table, 0)) };
            self.record(list, &host.device, passes, name, &Seen { table, texture, format, unordered: false, words })
        })();
        if let Err(why) = made {
            tracing::warn!("LARP_RR_RAW_SAVE: {name}: {why}");
        }
    }

    /// The light's exposure: the first 16 bytes of t90, of the card's copy.
    fn exposure(&self, list: &HostList, find: Find) -> Result<(), String> {
        let view = find(ResourceType::Srv, EXPOSURE).ok_or("not in the program's tables")?;
        let (address, len) = crate::descriptor::host::buffer_range(&view).ok_or("no buffer")?;
        let len = len.min(16) / 8 * 8;
        if len == 0 {
            return Err("under 8 bytes".to_owned());
        }
        let gpu = card_copy(list, address, len, Who::TableSrv)?;
        self.buffer(list, gpu, len, self.file("exposure", [2, 1], BYTES, 0))
    }

    /// The first `len` bytes (whole eights) of a buffer at `gpu` on the card.
    fn buffer(&self, list: &HostList, gpu: u64, len: u64, what: Landing) -> Result<(), String> {
        let host = crate::host::host().ok_or("no host device")?;
        let passes = passes(&host.device)?;
        let bytes = len.max(16);
        let into = buffer(&host.device, bytes, false)?;
        // SAFETY: a plain query of a live buffer.
        let to = unsafe { into.GetGPUVirtualAddress() };
        let bound = Bound { buffers: [to; 3], bytes: gpu };
        passes.run(&list.list, Program::DumpBuffer, &[0; 12], passes.table(), bound, [len as u32 / 8, 1]);
        list.keep(&into);
        land(&host.device, list, &into, bytes, what)
    }

    /// What the upscaler was given, and the picture for RR if one was made.
    fn given(
        &self,
        list: &HostList,
        colour: &ID3D12Resource,
        depth: &ID3D12Resource,
        guides: &crate::rrguide::Guides,
        swapped: Option<&ID3D12Resource>,
    ) {
        let half = Some(DXGI_FORMAT_R16G16B16A16_FLOAT);
        // SAFETY: plain queries of live resources.
        let (c, d) = unsafe { (colour.GetDesc().Format, depth.GetDesc().Format) };
        for (name, texture, format, words) in [
            ("colour", Some(colour), colour_read(c), HALVES),
            ("swapped", swapped, half, HALVES),
            ("normals", Some(&guides.normals), half, HALVES),
            ("specular", Some(&guides.specular), half, HALVES),
            ("diffuse", Some(&guides.diffuse), half, HALVES),
            ("depth", Some(depth), crate::ambient::depth_read(d), FLOATS),
        ] {
            match (texture, format) {
                (Some(texture), Some(format)) => self.texture(list, name, texture, format, words),
                _ => tracing::warn!("LARP_RR_RAW_SAVE: {name} of frame {}: there is none to save", self.frame),
            }
        }
    }

    /// The rays and the finished reflection the swap just recorded reads,
    /// from its own buffers.
    fn used(&self, list: &HostList, set: &Arc<Set>) -> Result<(), String> {
        let host = crate::host::host().ok_or("no host device")?;
        list.hold(Box::new(set.clone()));
        for (from, bytes, what) in self.captures(set) {
            land(&host.device, list, from, bytes, what)?;
        }
        Ok(())
    }

    /// `set`'s two captures, their bytes, and the files they go to.
    fn captures<'a>(&self, set: &'a Set) -> [(&'a ID3D12Resource, u64, Landing); 2] {
        let Sizes { traced, full, .. } = set.sizes;
        let texels = |s: [u32; 2]| u64::from(s[0]) * u64::from(s[1]);
        [
            (&set.buffers[0], texels(traced) * 8, self.file("used-rays", traced, INTEGERS, 0)),
            (&set.buffers[1], texels(full) * 4, self.file("used-clean", full, WORDS, 0)),
        ]
    }

    /// Records the copy of a texture whose view is in a table of ours.
    fn record(&self, list: &HostList, device: &ID3D12Device, passes: &Passes, name: &str, seen: &Seen) -> Result<(), String> {
        // SAFETY: a plain query of a live resource.
        let desc = unsafe { seen.texture.GetDesc() };
        let size = [desc.Width.min(4096) as u32, desc.Height.min(4096)];
        let bytes = u64::from(size[0]) * u64::from(size[1]) * 8;
        let into = buffer(device, bytes, false)?;
        let kind = seen.run(passes, &list.list, &into, size);
        list.keep(seen.texture);
        list.keep(&into);
        land(device, list, &into, bytes, self.file(name, size, kind, seen.format.0 as u32))
    }

}

/// A texture to be saved, its view made in `table`.
struct Seen<'a> {
    table: u32,
    texture: &'a ID3D12Resource,
    format: DXGI_FORMAT,
    unordered: bool,
    /// How floats are written ([`HALVES`] or [`FLOATS`]).
    words: u32,
}

impl Seen<'_> {
    /// Copies its `size` first texels into `into`; how they are written.
    fn run(&self, passes: &Passes, l: &ID3D12GraphicsCommandList, into: &ID3D12Resource, size: [u32; 2]) -> u32 {
        let (program, kind) = match (is_integer(self.format), self.unordered) {
            (false, false) => (Program::DumpFloat, self.words),
            (false, true) => (Program::DumpFloatUnordered, self.words),
            (true, false) => (Program::DumpUint, INTEGERS),
            (true, true) => (Program::DumpUintUnordered, INTEGERS),
        };
        let mut words: Words = [0; 12];
        words[9..].copy_from_slice(&[self.words, size[0], size[1]]);
        // SAFETY: a plain query of a live buffer.
        let to = unsafe { into.GetGPUVirtualAddress() };
        passes.run(l, program, &words, self.table, Bound { buffers: [to; 3], bytes: 0 }, size.map(|v| v.div_ceil(8)));
        kind
    }
}

/// What becomes of bytes once the card has written them.
enum Landing {
    /// A file, behind this header.
    File(PathBuf, Vec<u8>),
    /// The words of this set's state ([`Set::tell`]), for the [`Tally`] and
    /// its line about the pictures up to one.
    Counts(u64, Option<Until>),
    /// A count of the blocks with a ray ([`Share`]).
    Share,
}

/// Bytes on their way from the card: the list holds this until it has run,
/// and letting it go hands them on.
struct Landed {
    readback: Option<ID3D12Resource>,
    bytes: u64,
    what: Option<Landing>,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Landed {}

/// Records the copy of `bytes` of `from` (unordered access) for `what`.
fn land(device: &ID3D12Device, list: &HostList, from: &ID3D12Resource, bytes: u64, what: Landing) -> Result<(), String> {
    let readback = read_back(device, &list.list, from, bytes)?;
    list.hold(Box::new(Landed { readback: Some(readback), bytes, what: Some(what) }));
    Ok(())
}

fn read_back(device: &ID3D12Device, l: &ID3D12GraphicsCommandList, from: &ID3D12Resource, bytes: u64) -> Result<ID3D12Resource, String> {
    let readback = buffer(device, bytes, true)?;
    let (writing, copying) = (D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE);
    // SAFETY: an open list; both buffers have `bytes` bytes and live until
    // it has run.
    unsafe {
        l.ResourceBarrier(&[transition(from, writing, copying)]);
        l.CopyBufferRegion(&readback, 0, from, 0, bytes);
        l.ResourceBarrier(&[transition(from, copying, writing)]);
    }
    Ok(readback)
}

/// The bytes of a readback buffer the card has written.
fn bytes_of(readback: &ID3D12Resource, bytes: u64) -> windows::core::Result<Vec<u8>> {
    let mut at = std::ptr::null_mut();
    // SAFETY: a readback buffer of at least `bytes` bytes, unmapped after
    // they are copied.
    unsafe {
        readback.Map(0, None, Some(&mut at))?;
        let copied = std::slice::from_raw_parts(at.cast::<u8>(), bytes as usize).to_vec();
        readback.Unmap(0, None);
        Ok(copied)
    }
}

fn word(bytes: &[u8], i: usize) -> u32 {
    bytes.get(i * 4..i * 4 + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// A readback buffer for the thread that writes it out.
struct Moved(ID3D12Resource);

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Moved {}

impl Drop for Landed {
    fn drop(&mut self) {
        let (Some(readback), Some(what)) = (self.readback.take(), self.what.take()) else { return };
        let bytes = self.bytes;
        match what {
            Landing::Counts(set, until) => {
                let state = bytes_of(&readback, bytes);
                let mut tally = tally();
                if let Ok(state) = state {
                    tally.landed(set, &std::array::from_fn(|i| word(&state, i)));
                }
                if let Some(until) = until {
                    tally.say(&until);
                }
            }
            Landing::Share => {
                if let Ok(counts) = bytes_of(&readback, bytes) {
                    Share::landed([0, 1, 2, 3].map(|i| word(&counts, i)));
                }
            }
            Landing::File(path, header) => {
                let moved = Moved(readback);
                // Off the thread that lands the flights.
                let begun = std::thread::Builder::new().name("larp-rr-raw-save".into()).spawn(move || {
                    let moved = moved;
                    let written = bytes_of(&moved.0, bytes).map_err(std::io::Error::other).and_then(|bytes| {
                        let mut file = header;
                        file.extend(bytes);
                        std::fs::write(&path, file)
                    });
                    if let Err(e) = written {
                        tracing::warn!("LARP_RR_RAW_SAVE: {}: {e}", path.display());
                    }
                });
                if let Err(e) = begun {
                    tracing::warn!("LARP_RR_RAW_SAVE: no thread to write a file with ({e})");
                }
            }
        }
    }
}

/// What a view is of: the title's texture object (0: none) and where its
/// memory is. The title views one picture through several objects placed at
/// the same memory (the finished reflection is written as integers and read
/// as colours), so only the memory tells two pictures apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Of {
    object: usize,
    memory: Option<u64>,
}

/// `memory`: where a texture object of the title's has its memory.
fn identity(view: &View, memory: &dyn Fn(usize) -> Option<u64>) -> Of {
    match view {
        View::Shader(r, _) | View::Unordered(r, ..) => Of { object: *r, memory: memory(*r) },
        View::Placed(_, _, desc) => {
            Of { object: 0, memory: Some(u64::from(desc[10]) | u64::from(desc[11]) << 32).filter(|at| *at != 0) }
        }
        _ => Of { object: 0, memory: None },
    }
}

fn title_memory(texture: usize) -> Option<u64> {
    crate::resource::texture_memory(texture as crate::object::This).map(|(at, _)| at as u64).filter(|at| *at != 0)
}

impl Of {
    /// Whether two views are of one picture; none where that is not known.
    fn same(self, other: Of) -> Option<bool> {
        if self.object != 0 && self.object == other.object {
            return Some(true);
        }
        Some(self.memory? == other.memory?)
    }
}

/// The finished reflection a save took, looked for among what the lighting
/// reads until it is found or the next frame is over.
struct Wanted {
    taken: Of,
    frame: u64,
    /// What was read instead, each once.
    read: Vec<Of>,
}

impl Wanted {
    /// The log's line, once there is one: the lighting read `read` in a draw
    /// recorded in `frame`.
    fn seen(&mut self, read: Option<Of>, frame: u64) -> Option<String> {
        if let Some(read) = read {
            if self.taken.same(read) == Some(true) {
                let later = frame.saturating_sub(self.frame);
                let by = if self.taken.object == read.object { "one object" } else { "two objects over one memory" };
                return Some(format!("same=true ({by}; read {later} frames later): {:x?}", self.taken));
            }
            if !self.read.contains(&read) && self.read.len() < 8 {
                self.read.push(read);
            }
        }
        (frame > self.frame + 1).then(|| {
            format!(
                "same=not seen, neither the object nor its memory. That alone does not prove a wrong picture (the \
                 title may read a copy): look whether swapped.png still shows the filtered reflections under the \
                 dots. Taken {:x?}, read {:x?}",
                self.taken, self.read
            )
        })
    }
}

static LOOKING: AtomicBool = AtomicBool::new(false);
static LIGHT_WANTED: Mutex<Option<Wanted>> = Mutex::new(None);

/// Whether draws of [`LIGHTING`] are to be shown to [`light_reads`]: only
/// behind a save.
#[inline]
pub(crate) fn looking() -> bool {
    LOOKING.load(Relaxed)
}

/// The view the lighting pass reads its reflection by: says whether it is
/// the picture that was taken as the finished reflection.
pub(crate) fn light_reads(view: Option<View>) {
    let mut wanted = LIGHT_WANTED.lock().unwrap_or_else(|e| e.into_inner());
    let Some(looked) = wanted.as_mut() else { return };
    let read = view.as_ref().map(|v| identity(v, &title_memory));
    let Some(line) = looked.seen(read, crate::frame::current()) else { return };
    *wanted = None;
    LOOKING.store(false, Relaxed);
    tracing::info!("LARP_RR_RAW_SAVE: whether the lighting's t40 is the reflection taken (u36): {line}");
}

#[cfg(test)]
#[path = "rrrays_tests.rs"]
mod tests;
