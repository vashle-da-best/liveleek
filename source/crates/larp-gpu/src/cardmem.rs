//! The card's memory as one budget for the whole layer: what the system
//! allows, what the layer aims to stay under, and what each pool may be
//! asked to give up for it.
//!
//! The system accounts a budget of the card's own memory to the process and
//! does not refuse what goes past it: it moves the excess to the PC's
//! memory, the card then reads it from there, and frames take seconds until
//! the device is removed (two release runs on a card with a budget of
//! 7.1 GB, as a Series S: 11.8 and 13.6 GB in use at the removal). Nothing
//! of the title's sizes itself by the host's card (its budgets are constants
//! by console), so the bound is the layer's to keep. `crate::hostmem` is
//! the account of what each pool holds; this module is what is done with it.
//!
//! **The figures.** The system's budget and use ([`figures`]) are asked once
//! a frame and held: every reader in a frame goes by the same figures, and
//! a copy made on a title thread costs no call into the system. The launch
//! may name a lower budget (`larp run --card-budget`, [`ask`]): for a
//! card other programs share, and for a run on a large card that is to
//! behave as a small one.
//!
//! **The target** is the budget less a margin ([`Figures::target`]): the
//! system's budget moves by hundreds of MB while a title runs, and what no
//! pool names (the runtime's and the driver's own) grows with it. The layer
//! aims to keep the use at or under the target.
//!
//! **The classes.** A pool is of one class ([`Class`]), which says what is
//! done with it when the use nears the target, in this order:
//! - a cache is dropped (the kept mip textures, `crate::mips` `Store::trim`;
//!   free space of the layer's heaps);
//! - what can be placed in the PC's memory instead is placed there
//!   ([`may_place`], asked when a copy is made);
//! - the title's own demand is left to the title, which bounds it by its
//!   stream budget: that budget stepped down while the world ran had the
//!   title retry refused loads tens of thousands of times a frame and shed
//!   slowly, so nothing here moves it; the player can ask for coarser
//!   streamed textures (the texture detail, [`ask_texture_drop`]), which the
//!   title then streams by its own level choice. The low-VRAM profile
//!   may temporarily coarsen distant bands when the pager refuses allocations;
//! - the rest is required and is never refused.
//!
//! What was given up is counted in every build and said with the account's
//! line ([`line`]).

use std::cell::Cell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::atomic::Ordering::{Acquire, AcqRel, Release};
use std::time::{Duration, Instant};

use crate::hostmem::Pool;

/// What may be done with a pool's memory when the use nears the target
/// (module comment), in the order it is done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum Class {
    /// Held to save work, made again from what the title or the layer still
    /// has: dropped first.
    Cache = 0,
    /// On the card for speed, with a variant in the PC's memory.
    Placeable,
    /// What the title streams, bounded by its own stream budget.
    TitleDemand,
    /// What the title's frame cannot do without.
    Required,
}

/// Every class, in [`Class`]'s order, with its name in the line.
pub(crate) const CLASSES: [(Class, &str); 4] = [
    (Class::Cache, "cache"),
    (Class::Placeable, "placeable"),
    (Class::TitleDemand, "the title's streaming"),
    (Class::Required, "required"),
];

/// The class of `pool`'s memory on the card. The streamed textures are two
/// classes in one pool: the kept ones are a cache, counted apart by the
/// caller (`crate::mips::kept_bytes`).
pub(crate) fn class(pool: Pool) -> Class {
    match pool {
        Pool::Streamed | Pool::Geometry => Class::TitleDemand,
        Pool::Copies | Pool::Bind => Class::Placeable,
        Pool::Textures
        | Pool::FedHeap
        | Pool::RayTracing
        | Pool::FrameGen
        | Pool::Sharpen
        | Pool::Upload
        | Pool::ReadBack
        | Pool::Diagnostics
        | Pool::AliasPool => Class::Required,
    }
}

/// The budget the launch asked for, in bytes; 0: the system's.
static ASKED: AtomicU64 = AtomicU64::new(0);

/// The launch names a budget of the card's memory (`larp run
/// --card-budget`), in bytes: it takes the place of the system's where it
/// is lower. Call before the title runs.
pub fn ask(budget: Option<u64>) {
    ASKED.store(budget.unwrap_or(0), Relaxed);
    if let Some(b) = budget {
        tracing::info!("card memory: budget {} MB (--card-budget); the lower of it and the system's holds", b >> 20);
    }
    let on = overbudget_reclaim_enabled();
    tracing::info!(on, "card memory: over-budget idle pool reclaim (LARP_OVERBUDGET_RECLAIM)");
    if trim_capped() {
        tracing::info!(
            "card memory: the kept textures' trim asks the heaps for no more free space than the reserve \
             while within budget (LARP_TRIM_CAP=1, default on; 0 keeps the whole overshoot)"
        );
    } else {
        tracing::info!(
            "card memory: the kept textures' trim asks for the whole overshoot past the target \
             (LARP_TRIM_CAP=0)"
        );
    }
    if trim_v2() {
        tracing::info!(
            "card memory: where the trim's ask is out of reach of the heaps' free space and every kept texture \
             while within budget, the store is kept and dropped only to hold a floor of free space \
             (LARP_TRIM_V2=1, default on; 0 restores the v1 trim)"
        );
    } else {
        tracing::info!(
            "card memory: the kept textures' trim empties the store where its ask is out of reach \
             (LARP_TRIM_V2=0, v1 trim)"
        );
    }
    tracing::info!(
        on = cache_before_detail(),
        "card memory: near the budget the kept textures' heaps go back before texture detail is lowered \
         (LARP_CACHE_BEFORE_DETAIL)"
    );
}

/// Whether the kept textures, a cache, are spent before visible detail
/// ([`Detail`], `crate::mips` `spend_kept`): `LARP_CACHE_BEFORE_DETAIL`, read
/// once; off by default, the rule of before 1.3.58, until flights have shown
/// it to be better (`1`/`on`/`true`/`yes` enables). The tests run with it.
pub(crate) fn cache_before_detail() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let value = std::env::var_os("LARP_CACHE_BEFORE_DETAIL");
        parse_opt_in_switch(value.as_deref()) || cfg!(test) && value.is_none()
    })
}

/// Whether the kept textures' trim asks for at most the reserve while within
/// WDDM budget ([`Figures::trim_asked`]): `LARP_TRIM_CAP`, read once; on by
/// default (`0`/`off`/`false`/`no` disables).
pub(crate) fn trim_capped() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| parse_trim_switch(std::env::var("LARP_TRIM_CAP").ok().as_deref()))
}

/// Whether the kept textures' trim keeps the store at a free-space floor where
/// its ask is out of reach (`crate::mips` `trim_goal`): `LARP_TRIM_V2`, read
/// once; on by default (`0`/`off`/`false`/`no` disables).
pub(crate) fn trim_v2() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| parse_trim_switch(std::env::var("LARP_TRIM_V2").ok().as_deref()))
}

fn parse_trim_switch(value: Option<&str>) -> bool {
    match value.map(str::trim) {
        None | Some("") => true,
        Some(v) => {
            v != "0"
                && !v.eq_ignore_ascii_case("off")
                && !v.eq_ignore_ascii_case("false")
                && !v.eq_ignore_ascii_case("no")
        }
    }
}

fn parse_reclaim_switch(value: Option<&std::ffi::OsStr>) -> bool {
    value
        .and_then(|v| v.to_str())
        .map(str::trim)
        .is_none_or(|v| {
            v != "0"
                && !v.eq_ignore_ascii_case("off")
                && !v.eq_ignore_ascii_case("false")
                && !v.eq_ignore_ascii_case("no")
        })
}

/// Whether idle pool draining and WDDM paging-cliff recovery under DXGI
/// over-budget VRAM pressure are enabled (`LARP_OVERBUDGET_RECLAIM`, default on).
#[inline]
pub(crate) fn overbudget_reclaim_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| parse_reclaim_switch(std::env::var_os("LARP_OVERBUDGET_RECLAIM").as_deref()))
}

/// `LARP_OVERBUDGET_FG_RECREATE` (off by default; `1`/`on`/`true`/`yes` to enable): whether the
/// over-budget paging-cliff recovery also recreates the DLSS frame-generation feature.
///
/// 1.3.2.kangaroo: off by default. The feature's surfaces already carry the highest residency
/// tier (`crate::residency::Priority::Critical`), so WDDM demotes them last; in three 1.3.1 runs on
/// a 12 GB card the cliff fired 26 times while usage stayed 0.4-1.2 GB over budget, frame rate did
/// not recover after any of them, and each recreate re-allocated ~350 MB while over budget and
/// added a hitch. The reclaim itself (empty heaps, scratch, kept mips) still runs.
#[inline]
pub(crate) fn overbudget_fg_recreate_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = parse_opt_in_switch(std::env::var_os("LARP_OVERBUDGET_FG_RECREATE").as_deref());
        tracing::info!(on, "card memory: frame-generation recreate on over-budget cliffs (LARP_OVERBUDGET_FG_RECREATE)");
        on
    })
}

/// An opt-in switch: on only for `1`, `on`, `true` or `yes` (trimmed, any case).
pub(crate) fn parse_opt_in_switch(value: Option<&std::ffi::OsStr>) -> bool {
    value.and_then(|v| v.to_str()).map(str::trim).is_some_and(|v| {
        v == "1" || v.eq_ignore_ascii_case("on") || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("yes")
    })
}

/// Whether the process's reported card memory usage exceeds its DXGI budget.
#[inline]
pub(crate) fn is_over_budget(f: Figures) -> bool {
    f.budget > 0 && f.used > f.budget
}

/// Detects sustained WDDM oversubscription paging cliffs (`used > budget` and
/// either `frame_ms >= 100 ms` (<10 FPS) or `frame_ms >= 60 ms && gpu_ms >= 15 ms`
/// (GPU-bound <=16.7 FPS PCIe paging cliff) for 3 consecutive 1 s samples) with
/// a 60 s cooldown between recovery triggers.
pub(crate) struct CliffTracker {
    streak: u32,
    last_trigger_ms: u64,
}

impl CliffTracker {
    pub(crate) const fn new() -> Self {
        Self { streak: 0, last_trigger_ms: 0 }
    }

    pub(crate) fn observe(&mut self, now_ms: u64, over_budget: bool, frame_ms: f64, gpu_ms: f64) -> bool {
        let slow_cliff = frame_ms >= 100.0 || (frame_ms >= 60.0 && gpu_ms >= 15.0);
        if over_budget && slow_cliff {
            self.streak += 1;
        } else {
            self.streak = 0;
            return false;
        }
        if self.streak >= 3 && (self.last_trigger_ms == 0 || now_ms.saturating_sub(self.last_trigger_ms) >= 60_000) {
            self.streak = 0;
            self.last_trigger_ms = now_ms;
            return true;
        }
        false
    }
}

/// The card's memory as the layer goes by it, in bytes.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Figures {
    /// The budget: the system's, or the launch's where that is lower.
    pub(crate) budget: u64,
    /// The system's own budget.
    pub(crate) system: u64,
    /// The card's own memory in use, by the system's count.
    pub(crate) used: u64,
    /// Whether the card is a small one ([`small_card`]): fixed for the
    /// session, unlike the budget.
    pub(crate) small: bool,
}

impl Figures {
    /// What the layer aims to stay under: the budget less a sixteenth of
    /// it, at least [`MARGIN_LEAST`], and at least [`margin_asked`] (1.3.29:
    /// 1,536 MB on cards under 14 GB unless `LARP_VRAM_MARGIN_MB` says).
    /// Every gate that goes by the target moves with it: growth, trims,
    /// reclaims, the texture pressure's stages, the RT scratch reserve.
    pub(crate) fn target(&self) -> u64 {
        // (Read either way: it says the margin in the log, once.)
        let asked = margin_asked();
        let margin = if small_margin() { small_margin_for(self.budget) } else { margin_for(self.budget, asked) };
        self.budget.saturating_sub(margin)
    }

    /// The free space the streamed textures' heaps are held at while the
    /// use is near the target (`crate::mips` `Store::trim`): what the
    /// textures of the next frames take with no heap made. A sixteenth of
    /// the budget, between [`RESERVE_LEAST`] and [`RESERVE_MOST`]; on a
    /// small card ([`small_card`]), a thirty-second, from
    /// [`RESERVE_LEAST_SMALL`]: there the sixteenth (326 MB of a 6 GB laptop
    /// card's 5229 MB) stood free beside a stream pool that stood full.
    pub(crate) fn reserve(&self) -> u64 {
        reserve_for(self.budget, self.small)
    }

