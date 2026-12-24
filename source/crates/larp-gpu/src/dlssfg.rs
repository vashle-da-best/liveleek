//! Frame generation between the title's presented frames, by one of two
//! generators: NVIDIA's DLSS frame generation, or AMD's FSR frame
//! generation ([`crate::fsrfg`]). How many frames are generated to each of
//! the title's (none, or one to five: 2x to 6x) and by which
//! generator are asked for at any time ([`ask`], [`ask_generator`], from the
//! layer's settings: at the start and from its menu), within what the
//! generator offers ([`offered`]: DLSS up to five, FSR one); off until
//! asked. Unless one is named, DLSS generates where NGX offers frame
//! generation, else FSR where AMD's runtime does. Either generator works
//! with either of the layer's upscalers: both answer the title's upscaler
//! dispatch, which gives frame generation its inputs.
//!
//! DittoSR's generator ([`Generator::Ditto`]) is the FSR path
//! ([`crate::fsrfg`]) on DittoSR's runtime ([`crate::ffx::Library::Ditto`]),
//! one frame to each of the title's. It is named, never the default.
//!
//! DLSS's feature is NGX's frame generation, made and evaluated through the
//! same core the upscaler uses ([`crate::dlss`]); nothing of NVIDIA's is
//! linked. FSR's context is made and driven through AMD's runtime
//! ([`crate::ffx`]). Both write into the same pictures of ours, and need
//! the same three things of each of the title's frames:
//!
//! - its depth and motion vectors, which the title names in its upscaler
//!   dispatch and may write again before its present: [`dispatched`] copies
//!   them, in the title's list where the dispatch stands, into textures of
//!   ours;
//! - its camera, read from the title's viewport record at the same point
//!   (through what `apps/larp` set with [`set_camera_source`]);
//! - its final picture, which is what the title presents: [`present`].
//!
//! The title records a frame's dispatch, submits its lists and presents on
//! different threads, and it records the next frame while this one is still
//! to be presented; so what [`dispatched`] gathers waits by title list until
//! that list is submitted ([`submitted`], on the thread that also presents).
//!
//! At a present the frames between the last picture and this one are
//! generated on a list of ours and the first is shown at once; the others
//! and the title's own picture, kept in a texture of ours, are shown at
//! even steps of the title's frame time by a thread of ours ([`pacer`]).
//! The title's present call never waits for any of it.
//!
//! Where the title presents more planes than its picture (`crate::planes`:
//! its interface, of another size), frames are generated from the picture
//! alone, at its own size. The other planes are copied into textures of
//! ours at the present, since the title draws into its own again before
//! the last of the frame's pictures is shown, and every picture shown is
//! drawn over the window with those copies blended over it: the generated
//! ones carry the interface of the frame they lead up to, and no interface
//! goes through the generation.
//!
//! A count asked for is taken at the title's next present ([`switch`]),
//! the one point where nothing of ours is between two of its frames but
//! what still waits to be shown of the last, which every present catches
//! up with:
//!
//! - on: the presenting side ([`Presenting`]) is made there and the pacer
//!   started; inputs gathered before are let go, so the first frame
//!   generated to is one whose dispatch was copied after; the feature is
//!   made at the first frame with inputs;
//! - off: what waits of the last frame is caught up with, our lists are
//!   waited for, and the presenting side, the feature, our pictures and
//!   input copies are released; the title's presents go the plain way, as
//!   in a run that never had frame generation;
//! - from one count to another: the feature stays, since the count is
//!   given to it with each evaluation (`DLSSG.MultiFrameCount`), not at its
//!   making; our pictures are made again for the new count and its next
//!   evaluation starts anew;
//! - from one generator to the other: the other's feature is made at the
//!   next frame with inputs, and the one before goes once the lists that
//!   named it have run; the generation starts anew.
//!
//! A generator given up after failures ([`give_up`]) goes off at the next
//! present and stays off: a count asked of it later is not taken, and
//! [`offered`] says why; unless one is named, the other generates if it
//! can. A feature a generator refuses to make is not asked of it again
//! for the same picture, render size and flags; it steps aside meanwhile,
//! and the other does not take over.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Once, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::{
    D3D12_COMMAND_LIST_TYPE, D3D12_COMMAND_LIST_TYPE_COMPUTE, D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_FENCE_FLAG_NONE, D3D12_HEAP_FLAG_NONE, D3D12_HEAP_PROPERTIES,
    D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_BARRIER, D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_TEXTURE2D,
    D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_FLAG_NONE,
    D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
    D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_RENDER_TARGET,
    D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATES, ID3D12CommandAllocator, ID3D12Fence,
    ID3D12GraphicsCommandList, ID3D12Resource,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::IDXGISwapChain3;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::Interface;

use crate::dlss::{Map, Params, init_result_text, result_text, succeeded};
use crate::host::{Host, HostList, transition};
use crate::object::This;

/// The pictures shown on a clock of their own (`LARP_FG_EVEN`).
mod even;
/// The title's motion vectors looked at and repaired (`LARP_FG_VECTORS`).
mod vectors;
/// When the evaluation may start (`LARP_FG_WHEN`).
mod when;
pub(crate) use when::{counts_drawing, drawing_begins, waits_for_drawing};
#[cfg(test)]
mod tearbench;
#[cfg(test)]
mod by_picture_bench;

/// `NVSDK_NGX_Feature_FrameGeneration`.
const NGX_FEATURE_FRAME_GENERATION: i32 = 11;

/// The most frames generated to one of the title's (a 6x rate).
const MOST_GENERATED: u32 = 5;

/// The state our input copies are in between the lists that use them.
const INPUT_REST: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;

/// The state our pictures (the kept frame and the generated ones) are in
/// between the lists that use them: a copy's source (shown by a copy where a
/// picture has the window's size and nothing lies over it) and a shader's
/// read outside the pixel stage. Both are states a compute list may move a
/// texture to, so frame generation's evaluation on its own compute queue
/// (`Host::run_on_fg_queue`, 1.3.47) leaves the pictures at rest there; the
/// one draw that reads a picture in a pixel shader ([`Presenting::show_pictures`],
/// stretched to the window) moves it to [`PICTURE_DRAWN`] and back in its own
/// list. (Before 1.3.47 the rest held the pixel read instead, which a compute
/// list may not name.)
const PICTURE_REST: D3D12_RESOURCE_STATES =
    D3D12_RESOURCE_STATES(D3D12_RESOURCE_STATE_COPY_SOURCE.0 | D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE.0);

/// [`PICTURE_REST`] with the pixel shader's read, for the draw that stretches
/// a picture over the window.
const PICTURE_DRAWN: D3D12_RESOURCE_STATES =
    D3D12_RESOURCE_STATES(PICTURE_REST.0 | D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE.0);

/// The DLSS-G evaluation on its own queue failed once: it runs on the
/// graphics queue for the rest of the run ([`Phase`]).
static FG_QUEUE_BROKEN: AtomicBool = AtomicBool::new(false);

/// What one recording of the generation records ([`Presenting::run_gen`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    /// Everything, on one graphics list.
    Both,
    /// The copies of the title's pictures, a feature made where none is, and
    /// the barriers into the evaluation's states: on the graphics queue.
    Copies,
    /// The evaluation of the pictures `first..=last` (from 1) and the barriers
    /// back to rest: on the compute queue of frame generation's own, behind
    /// the copies. All of them in one list, or one list each
    /// (`LARP_FG_FIRST`).
    Evaluation { first: u32, last: u32 },
}

impl Phase {
    fn copies(self) -> bool {
        !matches!(self, Phase::Evaluation { .. })
    }
    fn evaluates(self) -> bool {
        self != Phase::Copies
    }
    /// The pictures it makes, from 1, of `each`.
    fn pictures(self, each: u32) -> std::ops::RangeInclusive<u32> {
        match self {
            Phase::Evaluation { first, last } => first..=last,
            Phase::Both | Phase::Copies => 1..=each,
        }
    }
}

/// `LARP_FG_FIRST`: every picture is evaluated in a list of its own and
/// signalled by itself, so that the first is shown once it is made and not
/// once all of the set are, as NVIDIA's guide for DLSS-G asks.
fn by_picture_asked() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = larp_core::switch::on("LARP_FG_FIRST");
        if on {
            tracing::info!("frame generation: the first picture of a set is shown once it is made, not once all are (LARP_FG_FIRST)");
        }
        on
    })
}

/// `LARP_FG_PRIORITY=high`: frame generation's own queue is of high priority.
pub(crate) fn high_priority() -> bool {
    larp_core::switch::word("LARP_FG_PRIORITY", &["normal", "high"]) == Some("high")
}

/// Values of `Presenting::made_fence` between two sets: more than the
/// pictures one can have.
const MADE_STEP: u64 = 8;
const _: () = assert!((MOST_GENERATED as u64) < MADE_STEP);

/// The value of `Presenting::made_fence` behind picture `index` (from 1) of
/// the set `gen_value`.
fn made_value(gen_value: u64, index: u32) -> u64 {
    gen_value * MADE_STEP + u64::from(index)
}

/// The state our copies of the planes over the picture are in between the
/// lists that use them: the one they are drawn from.
const OVER_REST: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE;

/// Evaluations that fail in a row before a generator is given up for the
/// run.
const FAILURES_TO_GIVE_UP: u32 = 8;

/// The frames FSR generates to one of the title's: the one between two of
/// them (`frame-interpolation.md`).
const FSR_MOST: u32 = 1;

/// What generates the frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Generator {
    /// NVIDIA's, through NGX.
    Dlss,
    /// AMD's, through its FidelityFX runtime ([`crate::fsrfg`]).
    Fsr,
    /// The layer's own, from the title's motion vectors ([`crate::mvfg`]).
    Mvfg,
    /// DittoSR's, through its runtime, on the same path as AMD's.
    Ditto,
}

impl Generator {
    const ALL: [Generator; 4] = [Generator::Dlss, Generator::Fsr, Generator::Mvfg, Generator::Ditto];

    // MVFG scatters one key per motion texel. The vendor contexts take the depth grid.
    fn input_size(self, render: [u32; 2], vectors_size: [u32; 2]) -> [u32; 2] {
        match self {
            Generator::Mvfg => vectors_size,
            Generator::Dlss | Generator::Fsr | Generator::Ditto => render,
        }
    }

    fn index(self) -> usize {
        self as usize
    }

    pub fn name(self) -> &'static str {
        match self {
            Generator::Dlss => "DLSS",
            Generator::Fsr => "FSR",
            Generator::Mvfg => "MVFG",
            Generator::Ditto => "DittoSR",
        }
    }

    /// What the card's time in its generation goes under
    /// (`crate::cardzones`).
    fn card_name(self) -> &'static str {
        match self {
            Generator::Dlss => "layer: DLSS frame generation",
            Generator::Fsr => "layer: FSR frame generation",
            Generator::Mvfg => "layer: MVFG frame generation",
            Generator::Ditto => "layer: DittoSR frame generation",
        }
    }

    /// The FidelityFX runtime of a generator on the FSR path.
    fn library(self) -> crate::ffx::Library {
        match self {
            Generator::Ditto => crate::ffx::Library::Ditto,
            _ => crate::ffx::Library::Amd,
        }
    }
}

/// The count last given to [`ask`].
static ASKED: AtomicU32 = AtomicU32::new(0);

/// The generator last given to [`ask_generator`]: 1 DLSS, 2 FSR, 3 MVFG,
/// 4 DittoSR, 0 the default.
static ASKED_GENERATOR: AtomicU32 = AtomicU32::new(0);

/// [`prepare`]'s findings by generator (DLSS's from [`ngx_settled`] where
/// NGX was still being readied then): the raw hardware/driver most frames
/// each generates to one of the title's, or why it is not there.
/// (`crate::mfg::effective_max_generated` is applied dynamically so late
/// `nvngx_dlssg.dll` loads on Ada/Blackwell are never frozen at 2x.)
static OFFERED: [OnceLock<Result<u32, String>>; 4] = [const { OnceLock::new() }; 4];

/// The versions of FSR frame generation AMD's runtime offers on the card,
/// newest first; and the one it runs for the last context made.
static FSR_VERSIONS: OnceLock<Vec<String>> = OnceLock::new();
static FSR_RUNS: Mutex<Option<String>> = Mutex::new(None);

/// Why a generator was given up for the run, once it was.
static GAVE_UP: [OnceLock<String>; 4] = [const { OnceLock::new() }; 4];

/// Frame generation does without [`prepare`] only where the layer does not
/// answer the title's upscaler.
const NO_UPSCALER: &str =
    "the layer does not answer the title's upscaler, and the frame's depth and motion vectors come from its dispatch";

const NO_CAMERA_HOOK: &str = "no hook for this build (the title's viewport records): no camera";

/// DLSS's answer is still to come: [`prepare`] found NGX being readied on
/// its own thread (`LARP_DLSS_INIT`, `crate::dlss::begin`) and asked nothing
/// of it, since an answer is kept for the run ([`OFFERED`]) and "NGX is not
/// ready" would have been that answer. [`ngx_settled`] asks when NGX has
/// settled, and ends this.
static DLSS_AWAITED: AtomicBool = AtomicBool::new(false);

/// What is said of DLSS's frame generation while its answer is awaited.
const DLSS_AWAITED_WHY: &str = "NGX is still being readied on its own thread; DLSS's answer comes when it is ready";

fn dlss_awaited() -> bool {
    // (Acquire against [`ngx_settled`]'s release: whoever reads that the
    // wait has ended also reads the answer kept before it.)
    DLSS_AWAITED.load(std::sync::atomic::Ordering::Acquire)
}

/// Why `generator` has no answer of [`prepare`]'s: the layer does not answer
/// the title's upscaler. Where that is because the generator's own runtime
/// is not there (no `fsr\` or `dlss\` folder, as with an UPDATE package
/// extracted alone), that is what is said: it is what the user can mend.
/// DLSS's may only be late ([`DLSS_AWAITED`]).
fn not_prepared(generator: Generator) -> String {
    if generator == Generator::Dlss && dlss_awaited() {
        return DLSS_AWAITED_WHY.to_owned();
    }
    let upscaler = match generator {
        Generator::Dlss => Some(crate::dlss::DLSS),
        Generator::Fsr => Some(crate::dlss::FSR),
        Generator::Ditto => Some(crate::dlss::DITTO),
        Generator::Mvfg => None,
    };
    no_upscaler(upscaler.and_then(crate::dlss::why_missing))
}

/// [`not_prepared`]'s words, by why the generator's runtime is not there.
fn no_upscaler(runtime: Option<&str>) -> String {
    match runtime {
        Some(why) => format!("its runtime is not there ({why}), so the layer does not answer the title's upscaler"),
        None => NO_UPSCALER.to_owned(),
    }
}

/// `generator` can generate in this run.
fn can(generator: Generator) -> bool {
    GAVE_UP[generator.index()].get().is_none() && matches!(OFFERED[generator.index()].get(), Some(Ok(_)))
}

/// The most frames `generator` can generate to one of the title's, or why
/// it cannot in this run.
fn offered_by(generator: Generator) -> Result<u32, String> {
    if let Some(why) = GAVE_UP[generator.index()].get() {
        return Err(format!("given up for the rest of the run: {why}"));
    }
    let raw = OFFERED[generator.index()].get().cloned().unwrap_or_else(|| Err(not_prepared(generator)))?;
    Ok(match generator {
        Generator::Dlss => crate::mfg::effective_max_generated(raw).clamp(1, MOST_GENERATED),
        _ => raw,
    })
}

/// The generator [`ask_generator`] named; unless it named one, DLSS where it
/// can generate, else FSR where it can.
fn chosen() -> Generator {
    match ASKED_GENERATOR.load(Relaxed) {
        1 => Generator::Dlss,
        2 => Generator::Fsr,
        3 => Generator::Mvfg,
        4 => Generator::Ditto,
        _ => {
            // Whether DLSS is awaited is read before whether it can
            // generate: [`ngx_settled`] keeps DLSS's answer first and ends
            // the wait after, so a present that reads "no longer awaited"
            // finds the answer kept. Read the other way round, a present
            // between the two could find DLSS neither able nor awaited and
            // start FSR's, to be replaced at the next.
            let awaited = dlss_awaited();
            default_generator(can(Generator::Dlss), awaited, can(Generator::Fsr))
        }
    }
}

/// The generator where none is named: DLSS where it can generate, else FSR
/// where it can. While DLSS's answer is awaited ([`DLSS_AWAITED`]) it stays
/// DLSS, which generates nothing yet: FSR's generation is not started for
/// the seconds until NGX has settled, to be replaced then.
fn default_generator(dlss_can: bool, dlss_awaited: bool, fsr_can: bool) -> Generator {
    if !dlss_can && !dlss_awaited && fsr_can { Generator::Fsr } else { Generator::Dlss }
}

/// The generator that generates when frames are asked for, and the most
/// frames it can generate to one of the title's (DLSS 1 to 3, FSR 1); or
/// why there is no frame generation in this run (no upscaler of the
/// layer's, no camera hook, an old driver, no AMD runtime, given up after
/// failures, ...).
pub fn offered() -> Result<(Generator, u32), String> {
    let generator = chosen();
    offered_by(generator).map(|most| (generator, most)).map_err(|why| {
        if ASKED_GENERATOR.load(Relaxed) == 0 {
            // (FSR has nothing to say where it can generate, which it may
            // while DLSS's answer is awaited.)
            match offered_by(Generator::Fsr).err() {
                Some(fsr) => format!("DLSS: {why}; FSR: {fsr}"),
                None => format!("DLSS: {why}"),
            }
        } else {
            format!("{}: {why}", generator.name())
        }
    })
}

/// Asks for `count` frames generated to each of the title's (0: off), from
/// any thread at any time; taken at the title's next present. What will be
/// generated: `count` within what [`offered`] says, 0 where it offers none.
pub fn ask(count: u32) -> u32 {
    ASKED.store(count.min(MOST_GENERATED), Relaxed);
    wanted().1
}

/// Asks for a generator (1 DLSS, 2 FSR, 3 MVFG, 4 DittoSR; `None`: the
/// default, DLSS where it can generate, else FSR), from any thread at any
/// time; taken at the title's next present.
pub fn ask_generator(which: Option<u32>) {
    ASKED_GENERATOR.store(
        match which {
            Some(n @ (1..=4)) => n,
            _ => 0,
        },
        Relaxed,
    );
}

/// For the settings menu: how frame generation stands against what was
/// asked for, and which generator generates; empty while none is asked for.
pub fn status() -> String {
    let asked = asked();
    if asked == 0 {
        return String::new();
    }
    if let Some(said) = crate::slfg::status() {
        return said;
    }
    let (generator, most) = match offered() {
        Ok(found) => found,
        Err(why) => return larp_core::i18n::format("status.not_there", &[&why]),
    };
    // The layer's upscaler, whose dispatch gives the inputs: as the title
    // was last told, without fixing what it is told first.
    if !crate::dlss::on() {
        return larp_core::i18n::text("status.fg_needs_upscaler").to_owned();
    }
    let count = asked.min(most);
    let mut said = if (running(), generated_each()) != (Some(generator), count) {
        larp_core::i18n::format("status.fg_next_present", &[&generator.name()])
    } else {
        match generator {
            Generator::Dlss => larp_core::i18n::format("status.fg_dlss_active", &[&count, &(count + 1)]),
            Generator::Fsr => larp_core::i18n::format("status.fg_fsr_active", &[&count, &(count + 1), &fsr_version()]),
            Generator::Mvfg => larp_core::i18n::format("status.fg_mvfg_active", &[&count, &(count + 1)]),
            Generator::Ditto => larp_core::i18n::format("status.fg_ditto_active", &[&count, &(count + 1)]),
        }
    };
    if asked > most {
        said.push(' ');
        said.push_str(&larp_core::i18n::format("status.fg_most", &[&(most + 1)]));
    }
    if generator == Generator::Dlss
        && let Some(note) = crate::mfg::status_note()
    {
        said.push(' ');
        said.push_str(&note);
    }
    said
}

/// The version of FSR frame generation that runs: the one AMD's runtime
/// named for the last context made, else the newest it offers, which it
/// makes unless told otherwise.
fn fsr_version() -> String {
    held(&FSR_RUNS).clone().unwrap_or_else(|| {
        FSR_VERSIONS.get().and_then(|v| v.first()).map_or_else(|| "?".to_owned(), |v| format!("{v} (offered)"))
    })
}

/// What was asked for.
fn asked() -> u32 {
    ASKED.load(Relaxed)
}

/// The generator asked for, and the count asked for within what it offers.
fn wanted() -> (Generator, u32) {
    let generator = chosen();
    match offered_by(generator) {
        Ok(most) if can(generator) => (generator, asked().min(most)),
        _ => (generator, 0),
    }
}

/// The frames generated to each of the title's as of its last present (0:
/// off), and the generator (its index and one; 0: off); changed only by
/// [`switch`], under the lock of [`PRESENTING`], which holds a presenting
/// side exactly while they are not 0.
static GENERATED_EACH: AtomicU32 = AtomicU32::new(0);
static RUNNING: AtomicU32 = AtomicU32::new(0);

/// The frames generated to each of the title's now (0: off).
pub fn generated_each() -> u32 {
    GENERATED_EACH.load(Relaxed)
}

/// The generator that generates now.
pub fn running() -> Option<Generator> {
    Generator::ALL.into_iter().find(|g| g.index() as u32 + 1 == RUNNING.load(Relaxed))
}

fn held<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// The title's camera for the frame it is drawing: its camera matrix (rows
/// right, up, back and position in the world; a point of the camera's
/// space times the matrix is the point in the world) and its projection's
/// near and far distance, vertical field of view in degrees and aspect.
#[derive(Clone, Copy, Debug)]
pub struct Camera {
    pub matrix: [[f32; 4]; 4],
    pub near: f32,
    pub far: f32,
    pub fov_degrees: f32,
    pub aspect: f32,
}

static CAMERA_SOURCE: OnceLock<fn() -> Option<Camera>> = OnceLock::new();

/// For DLSS Ray Reconstruction (`crate::dlss`): the title's camera now, as
/// world-to-view and view-to-clip matrices in the layout larp gives NGX's
/// frame generation (rows; translation in the fourth), if it reads as a
/// camera whose projection is the dispatch's. Read on the thread recording
/// the upscaler dispatch.
pub(crate) fn ray_reconstruction_matrices(planes: [f32; 2], fov: f32, depth_inverted: bool) -> Option<[[[f32; 4]; 4]; 2]> {
    let camera = CAMERA_SOURCE.get().and_then(|read| read())?;
    matrices_of(&camera, planes, fov, depth_inverted)
}

/// [`ray_reconstruction_matrices`] of `camera`.
pub(crate) fn matrices_of(camera: &Camera, planes: [f32; 2], fov: f32, depth_inverted: bool) -> Option<[[[f32; 4]; 4]; 2]> {
    let view = View::of_dispatch(camera, planes, fov, depth_inverted)?;
    let m = [single(&view.from_world), single(&view.to_clip)];
    m.iter().flatten().flatten().all(|v| v.is_finite()).then_some(m)
}

/// Sets what reads the title's camera on the thread that records its
/// upscaler dispatch. Without one no frame is generated.
pub fn set_camera_source(source: fn() -> Option<Camera>) {
    let _ = CAMERA_SOURCE.set(source);
}

/// Asks each generator whether it is there, and keeps the answers for
/// [`offered`]: NGX, once [`crate::dlss::prepare`] made it ready, and AMD's
/// runtime, once [`crate::ffx::prepare`] loaded it. The lines to print:
/// each generator's answer, and what frame generation starts with.
///
/// Called once the title's camera source is set, where this build has one
/// (`apps/larp`): DLSS's answer is "no camera" without it. While NGX is
/// still being readied on its own thread (`LARP_DLSS_INIT`), DLSS is not
/// asked here but in [`ngx_settled`].
pub fn prepare() -> Vec<String> {
    let mut lines = Vec::new();
    for generator in Generator::ALL {
        if generator == Generator::Dlss && crate::dlss::pending() {
            DLSS_AWAITED.store(true, Relaxed);
            lines.push(format!("frame generation by DLSS: {DLSS_AWAITED_WHY}"));
            continue;
        }
        lines.push(answer_of(generator));
    }
    lines.push(starts_with());
    lines
}

/// NGX has settled on its own thread, ready or not, after [`prepare`] left
/// DLSS's answer for it: DLSS's frame generation is asked now and its
/// answer kept. The lines to print, as [`prepare`]'s; none where [`prepare`]
/// asked DLSS itself.
///
/// Its caller (`apps/larp`, on NGX's thread) calls it only after it was
/// signalled that [`prepare`] has returned, which is after the title's
/// camera source was set: the order holds by that signal, not by the
/// seconds NGX's init happens to take.
pub fn ngx_settled() -> Vec<String> {
    if !dlss_awaited() {
        return Vec::new();
    }
    let answer = answer_of(Generator::Dlss);
    // The answer is there before the wait for it ends: no present between
    // the two finds DLSS neither awaited nor answered, and starts FSR's
    // ([`chosen`] reads them in the opposite order for that).
    DLSS_AWAITED.store(false, std::sync::atomic::Ordering::Release);
    let starts = starts_with();
    tracing::info!("frame generation: DLSS asked now that NGX has settled on its thread: {answer}; {starts}");
    vec![answer, starts]
}

/// Asks `generator` whether it is there, where it was not asked yet, and
/// keeps the answer for the run; the line to print.
fn answer_of(generator: Generator) -> String {
    let _ = OFFERED[generator.index()].get_or_init(|| match generator {
        Generator::Dlss => available_dlss(),
        Generator::Fsr => available_fsr(),
        Generator::Mvfg => available_mvfg(),
        Generator::Ditto => available_ditto(),
    });
    let name = generator.name();
    match offered_by(generator) {
        Ok(most) => format!(
            "frame generation by {name} available: at most {most} generated to each frame of the title ({}x){}",
            most + 1,
            match generator {
                Generator::Dlss | Generator::Mvfg | Generator::Ditto => String::new(),
                Generator::Fsr => format!("; versions {}", FSR_VERSIONS.get().map_or(String::new(), |v| v.join(", "))),
            }
        ),
        Err(why) => format!("frame generation by {name} not there: {why}"),
    }
}

/// The line that says what frame generation starts with.
fn starts_with() -> String {
    let ((generator, start), asked) = (wanted(), asked());
    let awaited = generator == Generator::Dlss && dlss_awaited();
    format!(
        "frame generation {}; changed in the layer's menu, made at the first present it is on for",
        starts_with_said(generator.name(), start, asked, awaited)
    )
}

/// [`starts_with`]'s words for `start` frames of the `asked` by the
/// generator `name`; `awaited`: it is DLSS, whose answer is still to come.
fn starts_with_said(name: &str, start: u32, asked: u32, awaited: bool) -> String {
    match start {
        0 if awaited && asked != 0 => format!("by DLSS once NGX is ready (asked {}x), off until then", asked + 1),
        0 => "off at the start".to_owned(),
        n if n < asked => format!("by {name} at the start, {n} generated to each frame ({}x; asked {}x)", n + 1, asked + 1),
        n => format!("by {name} at the start, {n} generated to each frame ({}x)", n + 1),
    }
}

