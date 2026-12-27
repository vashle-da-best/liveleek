//! The empty seat (`LARP_PATH_TRACING=lite`, off by default): the first step
//! of a light of our own in place of the title's probes. No ray is traced
//! here yet. The title's passes named by `LARP_PT_LEAVE_OUT` are not sent,
//! and where the last of them, [`PLACE`], hands the light over, one pass of
//! ours writes the same pictures with a flat light. What that frees on the
//! card, and whether anything else needs those passes, is all it is to show.
//!
//! **What is done with a picture** is decided by [`Decider`] when its
//! programs come by, in the lists' order. The title's whole chain is sent
//! until [`Decider::wanted`] pictures in a row had every program in its place
//! and every view. From then on the named programs are left out and ours
//! takes the last one's place. Anything unexpected ends that: the first
//! passes of the chain are sent again while the light still is ours, and only
//! then its end, so that no picture is made of half a chain.
//!
//! What is wrong with a picture shows where the light is handed over, and by
//! then its first passes were already left out. So a picture with a fault is
//! the title's own only while the title's chain is sent anyway. In the first
//! one after ours ran, and in those that wait for the first passes, ours is
//! written if it can be; if not, nothing is, and the picture has the light of
//! the one before. The log counts these as "with neither".
//!
//! **How ours is recorded.** The title's program is bound as always, which
//! puts the pictures it writes into unordered access and notes them as
//! written, and only its `Dispatch` is replaced: ours has the same root
//! signature and reads the same tables, so nothing but the pipeline changes.
//! The flags that choose the plain or the packed pictures lie on the card;
//! the shader reads them.
//!
//! The title's own clears of its counts (`570f1473f4641b30`,
//! `df93b9fe80e2b9c2`, `76fdb58dbf701cbe`, `cc6c9f45e334afb7`) are not among
//! [`PROGRAMS`] and always sent: later passes run from those counts.

use crate::descriptor::View;
use crate::host::HostList;
use larp_shader::ResourceType;
use std::ffi::OsStr;
use std::sync::{Mutex, OnceLock};
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

// ----------------------------------------------------------------------------
// The switches, read once at the start

const MODE: &str = "LARP_PATH_TRACING";
const LEAVE: &str = "LARP_PT_LEAVE_OUT";
const DIFFUSE: &str = "LARP_PT_DIFFUSE";

/// `LARP_PT_LEAVE_OUT`: how much of the title's chain is not sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Grade {
    /// Nothing: ours is recorded behind the title's, for what it costs itself.
    Nothing,
    Gather,
    Filters,
    /// All but the passes that make the title's world cache its requests.
    Asks,
    All,
}

impl Grade {
    const WORDS: [&str; 5] = ["0", "gather", "filters", "asks", "all"];

    fn parse(value: Option<&OsStr>) -> Grade {
        match value.filter(|v| !v.to_string_lossy().trim().is_empty()) {
            None => Grade::All,
            some => match larp_core::switch::word_in(LEAVE, some, &Grade::WORDS) {
                Some("gather") => Grade::Gather,
                Some("filters") => Grade::Filters,
                Some("asks") => Grade::Asks,
                Some("all") => Grade::All,
                // (An unknown word leaves nothing out, and was warned of.)
                _ => Grade::Nothing,
            },
        }
    }

    /// Whether passes of `group` are left out.
    fn leaves(self, group: Group) -> bool {
        self >= match group {
            Group::Gather => Grade::Gather,
            Group::Filter => Grade::Filters,
            Group::Hit => Grade::Asks,
            Group::Ask => Grade::All,
        }
    }

