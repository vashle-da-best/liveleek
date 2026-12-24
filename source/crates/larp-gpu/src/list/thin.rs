//! List calls that only write down their arguments (`LARP_DEFER_LISTS=1`);
//! what they mean is worked out by threads of ours, beside the title's.
//!
//! Why: the title's render workers spend most of their time inside our
//! translation of its list calls. An xperf at a heavy spot (12/07,
//! larp-r4-720p): six recording threads about 55% busy each, 72% of their
//! time inside larp and the driver below it, 28% in the title's own code;
//! the title's submitting thread hands them a phase of work and waits for
//! all of them (66% of its time), so the frame is that loop, while the rest
//! of a 36-thread processor sits idle. On the console such a call writes a
//! few words into the list's memory and the card reads them when the list
//! runs. So it is here now: a call appends its arguments (and copies of what
//! they point at) to a stream of words; threads of ours run the stream, call
//! by call and in order, through the list methods there were before, on a
//! list of ours ([`Recording::back`]) the title never sees. They begin while
//! the title still records (every [`CHUNK`] words are handed over), many
//! lists at a time. A submission waits until its lists are translated
//! (`crate::queue` takes the lists of ours in their place).
//!
//! The design is ReVictory's thin lists (`victory_gpu::list::thin`), made
//! for larp's lists without its line of submissions: the title's submitting
//! thread waits at its submission, and translates the list itself if no
//! thread of ours has begun it.
//!
//! What may be looked at later than before, and why that is all right: all
//! that the console's card looks at when the list runs (descriptor heaps,
//! tables, constants, upload memory, indirect arguments) must stay as it is
//! until the list has run. What D3D12 reads at the call is copied at the
//! call: the arrays and structures passed, and the render target, depth and
//! clear views, whose slots may be written again right after. What the
//! title's thread told us just before the call (a table it filled,
//! `crate::tablefill::noted`; a root view's size, `crate::rootsize`) is
//! taken at the call. A rewrite of a global block's table, once a frame,
//! first waits until what was handed over before it is translated
//! ([`drain`]): the rewrite puts a null entry there for a moment.
//!
//! An object of ours whose pointer is written down is held from the call
//! until its recording ends ([`Objects`]): the title may release it as soon
//! as the call returns. A reference keeps the object, not bytes the title
//! writes anew: a copy from a staging buffer whose bytes are taken at the
//! call names the host copy that has them ([`source_at_the_call`]). The
//! resources that descriptors in a heap name are in no call: the last release
//! of any resource waits until the recordings under way at it have ended
//! ([`split::keep_back`]).
//!
//! A method not written down here still works: its function reaches the
//! list through `with_state` / `host_list`, which wait until the stream so
//! far is translated and give it the list of ours ([`for_external`]).
//!
//! `LARP_SUBRENDER_SPLIT=1` writes only the lighting's lists down
//! ([`split`]).
//!
//! `LARP_DEFER_LISTS=auto`: lists are written down, and whether threads of
//! ours or the title's own translate them is tried and chosen while the
//! title runs ([`adapt`]).
//!
//! Translating threads: the logical processors less two, at most 8 (the
//! best of 4, 8, 16 and 32 at a heavy spot; more contend inside
//! translation).

use super::*;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use crate::draw::{IndexView, VertexView};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D12::D3D12_VIEWPORT;

/// Words after which a stream is handed to the translating threads (384:
/// the best of 128, 384, 1024 and 4096 at a heavy spot).
const CHUNK: usize = 384;

fn chunk() -> usize {
    CHUNK
}

/// Translating threads with a lock of their own of each table ([`LOCKS`]);
/// more share the last.
const MOST_THREADS: usize = 32;

/// Whether some lists may be written down: all ([`all`]), or the lighting's
/// ([`split`]).
#[inline]
pub(crate) fn any() -> bool {
    split::on() || all()
}

pub(super) mod split;

/// Whether every title list's calls are only written down
/// (`LARP_DEFER_LISTS=1`, with a host device).
pub(crate) fn all() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let asked = std::env::var("LARP_DEFER_LISTS").ok().map(|v| v.trim().to_ascii_lowercase());
        let auto = asked.as_deref() == Some("auto");
        if !(auto || asked.as_deref() == Some("1")) {
            return false;
        }
        // Asked for but no host device yet: said, so a tester does not take a run without it
        // for one with it (jfm1894 on #3863; every caller today comes after the device).
        if crate::host::host().is_none() {
            tracing::warn!(asked = asked.as_deref(), "LARP_DEFER_LISTS asked for before the host device was made: off for this run");
            return false;
        }
        let _ = AUTO.set(auto);
        let n = start(threads());
        tracing::info!(threads = n, "deferred lists: list calls are written down and translated by threads of ours (LARP_DEFER_LISTS=1, or auto: as tried)");
        true
    })
}

mod adapt;

/// `LARP_DEFER_LISTS=auto` ([`adapt`]).
static AUTO: OnceLock<bool> = OnceLock::new();
/// Whether threads of ours translate what is handed over now (always with
/// `LARP_DEFER_LISTS=1`; as [`adapt`] decides with `auto`).
static DEFERRING: AtomicBool = AtomicBool::new(true);
static ADAPT: Mutex<Option<adapt::Adapt>> = Mutex::new(None);

fn deferring() -> bool {
    DEFERRING.load(Relaxed)
}

/// A frame the title presented (`crate::host`'s meter): with
/// `LARP_DEFER_LISTS=auto`, tells [`adapt`], which may switch who translates.
pub(crate) fn frame(now: std::time::Instant) {
    if split::on() {
        split::frame(now);
    }
    if !AUTO.get().copied().unwrap_or(false) {
        return;
    }
    let mut adapt = held(&ADAPT);
    let adapt = adapt.get_or_insert_with(|| {
        tracing::info!("deferred lists (auto): trying threads of ours and the title's own in turn");
        adapt::Adapt::new(now)
    });
    let verdict = adapt.frame(now, crate::draw::drawn());
    DEFERRING.store(adapt.defer(), Relaxed);
    if let Some(v) = verdict {
        tracing::info!(
            ours = v.defer,
            pairs = v.pairs,
            ours_better_in = v.wins,
            score_ours_over_titles = format_args!("{:.3}", v.ratio),
            "deferred lists (auto): {} translate for the next {} s",
            if v.defer { "threads of ours" } else { "the title's threads" },
            adapt::HOLD.as_secs(),
        );
    }
}

fn held<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Empty state-only thin command lists short-circuited without waking workers or opening a D3D12 list.
static EMPTY_SHORT_CIRCUITED: AtomicU64 = AtomicU64::new(0);

/// Returns `false` for pure state-setting ops that emit no GPU work if a list
/// closes without any draw, dispatch, copy, clear, barrier, query, or sync.
#[inline]
const fn op_has_work(op: u64) -> bool {
    !(op == Plain::TOPOLOGY as u64
        || op == Plain::STENCIL_REF as u64
        || op == Plain::DEPTH_BOUNDS as u64
        || op == Plain::QUAD_MASK as u64
        || op == Plain::COMPUTE_CONSTANT as u64
        || op == Plain::GRAPHICS_CONSTANT as u64
        || op == Plain::COMPUTE_VIEW as u64
        || op == Plain::GRAPHICS_VIEW as u64
        || op == Plain::SET_PIPELINE as u64
        || op == RESET
        || op == CLOSE
        || op == VIEWPORTS
        || op == SCISSORS
        || op == BLEND_FACTOR
        || op == HEAPS
        || op == COMPUTE_CONSTANTS
        || op == GRAPHICS_CONSTANTS
        || op == INDEX_BUFFER
        || op == VERTEX_BUFFERS
        || op == TARGETS
        || op == TABLE
        || op == ROOT_VIEW)
}

/// A method of the object at `this` that every object has: 1 `AddRef`, 2
/// `Release`.
fn reference(this: usize, method: usize) -> u32 {
    // SAFETY: a live object the title passed, or one a reference of ours
    // keeps: its first field is its function table, IUnknown's three first.
    unsafe {
        let table = (this as *const *const *const ()).read();
        let method: extern "system" fn(This) -> u32 = std::mem::transmute(table.add(method).read());
        method(this as This)
    }
}

/// References to the title's objects that written-down calls name. They are
/// given back when the recording has ended (the draw state it is made with
/// keeps its pipeline, heaps and targets past the call), or is let go of:
/// into [`LET_GO`], never on the thread this is dropped on.
#[derive(Default)]
struct Objects(Vec<usize>);

impl Objects {
    fn hold(&mut self, this: This) {
        let at = this as usize;
        // (Most name what a call just before named. Once for a chunk: the
        // layer's references to an object are no more than its chunks.)
        if !self.0.iter().rev().any(|&o| o == at) {
            // (An object of ours counts these apart: the title's own last
            // release answers 0 as always.)
            if object::is_ours(this) {
                object::hold(this);
            } else {
                reference(at, 1);
            }
            self.0.push(at);
        }
    }
}

impl Drop for Objects {
    fn drop(&mut self) {
        if !self.0.is_empty() {
            let mut all = held(&LET_GO);
            all.append(&mut self.0);
            LET_GO_COUNT.store(all.len(), Release);
        }
    }
}

/// References to give back. The last one frees: an object may run a hook of
/// the title's as it goes (its memory, `crate::xmem`) and takes the layer's
/// locks, so that is done on a thread of the title's at the top of one of its
/// own calls ([`let_go`]), not on one that translates.
static LET_GO: Mutex<Vec<usize>> = Mutex::new(Vec::new());
static LET_GO_COUNT: AtomicUsize = AtomicUsize::new(0);

/// Gives back what is in [`LET_GO`]: on a title's thread, with no lock held.
fn let_go() {
    if LET_GO_COUNT.load(Acquire) == 0 || TRANSLATOR.get() || REWRITING.get() {
        return;
    }
    let all = {
        let mut all = held(&LET_GO);
        LET_GO_COUNT.store(0, Release);
        std::mem::take(&mut *all)
    };
    for object in all {
        let this = object as This;
        let gone = if object::is_ours(this) {
            // (The title let go of it before, and one kept back has waited
            // its time.)
            object::let_go(this) && split::as_giving(|| reference(object, 2) == 0)
        } else {
            reference(object, 2) == 0
        };
        if gone {
            // The title let go of it between the call and here.
            crate::listcount::note(crate::listcount::Late::Named);
        }
    }
}

/// What is given back on a thread of the title's, at the top of a call of its
/// own: the references of ended recordings, then the releases kept back.
fn give_all_back() {
    let_go();
    split::give_back();
}

/// Recordings begun and neither ended nor let go of ([`split::begun`],
/// [`split::over`]).
static UNDER_WAY: AtomicUsize = AtomicUsize::new(0);

