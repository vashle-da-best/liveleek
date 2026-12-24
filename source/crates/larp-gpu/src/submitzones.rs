//! The submit path's zones in the profiler (builds that are its client,
//! `larp_tracy::ON`; nothing otherwise): the title's queue calls and
//! present, the frame event wait, the layer's places around a submission
//! ([`enter`]), the stages of a submission one after another inside it
//! ([`submission`], [`to`]), and the waits and host calls inside those
//! ([`within`], [`host`]).
//!
//! A place entered is a zone until its guard goes; a stage is a zone from
//! its [`to`] until the next one or the end of the place it is in. A place
//! entered inside a stage is a zone inside the stage's, its own stages end
//! with it, and the stage goes on after it: zones end in the order they
//! began.
//! A reader of the trace finds the frames by "the title's present".
//!
//! 1.3.15.kangaroo: the same places and stages are also timed in every
//! build (`LARP_PREP_ZONES`; unset, on with `LARP_CPU_LINE`, the default, or
//! `LARP_HITCH_LOG`; `0` off): per thread, a place's or
//! stage's own time (not what is entered inside it) is added to its counter
//! at each [`to`], [`enter`], [`submission`] and the end of what they
//! opened, one clock read each. `crate::cpuline` says the largest with the
//! frame line; `crate::hitch` says, for a long frame, the
//! places that took more than their usual. The 1.3.14 run's 1% lows went
//! with the submissions' "preparing" time (0.83 across 20 s windows), whose
//! single frames reached 20-41 ms with nothing new made: this says where.

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;
use larp_tracy::Zone;