    /// The programs left out, one bit for each of [`PROGRAMS`].
    fn named(self) -> u32 {
        PROGRAMS.iter().enumerate().filter(|(_, p)| self.leaves(p.2)).map(|(i, _)| 1 << i).sum()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Settings {
    grade: Grade,
    /// `LARP_PT_DIFFUSE=flat`; `0` writes nothing of ours, so nothing of the
    /// title's is left out either: its own picture, with the same counts.
    flat: bool,
}

/// What the switches ask for; none with the mode off.
fn parse(mode: Option<&OsStr>, leave: Option<&OsStr>, diffuse: Option<&OsStr>) -> Option<Settings> {
    if larp_core::switch::word_in(MODE, mode, &["lite", "off", "0"]) != Some("lite") {
        return None;
    }
    let flat = match diffuse.filter(|v| !v.to_string_lossy().trim().is_empty()) {
        None => true,
        some => larp_core::switch::word_in(DIFFUSE, some, &["flat", "0"]) == Some("flat"),
    };
    Some(Settings { grade: Grade::parse(leave), flat })
}

fn settings() -> Option<Settings> {
    static SETTINGS: OnceLock<Option<Settings>> = OnceLock::new();
    *SETTINGS.get_or_init(|| {
        let [mode, leave, diffuse] = [MODE, LEAVE, DIFFUSE].map(std::env::var_os);
        let set = parse(mode.as_deref(), leave.as_deref(), diffuse.as_deref())?;
        let named = match set.grade {
            Grade::Nothing => 0,
            _ if !set.flat => 0,
            grade => grade.named() | PLACE_BIT,
        };
        tracing::info!(
            "{MODE}=lite, {LEAVE}={}, {DIFFUSE}={}: {}; left out: {}; Ray Reconstruction stays off{}",
            Grade::WORDS[set.grade as usize],
            if set.flat { "flat" } else { "0" },
            if set.flat { "a flat light of our own in place of the title's probes" } else { "the title's own light, counted" },
            names(named),
            if larp_core::switch::on("LARP_RAY_RECONSTRUCTION") { " though it is asked for" } else { "" },
        );
        Some(set)
    })
}

/// Whether the mode is on, for the whole run. Ray Reconstruction is off then
/// (`crate::dlss`, `crate::pager`).
#[inline]
pub(crate) fn on() -> bool {
    settings().is_some()
}

// ----------------------------------------------------------------------------
// The title's programs

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Group {
    /// The light of a pixel from the probes around it.
    Gather,
    /// The probes' join and filters.
    Filter,
    /// The probes' own hits and misses.
    Hit,
    /// The probes' placing, ray lists and trace, which also ask the title's
    /// world cache for the light where rays arrive.
    Ask,
}

/// The passes that may be left out, in the frame's order: each with its name
/// in the title and its group.
const PROGRAMS: [(&str, &str, Group); 14] = [
    ("af702fa3ced4e6be", "DownsampleDepthCoordMinMaxBuffer", Group::Ask),
    ("b538852f58c99307", "ActivateProbes", Group::Ask),
    ("39f0e9aeb156a61c", "ActivateRays", Group::Ask),
    ("cb6adcc6da2613ff", "EvaluateRayRequests_RayBinning", Group::Ask),
    ("66d8f8f6a74feddb", "GenerateRayBins", Group::Ask),
    ("f22a76fcb967ee59", "TraceRays", Group::Ask),
    ("ffdb43445541c981", "GenerateShaderBins", Group::Hit),
    ("b48d48f8304e5bd3", "RayMiss", Group::Hit),
    ("6bb493a39685ddcc", "Inject", Group::Filter),
    ("8cb27ccf2d50c606", "RadianceSpatialFilter", Group::Filter),
    ("51b2cf55e244b3f5", "ResponsivenessSpatialFilter", Group::Filter),
    ("17e736204a05a105", "PrefilterRadianceMips", Group::Filter),
    ("2dc364df5d3278b8", "FinalGather_0_1_1_0", Group::Gather),
    ("940c2635dc1312f4", "FinalGather_1_1_1_0", Group::Gather),
];
/// The two gathers' bits: they come right before [`PLACE`], in its list.
const GATHERS: u32 = 0b11 << 12;
/// The program that hands the light over: `CS_ScreenProbes_TemporalResolve_ReflectiveCaustics`.
const PLACE: &str = "34fb51b8a0312e82";
/// Its bit beside those of [`PROGRAMS`].
const PLACE_BIT: u32 = 1 << PROGRAMS.len();

/// What one of the title's programs is to this mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// One of [`PROGRAMS`].
    Named(usize),
    /// [`PLACE`].
    Place,
    /// Another variant of it: its pictures lie elsewhere in its tables, so
    /// ours cannot take its place.
    Sibling,
}

/// The step the program `hash` is; `resolve`: it carries the name of the
/// probes' temporal pass (`crate::ambient::Role::Resolve`).
pub(crate) fn step(hash: &str, resolve: bool) -> Option<Step> {
    if hash == PLACE {
        return Some(Step::Place);
    }
    match PROGRAMS.iter().position(|p| p.0 == hash) {
        Some(i) => Some(Step::Named(i)),
        None => resolve.then_some(Step::Sibling),
    }
}

/// The names of the programs of `bits`.
fn names(bits: u32) -> String {
    let all = PROGRAMS.iter().map(|p| (p.0, p.1)).chain([(PLACE, "TemporalResolve")]);
    let some: Vec<_> = all.enumerate().filter(|(i, _)| bits >> i & 1 != 0).map(|(_, (h, n))| format!("{n} {h}")).collect();
    if some.is_empty() { "none".to_owned() } else { some.join(", ") }
}

// ----------------------------------------------------------------------------
// The decision

/// What becomes of a dispatch of the title's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Take {
    Send,
    Leave,
    /// Bind it, and dispatch ours in its place.
    Ours,
    /// Send it, and ours behind it.
    Behind,
}

