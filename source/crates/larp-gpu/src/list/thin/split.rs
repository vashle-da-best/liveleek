//! The lighting's lists alone written down (`LARP_SUBRENDER_SPLIT`, on
//! unless 0), and translated by one thread of ours beside the title's.
//!
//! Why: a wave of the title's recording tasks is as long as its longest, the
//! lighting (phase id 1), and most of that task is our translation of its
//! calls. The title itself closes its list and opens another at up to 19
//! marks inside it; each of those recordings is a list like any other, so
//! nothing is cut by us. While the title's thread is in that task
//! ([`task`]) a list it resets is written down (`super::super::reset`); a
//! list reset anywhere else is translated at once, as without the switch. One
//! list object is used for both in turn: a reset chooses anew, and the title
//! reads the object's function table again after it.
//!
//! **Order.** What a translation notes for others in the same frame (the
//! ring of buffers compute writes, which the opacity maps look at) goes by
//! who came last, and in the plain way one thread translates these lists one
//! after another. So they stand in a line ([`LINE`]) in the order the title
//! opened them: only the first of it may be translated, by whichever thread,
//! until it has ended; then the next has its turn. A second helper has
//! nothing to do that way (another way is below). If a submission (or a call from outside the
//! stream) needs a list while one before it is still open at the title's, it
//! gets its turn before that one, since waiting could stand still for good:
//! counted ("out of turn"), expected 0.
//!
//! **A resource let go of** while a written-down list is unfinished may be
//! named by a table such a list reads, which nothing in the stream says. Its
//! last release is kept back ([`keep_back`]) until every recording under way
//! at the release has ended, and then made on a thread of the title's. The
//! title is told 0 as always. What the title lets go of by functions of its
//! own waits the same way ([`keep_back_till`]): the entries by which a
//! streamed texture or a buffer is found, and the space of a piece. If the
//! title makes something in the same memory before that, what was written
//! down so far is translated first, and then what was kept back there goes
//! out of the tables ([`made_anew`]). So far: to the last call returned, of a
//! list another thread writes too ([`super::Pending`]), and from inside a
//! rewrite of a global table too. The wait has an end ([`Patience`]); what
//! ends it is counted, with its time.
//!
//! **What a call may still find other than at its time** is in the last part
//! of the log's line, each kind with the time and frame of its latest event
//! ([`event`]), to be laid beside pictures of the flight.
//!
//! **An exception of the title's** may leave the task with a list open. When
//! the next run of the task begins, such a list no longer holds up the line
//! or the releases ([`strike_out`], counted); it is translated all the same.
//!
//! **A rewrite of a global table** holds that table's locks: the thread in it
//! neither translates nor waits for a stream ([`refused`], counted).
//!
//! **Joining** (`LARP_SUBRENDER_JOIN=1`, off by default). Each of these lists
//! costs the thread that translates them a host list: opened, filled with the
//! state anew, closed. When the title submits, the order they run in is known,
//! and of the lists not yet begun by then each may go on in the host list of
//! the one before it ([`join`]). Before that nothing is joined: the title may
//! still submit a list alone, later, twice or never, and a host list runs only
//! whole. So no way back is needed. The title's lists stay lists of its own.
//!
//! **The title's memory held** (`LARP_SUBRENDER_HOLD`, on unless 0). The
//! wait in [`made_anew`] comes about because the title gives a released
//! buffer's memory back at once and its heap hands the same bytes out again
//! while a list written down still names the buffer there. With the switch
//! the giving back waits as well ([`hold_memory`]): until the entries of what
//! was there are out of our tables and every recording under way at the time
//! has ended. Then nothing is made there meanwhile, and nobody waits. What is
//! held is bounded; past that memory goes back at once, as without.
//!
//! **Two helpers** (`LARP_SUBRENDER_HELPERS=2`, the default from 16 logical
//! processors up). Then a list
//! need not wait for its turn: two are translated at a time, the ones opened
//! first before the others. What goes by the lists' order is kept in it by
//! other means. What a translation notes for others is put by with its list and
//! given out when all lists before it have ended ([`note`]). So is where a
//! mesh's opacity comes from ([`source`]: the last to tell it is kept), and
//! what is made of a ray pass's materials ([`later`]). What cannot be
//! put by, because it is recorded into the list there and then or is read
//! there, stands until the lists before have ended ([`in_order`], [`Why`]): the
//! first look of a frame at a ray pass's materials that the card writes (they
//! are copied in the list), a reader of the notes, the frame's pass over the
//! buffers a shader picks by an index, and what is taken of the title's
//! reflection rays. So does a call from outside the stream ([`lists_before`]).
//! Each release kept back still waits for the oldest list under way. Lists are
//! not joined then.
//!
//! `LARP_SUBRENDER_SPLIT=check` is `1` with each stream's words counted and
//! hashed where they are written and where they are translated; and at each
//! giving back of memory held the tables are asked whether a buffer is still
//! found there. With two helpers also what each list noted is held to what was
//! given out of it, and the ray materials a look put by was made of are read
//! again as it is made.

use super::*;
use crate::draw::sources::{self, Taken};
use std::cell::Cell;
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, HashMap};
use std::hash::BuildHasherDefault;
use std::sync::Weak;
use std::time::Instant;

const VARIABLE: &str = "LARP_SUBRENDER_SPLIT";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Asked {
    Off,
    On,
    Check,
}

/// What `text` asks for; `None` for a word it does not take.
fn parse(text: Option<&str>) -> Option<Asked> {
    match text.map(|t| t.trim().to_ascii_lowercase()).as_deref() {
        Some("0" | "off") => Some(Asked::Off),
        None | Some("" | "1" | "on") => Some(Asked::On),
        Some("check") => Some(Asked::Check),
        Some(_) => None,
    }
}

fn setting() -> Asked {
    static ASKED: OnceLock<Asked> = OnceLock::new();
    *ASKED.get_or_init(|| {
        let text = std::env::var(VARIABLE).ok();
        parse(text.as_deref()).unwrap_or_else(|| {
            tracing::warn!("{VARIABLE}={} is not 0, 1 or check; it stays on", text.unwrap_or_default());
            Asked::On
        })
    })
}

const JOIN: &str = "LARP_SUBRENDER_JOIN";

/// What `text` asks of [`JOIN`]; `None` for a word it does not take.
fn parse_join(text: Option<&str>) -> Option<bool> {
    match text.map(|t| t.trim().to_ascii_lowercase()).as_deref() {
        None | Some("" | "0" | "off") => Some(false),
        Some("1" | "on") => Some(true),
        Some(_) => None,
    }
}

/// What `text` asks of [`HOLD`]: on unless told otherwise; `None` for a word it does not take.
fn parse_hold(text: Option<&str>) -> Option<bool> {
    match text.map(str::trim) {
        None | Some("") => Some(true),
        text => parse_join(text),
    }
}

/// [`JOIN`]: lists go on in the host list of the one before.
static JOINS: AtomicBool = AtomicBool::new(false);

const HOLD: &str = "LARP_SUBRENDER_HOLD";
/// [`HOLD`]: memory the title gives back is held while a list may name what
/// was there.
static HOLDS: AtomicBool = AtomicBool::new(false);

const HELPERS: &str = "LARP_SUBRENDER_HELPERS";
/// [`HELPERS`] is 2: lists are translated two at a time.
static TWO: AtomicBool = AtomicBool::new(false);

/// How many threads translate the lists if [`HELPERS`] says nothing, on a
/// processor that has room for them ([`helpers_for`]).
const HELPERS_WISHED: usize = 2;
/// The fewest logical processors two are started on without being asked for.
/// Flown (24 December 2026, the fast drive): on 12, two have 38.6 ms a picture
/// and 3 to 4.5 % of them over 50 ms, one 39.4 ms and 8 to 11 %, the world
/// never stood; on 8, two are faster too (38.3 against 41.4 ms), but the world
/// stands 5 to 7 s of the drive, up to 1.8 s at a time (one: 1 to 3 s).
const ROOM_FOR_TWO: usize = 12;

/// [`HELPERS_WISHED`], as far as `processors` logical ones have room: a second
/// thread of ours runs at the priority of the title's own job threads, of which
/// there is about one for each processor. With fewer it takes the place of one
/// that translates the frame's other lists.
fn helpers_for(wished: usize, processors: usize) -> usize {
    if processors < ROOM_FOR_TWO { 1 } else { wished }
}

fn helpers_unasked() -> usize {
    let all = std::thread::available_parallelism().map_or(1, |n| n.get());
    helpers_for(HELPERS_WISHED, processors_for_us(all, process_mask()))
}

/// How many of the `all` logical processors this process may use. The standard
/// library's count is the whole PC's on Windows, also when the user (or a
/// flight's `FLIGHT_CORES`) allows the process only some of them. A mask of 0
/// says nothing (not read, or a process in several processor groups).
fn processors_for_us(all: usize, mask: usize) -> usize {
    match mask.count_ones() as usize {
        0 => all,
        n => n.min(all),
    }
}

fn process_mask() -> usize {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessAffinityMask};
    let (mut ours, mut system) = (0usize, 0usize);
    // SAFETY: the process's own pseudo handle and two places on this stack.
    let read = unsafe { GetProcessAffinityMask(GetCurrentProcess(), &mut ours, &mut system) } != 0;
    if read { ours } else { 0 }
}

/// What `text` asks of [`HELPERS`]; `None` for a number it does not take. (Two,
/// if asked for, on any processor.)
fn parse_helpers(text: Option<&str>) -> Option<usize> {
    match text.map(str::trim) {
        None | Some("") => Some(helpers_unasked()),
        Some("1") => Some(1),
        Some("2") => Some(2),
        Some(_) => None,
    }
}

/// `variable`, 0 or 1 (0 if it is not set, or anything else: said).
fn switched_on(variable: &str) -> bool {
    let text = std::env::var(variable).ok();
    parse_join(text.as_deref()).unwrap_or_else(|| {
        tracing::warn!("{variable}={} is not 0 or 1; it stays off", text.unwrap_or_default());
        false
    })
}