    /// The free space the kept textures' trim asks of the streamed textures'
    /// heaps (`crate::mips` `Store::trim`): what the use is past the target
    /// less the reserve. `capped` ([`trim_capped`]): no more than the reserve
    /// while `self.used <= self.budget`. Once over the WDDM budget
    /// (`self.used > self.budget`), the cap releases so VRAM sheds cache
    /// uncapped rather than fighting OS paging.
    pub(crate) fn trim_asked(&self, capped: bool) -> u64 {
        let asked = self.used.saturating_add(self.reserve()).saturating_sub(self.target());
        if capped && (self.budget == 0 || self.used <= self.budget) {
            asked.min(self.reserve())
        } else {
            asked
        }
    }
}

/// The free space the streamed textures' heaps are held at for a card's
/// `budget` ([`Figures::reserve`]). Which fraction is taken goes by `small`,
/// which does not move in a session: the budget does (other programs take
/// and give back the card's memory), and a class taken from it would halve
/// or double the reserve each time the budget crossed the line.
///
/// Cards under 14 GiB (6-12 GB class, e.g. RTX 5070 12 GB) hold a thirty-second
/// of their budget (min 128 MiB -> ~328 MiB at 10.5 GB instead of 656 MiB) so
/// idle texture-heap slack does not push total VRAM over the WDDM budget.
/// Cards of 14+ GiB keep a sixteenth (256 MiB..=1 GiB).
fn reserve_for(budget: u64, small: bool) -> u64 {
    if small {
        (budget / 32).clamp(RESERVE_LEAST_SMALL, RESERVE_MOST)
    } else {
        (budget / 16).clamp(RESERVE_LEAST, RESERVE_MOST)
    }
}

/// Whether a card of `physical` bytes of dedicated memory
/// (`Host::adapter_memory`; 0: unknown) uses the tighter texture-heap free
/// reserve ([`reserve_for`]): cards under 14 GiB (6, 8, 10, 12 GB class) where
/// holding a sixteenth of budget (512-656 MB) idle in streamed texture heaps
/// starves active targets and copies. `--card-budget` does not move the class.
fn small_card(physical: u64) -> bool {
    physical != 0 && physical < SMALL_CARD_MEMORY
}

/// The dedicated memory under which a card uses the tighter 1/32 texture-heap
/// free reserve ([`small_card`]).
const SMALL_CARD_MEMORY: u64 = 14 << 30;
/// The least of [`Figures::reserve`] on a small card.
const RESERVE_LEAST_SMALL: u64 = 128 << 20;

/// The least margin between the budget and the target.
const MARGIN_LEAST: u64 = 256 << 20;

/// The margin under the budget for a budget of `budget` with `asked` the
/// least margin asked ([`margin_asked`]).
fn margin_for(budget: u64, asked: u64) -> u64 {
    (budget / 16).max(MARGIN_LEAST).max(asked).min(budget / 2)
}

/// 1.3.29: the least margin under the budget, read once: `LARP_VRAM_MARGIN_MB` (0 for the
/// sixteenth alone, as before), else [`MARGIN_SMALL_CARD`] on a card of under 14 GB of its own
/// memory, else 0. The 1.3.28 runs went over a budget of 10,549 to 10,579 MB in 10 of 294
/// samples of a mission with a margin of 660 MB, and every 100 ms hitch over the budget came
/// at those moments (the system's budget also dips by about 300 MB within a minute).
pub(crate) fn margin_asked() -> u64 {
    static ASKED: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *ASKED.get_or_init(|| {
        let physical = crate::host::host_cell().get().and_then(Option::as_ref).map_or(0, |h| h.adapter_memory());
        let set = std::env::var("LARP_VRAM_MARGIN_MB").ok();
        let margin = margin_default(set.as_deref(), physical);
        tracing::info!(margin_mb = margin >> 20, physical_mb = physical >> 20, asked = ?set, "card memory: the least margin under the budget (LARP_VRAM_MARGIN_MB)");
        margin
    })
}

/// 1.3.51: `LARP_VRAM_MARGIN_MB=small` (the launcher's "Use more VRAM"): the margin is VODKA's
/// and LarpCity #5691's, a thirty-second of the budget and at least 160 MB (about 330 MB on a
/// 12 GB card in place of 1,536). Off unless asked: with 660 MB, 1.3.28 went over the budget in
/// 10 of 294 samples, with a hitch at each. So the first look over the budget puts the usual
/// margin back until the game closes ([`leave_small_margin`]), which VODKA's does not do.
fn small_margin() -> bool {
    small_margin_asked() && !SMALL_MARGIN_LEFT.load(Relaxed)
}

static SMALL_MARGIN_LEFT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn small_margin_asked() -> bool {
    static ASKED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ASKED.get_or_init(|| {
        let on = is_small_margin(std::env::var("LARP_VRAM_MARGIN_MB").ok().as_deref());
        if on {
            tracing::info!("card memory: the small margin is on (a thirty-second of the budget) until the use first passes the budget");
        }
        on
    })
}

fn is_small_margin(set: Option<&str>) -> bool {
    set.is_some_and(|v| v.trim().eq_ignore_ascii_case("small"))
}

fn small_margin_for(budget: u64) -> u64 {
    (budget / 32).max(160 << 20).min(budget / 2)
}

/// At a fresh look: the use is over the budget, so the small margin is given up for this run.
fn leave_small_margin(f: Figures) {
    if is_over_budget(f) && small_margin_asked() && !SMALL_MARGIN_LEFT.swap(true, Relaxed) {
        tracing::warn!(
            used_mb = f.used >> 20,
            budget_mb = f.budget >> 20,
            margin_mb = margin_for(f.budget, margin_asked()) >> 20,
            "card memory: over the budget with the small margin; the usual margin is back until the game closes"
        );
    }
}

/// [`margin_asked`] from the variable's value and the card's own memory.
fn margin_default(set: Option<&str>, physical: u64) -> u64 {
    match set.map(str::trim).and_then(|v| v.parse::<u64>().ok()) {
        Some(mb) => mb.min(8192) << 20,
        None if physical > 0 && physical < (14 << 30) => MARGIN_SMALL_CARD,
        None => 0,
    }
}

/// [`margin_asked`]'s default on cards under 14 GB.
const MARGIN_SMALL_CARD: u64 = 1536 << 20;

#[test]
fn the_margin_is_at_least_what_is_asked_and_never_half_the_budget() {
    let mb = |n: u64| n << 20;
    // This RTX 5070: 12,227 MB of its own, budget 10,579 MB.
    assert_eq!(margin_default(None, mb(12227)), mb(1536));
    assert_eq!(margin_for(mb(10579), mb(1536)), mb(1536));
    // Unasked on a larger card: the sixteenth, as before.
    assert_eq!(margin_default(None, mb(16376)), 0);
    assert_eq!(margin_for(mb(15000), 0), mb(15000) / 16);
    // Asked: what is asked (0: the sixteenth); junk is unasked.
    assert_eq!(margin_default(Some("0"), mb(12227)), 0);
    assert_eq!(margin_default(Some(" 2048 "), mb(12227)), mb(2048));
    assert_eq!(margin_default(Some("junk"), mb(12227)), mb(1536));
    // Never past half the budget; never under the old floor.
    assert_eq!(margin_for(mb(4000), mb(8192)), mb(2000));
    assert_eq!(margin_for(mb(2000), 0), MARGIN_LEAST);
    // The small one: only when asked by name, and what is left once it is given up is the
    // card's usual margin.
    assert!(is_small_margin(Some(" Small ")) && !is_small_margin(Some("1536")) && !is_small_margin(None));
    assert_eq!(small_margin_for(mb(10579)), mb(10579) / 32);
    assert_eq!(small_margin_for(mb(4000)), mb(160));
    assert_eq!(margin_default(Some("small"), mb(12227)), mb(1536));
}
/// The bounds of [`Figures::reserve`].
const RESERVE_LEAST: u64 = 256 << 20;
const RESERVE_MOST: u64 = 1 << 30;

/// How long figures are held when no frame begins (a load).
const HELD: Duration = Duration::from_millis(50);

/// The last look at the system: the frame and the time of it, what it
/// gave, and the bytes of the streamed textures' heaps then.
struct Look {
    frame: u64,
    at: Option<Instant>,
    figures: Option<Figures>,
    heaps: u64,
}

/// Whether the host's card is a small one ([`small_card`]), asked once.
static SMALL: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

static LOOK: Mutex<Look> = Mutex::new(Look { frame: 0, at: None, figures: None, heaps: 0 });

/// A per-thread copy of the last look. The revision invalidates it when any
/// thread refreshes the shared snapshot; the frame and timestamp preserve
/// the shared cache's existing lifetime rules.
#[derive(Clone, Copy)]
struct LocalLook {
    frame: u64,
    at: Instant,
    revision: u64,
    figures: Option<Figures>,
    heaps: u64,
}

impl LocalLook {
    fn valid(self, frame: u64, revision: u64, now: Instant) -> bool {
        revision & 1 == 0
            && self.revision == revision
            && self.frame == frame
            && now.saturating_duration_since(self.at) < HELD
    }
}

static LOOK_REVISION: AtomicU64 = AtomicU64::new(0);

/// Closes a snapshot refresh's odd revision even if the refresh unwinds.
struct RevisionWrite<'a>(&'a AtomicU64);

impl<'a> RevisionWrite<'a> {
    fn begin(revision: &'a AtomicU64) -> Self {
        revision.fetch_add(1, AcqRel);
        Self(revision)
    }
}

impl Drop for RevisionWrite<'_> {
    fn drop(&mut self) {
        self.0.fetch_add(1, Release);
    }
}

/// Runs a snapshot write with an odd revision, closing it on success or unwind.
fn write_revision<T>(revision: &AtomicU64, write: impl FnOnce() -> T) -> T {
    let _revision_write = RevisionWrite::begin(revision);
    write()
}

/// Invalidates the shared timestamp if a refresh unwinds before publication.
struct LookTimestamp<'a> {
    at: &'a mut Option<Instant>,
    published: bool,
}

impl<'a> LookTimestamp<'a> {
    fn new(at: &'a mut Option<Instant>) -> Self {
        Self { at, published: false }
    }

    fn publish(mut self, at: Instant) {
        *self.at = Some(at);
        self.published = true;
    }
}

impl Drop for LookTimestamp<'_> {
    fn drop(&mut self) {
        if !self.published {
            *self.at = None;
        }
    }
}

/// Publishes both figures and heap bytes together; an unwind invalidates the old timestamp.
fn refresh_look(
    look: &mut Look,
    frame: u64,
    revision: &AtomicU64,
    refresh: impl FnOnce() -> (Option<Figures>, u64),
) {
    write_revision(revision, || {
        let timestamp = LookTimestamp::new(&mut look.at);
        let (figures, heaps) = refresh();
        look.figures = figures;
        look.heaps = heaps;
        look.frame = frame;
        timestamp.publish(Instant::now());
    });
}

/// The use at the last look, 0 without one ([`last_used`]).
static LAST_USED: AtomicU64 = AtomicU64::new(0);

/// The card's memory in use at the last look any code made: asks nothing.
pub(crate) fn last_used() -> u64 {
    LAST_USED.load(Relaxed)
}

fn look_is_held(look: &Look, frame: u64) -> bool {
    look.at.is_some_and(|at| look.frame == frame && at.elapsed() < HELD)
}

thread_local! {
    static LOCAL_LOOK: Cell<Option<LocalLook>> = const { Cell::new(None) };
}

