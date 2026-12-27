//! The layer's allocator of streamed memory, in place of the title's pager.
//!
//! **What it replaces.** The title's pager hands streamed resources
//! address ranges in two windows (A for the CPU, B for the GPU) and
//! maps pool pages under them with page-mapping calls on its own copy
//! queue. Here the windows are one
//! arena of ordinary title memory, write-watched like any plain reservation
//! (`crate::watch`), and nothing is mapped or unmapped in it: the
//! front end replaces the pager's entry points whole (`apps/larp`
//! `hooks::stream_pager`) and they call this module. `xmem_pager_init`
//! publishes the arena as both windows, so every address the title derives
//! from them (window B to A and back) is the arena address itself; the
//! title's own windows stay reserved and idle.
//!
//! **The arena.** A reservation of the window's size in the title's own
//! window's address range, made by the runtime as the title's plain
//! reservations are (`larp_hle` xmem `XMemVirtualAlloc`, registered in
//! `crate::regions`). Its pages are committed where the title's pager
//! mapped pool pages and decommitted where it unmapped them: a block's
//! first pages, as many as its chunk's size rounded to 64 KiB (the title
//! maps no more of a block), and a small page, at the hand-out; all of them
//! when the block or the emptied small page goes back to the free ones
//! (one a storage read still writes: when it leaves its rest). So what the
//! process has committed of the arena is what is handed out, and a title
//! or layer access to memory given back faults as it would on the console
//! once the unmap ran, where it read whatever the next owner wrote. The
//! layer's own reads of title memory at an address it holds from before a
//! release go through the kernel and fail there (`crate::safecopy`). Two
//! of its accesses come after the recording. The rectangle expansion
//! (`crate::draw`) reads its vertices at the submission: a streamed
//! buffer's only where a pipeline got no rectangle stage and its vertex
//! buffer is a piece (the pieces' line counts those reads). It reads a
//! piece's system copy with a copy that fails instead of faulting
//! (`crate::safecopy` `copy_known`): a page decommitted by then leaves the
//! rectangles zeroed and not drawn (counted in the pieces' line), and one
//! handed out again holds the next owner's bytes, as on the console. A
//! read-back's rows (`crate::host` `read_backs`) are written to the
//! address of the title's buffer object, which for a streamed buffer is
//! its piece's and no memory at all (`crate::pieces`).
//!
//! **The shapes.** As the title's pager hands them out:
//! - A chunk of over 61441 bytes gets a block of its own: 64 KiB pages, a
//!   power of two of them, aligned to the block's size, from a buddy
//!   allocator over the arena's pages ([`Buddy`]); the lowest free address
//!   that fits is taken.
//! - A smaller chunk gets 4 KiB slots in a small page (one 64 KiB page of 16
//!   slots); a chunk of the CPU (a resource map's virtual chunk) and one of
//!   the GPU (a physical chunk) never share a page. The first run of free
//!   slots that fits is taken, in the lowest page that has one.
//! - A map with a page count (`small_pages`, the trim of its last virtual
//!   chunk) gives back all of that chunk but its first slots: its page
//!   becomes a small page whose first `small_pages` slots stay handed out.
//!
//! **The budget.** The title's counter `g_mem_stream_pool_used` is kept as
//! the title's pager keeps it, under the title's own lock
//! (`g_xmem_pager_lock`, through the title's lock functions): a block costs
//! its chunk's size rounded to 64 KiB, a new small page adds 64 KiB, and an
//! emptied small page takes it back. A map reserves its
//! blocks' budget first; small chunks reuse existing pages before charging
//! for a new one. Any budget refusal sets `g_mem_stream_starved`, and a
//! failed map returns its reservation and all its hand-outs. The peak is
//! kept. This module keeps its own count from what it holds, for the frame
//! line beside the title's.
//!
//! **The GPU side.** Nothing of the arena is on the card: a buffer whose
//! memory lies in it has a piece of the layer's buffers (`crate::pieces`),
//! made from its bytes there and released when the memory comes back here
//! (a block, a small page's slots), and the ray-tracing structures named
//! in that memory end with it (`crate::rt::released`). Mip levels hold no
//! range of the arena: they are held under handles (`crate::mips`). A
//! loaded texture's bytes come with its chunk and go to the card under a
//! handle at the place; the pages that hold nothing else stay handed out
//! and committed, their content given up (`crate::streamed::placed`). Where
//! the title's pager would have unmapped pages of window B, the texture
//! events hear it (`crate::texevents::unmapped`).
//!
//! **Reads in flight.** The title's pager counts a block's users: a storage
//! read into a block holds it from its enqueue to its batch's poll, so a
//! block released meanwhile is not handed out again until the read is done.
//! Here a block or an emptied small page that a read the layer serves still
//! writes ([`install`]'s question, answered by the storage queue) rests
//! until it does not, and is looked at again before the next block is taken.
//! The title's count leaves at the release, as the title's does.
//!
//! **Checks.** A wrong hand-out corrupts memory silently. Every hand-out is
//! taken from free space only, so two live ones cannot overlap; every
//! release is checked against what is live there (a block of that shape, or
//! slots all handed out), and one that does not match is refused and said
//! loudly ([`breach`]).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::{self, Relaxed}};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// The pager's page and a small page's slot.
pub const PAGE: usize = 64 << 10;
const SLOT: usize = 4 << 10;
/// The smallest chunk that gets a block of its own (the title's
/// `xmem_pager_alloc_resource_map`: a chunk of 0 to 61441 bytes gets slots).
const BIG: u64 = 61442;
/// Orders of the buddy allocator: blocks of 1 to 2^MAX_ORDER pages.
const MAX_ORDER: usize = 20;

/// Where the title keeps what the allocator works with: offsets resolved to
/// addresses in its image.
#[derive(Clone, Copy, Debug)]
pub struct Title {
    /// `g_xmem_pager_lock` and the title's functions that take and give
    /// it (`fn(&lock)`).
    pub lock: usize,
    pub lock_fn: usize,
    pub unlock_fn: usize,
    /// `g_mem_stream_pool_used`, `g_mem_stream_pool_budget` (eight bytes
    /// each), `g_mem_stream_starved` (a byte) and the peak of the used
    /// count (eight bytes).
    pub used: usize,
    pub budget: usize,
    pub starved: usize,
    pub peak: usize,
    /// `g_mem_stream_category_budgets`: [`CATEGORIES`] budgets of eight
    /// bytes each.
    pub categories: usize,
}

/// The title's streaming categories, each with a budget of its own.
const CATEGORIES: usize = 10;

/// Where the title keeps the allocator's lock and counters ([`install`]).
static TITLE: OnceLock<Title> = OnceLock::new();
/// The category-scaling target the launch asked for, in bytes; 0 for the
/// automatic choice ([`install`], [`lower_categories`]).
static ASKED: AtomicU64 = AtomicU64::new(0);
/// Whether a storage read the layer serves, not finished, writes `[at, at +
/// len)` (`larp_hle` dstorage `destination_in_flight`).
static IN_FLIGHT: OnceLock<fn(usize, usize) -> bool> = OnceLock::new();
/// The arena's start and length, from [`open`].
static ARENA: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];
/// The length of the reservation [`open`] was given, which the title is told as its windows'
/// size (the arena is its whole 64 KiB pages).
static RESERVED: AtomicUsize = AtomicUsize::new(0);

/// Whether any of `[at, at + len)` lies in the address range of streamed memory: the
/// reservation published as the pager's windows, `[base, base + its size)` as the title tests
/// an address against them (false before [`open`]). No buffer of `crate::rt` that holds
/// ray-tracing structures has a card range that meets it, so a structure's card address is
/// never a prebuilt structure's title address, nor an address the title would rebase as one
/// of its windows'.
pub(crate) fn meets_window(at: u64, len: u64) -> bool {
    let (base, size) = (ARENA[0].load(Relaxed) as u64, RESERVED.load(Relaxed) as u64);
    size != 0 && at < base + size && base < at.saturating_add(len.max(1))
}

/// Whether `[at, at + len)` lies in the arena (none before [`open`]).
pub(crate) fn in_arena(at: usize, len: usize) -> bool {
    let (base, size) = (ARENA[0].load(Relaxed), ARENA[1].load(Relaxed));
    size != 0 && at >= base && at.checked_add(len).is_some_and(|end| end <= base + size)
}

/// The front end replaced the pager's entry points; `title` is where the
/// title keeps its lock and counters, `in_flight` whether a storage read
/// still writes a range, `budget` the launch's category-scaling target
/// ([`lower_categories`]). Call before the title runs.
pub fn install(title: Title, in_flight: fn(usize, usize) -> bool, budget: Option<u64>) {
    let _ = TITLE.set(title);
    let _ = IN_FLIGHT.set(in_flight);
    ASKED.store(budget.unwrap_or(0), Relaxed);
}

/// The target for scaling streaming categories: the launch's where it asked
/// for one, else:
/// - on a card whose dedicated memory is under 10 GiB: a third of the smaller
///   of that and the process's current card budget (~2.4-2.7 GiB on 8 GB);
/// - on a 10-12 GiB class card (`10 GiB <= physical < 14 GiB`, e.g. RTX 5070 /
///   4070 / 3080 10 GB): 28% of the smaller of physical memory and the
///   process's card budget (~2.9 GiB at a 10.5 GiB budget), keeping the
///   title's streamed textures below the WDDM oversubscription cliff alongside
///   RT/DLSS FG/host copies;
/// - else none (the title's stands on 16+ GiB cards).
///
/// The classification is by the adapter's physical memory, not the process
/// budget (which moves with other processes and `--card-budget`): a 16+ GiB
/// card under pressure is not treated as a smaller card.
/// [`lower_categories`] only lowers category targets, not the total pool.
fn auto_category_target(asked: u64, process_budget: u64, physical: u64) -> u64 {
    if asked != 0 {
        return asked;
    }
    if physical == 0 || physical >= (14 << 30) {
        return 0;
    }
    let cap = process_budget.min(physical);
    let scaled = if physical < (10 << 30) {
        cap / 3
    } else {
        cap.saturating_mul(28) / 100
    };
    scaled & !0xFFFF
}

/// The card's memory each DLSS feature asked for takes outside the title's
/// streaming, as measured in the 1.3.10 run on an RTX 5070 at 3440x1440
/// (render 1728x720): frame generation's pool 379 MB; Ray Reconstruction
/// about 400 MB (no pool's growth against the run without it, rough).
const FG_ROOM: u64 = 384 << 20;
const RR_ROOM: u64 = 384 << 20;
/// The automatic target is never lowered below this by [`features_room`].
const ROOM_FLOOR: u64 = 1536 << 20;

/// The automatic category target `auto` less the room of the features on
/// (1.3.11): on a card under 14 GiB the automatic target was sized for the
/// title alone, and with RR and frame generation on the card's use passed
/// its budget when the title's demand rose (1.3.10 run, 06:17).
fn features_room(auto: u64, rr: bool, fg: bool) -> u64 {
    let room = if rr { RR_ROOM } else { 0 } + if fg { FG_ROOM } else { 0 };
    if room == 0 {
        return auto;
    }
    auto.saturating_sub(room).max(ROOM_FLOOR.min(auto)) & !0xFFFF
}

fn rr_wanted() -> bool {
    larp_core::switch::on("LARP_RAY_RECONSTRUCTION") && !crate::pathlite::on()
}

/// `LARP_FRAME_GENERATION` asks for generated pictures (anything but unset,
/// `off`, `0`, `1x`).
fn fg_wanted() -> bool {
    std::env::var("LARP_FRAME_GENERATION")
        .map(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "" | "off" | "0" | "1x" | "false" | "no"))
        .unwrap_or(false)
}

/// The target the launch asked for (`larp run --stream-budget`) lowers
/// the category budgets in its ratio to the console pool. Where the
/// launch asked for none and the adapter's dedicated
/// memory is under 10 GiB, a third of the smaller of that and the
/// process's card budget is used instead ([`auto_category_target`]).
///
/// The title's budgets are constants its graphics init sets by the console
/// it sees (`xmem_set_stream_budgets`: the pool's and one for each
/// category), sized for a console's memory; it asks the system nothing.
/// The card's memory the layer takes for streamed textures and buffers
/// follows what the title streams, so a card with less memory than the
/// console needs the title to stream less, and the budgets are the title's
/// own means for that: its fit lowers the level caps of the lowest
/// priority owners of a category that is over its budget.
///
/// Keep the native total pool: it also admits loads that category fitting
/// cannot discard, including the resources needed to finish opening a map
/// or phone. Lowering that pool to the card's streaming target can leave
/// those loads retrying forever even after category caps have been lowered.
/// The total pool is host memory, not a hard limit on host VRAM; the card's
/// allocations still obey the separate card-memory budget.
///
/// Called from [`open`]: the title's init calls the pager's init right
/// after it has set the budgets and has read the pool's for nothing but
/// that call's arguments, and no hand-out comes before it. A budget is a
/// multiple of 64 KiB. A target at or above the native pool changes nothing.
fn lower_categories() {
    let asked = ASKED.load(Relaxed) & !0xFFFF;
    let source = if asked != 0 { "--stream-budget" } else { "auto for this card's memory" };
    let physical = crate::host::host().map_or(0, |h| h.adapter_memory());
    let process = crate::cardmem::figures().map_or(0, |f| f.budget);
    let asked = auto_category_target(asked, process, physical);
    if asked == 0 {
        return;
    }
    // (Only the automatic target: one asked for stands as asked.)
    let asked = if source == "--stream-budget" {
        asked
    } else {
        let (rr, fg) = (rr_wanted(), fg_wanted());
        let less = features_room(asked, rr, fg);
        if less != asked {
            tracing::info!(
                ray_reconstruction = rr,
                frame_generation = fg,
                from_mb = asked >> 20,
                to_mb = less >> 20,
                "streamed memory: the automatic category target leaves room for the DLSS features the launch asked for"
            );
        }
        less
    };
    let t = title();
    // SAFETY: the title's pool budget, eight bytes in its mapped image.
    let own = unsafe { (t.budget as *const u64).read_volatile() };
    if own == 0 || asked >= own {
        tracing::warn!(
            asked_mb = asked >> 20,
            title_mb = own >> 20,
            "streamed memory: the category target ({}) is not below the native pool; category budgets stay unchanged",
            source
        );
        return;
    }
    // SAFETY: init is paused in the pager's open, before any hand-out;
    // the resolved counters and ten categories are live title memory.
    let Some(categories) = (unsafe { scale_categories(t, asked) }) else { return };
    *BASE.lock().unwrap_or_else(|e| e.into_inner()) = Some(categories.map(|c| c[1]));
    let _ = OWN.set(categories.map(|c| c[0]));
    let mb = |i: usize| categories.iter().map(|c| format!("{:.1}", c[i] as f64 / 1048576.0)).collect::<Vec<_>>().join(", ");
    tracing::info!(
        "streamed memory: the native total pool stays {} MB; category target {} MB ({}), category budgets from {} MB to {} MB",
        own >> 20,
        asked >> 20,
        source,
        mb(0),
        mb(1)
    );
}