/// Whether the title's giving back of memory is to be told ([`hold_memory`]):
/// asked before the title runs.
pub(in crate::list) fn hold_asked() -> bool {
    static ASKED: OnceLock<bool> = OnceLock::new();
    *ASKED.get_or_init(|| {
        let text = std::env::var(HOLD).ok();
        asked()
            && parse_hold(text.as_deref()).unwrap_or_else(|| {
                tracing::warn!("{HOLD}={} is not 0 or 1; it stays on", text.unwrap_or_default());
                true
            })
    })
}

/// Lists are translated two at a time.
#[inline]
fn two() -> bool {
    TWO.load(Relaxed)
}

/// The threads of ours that translate the lighting's lists.
pub(super) fn helpers() -> usize {
    if two() { 2 } else { 1 }
}

/// Whether the switch asks for it (nothing said of whether it can be done).
pub(in crate::list) fn asked() -> bool {
    setting() != Asked::Off
}

/// Whether the words are counted and hashed.
#[inline]
pub(in crate::list) fn checked() -> bool {
    CHECKED.load(Relaxed)
}
static CHECKED: AtomicBool = AtomicBool::new(cfg!(test));

/// Asked for and possible: said at the lighting's first task.
static ON: AtomicBool = AtomicBool::new(false);
/// The frame from which on lists are written down: a rewrite of a global
/// table begun before [`ON`] was set holds no lock, and is over by then.
static FROM: AtomicU64 = AtomicU64::new(u64::MAX);

#[inline]
pub(in crate::list) fn on() -> bool {
    ON.load(Acquire)
}

/// Why the split cannot be made, of what stands against it.
fn against(all: bool, copy_memo: bool, host: bool) -> Option<&'static str> {
    if all {
        Some("LARP_DEFER_LISTS writes every list down already")
    } else if copy_memo {
        Some("LARP_COPY_MEMO is on, whose memory is one thread's")
    } else if !host {
        Some("there is no host device")
    } else {
        None
    }
}

/// Decides, once, whether the split is made.
fn decide() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // (The device first: `all` may be asked only with one.)
        let host = crate::host::host().is_some();
        if let Some(why) = against(host && super::all(), crate::descriptor::host::copy_memo(), host) {
            tracing::warn!("lighting split: {VARIABLE} has no effect: {why}");
            return;
        }
        CHECKED.store(setting() == Asked::Check, Relaxed);
        FROM.store(crate::frame::current() + 2, Release);
        let text = std::env::var(HELPERS).ok();
        let helpers = parse_helpers(text.as_deref()).unwrap_or_else(|| {
            let n = helpers_unasked();
            tracing::warn!("{HELPERS}={} is not 1 or 2; it stays at {n}", text.unwrap_or_default());
            n
        });
        let started = super::start(helpers);
        if started == 0 {
            tracing::warn!("lighting split: {VARIABLE} has no effect: no thread to translate the lists");
            return;
        }
        // (No list is written down yet.)
        TWO.store(started == 2, Relaxed);
        let joins = switched_on(JOIN);
        if joins && two() {
            tracing::warn!("lighting split: {JOIN} has no effect beside {HELPERS}=2");
        }
        JOINS.store(joins && !two(), Relaxed);
        HOLDS.store(hold_asked(), Relaxed);
        ON.store(true, Release);
        tracing::info!(
            "lighting split: the list calls of the title's lighting task are written down from here on and translated by {} of \
             ours ({VARIABLE}={}, {JOIN}={}, {HOLD}={}, {HELPERS}={})",
            if two() { "two threads, larp-list-0 and larp-list-1," } else { "one thread, larp-list-0," },
            if checked() { "check" } else { "1" },
            u8::from(JOINS.load(Relaxed)),
            u8::from(HOLDS.load(Relaxed)),
            started,
        );
    });
}

thread_local! {
    /// This thread is in the title's lighting task: a list it resets is
    /// written down. (No destructor: an exception of the title's may pass
    /// through the task.)
    static WRITES: Cell<bool> = const { Cell::new(false) };
}

/// Whether a list this thread resets now is to be written down.
#[inline]
pub(in crate::list) fn writes() -> bool {
    WRITES.get()
}

/// A recording thread of the title's begins a task, or has ended one:
/// `lighting` says whether it is the lighting that begins, `into` how far its
/// wave is (ns, 0 if nobody times it). Told at every task, so that an
/// exception out of one does not leave the next writing its calls down.
pub(in crate::list) fn task(lighting: bool, into: u64) {
    end();
    if !lighting || !asked() {
        return;
    }
    decide();
    if !on() || crate::frame::current() < FROM.load(Acquire) {
        return;
    }
    begin(into);
}

/// The lists this thread resets are written down from here on.
fn begin(into: u64) {
    strike_out();
    let batch = Arc::new(Batch {
        began: Instant::now(),
        into,
        left: AtomicUsize::new(1),
        lists: AtomicUsize::new(0),
        title: AtomicU64::new(0),
    });
    BATCH.set(Arc::into_raw(batch));
    WRITES.set(true);
}

/// The lists of an earlier run the title never closed (an exception of its
/// own ended the task): a new run begins, and they hold up neither its lists
/// nor the releases kept back any more. What they say is not lost: each is
/// translated as far as it was handed over, and to its end if the title
/// submits it after all.
fn strike_out() {
    // (Looked at with the line let go: the last reference to one may be here,
    // and its drop goes through the line.)
    let there: Vec<Arc<Recording>> = held(&LINE).iter().filter_map(|(_, r)| r.upgrade()).collect();
    for recording in there {
        let Some(part) = recording.part.as_ref().filter(|p| !p.closed.load(Acquire)) else { continue };
        event(N::Struck);
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            tracing::warn!(
                "lighting split: the title's lighting ended with a list open and begins again; that list holds nothing up any \
                 more (said once, counted from here on)"
            );
        });
        gives_out(part);
        recording.over();
        ended(part);
        turn(&recording);
    }
}

/// This thread's run of the task, as a number (0: it is in none).
#[cfg(test)]
fn run() -> usize {
    BATCH.get() as usize
}

/// And no longer.
fn end() {
    if !WRITES.replace(false) {
        return;
    }
    let batch = BATCH.replace(std::ptr::null());
    if !batch.is_null() {
        // SAFETY: `begin`'s, taken back once.
        let batch = unsafe { Arc::from_raw(batch) };
        batch.title.store(batch.began.elapsed().as_nanos() as u64, Relaxed);
        batch.less();
    }
}

/// One run of the lighting's task: when its last list is translated.
struct Batch {
    began: Instant,
    into: u64,
    /// Its recordings not at their end, and one for the title's part.
    left: AtomicUsize,
    /// Its recordings so far.
    lists: AtomicUsize,
    /// The title's part, ns.
    title: AtomicU64,
}

thread_local! {
    /// This thread's run of the task ([`Arc::into_raw`]'s, null outside one):
    /// the thread's own, so that a run an exception ended takes no other
    /// thread's with it at that thread's next task. (No destructor, as with
    /// [`WRITES`].)
    static BATCH: Cell<*const Batch> = const { Cell::new(std::ptr::null()) };
}

impl Batch {
    fn less(&self) {
        if self.left.fetch_sub(1, AcqRel) == 1 {
            let done = self.into + self.began.elapsed().as_nanos() as u64;
            count(N::Tasks, 1);
            count(N::Title, self.title.load(Relaxed));
            count(N::Done, done);
            MOST_DONE.fetch_max(done, Relaxed);
        }
    }
}

/// What a recording of the lighting's has besides.
pub(super) struct Part {
    serial: u64,
    /// The how manieth of its run it is, from 0.
    nth: usize,
    /// Calls from outside the stream wait for no list before it any more: one of
    /// them was still open at the title's ([`lists_before`]).
    passes: AtomicBool,
    /// The title closed it: no more of it will be handed over.
    pub(super) closed: AtomicBool,
    batch: Option<Arc<Batch>>,
    /// The title's frame it was opened in.
    frame: u64,
}

/// The recordings of the lighting not at their end, in the order opened.
static LINE: Mutex<VecDeque<(u64, Weak<Recording>)>> = Mutex::new(VecDeque::new());

pub(super) fn part(serial: u64) -> Part {
    let batch = BATCH.get();
    let batch = (!batch.is_null()).then(|| {
        // SAFETY: `begin`'s, whose own reference `end` alone takes back, on
        // this thread.
        unsafe {
            Arc::increment_strong_count(batch);
            Arc::from_raw(batch)
        }
    });
    let mut nth = 0;
    if let Some(batch) = &batch {
        batch.left.fetch_add(1, AcqRel);
        nth = batch.lists.fetch_add(1, Relaxed);
    }
    count(N::Lists, 1);
    Part { serial, nth, passes: AtomicBool::new(false), closed: AtomicBool::new(false), batch, frame: crate::frame::current() }
}

/// `recording`, just made and not told to anyone, takes its place in the line.
pub(super) fn line_up(recording: &Arc<Recording>) {
    let Some(part) = &recording.part else { return };
    let mut line = held(&LINE);
    if two() {
        // (No turn to wait for: what goes by the order is kept in it apart.)
        held(&NOTES).lists.insert(part.serial, Slot { nth: part.nth, ..Slot::default() });
    } else {
        held(&recording.inner).waits = !line.is_empty();
    }
    line.push_back((part.serial, Arc::downgrade(recording)));
}

/// The next recording a thread of ours takes from `ready`: with two of them the
/// one begun first, so that the first of the line is never left lying while
/// both stand for it ([`in_order`]).
pub(super) fn next_of(ready: &mut VecDeque<Arc<Recording>>) -> Option<Arc<Recording>> {
    if !two() {
        return ready.pop_front();
    }
    let first = (0..ready.len()).min_by_key(|&i| ready[i].serial)?;
    ready.remove(first)
}

/// `recording`, just made, is found by its number while it is unfinished.
pub(super) fn known(recording: &Arc<Recording>) {
    if let Some(there) = held(&OPEN).open.get_mut(&recording.serial) {
        *there = Arc::downgrade(recording);
    }
}