/// The figures of this frame and the streamed textures' heaps' bytes at the
/// look that gave them; the system is asked at the first call of a frame
/// (and after [`HELD`] where none begins). `None`: the system reports none,
/// or no host is made yet (the frame line's telemetry asks too, and must
/// not make one).
fn look() -> (Option<Figures>, u64) {
    // Before the look is kept: a later caller with a host gets its own.
    let Some(host) = crate::host::host_if_initialized() else {
        return (None, 0);
    };
    let frame = crate::frame::current();
    let now = Instant::now();

    // Most texture allocations on a worker happen in the same frame. Keep
    // the common cache hit thread-local so they do not contend on LOOK.
    if let Ok(Some(local)) = LOCAL_LOOK.try_with(Cell::get) {
        let revision = LOOK_REVISION.load(Acquire);
        if local.valid(frame, revision, now) && LOOK_REVISION.load(Acquire) == revision {
            return (local.figures, local.heaps);
        }
    }

    let mut l = LOOK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if look_is_held(&l, frame) {
        let snapshot = LocalLook {
            frame: l.frame,
            at: l.at.expect("checked above"),
            revision: LOOK_REVISION.load(Acquire),
            figures: l.figures,
            heaps: l.heaps,
        };
        LOCAL_LOOK.with(|cache| cache.set(Some(snapshot)));
        return (l.figures, l.heaps);
    }

    // The mutex hides the old timestamp while reads run. The guard invalidates
    // it on unwind; both values are published together after successful reads.
    // (#1641 on ours: the host already found above, and #3630's small-card flag.)
    let small = *SMALL.get_or_init(|| small_card(host.adapter_memory()));
    refresh_look(&mut l, frame, &LOOK_REVISION, || {
        let asked = ASKED.load(Relaxed);
        let figures = host.video_memory().map(|[system, used, ..]| Figures {
            budget: if asked == 0 { system } else { system.min(asked) },
            system,
            used,
            small,
        });
        let heaps = crate::texheap::bytes().map_or(0, |[heaps, _]| heaps);
        PLACED_SINCE.store(0, Relaxed);
        (figures, heaps)
    });
    add(LOOKS, 1);
    LAST_USED.store(l.figures.map_or(0, |f| f.used), Relaxed);
    if let Some(f) = l.figures {
        leave_small_margin(f);
        if is_over_budget(f) && overbudget_reclaim_enabled() {
            crate::mips::over_the_budget();
        }
    }
    if l.figures.is_some_and(|f| f.used > f.target()) {
        add(LOOKS_OVER, 1);
    }
    let snapshot = LocalLook {
        frame: l.frame,
        at: l.at.expect("just set above"),
        revision: LOOK_REVISION.load(Acquire),
        figures: l.figures,
        heaps: l.heaps,
    };
    LOCAL_LOOK.with(|cache| cache.set(Some(snapshot)));
    (l.figures, l.heaps)
}

/// The card's memory as the layer goes by it this frame; `None`: the
/// system reports no figures.
pub(crate) fn figures() -> Option<Figures> {
    look().0
}

/// [`figures`] asked of the system now, not this frame's: after heaps went
/// back to it.
pub(crate) fn figures_now() -> Option<Figures> {
    {
        let mut l = LOOK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        write_revision(&LOOK_REVISION, || l.at = None);
    }
    figures()
}

/// The use from which the cache is spent by whole heaps (`crate::mips`
/// `spend_kept`): [`SPEND_AHEAD`] under where [`near_budget`] begins, whatever
/// the target is.
///
/// With a margin of 900 or 1,536 MB "near" is 0.6-1.3 GB past the target:
/// in the fast drives of 22 December 2026 with those margins the use never
/// came near and detail never went, so there heaps given back from the
/// target on would cost copies and cache for nothing. With the small margin
/// of a card with a budget under 8 GB the target lies past "near" (5,037 MB
/// against 4,944 of 5,200): there the cache has to go before the target.
pub(crate) fn spend_line(f: Figures) -> u64 {
    spend_from(f.budget)
}

pub(crate) fn spend_from(budget: u64) -> u64 {
    budget.saturating_sub(BUDGET_SAFETY + SPEND_AHEAD)
}

/// How far ahead of "near the budget" the cache begins to go: more than a
/// look gives back at most (`crate::mips` `SPEND_A_LOOK`, 96 MB), so
/// that a look is made before detail is asked about. Where the use grows it
/// begins sooner, by what comes in a second (`crate::mips` `Growth`).
const SPEND_AHEAD: u64 = 128 << 20;

/// The texture detail the player asked for (`larp_game` `settings.rs`
/// `Target::TextureDetail`): how many levels below the title's choice every
/// streamed texture is asked for, 0 to 2. The title's own band choice is
/// replaced whole by one that takes this many bands off its answer
/// (`apps/larp` `hooks.rs` `stream_band`); the title then drops the
/// levels through its own jobs and sets its own views. Textures loaded
/// whole with their resource have no bands and keep every level.
static TEXTURE_DROP: AtomicU64 = AtomicU64::new(0);

/// Whether the title's band choice is the layer's (`stream_band` placed).
static TEXTURE_DROP_PLACED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The player's texture detail: `levels` below the title's choice.
pub fn ask_texture_drop(levels: u32) {
    let levels = levels.min(MOST_TEXTURE_DROP);
    if TEXTURE_DROP.swap(u64::from(levels), Relaxed) != u64::from(levels) {
        tracing::info!("card memory: streamed textures {levels} levels below the title's choice");
    }
}

/// The most levels [`ask_texture_drop`] takes: the bands are four, and the
/// coarsest stays.
const MOST_TEXTURE_DROP: u32 = 2;

/// Apply the player's detail setting and, under pressure, coarsen only
/// the two intermediate bands by one level.
pub fn streamed_texture_band(band: u32) -> u32 {
    texture_band(band, TEXTURE_DROP.load(Relaxed) as u32, STREAM_PRESSURE_STAGE.load(Relaxed))
}

/// `band` (0 the coarsest, 3 the nearest) after the player's drop and the
/// pressure stage: stage 1 takes one level off the two intermediate bands,
/// stage 2 ([`PressureMode::On`] only) the nearest band's as well. The
/// coarsest band always stays.
fn texture_band(band: u32, manual_drop: u32, stage: u8) -> u32 {
    let pressure_drop = u32::from((stage >= 1 && matches!(band, 1 | 2)) || (stage >= 2 && band == 3));
    band.saturating_sub(manual_drop).saturating_sub(pressure_drop)
}

/// `LARP_TEXTURE_PRESSURE` (launcher: "Lower texture detail when VRAM is full").
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum PressureMode {
    /// Unset: the relief of the low VRAM profile only (cards of 8 GB or
    /// less: over budget while the title's stream pool refuses).
    Auto,
    /// Any card: by the card's own use against its DXGI budget
    /// ([`CardPressure`]). Added in 1.3.4.kangaroo for 12 GB cards that sat
    /// 0.3-0.7 GB over budget, with frame times stalled, for the rest of a
    /// session.
    On,
    /// Never.
    Off,
}

fn parse_pressure_mode(value: Option<&str>) -> PressureMode {
    match value.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("1" | "on" | "true" | "yes") => PressureMode::On,
        Some("0" | "off" | "false" | "no") => PressureMode::Off,
        _ => PressureMode::Auto,
    }
}

/// What [`PressureMode::Auto`] comes to on this card: the low VRAM
/// profile's relief on cards of 8 GB or less (`low_vram`), the card's own
/// use against its budget ([`PressureMode::On`]) on other discrete NVIDIA
/// cards with a budget under 16 GiB (`nvidia_under_16`), else nothing.
///
/// Through 1.3.43 `Auto` did nothing on a 12 GB card, where `On` was made
/// for (1.3.4.kangaroo: 12 GB cards 0.3-0.7 GB over budget for the rest of a
/// session). In the 1.3.44 data run (RTX 5070, nothing set) the use sat
/// within 40 MB of the budget or over it from 19:01 to the end with
/// "texture pressure stage 0" throughout, and the over-budget reclaim found
/// 40-80 MB to give back. Microsoft's residency guidance and NVIDIA's
/// ("Advanced API Performance: Memory and Resources") both say to keep
/// under the budget rather than leave Windows to demote. The launcher's
/// switch still sets `on` or `off` outright.
fn effective_pressure(mode: PressureMode, low_vram: bool, nvidia_under_16: bool) -> Option<PressureMode> {
    match mode {
        PressureMode::Off => None,
        PressureMode::On => Some(PressureMode::On),
        PressureMode::Auto if low_vram => Some(PressureMode::Auto),
        PressureMode::Auto if nvidia_under_16 => Some(PressureMode::On),
        PressureMode::Auto => None,
    }
}

#[test]
fn auto_pressure_covers_12_gb_nvidia_cards() {
    assert_eq!(effective_pressure(PressureMode::Auto, false, true), Some(PressureMode::On));
    assert_eq!(effective_pressure(PressureMode::Auto, true, true), Some(PressureMode::Auto));
    assert_eq!(effective_pressure(PressureMode::Auto, false, false), None);
    assert_eq!(effective_pressure(PressureMode::Off, false, true), None);
    assert_eq!(effective_pressure(PressureMode::On, false, false), Some(PressureMode::On));
}

/// What `LARP_VRAM_RESERVE_MB` asks Windows to keep of the card's memory for
/// the title while it is in front ([`reservation`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Keep {
    /// All that Windows lets a program reserve (unset, `auto`).
    Auto,
    /// Nothing, as before 1.3.58 (`0`, `off`).
    Nothing,
    /// At most this many MiB.
    Mb(u64),
}

fn parse_keep(value: Option<&str>) -> Keep {
    match value.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("0" | "off" | "false") => Keep::Nothing,
        Some(v) => v.parse().map_or(Keep::Auto, Keep::Mb),
        None => Keep::Auto,
    }
}

pub(crate) fn keep() -> Keep {
    static KEEP: std::sync::OnceLock<Keep> = std::sync::OnceLock::new();
    *KEEP.get_or_init(|| parse_keep(std::env::var("LARP_VRAM_RESERVE_MB").ok().as_deref()))
}

/// The reservation to set with Windows, in bytes, or `None` to leave what
/// is set: `available` is what Windows says the program may reserve and
/// `reserved` what it has reserved (`DXGI_QUERY_VIDEO_MEMORY_INFO`).
///
/// Microsoft's "Residency" page: "Applications are encouraged to make a
/// reservation" of the memory they cannot go without; it "never increases
/// the budget higher than it would normally be", and "helps the OS kernel
/// quickly minimize the impact of large memory pressure situations". Until
/// 1.3.58 the layer reserved nothing, beside other programs that held 2 GB
/// of the card (22 December 2026). A title at this size cannot run on what
/// Windows lets it reserve, so all of that is asked for; it is only raised,
/// never taken back, in a run.
pub(crate) fn reservation(keep: Keep, available: u64, reserved: u64) -> Option<u64> {
    let target = match keep {
        Keep::Nothing => return None,
        Keep::Auto => available,
        Keep::Mb(mb) => mb.saturating_mul(1 << 20).min(available),
    };
    (target > reserved).then_some(target)
}

#[test]
fn the_reservation_is_what_windows_allows_and_only_rises() {
    const MB: u64 = 1 << 20;
    assert_eq!(parse_keep(None), Keep::Auto);
    assert_eq!(parse_keep(Some("auto")), Keep::Auto);
    assert_eq!(parse_keep(Some(" 0 ")), Keep::Nothing);
    assert_eq!(parse_keep(Some("off")), Keep::Nothing);
    assert_eq!(parse_keep(Some("4096")), Keep::Mb(4096));
    // All that may be reserved, once.
    assert_eq!(reservation(Keep::Auto, 6000 * MB, 0), Some(6000 * MB));
    assert_eq!(reservation(Keep::Auto, 6000 * MB, 6000 * MB), None);
    // In the background Windows allows less: what is set is left.
    assert_eq!(reservation(Keep::Auto, 2000 * MB, 6000 * MB), None);
    // Windows counting what is left to reserve instead of the whole: no
    // second, smaller reservation follows the first.
    assert_eq!(reservation(Keep::Auto, 0, 6000 * MB), None);
    // A number is a ceiling under what Windows allows.
    assert_eq!(reservation(Keep::Mb(4096), 6000 * MB, 0), Some(4096 * MB));
    assert_eq!(reservation(Keep::Mb(8192), 6000 * MB, 0), Some(6000 * MB));
    assert_eq!(reservation(Keep::Mb(u64::MAX), 6000 * MB, 0), Some(6000 * MB));
    assert_eq!(reservation(Keep::Nothing, 6000 * MB, 0), None);
    assert_eq!(reservation(Keep::Auto, 0, 0), None);
}

fn pressure_mode() -> PressureMode {
    static MODE: std::sync::OnceLock<PressureMode> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| {
        let mode = parse_pressure_mode(std::env::var("LARP_TEXTURE_PRESSURE").ok().as_deref());
        tracing::info!(?mode, "card memory: texture detail under memory pressure (LARP_TEXTURE_PRESSURE)");
        mode
    })
}