/// Lowers category targets without restricting the admission of required loads.
/// Returns each category's old and new budget, or None for no reduction.
///
/// # Safety
/// The title's counters and category array are live and init is paused
/// before any streaming worker can use them.
unsafe fn scale_categories(t: &Title, asked: u64) -> Option<[[u64; 2]; CATEGORIES]> {
    // SAFETY: the caller provides the native total pool counter.
    let own = unsafe { (t.budget as *const u64).read_volatile() };
    if asked == 0 || own == 0 || asked >= own {
        return None;
    }
    // SAFETY: the title's ten budgets, eight bytes each, in its mapped
    // image; its init thread is in the pager's init and nothing reads
    // them before a hand-out.
    let titles: [u64; CATEGORIES] = std::array::from_fn(|i| unsafe { ((t.categories + i * 8) as *const u64).read_volatile() });
    let lowered = category_budgets(titles, asked, own);
    write_budgets(t, &lowered);
    Some(std::array::from_fn(|i| [titles[i], lowered[i]]))
}

/// The largest of the title's category budgets that is left at the title's
/// size. Categories 5 to 8 (16, 8, 16 and 1 MiB on Series S; 64, 8, 64 and 1
/// MiB on Series X) are what the map and the interface stream; the world's
/// five are 80 MiB and more on both.
const SMALL_CATEGORY: u64 = 64 << 20;

/// The title's category budgets (`title`) lowered in the ratio `asked` to
/// `own`, each a multiple of 64 KiB (1.3.50, LarpCity #417, 6d2d5b59: small
/// ones lowered with the rest left the map on its loading screen). A small
/// category ([`SMALL_CATEGORY`]) keeps the title's budget; the large ones are
/// lowered further where that and the small ones would pass `asked`. Where
/// the small ones alone would, all are lowered.
fn category_budgets(title: [u64; CATEGORIES], asked: u64, own: u64) -> [u64; CATEGORIES] {
    let ratio = |c: u64, to: u64, from: u64| (u128::from(c) * u128::from(to) / u128::from(from.max(1))) as u64 & !0xFFFF;
    let sum = |small: bool| title.iter().filter(|&&c| (c <= SMALL_CATEGORY) == small).fold(0u64, |s, &c| s.saturating_add(c));
    let (kept, large) = (sum(true), sum(false));
    if kept >= asked {
        return title.map(|c| ratio(c, asked, own));
    }
    let (to, from) = if ratio(large, asked, own) <= asked - kept { (asked, own) } else { (asked - kept, large) };
    title.map(|c| if c <= SMALL_CATEGORY { c } else { ratio(c, to, from) })
}

/// The category budgets the squeeze scales from ([`squeeze`]): those
/// [`lower_categories`] set, or the title's own read at the first squeeze.
static BASE: Mutex<Option<[u64; CATEGORIES]>> = Mutex::new(None);
/// The title's own category budgets, where [`lower_categories`] lowered them.
static OWN: OnceLock<[u64; CATEGORIES]> = OnceLock::new();
/// The squeeze's level now, 0 none ([`SQUEEZE_PERCENT`]).
static SQUEEZE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
/// The share of [`BASE`] each squeeze level leaves the title.
const SQUEEZE_PERCENT: [u64; 3] = [100, 85, 70];
/// The deepest level.
pub(crate) const SQUEEZE_MOST: u8 = (SQUEEZE_PERCENT.len() - 1) as u8;

/// The squeeze's level now (`crate::hitch`).
pub(crate) fn squeeze_level() -> u8 {
    SQUEEZE.load(Relaxed)
}

/// The budgets of level `level` from `base`, each on 64 KiB; a small
/// category's as it is ([`category_budgets`]).
fn squeezed(base: &[u64; CATEGORIES], level: u8) -> [u64; CATEGORIES] {
    let pct = SQUEEZE_PERCENT[usize::from(level.min(SQUEEZE_MOST))];
    base.map(|b| if b <= SMALL_CATEGORY { b & !0xFFFF } else { ((u128::from(b) * u128::from(pct) / 100) as u64) & !0xFFFF })
}

/// Sets the title's category budgets to level `level` of [`BASE`]
/// (`crate::cardmem`'s squeeze, 1.3.12), `f` the figures that moved it.
///
/// The budgets are ten eight-byte words in the title's image, which its
/// streaming fit reads as it runs: each is written whole, as
/// [`lower_categories`] writes them at init, and the title's lock is not
/// taken (this runs at a frame's begin, on a thread that may hold it). The
/// fit lowers the level caps of the lowest-priority owners of a category
/// over its budget; required loads are admitted as before (the native pool
/// is not touched).
pub(crate) fn squeeze(level: u8, f: crate::cardmem::Figures) {
    let Some(t) = TITLE.get() else { return };
    if t.categories == 0 {
        return;
    }
    let base = base_budgets(t);
    let to = squeezed(&base, level);
    write_budgets(t, &to);
    SQUEEZE.store(level.min(SQUEEZE_MOST), Relaxed);
    let mb = |v: &[u64; CATEGORIES]| v.iter().map(|b| format!("{:.0}", *b as f64 / 1048576.0)).collect::<Vec<_>>().join(", ");
    tracing::info!(
        level,
        percent = SQUEEZE_PERCENT[usize::from(level.min(SQUEEZE_MOST))],
        used_mb = f.used >> 20,
        budget_mb = f.budget >> 20,
        target_mb = f.target() >> 20,
        "streamed memory: the title's category budgets set to {} MB (from {} MB) (LARP_STREAM_SQUEEZE)",
        mb(&to),
        mb(&base)
    );
}

/// `LARP_STREAM_BUDGET_TEST=<seconds>` (1.3.49, off by default): in one run,
/// the title's own category budgets and the lowered ones ([`lower_categories`])
/// by turns of that many seconds, each turn's streaming said at its end.
///
/// Lowering them on a card of 10-14 GB is this layer's alone (LarpCity lowers
/// them under 10 GB only). In the 1.3.48 drive the title showed about 1,225 MB
/// of textures against a budget lowered from 1,855 to 653 MB, and asked again
/// within seconds for most of what it let go. Whether the one makes the other
/// is what the turns are to show: runs apart differ in their scenes.
///
/// The 1.3.49 drive (one turn of the title's own, at 8.5k draws; three of the
/// lowered at 5-7.5k): 68 asks a frame with the title's own, 27-34 with the
/// lowered; the same frame times at the same draws. The title's own budgets did
/// not calm it, so the lowered ones stay; one turn does not settle by how much.
///
/// The title's own turn is not begun over the target, and ends where the use
/// passes the middle of the margin over it, or with a squeeze.
fn budget_test_turn() -> Option<Duration> {
    static TURN: OnceLock<Option<Duration>> = OnceLock::new();
    *TURN.get_or_init(|| {
        let turn = parse_budget_test(std::env::var("LARP_STREAM_BUDGET_TEST").ok().as_deref());
        if let Some(turn) = turn {
            tracing::info!(seconds = turn.as_secs(), "streaming budget test: the title's own category budgets and the lowered ones by turns (LARP_STREAM_BUDGET_TEST)");
        }
        turn
    })
}

fn parse_budget_test(value: Option<&str>) -> Option<Duration> {
    let seconds: u64 = value?.trim().parse().ok()?;
    (seconds != 0).then(|| Duration::from_secs(seconds.clamp(40, 900)))
}

/// What a turn leaves out at its start: the title moving to the new budgets.
const TURN_SETTLES: Duration = Duration::from_secs(15);

/// Whether the title's own budgets may be `begun` or (not `begun`) go on with
/// the card at `f`.
fn own_budgets_fit(f: crate::cardmem::Figures, begun: bool) -> bool {
    let target = f.target();
    f.budget > 0 && if begun { f.used <= target + (f.budget - target) / 2 } else { f.used <= target }
}

/// The turn that runs: its budgets, its start, and from when it has settled
/// the counts, the frame and the most used.
struct Turn {
    own: bool,
    began: Instant,
    measured: Option<(Instant, u64, crate::mips::cause::Counts)>,
    most_used: u64,
}

/// Once a frame, beside the texture pressure (`crate::frame`).
pub(crate) fn budget_test_tick() {
    static NOW: Mutex<Option<Turn>> = Mutex::new(None);
    let Some(length) = budget_test_turn() else { return };
    let (Some(t), Some(own), Some(f)) = (TITLE.get(), OWN.get(), crate::cardmem::figures()) else { return };
    let Ok(mut now) = NOW.try_lock() else { return };
    let at = Instant::now();
    let fresh = |own| Turn { own, began: at, measured: None, most_used: 0 };
    let turn = now.get_or_insert_with(|| fresh(false));
    // A squeeze set the budgets itself: the turns begin again after it.
    if squeeze_level() != 0 {
        *turn = fresh(false);
        return;
    }
    if turn.measured.is_none() && at.duration_since(turn.began) >= TURN_SETTLES {
        turn.measured = Some((at, crate::frame::current(), crate::mips::cause::Counts::now()));
    }
    turn.most_used = turn.most_used.max(f.used);
    let cut = turn.own && !own_budgets_fit(f, true);
    if !cut && at.duration_since(turn.began) < length {
        return;
    }
    if let Some((from, frame, counts)) = turn.measured {
        let c = crate::mips::cause::Counts::now().since(&counts);
        let frames = crate::frame::current().saturating_sub(frame).max(1) as f64;
        let [asked, made] = c.totals();
        tracing::info!(
            "streaming budget test: {} budgets (textures {} MB){}: {:.0} s, {:.0} frames, {:.1} ms/frame; per frame {:.1} \
             named mip textures asked for, {:.1} made, {:.1} let go under 20 s before; the most used {} MB, the target {}; {}",
            if turn.own { "the title's own" } else { "the lowered" },
            (if turn.own { own[0] } else { base_budgets(t)[0] }) >> 20,
            if cut { ", cut short for the card's memory" } else { "" },
            at.duration_since(from).as_secs_f64(),
            frames,
            at.duration_since(from).as_secs_f64() * 1e3 / frames,
            asked as f64 / frames,
            made as f64 / frames,
            c.back_soon() as f64 / frames,
            turn.most_used >> 20,
            f.target() >> 20,
            c.said()
        );
    }
    let next = !turn.own && own_budgets_fit(f, false);
    if next != turn.own {
        write_budgets(t, &if next { *own } else { base_budgets(t) });
    }
    *turn = fresh(next);
}

/// The budgets the squeeze scales from ([`BASE`]).
fn base_budgets(t: &Title) -> [u64; CATEGORIES] {
    *BASE.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(|| {
        // SAFETY: the title's ten budgets, eight bytes each, in its image.
        std::array::from_fn(|i| unsafe { ((t.categories + i * 8) as *const u64).read_volatile() })
    })
}

/// Writes the title's ten category budgets ([`squeeze`] says why that is
/// safe as it runs).
fn write_budgets(t: &Title, to: &[u64; CATEGORIES]) {
    for (i, v) in to.iter().enumerate() {
        // SAFETY: the title's ten budgets in its image; an aligned
        // eight-byte store, never seen torn.
        unsafe { ((t.categories + i * 8) as *mut u64).write_volatile(*v) };
    }
}

/// The arena `[base, base + len)` was reserved (in place of
/// `xmem_pager_init`): hand-outs come from it from now on.
pub fn open(base: usize, len: usize) {
    let pages = (len / PAGE) as u32;
    RESERVED.store(len, Relaxed);
    ARENA[0].store(base, Relaxed);
    ARENA[1].store(pages as usize * PAGE, Relaxed);
    *state() = Some(State::new(base, pages));
    lower_categories();
    tracing::debug!(
        base = format_args!("{base:#x}"),
        len = format_args!("{:#x}", pages as usize * PAGE),
        "streamed memory: the layer's allocator serves the pager's hand-outs from this arena (both of the pager's \
         windows)"
    );
    // A structure buffer made before the range was known may meet it (counted).
    crate::rt::window_opened(base as u64, len as u64);
}

/// The arena of `len` bytes could not be reserved: the pager's windows
/// stay unset (said).
pub fn not_reserved(len: usize) {
    tracing::error!(
        len = format_args!("{len:#x}"),
        "streamed memory: the arena could not be reserved; the pager's windows stay unset"
    );
}

fn title() -> &'static Title {
    TITLE.get().expect("the allocator is installed before the title runs")
}

/// The title's lock, held while this lives.
struct Locked<'a>(&'a Title);

impl Locked<'static> {
    fn take() -> Self {
        let t = title();
        // SAFETY: the title's lock function on its lock, as its pager calls it.
        let lock: extern "system" fn(usize) = unsafe { std::mem::transmute(t.lock_fn) };
        lock(t.lock);
        Locked(t)
    }
}

impl Drop for Locked<'_> {
    fn drop(&mut self) {
        // SAFETY: as above.
        let unlock: extern "system" fn(usize) = unsafe { std::mem::transmute(self.0.unlock_fn) };
        unlock(self.0.lock);
    }
}

impl Locked<'_> {
    fn used(&self) -> u64 {
        // SAFETY: the title's counter, eight bytes in its image; written
        // under the lock this holds.
        unsafe { (self.0.used as *const u64).read_volatile() }
    }
    fn set_used(&self, v: u64) {
        // SAFETY: as above.
        unsafe { (self.0.used as *mut u64).write_volatile(v) }
    }
    fn budget(&self) -> u64 {
        // SAFETY: as above.
        unsafe { (self.0.budget as *const u64).read_volatile() }
    }
    /// Checks additional committed bytes, not space reused in a small page.
    fn allows(&self, bytes: u64) -> bool {
        if self.used().checked_add(bytes).is_some_and(|used| used <= self.budget()) {
            return true;
        }
        self.starve();
        refuse(REFUSED_BUDGET, bytes);
        false
    }
    fn starve(&self) {
        // SAFETY: the title's flag, a byte in its image.
        unsafe { (self.0.starved as *mut u8).write_volatile(1) }
    }
    fn peak(&self) {
        let used = self.used();
        // SAFETY: the title's peak, eight bytes in its image.
        unsafe {
            let peak = self.0.peak as *mut u64;
            if peak.read_volatile() < used {
                peak.write_volatile(used);
            }
        }
    }
}