/// The recording of `part` is at its end, or let go of: the next has its turn.
pub(super) fn ended(part: &Part) {
    // (Let go of only after the line: it may be the last reference, whose
    // drop comes back here.)
    let mut next = None;
    {
        let mut line = held(&LINE);
        let Some(at) = line.iter().position(|(serial, _)| *serial == part.serial) else { return };
        line.remove(at);
        // (If the first is being let go of, its own end passes the turn on.)
        if let Some(first) = line.front().and_then(|(_, r)| r.upgrade()) {
            turn(&first);
            next = Some(first);
        }
    }
    drop(next);
    slot_ended(part.serial);
    if crate::frame::current() != part.frame {
        count(N::Later, 1);
    }
    if let Some(batch) = &part.batch {
        batch.less();
    }
}

/// `recording` may be translated from now on.
fn turn(recording: &Arc<Recording>) {
    let schedule = {
        let mut inner = held(&recording.inner);
        inner.waits = false;
        !inner.chunks.is_empty() && !std::mem::replace(&mut inner.scheduled, true)
    };
    if schedule {
        held(&READY).push_back(recording.clone());
        WORK.notify_one();
    }
}

/// The title submits the lists of `slots`, in this order and each closed
/// (none: a list not written down), and this thread is about to wait for
/// them. Each of the lighting's not yet begun goes on in the host list of the
/// one directly before it, in the submission and in the line, if that one is
/// not at its end: with nothing between them the card runs the same commands
/// in the same order. Counted with the switch off too.
///
/// The submission stands until all of them are translated, joined or not, but
/// it may be sent in two groups, the second prepared while the card runs the
/// first (`crate::host::sendprep`): the first boundary behind half of the work
/// stays one.
pub(super) fn join(slots: &[Option<Arc<Recording>>]) {
    if two() {
        // (None waits for its turn, so none is known not to have begun.)
        return;
    }
    let line: Vec<u64> = held(&LINE).iter().map(|(serial, _)| *serial).collect();
    if line.len() < 2 {
        return;
    }
    let weight = |slot: &Option<Arc<Recording>>| slot.as_ref().map_or(1, |r| r.handed.load(Relaxed).max(1));
    let all: u64 = slots.iter().map(weight).sum();
    let mut so_far = 0;
    let mut halved = false;
    for at in 1..slots.len() {
        so_far += weight(&slots[at - 1]);
        if !halved && so_far * 2 >= all {
            halved = true;
            continue;
        }
        let (Some(a), Some(b)) = (&slots[at - 1], &slots[at]) else { continue };
        if follows(a, b, &line) && [a, b].iter().all(|r| slots.iter().flatten().filter(|s| Arc::ptr_eq(s, r)).count() == 1) {
            count(N::Joinable, 1);
            if JOINS.load(Relaxed) {
                ask(a, b);
            }
        }
    }
}

/// Whether `b`, not begun, stands directly behind `a`, not at its end, in
/// `line`, of the same run of the task.
fn follows(a: &Arc<Recording>, b: &Arc<Recording>, line: &[u64]) -> bool {
    let (Some(first), Some(second)) = (&a.part, &b.part) else { return false };
    let run = |part: &Part| part.batch.as_ref().map(Arc::as_ptr);
    let place = |part: &Part| line.iter().position(|&serial| serial == part.serial);
    a.kind == b.kind
        && run(first) == run(second)
        && place(first).is_some_and(|at| place(second) == Some(at + 1))
        && !a.done()
        && {
            let inner = held(&b.inner);
            inner.waits && inner.back == 0 && inner.before.is_none()
        }
}

/// Asks `a` to leave its host list open for `b`. What may have changed since
/// [`follows`] looked is seen by `b` as it begins ([`Recording::goes_on`]).
fn ask(a: &Arc<Recording>, b: &Arc<Recording>) {
    // (`b` is told first: a list left open has one that takes it, or closes it.)
    {
        let mut inner = held(&b.inner);
        // (Its turn since the look: it has begun, or may at any moment.)
        if !inner.waits || inner.back != 0 || inner.before.is_some() {
            return;
        }
        inner.before = Some(a.clone());
    }
    let mut inner = held(&a.inner);
    if inner.seam == Seam::Closes {
        inner.seam = Seam::Asked;
    }
}

/// Before the caller waits for `recording` (not inside a rewrite): the lists
/// before it in the line are translated to their ends first, here if nobody
/// has them. If one of them is still open at the title's, it is passed by.
/// With `patience` not past it: false then.
pub(super) fn bring_on(recording: &Arc<Recording>, patience: Option<&Patience>) -> bool {
    let Some(part) = &recording.part else { return true };
    loop {
        if !held(&recording.inner).waits {
            return true;
        }
        if patience.is_some_and(Patience::over) {
            return false;
        }
        // The first of the line (its turn is given under the line's lock).
        let first = {
            let line = held(&LINE);
            // (It may have had its turn and ended since the look above: then
            // the first of the line stands behind it.)
            if !line.iter().any(|(serial, _)| *serial == part.serial) {
                return true;
            }
            match line.front() {
                Some((serial, _)) if *serial == part.serial => continue,
                Some((_, first)) => first.upgrade(),
                None => return true,
            }
        };
        if !brought_to_its_end(first, patience) {
            event(N::OutOfTurn);
            turn(recording);
            return true;
        }
    }
}

/// The first of the line, which the caller waits for, is translated to its end,
/// here if nobody has it (or not to its end: the caller looks again). False: it
/// is still open at the title's.
fn brought_to_its_end(first: Option<Arc<Recording>>, patience: Option<&Patience>) -> bool {
    match first {
        // Being let go of on another thread.
        None => std::thread::yield_now(),
        // (No more of it will come. It leaves the line here and not with
        // its last reference: a thread that waits, this one too, may hold
        // that until its own turn.)
        Some(first) if first.abandoned.load(Acquire) => {
            if first.wait_till(false, patience) {
                if let Some(part) = &first.part {
                    gives_out(part);
                }
                first.over();
                if let Some(part) = &first.part {
                    ended(part);
                }
            }
        }
        // (Done: about to leave the line.)
        Some(first) if first.done() || first.part.as_ref().is_some_and(|p| p.closed.load(Acquire)) => {
            first.wait_till(true, patience);
        }
        Some(_) => return false,
    }
    true
}

// ---------------------------------------------------------------------------
// With two helpers: what goes by the order of the lists.

/// Memory a compute shader writes: the range's start and length, and the frame
/// it was noted in.
type Note = (u64, u64, u64);

/// What is given out in the lists' order.
enum Put {
    Written(Note),
    /// Where a draw found its mesh's opacity to come from, taken as the how
    /// manieth ([`Notes::taken`]).
    Source(Taken, u64),
}

impl Put {
    /// For the sum of what is taken and given out.
    fn words(&self) -> [u64; 3] {
        match self {
            Put::Written((base, len, frame)) => [*base, *len, *frame],
            Put::Source(taken, n) => [1, taken.sig(), *n],
        }
    }
}

/// Something to be done in the lists' order, and what it reads.
struct Late {
    work: Box<dyn FnOnce(bool) + Send>,
    _reads: Objects,
}

/// What a list noted that is not the first of the line, and whether the list
/// has ended.
#[derive(Default)]
struct Slot {
    notes: Vec<Put>,
    /// The draws among them, as [`Notes::seen`] will have them: by the entry.
    seen: BTreeMap<usize, (u64, u32)>,
    late: Vec<Late>,
    /// A thread does what was in `late`, and goes on from there.
    runs: bool,
    /// What [`looks_again`] was told.
    looks: Vec<[u64; 4]>,
    /// With `check`: all it noted, and what was given out of it; and how much
    /// was put into `late` and done.
    noted: Sum,
    out: Sum,
    lates: [u32; 2],
    ended: bool,
    /// [`Part::nth`].
    nth: usize,
}

/// The lists of the lighting not yet ended, or ended before one opened earlier.
/// The notes of the first go out at once ([`Notes::give`]), those of the others
/// when they become the first: so they go out as one thread that translates
/// the lists one after another would give them.
struct Notes {
    lists: BTreeMap<u64, Slot>,
    /// The latest eight given out: one of them is not given again (as each
    /// translating thread keeps for its own, `crate::draw`).
    given: [Note; 8],
    next: usize,
    /// The latest list of which a note went out or a look was made.
    last: u64,
    /// The draws that looked for a source lately, as each other recording thread
    /// keeps them for its own (`crate::draw`; empty until the first).
    seen: Vec<(u64, u32)>,
    /// How many draws have looked.
    taken: u64,
    /// The sources told since a list was last under way, by the address: the
    /// list, the source's generation and the how manieth draw it was.
    told: HashMap<u64, (u64, u64, u64), BuildHasherDefault<DefaultHasher>>,
}
/// The most addresses [`Notes::told`] has: more only with a list left open.
const TOLD_MOST: usize = 1 << 14;
static NOTES: Mutex<Notes> = Mutex::new(Notes {
    lists: BTreeMap::new(),
    given: [(0, 0, 0); 8],
    next: 0,
    last: 0,
    seen: Vec::new(),
    taken: 0,
    told: HashMap::with_hasher(BuildHasherDefault::new()),
});

impl Notes {
    fn first(&self) -> Option<u64> {
        self.lists.first_key_value().map(|(&serial, _)| serial)
    }

    /// `put` of list `serial` goes out: at once if the list is the first, else
    /// when it is.
    fn put(&mut self, serial: u64, put: Put) {
        let first = self.first();
        if checked()
            && let Some(slot) = self.lists.get_mut(&serial)
        {
            slot.noted.add(&put.words());
        }
        match self.lists.get_mut(&serial) {
            Some(slot) if first != Some(serial) => {
                count(if matches!(put, Put::Source(..)) { N::SourceAhead } else { N::NotesPutBy }, 1);
                slot.notes.push(put);
            }
            _ => self.give(serial, put),
        }
    }

    /// Something of list `serial` that goes by the order is given out or done
    /// now: counted if something of a later list was before.
    fn goes_out(&mut self, serial: u64) {
        if serial < self.last {
            event(N::NoteLate);
        }
        self.last = self.last.max(serial);
    }