/// A place or stage that has a zone.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Place {
    // `Host::submit`, stage by stage.
    /// Waiting for the submission lock.
    Lock,
    /// `plan_card_order`.
    Plan,
    /// `late_blocked` and the settle or wait it asks for.
    Blocked,
    /// The sweep, with the settle made for it.
    Sweep,
    /// `make_waiting`, `shadow::preparing`.
    Begin,
    /// The one write-watch asking, its rechecks and the settles they ask for.
    AskOnce,
    /// `run_deferred` of each list (with its planned fills' wait).
    Steps,
    /// `prelude` of each list.
    Preludes,
    /// `Batch::flush`.
    Flush,
    /// `ask_once_end`, `take_snapshots`, the settle for card results.
    Snapshots,
    PiecesSend,
    TextureSend,
    SmallSend,
    CardBefore,
    /// The host's `ExecuteCommandLists` of the lists, its `Signal`, the
    /// card clock's signal.
    Execute,
    /// After the send: the ranges the flight declares, until the return.
    After,
    /// A submission that is waited for: from its execute to the return.
    Sync,
    // Outside `Host::submit`.
    /// The title's `ExecuteCommandLists`, outside what is below.
    Queue,
    /// `execute_late` around its submission: joining the line of flights.
    Join,
    /// `execute_late` after the join: the settle or wait it asks for
    /// (fewer than 256 lists in the air; bottom-of-pipe writes).
    Most,
    /// `land`: landed flights' lists reset and kept.
    Land,
    /// `queue::release_held`, outside the submissions it makes.
    Release,
    /// The title's present, outside the above.
    Present,
    /// The title's queue `Signal`.
    Signal,
    /// The title's queue `Wait`.
    Wait,
    // 1.3.16: inside `Host::texture_send` (in the 1.3.15 run it was the
    // preparing's spikes: 8-47 ms where it is usually 1-3).
    /// `crate::mips::submission`: the kept store's trim once a frame (and
    /// the evicted textures it drops).
    TexTrim,
    /// `Host::mips_send`: the mip handles' uploads and copies, recorded.
    TexMips,
    /// `Host::texture_drain`: the streamed textures' uploads, recorded.
    TexDrain,
    /// A registry texture made by a drain (`texevents::Hosted::texture`
    /// with `Maker::Drain`), or a drain's wait for one being made early.
    TexMake,
    /// Slots made again, mirrored or nulled after the uploads.
    TexSlots,
    // 1.3.17: inside `Host::mips_send` (in the 1.3.16 run mip uploads took
    // 33-49 ms of single frames, with no texture made and no heap grown).
    /// `crate::mips::take`: the queued mip work taken.
    MipTake,
    /// The work's textures looked up and its copies planned.
    MipPlan,
    /// GRAPHICS made to wait for COMPUTE before the copies.
    MipSync,
    /// A host list (and its allocator) taken for the copies.
    MipList,
    /// The copies and barriers recorded (helper threads waited for).
    MipRecord,
    /// The lists closed into the batch, or executed.
    MipSend,
    /// The handles marked sent (`texevents::handle_sent`, `mips::sent`).
    MipShows,
    /// The upload buffers retired and the work's references let go.
    MipRelease,
    /// 1.3.18: the wait for the kept helper threads' lists
    /// (`crate::recordpool`, `LARP_PARALLEL_MIP_RECORD`).
    MipHelpers,
    /// 1.3.18: copy-queue mip uploads of earlier submissions made the
    /// handles' textures (`LARP_MIP_COPY_QUEUE`).
    MipPublish,
    /// 1.3.18, inside small send: the zeroing and the owned sends taken.
    SmallTake,
    /// 1.3.18, inside small send: the copies recorded and sent on the copy queue.
    SmallCopy,
    /// 1.3.18, inside small send: the sent buffers retired.
    SmallRetire,
    /// 1.3.20, inside small send (the batched path, `LARP_OPT_COPY_BATCH`):
    /// the pieces taken.
    SmallPieces,
    /// 1.3.20, inside small send: the fed heap's copies taken and scattered
    /// (`crate::heapscatter`).
    SmallHeap,
    /// 1.3.20, inside small send: the sparse tiles sent ahead of the pieces.
    SmallTiles,
    /// 1.3.19, on the mip stream's thread (off the frame): taking queued
    /// mip uploads, and making their textures.
    StreamPlan,
    /// 1.3.19, on the mip stream's thread (off the frame): recording them.
    StreamRecord,
    /// 1.3.19, on the mip stream's thread: waiting for the submission lock;
    /// 1.3.21: for the frame's mip step (the order lock).
    StreamLock,
    /// 1.3.19, on the mip stream's thread: sending them; 1.3.21: on its own
    /// copy queue, off the frame.
    StreamSend,
    /// The frame event wait (`frame::wait`, sleeping to the tick).
    FrameWait,
}

/// A wait or host call inside a place ([`within`]).
#[derive(Clone, Copy)]
pub(crate) enum Kind {
    /// Waiting for flights to land, or for the card.
    Landings,
    /// Waiting for the submission lock outside a submission.
    Lock,
    /// A host call of the layer's own: list resets and closes,
    /// `ExecuteCommandLists`, `UpdateTileMappings`, signals.
    Host,
}

thread_local! {
    /// The zone of the stage this thread is in.
    static STAGE: RefCell<Option<Zone>> = const { RefCell::new(None) };
    /// The place or stage this thread is timed in, and since when.
    static TIMED: Cell<Option<(Place, Instant)>> = const { Cell::new(None) };
}

/// How many places there are ([`Place`] as an index).
pub(crate) const PLACES: usize = Place::FrameWait as usize + 1;

/// Each place's own time so far, in microseconds, over every thread (never
/// emptied: readers take differences).
static TIMES_US: [AtomicU64; PLACES] = [const { AtomicU64::new(0) }; PLACES];

/// Of the submissions' preparing: the time it waited for earlier flights to
/// land (settles inside the write-watch asking, the steps and the
/// snapshots), in microseconds, never emptied. The stages' times include it;
/// the frame line's "preparing" does not.
static SETTLED_US: AtomicU64 = AtomicU64::new(0);