/// [`PressureMode::On`]: over the budget for [`CARD_ENTER`], stage 1; still
/// over [`CARD_ESCALATE`] later, stage 2; at or under the target (the budget
/// less its margin) for [`CARD_EXIT`], one stage back. Between the target
/// and the budget the stage holds, so detail does not flap at the line.
///
/// 1.3.11: also stage 1 *before* the budget, once the use has stayed over
/// the target for [`CARD_NEAR`] with the kept textures used up (`spent`):
/// nothing is then left to give back, and the next rise of the title's
/// demand goes over the budget. In the 1.3.10 run the use sat at the target
/// with the store empty from about 06:12; at 06:17 the title's geometry rose
/// 556 MB and ray tracing 200 MB in 90 s, the use passed the budget and the
/// frame rate fell from 24-26 to 13-15 (Windows demoting heaps). Stage 1 at
/// the target leaves the streamed textures' share of that headroom free.
#[derive(Default)]
struct CardPressure {
    stage: u8,
    rising: Option<bool>,
    since: Option<Instant>,
}

const CARD_ENTER: Duration = Duration::from_secs(1);
const CARD_ESCALATE: Duration = Duration::from_secs(10);
const CARD_EXIT: Duration = Duration::from_secs(30);
/// Over the target with the kept textures used up this long: stage 1.
const CARD_NEAR: Duration = Duration::from_secs(3);
/// [`CARD_EXIT`] while the cache has room to give ([`CacheGate`]).
const CARD_EXIT_ROOMY: Duration = Duration::from_secs(5);
/// The kept textures' bytes at or under which they count as used up.
pub(crate) const KEPT_SPENT: u64 = 128 << 20;

impl CardPressure {
    #[cfg(test)]
    fn observe(&mut self, now: Instant, over_budget: bool, under_target: bool) {
        self.observe_near(now, over_budget, under_target, false, CARD_EXIT);
    }

    /// [`CardPressure::observe`] with `spent`: over the target with the kept
    /// textures used up, which takes stage 0 to 1 after [`CARD_NEAR`]; and
    /// how long under the target takes a stage back (`exit`).
    fn observe_near(&mut self, now: Instant, over_budget: bool, under_target: bool, spent: bool, exit: Duration) {
        let (rising, delay) = if over_budget && self.stage < 2 {
            (true, if self.stage == 0 { CARD_ENTER } else { CARD_ESCALATE })
        } else if spent && self.stage == 0 {
            (true, CARD_NEAR)
        } else if under_target && self.stage > 0 {
            (false, exit)
        } else {
            self.rising = None;
            self.since = None;
            return;
        };
        if self.rising != Some(rising) {
            self.rising = Some(rising);
            self.since = Some(now);
        }
        let since = *self.since.get_or_insert(now);
        if now.saturating_duration_since(since) >= delay {
            self.stage = if rising { self.stage + 1 } else { self.stage - 1 };
            self.since = Some(now);
        }
    }
}

const LOW_VRAM_LIMIT: u64 = 8 << 30;
const PRESSURE_ENTER: Duration = Duration::from_millis(500);
const PRESSURE_EXIT: Duration = Duration::from_secs(2);

pub(crate) fn low_vram(physical: u64, nvidia: bool, mode: Option<&str>) -> bool {
    nvidia && physical != 0 && match mode.map(str::trim) {
        Some("1") => true,
        Some("0") => false,
        _ => physical <= LOW_VRAM_LIMIT,
    }
}

pub(crate) fn low_vram_profile(host: &crate::host::Host) -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        let mode = std::env::var("LARP_LOW_VRAM").ok();
        let enabled = low_vram(host.adapter_memory(), host.is_discrete_nvidia(), mode.as_deref());
        if enabled {
            tracing::info!("card memory: NVIDIA low VRAM profile enabled");
        }
        enabled
    })
}

#[derive(Default)]
struct StreamPressure {
    last_refusal_count: u64,
    last_refusal_at: Option<Instant>,
    condition_since: Option<Instant>,
    active: bool,
}

impl StreamPressure {
    fn observe(&mut self, now: Instant, over_budget: bool, refusals: u64) {
        if self.last_refusal_count != refusals {
            self.last_refusal_count = refusals;
            self.last_refusal_at = Some(now);
        }
        let recently_refused = self.last_refusal_at
            .is_some_and(|at| now.saturating_duration_since(at) < PRESSURE_EXIT);
        let pressured = over_budget && recently_refused;
        if pressured == self.active {
            self.condition_since = None;
            return;
        }
        let since = *self.condition_since.get_or_insert(now);
        let delay = if pressured { PRESSURE_ENTER } else { PRESSURE_EXIT };
        if now.saturating_duration_since(since) >= delay {
            self.active = pressured;
            self.condition_since = None;
        }
    }
}

static STREAM_PRESSURE_STAGE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// The texture pressure's stage now (`crate::hitch`).
pub(crate) fn pressure_stage() -> u8 {
    STREAM_PRESSURE_STAGE.load(Relaxed)
}

/// 1.3.12: the use counts as at the budget for the texture pressure within
/// this much of it. In the 1.3.11 run the use sat 0-150 MB under the budget
/// with stage 2 on from 06:44, and the system's budget dropped by up to
/// 160 MB for a moment five times (10,551 to 10,391 MB): each put the use
/// over and a frame took 550-620 ms (all five hitches of 200 ms or more were
/// over the budget; none in 187 windows under it).
const BUDGET_SAFETY: u64 = 256 << 20;

/// Whether the use is within [`BUDGET_SAFETY`] of the budget, or over it.
/// 1.3.14.kangaroo: also where the over-budget reclaim starts
/// (`crate::host`'s `reclaim_over_budget`).
pub(crate) fn near_budget(f: Figures) -> bool {
    f.budget > 0 && f.used.saturating_add(BUDGET_SAFETY) > f.budget
}

/// The streaming budget squeeze (1.3.12, `LARP_STREAM_SQUEEZE`, default on
/// with `LARP_TEXTURE_PRESSURE` on; `0` off): with texture pressure at stage
/// 2 and the use still near the budget ([`near_budget`]) for
/// [`SQUEEZE_ENTER`], the title's category budgets are lowered a step
/// (`crate::pager::squeeze`), then again after [`SQUEEZE_STEP`]; at or under
/// the target for [`SQUEEZE_EXIT`], a step back. The textures' two stages
/// free little (in the 1.3.11 run the use stayed at 10.5 GB for five minutes
/// at stage 2); the title's own budgets are its means to stream less.
#[derive(Default)]
struct Squeeze {
    level: u8,
    rising: Option<bool>,
    since: Option<Instant>,
}

const SQUEEZE_ENTER: Duration = Duration::from_secs(5);
const SQUEEZE_STEP: Duration = Duration::from_secs(15);
const SQUEEZE_EXIT: Duration = Duration::from_secs(45);
/// [`SQUEEZE_EXIT`] while the cache has room to give ([`CacheGate`]).
const SQUEEZE_EXIT_ROOMY: Duration = Duration::from_secs(10);

impl Squeeze {
    #[cfg(test)]
    fn observe(&mut self, now: Instant, pressed: bool, under_target: bool, most: u8) {
        self.observe_exit(now, pressed, under_target, most, SQUEEZE_EXIT);
    }

    /// `exit`: how long under the target takes a level back.
    fn observe_exit(&mut self, now: Instant, pressed: bool, under_target: bool, most: u8, exit: Duration) {
        let (rising, delay) = if pressed && self.level < most {
            (true, if self.level == 0 { SQUEEZE_ENTER } else { SQUEEZE_STEP })
        } else if under_target && self.level > 0 {
            (false, exit)
        } else {
            self.rising = None;
            self.since = None;
            return;
        };
        if self.rising != Some(rising) {
            self.rising = Some(rising);
            self.since = Some(now);
        }
        let since = *self.since.get_or_insert(now);
        if now.saturating_duration_since(since) >= delay {
            self.level = if rising { self.level + 1 } else { self.level - 1 };
            self.since = Some(now);
        }
    }
}

/// How long the use may stay near the budget with the cache giving: past it
/// what the cache gives does not hold the use, and detail goes too.
const CACHE_HOLDS: Duration = Duration::from_secs(10);
/// The kept textures' bytes from which detail comes back at the short waits:
/// four times [`KEPT_SPENT`], so what comes back is paid from the cache and
/// does not take it straight to where detail goes again.
const CACHE_ROOMY: u64 = 4 * KEPT_SPENT;
/// How long after the cache did not hold the use the long waits stand, the
/// first time; each time detail came back and the use then beat the cache
/// again, twice as long as before, up to [`CACHE_DOUBTED_MOST`]. (Else
/// detail comes and goes every 75 s for as long as a place asks too much:
/// 10 s near, 60 of doubt, 5 to come back.)
const CACHE_DOUBTED: Duration = Duration::from_secs(60);
const CACHE_DOUBTED_MOST: Duration = Duration::from_secs(16 * 60);

/// The cache goes before detail (1.3.58, [`cache_before_detail`]).
///
/// On 11 fast drives of 11 stage 1, often 2, came on with the use at
/// 10,317-10,387 MB of a budget of 10,539-10,570, while 1.8-2.2 GB of the
/// streamed textures were kept ones nothing showed: [`CardPressure`] asked
/// only how near the budget the use was. Microsoft ("Residency") has a
/// program under pressure destroy unused objects, and names heaps as the
/// unit of residency; a texture the player sees is not unused.
#[derive(Default)]
struct CacheGate {
    near_since: Option<Instant>,
    /// When the cache last did not hold the use.
    failed: Option<Instant>,
    /// How long that is held against it; `None`: [`CACHE_DOUBTED`].
    doubt: Option<Duration>,
}

impl CacheGate {
    /// From whether the use is `near` the budget, `over` it or `under` the
    /// target, the `kept` bytes and whether the cache can give (`gives`,
    /// `crate::mips::kept_can_give`): whether detail is to go, whether it may
    /// come back, and whether at the short waits.
    fn look(&mut self, now: Instant, near: bool, over: bool, under: bool, kept: u64, gives: bool) -> (bool, bool, bool) {
        self.near_since = near.then(|| self.near_since.unwrap_or(now));
        let held = self.near_since.is_some_and(|at| now.saturating_duration_since(at) >= CACHE_HOLDS);
        let press = over || (near && (!gives || held));
        let mut doubt = self.doubt.unwrap_or(CACHE_DOUBTED);
        let since = self.failed.map(|at| now.saturating_duration_since(at));
        if press {
            // Trusted again and failed again: longer this time, unless it held
            // for as long as it had been doubted.
            if let Some(since) = since.filter(|&s| s >= doubt) {
                doubt = if since < doubt * 2 + CACHE_HOLDS { (doubt * 2).min(CACHE_DOUBTED_MOST) } else { CACHE_DOUBTED };
            }
            (self.failed, self.doubt) = (Some(now), Some(doubt));
        }
        let trusted = !press && since.is_none_or(|since| since >= doubt);
        let roomy = trusted && !near && gives && kept >= CACHE_ROOMY;
        (press, under || roomy, roomy)
    }
}

/// The texture pressure's stage and the squeeze's level, by the card's use.
#[derive(Default)]
pub(crate) struct Detail {
    card: CardPressure,
    squeeze: Squeeze,
    gate: CacheGate,
}

impl Detail {
    /// The stage at figures `f` with `kept` bytes of kept textures; `cache`:
    /// whether they can give, `None` for the rule that does not ask
    /// (`LARP_CACHE_BEFORE_DETAIL=0`).
    pub(crate) fn look(&mut self, now: Instant, f: Figures, kept: u64, cache: Option<bool>, squeeze: bool) -> u8 {
        let (near, under) = (near_budget(f), f.used <= f.target());
        let spent = !under && kept <= KEPT_SPENT;
        let (press, clear, quick) = match cache {
            Some(gives) => self.gate.look(now, near, is_over_budget(f), under, kept, gives),
            None => (near, under, false),
        };
        let [card_exit, squeeze_exit] = if quick { [CARD_EXIT_ROOMY, SQUEEZE_EXIT_ROOMY] } else { [CARD_EXIT, SQUEEZE_EXIT] };
        self.card.observe_near(now, press, clear, spent, card_exit);
        if squeeze {
            self.squeeze.observe_exit(now, self.card.stage >= 2 && press, clear, crate::pager::SQUEEZE_MOST, squeeze_exit);
        }
        self.card.stage
    }
}

fn squeeze_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = !matches!(
            std::env::var("LARP_STREAM_SQUEEZE").map(|v| v.trim().to_ascii_lowercase()).as_deref(),
            Ok("0" | "off")
        );
        tracing::info!(on, "card memory: the title's streaming budgets lowered in play while textures alone do not hold the budget (LARP_STREAM_SQUEEZE)");
        on
    })
}