/// Why a picture is not ours, or is the last one that is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Why {
    /// A view of the hand-over program is not there or does not fit.
    View,
    /// Ours has no pipeline.
    Pipeline,
    /// It came by an indirect dispatch.
    Indirect,
    /// Another variant of the hand-over program came.
    Sibling,
    /// A program that would be left out did not come.
    Missing,
    /// The gathers did not come before it in its list.
    Order,
    /// Gathers were left out and no hand-over came.
    NoPlace,
    /// The title's program could not be bound.
    Unbound,
}
const WHYS: [&str; 8] = [
    "a view missing or of another size",
    "no pipeline of ours",
    "handed over by an indirect dispatch",
    "another variant of the hand-over program",
    "a program of the chain did not come",
    "the gathers not before it in its list",
    "gathers without a hand-over",
    "the hand-over program not bound",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// The title's chain is sent; so many good pictures in a row.
    Title(u32),
    Ours,
    /// So many more pictures of ours, while the title's first passes are
    /// already sent again: its end is not sent before they have run. (Not
    /// where only the gathers are left out: those passes never stopped.)
    Back(u32),
}

/// The gathers seen in a list since its last hand-over.
#[derive(Clone, Copy)]
struct Open {
    list: u64,
    seen: u32,
    left: bool,
}

/// Good pictures in a row before ours takes over, at first and at most.
const GOOD: u32 = 3;
const GOOD_MOST: u32 = 960;
/// Pictures of ours in a row without a fault after which the wait is as short
/// as at first again: a load or a cut now and then is no reason to spend a
/// flight on the title's passes.
const STEADY: u32 = 300;
/// Pictures of ours after something unexpected: the probes' lists are
/// recorded beside those of the picture before, so one is too few.
const BACK: u32 = 3;
/// Gathers left out without a hand-over before ours ends, and three times as
/// many before the gathers are sent again, if there still is none: the title's
/// first passes run in between, for [`BACK`] pictures and more even with two
/// views in each.
const LOST: u32 = 6;

/// What is counted between two lines of the log.
#[derive(Default)]
struct Tally {
    left: [u32; PROGRAMS.len() + 1],
    ours: u32,
    behind: u32,
    title: u32,
    /// Neither the title's nor ours could be recorded.
    none: u32,
    why: [u32; WHYS.len()],
    /// The programs that did not come ([`Why::Missing`]).
    missing: u32,
    /// The hand-overs under one frame number: that number, how many, and the
    /// most so far.
    frame: (u64, u32),
    most: u32,
}

