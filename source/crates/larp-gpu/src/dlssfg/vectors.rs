//! The title's motion vectors, looked at (and repaired) between their copy
//! and the generation (`LARP_FG_VECTORS`, the repair by default).
//!
//! A surface that comes into view from beside or behind the camera was behind
//! it in the frame before. The title works out the place it had there as
//! `clip.xy / clip.w` whatever the sign of w, so the vector of such a surface
//! leads through the middle of the picture to the far side, and frame
//! generation carries the surface's colour there, in stripes and dots: a car
//! overtaking on the left tears the right half of generated pictures.
//! `super::tearbench` shows it with DLSS-G itself, and that the tear goes with
//! those vectors alone. (NVIDIA's own samples look at that w: Donut's
//! `motion_vectors.hlsli` gives 0 for `clipPos.w <= 0`.)
//!
//! One small pass over the layer's own copy, on the layer's own list ahead of
//! the generation: `vectors.hlsl` says how a wrong vector is known. What it
//! writes instead leads out of the picture on the surface's own side, which is
//! where it came from. The title's texture and Ray Reconstruction keep what
//! they had. For the layer's own frame generation (DLSS, FSR, MVFG, DittoSR);
//! Streamline's reads the copies without it.
//!
//! - `count`: nothing is changed; the counts go to the log.
//! - `fix`: repaired; the counts are of what was found.
//! - `save`: as `count`, and frames in which many vectors are wrong go to files
//!   beside the log: vectors, depth, both cameras and the middle generated
//!   picture ([`Saved`]). Copies every frame back: not a run to measure.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

use crate::host::transition;

/// What `LARP_FG_VECTORS` asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Count,
    Fix,
    Save,
}

/// `LARP_FG_VECTORS`, read once; none: the repair.
pub(super) fn asked() -> Option<Mode> {
    static MODE: OnceLock<Option<Mode>> = OnceLock::new();
    *MODE.get_or_init(|| {
        let mode = mode_of(larp_core::switch::word("LARP_FG_VECTORS", &WORDS));
        if let Some(mode) = mode {
            tracing::info!(
                "frame generation: the title's motion vectors are {} (LARP_FG_VECTORS)",
                match mode {
                    Mode::Count => "looked at, not changed",
                    Mode::Fix => "repaired where they lead to the wrong side of the picture",
                    Mode::Save => "looked at, not changed, and saved with their depth where many are wrong; not a run to measure",
                }
            );
        }
        mode
    })
}

const WORDS: [&str; 10] = ["0", "off", "false", "no", "count", "fix", "1", "on", "true", "save"];

fn mode_of(word: Option<&str>) -> Option<Mode> {
    match word {
        Some("count") => Some(Mode::Count),
        Some("save") => Some(Mode::Save),
        Some("0" | "off" | "false" | "no") => None,
        _ => Some(Mode::Fix),
    }
}

/// What the card's time in the pass goes under (`crate::cardzones`).
pub(super) const CARD_VECTORS: &str = "layer: frame generation's look at the motion vectors";

/// A surface seen more than 60 degrees away from where its vector says it was
/// had to move by 0.87 of its distance across the view within a frame: that
/// vector is taken for one from behind the camera. (The squared cosine.)
const SIDEWAYS: f32 = 0.25;
/// And one from behind the camera spans at least 30 degrees of the view: a
/// shorter one is of something that goes along with the camera. (The squared
/// cosine.)
const SHORT: f32 = 0.75;
/// Half the picture's width: past the edge from nearly anywhere on a surface's
/// own side. Of half, one and three widths it came nearest the truth
/// (`super::tearbench`).
const AWAY: f32 = 0.5;

/// Vectors wrong in one frame from which that frame has a line of its own in
/// the log, and is saved.
const MANY: u32 = 2000;
/// Lines of single frames in a run, and saved frames.
const MOST_LINES: u32 = 300;
const MOST_SAVES: u32 = 6;
/// Seconds between two saved frames: another car, not the same one again.
const SAVES_APART: f64 = 3.0;