/// What a block was handed out for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    /// A resource map's virtual chunk: the CPU's.
    Cpu,
    /// A physical chunk: the GPU's.
    Gpu,
}

#[derive(Clone, Copy, Debug)]
struct Block {
    order: u8,
    kind: Kind,
    /// Length of the originally charged prefix, including any holes.
    committed: u32,
    /// Subset of `[0..committed)` already decommitted in place (64 KiB texture-only pages).
    decommitted: u32,
}

/// A small page: whether it holds GPU chunks, and which of its 16 slots are
/// handed out.
#[derive(Clone, Copy, Debug)]
struct Small {
    gpu: bool,
    used: u16,
}

/// The longest run of free slots in a small page's bitmap: its start and
/// length.
fn longest_free(used: u16) -> (u32, u32) {
    let (mut best, mut at, mut run) = ((0, 0), 0, 0);
    for slot in 0..16 {
        if used >> slot & 1 == 0 {
            if run == 0 {
                at = slot;
            }
            run += 1;
            if run > best.1 {
                best = (at, run);
            }
        } else {
            run = 0;
        }
    }
    best
}

/// The first run of `n` free slots in a small page's bitmap.
fn first_fit(used: u16, n: u32) -> Option<u32> {
    let mask = ((1u32 << n) - 1) as u16;
    (0..=16 - n).find(|&slot| used & (mask << slot) == 0)
}

/// The buddy allocator over the arena's pages: free blocks by order, each
/// at a page aligned to its size.
struct Buddy {
    free: Vec<BTreeSet<u32>>,
}

impl Buddy {
    fn new(pages: u32) -> Buddy {
        let mut free = vec![BTreeSet::new(); MAX_ORDER + 1];
        let mut at = 0u32;
        while at < pages {
            let order = (0..=MAX_ORDER as u32)
                .rev()
                .find(|&k| at % (1 << k) == 0 && at as u64 + (1u64 << k) <= pages as u64)
                .unwrap_or(0);
            free[order as usize].insert(at);
            at += 1 << order;
        }
        Buddy { free }
    }

    /// A block of 2^`order` pages: the lowest free one that fits.
    fn take(&mut self, order: usize) -> Option<u32> {
        let (mut k, at) =
            (order..=MAX_ORDER).filter_map(|k| Some((k, *self.free[k].first()?))).min_by_key(|&(_, at)| at)?;
        self.free[k].remove(&at);
        while k > order {
            k -= 1;
            self.free[k].insert(at + (1 << k));
        }
        Some(at)
    }

    fn give(&mut self, mut at: u32, mut order: usize) {
        while order < MAX_ORDER {
            let buddy = at ^ (1 << order);
            if !self.free[order].remove(&buddy) {
                break;
            }
            at = at.min(buddy);
            order += 1;
        }
        self.free[order].insert(at);
    }
}

/// The order of the block for `bytes`: the power of two of pages that holds
/// them.
fn order_for(bytes: u64) -> usize {
    let pages = bytes.div_ceil(PAGE as u64).max(1);
    pages.next_power_of_two().trailing_zeros() as usize
}

fn round64k(bytes: u64) -> u64 {
    bytes.wrapping_add(0xFFFF) & !0xFFFF
}

struct State {
    base: usize,
    pages: u32,
    buddy: Buddy,
    /// Live blocks by first page.
    blocks: BTreeMap<u32, Block>,
    /// Sorted disjoint decommitted 64 KiB page intervals `[start, end)` inside live blocks.
    block_holes: BTreeMap<u32, Vec<(u32, u32)>>,
    /// Small pages by page, and per class (CPU 0, GPU 1) and longest free
    /// run (1 to 16) the pages that have it.
    small: BTreeMap<u32, Small>,
    runs: [[BTreeSet<u32>; 17]; 2],
    /// Blocks given back while a storage read still wrote them (first
    /// page, order, committed span, and accounted committed pages): free again
    /// once it does not ([`State::settle`]).
    resting: Vec<(u32, usize, u32, u32)>,
    /// What is handed out, by the allocator's own count: blocks of chunks
    /// (their chunks' bytes rounded to 64 KiB), small pages (64 KiB each).
    counted: u64,
    /// Pages kept committed after being given back (`LARP_ARENA_KEEP`, default 256 MB):
    /// one bit per arena page, plus the total kept page count.
    kept_bits: Vec<u64>,
    kept: u32,
}

/// Up to this many arena pages given back stay committed instead of being
/// decommitted (`VirtualFree`) and re-committed on the next allocation.
/// Default 256 MB; set `LARP_ARENA_KEEP=0` to disable.
fn keep_pages() -> u32 {
    static PAGES: OnceLock<u32> = OnceLock::new();
    *PAGES.get_or_init(|| {
        let mb: u64 = std::env::var("LARP_ARENA_KEEP")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(256);
        let pages = (mb.min(1 << 20) << 20) / PAGE as u64;
        if pages > 0 {
            tracing::info!(
                mb,
                "streamed memory: up to {mb} MB of returned arena pages stay committed (set LARP_ARENA_KEEP=0 to disable)"
            );
        }
        pages as u32
    })
}

/// Settles resting blocks in place, keeping the vector's allocation for later waits.
fn settle_resting(
    resting: &mut Vec<(u32, usize, u32, u32)>,
    mut written: impl FnMut(u32, usize) -> bool,
    mut release: impl FnMut(u32, usize, u32, u32),
) {
    let mut i = 0;
    while i < resting.len() {
        let (page, order, committed, accounted) = resting[i];
        if written(page, order) {
            i += 1;
        } else {
            // Resting ranges are independent; their order does not affect release.
            resting.swap_remove(i);
            release(page, order, committed, accounted);
        }
    }
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn state() -> std::sync::MutexGuard<'static, Option<State>> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

impl State {
    fn new(base: usize, pages: u32) -> State {
        State {
            base,
            pages,
            buddy: Buddy::new(pages),
            blocks: BTreeMap::new(),
            block_holes: BTreeMap::new(),
            small: BTreeMap::new(),
            runs: std::array::from_fn(|_| std::array::from_fn(|_| BTreeSet::new())),
            resting: Vec::new(),
            counted: 0,
            kept_bits: vec![0; (pages as usize).div_ceil(64)],
            kept: 0,
        }
    }

    fn let_go_at(
        base: usize,
        kept_bits: &mut [u64],
        kept: &mut u32,
        page: u32,
        pages: u32,
        limit: u32,
    ) {
        if pages == 0 {
            return;
        }
        if limit > 0 && kept.saturating_add(pages) <= limit {
            for p in page..page + pages {
                let (w, b) = ((p / 64) as usize, p % 64);
                if let Some(word) = kept_bits.get_mut(w)
                    && *word & (1 << b) == 0
                {
                    *word |= 1 << b;
                    *kept += 1;
                }
            }
            return;
        }
        Self::decommit_at(base, page, pages);
    }

    fn all_kept(&self, page: u32, pages: u32) -> bool {
        if self.kept < pages {
            return false;
        }
        for p in page..page + pages {
            let (w, b) = ((p / 64) as usize, p % 64);
            if self.kept_bits.get(w).is_none_or(|word| *word & (1 << b) == 0) {
                return false;
            }
        }
        true
    }

    fn unkeep(&mut self, page: u32, pages: u32) -> u32 {
        if self.kept == 0 {
            return 0;
        }
        let mut taken = 0u32;
        for p in page..page + pages {
            let (w, b) = ((p / 64) as usize, p % 64);
            if let Some(word) = self.kept_bits.get_mut(w)
                && *word & (1 << b) != 0
            {
                *word &= !(1 << b);
                self.kept -= 1;
                taken += 1;
            }
        }
        taken
    }

    /// Decommits every kept page back to the OS (used as an OOM fallback if
    /// `VirtualAlloc(MEM_COMMIT)` is refused while idle pages are held).
    fn release_kept(&mut self) {
        if self.kept == 0 {
            return;
        }
        let mut run_start: Option<u32> = None;
        let mut run_len = 0u32;
        for (w, word) in self.kept_bits.iter_mut().enumerate() {
            let bits = *word;
            if bits == 0 {
                if let Some(start) = run_start.take() {
                    Self::decommit_at(self.base, start, run_len);
                    run_len = 0;
                }
                continue;
            }
            *word = 0;
            for b in 0..64u32 {
                let p = (w as u32) * 64 + b;
                if bits & (1u64 << b) != 0 {
                    if run_start.is_none() {
                        run_start = Some(p);
                        run_len = 1;
                    } else {
                        run_len += 1;
                    }
                } else if let Some(start) = run_start.take() {
                    Self::decommit_at(self.base, start, run_len);
                    run_len = 0;
                }
            }
        }
        if let Some(start) = run_start {
            Self::decommit_at(self.base, start, run_len);
        }
        self.kept = 0;
    }

    fn address(&self, page: u32) -> usize {
        self.base + page as usize * PAGE
    }

    /// The arena page of `address`, if it lies in the arena.
    fn page_of(&self, address: usize) -> Option<u32> {
        let off = address.checked_sub(self.base)?;
        let page = (off / PAGE) as u32;
        (page < self.pages).then_some(page)
    }

    /// Whether a storage read still writes the block of 2^`order` pages at
    /// `page`. Asks the scheduler's destination index with the allocator's
    /// lock held: counted, with its time.
    fn written(&self, page: u32, order: usize) -> bool {
        Self::written_at(self.base, page, order)
    }

    fn written_at(base: usize, page: u32, order: usize) -> bool {
        let Some(f) = IN_FLIGHT.get() else { return false };
        let started = std::time::Instant::now();
        let written = f(base + page as usize * PAGE, PAGE << order);
        add(IN_FLIGHT_ASKS, 1);
        add(IN_FLIGHT_NS, started.elapsed().as_nanos() as u64);
        written
    }

    fn give(&mut self, page: u32, order: usize, committed: u32) {
        self.give_with_accounted(page, order, committed, committed);
    }

    /// A block nothing holds any more, its first `committed` pages
    /// (`accounted` of which are still committed), goes back to the free ones
    /// and its pages to the system, unless a storage read still writes it.
    fn give_with_accounted(&mut self, page: u32, order: usize, committed: u32, accounted: u32) {
        if self.written(page, order) {
            self.resting.push((page, order, committed, accounted));
            add(RESTED, 1);
        } else {
            let pressure = crate::host::in_commit_pressure();
            if pressure && self.kept > 0 {
                self.release_kept();
            }
            if accounted > 0 {
                if accounted < committed || pressure {
                    // Never keep a block with decommitted holes (or under commit pressure)
                    // in `kept_bits`, which assumes a contiguous committed prefix.
                    Self::decommit_at_accounted(self.base, page, committed, accounted);
                } else {
                    Self::let_go_at(self.base, &mut self.kept_bits, &mut self.kept, page, committed, keep_pages());
                }
            }
            self.buddy.give(page, order);
        }
    }

    /// The resting blocks whose reads are done go back to the free ones.
    fn settle(&mut self) {
        let pressure = crate::host::in_commit_pressure();
        if pressure && self.kept > 0 {
            self.release_kept();
        }
        let base = self.base;
        let limit = if pressure { 0 } else { keep_pages() };
        let (resting, buddy, kept_bits, kept) =
            (&mut self.resting, &mut self.buddy, &mut self.kept_bits, &mut self.kept);
        settle_resting(
            resting,
            |page, order| Self::written_at(base, page, order),
            |page, order, committed, accounted| {
                if accounted > 0 {
                    if accounted < committed {
                        Self::decommit_at_accounted(base, page, committed, accounted);
                    } else {
                        Self::let_go_at(base, kept_bits, kept, page, committed, limit);
                    }
                }
                buddy.give(page, order);
            },
        );
    }

    /// Commits `pages` pages from `page`, which a hand-out takes from the
    /// free ones (some or all of which may already be kept committed); false
    /// if the host refused.
    fn commit(&mut self, page: u32, pages: u32) -> bool {
        if self.all_kept(page, pages) {
            self.unkeep(page, pages);
            return true;
        }
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, PAGE_READWRITE, VirtualAlloc};
        let _zone = larp_tracy::zone_fine!("streamed: arena pages committed");
        let started = std::time::Instant::now();
        let (at, len) = (self.address(page), pages as usize * PAGE);
        // SAFETY: inside the arena's reservation, which is ours.
        let mut done = unsafe { VirtualAlloc(at as *const _, len, MEM_COMMIT, PAGE_READWRITE) };
        if done.is_null() && self.kept > 0 {
            self.release_kept();
            // SAFETY: as above; retry once after releasing idle kept pages.
            done = unsafe { VirtualAlloc(at as *const _, len, MEM_COMMIT, PAGE_READWRITE) };
        }
        add(SYSTEM_NS, started.elapsed().as_nanos() as u64);
        if done.is_null() {
            tracing::error!(
                at = format_args!("{at:#x}"),
                len = format_args!("{len:#x}"),
                error = std::io::Error::last_os_error().to_string(),
                "streamed memory: the host refused to commit pages of the arena; the hand-out is refused"
            );
            return false;
        }
        add(COMMITS, 1);
        let kept_taken = self.unkeep(page, pages);
        COMMITTED.fetch_add(len as u64 - u64::from(kept_taken) * PAGE as u64, Relaxed);
        true
    }

    fn decommit_at(base: usize, page: u32, pages: u32) {
        let _ = Self::decommit_at_accounted(base, page, pages, pages);
    }

    fn decommit_at_accounted(base: usize, page: u32, pages: u32, accounted: u32) -> bool {
        use windows_sys::Win32::System::Memory::{MEM_DECOMMIT, VirtualFree};
        let _zone = larp_tracy::zone_fine!("streamed: arena pages decommitted");
        let started = std::time::Instant::now();
        let (at, len) = (base + page as usize * PAGE, pages as usize * PAGE);
        // SAFETY: pages of the arena's reservation that nothing is handed
        // out in and no storage read writes (`give_with_accounted`, `settle`),
        // or complete 64 KiB texture-only pages proven uploaded by `mips::placed_pages`.
        let done = unsafe { VirtualFree(at as *mut _, len, MEM_DECOMMIT) } != 0;
        add(SYSTEM_NS, started.elapsed().as_nanos() as u64);
        if !done {
            tracing::error!(
                at = format_args!("{at:#x}"),
                len = format_args!("{len:#x}"),
                error = std::io::Error::last_os_error().to_string(),
                "streamed memory: the host refused to decommit pages of the arena; they stay committed"
            );
            return false;
        }
        add(DECOMMITS, 1);
        if accounted != 0 {
            COMMITTED.fetch_sub(u64::from(accounted) * PAGE as u64, Relaxed);
        }
        true
    }

    /// A block that holds `bytes`, handed out as `kind`: it counts `bytes`
    /// (a multiple of 64 KiB).
    fn block(&mut self, bytes: u64, kind: Kind) -> Option<usize> {
        let order = order_for(bytes);
        self.settle();
        let Some(page) = self.buddy.take(order) else {
            refuse(REFUSED_ROOM, round64k(bytes));
            return None;
        };
        let committed = (round64k(bytes) / PAGE as u64) as u32;
        if !self.commit(page, committed) {
            self.buddy.give(page, order);
            refuse(REFUSED_ROOM, round64k(bytes));
            return None;
        }
        self.blocks.insert(page, Block { order: order as u8, kind, committed, decommitted: 0 });
        self.counted += round64k(bytes);
        Some(self.address(page))
    }

    /// Validates and detaches the block at `address` from `self.blocks` without
    /// handing its page back to `self.buddy` yet, preventing address reuse until
    /// [`finish_unblock`] runs after dependent pieces and RT releases finish.
    fn begin_unblock(&mut self, address: usize, bytes: u64, kind: Kind, what: &str) -> Option<(u32, Block)> {
        let page = self.page_of(address).filter(|&p| self.address(p) == address);
        let Some((page, b)) = page.and_then(|p| Some((p, *self.blocks.get(&p)?))) else {
            breach(format_args!("{what}: {address:#x}+{bytes:#x} is no block handed out; nothing is given back"));
            return None;
        };
        if b.kind != kind || (PAGE << b.order) < round64k(bytes) as usize {
            breach(format_args!(
                "{what}: {address:#x}+{bytes:#x} does not match the block handed out there ({:?}, {:#x} bytes); \
                 nothing is given back",
                b.kind,
                PAGE << b.order
            ));
            return None;
        }
        self.blocks.remove(&page);
        self.block_holes.remove(&page);
        self.counted = self.counted.saturating_sub(round64k(bytes));
        Some((page, b))
    }

    /// Hands the detached block's pages back to `self.resting` or `self.buddy`
    /// after `pieces::released` and `rt::released` have completed.
    fn finish_unblock(&mut self, page: u32, b: Block) {
        let accounted = b.committed.saturating_sub(b.decommitted);
        self.give_with_accounted(page, b.order as usize, b.committed, accounted);
    }

    fn index(&mut self, page: u32, s: Small, on: bool) {
        let run = if s.used == u16::MAX { 0 } else { longest_free(s.used).1 } as usize;
        if run == 0 {
            return;
        }
        let set = &mut self.runs[usize::from(s.gpu)][run];
        if on {
            set.insert(page);
        } else {
            set.remove(&page);
        }
    }

    fn set_small(&mut self, page: u32, s: Small) {
        if let Some(old) = self.small.insert(page, s) {
            self.index(page, old, false);
        }
        self.index(page, s, true);
    }

    /// `n` slots (1 to 16) in a small page of the class, from an existing
    /// page if one has them; a new page adds 64 KiB to the title's count,
    /// if that fits within the budget.
    fn slots(&mut self, t: &Locked, n: u32, gpu: bool) -> Option<usize> {
        if n <= 15 {
            let found = (n as usize..=16)
                .filter_map(|run| self.runs[usize::from(gpu)][run].first().copied())
                .min();
            if let Some(page) = found {
                let mut s = self.small[&page];
                let slot = first_fit(s.used, n).expect("a page indexed by its longest free run has it");
                s.used |= (((1u32 << n) - 1) as u16) << slot;
                self.set_small(page, s);
                return Some(self.address(page) + slot as usize * SLOT);
            }
        }
        let asked = u64::from(n) * SLOT as u64;
        if !t.allows(PAGE as u64) {
            return None;
        }
        self.settle();
        let Some(page) = self.buddy.take(0) else {
            refuse(REFUSED_ROOM, asked);
            return None;
        };
        if !self.commit(page, 1) {
            self.buddy.give(page, 0);
            refuse(REFUSED_ROOM, asked);
            return None;
        }
        t.set_used(t.used() + PAGE as u64);
        self.counted += PAGE as u64;
        self.set_small(page, Small { gpu, used: ((1u32 << n) - 1) as u16 });
        add(SMALL_PAGES, 1);
        Some(self.address(page))
    }

    /// Gives back `n` slots from `address` (the title's
    /// `xmem_pager_free_small`): a page handed out as a one-page block
    /// becomes a small page first, all of its slots handed out; a small page
    /// emptied goes back, and takes 64 KiB from the title's count.
    fn unslot(&mut self, t: &Locked, address: usize, n: u32, what: &str) -> Option<(bool, u32)> {
        let Some(page) = self.page_of(address) else {
            breach(format_args!("{what}: {address:#x} is outside the arena; nothing is given back"));
            return None;
        };
        let slot = ((address - self.address(page)) / SLOT) as u32;
        if n == 0 || slot + n > 16 || address % SLOT != 0 {
            breach(format_args!(
                "{what}: {n} slots from {address:#x} do not lie in one small page; nothing is given back"
            ));
            return None;
        }
        if !self.small.contains_key(&page) {
            match self.blocks.get(&page) {
                Some(b) if b.order == 0 => {
                    let gpu = b.kind == Kind::Gpu;
                    self.blocks.remove(&page);
                    // Its 64 KiB stay counted, as the small page's.
                    self.set_small(page, Small { gpu, used: u16::MAX });
                    add(MADE_SMALL, 1);
                }
                _ => {
                    breach(format_args!(
                        "{what}: {n} slots from {address:#x}, a page that is no small page; nothing is given back"
                    ));
                    return None;
                }
            }
        }
        let mut s = self.small[&page];
        let mask = (((1u32 << n) - 1) as u16) << slot;
        if s.used & mask != mask {
            breach(format_args!(
                "{what}: {n} slots from {address:#x}, of which some were not handed out (page {:#06x}); nothing is \
                 given back",
                s.used
            ));
            return None;
        }
        s.used &= !mask;
        // The buffers whose memory lies in the slots have their pieces
        // released, and the ray-tracing structures named in them end.
        crate::pieces::released(address, (n as usize) << 12);
        crate::rt::released(address, (n as usize) << 12);
        if s.used != 0 {
            self.set_small(page, s);
            return Some((s.gpu, longest_free(s.used).1));
        }
        self.index(page, self.small[&page], false);
        self.small.remove(&page);
        self.give(page, 0, 1);
        t.set_used(t.used().wrapping_sub(PAGE as u64));
        self.counted = self.counted.saturating_sub(PAGE as u64);
        add(SMALL_EMPTIED, 1);
        // The title's pager unmaps it for both processors.
        let at = self.address(page);
        crate::texevents::unmapped(at, PAGE);
        Some((s.gpu, 16))
    }
}