    fn give(&mut self, serial: u64, put: Put) {
        self.goes_out(serial);
        if checked()
            && let Some(slot) = self.lists.get_mut(&serial)
        {
            slot.out.add(&put.words());
        }
        let note = match put {
            Put::Written(note) => note,
            Put::Source(taken, n) => return self.tell(serial, taken, n),
        };
        if self.given.contains(&note) {
            return;
        }
        self.given[self.next] = note;
        self.next = (self.next + 1) % self.given.len();
        #[cfg(test)]
        tests::two::given(serial, note);
        #[cfg(not(test))]
        crate::rt_omm_bake::note_compute_uav_range(note.0, note.1);
    }

    /// Whether a list before `serial`, one not at its end, has not ended, or
    /// what itself put by is not done.
    fn behind(&self, serial: u64) -> bool {
        let first = self.first();
        self.lists.get(&serial).is_some_and(|slot| slot.puts_by(serial, first))
    }

    /// Tells the sources of the `n`th draw that looked, one of list `serial`'s.
    fn tell(&mut self, serial: u64, taken: Taken, n: u64) {
        let found: Vec<(u64, u64)> = taken.sources().collect();
        if !taken.give(self.seen()) {
            return;
        }
        if self.told.len() > TOLD_MOST {
            self.told.clear();
        }
        for (address, generation) in found {
            if let Some((list, other, at)) = self.told.insert(address, (serial, generation, n))
                && list != serial
            {
                count(if other == generation { N::SourceSame } else { N::SourceOther }, 1);
                // (Told at the draws, this one's would have been there first
                // and the other list's, which is before it, last.)
                if other != generation && list < serial && at > n {
                    count(N::SourceSwapped, 1);
                }
            }
        }
    }

    fn seen(&mut self) -> &mut Vec<(u64, u32)> {
        if self.seen.is_empty() {
            self.seen.resize(sources::SEEN, (0, 0));
        }
        &mut self.seen
    }
}

thread_local! {
    /// The lighting's list this thread translates now (0: none), and whether
    /// it no longer asks for the ones before: it was found to be the first of
    /// the line, which it stays to its end, or it gave up standing for them.
    static NOW: Cell<(u64, bool)> = const { Cell::new((0, false)) };
}

/// This thread begins to translate a recording; what it was at comes back, for
/// [`goes_back`].
pub(super) fn goes_to(part: Option<&Part>) -> (u64, bool) {
    NOW.replace((part.map_or(0, |p| p.serial), false))
}

pub(super) fn goes_back(was: (u64, bool)) {
    NOW.set(was);
}

/// Whether a list opened before `serial`, one of the lighting's not at its end,
/// has not ended (or work of its own that was put by for one is not done).
fn stands_behind(serial: u64) -> bool {
    held(&NOTES).behind(serial)
}

/// Whether this thread translates a list of the lighting's, two at a time.
#[inline]
pub(in crate::list) fn in_line() -> bool {
    NOW.get().0 != 0 && two()
}

/// Whether a draw of the list being translated ([`in_line`]) that looks for a
/// source, with signature `sig`, was made shortly before `frame` in this list or
/// one before. If not, it is the first of them from here on, in this list.
pub(in crate::list) fn source_seen(sig: u64, frame: u32, again: bool) -> bool {
    let (me, _) = NOW.get();
    let mut notes = held(&NOTES);
    let place = sources::place(sig);
    let of_all = notes.seen()[place];
    let first = notes.first();
    let Some(slot) = notes.lists.get_mut(&me).filter(|_| first != Some(me)) else {
        // (Its entry is made as it is given out.)
        return !again && sources::is_seen(of_all, sig, frame);
    };
    // (Of the lists before that have not ended nothing is known yet: asked
    // again when it is given out. If one of them puts another draw in the place
    // of this one's entry, one thread would have looked again now, and here it is
    // looked at when the next frame draws it.)
    let seen = match slot.seen.get(&place) {
        // (Its own draw before this one is told first, and begins the looking again.)
        Some(&own) => sources::is_seen(own, sig, frame),
        None => !again && sources::is_seen(of_all, sig, frame),
    };
    if !seen {
        slot.seen.insert(place, (sig, frame));
    }
    seen
}

/// A draw of the list being translated ([`in_line`]) found this of its mesh's
/// opacity: told in the order of the lists.
pub(in crate::list) fn source(taken: Taken) {
    let (me, _) = NOW.get();
    let mut notes = held(&NOTES);
    if taken.looks_again()
        && let Some(slot) = notes.lists.get_mut(&me)
    {
        slot.seen.insert(sources::place(taken.sig()), (0, 0));
    }
    notes.taken += 1;
    let n = notes.taken;
    count(N::Sought, 1);
    notes.put(me, Put::Source(taken, n));
}

/// [`crate::list::later`].
pub(in crate::list) fn later(reads: This, work: impl FnOnce(bool) + Send + 'static) {
    let (me, _) = NOW.get();
    if me != 0 && two() {
        let mut notes = held(&NOTES);
        let first = notes.first();
        if let Some(slot) = notes.lists.get_mut(&me)
            && slot.puts_by(me, first)
        {
            count(N::Looks, 1);
            let mut objects = Objects::default();
            if !reads.is_null() {
                objects.hold(reads);
            }
            slot.lates[0] += 1;
            slot.late.push(Late { work: Box::new(work), _reads: objects });
            return;
        }
        notes.goes_out(me);
    }
    work(false);
}

/// [`crate::list::puts_by`].
pub(in crate::list) fn puts_by() -> bool {
    let (me, _) = NOW.get();
    if me == 0 || !two() {
        return false;
    }
    let notes = held(&NOTES);
    let first = notes.first();
    notes.lists.get(&me).is_some_and(|slot| slot.puts_by(me, first))
}

impl Slot {
    /// Whether what this list, number `me`, has to do in the lists' order is put by.
    fn puts_by(&self, me: u64, first: Option<u64>) -> bool {
        first != Some(me) || self.runs || !self.late.is_empty()
    }
}

/// [`crate::list::order_missed`].
pub(in crate::list) fn order_missed() {
    if ahead() {
        event(N::OrderEarly);
    }
}

/// [`crate::list::looks_again`].
pub(in crate::list) fn looks_again(key: [u64; 4]) -> bool {
    let (me, _) = NOW.get();
    if me == 0 || !two() {
        return false;
    }
    let mut notes = held(&NOTES);
    let first = notes.first();
    let Some(slot) = notes.lists.get_mut(&me) else { return false };
    if slot.looks.contains(&key) {
        return true;
    }
    if slot.puts_by(me, first) {
        slot.looks.push(key);
    }
    false
}

/// [`crate::list::records_read_again`].
pub(in crate::list) fn records_read_again(n: u64, changed: u64) {
    count(N::Records, n);
    count(N::RecordsSince, changed);
}

/// Whether, with two helpers, a list opened before `recording` has not ended.
/// (With one it would be waiting for its turn, and is not caught up then.)
pub(super) fn behind(recording: &Recording) -> bool {
    two() && recording.part.as_ref().is_some_and(|part| !part.passes.load(Relaxed) && stands_behind(part.serial))
}

/// With two helpers, before a call from outside the stream is made on
/// `recording` (not inside a rewrite): the lists before it are translated to
/// their ends, here if nobody has them, as [`bring_on`] does where lists have
/// turns. One still open at the title's is passed by: counted.
pub(super) fn lists_before(recording: &Recording) {
    let Some(part) = &recording.part else { return };
    while behind(recording) {
        // (None: they have left the line and are about to leave the notes.)
        let first = match held(&LINE).front() {
            Some((serial, first)) if *serial < part.serial => Some(first.upgrade()),
            _ => None,
        };
        match first {
            None => std::thread::yield_now(),
            Some(first) => {
                if !brought_to_its_end(first, None) {
                    event(N::OutOfTurn);
                    part.passes.store(true, Relaxed);
                    return;
                }
            }
        }
    }
}

/// Whether this thread translates a list of the lighting's while one opened
/// before it has not ended.
#[inline]
pub(in crate::list) fn ahead() -> bool {
    let (me, asks_no_more) = NOW.get();
    if me == 0 || asks_no_more || !two() {
        return false;
    }
    let ahead = stands_behind(me);
    if !ahead {
        NOW.set((me, true));
    }
    ahead
}

/// The call being made writes the `len` bytes at `base` in a compute shader:
/// noted in the order of the lists. False: not the lighting's, or one thread
/// translates them; the caller notes it as ever.
pub(in crate::list) fn note(base: u64, len: u64, frame: u64) -> bool {
    let (me, _) = NOW.get();
    if me == 0 || !two() {
        return false;
    }
    count(N::Notes, 1);
    held(&NOTES).put(me, Put::Written((base, len, frame)));
    true
}

/// List `serial` has ended: what the lists noted goes out as far as they have
/// ended, and what the first that has not has noted so far.
fn slot_ended(serial: u64) {
    if !two() {
        return;
    }
    let mut notes = held(&NOTES);
    match notes.lists.get_mut(&serial) {
        Some(slot) => slot.ended = true,
        None => return,
    }
    while let Some((&first, slot)) = notes.lists.iter_mut().next() {
        if slot.runs {
            // (That thread looks again when it is done.)
            break;
        }
        slot.seen.clear();
        for put in std::mem::take(&mut slot.notes) {
            notes.give(first, put);
        }
        let Some(slot) = notes.lists.get_mut(&first) else { break };
        if !slot.late.is_empty() {
            // (It takes locks of others: without this one. The list is not
            // passed by meanwhile, and does nothing of the kind itself.)
            slot.runs = true;
            let late = std::mem::take(&mut slot.late);
            notes.goes_out(first);
            drop(notes);
            let done = late.len() as u32;
            for Late { work, _reads } in late {
                work(true);
            }
            notes = held(&NOTES);
            if let Some(slot) = notes.lists.get_mut(&first) {
                slot.runs = false;
                slot.lates[1] += done;
            }
            continue;
        }
        if !slot.ended {
            break;
        }
        if checked() && (slot.noted != slot.out || slot.lates[0] != slot.lates[1]) {
            event(N::NotesDiffer);
        }
        notes.lists.remove(&first);
    }
    if notes.lists.is_empty() {
        notes.told.clear();
    }
    drop(notes);
    SLOT_ENDED.notify_all();
}