#[cfg(test)]
thread_local! {
    /// This test's thread asks [`unfinished`] (the lists of others run beside
    /// it, and tests of other parts of the layer are not to meet them).
    static ASKS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether this thread translates a list that was written down.
#[inline]
pub(crate) fn translating() -> bool {
    TRANSLATING.get()
}

/// Whether a list written down is not translated to its end: from its first
/// word on.
#[inline]
pub(crate) fn unfinished() -> bool {
    #[cfg(test)]
    if !ASKS.get() {
        return false;
    }
    UNDER_WAY.load(SeqCst) != 0
}

/// Whether something the title lets go of now has to wait for a list
/// ([`split::keep_back`]).
#[inline]
pub(crate) fn releases_wait() -> bool {
    unfinished() && !split::giving()
}

/// An object of ours goes: counted if a list written down is not translated
/// to its end (a table a draw there reads may name it).
#[inline]
pub(super) fn object_let_go() {
    if UNDER_WAY.load(Relaxed) != 0 && !split::giving() {
        crate::listcount::note(crate::listcount::Late::Any);
    }
}

/// The host copies that copies written down read from, taken at the call
/// ([`source_at_the_call`]). Let go of like a copy the title released: a
/// submission may still read it.
#[derive(Default)]
struct Sources(Vec<Arc<crate::shadow::Shadow>>);

impl Drop for Sources {
    fn drop(&mut self) {
        if !self.0.is_empty() {
            crate::host::retire(std::mem::take(&mut self.0));
        }
    }
}

/// A part of a stream handed over, and what its calls name.
#[derive(Default)]
struct Chunk {
    words: Vec<u64>,
    objects: Objects,
    sources: Sources,
    /// Its calls were made (or passed over): the blocks it named are taken.
    made: bool,
}

impl Drop for Chunk {
    fn drop(&mut self) {
        if !self.made {
            free_uploads(&self.words);
        }
    }
}

/// The blocks named by `UPLOAD` in a stream not translated.
fn uploads_in(words: &[u64]) -> impl Iterator<Item = *mut Upload> {
    let mut i = 0;
    std::iter::from_fn(move || {
        while i < words.len() {
            let (at, op) = (i, words[i]);
            i += 1 + (op >> 16) as usize;
            if op & 0xffff == UPLOAD {
                return words.get(at + 1).map(|&w| w as *mut Upload);
            }
        }
        None
    })
}

fn free_uploads(words: &[u64]) {
    for upload in uploads_in(words) {
        // SAFETY: made by `allocate_upload`, and the stream that names it is
        // not translated any more.
        drop(unsafe { Box::from_raw(upload) });
    }
}

/// What a recording's calls say that is not handed over yet. Written by the
/// title's thread that records the list, a call at a time; any other thread may
/// hand it over between two calls ([`split::made_anew`]: it must not wait for
/// the writer, which may be waiting for it).
#[derive(Default)]
struct Pending {
    words: Vec<u64>,
    objects: Objects,
    sources: Sources,
    /// The count of writes into persistent tables that the last call with work
    /// in `words` was told of, plus one ([`STAMP`]; 0: none yet).
    stamp: u64,
}

impl Pending {
    /// Before a call that does work: how far the persistent tables were
    /// written at it, if that is news to the stream.
    #[inline]
    fn stamp(&mut self, op: u64) {
        if op_has_work(op) {
            let now = split::table_writes() + 1;
            if self.stamp != now {
                self.stamp = now;
                self.words.extend_from_slice(&[STAMP | 1 << 16, now - 1]);
            }
        }
    }

    #[inline]
    fn write(&mut self, op: u64, args: &[u64]) {
        self.stamp(op);
        self.words.push(op | (args.len() as u64) << 16);
        self.words.extend_from_slice(args);
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        free_uploads(&self.words);
    }
}

/// What a title list keeps: the recording being written (its words not handed
/// over yet are the recording's own, [`Pending`]).
#[derive(Default)]
pub(super) struct Front {
    recording: Option<Arc<Recording>>,
    closed: bool,
    submitted: bool,
    /// True once any op with GPU work/side-effects (or external recording) was recorded.
    has_work: bool,
    /// Blocks [`allocate_upload`] handed out while nothing was recorded (the
    /// list closed): kept until the next reset, as without the deferral.
    unrecorded: Vec<Vec<u8>>,
}

impl Drop for Front {
    fn drop(&mut self) {
        self.leave();
    }
}

impl Front {
    /// Lets go of the recording there is: one never submitted is not run
    /// any further (its calls are passed over).
    fn leave(&mut self) {
        if let Some(recording) = self.recording.take() {
            // (Taken first and dropped with no lock held: helpers may keep the
            // recording for a while.)
            let unsaid = std::mem::take(&mut *held(&recording.pending));
            drop(unsaid);
            if !self.submitted {
                recording.abandoned.store(true, Release);
                recording.passed_over();
            }
        }
    }

    /// The list is recorded at once from here on.
    pub(super) fn end(&mut self) {
        self.leave();
        self.unrecorded.clear();
    }

    /// The recording that takes calls now.
    #[inline]
    fn open(&self) -> Option<&Arc<Recording>> {
        if self.closed { None } else { self.recording.as_ref() }
    }

    /// Takes a reference to an object the call about to be written down
    /// names ([`Objects`]).
    #[inline]
    fn hold(&mut self, this: This) {
        if !this.is_null()
            && let Some(recording) = self.open()
        {
            held(&recording.pending).objects.hold(this);
        }
    }

    /// Writes a call of `op` down by `write`, which has what is not handed over
    /// yet for itself: a call is never cut, and what it names goes with it.
    #[inline]
    fn put_by(&mut self, op: u64, args: &[u64], write: impl FnOnce(&mut Pending)) {
        if self.closed {
            return;
        }
        let Some(recording) = &self.recording else { return };
        if crate::listcount::on() {
            tally(op, args);
        }
        if op_has_work(op) {
            self.has_work = true;
        }
        let here = {
            let mut pending = held(&recording.pending);
            write(&mut pending);
            pending.words.len() >= chunk() && recording.hand_on(&mut pending)
        };
        if here {
            recording.clone().run_guarded();
        }
    }

    /// [`Self::put`] of a call that names `objects` (null: none).
    #[inline]
    fn put_naming<const N: usize>(&mut self, op: u64, args: &[u64], objects: [This; N]) {
        self.put_by(op, args, |pending| {
            for object in objects.into_iter().filter(|o| !o.is_null()) {
                pending.objects.hold(object);
            }
            pending.write(op, args);
        });
    }

    /// Begins a recording, with `pipeline` bound.
    pub(super) fn begin(&mut self, kind: u32, pipeline: This) {
        self.leave();
        give_all_back();
        let recording = Arc::new(Recording::new(kind, split::writes()));
        split::known(&recording);
        split::line_up(&recording);
        self.recording = Some(recording);
        self.unrecorded.clear();
        self.closed = false;
        self.submitted = false;
        self.has_work = false;
        self.put_naming(RESET, &[pipeline as u64], [pipeline]);
    }

    #[inline]
    fn put(&mut self, op: u64, args: &[u64]) {
        self.put_by(op, args, |pending| pending.write(op, args));
    }

    /// [`Self::put`] of a copy of `[src, src + len)` to `dst`, buffers' bytes,
    /// that reads the host copy `source` ([`source_at_the_call`]).
    fn put_copy(&mut self, how: super::Copied, dst: u64, src: u64, len: u64, source: Arc<crate::shadow::Shadow>) {
        if self.open().is_none() {
            return;
        }
        split::count(split::N::Sources, 1);
        self.put_by(COPY_FROM, &[], |pending| {
            let place = pending.sources.0.len() as u64;
            pending.sources.0.push(source);
            pending.write(COPY_FROM, &[dst, src, len, place | (how as u64) << 32]);
        });
    }

    /// [`Self::put`] of some words and then the bytes of some things.
    fn put_with(&mut self, op: u64, args: &[u64], blobs: &[&[u8]]) {
        self.put_by(op, args, |pending| {
            pending.stamp(op);
            let words = &mut pending.words;
            let at = words.len();
            words.push(0);
            words.extend_from_slice(args);
            for blob in blobs {
                let from = words.len();
                words.resize(from + blob.len().div_ceil(8), 0);
                // SAFETY: the words just made hold the bytes; plain data.
                unsafe { std::ptr::copy_nonoverlapping(blob.as_ptr(), words.as_mut_ptr().add(from).cast(), blob.len()) };
            }
            let len = (words.len() - at - 1) as u64;
            words[at] = op | len << 16;
        });
    }

    fn hand_over(&mut self) {
        if let Some(recording) = &self.recording {
            recording.hand_over();
        }
    }

    fn close(&mut self) {
        if self.closed {
            return;
        }
        // Short-circuit empty state-only command lists that never spilled a chunk
        // to workers: skip worker wakeup, back_list allocation, and D3D12 Reset/Close.
        if !self.has_work
            && let Some(recording) = &self.recording
        {
            // (Looked at under the lock: another thread may hand it over.)
            let unsaid = {
                let mut pending = held(&recording.pending);
                (recording.handed.load(Acquire) == 0).then(|| std::mem::take(&mut *pending))
            };
            if let Some(unsaid) = unsaid {
                drop(unsaid);
                // (For a thread that waits and holds it: nothing will come.)
                recording.abandoned.store(true, Release);
                self.recording = None;
                self.closed = true;
                EMPTY_SHORT_CIRCUITED.fetch_add(1, Relaxed);
                return;
            }
        }
        self.put(CLOSE, &[]);
        self.closed = true;
        self.hand_over();
        if let Some(part) = self.recording.as_ref().and_then(|r| r.part.as_ref()) {
            part.closed.store(true, Release);
        }
    }

    /// The words not handed over yet, and how many sources they name.
    #[cfg(test)]
    fn unsaid(&self) -> (Vec<u64>, usize) {
        self.recording.as_ref().map_or((Vec::new(), 0), |r| {
            let pending = held(&r.pending);
            (pending.words.clone(), pending.sources.0.len())
        })
    }
}

/// Streams' memory to use again.
static WORDS: Mutex<Pool> = Mutex::new(Pool::new());

/// The most bytes of streams [`WORDS`] keeps: a stream is usually made with
/// `chunk() + 256` words (5 KiB), so 1,024 of them are 5 MiB. Without a
/// ceiling in bytes, 1,024 streams grown to `16 * CHUNK` words would be kept
/// for good (48 MiB).
const POOL_BYTES: usize = 8 << 20;

/// Streams kept to use again, at most 1,024 and [`POOL_BYTES`].
struct Pool {
    streams: Vec<Vec<u64>>,
    bytes: usize,
}

impl Pool {
    const fn new() -> Self {
        Pool { streams: Vec::new(), bytes: 0 }
    }

    fn take(&mut self) -> Option<Vec<u64>> {
        let s = self.streams.pop()?;
        self.bytes -= s.capacity() * 8;
        Some(s)
    }

    /// Keeps `s` if it fits; else it is freed.
    fn keep(&mut self, mut s: Vec<u64>) {
        let bytes = s.capacity() * 8;
        if self.streams.len() < 1024 && s.capacity() <= 16 * CHUNK && self.bytes + bytes <= POOL_BYTES {
            s.clear();
            self.bytes += bytes;
            self.streams.push(s);
        }
    }
}

fn give_back(chunks: Vec<Chunk>) {
    if chunks.is_empty() {
        return;
    }
    // (Not made: their blocks are freed first, and nothing names them then.)
    let streams: Vec<Vec<u64>> = chunks
        .into_iter()
        .map(|mut c| {
            if !std::mem::replace(&mut c.made, true) {
                free_uploads(&c.words);
            }
            std::mem::take(&mut c.words)
        })
        .collect();
    let mut words = held(&WORDS);
    for s in streams {
        words.keep(s);
    }
}

/// Recordings with words to translate, waiting for a thread.
static READY: Mutex<VecDeque<Arc<Recording>>> = Mutex::new(VecDeque::new());
static WORK: Condvar = Condvar::new();


/// Lists of ours no recording uses.
static BACKS: Mutex<Vec<usize>> = Mutex::new(Vec::new());

/// A list of ours in use, by one recording or by those joined in it
/// ([`split::join`]): the last to go lets go of it.
struct Owned(usize);

impl Drop for Owned {
    fn drop(&mut self) {
        const BACKS_MOST: usize = 256;
        let keep = {
            let mut backs = held(&BACKS);
            (backs.len() < BACKS_MOST).then(|| backs.push(self.0)).is_some()
        };
        if !keep {
            // SAFETY: `back_list` made it with `Box::into_raw`; nobody uses it.
            unsafe { drop(Box::from_raw(self.0 as *mut List)) };
        }
    }
}

/// What a recording's `CLOSE` does with its list of ours.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
enum Seam {
    /// It closes it, as things stand.
    #[default]
    Closes,
    /// It leaves it open: the next recording goes on in it.
    Asked,
    /// It did.
    Left,
    /// It closed it, or will, whatever is asked from here on.
    Closed,
}

/// A title list's calls, handed over in chunks, and the list of ours they
/// are made on.
pub(crate) struct Recording {
    kind: u32,
    /// Its number among all begun.
    serial: u64,
    /// Of the lighting's lists ([`split`]): its place in their line.
    part: Option<split::Part>,
    /// The title's render phase it was opened in, for the card's rows
    /// (`crate::cardzones::title_records`, a word of the thread's).
    scope: Option<&'static str>,
    inner: Mutex<Inner>,
    /// Translated to its end.
    done: AtomicBool,
    /// Told when chunks are translated and when it is done.
    moved: Condvar,
    abandoned: AtomicBool,
    /// Chunks handed over, and translated.
    handed: AtomicU64,
    translated: AtomicU64,
    /// Cached `inner.back` pointer for lock-free [`Self::back`] lookups.
    back_ptr: AtomicUsize,
    /// Threads currently waiting on [`Self::moved`], avoiding `notify_all()`
    /// overhead on uncontended background translation chunks.
    waiters: AtomicUsize,
    /// Its end was told ([`split::over`]).
    told: AtomicBool,
    /// What its writer has not handed over yet. (Taken before [`Self::inner`],
    /// never the other way round.)
    pending: Mutex<Pending>,
    /// The title's frame it was opened in.
    frame: u64,
}

#[derive(Default)]
struct Inner {
    chunks: VecDeque<Chunk>,
    /// Streams translated (commands may name places in them until the end),
    /// and the objects they name.
    kept: Vec<Chunk>,
    /// It is among [`READY`] or being translated.
    scheduled: bool,
    /// The list of ours (0: none yet).
    back: usize,
    /// That list was closed by the stream.
    closed: bool,
    /// Whose `back` is, and whether it was the recording's before it.
    owner: Option<Arc<Owned>>,
    joined: bool,
    /// The recording whose list of ours this one is to go on in, until it is
    /// begun; and what this one's end leaves ([`split::join`]).
    before: Option<Arc<Recording>>,
    seam: Seam,
    /// It is not its turn to be translated ([`split`]).
    waits: bool,
    /// What was handed over and what was translated ([`split::checked`]).
    written: split::Sum,
    ran: split::Sum,
}

impl Recording {
    /// `lighting`: one of the lighting's, which are translated in the order
    /// begun ([`split::line_up`]).
    fn new(kind: u32, lighting: bool) -> Self {
        let serial = split::begun();
        let scope = crate::cardzones::title_records(None);
        crate::cardzones::title_records(scope);
        Recording {
            kind,
            serial,
            part: lighting.then(|| split::part(serial)),
            scope,
            inner: Mutex::default(),
            done: AtomicBool::new(false),
            moved: Condvar::new(),
            abandoned: AtomicBool::new(false),
            handed: AtomicU64::new(0),
            translated: AtomicU64::new(0),
            back_ptr: AtomicUsize::new(0),
            waiters: AtomicUsize::new(0),
            told: AtomicBool::new(false),
            pending: Mutex::default(),
            frame: crate::frame::current(),
        }
    }

    /// Hands over what is written so far, on any thread; whether there was
    /// anything.
    fn hand_over(self: &Arc<Self>) -> bool {
        let (any, here) = {
            let mut pending = held(&self.pending);
            (!pending.words.is_empty(), self.hand_on(&mut pending))
        };
        if here {
            self.clone().run_guarded();
        }
        any
    }

    /// [`Self::hand_over`] of `pending`, this recording's own, locked by the
    /// caller until it is in its place behind the chunks before it. True: the
    /// caller is to translate it here, with the lock let go.
    fn hand_on(self: &Arc<Self>, pending: &mut Pending) -> bool {
        if pending.words.is_empty() {
            return false;
        }
        let fresh = held(&WORDS).take().unwrap_or_else(|| Vec::with_capacity(chunk() + 256));
        let chunk = Chunk {
            words: std::mem::replace(&mut pending.words, fresh),
            objects: std::mem::take(&mut pending.objects),
            sources: std::mem::take(&mut pending.sources),
            made: false,
        };
        pending.stamp = 0;
        self.handed.fetch_add(1, Release);
        let schedule = {
            let mut inner = held(&self.inner);
            if split::checked() {
                inner.written.add(&chunk.words);
            }
            inner.chunks.push_back(chunk);
            !inner.waits && !std::mem::replace(&mut inner.scheduled, true)
        };
        if !schedule {
            // A thread (of ours, or the title's) is on it and takes this
            // chunk too, in order; or it is not its turn yet ([`split`]),
            // and is scheduled when it is.
            return false;
        }
        // Not deferring: translated by the caller, at once, as without the
        // deferral ([`adapt`]). Not while this thread rewrites a global table:
        // the translation would wait for the rewrite it is inside.
        if !deferring() && !REWRITING.get() {
            return true;
        }
        held(&READY).push_back(self.clone());
        WORK.notify_one();
        false
    }

    /// It is at its end, let go of, or not waited for any more: told once.
    fn over(&self) {
        if !self.told.swap(true, AcqRel) {
            split::over(self.serial);
        }
    }

    /// The title let go of it unsubmitted: a thread in the midst of its calls
    /// passes over the rest, and is waited for (what those calls read the
    /// title may free next). For 20 ms at most, and not inside a rewrite,
    /// whose table that thread may stand for.
    fn passed_over(self: &Arc<Self>) {
        if self.caught_up() || REWRITING.get() || TRANSLATING.get() {
            return;
        }
        let until = std::time::Instant::now() + std::time::Duration::from_millis(20);
        while std::time::Instant::now() < until {
            if held(&READY).iter().any(|r| Arc::ptr_eq(r, self)) {
                return;
            }
            let inner = held(&self.inner);
            if !inner.scheduled || self.caught_up() {
                return;
            }
            self.stand(inner, std::time::Duration::from_millis(1));
        }
    }

    fn done(&self) -> bool {
        self.done.load(Acquire)
    }

    /// The list of ours it went to (null: none yet).
    fn back(&self) -> This {
        let p = self.back_ptr.load(Acquire);
        if p != 0 {
            return p as This;
        }
        held(&self.inner).back as This
    }

    /// Takes it out of [`READY`] if no thread has taken it yet: the caller
    /// translates it ([`Self::run`]).
    fn claim(self: &Arc<Self>) -> bool {
        let mut ready = held(&READY);
        match ready.iter().position(|r| Arc::ptr_eq(r, self)) {
            Some(i) => {
                ready.remove(i);
                true
            }
            None => false,
        }
    }

    /// Waits until the chunks handed over so far are translated (and with
    /// `whole`, until it is done); translates it here if no thread of ours
    /// has taken it.
    fn wait(self: &Arc<Self>, whole: bool) {
        self.wait_till(whole, None);
    }

    /// [`Self::wait`], but not past `patience`: whether it was done by then.
    /// (With one the caller may be in a rewrite of a global table: it lets go
    /// of the table's locks if a draw stands for one, [`split::let_draws_by`].)
    fn wait_till(self: &Arc<Self>, whole: bool, patience: Option<&split::Patience>) -> bool {
        let target = self.handed.load(Acquire);
        loop {
            let finished = if whole { self.done() } else { self.translated.load(Acquire) >= target };
            if finished {
                return true;
            }
            if let Some(patience) = patience {
                if patience.over() {
                    return false;
                }
                split::let_draws_by();
            }
            if self.claim() {
                self.run_guarded();
                continue;
            }
            let inner = held(&self.inner);
            let finished = if whole { self.done() } else { self.translated.load(Acquire) >= target };
            if finished {
                return true;
            }
            self.stand(inner, std::time::Duration::from_millis(2));
        }
    }

    /// Waits, for `most` at the longest, until [`Self::run`] tells that it is
    /// further. The caller looked under `inner` that there is something to
    /// wait for.
    fn stand(&self, inner: std::sync::MutexGuard<'_, Inner>, most: std::time::Duration) {
        // Increment `waiters` under `self.inner` so `run()` holding `self.inner`
        // sees a non-zero count before deciding whether to call `notify_all()`.
        self.waiters.fetch_add(1, AcqRel);
        // (Timed: a chunk handed after the check is told too, but a
        // claim of ours races the thread that takes it.)
        let _ = self.moved.wait_timeout(inner, most);
        self.waiters.fetch_sub(1, Release);
    }

    /// Whether everything handed over is translated.
    fn caught_up(&self) -> bool {
        self.translated.load(Acquire) >= self.handed.load(Acquire)
    }

    /// Before its first call: if it was to go on in the list of ours of the
    /// recording before it, and that one left it open, it has that list.
    fn goes_on(&self) {
        let Some(before) = held(&self.inner).before.take() else { return };
        let owner = {
            let mut inner = held(&before.inner);
            if inner.seam == Seam::Left {
                inner.owner.clone()
            } else {
                inner.seam = Seam::Closed;
                None
            }
        };
        let Some(owner) = owner else {
            split::count(split::N::JoinLate, 1);
            return;
        };
        split::count(split::N::Joined, 1);
        let mut inner = held(&self.inner);
        inner.back = owner.0;
        inner.owner = Some(owner);
        inner.joined = true;
        self.back_ptr.store(inner.back, Release);
    }

    /// At its `CLOSE`: whether its list of ours stays open for the next one.
    fn leaves_open(&self) -> bool {
        let mut inner = held(&self.inner);
        inner.seam = if inner.seam == Seam::Asked { Seam::Left } else { Seam::Closed };
        inner.seam == Seam::Left
    }

    fn run_guarded(self: &Arc<Self>) {
        /// What the thread's words were (put back however it ends).
        struct Was(bool, Option<&'static str>, u64, (u64, bool));
        impl Drop for Was {
            fn drop(&mut self) {
                split::goes_back(self.3);
                CALLS_OF.set(self.2);
                TRANSLATING.set(self.0);
                crate::cardzones::title_records(self.1);
            }
        }
        let _was = Was(
            TRANSLATING.replace(true),
            crate::cardzones::title_records(self.scope),
            CALLS_OF.replace(self.frame + 1),
            split::goes_to(self.part.as_ref()),
        );
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.run())).is_err() {
            crate::host::fail(format_args!("a thread that translates lists panicked"));
        }
    }

    /// Translates what there is. Combines recording the previous chunk's
    /// completion with popping the next chunk under a single `self.inner` lock.
    fn run(self: &Arc<Self>) {
        let mut prev: Option<(Chunk, bool)> = None;
        let mut back: This = std::ptr::null();
        if self.part.is_some() && self.back_ptr.load(Relaxed) == 0 {
            self.goes_on();
        }
        loop {
            let (chunk, wake_done) = {
                let mut inner = held(&self.inner);
                if let Some((done_chunk, closed)) = prev.take() {
                    inner.kept.push(done_chunk);
                    self.translated.fetch_add(1, Release);
                    split::STEPS.fetch_add(1, Relaxed);
                    let wake = self.waiters.load(Acquire) != 0;
                    if closed {
                        inner.closed = true;
                        let mut kept = std::mem::take(&mut inner.kept);
                        // Before it is done: the submission that waits gives
                        // them back ([`submitted`]).
                        for chunk in &mut kept {
                            chunk.objects = Objects::default();
                        }
                        let ended = !self.done.load(Acquire);
                        if ended {
                            // (Before it is done: who waits for that finds
                            // nothing of it under way.)
                            self.over();
                            split::compare(inner.written, inner.ran);
                            self.done.store(true, Release);
                        }
                        let next_chunk = inner.chunks.pop_front();
                        if next_chunk.is_none() {
                            inner.scheduled = false;
                        }
                        drop(inner);
                        if ended && let Some(part) = &self.part {
                            split::ended(part);
                        }
                        give_back(kept);
                        if wake {
                            self.moved.notify_all();
                        }
                        let Some(next_chunk) = next_chunk else {
                            return;
                        };
                        (next_chunk, false)
                    } else {
                        let next_chunk = inner.chunks.pop_front();
                        if next_chunk.is_none() {
                            inner.scheduled = false;
                            drop(inner);
                            if wake {
                                self.moved.notify_all();
                            }
                            return;
                        }
                        (next_chunk.unwrap(), wake)
                    }
                } else {
                    let Some(chunk) = inner.chunks.pop_front() else {
                        inner.scheduled = false;
                        let wake = self.waiters.load(Acquire) != 0;
                        drop(inner);
                        if wake {
                            self.moved.notify_all();
                        }
                        return;
                    };
                    if inner.back == 0 {
                        let b = back_list(self.kind) as usize;
                        inner.back = b;
                        inner.owner = Some(Arc::new(Owned(b)));
                        self.back_ptr.store(b, Release);
                    }
                    back = inner.back as This;
                    (chunk, false)
                }
            };
            if wake_done {
                self.moved.notify_all();
            }
            // (A global table is read under [`reading`], at each draw.)
            let mut chunk = chunk;
            if split::checked() {
                held(&self.inner).ran.add(&chunk.words);
            }
            let (_calls, closed) = translate(back, &chunk.words, &chunk.sources.0, &self.abandoned, Some(self));
            chunk.made = true;
            if closed && let Some(part) = &self.part {
                // (Before it is done, and before memory let go of goes back.)
                split::gives_out(part);
            }
            prev = Some((chunk, closed));
        }
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        if !*self.done.get_mut() {
            if let Some(part) = &self.part {
                split::gives_out(part);
            }
            self.over();
            if let Some(part) = &self.part {
                split::ended(part);
            }
        }
        // (Never begun, with a list left open for it: closed below.)
        self.goes_on();
        let inner = self.inner.get_mut().unwrap_or_else(|e| e.into_inner());
        give_back(inner.chunks.drain(..).chain(std::mem::take(&mut inner.kept)).collect());
        if inner.back != 0 {
            if !inner.closed {
                // Left in the middle.
                super::close(inner.back as This);
            }
            inner.owner = None;
        }
    }
}