struct Decider {
    set: Settings,
    phase: Phase,
    /// Good pictures wanted; doubled each time ours has to end, and as at
    /// first after [`STEADY`].
    wanted: u32,
    /// Pictures of ours without a fault since it took over.
    steady: u32,
    /// The programs seen since the last hand-over, and before it back to the
    /// one before: lists of two pictures may be recorded side by side.
    seen: [u32; 2],
    open: Vec<Open>,
    /// Gathers left out since the last hand-over.
    lost: u32,
    tally: Tally,
}

impl Decider {
    fn new(set: Settings) -> Decider {
        Decider {
            set,
            phase: Phase::Title(0),
            wanted: GOOD,
            steady: 0,
            seen: [0; 2],
            open: Vec::new(),
            lost: 0,
            tally: Tally::default(),
        }
    }

    /// One of [`PROGRAMS`] comes by in `list`.
    fn named(&mut self, list: u64, i: usize) -> Take {
        let group = PROGRAMS[i].2;
        self.seen[0] |= 1 << i;
        let mut leave = self.set.grade.leaves(group)
            && match self.phase {
                Phase::Title(_) => false,
                Phase::Ours => true,
                Phase::Back(_) => group == Group::Gather,
            };
        if group == Group::Gather {
            if leave && self.lost >= if self.phase == Phase::Ours { LOST } else { 3 * LOST } {
                if self.phase == Phase::Ours {
                    self.give_up(Why::NoPlace);
                } else {
                    // No hand-over counts the pictures down, but the first
                    // passes have run for as many.
                    self.tally.why[Why::NoPlace as usize] += 1;
                    self.phase = Phase::Title(0);
                }
                self.lost = 0;
                leave = matches!(self.phase, Phase::Back(_));
            }
            self.lost += u32::from(leave);
            let at = self.open.iter().position(|o| o.list == list).unwrap_or_else(|| {
                // (Lists that never came to a hand-over.)
                if self.open.len() == 8 {
                    self.open.remove(0);
                }
                self.open.push(Open { list, seen: 0, left: false });
                self.open.len() - 1
            });
            self.open[at].seen |= 1 << i;
            self.open[at].left |= leave;
        }
        if leave {
            self.tally.left[i] += 1;
            return Take::Leave;
        }
        Take::Send
    }

    /// The hand-over comes by in `list`, under the frame number `frame`;
    /// `able`: whether ours can take its place.
    fn place(&mut self, list: u64, frame: u64, able: Result<(), Why>) -> Take {
        let t = &mut self.tally;
        t.frame = if t.frame.0 == frame { (frame, t.frame.1 + 1) } else { (frame, 1) };
        t.most = t.most.max(t.frame.1);
        let open = self.open.iter().position(|o| o.list == list).map(|at| self.open.remove(at));
        let (gathers, left) = open.map_or((0, false), |o| (o.seen, o.left));
        self.lost = 0;
        let missing = (self.set.grade.named() | GATHERS) & !(self.seen[0] | self.seen[1]);
        self.seen = [0, self.seen[0]];
        let fault = match able {
            Err(why) => Some(why),
            Ok(()) if missing != 0 => {
                self.tally.missing |= missing;
                Some(Why::Missing)
            }
            Ok(()) if gathers != GATHERS => Some(Why::Order),
            Ok(()) => None,
        };
        // The title's end of the chain needs the light its gathers made.
        let before = self.phase;
        let sent = !left && (matches!(before, Phase::Title(_)) || self.set.grade == Grade::Nothing);
        match (before, fault) {
            (Phase::Title(good), None) => {
                let good = good.saturating_add(1);
                self.phase = if self.set.flat && good >= self.wanted { Phase::Ours } else { Phase::Title(good) };
            }
            (Phase::Title(_), Some(why)) => {
                self.tally.why[why as usize] += 1;
                self.phase = Phase::Title(0);
            }
            (Phase::Ours, Some(why)) => self.give_up(why),
            (Phase::Ours, None) => {
                self.steady = self.steady.saturating_add(1);
                if self.steady >= STEADY {
                    self.wanted = GOOD;
                }
            }
            (Phase::Back(n), _) => self.phase = if n > 1 { Phase::Back(n - 1) } else { Phase::Title(0) },
        }
        let ours = able.is_ok() && (left || !matches!(before, Phase::Title(_)));
        let t = &mut self.tally;
        match (ours, sent) {
            (true, true) => {
                t.behind += 1;
                Take::Behind
            }
            (true, false) => {
                t.ours += 1;
                t.left[PROGRAMS.len()] += 1;
                Take::Ours
            }
            (false, true) => {
                t.title += 1;
                Take::Send
            }
            (false, false) => {
                t.none += 1;
                t.left[PROGRAMS.len()] += 1;
                Take::Leave
            }
        }
    }