/// A chunk of a resource map, 24 bytes from +16: `{source, destination,
/// size}`; the virtual chunks first.
///
/// # Safety
/// `map` is a live resource map with at least `i + 1` chunks.
unsafe fn chunk(map: *mut u8, i: usize) -> *mut u64 {
    // SAFETY: by the contract.
    unsafe { map.add(16 + 24 * i).cast::<u64>() }
}

/// Waiting on the budget, the page arena, or a contiguous small-page run.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Refusal {
    Budget,
    Arena,
    Slots { gpu: bool, count: u32 },
    Invalid,
}

struct Wake {
    generation: Mutex<u64>,
    changed: Condvar,
    waiters: AtomicUsize,
}

impl Wake {
    const fn new() -> Self {
        Self { generation: Mutex::new(0), changed: Condvar::new(), waiters: AtomicUsize::new(0) }
    }

    fn notify(&self) {
        if self.waiters.load(Ordering::Acquire) == 0 {
            return;
        }
        let mut generation = self.generation.lock().unwrap_or_else(|e| e.into_inner());
        *generation = generation.wrapping_add(1);
        drop(generation);
        self.changed.notify_all();
    }
}

static BUDGET_WAKE: Wake = Wake::new();
static ARENA_WAKE: Wake = Wake::new();
static SLOT_WAKE: [[Wake; 16]; 2] = [const { [const { Wake::new() }; 16] }; 2];
const REFUSAL_SPIN_THRESHOLD: u32 = 16;
const REFUSAL_BACKOFF: Duration = Duration::from_millis(1);

fn wake_for(reason: Refusal) -> &'static Wake {
    match reason {
        Refusal::Budget => &BUDGET_WAKE,
        Refusal::Arena | Refusal::Invalid => &ARENA_WAKE,
        Refusal::Slots { gpu, count } => &SLOT_WAKE[usize::from(gpu)][count as usize - 1],
    }
}