/// A list of ours, closed (opened by its stream's first call, a reset).
fn back_list(kind: u32) -> This {
    if let Some(back) = held(&BACKS).pop() {
        // SAFETY: a list of ours nobody uses.
        unsafe { (*(back as *mut List)).kind = kind };
        return back as This;
    }
    Box::into_raw(super::back_list_boxed(kind)).cast_const().cast()
}

thread_local! {
    /// This thread is one of ours that translates.
    static TRANSLATOR: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// This thread, ours or the title's, translates a stream now.
    static TRANSLATING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The title's frame the list being translated was opened in, plus one
    /// (0: none is).
    static CALLS_OF: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// How far the persistent tables were written at the call being made
    /// ([`STAMP`]).
    static AS_OF: std::cell::Cell<u64> = const { std::cell::Cell::new(u64::MAX) };
}

/// The title's frame the call being made on this thread belongs to: of one
/// written down, the frame its list was opened in, which may be over.
pub(crate) fn frame_of_call() -> u64 {
    CALLS_OF.get().checked_sub(1).unwrap_or_else(crate::frame::current)
}

fn threads() -> usize {
    let cpus = std::thread::available_parallelism().map_or(8, |n| n.get());
    // All but two, at most 8 (the best of 4, 8, 16 and 32 at a heavy spot
    // on 36 logical CPUs, round 7; more contend inside translation). Up to 12
    // logical CPUs all but two: on 6 cores / 12 threads 10 beat 8 in every
    // pair and 12 tied 10, and 4 lost the whole gain (larpcity/larp#2837).
    let most = if cpus <= 12 { 10 } else { 8 };
    cpus.saturating_sub(2).clamp(1, most)
}

/// This thread is translating thread `i` from here on: at the priority of
/// the title's job threads, whose work it does. Below them it would stand
/// while they have a processor each, and what it holds up (the submission's
/// wait) stands with it. Not above: they too are what a frame waits for.
fn as_helper(i: usize) {
    TRANSLATOR.set(true);
    SHARD.set(i.min(MOST_THREADS - 1));
    #[cfg(windows)]
    {
        use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST};
        // SAFETY: the pseudo-handle of this thread.
        if let Err(e) = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) } {
            tracing::warn!(error = %e, "deferred lists: a translating thread keeps its priority");
        }
    }
}

/// Starts `n` threads that translate: how many there are then.
fn start(n: usize) -> usize {
    let mut started = 0;
    for i in 0..n {
        let worker = move || {
            as_helper(i);
            loop {
                let recording = {
                    let mut ready = held(&READY);
                    loop {
                        if let Some(r) = split::next_of(&mut ready) {
                            break r;
                        }
                        ready = WORK.wait(ready).unwrap_or_else(|e| e.into_inner());
                    }
                };
                recording.run_guarded();
            }
        };
        match std::thread::Builder::new().name(format!("larp-list-{i}")).spawn(worker) {
            Ok(_) => started += 1,
            Err(e) => tracing::warn!(error = %e, "deferred lists: a thread less to translate them"),
        }
    }
    started
}

/// The front of a title list whose calls are written down.
fn front<'a>(this: This) -> &'a mut Front {
    // SAFETY: the title passes one of our lists; a list is recorded by one
    // thread at a time.
    unsafe { &mut (*this.cast_mut().cast::<List>()).thin }
}

/// Whether `this` is a title list whose calls are written down.
pub(crate) fn is_front(this: This) -> bool {
    if this.is_null() {
        return false;
    }
    // SAFETY: an object whose first field is its function table.
    let table = unsafe { this.cast::<*const ()>().read() };
    table == super::THIN_FUNCTIONS.0.as_ptr().cast() || table == super::NEWER_THIN_FUNCTIONS.0.as_ptr().cast()
}

/// The list of ours to use for `this` now, for a call made outside the
/// stream (a method not written down, an upscaler's or a ray tracing
/// build's recording): what was handed over before is translated first, so
/// the call takes its place in order. `this` itself if it is not a title
/// list written down; null if it has no recording.
pub(crate) fn for_external(this: This) -> This {
    if !is_front(this) {
        return this;
    }
    let front = front(this);
    front.has_work = true;
    front.hand_over();
    let Some(recording) = front.recording.clone() else {
        return std::ptr::null();
    };
    if !recording.caught_up() || split::behind(&recording) {
        if REWRITING.get() {
            // The stream may read the table this thread holds the locks of.
            split::refused("a call from outside the stream was passed over");
            return std::ptr::null();
        }
        split::count(split::N::Outside, 1);
        split::lists_before(&recording);
        split::bring_on(&recording, None);
    }
    recording.wait(false);
    recording.back()
}

/// The list a submission of `this` will name in its place ([`submitted`]):
/// the list of ours of its recording so far (no wait), else `this`.
pub(crate) fn submitted_as(this: This) -> This {
    if !is_front(this) {
        return this;
    }
    match &front(this).recording {
        Some(recording) => recording.back(),
        None => this,
    }
}