/// `LARP_PREP_ZONES`'s value: its word, or else on where a line reads the
/// times (`LARP_HITCH_LOG`, `LARP_CPU_LINE`).
fn asked(value: Option<&str>, hitches: impl FnOnce() -> bool, cpu_line: impl FnOnce() -> bool) -> bool {
    match value.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("1" | "on" | "true" | "yes") => true,
        Some("0" | "off" | "false" | "no") => false,
        _ => hitches() || cpu_line(),
    }
}

#[cfg(test)]
#[test]
fn the_places_are_timed_where_a_line_reads_them() {
    for (value, hitches, cpu_line, timed) in [
        (None, false, false, false),
        (None, true, false, true),
        (None, false, true, true),
        (Some("what"), false, true, true),
        (Some(" OFF "), true, true, false),
        (Some("1"), false, false, true),
    ] {
        assert_eq!(asked(value, || hitches, || cpu_line), timed, "{value:?} {hitches} {cpu_line}");
    }
}

/// Whether places are timed ([`asked`]).
fn timing() -> bool {
    #[cfg(test)]
    {
        return true;
    }
    #[cfg(not(test))]
    {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| {
            let on = asked(
                std::env::var("LARP_PREP_ZONES").ok().as_deref(),
                || larp_core::switch::on("LARP_HITCH_LOG"),
                crate::cpuline::on,
            );
            tracing::info!(on, "submission stages: timed for the hitch lines (LARP_PREP_ZONES)");
            on
        })
    }
}

thread_local! {
    /// 1.3.19: this thread works off the frame ([`off_frame`]).
    static OFF_FRAME: Cell<bool> = const { Cell::new(false) };
}

/// 1.3.19: this thread works off the frame (the mip stream's): only the
/// places of its own are timed on it, so what it does inside the shared
/// code (making textures, recording) is not counted as the submission's.
pub(crate) fn off_frame() {
    OFF_FRAME.with(|o| o.set(true));
}

/// Whether `place` is timed on this thread ([`off_frame`]).
fn counted(place: Place) -> bool {
    !OFF_FRAME.with(|o| o.get())
        || matches!(place, Place::StreamPlan | Place::StreamRecord | Place::StreamLock | Place::StreamSend)
}

/// This thread's timed place ends now (its time added); `next` begins.
/// Returns the place that ended.
fn switch(next: Option<Place>) -> Option<Place> {
    let now = Instant::now();
    let was = TIMED.with(|t| t.replace(next.map(|p| (p, now))));
    if let Some((place, since)) = was {
        let us = now.saturating_duration_since(since).as_micros() as u64;
        TIMES_US[place as usize].fetch_add(us, Ordering::Relaxed);
        crate::cpuline::parts::stayed(place as usize, us);
        #[cfg(test)]
        HERE_US.with(|h| h[place as usize].set(h[place as usize].get() + us));
    }
    was.map(|(p, _)| p)
}

// This thread's share of [`TIMES_US`]: tests run side by side and other
// tests' submissions add to the global counters meanwhile.
#[cfg(test)]
thread_local! {
    static HERE_US: [std::cell::Cell<u64>; PLACES] = const { [const { std::cell::Cell::new(0) }; PLACES] };
}

/// Each place's own time so far on this thread alone, microseconds.
#[cfg(test)]
pub(crate) fn times_us_here() -> [u64; PLACES] {
    HERE_US.with(|h| std::array::from_fn(|i| h[i].get()))
}

/// Each place's own time so far, microseconds (`crate::hitch`, `crate::cpuline`).
pub(crate) fn times_us() -> [u64; PLACES] {
    std::array::from_fn(|i| TIMES_US[i].load(Ordering::Relaxed))
}

/// The preparing's waits for flights so far, microseconds (`crate::hitch`).
pub(crate) fn settled_us() -> u64 {
    SETTLED_US.load(Ordering::Relaxed)
}

/// A submission's preparing waited `us` for flights (`Host::submit_locked`).
pub(crate) fn add_settled(us: u64) {
    SETTLED_US.fetch_add(us, Ordering::Relaxed);
}