thread_local! {
    static REFUSAL_STREAK: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

fn backoff_refusal(reason: Refusal) {
    let streak = REFUSAL_STREAK.get().saturating_add(1);
    REFUSAL_STREAK.set(streak);
    if streak <= REFUSAL_SPIN_THRESHOLD {
        return;
    }
    if reason == Refusal::Invalid {
        std::thread::sleep(REFUSAL_BACKOFF);
        return;
    }
    let wake = wake_for(reason);
    wake.waiters.fetch_add(1, Ordering::AcqRel);
    let guard = wake.generation.lock().unwrap_or_else(|e| e.into_inner());
    let generation = *guard;
    // A free before registration can cost at most one bounded park. Using
    // the same mutex for the predicate and notification avoids a missed
    // wake between checking the predicate and entering the wait.
    let _ = wake.changed.wait_timeout_while(guard, REFUSAL_BACKOFF, |g| *g == generation)
        .unwrap_or_else(|e| e.into_inner());
    wake.waiters.fetch_sub(1, Ordering::Release);
}

/// Detaches the block under `STATE`, drops `STATE.lock()` while running `release`,
/// and re-acquires `STATE.lock()` to hand the page back to `self.buddy` (zero
/// address-reuse races while `STATE` is unlocked).
fn unblock_with(
    guard: &mut Option<std::sync::MutexGuard<'static, Option<State>>>,
    address: usize,
    bytes: u64,
    kind: Kind,
    what: &str,
    release: impl FnOnce(usize, usize),
) -> Option<Block> {
    let (page, b) = guard.as_mut()?.as_mut()?.begin_unblock(address, bytes, kind, what)?;
    drop(guard.take());
    release(address, PAGE << b.order);
    let mut reacquired = state();
    if let Some(st) = reacquired.as_mut() {
        st.finish_unblock(page, b);
    }
    *guard = Some(reacquired);
    Some(b)
}

fn unblock(
    guard: &mut Option<std::sync::MutexGuard<'static, Option<State>>>,
    address: usize,
    bytes: u64,
    kind: Kind,
    what: &str,
) -> Option<Block> {
    unblock_with(guard, address, bytes, kind, what, |at, len| {
        crate::pieces::released(at, len);
        crate::rt::released(at, len);
    })
}

/// In place of `xmem_pager_alloc_resource_map(cmds, map)`: every chunk of
/// the map gets its memory (the destination of each written in the map,
/// the map's base the first chunk's), or none does. True if they did.
///
/// # Safety
/// `map` is the title's resource map (`virtual_count` at +0,
/// `physical_count` at +1, the base at +8, the chunks from +16), alive and
/// the caller's for the call.
pub unsafe fn alloc_map(map: *mut u8) -> bool {
    let t = Locked::take();
    let mut guard = Some(state());
    if guard.as_ref().and_then(|g| g.as_ref()).is_none() {
        breach(format_args!("a resource map's hand-out before the arena was opened; it is refused"));
        return false;
    }
    // SAFETY: the caller's map, with the title's lock held.
    let handed = unsafe { alloc_map_with_guard(&t, &mut guard, map) };
    // #3746: the refusal backoff waits for a free, so it runs only once
    // both the title's lock and the state are released.
    drop(guard);
    drop(t);
    match handed {
        Ok(()) => {
            REFUSAL_STREAK.set(0);
            true
        }
        Err(reason) => {
            backoff_refusal(reason);
            false
        }
    }
}

/// Allocates a resource map while the title's lock and allocator state guard
/// are held, releasing the state guard around block rollback notifications.
///
/// # Safety
/// As [`alloc_map`].
unsafe fn alloc_map_with_guard(
    t: &Locked,
    guard: &mut Option<std::sync::MutexGuard<'static, Option<State>>>,
    map: *mut u8,
) -> Result<(), Refusal> {
    let mut rollback_block = |g: &mut Option<std::sync::MutexGuard<'static, Option<State>>>,
                              at: usize,
                              len: u64,
                              kind: Kind| {
        let _ = unblock(g, at, len, kind, "a refused map's hand-out back");
    };
    let mut with_state = |g: &mut Option<std::sync::MutexGuard<'static, Option<State>>>,
                          f: &mut dyn FnMut(&mut State)| {
        if let Some(st) = g.as_mut().and_then(|g| g.as_mut()) {
            f(st);
        }
    };
    // SAFETY: the caller's map and lock contract.
    unsafe { alloc_map_impl(t, guard, map, &mut with_state, &mut rollback_block) }
}

/// Test-only helper running [`alloc_map_impl`] directly against an isolated [`State`].
///
/// # Safety
/// As [`alloc_map`].
#[cfg(test)]
unsafe fn alloc_map_locked(t: &Locked, st: &mut State, map: *mut u8) -> bool {
    let mut rollback_block = |st: &mut &mut State, at: usize, len: u64, kind: Kind| {
        if let Some((page, b)) = st.begin_unblock(at, len, kind, "a refused map's hand-out back") {
            st.finish_unblock(page, b);
        }
    };
    let mut with_state = |st: &mut &mut State, f: &mut dyn FnMut(&mut State)| {
        f(st);
    };
    let mut state_ref = st;
    // SAFETY: the caller's map and lock contract.
    unsafe { alloc_map_impl(t, &mut state_ref, map, &mut with_state, &mut rollback_block) }.is_ok()
}

/// Shared resource-map allocator body.
///
/// # Safety
/// As [`alloc_map`].
unsafe fn alloc_map_impl<Ctx>(
    t: &Locked,
    ctx: &mut Ctx,
    map: *mut u8,
    with_state: &mut impl FnMut(&mut Ctx, &mut dyn FnMut(&mut State)),
    rollback_block: &mut impl FnMut(&mut Ctx, usize, u64, Kind),
) -> Result<(), Refusal> {
    // SAFETY: the map's header and chunks, by the contract.
    let (virtuals, physicals) = unsafe { (usize::from(map.read()), usize::from(map.add(1).read())) };
    let count = virtuals + physicals;
    // SAFETY: as above.
    let size = |i: usize| unsafe { chunk(map, i).add(2).read_unaligned() };
    // Use the same sizes for preflight, hand-out, rollback and statistics.
    let sizes: Vec<u64> = (0..count).map(&size).collect();
    // Reserve only the blocks up front. Charging every small chunk as new
    // pages refuses maps that could reuse free slots at a full budget.
    // Their real cost also depends on fragmentation and CPU/GPU class;
    // slots() charges each new page against the remaining budget instead.
    let mut blocks = 0u64;
    for &s in &sizes {
        if s >= BIG {
            // Validate both rounding and the full reservation before any
            // counter or destination is changed. Later round64k calls are
            // safe for every chunk that passes this preflight.
            let Some(total) = s
                .checked_add(0xFFFF)
                .and_then(|rounded| blocks.checked_add(rounded & !0xFFFF))
            else {
                t.starve();
                refuse(REFUSED_BUDGET, s);
                return Err(Refusal::Invalid);
            };
            blocks = total;
        }
    }
    if !t.allows(blocks) {
        return Err(Refusal::Budget);
    }
    t.set_used(t.used() + blocks);
    let mut done = 0;
    let mut refused = Refusal::Arena;
    with_state(ctx, &mut |st| {
        for (i, &s) in sizes.iter().enumerate() {
            let gpu = i >= virtuals;
            let at = if s < BIG {
                st.slots(t, slots_for(s), gpu)
            } else {
                st.block(round64k(s), if gpu { Kind::Gpu } else { Kind::Cpu })
            };
            let Some(at) = at else {
                if s < BIG {
                    // Either a free run of the same class or a returned
                    // page can allow the small allocation to proceed.
                    refused = Refusal::Slots { gpu, count: slots_for(s) };
                }
                break;
            };
            // SAFETY: as above.
            unsafe { chunk(map, i).add(1).write_unaligned(at as u64) };
            done += 1;
        }
    });
    if done < count {
        // What was handed out goes back, the last first; small pages undo
        // their charges and the whole block reservation is returned below.
        for (i, &s) in sizes.iter().enumerate().take(done).rev() {
            // SAFETY: as above.
            let at = unsafe { chunk(map, i).add(1).read_unaligned() } as usize;
            if s < BIG {
                with_state(ctx, &mut |st| {
                    st.unslot(t, at, slots_for(s), "a refused map's hand-out back");
                });
            } else {
                let kind = if i >= virtuals { Kind::Gpu } else { Kind::Cpu };
                rollback_block(ctx, at, round64k(s), kind);
            }
        }
        t.set_used(t.used() - blocks);
        add(REFUSED_MAPS, 1);
        return Err(refused);
    }
    for (i, &s) in sizes.iter().enumerate() {
        let gpu = i >= virtuals;
        if s >= BIG {
            add(if gpu { BLOCKS_GPU } else { BLOCKS_CPU }, 1);
        } else {
            add(if gpu { SLOTS_GPU } else { SLOTS_CPU }, 1);
        }
    }
    t.peak();
    // SAFETY: as above; the title's map takes its first chunk's address as
    // its base (whatever +24 holds when the map is empty).
    unsafe { map.add(8).cast::<u64>().write_unaligned(map.add(24).cast::<u64>().read_unaligned()) };
    Ok(())
}

/// The slots of a small chunk of `size` bytes; a chunk of no bytes takes
/// one, so that its address is its own.
fn slots_for(size: u64) -> u32 {
    (size.wrapping_add(4095) >> 12).clamp(1, 16) as u32
}

/// In place of `xmem_pager_free_resource_map(cmds, map)`: the map's chunks
/// go back, but with a page count at +2 (`small_pages`) the last virtual
/// chunk keeps its first `small_pages` slots (as a small page), and the
/// title's loop then walks one chunk fewer from the first.
///
/// # Safety
/// As [`alloc_map`].
pub unsafe fn free_map(map: *mut u8) {
    let t = Locked::take();
    // SAFETY: the map's header, by the contract.
    let (mut virtuals, physicals, kept) =
        unsafe { (usize::from(map.read()), usize::from(map.add(1).read()), map.add(2).cast::<u16>().read_unaligned()) };
    // SAFETY: the map's chunks.
    let field = |i: usize, f: usize| unsafe { chunk(map, i).add(f).read_unaligned() };
    let mut guard = Some(state());
    if guard.as_ref().and_then(|g| g.as_ref()).is_none() {
        breach(format_args!("a resource map's release before the arena was opened; nothing is given back"));
        return;
    }
    let used_before = t.used();
    let mut available_runs = [0u32; 2];
    // The first physical chunk, as the header says.
    let first_physical = virtuals;
    if kept != 0 && virtuals != 0 {
        let i = virtuals - 1;
        let (at, size) = (field(i, 1) as usize, field(i, 2));
        if let Some(st) = guard.as_mut().and_then(|g| g.as_mut()) {
            if let Some((gpu, run)) = trim(st, &t, at, size, kept) {
                available_runs[usize::from(gpu)] = run;
            }
        }
        virtuals -= 1;
    } else if kept != 0 {
        breach(format_args!("a map with a page count and no virtual chunk; the count is not read"));
    }
    if kept != 0 && physicals != 0 {
        breach(format_args!(
            "a map with a page count and {physicals} physical chunks: the title's release walks its chunks from the \
             first to one before the last, as here"
        ));
    }
    for i in 0..virtuals + physicals {
        let (at, size) = (field(i, 1) as usize, field(i, 2));
        let gpu = i >= first_physical;
        if size < BIG {
            if let Some(st) = guard.as_mut().and_then(|g| g.as_mut()) {
                if let Some((gpu, run)) = st.unslot(&t, at, slots_for(size), "a map's small chunk") {
                    let max = &mut available_runs[usize::from(gpu)];
                    *max = (*max).max(run);
                }
            }
            add(if gpu { FREED_SLOTS_GPU } else { FREED_SLOTS_CPU }, 1);
            continue;
        }
        let bytes = round64k(size);
        if unblock(&mut guard, at, bytes, if gpu { Kind::Gpu } else { Kind::Cpu }, "a map's chunk").is_none() {
            continue;
        }
        t.set_used(t.used().wrapping_sub(bytes));
        add(if gpu { FREED_GPU } else { FREED_CPU }, 1);
        if gpu {
            crate::texevents::unmapped(at, bytes as usize);
        }
    }
    let released_pages = t.used() < used_before;
    drop(guard);
    drop(t);
    if released_pages {
        BUDGET_WAKE.notify();
        ARENA_WAKE.notify();
        available_runs = [16; 2];
    }
    for (gpu, max) in available_runs.into_iter().enumerate() {
        // Avoid sending notifications when no caller can reuse these slots.
        for wake in &SLOT_WAKE[gpu][..max as usize] {
            wake.notify();
        }
    }
}

/// The trim of the chunk at `at`, `size` bytes, to its first `kept` slots
/// (the title's release of a map with a page count): the 64 KiB pages past
/// the kept slots' go back (and leave the title's count), and the kept
/// slots' last page becomes a small page whose slots past them go back.
fn trim(st: &mut State, t: &Locked, at: usize, size: u64, kept: u16) -> Option<(bool, u32)> {
    add(TRIMS, 1);
    let keep = (u64::from(kept) << 12).wrapping_add(0xFFFF) & 0x1FFF_0000;
    let gone = (size.wrapping_add(4095) & !0xFFFF).wrapping_sub(keep);
    if size >= BIG {
        let Some(page) = st.page_of(at).filter(|&p| st.address(p) == at) else {
            breach(format_args!("a trim of {at:#x}+{size:#x}, which is no block; nothing is given back"));
            return None;
        };
        let Some(b) = st.blocks.get(&page).copied() else {
            breach(format_args!("a trim of {at:#x}+{size:#x}, which is no block; nothing is given back"));
            return None;
        };
        if b.order != 0 || gone != 0 {
            // The title's trim writer trims chunks of at most 64 KiB, which
            // are one page.
            breach(format_args!(
                "a trim of {at:#x}+{size:#x} to {kept} slots, a block of {} pages: not a shape the title makes; the \
                 chunk is kept whole",
                1u32 << b.order
            ));
            return None;
        }
        if kept & 0xF != 0 {
            return st.unslot(t, at + (usize::from(kept) << 12), 16 - u32::from(kept & 0xF), "a trim");
        }
        return None;
    }
    // A chunk of slots: the slots past the kept ones go back. Under 61441
    // bytes the title's own arithmetic would also give back a range of
    // pages that is not there (its 64 KiB rounding of the size is 0 and of
    // the kept slots is not).
    if gone != 0 {
        breach(format_args!(
            "a trim of the small chunk {at:#x}+{size:#x} to {kept} slots, which the title's release would mishandle; \
             its slots past those go back"
        ));
    }
    let n = slots_for(size);
    if u32::from(kept) < n {
        return st.unslot(t, at + (usize::from(kept) << 12), n - u32::from(kept), "a trim of a small chunk");
    }
    None
}

/// Something the allocator was asked that does not match what it holds:
/// said loudly (the first [`SAID`] of them), counted for the report.
fn breach(what: std::fmt::Arguments) {
    const SAID: u64 = 64;
    let n = BREACHES.fetch_add(1, Relaxed);
    if n < SAID {
        tracing::error!("streamed memory: {what} (an invariant of the allocator broken; {} so far)", n + 1);
    } else if n == SAID {
        tracing::error!("streamed memory: further broken invariants are counted in the report only");
    }
}

// Per-frame counts.
const BLOCKS_CPU: usize = 0;
const BLOCKS_GPU: usize = 1;
const SLOTS_CPU: usize = 2;
const SLOTS_GPU: usize = 3;
const FREED_CPU: usize = 5;
const FREED_GPU: usize = 6;
const FREED_SLOTS_CPU: usize = 7;
const FREED_SLOTS_GPU: usize = 8;
const SMALL_PAGES: usize = 10;
const SMALL_EMPTIED: usize = 11;
const MADE_SMALL: usize = 12;
const TRIMS: usize = 13;
const REFUSED_BUDGET: usize = 14;
const REFUSED_MAPS: usize = 15;
const REFUSED_ROOM: usize = 16;
const RESTED: usize = 21;
const COMMITS: usize = 22;
const DECOMMITS: usize = 23;
/// Nanoseconds in the system's commits and decommits.
const SYSTEM_NS: usize = 24;
/// Asks whether a storage read writes a block ([`State::written`]), and
/// the nanoseconds in them.
const IN_FLIGHT_ASKS: usize = 25;
const IN_FLIGHT_NS: usize = 26;
/// The bytes asked for by the hand-outs refused for the budget and for room
/// (a refused map's estimate; a refused chunk's blocks or slots).
const REFUSED_BUDGET_BYTES: usize = 27;
const REFUSED_ROOM_BYTES: usize = 28;
const COUNTS: usize = 29;

static FRAME: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];
static BREACHES: AtomicU64 = AtomicU64::new(0);
/// Bytes of the arena committed now.
static COMMITTED: AtomicU64 = AtomicU64::new(0);
/// Cumulative bytes decommitted in place from texture-only 64 KiB arena pages.
static TEXTURE_DECOMMITTED_BYTES: AtomicU64 = AtomicU64::new(0);

/// Non-blocking reclaim of all idle kept-committed arena pages (`LARP_ARENA_KEEP`)
/// back to Windows. Uses `try_lock` so it can never deadlock if `STATE` is already
/// held; when `in_commit_pressure()` is true, `State::settle` and
/// `State::give_with_accounted` also drain `kept` directly under the held lock.
pub(crate) fn reclaim_kept() -> u64 {
    let mut g = match STATE.try_lock() {
        Ok(g) => g,
        Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => return 0,
    };
    let Some(st) = g.as_mut() else { return 0 };
    let pages = u64::from(st.kept);
    if pages == 0 {
        return 0;
    }
    st.release_kept();
    pages * PAGE as u64
}

/// Returns `(arena_committed_bytes, cumulative_texture_decommitted_bytes)` for diagnostics.
#[allow(dead_code)]
pub(crate) fn arena_commit_stats() -> (u64, u64) {
    (COMMITTED.load(Relaxed), TEXTURE_DECOMMITTED_BYTES.load(Relaxed))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TextureDecommitMode {
    Off,
    /// Decommit 64 KiB texture-only arena pages only under soft/hard commit
    /// pressure (`< 8 GiB` headroom), avoiding hot-path `VirtualFree` TLB
    /// shootdowns during healthy play (where `DiscardVirtualMemory` already
    /// reclaims physical RAM without PTE invalidation).
    Pressure,
    /// Unconditionally decommit complete 64 KiB texture-only arena pages on
    /// placement (`LARP_TEXTURE_PAGE_DECOMMIT=always`).
    Always,
}

fn parse_texture_decommit_mode(raw: Option<&str>) -> TextureDecommitMode {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("1" | "auto" | "pressure" | "true" | "on") => TextureDecommitMode::Pressure,
        Some("always" | "2" | "force") => TextureDecommitMode::Always,
        _ => TextureDecommitMode::Off,
    }
}