/// `vectors.hlsl`'s constants.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct Constants {
    clip_to_earlier: [[f32; 4]; 4],
    size: [u32; 2],
    depth_size: [u32; 2],
    scale: [f32; 2],
    tangents: [f32; 2],
    flags: u32,
    sideways: f32,
    away: f32,
    short: f32,
}
const CONSTANTS: u32 = (size_of::<Constants>() / 4) as u32;
const REPAIR: u32 = 1;

/// What the pass counted in one frame, in the shader's order.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Counts {
    /// Vectors to the wrong side of the picture, and those of them in its left
    /// half.
    pub wrong: u32,
    pub wrong_left: u32,
    /// Longer than the picture, in either direction (wrong ones too).
    pub long: u32,
    /// Infinite or not a number.
    pub no_number: u32,
}
const COUNTS: u64 = size_of::<Counts>() as u64;

// Since the last report.
static LOOKED_AT: AtomicU64 = AtomicU64::new(0);
static WITH_WRONG: AtomicU64 = AtomicU64::new(0);
static MOST_WRONG: AtomicU32 = AtomicU32::new(0);
static LONG: AtomicU64 = AtomicU64::new(0);
static NO_NUMBER: AtomicU64 = AtomicU64::new(0);

/// The counts since the last report, where the pass is on.
pub(super) fn line() {
    let Some(mode) = asked() else { return };
    let looked_at = LOOKED_AT.swap(0, Relaxed);
    let (with, most) = (WITH_WRONG.swap(0, Relaxed), MOST_WRONG.swap(0, Relaxed));
    let (long, no_number) = (LONG.swap(0, Relaxed), NO_NUMBER.swap(0, Relaxed));
    if looked_at != 0 {
        tracing::info!(
            "frame generation's motion vectors over the same time: {looked_at} frames looked at, {with} with vectors to the wrong \
             side of the picture (at most {most} in one frame){}; longer than the picture {long}, infinite or not a number {no_number}",
            if mode == Mode::Fix { ", repaired" } else { ", left as they were" },
        );
    }
}

/// What the pass is told of a frame.
pub(super) struct Frame<'a> {
    pub depth: &'a ID3D12Resource,
    pub vectors: &'a ID3D12Resource,
    pub depth_size: [u32; 2],
    pub vectors_size: [u32; 2],
    pub scale: [f32; 2],
    pub clip_to_earlier: [[f32; 4]; 4],
    /// The projection's first two scales (camera space to clip space).
    pub projection: [f32; 2],
    // Only said beside a saved frame.
    pub depth_inverted: bool,
    pub planes: [f32; 2],
    pub jitter: [f32; 2],
}

/// The format a texture of `format` is read and written through; none: not
/// one motion vectors come in.
fn view_of(format: DXGI_FORMAT) -> Option<DXGI_FORMAT> {
    match format {
        DXGI_FORMAT_R16G16_FLOAT | DXGI_FORMAT_R16G16_TYPELESS => Some(DXGI_FORMAT_R16G16_FLOAT),
        DXGI_FORMAT_R32G32_FLOAT | DXGI_FORMAT_R32G32_TYPELESS => Some(DXGI_FORMAT_R32G32_FLOAT),
        DXGI_FORMAT_R16G16B16A16_FLOAT | DXGI_FORMAT_R16G16B16A16_TYPELESS => Some(DXGI_FORMAT_R16G16B16A16_FLOAT),
        _ => None,
    }
}

/// Whether copies of the title's vectors in `format` are made to be written
/// by the pass.
pub(super) fn writable(format: DXGI_FORMAT) -> bool {
    asked().is_some() && view_of(format).is_some()
}