#[cfg(test)]
mod awaited_tests {
    use super::{Generator, default_generator, starts_with_said};

    #[test]
    fn the_default_generator_stays_dlss_while_its_answer_is_awaited() {
        // As ever: DLSS where it can generate, else FSR where it can, else
        // DLSS, which says why it cannot.
        assert_eq!(default_generator(true, false, true), Generator::Dlss);
        assert_eq!(default_generator(true, false, false), Generator::Dlss);
        assert_eq!(default_generator(false, false, true), Generator::Fsr);
        assert_eq!(default_generator(false, false, false), Generator::Dlss);
        // Awaited: FSR is not started for the seconds until NGX has settled.
        assert_eq!(default_generator(false, true, true), Generator::Dlss);
        assert_eq!(default_generator(false, true, false), Generator::Dlss);
    }

    #[test]
    fn the_start_says_that_dlss_waits_for_ngx_only_where_frames_are_asked_of_it() {
        assert_eq!(starts_with_said("DLSS", 0, 1, true), "by DLSS once NGX is ready (asked 2x), off until then");
        assert_eq!(starts_with_said("DLSS", 0, 0, true), "off at the start");
        assert_eq!(starts_with_said("DLSS", 0, 1, false), "off at the start");
        // What it said before there was anything to wait for.
        assert_eq!(starts_with_said("FSR", 1, 3, false), "by FSR at the start, 1 generated to each frame (2x; asked 4x)");
        assert_eq!(starts_with_said("DLSS", 2, 2, false), "by DLSS at the start, 2 generated to each frame (3x)");
    }
}

/// The most frames NGX's feature generates to one of the title's, or why
/// it is not there.
fn available_dlss() -> Result<u32, String> {
    let ngx = crate::dlss::ngx().ok_or("NGX is not ready (DLSS's line says why)")?;
    if CAMERA_SOURCE.get().is_none() {
        return Err(NO_CAMERA_HOOK.to_owned());
    }
    let _held = crate::dlss::lock();
    let mut caps = std::ptr::null_mut();
    // SAFETY: the core's export; it writes the map's pointer.
    let result = unsafe { (ngx.capability)(&mut caps) };
    if !succeeded(result) || caps.is_null() {
        return Err(format!(
            "NGX gave no capability parameters ({})",
            result_text(result)
        ));
    }
    let map = Map { params: caps, layout: ngx.layout };
    let available = map.get_i32(c"FrameGeneration.Available");
    let old_driver = map.get_i32(c"FrameGeneration.NeedsUpdatedDriver");
    let init_result = map.get_i32(c"FrameGeneration.FeatureInitResult");
    let driver = (map.get_u32(c"FrameGeneration.MinDriverVersionMajor"), map.get_u32(c"FrameGeneration.MinDriverVersionMinor"));
    let most = map.get_u32(c"DLSSG.MultiFrameCountMax");
    // SAFETY: a map from the capability call, which the caller destroys.
    unsafe { (ngx.destroy)(caps) };
    if old_driver.is_some_and(|v| v != 0) {
        return Err(format!("frame generation needs a newer driver (at least {:?}.{:?})", driver.0, driver.1));
    }
    if available != Some(1) {
        return Err(format!(
            "frame generation is not available (FrameGeneration.Available {available:?}, FeatureInitResult \
             {}; the model nvngx_dlssg.dll is looked for in {})",
            init_result_text(init_result),
            models_place(crate::dlss::model_folder().is_some())
        ));
    }
    if let Some(note) = count_note(most, crate::dlss::model_folder().is_some(), dlssg_version) {
        tracing::info!("{note}");
    }
    crate::mfg::try_unlock_loaded_providers();
    Ok(most.unwrap_or(1).clamp(1, MOST_GENERATED))
}

/// Where NGX looks for the model `nvngx_dlssg.dll`, as a message says it:
/// `folder_named` is whether `LARP_DLSS_PATH` names a model folder
/// (`crate::dlss::model_folder`); without one NGX has the program's own.
fn models_place(folder_named: bool) -> &'static str {
    let named = folder_named;
    if named {
        "the model folder LARP_DLSS_PATH"
    } else {
        "larp.exe's folder, as LARP_DLSS_PATH names no model folder"
    }
}

/// What is said where NGX reports no maximum of generated frames and 1 is
/// taken: `most` is its `DLSSG.MultiFrameCountMax`, none where it has none.
/// Nothing where it reports one. `folder_named` is as for [`models_place`];
/// `dlssg_version` gives what is said of the model's version
/// ([`dlssg_version`]), and is asked only for a note.
fn count_note(
    most: Option<u32>,
    folder_named: bool,
    dlssg_version: impl FnOnce() -> String,
) -> Option<String> {
    most.is_none().then(|| {
        format!(
            "frame generation by DLSS: NGX reports no maximum number of generated frames \
             (DLSSG.MultiFrameCountMax), so at most 1 is generated to each frame of the title (2x)\n  3x and 4x may \
             need a newer nvngx_dlssg.dll in {}; {}",
            models_place(folder_named),
            dlssg_version()
        )
    })
}

/// The file version of a program file (a DLL), as its version resource
/// holds it: major, minor, build and revision. Read from the resource's
/// `VS_FIXEDFILEINFO`, found by its signature with the structure version
/// 1.0 behind it (`verrsrc.h`); the signature alone is also in the code of
/// a file that reads version resources itself.
fn file_version(file: &[u8]) -> Option<[u16; 4]> {
    // The signature, then the structure's version where the whole is sought.
    let start = [0xFEEF_04BD_u32.to_le_bytes(), 0x0001_0000_u32.to_le_bytes()].concat();
    let at = file.windows(start.len()).position(|w| w == start)?;
    let u32_at = |at: usize| Some(u32::from_le_bytes(file.get(at..at + 4)?.try_into().ok()?));
    let (most, least) = (u32_at(at + 8)?, u32_at(at + 12)?);
    Some([
        (most >> 16) as u16,
        most as u16,
        (least >> 16) as u16,
        least as u16,
    ])
}

/// What a message says of the version of DLSS frame generation's model,
/// `nvngx_dlssg.dll`: `loaded` is the version of the file the process has
/// loaded by that name, `in_folder` that of the file in the model folder.
/// NGX may load a model from elsewhere (one it downloaded, under a name of
/// its own), so only a loaded file's version is said to be the one in use.
fn dlssg_version_said(loaded: Option<[u16; 4]>, in_folder: Option<[u16; 4]>) -> String {
    let dotted = |v: [u16; 4]| format!("{}.{}.{}.{}", v[0], v[1], v[2], v[3]);
    match (loaded, in_folder) {
        (Some(version), _) => format!("the nvngx_dlssg.dll loaded is version {}", dotted(version)),
        (None, Some(version)) => format!(
            "the nvngx_dlssg.dll in the model folder is version {}; NGX may have loaded another",
            dotted(version)
        ),
        (None, None) => {
            "no nvngx_dlssg.dll is loaded by that name or in the model folder: its version is not known".to_owned()
        }
    }
}

/// [`dlssg_version_said`] of this process and its model folder; the
/// folder's file is read only where none is loaded.
fn dlssg_version() -> String {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW};
    const FILE: &str = "nvngx_dlssg.dll";
    let loaded = || {
        let name: Vec<u16> = FILE.encode_utf16().chain(Some(0)).collect();
        // SAFETY: a terminated name.
        let module = unsafe { GetModuleHandleW(name.as_ptr()) };
        if module.is_null() {
            return None;
        }
        let mut path = [0u16; 1024];
        // SAFETY: a module's handle and a buffer of the length given.
        let length =
            unsafe { GetModuleFileNameW(module, path.as_mut_ptr(), path.len() as u32) } as usize;
        // The whole buffer: a path cut short.
        let path = path
            .get(..length)
            .filter(|p| !p.is_empty() && p.len() < 1024)?;
        file_version(&std::fs::read(std::ffi::OsString::from_wide(path)).ok()?)
    };
    let in_folder = || {
        let folder = crate::dlss::model_folder()?;
        file_version(&std::fs::read(std::path::Path::new(&folder).join(FILE)).ok()?)
    };
    let loaded = loaded();
    let in_folder = if loaded.is_none() { in_folder() } else { None };
    dlssg_version_said(loaded, in_folder)
}

#[cfg(test)]
mod dlssg_version_tests {
    use super::{NO_UPSCALER, count_note, dlssg_version, dlssg_version_said, file_version, models_place, no_upscaler};

    /// A `VS_FIXEDFILEINFO` up to its file version.
    fn fixed(structure: u32, version: [u16; 4]) -> Vec<u8> {
        let [major, minor, build, revision] = version.map(u32::from);
        [
            0xFEEF_04BD,
            structure,
            (major << 16) | minor,
            (build << 16) | revision,
        ]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect()
    }

    /// #4191: with no `fsr\` folder the menu said only that the layer does
    /// not answer the title's upscaler, not that the runtime is missing.
    #[test]
    fn a_generator_not_prepared_says_why_its_runtime_is_not_there() {
        let said = no_upscaler(Some("no fsr/amd_fidelityfx_loader_dx12.dll"));
        assert!(said.starts_with("its runtime is not there (no fsr/amd_fidelityfx_loader_dx12.dll)"), "{said}");
        assert_eq!(no_upscaler(None), NO_UPSCALER);
    }

    #[test]
    fn a_file_version_is_read_from_the_version_resource() {
        let mut file = vec![0x4D, 0x5A, 0x90, 0x00, 0x03];
        file.extend(fixed(0x0001_0000, [310, 2, 1, 0]));
        file.extend([0u8; 16]);
        assert_eq!(file_version(&file), Some([310, 2, 1, 0]));
    }

    /// The driver's `nvngx_dlssg.dll` 310.2.1 has the signature three times
    /// in its code before its resource, each with other bytes behind it.
    #[test]
    fn the_signature_in_code_before_the_resource_is_passed_over() {
        let mut file = fixed(0x00D8_850F, [442, 0, 18432, 0]);
        file.extend([0xCC; 3]);
        file.extend(fixed(0x0001_0000, [310, 9, 16, 0]));
        assert_eq!(file_version(&file), Some([310, 9, 16, 0]));
    }

    #[test]
    fn a_file_without_a_version_resource_has_no_version() {
        assert_eq!(file_version(b"MZ, and nothing of a version"), None);
        assert_eq!(file_version(&fixed(0x00D8_850F, [442, 0, 18432, 0])), None);
        // The resource cut short of its version.
        assert_eq!(
            file_version(&fixed(0x0001_0000, [310, 2, 1, 0])[..12]),
            None
        );
        assert_eq!(file_version(&[]), None);
    }

    #[test]
    fn the_loaded_file_is_the_one_whose_version_is_said_to_be_in_use() {
        let said = dlssg_version_said(Some([310, 2, 1, 0]), Some([310, 9, 16, 0]));
        assert_eq!(said, "the nvngx_dlssg.dll loaded is version 310.2.1.0");
    }

    #[test]
    fn the_folders_file_is_not_said_to_be_the_one_in_use() {
        let said = dlssg_version_said(None, Some([310, 9, 16, 0]));
        assert_eq!(
            said,
            "the nvngx_dlssg.dll in the model folder is version 310.9.16.0; NGX may have loaded another"
        );
    }

    #[test]
    fn no_file_found_is_said_so() {
        let said = dlssg_version_said(None, None);
        assert_eq!(
            said,
            "no nvngx_dlssg.dll is loaded by that name or in the model folder: its version is not known"
        );
    }

    /// Whatever this process and its environment have, one of the three is said.
    #[test]
    fn something_is_said_of_this_process() {
        let said = dlssg_version();
        assert!(said.contains("nvngx_dlssg.dll"), "{said}");
    }

    #[test]
    fn a_missing_most_count_is_noted_with_the_models_version() {
        let note = count_note(None, true, || {
            "the nvngx_dlssg.dll loaded is version 310.2.1.0".to_owned()
        })
        .expect("a note");
        assert!(
            note.contains("at most 1 is generated to each frame of the title (2x)"),
            "{note}"
        );
        assert!(note.starts_with("frame generation by DLSS: "), "{note}");
        assert!(note.contains("DLSSG.MultiFrameCountMax"), "{note}");
        assert!(
            note.contains("3x and 4x may need a newer nvngx_dlssg.dll"),
            "{note}"
        );
        assert!(
            note.ends_with(
                "in the model folder LARP_DLSS_PATH; the nvngx_dlssg.dll loaded is version 310.2.1.0"
            ),
            "{note}"
        );
    }

    #[test]
    fn without_a_model_folder_the_note_names_the_programs_own() {
        let note =
            count_note(None, false, || "its version is not known".to_owned()).expect("a note");
        assert!(
            note.ends_with(
                "nvngx_dlssg.dll in larp.exe's folder, as LARP_DLSS_PATH names no model folder; its version is not known"
            ),
            "{note}"
        );
        assert!(!note.contains("the model folder LARP_DLSS_PATH"), "{note}");
    }

    #[test]
    fn the_models_place_is_the_folder_named_or_the_programs_own() {
        assert_eq!(models_place(true), "the model folder LARP_DLSS_PATH");
        assert_eq!(
            models_place(false),
            "larp.exe's folder, as LARP_DLSS_PATH names no model folder"
        );
    }

    #[test]
    fn a_most_count_ngx_reports_is_not_noted_and_no_file_is_read() {
        for most in [1, 3] {
            assert_eq!(
                count_note(Some(most), true, || panic!("the version was asked for")),
                None
            );
            assert_eq!(
                count_note(Some(most), false, || panic!("the version was asked for")),
                None
            );
        }
    }
}

/// The most frames FSR generates to one of the title's, or why it is not
/// there: AMD's runtime, and a version of its frame generation for the card.
/// The layer's own generator needs only the frame's inputs, which come with the title's upscaler dispatch.
fn available_mvfg() -> Result<u32, String> {
    if CAMERA_SOURCE.get().is_none() {
        return Err(NO_CAMERA_HOOK.to_owned());
    }
    Ok(crate::mvfg::MOST)
}

fn available_fsr() -> Result<u32, String> {
    let amd = crate::ffx::Library::Amd;
    crate::ffx::prepare(amd).map_err(|why| format!("AMD's FidelityFX runtime is not there: {why}"))?;
    if CAMERA_SOURCE.get().is_none() {
        return Err(NO_CAMERA_HOOK.to_owned());
    }
    let versions: Vec<String> =
        crate::ffx::versions(amd, crate::ffx::CREATE_FRAMEGENERATION).into_iter().map(|(_, name)| name).collect();
    if versions.is_empty() {
        return Err("AMD's FidelityFX runtime offers no frame generation on this card".to_owned());
    }
    let _ = FSR_VERSIONS.set(versions);
    Ok(FSR_MOST)
}

/// The most frames DittoSR generates to one of the title's, or why it is
/// not there: its runtime. It lists no frame generation versions; whether
/// it makes a context (its ini's `frame_gen=1`) is found when one is made.
fn available_ditto() -> Result<u32, String> {
    crate::ffx::prepare(crate::ffx::Library::Ditto).map_err(|why| format!("DittoSR is not there: {why}"))?;
    if CAMERA_SOURCE.get().is_none() {
        return Err(NO_CAMERA_HOOK.to_owned());
    }
    Ok(FSR_MOST)
}

/// What the layer's answer to the title's upscaler dispatch (DLSS's or
/// FSR's) knows of the frame.
pub(crate) struct Dispatched {
    /// The title's depth and motion vector textures.
    pub depth: This,
    pub vectors: This,
    pub render: [u32; 2],
    pub upscale: [u32; 2],
    pub vectors_scale: [f32; 2],
    /// As passed to the upscaler, in render pixels.
    pub jitter: [f32; 2],
    pub reset: bool,
    /// The two plane distances of the description (the title swaps them
    /// when its depth is inverted) and its vertical field of view, radians.
    pub planes: [f32; 2],
    pub fov: f32,
    pub depth_inverted: bool,
    pub vectors_jittered: bool,
    pub vectors_at_output: bool,
}

/// Our copies of a frame's depth and motion vectors. Whoever names them in
/// a list holds a share until the list has run.
struct InputCopies {
    depth: ID3D12Resource,
    vectors: ID3D12Resource,
    /// Width, height and format of the title's two textures.
    made_for: [(u64, u32, i32); 2],
}

fn input_sizes_fit(render: [u32; 2], vectors: [u32; 2], made_for: [(u64, u32, i32); 2]) -> bool {
    [render, vectors].into_iter().zip(made_for).all(|(size, (width, height, _))| {
        !size.contains(&0) && u64::from(size[0]) <= width && size[1] <= height
    })
}

/// A frame's inputs, from its dispatch to its present.
struct Inputs {
    copies: Arc<InputCopies>,
    render: [u32; 2],
    /// The part of the motion vector texture the frame uses.
    vectors_size: [u32; 2],
    vectors_scale: [f32; 2],
    jitter: [f32; 2],
    reset: bool,
    planes: [f32; 2],
    fov: f32,
    depth_inverted: bool,
    vectors_jittered: bool,
    vectors_at_output: bool,
    camera: Option<Camera>,
}

/// Our copies of the frames' depth and motion vectors, a few sets: a set is
/// written again only once nothing holds it but this pool (the frame's
/// inputs until its present, the generation's retiring until `gen_fence`
/// passes), since the evaluation on its own queue (1.3.47) may still read the
/// last frame's set while the title's next frame copies into a set.
static COPIES: Mutex<Vec<Arc<InputCopies>>> = Mutex::new(Vec::new());

/// The most sets [`COPIES`] makes for one size; with all of them held a
/// frame's inputs are not copied (it is presented as it is).
const MOST_COPIES: usize = 4;

/// Inputs by the title list their dispatch was recorded into, until that
/// list is submitted; and whether there are any.
static PENDING: Mutex<Vec<(usize, Inputs)>> = Mutex::new(Vec::new());
static PENDING_ANY: AtomicBool = AtomicBool::new(false);

/// The inputs of the dispatch last submitted, until a present takes them.
static SUBMITTED: Mutex<Option<Inputs>> = Mutex::new(None);

// Since the last report.
/// By generator ([`Generator::index`]).
static GENERATED: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
static PRESENTED: AtomicU64 = AtomicU64::new(0);
static TITLE_FRAMES: AtomicU64 = AtomicU64::new(0);
/// By generator.
static FAILED: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
static NO_INPUTS: AtomicU64 = AtomicU64::new(0);
static NO_CAMERA: AtomicU64 = AtomicU64::new(0);
static STEPPED_ASIDE: AtomicU64 = AtomicU64::new(0);
static RESETS: AtomicU64 = AtomicU64::new(0);
/// Of those, the ones for a long gap between two frames of the title ([`history_gap`]).
static GAP_RESETS: AtomicU64 = AtomicU64::new(0);
static LATE: AtomicU64 = AtomicU64::new(0);
static DROPPED: AtomicU64 = AtomicU64::new(0);
static COPIED: AtomicU64 = AtomicU64::new(0);
static UNSUBMITTED: AtomicU64 = AtomicU64::new(0);
/// Since the start; by generator.
static FEATURES: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
static COPIES_MADE: AtomicU64 = AtomicU64::new(0);

fn describe(texture: &ID3D12Resource) -> (D3D12_RESOURCE_DESC, (u64, u32, i32)) {
    // SAFETY: a live resource.
    let desc = unsafe { texture.GetDesc() };
    (desc, (desc.Width, desc.Height, desc.Format.0))
}

/// A texture of ours like `desc`, in `state`.
pub(crate) fn texture(desc: &D3D12_RESOURCE_DESC, state: D3D12_RESOURCE_STATES) -> Option<ID3D12Resource> {
    let host = crate::host::host()?;
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: plain creation of a texture.
    match unsafe { host.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, desc, state, None, &mut made) } {
        Ok(()) => made.inspect(|t| {
            crate::hostmem::committed(crate::hostmem::Pool::FrameGen, &heap, t);
            crate::residency::set_resource(&host.device, t, crate::residency::Priority::Critical);
        }),
        Err(e) => {
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Relaxed) {
                tracing::warn!(
                    error = %e,
                    width = desc.Width,
                    height = desc.Height,
                    format = desc.Format.0,
                    "frame generation: a texture of ours could not be made (said once)"
                );
            }
            None
        }
    }
}

/// Our copies for a depth and a motion vector texture of the title: the
/// ones there are if they fit, else new ones.
fn input_copies(depth: &ID3D12Resource, vectors: &ID3D12Resource) -> Option<Arc<InputCopies>> {
    let (depth_desc, depth_key) = describe(depth);
    let (vectors_desc, vectors_key) = describe(vectors);
    let mut pool = held(&COPIES);
    pool.retain(|c| c.made_for == [depth_key, vectors_key]);
    if let Some(copies) = pool.iter().find(|c| Arc::strong_count(c) == 1) {
        return Some(copies.clone());
    }
    if pool.len() >= MOST_COPIES {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            tracing::warn!(sets = pool.len(), "frame generation: every set of depth and motion vector copies is still read; this frame's inputs are not copied (said once)");
        }
        return None;
    }
    // As the title's, less what only its own use needs: a copy is written
    // by copies and read by the feature.
    let like = |mut desc: D3D12_RESOURCE_DESC| {
        desc.Alignment = 0;
        desc.Flags &= D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL;
        desc
    };
    let mut vectors_like = like(vectors_desc);
    if vectors::writable(vectors_like.Format) {
        vectors_like.Flags |= D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
    }
    let made = Arc::new(InputCopies {
        depth: texture(&like(depth_desc), INPUT_REST)?,
        vectors: texture(&vectors_like, INPUT_REST)?,
        made_for: [depth_key, vectors_key],
    });
    COPIES_MADE.fetch_add(1, Relaxed);
    tracing::debug!(
        depth = format_args!("{}x{} format {}", depth_key.0, depth_key.1, depth_key.2),
        motion_vectors = format_args!("{}x{} format {}", vectors_key.0, vectors_key.1, vectors_key.2),
        "frame generation: copies of the frame's depth and motion vectors made"
    );
    pool.push(made.clone());
    Some(made)
}

/// What the card's time in [`dispatched`]'s copies goes under
/// (`crate::cardzones`).
pub(crate) const CARD_INPUTS: &str = "layer: frame generation's copies of depth and motion vectors";

/// The title's upscaler dispatch was answered on `list`, the host side of
/// `title_list`: the frame's depth and motion vectors are copied where the
/// dispatch stands, and its camera is read.
pub(crate) fn dispatched(list: &HostList, title_list: This, d: &Dispatched) {
    // Streamline's frame generation (`crate::slfg`) tags the same copies.
    if generated_each() == 0 && !(crate::slfg::live() && asked() != 0) {
        return;
    }
    let _zone = larp_tracy::zone!("frame generation: copy the frame's inputs");
    let (Some(depth), Some(vectors)) = (crate::resource::host_resource(d.depth), crate::resource::host_resource(d.vectors)) else {
        return;
    };
    let Some(copies) = input_copies(depth, vectors) else { return };
    const COPY_SOURCE: u32 = 0x800;
    crate::list::uses(list, d.depth, COPY_SOURCE);
    crate::list::uses(list, d.vectors, COPY_SOURCE);
    crate::cardzones::own(list, CARD_INPUTS);
    // SAFETY: an open host list; the title's two textures in the layouts
    // it hands them to its upscaler in, which shaders read and so a copy
    // may (`crate::barriers`); our two, which every list leaves in their
    // state of rest.
    unsafe {
        list.list.ResourceBarrier(&[
            transition(&copies.depth, INPUT_REST, D3D12_RESOURCE_STATE_COPY_DEST),
            transition(&copies.vectors, INPUT_REST, D3D12_RESOURCE_STATE_COPY_DEST),
        ]);
        list.list.CopyResource(&copies.depth, depth);
        list.list.CopyResource(&copies.vectors, vectors);
        list.list.ResourceBarrier(&[
            transition(&copies.depth, D3D12_RESOURCE_STATE_COPY_DEST, INPUT_REST),
            transition(&copies.vectors, D3D12_RESOURCE_STATE_COPY_DEST, INPUT_REST),
        ]);
    }
    list.hold(Box::new(copies.clone()));
    COPIED.fetch_add(1, Relaxed);
    let inputs = Inputs {
        copies,
        render: d.render,
        vectors_size: if d.vectors_at_output { d.upscale } else { d.render },
        vectors_scale: d.vectors_scale,
        jitter: d.jitter,
        reset: d.reset,
        planes: d.planes,
        fov: d.fov,
        depth_inverted: d.depth_inverted,
        vectors_jittered: d.vectors_jittered,
        vectors_at_output: d.vectors_at_output,
        camera: CAMERA_SOURCE.get().and_then(|read| read()),
    };
    // (The list the submission will name: with calls written down, not the
    // title's, `crate::list::thin`.)
    let key = crate::list::submitted_as(title_list) as usize;
    let mut pending = held(&PENDING);
    // A list may record another upscaler dispatch before it is submitted.
    pending.retain(|(k, _)| *k != key);
    if pending.len() >= 8 {
        pending.remove(0);
        UNSUBMITTED.fetch_add(1, Relaxed);
    }
    pending.push((key, inputs));
    PENDING_ANY.store(true, Relaxed);
}

fn take_pending<T>(pending: &mut Vec<(usize, T)>, list: usize) -> Option<T> {
    let index = pending.iter().position(|(key, _)| *key == list)?;
    Some(pending.remove(index).1)
}

/// The title discards this recording on list reset or destruction. Inputs
/// already moved to SUBMITTED still belong to the upcoming present.
pub(crate) fn discard_recording(list: This) {
    if !PENDING_ANY.load(Relaxed) {
        return;
    }
    let mut pending = held(&PENDING);
    let _ = take_pending(&mut pending, list as usize);
    PENDING_ANY.store(!pending.is_empty(), Relaxed);
}

/// The title submits `lists`, in this order, on the thread that presents:
/// on the card's queue now, or held by their queue and run by the next
/// present at the latest (`crate::queue::release_held`).
pub(crate) fn submitted(lists: &[This]) {
    if !PENDING_ANY.load(Relaxed) {
        return;
    }
    let mut pending = held(&PENDING);
    for &list in lists {
        if let Some(mut inputs) = take_pending(&mut pending, list as usize) {
            let mut submitted = held(&SUBMITTED);
            // A dispatch no present took: its reset still counts.
            inputs.reset |= submitted.as_ref().is_some_and(|earlier| earlier.reset);
            *submitted = Some(inputs);
        }
    }
    PENDING_ANY.store(!pending.is_empty(), Relaxed);
}