pub(crate) fn stream_pressure_tick() {
    if !TEXTURE_DROP_PLACED.load(Relaxed) {
        return;
    }
    let Some(host) = crate::host::host_if_initialized() else { return };
    let Some(f) = figures() else { return };
    let Some(mode) = effective_pressure(pressure_mode(), low_vram_profile(host), host.is_discrete_nvidia() && f.budget < 16 << 30)
    else {
        return;
    };
    let stage = if mode == PressureMode::On {
        static DETAIL: std::sync::LazyLock<Mutex<Detail>> = std::sync::LazyLock::new(|| Mutex::new(Detail::default()));
        let Ok(mut detail) = DETAIL.try_lock() else { return };
        let before = detail.squeeze.level;
        let cache = cache_before_detail().then(crate::mips::kept_can_give);
        let stage = detail.look(Instant::now(), f, crate::mips::kept_bytes_seen(), cache, squeeze_on());
        if detail.squeeze.level != before {
            crate::pager::squeeze(detail.squeeze.level, f);
        }
        stage
    } else {
        static PRESSURE: std::sync::LazyLock<Mutex<StreamPressure>> =
            std::sync::LazyLock::new(|| Mutex::new(StreamPressure::default()));
        let Ok(mut pressure) = PRESSURE.try_lock() else { return };
        pressure.observe(Instant::now(), is_over_budget(f), crate::pager::budget_refusals());
        u8::from(pressure.active)
    };
    if STREAM_PRESSURE_STAGE.swap(stage, Relaxed) != stage {
        tracing::info!(
            stage,
            used_mb = f.used >> 20,
            budget_mb = f.budget >> 20,
            target_mb = f.target() >> 20,
            kept_mb = crate::mips::kept_bytes_seen() >> 20,
            cache_can_give = crate::mips::kept_can_give(),
            "card memory: texture detail under memory pressure (stage 1: middle distances one level coarser; 2: nearest too)"
        );
    }
}

#[cfg(test)]
mod stream_pressure_tests {
    use super::*;

    #[test]
    fn profile_uses_physical_memory_and_honors_override() {
        for gib in [6, 8] {
            assert!(low_vram(gib << 30, true, None));
            assert!(!low_vram(gib << 30, true, Some("0")));
            assert!(!low_vram(gib << 30, false, Some("1")));
        }
        assert!(!low_vram(12 << 30, true, None));
        assert!(low_vram(12 << 30, true, Some("1")));
        assert!(!low_vram(0, true, Some("1")));
    }

    #[test]
    fn pressure_requires_both_signals_and_recovers_after_a_cooldown() {
        let now = Instant::now();
        let mut pressure = StreamPressure::default();
        pressure.observe(now, true, 0);
        pressure.observe(now + PRESSURE_ENTER, true, 0);
        assert!(!pressure.active);
        pressure.observe(now + PRESSURE_ENTER, false, 1);
        assert!(!pressure.active);
        let onset = now + 2 * PRESSURE_ENTER;
        pressure.observe(onset, true, 1);
        assert!(!pressure.active);
        pressure.observe(onset + PRESSURE_ENTER, true, 2);
        assert!(pressure.active);
        let recovery = onset + 2 * PRESSURE_ENTER;
        pressure.observe(recovery, false, 2);
        assert!(pressure.active);
        pressure.observe(recovery + PRESSURE_EXIT, false, 2);
        assert!(!pressure.active);
    }

    #[test]
    fn pressure_preserves_nearest_and_coarsest_band() {
        assert_eq!([0, 1, 2, 3].map(|band| texture_band(band, 0, 1)), [0, 0, 1, 3]);
        assert_eq!([0, 1, 2, 3].map(|band| texture_band(band, 1, 0)), [0, 0, 1, 2]);
        assert_eq!(texture_band(3, 1, 1), 2);
    }

    #[test]
    fn stage_two_takes_the_nearest_band_down_too() {
        assert_eq!([0, 1, 2, 3].map(|band| texture_band(band, 0, 2)), [0, 0, 1, 2]);
        assert_eq!([0, 1, 2, 3].map(|band| texture_band(band, 2, 2)), [0, 0, 0, 0]);
    }

    #[test]
    fn pressure_mode_parses_switch_words() {
        for v in ["1", "on", "ON", " true ", "yes"] {
            assert_eq!(parse_pressure_mode(Some(v)), PressureMode::On);
        }
        for v in ["0", "off", "false", "no"] {
            assert_eq!(parse_pressure_mode(Some(v)), PressureMode::Off);
        }
        for v in [None, Some(""), Some("auto"), Some("2")] {
            assert_eq!(parse_pressure_mode(v), PressureMode::Auto);
        }
    }

    #[test]
    fn near_budget_keeps_a_safety_margin() {
        let f = |used: u64, budget: u64| Figures { budget: budget << 20, system: budget << 20, used: used << 20, small: true };
        assert!(!near_budget(f(10_200, 10_551)));
        assert!(near_budget(f(10_300, 10_551)));
        assert!(near_budget(f(10_507, 10_404)));
        assert!(!near_budget(f(10_000, 0)));
    }

    #[test]
    fn squeeze_steps_down_under_pressure_and_back_when_clear() {
        let t = Instant::now();
        let mut s = Squeeze::default();
        s.observe(t, true, false, 2);
        s.observe(t + SQUEEZE_ENTER / 2, true, false, 2);
        assert_eq!(s.level, 0);
        s.observe(t + SQUEEZE_ENTER, true, false, 2);
        assert_eq!(s.level, 1);
        s.observe(t + SQUEEZE_ENTER + SQUEEZE_STEP, true, false, 2);
        assert_eq!(s.level, 2);
        s.observe(t + SQUEEZE_ENTER + SQUEEZE_STEP * 9, true, false, 2);
        assert_eq!(s.level, 2, "at most");
        // Between the target and near the budget: held.
        let c = t + SQUEEZE_ENTER + SQUEEZE_STEP * 10;
        s.observe(c, false, false, 2);
        s.observe(c + SQUEEZE_EXIT * 3, false, false, 2);
        assert_eq!(s.level, 2);
        s.observe(c + SQUEEZE_EXIT * 4, false, true, 2);
        s.observe(c + SQUEEZE_EXIT * 5, false, true, 2);
        assert_eq!(s.level, 1);
        s.observe(c + SQUEEZE_EXIT * 6, false, true, 2);
        assert_eq!(s.level, 0);
    }

    #[test]
    fn card_pressure_steps_up_at_the_target_once_the_kept_textures_are_spent() {
        let t = Instant::now();
        let mut c = CardPressure::default();
        // Over the target with kept textures left: nothing.
        c.observe_near(t, false, false, false, CARD_EXIT);
        c.observe_near(t + CARD_NEAR * 4, false, false, false, CARD_EXIT);
        assert_eq!(c.stage, 0);
        // Spent: stage 1 after CARD_NEAR, held there (stage 2 needs the budget).
        let s = t + CARD_NEAR * 5;
        c.observe_near(s, false, false, true, CARD_EXIT);
        c.observe_near(s + CARD_NEAR / 2, false, false, true, CARD_EXIT);
        assert_eq!(c.stage, 0);
        c.observe_near(s + CARD_NEAR, false, false, true, CARD_EXIT);
        assert_eq!(c.stage, 1);
        c.observe_near(s + CARD_NEAR * 20, false, false, true, CARD_EXIT);
        assert_eq!(c.stage, 1);
        // Over the budget from there: stage 2 after CARD_ESCALATE.
        let o = s + CARD_NEAR * 21;
        c.observe_near(o, true, false, true, CARD_EXIT);
        c.observe_near(o + CARD_ESCALATE, true, false, true, CARD_EXIT);
        assert_eq!(c.stage, 2);
        // Back under the target: one stage a CARD_EXIT.
        let u = o + CARD_ESCALATE * 2;
        c.observe_near(u, false, true, false, CARD_EXIT);
        c.observe_near(u + CARD_EXIT, false, true, false, CARD_EXIT);
        assert_eq!(c.stage, 1);
        c.observe_near(u + CARD_EXIT * 2, false, true, false, CARD_EXIT);
        assert_eq!(c.stage, 0);
    }

    /// The drives' budget, in MB, where "near" starts at 10,306. (With no
    /// variable and no host the target is a sixteenth under it: 9,901.)
    fn drive(used: u64) -> Figures {
        Figures { budget: 10_561 << 20, system: 10_561 << 20, used: used << 20, small: true }
    }

    #[test]
    fn detail_waits_for_the_cache_and_not_for_ever() {
        let t = Instant::now();
        let s = Duration::from_secs;
        assert!(near_budget(drive(10_317)) && !near_budget(drive(10_300)));
        let kept = 1890 << 20;
        // The rule before: 1.9 GB kept, and stage 1 after a second.
        let mut old = Detail::default();
        old.look(t, drive(10_317), kept, None, true);
        assert_eq!(old.look(t + s(1), drive(10_317), kept, None, true), 1);
        // The cache gives and the use falls in time: nothing.
        let mut d = Detail::default();
        for at in 0..9 {
            assert_eq!(d.look(t + s(at), drive(10_387), kept, Some(true), true), 0, "{at} s");
        }
        assert_eq!(d.look(t + s(9), drive(10_230), kept, Some(true), true), 0);
        // It gives, but the use does not come down: detail goes after all.
        for at in 20..=30 {
            assert_eq!(d.look(t + s(at), drive(10_387), kept, Some(true), true), 0, "{at} s");
        }
        assert_eq!(d.look(t + s(31), drive(10_387), kept, Some(true), true), 1);
        // It cannot give, or the use is over the budget: as before.
        for (used, gives) in [(10_387, false), (10_600, true)] {
            let mut d = Detail::default();
            d.look(t, drive(used), kept, Some(gives), true);
            assert_eq!(d.look(t + s(1), drive(used), kept, Some(gives), true), 1);
            assert_eq!(d.look(t + s(10), drive(used), kept, Some(gives), true), 1);
            assert_eq!(d.look(t + s(11), drive(used), kept, Some(gives), true), 2);
        }
    }

    #[test]
    fn detail_comes_back_soon_with_a_full_cache_but_does_not_flap() {
        let t = Instant::now();
        let s = Duration::from_secs;
        let pressed = || {
            let mut d = Detail::default();
            d.look(t, drive(10_600), 0, Some(false), true);
            assert_eq!(d.look(t + s(1), drive(10_600), 0, Some(false), true), 1);
            d
        };
        // Just after: the long wait, and only under the target.
        let mut d = pressed();
        d.look(t + s(2), drive(9_900), 1 << 30, Some(true), true);
        assert_eq!(d.look(t + s(31), drive(9_900), 1 << 30, Some(true), true), 1);
        assert_eq!(d.look(t + s(32), drive(9_900), 1 << 30, Some(true), true), 0);
        // Between the target and near the budget the rule before held it for
        // good; with a cache that can pay, back 5 s after the minute of doubt.
        let mut d = pressed();
        for at in 2..66 {
            assert_eq!(d.look(t + s(at), drive(10_260), 1 << 30, Some(true), true), 1, "{at} s");
        }
        assert_eq!(d.look(t + s(66), drive(10_260), 1 << 30, Some(true), true), 0);
        // A cache not grown back does not bring it.
        let mut d = pressed();
        d.look(t + s(100), drive(10_260), 300 << 20, Some(true), true);
        assert_eq!(d.look(t + s(200), drive(10_260), 300 << 20, Some(true), true), 1);
    }

    /// A place that asks for more than the cache can give for ten minutes:
    /// detail that comes back is taken again 15 s later. It may come back
    /// three times, not every 75 s; and after a long calm it is as at first.
    #[test]
    fn detail_does_not_come_and_go_all_the_time_where_the_cache_cannot_hold_the_use() {
        let t = Instant::now();
        let s = Duration::from_secs;
        let mut d = Detail::default();
        let (mut stage, mut returns, mut full_since) = (0, 0, Some(0));
        for at in 0..600 {
            // With full detail 10 s later near the budget, else clear of it.
            let near = full_since.is_some_and(|from| at >= from + 5);
            let now = d.look(t + s(at), drive(if near { 10_387 } else { 10_260 }), 1 << 30, Some(true), true);
            if now == 0 && stage > 0 {
                returns += 1;
                full_since = Some(at);
            } else if now > 0 {
                full_since = None;
            }
            stage = now;
        }
        assert!((1..=3).contains(&returns), "{returns} times back in 10 minutes");
        // An hour later: the first wait again.
        for at in 0..30 {
            d.look(t + s(4200 + at), drive(10_387), 1 << 30, Some(true), true);
        }
        let back = (4231..4400).find(|&at| d.look(t + s(at), drive(10_260), 1 << 30, Some(true), true) == 0);
        assert!(back.is_some_and(|at| at < 4300), "{back:?}");
    }