impl<'a> Frame<'a> {
    pub fn of(inputs: &'a super::Inputs, view: &super::View, earlier: &super::View) -> Frame<'a> {
        Frame {
            depth: &inputs.copies.depth,
            vectors: &inputs.copies.vectors,
            depth_size: inputs.render,
            vectors_size: inputs.vectors_size,
            scale: inputs.vectors_scale,
            clip_to_earlier: super::single(&view.clip_to_clip_of(earlier)),
            projection: [view.to_clip[0][0] as f32, view.to_clip[1][1] as f32],
            depth_inverted: inputs.depth_inverted,
            planes: inputs.planes,
            jitter: inputs.jitter,
        }
    }
}

/// The pass could not be made or recorded, once: it is not tried again.
static GIVEN_UP: AtomicBool = AtomicBool::new(false);

pub(super) fn given_up(why: &str) {
    GIVEN_UP.store(true, Relaxed);
    tracing::warn!("LARP_FG_VECTORS: the title's motion vectors are given to frame generation as they are: {why}");
}

/// Tables of views used in turn: one is not written again while a list in
/// flight may read it.
const TABLES: u32 = 8;

/// A read-back buffer, and the frame whose counts it holds or will.
struct Landing {
    buffer: ID3D12Resource,
    bytes: u64,
    /// The generation's fence value behind the frame; 0: free.
    value: u64,
    frame: u64,
    seconds: f64,
    saved: Option<Saved>,
}

/// Where a frame's textures lie in its read-back buffer (name, place, bytes of
/// a row), and what the text beside the file says of them. (`save` only.)
struct Saved {
    parts: [(&'static str, D3D12_PLACED_SUBRESOURCE_FOOTPRINT, u64); 3],
    said: String,
}

pub(super) struct Pass {
    mode: Mode,
    device: ID3D12Device,
    root: ID3D12RootSignature,
    pipeline: ID3D12PipelineState,
    views: ID3D12DescriptorHeap,
    step: u32,
    next: u32,
    counts: ID3D12Resource,
    landings: Vec<Landing>,
    /// The folder for saved frames, and the seconds of the last one.
    folder: Option<std::path::PathBuf>,
    last_saved: Option<f64>,
}

// SAFETY: D3D12 objects, which are free-threaded, and plain values.
unsafe impl Send for Pass {}

impl Pass {
    /// The pass `LARP_FG_VECTORS` asks for, if any and if it can be made.
    pub fn wanted(device: &ID3D12Device) -> Option<Pass> {
        let mode = asked().filter(|_| !GIVEN_UP.load(Relaxed))?;
        let mut pass = Pass::make(device, mode).map_err(|why| given_up(&why)).ok()?;
        if mode == Mode::Save {
            pass.folder = crate::rrsave::folder();
            if pass.folder.is_none() {
                tracing::warn!("LARP_FG_VECTORS: no folder for the files (no log file, no logs folder, no LARP_DATA_DIR)");
            }
        }
        Some(pass)
    }

    pub fn make(device: &ID3D12Device, mode: Mode) -> Result<Pass, String> {
        let ranges = [(D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 0), (D3D12_DESCRIPTOR_RANGE_TYPE_UAV, 1)].map(|(kind, at)| {
            D3D12_DESCRIPTOR_RANGE {
                RangeType: kind,
                NumDescriptors: 1,
                BaseShaderRegister: 0,
                RegisterSpace: 0,
                OffsetInDescriptorsFromTableStart: at,
            }
        });
        let params = [
            crate::host::root_param_constants(0, CONSTANTS),
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE { NumDescriptorRanges: 2, pDescriptorRanges: ranges.as_ptr() },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_UAV,
                Anonymous: D3D12_ROOT_PARAMETER_0 { Descriptor: D3D12_ROOT_DESCRIPTOR { ShaderRegister: 1, RegisterSpace: 0 } },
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
        let code = crate::host::compile(include_str!("vectors.hlsl"), windows::core::s!("main"), windows::core::s!("cs_5_1"))
            .map_err(|e| format!("its shader did not compile ({e})"))?;
        // SAFETY: the description points at the live parameters and ranges;
        // the blob's bytes are used before it is dropped; plain creations.
        unsafe {
            let mut blob = None;
            D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)
                .map_err(|e| format!("its root signature ({e})"))?;
            let blob = blob.ok_or("its root signature (no blob)")?;
            let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
            let root: ID3D12RootSignature =
                device.CreateRootSignature(0, bytes).map_err(|e| format!("its root signature ({e})"))?;
            let pipeline = device
                .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                    ..Default::default()
                })
                .map_err(|e| format!("its pipeline ({e})"))?;
            let kind = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
            let views = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: kind,
                    NumDescriptors: 2 * TABLES,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .map_err(|e| format!("its heap ({e})"))?;
            Ok(Pass {
                mode,
                root,
                pipeline,
                views,
                step: device.GetDescriptorHandleIncrementSize(kind),
                next: 0,
                counts: buffer(device, COUNTS, D3D12_HEAP_TYPE_DEFAULT)?,
                landings: Vec::new(),
                folder: None,
                last_saved: None,
                device: device.clone(),
            })
        }
    }