#[cfg(test)]
#[test]
fn a_discarded_recording_has_no_inputs_when_its_list_is_reused() {
    let mut pending = vec![(1, "discarded recording"), (2, "another list")];
    assert_eq!(take_pending(&mut pending, 1), Some("discarded recording"));
    assert_eq!(take_pending(&mut pending, 1), None);
    assert_eq!(take_pending(&mut pending, 2), Some("another list"));
}

type M4 = [[f64; 4]; 4];

fn mul(a: &M4, b: &M4) -> M4 {
    let mut out = [[0.0; 4]; 4];
    for (i, row) in out.iter_mut().enumerate() {
        for (j, v) in row.iter_mut().enumerate() {
            *v = (0..4).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    out
}

fn single(m: &M4) -> [[f32; 4]; 4] {
    m.map(|row| row.map(|v| v as f32))
}

/// A camera as the feature wants it. Vectors are rows and a matrix stands
/// to their right, as in the title: translation in the fourth row.
#[derive(Clone, Copy)]
struct View {
    /// Camera space to the world, and back.
    to_world: M4,
    from_world: M4,
    /// Camera space to clip space without jitter, and back.
    to_clip: M4,
    from_clip: M4,
    near: f32,
    far: f32,
    /// Radians.
    fov: f32,
    aspect: f32,
}

impl View {
    /// From the title's camera, if it is one: finite, its axes of length
    /// one and at right angles, and its projection the one the dispatch
    /// names.
    fn of(camera: &Camera, inputs: &Inputs) -> Option<View> {
        View::of_dispatch(camera, inputs.planes, inputs.fov, inputs.depth_inverted)
    }

    /// [`View::of`], from what it reads of the dispatch: its two planes, its
    /// field of view in radians and whether its depth is inverted.
    fn of_dispatch(camera: &Camera, planes: [f32; 2], dispatch_fov: f32, depth_inverted: bool) -> Option<View> {
        let m = camera.matrix;
        let axis = |i: usize| [f64::from(m[i][0]), f64::from(m[i][1]), f64::from(m[i][2])];
        let (right, up, back, at) = (axis(0), axis(1), axis(2), axis(3));
        let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let all = [right, up, back, at];
        if !all.iter().flatten().all(|v| v.is_finite()) {
            return None;
        }
        let unit = |a: [f64; 3]| (dot(a, a) - 1.0).abs() < 0.02;
        let square = |a: [f64; 3], b: [f64; 3]| dot(a, b).abs() < 0.02;
        if !(unit(right) && unit(up) && unit(back) && square(right, up) && square(up, back) && square(back, right)) {
            return None;
        }
        // Whichever way round the record has them (the title swaps the
        // dispatch's two when its depth is inverted).
        let (near, far) = (f64::from(camera.near.min(camera.far)), f64::from(camera.near.max(camera.far)));
        let fov = f64::from(camera.fov_degrees).to_radians();
        let aspect = f64::from(camera.aspect);
        if !(near > 0.0 && far > near && far.is_finite() && fov > 0.01 && fov < 3.1 && aspect > 0.1 && aspect < 10.0) {
            return None;
        }
        // The dispatch's planes and field of view come from this record.
        let (least, most) = (f64::from(planes[0].min(planes[1])), f64::from(planes[0].max(planes[1])));
        let close = |a: f64, b: f64| (a - b).abs() <= 1e-3 * a.abs().max(b.abs());
        if !(close(near, least) && close(far, most) && close(fov, f64::from(dispatch_fov))) {
            return None;
        }
        let to_world = [
            [right[0], right[1], right[2], 0.0],
            [up[0], up[1], up[2], 0.0],
            [back[0], back[1], back[2], 0.0],
            [at[0], at[1], at[2], 1.0],
        ];
        // The inverse of a rotation and a translation.
        let from_world = [
            [right[0], up[0], back[0], 0.0],
            [right[1], up[1], back[1], 0.0],
            [right[2], up[2], back[2], 0.0],
            [-dot(at, right), -dot(at, up), -dot(at, back), 1.0],
        ];
        // The camera looks down its negative third axis; depth runs from 0
        // at the near plane to 1 at the far one, or the other way round.
        let (sx, sy) = (1.0 / ((fov / 2.0).tan() * aspect), 1.0 / (fov / 2.0).tan());
        let (a, b) = if depth_inverted {
            (near / (far - near), near * far / (far - near))
        } else {
            (far / (near - far), near * far / (near - far))
        };
        let to_clip = [[sx, 0.0, 0.0, 0.0], [0.0, sy, 0.0, 0.0], [0.0, 0.0, a, -1.0], [0.0, 0.0, b, 0.0]];
        let from_clip = [[1.0 / sx, 0.0, 0.0, 0.0], [0.0, 1.0 / sy, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0 / b], [0.0, 0.0, -1.0, a / b]];
        Some(View { to_world, from_world, to_clip, from_clip, near: near as f32, far: far as f32, fov: fov as f32, aspect: aspect as f32 })
    }

    /// This camera's clip space to `other`'s.
    fn clip_to_clip_of(&self, other: &View) -> M4 {
        mul(&mul(&mul(&self.from_clip, &self.to_world), &other.from_world), &other.to_clip)
    }

    /// The camera in the world: its right, up and forward axes and its
    /// position.
    fn axes(&self) -> [[f32; 3]; 4] {
        let row = |i: usize, sign: f64| [0, 1, 2].map(|j| (self.to_world[i][j] * sign) as f32);
        [row(0, 1.0), row(1, 1.0), row(2, -1.0), row(3, 1.0)]
    }
}

/// A list of ours and its allocator, our fence's value behind its last
/// run, and that run's marks for the card's time.
struct OwnList {
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    sent: u64,
    zones: crate::cardzones::OwnerLanded,
}

/// What the card's time goes under (`crate::cardzones`) in the list that
/// generates, before the generation; and in a list that shows a picture.
pub(crate) const CARD_KEPT: &str = "layer: frame generation's copies of the title's picture";
const CARD_SHOWN: &str = "layer: frame generation's pictures into the window";
/// The evaluation on its own queue, by picture of the set.
const CARD_MADE: [&str; MOST_GENERATED as usize] = [
    "layer: DLSS frame generation, picture 1 of a set",
    "layer: DLSS frame generation, picture 2 of a set",
    "layer: DLSS frame generation, picture 3 of a set",
    "layer: DLSS frame generation, picture 4 of a set",
    "layer: DLSS frame generation, picture 5 of a set",
];

/// Of lists whose last runs our fence was signalled `sent` behind (0: never
/// run), the places of those that have run by the fence's value `finished`,
/// in the order they ran.
fn ran_in_order(sent: impl Iterator<Item = u64>, finished: u64) -> Vec<usize> {
    let mut ran: Vec<(u64, usize)> = sent
        .enumerate()
        .filter(|&(_, sent)| sent != 0 && sent <= finished)
        .map(|(place, sent)| (sent, place))
        .collect();
    ran.sort_unstable();
    ran.into_iter().map(|(_, place)| place).collect()
}

/// The pictures of ours a frame goes through: the title's own, kept until
/// it is shown, and the generated ones; and our copies of the planes the
/// title lays over its picture, each with the format it is read in.
struct Pictures {
    kept: ID3D12Resource,
    generated: Vec<ID3D12Resource>,
    over: Vec<(ID3D12Resource, DXGI_FORMAT)>,
    made_for: (u32, u32, i32),
    /// Width, height and format of each of the title's planes over it.
    over_for: Vec<(u64, u32, i32)>,
}

/// What a generator's feature is made for: one is made again when any of
/// it changes.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Made {
    generator: Generator,
    /// The pictures' width, height and format.
    picture: (u32, u32, i32),
    render: [u32; 2],
    /// FSR's creation flags ([`crate::fsrfg::flags`]); 0 for DLSS.
    flags: u32,
}

#[cfg(test)]
#[test]
fn mvfg_context_matches_the_motion_grid_for_both_vector_resolutions() {
    let render = [1280, 720];
    let display = [1920, 1080];
    assert_eq!(Generator::Mvfg.input_size(render, render), render);
    assert_eq!(Generator::Mvfg.input_size(render, display), display);
    for generator in [Generator::Dlss, Generator::Fsr, Generator::Ditto] {
        assert_eq!(generator.input_size(render, display), render);
    }
    let copies = [(1280, 720, 0), (1920, 1080, 0)];
    assert!(input_sizes_fit(render, display, copies));
    assert!(!input_sizes_fit(display, display, copies));
    assert!(!input_sizes_fit(render, [1920, 1081], copies));
    assert!(!input_sizes_fit(render, [0, 1080], copies));
}

/// A generator's feature: NGX's, or AMD's context.
struct Feature {
    of: Of,
    made_for: Made,
}

enum Of {
    Ngx(NgxFeature),
    Fsr(crate::fsrfg::Context),
    Mvfg(crate::mvfg::Context),
}

/// NGX's feature and the map it is evaluated with.
struct NgxFeature {
    handle: usize,
    params: usize,
}

impl Drop for NgxFeature {
    fn drop(&mut self) {
        let Some(ngx) = crate::dlss::ngx() else { return };
        let _held = crate::dlss::lock();
        // SAFETY: a handle and a map from the core; every list of ours that
        // evaluated the feature has run ([`Presenting::retire`], or waited
        // for when frame generation goes off: [`switch`]).
        unsafe {
            let result = (ngx.release)(self.handle as *mut c_void);
            if !succeeded(result) {
                tracing::warn!(result = %result_text(result), "DLSS frame generation: the feature could not be released");
            }
            (ngx.destroy)(self.params as *mut Params);
        }
    }
}

/// One of our pictures to show.
#[derive(Clone, Copy, PartialEq)]
enum Shown {
    Generated(usize),
    Kept,
}

/// A late pacer cannot display pictures at deadlines already passed.
/// Keep the newest one due, but never skip the title's own picture.
fn take_due(waiting: &mut VecDeque<(Instant, Shown)>, now: Instant) -> Option<(Shown, u64)> {
    let mut skipped = 0;
    while let Some(&(at, shown)) = waiting.front() {
        if at > now { break; }
        waiting.pop_front();
        if shown == Shown::Kept || waiting.front().is_none_or(|&(next, _)| next > now) {
            return Some((shown, skipped));
        }
        skipped += 1;
    }
    None
}

#[cfg(test)]
#[test]
fn late_pacer_skips_only_superseded_generated_pictures() {
    let t = Instant::now();
    let at = |ms| t + Duration::from_millis(ms);
    let batch = || VecDeque::from([(at(8), Shown::Generated(1)), (at(16), Shown::Generated(2)), (at(24), Shown::Kept)]);
    let mut q = batch();
    assert!(take_due(&mut q, at(7)).is_none());
    for (ms, want) in [(8, Shown::Generated(1)), (16, Shown::Generated(2)), (24, Shown::Kept)] {
        assert!(take_due(&mut q, at(ms)) == Some((want, 0)));
    }
    let mut q = batch();
    assert!(take_due(&mut q, at(17)) == Some((Shown::Generated(2), 1)));
    assert!(take_due(&mut q, at(24)) == Some((Shown::Kept, 0)));
    let mut q = batch();
    assert!(take_due(&mut q, at(40)) == Some((Shown::Kept, 2)));
    assert!(q.is_empty());
}

/// One generated title frame waiting to be shown by [`pacer`] on the present
/// queue. Holding `Arc<Pictures>` keeps its textures alive and prevents
/// [`Presenting::pictures_for`] from reusing the slot until both generation on
/// `GRAPHICS` and all `show()` copies on `present_queue` have finished.
struct PendingFrame {
    pictures: Arc<Pictures>,
    window: ([u32; 2], DXGI_FORMAT),
    /// `gen_fence` value signalled on `queues[GRAPHICS]` behind FG evaluation.
    gen_value: u64,
    /// Every picture of the set has a value of `made_fence` of its own
    /// ([`made_value`]); else all are there with `gen_value`.
    by_picture: bool,
    /// Its evaluation's start was held back (`LARP_FG_WHEN`): what became of it.
    start: Option<Arc<when::Start>>,
    /// With `start`: when its first picture is shown ([`when::Clock::plan`]),
    /// once that is made.
    show_at: Option<Instant>,
    /// Number of generated pictures in `pictures.generated` (1 for 2x, etc.).
    each: u32,
    /// False until `gen_fence >= gen_value` and `Generated(0)` has been shown
    /// (with [`even`]: has its time).
    started: bool,
    /// With [`even`]: when the pacer found it made (with `start`: `show_at`).
    made: Option<Instant>,
    /// Remaining pictures (`Generated(1..each)` then `Kept`) with target times.
    waiting: VecDeque<(Instant, Shown)>,
}

impl PendingFrame {
    /// Whether its first picture is made, by the values `gen_fence` (`whole`)
    /// and `made_fence` (`single`) have reached.
    fn is_made(&self, whole: u64, single: u64) -> bool {
        if self.by_picture {
            fence_reached(single, made_value(self.gen_value, 1))
        } else {
            fence_reached(whole, self.gen_value)
        }
    }

    /// Whether it may be shown at `now`: made, and its time has come if it has
    /// one.
    fn is_due(&self, whole: u64, single: u64, now: Instant) -> bool {
        self.is_made(whole, single) && (self.start.is_none() || self.show_at.is_some_and(|at| at <= now))
    }
}

/// How the evaluation goes on frame generation's own queue
/// ([`Presenting::run_gen`]).
#[derive(Clone, Copy)]
struct Split {
    /// Generated pictures.
    each: u32,
    by_picture: bool,
    /// The start waits, at most this long after the copies.
    latest: Option<Duration>,
}

/// Everything the presenting side has, under one lock: the thread that
/// presents the title's frames and [`pacer`] take turns.
struct Presenting {
    swap_chain: IDXGISwapChain3,
    /// The size and format of the swap chain's buffers.
    window: ([u32; 2], DXGI_FORMAT),
    /// Signalled on `queues[GRAPHICS]` behind each FG generation list.
    gen_fence: ID3D12Fence,
    gen_sent: u64,
    gen_lists: Vec<OwnList>,
    /// Compute lists of the evaluation on frame generation's own queue, by
    /// the `gen_fence` value signalled behind their last run.
    eval_lists: Vec<OwnList>,
    /// Signalled on `queues[GRAPHICS]` behind the copies an evaluation on
    /// the own queue reads (same values as `gen_fence`); that queue waits for it.
    copies_fence: ID3D12Fence,
    /// With `LARP_FG_FIRST`: signalled behind each picture of a set
    /// ([`made_value`]).
    made_fence: ID3D12Fence,
    /// Sets whose pictures were not made one by one in time wait for the
    /// whole set again for a while.
    first: when::Trust,
    /// Pictures shown by `made_fence` since the last line, and those of them
    /// the card had not made yet.
    first_shown: (u32, u32),
    /// With `LARP_FG_WHEN`: what the evaluation's queue waits for, when its
    /// sets are shown, and the last set's start, if it was held back.
    gates: Option<when::Gates>,
    starts: when::Clock,
    held_back: Option<Arc<when::Start>>,
    /// Resources referenced by FG generation lists until `gen_fence` passes.
    gen_retiring: Vec<(u64, Box<dyn std::any::Any + Send>)>,
    /// Signalled on `present_queue` (or `GRAPHICS` fallback) behind each `show()`.
    present_fence: ID3D12Fence,
    present_sent: u64,
    present_lists: Vec<OwnList>,
    /// Resources referenced by `show()` lists until `present_fence` passes.
    present_retiring: Vec<(u64, Box<dyn std::any::Any + Send>)>,
    /// Ring pool of `Pictures` slots. A slot is idle and reusable iff
    /// `Arc::strong_count == 1` after reclaiming completed fence entries.
    pictures_pool: Vec<Arc<Pictures>>,
    feature: Option<Arc<Feature>>,
    /// What a feature that could not be made was asked for: not asked again.
    refused: Option<Made>,
    /// Generated title frames awaiting presentation on `present_queue`.
    frames: VecDeque<PendingFrame>,
    /// The title's last CPU present instant (used for FSR `frame_ms`).
    last: Option<Instant>,
    /// Smoothed GPU-to-GPU title frame completion interval measured when
    /// `gen_fence` finishes each frame.
    gpu_interval: Duration,
    last_gpu_ready: Option<Instant>,
    /// The last frame's camera, if the frame before this one was generated to.
    earlier: Option<View>,
    /// The next evaluation starts anew: the frame before it was not given
    /// to the feature.
    anew: bool,
    /// The time between the title's last two presents (for FSR `frame_ms`).
    step: Duration,
    /// The usual step between the title's frames given to the generator ([`history_gap`]).
    usual: Option<Duration>,
    failures: u32,
    /// Every picture [`Self::show_pictures`] presents, for the evenness line ([`ShownMeter`]).
    meter: ShownMeter,
    /// With `LARP_FG_EVEN`: when the sets are shown ([`even`]).
    even: Option<even::Clock>,
    /// With `LARP_FG_VECTORS`: the pass over the title's motion vectors.
    vectors: Option<vectors::Pass>,
}

// SAFETY: host objects that are free-threaded (a swap chain, fences, lists
// used by whoever holds the lock) and plain values.
unsafe impl Send for Presenting {}
// SAFETY: two integers that name NGX objects, used under `crate::dlss::lock`.
unsafe impl Send for NgxFeature {}
// SAFETY: as above.
unsafe impl Sync for NgxFeature {}

static PRESENTING: Mutex<Option<Presenting>> = Mutex::new(None);

/// Told when [`Presenting::frames`] gains or drains a frame.
static WAITING: Condvar = Condvar::new();

impl Presenting {
    fn new(host: &Host, swap_chain: &IDXGISwapChain3, window: ([u32; 2], DXGI_FORMAT)) -> Option<Presenting> {
        // SAFETY: plain object creation.
        let gen_fence = unsafe { host.device.CreateFence::<ID3D12Fence>(0, D3D12_FENCE_FLAG_NONE) }.ok()?;
        // SAFETY: plain object creation.
        let present_fence = unsafe { host.device.CreateFence::<ID3D12Fence>(0, D3D12_FENCE_FLAG_NONE) }.ok()?;
        // SAFETY: plain object creation.
        let copies_fence = unsafe { host.device.CreateFence::<ID3D12Fence>(0, D3D12_FENCE_FLAG_NONE) }.ok()?;
        // SAFETY: plain object creation.
        let made_fence = unsafe { host.device.CreateFence::<ID3D12Fence>(0, D3D12_FENCE_FLAG_NONE) }.ok()?;
        Some(Presenting {
            swap_chain: swap_chain.clone(),
            window,
            gen_fence,
            gen_sent: 0,
            gen_lists: Vec::new(),
            eval_lists: Vec::new(),
            copies_fence,
            made_fence,
            first: when::Trust::default(),
            first_shown: (0, 0),
            gates: if host.has_fg_queue() { when::Gates::wanted(&host.device) } else { None },
            starts: when::Clock::new(when::asked().1),
            held_back: None,
            gen_retiring: Vec::new(),
            present_fence,
            present_sent: 0,
            present_lists: Vec::new(),
            present_retiring: Vec::new(),
            pictures_pool: Vec::new(),
            feature: None,
            refused: None,
            frames: VecDeque::new(),
            last: None,
            gpu_interval: Duration::from_micros(33_333),
            last_gpu_ready: None,
            earlier: None,
            anew: true,
            step: Duration::from_micros(33_333),
            usual: None,
            failures: 0,
            meter: ShownMeter::new(),
            even: even::asked().then(even::Clock::default),
            vectors: vectors::Pass::wanted(&host.device),
        })
    }

    /// With the card's time summed (`crate::cardzones::times`): every list
    /// of ours that has run lands its marks, in the order the lists ran.
    /// (A list landed already lands nothing.)
    fn land(&mut self) {
        if !crate::cardzones::times() {
            return;
        }
        // SAFETY: our fences.
        let gen_finished = unsafe { self.gen_fence.GetCompletedValue() };
        for place in ran_in_order(self.gen_lists.iter().map(|l| l.sent), gen_finished) {
            self.gen_lists[place].zones.landed();
        }
        for place in ran_in_order(self.eval_lists.iter().map(|l| l.sent), gen_finished) {
            self.eval_lists[place].zones.landed();
        }
        // SAFETY: our fences.
        let pres_finished = unsafe { self.present_fence.GetCompletedValue() };
        for place in ran_in_order(self.present_lists.iter().map(|l| l.sent), pres_finished) {
            self.present_lists[place].zones.landed();
        }
    }

    /// Drops retired objects whose GPU fences have already completed.
    fn reclaim(&mut self) {
        // SAFETY: reading fence completion values.
        let gen_done = unsafe { self.gen_fence.GetCompletedValue() };
        self.gen_retiring.retain(|(value, _)| *value > gen_done);
        // SAFETY: reading fence completion value.
        let pres_done = unsafe { self.present_fence.GetCompletedValue() };
        self.present_retiring.retain(|(value, _)| *value > pres_done);
    }

    /// Acquires a recycled or newly created DIRECT command list from `lists`
    /// whose last submission is `<= finished`.
    fn acquire_list(host: &Host, lists: &mut Vec<OwnList>, finished: u64) -> Option<usize> {
        Self::acquire_typed(host, lists, finished, D3D12_COMMAND_LIST_TYPE_DIRECT)
    }

    /// [`Self::acquire_list`] for lists of type `kind`.
    fn acquire_typed(
        host: &Host,
        lists: &mut Vec<OwnList>,
        finished: u64,
        kind: D3D12_COMMAND_LIST_TYPE,
    ) -> Option<usize> {
        Self::acquire_several(host, lists, finished, kind, 1)?.first().copied()
    }

    /// `count` lists as [`Self::acquire_typed`] gives one.
    fn acquire_several(
        host: &Host,
        lists: &mut Vec<OwnList>,
        finished: u64,
        kind: D3D12_COMMAND_LIST_TYPE,
        count: usize,
    ) -> Option<Vec<usize>> {
        let mut found: Vec<usize> =
            lists.iter().enumerate().filter(|(_, l)| l.sent <= finished).map(|(i, _)| i).take(count).collect();
        while found.len() < count {
            found.push(Self::make_list(host, lists, kind)?);
        }
        Some(found)
    }

    fn make_list(host: &Host, lists: &mut Vec<OwnList>, kind: D3D12_COMMAND_LIST_TYPE) -> Option<usize> {
        // SAFETY: plain object creation.
        let made = unsafe {
            (|| -> windows::core::Result<OwnList> {
                let allocator: ID3D12CommandAllocator = host.device.CreateCommandAllocator(kind)?;
                let list: ID3D12GraphicsCommandList = host.device.CreateCommandList(0, kind, &allocator, None)?;
                list.Close()?;
                Ok(OwnList {
                    allocator,
                    list,
                    sent: 0,
                    zones: Default::default(),
                })
            })()
        };
        match made {
            Ok(list) => {
                lists.push(list);
                Some(lists.len() - 1)
            }
            Err(e) => {
                tracing::warn!(error = %e, "frame generation: no host list");
                None
            }
        }
    }

    /// Records with `record` into a recycled generation list, runs it on
    /// `queues[GRAPHICS]`, and signals `gen_fence`.
    ///
    /// `split` (DLSS-G with a queue of its own, `Host::run_on_fg_queue`):
    /// `record` is called for [`Phase::Copies`] into the graphics list,
    /// which signals `copies_fence` instead, then for [`Phase::Evaluation`] into a
    /// compute list run on the own queue behind `copies_fence`, which signals
    /// `gen_fence`. The graphics queue never waits for the evaluation, so it
    /// goes on to the title's next frame while the card generates; whatever
    /// shows the pictures waits for `gen_fence` as before.
    ///
    /// With `split.by_picture` the evaluation is one such list for each
    /// picture, each of which signals `made_fence` too. With `split.latest`
    /// the first waits for one of [`Self::gates`] as well, at most that long
    /// after the copies; `held_back` then says when it began.
    fn run_gen(
        &mut self,
        host: &Host,
        name: &'static str,
        split: Option<Split>,
        mut record: impl FnMut(Phase, &ID3D12GraphicsCommandList, Option<&crate::cardzones::OwnerLanded>),
    ) -> bool {
        // SAFETY: our fence.
        let finished = unsafe { self.gen_fence.GetCompletedValue() };
        if finished == u64::MAX {
            return false;
        }
        self.gen_retiring.retain(|(value, _)| *value > finished);
        // (Behind the fence's reading: the list taken below has landed.)
        self.land();
        let Some(index) = Self::acquire_list(host, &mut self.gen_lists, finished) else {
            return false;
        };
        let evaluations = split.map_or(0, |s| if s.by_picture { s.each } else { 1 });
        let kind = D3D12_COMMAND_LIST_TYPE_COMPUTE;
        let Some(evals) = Self::acquire_several(host, &mut self.eval_lists, finished, kind, evaluations as usize) else {
            return false;
        };
        let value = self.gen_sent + 1;
        self.held_back = None;
        if self.gates.is_some() {
            // (Behind the last set's copies, ahead of this one's.)
            when::open_on(|fence, value| host.signal_graphics(fence, value));
        }
        let own = &mut self.gen_lists[index];
        // SAFETY: the list's last run has finished; `record` records into
        // an open list; the list is closed before it runs.
        let ran = unsafe {
            (|| -> windows::core::Result<()> {
                own.allocator.Reset()?;
                own.list.Reset(&own.allocator, None)?;
                own.zones.begin(&own.list, name);
                record(if split.is_some() { Phase::Copies } else { Phase::Both }, &own.list, Some(&own.zones));
                own.zones.close(host, &own.list, crate::queues::GRAPHICS);
                own.list.Close()?;
                host.run_own(&own.list, if split.is_some() { &self.copies_fence } else { &self.gen_fence }, value)
            })()
        };
        if let Err(e) = ran {
            own.zones.not_sent();
            tracing::warn!(error = %e, "frame generation: a generation list did not run");
            return false;
        }
        own.sent = value;
        let Some(split) = split else {
            self.gen_sent = value;
            return true;
        };
        let gate = split.latest.zip(self.gates.as_ref()).map(|(latest, gates)| (latest, gates.of(value).clone()));
        if let Some((latest, gate)) = &gate {
            let made = if split.by_picture {
                (self.made_fence.clone(), made_value(value, 1))
            } else {
                (self.gen_fence.clone(), value)
            };
            self.held_back = Some(when::arm(when::Job {
                value,
                copies: self.copies_fence.clone(),
                gate: gate.clone(),
                made,
                when: when::asked().0,
                latest: *latest,
            }));
        }
        for (k, at) in (1..).zip(evals) {
            let eval = &mut self.eval_lists[at];
            let (first, last) = if split.by_picture { (k, k) } else { (1, split.each) };
            // SAFETY: as above, for a compute list of ours whose last run
            // finished by `gen_fence`.
            let ran = unsafe {
                (|| -> windows::core::Result<()> {
                    eval.allocator.Reset()?;
                    eval.list.Reset(&eval.allocator, None)?;
                    eval.zones.begin(&eval.list, CARD_MADE[first as usize - 1]);
                    record(Phase::Evaluation { first, last }, &eval.list, Some(&eval.zones));
                    eval.zones.close(host, &eval.list, crate::cardzones::FG);
                    eval.list.Close()?;
                    // (The lists behind the first run behind it, in one queue.)
                    let waits = [Some((&self.copies_fence, value)), gate.as_ref().map(|(_, gate)| (gate, value))];
                    let waits: Vec<_> = waits.into_iter().flatten().filter(|_| first == 1).collect();
                    let made = split.by_picture.then(|| (&self.made_fence, made_value(value, first)));
                    let whole = (last == split.each).then_some((&self.gen_fence, value));
                    let signals: Vec<_> = made.into_iter().chain(whole).collect();
                    host.run_on_fg_queue(&eval.list, &waits, &signals)
                })()
            };
            if let Err(e) = ran {
                // The copies ran and left the pictures in the evaluation's
                // states: the caller gives the generator up (a list of ours
                // did not run) and lets the pictures go. The copies, and with
                // a list for each picture earlier ones, may still run: the
                // own queue signals behind them as if the set were made, so
                // what they use is kept until then ([`Self::retire_gen`]) and
                // whoever waits for the set goes on.
                eval.zones.not_sent();
                let made = split.by_picture.then(|| (&self.made_fence, made_value(value, split.each)));
                let signals: Vec<_> = made.into_iter().chain([(&self.gen_fence, value)]).collect();
                if host.end_fg_set((&self.copies_fence, value), &signals).is_ok() {
                    self.gen_sent = value;
                }
                self.held_back = None;
                FG_QUEUE_BROKEN.store(true, Relaxed);
                tracing::error!(error = %e, "frame generation: the evaluation on its own queue did not run; the graphics queue evaluates from here on");
                return false;
            }
            eval.sent = value;
        }
        self.gen_sent = value;
        true
    }

    /// Records with `record` into a recycled present list, runs it on
    /// `present_queue` (behind `wait` on the card), and signals
    /// `present_fence`.
    fn run_show(
        &mut self,
        host: &Host,
        name: &'static str,
        wait: (ID3D12Fence, u64),
        record: impl FnOnce(&ID3D12GraphicsCommandList, &crate::cardzones::OwnerLanded),
    ) -> bool {
        // SAFETY: our fence.
        let finished = unsafe { self.present_fence.GetCompletedValue() };
        if finished == u64::MAX {
            return false;
        }
        self.present_retiring.retain(|(value, _)| *value > finished);
        self.land();
        let Some(index) = Self::acquire_list(host, &mut self.present_lists, finished) else {
            return false;
        };
        let own = &mut self.present_lists[index];
        // SAFETY: the list's last run has finished; `record` records into
        // an open list; the list is closed before it runs.
        let ran = unsafe {
            (|| -> windows::core::Result<()> {
                own.allocator.Reset()?;
                own.list.Reset(&own.allocator, None)?;
                own.zones.begin(&own.list, name);
                record(&own.list, &own.zones);
                let queue = if host.has_present_queue() { crate::cardzones::PRESENT } else { crate::queues::GRAPHICS };
                own.zones.close(host, &own.list, queue);
                own.list.Close()?;
                host.run_on_present_queue(&own.list, Some((&wait.0, wait.1)), &self.present_fence, self.present_sent + 1)
            })()
        };
        match ran {
            Ok(()) => {
                self.present_sent += 1;
                own.sent = self.present_sent;
                true
            }
            Err(e) => {
                own.zones.not_sent();
                tracing::warn!(error = %e, "frame generation: a present list did not run");
                false
            }
        }
    }

    /// Keeps `thing` alive until the last generation list finishes on `GRAPHICS`.
    fn retire_gen(&mut self, thing: Box<dyn std::any::Any + Send>) {
        self.gen_retiring.push((self.gen_sent, thing));
    }

    /// Keeps `thing` alive until the last present list finishes on `present_queue`.
    fn retire_present(&mut self, thing: Box<dyn std::any::Any + Send>) {
        self.present_retiring.push((self.present_sent, thing));
    }

    /// Shows one picture from `pictures`: copies/composites into the swap
    /// chain's current back buffer on `present_queue`, then calls `Present`.
    /// `(gen_value, by_picture)` as in [`PendingFrame`]: what it is shown behind.
    fn show_pictures(
        &mut self,
        host: &Host,
        pictures: &Arc<Pictures>,
        window: ([u32; 2], DXGI_FORMAT),
        shown: Shown,
        (gen_value, by_picture): (u64, bool),
    ) {
        let wait = match shown {
            Shown::Generated(i) if by_picture => {
                let value = made_value(gen_value, i as u32 + 1);
                // SAFETY: our fence.
                let made = fence_reached(unsafe { self.made_fence.GetCompletedValue() }, value);
                self.first_shown.0 += 1;
                self.first_shown.1 += u32::from(!made);
                self.first.seen(!made);
                (self.made_fence.clone(), value)
            }
            _ => (self.gen_fence.clone(), gen_value),
        };
        let source = match shown {
            Shown::Kept => &pictures.kept,
            Shown::Generated(i) => &pictures.generated[i],
        };
        // SAFETY: our swap chain.
        let back = unsafe {
            let index = self.swap_chain.GetCurrentBackBufferIndex();
            self.swap_chain.GetBuffer::<ID3D12Resource>(index)
        };
        let Ok(back) = back else { return };
        let (size, format) = window;
        // Copied where it has the window's size, drawn stretched where not.
        let whole = [pictures.made_for.0, pictures.made_for.1] == size
            && !crate::planes::exposure_active()
            && crate::planes::aspect_viewport(size).is_none();
        // The layer's panel over the picture, if one shows: its buffer.
        let mut panel = None;
        // The picture and the one plane over it in one draw (`LARP_FG_ONE_PASS`).
        let one_pass = whole && pictures.over.len() == 1 && pictures.made_for.2 == format.0 && crate::planes::one_pass();
        let ran = self.run_show(host, CARD_SHOWN, wait, |list, _| {
            let mut state = D3D12_RESOURCE_STATE_PRESENT;
            let to = |state: &mut D3D12_RESOURCE_STATES, next: D3D12_RESOURCE_STATES| {
                if *state != next {
                    // SAFETY: an open list of ours and the swap chain's
                    // current buffer, in the state the list left it in.
                    unsafe { list.ResourceBarrier(&[transition(&back, *state, next)]) };
                    *state = next;
                }
            };
            // SAFETY: an open list of ours, the swap chain's current buffer
            // and textures of ours in their states of rest.
            unsafe {
                let mut done = false;
                if one_pass {
                    let (plane, viewed) = &pictures.over[0];
                    to(&mut state, D3D12_RESOURCE_STATE_RENDER_TARGET);
                    list.ResourceBarrier(&[transition(source, PICTURE_REST, PICTURE_DRAWN)]);
                    done = crate::planes::record_whole(host, list, &back, size, format, source, plane, *viewed);
                    list.ResourceBarrier(&[transition(source, PICTURE_DRAWN, PICTURE_REST)]);
                }
                if whole && !done {
                    to(&mut state, D3D12_RESOURCE_STATE_COPY_DEST);
                    list.CopyResource(&back, source);
                }
                if !done && (!whole || !pictures.over.is_empty()) {
                    to(&mut state, D3D12_RESOURCE_STATE_RENDER_TARGET);
                    if !whole {
                        // The rest holds no pixel read ([`PICTURE_REST`]).
                        list.ResourceBarrier(&[transition(source, PICTURE_REST, PICTURE_DRAWN)]);
                        crate::planes::record(host, list, &back, size, format, source, DXGI_FORMAT(pictures.made_for.2), false);
                        list.ResourceBarrier(&[transition(source, PICTURE_DRAWN, PICTURE_REST)]);
                    }
                    for (plane, viewed) in &pictures.over {
                        crate::planes::record(host, list, &back, size, format, plane, *viewed, true);
                    }
                }
                if crate::overlay::shown() {
                    to(&mut state, D3D12_RESOURCE_STATE_COPY_DEST);
                    panel = crate::overlay::record(host, list, &back, format, size[0], size[1]);
                }
                to(&mut state, D3D12_RESOURCE_STATE_PRESENT);
            }
        });
        if ran {
            // Keep `pictures` (and any overlay upload buffer) alive until `present_queue` finishes reading them.
            self.retire_present(Box::new((pictures.clone(), panel)));
            self.present();
            if self.meter.shown(shown, Instant::now()) {
                if let Some(clock) = &mut self.even
                    && let Some(line) = clock.line(self.pictures_pool.len())
                {
                    tracing::info!("{line}");
                }
                if let Some(line) = self.starts.line() {
                    tracing::info!("{line}");
                }
                let (by_picture, waited) = std::mem::take(&mut self.first_shown);
                if by_picture != 0 {
                    tracing::info!(
                        "frame generation, first picture once made (LARP_FG_FIRST): {by_picture} generated pictures shown by \
                         their own signal, {waited} of them before the card had made them"
                    );
                }
            }
        }
    }

    /// Of the waiting sets, tells those whose first picture that can be shown
    /// is made and that were not told of, in order: when one whose start was
    /// held back is shown, and with [`even`] its clock. False: the device is
    /// gone.
    fn tell_made(&mut self) -> bool {
        // SAFETY: our fences.
        let (whole, single) = unsafe { (self.gen_fence.GetCompletedValue(), self.made_fence.GetCompletedValue()) };
        if whole == u64::MAX || single == u64::MAX {
            return false;
        }
        for frame in &mut self.frames {
            if !frame.is_made(whole, single) {
                break;
            }
            if frame.show_at.is_none() && let Some(start) = &frame.start {
                frame.show_at = Some(self.starts.plan(start, Instant::now()));
            }
            if frame.made.is_none() && let Some(clock) = &mut self.even {
                let at = frame.show_at.unwrap_or_else(Instant::now);
                frame.made = Some(at);
                clock.made(at);
            }
        }
        true
    }

    fn present(&self) {
        let _zone = larp_tracy::zone!("frame generation: swap chain Present");
        // The frame cap (`crate::framecap`): each picture is a present here.
        crate::framecap::pace(false, false);
        // SAFETY: our swap chain, whose current buffer a list on the queue writes.
        crate::host::presented(unsafe { self.swap_chain.Present(0, crate::host::present_flags()) });
        PRESENTED.fetch_add(1, Relaxed);
    }

    /// Finishes a pending frame immediately: drops any remaining generated
    /// pictures and presents its title picture (`Kept`).
    fn finish_frame(&mut self, host: &Host, frame: PendingFrame) {
        let skipped = if frame.started {
            frame.waiting.iter().filter(|(_, s)| matches!(s, Shown::Generated(_))).count() as u64
        } else {
            u64::from(frame.each)
        };
        if skipped != 0 {
            DROPPED.fetch_add(skipped, Relaxed);
            self.meter.skipped += skipped;
        }
        let needs_kept = !frame.started || frame.waiting.iter().any(|(_, s)| *s == Shown::Kept);
        if needs_kept {
            LATE.fetch_add(1, Relaxed);
            self.show_pictures(host, &frame.pictures, frame.window, Shown::Kept, (frame.gen_value, false));
        }
    }

    /// Drains every pending frame in order (used when switching off FG or
    /// falling back to a plain present).
    fn flush_all(&mut self, host: &Host) {
        let frames = std::mem::take(&mut self.frames);
        for frame in frames {
            self.finish_frame(host, frame);
        }
        if let Some(clock) = &mut self.even {
            clock.restart();
        }
        WAITING.notify_all();
    }

    /// Waits until both `gen_fence` and `present_fence` have finished all
    /// submitted lists (bounded to 2 s). Returns `true` only when both fences
    /// actually reached their sent values (`false` on timeout or `u64::MAX`
    /// device removal).
    fn wait(&self) -> bool {
        if self.gates.is_some() && let Some(host) = crate::host::host_if_initialized() {
            // (An evaluation held back starts now; its thread lets it start
            // at its latest in any case.)
            when::open_on(|fence, value| host.signal_graphics(fence, value));
        }
        let until = Instant::now() + Duration::from_secs(2);
        loop {
            // SAFETY: our fences.
            let gen_done = unsafe { self.gen_fence.GetCompletedValue() };
            let pres_done = unsafe { self.present_fence.GetCompletedValue() };
            if gen_done == u64::MAX || pres_done == u64::MAX {
                return false;
            }
            if fence_reached(gen_done, self.gen_sent) && fence_reached(pres_done, self.present_sent) {
                return true;
            }
            if Instant::now() >= until {
                return false;
            }
            std::thread::sleep(Duration::from_micros(200));
        }
    }

    /// True if either FG fence reports D3D12 device removal (`u64::MAX`).
    fn device_removed(&self) -> bool {
        // SAFETY: reading fence completion values.
        unsafe { self.gen_fence.GetCompletedValue() == u64::MAX || self.present_fence.GetCompletedValue() == u64::MAX }
    }

    /// Returns an idle `Pictures` slot matching `(size, format, count, over)`
    /// from the ring pool, or allocates a new slot if all existing ones are
    /// still in flight on `GRAPHICS`, in `frames`, or on `present_queue`.
    ///
    /// Concurrency invariant: every `Arc<Pictures>` clone (`pictures_pool`,
    /// `frames`, `gen_retiring`, `present_retiring`, and local clones inside
    /// `present()` / `pacer()`) is created, held, and dropped strictly while
    /// holding the `PRESENTING` mutex (no clone crosses a lock release), so
    /// `Arc::strong_count(p) == 1` cannot change outside `PRESENTING`.
    fn pictures_for(&mut self, size: [u32; 2], format: DXGI_FORMAT, count: usize, over: &[Over]) -> Option<Arc<Pictures>> {
        self.reclaim();
        let key = (size[0], size[1], format.0);
        let (over_descs, over_for): (Vec<_>, Vec<_>) = over.iter().map(|plane| describe(&plane.0.texture)).unzip();
        self.pictures_pool.retain(|p| {
            Arc::strong_count(p) > 1
                || (p.made_for == key && p.generated.len() == count && p.over_for == over_for)
        });
        if let Some(p) = self.pictures_pool.iter().find(|p| {
            Arc::strong_count(p) == 1
                && p.made_for == key
                && p.generated.len() == count
                && p.over_for == over_for
        }) {
            return Some(p.clone());
        }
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
        let kept = texture(&desc, PICTURE_REST)?;
        let generated = (0..count).map(|_| texture(&desc, PICTURE_REST)).collect::<Option<Vec<_>>>()?;
        // As the title's, less what only its own use needs: a copy is
        // written by copies and read by the draw.
        let over = over_descs
            .into_iter()
            .zip(over)
            .map(|(mut desc, plane)| {
                desc.Alignment = 0;
                desc.Flags = D3D12_RESOURCE_FLAG_NONE;
                Some((texture(&desc, OVER_REST)?, plane.1))
            })
            .collect::<Option<Vec<_>>>()?;
        let made = Arc::new(Pictures { kept, generated, over, made_for: key, over_for });
        self.pictures_pool.push(made.clone());
        Some(made)
    }
}

/// Makes the feature `made` names (NGX's on `list`).
fn make_feature(list: &ID3D12GraphicsCommandList, made: Made) -> Option<Feature> {
    let _zone = larp_tracy::zone!("frame generation: make the feature");
    let (picture, render) = (made.picture, made.render);
    // (What the feature takes of the card is in no pool of the account:
    // the system's figures around its making say it.)
    let memory = |when| {
        if let Some(host) = crate::host::host() {
            host.log_video_memory(when);
        }
    };
    memory("right before the frame generation feature is made");
    let of = match made.generator {
        Generator::Dlss => make_ngx(list, picture, render, false).map(Of::Ngx),
        generator @ (Generator::Fsr | Generator::Ditto) => match crate::fsrfg::Context::make(
            generator.library(),
            [picture.0, picture.1],
            DXGI_FORMAT(picture.2),
            render,
            made.flags,
        ) {
            Ok(context) => Some(Of::Fsr(context)),
            Err(why) => {
                tracing::error!(
                    picture = format_args!("{}x{} format {}", picture.0, picture.1, picture.2),
                    render = format_args!("{}x{}", render[0], render[1]),
                    flags = format_args!("{:#x}", made.flags),
                    "{} frame generation: {why}; the title's frames are presented as they are",
                    generator.name()
                );
                None
            }
        },
        Generator::Mvfg => match crate::mvfg::Context::make([picture.0, picture.1], DXGI_FORMAT(picture.2), render) {
            Ok(context) => Some(Of::Mvfg(context)),
            Err(why) => {
                tracing::error!(
                    picture = format_args!("{}x{} format {}", picture.0, picture.1, picture.2),
                    render = format_args!("{}x{}", render[0], render[1]),
                    "MVFG frame generation: {why}; the title's frames are presented as they are"
                );
                None
            }
        },
    };
    memory("right after the frame generation feature is made");
    let of = of?;
    FEATURES[made.generator.index()].fetch_add(1, Relaxed);
    match &of {
        Of::Ngx(_) => tracing::info!(
            picture = format_args!("{}x{} format {}", picture.0, picture.1, picture.2),
            render = format_args!("{}x{}", render[0], render[1]),
            generated_each = generated_each(),
            "DLSS frame generation: feature made"
        ),
        Of::Fsr(context) => {
            if made.generator == Generator::Fsr {
                *held(&FSR_RUNS) = Some(context.provider.clone());
            }
            tracing::info!(
                picture = format_args!("{}x{} format {}", picture.0, picture.1, picture.2),
                render = format_args!("{}x{}", render[0], render[1]),
                flags = format_args!("{:#x}", made.flags),
                version = %context.provider,
                card_memory_mb = context.memory / (1 << 20),
                "{} frame generation: context made",
                made.generator.name()
            );
        }
        // MVFG can allocate depth on its first generation. Report its memory after recording.
        Of::Mvfg(_) => {}
    }
    Some(Feature { of, made_for: made })
}

/// Makes NGX's feature on `list` for pictures of `picture` and inputs of
/// `render`.
fn make_ngx(
    list: &ID3D12GraphicsCommandList,
    picture: (u32, u32, i32),
    render: [u32; 2],
    warming: bool,
) -> Option<NgxFeature> {
    let init_start = Instant::now();
    // (DLSS generates only once NGX has settled ([`ngx_settled`]), so this
    // is not expected to wait; "still being readied" is never taken for
    // "not there".)
    let ngx = crate::dlss::ngx_for(crate::dlss::Waiter::FrameGenerationFeature)?;
    let lock_start = Instant::now();
    let _held = crate::dlss::lock();
    let lock_wait = lock_start.elapsed();
    let mut params = std::ptr::null_mut();
    // SAFETY: the export; it writes the map's pointer.
    let result = unsafe { (ngx.allocate)(&mut params) };
    if !succeeded(result) || params.is_null() {
        tracing::error!(result = %result_text(result), "DLSS frame generation: no parameter map");
        return None;
    }
    let map = Map { params, layout: ngx.layout };
    map.set_u32(c"CreationNodeMask", 1);
    map.set_u32(c"VisibilityNodeMask", 1);
    map.set_u32(c"Width", picture.0);
    map.set_u32(c"Height", picture.1);
    map.set_u32(c"DLSSG.BackbufferFormat", picture.2 as u32);
    map.set_u32(c"DLSSG.InternalWidth", render[0]);
    map.set_u32(c"DLSSG.InternalHeight", render[1]);
    map.set_u32(c"DLSSG.DynamicResolution", 0);
    map.set_i32(c"FreeMemOnReleaseFeature", 1);
    crate::mfg::try_unlock_loaded_providers();
    let mut handle = std::ptr::null_mut();
    // SAFETY: an open list of ours, a map of the core's and its out pointer.
    let create_start = Instant::now();
    let result = unsafe { (ngx.create)(list.as_raw(), NGX_FEATURE_FRAME_GENERATION, params, &mut handle) };
    let created = create_start.elapsed();
    tracing::info!(
        frame = crate::frame::current(),
        feature = "frame_generation",
        init_us = init_start.elapsed().as_micros() as u64,
        ngx_create_us = created.as_micros() as u64,
        ngx_lock_wait_us = lock_wait.as_micros() as u64,
        success = succeeded(result) && !handle.is_null(),
        "DLSS initialization timing"
    );
    crate::mfg::try_unlock_loaded_providers();
    if !succeeded(result) || handle.is_null() {
        // SAFETY: a map from `allocate`.
        unsafe { (ngx.destroy)(params) };
        tracing::error!(
            result = %result_text(result),
            picture = format_args!("{}x{} format {}", picture.0, picture.1, picture.2),
            render = format_args!("{}x{}", render[0], render[1]),
            "DLSS frame generation: the feature could not be made; the title's frames are presented as they are"
        );
        if !warming && refused_at_any_size(result) {
            give_up(
                Generator::Dlss,
                format_args!("NGX would not make the feature ({})", result_text(result)),
                || {
                    to_try(
                        Generator::Dlss,
                        crate::dlss::model_folder().is_some(),
                        dlssg_version,
                    )
                },
            );
        }
        return None;
    }
    Some(NgxFeature { handle: handle as usize, params: params as usize })
}

/// Whether NGX's `result` for making the frame generation feature says this
/// system cannot run it at any size or format (`FeatureNotSupported`,
/// `FeatureNotFound`): then it is given up for the run, where other refusals
/// are kept for the pictures they were for, as other ones may be made.
fn refused_at_any_size(result: u32) -> bool {
    matches!(result, 0xBAD0_0001 | 0xBAD0_0004)
}

/// What one of NGX's evaluations is told, besides its index.
struct Evaluation<'a> {
    feature: &'a NgxFeature,
    pictures: &'a Pictures,
    inputs: &'a Inputs,
    view: &'a View,
    clip_to_earlier: [[f32; 4]; 4],
    earlier_to_clip: [[f32; 4]; 4],
    reset: bool,
    count: u32,
    /// The colour without the interface (`crate::hudless`), read as
    /// `DLSSG.HUDLess`; none: the input stays empty.
    hudless: Option<&'a ID3D12Resource>,
}