    /// Ours ends, for `why`.
    fn give_up(&mut self, why: Why) {
        self.tally.why[why as usize] += 1;
        self.wanted = (self.wanted * 2).min(GOOD_MOST);
        self.steady = 0;
        self.phase = if self.set.grade <= Grade::Gather { Phase::Title(0) } else { Phase::Back(BACK) };
    }

    /// The title's program could not be bound for the picture just given to
    /// ours: nothing was recorded.
    fn unbound(&mut self) {
        self.tally.ours = self.tally.ours.saturating_sub(1);
        self.tally.none += 1;
        if self.phase == Phase::Ours {
            self.give_up(Why::Unbound);
        }
    }

    /// The line of the log for what was counted over `frames`.
    fn line(&mut self, frames: u64) -> String {
        let t = std::mem::take(&mut self.tally);
        let places = t.ours + t.behind + t.title + t.none;
        let left: Vec<_> = (0..t.left.len()).filter(|&i| t.left[i] != 0).map(|i| format!("{} x{}", names(1 << i), t.left[i])).collect();
        let mut why: Vec<_> = (0..WHYS.len()).filter(|&i| t.why[i] != 0).map(|i| format!("{} x{}", WHYS[i], t.why[i])).collect();
        if t.missing != 0 {
            why.push(format!("did not come: {}", names(t.missing)));
        }
        let or = |v: Vec<String>, none: &str| if v.is_empty() { none.to_owned() } else { v.join(", ") };
        format!(
            "{MODE}=lite: the hand-over reached {places} times in {frames} frames ({:.2} a frame, at most {} under one \
             frame number); pictures with our flat light {} (and {} behind the title's), by the title's passes {}, with \
             neither {}; now {}; given up: {}; left out: {}",
            f64::from(places) / frames.max(1) as f64,
            t.most,
            t.ours,
            t.behind,
            t.title,
            t.none,
            match self.phase {
                Phase::Title(good) if self.set.flat => format!("the title's, {good} good of {} wanted", self.wanted),
                Phase::Title(_) => "the title's".to_owned(),
                Phase::Ours => "ours".to_owned(),
                Phase::Back(n) => format!("ours for {n} more, then the title's"),
            },
            or(why, "none"),
            or(left, "none"),
        )
    }
}

static DECIDER: Mutex<Option<Decider>> = Mutex::new(None);

fn decide<T>(with: impl FnOnce(&mut Decider) -> T) -> Option<T> {
    let set = settings()?;
    Some(with(DECIDER.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(|| Decider::new(set))))
}

/// How the tables of the program coming by are read: the view at a register.
pub(crate) type Find<'a> = &'a dyn Fn(ResourceType, u32) -> Option<View>;

/// Before a dispatch of the title's in `list`, of a program that is `step`,
/// with the root signature `root`: what becomes of it. No lock of a table or
/// a heap may be held.
pub(crate) fn take(list: &HostList, step: Step, direct: bool, root: &ID3D12RootSignature, find: Find) -> Take {
    // A program that is left out is never bound, and `bind` is where lists
    // stand for the ones before them. In every arm of this mode, also while
    // the title's chain is sent: the decision goes by that order. The title's
    // own arm without the mode does not stand here, so only card times compare
    // with it. (Counted as "reflection rays", whose own passes stand only
    // for Ray Reconstruction, which is off here, or `LARP_REFL_KEEP_RAYS`.)
    crate::list::in_order(crate::list::Why::Rays);
    let list = list.id();
    let decided = match step {
        Step::Named(i) => decide(|d| d.named(list, i)),
        Step::Place | Step::Sibling => {
            let able = match step {
                Step::Sibling => Err(Why::Sibling),
                _ if !direct => Err(Why::Indirect),
                _ if !fits(find) => Err(Why::View),
                _ if pipeline(root).is_none() => Err(Why::Pipeline),
                _ => Ok(()),
            };
            decide(|d| d.place(list, crate::frame::current(), able))
        }
    };
    decided.unwrap_or(Take::Send)
}