    /// Records the pass over `f` on `list`, an open graphics list of the
    /// layer's own behind whose run `value` is signalled. The two textures are
    /// in `rest` before and after. `picture`: one like those generated, for
    /// [`Self::picture`]. Nothing is recorded where it fails.
    pub fn record(
        &mut self,
        list: &ID3D12GraphicsCommandList,
        f: &Frame,
        rest: D3D12_RESOURCE_STATES,
        value: u64,
        picture: &ID3D12Resource,
    ) -> Result<(), String> {
        // SAFETY: plain queries of live resources.
        let (depth_desc, vectors_desc) = unsafe { (f.depth.GetDesc(), f.vectors.GetDesc()) };
        let format = view_of(vectors_desc.Format).ok_or_else(|| format!("their format is {}", vectors_desc.Format.0))?;
        if !vectors_desc.Flags.contains(D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS) || !self.in_place(format) {
            return Err(format!("format {} cannot be changed in place on this card", format.0));
        }
        let list2: ID3D12GraphicsCommandList2 = list.cast().map_err(|e| format!("a list of too old a kind ({e})"))?;
        let landing = self.landing(f, value, picture)?;
        let table = self.next * 2;
        self.next = (self.next + 1) % TABLES;
        let constants = Constants {
            clip_to_earlier: f.clip_to_earlier,
            size: f.vectors_size,
            depth_size: f.depth_size,
            scale: f.scale.map(|v| if v == 0.0 { 1.0 } else { v }),
            tangents: f.projection.map(|v| 1.0 / v),
            flags: if self.mode == Mode::Fix { REPAIR } else { 0 },
            sideways: SIDEWAYS,
            away: AWAY,
            short: SHORT,
        };
        let common = D3D12_RESOURCE_STATE_COMMON;
        let (filled, read) = (D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE);
        let written = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
        // SAFETY: an open list of ours; views in a table no list in flight
        // reads ([`TABLES`]); the pass holds what the list names, and the
        // caller the two textures, until the list has run.
        unsafe {
            let cpu = self.views.GetCPUDescriptorHandleForHeapStart().ptr;
            let place = |i: u32| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu + ((table + i) * self.step) as usize };
            self.device.CreateShaderResourceView(
                f.depth,
                Some(&D3D12_SHADER_RESOURCE_VIEW_DESC {
                    Format: crate::mvfg::read_format(depth_desc.Format),
                    ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                    Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                    Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                        Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() },
                    },
                }),
                place(0),
            );
            self.device.CreateUnorderedAccessView(
                f.vectors,
                None::<&ID3D12Resource>,
                Some(&D3D12_UNORDERED_ACCESS_VIEW_DESC {
                    Format: format,
                    ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
                    ..Default::default()
                }),
                place(1),
            );
            let landing = &self.landings[landing];
            if let Some(saved) = &landing.saved {
                // As the title gave them.
                list.ResourceBarrier(&[transition(f.vectors, rest, read), transition(f.depth, rest, read)]);
                for (texture, part) in [f.vectors, f.depth].into_iter().zip(&saved.parts) {
                    copy_out(list, texture, &landing.buffer, &part.1);
                }
                list.ResourceBarrier(&[transition(f.vectors, read, rest), transition(f.depth, read, rest)]);
            }
            let counts = self.counts.GetGPUVirtualAddress();
            let zero = [0, 4, 8, 12].map(|at| D3D12_WRITEBUFFERIMMEDIATE_PARAMETER { Dest: counts + at, Value: 0 });
            list.ResourceBarrier(&[transition(&self.counts, common, filled)]);
            list2.WriteBufferImmediate(zero.len() as u32, zero.as_ptr(), None);
            list.ResourceBarrier(&[transition(&self.counts, filled, written), transition(f.vectors, rest, written)]);
            list.SetDescriptorHeaps(&[Some(self.views.clone())]);
            list.SetComputeRootSignature(&self.root);
            list.SetPipelineState(&self.pipeline);
            list.SetComputeRoot32BitConstants(0, CONSTANTS, (&raw const constants).cast(), 0);
            let gpu = self.views.GetGPUDescriptorHandleForHeapStart().ptr;
            list.SetComputeRootDescriptorTable(1, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: gpu + u64::from(table * self.step) });
            list.SetComputeRootUnorderedAccessView(2, counts);
            list.Dispatch(f.vectors_size[0].div_ceil(8), f.vectors_size[1].div_ceil(8), 1);
            list.ResourceBarrier(&[transition(&self.counts, written, read), transition(f.vectors, written, rest)]);
            list.CopyBufferRegion(&landing.buffer, 0, &self.counts, 0, COUNTS);
            list.ResourceBarrier(&[transition(&self.counts, read, common)]);
        }
        Ok(())
    }

    /// With `save`: `picture`, just generated and readable by a copy, goes with
    /// the frame recorded for `value`; recorded on the list that generated it.
    pub fn picture(&self, list: &ID3D12GraphicsCommandList, picture: &ID3D12Resource, value: u64) {
        let landing = self.landings.iter().find(|l| l.value == value);
        if let Some(landing) = landing
            && let Some(saved) = &landing.saved
        {
            // SAFETY: an open list of ours; the footprint of a picture like
            // this one, inside the buffer, which stays until `value` is
            // reached.
            unsafe { copy_out(list, picture, &landing.buffer, &saved.parts[2].1) };
        }
    }

    /// Whether the card reads and writes `format` in one view.
    fn in_place(&self, format: DXGI_FORMAT) -> bool {
        let mut support = D3D12_FEATURE_DATA_FORMAT_SUPPORT { Format: format, ..Default::default() };
        let both = D3D12_FORMAT_SUPPORT2_UAV_TYPED_LOAD | D3D12_FORMAT_SUPPORT2_UAV_TYPED_STORE;
        let bytes = size_of_val(&support) as u32;
        // SAFETY: a plain query into a structure of the size given.
        let asked = unsafe { self.device.CheckFeatureSupport(D3D12_FEATURE_FORMAT_SUPPORT, (&raw mut support).cast(), bytes) };
        asked.is_ok() && support.Support2 & both == both
    }

    /// The place of a read-back buffer for the frame behind `value`.
    fn landing(&mut self, f: &Frame, value: u64, picture: &ID3D12Resource) -> Result<usize, String> {
        let (mut bytes, mut saved) = (COUNTS, None);
        if self.mode == Mode::Save {
            let parts = [("vectors", f.vectors), ("depth", f.depth), ("generated", picture)].map(|(name, texture)| {
                let from = bytes.next_multiple_of(u64::from(D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT));
                let (mut footprint, mut row, mut size) = (D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(), 0, 0);
                // SAFETY: live resources; outputs for one subresource.
                unsafe {
                    let desc = texture.GetDesc();
                    self.device.GetCopyableFootprints(&desc, 0, 1, from, Some(&mut footprint), None, Some(&mut row), Some(&mut size));
                }
                bytes = from + size;
                (name, footprint, row)
            });
            let said = format!(
                "vectors_size {:?}\ndepth_size {:?}\nscale {:?}\njitter {:?}\nplanes {:?}\ndepth_inverted {}\nprojection {:?}\n\
                 clip_to_earlier {:?}\n",
                f.vectors_size, f.depth_size, f.scale, f.jitter, f.planes, f.depth_inverted, f.projection, f.clip_to_earlier
            );
            saved = Some(Saved { parts, said });
        }
        let at = match self.landings.iter().position(|l| l.value == 0 && l.bytes == bytes) {
            Some(at) => at,
            None => {
                let buffer = buffer(&self.device, bytes, D3D12_HEAP_TYPE_READBACK)?;
                self.landings.retain(|l| l.value != 0 || l.bytes == bytes);
                self.landings.push(Landing { buffer, bytes, value: 0, frame: 0, seconds: 0.0, saved: None });
                self.landings.len() - 1
            }
        };
        let landing = &mut self.landings[at];
        (landing.value, landing.frame, landing.saved) = (value, crate::frame::current(), saved);
        landing.seconds = crate::rrsave::seconds();
        Ok(at)
    }

    /// Takes the counts of the frames the card has finished by the fence's
    /// value `finished`, the oldest first.
    pub fn land(&mut self, finished: u64) -> Vec<Counts> {
        if finished == u64::MAX {
            return Vec::new();
        }
        let done = |l: &Landing| (1..=finished).contains(&l.value);
        let mut places: Vec<usize> = (0..self.landings.len()).filter(|&i| done(&self.landings[i])).collect();
        places.sort_by_key(|&i| self.landings[i].value);
        places.into_iter().filter_map(|i| self.landed(i)).collect()
    }

    fn landed(&mut self, at: usize) -> Option<Counts> {
        let landing = &mut self.landings[at];
        landing.value = 0;
        let saved = landing.saved.take();
        let mut data = std::ptr::null_mut();
        // SAFETY: a read-back buffer the card has finished with, whose first
        // bytes are the counts.
        let counts = unsafe {
            landing.buffer.Map(0, None, Some(&mut data)).ok()?;
            data.cast::<Counts>().read()
        };
        LOOKED_AT.fetch_add(1, Relaxed);
        WITH_WRONG.fetch_add(u64::from(counts.wrong != 0), Relaxed);
        MOST_WRONG.fetch_max(counts.wrong, Relaxed);
        LONG.fetch_add(u64::from(counts.long), Relaxed);
        NO_NUMBER.fetch_add(u64::from(counts.no_number), Relaxed);
        static LINES: AtomicU32 = AtomicU32::new(0);
        static SAVES: AtomicU32 = AtomicU32::new(0);
        let many = counts.wrong.saturating_add(counts.no_number) >= MANY;
        if many && LINES.fetch_add(1, Relaxed) < MOST_LINES {
            tracing::info!(
                frame = landing.frame,
                seconds = format_args!("{:.2}", landing.seconds),
                "frame generation: {} motion vectors lead to the wrong side of the picture ({} of them in its left half, {} in its \
                 right){}; longer than the picture {}, infinite or not a number {}",
                counts.wrong,
                counts.wrong_left,
                counts.wrong.saturating_sub(counts.wrong_left),
                if self.mode == Mode::Fix { ", repaired" } else { "" },
                counts.long,
                counts.no_number,
            );
        }
        let apart = self.last_saved.is_none_or(|last| landing.seconds - last >= SAVES_APART);
        if let Some(saved) = saved
            && many
            && apart
            && let Some(folder) = self.folder.clone()
            && SAVES.fetch_add(1, Relaxed) < MOST_SAVES
        {
            self.last_saved = Some(landing.seconds);
            // SAFETY: the mapped buffer of that many bytes, read before it is
            // unmapped and used again.
            let bytes = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), landing.bytes as usize) };
            let name = format!("fg-vectors-{:.1}s-frame{}", landing.seconds, landing.frame);
            let (text, packed) = saved.packed(bytes, landing.frame, landing.seconds, counts);
            // (On a thread of its own: tens of megabytes.)
            let written = std::thread::Builder::new().name("fg-vectors-save".into()).spawn(move || {
                let write = |end: &str, what: &[u8]| std::fs::write(folder.join(format!("{name}.{end}")), what);
                match write("bin", &packed).and_then(|()| write("txt", text.as_bytes())) {
                    Ok(()) => tracing::info!(folder = %folder.display(), "LARP_FG_VECTORS: {name}.bin and .txt saved"),
                    Err(e) => tracing::warn!("LARP_FG_VECTORS: {name} could not be written ({e})"),
                }
            });
            if let Err(e) = written {
                tracing::warn!("LARP_FG_VECTORS: no thread to save a frame ({e})");
            }
        }
        // SAFETY: mapped above; nothing was written.
        unsafe { landing.buffer.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 })) };
        Some(counts)
    }
}