/// DLSS-G's `DLSSG.JitterOffsetX/Y` for the upscaler's jitter `jitter` (render
/// pixels): the same, in pixels. Given before in clip space (twice it over the
/// render size, y turned), about a thousandth of that, DLSS-G took the jittered
/// frames as unjittered, and thin, bright edges (road markings, cloud edges)
/// shimmered in generated frames. dlssg-to-fsr3 hands the value on to
/// FidelityFX's `jitterOffset`, which is in pixels; Streamline's constants carry
/// it in pixels too (`ForStreamline::constants`).
fn dlssg_jitter(jitter: [f32; 2]) -> [f32; 2] {
    jitter
}

#[cfg(test)]
#[test]
fn dlssg_jitter_is_in_render_pixels() {
    // A half-pixel jitter at a 2000x832 render stays half a pixel, not 0.0005.
    assert_eq!(dlssg_jitter([0.5, -0.25]), [0.5, -0.25]);
}

/// Evaluates NGX's generated frame `index` (from 1) on `list`; the result
/// code.
fn evaluate(list: &ID3D12GraphicsCommandList, e: &Evaluation, index: u32) -> u32 {
    // (As in [`make_ngx`]: one read where NGX has settled, as it has.)
    let Some(ngx) = crate::dlss::ngx_for(crate::dlss::Waiter::FrameGenerationEvaluation) else { return 0xBAD0_0000 };
    let map = Map { params: e.feature.params as *mut Params, layout: ngx.layout };
    let (inputs, view) = (e.inputs, e.view);
    let to_clip = single(&view.to_clip);
    let from_clip = single(&view.from_clip);
    let identity = single(&[[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]]);
    let [right, up, forward, at] = view.axes();
    let scale = |v: f32| if v == 0.0 { 1.0 } else { v };
    let _held = crate::dlss::lock();
    map.set_resource(c"DLSSG.Backbuffer", e.pictures.kept.as_raw());
    map.set_resource(c"DLSSG.MVecs", inputs.copies.vectors.as_raw());
    map.set_resource(c"DLSSG.Depth", inputs.copies.depth.as_raw());
    map.set_resource(
        c"DLSSG.HUDLess",
        e.hudless.map_or(std::ptr::null_mut(), |t| t.as_raw() as *mut c_void),
    );
    map.set_resource(c"DLSSG.UI", std::ptr::null_mut());
    map.set_resource(c"DLSSG.UIAlpha", std::ptr::null_mut());
    map.set_resource(c"DLSSG.BidirectionalDistortionField", std::ptr::null_mut());
    map.set_resource(c"DLSSG.OutputInterpolated", e.pictures.generated[index as usize - 1].as_raw());
    map.set_resource(c"DLSSG.OutputReal", std::ptr::null_mut());
    map.set_resource(c"DLSSG.OutputDisableInterpolation", std::ptr::null_mut());
    map.set_u32(c"DLSSG.MultiFrameCount", e.count);
    map.set_u32(c"DLSSG.MultiFrameIndex", index);
    map.set_pointer(c"DLSSG.CameraViewToClip", to_clip.as_ptr().cast());
    map.set_pointer(c"DLSSG.ClipToCameraView", from_clip.as_ptr().cast());
    map.set_pointer(c"DLSSG.ClipToLensClip", identity.as_ptr().cast());
    map.set_pointer(c"DLSSG.ClipToPrevClip", e.clip_to_earlier.as_ptr().cast());
    map.set_pointer(c"DLSSG.PrevClipToClip", e.earlier_to_clip.as_ptr().cast());
    // The jitter as the upscaler is given it, in render pixels: NGX's DLSS-G reads
    // `DLSSG.JitterOffset` in pixels, as `DLSSG.MvecScale` is the scale to pixels
    // ([`dlssg_jitter`]).
    let [jitter_x, jitter_y] = dlssg_jitter(inputs.jitter);
    map.set_f32(c"DLSSG.JitterOffsetX", jitter_x);
    map.set_f32(c"DLSSG.JitterOffsetY", jitter_y);
    map.set_f32(c"DLSSG.MvecScaleX", scale(inputs.vectors_scale[0]));
    map.set_f32(c"DLSSG.MvecScaleY", scale(inputs.vectors_scale[1]));
    map.set_f32(c"DLSSG.CameraPinholeOffsetX", 0.0);
    map.set_f32(c"DLSSG.CameraPinholeOffsetY", 0.0);
    for (names, v) in [
        ([c"DLSSG.CameraPosX", c"DLSSG.CameraPosY", c"DLSSG.CameraPosZ"], at),
        ([c"DLSSG.CameraUpX", c"DLSSG.CameraUpY", c"DLSSG.CameraUpZ"], up),
        ([c"DLSSG.CameraRightX", c"DLSSG.CameraRightY", c"DLSSG.CameraRightZ"], right),
        ([c"DLSSG.CameraFwdX", c"DLSSG.CameraFwdY", c"DLSSG.CameraFwdZ"], forward),
    ] {
        for (name, value) in names.into_iter().zip(v) {
            map.set_f32(name, value);
        }
    }
    map.set_f32(c"DLSSG.CameraNear", view.near);
    map.set_f32(c"DLSSG.CameraFar", view.far);
    map.set_f32(c"DLSSG.CameraFOV", view.fov);
    map.set_f32(c"DLSSG.CameraAspectRatio", view.aspect);
    map.set_u32(c"DLSSG.ColorBuffersHDR", u32::from(e.pictures.made_for.2 == DXGI_FORMAT_R16G16B16A16_FLOAT.0));
    map.set_u32(c"DLSSG.DepthInverted", u32::from(inputs.depth_inverted));
    map.set_u32(c"DLSSG.CameraMotionIncluded", 1);
    map.set_u32(c"DLSSG.Reset", u32::from(e.reset && index == 1));
    map.set_u32(c"DLSSG.NotRenderingGameFrames", 0);
    map.set_u32(c"DLSSG.OrthoProjection", 0);
    map.set_u32(c"DLSSG.MvecDilated", 0);
    map.set_u32(c"DLSSG.MvecJittered", u32::from(inputs.vectors_jittered));
    map.set_u32(c"DLSSG.MenuDetectionEnabled", 0);
    // The title's textures may be larger than the part a frame uses.
    for (base, size, used) in [
        ([c"DLSSG.MVecsSubrectBaseX", c"DLSSG.MVecsSubrectBaseY"], [c"DLSSG.MVecsSubrectWidth", c"DLSSG.MVecsSubrectHeight"], inputs.vectors_size),
        ([c"DLSSG.DepthSubrectBaseX", c"DLSSG.DepthSubrectBaseY"], [c"DLSSG.DepthSubrectWidth", c"DLSSG.DepthSubrectHeight"], inputs.render),
    ] {
        map.set_u32(base[0], 0);
        map.set_u32(base[1], 0);
        map.set_u32(size[0], used[0]);
        map.set_u32(size[1], used[1]);
    }
    // SAFETY: an open list of ours, a live feature and its map; the
    // matrices the map points to live until the call returns.
    unsafe { (ngx.evaluate)(list.as_raw(), e.feature.handle as *const c_void, map.params, std::ptr::null()) }
}