/// The lists of ours for the title lists of a submission, in order, each
/// translated to its end (lists not written down as they are).
///
/// Batch-aware drain: closes and marks every front list in the batch upfront,
/// promotes still-queued recordings of this blocking submission to the front of
/// [`READY`] ahead of next-frame lists, and lets the submitting thread steal &
/// translate any queued recording in the batch before waiting on a condvar.
pub(crate) fn submitted(lists: &[This]) -> Vec<This> {
    let mut out = Vec::with_capacity(lists.len());
    let mut slots: Vec<Option<Arc<Recording>>> = Vec::with_capacity(lists.len());
    let mut pending: Vec<Arc<Recording>> = Vec::new();
    for &l in lists {
        if !is_front(l) {
            out.push(l);
            slots.push(None);
            continue;
        }
        let front = front(l);
        front.close();
        front.submitted = true;
        if let Some(recording) = front.recording.clone() {
            if !recording.done() {
                pending.push(recording.clone());
            }
            out.push(std::ptr::null());
            slots.push(Some(recording));
        }
    }
    if !pending.is_empty() {
        // (From here on the order they run in is known.)
        split::join(&slots);
        if REWRITING.get() {
            // It has to have its lists: the rewrite's locks go first (a draw
            // may then meet a table half written, but nothing stands still).
            split::refused("a submission waited");
            HELD.with_borrow_mut(Vec::clear);
            LOCKED.set(0);
        }
        let stood = pending.iter().any(|r| r.part.is_some()).then(std::time::Instant::now);
        // (For the card's times: whom a submission that came too late stood for.)
        let timed = crate::cardzones::times().then(std::time::Instant::now);
        let mut last_by_helper = false;
        let mut first_claimed: Option<Arc<Recording>> = None;
        {
            let mut ready = held(&READY);
            if !ready.is_empty() {
                let mut promoted: Vec<Arc<Recording>> = Vec::new();
                for rec in &pending {
                    if !rec.done()
                        && let Some(pos) = ready.iter().position(|r| Arc::ptr_eq(r, rec))
                        && let Some(r) = ready.remove(pos)
                    {
                        promoted.push(r);
                    }
                }
                if let Some((first, rest)) = promoted.split_first() {
                    first_claimed = Some(first.clone());
                    for r in rest.iter().rev() {
                        ready.push_front(r.clone());
                    }
                }
            }
        }
        if let Some(rec) = first_claimed {
            rec.run_guarded();
        }
        loop {
            pending.retain(|r| !r.done());
            let Some(first) = pending.first() else { break };
            last_by_helper = pending.iter().any(|r| r.part.is_some());
            split::bring_on(first, None);
            let claimed = {
                let mut ready = held(&READY);
                let mut found = None;
                for rec in &pending {
                    if let Some(pos) = ready.iter().position(|r| Arc::ptr_eq(r, rec)) {
                        found = ready.remove(pos);
                        break;
                    }
                }
                found
            };
            if let Some(rec) = claimed {
                rec.run_guarded();
                continue;
            }
            let target = &pending[0];
            let inner = held(&target.inner);
            if !target.done() {
                target.stand(inner, std::time::Duration::from_millis(1));
            }
        }
        if let Some(from) = stood {
            split::waited(from.elapsed().as_nanos() as u64);
        }
        if let Some(from) = timed {
            crate::cardzones::stood_for(from.elapsed().as_micros().min(u128::from(u32::MAX)) as u32, last_by_helper);
        }
    }
    let mut final_out = Vec::with_capacity(out.len());
    for (i, slot) in slots.iter().enumerate() {
        match slot {
            None => final_out.push(out[i]),
            Some(recording) => {
                let back = recording.back();
                // (One list of ours for those joined in it, wherever another
                // of them is named before.)
                let again = slots[..i].iter().flatten().any(|r| !Arc::ptr_eq(r, recording) && r.back() == back);
                if !back.is_null() && !again {
                    final_out.push(back);
                }
            }
        }
    }
    give_all_back();
    final_out
}

/// Before the title rewrites a global block's table (once a frame): while the
/// returned guard lives, each persistent table this thread writes is kept from
/// the draws being translated, from its first write on ([`table_writing`]).
/// The caller lets one rewrite run at a time (the front end's lock): a rewrite
/// takes tables' locks in the order it writes them. (Waiting first for
/// everything handed over to be translated cost the title's threads ~119 ms a
/// frame at a heavy spot.)
pub(crate) fn drain() -> Option<Rewriting> {
    any().then(Rewriting::begin)
}

/// The title's persistent tables: 62 global blocks, two frame halves each. A
/// set of them is a `u128`; more tables would share locks.
const TABLES: usize = 128;

/// Per persistent table, a lock per translating thread (and one for the
/// others), each on its own cache line: a draw being translated reads a table
/// under its thread's ([`reading`]); a rewrite takes them all. With one lock
/// for all tables every draw stayed out of any rewrite: in a trace of a heavy
/// spot, seven or eight of eight translating threads stood at it a quarter of
/// the time a submission waited for them. A draw holds one table's lock at a
/// time and waits for no other, so a rewrite may take them in any order.
#[repr(align(64))]
struct Shard(std::sync::RwLock<()>);
const SHARDS: usize = MOST_THREADS + 1;
static LOCKS: [[Shard; SHARDS]; TABLES] = [const { [const { Shard(std::sync::RwLock::new(())) }; SHARDS] }; TABLES];

/// The locks a table has in use: one for each translating thread and one for
/// the others.
fn lanes() -> usize {
    static LANES: OnceLock<usize> = OnceLock::new();
    // (First asked in a rewrite or by a draw translated: which lists are
    // written down is known then.)
    *LANES.get_or_init(|| if split::on() { split::helpers() + 1 } else { threads().min(MOST_THREADS) + 1 })
}

thread_local! {
    /// This thread's lock of each table.
    static SHARD: std::cell::Cell<usize> = const { std::cell::Cell::new(MOST_THREADS) };
    /// A rewrite is under way on this thread (what it hands over then goes to
    /// threads of ours, whatever [`adapt`] says), the tables it has locked,
    /// and their locks.
    static REWRITING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static LOCKED: std::cell::Cell<u128> = const { std::cell::Cell::new(0) };
    static HELD: std::cell::RefCell<Vec<std::sync::RwLockWriteGuard<'static, ()>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// A rewrite of a global table under way on this thread (not `Send`: the locks
/// it takes are the thread's).
pub(crate) struct Rewriting(std::marker::PhantomData<*const ()>);

impl Rewriting {
    fn begin() -> Self {
        REWRITING.set(true);
        Rewriting(std::marker::PhantomData)
    }
}

impl Drop for Rewriting {
    fn drop(&mut self) {
        REWRITING.set(false);
        LOCKED.set(0);
        HELD.with_borrow_mut(Vec::clear);
    }
}

/// Whether this thread is rewriting a global table.
pub(crate) fn rewriting() -> bool {
    REWRITING.get()
}

/// Persistent table `i` is about to be written on this thread: in a rewrite,
/// no draw reads it until the rewrite ends.
pub(crate) fn table_writing(i: u32) {
    if i as usize >= TABLES {
        // Tables past the locks' count share them (more waiting, no lock missed): said once.
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| tracing::info!(table = i, locks = TABLES, "deferred lists: a table past the lock count; it shares a lock"));
    }
    let table = i as usize % TABLES;
    if !REWRITING.get() || LOCKED.get() >> table & 1 != 0 {
        return;
    }
    HELD.with_borrow_mut(|held| {
        held.extend(LOCKS[table][..lanes()].iter().map(|s| s.0.write().unwrap_or_else(|e| e.into_inner())));
    });
    LOCKED.set(LOCKED.get() | 1 << table);
}

/// Around a draw's reading of persistent table `i` (`crate::draw`), with
/// calls written down: not while it is rewritten. With only the lighting's
/// lists written down, a draw made at once takes no lock, as without: only
/// one that is translated, by whichever thread.
pub(crate) fn reading(i: u32) -> Option<std::sync::RwLockReadGuard<'static, ()>> {
    if !(split::on() && TRANSLATING.get() || all()) {
        return None;
    }
    let lane = SHARD.get().min(lanes() - 1);
    let lock = &LOCKS[i as usize % TABLES][lane].0;
    let guard = lock.try_read().ok().or_else(|| split::stand_for(i, lock));
    split::read_at(i, AS_OF.get());
    guard
}

// ---------------------------------------------------------------------------
// The words of a call.

/// An argument as a word.
trait Word: Copy {
    fn word(self) -> u64;
    fn unword(w: u64) -> Self;
    /// The object it names, if it is a pointer to one.
    #[inline]
    fn named(self) -> This {
        std::ptr::null()
    }
}
macro_rules! words {
    ($($t:ty),*) => { $(impl Word for $t {
        #[inline]
        fn word(self) -> u64 { self as u64 }
        #[inline]
        fn unword(w: u64) -> Self { w as $t }
    })* };
}
words!(u8, u32, i32, u64);
impl Word for This {
    #[inline]
    fn word(self) -> u64 {
        self as u64
    }
    #[inline]
    fn unword(w: u64) -> Self {
        w as This
    }
    #[inline]
    fn named(self) -> This {
        self
    }
}
impl Word for f32 {
    #[inline]
    fn word(self) -> u64 {
        u64::from(self.to_bits())
    }
    #[inline]
    fn unword(w: u64) -> Self {
        f32::from_bits(w as u32)
    }
}

/// The methods whose arguments are all plain values: the one the title
/// calls, and the call made of it later.
macro_rules! plain {
    ($($op:ident $name:ident = $was:path, ($($a:ident: $t:ty),*);)*) => {
        #[allow(clippy::upper_case_acronyms, non_camel_case_types)]
        #[repr(u64)]
        enum Plain { $($op),* , END }
        $(extern "system" fn $name(this: This $(, $a: $t)*) {
            front(this).put_naming(Plain::$op as u64, &[$(Word::word($a)),*], [$(Word::named($a)),*]);
        })*
        /// Whether `op` was one of them; made on `list`.
        #[inline]
        fn run_plain(op: u64, list: This, w: &[u64]) -> bool {
            match op {
                $(n if n == Plain::$op as u64 => {
                    let mut words = w.iter();
                    $(let $a: $t = Word::unword(words.next().copied().unwrap_or(0));)*
                    let _ = words;
                    let _ = $was(list $(, $a)*);
                })*
                _ => return false,
            }
            true
        }
    };
}

plain! {
    TOPOLOGY topology = state::topology, (v: u32);
    STENCIL_REF stencil_ref = state::stencil_ref, (v: u32);
    DEPTH_BOUNDS depth_bounds = state::depth_bounds, (min: f32, max: f32);
    QUAD_MASK quad_mask = state::quad_mask, (mask: u64);
    COMPUTE_CONSTANT compute_constant = state::compute_constant, (slot: u32, value: u32, offset: u32);
    GRAPHICS_CONSTANT graphics_constant = state::graphics_constant, (slot: u32, value: u32, offset: u32);
    COMPUTE_VIEW compute_view = state::compute_view, (slot: u32, address: u64);
    GRAPHICS_VIEW graphics_view = state::graphics_view, (slot: u32, address: u64);
    SET_PIPELINE set_pipeline = super::set_pipeline, (pipeline: This);
    DRAW draw = state::draw, (vertices: u32, instances: u32, first: u32, first_instance: u32);
    DRAW_INDEXED draw_indexed = state::draw_indexed, (indices: u32, instances: u32, first: u32, base: i32, first_instance: u32);
    DISPATCH dispatch = state::dispatch, (x: u32, y: u32, z: u32);
    DISPATCH_X dispatch_x = super::dispatch_x, (x: u32, y: u32, z: u32, flags: u32);
    DISPATCH_MESH dispatch_mesh = state::dispatch_mesh, (x: u32, y: u32, z: u32);
    DISPATCH_MESH_X dispatch_mesh_x = state::dispatch_mesh_x, (x: u32, flags: u64, indirect: u64, payload: u64);
    COPY_BUFFER copy_buffer_later = super::copy_buffer_region, (dst: This, dst_offset: u64, src: This, src_offset: u64, len: u64);
    COPY_RESOURCE copy_resource_later = super::copy_resource, (dst: This, src: This);
    COPY_MEMORY copy_memory_later = super::copy_memory, (dst: u64, src: u64, len: u64, flags: u32);
    RESOLVE resolve = super::resolve, (dst: This, dst_sub: u32, src: This, src_sub: u32, format: u32);
    BEGIN_QUERY begin_query = super::begin_query, (heap: This, kind: u32, index: u32);
    END_QUERY end_query = super::end_query, (heap: This, kind: u32, index: u32);
    RESOLVE_QUERIES resolve_queries = super::resolve_queries, (heap: This, kind: u32, first: u32, count: u32, buffer: This, offset: u64);
    EXECUTE_INDIRECT execute_indirect = super::execute_indirect, (signature: This, max: u32, arguments: This, offset: u64, count: This, count_offset: u64);
    WRITE32 write32 = super::write32, (address: u64, value: u32, flush: u32, flags: u32);
    WRITE64 write64 = super::write64, (address: u64, value: u64, flush: u32, flags: u32);
    WAIT_VALUE wait_value = super::wait_value, (address: u64, comparison: u32, reference: u32, mask: u32, flags: u32);
    WAIT_VALUE64 wait_value64 = super::wait_value64, (address: u64, comparison: u32, reference: u64, flags: u32);
    SYNC_CACHE sync_cache = super::sync_cache, (flags: u32, control: u32, address: u64, size: u64);
    SYNC_WAIT sync_wait = super::sync_wait, (flags: u32, control: u32, address: u64, size: u64);
}

/// The host copy that a copy from `[src, src + len)` reads, if its bytes are
/// to be taken at the call: they lie in a buffer object of `crate::bufobj`'s
/// class, which `super::copy_owned` takes as they are at the recording, and
/// the title gives the buffer to its next user right after. The object's copy
/// is made here if there is none (its bytes go up with it then), and the
/// stream names it: the copy itself waits its turn, and reads this one
/// whatever lies at the address by then.
fn source_at_the_call(this: This, src: *const u8, len: u64) -> Option<Arc<crate::shadow::Shadow>> {
    let f = front(this);
    if len == 0
        || src.is_null()
        || f.closed
        || f.recording.is_none()
        || !crate::bufobj::in_one(src as usize, len as usize)
    {
        return None;
    }
    crate::shadow::find(src as u64, len).filter(|copy| copy.left(src as u64) >= len)
}

extern "system" fn copy_buffer_region(this: This, dst: This, dst_offset: u64, src: This, src_offset: u64, len: u64) {
    if let Some(from) = buffer_range(src, src_offset, len)
        && let Some(to) = buffer_range(dst, dst_offset, len)
        && let Some(source) = source_at_the_call(this, from, len)
    {
        front(this).hold(dst);
        return front(this).put_copy(super::Copied::Region, to as u64, from as u64, len, source);
    }
    copy_buffer_later(this, dst, dst_offset, src, src_offset, len);
}
extern "system" fn copy_resource(this: This, dst: This, src: This) {
    if let (Some((to, a)), Some((from, b))) = (crate::resource::buffer_bytes(dst), crate::resource::buffer_bytes(src))
        && let Some(source) = source_at_the_call(this, from, a.min(b))
    {
        front(this).hold(dst);
        return front(this).put_copy(super::Copied::Resource, to as u64, from as u64, a.min(b), source);
    }
    copy_resource_later(this, dst, src);
}
extern "system" fn copy_resource_x(this: This, dst: This, src: This, _flags: u32) {
    copy_resource(this, dst, src);
}
extern "system" fn copy_memory(this: This, dst: u64, src: u64, len: u64, flags: u32) {
    if dst != 0
        && let Some(source) = source_at_the_call(this, src as *const u8, len)
    {
        return front(this).put_copy(super::Copied::Memory, dst, src, len, source);
    }
    copy_memory_later(this, dst, src, len, flags);
}