/// All of the list of `part` is translated: what it and the lists before put by
/// is told and made, before anyone who waits for the list goes on and before
/// memory the title let go of meanwhile goes back. (What another thread makes
/// of it now is waited for, [`ORDER_MOST`] at the longest: counted then. No
/// lock may be held.)
pub(super) fn gives_out(part: &Part) {
    if !two() {
        return;
    }
    slot_ended(part.serial);
    let mut notes = held(&NOTES);
    let began = Instant::now();
    while notes.first() == Some(part.serial) {
        if began.elapsed() > ORDER_MOST {
            event(N::OrderEarly);
            break;
        }
        notes = SLOT_ENDED.wait_timeout(notes, std::time::Duration::from_millis(1)).unwrap_or_else(|e| e.into_inner()).0;
    }
}

/// Told when a list has left [`NOTES`], or may have.
static SLOT_ENDED: Condvar = Condvar::new();

/// What a list stands for the ones before it for ([`in_order`]).
#[derive(Clone, Copy, Debug)]
pub(crate) enum Why {
    /// The frame's pass over the buffers shaders pick by an index.
    Buffers,
    /// The first look of a frame at a ray pass's materials, which the card writes.
    Materials,
    /// A draw whose opacity source is found by what compute wrote last.
    Written,
    /// The title's reflection rays, taken behind its programs (`crate::rrrays`).
    Rays,
}
const WHYS: [&str; 4] = ["index-picked buffers", "ray materials", "what compute wrote last", "reflection rays"];
/// The lists of a run told apart in the log; those past it count as the last.
const PLACES: usize = 32;
/// Waits in [`in_order`] by why and by the list's place in its run: how many,
/// and ns.
static BY_WHY: [[AtomicU64; 2]; WHYS.len()] = [const { [const { AtomicU64::new(0) }; 2] }; WHYS.len()];
static BY_PLACE: [[AtomicU64; 2]; PLACES] = [const { [const { AtomicU64::new(0) }; 2] }; PLACES];

/// How long a list stands at most for one before it that is closed and being
/// translated: the last way out, if that one stands still for good.
const ORDER_MOST: std::time::Duration = std::time::Duration::from_secs(5);

/// Before something that goes by the order of the lists and cannot be put by:
/// stands until every list opened before the one this thread translates has
/// ended. No lock of a table or a heap may be held. Not for one still open at
/// the title's (as in [`bring_on`]), nor for one that nobody translates while
/// nothing at all moves ([`Patience`]), nor past [`ORDER_MOST`]: counted, and
/// the list does not stand again. However long one call of a list before takes,
/// it is waited for.
#[cold]
pub(in crate::list) fn in_order(why: Why) {
    if !ahead() {
        return;
    }
    let (me, _) = NOW.get();
    let nth = held(&NOTES).lists.get(&me).map_or(0, |slot| slot.nth);
    let began = Instant::now();
    // (Since when the first lies among those nobody has taken.)
    let mut lies: Option<Patience> = None;
    count(N::Ordered, 1);
    while ahead() {
        // (This very list at the front: the ones before have left the line and
        // are about to leave the notes.)
        let first = held(&LINE).front().filter(|(serial, _)| *serial < me).and_then(|(_, first)| first.upgrade());
        let long = began.elapsed().as_micros() >= 200;
        let mut open = false;
        if let Some(first) = &first
            && let Some(part) = &first.part
        {
            if first.abandoned.load(Acquire) {
                // (No more of it will come: as in `bring_on`.)
                if first.caught_up() {
                    gives_out(part);
                    first.over();
                    ended(part);
                    continue;
                }
            } else {
                open = !first.done() && !part.closed.load(Acquire);
            }
            // (It came back to be taken after both helpers had gone on to later
            // lists: with lists open at once. Not translated from here, in the
            // midst of another's call: a submission or the other helper takes
            // it, or nobody does while both stand.)
            if long && held(&READY).iter().any(|r| Arc::ptr_eq(r, first)) {
                lies.get_or_insert_with(Patience::new);
            } else {
                lies = None;
            }
        }
        if open || lies.as_ref().is_some_and(Patience::over) || began.elapsed() > ORDER_MOST {
            event(N::OrderEarly);
            NOW.set((me, true));
            break;
        }
        drop(first);
        // (It ends in some milliseconds at most, often much sooner. A sleep
        // would end half a millisecond late.)
        if long {
            let notes = held(&NOTES);
            if notes.behind(me) {
                drop(SLOT_ENDED.wait_timeout(notes, std::time::Duration::from_millis(1)));
            }
        } else {
            std::thread::yield_now();
        }
    }
    let stood = began.elapsed().as_nanos() as u64;
    count(N::OrderedNs, stood);
    MOST_ORDERED.fetch_max(stood, Relaxed);
    for of in [&BY_WHY[why as usize], &BY_PLACE[nth.min(PLACES - 1)]] {
        of[0].fetch_add(1, Relaxed);
        of[1].fetch_add(stood, Relaxed);
    }
}

/// Waits for the lists before since the last line, by why and by place: the
/// longest four places. (Nothing if there were none.)
fn waits_told(why: [[u64; 2]; WHYS.len()], places: [[u64; 2]; PLACES]) -> String {
    let told = |name: String, [n, ns]: [u64; 2]| format!("{name} {n} ({:.1} ms)", ns as f64 / 1e6);
    let whys: Vec<String> = WHYS.iter().zip(why).filter(|(_, w)| w[0] != 0).map(|(name, w)| told((*name).to_owned(), w)).collect();
    if whys.is_empty() {
        return String::new();
    }
    let mut of: Vec<(usize, [u64; 2])> = places.into_iter().enumerate().filter(|(_, p)| p[0] != 0).collect();
    of.sort_by_key(|&(at, p)| (std::cmp::Reverse(p[1]), at));
    let of: Vec<String> = of.into_iter().take(4).map(|(at, p)| told(format!("list {}", at + 1), p)).collect();
    format!("; they waited for {}; longest by the list's place in the task: {}", whys.join(", "), of.join(", "))
}

/// This thread is in a rewrite of a global table and holds its locks, and is
/// asked to translate or to wait for a stream: a draw there may read the very
/// table. Counted, and said once.
pub(super) fn refused(what: &str) {
    event(N::InRewrite);
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        tracing::warn!("lists written down: {what} while this thread rewrites a global table (said once, counted from here on)");
    });
}

// ---------------------------------------------------------------------------
// The words, where written and where translated.

/// Words so far and their hash.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Sum {
    words: u64,
    hash: u64,
}

impl Default for Sum {
    fn default() -> Self {
        Sum { words: 0, hash: 0xCBF2_9CE4_8422_2325 }
    }
}

impl Sum {
    pub(super) fn add(&mut self, words: &[u64]) {
        for &word in words {
            self.hash = (self.hash ^ word).wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(29);
        }
        self.words += words.len() as u64;
    }
}

/// A recording was translated to its end: what was handed over and what ran.
pub(super) fn compare(written: Sum, ran: Sum) {
    if !checked() {
        return;
    }
    count(N::Compared, 1);
    count(N::Words, ran.words);
    if written != ran {
        event(N::Differ);
        tracing::error!(?written, ?ran, "lists written down: the words translated are not those written");
    }
}

// ---------------------------------------------------------------------------
// Recordings under way, and the releases kept back for them.

/// The recordings neither ended nor let go of, by number, and the last number
/// given.
struct Open {
    last: u64,
    open: BTreeMap<u64, Weak<Recording>>,
}
static OPEN: Mutex<Open> = Mutex::new(Open { last: 0, open: BTreeMap::new() });

/// A recording begins: its number.
pub(super) fn begun() -> u64 {
    let mut open = held(&OPEN);
    open.last += 1;
    let serial = open.last;
    open.open.insert(serial, Weak::new());
    UNDER_WAY.fetch_add(1, SeqCst);
    serial
}

/// The recording of that number is at its end or let go of (told once).
pub(super) fn over(serial: u64) {
    let had = held(&OPEN).open.remove(&serial).is_some();
    debug_assert!(had, "a recording ended twice");
    if had {
        UNDER_WAY.fetch_sub(1, SeqCst);
    }
}

/// What waits for the recordings there were when the title let go of it.
enum What {
    /// The title's last reference to an object: what takes it out of the
    /// tables that find it by its address, and what frees it.
    Object { object: usize, leave: fn(This), free: fn(This) -> u32 },
    /// The entries of something let go of by a function of the title's own.
    Entries { kind: N, go: Box<dyn FnOnce() + Send> },
    /// The title's memory at `at`, `len` bytes as far as known, that it gives
    /// back by `free`, held since the title's frame `since`.
    Memory { at: u64, len: u64, since: u64, free: Box<dyn FnOnce() + Send> },
}

/// One of them: the last recording there was then, and its memory (no
/// length: nothing finds it there).
struct Back {
    after: u64,
    at: u64,
    len: u64,
    what: What,
}

/// What is kept back, and the memory of what a thread has taken from there
/// and is letting go of now, by a number.
struct Kept {
    back: Vec<Back>,
    going: Vec<(u64, u64, u64)>,
    last: u64,
}
static BACK: Mutex<Kept> = Mutex::new(Kept { back: Vec::new(), going: Vec::new(), last: 0 });
/// How many there are of both.
static BACK_COUNT: AtomicUsize = AtomicUsize::new(0);

impl Kept {
    fn told(&self) {
        BACK_COUNT.store(self.back.len() + self.going.len(), Release);
    }
}

/// Whether two ranges, each a start and a length, share a byte.
fn meet(a: (u64, u64), b: (u64, u64)) -> bool {
    a.1 != 0 && b.1 != 0 && a.0 < b.0.saturating_add(b.1) && b.0 < a.0.saturating_add(a.1)
}

thread_local! {
    /// This thread makes releases kept back.
    static GIVING: Cell<bool> = const { Cell::new(false) };
}