/// The dispatch [`take`] gave to ours could not be bound.
pub(crate) fn unbound() {
    decide(Decider::unbound);
}

/// The line of the log, once every five seconds (`crate::host`).
pub(crate) fn report() {
    static LAST: Mutex<Option<u64>> = Mutex::new(None);
    if !on() {
        return;
    }
    let now = crate::frame::current();
    let before = LAST.lock().unwrap_or_else(|e| e.into_inner()).replace(now).unwrap_or(0);
    if let Some(line) = decide(|d| d.line(now.saturating_sub(before))) {
        tracing::info!("{line}");
    }
}

// ----------------------------------------------------------------------------
// The pictures the hand-over program writes

/// Its unordered views, by register: what each holds, and whether it has
/// half the size each way.
const PICTURES: [(u32, &str, bool); 11] = [
    (37, "distance", false),
    (31, "kind", false),
    (38, "facing", false),
    (41, "shine, always plain", false),
    (34, "half-size word", true),
    (36, "light, plain", false),
    (32, "light, packed", false),
    (39, "shine, plain", false),
    (33, "shine, packed", false),
    (40, "through, plain", false),
    (35, "through, packed", false),
];
/// Of those, the ones always written; the rest are pairs of which the card
/// chooses one.
const ALWAYS: usize = 5;

/// Whether pictures of these sizes, as [`PICTURES`] lists them, are what ours
/// writes: all of [`ALWAYS`] and at least one of each pair, of one size, or
/// half of it.
fn sizes_fit(sizes: &[Option<[u32; 2]>; PICTURES.len()]) -> bool {
    let Some(full) = sizes[0].filter(|s| !s.contains(&0)) else {
        return false;
    };
    let half = |v: u32| [v / 2, v.div_ceil(2)];
    let good = |(size, picture): (&Option<[u32; 2]>, &(u32, &str, bool))| {
        size.is_none_or(|s| if picture.2 { (0..2).all(|i| half(full[i]).contains(&s[i])) } else { s == full })
    };
    sizes[..ALWAYS].iter().all(Option::is_some)
        && sizes[ALWAYS..].chunks_exact(2).all(|pair| pair.iter().any(Option::is_some))
        && sizes.iter().zip(&PICTURES).all(good)
}

/// Whether the hand-over program's tables name the pictures ours writes; the
/// log says once which they are, and again when they change (four times at most).
fn fits(find: Find) -> bool {
    let seen = PICTURES.map(|(register, ..)| {
        let (resource, view) = match find(ResourceType::Uav, register)? {
            View::Unordered(r, _, d) => (r, d.map_or(0, |d| crate::resource::pc_format(d[0]))),
            _ => return None,
        };
        let host = crate::resource::host_resource(resource as crate::object::This)?;
        // SAFETY: a live resource.
        let d = unsafe { host.GetDesc() };
        (d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D).then_some(([d.Width as u32, d.Height], d.Format.0, view))
    });
    let fit = sizes_fit(&seen.map(|s| s.map(|s| s.0)));
    static SAID: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    if said.len() < 4 {
        let each = PICTURES.iter().zip(&seen).map(|(p, s)| match s {
            Some(([w, h], format, view)) => format!("u{} {} {w}x{h} format {format} seen as {view}", p.0, p.1),
            None => format!("u{} {} not there", p.0, p.1),
        });
        let text = each.collect::<Vec<_>>().join("; ");
        if !said.contains(&text) {
            tracing::info!("{MODE}=lite: the hand-over's pictures {}: {text}", if fit { "fit" } else { "DO NOT FIT" });
            said.push(text);
        }
    }
    fit
}