/// Counts a call written down (`crate::listcount`), by its kind.
#[cold]
fn tally(op: u64, args: &[u64]) {
    use crate::listcount::{N, add};
    const fn of(op: Plain) -> u64 {
        op as u64
    }
    let kind = match op {
        // (A list opened: counted at its reset.)
        RESET | CLOSE => return,
        n if n == of(Plain::EXECUTE_INDIRECT) => {
            return super::count_indirect(args.first().map_or(std::ptr::null(), |&a| a as This));
        }
        n if n == of(Plain::DISPATCH) || n == of(Plain::DISPATCH_X) => N::Dispatches,
        n if n == of(Plain::DRAW)
            || n == of(Plain::DRAW_INDEXED)
            || n == of(Plain::DISPATCH_MESH)
            || n == of(Plain::DISPATCH_MESH_X) =>
        {
            N::Draws
        }
        n if n == of(Plain::SET_PIPELINE) => N::Pipelines,
        n if n == of(Plain::COMPUTE_CONSTANT)
            || n == of(Plain::GRAPHICS_CONSTANT)
            || n == of(Plain::COMPUTE_VIEW)
            || n == of(Plain::GRAPHICS_VIEW) =>
        {
            N::Roots
        }
        COMPUTE_CONSTANTS | GRAPHICS_CONSTANTS | ROOT_VIEW => N::Roots,
        TABLE => N::Tables,
        n if n == of(Plain::TOPOLOGY)
            || n == of(Plain::STENCIL_REF)
            || n == of(Plain::DEPTH_BOUNDS)
            || n == of(Plain::QUAD_MASK) =>
        {
            N::State
        }
        VIEWPORTS | SCISSORS | BLEND_FACTOR | HEAPS | INDEX_BUFFER | VERTEX_BUFFERS | TARGETS => N::State,
        n if n == of(Plain::COPY_BUFFER)
            || n == of(Plain::COPY_RESOURCE)
            || n == of(Plain::COPY_MEMORY)
            || n == of(Plain::RESOLVE) =>
        {
            N::Copies
        }
        COPY_FROM | COPY_TEXTURE | CLEAR_RTV | CLEAR_DSV => N::Copies,
        BARRIER | BARRIER_GROUPS => N::BarrierCalls,
        _ => N::Others,
    };
    add(kind, 1);
}

const fn after(n: u64) -> u64 {
    Plain::END as u64 + n
}
const RESET: u64 = after(0);
const CLOSE: u64 = after(1);
const UPLOAD: u64 = after(2);
const BARRIER: u64 = after(3);
const BARRIER_GROUPS: u64 = after(4);
const VIEWPORTS: u64 = after(5);
const SCISSORS: u64 = after(6);
const BLEND_FACTOR: u64 = after(7);
const HEAPS: u64 = after(8);
const COMPUTE_CONSTANTS: u64 = after(9);
const GRAPHICS_CONSTANTS: u64 = after(10);
const INDEX_BUFFER: u64 = after(11);
const VERTEX_BUFFERS: u64 = after(12);
const TARGETS: u64 = after(13);
const CLEAR_RTV: u64 = after(14);
const CLEAR_DSV: u64 = after(15);
const COPY_TEXTURE: u64 = after(16);
const TABLE: u64 = after(17);
const ROOT_VIEW: u64 = after(18);
const COPY_FROM: u64 = after(22);
/// Not a call: how far the persistent tables were written at the calls behind
/// it ([`Pending::stamp`]).
const STAMP: u64 = after(23);
// after(19) .. after(21): UAV clears and discards, recorded where the list has them (not in this line:
// its list table leaves those methods unimplemented, so they are not written down).

/// The bytes of `count` things at `items` (none if null).
fn bytes_of<'a, T>(items: *const T, count: usize) -> &'a [u8] {
    if items.is_null() || count == 0 {
        return &[];
    }
    // SAFETY: the title passes `count` items.
    unsafe { std::slice::from_raw_parts(items.cast(), count * size_of::<T>()) }
}

/// Where the things are in a stream (null for none).
fn at<T>(w: &[u64], from: usize, count: usize) -> *const T {
    if count == 0 || from >= w.len() { std::ptr::null() } else { w[from..].as_ptr().cast() }
}

/// [`at`] where an empty array is not null.
fn at_or<T>(w: &[u64], from: usize) -> *const T {
    // SAFETY: at most one past the end.
    unsafe { w.as_ptr().add(from.min(w.len())).cast() }
}

/// A render target or depth view's record: as large as `RtvRecord` (the
/// title's view slots are 128 bytes apart).
const RECORD: usize = size_of::<crate::descriptor::RtvRecord>().div_ceil(8);
fn record(handle: u64) -> [u64; RECORD] {
    let mut words = [0u64; RECORD];
    if handle != 0 {
        // SAFETY: a view slot the title passes (larger than a record).
        unsafe {
            std::ptr::copy_nonoverlapping(
                handle as *const u8,
                words.as_mut_ptr().cast(),
                size_of::<crate::descriptor::RtvRecord>(),
            )
        };
    }
    words
}

// ---------------------------------------------------------------------------
// The methods that write their calls down.

extern "system" fn list_close(this: This) -> HRESULT {
    front(this).close();
    S_OK
}
extern "system" fn list_reset(this: This, allocator: This, pipeline: This) -> HRESULT {
    super::reset(this, allocator, pipeline)
}
extern "system" fn list_reset_x(this: This, allocator: This, pipeline: This, _flags: u32) -> HRESULT {
    list_reset(this, allocator, pipeline)
}

/// A block handed out by [`allocate_upload`]: ours until the list of ours
/// takes it (its stream's `UPLOAD`).
struct Upload(Vec<u8>, u64, u64);

/// As [`super::allocate_upload`]: the block is made now (the title writes
/// it at once); the list of ours keeps it and its state is told its range
/// in order.
extern "system" fn allocate_upload(this: This, size: u32, alignment: u32) -> *mut u8 {
    let (size, align) = (u64::from(size), (alignment as usize).max(16));
    let Some(len) = usize::try_from(size).ok().and_then(|s| s.checked_add(align)) else {
        return std::ptr::null_mut();
    };
    if this.is_null() || !align.is_power_of_two() {
        return std::ptr::null_mut();
    }
    let f = front(this);
    let mut block = vec![0u8; len];
    let start = block.as_mut_ptr();
    // SAFETY: the offset is below `align`, so `size` bytes fit after it.
    let place = unsafe { start.add(start.align_offset(align)) };
    if f.closed || f.recording.is_none() {
        // Not null: without the deferral a block is handed out whatever the
        // list's state, and the title reads through what it is given.
        f.unrecorded.push(block);
        return place;
    }
    // (Moving the vector keeps its heap block where it is.)
    let upload = Box::new(Upload(block, place as u64, size));
    f.put(UPLOAD, &[Box::into_raw(upload) as u64]);
    place
}

extern "system" fn barrier(this: This, count: u32, barriers: *const Barrier) -> u32 {
    if !barriers.is_null() {
        crate::listcount::add(crate::listcount::N::Barriers, u64::from(count));
        // SAFETY: the title passes `count` barriers.
        for b in unsafe { std::slice::from_raw_parts(barriers, count as usize) } {
            front(this).hold(b.first);
            // (Aliasing: the resource after. Otherwise the subresource and states.)
            if b.kind == 1 {
                front(this).hold(b.second as This);
            }
        }
        front(this).put_with(BARRIER, &[u64::from(count)], &[bytes_of(barriers, count as usize)]);
    }
    0
}

/// `D3D12_BARRIER_GROUP` as the title builds it (`crate::barriers`): its
/// records' size by kind (global, texture, buffer).
#[repr(C)]
#[derive(Clone, Copy)]
struct Group {
    kind: u32,
    count: u32,
    records: *const u8,
}
const _: () = assert!(size_of::<Group>() == 16);
fn group_record_size(kind: u32) -> Option<usize> {
    match kind {
        0 => Some(16),
        1 => Some(64),
        2 => Some(40),
        _ => None,
    }
}
/// The most groups and records a call has (as `crate::barriers` reads them).
const MOST_GROUPS: u32 = 256;
const MOST_RECORDS: u32 = 1024;

/// The groups and their records copied: `(count, carried)`, then per group
/// its kind and count, then the records. Not carried (a group of a kind
/// unknown, too many): null groups, which `crate::barriers` takes as a full
/// barrier.
extern "system" fn barrier_groups(this: This, count: u32, groups: *const u8) {
    let carried = !groups.is_null() && count > 0 && count <= MOST_GROUPS && {
        // SAFETY: the title passes `count` groups.
        let gs = unsafe { std::slice::from_raw_parts(groups.cast::<Group>(), count as usize) };
        gs.iter().all(|g| {
            group_record_size(g.kind).is_some() && (g.count == 0 || (!g.records.is_null() && g.count <= MOST_RECORDS))
        })
    };
    if !carried {
        front(this).put(BARRIER_GROUPS, &[u64::from(count), 0]);
        return;
    }
    // SAFETY: as above.
    let gs = unsafe { std::slice::from_raw_parts(groups.cast::<Group>(), count as usize) };
    let mut heads: Vec<u64> = Vec::with_capacity(gs.len());
    let mut blobs: Vec<&[u8]> = Vec::with_capacity(gs.len());
    for g in gs {
        heads.push(u64::from(g.kind) | u64::from(g.count) << 32);
        let size = group_record_size(g.kind).unwrap_or(0);
        blobs.push(bytes_of(g.records, size * g.count as usize));
    }
    crate::listcount::add(crate::listcount::N::Barriers, gs.iter().map(|g| u64::from(g.count)).sum());
    // The texture records' resources. (A buffer record's is never followed,
    // here or later: it may be a stale one, and is left alone.)
    for g in gs.iter().filter(|g| g.kind == 1) {
        for k in 0..g.count as usize {
            // SAFETY: the title passes `count` records of 64 bytes, a
            // resource at 24 in each.
            front(this).hold(unsafe { g.records.add(64 * k + 24).cast::<This>().read_unaligned() });
        }
    }
    let mut args = vec![u64::from(count), 1];
    args.extend_from_slice(&heads);
    front(this).put_with(BARRIER_GROUPS, &args, &blobs);
}

/// The barriers in a call's groups (for `crate::listcount`).
pub(super) fn barriers_in(count: u32, groups: *const u8) -> u64 {
    if groups.is_null() || count > MOST_GROUPS {
        return 0;
    }
    // SAFETY: the title passes `count` groups.
    let groups = unsafe { std::slice::from_raw_parts(groups.cast::<Group>(), count as usize) };
    groups.iter().map(|g| u64::from(g.count)).sum()
}

extern "system" fn viewports(this: This, count: u32, items: *const D3D12_VIEWPORT) {
    let count = if items.is_null() { 0 } else { count };
    front(this).put_with(VIEWPORTS, &[u64::from(count)], &[bytes_of(items, count as usize)]);
}
extern "system" fn scissors(this: This, count: u32, items: *const RECT) {
    let count = if items.is_null() { 0 } else { count };
    front(this).put_with(SCISSORS, &[u64::from(count)], &[bytes_of(items, count as usize)]);
}
extern "system" fn blend_factor(this: This, factor: *const [f32; 4]) {
    let given = !factor.is_null();
    front(this).put_with(BLEND_FACTOR, &[u64::from(given)], &[bytes_of(factor, usize::from(given))]);
}
extern "system" fn heaps(this: This, count: u32, items: *const This) {
    let count = if items.is_null() { 0 } else { count };
    for k in 0..count as usize {
        // SAFETY: the title passes `count` heaps.
        front(this).hold(unsafe { items.add(k).read() });
    }
    front(this).put_with(HEAPS, &[u64::from(count)], &[bytes_of(items, count as usize)]);
}
fn constants(this: This, op: u64, slot: u32, count: u32, values: *const u32, offset: u32) {
    let count = if values.is_null() { 0 } else { count };
    front(this).put_with(
        op,
        &[u64::from(slot) | u64::from(offset) << 32, u64::from(count)],
        &[bytes_of(values, count as usize)],
    );
}
extern "system" fn compute_constants(this: This, slot: u32, count: u32, values: *const u32, offset: u32) {
    constants(this, COMPUTE_CONSTANTS, slot, count, values, offset);
}
extern "system" fn graphics_constants(this: This, slot: u32, count: u32, values: *const u32, offset: u32) {
    constants(this, GRAPHICS_CONSTANTS, slot, count, values, offset);
}

/// A table bound: with the layout of the fill this thread made just before
/// (`crate::tablefill::noted`, taken now: it is this thread's).
fn bind_table(this: This, compute: bool, slot: u32, handle: u64) {
    let noted = crate::tablefill::noted(handle);
    front(this).put(
        TABLE,
        &[u64::from(compute) | u64::from(noted.is_some()) << 1 | u64::from(slot) << 32, handle, noted.unwrap_or(0)],
    );
}
extern "system" fn compute_table(this: This, slot: u32, handle: u64) {
    bind_table(this, true, slot, handle);
}
extern "system" fn graphics_table(this: This, slot: u32, handle: u64) {
    bind_table(this, false, slot, handle);
}

/// A root shader resource or unordered access view: with the size the
/// engine's setter stored on this thread (`crate::rootsize`, taken now).
fn root_view(this: This, compute: bool, uav: bool, slot: u32, address: u64) {
    let size = state::root_size(compute, uav, slot, address);
    front(this).put(ROOT_VIEW, &[u64::from(compute) | u64::from(slot) << 32, address, size]);
}
extern "system" fn compute_srv(this: This, slot: u32, address: u64) {
    root_view(this, true, false, slot, address);
}
extern "system" fn graphics_srv(this: This, slot: u32, address: u64) {
    root_view(this, false, false, slot, address);
}
extern "system" fn compute_uav(this: This, slot: u32, address: u64) {
    root_view(this, true, true, slot, address);
}
extern "system" fn graphics_uav(this: This, slot: u32, address: u64) {
    root_view(this, false, true, slot, address);
}