impl Saved {
    /// The text beside the file and the file: each part's rows, one behind the
    /// other without the read-back's padding.
    fn packed(&self, bytes: &[u8], frame: u64, seconds: f64, counts: Counts) -> (String, Vec<u8>) {
        let mut text = format!("frame {frame}\nseconds {seconds:.3}\ncounts {counts:?}\n{}", self.said);
        let mut out = Vec::new();
        for (name, footprint, row) in &self.parts {
            let f = footprint.Footprint;
            let at = out.len();
            text += &format!("part {name} offset {at} width {} height {} row {row} format {}\n", f.Width, f.Height, f.Format.0);
            for y in 0..f.Height as usize {
                let from = footprint.Offset as usize + y * f.RowPitch as usize;
                out.extend_from_slice(&bytes[from..][..*row as usize]);
            }
        }
        (text, out)
    }
}

/// Copies `texture`'s first subresource, readable by a copy, to its place.
///
/// # Safety
/// An open list; the footprint is the texture's and lies inside `buffer`; both
/// live until the list has run.
unsafe fn copy_out(
    list: &ID3D12GraphicsCommandList,
    texture: &ID3D12Resource,
    buffer: &ID3D12Resource,
    footprint: &D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
) {
    // SAFETY: by the caller; borrowed pointers, not released (ManuallyDrop).
    unsafe {
        let to = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(buffer),
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: *footprint },
        };
        let from = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(texture),
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
        };
        list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
    }
}

fn buffer(device: &ID3D12Device, bytes: u64, heap: D3D12_HEAP_TYPE) -> Result<ID3D12Resource, String> {
    let back = heap == D3D12_HEAP_TYPE_READBACK;
    let heap = D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: if back { D3D12_RESOURCE_FLAG_NONE } else { D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS },
        ..Default::default()
    };
    let state = if back { D3D12_RESOURCE_STATE_COPY_DEST } else { D3D12_RESOURCE_STATE_COMMON };
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: plain creation of a resource.
    unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made) }
        .map_err(|e| format!("a buffer of {bytes} bytes ({e})"))?;
    let made = made.ok_or_else(|| format!("a buffer of {bytes} bytes"))?;
    crate::hostmem::committed(crate::hostmem::Pool::FrameGen, &heap, &made);
    Ok(made)
}

#[cfg(test)]
#[path = "vectors_tests.rs"]
mod tests;