// ----------------------------------------------------------------------------
// Whose rays are lit

/// Whether old rays are lit in the grade `asks`, by which buffers the title's
/// programs were given. The trace (`f22a76fcb967ee59`) still counts its hits
/// there, one count a bin (u45), and nobody lists them any more. The lists'
/// pass (`ffdb43445541c981`) counts what it lists in another buffer (u44),
/// which the title empties right before it. The lighting of the hits
/// (`9d4962b03185c07b`) takes its bin from t355, a map and no count, and
/// lights as many of the bin's entries as t352 says. If t352 is the lists'
/// count, that is none of the probes'; if it is the trace's, entries of an
/// older picture are lit again.
///
/// The pass before the lists (`8dd8d739047fe557`) makes the bins' places and
/// how many groups the lighting runs of the counts in t328 and t329: if the
/// trace's is one of them, those groups still run, whatever they then light.
#[derive(Default)]
struct Hits {
    trace: Option<Span>,
    /// By list: the two counts of the last pass over the bins' places.
    places: Option<(u64, [Option<Span>; 2])>,
    /// By list: the lists' count, until a lighting of the hits came.
    lists: Option<(u64, Option<Span>)>,
    said: Vec<[&'static str; 2]>,
}

/// The title's memory a view of a buffer reads: address and bytes.
type Span = (u64, u64);

const TRACE: &str = "f22a76fcb967ee59";
const LISTS: &str = "ffdb43445541c981";
const PLACES: &str = "8dd8d739047fe557";
/// One of the hundreds that light hits. It also lights those of the later
/// reflections, in a list the probes' hits have no part in: only behind
/// [`LISTS`] in one list is it asked.
const LIT: &str = "9d4962b03185c07b";
/// Different answers said at most.
const ANSWERS: usize = 4;

impl Hits {
    /// The program `hash` comes by in `list`, its buffers as `find` has them.
    /// A line for the log, if there is an answer it has not had.
    fn see(&mut self, list: u64, hash: &str, find: &dyn Fn(ResourceType, u32) -> Option<Span>) -> Option<String> {
        use ResourceType::{Srv, Uav};
        match hash {
            TRACE => self.trace = find(Uav, 45),
            PLACES => self.places = Some((list, [find(Srv, 328), find(Srv, 329)])),
            LISTS => self.lists = Some((list, find(Uav, 44))),
            LIT if self.said.len() < ANSWERS => {
                let (_, lists) = self.lists.take_if(|l| l.0 == list)?;
                let places = self.places.filter(|p| p.0 == list).map(|p| p.1);
                let count = find(Srv, 352);
                // (The lists' first: they counted last, if both had one memory.)
                let same = |a: Option<Span>, b: Option<Span>| matches!((a, b), (Some(a), Some(b)) if a.0 == b.0);
                let lit = if same(count, lists) {
                    "counts from the lists' pass: in the grade `asks` no old ray of the probes is lit"
                } else if same(count, self.trace) {
                    "counts from the trace: in the grade `asks` OLD RAYS ARE LIT, so judge neither reflections nor the hits' share by it"
                } else {
                    "counts from neither the lists' pass nor the trace: not known whether old rays are lit in the grade `asks`"
                };
                let run = match places {
                    Some(p) if p.iter().any(|&p| same(p, self.trace)) => "its groups are still run for the probes' hits there",
                    Some(_) => "its groups do not go by the trace's counts",
                    None => "what its groups go by was not seen",
                };
                if self.said.contains(&[lit, run]) {
                    return None;
                }
                self.said.push([lit, run]);
                return Some(format!(
                    "{MODE}=lite: the lighting of the hits {lit}; {run} ({LIT} t352 {count:x?}; {LISTS} u44 {lists:x?}; \
                     {TRACE} u45 {:x?}; {PLACES} t328 and t329 {places:x?})",
                    self.trace
                ));
            }
            _ => {}
        }
        None
    }
}

/// Tells [`Hits`] of a program of the title's that comes by in `list`. Behind
/// [`take`], which stands for the lists before.
pub(crate) fn note_hits(list: &HostList, hash: &str, find: Find) {
    if ![TRACE, PLACES, LISTS, LIT].contains(&hash) {
        return;
    }
    static HITS: Mutex<Option<Hits>> = Mutex::new(None);
    let span = |kind, register| crate::descriptor::host::buffer_range(&find(kind, register)?);
    let line = HITS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default().see(list.id(), hash, &span);
    if let Some(line) = line {
        tracing::info!("{line}");
    }
}

// ----------------------------------------------------------------------------
// Ours

/// The flat light (`pathlite/flat.hlsl`, which says how it is compiled) for
/// each size a host view heap has.
const SHIPPED: [(u32, &[u8]); 2] =
    [(1_000_000, include_bytes!("pathlite/flat.dxil")), (1 << 21, include_bytes!("pathlite/flat-wide.dxil"))];

/// What the pass is called among the card's times.
const CARD: &str = "layer: the flat light in place of the probes";

/// A pipeline of `code` with the title's root signature `root`.
fn make(device: &ID3D12Device, root: &ID3D12RootSignature, code: &[u8]) -> windows::core::Result<ID3D12PipelineState> {
    let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
        // SAFETY: the description borrows `root` for the call below.
        pRootSignature: unsafe { std::mem::transmute_copy(root) },
        CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
        ..Default::default()
    };
    // SAFETY: a plain creation from live parts.
    unsafe { device.CreateComputePipelineState(&desc) }
}