/// Why a generation failed where NGX's evaluation returned the failure
/// `result`.
fn evaluation_failure(result: u32) -> String {
    format!("an evaluation returned {}", result_text(result))
}

#[cfg(test)]
#[test]
fn a_failed_evaluation_names_its_result() {
    assert!(
        evaluation_failure(0xBAD0_0005)
            .starts_with("an evaluation returned 0xbad00005 (InvalidParameter: ")
    );
}

/// A plane the title lays over its picture (a title texture's host copy)
/// and the format it is read in.
pub(crate) type Over<'a> = (&'a crate::resource::HostTexture, DXGI_FORMAT);

/// `generator` goes off at the title's next present ([`switch`]) and stays
/// off: what failed would fail again.
///
/// `to_try` gives what the player can do about it, if anything; it is asked
/// only where this is the call that gives the generator up.
fn give_up(
    generator: Generator,
    why: std::fmt::Arguments,
    to_try: impl FnOnce() -> Option<String>,
) {
    let why = why.to_string();
    if GAVE_UP[generator.index()].set(why.clone()).is_ok() {
        let named = ASKED_GENERATOR.load(Relaxed) != 0;
        tracing::error!(
            "{}",
            give_up_line(generator, &why, named, to_try().as_deref())
        );
    }
}

/// The line that says `generator` is given up for the run: why, what
/// follows (`named`: a generator was asked for by name, so no other takes
/// over) and, on a line of its own, what to try.
fn give_up_line(generator: Generator, why: &str, named: bool, to_try: Option<&str>) -> String {
    let after = if named {
        "the title's frames are presented as they are"
    } else {
        "the other generator takes over where it can"
    };
    let to_try = to_try.map_or(String::new(), |what| format!("\n  to try: {what}"));
    format!(
        "{} frame generation is off for the rest of the run: {why}; {after}{to_try}",
        generator.name()
    )
}

/// Whether a generator is given up for the run, now that `failures` of its
/// generations failed in a row.
fn gives_up(failures: u32) -> bool {
    failures >= FAILURES_TO_GIVE_UP
}

/// Why a generator is given up after failures in a row, the last of them
/// for `why`.
fn failures_in_a_row(why: &str) -> String {
    format!("{FAILURES_TO_GIVE_UP} generations failed in a row, the last: {why}")
}

/// What a player can try once `generator` is given up after failed
/// generations: for DLSS, whose failures are NGX's refusals, another model
/// or another generator. `folder_named` is as for [`models_place`];
/// `dlssg_version` gives what is said of the model's version
/// ([`dlssg_version`]), and is asked only for DLSS.
fn to_try(
    generator: Generator,
    folder_named: bool,
    dlssg_version: impl FnOnce() -> String,
) -> Option<String> {
    (generator == Generator::Dlss).then(|| {
        format!(
            "another version of nvngx_dlssg.dll in {} ({}), or another generator: \
             LARP_FRAME_GENERATOR=fsr, mvfg or ditto, or the layer's menu (with none named, FSR takes over where it \
             can)",
            models_place(folder_named),
            dlssg_version()
        )
    })
}

#[cfg(test)]
mod give_up_tests {
    use super::{
        FAILURES_TO_GIVE_UP, Generator, failures_in_a_row, give_up_line, gives_up,
        refused_at_any_size, result_text, to_try,
    };

    #[test]
    fn dlss_is_given_up_only_where_ngx_refuses_the_feature_at_any_size() {
        for (result, name) in [
            (0xBAD0_0001, "FeatureNotSupported"),
            (0xBAD0_0004, "FeatureNotFound"),
        ] {
            assert!(refused_at_any_size(result), "{name}");
            assert!(
                result_text(result).contains(&format!("({name}: ")),
                "{name}"
            );
        }
        // A success, and refusals of a picture's size, format or memory.
        for result in [0x1, 0xBAD0_0000, 0xBAD0_0005, 0xBAD0_000D, 0xBAD0_000E] {
            assert!(!refused_at_any_size(result), "{}", result_text(result));
        }
    }

    #[test]
    fn a_generator_is_given_up_at_the_eighth_failure_in_a_row() {
        assert_eq!(FAILURES_TO_GIVE_UP, 8);
        assert!((0..8).all(|failures| !gives_up(failures)));
        assert!(gives_up(8) && gives_up(9));
    }

    #[test]
    fn the_reason_names_the_count_and_the_last_failure() {
        let why =
            failures_in_a_row("an evaluation returned 0xbad00005 (InvalidParameter: a parameter)");
        assert_eq!(
            why,
            "8 generations failed in a row, the last: an evaluation returned 0xbad00005 (InvalidParameter: a parameter)"
        );
    }

    #[test]
    fn what_to_try_is_said_for_dlss_with_the_models_version_and_the_other_generators() {
        let said = to_try(Generator::Dlss, true, || {
            "the nvngx_dlssg.dll loaded is version 310.2.1.0".to_owned()
        })
        .expect("advice");
        assert!(
            said.starts_with(
                "another version of nvngx_dlssg.dll in the model folder LARP_DLSS_PATH (the nvngx_dlssg.dll loaded \
                 is version 310.2.1.0), or another generator"
            ),
            "{said}"
        );
        assert!(
            said.contains("with none named, FSR takes over where it can"),
            "{said}"
        );
        assert!(
            said.contains("LARP_FRAME_GENERATOR=fsr, mvfg or ditto"),
            "{said}"
        );
    }

    #[test]
    fn without_a_model_folder_what_to_try_names_the_programs_own() {
        let said = to_try(Generator::Dlss, false, || {
            "its version is not known".to_owned()
        })
        .expect("advice");
        assert!(
            said.starts_with(
                "another version of nvngx_dlssg.dll in larp.exe's folder, as LARP_DLSS_PATH names no model folder (its \
                 version is not known), or another generator"
            ),
            "{said}"
        );
    }

    #[test]
    fn nothing_to_try_is_said_for_the_other_generators_and_no_file_is_read() {
        for generator in [Generator::Fsr, Generator::Mvfg, Generator::Ditto] {
            assert_eq!(
                to_try(generator, true, || panic!("the version was asked for")),
                None,
                "{generator:?}"
            );
        }
    }

    #[test]
    fn the_line_says_the_generator_why_and_what_follows() {
        assert_eq!(
            give_up_line(Generator::Fsr, "no fence", false, None),
            "FSR frame generation is off for the rest of the run: no fence; the other generator takes over where it can"
        );
        assert_eq!(
            give_up_line(Generator::Dlss, "no fence", true, None),
            "DLSS frame generation is off for the rest of the run: no fence; the title's frames are presented as they are"
        );
    }

    #[test]
    fn what_to_try_is_on_a_second_indented_line() {
        let line = give_up_line(
            Generator::Dlss,
            "8 failed, the last: 0xbad00005",
            true,
            Some("another model"),
        );
        let lines: Vec<&str> = line.lines().collect();
        assert_eq!(lines.len(), 2, "{line}");
        assert!(
            lines[0].contains("0xbad00005") && lines[0].ends_with("presented as they are"),
            "{line}"
        );
        assert_eq!(lines[1], "  to try: another model");
    }
}

/// Inputs gathered so far are let go: no present takes them.
fn forget_inputs() {
    {
        let mut pending = held(&PENDING);
        pending.clear();
        PENDING_ANY.store(false, Relaxed);
    }
    *held(&SUBMITTED) = None;
    held(&COPIES).clear();
}

/// Requests recreating the active frame-generation feature on the next present
/// so internal buffers paged out to system RAM during a WDDM cliff are freed
/// and re-allocated in local VRAM.
static RECREATE_FOR_VRAM: AtomicBool = AtomicBool::new(false);

pub(crate) fn request_recreate() {
    RECREATE_FOR_VRAM.store(true, Relaxed);
}

/// Takes up `wanted`, the generator and count asked for, at this present
/// of the title's where they are not the ones in use (the module's comment
/// says what each change does); the count in use after.
fn switch(
    presenting: &mut Option<Presenting>,
    host: &Host,
    swap_chain: &IDXGISwapChain3,
    window: ([u32; 2], DXGI_FORMAT),
    (generator, wanted): (Generator, u32),
) -> u32 {
    let current = generated_each();
    if wanted == current && (wanted == 0 || running() == Some(generator)) {
        return current;
    }
    if wanted == 0 {
        if let Some(mut p) = presenting.take() {
            // The last frame's own picture before the caller presents this
            // one; then nothing of ours runs when all of it is released.
            p.flush_all(host);
            p.wait();
            p.land();
        }
        forget_inputs();
        GENERATED_EACH.store(0, Relaxed);
        RUNNING.store(0, Relaxed);
        tracing::info!("frame generation: off; the title's frames are presented as they are");
        return 0;
    }
    match presenting {
        Some(p) => {
            p.anew = true;
            p.earlier = None;
            p.failures = 0;
        }
        None => {
            // Of frames before it was on, and maybe of one long before.
            forget_inputs();
            let Some(made) = Presenting::new(host, swap_chain, window) else {
                give_up(generator, format_args!("no fence"), || None);
                return 0;
            };
            *presenting = Some(made);
            static PACER: Once = Once::new();
            PACER.call_once(|| {
                let _ = std::thread::Builder::new().name("larp-frame-pacer".into()).spawn(|| {
                    crate::host::set_thread_priority(2);
                    pacer();
                });
            });
        }
    }
    GENERATED_EACH.store(wanted, Relaxed);
    RUNNING.store(generator.index() as u32 + 1, Relaxed);
    tracing::info!(
        generated_each = wanted,
        present_queue = host.has_present_queue(),
        "{} frame generation: on, {wanted} generated to each frame of the title ({}x)",
        generator.name(),
        wanted + 1
    );
    wanted
}

/// The title presents `shown` (a title texture's host copy of `size`)
/// with the planes `over` it, in a window of `window`; `format` is the
/// swap chain's, which fits `shown`. True: its picture is shown by us,
/// after the frames generated before it. False: the caller presents it as
/// it always did (`plain`: it has to, the frame is read back at once), and
/// nothing of ours waits to be shown.
pub(crate) fn present(
    host: &Host,
    swap_chain: &IDXGISwapChain3,
    shown: &crate::resource::HostTexture,
    over: &[Over],
    size: [u32; 2],
    window: [u32; 2],
    format: DXGI_FORMAT,
    plain: bool,
) -> bool {
    // The frame's colour without the interface: this present's texture joins the
    // ring of textures the title presents, and the first copy submitted for it
    // since its last present, if any, is it (`crate::hudless`). Consumed
    // here whether or not this frame is generated: a copy of an earlier
    // frame's composite is never taken for a later one's.
    let hudless = crate::hudless::presented(&shown.texture, !over.is_empty());
    let target = wanted();
    if target.1 == 0 && generated_each() == 0 {
        // Off, and nothing of ours is left.
        return false;
    }
    let mut presenting = held(&PRESENTING);
    let _zone = larp_tracy::zone!("frame generation: present");
    let each = switch(&mut presenting, host, swap_chain, (window, format), target);
    if each == 0 {
        return false;
    }
    let generator = target.0;
    let Some(mut p) = presenting.as_mut() else { return false };
    if p.swap_chain != *swap_chain {
        p.swap_chain = swap_chain.clone();
    }
    // (A frame that steps aside below records no list of ours.)
    p.land();
    if p.device_removed() {
        p.frames.clear();
        p.last_gpu_ready = None;
        p.anew = true;
        p.earlier = None;
        WAITING.notify_all();
        return false;
    }
    // Bounded GPU-fence frame-latency pacing (`LARP_FG_MAX_IN_FLIGHT`, default 2,
    // matching D3D12 MaximumFrameLatency = 2). When 2 title frames are already
    // queued (1 pacing / finishing + 1 overlapping on the GPU), wait for the
    // oldest frame's GPU `gen_fence` with `PRESENTING` unlocked so the CPU stays
    // smoothly paced to the GPU instead of bursting 3+ frames ahead into
    // sawtooth stalls and forced `finish_frame` generated-picture drops.
    let max_in_flight = fg_max_in_flight();
    if max_in_flight < 3 && p.frames.len() >= max_in_flight {
        if let Some(oldest_gen) = p.frames.front().map(|f| f.gen_value) {
            // SAFETY: reading GPU fence completion value.
            let completed = unsafe { p.gen_fence.GetCompletedValue() };
            if completed != u64::MAX && completed < oldest_gen {
                let fence = p.gen_fence.clone();
                drop(presenting);
                let waiting = std::time::Instant::now();
                wait_fg_fence(&fence, oldest_gen, 100);
                crate::cpuline::fg_waited(waiting.elapsed());
                presenting = held(&PRESENTING);
                let Some(p_again) = presenting.as_mut() else {
                    return false;
                };
                p = p_again;
                p.land();
                if p.device_removed() {
                    p.frames.clear();
                    p.last_gpu_ready = None;
                    p.anew = true;
                    p.earlier = None;
                    WAITING.notify_all();
                    return false;
                }
            }
        }
    }
    // Safety cap at 3 queued title frames without blocking behind `pacer()`:
    // if a fence timed out or `LARP_FG_MAX_IN_FLIGHT=3` was requested, flush
    // the oldest frame right away so `present()` can never stall indefinitely.
    while p.frames.len() >= 3 {
        if let Some(oldest) = p.frames.pop_front() {
            p.finish_frame(host, oldest);
            if let Some(clock) = &mut p.even {
                clock.cut_short();
            }
            WAITING.notify_all();
        }
    }
    p.window = (window, format);
    TITLE_FRAMES.fetch_add(1, Relaxed);
    let layers: Vec<(u32, u32, i32)> = std::iter::once((size[0], size[1], format.0))
        .chain(over.iter().map(|(plane, viewed)| {
            // SAFETY: a live texture.
            let of = unsafe { plane.texture.GetDesc() };
            (of.Width as u32, of.Height, viewed.0)
        }))
        .collect();
    crate::hudless::layers(&layers, hudless.is_some(), true);
    let now = Instant::now();
    if let Some(last) = p.last.replace(now) {
        p.step = now.duration_since(last);
    }
    let inputs = held(&SUBMITTED).take();
    // Why this frame is presented as it is, if it is.
    let aside = |p: &mut Presenting, counter: &AtomicU64| {
        p.flush_all(host);
        p.wait();
        counter.fetch_add(1, Relaxed);
        p.anew = true;
        p.earlier = None;
        false
    };
    if plain {
        return aside(p, &STEPPED_ASIDE);
    }
    static DLSS_INPUTS_SEEN: AtomicBool = AtomicBool::new(false);
    static DLSS_WARM_ATTEMPTED: AtomicBool = AtomicBool::new(false);
    let Some(inputs) = inputs else {
        if generator == Generator::Dlss && p.feature.is_none()
            && !DLSS_INPUTS_SEEN.load(Relaxed)
            && window == size
            && let Some(render) = crate::dlss::loading_render(size)
            && !DLSS_WARM_ATTEMPTED.swap(true, Relaxed)
        {
            let picture = (size[0], size[1], format.0);
            let made_for = Made { generator, picture, render, flags: 0 };
            let start = Instant::now();
            match host.initialize_dlss(|list| make_ngx(list, picture, render, true)) {
                Ok(Some(ngx)) => {
                    p.feature = Some(Arc::new(Feature { of: Of::Ngx(ngx), made_for }));
                    FEATURES[generator.index()].fetch_add(1, Relaxed);
                    tracing::info!(?made_for, warm_us = start.elapsed().as_micros() as u64,
                        "DLSS frame generation warmed before world inputs");
                }
                Ok(None) => tracing::info!("DLSS frame generation warmup declined"),
                Err(error) => tracing::warn!(%error, "DLSS frame generation warmup did not complete"),
            }
        }
        return aside(p, &NO_INPUTS);
    };
    if generator == Generator::Mvfg && !input_sizes_fit(inputs.render, inputs.vectors_size, inputs.copies.made_for) {
        return aside(p, &NO_INPUTS);
    }
    let Some(view) = inputs.camera.as_ref().and_then(|camera| View::of(camera, &inputs)) else {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            tracing::warn!(
                camera = ?inputs.camera,
                planes = ?inputs.planes,
                fov = inputs.fov,
                "frame generation: the title's viewport record is not the camera of its upscaler dispatch (no \
                 record, axes not of length one and at right angles, or other planes or field of view); such frames \
                 are presented as they are (said once; counted)"
            );
        }
        return aside(p, &NO_CAMERA);
    };
    {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            tracing::debug!(
                camera = ?inputs.camera,
                render = format_args!("{}x{}", inputs.render[0], inputs.render[1]),
                motion_vectors = format_args!("{}x{} scale {} {}", inputs.vectors_size[0], inputs.vectors_size[1], inputs.vectors_scale[0], inputs.vectors_scale[1]),
                jitter = format_args!("{} {}", inputs.jitter[0], inputs.jitter[1]),
                depth_inverted = inputs.depth_inverted,
                picture = format_args!("{}x{} format {}", size[0], size[1], format.0),
                window = format_args!("{}x{}", window[0], window[1]),
                planes_over = over.len(),
                "frame generation: the first frame with inputs"
            );
        }
    }
    let failed = &FAILED[generator.index()];
    let picture = (size[0], size[1], format.0);
    let wanted = Made {
        generator,
        picture,
        render: generator.input_size(inputs.render, inputs.vectors_size),
        flags: match generator {
            Generator::Dlss | Generator::Mvfg => 0,
            Generator::Fsr | Generator::Ditto => {
                crate::fsrfg::flags(inputs.depth_inverted, inputs.vectors_jittered, inputs.vectors_at_output, format)
            }
        },
    };
    if p.refused == Some(wanted) {
        return aside(p, failed);
    }
    if RECREATE_FOR_VRAM.swap(false, Relaxed) && p.feature.is_some() {
        if p.wait() {
            p.land();
            p.reclaim();
            p.feature = None;
            p.pictures_pool.retain(|pic| Arc::strong_count(pic) > 1);
            p.anew = true;
            p.earlier = None;
            tracing::info!("frame generation: recreating feature and surfaces after over-budget VRAM reclaim");
        } else {
            RECREATE_FOR_VRAM.store(true, Relaxed);
        }
    }
    let first = (generator == Generator::Dlss && !DLSS_INPUTS_SEEN.swap(true, Relaxed)).then(Instant::now);
    let reused = p.feature.as_ref().is_some_and(|feature| feature.made_for == wanted);
    let Some(pictures) = p.pictures_for(size, format, each as usize, over) else {
        give_up(
            generator,
            format_args!("no textures for the generated frames"),
            || None,
        );
        return aside(p, failed);
    };
    let gap = gap_reset_on() && history_gap(&mut p.usual, p.step);
    let reset = p.anew || inputs.reset || p.earlier.is_none() || gap;
    GAP_RESETS.fetch_add(u64::from(gap), Relaxed);
    let earlier = p.earlier.unwrap_or(view);
    let mut feature = p.feature.clone().filter(|f| f.made_for == wanted);
    let mut made = None;
    // Why the generation failed, if it did.
    let mut failure: Option<String> = None;
    let swap_chain = p.swap_chain.as_raw();
    let frame_ms = p.step.as_secs_f32() * 1000.0;
    // The colour without the interface is only wanted where the interface is no
    // plane of the present ([`crate::hudless`]).
    let hudless = if over.is_empty() { hudless } else { None };
    let pictures_us = first.map(|start| start.elapsed().as_micros() as u64);
    let record_start = first.map(|_| Instant::now());
    let mut evaluate_us = None;
    let mut replaced_history = None;
    // DLSS-G evaluates on a compute queue of its own where there is one
    // (`Phase`); the other generators record graphics work and stay whole.
    let own_queue = generator == Generator::Dlss && host.has_fg_queue() && !FG_QUEUE_BROKEN.load(Relaxed);
    let split = own_queue.then(|| Split {
        each,
        by_picture: each > 1 && by_picture_asked() && !p.first.rests(),
        // (A set that starts anew, or makes the feature, starts at once.)
        latest: (p.gates.is_some() && feature.is_some() && !reset && p.starts.holds())
            .then(|| p.starts.latest(p.usual.map_or(p.gpu_interval, |usual| usual.min(p.gpu_interval)))),
    });
    let by_picture = split.is_some_and(|s| s.by_picture);
    let gen_next = p.gen_sent + 1;
    // SAFETY: our fence.
    let gen_done = unsafe { p.gen_fence.GetCompletedValue() };
    let mut looked = p.vectors.take();
    if let Some(pass) = &mut looked {
        pass.land(gen_done);
    }
    let mut not_looked = None;
    let ran = p.run_gen(host, CARD_KEPT, split, |phase, list, zones| {
        if phase.copies() && feature.is_none() {
            made = Some(make_feature(list, wanted).map(Arc::new));
            feature = made.clone().flatten();
        }
        // SAFETY: an open list of ours; the title's textures, read where
        // the layouts they have hold a copy's read or bracketed to where
        // one does (`crate::barriers::bracket`); our pictures and copies in
        // their states of rest, which they are left in.
        unsafe {
            if phase.copies() {
                let (mut read, mut unread) = crate::barriers::bracket(shown, crate::barriers::ACCESS_COPY_SOURCE);
                for plane in over {
                    let (there, from) = crate::barriers::bracket(plane.0, crate::barriers::ACCESS_COPY_SOURCE);
                    read.extend(there);
                    unread.extend(from);
                }
                crate::barriers::record_textures(list, &read);
                let pre_copy = pre_copy_barriers(&pictures.kept, pictures.over.iter().zip(over).map(|((ours, _), _)| ours));
                list.ResourceBarrier(&pre_copy);
                list.CopyResource(&pictures.kept, &shown.texture);
                for ((ours, _), plane) in pictures.over.iter().zip(over) {
                    list.CopyResource(ours, &plane.0.texture);
                }
                crate::barriers::record_textures(list, &unread);
                let pre_fg = pre_fg_barriers(&pictures, over.len(), feature.is_some(), hudless.as_ref());
                list.ResourceBarrier(&pre_fg);
                // (With no earlier frame nothing is generated along them.)
                if let Some(pass) = looked.as_mut().filter(|_| feature.is_some() && !reset) {
                    if let Some(zones) = zones {
                        zones.mark(list, vectors::CARD_VECTORS);
                    }
                    let frame = vectors::Frame::of(&inputs, &view, &earlier);
                    not_looked = pass.record(list, &frame, INPUT_REST, gen_next, &pictures.generated[0]).err();
                }
            }
            if !phase.evaluates() {
                return;
            }
            if let Some(feature) = &feature {
                if let Some(zones) = zones.filter(|_| phase == Phase::Both) {
                    zones.mark(list, feature.made_for.generator.card_name());
                }
                match &feature.of {
                    Of::Ngx(ngx) => {
                        let evaluation = Evaluation {
                            feature: ngx,
                            pictures: &pictures,
                            inputs: &inputs,
                            view: &view,
                            clip_to_earlier: single(&view.clip_to_clip_of(&earlier)),
                            earlier_to_clip: single(&earlier.clip_to_clip_of(&view)),
                            reset,
                            count: each,
                            hudless: hudless.as_ref(),
                        };
                        let evaluate_start = first.map(|_| Instant::now());
                        for index in phase.pictures(each) {
                            // (A list behind one that failed only moves its
                            // picture back to rest.)
                            if failure.is_some() {
                                break;
                            }
                            if let Some(zones) = zones.filter(|_| !phase.copies() && index != *phase.pictures(each).start()) {
                                zones.mark(list, CARD_MADE[index as usize - 1]);
                            }
                            let result = evaluate(list, &evaluation, index);
                            if !succeeded(result) {
                                failure = Some(evaluation_failure(result));
                                break;
                            }
                        }
                        evaluate_us = evaluate_start
                            .map(|start| evaluate_us.unwrap_or(0) + start.elapsed().as_micros() as u64);
                    }
                    Of::Fsr(context) => {
                        // DittoSR's generation ignores the picture without the
                        // interface its configuration names, and moves all it is
                        // given: it is given that picture, and the interface is
                        // put back over its frame, unmoved ([`crate::mvfg::interface`]).
                        let bare = hudless.as_ref().filter(|h| {
                            context.library() == crate::ffx::Library::Ditto && crate::mvfg::interface_ready() && {
                                let (a, b) = (h.GetDesc(), pictures.kept.GetDesc());
                                (a.Width, a.Height, a.Format) == (b.Width, b.Height, b.Format)
                            }
                        });
                        let [right, up, forward, position] = view.axes();
                        let frame = crate::fsrfg::Frame {
                            swap_chain,
                            depth: &inputs.copies.depth,
                            vectors: &inputs.copies.vectors,
                            picture: bare.unwrap_or(&pictures.kept),
                            output: &pictures.generated[0],
                            size,
                            format,
                            render: inputs.render,
                            jitter: inputs.jitter,
                            vectors_scale: inputs.vectors_scale,
                            planes: inputs.planes,
                            fov: inputs.fov,
                            frame_ms,
                            reset,
                            position,
                            up,
                            right,
                            forward,
                            hudless: hudless.as_ref(),
                        };
                        failure = context.generate(list, &frame).err();
                        if let (None, Some(bare)) = (&failure, bare) {
                            let generated = &pictures.generated[..1];
                            if let Err(why) = crate::mvfg::interface(list, &pictures.kept, bare, generated, size, format) {
                                static SAID: AtomicBool = AtomicBool::new(false);
                                if !SAID.swap(true, Relaxed) {
                                    tracing::warn!("DittoSR frame generation: the interface not put back ({why})");
                                }
                            }
                        }
                    }
                    Of::Mvfg(context) => {
                        let frame = crate::mvfg::Frame {
                            depth: &inputs.copies.depth,
                            vectors: &inputs.copies.vectors,
                            picture: &pictures.kept,
                            outputs: &pictures.generated,
                            size,
                            format,
                            render: feature.made_for.render,
                            depth_size: inputs.render,
                            vectors_scale: inputs.vectors_scale,
                            planes: inputs.planes,
                            depth_inverted: inputs.depth_inverted,
                            reset,
                        };
                        match context.generate(list, &frame) {
                            Ok(old) => replaced_history = old,
                            Err(why) => failure = Some(why),
                        }
                    }
                }
                let last = *phase.pictures(each).end() == each;
                let post_fg = post_fg_barriers(&pictures, phase.pictures(each), hudless.as_ref());
                list.ResourceBarrier(&post_fg);
                if let Some(pass) = looked.as_ref().filter(|_| last) {
                    pass.picture(list, &pictures.generated[each as usize / 2], gen_next);
                }
            }
        }
    });
    match not_looked {
        // (Not asked again: the title's formats do not change.)
        Some(why) => {
            vectors::given_up(&why);
            // (Lists of earlier frames may still name what it holds.)
            p.retire_gen(Box::new(looked));
        }
        None => p.vectors = looked,
    }
    if let Some(start) = record_start {
        tracing::info!(frame = crate::frame::current(), reused, ?pictures_us, ?evaluate_us,
            record_submit_us = start.elapsed().as_micros() as u64, ran, own_queue,
            "DLSS first frame generation timing");
    }
    if own_queue && let Some(why) = &failure {
        // NGX may refuse an evaluation on a compute list: the graphics queue
        // evaluates from the next frame on (the pictures are back at rest,
        // the evaluation list's barriers ran).
        if !FG_QUEUE_BROKEN.swap(true, Relaxed) {
            tracing::error!(%why, "frame generation: DLSS-G evaluation failed on its own compute queue; the graphics queue evaluates from here on");
        }
    }
    if own_queue && ran && failure.is_none() {
        static SAID: AtomicBool = AtomicBool::new(false);
        if feature.is_some() && !SAID.swap(true, Relaxed) {
            tracing::info!("frame generation: DLSS-G evaluated on its own compute queue (first frame)");
        }
    }
    // What the generation list names, until `gen_fence` passes.
    let gen_value = p.gen_sent;
    p.retire_gen(Box::new((pictures.clone(), inputs.copies.clone(), feature.clone(), hudless.clone())));
    // Earlier lists can still name these even though the same MVFG context now owns new copies.
    if let Some(old) = replaced_history {
        p.retire_gen(Box::new(old));
    }
    match made {
        Some(Some(new)) => {
            if let Of::Mvfg(context) = &new.of {
                let [w, h] = new.made_for.render;
                tracing::info!(
                    picture = format_args!("{}x{} format {}", picture.0, picture.1, picture.2),
                    render = format_args!("{w}x{h}"),
                    card_memory_mb = context.memory() / (1 << 20),
                    generated_each = generated_each(),
                    "MVFG frame generation: context made"
                );
            }
            if let Some(old) = p.feature.replace(new) {
                p.retire_gen(Box::new(old));
            }
        }
        Some(None) => p.refused = Some(wanted),
        None => {}
    }
    if !ran {
        // Nothing of ours ran: the caller's copy shows the frame. (Its set of
        // pictures may have been left in other states: not used again.)
        p.pictures_pool.retain(|set| !Arc::ptr_eq(set, &pictures));
        give_up(
            generator,
            format_args!("a list of ours did not run"),
            || None,
        );
        return aside(p, failed);
    }
    if feature.is_none() || failure.is_some() {
        failed.fetch_add(1, Relaxed);
        if let Some(why) = failure {
            static SAID: [AtomicBool; 4] = [const { AtomicBool::new(false) }; 4];
            if !SAID[generator.index()].swap(true, Relaxed) {
                tracing::error!(
                    "{} frame generation: {why}; the frame is presented as it is (said once; counted)",
                    generator.name()
                );
            }
            p.failures += 1;
            if gives_up(p.failures) {
                give_up(
                    generator,
                    format_args!("{}", failures_in_a_row(&why)),
                    || {
                        to_try(
                            generator,
                            crate::dlss::model_folder().is_some(),
                            dlssg_version,
                        )
                    },
                );
            }
        }
        // Flush earlier frames, then show this frame's own picture on present_queue.
        p.flush_all(host);
        p.anew = true;
        p.earlier = None;
        p.show_pictures(host, &pictures, p.window, Shown::Kept, (gen_value, false));
        return true;
    }
    p.failures = 0;
    p.anew = false;
    p.earlier = Some(view);
    RESETS.fetch_add(u64::from(reset), Relaxed);
    GENERATED[generator.index()].fetch_add(u64::from(each), Relaxed);
    // #2480: the advisor checks the first generated frames against the window.
    crate::host::frames_generated();
    // Hand the generated frame to `pacer`: as soon as `gen_fence` reaches
    // `gen_value`, `pacer` immediately shows `Generated(0)` on `present_queue`,
    // then spaces `Generated(1..each)` and `Kept` evenly across the measured
    // GPU-to-GPU frame interval.
    p.frames.push_back(PendingFrame {
        pictures,
        window: p.window,
        gen_value,
        by_picture,
        start: p.held_back.take(),
        show_at: None,
        each,
        started: false,
        made: None,
        waiting: VecDeque::new(),
    });
    drop(presenting);
    WAITING.notify_all();
    true
}