extern "system" fn index_buffer(this: This, view: *const IndexView) {
    let given = !view.is_null();
    front(this).put_with(INDEX_BUFFER, &[u64::from(given)], &[bytes_of(view, usize::from(given))]);
}
extern "system" fn vertex_buffers(this: This, start: u32, count: u32, views: *const VertexView) {
    let given = !views.is_null();
    front(this).put_with(
        VERTEX_BUFFERS,
        &[u64::from(start) | u64::from(count) << 32, u64::from(given)],
        &[bytes_of(views, if given { count as usize } else { 0 })],
    );
}
extern "system" fn targets(this: This, count: u32, handles: *const u64, one_range: i32, depth: *const u64) {
    let count = if handles.is_null() { 0 } else { (count as usize).min(8) };
    // SAFETY: the title passes a handle or null.
    let depth = unsafe { depth.as_ref() }.copied().unwrap_or(0);
    let mut records = [0u64; RECORD * 9];
    let mut present = 0u64;
    for i in 0..count {
        // SAFETY: the title passes `count` handles, or the first of a range
        // of views 128 bytes apart.
        let handle = unsafe { if one_range != 0 { *handles + 128 * i as u64 } else { *handles.add(i) } };
        present |= u64::from(handle != 0) << i;
        front(this).hold(viewed(crate::descriptor::rtv_record(handle)));
        records[i * RECORD..(i + 1) * RECORD].copy_from_slice(&record(handle));
    }
    records[count * RECORD..(count + 1) * RECORD].copy_from_slice(&record(depth));
    front(this).hold(viewed(crate::descriptor::dsv_record(depth)));
    let records = &records[..(count + 1) * RECORD];
    front(this).put_with(
        TARGETS,
        &[count as u64, present, u64::from(depth != 0)],
        &[bytes_of(records.as_ptr(), records.len())],
    );
}
/// The resource a view's record names (null: no record, or none).
fn viewed(record: Option<crate::descriptor::RtvRecord>) -> This {
    record.map_or(std::ptr::null(), |r| r.resource)
}

extern "system" fn clear_rtv(this: This, handle: u64, color: *const [f32; 4], count: u32, rects: *const Rect) {
    if handle == 0 || color.is_null() {
        return;
    }
    let count = if rects.is_null() { 0 } else { count };
    let view = record(handle);
    front(this).hold(viewed(crate::descriptor::rtv_record(handle)));
    front(this).put_with(
        CLEAR_RTV,
        &[u64::from(count)],
        &[bytes_of(view.as_ptr(), RECORD), bytes_of(color, 1), bytes_of(rects, count as usize)],
    );
}
extern "system" fn clear_dsv(
    this: This,
    handle: u64,
    flags: u32,
    depth: f32,
    stencil: u8,
    count: u32,
    rects: *const Rect,
) {
    if handle == 0 {
        return;
    }
    let count = if rects.is_null() { 0 } else { count };
    let view = record(handle);
    front(this).hold(viewed(crate::descriptor::dsv_record(handle)));
    front(this).put_with(
        CLEAR_DSV,
        &[u64::from(count), u64::from(flags) | u64::from(stencil) << 32, Word::word(depth)],
        &[bytes_of(view.as_ptr(), RECORD), bytes_of(rects, count as usize)],
    );
}
extern "system" fn copy_texture_region(
    this: This,
    dst: *const CopyLocation,
    x: u32,
    y: u32,
    z: u32,
    src: *const CopyLocation,
    source_box: *const [u32; 6],
) {
    if dst.is_null() || src.is_null() {
        return;
    }
    let boxed = !source_box.is_null();
    // SAFETY: the title passes both locations.
    let (to, from) = unsafe { ((*dst).resource, (*src).resource) };
    front(this).hold(to);
    front(this).hold(from);
    front(this).put_with(
        COPY_TEXTURE,
        &[u64::from(x) | u64::from(y) << 32, u64::from(z) | u64::from(boxed) << 32],
        &[bytes_of(dst, 1), bytes_of(src, 1), bytes_of(source_box, usize::from(boxed))],
    );
}
#[allow(clippy::too_many_arguments)] // the method's own arguments
extern "system" fn copy_texture_region_x(
    this: This,
    dst: *const CopyLocation,
    x: u32,
    y: u32,
    z: u32,
    src: *const CopyLocation,
    source_box: *const [u32; 6],
    _flags: u32,
) {
    copy_texture_region(this, dst, x, y, z, src, source_box);
}

// ---------------------------------------------------------------------------
// The calls made of the words.

/// Makes the calls of a stream on `list`: how many, and whether the last
/// one closed it. A recording let go of passes its calls over (all but
/// its reset and close, and the upload blocks it took). `of`: whose stream it
/// is, asked at both ends whether the list of ours is one it shares.
fn translate(
    list: This,
    stream: &[u64],
    sources: &[Arc<crate::shadow::Shadow>],
    abandoned: &AtomicBool,
    of: Option<&Recording>,
) -> (u64, bool) {
    // (What the stream's calls are was counted when they were made.)
    let _quiet = crate::listcount::quiet();
    #[cfg(test)]
    if let Some(seen) = held_tests::SEEN.get() {
        let (calls, closed) = held_tests::dry(stream, seen, abandoned.load(Acquire));
        if let Some(of) = of.filter(|_| closed) {
            of.leaves_open();
        }
        return (calls, closed);
    }
    let (mut i, mut calls, mut closed) = (0, 0, false);
    let mut skip = abandoned.load(Acquire);
    let mut pending_barriers = crate::barriers::Batch::default();
    while i < stream.len() {
        let (op, len) = (stream[i] & 0xffff, (stream[i] >> 16) as usize);
        let w = &stream[i + 1..(i + 1 + len).min(stream.len())];
        i += 1 + len;
        calls += 1;
        // (At every call: what the calls of a recording let go of read may be
        // gone.)
        skip = skip || abandoned.load(Acquire);
        if op == UPLOAD {
            // SAFETY: made by `allocate_upload`, named once.
            let Upload(block, place, size) = *unsafe { Box::from_raw(w[0] as *mut Upload) };
            // SAFETY: a list of ours, which this thread translates.
            let back = unsafe { &mut *list.cast_mut().cast::<List>() };
            back.uploads.lock().unwrap_or_else(|e| e.into_inner()).push(block);
            if back.host.is_some() && !skip {
                back.state.lock().unwrap_or_else(|e| e.into_inner()).upload_block(place, size);
            }
            continue;
        }
        if op == STAMP {
            AS_OF.set(w[0]);
            continue;
        }
        if skip && op != CLOSE && op != RESET {
            continue;
        }
        if op != BARRIER_GROUPS && !pending_barriers.is_empty() {
            super::flush_barriers(list, &mut pending_barriers);
        }
        if run_plain(op, list, w) {
            continue;
        }
        let n = w.first().map_or(0, |&n| n as usize);
        match op {
            RESET => {
                // (Only whether there is an allocator is looked at.)
                let allocator: This = std::ptr::NonNull::<u64>::dangling().as_ptr().cast_const().cast();
                if of.is_some_and(|of| held(&of.inner).joined) {
                    super::seam(list, w[0] as This);
                } else {
                    super::open(list, allocator, w[0] as This);
                }
            }
            CLOSE => {
                if !of.is_some_and(Recording::leaves_open) {
                    super::close(list);
                }
                closed = true;
            }
            COPY_FROM => {
                if let Some(source) = sources.get(w[3] as u32 as usize) {
                    super::copy_taken(list, super::Copied::from_word(w[3] >> 32), w[0], w[1], w[2], source);
                }
            }
            BARRIER => {
                super::barrier(list, n as u32, at_or(w, 1));
            }
            BARRIER_GROUPS => {
                let carried = w.get(1) == Some(&1);
                if !carried {
                    super::flush_barriers(list, &mut pending_barriers);
                    super::barrier_groups(list, n as u32, std::ptr::null());
                    continue;
                }
                let mut groups: Vec<Group> = Vec::with_capacity(n);
                let mut from = 2 + n;
                for k in 0..n {
                    let head = w[2 + k];
                    let (kind, count) = (head as u32, (head >> 32) as u32);
                    let bytes = group_record_size(kind).unwrap_or(0) * count as usize;
                    groups.push(Group { kind, count, records: at(w, from, bytes) });
                    from += bytes.div_ceil(8);
                }
                super::barrier_groups_batched(list, n as u32, groups.as_ptr().cast(), &mut pending_barriers);
            }
            VIEWPORTS => state::viewports(list, n as u32, at(w, 1, n)),
            SCISSORS => state::scissors(list, n as u32, at(w, 1, n)),
            BLEND_FACTOR => state::blend_factor(list, at(w, 1, n)),
            HEAPS => state::heaps(list, n as u32, at(w, 1, n)),
            COMPUTE_CONSTANTS => {
                state::compute_constants(list, w[0] as u32, w[1] as u32, at(w, 2, w[1] as usize), (w[0] >> 32) as u32)
            }
            GRAPHICS_CONSTANTS => {
                state::graphics_constants(list, w[0] as u32, w[1] as u32, at(w, 2, w[1] as usize), (w[0] >> 32) as u32)
            }
            TABLE => {
                let (compute, noted, slot) = (w[0] & 1 != 0, w[0] & 2 != 0, (w[0] >> 32) as u32);
                let (handle, layout) = (w[1], noted.then_some(w[2]));
                with_state(list, |_, s| s.set_table_noted(compute, slot, handle, layout));
            }
            ROOT_VIEW => {
                let (compute, slot) = (w[0] & 1 != 0, (w[0] >> 32) as u32);
                let (address, size) = (w[1], w[2]);
                with_state(list, |_, s| s.set_view(compute, slot, address, size));
            }
            INDEX_BUFFER => state::index_buffer(list, at(w, 1, n)),
            VERTEX_BUFFERS => {
                let views = if w[1] != 0 { at_or(w, 2) } else { std::ptr::null() };
                state::vertex_buffers(list, w[0] as u32, (w[0] >> 32) as u32, views);
            }
            TARGETS => {
                let mut handles = [0u64; 8];
                let place = |k: usize| w[3 + k * RECORD..].as_ptr() as u64;
                for (k, h) in handles.iter_mut().enumerate().take(n) {
                    if w[1] >> k & 1 != 0 {
                        *h = place(k);
                    }
                }
                let depth = if w[2] != 0 { place(n) } else { 0 };
                state::targets(list, n as u32, handles.as_ptr(), 0, &depth);
            }
            CLEAR_RTV => {
                super::clear_rtv(list, w[1..].as_ptr() as u64, at_or(w, 1 + RECORD), n as u32, at(w, 1 + RECORD + 2, n));
            }
            CLEAR_DSV => {
                super::clear_dsv(
                    list,
                    w[3..].as_ptr() as u64,
                    w[1] as u32,
                    Word::unword(w[2]),
                    (w[1] >> 32) as u8,
                    n as u32,
                    at(w, 3 + RECORD, n),
                );
            }
            COPY_TEXTURE => {
                let step = size_of::<CopyLocation>().div_ceil(8);
                let boxed = (w[1] >> 32) as usize;
                super::copy_texture_region(
                    list,
                    at_or(w, 2),
                    w[0] as u32,
                    (w[0] >> 32) as u32,
                    w[1] as u32,
                    at_or(w, 2 + step),
                    at(w, 2 + 2 * step, boxed),
                );
            }
            _ => {}
        }
    }
    if !pending_barriers.is_empty() {
        super::flush_barriers(list, &mut pending_barriers);
    }
    (calls, closed)
}

/// The table of a list whose calls are written down: that of the others
/// with the methods that record replaced (slots as in [`super::METHODS`]).
pub(super) const fn table(newer: bool) -> [*const (); 160] {
    let mut f = super::list_table(newer);
    let mut i = 0;
    while i < MINE.len() {
        let (slot, method) = MINE[i];
        f[if newer { newer_slot(slot) } else { slot }] = method;
        i += 1;
    }
    if newer {
        f[142] = quad_mask as *const ();
        f[146] = barrier_groups as *const ();
        f[148] = allocate_upload as *const ();
    }
    f
}

const MINE: [(usize, *const ()); 56] = [
    (9, list_close as *const ()),
    (10, list_reset as *const ()),
    (12, draw as *const ()),
    (13, draw_indexed as *const ()),
    (14, dispatch as *const ()),
    (15, copy_buffer_region as *const ()),
    (16, copy_texture_region as *const ()),
    (17, copy_resource as *const ()),
    (19, resolve as *const ()),
    (20, topology as *const ()),
    (21, viewports as *const ()),
    (22, scissors as *const ()),
    (23, blend_factor as *const ()),
    (24, stencil_ref as *const ()),
    (25, set_pipeline as *const ()),
    (26, barrier as *const ()),
    (28, begin_query as *const ()),
    (29, end_query as *const ()),
    (30, resolve_queries as *const ()),
    (32, heaps as *const ()),
    (35, compute_table as *const ()),
    (36, graphics_table as *const ()),
    (37, compute_constant as *const ()),
    (38, graphics_constant as *const ()),
    (39, compute_constants as *const ()),
    (40, graphics_constants as *const ()),
    (41, compute_view as *const ()),
    (42, graphics_view as *const ()),
    (43, compute_srv as *const ()),
    (44, graphics_srv as *const ()),
    (45, compute_uav as *const ()),
    (46, graphics_uav as *const ()),
    (47, index_buffer as *const ()),
    (48, vertex_buffers as *const ()),
    (50, targets as *const ()),
    (51, clear_dsv as *const ()),
    (52, clear_rtv as *const ()),
    (59, execute_indirect as *const ()),
    (60, copy_memory as *const ()),
    (68, depth_bounds as *const ()),
    (69, write32 as *const ()),
    (70, write64 as *const ()),
    (71, wait_value as *const ()),
    (72, wait_value64 as *const ()),
    (78, dispatch_x as *const ()),
    (83, copy_texture_region_x as *const ()),
    (84, copy_resource_x as *const ()),
    (98, dispatch_mesh_x as *const ()),
    (127, dispatch_mesh as *const ()),
    (129, sync_cache as *const ()),
    (130, sync_wait as *const ()),
    (137, list_reset_x as *const ()),
    // (Kept as they are, written here so the table says so: they do not
    // touch the list.)
    (33, super::ignored_state as *const ()),
    (34, super::ignored_state as *const ()),
    (73, super::ignored_state as *const ()),
    (124, super::ignored_state as *const ()),
];

#[cfg(test)]
mod pool_tests {
    use super::*;

    #[test]
    fn the_pool_keeps_at_most_its_bytes() {
        let mut pool = Pool::new();
        // 1,024 streams grown to the most a stream may be kept at: 48 MiB
        // without the ceiling.
        for _ in 0..1024 {
            pool.keep(Vec::with_capacity(16 * CHUNK));
        }
        assert!(pool.bytes <= POOL_BYTES, "{} bytes kept", pool.bytes);
        assert_eq!(pool.bytes, pool.streams.iter().map(|s| s.capacity() * 8).sum::<usize>());
        // Bigger than a stream is kept at: freed.
        let before = pool.streams.len();
        let mut pool2 = Pool::new();
        pool2.keep(Vec::with_capacity(16 * CHUNK + 1));
        assert!(pool2.streams.is_empty() && pool2.bytes == 0);
        // Taking gives the bytes back, and room for another.
        let s = pool.take().expect("a stream kept");
        assert!(s.is_empty());
        assert_eq!(pool.streams.len(), before - 1);
        assert_eq!(pool.bytes, pool.streams.iter().map(|s| s.capacity() * 8).sum::<usize>());
        pool.keep(s);
        assert_eq!(pool.streams.len(), before);
        assert!(pool.bytes <= POOL_BYTES);
    }