/// A short name for a place, for the hitch lines.
pub(crate) fn name(i: usize) -> &'static str {
    const NAMES: [&str; PLACES] = [
        "the submission lock",
        "planning the card order",
        "waiting for earlier flights",
        "the view sweep",
        "make_waiting",
        "the write-watch asking",
        "steps (copies, refreshes, fills)",
        "preludes",
        "flushes",
        "snapshots",
        "pieces send",
        "texture send",
        "small send",
        "card_before",
        "execute and signal",
        "after the send",
        "waited-for submission",
        "the title's ExecuteCommandLists (rest)",
        "joining the line of flights",
        "the wait under 256 lists",
        "landing: lists reset",
        "release_held",
        "the title's present",
        "the title's queue Signal",
        "the title's queue Wait",
        "texture send: the kept mips' trim",
        "texture send: mip uploads",
        "texture send: streamed uploads",
        "texture send: textures made",
        "texture send: slots",
        "mip uploads: taking the work",
        "mip uploads: planning",
        "mip uploads: graphics waits for compute",
        "mip uploads: taking a list",
        "mip uploads: recording",
        "mip uploads: sending",
        "mip uploads: marking sent",
        "mip uploads: releasing buffers",
        "mip uploads: waiting for helpers",
        "mip uploads: publishing copy-queue uploads",
        "small send: taking the sends",
        "small send: copies on the copy queue",
        "small send: retiring buffers",
        "small send: taking the pieces",
        "small send: the fed heap's copies",
        "small send: sparse tiles",
        "mip stream (off the frame): taking and making textures",
        "mip stream (off the frame): recording",
        "mip stream (off the frame): waiting for the frame's mip step",
        "mip stream (off the frame): sending on its own copy queue",
        "the frame-rate wait",
    ];
    NAMES.get(i).copied().unwrap_or("?")
}

fn of(place: Place) -> Zone {
    use larp_tracy::location as at;
    if !larp_tracy::connected() {
        return Zone::off();
    }
    Zone::at(match place {
        Place::Lock => at!("submit: the submission lock"),
        Place::Plan => at!("submit: plan_card_order"),
        Place::Blocked => at!("submit: late_blocked"),
        Place::Sweep => at!("submit: sweep"),
        Place::Begin => at!("submit: make_waiting"),
        Place::AskOnce => at!("submit: the write-watch asking"),
        Place::Steps => at!("submit: steps (copies, refreshes, fills)"),
        Place::Preludes => at!("submit: preludes"),
        Place::Flush => at!("submit: flushes"),
        Place::Snapshots => at!("submit: snapshots"),
        Place::PiecesSend => at!("submit: pieces_send"),
        Place::TextureSend => at!("submit: texture_send"),
        Place::SmallSend => at!("submit: small_send"),
        Place::CardBefore => at!("submit: card_before"),
        Place::Execute => at!("submit: execute and signal"),
        Place::After => at!("submit: after the send"),
        Place::Sync => at!("submit: waited-for submission"),
        Place::Queue => at!("the title's ExecuteCommandLists"),
        Place::Join => at!("execute_late: join the line"),
        Place::Most => at!("execute_late: the wait under 256 lists"),
        Place::Land => at!("land: lists reset"),
        Place::Release => at!("release_held"),
        Place::Present => at!("the title's present"),
        Place::Signal => at!("the title's queue Signal"),
        Place::Wait => at!("the title's queue Wait"),
        Place::TexTrim => at!("texture send: the kept store's trim"),
        Place::TexMips => at!("texture send: mip handles"),
        Place::TexDrain => at!("texture send: the drain"),
        Place::TexMake => at!("texture send: a texture made"),
        Place::TexSlots => at!("texture send: slots"),
        Place::MipTake => at!("mip uploads: taking the work"),
        Place::MipPlan => at!("mip uploads: planning"),
        Place::MipSync => at!("mip uploads: graphics waits for compute"),
        Place::MipList => at!("mip uploads: taking a list"),
        Place::MipRecord => at!("mip uploads: recording"),
        Place::MipSend => at!("mip uploads: sending"),
        Place::MipShows => at!("mip uploads: marking sent"),
        Place::MipRelease => at!("mip uploads: releasing buffers"),
        Place::MipHelpers => at!("mip uploads: waiting for helpers"),
        Place::MipPublish => at!("mip uploads: publishing copy-queue uploads"),
        Place::SmallTake => at!("small send: taking the sends"),
        Place::SmallCopy => at!("small send: copies on the copy queue"),
        Place::SmallRetire => at!("small send: retiring buffers"),
        Place::SmallPieces => at!("small send: taking the pieces"),
        Place::SmallHeap => at!("small send: the fed heap's copies"),
        Place::SmallTiles => at!("small send: sparse tiles"),
        Place::StreamPlan => at!("mip stream (off the frame): taking and making textures"),
        Place::StreamRecord => at!("mip stream (off the frame): recording"),
        Place::StreamLock => at!("mip stream (off the frame): waiting for the frame's mip step"),
        Place::StreamSend => at!("mip stream (off the frame): sending on its own copy queue"),
        Place::FrameWait => at!("frame event wait"),
    })
}