fn pre_copy_barriers_with<'a, T: 'a, R>(
    kept: &'a T,
    over: impl IntoIterator<Item = &'a T>,
    mut make: impl FnMut(&'a T, D3D12_RESOURCE_STATES, D3D12_RESOURCE_STATES) -> R,
) -> Vec<R> {
    let mut out = vec![make(kept, PICTURE_REST, D3D12_RESOURCE_STATE_COPY_DEST)];
    for ours in over {
        out.push(make(ours, OVER_REST, D3D12_RESOURCE_STATE_COPY_DEST));
    }
    out
}

fn pre_copy_barriers<'a>(
    kept: &'a ID3D12Resource,
    over: impl IntoIterator<Item = &'a ID3D12Resource>,
) -> Vec<D3D12_RESOURCE_BARRIER> {
    pre_copy_barriers_with(kept, over, transition)
}

fn pre_fg_barriers_with<'a, T: 'a, R>(
    kept: &'a T,
    over: impl IntoIterator<Item = &'a T>,
    generated: impl IntoIterator<Item = &'a T>,
    has_feature: bool,
    hudless: Option<&'a T>,
    mut make: impl FnMut(&'a T, D3D12_RESOURCE_STATES, D3D12_RESOURCE_STATES) -> R,
) -> Vec<R> {
    let mut out = Vec::new();
    for ours in over {
        out.push(make(ours, D3D12_RESOURCE_STATE_COPY_DEST, OVER_REST));
    }
    if has_feature {
        out.push(make(kept, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE));
        for g in generated {
            out.push(make(g, PICTURE_REST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS));
        }
        if let Some(hudless) = hudless {
            out.push(make(hudless, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE));
        }
    } else {
        out.push(make(kept, D3D12_RESOURCE_STATE_COPY_DEST, PICTURE_REST));
    }
    out
}

fn pre_fg_barriers(
    pictures: &Pictures,
    over_count: usize,
    has_feature: bool,
    hudless: Option<&ID3D12Resource>,
) -> Vec<D3D12_RESOURCE_BARRIER> {
    pre_fg_barriers_with(
        &pictures.kept,
        pictures.over.iter().take(over_count).map(|(ours, _)| ours),
        pictures.generated.iter(),
        has_feature,
        hudless,
        transition,
    )
}

/// The generated pictures `generated` back to rest, and with `last` (they end
/// the set) what the whole set reads.
fn post_fg_barriers_with<'a, T: 'a, R>(
    kept: &'a T,
    generated: impl IntoIterator<Item = &'a T>,
    last: bool,
    hudless: Option<&'a T>,
    mut make: impl FnMut(&'a T, D3D12_RESOURCE_STATES, D3D12_RESOURCE_STATES) -> R,
) -> Vec<R> {
    let mut out = Vec::new();
    for g in generated {
        out.push(make(g, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, PICTURE_REST));
    }
    if !last {
        return out;
    }
    if let Some(hudless) = hudless {
        out.push(make(
            hudless,
            D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
            D3D12_RESOURCE_STATE_COPY_DEST,
        ));
    }
    out.push(make(kept, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE, PICTURE_REST));
    out
}

fn post_fg_barriers(
    pictures: &Pictures,
    made: std::ops::RangeInclusive<u32>,
    hudless: Option<&ID3D12Resource>,
) -> Vec<D3D12_RESOURCE_BARRIER> {
    let (first, last) = (*made.start() as usize, *made.end() as usize);
    let generated = &pictures.generated[first - 1..last];
    post_fg_barriers_with(&pictures.kept, generated, last == pictures.generated.len(), hudless, transition)
}

/// The swap chain's buffers are about to be made again: nothing of ours
/// waits to be shown, and no list of ours that names a buffer still runs.
/// Returns `true` only if both FG fences actually drained.
pub(crate) fn before_resize() -> bool {
    let mut presenting = held(&PRESENTING);
    let Some(p) = presenting.as_mut() else { return true };
    for frame in p.frames.drain(..) {
        let skipped = if frame.started {
            frame.waiting.iter().filter(|(_, s)| matches!(s, Shown::Generated(_))).count() as u64
        } else {
            u64::from(frame.each)
        };
        if skipped != 0 {
            DROPPED.fetch_add(skipped, Relaxed);
        }
    }
    p.last_gpu_ready = None;
    if let Some(clock) = &mut p.even {
        clock.restart();
    }
    p.anew = true;
    p.earlier = None;
    let drained = p.wait();
    WAITING.notify_all();
    drained
}

/// True iff `completed` has reached `target` and is not D3D12's device-removed
/// sentinel (`u64::MAX`).
fn fence_reached(completed: u64, target: u64) -> bool {
    completed != u64::MAX && completed >= target
}

/// Maximum queued FG title frames before pacing on the oldest GPU `gen_fence`
/// (`LARP_FG_MAX_IN_FLIGHT`, default `2`, clamped `1..=3`; `3` disables
/// pre-submit fence pacing).
fn parse_fg_max_in_flight(raw: Option<&str>) -> usize {
    raw.and_then(|v| v.trim().parse::<usize>().ok()).map_or(2, |n| n.clamp(1, 3))
}

fn fg_max_in_flight() -> usize {
    static MAX: OnceLock<usize> = OnceLock::new();
    *MAX.get_or_init(|| {
        let max = parse_fg_max_in_flight(std::env::var("LARP_FG_MAX_IN_FLIGHT").ok().as_deref());
        tracing::info!(
            max_in_flight = max,
            "frame generation: bounded GPU-fence frame latency pacer (LARP_FG_MAX_IN_FLIGHT)"
        );
        max
    })
}

/// Waits up to `timeout_ms` for `fence` to reach `target` using a reusable
/// thread-local Win32 auto-reset event (no per-frame handle churn).
fn wait_fg_fence(fence: &ID3D12Fence, target: u64, timeout_ms: u32) {
    struct EventHandle(windows::Win32::Foundation::HANDLE);
    impl Drop for EventHandle {
        fn drop(&mut self) {
            // SAFETY: owned Win32 event handle.
            unsafe { let _ = windows::Win32::Foundation::CloseHandle(self.0); }
        }
    }
    thread_local! {
        static EV: Option<EventHandle> = unsafe { CreateEventW(None, false, false, None) }.ok().map(EventHandle);
    }
    let waited = EV.with(|slot| {
        let Some(ev) = slot.as_ref() else { return false };
        // SAFETY: `fence` and `ev.0` are valid; bounded timeout prevents deadlock.
        unsafe {
            if fence.SetEventOnCompletion(target, ev.0).is_ok() {
                let _ = WaitForSingleObject(ev.0, timeout_ms);
                true
            } else {
                false
            }
        }
    });
    if !waited {
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Smooths a newly measured GPU-to-GPU frame step into `current` (75/25 EMA
/// with +-50% per-frame outlier winsorization so a single stutter spike does
/// not stretch the next frame's FG schedule into cascading dropped pictures).
fn smooth_gpu_interval(current: Duration, last_ready: Option<Instant>, now: Instant) -> Duration {
    match last_ready {
        None => current,
        Some(prev) => {
            let raw = clamp_step(now.saturating_duration_since(prev));
            let lo = (current / 2).max(Duration::from_millis(4));
            let hi = (current * 3 / 2).min(Duration::from_millis(160));
            let step = raw.clamp(lo, hi);
            (current * 3 + step) / 4
        }
    }
}

/// Builds the evenly spaced schedule for the pictures following `Generated(0)`:
/// `Generated(1..each)` and finally `Kept`, spaced by `gpu_interval / (each + 1)`.
fn build_frame_schedule(shown_at: Instant, gpu_interval: Duration, each: u32) -> VecDeque<(Instant, Shown)> {
    let step = gpu_interval / (each.max(1) + 1);
    let mut waiting = VecDeque::with_capacity(each as usize);
    for k in 1..each {
        waiting.push_back((shown_at + step * k, Shown::Generated(k as usize)));
    }
    waiting.push_back((shown_at + step * each, Shown::Kept));
    waiting
}

/// Whether the generator's history starts anew after a long gap between two frames of the title
/// (`LARP_FG_GAP_RESET`, on by default; `0`: only where the title or the inputs say so).
fn gap_reset_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| larp_core::switch::word("LARP_FG_GAP_RESET", &["0", "off", "false", "no", "1", "on", "true", "yes"])
        .is_none_or(|w| matches!(w, "1" | "on" | "true" | "yes")))
}

/// Whether the frame `interval` after the one before follows it too late for a picture between
/// the two to mean anything: a hitch, past 100 ms or three times the `usual` step (Vodka
/// a73b329e, itself from larp-more-better v0.8.0). The usual step is learnt anew after one, so
/// that a frame rate that stays lower resets once and not on every frame.
fn history_gap(usual: &mut Option<Duration>, interval: Duration) -> bool {
    if interval > Duration::from_millis(100) || usual.is_some_and(|step| interval > step * 3) {
        *usual = None;
        return true;
    }
    if !interval.is_zero() {
        *usual = Some(usual.map_or(interval, |step| (step * 7 + interval) / 8));
    }
    false
}

/// [`history_gap`] for the frames given to Streamline: when the last was, and the usual step.
static SL_GAP: Mutex<(Option<Instant>, Option<Duration>)> = Mutex::new((None, None));

/// Clamps a measured title frame step before smoothing into `Presenting::gpu_interval`.
fn clamp_step(step: Duration) -> Duration {
    step.clamp(Duration::from_millis(4), Duration::from_millis(160))
}

#[cfg(test)]
fn anchor_wait_cap(interval: Duration, each: u32) -> Duration {
    let slot = interval / (each.max(1) + 1);
    let margin = Duration::from_millis(1).min(slot / 4);
    slot.saturating_sub(margin)
}

/// The thread that shows generated frames on `present_queue` anchored to true
/// GPU completion (`gen_fence`), spacing `Generated(0)`, `Generated(1..each)`,
/// and `Kept` evenly across the measured GPU-to-GPU frame interval.
/// What frame generation showed ([`Presenting::show_pictures`]), for a line every 5 s
/// (release builds too): how evenly the pictures go to the swap chain with frame generation
/// on, which the title's present times (the host's line) do not say. Kept in
/// [`Presenting`], under the lock both showing paths already hold: no lock of its own.
///
/// Ported from larp-xmem 9d91914 / 908847f (gamingwithhomie). Raccoon's pacer shows the
/// first generated picture only once the card has made it (`gen_fence`), so every picture
/// is counted at its Present call; the fork's separate "made after the title's present"
/// figures do not apply here and were left out.
struct ShownMeter {
    since: Instant,
    last: Option<Instant>,
    /// Microseconds from the picture shown before, ending on a generated picture / on the
    /// title's own. Kept apart: short steps into one kind and long into the other are the
    /// uneven pacing players see, which one list of all steps hides.
    into_generated: Vec<u32>,
    into_kept: Vec<u32>,
    /// Generated pictures let go (late, or their frame finished early).
    skipped: u64,
}

impl ShownMeter {
    const EVERY: Duration = Duration::from_secs(5);

    fn new() -> Self {
        ShownMeter { since: Instant::now(), last: None, into_generated: Vec::new(), into_kept: Vec::new(), skipped: 0 }
    }

    /// One picture shown at `now`. True: the time for a line was up.
    fn shown(&mut self, shown: Shown, now: Instant) -> bool {
        if let Some(before) = self.last.replace(now) {
            let us = now.saturating_duration_since(before).as_micros().min(u128::from(u32::MAX)) as u32;
            match shown {
                Shown::Generated(_) => self.into_generated.push(us),
                Shown::Kept => self.into_kept.push(us),
            }
        }
        let up = now.saturating_duration_since(self.since) >= Self::EVERY;
        if up {
            if let Some(line) = self.summary(now.saturating_duration_since(self.since)) {
                tracing::info!("{line}");
            }
            self.since = now;
            self.into_generated.clear();
            self.into_kept.clear();
            self.skipped = 0;
        }
        up
    }

    /// The line for what was counted over `over`; none when nothing generated was shown.
    fn summary(&mut self, over: Duration) -> Option<String> {
        if self.into_generated.is_empty() {
            return None;
        }
        let (g, k) = (self.into_generated.len(), self.into_kept.len());
        let shown = (g + k) as f64 / over.as_secs_f64().max(1e-3);
        let gen_median = percentile(&mut self.into_generated, 0.5);
        let kept_median = percentile(&mut self.into_kept, 0.5);
        let mut all: Vec<u32> = self.into_generated.iter().chain(&self.into_kept).copied().collect();
        let (median, p95, p99, longest) =
            (percentile(&mut all, 0.5), percentile(&mut all, 0.95), percentile(&mut all, 0.99), percentile(&mut all, 1.0));
        Some(format!(
            "frame generation shown: {shown:.1} pictures/s ({g} generated, {k} the title's, {} generated let go); \
             between shown pictures median {median:.1} ms, 95th percentile {p95:.1}, 99th {p99:.1}, longest {longest:.1}; \
             median into a generated one {gen_median:.1} ms, into the title's {kept_median:.1} ms",
            self.skipped
        ))
    }
}

/// The `share` (0..=1) percentile of `v` in ms, in O(n) (`select_nth_unstable`, no sort);
/// reorders `v`. 0 for none.
fn percentile(v: &mut [u32], share: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    let at = ((v.len() - 1) as f64 * share.clamp(0.0, 1.0)).round() as usize;
    f64::from(*v.select_nth_unstable(at).1) / 1e3
}

#[cfg(test)]
#[test]
fn shown_meter_tells_uneven_pacing_from_even() {
    let t = Instant::now();
    let ms = |n: u64| Duration::from_millis(n);
    // Even 2x at 40 fps shown: 12.5 ms each way.
    let mut even = ShownMeter::new();
    even.since = t;
    let mut at = t;
    for i in 0..40 {
        at += Duration::from_micros(12_500);
        even.shown(if i % 2 == 0 { Shown::Generated(0) } else { Shown::Kept }, at);
    }
    let line = even.summary(ms(500)).unwrap();
    assert!(line.contains("median into a generated one 12.5 ms, into the title's 12.5 ms"), "{line}");
    // Uneven: the generated picture 2 ms after the title's, then 23 ms to the next.
    let mut uneven = ShownMeter::new();
    uneven.since = t;
    let mut at = t;
    for _ in 0..20 {
        at += ms(23);
        uneven.shown(Shown::Kept, at);
        at += ms(2);
        uneven.shown(Shown::Generated(0), at);
    }
    let line = uneven.summary(ms(500)).unwrap();
    assert!(line.contains("median into a generated one 2.0 ms, into the title's 23.0 ms"), "{line}");
    // Nothing generated: no line.
    let mut off = ShownMeter::new();
    off.shown(Shown::Kept, t + ms(16));
    off.shown(Shown::Kept, t + ms(33));
    assert!(off.summary(ms(33)).is_none());
    // Percentiles without sorting.
    let mut v = vec![5000, 1000, 3000, 2000, 4000];
    assert_eq!(percentile(&mut v, 0.0), 1.0);
    assert_eq!(percentile(&mut v, 0.5), 3.0);
    assert_eq!(percentile(&mut v, 1.0), 5.0);
}

/// The pacer's wait for `due`, which is after `now`: at most 2 ms at a time,
/// the last of it turned away without the lock.
fn wait_until(
    presenting: std::sync::MutexGuard<'static, Option<Presenting>>,
    due: Instant,
    now: Instant,
) -> std::sync::MutexGuard<'static, Option<Presenting>> {
    let remaining = due - now;
    if remaining > Duration::from_millis(2) {
        let wait = (remaining - Duration::from_micros(1500)).min(Duration::from_millis(2));
        WAITING.wait_timeout(presenting, wait).unwrap_or_else(|e| e.into_inner()).0
    } else {
        // High-precision final wait (strictly bounded <= 2 ms) without holding PRESENTING lock.
        let deadline = due.min(now + Duration::from_millis(2));
        drop(presenting);
        while Instant::now() < deadline {
            std::thread::yield_now();
        }
        held(&PRESENTING)
    }
}

fn pacer() {
    crate::host::frame_thread();
    let Some(host) = crate::host::host() else { return };
    // Auto-reset Win32 event for low-latency wake when `gen_fence` completes.
    // SAFETY: plain Win32 event creation.
    let wake_event = unsafe { CreateEventW(None, false, false, None) }.ok();
    let mut presenting = held(&PRESENTING);
    loop {
        let Some(p) = presenting.as_mut() else {
            presenting = WAITING.wait(presenting).unwrap_or_else(|e| e.into_inner());
            continue;
        };
        p.land();
        let Some(front) = p.frames.front() else {
            presenting = WAITING.wait(presenting).unwrap_or_else(|e| e.into_inner());
            continue;
        };
        // Case 1: front frame is waiting for `GRAPHICS` (`gen_fence`) to finish
        // rendering the title frame and running FG evaluation.
        if !front.started {
            let gen_value = front.gen_value;
            // (By its first picture's own value where it has one.)
            let (fence, target) =
                if front.by_picture { (&p.made_fence, made_value(gen_value, 1)) } else { (&p.gen_fence, gen_value) };
            // SAFETY: reading fence completion value.
            let completed = unsafe { fence.GetCompletedValue() };
            if completed == u64::MAX {
                p.frames.clear();
                p.last_gpu_ready = None;
                WAITING.notify_all();
                continue;
            }
            if completed < target {
                let fence = fence.clone();
                drop(presenting);
                if let Some(ev) = wake_event {
                    // SAFETY: `fence` and `ev` are valid; bounded 2 ms wait so
                    // resize/shutdown wakes promptly.
                    unsafe {
                        if fence.SetEventOnCompletion(target, ev).is_ok() {
                            let _ = WaitForSingleObject(ev, 2);
                        } else {
                            std::thread::sleep(Duration::from_micros(500));
                        }
                    }
                } else {
                    std::thread::sleep(Duration::from_micros(500));
                }
                presenting = held(&PRESENTING);
                continue;
            }
            // On a clock of its own (`LARP_FG_EVEN`): every picture of the set
            // gets its time, the first too, and is shown below.
            let held_back = front.start.is_some();
            if (p.even.is_some() || held_back) && !p.tell_made() {
                continue;
            }
            if p.even.is_some() {
                if let (Some(clock), Some(front)) = (&mut p.even, p.frames.front_mut()) {
                    front.waiting = clock.start(front.made.unwrap_or_else(Instant::now), front.each);
                    front.started = true;
                }
                continue;
            }
            // A set whose start was held back has a time of its own, as even as
            // the title's frames ([`when::Clock::plan`]).
            let Some(front) = p.frames.front() else { continue };
            if let Some(at) = front.show_at {
                let now = Instant::now();
                if at > now {
                    presenting = wait_until(presenting, at, now);
                    continue;
                }
            }
            // GPU just finished generating `front`: update true GPU-to-GPU interval,
            // anchor remaining pictures to `gpu_now` (before `show_pictures` CPU time
            // so `into_gen` and `into_kept` stay symmetric), and show `Generated(0)`
            // immediately on `present_queue`.
            let gpu_now = front.show_at.unwrap_or_else(Instant::now);
            let by_picture = front.by_picture;
            p.gpu_interval = smooth_gpu_interval(p.gpu_interval, p.last_gpu_ready.replace(gpu_now), gpu_now);
            let pictures = front.pictures.clone();
            let window = front.window;
            let each = front.each;
            p.show_pictures(host, &pictures, window, Shown::Generated(0), (gen_value, by_picture));
            let schedule = build_frame_schedule(gpu_now, p.gpu_interval, each);
            if let Some(front_mut) = p.frames.front_mut() {
                front_mut.started = true;
                front_mut.waiting = schedule;
            }
            continue;
        }

        // Case 2: `Generated(0)` of `front` has been shown; pace remaining
        // `Generated(1..each)` and `Kept`.
        if front.waiting.is_empty() {
            p.frames.pop_front();
            WAITING.notify_all();
            continue;
        }
        // If the NEXT queued frame already finished on GPU, flush `front`'s
        // `Kept` immediately so Frame N+1 is never delayed behind a slow timer.
        if p.frames.len() > 1 {
            // SAFETY: reading fence completion values.
            let (gen_done, made_done) = unsafe { (p.gen_fence.GetCompletedValue(), p.made_fence.GetCompletedValue()) };
            let told = gen_done != u64::MAX && (p.frames[1].start.is_none() || p.tell_made());
            let next = &p.frames[1];
            if !told {
                p.frames.clear();
                p.last_gpu_ready = None;
                WAITING.notify_all();
                continue;
            }
            if next.is_made(gen_done, made_done) && p.even.is_some() {
                // On a clock of its own nothing is let go: what is left of
                // `front` moves closer together where the next would wait long.
                p.tell_made();
                let behind = p.frames.len() >= 3;
                let made = p.frames.get(1).and_then(|f| f.made);
                if let (Some(clock), Some(front), Some(made)) = (&mut p.even, p.frames.front_mut(), made) {
                    clock.next_made(made, behind, &mut front.waiting);
                }
            } else if next.is_due(gen_done, made_done, Instant::now()) {
                if let Some(done) = p.frames.pop_front() {
                    p.finish_frame(host, done);
                    WAITING.notify_all();
                }
                continue;
            }
        }
        let Some(front) = p.frames.front() else { continue };
        let Some(&(due, _)) = front.waiting.front() else { continue };
        let now = Instant::now();
        if due > now {
            presenting = wait_until(presenting, due, now);
            continue;
        }
        let pictures = front.pictures.clone();
        let window = front.window;
        let made = (front.gen_value, front.by_picture);
        let due_pick = p.frames.front_mut().and_then(|f| take_due(&mut f.waiting, now));
        if let Some((shown, skipped)) = due_pick {
            if skipped != 0 {
                DROPPED.fetch_add(skipped, Relaxed);
                p.meter.skipped += skipped;
            }
            let _zone = larp_tracy::zone!("frame generation: show a waiting picture");
            p.show_pictures(host, &pictures, window, shown, made);
            if p.frames.front().is_some_and(|f| f.waiting.is_empty()) {
                p.frames.pop_front();
                WAITING.notify_all();
            }
        }
    }
}

/// Release builds' line of what frame generation did since the last one,
/// beside the line of the times between presents ([`crate::host`]): which
/// kind of trouble a flickering picture is. Title pictures shown late with
/// generated ones let go are pacing (a frame of the title came before its
/// generated ones were all shown); resets and failures are the generator
/// starting over or giving the title's picture alone; missing copies of the
/// colour without the interface are the interface in the generated pictures.
/// Diagnostics builds keep their own fuller line ([`report`]), which takes
/// the same counts.
#[cfg(not(feature = "diagnostics"))]
pub(crate) fn release_line() {
    let take = |v: &AtomicU64| v.swap(0, Relaxed);
    let title = take(&TITLE_FRAMES);
    let each = generated_each();
    let [dlss, fsr, ..] = Generator::ALL.map(|g| g.index());
    let counts = [
        take(&GENERATED[dlss]) + take(&GENERATED[fsr]),
        take(&PRESENTED),
        take(&LATE),
        take(&DROPPED),
        take(&RESETS),
        take(&FAILED[dlss]) + take(&FAILED[fsr]),
        take(&NO_INPUTS),
        take(&NO_CAMERA),
        take(&STEPPED_ASIDE),
    ];
    let gaps = take(&GAP_RESETS);
    vectors::line();
    let (tagged, missing, own_layer) = crate::hudless::take_line_counts();
    if each == 0 && title == 0 {
        return;
    }
    let [generated, presented, late, dropped, resets, failed, no_inputs, no_camera, aside] = counts;
    tracing::info!(
        "frame generation over the same time: {}; {title} frames of the title, {generated} pictures generated, \
         {presented} presented by it; {late} title pictures shown late (the next frame was ready) and {dropped} \
         generated ones let go; {resets} resets ({gaps} after a hitch), {failed} failed, {no_inputs} with no inputs, {no_camera} with no \
         camera, {aside} stepped aside; colour without the interface: {tagged} found, {missing} missing, \
         {own_layer} not needed (the interface was a layer of its own)",
        match (running(), each) {
            (Some(generator), n) if n != 0 => format!("{} {}x", generator.name(), n + 1),
            _ => "off".to_owned(),
        },
    );
}

/// The report's line (diagnostics builds): what was counted since the last;
/// none for a stretch it was off all through.
#[cfg(feature = "diagnostics")]
pub(crate) fn report(frames: f64) {
    vectors::line();
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let seconds = held(&LAST).replace(Instant::now()).map_or(0.0, |last| last.elapsed().as_secs_f64());
    if generated_each() == 0 && TITLE_FRAMES.load(Relaxed) == 0 {
        return;
    }
    let take = |v: &AtomicU64| v.swap(0, Relaxed) as f64;
    let per_second = |v: f64| if seconds > 0.0 { v / seconds } else { 0.0 };
    let [dlss, fsr, mvfg, ditto] = Generator::ALL.map(|g| g.index());
    for (name, index) in [("MVFG", mvfg), ("DittoSR", ditto)] {
        tracing::debug!(
            "  frame generation by {name}: per second {:.1} frames generated; per frame of the title {:.2} failed; \
             since the start {} contexts made",
            per_second(take(&GENERATED[index])),
            take(&FAILED[index]) / frames,
            FEATURES[index].load(Relaxed),
        );
    }
    let (presented, title) = (take(&PRESENTED), take(&TITLE_FRAMES));
    tracing::debug!(
        "  frame generation {}: per second {:.1} frames generated by DLSS and {:.1} by FSR, {:.1} presented by \
         it, {:.1} of the title's frames; per frame of the title {:.2} input copies, {:.2} presented as they are \
         for no submitted dispatch, {:.2} for no camera, {:.2} read back at once, {:.2} failed with DLSS and \
         {:.2} with FSR (generation, feature or list), {:.2} resets, {:.2} of its own pictures shown late (the \
         next frame was there), {:.2} generated pictures let go; {} inputs of lists never submitted; since the \
         start {} DLSS features and {} FSR contexts made, {} input copy pairs",
        match (running(), generated_each()) {
            (Some(generator), n) if n != 0 => format!("{} {}x", generator.name(), n + 1),
            _ => "off".to_owned(),
        },
        per_second(take(&GENERATED[dlss])),
        per_second(take(&GENERATED[fsr])),
        per_second(presented),
        per_second(title),
        take(&COPIED) / frames,
        take(&NO_INPUTS) / frames,
        take(&NO_CAMERA) / frames,
        take(&STEPPED_ASIDE) / frames,
        take(&FAILED[dlss]) / frames,
        take(&FAILED[fsr]) / frames,
        take(&RESETS) / frames,
        take(&LATE) / frames,
        take(&DROPPED) / frames,
        UNSUBMITTED.swap(0, Relaxed),
        FEATURES[dlss].load(Relaxed),
        FEATURES[fsr].load(Relaxed),
        COPIES_MADE.load(Relaxed),
    );
}


/// The frames asked to be generated to each of the title's (0 off, up to
/// five), for Streamline's frame generation (`crate::slfg`), which says
/// itself what the card gives.
pub(crate) fn asked_count() -> u32 {
    asked()
}

/// A frame's inputs for Streamline's frame generation: the copies of its
/// depth and motion vectors and what its constants are made of.
pub(crate) struct ForStreamline {
    pub depth: ID3D12Resource,
    pub vectors: ID3D12Resource,
    pub render: [u32; 2],
    pub vectors_size: [u32; 2],
    projection: StreamlineProjection,
    /// The title's camera of the frame and of the frame before it, when the
    /// viewport record is the camera of the dispatch (#3838).
    camera: Option<StreamlineCamera>,
    jitter: [f32; 2],
    vectors_scale: [f32; 2],
    reset: bool,
    depth_inverted: bool,
    vectors_jittered: bool,
    /// Held until a later present (the copies the tags name).
    pub keep: Box<dyn std::any::Any + Send>,
}

/// The title's camera of a frame given to Streamline, and of the frame given
/// before it (`None`: none was, or that one had no camera).
#[derive(Clone, Copy)]
struct StreamlineCamera {
    view: View,
    earlier: Option<View>,
}

/// The camera of the last frame given to Streamline: `None` when the present
/// before had no usable frame, `Some(None)` when its frame had no camera.
static SL_EARLIER: Mutex<Option<Option<View>>> = Mutex::new(None);

/// `LARP_SLFG_NO_CAMERA=1`: Streamline's frame generation is given identity
/// clip-to-clip transforms and a camera at the origin, as from #590 to
/// v1.3.0-rc.1, whatever the title's camera is.
fn streamline_without_camera() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = larp_core::switch::on("LARP_SLFG_NO_CAMERA");
        if on {
            tracing::info!("Streamline: the title's camera is not given to frame generation (LARP_SLFG_NO_CAMERA)");
        }
        on
    })
}