/// Ours under the title's root signature `root`: made when it is first seen,
/// which is while the title's chain is still sent.
fn pipeline(root: &ID3D12RootSignature) -> Option<ID3D12PipelineState> {
    // (The root signature is held, so that its address stays its own.)
    static MADE: Mutex<Vec<(ID3D12RootSignature, Option<ID3D12PipelineState>)>> = Mutex::new(Vec::new());
    let mut made = MADE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, pipeline)) = made.iter().find(|(r, _)| r.as_raw() == root.as_raw()) {
        return pipeline.clone();
    }
    let views = larp_shader::emit::view_heap_limit().wrapping_add(1);
    let new = match (crate::host::host(), SHIPPED.iter().find(|s| s.0 == views)) {
        (Some(host), Some((_, code))) => make(&host.device, root, code)
            .inspect_err(|e| tracing::warn!("{MODE}=lite: no pipeline for the flat light ({e}); the title's passes stay"))
            .ok(),
        _ => {
            tracing::warn!("{MODE}=lite: no flat light for view heaps of {views} views; the title's passes stay");
            None
        }
    };
    made.push((root.clone(), new.clone()));
    new
}

/// Dispatches ours in `list`, where the hand-over program is bound, for the
/// title's `groups`; behind the title's own dispatch if `behind`. The list's
/// pipeline is ours then, and nothing else has changed. False: nothing was
/// recorded.
pub(crate) fn record(list: &HostList, root: &ID3D12RootSignature, groups: [u32; 3], behind: bool) -> bool {
    let Some(ours) = pipeline(root) else {
        return false;
    };
    let l = &list.list;
    if behind {
        // Both write the same pictures. Before the mark, so that waiting for
        // the title's pass is not counted as ours.
        let barrier = D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default() };
        // SAFETY: an open list; the barrier names no resource.
        unsafe { l.ResourceBarrier(&[barrier]) };
    }
    crate::cardzones::own(list, CARD);
    let [x, y, z] = groups_of_ours(groups);
    // SAFETY: an open list with the title's root signature, heap and tables
    // set; the pipeline lives as long as the process.
    unsafe {
        l.SetPipelineState(&ours);
        l.Dispatch(x, y, z);
    }
    true
}

/// The groups of 8x8 that cover the title's of 8x4.
fn groups_of_ours([x, y, z]: [u32; 3]) -> [u32; 3] {
    [x, y.div_ceil(2), z]
}

#[cfg(test)]
mod tests;