    /// Where the cache begins to go, by card: always before "near the budget",
    /// by more than a look gives; and with the small margin of a card of 6 or
    /// 8 GB, where "near" comes before the target, that is under the target.
    #[test]
    fn the_cache_goes_before_near_the_budget_on_every_card() {
        let mb = |n: u64| n << 20;
        assert_eq!(spend_from(mb(10_561)), mb(10_177));
        for budget in [5_200, 7_100, 8_900, 10_561, 15_000, 23_000].map(mb) {
            let from = spend_from(budget);
            let f = |used: u64| Figures { budget, system: budget, used, small: true };
            assert!(!near_budget(f(from + mb(96))), "a look's most before near: {}", budget >> 20);
            assert!(near_budget(f(from + SPEND_AHEAD + 1)), "{}", budget >> 20);
        }
        for budget in [5_200, 7_100].map(mb) {
            let target = budget - small_margin_for(budget);
            assert!(near_budget(Figures { budget, system: budget, used: target, small: true }));
            assert!(spend_from(budget) < target);
        }
        assert_eq!(spend_from(0), 0);
    }

    #[test]
    fn card_pressure_steps_up_after_delays_holds_between_and_steps_back() {
        let t = Instant::now();
        let mut c = CardPressure::default();
        c.observe(t, true, false);
        assert_eq!(c.stage, 0);
        c.observe(t + CARD_ENTER, true, false);
        assert_eq!(c.stage, 1);
        let s1 = t + CARD_ENTER;
        c.observe(s1 + CARD_ESCALATE / 2, true, false);
        assert_eq!(c.stage, 1);
        c.observe(s1 + CARD_ESCALATE, true, false);
        assert_eq!(c.stage, 2);
        let s2 = s1 + CARD_ESCALATE;
        c.observe(s2 + CARD_ESCALATE * 5, true, false);
        assert_eq!(c.stage, 2, "two stages at most");
        // Between the target and the budget: held, and the exit timer restarts.
        c.observe(s2 + CARD_EXIT, false, true);
        c.observe(s2 + CARD_EXIT * 2 - Duration::from_secs(1), false, false);
        c.observe(s2 + CARD_EXIT * 2, false, true);
        assert_eq!(c.stage, 2);
        let clear = s2 + CARD_EXIT * 2;
        c.observe(clear + CARD_EXIT, false, true);
        assert_eq!(c.stage, 1);
        c.observe(clear + CARD_EXIT * 2, false, true);
        assert_eq!(c.stage, 0);
        c.observe(clear + CARD_EXIT * 9, false, true);
        assert_eq!(c.stage, 0);
    }
}

/// The title's band choice is the layer's: [`ask_texture_drop`] reaches it.
pub fn texture_drop_placed() {
    TEXTURE_DROP_PLACED.store(true, Relaxed);
}

/// The texture detail's line for the menu: empty when it takes effect.
pub fn texture_drop_status() -> String {
    if TEXTURE_DROP_PLACED.load(Relaxed) {
        String::new()
    } else {
        larp_core::i18n::text("status.texture_drop_inactive").to_owned()
    }
}

/// Whether the streamed textures' heaps may grow by `bytes`: the use, with
/// what those heaps grew by since the frame's look, stays at or under the
/// target. With no figures, they may.
pub(crate) fn may_grow(bytes: u64) -> bool {
    let (Some(f), at_look) = look() else { return true };
    let grown = crate::texheap::bytes().map_or(0, |[heaps, _]| heaps.saturating_sub(at_look));
    let pending = if early_reclaim_enabled() { pending_copy_bytes() } else { 0 };
    f.used.saturating_add(grown).saturating_add(pending).saturating_add(bytes) <= f.target()
}

pub(crate) fn early_reclaim_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| larp_core::switch::on("LARP_EARLY_MEMORY_RECLAIM"))
}

fn pending_copy_bytes() -> u64 {
    IN_FLIGHT.load(Relaxed).saturating_add(PLACED_SINCE.load(Relaxed))
}

fn reclaim_pressure(active: bool, projected: u64, target: u64, reserve: u64) -> bool {
    if active { projected > target.saturating_sub(reserve) } else { projected >= target }
}

/// Early pressure drains only idle backing. Keep it active until there is
/// room below the target again, so one small release cannot reset it.
pub(crate) fn early_reclaim_pressure(f: Figures) -> bool {
    use std::sync::atomic::AtomicBool;
    static ACTIVE: AtomicBool = AtomicBool::new(false);
    if !early_reclaim_enabled() {
        return false;
    }
    let projected = f.used.saturating_add(pending_copy_bytes());
    let active = reclaim_pressure(ACTIVE.load(Relaxed), projected, f.target(), f.reserve());
    ACTIVE.store(active, Relaxed);
    active
}

#[test]
fn early_reclaim_has_distinct_entry_and_exit_watermarks() {
    assert!(!reclaim_pressure(false, 999, 1000, 100));
    assert!(reclaim_pressure(false, 1000, 1000, 100));
    assert!(reclaim_pressure(true, 999, 1000, 100));
    assert!(!reclaim_pressure(true, 900, 1000, 100));
}

/// Whether a copy of title memory of `bytes` may be made in the card's
/// memory instead of the PC's (`crate::shadow`): with it the use stays
/// under four fifths of the budget. Copies are made as the world loads,
/// before its textures and targets are on the card: the fifth is theirs.
/// With no figures, it may. What was allowed since the frame's look is
/// counted with the use: a load makes many copies between two looks.
pub(crate) fn may_place(bytes: u64) -> bool {
    let Some(f) = figures() else { return true };
    // (#3662: the heaps for copies being made count too, `IN_FLIGHT`.)
    let used = f.used.saturating_add(IN_FLIGHT.load(Relaxed));
    reserve_placement(&PLACED_SINCE, used, f.budget / 10 * 8, bytes)
}

/// What [`reserve`] said.
pub(crate) enum Reserve {
    Granted(Reservation),
    Refused,
    NoFigures,
}

/// Room for a heap of `bytes` about to be made for copies of title memory
/// (`crate::ownedslab`, #3662), held against the budget as [`may_place`]
/// counts it, but across looks (`IN_FLIGHT`) until the heap is in. Unlike
/// `may_place`, no figures means no.
pub(crate) fn reserve(bytes: u64) -> Reserve {
    reserve_under(bytes, |f| f.budget / 10 * 8)
}

/// Keep room for demand-paged resources before growing the optional GPU upload
/// scratch pool. Count unsampled and in-flight placements across worker threads.
pub(crate) fn reserve_upload_scratch(bytes: u64) -> Reserve {
    reserve_under(bytes, |f| f.budget.saturating_sub(256 << 20))
}

fn reserve_under(bytes: u64, limit: impl FnOnce(Figures) -> u64) -> Reserve {
    let Some(f) = figures() else { return Reserve::NoFigures };
    let used = f.used.saturating_add(PLACED_SINCE.load(Relaxed));
    if reserve_placement(&IN_FLIGHT, used, limit(f), bytes) {
        Reserve::Granted(Reservation { bytes })
    } else {
        Reserve::Refused
    }
}

/// A heap's bytes held against the budget while it is made: counted across
/// looks (`IN_FLIGHT`), then charged to the frame's placements when the heap
/// is in ([`Reservation::commit`]), or given back when dropped (the heap was
/// not made or not wanted, or the maker unwound).
#[must_use]
pub(crate) struct Reservation {
    bytes: u64,
}

impl Reservation {
    /// The heap is in: its bytes count as placed this frame, until the next
    /// look sees them in the use.
    pub(crate) fn commit(mut self) {
        commit_in(&IN_FLIGHT, &PLACED_SINCE, self.bytes);
        self.bytes = 0;
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if self.bytes > 0 {
            cancel_in(&IN_FLIGHT, self.bytes);
            crate::ahead::count(crate::ahead::counter::COPY_CANCELLED);
        }
    }
}

/// A reservation's bytes leave `in_flight` for `placed`.
fn commit_in(in_flight: &AtomicU64, placed: &AtomicU64, bytes: u64) {
    cancel_in(in_flight, bytes);
    placed.fetch_add(bytes, Relaxed);
}

/// A reservation's bytes given back: only its own (never below zero).
fn cancel_in(in_flight: &AtomicU64, bytes: u64) {
    let _ = in_flight.fetch_update(Relaxed, Relaxed, |n| Some(n.saturating_sub(bytes)));
}

fn reserve_placement(placed: &AtomicU64, used: u64, limit: u64, bytes: u64) -> bool {
    placed.fetch_update(Relaxed, Relaxed, |current| {
        let next = current.checked_add(bytes)?;
        (next <= limit.checked_sub(used)?).then_some(next)
    }).is_ok()
}

/// Read-only headroom check against the 80% card budget without mutating `PLACED_SINCE`.
pub(crate) fn has_card_headroom(bytes: u64) -> bool {
    let Some(f) = figures() else { return true };
    f.used + PLACED_SINCE.load(Relaxed) + IN_FLIGHT.load(Relaxed) + bytes <= f.budget / 10 * 8
}

/// Whether the host copies of the title's alias pool share memory as the
/// title's resources share pages (`crate::poolheap`): on a card whose
/// budget is under [`SHARE_UNDER`]. Sharing saves memory and nothing else,
/// so a card with room keeps a host copy of its own for each resource.
/// `LARP_ALIAS_SHARE=1` or `0` says it for the run, whatever the card.
pub(crate) fn share_pool() -> bool {
    static ASKED: std::sync::LazyLock<Option<bool>> =
        std::sync::LazyLock::new(|| match std::env::var("LARP_ALIAS_SHARE").as_deref() {
            Ok("1") => Some(true),
            Ok("0") => Some(false),
            _ => None,
        });
    // By the first figures there are, and then for the run: the budget
    // moves while the title runs, and a pool laid out is not taken apart.
    static BY_BUDGET: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    ASKED.unwrap_or_else(|| match BY_BUDGET.get() {
        Some(&share) => share,
        None => figures().is_some_and(|f| *BY_BUDGET.get_or_init(|| f.budget < SHARE_UNDER)),
    })
}

/// The budget under which the alias pool's host copies share memory
/// ([`share_pool`]): as a Series S, with a host copy each, the layer held
/// 9.4 to 9.7 GB on the card. (The system's budget is under the card's
/// size: a card of 10 GB has about 9.)
const SHARE_UNDER: u64 = 10 << 30;

/// A private validation build defaults the VRAM experiments on. Normal
/// builds keep experimental behavior opt-in. Explicit environment values win.
pub(crate) fn recovery_switch(name: &str) -> bool {
    if std::env::var_os(name).is_some() {
        return larp_core::switch::on(name);
    }
    option_env!("LIVELEEK_VRAM_PREVIEW") == Some("1")
        && crate::host::host_cell().get().and_then(Option::as_ref)
            .is_some_and(|host| host.is_discrete_nvidia() && !crate::host::on_wine())
}

pub(crate) fn reserve_rt_scratch(bytes: u64) -> Reserve {
    reserve_under(bytes, |f| f.target())
}

/// Whether the host copies of the title's alias pool share memory
/// (`crate::poolheap`), as far as is known now: by the card ([`share_pool`])
/// or from the first placement of the pool whose members need it
/// ([`share_pool_of`]). The buffer and window limits keep going by
/// [`share_pool`] alone. `LARP_ALIAS_SHARE` overrides both.
pub(crate) fn share_pool_backing() -> bool {
    share_pool() || BY_NEED.get().is_some()
}