/// This thread frees objects kept back: no list reads them any more.
pub(super) fn giving() -> bool {
    GIVING.get()
}

/// `f` on this thread as part of what was kept back.
pub(super) fn as_giving<R>(f: impl FnOnce() -> R) -> R {
    let was = GIVING.replace(true);
    let result = f();
    GIVING.set(was);
    result
}

fn keep(at: u64, len: u64, what: What) {
    let after = held(&OPEN).last;
    let mut kept = held(&BACK);
    kept.back.push(Back { after, at, len, what });
    kept.told();
}

/// Keeps the title's last reference to resource `object`, whose memory is the
/// `len` bytes at `at`, until the recordings under way have ended; `free`
/// gives it back then. `leave` takes it out of the tables that find it by its
/// address, if the title uses the memory anew before that.
pub(in crate::list) fn keep_back(object: This, at: u64, len: u64, leave: fn(This), free: fn(This) -> u32) {
    count(N::KeptBack, 1);
    keep(at, len, What::Object { object: object as usize, leave, free });
}

/// As [`keep_back`], for the entries `go` takes out, counted as `kind`. (It
/// runs later, with no lock held: any may be held here.)
pub(in crate::list) fn keep_back_till(kind: N, at: u64, len: u64, go: impl FnOnce() + Send + 'static) {
    count(kind, 1);
    keep(at, len, What::Entries { kind, go: Box::new(go) });
}

/// The most memory held ([`hold_memory`]), and in how many pieces: past either
/// the title's memory goes back at once. (Two or three buffers are released in
/// a frame of driving. Giving back costs the square of the pieces: 0.3 ms for
/// 256 in one call, 14 for 2,048.)
const HELD_MOST: u64 = 64 << 20;
const PIECES_MOST: u64 = 256;
/// For how many of the title's frames memory is held at most when its time has
/// come but something is still found there.
const HELD_FRAMES: u64 = 3;
static HELD_BYTES: AtomicU64 = AtomicU64::new(0);
static HELD_PIECES: AtomicU64 = AtomicU64::new(0);

/// The title gives the memory at `at` back to its heap by `free`. If something
/// that was there is kept back for a list written down, so is that: the heap
/// would hand the bytes out again, and who makes something in them would have to
/// stand for the lists ([`made_anew`]). `free` runs later on a thread of the
/// title's, at the top of a list call, with no lock held. Not held: `free` back,
/// for the caller to run at once.
pub(in crate::list) fn hold_memory<F: FnOnce() + Send + 'static>(at: u64, free: F) -> Result<(), F> {
    if !HOLDS.load(Relaxed) || at == 0 || !super::releases_wait() {
        return Err(free);
    }
    let there = {
        let kept = held(&BACK);
        let back = kept.back.iter().map(|b| (b.at, b.len));
        let going = kept.going.iter().map(|g| (g.1, g.2));
        back.chain(going).filter(|&b| meet(b, (at, 1))).map(|b| b.0 + b.1 - at).max()
    };
    // (A resource a call written down holds is let go of with the call. It
    // counts with all its bytes, or the limit would not hold.)
    let len = match (there, crate::resource::bytes_at(at)) {
        (there, Some(Some(bytes))) => bytes.max(there.unwrap_or(0)),
        (Some(there), _) => there,
        (None, None) => return Err(free),
        (None, Some(None)) => {
            count(N::HeldFull, 1);
            return Err(free);
        }
    };
    if HELD_PIECES.load(Relaxed) >= PIECES_MOST || HELD_BYTES.load(Relaxed) + len > HELD_MOST {
        count(N::HeldFull, 1);
        return Err(free);
    }
    count(N::Held, 1);
    count(N::HeldBytes, len);
    MOST_BYTES.fetch_max(HELD_BYTES.fetch_add(len, Relaxed) + len, Relaxed);
    MOST_PIECES.fetch_max(HELD_PIECES.fetch_add(1, Relaxed) + 1, Relaxed);
    // (No range of its own: it is no reason to stand for a list.)
    keep(0, 0, What::Memory { at, len, since: crate::frame::current(), free: Box::new(free) });
    Ok(())
}

/// Whether something the title had at `at` is still kept back or found there.
fn something_at(at: u64, len: u64) -> bool {
    let kept = held(&BACK);
    let back = kept.back.iter().map(|b| (b.at, b.len));
    let going = kept.going.iter().map(|g| (g.1, g.2));
    let any = back.chain(going).any(|b| meet(b, (at, len)));
    drop(kept);
    any || crate::resource::object_at(at).is_some()
}

fn on_a_title_thread() -> bool {
    !(TRANSLATOR.get() || TRANSLATING.get() || REWRITING.get() || GIVING.get())
}

/// The oldest recording under way; with none, the number the next will get. (No
/// larger: one may begin, and something be kept back for it, before the caller
/// has looked at what is kept back.)
fn oldest() -> u64 {
    let open = held(&OPEN);
    open.open.first_key_value().map_or(open.last + 1, |(&serial, _)| serial)
}

/// Makes the releases kept back whose recordings have all ended: on a thread
/// of the title's, with no lock held.
pub(in crate::list) fn give_back() {
    if BACK_COUNT.load(Acquire) == 0 || !on_a_title_thread() {
        return;
    }
    let oldest = oldest();
    take_back(oldest, |back| back.after < oldest);
}

/// Lets go of `which` of what is kept back. An object that a recording from
/// `oldest` on may still name only leaves the tables of addresses.
fn take_back(oldest: u64, which: impl Fn(&Back) -> bool) {
    let gone: Vec<(u64, Back)> = {
        let mut guard = held(&BACK);
        let kept = &mut *guard;
        if !kept.back.iter().any(&which) {
            return;
        }
        let (gone, stay): (Vec<Back>, Vec<Back>) = std::mem::take(&mut kept.back).into_iter().partition(which);
        kept.back = stay;
        let mut numbered = Vec::with_capacity(gone.len());
        for back in gone {
            kept.last += 1;
            kept.going.push((kept.last, back.at, back.len));
            numbered.push((kept.last, back));
        }
        kept.told();
        numbered
    };
    for (number, Back { after, what, .. }) in gone {
        let stays = as_giving(|| match what {
            What::Object { object, leave, .. } if after >= oldest => {
                leave(object as This);
                Some(Back { after, at: 0, len: 0, what })
            }
            What::Object { object, free, .. } => {
                free(object as This);
                None
            }
            What::Entries { go, .. } => {
                go();
                None
            }
            What::Memory { at, len, since, free } => {
                // (What was there went before it, if on this thread: the older
                // stand before the later. Another may be at it still.)
                if something_at(at, len) {
                    if crate::frame::current() < since + HELD_FRAMES {
                        return Some(Back { after, at: 0, len: 0, what: What::Memory { at, len, since, free } });
                    }
                    event(N::HeldLeft);
                } else if checked() && crate::shadow::meets_registered(at as usize, 1) {
                    event(N::HeldFound);
                }
                HELD_BYTES.fetch_sub(len, Relaxed);
                HELD_PIECES.fetch_sub(1, Relaxed);
                count(N::HeldBack, 1);
                free();
                None
            }
        });
        let mut kept = held(&BACK);
        kept.going.retain(|g| g.0 != number);
        kept.back.extend(stays);
        kept.told();
    }
}

/// How long the title's thread stands at most before it makes something in
/// memory that an unfinished list may still name (it may hold a lock of the
/// title's): until nothing at all was translated for [`STILL`], or for
/// [`ANEW_MOST`] if it goes on. A list of the lighting takes some milliseconds;
/// what stands still that long waits for this thread, by a way not known (the
/// one that is known is cut much earlier, [`stand_for`]).
const ANEW_MOST: std::time::Duration = std::time::Duration::from_millis(500);
const STILL: std::time::Duration = std::time::Duration::from_millis(100);
/// How long a draw being translated stands for a table while a thread waits in
/// [`made_anew`].
const STANDS_MOST: std::time::Duration = std::time::Duration::from_millis(20);

/// Parts of streams translated so far, by any thread.
pub(super) static STEPS: AtomicU64 = AtomicU64::new(0);
/// Threads that wait in [`bring_up`].
static ANEW_WAITS: AtomicUsize = AtomicUsize::new(0);

/// How long a wait goes on that must end.
pub(super) struct Patience {
    began: Instant,
    /// [`STEPS`] when it last moved, and when that was seen.
    moved: Cell<(u64, Instant)>,
}

impl Patience {
    fn new() -> Self {
        let now = Instant::now();
        Patience { began: now, moved: Cell::new((STEPS.load(Relaxed), now)) }
    }

    /// Whether it is over.
    pub(super) fn over(&self) -> bool {
        let (now, steps) = (Instant::now(), STEPS.load(Relaxed));
        if steps != self.moved.get().0 {
            self.moved.set((steps, now));
        }
        now - self.moved.get().1 > STILL || now - self.began > ANEW_MOST
    }
}