/// A place's zone and the stage it interrupts, until the guard goes.
#[must_use]
pub(crate) struct Opened {
    zone: Option<Zone>,
    outer: Option<Zone>,
    /// Timed: the place this thread was timed in before (it goes on after).
    timed: Option<Option<Place>>,
}

/// In `place` until the guard goes.
pub(crate) fn enter(place: Place) -> Opened {
    let timed = (timing() && counted(place)).then(|| switch(Some(place)));
    if !larp_tracy::ON {
        return Opened { zone: None, outer: None, timed };
    }
    let zone = of(place);
    let outer = STAGE.with(|s| s.take());
    Opened { zone: Some(zone), outer, timed }
}

/// `Host::submit` until the guard goes: its first stage is the lock.
pub(crate) fn submission() -> Opened {
    let timed = timing().then(|| switch(Some(Place::Lock)));
    if !larp_tracy::ON {
        return Opened { zone: None, outer: None, timed };
    }
    let zone = larp_tracy::zone!("submission");
    let outer = STAGE.with(|s| s.replace(Some(of(Place::Lock))));
    Opened { zone: Some(zone), outer, timed }
}

impl Drop for Opened {
    fn drop(&mut self) {
        if let Some(outer) = self.timed.take() {
            switch(outer);
        }
        if !larp_tracy::ON {
            return;
        }
        // Its last stage, then itself, then the stage it interrupted
        // goes on: zones end in the order they began.
        drop(STAGE.with(|s| s.take()));
        drop(self.zone.take());
        let outer = self.outer.take();
        STAGE.with(|s| *s.borrow_mut() = outer);
    }
}

/// The next stage of a submission (or the next part of a place).
pub(crate) fn to(place: Place) {
    // Only inside something opened ([`enter`], [`submission`]): a stray
    // `to` outside one would leave this thread timed in it.
    if timing() && TIMED.with(|t| t.get()).is_some() {
        switch(Some(place));
    }
    if !larp_tracy::ON {
        return;
    }
    drop(STAGE.with(|s| s.take()));
    let next = of(place);
    STAGE.with(|s| *s.borrow_mut() = Some(next));
}

/// A wait or host call, a zone until it goes.
pub(crate) fn within(kind: Kind) -> Zone {
    use larp_tracy::location as at;
    if !larp_tracy::connected() {
        return Zone::off();
    }
    Zone::at(match kind {
        Kind::Landings => at!("wait: landings or the card"),
        Kind::Lock => at!("wait: the submission lock"),
        Kind::Host => at!("host call"),
    })
}

/// `f`, a host call of the layer's own ([`Kind::Host`]).
pub(crate) fn host<R>(f: impl FnOnce() -> R) -> R {
    let _host = within(Kind::Host);
    f()
}