    #[test]
    fn streams_of_the_usual_size_are_kept_as_before() {
        let mut pool = Pool::new();
        for _ in 0..2000 {
            pool.keep(Vec::with_capacity(chunk() + 256));
        }
        // The count, not the bytes, is what stops them (5 MiB < 8 MiB).
        assert_eq!(pool.streams.len(), 1024);
        assert!(pool.bytes <= POOL_BYTES);
        while pool.take().is_some() {}
        assert_eq!(pool.bytes, 0);
    }
}

#[cfg(test)]
mod table_tests {
    use super::*;

    /// Methods of the list table that a list written down may keep as they
    /// are: they do not touch the list's host side, or only for PIX (a
    /// front list has no host list, so its markers are logged only).
    fn kept_as_is() -> [*const (); 11] {
        [
            super::super::list_query as *const (),
            super::super::list_release as *const (),
            object::parent_device as *const (),
            super::super::list_type as *const (),
            super::super::ignored_state as *const (),
            super::super::driver_hint as *const (),
            super::super::set_marker as *const (),
            super::super::begin_event as *const (),
            super::super::end_event as *const (),
            super::super::insert_gpu_marker as *const (),
            super::super::insert_timing_marker as *const (),
        ]
    }

    /// Every method the list table implements is written down by a list
    /// whose calls are written down, or is one of [`kept_as_is`]: a method
    /// added to the table later and not written down would reach the front
    /// list, which has no host list, and its call would be lost.
    #[test]
    fn every_implemented_list_method_is_written_down_or_kept_on_purpose() {
        let missing = object::d3d12_object(object::missing_table::<LIST, 160>());
        let kept = kept_as_is();
        for newer in [false, true] {
            let plain = super::super::list_table(newer);
            let thin = table(newer);
            for slot in 0..160 {
                if plain[slot] == missing[slot] {
                    assert_eq!(thin[slot], missing[slot], "slot {slot} (newer {newer}) is new in the thin table only");
                    continue;
                }
                if kept.contains(&plain[slot]) {
                    continue;
                }
                assert_ne!(
                    thin[slot], plain[slot],
                    "slot {slot} (newer {newer}): implemented by the list table but not written down (thin::MINE)"
                );
            }
        }
    }
}

#[cfg(test)]
mod table_lock_tests {
    use super::*;

    /// No lock of table `i` is held for writing.
    fn free(i: usize) -> bool {
        LOCKS[i][..lanes()].iter().all(|s| s.0.try_read().is_ok())
    }

    #[test]
    fn a_rewrite_keeps_draws_from_the_tables_it_writes_and_no_others() {
        // Outside a rewrite nothing is taken.
        table_writing(6);
        assert!(free(6));
        let rewrite = Rewriting::begin();
        assert!(free(6) && free(9));
        table_writing(6);
        table_writing(6);
        assert!(!free(6) && free(9));
        // A second table of the same rewrite (a block's setter binding another).
        table_writing(9);
        assert!(!free(6) && !free(9));
        drop(rewrite);
        assert!(free(6) && free(9) && !rewriting());
    }
}

#[cfg(test)]
mod upload_tests {
    use super::super::*;

    fn closed_list() -> Box<List> {
        let mut list = Box::new(List {
            object: Object::new(&NEWER_LIST_FUNCTIONS),
            kind: 0,
            put: [0; 5],
            reserved: [0; 64],
            graphics_root_headers: [0; 128],
            compute_root_headers: [0; 128],
            pipeline_shadow: [0; 8],
            newer: [0; 256],
            uploads: Default::default(),
            host: None,
            state: Default::default(),
            earlier: Vec::new(),
            gate: Vec::new(),
            taken: std::sync::atomic::AtomicBool::new(false),
            worked: std::sync::atomic::AtomicBool::new(false),
            syncs: std::sync::atomic::AtomicU32::new(0),
            open_events: std::sync::Mutex::new(OpenEvents::default()),
            thin: thin::Front::default(),
        });
        list.thin.closed = true;
        list
    }

    /// A list closed (or never recorded) still gets a block, aligned and
    /// kept until its next reset, as without the deferral: the title reads
    /// through the pointer it is given.
    #[test]
    fn a_closed_list_still_gets_an_upload_block() {
        let list = closed_list();
        let this: This = (&*list as *const List).cast();
        let place = super::allocate_upload(this, 100, 256);
        assert!(!place.is_null());
        assert_eq!(place as usize % 256, 0);
        // SAFETY: 100 bytes were handed out.
        unsafe { std::ptr::write_bytes(place, 0xab, 100) };
        assert_eq!(list.thin.unrecorded.len(), 1);
        assert!(list.thin.unsaid().0.is_empty(), "nothing is written down on a closed list");
    }

    #[test]
    fn empty_state_only_list_short_circuits_without_worker_handoff() {
        // (Another test's thread that waits for all lists would hand this one over.)
        let _alone = thin::held_tests::alone();
        let mut front = thin::Front::default();
        front.begin(0, std::ptr::null());
        front.put(thin::Plain::SET_PIPELINE as u64, &[0x1234]);
        front.put(thin::Plain::TOPOLOGY as u64, &[4]);
        front.put(thin::Plain::STENCIL_REF as u64, &[1]);
        assert!(!front.has_work);
        front.close();
        assert!(front.closed);
        assert!(front.recording.is_none(), "state-only list should discard recording on close");
        assert!(front.unsaid().0.is_empty());

        // A list with a draw (or barrier/copy/etc.) keeps its recording.
        let mut work = thin::Front::default();
        work.begin(0, std::ptr::null());
        work.put(thin::Plain::SET_PIPELINE as u64, &[0x1234]);
        work.put(thin::Plain::DRAW as u64, &[3, 1, 0, 0]);
        assert!(work.has_work);
        assert!(work.recording.is_some());
        assert!(thin::op_has_work(thin::BARRIER));
        assert!(thin::op_has_work(thin::CLEAR_RTV));
        assert!(thin::op_has_work(thin::Plain::DISPATCH as u64));
        assert!(!thin::op_has_work(thin::VIEWPORTS));
        assert!(!thin::op_has_work(thin::TARGETS));
        // Clean up without hitting real host lists.
        work.leave();
    }
}