/// The title is about to make something of `len` bytes at `at` (worked out
/// only if anything is kept back). What was kept back there leaves first, and
/// before that all that the lists of its time say so far is translated, so that
/// each call finds what it named ([`bring_up`]).
pub(in crate::list) fn made_anew(at: u64, len: impl FnOnce() -> u64) {
    if BACK_COUNT.load(Acquire) == 0 || at == 0 {
        return;
    }
    let new = (at, len().max(1));
    let (last, buffer) = {
        let kept = held(&BACK);
        if kept.back.iter().any(|b| matches!(b.what, What::Memory { at, len, .. } if meet((at, len), new))) {
            // The heap handed out what it was not given back, or the title
            // makes something in memory it has let go of.
            event(N::HeldAnew);
        }
        let last = kept.back.iter().filter(|b| meet((b.at, b.len), new)).map(|b| b.after).max();
        if last.is_none() && !kept.going.iter().any(|g| meet((g.1, g.2), new)) {
            return;
        }
        let buffer = |b: &Back| matches!(b.what, What::Entries { kind: N::Buffers, .. });
        (last, kept.back.iter().any(|b| meet((b.at, b.len), new) && buffer(b)))
    };
    if TRANSLATOR.get() || TRANSLATING.get() || GIVING.get() {
        // In the midst of a call written down, or of giving back: the lists
        // cannot be brought up from here. (No way to come here is known.)
        event(N::AnewInside);
        return;
    }
    let patience = Patience::new();
    if let Some(last) = last
        && oldest() <= last
    {
        count(N::Anew, 1);
        if buffer {
            count(N::AnewBuffer, 1);
        }
        if REWRITING.get() {
            count(N::AnewInRewrite, 1);
        }
        if !bring_up(last, &patience) {
            event(N::AnewLate);
        }
    }
    // (Before the ones there leave: lists that have ended hold them no more.
    // Inside a rewrite nothing is freed, it only leaves the tables.)
    super::let_go();
    take_back(if REWRITING.get() { 0 } else { oldest() }, |back| meet((back.at, back.len), new));
    // What another thread took from there before: until it is gone.
    while held(&BACK).going.iter().any(|g| meet((g.1, g.2), new)) {
        if patience.over() {
            event(N::AnewLate);
            break;
        }
        std::thread::yield_now();
    }
    let stood = patience.began.elapsed().as_nanos() as u64;
    count(N::AnewNs, stood);
    MOST_ANEW.fetch_max(stood, Relaxed);
}

/// Translates all that the recordings up to number `last` say so far, here if
/// nobody has them. False if `patience` was over before.
fn bring_up(last: u64, patience: &Patience) -> bool {
    struct Waits;
    impl Drop for Waits {
        fn drop(&mut self) {
            ANEW_WAITS.fetch_sub(1, SeqCst);
        }
    }
    ANEW_WAITS.fetch_add(1, SeqCst);
    let _waits = Waits;
    let there: Vec<Arc<Recording>> = held(&OPEN).open.range(..=last).filter_map(|(_, r)| r.upgrade()).collect();
    // First what they say now: a list still written goes on meanwhile.
    for recording in &there {
        if recording.hand_over() {
            count(N::HandedOn, 1);
        }
    }
    there.iter().all(|recording| bring_on(recording, Some(patience)) && recording.wait_till(false, Some(patience)))
}

// ---------------------------------------------------------------------------
// The persistent tables: when they were written, and standing for one that is
// rewritten.

/// Writes into persistent tables so far, and for each table the last one's
/// number.
static WRITES_SO_FAR: AtomicU64 = AtomicU64::new(0);
static WRITTEN: [AtomicU64; TABLES] = [const { AtomicU64::new(0) }; TABLES];

/// How many writes into persistent tables there were.
#[inline]
pub(super) fn table_writes() -> u64 {
    WRITES_SO_FAR.load(Acquire)
}

/// Persistent table `i` was written; `outside`: not in a rewrite.
pub(in crate::list) fn table_written(i: u32, outside: bool) {
    let n = WRITES_SO_FAR.fetch_add(1, AcqRel) + 1;
    WRITTEN[i as usize % TABLES].fetch_max(n, AcqRel);
    if outside {
        event(N::TableOutside);
    }
}

/// A draw being translated reads persistent table `i`, and was recorded when
/// there had been `as_of` writes: counted if the table was written since. (The
/// console's card reads a table when the list runs, so the title may not write
/// one that a list not yet run reads: expected to be harmless, but it is what
/// the plain way does not do.)
#[inline]
pub(super) fn read_at(i: u32, as_of: u64) {
    if WRITTEN[i as usize % TABLES].load(Acquire) > as_of {
        // (Many in a frame: its clock is read at the frame's first.)
        if LATEST[N::TableSince as usize].1.load(Relaxed) == crate::frame::current() {
            count(N::TableSince, 1);
        } else {
            event(N::TableSince);
        }
    }
}

/// Draws being translated that stand for a table now.
static STANDING: AtomicUsize = AtomicUsize::new(0);

/// This thread, in a rewrite of a global table, waits for lists to be
/// translated: if a draw stands for a table, it lets go of the locks it holds.
/// The draw may then meet a table half written, but nothing stands still.
pub(super) fn let_draws_by() {
    if REWRITING.get() && LOCKED.get() != 0 && STANDING.load(SeqCst) != 0 {
        HELD.with_borrow_mut(Vec::clear);
        LOCKED.set(0);
        event(N::Opened);
    }
}

/// The lock of table `i` that is being rewritten, for a draw being translated.
/// One that stands longer than 100 ms is counted and the first said: if the
/// rewrite waits for something that waits for this draw, the log ends with
/// that line. `None` (counted) if a thread that makes something anew waits
/// meanwhile: the rewrite may wait for a lock that thread holds.
#[cold]
pub(super) fn stand_for(i: u32, lock: &'static std::sync::RwLock<()>) -> Option<std::sync::RwLockReadGuard<'static, ()>> {
    use std::sync::TryLockError::{Poisoned, WouldBlock};
    struct Stands;
    impl Drop for Stands {
        fn drop(&mut self) {
            STANDING.fetch_sub(1, SeqCst);
        }
    }
    STANDING.fetch_add(1, SeqCst);
    let _stands = Stands;
    let from = Instant::now();
    let mut said = false;
    loop {
        match lock.try_read() {
            Ok(guard) => return Some(guard),
            Err(Poisoned(e)) => return Some(e.into_inner()),
            Err(WouldBlock) => {}
        }
        if LOCKED.get() >> (i as usize % TABLES) & 1 != 0 {
            // This very thread rewrites it.
            let_draws_by();
            continue;
        }
        let stood = from.elapsed();
        if stood >= STANDS_MOST && ANEW_WAITS.load(SeqCst) != 0 {
            event(N::Unlocked);
            return None;
        }
        if stood.as_millis() >= 100 && !said {
            said = true;
            count(N::Stood, 1);
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| {
                tracing::warn!(
                    "lists written down: a draw being translated has stood 100 ms for a global table that is being rewritten \
                     (said once, counted from here on)"
                );
            });
        }
        if stood.as_millis() < 2 {
            std::thread::yield_now();
        } else {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
}

/// This thread is about to wait for its task's turn to be sent. Inside a
/// rewrite it holds a table's locks, and a draw of the lighting's that reads
/// the table would wait for it, and the turn for that draw: counted, and the
/// first said before the wait.
pub(in crate::list) fn waits_for_its_turn() {
    if !REWRITING.get() {
        return;
    }
    count(N::TurnInRewrite, 1);
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        tracing::warn!(
            "lists written down: a recording thread waits for its task's turn while it rewrites a global table (said once, \
             counted from here on); if the log ends here, the lighting waits for that table"
        );
    });
}

// ---------------------------------------------------------------------------
// What the log says.

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum N {
    /// Runs of the task whose lists are all translated; the title's part of
    /// them and when the last list was done, ns.
    Tasks,
    Title,
    Done,
    /// Recordings written down.
    Lists,
    /// Submissions that found one not at its end, and how long they stood or
    /// translated, ns.
    Waits,
    Waited,
    OutOfTurn,
    InRewrite,
    Later,
    /// Releases kept back: resources, streamed textures' handles, buffers,
    /// pieces.
    KeptBack,
    Handles,
    Buffers,
    Pieces,
    /// Releases of streamed textures by their address, made at once.
    ByAddress,
    /// Things made in memory of something kept back for an unfinished list,
    /// how long the title's threads stood for that, ns, and those where not
    /// all was translated before.
    Anew,
    AnewNs,
    AnewLate,
    /// Those made inside a rewrite of a global table; made where the lists
    /// cannot be brought up; and streams another thread was made to hand over.
    AnewInRewrite,
    AnewInside,
    HandedOn,
    /// Lists left open by an earlier run of the task.
    Struck,
    /// Draws that stood long for a table, or went without its lock, and
    /// waits for a turn inside a rewrite.
    Stood,
    Unlocked,
    TurnInRewrite,
    /// A rewrite's locks let go of for a draw this thread waits for.
    Opened,
    /// Draws that read a persistent table written since they were recorded, and
    /// writes of one outside a rewrite.
    TableSince,
    TableOutside,
    /// The heap's index-picked buffers made ready for a list of an earlier
    /// frame, without taking the new frame's turn.
    HeapLate,
    /// Copies whose source was taken at the call.
    Sources,
    /// Calls that made the title's thread wait for its own stream.
    Outside,
    /// Lists the title made (not reset) in the task: open from the making and
    /// recorded at once until their first reset.
    Made,
    /// Lists a submission found not begun behind one not at its end; those that
    /// went on in its host list; and those that found it closed.
    Joinable,
    Joined,
    JoinLate,
    /// Of [`N::Anew`], those where a buffer was.
    AnewBuffer,
    /// Pieces of the title's memory held, their bytes, and those given back;
    /// not held because too much was or its size is not known; given back though something was still
    /// kept back there after some frames; given back though a buffer was found
    /// there (`check` only); and something made in memory while it was held.
    Held,
    HeldBytes,
    HeldBack,
    HeldFull,
    HeldLeft,
    HeldFound,
    HeldAnew,
    /// With two helpers: notes of memory written, those put by for a list
    /// before, and those given out (or looks at ray materials made) after one of
    /// a later list; waits for the
    /// lists before, ns, and those given up.
    Notes,
    NotesPutBy,
    NoteLate,
    Ordered,
    OrderedNs,
    OrderEarly,
    /// Draws that looked where their mesh's opacity comes from; those whose
    /// finding was put by for a list before; addresses two lists told a source
    /// for within the frame, the same and different ones; and the different ones
    /// that would have been told the wrong way round.
    Sought,
    SourceAhead,
    SourceSame,
    SourceOther,
    SourceSwapped,
    /// Ray materials' looks put by for a list before; of their records, with
    /// `check`, those read again when it was made, and those that had changed;
    /// and lists of which something noted was not given out, or in another order
    /// (`check` only).
    Looks,
    Records,
    RecordsSince,
    NotesDiffer,
    Compared,
    Words,
    Differ,
}
const COUNTS: usize = N::Differ as usize + 1;
static SAID: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];
static MOST_DONE: AtomicU64 = AtomicU64::new(0);
static MOST_WAITED: AtomicU64 = AtomicU64::new(0);
static MOST_ANEW: AtomicU64 = AtomicU64::new(0);
static MOST_PIECES: AtomicU64 = AtomicU64::new(0);
static MOST_BYTES: AtomicU64 = AtomicU64::new(0);
static MOST_ORDERED: AtomicU64 = AtomicU64::new(0);
/// Of each count that is an [`event`]: when the latest was (milliseconds since
/// 1970) and in which of the title's frames.
static LATEST: [(AtomicU64, AtomicU64); COUNTS] = [const { (AtomicU64::new(0), AtomicU64::new(0)) }; COUNTS];