/// Whether [`share_pool_backing`] may still become true by what a placement
/// of the pool needs ([`share_pool_of`]): a discrete NVIDIA card on Windows'
/// own driver (LarpCity #6272: no other was measured sharing above 10 GB),
/// with no `LARP_ALIAS_SHARE`, and `LARP_ALIAS_SHARE_BY_NEED` not `0` (on by
/// default since 1.3.29; 1.3.25 to 1.3.28 shared on any 12 GB NVIDIA card
/// under `LARP_ALIAS_SHARE_12GB`, which `0` still turns off). Not before
/// there are figures to go by.
pub(crate) fn may_share_by_need() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var_os("LARP_ALIAS_SHARE").is_none()
            && std::env::var_os("LARP_ALIAS_SHARE_BY_NEED").is_none_or(|_| larp_core::switch::on("LARP_ALIAS_SHARE_BY_NEED"))
            && std::env::var_os("LARP_ALIAS_SHARE_12GB").is_none_or(|_| larp_core::switch::on("LARP_ALIAS_SHARE_12GB"))
    }) && figures().is_some()
        && !crate::host::on_wine()
        && crate::host::host_cell().get().and_then(Option::as_ref).is_some_and(|h| h.is_discrete_nvidia())
}

/// Check eligibility before the layout is built. The pool measures the
/// savings before allocating and calls `shared_pool_by_need` on success.
pub(crate) fn share_pool_of(own: u64, figures: Option<Figures>) -> Option<AliasSharing> {
    if share_pool() {
        return Some(AliasSharing::ByCard);
    }
    let figures = figures?;
    if BY_NEED.get().is_some() || shares_by_need(may_share_by_need(), figures.budget, figures.target(), own) {
        return Some(AliasSharing::ByNeed);
    }
    None
}

#[derive(Clone, Copy)]
pub(crate) enum AliasSharing {
    ByCard,
    ByNeed,
}

impl AliasSharing {
    /// Explicit overrides and the legacy small-card path keep their
    /// behavior. For automatic sharing, require meaningful savings over
    /// the independent allocations after heap alignment and placed members.
    pub(crate) fn accepts(self, own: u64, planned: u64) -> bool {
        match self {
            Self::ByCard => true,
            Self::ByNeed => own.saturating_sub(planned) >= (own / 16).max(64 << 20),
        }
    }

    pub(crate) fn reason(self) -> &'static str {
        match self {
            Self::ByCard => "by the card (budget under 10 GB, or LARP_ALIAS_SHARE=1)",
            Self::ByNeed => "by need (working target and layout savings)",
        }
    }
}

/// Keep considering subsequent generations once shared backing has been
/// created. A failed or declined layout does not latch this decision.
static BY_NEED: std::sync::OnceLock<()> = std::sync::OnceLock::new();

pub(crate) fn shared_pool_by_need(sharing: AliasSharing) {
    if matches!(sharing, AliasSharing::ByNeed) {
        BY_NEED.get_or_init(|| ());
    }
}

/// Whether the pool is shared by need: on a budget under 16 GiB, whenever
/// there is a working target, whatever the pool's own size. The layout's
/// savings gate ([`AliasSharing::accepts`]: at least a sixteenth of the
/// independent size, and 64 MiB) decides whether sharing is worth it.
///
/// 1.3.29 to 1.3.43 also asked for the pool's own size to pass a quarter of
/// the target (LarpCity #6272's rule). The decision is made at the pool's
/// layout, while the card is still nearly empty, and the 1.3.44 data run
/// (RTX 5070, 3440x1440) came in under it: 2,326 MiB against a quarter of
/// 9,639, so the pool stayed unshared for the whole session and the card sat
/// over its budget from minute 12 on (peak 11,249 of 10,478 MB). 1.3.28's
/// fixed sharing held the same pool in 1,534 of 2,366 MB.
fn shares_by_need(by_need: bool, budget: u64, target: u64, _own: u64) -> bool {
    by_need && budget < 16 << 30 && target > 0
}

#[test]
fn alias_sharing_admits_the_observed_ultrawide_pool_with_headroom() {
    let mib = |n: u64| n << 20;
    assert!(shares_by_need(true, mib(10579), mib(10579), mib(2366)));
    assert!(shares_by_need(true, mib(10579), mib(9043), mib(2366)));
    assert!(shares_by_need(true, mib(11323), mib(9787), mib(3400)));
    assert!(shares_by_need(true, mib(10579), mib(9043), mib(1800)));
    // The 1.3.44 data run: under a quarter of the target, shared all the same.
    assert!(shares_by_need(true, mib(11175), mib(9639), mib(2326)));
    assert!(!shares_by_need(true, mib(16384), mib(14848), mib(5855)));
    assert!(!shares_by_need(false, mib(10579), mib(9043), mib(2366)));
    assert!(!shares_by_need(true, mib(10579), 0, mib(2366)));
}

#[test]
fn automatic_alias_sharing_requires_savings_after_all_heap_costs() {
    let mib = |n: u64| n << 20;
    assert!(AliasSharing::ByNeed.accepts(mib(2366), mib(1534)));
    assert!(!AliasSharing::ByNeed.accepts(mib(2366), mib(2300)));
    assert!(!AliasSharing::ByNeed.accepts(mib(2366), mib(2400)));
    assert!(AliasSharing::ByCard.accepts(mib(2366), mib(2400)));
}

/// The bytes [`may_place`] allowed, and reservations committed, since the
/// last look at the system (the use of the next look has them).
static PLACED_SINCE: AtomicU64 = AtomicU64::new(0);
/// The bytes of [`Reservation`]s whose heaps are being made: kept across a
/// look, until each is committed or given back (#3662).
static IN_FLIGHT: AtomicU64 = AtomicU64::new(0);

// What was given up and what went past the target, since the last line.
const LOOKS: usize = 0;
const LOOKS_OVER: usize = 1;
/// Kept textures dropped for the target, and their bytes.
pub(crate) const KEPT_DROPPED: usize = 2;
pub(crate) const KEPT_DROPPED_BYTES: usize = 3;
/// Textures placed in a heap made past the target (no room in the heaps
/// there were), and textures larger than a heap, given one of their own.
pub(crate) const PAST_TARGET: usize = 4;
pub(crate) const OWN_HEAP: usize = 5;
/// Streamed textures placed; those of them placed on 4 KiB, and the bytes
/// that took less than the default alignment would have
/// (`crate::texheap`).
pub(crate) const PLACED: usize = 6;
pub(crate) const PLACED_SMALL: usize = 7;
pub(crate) const PLACED_SMALL_SAVED: usize = 8;
/// Changes of a named mip texture (`crate::mips` `Store::find`): answered
/// from a kept texture; not in the store; of those, a name the trim had
/// dropped before (made again).
pub(crate) const KEPT_FOUND: usize = 9;
pub(crate) const NOT_FOUND: usize = 10;
pub(crate) const MADE_AGAIN: usize = 11;
/// Looks at which the trim emptied the store short of its goal.
pub(crate) const TRIM_SHORT: usize = 12;
/// Looks at which the trim's ask exceeded free space + every kept texture.
pub(crate) const OUT_OF_REACH: usize = 13;
const COUNTS: usize = 14;

static COUNT: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];

/// Counts `n` of `what` (one of the constants above).
pub(crate) fn add(what: usize, n: u64) {
    COUNT[what].fetch_add(n, Relaxed);
}

/// The count of `what` now, not emptied (`crate::hitch`; emptied by each
/// account line).
pub(crate) fn count_now(what: usize) -> u64 {
    COUNT[what].load(Relaxed)
}

/// The budget's part of the account's line (`crate::hostmem` `line`), with
/// `kept` bytes of kept textures and the account `a`; the counts are since
/// the last call.
pub(crate) fn line(a: &crate::hostmem::Account, kept: u64) -> String {
    let c: [u64; COUNTS] = std::array::from_fn(|i| COUNT[i].swap(0, Relaxed));
    let mb = |b: u64| b >> 20;
    let Some(f) = figures() else {
        return "; the card's budget: the system reports no figures, so nothing is bounded".to_owned();
    };
    let mut by = [0u64; CLASSES.len()];
    for (pool, bytes) in a.largest(crate::hostmem::Place::Card) {
        by[class(pool) as usize] += bytes;
    }
    // The kept textures are the streamed pool's cache; the heaps' free
    // space is nobody's.
    let kept = kept.min(by[Class::TitleDemand as usize]);
    by[Class::TitleDemand as usize] -= kept;
    by[Class::Cache as usize] += kept + a.free[crate::hostmem::Place::Card as usize];
    let named: u64 = by.iter().sum();
    by[Class::Required as usize] += f.used.saturating_sub(named);
    let classes = CLASSES.iter().map(|&(class, name)| format!("{name} {}", mb(by[class as usize]))).collect::<Vec<_>>().join(", ");
    let heaps = crate::texheap::blocks().map_or(String::new(), |[blocks, pooled, all]| {
        format!(
            "; the streamed textures' heaps: {blocks} blocks ({} MB pooled), {} MB in heaps of one texture",
            mb(pooled),
            mb(all.saturating_sub(pooled))
        )
    }) + &crate::texheap::transient_blocks()
        .filter(|_| crate::texheap::transient_pools_on())
        .map_or(String::new(), |[count, bytes]| format!(", {count} of them ({} MB) the streamed mips' own", mb(bytes)));
    format!(
        "; the card's budget: target {} of a budget of {}{}, the use {} it by {}; by class: {classes} (what no pool names \
         is with the required){heaps}; since the last line: {} of {} looks over the target, {} kept textures dropped for \
         it ({} MB), {} textures placed in a heap made past it, {} given a heap of their own; of {} streamed textures \
         placed {} on 4 KiB, {} MB less than at 64 KiB; changes of named mip textures: {} from a kept texture, {} not \
         kept ({} of them dropped by the trim before: made again); {} looks the trim emptied the store short of its \
         ask of {} MB free (or of the floor, below) ({}); {} looks the ask was out of reach of the free space and \
         every kept texture ({})",
        mb(f.target()),
        mb(f.budget),
        if f.budget < f.system { " (--card-budget)" } else { "" },
        if f.used > f.target() { "over" } else { "under" },
        mb(f.used.abs_diff(f.target())),
        c[LOOKS_OVER],
        c[LOOKS],
        c[KEPT_DROPPED],
        mb(c[KEPT_DROPPED_BYTES]),
        c[PAST_TARGET],
        c[OWN_HEAP],
        c[PLACED],
        c[PLACED_SMALL],
        mb(c[PLACED_SMALL_SAVED]),
        c[KEPT_FOUND],
        c[NOT_FOUND],
        c[MADE_AGAIN],
        c[TRIM_SHORT],
        mb(f.trim_asked(trim_capped())),
        if trim_capped() { "capped at the reserve while within budget" } else { "not capped: LARP_TRIM_CAP=0" },
        c[OUT_OF_REACH],
        if trim_v2() {
            format!("the store kept, held at a floor of {} MB free: LARP_TRIM_V2", mb(crate::mips::trim_floor_now(&f)))
        } else {
            "the store emptied: LARP_TRIM_V2=0".to_owned()
        },
    ) + &crate::mips::cause::line()
}

#[cfg(test)]
mod overbudget_tests {
    use std::ffi::OsStr;

    use super::{CliffTracker, Figures, is_over_budget, parse_reclaim_switch};

    #[test]
    fn reclaim_switch_defaults_on_and_honors_disable_words() {
        assert!(parse_reclaim_switch(None));
        assert!(parse_reclaim_switch(Some(OsStr::new(""))));
        assert!(parse_reclaim_switch(Some(OsStr::new("1"))));
        assert!(parse_reclaim_switch(Some(OsStr::new("on"))));
        for off in ["0", "off", "OFF", "false", "FALSE", "no", "NO", " 0 ", "off\r\n"] {
            assert!(!parse_reclaim_switch(Some(OsStr::new(off))), "{off:?} should disable");
        }
    }

    #[test]
    fn is_over_budget_requires_positive_budget_and_strict_excess() {
        assert!(!is_over_budget(Figures { budget: 0, system: 0, used: 100, small: false }));
        assert!(!is_over_budget(Figures { budget: 1000, system: 1000, used: 1000, small: false }));
        assert!(is_over_budget(Figures { budget: 1000, system: 1000, used: 1001, small: false }));
    }