/// What a list written down keeps of the title's objects, and how a waiting
/// submission is told.
#[cfg(test)]
mod held_tests {
    use super::super::*;
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::*};
    use std::sync::{Arc, Mutex, MutexGuard};
    use std::time::{Duration, Instant};

    thread_local! {
        /// The calls of a stream are only told to this, not made (they name
        /// objects that are none of ours).
        pub(super) static SEEN: std::cell::Cell<Option<fn(u64)>> = const { std::cell::Cell::new(None) };
        /// And, of each stream then, this.
        pub(super) static STREAM: std::cell::Cell<Option<fn(&[u64])>> = const { std::cell::Cell::new(None) };
        static ALIVE: std::cell::Cell<Option<&'static Probe>> = const { std::cell::Cell::new(None) };
        static LOOKS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    }

    pub(super) fn dry(stream: &[u64], seen: fn(u64), passed_over: bool) -> (u64, bool) {
        if let Some(whole) = STREAM.get().filter(|_| !passed_over) {
            whole(stream);
        }
        let (mut i, mut calls, mut closed) = (0, 0, false);
        while i < stream.len() {
            let op = stream[i] & 0xffff;
            seen(op);
            closed |= op == thin::CLOSE;
            i += 1 + (stream[i] >> 16) as usize;
            calls += 1;
        }
        (calls, closed)
    }

    /// One at a time: they share the queue of recordings and the references
    /// given back.
    pub(super) fn alone() -> MutexGuard<'static, ()> {
        static ONE: Mutex<()> = Mutex::new(());
        ONE.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// An object of the title's that says when it was freed.
    #[repr(C)]
    pub(super) struct Probe {
        functions: *const [*const (); 3],
        refs: AtomicU32,
        freed: AtomicBool,
        /// Freed on a thread that translates.
        on_helper: AtomicBool,
        taken: AtomicU64,
        /// (Read as a resource or a pipeline it is one of no kind.)
        _more: [u64; 256],
    }
    extern "system" fn probe_add(this: This) -> u32 {
        let p = unsafe { &*this.cast::<Probe>() };
        assert!(!p.freed.load(SeqCst), "a reference taken on a freed object");
        p.taken.fetch_add(1, SeqCst);
        p.refs.fetch_add(1, SeqCst) + 1
    }
    extern "system" fn probe_release(this: This) -> u32 {
        let p = unsafe { &*this.cast::<Probe>() };
        let left = p.refs.fetch_sub(1, SeqCst) - 1;
        if left == 0 {
            p.on_helper.store(thin::TRANSLATOR.get(), SeqCst);
            p.freed.store(true, SeqCst);
        }
        assert!(left < 1 << 30, "released once too often");
        left
    }
    struct Fns([*const (); 3]);
    unsafe impl Sync for Fns {}
    static FNS: Fns = Fns([object::ignore as *const (), probe_add as *const (), probe_release as *const ()]);

    /// (Never given back to the allocator: a stale use is seen, not a crash.)
    pub(super) fn probe() -> &'static Probe {
        Box::leak(Box::new(Probe {
            functions: &FNS.0,
            refs: AtomicU32::new(1),
            freed: AtomicBool::new(false),
            on_helper: AtomicBool::new(false),
            taken: AtomicU64::new(0),
            _more: [0; 256],
        }))
    }
    impl Probe {
        pub(super) fn this(&self) -> This {
            std::ptr::from_ref(self).cast()
        }
        fn release(&self) {
            probe_release(self.this());
        }
        fn freed(&self) -> bool {
            self.freed.load(SeqCst)
        }
        /// (Another test's list may be the one that gives them back.)
        fn freed_soon(&self) -> bool {
            let from = Instant::now();
            while !self.freed() && from.elapsed() < Duration::from_secs(5) {
                std::thread::yield_now();
            }
            self.freed()
        }
    }

    pub(super) fn title_list() -> Box<List> {
        let mut list = boxed(0, std::ptr::null(), Made::Front);
        list.thin.begin(0, std::ptr::null());
        list
    }
    pub(super) fn at(list: &List) -> This {
        std::ptr::from_ref(list).cast()
    }

    type Call = fn(This, &Probe);
    fn method(name: &str) -> *const () {
        let slot = |s: usize| thin::table(false)[s];
        match name {
            "copy buffer" => slot(15),
            "copy texture" => slot(16),
            "copy resource" => slot(17),
            "resolve" => slot(19),
            "pipeline" => slot(25),
            "barrier" => slot(26),
            "begin query" => slot(28),
            "end query" => slot(29),
            "resolve queries" => slot(30),
            "heaps" => slot(32),
            "targets" => slot(50),
            "clear depth" => slot(51),
            "clear target" => slot(52),
            "indirect" => slot(59),
            "copy texture x" => slot(83),
            "copy resource x" => slot(84),
            "barrier groups" => thin::table(true)[146],
            _ => unreachable!(),
        }
    }
    macro_rules! call {
        ($name:literal, ($($t:ty),*) $(-> $r:ty)?, $($a:expr),*) => {{
            // SAFETY: the method's own arguments.
            let f: extern "system" fn($($t),*) $(-> $r)? = unsafe { std::mem::transmute(method($name)) };
            f($($a),*);
        }};
    }

    /// A target's view as it lies in the title's slot.
    fn view(tag: &[u8; 4], p: &Probe) -> [u64; 16] {
        let mut slot = [0u64; 16];
        slot[0] = u64::from(u32::from_le_bytes(*tag));
        slot[1] = p.this() as u64;
        slot
    }
    fn location(p: This) -> CopyLocation {
        // SAFETY: plain words, for which nought is a value.
        let mut l: CopyLocation = unsafe { std::mem::zeroed() };
        l.resource = p;
        l
    }

    /// Every call that names an object, once for each place it names one at
    /// (the others null).
    const CALLS: &[(&str, Call)] = &[
        ("pipeline", |l, p| call!("pipeline", (This, This), l, p.this())),
        ("heaps", |l, p| call!("heaps", (This, u32, *const This), l, 2, [std::ptr::null(), p.this()].as_ptr())),
        ("buffer copy to", |l, p| {
            call!("copy buffer", (This, This, u64, This, u64, u64), l, p.this(), 0, std::ptr::null(), 0, 0)
        }),
        ("buffer copy from", |l, p| {
            call!("copy buffer", (This, This, u64, This, u64, u64), l, std::ptr::null(), 0, p.this(), 0, 0)
        }),
        ("resource copy to", |l, p| call!("copy resource", (This, This, This), l, p.this(), std::ptr::null())),
        ("resource copy from", |l, p| call!("copy resource", (This, This, This), l, std::ptr::null(), p.this())),
        ("resource copy x to", |l, p| {
            call!("copy resource x", (This, This, This, u32), l, p.this(), std::ptr::null(), 0)
        }),
        ("resource copy x from", |l, p| {
            call!("copy resource x", (This, This, This, u32), l, std::ptr::null(), p.this(), 0)
        }),
        ("texture copy to", |l, p| {
            let (to, from) = (location(p.this()), location(std::ptr::null()));
            call!("copy texture", (This, *const CopyLocation, u32, u32, u32, *const CopyLocation, *const [u32; 6]),
                l, &to, 0, 0, 0, &from, std::ptr::null());
        }),
        ("texture copy from", |l, p| {
            let (to, from) = (location(std::ptr::null()), location(p.this()));
            call!("copy texture", (This, *const CopyLocation, u32, u32, u32, *const CopyLocation, *const [u32; 6]),
                l, &to, 0, 0, 0, &from, std::ptr::null());
        }),
        ("texture copy x from", |l, p| {
            let (to, from) = (location(std::ptr::null()), location(p.this()));
            call!("copy texture x",
                (This, *const CopyLocation, u32, u32, u32, *const CopyLocation, *const [u32; 6], u32),
                l, &to, 0, 0, 0, &from, std::ptr::null(), 0);
        }),
        ("resolve to", |l, p| {
            call!("resolve", (This, This, u32, This, u32, u32), l, p.this(), 0, std::ptr::null(), 0, 0)
        }),
        ("resolve from", |l, p| {
            call!("resolve", (This, This, u32, This, u32, u32), l, std::ptr::null(), 0, p.this(), 0, 0)
        }),
        ("begin query", |l, p| call!("begin query", (This, This, u32, u32), l, p.this(), 0, 0)),
        ("end query", |l, p| call!("end query", (This, This, u32, u32), l, p.this(), 0, 0)),
        ("queries' heap", |l, p| {
            call!("resolve queries", (This, This, u32, u32, u32, This, u64), l, p.this(), 0, 0, 1, std::ptr::null(), 0)
        }),
        ("queries' buffer", |l, p| {
            call!("resolve queries", (This, This, u32, u32, u32, This, u64), l, std::ptr::null(), 0, 0, 1, p.this(), 0)
        }),
        ("indirect signature", |l, p| {
            call!("indirect", (This, This, u32, This, u64, This, u64),
                l, p.this(), 1, std::ptr::null(), 0, std::ptr::null(), 0)
        }),
        ("indirect arguments", |l, p| {
            call!("indirect", (This, This, u32, This, u64, This, u64),
                l, std::ptr::null(), 1, p.this(), 0, std::ptr::null(), 0)
        }),
        ("indirect count", |l, p| {
            call!("indirect", (This, This, u32, This, u64, This, u64),
                l, std::ptr::null(), 1, std::ptr::null(), 0, p.this(), 0)
        }),
        ("transition", |l, p| {
            let b = Barrier { kind: 0, flags: 0, first: p.this(), second: 0, last: 0 };
            call!("barrier", (This, u32, *const Barrier) -> u32, l, 1, &b);
        }),
        ("aliasing to", |l, p| {
            let b = Barrier { kind: 1, flags: 0, first: std::ptr::null(), second: p.this() as u64, last: 0 };
            call!("barrier", (This, u32, *const Barrier) -> u32, l, 1, &b);
        }),
        ("uav barrier", |l, p| {
            let b = Barrier { kind: 2, flags: 0, first: p.this(), second: 0, last: 0 };
            call!("barrier", (This, u32, *const Barrier) -> u32, l, 1, &b);
        }),
        ("texture barrier", |l, p| {
            let mut texture = [0u64; 8];
            texture[3] = p.this() as u64;
            // The kinds not looked at name nothing.
            let global = [0u64; 2];
            let groups = [
                thin::Group { kind: 0, count: 1, records: global.as_ptr().cast() },
                thin::Group { kind: 1, count: 1, records: texture.as_ptr().cast() },
            ];
            call!("barrier groups", (This, u32, *const u8), l, 2, groups.as_ptr().cast());
        }),
        ("target", |l, p| {
            let slot = view(b"vRTV", p);
            let handles = [slot.as_ptr() as u64];
            call!("targets", (This, u32, *const u64, i32, *const u64), l, 1, handles.as_ptr(), 0, std::ptr::null());
        }),
        ("second target of a range", |l, p| {
            let slots = [[0u64; 16], view(b"vRTV", p)];
            let handles = [slots.as_ptr() as u64];
            call!("targets", (This, u32, *const u64, i32, *const u64), l, 2, handles.as_ptr(), 1, std::ptr::null());
        }),
        ("depth target", |l, p| {
            let slot = view(b"vDSV", p);
            let depth = slot.as_ptr() as u64;
            call!("targets", (This, u32, *const u64, i32, *const u64), l, 0, std::ptr::null(), 0, &depth);
        }),
        ("target cleared", |l, p| {
            let slot = view(b"vRTV", p);
            call!("clear target", (This, u64, *const [f32; 4], u32, *const Rect),
                l, slot.as_ptr() as u64, &[0.0; 4], 0, std::ptr::null());
        }),
        ("depth cleared", |l, p| {
            let slot = view(b"vDSV", p);
            call!("clear depth", (This, u64, u32, f32, u8, u32, *const Rect),
                l, slot.as_ptr() as u64, 1, 0.0, 0, 0, std::ptr::null());
        }),
        ("pipeline of a reset", |l, p| {
            // SAFETY: a title list of this test's.
            unsafe { &mut (*l.cast_mut().cast::<List>()).thin }.begin(0, p.this());
        }),
    ];

    /// The depth view's tag, as the test writes it.
    #[test]
    fn the_test_writes_views_as_the_layer_does() {
        let p = probe();
        let (target, depth) = (view(b"vRTV", p), view(b"vDSV", p));
        assert_eq!(crate::descriptor::rtv_record(target.as_ptr() as u64).unwrap().resource, p.this());
        assert_eq!(crate::descriptor::dsv_record(depth.as_ptr() as u64).unwrap().resource, p.this());
    }

    pub(super) fn draw(l: This) {
        let f: extern "system" fn(This, u32, u32, u32, u32) = unsafe { std::mem::transmute(thin::table(false)[12]) };
        f(l, 3, 1, 0, 0);
    }

    /// The title releases an object right after the call that names it, for
    /// every such call: it lives until the call has been translated, and not
    /// a reference is left when the submission returns.
    #[test]
    fn an_object_released_after_its_call_lives_until_the_call_is_translated() {
        let _alone = alone();
        SEEN.set(Some(|_| {
            if ALIVE.get().is_some_and(|p| !p.freed()) {
                LOOKS.set(LOOKS.get() + 1);
            }
        }));
        let mut gone = Vec::new();
        for (name, call) in CALLS {
            let p = probe();
            let list = title_list();
            call(at(&list), p);
            draw(at(&list));
            p.release();
            ALIVE.set(Some(p));
            LOOKS.set(0);
            assert_eq!(thin::submitted(&[at(&list)]).len(), 1);
            if LOOKS.get() == 0 {
                gone.push(*name);
                continue;
            }
            assert!(p.freed_soon(), "{name}: a reference is left");
            assert!(!p.on_helper.load(SeqCst));
        }
        SEEN.set(None);
        assert!(gone.is_empty(), "freed before its call was translated: {gone:?}");
    }

    /// The same where the title resets the list instead: nothing is
    /// translated, and no reference is left. Also with the calls handed over
    /// already, and taken by a thread of ours meanwhile: the object goes on a
    /// title thread, at the next list begun.
    #[test]
    fn a_recording_let_go_gives_its_references_back() {
        let _alone = alone();
        SEEN.set(Some(|_| {}));
        let mut never = Vec::new();
        for handed in 0..3 {
            for (name, call) in CALLS {
                let p = probe();
                let mut list = title_list();
                call(at(&list), p);
                draw(at(&list));
                if p.taken.load(SeqCst) == 0 {
                    never.push(*name);
                    continue;
                }
                p.release();
                if handed > 0 {
                    list.thin.hand_over();
                }
                assert!(!p.freed(), "{name}: freed while its list is written");
                let recording = list.thin.recording.clone().unwrap();
                if handed == 2 {
                    assert!(recording.claim());
                    list.thin.begin(0, std::ptr::null());
                    std::thread::spawn(move || {
                        SEEN.set(Some(|_| {}));
                        thin::as_helper(0);
                        recording.run_guarded();
                    })
                    .join()
                    .unwrap();
                } else {
                    // (Taken out of the queue: no thread of ours runs here.)
                    recording.claim();
                    drop(recording);
                }
                list.thin.begin(0, std::ptr::null());
                assert!(p.freed_soon(), "{name}: a reference is left (handed {handed})");
                assert!(!p.on_helper.load(SeqCst), "{name}: freed on a thread that translates");
            }
        }
        SEEN.set(None);
        assert!(never.is_empty(), "no reference taken by: {never:?}");
    }

    /// A list released while it is written gives them back too, at the next
    /// list begun.
    #[test]
    fn a_list_released_gives_its_references_back() {
        let _alone = alone();
        let p = probe();
        let list = title_list();
        CALLS[0].1(at(&list), p);
        p.release();
        assert!(!p.freed(), "freed while its list is written");
        drop(list);
        drop(title_list());
        assert!(p.freed_soon());
    }

    /// A recording that ends 50 us after its submission began to wait is
    /// given to the submission at once, not at the wait's time limit.
    #[test]
    fn a_waiting_submission_is_told_when_its_list_is_done() {
        let _alone = alone();
        SEEN.set(Some(|_| {}));
        let mut late: Vec<Duration> = (0..200)
            .map(|_| {
                let mut list = title_list();
                draw(at(&list));
                list.thin.close();
                let recording = list.thin.recording.clone().unwrap();
                assert!(recording.claim());
                let go = Arc::new(AtomicBool::new(false));
                let helper = {
                    let go = go.clone();
                    std::thread::spawn(move || {
                        SEEN.set(Some(|_| {}));
                        while !go.load(Acquire) {
                            std::hint::spin_loop();
                        }
                        let from = Instant::now();
                        while from.elapsed() < Duration::from_micros(50) {
                            std::hint::spin_loop();
                        }
                        let ended = Instant::now();
                        recording.run_guarded();
                        ended
                    })
                };
                go.store(true, Release);
                assert_eq!(thin::submitted(&[at(&list)]).len(), 1);
                let back = Instant::now();
                back.saturating_duration_since(helper.join().unwrap())
            })
            .collect();
        SEEN.set(None);
        late.sort();
        let (median, p90) = (late[100], late[180]);
        eprintln!("told after {median:?} (median), {p90:?} (nine of ten)");
        assert!(median < Duration::from_micros(300), "told after {median:?} (median)");
    }

    /// A call is counted alike whether it is made at once or written down,
    /// and not again where it is made of the words.
    #[test]
    fn a_call_is_counted_once_and_alike_in_both_ways() {
        use crate::listcount as count;
        let _alone = alone();
        type Any = extern "system" fn(This, usize, usize, usize, usize, usize, usize, usize) -> usize;
        // SAFETY: every method's arguments are words, and nought is one each takes.
        let call = |f: *const (), l: This| unsafe { std::mem::transmute::<*const (), Any>(f) }(l, 0, 0, 0, 0, 0, 0, 0);
        // Not these: closes and resets, and those that take null for no call.
        let others = [9, 10, 137, 16, 83, 26, 51, 52];
        let (plain, thin) = (super::super::list_table(false), thin::table(false));
        let ours = boxed(0, std::ptr::null(), Made::Back);
        let title = title_list();
        count::take();
        for &(slot, _) in thin::MINE.iter().filter(|m| !others.contains(&m.0)) {
            count::counting(true);
            call(plain[slot], at(&ours));
            let at_once = count::take();
            call(thin[slot], at(&title));
            let written = count::take();
            count::counting(false);
            assert_eq!(at_once, written, "slot {slot}");
            assert!(at_once.iter().sum::<u64>() == 1 || plain[slot] == super::super::ignored_state as *const () || [33, 34].contains(&slot), "slot {slot}");
        }
        count::counting(true);
        thin::translate(at(&ours), &[thin::Plain::TOPOLOGY as u64 | 1 << 16, 4], &[], &AtomicBool::new(false), None);
        assert!(count::on());
        count::counting(false);
        assert_eq!(count::take(), [0; count::KINDS]);
    }

    /// The blocks a stream names that is never translated are found, among
    /// other calls, and freed with it.
    #[test]
    fn the_blocks_of_a_stream_not_translated_are_found() {
        let _alone = alone();
        let mut list = title_list();
        draw(at(&list));
        // SAFETY: the method's own arguments.
        let block: extern "system" fn(This, u32, u32) -> *mut u8 = unsafe { std::mem::transmute(thin::table(true)[148]) };
        assert!(!block(at(&list), 100, 16).is_null() && !block(at(&list), 200, 16).is_null());
        draw(at(&list));
        // SAFETY: made just now and not translated.
        let sizes: Vec<u64> = thin::uploads_in(&list.thin.unsaid().0).map(|u| unsafe { (*u).2 }).collect();
        assert_eq!(sizes, [100, 200]);
        list.thin.begin(0, std::ptr::null());
        assert_eq!(thin::uploads_in(&list.thin.unsaid().0).count(), 0);
    }

    /// A copy whose source's bytes are taken at the recording makes nobody
    /// wait: it is written down with the copy it reads, inside a rewrite of a
    /// global table too.
    #[test]
    #[ignore = "requires a D3D12 device"]
    fn a_copy_from_a_staging_buffer_makes_nobody_wait() {
        use crate::bufobj;
        let _alone = alone();
        thread_local!(static CALLS_SEEN: std::cell::Cell<u32> = const { std::cell::Cell::new(0) });
        SEEN.set(Some(|_| CALLS_SEEN.set(CALLS_SEEN.get() + 1)));
        let memory = vec![0u8; 4096];
        let start = memory.as_ptr() as usize;
        let list = title_list();
        // SAFETY: the method's own arguments.
        let copy: extern "system" fn(This, u64, u64, u64, u32) = unsafe { std::mem::transmute(thin::table(false)[60]) };
        draw(at(&list));
        // No buffer object: written down.
        copy(at(&list), 8, start as u64, 256, 0);
        assert_eq!(CALLS_SEEN.get(), 0);
        let object = bufobj::Object::new(start, 4096, 0, 0, bufobj::Heap::WcHeap, false, false);
        crate::shadow::register_object(object.clone());
        bufobj::created(&object);
        {
            let _rewrite = thin::Rewriting::begin();
            copy(at(&list), 8, start as u64, 256, 0);
        }
        assert_eq!(CALLS_SEEN.get(), 0);
        let written = list.thin.unsaid().0.len();
        assert!(written > 0);
        copy(at(&list), 8, start as u64, 256, 0);
        assert_eq!(CALLS_SEEN.get(), 0);
        assert!(list.thin.unsaid().0.len() > written);
        assert_eq!(list.thin.unsaid().1, 2, "both have the copy that is read");
        crate::wcheap::released(start, 0);
        SEEN.set(None);
    }

    /// A reference is not given back while the thread rewrites a global table.
    #[test]
    fn nothing_is_given_back_inside_a_rewrite() {
        let _alone = alone();
        SEEN.set(Some(|_| {}));
        let p = probe();
        let list = title_list();
        CALLS[0].1(at(&list), p);
        draw(at(&list));
        p.release();
        {
            let _rewrite = thin::Rewriting::begin();
            thin::submitted(&[at(&list)]);
            thin::let_go();
        }
        SEEN.set(None);
        // (Another test's list may have given it back since: then it is gone.)
        thin::let_go();
        assert!(p.freed_soon());
    }

    #[cfg(windows)]
    #[test]
    fn a_translating_thread_runs_at_the_job_threads_priority() {
        use windows::Win32::System::Threading::{GetCurrentThread, GetThreadPriority, THREAD_PRIORITY_HIGHEST};
        let priority = std::thread::spawn(|| {
            thin::as_helper(0);
            // SAFETY: the pseudo-handle of this thread.
            unsafe { GetThreadPriority(GetCurrentThread()) }
        })
        .join()
        .unwrap();
        assert_eq!(priority, THREAD_PRIORITY_HIGHEST.0);
    }
}