fn texture_page_decommit_mode() -> TextureDecommitMode {
    static MODE: OnceLock<TextureDecommitMode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let mode = parse_texture_decommit_mode(std::env::var("LARP_TEXTURE_PAGE_DECOMMIT").ok().as_deref());
        tracing::info!(
            ?mode,
            "streamed memory: 64 KiB texture-only arena page decommit (LARP_TEXTURE_PAGE_DECOMMIT=1 pressure-gated <8 GiB, =always unconditional)"
        );
        mode
    })
}

fn has_complete_64k_page(pages: &[(usize, usize)]) -> bool {
    pages.iter().any(|&(a, b)| {
        if b <= a {
            return false;
        }
        let a64 = a.saturating_add(PAGE - 1) & !(PAGE - 1);
        let b64 = b & !(PAGE - 1);
        a64 < b64
    })
}

fn subtract_intervals(start: u32, end: u32, existing: &[(u32, u32)]) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    let mut cur = start;
    for &(hs, he) in existing {
        if he <= cur {
            continue;
        }
        if hs >= end {
            break;
        }
        if hs > cur {
            out.push((cur, hs));
        }
        cur = he.max(cur);
        if cur >= end {
            break;
        }
    }
    if cur < end {
        out.push((cur, end));
    }
    out
}

fn merge_interval(holes: &mut Vec<(u32, u32)>, mut start: u32, mut end: u32) {
    let mut out = Vec::with_capacity(holes.len() + 1);
    let mut inserted = false;
    for &(hs, he) in holes.iter() {
        if he < start {
            out.push((hs, he));
        } else if end < hs {
            if !inserted {
                out.push((start, end));
                inserted = true;
            }
            out.push((hs, he));
        } else {
            start = start.min(hs);
            end = end.max(he);
        }
    }
    if !inserted {
        out.push((start, end));
    }
    *holes = out;
}

/// Decommits complete 64 KiB texture-only pages inside live large GPU arena
/// blocks (`order > 0`) when enabled and active, returning any sub-ranges not
/// decommitted so the caller can fall back to `DiscardVirtualMemory`.
pub(crate) fn decommit_texture_pages(pages: &[(usize, usize)]) -> std::borrow::Cow<'_, [(usize, usize)]> {
    let active = match texture_page_decommit_mode() {
        TextureDecommitMode::Off => false,
        TextureDecommitMode::Pressure => {
            crate::host::in_soft_commit_pressure() || crate::host::in_commit_pressure()
        }
        TextureDecommitMode::Always => true,
    };
    decommit_placed_pages(pages, active)
}

fn decommit_placed_pages(pages: &[(usize, usize)], enabled: bool) -> std::borrow::Cow<'_, [(usize, usize)]> {
    // Fast path: skip locking `pager::STATE` entirely when disabled or when no
    // input range spans a complete 64 KiB page (95%+ of streamed textures).
    if pages.is_empty() || !enabled || !has_complete_64k_page(pages) {
        return std::borrow::Cow::Borrowed(pages);
    }
    let mut g = state();
    let Some(st) = g.as_mut() else {
        return std::borrow::Cow::Borrowed(pages);
    };
    let arena_start = st.base;
    let arena_end = st.base + st.pages as usize * PAGE;
    let mut remnants = Vec::new();
    // Cache `st.written(bpage, order)` per block so multi-range placements inside
    // one block don't repeatedly lock DStorage's in-flight index.
    let mut last_written_block: Option<(u32, bool)> = None;
    for &(a, b) in pages {
        if b <= a {
            continue;
        }
        let a64 = a.saturating_add(PAGE - 1) & !(PAGE - 1);
        let b64 = b & !(PAGE - 1);
        if a64 >= b64 || a64 < arena_start || b64 > arena_end {
            remnants.push((a, b));
            continue;
        }
        if a < a64 {
            remnants.push((a, a64));
        }
        let mut cur = ((a64 - arena_start) / PAGE) as u32;
        let end = ((b64 - arena_start) / PAGE) as u32;
        while cur < end {
            let block_hit = st
                .blocks
                .range(..=cur)
                .next_back()
                .map(|(&bp, &bl)| (bp, bl))
                .filter(|&(bp, bl)| cur < bp + bl.committed);
            let Some((bpage, b)) = block_hit else {
                let next_b = st.blocks.range((cur + 1)..end).next().map_or(end, |(&p, _)| p);
                remnants.push((st.address(cur), st.address(next_b)));
                cur = next_b;
                continue;
            };
            let seg_end = end.min(bpage + b.committed);
            if b.order == 0 || b.kind != Kind::Gpu {
                remnants.push((st.address(cur), st.address(seg_end)));
                cur = seg_end;
                continue;
            }
            let is_written = match last_written_block {
                Some((cached_page, cached)) if cached_page == bpage => cached,
                _ => {
                    let w = st.written(bpage, b.order as usize);
                    last_written_block = Some((bpage, w));
                    w
                }
            };
            if is_written {
                remnants.push((st.address(cur), st.address(seg_end)));
                cur = seg_end;
                continue;
            }
            let fresh = {
                let existing = st.block_holes.get(&bpage).map_or(&[][..], Vec::as_slice);
                subtract_intervals(cur, seg_end, existing)
            };
            for (h0, h1) in fresh {
                let count = h1 - h0;
                if State::decommit_at_accounted(st.base, h0, count, count) {
                    if let Some(live) = st.blocks.get_mut(&bpage) {
                        live.decommitted += count;
                    }
                    merge_interval(st.block_holes.entry(bpage).or_default(), h0, h1);
                    TEXTURE_DECOMMITTED_BYTES.fetch_add(u64::from(count) * PAGE as u64, Relaxed);
                } else {
                    remnants.push((st.address(h0), st.address(h1)));
                }
            }
            cur = seg_end;
        }
        if b64 < b {
            remnants.push((b64, b));
        }
    }
    std::borrow::Cow::Owned(remnants)
}

fn add(i: usize, n: u64) {
    FRAME[i].fetch_add(n, Relaxed);
}

// Monotonic across frame reports, which periodically drain the other counters.
static BUDGET_REFUSALS: AtomicU64 = AtomicU64::new(0);

pub(crate) fn budget_refusals() -> u64 {
    BUDGET_REFUSALS.load(Relaxed)
}

/// A hand-out of `bytes` refused for the reason `i` ([`REFUSED_BUDGET`] or
/// [`REFUSED_ROOM`]): counted, and its bytes summed.
fn refuse(i: usize, bytes: u64) {
    if i == REFUSED_BUDGET {
        BUDGET_REFUSALS.fetch_add(1, Relaxed);
    }
    add(i, 1);
    add(if i == REFUSED_BUDGET { REFUSED_BUDGET_BYTES } else { REFUSED_ROOM_BYTES }, bytes);
}

/// The shortest time between two INFO lines of refused hand-outs.
const REFUSALS_EVERY: std::time::Duration = std::time::Duration::from_secs(60);

/// Hand-outs refused for the title's budget and for room in the arena: how
/// many, and the bytes they asked for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Refused {
    budget: u64,
    budget_bytes: u64,
    room: u64,
    room_bytes: u64,
}

/// Hand-outs refused since the last INFO line about them, so a pool held at
/// its budget shows in the log of every build (the frame line below is DEBUG
/// only) without a line each frame (#375).
struct Refusals {
    /// When the last line was said; `None` before the first.
    said: Option<std::time::Instant>,
    sum: Refused,
}

impl Refusals {
    const fn new() -> Self {
        Self {
            said: None,
            sum: Refused { budget: 0, budget_bytes: 0, room: 0, room_bytes: 0 },
        }
    }

    /// Adds the refusals of one report. Returns the refusals to say now and
    /// the time since the last line (`None` for the first), at most once a
    /// [`REFUSALS_EVERY`]; the sums start again from zero once said.
    fn note(
        &mut self,
        now: std::time::Instant,
        r: Refused,
    ) -> Option<(Refused, Option<std::time::Duration>)> {
        let sum = &mut self.sum;
        // Saturating: a garbage estimate must not panic a debug build.
        sum.budget = sum.budget.saturating_add(r.budget);
        sum.budget_bytes = sum.budget_bytes.saturating_add(r.budget_bytes);
        sum.room = sum.room.saturating_add(r.room);
        sum.room_bytes = sum.room_bytes.saturating_add(r.room_bytes);
        if sum.budget == 0 && sum.room == 0 {
            return None;
        }
        let since = self.said.map(|s| now.saturating_duration_since(s));
        if since.is_some_and(|d| d < REFUSALS_EVERY) {
            return None;
        }
        self.said = Some(now);
        Some((std::mem::take(&mut self.sum), since))
    }

    /// Whether refusals are summed but not said yet.
    fn held(&self) -> bool {
        self.sum != Refused::default()
    }
}

/// Whether a report must take [`REFUSALS`]' lock: it has refusals (or their
/// bytes) to add, or some are held for a later line.
fn must_note(r: Refused, held: bool) -> bool {
    held || r != Refused::default()
}

/// The INFO line of the refusals `r` said `since` the last (`None`: since
/// the start), with the native total pool's use and budget in bytes.
fn refusals_line(
    r: Refused,
    since: Option<std::time::Duration>,
    used: u64,
    budget: u64,
) -> String {
    let mb = |b: u64| b as f64 / (1 << 20) as f64;
    let since = since.map_or_else(
        || "since the start".to_owned(),
        |d| format!("in the last {} s", d.as_secs()),
    );
    let refusals = if r.budget == 1 { "refusal" } else { "refusals" };
    format!(
        "streamed memory: {} {refusals} of {:.1} MB in all for the title's budget and {} of {:.1} MB \
         for room in the arena {since} (in use {:.1} MB of the native {:.1} MB total pool); while \
         refused, the title may show lower-detail or missing streamed models and textures",
        r.budget,
        mb(r.budget_bytes),
        r.room,
        mb(r.room_bytes),
        mb(used),
        mb(budget),
    )
}

static REFUSALS: Mutex<Refusals> = Mutex::new(Refusals::new());
/// [`Refusals::held`] as of the last report, so a report with nothing
/// refused and nothing held skips the lock.
static REFUSALS_HELD: AtomicBool = AtomicBool::new(false);

/// The title's streamed pool's use and budget, in bytes.
fn title_use() -> (u64, u64) {
    let t = title();
    // SAFETY: the title's counters, eight bytes each in its image; read
    // without its lock, for the log.
    unsafe {
        (
            (t.used as *const u64).read_volatile(),
            (t.budget as *const u64).read_volatile(),
        )
    }
}