#[inline]
pub(in crate::list) fn count(what: N, n: u64) {
    SAID[what as usize].fetch_add(n, Relaxed);
}

/// Counts one of `what`, with its time and frame.
pub(in crate::list) fn event(what: N) {
    count(what, 1);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    let (at, frame) = &LATEST[what as usize];
    at.store(now, Relaxed);
    frame.store(crate::frame::current(), Relaxed);
}

/// What a call may have found other than at its time, by the counts of
/// `counts`, and the latest of each (`latest`: milliseconds since 1970, frame).
fn others(counts: &[u64; COUNTS], latest: &[(u64, u64); COUNTS]) -> String {
    const KINDS: [(N, &str); 17] = [
        (N::AnewLate, "memory used anew before all was translated"),
        (N::AnewInside, "memory used anew in the midst of a translation"),
        (N::ByAddress, "streamed textures gone by address"),
        (N::TableSince, "draws that read a table written since"),
        (N::TableOutside, "tables written outside a rewrite"),
        (N::Opened, "a rewrite's locks let go of for a draw"),
        (N::Unlocked, "draws without a table's lock"),
        (N::InRewrite, "calls or submissions in a rewrite"),
        (N::OutOfTurn, "lists out of turn"),
        (N::Struck, "lists left open"),
        (N::HeldLeft, "memory given back with something kept back there"),
        (N::HeldFound, "memory given back with a buffer found there"),
        (N::HeldAnew, "something made in memory held"),
        (N::NoteLate, "notes or looks out of order"),
        (N::NotesDiffer, "lists whose notes went out otherwise than taken"),
        (N::OrderEarly, "lists before not waited for"),
        (N::Differ, "lists that differ"),
    ];
    let found: Vec<String> = KINDS
        .iter()
        .filter(|(n, _)| counts[*n as usize] != 0)
        .map(|&(n, what)| {
            let (at, frame) = latest[n as usize];
            let (s, ms) = (at / 1000, at % 1000);
            format!(
                "{what} {} (latest {:02}:{:02}:{:02}.{ms:03} UTC, frame {frame})",
                counts[n as usize],
                s / 3600 % 24,
                s / 60 % 60,
                s % 60
            )
        })
        .collect();
    if found.is_empty() { "nothing".to_owned() } else { found.join(", ") }
}

/// A submission stood `ns` for lists of the lighting.
pub(super) fn waited(ns: u64) {
    count(N::Waits, 1);
    count(N::Waited, ns);
    MOST_WAITED.fetch_max(ns, Relaxed);
}

/// The line of what was counted since the last, at a frame presented `now`.
pub(super) fn frame(now: Instant) {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    {
        let mut last = held(&LAST);
        if last.is_some_and(|last| now.saturating_duration_since(last).as_secs() < 5) {
            return;
        }
        *last = Some(now);
    }
    let counts = SAID.each_ref().map(|n| n.swap(0, Relaxed));
    let latest = LATEST.each_ref().map(|(at, frame)| (at.load(Relaxed), frame.load(Relaxed)));
    let most = [&MOST_DONE, &MOST_WAITED, &MOST_ANEW, &MOST_PIECES, &MOST_BYTES, &MOST_ORDERED].map(|n| n.swap(0, Relaxed));
    let taken = |of: &[AtomicU64; 2]| of.each_ref().map(|n| n.swap(0, Relaxed));
    let waits = waits_told(BY_WHY.each_ref().map(taken), BY_PLACE.each_ref().map(taken));
    if let Some(line) = line(&counts, &latest, most, crate::tablefill::outside(), &waits) {
        tracing::info!("{line}");
    }
}

/// `outside`: writes of persistent tables outside a rewrite since the last
/// line, and the tables met, a bit each. `waits`: [`waits_told`].
fn line(
    counts: &[u64; COUNTS],
    latest: &[(u64, u64); COUNTS],
    most: [u64; 6],
    outside: (u64, u128),
    waits: &str,
) -> Option<String> {
    let of = |n: N| counts[n as usize];
    if of(N::Lists) == 0 && of(N::Tasks) == 0 {
        return None;
    }
    let ms = |ns: u64| ns as f64 / 1e6;
    let tasks = of(N::Tasks);
    let each = |n: N| of(n) as f64 / tasks.max(1) as f64;
    let check = if of(N::Compared) == 0 {
        String::new()
    } else {
        format!(
            "; check: {} lists and {} words translated, {} lists differ from what was written",
            of(N::Compared),
            of(N::Words),
            of(N::Differ)
        )
    };
    let joined = if of(N::Joinable) == 0 {
        String::new()
    } else {
        format!(
            "; lists not begun at their submission behind one not at its end {} ({:.1} a task), {} went on in its host list, {} \
             found it closed",
            of(N::Joinable),
            each(N::Joinable),
            of(N::Joined),
            of(N::JoinLate)
        )
    };
    let mib = |n: u64| n as f64 / f64::from(1 << 20);
    let memory = if of(N::Held) + of(N::HeldFull) + of(N::HeldBack) == 0 {
        String::new()
    } else {
        format!(
            "; memory the title gave back held {} times ({:.1} MiB; at most {} pieces, {:.1} MiB at once), let go of since {}, not \
             held for the limit or an unknown size {}",
            of(N::Held),
            mib(of(N::HeldBytes)),
            most[3],
            mib(most[4]),
            of(N::HeldBack),
            of(N::HeldFull),
        )
    };
    let again = if of(N::Records) == 0 {
        String::new()
    } else {
        format!(" (check: {} of their {} records changed until it was made)", of(N::RecordsSince), of(N::Records))
    };
    let two = if of(N::Notes) + of(N::Ordered) + of(N::Sought) + of(N::Looks) == 0 {
        String::new()
    } else {
        format!(
            "; two helpers: {} waits for the lists before ({:.1} ms a task, {:.1} at most), {} given up, {} notes of memory written, \
             {} put by for a list before, {} opacity sources taken ahead of one{waits}; {} draws looked for a source; \
             addresses two lists told one for, the same {}, another {}, of which {} would have been told the wrong way round; looks at \
             ray materials put by {}{again}",
            of(N::Ordered),
            each(N::OrderedNs) / 1e6,
            ms(most[5]),
            of(N::OrderEarly),
            of(N::Notes),
            of(N::NotesPutBy),
            of(N::SourceAhead),
            of(N::Sought),
            of(N::SourceSame),
            of(N::SourceOther),
            of(N::SourceSwapped),
            of(N::Looks),
        )
    };
    let (writes, tables) = outside;
    let tables: Vec<String> = (0..128).filter(|i| tables >> i & 1 != 0).map(|i| i.to_string()).collect();
    let tables = if tables.is_empty() { String::new() } else { format!(" (tables {})", tables.join(", ")) };
    Some(format!(
        "lighting split: {tasks} tasks, {:.1} lists written down in each, the title's part {:.1} ms; the lighting's lists done at \
         {:.1} ms of the wave ({:.1} at most); {} submissions stood for them, {:.1} ms a task ({:.1} at most); out of turn {}, \
         translated in a later frame {}, waits from outside the stream {}, refused in a table rewrite {}, copies with their \
         source taken at the call {}, resources kept back {}, streamed textures {}, buffers {}, pieces {}, streamed textures gone \
         by address at once {}; memory of theirs used anew {} times, {:.1} ms stood for it, {} not all translated before; lists \
         left open by an earlier run {}; draws that stood 100 ms for a table {}, without its lock {}, turns waited for in a \
         rewrite {}; lists made in the task {}; persistent tables written outside a rewrite {writes}{tables}{check}; the longest \
         stand for memory used anew {:.1} ms, {} of them in a table rewrite, streams handed on for it {}, index-picked buffers made \
         ready for a list of an earlier frame {}; found by a call other than at its time: {}{joined}; of the memory used anew {} where a buffer was{memory}{two}",
        each(N::Lists),
        each(N::Title) / 1e6,
        each(N::Done) / 1e6,
        ms(most[0]),
        of(N::Waits),
        each(N::Waited) / 1e6,
        ms(most[1]),
        of(N::OutOfTurn),
        of(N::Later),
        of(N::Outside),
        of(N::InRewrite),
        of(N::Sources),
        of(N::KeptBack),
        of(N::Handles),
        of(N::Buffers),
        of(N::Pieces),
        of(N::ByAddress),
        of(N::Anew),
        ms(of(N::AnewNs)),
        of(N::AnewLate),
        of(N::Struck),
        of(N::Stood),
        of(N::Unlocked),
        of(N::TurnInRewrite),
        of(N::Made),
        ms(most[2]),
        of(N::AnewInRewrite),
        of(N::HandedOn),
        of(N::HeapLate),
        others(counts, latest),
        of(N::AnewBuffer),
    ))
}

#[cfg(test)]
thread_local! {
    /// Lists recorded at once on this thread have no host side: only told of.
    pub(in crate::list) static OPENED: Cell<Option<fn(This)>> = const { Cell::new(None) };
}

/// `super::super::unfinished_for_test`.
#[cfg(test)]
pub(in crate::list) struct Unfinished(u64);

#[cfg(test)]
impl Unfinished {
    pub(in crate::list) fn new() -> Self {
        ASKS.set(true);
        Unfinished(begun())
    }
}

#[cfg(test)]
impl Drop for Unfinished {
    fn drop(&mut self) {
        over(self.0);
        ASKS.set(false);
    }
}

#[cfg(test)]
mod tests;