/// The camera to give Streamline for a frame whose view is `now`, after a
/// frame whose camera was `previous` (see [`SL_EARLIER`]); and whether the
/// history must start anew: the first frame, or a change between the title's
/// camera and none.
fn streamline_camera(previous: Option<Option<View>>, now: Option<View>) -> (Option<StreamlineCamera>, bool) {
    let anew = previous.map(|earlier| earlier.is_some()) != Some(now.is_some());
    (now.map(|view| StreamlineCamera { view, earlier: previous.flatten() }), anew)
}

/// The camera part of Streamline's constants: the projection and its
/// inverse, the two clip-to-clip transforms, the camera in the world, and
/// near, far, field of view and aspect.
struct StreamlineCameraConstants {
    to_clip: [[f32; 4]; 4],
    from_clip: [[f32; 4]; 4],
    clip_to_prev_clip: [[f32; 4]; 4],
    prev_clip_to_clip: [[f32; 4]; 4],
    /// Right, up, forward and position.
    axes: [[f32; 3]; 4],
    near: f32,
    far: f32,
    fov: f32,
    aspect: f32,
}

const IDENTITY: [[f32; 4]; 4] = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];

impl StreamlineCameraConstants {
    /// With the title's camera: its projection and place in the world, and
    /// the transforms between its clip space and the earlier frame's, as
    /// larp's own DLSS frame generation gives NGX (`evaluate`). The title's
    /// vectors include the camera's motion; DLSS-G still reprojects depth
    /// with these, and with identities here every moving camera made what
    /// stands still on screen (a driven car) flicker (#3838). Without a
    /// camera, or without an earlier one: the dispatch's projection and
    /// identities.
    fn of(camera: Option<&StreamlineCamera>, projection: &StreamlineProjection) -> Self {
        let fallback = Self {
            to_clip: projection.to_clip,
            from_clip: projection.from_clip,
            clip_to_prev_clip: IDENTITY,
            prev_clip_to_clip: IDENTITY,
            axes: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [0.0, 0.0, 0.0]],
            near: projection.near,
            far: projection.far,
            fov: projection.fov,
            aspect: projection.aspect,
        };
        let Some(camera) = camera else { return fallback };
        let view = &camera.view;
        let earlier = camera.earlier.as_ref().unwrap_or(view);
        let with_camera = Self {
            to_clip: single(&view.to_clip),
            from_clip: single(&view.from_clip),
            clip_to_prev_clip: single(&view.clip_to_clip_of(earlier)),
            prev_clip_to_clip: single(&earlier.clip_to_clip_of(view)),
            axes: view.axes(),
            near: view.near,
            far: view.far,
            fov: view.fov,
            aspect: view.aspect,
        };
        let finite = [with_camera.to_clip, with_camera.from_clip, with_camera.clip_to_prev_clip, with_camera.prev_clip_to_clip]
            .iter()
            .flatten()
            .flatten()
            .chain(with_camera.axes.iter().flatten())
            .all(|v| v.is_finite());
        if finite { with_camera } else { fallback }
    }
}

struct StreamlineProjection {
    to_clip: [[f32; 4]; 4],
    from_clip: [[f32; 4]; 4],
    near: f32,
    far: f32,
    fov: f32,
    aspect: f32,
}

impl StreamlineProjection {
    fn new(planes: [f32; 2], fov: f32, render: [u32; 2], depth_inverted: bool) -> Option<Self> {
        const FAR_LIMIT: f32 = 1e30;
        // The title can list the two planes in reverse order. Keep the
        // far-plane constant finite when the projection extends to infinity.
        let near = planes[0].min(planes[1]);
        let far = planes[0].max(planes[1]);
        if planes.iter().any(|plane| plane.is_nan())
            || !(0.0 < near && near < far.min(FAR_LIMIT) && 0.01 < fov && fov < 3.1)
            || render.contains(&0)
        {
            return None;
        }
        // Left-handed perspective in Streamline's row-vector layout.
        // Keep intermediate calculations in f64 for close or large planes.
        let aspect = f64::from(render[0]) / f64::from(render[1]);
        let y = 1.0 / (f64::from(fov) * 0.5).tan();
        let x = y / aspect;
        let (n, f) = (f64::from(near), f64::from(far));
        let (a, b) = match (far >= FAR_LIMIT, depth_inverted) {
            (false, false) => (f / (f - n), -n * f / (f - n)),
            (false, true) => (-n / (f - n), n * f / (f - n)),
            (true, false) => (1.0, -n),
            (true, true) => (0.0, n),
        };
        let to_clip = single(&[[x, 0.0, 0.0, 0.0], [0.0, y, 0.0, 0.0], [0.0, 0.0, a, 1.0], [0.0, 0.0, b, 0.0]]);
        let from_clip = single(&[[1.0 / x, 0.0, 0.0, 0.0], [0.0, 1.0 / y, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0 / b], [0.0, 0.0, 1.0, -a / b]]);
        if !to_clip.iter().chain(&from_clip).flatten().all(|v| v.is_finite()) {
            return None;
        }
        Some(Self { to_clip, from_clip, near, far: far.min(FAR_LIMIT), fov, aspect: aspect as f32 })
    }
}

#[cfg(test)]
#[test]
fn streamline_projection_maps_depth_and_inverts_clip_space() {
    let near = 0.2;
    for far in [900.0, f32::INFINITY, f32::MAX] {
        for inverted in [false, true] {
            let planes = if inverted { [far, near] } else { [near, far] };
            let projection = StreamlineProjection::new(planes, 1.0, [2560, 1080], inverted).unwrap();
            let m = projection.to_clip;
            let depth = |z: f32| m[2][2] + m[3][2] / z;
            let near_depth = if inverted { 1.0 } else { 0.0 };
            assert!((depth(near) - near_depth).abs() < 1e-6);
            assert!((depth(far) - (1.0 - near_depth)).abs() < 1e-6);
            assert!((m[1][1] / m[0][0] - 2560.0 / 1080.0).abs() < 1e-6);
            assert!(projection.far.is_finite());

            let to_double = |m: [[f32; 4]; 4]| m.map(|row| row.map(f64::from));
            let round_trip = mul(&to_double(m), &to_double(projection.from_clip));
            for (i, row) in round_trip.iter().enumerate() {
                for (j, value) in row.iter().enumerate() {
                    assert!((value - f64::from(i == j)).abs() < 1e-6);
                }
            }
        }
    }
}

#[cfg(test)]
#[test]
fn streamline_projection_rejects_invalid_inputs() {
    for planes in [[f32::NAN, 20.0], [1.0, f32::NAN], [1.0, 1.0], [0.0, 20.0], [f32::INFINITY; 2]] {
        assert!(StreamlineProjection::new(planes, 1.0, [1280, 720], true).is_none());
    }
    assert!(StreamlineProjection::new([1.0, 20.0], f32::INFINITY, [1280, 720], true).is_none());
    assert!(StreamlineProjection::new([1.0, 20.0], 1.0, [0, 720], true).is_none());
}

/// The inputs of the frame last submitted, taken (each frame's once), for
/// Streamline's frame generation. Consume the frame even with generation off.
pub(crate) fn for_streamline(enabled: bool) -> Option<ForStreamline> {
    let frame = streamline_frame(enabled);
    if frame.is_none() {
        // No frame given: the next one has no earlier camera.
        *held(&SL_EARLIER) = None;
    }
    frame
}

fn streamline_frame(enabled: bool) -> Option<ForStreamline> {
    let inputs = held(&SUBMITTED).take()?;
    if !enabled {
        return None;
    }
    if !input_sizes_fit(inputs.render, inputs.vectors_size, inputs.copies.made_for) {
        return None;
    }
    if !inputs.jitter.iter().chain(&inputs.vectors_scale).all(|v| v.is_finite()) {
        return None;
    }
    let Some(projection) = StreamlineProjection::new(inputs.planes, inputs.fov, inputs.render, inputs.depth_inverted) else {
        NO_CAMERA.fetch_add(1, Relaxed);
        return None;
    };
    let view = if streamline_without_camera() { None } else { inputs.camera.as_ref().and_then(|camera| View::of(camera, &inputs)) };
    let (camera, anew) = streamline_camera(held(&SL_EARLIER).replace(view), view);
    let gap = {
        let (last, usual) = &mut *held(&SL_GAP);
        let now = Instant::now();
        let step = last.replace(now).map_or(Duration::ZERO, |last| now.duration_since(last));
        gap_reset_on() && history_gap(usual, step)
    };
    GAP_RESETS.fetch_add(u64::from(gap), Relaxed);
    TITLE_FRAMES.fetch_add(1, Relaxed);
    Some(ForStreamline {
        depth: inputs.copies.depth.clone(),
        vectors: inputs.copies.vectors.clone(),
        render: inputs.render,
        vectors_size: inputs.vectors_size,
        projection,
        camera,
        jitter: inputs.jitter,
        vectors_scale: inputs.vectors_scale,
        reset: inputs.reset || anew || gap,
        depth_inverted: inputs.depth_inverted,
        vectors_jittered: inputs.vectors_jittered,
        keep: Box::new(inputs.copies.clone()),
    })
}

impl ForStreamline {
    /// Whether the frame's constants are of the title's camera (else of the
    /// dispatch's projection alone, with identity clip-to-clip transforms).
    pub(crate) fn has_camera(&self) -> bool {
        self.camera.is_some()
    }

    /// Streamline's common constants of the frame. The title's vectors
    /// include the camera's motion (`camera_motion_included`); the camera
    /// itself is the title's when there is one ([`StreamlineCameraConstants::of`]).
    pub(crate) fn constants(&self, reset_history: bool) -> crate::slfg::abi::Constants {
        use crate::slfg::abi;
        let scale = |v: f32| if v == 0.0 { 1.0 } else { v };
        let camera = StreamlineCameraConstants::of(self.camera.as_ref(), &self.projection);
        let [right, up, forward, at] = camera.axes;
        abi::Constants {
            base: abi::BaseStructure::new(abi::CONSTANTS, 2),
            camera_view_to_clip: camera.to_clip,
            clip_to_camera_view: camera.from_clip,
            clip_to_lens_clip: IDENTITY,
            clip_to_prev_clip: camera.clip_to_prev_clip,
            prev_clip_to_clip: camera.prev_clip_to_clip,
            jitter_offset: self.jitter,
            mvec_scale: [0, 1].map(|i| scale(self.vectors_scale[i]) / self.vectors_size[i] as f32),
            camera_pinhole_offset: [0.0, 0.0],
            camera_pos: at,
            camera_up: up,
            camera_right: right,
            camera_fwd: forward,
            camera_near: camera.near,
            camera_far: camera.far,
            camera_fov: camera.fov,
            camera_aspect_ratio: camera.aspect,
            motion_vectors_invalid_value: 0.0,
            depth_inverted: abi::boolean(self.depth_inverted),
            camera_motion_included: abi::TRUE,
            motion_vectors_3d: abi::FALSE,
            reset: abi::boolean(self.reset || reset_history),
            orthographic_projection: abi::FALSE,
            motion_vectors_dilated: abi::FALSE,
            motion_vectors_jittered: abi::boolean(self.vectors_jittered),
            min_relative_linear_depth_object_separation: 40.0,
        }
    }
}

#[cfg(test)]
mod streamline_camera_tests {
    use super::{Camera, IDENTITY, StreamlineCameraConstants, StreamlineProjection, View, streamline_camera};

    const NEAR: f32 = 0.2;
    const FAR: f32 = 900.0;
    const FOV_DEGREES: f32 = 60.0;

    /// A camera at `at`, turned by `yaw` radians about its up axis; the
    /// dispatch's depth inverted (its two planes swapped), as the title's.
    fn view(at: [f32; 3], yaw: f32) -> View {
        let (s, c) = yaw.sin_cos();
        let camera = Camera {
            matrix: [[c, 0.0, -s, 0.0], [0.0, 1.0, 0.0, 0.0], [s, 0.0, c, 0.0], [at[0], at[1], at[2], 1.0]],
            near: NEAR,
            far: FAR,
            fov_degrees: FOV_DEGREES,
            aspect: 16.0 / 9.0,
        };
        View::of_dispatch(&camera, [FAR, NEAR], FOV_DEGREES.to_radians(), true).expect("a camera")
    }

    fn projection() -> StreamlineProjection {
        StreamlineProjection::new([FAR, NEAR], FOV_DEGREES.to_radians(), [1280, 720], true).unwrap()
    }

    /// A point of the world in a view's clip space, divided.
    fn seen(view: &View, point: [f64; 3]) -> [f64; 3] {
        let p = [point[0], point[1], point[2], 1.0];
        let through = |m: &[[f64; 4]; 4], v: [f64; 4]| [0, 1, 2, 3].map(|j| (0..4).map(|k| v[k] * m[k][j]).sum::<f64>());
        let clip = through(&view.to_clip, through(&view.from_world, p));
        [clip[0] / clip[3], clip[1] / clip[3], clip[2] / clip[3]]
    }

    fn through(m: &[[f32; 4]; 4], v: [f64; 3]) -> [f64; 3] {
        let p = [v[0], v[1], v[2], 1.0];
        let out = [0, 1, 2, 3].map(|j| (0..4).map(|k| p[k] * f64::from(m[k][j])).sum::<f64>());
        [out[0] / out[3], out[1] / out[3], out[2] / out[3]]
    }

    #[test]
    fn a_moving_camera_gives_streamline_the_transform_between_its_two_frames() {
        // #3838: a point at rest in the world, seen by a camera that moved
        // and turned between two frames.
        let (earlier, now) = (view([10.0, 2.0, 5.0], 0.10), view([10.6, 2.0, 4.1], 0.14));
        let (camera, anew) = streamline_camera(Some(Some(earlier)), Some(now));
        assert!(!anew);
        let constants = StreamlineCameraConstants::of(camera.as_ref(), &projection());
        assert_ne!(constants.clip_to_prev_clip, IDENTITY);
        let point = [12.0, 3.0, -20.0];
        let (was, is) = (seen(&earlier, point), seen(&now, point));
        assert!(is[0].abs() < 1.0 && is[1].abs() < 1.0 && (0.0..1.0).contains(&is[2]), "the point is in view: {is:?}");
        assert!((was[0] - is[0]).abs() > 0.01, "the point moved on screen");
        for (got, want) in through(&constants.clip_to_prev_clip, is).into_iter().zip(was) {
            assert!((got - want).abs() < 1e-3, "clip to earlier clip: {got} for {want}");
        }
        for (got, want) in through(&constants.prev_clip_to_clip, was).into_iter().zip(is) {
            assert!((got - want).abs() < 1e-3, "earlier clip to clip: {got} for {want}");
        }
        // The camera in the world, looking down its negative third axis.
        let [right, up, forward, at] = constants.axes;
        assert_eq!(at, [10.6, 2.0, 4.1]);
        assert_eq!(up, [0.0, 1.0, 0.0]);
        assert!((right[0] - 0.14f32.cos()).abs() < 1e-6 && (forward[2] + 0.14f32.cos()).abs() < 1e-6);
        assert_eq!(constants.to_clip[2][3], -1.0);
        assert_eq!((constants.near, constants.far), (NEAR, FAR));
    }

    #[test]
    fn a_camera_at_rest_gives_streamline_identities() {
        let now = view([1.0, 2.0, 3.0], 0.5);
        let (camera, anew) = streamline_camera(Some(Some(now)), Some(now));
        assert!(!anew);
        let constants = StreamlineCameraConstants::of(camera.as_ref(), &projection());
        for (row, identity) in constants.clip_to_prev_clip.iter().zip(IDENTITY) {
            for (got, want) in row.iter().zip(identity) {
                assert!((got - want).abs() < 1e-4, "{:?}", constants.clip_to_prev_clip);
            }
        }
    }

    #[test]
    fn streamline_history_starts_anew_when_the_camera_comes_or_goes() {
        let now = view([0.0, 0.0, 0.0], 0.0);
        // The first frame after none: no earlier camera, identities, anew.
        let (camera, anew) = streamline_camera(None, Some(now));
        assert!(anew && camera.is_some_and(|c| c.earlier.is_none()));
        let constants = StreamlineCameraConstants::of(camera.as_ref(), &projection());
        assert_eq!(constants.clip_to_prev_clip, IDENTITY);
        assert_eq!(constants.prev_clip_to_clip, IDENTITY);
        // The camera comes, and goes.
        let (camera, anew) = streamline_camera(Some(None), Some(now));
        assert!(anew && camera.is_some_and(|c| c.earlier.is_none()));
        let (camera, anew) = streamline_camera(Some(Some(now)), None);
        assert!(anew && camera.is_none());
        // No camera on either frame: as before, nothing anew.
        let (camera, anew) = streamline_camera(Some(None), None);
        assert!(!anew && camera.is_none());
    }

    #[test]
    fn streamline_without_a_camera_gets_the_dispatch_projection_and_identities() {
        let projection = projection();
        let constants = StreamlineCameraConstants::of(None, &projection);
        assert_eq!(constants.clip_to_prev_clip, IDENTITY);
        assert_eq!(constants.prev_clip_to_clip, IDENTITY);
        assert_eq!(constants.to_clip, projection.to_clip);
        assert_eq!(constants.from_clip, projection.from_clip);
        assert_eq!(constants.axes, [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [0.0, 0.0, 0.0]]);
    }
}

#[cfg(test)]
mod pacing_tests {
    use super::{Duration, Instant, Shown, anchor_wait_cap, build_frame_schedule, clamp_step, fence_reached, smooth_gpu_interval};

    #[test]
    fn fence_reached_rejects_device_removed_sentinel() {
        assert!(fence_reached(0, 0));
        assert!(fence_reached(5, 5));
        assert!(fence_reached(6, 5));
        assert!(!fence_reached(4, 5));
        assert!(!fence_reached(u64::MAX, 5));
        assert!(!fence_reached(u64::MAX, 0));
    }

    #[test]
    fn four_to_six_x_kept_frame_leaves_a_full_present_slot() {
        let ready = Instant::now();
        let step = Duration::from_millis(6);
        for each in 3..=5 {
            let interval = step * (each + 1);
            let schedule = build_frame_schedule(ready, interval, each);
            assert_eq!(schedule.len(), each as usize);
            assert!(schedule.back().copied() == Some((ready + interval - step, Shown::Kept)));
        }
    }