    #[test]
    fn cliff_tracker_triggers_after_three_slow_overbudget_samples_and_cools_down() {
        let mut tracker = CliffTracker::new();
        assert!(!tracker.observe(1_000, true, 110.0, 0.0));
        assert!(!tracker.observe(2_000, true, 120.0, 0.0));
        // Recovery resets the streak.
        assert!(!tracker.observe(3_000, false, 120.0, 0.0));
        assert!(!tracker.observe(4_000, true, 120.0, 0.0));
        assert!(!tracker.observe(5_000, true, 50.0, 30.0));

        // 3 consecutive severe (<10 FPS) over-budget samples trigger regardless of gpu_ms.
        assert!(!tracker.observe(6_000, true, 100.0, 0.0));
        assert!(!tracker.observe(7_000, true, 115.0, 0.0));
        assert!(tracker.observe(8_000, true, 125.0, 0.0));

        // Suppressed during 60s cooldown even after 3 more slow samples.
        assert!(!tracker.observe(9_000, true, 125.0, 40.0));
        assert!(!tracker.observe(10_000, true, 125.0, 40.0));
        assert!(!tracker.observe(11_000, true, 125.0, 40.0));

        // Heavy non-paged scene (65 ms frame, low GPU wait) does NOT trigger.
        assert!(!tracker.observe(66_000, true, 65.0, 4.0));
        assert!(!tracker.observe(67_000, true, 65.0, 4.0));
        assert!(!tracker.observe(68_000, true, 65.0, 4.0));

        // WDDM paging cliff (63-80 ms frame with >=15 ms GPU wait) triggers after 3 samples.
        assert!(!tracker.observe(69_000, true, 63.0, 25.0));
        assert!(!tracker.observe(70_000, true, 75.0, 32.0));
        assert!(tracker.observe(71_000, true, 80.0, 38.0));
    }
}

#[cfg(test)]
mod placement_budget_tests {
    use super::*;

    #[test]
    fn only_one_racing_request_can_take_the_last_bytes() {
        let placed = AtomicU64::new(0);
        let barrier = std::sync::Barrier::new(8);
        let winners = std::thread::scope(|s| {
            let workers: Vec<_> = (0..8).map(|_| s.spawn(|| {
                barrier.wait();
                reserve_placement(&placed, 16, 24, 8)
            })).collect();
            workers.into_iter().map(|w| usize::from(w.join().unwrap())).sum::<usize>()
        });
        assert_eq!(winners, 1);
        assert_eq!(placed.load(Relaxed), 8);
        assert!(!reserve_placement(&placed, 25, 24, 0));
        assert!(!reserve_placement(&placed, 0, u64::MAX, u64::MAX));
        assert_eq!(placed.load(Relaxed), 8);
    }
}

#[cfg(test)]
mod reserve_tests {
    use super::*;

    const MB: u64 = 1 << 20;

    #[test]
    fn a_small_card_holds_half_the_free_space_a_larger_one_does() {
        // A 6 GB laptop card's budget: a thirty-second.
        assert_eq!(reserve_for(5229 * MB, true), 5229 * MB / 32);
        // Never under 128 MB on a small card, nor 256 MB on another.
        assert_eq!(reserve_for(2048 * MB, true), 128 * MB);
        assert_eq!(reserve_for(2048 * MB, false), 256 * MB);
        assert_eq!(reserve_for(8 << 30, false), 512 * MB);
        assert_eq!(reserve_for(32 << 30, false), 1 << 30);
    }

    #[test]
    fn the_class_is_the_cards_and_does_not_move_with_its_budget() {
        // Cards under 14 GiB (6-12 GB class) use the tighter 1/32 reserve;
        // 14+ GiB (16-24 GB) or unknown size keep the 1/16 reserve.
        for gib in [2u64, 4, 6, 8, 10, 12] {
            assert!(small_card(gib << 30), "{gib} GiB");
            assert!(small_card((gib << 30) - 200 * MB), "under {gib} GiB");
        }
        for physical in [0, 14 << 30, 16 << 30, 24 << 30] {
            assert!(!small_card(physical), "{} MB", physical / MB);
        }
        // A 16 GB card whose budget dips under 12 GiB (another app takes VRAM)
        // stays in the 1/16 class with no step at any line.
        let budgets = [14_000 * MB, 12_000 * MB, 10_000 * MB, 8_000 * MB, 12_000 * MB];
        let large = small_card(16 << 30);
        for pair in budgets.windows(2) {
            let (a, b) = (reserve_for(pair[0], large), reserve_for(pair[1], large));
            assert!(a.abs_diff(b) <= pair[0].abs_diff(pair[1]) / 16 + 1, "{} -> {} MB", pair[0] / MB, pair[1] / MB);
        }
        // A 12 GB card stays at a thirty-second (~328 MB at 10.5 GB budget).
        let mid = small_card(12 << 30);
        assert_eq!(reserve_for(10_496 * MB, mid), 10_496 * MB / 32);
        // A 6 GB card's likewise stays at a thirty-second around 6 GiB.
        let small = small_card(6 << 30);
        assert_eq!(reserve_for(6200 * MB, small), 6200 * MB / 32);
        assert_eq!(reserve_for(5900 * MB, small), 5900 * MB / 32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_look_snapshot_requires_same_frame_revision_and_fresh_timestamp() {
        let at = Instant::now();
        let snapshot = LocalLook {
            frame: 17,
            at,
            revision: 8,
            figures: None,
            heaps: 4096,
        };

        assert!(snapshot.valid(17, 8, at + HELD - Duration::from_nanos(1)));
        assert!(!snapshot.valid(18, 8, at));
        assert!(!snapshot.valid(17, 10, at));
        assert!(!snapshot.valid(17, 9, at));
        assert!(!snapshot.valid(17, 8, at + HELD));
    }

    #[test]
    fn revision_write_restores_even_parity_after_unwind_and_allows_refresh() {
        use std::panic::{AssertUnwindSafe, catch_unwind};

        let revision = AtomicU64::new(0);
        let at = Instant::now();
        let old = LocalLook {
            frame: 17,
            at,
            revision: 0,
            figures: None,
            heaps: 0,
        };

        let mut values = (None, 0);
        let panicked = catch_unwind(AssertUnwindSafe(|| {
            write_revision(&revision, || {
                values = (None, 2048);
                panic!("injected snapshot refresh failure");
            });
        }));
        assert!(panicked.is_err());
        assert_eq!(
            values.1, 2048,
            "the injected refresh reached its partial-write point"
        );

        let after_unwind = revision.load(Acquire);
        assert_eq!(
            after_unwind & 1,
            0,
            "an unwound writer must close its revision"
        );
        assert!(
            !old.valid(17, after_unwind, at),
            "the pre-panic snapshot must be invalidated"
        );

        // A subsequent refresh must publish a new, usable local snapshot.
        let (figures, heaps) = write_revision(&revision, || {
            values = (None, 4096);
            values
        });
        assert_eq!(values.1, 4096);
        let refreshed = LocalLook {
            frame: 18,
            at: Instant::now(),
            revision: revision.load(Acquire),
            figures,
            heaps,
        };
        assert!(refreshed.valid(18, revision.load(Acquire), Instant::now()));
        LOCAL_LOOK.with(|cache| cache.set(Some(refreshed)));
        assert!(LOCAL_LOOK.try_with(Cell::get).unwrap().is_some_and(|look| {
            look.valid(18, revision.load(Acquire), Instant::now()) && look.heaps == 4096
        }));
    }

    #[test]
    fn failed_shared_refresh_invalidates_held_timestamp_and_retries_before_reuse() {
        use std::panic::{AssertUnwindSafe, catch_unwind};

        let revision = AtomicU64::new(0);
        let old_figures = Figures {
            budget: 8192,
            system: 8192,
            used: 1024,
            small: false,
        };
        let mut look = Look {
            frame: 7,
            at: Some(Instant::now()),
            figures: Some(old_figures),
            heaps: 512,
        };
        assert!(look_is_held(&look, 7), "the old same-frame snapshot starts reusable");

        let mut computed_figures = false;
        let panicked = catch_unwind(AssertUnwindSafe(|| {
            refresh_look(&mut look, 7, &revision, || {
                let figures = Some(Figures {
                    budget: 4096,
                    system: 4096,
                    used: 2048,
                    small: false,
                });
                computed_figures = figures.is_some_and(|f| f.used == 2048);
                panic!("injected heap snapshot failure");
            });
        }));
        assert!(panicked.is_err());
        assert!(computed_figures, "the first read completed before the injected panic");
        assert_eq!(revision.load(Acquire) & 1, 0, "unwind must close the revision");
        assert!(
            look.at.is_none(),
            "a failed refresh must invalidate the old held timestamp"
        );
        assert_eq!(
            look.figures.unwrap().used,
            1024,
            "computed figures must not be partially published"
        );
        assert_eq!(
            look.heaps,
            512,
            "the old heap count must remain until a complete refresh"
        );
        assert!(!look_is_held(&look, 7), "the next lookup must not reuse the old snapshot");

        let mut reads = 0;
        if !look_is_held(&look, 7) {
            refresh_look(&mut look, 7, &revision, || {
                reads += 1;
                let figures = Some(Figures {
                    budget: 4096,
                    system: 4096,
                    used: 2048,
                    small: false,
                });
                reads += 1;
                let heaps = 4096;
                (figures, heaps)
            });
        }
        assert_eq!(reads, 2, "the retry must repeat both fallible reads");
        assert!(look_is_held(&look, 7));
        assert_eq!(look.figures.unwrap().used, 2048);
        assert_eq!(look.heaps, 4096);
    }
}

/// #3662's charges on ours' atomics: what is placed and what is in flight
/// both count, a look clears only the placed, a reservation commits or
/// cancels its own bytes.
#[cfg(test)]
mod reservation_tests {
    use super::{cancel_in, commit_in, reserve_placement};
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    const MB: u64 = 1 << 20;

    #[test]
    fn the_last_room_is_granted_once_and_in_flight_outlives_a_look() {
        // A budget of 1,000 MB, 700 MB in use: four fifths leave 100 MB.
        let (limit, used) = (1000 * MB / 10 * 8, 700 * MB);
        let (placed, in_flight) = (AtomicU64::new(0), AtomicU64::new(0));
        assert!(reserve_placement(&placed, used + in_flight.load(Relaxed), limit, 84 * MB));
        assert!(reserve_placement(&in_flight, used + placed.load(Relaxed), limit, 16 * MB));
        assert!(!reserve_placement(&in_flight, used + placed.load(Relaxed), limit, 16 * MB));
        assert!(!reserve_placement(&placed, used + in_flight.load(Relaxed), limit, 1));
        // A look: the placed bytes are in the use now, the reservation is not.
        placed.store(0, Relaxed);
        assert!(reserve_placement(&placed, used + in_flight.load(Relaxed), limit, 84 * MB));
        assert!(!reserve_placement(&placed, used + in_flight.load(Relaxed), limit, 1));
    }

    #[test]
    fn a_reservation_commits_or_cancels_its_own_bytes() {
        let (placed, in_flight) = (AtomicU64::new(0), AtomicU64::new(32 * MB));
        commit_in(&in_flight, &placed, 16 * MB);
        assert_eq!((placed.load(Relaxed), in_flight.load(Relaxed)), (16 * MB, 16 * MB));
        cancel_in(&in_flight, 16 * MB);
        assert_eq!(in_flight.load(Relaxed), 0);
        cancel_in(&in_flight, 16 * MB);
        assert_eq!(in_flight.load(Relaxed), 0, "never below zero");
    }
}

#[cfg(test)]
mod trim_cap_tests {
    use super::{Figures, parse_trim_switch};

    const MB: u64 = 1 << 20;

    #[test]
    fn trim_switches_default_on_and_honor_disable_words() {
        assert!(parse_trim_switch(None));
        assert!(parse_trim_switch(Some("")));
        assert!(parse_trim_switch(Some("1")));
        assert!(parse_trim_switch(Some("on")));
        assert!(parse_trim_switch(Some("true")));
        for off in ["0", "off", "OFF", "false", "FALSE", "no", "NO", " 0 "] {
            assert!(!parse_trim_switch(Some(off)), "{off:?}");
        }
    }

    #[test]
    fn trim_asked_caps_at_reserve_within_budget_and_releases_cap_over_budget() {
        // 12 GB class (small=true, reserve = budget/32 = 329 MB, target = budget - budget/16 = 9896 MB).
        let budget = 10_556 * MB;
        let in_budget = Figures { budget, system: budget, used: 10_400 * MB, small: true };
        assert_eq!(in_budget.trim_asked(true), in_budget.reserve());
        assert!(in_budget.trim_asked(false) > in_budget.reserve());

        // Over WDDM budget (used > budget): safety valve releases cap so VRAM sheds cache uncapped.
        let over_budget = Figures { budget, system: budget, used: 11_100 * MB, small: true };
        let expected_uncapped = over_budget.used + over_budget.reserve() - over_budget.target();
        assert_eq!(over_budget.trim_asked(true), expected_uncapped);
        assert_eq!(over_budget.trim_asked(false), expected_uncapped);
    }
}