/// The allocator's frame line, in every build, beside the line of changes
/// of title memory's mapping (`crate::host`).
pub(crate) fn line(frames: f64) {
    if ARENA[1].load(Relaxed) == 0 {
        return;
    }
    let n: [u64; COUNTS] = std::array::from_fn(|i| FRAME[i].swap(0, Relaxed));
    let c: [f64; COUNTS] = n.map(|n| n as f64 / frames);
    let mb = |b: u64| b as f64 / (1 << 20) as f64;
    let refused = Refused {
        budget: n[REFUSED_BUDGET],
        budget_bytes: n[REFUSED_BUDGET_BYTES],
        room: n[REFUSED_ROOM],
        room_bytes: n[REFUSED_ROOM_BYTES],
    };
    let said = if must_note(refused, REFUSALS_HELD.load(Relaxed)) {
        let mut r = REFUSALS.lock().unwrap_or_else(|e| e.into_inner());
        let said = r.note(std::time::Instant::now(), refused);
        REFUSALS_HELD.store(r.held(), Relaxed);
        said
    } else {
        None
    };
    if let Some((r, since)) = said {
        let (used, budget) = title_use();
        tracing::info!("{}", refusals_line(r, since, used, budget));
    }
    // The registry walk and allocator lock below are only for the debug
    // line. Do not stop a title present or streaming worker for a hidden line.
    if !tracing::enabled!(tracing::Level::DEBUG) { return; }
    let (counted, resting) = state().as_ref().map_or((0, 0), |s| (s.counted, s.resting.len()));
    let (used, budget) = title_use();
    let (textures, texture_bytes, texture_pages) =
        crate::texevents::placed_in(ARENA[0].load(Relaxed) as u64, ARENA[1].load(Relaxed) as u64);
    tracing::debug!(
        "streamed memory per frame (the layer's allocator): handed out {:.1} CPU blocks, {:.1} GPU blocks, {:.1} CPU \
         slot runs, {:.1} GPU slot runs ({:.1} new small pages); given back {:.1} CPU blocks, {:.1} GPU blocks, \
         {:.1} CPU slot runs, {:.1} GPU slot runs ({:.1} small pages emptied, {:.2} trims, {:.2} blocks made small \
         pages); refused {:.2} for the budget, {:.2} maps undone, {:.2} for room in the arena; blocks given back \
         under a read {:.2} (resting now {}); now in use {:.1} MB by its count, {:.1} MB by the title's \
         (g_mem_stream_pool_used, budget {:.1} MB), arena committed {:.1} MB ({:.1} commits and {:.1} decommits a \
         frame, {:.3} ms in them); {:.1} asks whether a storage read writes a block, {:.3} ms in them; \
         textures placed in it now {} of \
         {:.1} MB, {:.1} MB of that on pages that hold nothing else; loaded textures' pages given up to the system \
         since the start {:.1} MB; broken invariants since the start {}",
        c[BLOCKS_CPU],
        c[BLOCKS_GPU],
        c[SLOTS_CPU],
        c[SLOTS_GPU],
        c[SMALL_PAGES],
        c[FREED_CPU],
        c[FREED_GPU],
        c[FREED_SLOTS_CPU],
        c[FREED_SLOTS_GPU],
        c[SMALL_EMPTIED],
        c[TRIMS],
        c[MADE_SMALL],
        c[REFUSED_BUDGET],
        c[REFUSED_MAPS],
        c[REFUSED_ROOM],
        c[RESTED],
        resting,
        mb(counted),
        mb(used),
        mb(budget),
        mb(COMMITTED.load(Relaxed)),
        c[COMMITS],
        c[DECOMMITS],
        c[SYSTEM_NS] / 1e6,
        c[IN_FLIGHT_ASKS],
        c[IN_FLIGHT_NS] / 1e6,
        textures,
        mb(texture_bytes),
        mb(texture_pages),
        mb(crate::mips::given_up_bytes()),
        BREACHES.load(Relaxed),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn with_map_pool(budget: u64, pages: u32, test: impl FnOnce(&Locked, &mut State)) {
        use windows_sys::Win32::System::Memory::{
            MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree,
        };

        struct Arena(*mut std::ffi::c_void);
        impl Drop for Arena {
            fn drop(&mut self) {
                // SAFETY: the reservation made below, no longer in use.
                assert_ne!(unsafe { VirtualFree(self.0, 0, MEM_RELEASE) }, 0);
            }
        }
        // SAFETY: reserves a private arena; State commits only its pages.
        let arena = Arena(unsafe {
            VirtualAlloc(std::ptr::null(), pages as usize * PAGE, MEM_RESERVE, PAGE_READWRITE)
        });
        assert!(!arena.0.is_null());
        let (mut used, mut peak, mut starved) = (0u64, 0u64, 0u8);
        extern "system" fn unlock(_: usize) {}
        let title = Title {
            lock: 0,
            lock_fn: 0,
            unlock_fn: unlock as *const () as usize,
            used: (&raw mut used) as usize,
            budget: (&raw const budget) as usize,
            starved: (&raw mut starved) as usize,
            peak: (&raw mut peak) as usize,
            categories: 0,
        };
        // This isolated pool has no concurrent users and needs no title lock.
        let t = Locked(&title);
        let mut st = State::new(arena.0 as usize, pages);
        test(&t, &mut st);
        assert!(t.used() <= t.budget());
        assert_eq!(t.used(), st.counted);
    }

    fn resource_map(virtuals: u8, sizes: &[u64]) -> Vec<u64> {
        let mut map = vec![0; 2 + 3 * sizes.len()];
        map[0] = u64::from(virtuals) | ((sizes.len() as u64 - u64::from(virtuals)) << 8);
        for (i, &size) in sizes.iter().enumerate() {
            map[4 + 3 * i] = size;
        }
        map
    }

    #[test]
    fn category_scaling_preserves_the_native_pool_for_required_loads() {
        const MIB: u64 = 1 << 20;
        with_map_pool(3977 * MIB, 2, |t, _| {
            // Captured from the Series S session that stalled at a 2500 MiB
            // total pool and recovered with only that total restored.
            let mut categories = [1029, 96, 100, 80, 100, 16, 8, 16, 1, 0].map(|mb| mb * MIB);
            let title = Title { categories: (&raw mut categories) as usize, ..*t.0 };
            // SAFETY: isolated live counters and category array, no workers.
            let changed = unsafe { scale_categories(&title, 2500 * MIB) }.unwrap();
            assert_eq!(categories, [
                678232064, 63242240, 65863680, 52690944, 65863680,
                // The map's and the interface's as the title set them.
                16 * MIB, 8 * MIB, 16 * MIB, MIB, 0,
            ]);
            assert_eq!(changed[0], [1029 * MIB, categories[0]]);
            assert_eq!(t.budget(), 3977 * MIB);
            // The recovered session needed about 3799 MiB despite those
            // reduced category targets. Its required loads must still fit.
            assert!(t.allows(3799 * MIB));
        });
    }

    #[test]
    fn small_categories_keep_the_titles_budget_and_all_fit_the_target() {
        const MIB: u64 = 1 << 20;
        // This card's 1.3.49 launch: Series X, 6236 MB to 2194 MB.
        let title = [1855, 246, 200, 80, 100, 64, 8, 64, 1, 0].map(|mb| mb * MIB);
        let got = category_budgets(title, 2194 * MIB, 6236 * MIB);
        assert_eq!(got[5..], title[5..]);
        assert_eq!(got[0] >> 20, 652);
        for asked in (138..6236).step_by(37) {
            let got = category_budgets(title, asked * MIB, 6236 * MIB);
            assert!(got.iter().sum::<u64>() <= asked * MIB, "{asked}");
            assert!(got.iter().zip(title).all(|(&g, c)| g <= c && g & 0xFFFF == 0), "{asked}");
        }
        // Less than the small ones alone: all in the ratio.
        assert!(category_budgets(title, 100 * MIB, 6236 * MIB)[5] < 64 * MIB);
    }

    #[test]
    fn the_budget_test_is_off_unless_asked_and_stays_off_the_budget() {
        assert_eq!(parse_budget_test(None), None);
        assert_eq!(parse_budget_test(Some("0")), None);
        assert_eq!(parse_budget_test(Some("yes")), None);
        assert_eq!(parse_budget_test(Some("5")), Some(Duration::from_secs(40)));
        assert_eq!(parse_budget_test(Some("120")), Some(Duration::from_secs(120)));
        let f = |used: u64| crate::cardmem::Figures { budget: 10_475 << 20, system: 10_475 << 20, used: used << 20, small: true };
        let (target, budget) = (f(0).target() >> 20, 10_475);
        assert!(own_budgets_fit(f(target), false) && !own_budgets_fit(f(target + 1), false));
        let middle = target + (budget - target) / 2;
        assert!(own_budgets_fit(f(middle - 1), true) && !own_budgets_fit(f(middle + 1), true));
    }

    #[test]
    fn category_scaling_leaves_default_and_nonreducing_targets_alone() {
        const MIB: u64 = 1 << 20;
        for (native, target) in [
            (3977 * MIB, 0),
            (3977 * MIB, 3977 * MIB),
            (3977 * MIB, 6000 * MIB),
            (0, 2500 * MIB),
        ] {
            with_map_pool(native, 1, |t, _| {
                let original = [1029, 96, 100, 80, 100, 16, 8, 16, 1, 0].map(|mb| mb * MIB);
                let mut categories = original;
                let title = Title { categories: (&raw mut categories) as usize, ..*t.0 };
                // SAFETY: isolated live counters and category array.
                assert_eq!(unsafe { scale_categories(&title, target) }, None);
                assert_eq!(categories, original);
                assert_eq!(t.budget(), native);
            });
        }
    }

    #[test]
    fn map_reuses_both_small_page_classes_at_the_budget() {
        with_map_pool(2 * PAGE as u64, 4, |t, st| {
            let cpu = st.slots(t, 1, false).unwrap();
            let gpu = st.slots(t, 1, true).unwrap();
            assert_eq!(t.used(), t.budget());
            let mut map = resource_map(1, &[SLOT as u64, SLOT as u64]);
            // SAFETY: a live map with two chunks and an isolated pool.
            assert!(unsafe { alloc_map_locked(t, st, map.as_mut_ptr().cast()) });
            assert_eq!(map[3] as usize, cpu + SLOT);
            assert_eq!(map[6] as usize, gpu + SLOT);
            assert_eq!(t.used(), 2 * PAGE as u64);
        });
    }

    #[test]
    fn map_uses_snapshotted_sizes_after_reserving_blocks() {
        with_map_pool(2 * PAGE as u64, 4, |t, st| {
            let mut map = resource_map(1, &[0, PAGE as u64]);
            // Alias the test's usage counter to the first size field so
            // reservation and page charges change it deterministically,
            // without concurrent writes or a production-only test hook.
            let title = Title { used: (&raw mut map[4]) as usize, ..*t.0 };
            let aliased = Locked(&title);
            // SAFETY: a live map and counters in this isolated fixture.
            assert!(unsafe { alloc_map_locked(&aliased, st, map.as_mut_ptr().cast()) });
            assert_eq!(map[4], 2 * PAGE as u64);
            assert_eq!(aliased.used(), st.counted);
            assert_eq!(st.small.len(), 1, "the zero-byte chunk still takes one slot");
            assert_eq!(st.small.values().next().unwrap().used, 1);
            assert!(!st.small.values().next().unwrap().gpu);
            assert_eq!(st.blocks.len(), 1);
            assert_eq!(st.blocks.values().next().unwrap().kind, Kind::Gpu);
            t.set_used(aliased.used());
        });
    }

    #[test]
    fn map_rollback_uses_snapshotted_sizes_after_charging_a_page() {
        with_map_pool(PAGE as u64, 2, |t, st| {
            let mut map = resource_map(1, &[0, SLOT as u64]);
            // The CPU page charge changes its chunk's size to PAGE. The
            // GPU page is refused, and rollback must free the original slot.
            let title = Title { used: (&raw mut map[4]) as usize, ..*t.0 };
            let aliased = Locked(&title);
            // SAFETY: a live map and counters in this isolated fixture.
            assert!(!unsafe { alloc_map_locked(&aliased, st, map.as_mut_ptr().cast()) });
            assert_eq!(aliased.used(), 0);
            assert_eq!(st.counted, 0);
            assert!(st.small.is_empty());
            assert!(st.blocks.is_empty());
            // SAFETY: the fixture's live pressure byte.
            assert_eq!(unsafe { (t.0.starved as *const u8).read() }, 1);
        });
    }

    #[test]
    fn map_reserves_blocks_before_charging_small_pages() {
        with_map_pool(2 * PAGE as u64, 4, |t, st| {
            // One block and separate CPU/GPU small pages need three pages.
            let mut map = resource_map(2, &[PAGE as u64, SLOT as u64, SLOT as u64]);
            // SAFETY: a live map with three chunks and an isolated pool.
            assert!(!unsafe { alloc_map_locked(t, st, map.as_mut_ptr().cast()) });
            assert_eq!(t.used(), 0);
            assert!(st.blocks.is_empty());
            assert!(st.small.is_empty());
        });
        with_map_pool(3 * PAGE as u64, 4, |t, st| {
            let mut map = resource_map(2, &[PAGE as u64, SLOT as u64, SLOT as u64]);
            // SAFETY: the same map fits when all three pages can be charged.
            assert!(unsafe { alloc_map_locked(t, st, map.as_mut_ptr().cast()) });
            assert_eq!(t.used(), 3 * PAGE as u64);
            assert_eq!(st.blocks.len(), 1);
            assert_eq!(st.small.len(), 2);
        });
    }

    #[test]
    fn map_signals_pressure_when_separate_small_pages_exhaust_the_budget() {
        with_map_pool(PAGE as u64, 4, |t, st| {
            let mut map = resource_map(1, &[SLOT as u64, SLOT as u64]);
            // SAFETY: a live map with two chunks and an isolated pool.
            assert!(!unsafe { alloc_map_locked(t, st, map.as_mut_ptr().cast()) });
            assert_eq!(t.used(), 0);
            assert!(st.small.is_empty());
            // SAFETY: the fixture's live pressure byte.
            assert_eq!(unsafe { (t.0.starved as *const u8).read() }, 1);
        });
    }

    #[test]
    fn map_does_not_treat_fragmented_slots_as_a_free_page() {
        with_map_pool(PAGE as u64, 4, |t, st| {
            let live = st.slots(t, 15, false).unwrap();
            let mut map = resource_map(1, &[2 * SLOT as u64]);
            // SAFETY: a live map with one chunk and an isolated pool.
            assert!(!unsafe { alloc_map_locked(t, st, map.as_mut_ptr().cast()) });
            assert_eq!(t.used(), PAGE as u64);
            assert_eq!(st.small[&st.page_of(live).unwrap()].used, 0x7fff);
        });
    }

    #[test]
    fn map_rollback_preserves_slots_owned_by_an_earlier_map() {
        with_map_pool(PAGE as u64, 4, |t, st| {
            let live = st.slots(t, 1, false).unwrap();
            let mut map = resource_map(1, &[SLOT as u64, SLOT as u64]);
            // SAFETY: CPU slots fit, but the GPU chunk needs another page.
            assert!(!unsafe { alloc_map_locked(t, st, map.as_mut_ptr().cast()) });
            assert_eq!(t.used(), PAGE as u64);
            assert_eq!(st.small.len(), 1);
            assert_eq!(st.small[&st.page_of(live).unwrap()].used, 1);
        });
    }

    #[test]
    fn map_returns_reserved_block_budget_after_arena_exhaustion() {
        with_map_pool(4 * PAGE as u64, 2, |t, st| {
            let mut map = resource_map(1, &[PAGE as u64; 3]);
            // SAFETY: a live map with three chunks and an isolated pool.
            assert!(!unsafe { alloc_map_locked(t, st, map.as_mut_ptr().cast()) });
            assert_eq!(t.used(), 0);
            assert!(st.blocks.is_empty());
        });
    }

    fn assert_overflowing_map_refused_before_allocation(sizes: &[u64]) {
        with_map_pool(u64::MAX, 4, |t, st| {
            let mut map = resource_map(1, sizes);
            let before = map.clone();
            // SAFETY: a live map and isolated pool; rejected sizes must not
            // reach the arena allocator, even with an unrestricted budget.
            assert!(!unsafe { alloc_map_locked(t, st, map.as_mut_ptr().cast()) });
            assert_eq!(t.used(), 0);
            assert!(st.blocks.is_empty());
            assert!(st.small.is_empty());
            // SAFETY: the fixture's live pressure byte.
            assert_eq!(unsafe { (t.0.starved as *const u8).read() }, 1);
            assert_eq!(map, before, "even an earlier valid chunk must stay untouched");
        });
    }

    #[test]
    fn map_refuses_chunk_rounding_overflow_before_allocating() {
        for size in [u64::MAX, u64::MAX - 4095, u64::MAX - 0xFFFE] {
            assert_overflowing_map_refused_before_allocation(&[PAGE as u64, size]);
        }
    }

    #[test]
    fn map_refuses_block_reservation_sum_overflow_before_allocating() {
        // Each chunk can be rounded individually, but their sum cannot.
        assert_overflowing_map_refused_before_allocation(&[1 << 63, 1 << 63]);
        assert_overflowing_map_refused_before_allocation(&[
            PAGE as u64,
            u64::MAX - 0xFFFF,
        ]);
    }

    #[test]
    fn map_accepts_largest_roundable_size_before_checking_arena_capacity() {
        with_map_pool(u64::MAX, 2, |t, st| {
            let mut map = resource_map(1, &[u64::MAX - 0xFFFF]);
            let before = map.clone();
            // SAFETY: the size can be rounded and reserved without overflow;
            // the isolated two-page arena must refuse it for lack of room.
            assert!(!unsafe { alloc_map_locked(t, st, map.as_mut_ptr().cast()) });
            assert_eq!(t.used(), 0);
            assert!(st.blocks.is_empty());
            // SAFETY: the fixture's live pressure byte. This is an arena
            // capacity refusal, not an invalid budget estimate.
            assert_eq!(unsafe { (t.0.starved as *const u8).read() }, 0);
            assert_eq!(map, before);
        });
    }

    #[test]
    fn squeeze_levels_scale_the_base_budgets() {
        const MIB: u64 = 1 << 20;
        let base = [881 * MIB, 117 * MIB, 95 * MIB, 38 * MIB, 47 * MIB, 30 * MIB, 4 * MIB, 30 * MIB, MIB / 2, 0];
        assert_eq!(squeezed(&base, 0), base.map(|b| b & !0xFFFF));
        let s1 = squeezed(&base, 1);
        assert_eq!(s1[0], (881 * MIB * 85 / 100) & !0xFFFF);
        assert_eq!(s1[9], 0);
        assert_eq!(squeezed(&base, 9), squeezed(&base, SQUEEZE_MOST));
        assert!(squeezed(&base, 2)[0] < s1[0]);
    }

    #[test]
    fn features_room_lowers_the_automatic_target_for_rr_and_fg_down_to_a_floor() {
        const MIB: u64 = 1 << 20;
        let auto = 2962 * MIB;
        assert_eq!(features_room(auto, false, false), auto);
        assert_eq!(features_room(auto, true, false), (auto - RR_ROOM) & !0xFFFF);
        assert_eq!(features_room(auto, true, true), (auto - RR_ROOM - FG_ROOM) & !0xFFFF);
        assert_eq!(features_room(1800 * MIB, true, true), ROOM_FLOOR);
        assert_eq!(features_room(1000 * MIB, true, true), 1000 * MIB);
    }

    #[test]
    fn auto_category_target_only_lowers_small_cards_without_an_asked_budget() {
        const MIB: u64 = 1 << 20;
        // An asked-for budget always stands, whatever the card.
        assert_eq!(auto_category_target(2000 * MIB, 8 << 30, 8 << 30), 2000 * MIB);
        assert_eq!(auto_category_target(2000 * MIB, 16 << 30, 16 << 30), 2000 * MIB);
        // No ask on <10 GiB: a third of the smaller of process budget and
        // physical memory.
        assert_eq!(auto_category_target(0, 8 << 30, 8 << 30), ((8 << 30) / 3) & !0xFFFF);
        assert_eq!(auto_category_target(0, 6 << 30, 8 << 30), 2 << 30);
        // No ask on 10-12 GiB cards (<14 GiB): 28% of the smaller of process
        // budget and physical memory, rounded down to 64 KiB.
        assert_eq!(
            auto_category_target(0, 10 << 30, 10 << 30),
            (((10u64 << 30) * 28) / 100) & !0xFFFF
        );
        assert_eq!(
            auto_category_target(0, 10_515 * MIB, 11_943 * MIB),
            (((10_515 * MIB) * 28) / 100) & !0xFFFF
        );
        // A 16+ GiB adapter whose process budget currently sits below the
        // gate (pressure, or a low --card-budget) is not a smaller card.
        assert_eq!(auto_category_target(0, 8 << 30, 16 << 30), 0);
        assert_eq!(auto_category_target(0, 4 << 30, 16 << 30), 0);
        // At and above the 14 GiB physical gate, and with either figure
        // unknown, nothing is asked for.
        assert_eq!(auto_category_target(0, 14 << 30, 14 << 30), 0);
        assert_eq!(auto_category_target(0, 16 << 30, 16 << 30), 0);
        assert_eq!(auto_category_target(0, 0, 0), 0);
        assert_eq!(auto_category_target(0, 8 << 30, 0), 0);
    }

    fn refused(budget: u64, budget_bytes: u64, room: u64, room_bytes: u64) -> Refused {
        Refused { budget, budget_bytes, room, room_bytes }
    }

    #[test]
    fn settling_resting_entries_reuses_capacity_while_reads_remain_in_flight() {
        let mut resting = Vec::with_capacity(8);
        resting.extend([(1u32, 0usize, 1u32, 1u32), (2, 0, 1, 1), (3, 0, 1, 1), (4, 0, 1, 1)]);
        let capacity = resting.capacity();
        let mut released = [0u32; 2];
        let mut released_count = 0;

        settle_resting(
            &mut resting,
            |page, _| page % 2 == 0,
            |page, _, _, _| {
                released[released_count] = page;
                released_count += 1;
            },
        );

        released.sort_unstable();
        assert_eq!(released, [1, 3]);
        assert_eq!(resting.len(), 2);
        assert!(resting.iter().all(|(page, _, _, _)| page % 2 == 0));
        assert_eq!(resting.capacity(), capacity);

        for _ in 0..32 {
            settle_resting(
                &mut resting,
                |_, _| true,
                |_, _, _, _| panic!("in-flight entries must remain"),
            );
            assert_eq!(resting.capacity(), capacity);
        }
    }

    #[test]
    fn refusals_quiet_until_a_hand_out_is_refused() {
        let mut r = Refusals::new();
        let t0 = Instant::now();
        assert_eq!(r.note(t0, Refused::default()), None);
        assert_eq!(r.note(t0 + Duration::from_secs(600), Refused::default()), None);
    }

    #[test]
    fn first_refusal_said_at_once_then_at_most_once_a_period() {
        let mut r = Refusals::new();
        let t0 = Instant::now();
        assert_eq!(
            r.note(t0, refused(3, 3 << 20, 1, 64 << 10)),
            Some((refused(3, 3 << 20, 1, 64 << 10), None))
        );
        // Within the period: counted and summed, not said.
        assert_eq!(
            r.note(t0 + Duration::from_secs(1), refused(5, 5 << 20, 0, 0)),
            None
        );
        assert_eq!(
            r.note(
                t0 + REFUSALS_EVERY - Duration::from_millis(1),
                refused(2, 8 << 10, 4, 4 << 20)
            ),
            None
        );
        // At the period: the sums since the last line, per reason, and the time since it.
        assert_eq!(
            r.note(t0 + REFUSALS_EVERY, Refused::default()),
            Some((refused(7, (5 << 20) + (8 << 10), 4, 4 << 20), Some(REFUSALS_EVERY)))
        );
        // Counts and bytes start again from zero.
        assert_eq!(r.note(t0 + 3 * REFUSALS_EVERY, Refused::default()), None);
        assert_eq!(
            r.note(t0 + 3 * REFUSALS_EVERY, refused(0, 0, 2, 128 << 10)),
            Some((refused(0, 0, 2, 128 << 10), Some(2 * REFUSALS_EVERY)))
        );
    }

    #[test]
    fn refusals_line_says_the_bytes_refused_per_reason() {
        let line = refusals_line(
            refused(12, 48 << 20, 3, 1_258_291),
            Some(REFUSALS_EVERY),
            1998 << 20,
            2000 << 20,
        );
        assert_eq!(
            line,
            "streamed memory: 12 refusals of 48.0 MB in all for the title's budget and 3 of 1.2 MB \
             for room in the arena in the last 60 s (in use 1998.0 MB of the native 2000.0 MB total pool); \
             while refused, the title may show lower-detail or \
             missing streamed models and textures"
        );
        let first = refusals_line(
            refused(1, 64 << 10, 0, 0),
            None,
            0,
            0,
        );
        assert!(first.contains(
            "1 refusal of 0.1 MB in all for the title's budget and 0 of 0.0 MB for room in the \
             arena since the start (in use 0.0 MB of the native 0.0 MB total pool)"
        ));
    }

    #[test]
    fn the_lock_is_taken_only_with_refusals_new_or_held() {
        assert!(!must_note(Refused::default(), false));
        assert!(must_note(Refused::default(), true));
        assert!(must_note(refused(0, 0, 1, 0), false));
        // Bytes swapped in the report after their count still go in.
        assert!(must_note(refused(0, 64 << 10, 0, 0), false));
        let mut r = Refusals::new();
        let t0 = Instant::now();
        assert!(!r.held());
        assert!(r.note(t0, refused(1, 1, 0, 0)).is_some());
        assert!(!r.held());
        assert_eq!(r.note(t0, refused(0, 0, 1, 1)), None);
        assert!(r.held());
        assert!(r.note(t0 + REFUSALS_EVERY, Refused::default()).is_some());
        assert!(!r.held());
    }

    #[test]
    fn refusal_sums_saturate() {
        let mut r = Refusals::new();
        let t0 = Instant::now();
        assert!(r.note(t0, refused(1, 1, 0, 0)).is_some());
        assert_eq!(r.note(t0, refused(1, u64::MAX, 0, 0)), None);
        assert_eq!(
            r.note(t0 + REFUSALS_EVERY, Refused::default()),
            Some((refused(1, u64::MAX, 0, 0), Some(REFUSALS_EVERY)))
        );
    }

    #[test]
    fn pager_wakes_only_the_matching_class_and_run() {
        let cpu = wake_for(Refusal::Slots { gpu: false, count: 4 });
        let gpu = wake_for(Refusal::Slots { gpu: true, count: 4 });
        let larger = wake_for(Refusal::Slots { gpu: false, count: 5 });
        assert!(!std::ptr::eq(cpu, gpu));
        assert!(!std::ptr::eq(cpu, larger));
        assert!(!std::ptr::eq(cpu, wake_for(Refusal::Budget)));
        let isolated = Wake::new();
        isolated.notify();
        assert_eq!(*isolated.generation.lock().unwrap(), 0);
        isolated.waiters.store(1, Ordering::Release);
        isolated.notify();
        assert_eq!(*isolated.generation.lock().unwrap(), 1);
    }

    #[test]
    fn unblock_releases_state_lock_before_callbacks_and_defers_buddy_reuse() {
        let mut st = State::new(0x1000_0000, 1);
        let page = st.buddy.take(0).expect("single page");
        assert_eq!(page, 0);
        st.blocks.insert(page, Block { order: 0, kind: Kind::Gpu, committed: 0, decommitted: 0 });
        st.counted = PAGE as u64;
        *state() = Some(st);

        let mut guard = Some(state());
        let mut callback_ran = false;
        let freed = unblock_with(&mut guard, 0x1000_0000, PAGE as u64, Kind::Gpu, "test unblock", |at, len| {
            callback_ran = true;
            assert_eq!(at, 0x1000_0000);
            assert_eq!(len, PAGE);
            // `STATE` must be unlocked during callbacks, and `page` must not yet be
            // back in `buddy` (preventing premature address reuse).
            let mut inner = STATE.try_lock().expect("STATE must be unlocked during unblock callbacks");
            let st_inner = inner.as_mut().expect("state present");
            assert!(st_inner.blocks.get(&0).is_none());
            assert_eq!(st_inner.buddy.take(0), None, "page must stay out of buddy until callbacks finish");
        });
        assert!(callback_ran);
        assert!(freed.is_some());

        // Now that `unblock_with` finished, `page` is returned to `buddy` and reusable.
        let mut inner = guard.take().unwrap();
        let st_after = inner.as_mut().unwrap();
        assert_eq!(st_after.counted, 0);
        assert_eq!(st_after.buddy.take(0), Some(0));
        *inner = None;
    }

    #[test]
    fn arena_keep_reuses_kept_pages_and_releases_on_demand() {
        with_map_pool(8 * PAGE as u64, 8, |_t, st| {
            // Commit pages 0..4, then keep 0..2 and 4..6 (leaving a gap at 2..4).
            assert!(st.commit(0, 6));
            State::let_go_at(st.base, &mut st.kept_bits, &mut st.kept, 0, 2, 4);
            State::let_go_at(st.base, &mut st.kept_bits, &mut st.kept, 4, 2, 4);
            assert_eq!(st.kept, 4);
            assert!(st.all_kept(0, 2));
            assert!(!st.all_kept(0, 3));
            assert!(st.all_kept(4, 2));

            // Exceeding the keep limit decommits instead of growing `kept`.
            State::let_go_at(st.base, &mut st.kept_bits, &mut st.kept, 2, 2, 4);
            assert_eq!(st.kept, 4);
            assert!(!st.all_kept(2, 2));

            // Re-committing an all-kept range clears its bits without touching the OS.
            assert!(st.commit(0, 2));
            assert_eq!(st.kept, 2);
            assert!(!st.all_kept(0, 2));
            assert!(st.all_kept(4, 2));

            // Re-committing a mixed range (page 3 unkept, page 4 kept) unkeeps page 4.
            assert!(st.commit(3, 2));
            assert_eq!(st.kept, 1);
            assert!(st.all_kept(5, 1));

            // release_kept drains all remaining kept pages.
            st.release_kept();
            assert_eq!(st.kept, 0);
            assert!(!st.all_kept(5, 1));

            // Clean up committed pages 0..5.
            State::decommit_at(st.base, 0, 5);
        });
    }

    #[test]
    fn reclaim_kept_does_not_deadlock_while_state_locked() {
        let _guard = state();
        // Calling `reclaim_kept()` while `STATE` is already locked must return
        // immediately via `try_lock` rather than self-deadlocking.
        assert_eq!(reclaim_kept(), 0);
    }

    #[test]
    fn texture_decommit_mode_parsing() {
        assert_eq!(parse_texture_decommit_mode(None), TextureDecommitMode::Off);
        assert_eq!(parse_texture_decommit_mode(Some("")), TextureDecommitMode::Off);
        assert_eq!(parse_texture_decommit_mode(Some("0")), TextureDecommitMode::Off);
        assert_eq!(parse_texture_decommit_mode(Some("1")), TextureDecommitMode::Pressure);
        assert_eq!(parse_texture_decommit_mode(Some("pressure")), TextureDecommitMode::Pressure);
        assert_eq!(parse_texture_decommit_mode(Some("auto")), TextureDecommitMode::Pressure);
        assert_eq!(parse_texture_decommit_mode(Some("always")), TextureDecommitMode::Always);
        assert_eq!(parse_texture_decommit_mode(Some("2")), TextureDecommitMode::Always);
    }

    #[test]
    fn decommit_placed_pages_skips_state_lock_without_complete_64k_page() {
        let _guard = state();
        // Sub-64 KiB and unaligned ranges must short-circuit BEFORE acquiring `STATE`.
        let small = [(0x1000_1000usize, 0x1000_F000usize), (0x1001_2000, 0x1002_1000)];
        assert!(!has_complete_64k_page(&small));
        let out = decommit_placed_pages(&small, true);
        assert_eq!(out.as_ref(), &small[..]);
        // A range spanning a complete 64 KiB page IS detected.
        assert!(has_complete_64k_page(&[(0x1000_0000, 0x1001_0000)]));
        assert!(has_complete_64k_page(&[(0x1000_1000, 0x1002_0000)]));
    }
}