    #[test]
    fn gpu_interval_ema_and_even_frame_schedule() {
        let t0 = Instant::now();
        assert_eq!(smooth_gpu_interval(Duration::from_millis(33), None, t0), Duration::from_millis(33));
        let mut interval = Duration::from_millis(33);
        let mut last = t0;
        for _ in 0..20 {
            let now = last + Duration::from_millis(20);
            interval = smooth_gpu_interval(interval, Some(last), now);
            last = now;
        }
        assert!(
            interval >= Duration::from_millis(19) && interval <= Duration::from_millis(21),
            "expected ~20 ms after convergence, got {interval:?}"
        );
        let sched_2x = build_frame_schedule(t0, Duration::from_millis(20), 1);
        assert_eq!(sched_2x.len(), 1);
        assert!(sched_2x[0].1 == Shown::Kept);
        assert_eq!(sched_2x[0].0.duration_since(t0), Duration::from_millis(10));
        let sched_4x = build_frame_schedule(t0, Duration::from_millis(40), 3);
        assert_eq!(sched_4x.len(), 3);
        assert!(sched_4x[0].1 == Shown::Generated(1));
        assert_eq!(sched_4x[0].0.duration_since(t0), Duration::from_millis(10));
        assert!(sched_4x[1].1 == Shown::Generated(2));
        assert_eq!(sched_4x[1].0.duration_since(t0), Duration::from_millis(20));
        assert!(sched_4x[2].1 == Shown::Kept);
        assert_eq!(sched_4x[2].0.duration_since(t0), Duration::from_millis(30));
        // A single 120 ms stutter outlier is winsorized to +50% before EMA,
        // keeping the smoothed interval bounded instead of stretching slots.
        let before = Duration::from_millis(40);
        let spiked = smooth_gpu_interval(before, Some(t0), t0 + Duration::from_millis(120));
        assert_eq!(spiked, Duration::from_millis(45));
        assert_eq!(super::parse_fg_max_in_flight(None), 2);
        assert_eq!(super::parse_fg_max_in_flight(Some("1")), 1);
        assert_eq!(super::parse_fg_max_in_flight(Some("3")), 3);
        assert_eq!(super::parse_fg_max_in_flight(Some("99")), 3);
        assert_eq!(super::parse_fg_max_in_flight(Some("0")), 1);
    }

    #[test]
    fn a_hitch_starts_the_history_anew_once_and_a_lower_rate_does_not_keep_doing_so() {
        use super::history_gap;
        let ms = Duration::from_millis;
        let mut usual = None;
        assert!(!history_gap(&mut usual, ms(0)));
        assert_eq!(usual, None);
        for _ in 0..8 {
            assert!(!history_gap(&mut usual, ms(16)));
        }
        // Three times the usual step is still the same motion; past it is a hitch.
        assert!(!history_gap(&mut usual.clone(), ms(48)));
        assert!(history_gap(&mut usual, ms(49)));
        // The rate stays there: no other reset.
        for _ in 0..8 {
            assert!(!history_gap(&mut usual, ms(49)));
        }
        assert!(!history_gap(&mut usual, ms(100)));
        assert!(history_gap(&mut usual, ms(101)));
        assert!(!history_gap(&mut usual, ms(16)));
        assert_eq!(usual, Some(ms(16)));
    }

    #[test]
    fn clamp_step_bounds_low_fps_and_spikes() {
        assert_eq!(clamp_step(Duration::from_millis(1)), Duration::from_millis(4));
        assert_eq!(clamp_step(Duration::from_micros(33_333)), Duration::from_micros(33_333));
        assert_eq!(clamp_step(Duration::from_micros(66_667)), Duration::from_micros(66_667));
        assert_eq!(clamp_step(Duration::from_millis(120)), Duration::from_millis(120));
        assert_eq!(clamp_step(Duration::from_millis(250)), Duration::from_millis(160));
    }

    #[test]
    fn anchor_wait_cap_keeps_kept_before_next_present() {
        // 15 FPS (~66.7 ms), 30 FPS (~33.3 ms), 60 FPS (~16.7 ms), and clamped 160 ms.
        for interval in [
            Duration::from_micros(16_667),
            Duration::from_micros(33_333),
            Duration::from_micros(66_667),
            Duration::from_millis(160),
        ] {
            for each in 1..=3 {
                let step = interval / (each + 1);
                let cap = anchor_wait_cap(interval, each);
                let kept_at = step * each + cap;
                assert!(
                    kept_at < interval,
                    "each={each} interval={interval:?}: kept_at={kept_at:?} must stay < interval"
                );
                assert!(cap > Duration::ZERO, "each={each} interval={interval:?}: cap must be positive");
            }
        }
        // Verify concrete 2x caps at 15 FPS and 30 FPS (slot - 1 ms margin).
        assert_eq!(anchor_wait_cap(Duration::from_millis(66), 1), Duration::from_millis(32));
        assert_eq!(anchor_wait_cap(Duration::from_millis(34), 1), Duration::from_millis(16));
        // At 4x (each=3), cap stays below 1/4 interval so 4x never overflows the next present.
        assert_eq!(anchor_wait_cap(Duration::from_millis(64), 3), Duration::from_millis(15));
    }
}

#[cfg(test)]
mod card_time_tests {
    use super::{CARD_KEPT, CARD_SHOWN, Generator, ran_in_order};

    /// The card's time is summed by a mark's name: two kinds of work under
    /// one name are one row, and a name changed changes the rows a report
    /// is read by.
    #[test]
    fn each_generator_and_each_list_of_ours_has_a_card_name_of_its_own() {
        let mut names: Vec<&str> = Generator::ALL.iter().map(|g| g.card_name()).collect();
        names.extend([CARD_KEPT, CARD_SHOWN]);
        let wanted = [
            "layer: DLSS frame generation",
            "layer: FSR frame generation",
            "layer: MVFG frame generation",
            "layer: DittoSR frame generation",
            "layer: frame generation's copies of the title's picture",
            "layer: frame generation's pictures into the window",
        ];
        assert_eq!(names, wanted);
    }

    /// The profiler's row takes zones in the order the card ran them.
    #[test]
    fn lists_that_have_run_land_in_the_order_they_ran() {
        // By place: run fifth, never run, run third, still to run, run fourth.
        let sent = [5, 0, 3, 7, 4];
        assert_eq!(ran_in_order(sent.into_iter(), 6), [2, 4, 0]);
        assert_eq!(ran_in_order(sent.into_iter(), 7), [2, 4, 0, 3]);
        assert_eq!(ran_in_order(sent.into_iter(), 2), [0usize; 0]);
    }
}

#[cfg(test)]
mod barrier_batch_tests {
    use super::*;

    #[test]
    fn batched_fg_barriers_preserve_counts_and_states() {
        let kept = 1u32;
        let over = [2u32, 3];
        let generated = [4u32, 5];
        let hudless = 6u32;
        let record = |r: &u32, before, after| (*r, before, after);

        let pre_copy = pre_copy_barriers_with(&kept, &over, record);
        assert_eq!(
            pre_copy,
            vec![
                (kept, PICTURE_REST, D3D12_RESOURCE_STATE_COPY_DEST),
                (over[0], OVER_REST, D3D12_RESOURCE_STATE_COPY_DEST),
                (over[1], OVER_REST, D3D12_RESOURCE_STATE_COPY_DEST),
            ]
        );

        let pre_fg_no_feat = pre_fg_barriers_with(&kept, &over, &generated, false, Some(&hudless), record);
        assert_eq!(
            pre_fg_no_feat,
            vec![
                (over[0], D3D12_RESOURCE_STATE_COPY_DEST, OVER_REST),
                (over[1], D3D12_RESOURCE_STATE_COPY_DEST, OVER_REST),
                (kept, D3D12_RESOURCE_STATE_COPY_DEST, PICTURE_REST),
            ]
        );

        let pre_fg = pre_fg_barriers_with(&kept, &over, &generated, true, Some(&hudless), record);
        assert_eq!(
            pre_fg,
            vec![
                (over[0], D3D12_RESOURCE_STATE_COPY_DEST, OVER_REST),
                (over[1], D3D12_RESOURCE_STATE_COPY_DEST, OVER_REST),
                (kept, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE),
                (generated[0], PICTURE_REST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS),
                (generated[1], PICTURE_REST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS),
                (hudless, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE),
            ]
        );

        let post_fg = post_fg_barriers_with(&kept, &generated, true, Some(&hudless), record);
        assert_eq!(
            post_fg,
            vec![
                (generated[0], D3D12_RESOURCE_STATE_UNORDERED_ACCESS, PICTURE_REST),
                (generated[1], D3D12_RESOURCE_STATE_UNORDERED_ACCESS, PICTURE_REST),
                (hudless, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_COPY_DEST),
                (kept, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE, PICTURE_REST),
            ]
        );
    }
}

#[cfg(test)]
mod fg_queue_tests {
    use super::*;
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
    use windows::Win32::Graphics::Direct3D12::{
        D3D12CreateDevice, D3D12GetDebugInterface, ID3D12CommandAllocator, ID3D12CommandQueue, ID3D12Debug,
        ID3D12Device, ID3D12InfoQueue, D3D12_COMMAND_QUEUE_DESC, D3D12_MESSAGE_SEVERITY_ERROR,
        D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
    };
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory2, IDXGIAdapter, IDXGIFactory4, DXGI_CREATE_FACTORY_FLAGS};

    #[test]
    fn picture_rest_is_compute_legal_and_phases_split() {
        assert_eq!(PICTURE_REST.0 & D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE.0, 0);
        assert_ne!(PICTURE_DRAWN.0 & D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE.0, 0);
        assert_eq!(PICTURE_DRAWN.0 & PICTURE_REST.0, PICTURE_REST.0);
        assert!(Phase::Both.copies() && Phase::Both.evaluates());
        assert!(Phase::Copies.copies() && !Phase::Copies.evaluates());
        let all = Phase::Evaluation { first: 1, last: 3 };
        assert!(!all.copies() && all.evaluates());
        assert_eq!((all.pictures(3), Phase::Both.pictures(3)), (1..=3, 1..=3));
        assert_eq!(Phase::Evaluation { first: 2, last: 2 }.pictures(3), 2..=2);
    }

    /// One list for each picture leaves every texture where one list for all
    /// leaves it, each moved once.
    #[test]
    fn lists_by_picture_move_every_texture_once() {
        let whole = post_fg_barriers_with(&0u8, [&1u8, &2, &3], true, Some(&4), |t, from, to| (*t, from.0, to.0));
        let single: Vec<_> = [1u8, 2, 3]
            .iter()
            .flat_map(|g| post_fg_barriers_with(&0u8, [g], *g == 3, Some(&4), |t, from, to| (*t, from.0, to.0)))
            .collect();
        assert_eq!(single, whole);
    }

    #[test]
    fn each_pictures_value_lies_between_its_sets_and_the_nexts() {
        for set in 1..5u64 {
            let values: Vec<u64> = (1..=MOST_GENERATED).map(|k| made_value(set, k)).collect();
            assert!(values.is_sorted_by(|a, b| a < b));
            assert!(values[0] > made_value(set - 1, MOST_GENERATED));
        }
    }

    /// Errors the debug layer stored, after recording `states` (from, to)
    /// for fresh textures on a COMPUTE list and running it on a COMPUTE queue.
    unsafe fn compute_list_errors(device: &ID3D12Device, states: &[(D3D12_RESOURCE_STATES, D3D12_RESOURCE_STATES)]) -> u64 {
        unsafe {
            let info: ID3D12InfoQueue = device.cast().expect("the debug layer's info queue");
            info.ClearStoredMessages();
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: 64,
                Height: 64,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM,
                SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                ..Default::default()
            };
            let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
            let textures: Vec<ID3D12Resource> = states
                .iter()
                .map(|(from, _)| {
                    let mut made: Option<ID3D12Resource> = None;
                    device
                        .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, *from, None, &mut made)
                        .expect("a texture");
                    made.expect("a texture")
                })
                .collect();
            let queue: ID3D12CommandQueue = device
                .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_COMPUTE, ..Default::default() })
                .expect("a compute queue");
            let allocator: ID3D12CommandAllocator =
                device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COMPUTE).expect("an allocator");
            let list: ID3D12GraphicsCommandList =
                device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COMPUTE, &allocator, None).expect("a list");
            let barriers: Vec<_> = textures.iter().zip(states).map(|(t, (from, to))| transition(t, *from, *to)).collect();
            list.ResourceBarrier(&barriers);
            let closed = list.Close().is_ok();
            if closed {
                queue.ExecuteCommandLists(&[Some(list.cast().expect("a command list"))]);
                let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).expect("a fence");
                queue.Signal(&fence, 1).expect("a signal");
                while fence.GetCompletedValue() < 1 {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
            }
            let errors = (0..info.GetNumStoredMessages())
                .filter(|&i| {
                    let mut len = 0usize;
                    let _ = info.GetMessage(i, None, &mut len);
                    let mut bytes = vec![0u8; len.max(1)];
                    let message = bytes.as_mut_ptr().cast::<windows::Win32::Graphics::Direct3D12::D3D12_MESSAGE>();
                    info.GetMessage(i, Some(message), &mut len).is_ok() && (*message).Severity == D3D12_MESSAGE_SEVERITY_ERROR
                })
                .count() as u64;
            errors + u64::from(!closed)
        }
    }

    /// The barriers the evaluation on frame generation's own compute queue
    /// records (`post_fg_barriers`, with a colour without the interface) are
    /// accepted on a COMPUTE list by the D3D12 debug layer on WARP; a move to
    /// the pixel shader's read (the rest before 1.3.47) is refused, so the
    /// check sees what it checks for.
    #[test]
    #[ignore = "WARP with the D3D12 debug layer (Graphics Tools); run by name"]
    fn evaluation_barriers_are_legal_on_a_compute_list() {
        // SAFETY: plain D3D12 creation calls; the debug layer is enabled
        // before the device is made.
        unsafe {
            let mut debug: Option<ID3D12Debug> = None;
            D3D12GetDebugInterface(&mut debug).expect("the D3D12 debug layer (install Graphics Tools)");
            debug.expect("the debug interface").EnableDebugLayer();
            let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).expect("a DXGI factory");
            let adapter: IDXGIAdapter = factory.EnumWarpAdapter().expect("the WARP adapter");
            let mut device: Option<ID3D12Device> = None;
            D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut device).expect("a WARP device");
            let device = device.expect("a WARP device");
            let ours: Vec<(D3D12_RESOURCE_STATES, D3D12_RESOURCE_STATES)> =
                post_fg_barriers_with(&0u8, [&1u8, &2u8, &3u8], true, Some(&4u8), |_, from, to| (from, to));
            assert_eq!(compute_list_errors(&device, &ours), 0, "the evaluation's barriers on a compute list: {ours:?}");
            let old_rest = D3D12_RESOURCE_STATES(D3D12_RESOURCE_STATE_COPY_SOURCE.0 | D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE.0);
            let refused = compute_list_errors(&device, &[(D3D12_RESOURCE_STATE_UNORDERED_ACCESS, old_rest)]);
            assert!(refused > 0, "the debug layer did not refuse a pixel-shader state on a compute list");
        }
    }
}

/// NGX's frame generation while a mod draws over the game the way VISE does:
/// `Present`, `Present1` and `ExecuteCommandLists` replaced in the tables that
/// every swap chain and queue of the process shares.
///
/// VISE leaves those tables alone where it finds frame generation, since
/// Streamline's (VODKA's) turns itself off when they are changed, and then
/// draws nothing at all. Ours asks NGX itself and presents through a plain
/// swap chain; this is what says it may be told to draw (`apps/larp`
/// `mod_vise`).
#[cfg(test)]
mod mod_overlay_tests {
    use super::*;
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R16G16_FLOAT, DXGI_FORMAT_R32_FLOAT, DXGI_FORMAT_R8G8B8A8_UNORM};
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, DXGI_PRESENT, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_DISCARD,
        DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIFactory4,
    };
    use windows_sys::Win32::System::Memory::{PAGE_READWRITE, VirtualProtect};
    use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_OVERLAPPEDWINDOW};
    use windows::core::{HRESULT, w};

    type Present = unsafe extern "system" fn(*mut c_void, u32, u32) -> HRESULT;
    type Execute = unsafe extern "system" fn(*mut c_void, u32, *const *mut c_void);

    static REAL_PRESENT: OnceLock<Present> = OnceLock::new();
    static REAL_EXECUTE: OnceLock<Execute> = OnceLock::new();
    static PRESENTS: AtomicU32 = AtomicU32::new(0);
    /// The queues the hook saw, in order.
    static SEEN: Mutex<Vec<usize>> = Mutex::new(Vec::new());

    unsafe extern "system" fn present(this: *mut c_void, interval: u32, flags: u32) -> HRESULT {
        PRESENTS.fetch_add(1, Relaxed);
        // SAFETY: the function this one stands in for.
        unsafe { REAL_PRESENT.get().unwrap()(this, interval, flags) }
    }

    unsafe extern "system" fn execute(this: *mut c_void, count: u32, lists: *const *mut c_void) {
        SEEN.lock().unwrap().push(this as usize);
        // SAFETY: the function this one stands in for.
        unsafe { REAL_EXECUTE.get().unwrap()(this, count, lists) }
    }

    /// Replaces entry `slot` of `object`'s table for the whole process.
    unsafe fn replace(object: *mut c_void, slot: usize, with: usize) -> usize {
        // SAFETY: a live COM object's table, writable while it is changed.
        unsafe {
            let entry = (*object.cast::<*mut usize>()).add(slot);
            let mut old = 0;
            assert_ne!(VirtualProtect(entry.cast(), 8, PAGE_READWRITE, &mut old), 0, "a writable table");
            let real = entry.replace(with);
            VirtualProtect(entry.cast(), 8, old, &mut old);
            real
        }
    }

    fn picture(size: [u32; 2], format: DXGI_FORMAT, state: D3D12_RESOURCE_STATES) -> ID3D12Resource {
        texture(
            &D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: u64::from(size[0]),
                Height: size[1],
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS
                    | windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
                ..Default::default()
            },
            state,
        )
        .expect("a texture")
    }

    fn wait(fence: &ID3D12Fence, value: u64) {
        let until = Instant::now() + Duration::from_secs(20);
        // SAFETY: our fence.
        while unsafe { fence.GetCompletedValue() } < value {
            assert!(Instant::now() < until, "the card did not finish");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    #[ignore = "an NVIDIA card with DLSS-G: LARP_DLSS_PATH=<folder of nvngx_dlssg.dll>; run by name"]
    fn dlss_generates_while_a_mod_holds_the_shared_tables() {
        const RENDER: [u32; 2] = [640, 360];
        const SHOWN: [u32; 2] = [1280, 720];
        let format = DXGI_FORMAT_R8G8B8A8_UNORM;
        let host = crate::host::host().expect("the host device");
        // SAFETY: plain D3D12 and DXGI calls on objects this test makes and
        // keeps until the card has finished with them.
        unsafe {
            let window = CreateWindowExW(
                WINDOW_EX_STYLE(0), w!("STATIC"), w!("larp test"), WS_OVERLAPPEDWINDOW, 0, 0, 1280, 720, None, None, None, None,
            )
            .expect("a window");
            let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).expect("a factory");
            let fence: ID3D12Fence = host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).expect("a fence");
            let queue: windows::Win32::Graphics::Direct3D12::ID3D12CommandQueue = host
                .device
                .CreateCommandQueue(&windows::Win32::Graphics::Direct3D12::D3D12_COMMAND_QUEUE_DESC::default())
                .expect("a queue");
            let chain: IDXGISwapChain3 = factory
                .CreateSwapChainForHwnd(
                    &queue,
                    window,
                    &DXGI_SWAP_CHAIN_DESC1 {
                        Width: SHOWN[0],
                        Height: SHOWN[1],
                        Format: format,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                        BufferCount: 3,
                        SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                        ..Default::default()
                    },
                    None,
                    None,
                )
                .expect("a swap chain")
                .cast()
                .expect("a swap chain");

            // As VISE: before the generator is loaded, and kept for the run.
            let _ = REAL_PRESENT.set(std::mem::transmute::<usize, Present>(replace(chain.as_raw(), 8, present as *const () as usize)));
            let _ = REAL_EXECUTE.set(std::mem::transmute::<usize, Execute>(replace(queue.as_raw(), 10, execute as *const () as usize)));

            println!("{}", crate::dlss::prepare().expect("DLSS"));
            let count = std::env::var("LARP_TEST_FG").ok().and_then(|v| v.parse().ok()).unwrap_or(3u32);
            let allocator: ID3D12CommandAllocator = host.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
            let list: ID3D12GraphicsCommandList =
                host.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).unwrap();
            let made = (SHOWN[0], SHOWN[1], format.0);
            let feature = make_ngx(&list, made, RENDER, true).expect("NGX makes the feature with the tables changed");
            let ngx = crate::dlss::ngx().unwrap();

            let target = windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_STATE_RENDER_TARGET;
            let read = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
            let pictures = Pictures {
                kept: picture(SHOWN, format, read),
                generated: (0..count).map(|_| picture(SHOWN, format, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)).collect(),
                over: Vec::new(),
                made_for: made,
                over_for: Vec::new(),
            };
            let camera = Camera {
                matrix: [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]],
                near: 0.1,
                far: 1000.0,
                fov_degrees: 60.0,
                aspect: 16.0 / 9.0,
            };
            let copies = Arc::new(InputCopies {
                depth: picture(RENDER, DXGI_FORMAT_R32_FLOAT, read),
                vectors: picture(RENDER, DXGI_FORMAT_R16G16_FLOAT, read),
                made_for: [(640, 360, DXGI_FORMAT_R32_FLOAT.0), (640, 360, DXGI_FORMAT_R16G16_FLOAT.0)],
            });
            let inputs = Inputs {
                copies: copies.clone(),
                render: RENDER,
                vectors_size: RENDER,
                vectors_scale: [1.0, 1.0],
                jitter: [0.0, 0.0],
                reset: false,
                planes: [0.1, 1000.0],
                fov: 60f32.to_radians(),
                depth_inverted: true,
                vectors_jittered: false,
                vectors_at_output: false,
                camera: None,
            };
            let view = View::of(&camera, &inputs).expect("a camera");
            let same = single(&[[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]]);

            let heap: windows::Win32::Graphics::Direct3D12::ID3D12DescriptorHeap = host
                .device
                .CreateDescriptorHeap(&windows::Win32::Graphics::Direct3D12::D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: windows::Win32::Graphics::Direct3D12::D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                    NumDescriptors: 3,
                    ..Default::default()
                })
                .unwrap();
            let step = host.device.GetDescriptorHandleIncrementSize(windows::Win32::Graphics::Direct3D12::D3D12_DESCRIPTOR_HEAP_TYPE_RTV);
            let first = heap.GetCPUDescriptorHandleForHeapStart();
            let at = |i: usize| windows::Win32::Graphics::Direct3D12::D3D12_CPU_DESCRIPTOR_HANDLE { ptr: first.ptr + i * step as usize };
            let filled = [&pictures.kept, &copies.depth, &copies.vectors];
            for (i, texture) in filled.into_iter().enumerate() {
                host.device.CreateRenderTargetView(texture, None, at(i));
            }
            // A picture all of one colour that does not move: so is what is
            // generated between two of them.
            const COLOUR: [f32; 4] = [0.8, 0.4, 0.2, 1.0];
            let mut value = 0;
            let mut results = Vec::new();
            for frame in 0..4 {
                if frame != 0 {
                    allocator.Reset().unwrap();
                    list.Reset(&allocator, None).unwrap();
                }
                for texture in filled {
                    list.ResourceBarrier(&[transition(texture, read, target)]);
                }
                list.ClearRenderTargetView(at(0), &COLOUR, None);
                list.ClearRenderTargetView(at(1), &[0.01; 4], None);
                list.ClearRenderTargetView(at(2), &[0.0; 4], None);
                for texture in filled {
                    list.ResourceBarrier(&[transition(texture, target, read)]);
                }
                for index in 1..=count {
                    let e = Evaluation {
                        feature: &feature, pictures: &pictures, inputs: &inputs, view: &view, clip_to_earlier: same,
                        earlier_to_clip: same, reset: frame == 0, count, hudless: None,
                    };
                    results.push(evaluate(&list, &e, index));
                }
                list.Close().unwrap();
                crate::queues::run(&queue, &[Some(list.cast().unwrap())]);
                value += 1;
                queue.Signal(&fence, value).unwrap();
                wait(&fence, value);
                chain.Present(0, DXGI_PRESENT(0)).ok().unwrap();
            }
            println!("evaluations {}: {}", results.len(), results.iter().map(|&r| result_text(r)).collect::<Vec<_>>().join(", "));
            assert!(results.iter().all(|&r| succeeded(r)), "an evaluation was refused");
            assert_eq!(PRESENTS.load(Relaxed), 4, "the mod's Present saw every present");

            // The generated pictures, read back.
            use windows::Win32::Graphics::Direct3D12::*;
            let row = (SHOWN[0] * 4).next_multiple_of(256);
            let mut back: Option<ID3D12Resource> = None;
            host.device
                .CreateCommittedResource(
                    &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() },
                    D3D12_HEAP_FLAG_NONE,
                    &D3D12_RESOURCE_DESC {
                        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                        Width: u64::from(row * SHOWN[1] * count),
                        Height: 1,
                        DepthOrArraySize: 1,
                        MipLevels: 1,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                        ..Default::default()
                    },
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    None,
                    &mut back,
                )
                .unwrap();
            let back = back.unwrap();
            allocator.Reset().unwrap();
            list.Reset(&allocator, None).unwrap();
            for (i, texture) in pictures.generated.iter().enumerate() {
                list.ResourceBarrier(&[transition(texture, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
                let to = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(&back),
                    Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                        PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                            Offset: i as u64 * u64::from(row * SHOWN[1]),
                            Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: format, Width: SHOWN[0], Height: SHOWN[1], Depth: 1, RowPitch: row },
                        },
                    },
                };
                let from = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(texture),
                    Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
                };
                list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
            }
            list.Close().unwrap();
            // Seen: this queue stands for the presents' here.
            SEEN.lock().unwrap().clear();
            queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
            assert_eq!(*SEEN.lock().unwrap(), [queue.as_raw() as usize]);
            value += 1;
            queue.Signal(&fence, value).unwrap();
            wait(&fence, value);
            let mut data = std::ptr::null_mut();
            back.Map(0, None, Some(&mut data)).unwrap();
            for i in 0..count as usize {
                let middle = i * (row * SHOWN[1]) as usize + (row * SHOWN[1] / 2) as usize + SHOWN[0] as usize * 2;
                let pixel = std::slice::from_raw_parts(data.cast::<u8>().add(middle), 3);
                println!("generated {}: {pixel:?}", i + 1);
                assert!(pixel.iter().zip([204u8, 102, 51]).all(|(a, b)| a.abs_diff(b) <= 4), "not the picture: {pixel:?}");
            }

            // The host's own queue is not among those the mod sees.
            SEEN.lock().unwrap().clear();
            allocator.Reset().unwrap();
            list.Reset(&allocator, None).unwrap();
            list.Close().unwrap();
            host.run_own(&list, &fence, value + 1).unwrap();
            wait(&fence, value + 1);
            assert!(SEEN.lock().unwrap().is_empty(), "the mod saw the graphics queue");
            host.run_on_present_queue(&list, None, &fence, value + 2).unwrap();
            wait(&fence, value + 2);
            assert_eq!(SEEN.lock().unwrap().len(), 1, "the mod did not see the presents' queue");

            (ngx.release)(feature.handle as *mut c_void);
            let _ = DestroyWindow(window);
        }
    }
}
