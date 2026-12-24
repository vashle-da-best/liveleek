//! Where every thread of the process is, a thousand times a second
//! (`LARP_SAMPLE=1`; off unless asked for, and then nothing here runs): what
//! the processor lines cannot say, namely which function a thread is in,
//! what it waits on, and what the others did meanwhile. Written to a file
//! that `sample.py` reads, beside the crash log.
//!
//! # Why threads are stopped
//! Windows has three ways to sample without stopping a thread, and none
//! gives this:
//! - Event tracing (`EventTraceProperties` with the sampled profile and
//!   context switches, what Windows Performance Recorder uses) is the best
//!   one, but the kernel's events need an administrator or the right to
//!   profile the system. This runs without either.
//! - Thread profiling (`EnableThreadProfiling`) and `QueryThreadCycleTime`
//!   count, and do not say where. The second is used here to leave threads
//!   alone that have not run.
//! - `GetThreadWaitChain` says who holds a lock another waits for, but knows
//!   neither events, semaphores nor slim locks, which is what the title's
//!   and our frame threads wait on.
//!
//! So a thread is stopped as Microsoft's `SuspendThread` describes for
//! debuggers, for a few microseconds.
//!
//! # What is done while a thread is stopped
//! Three calls into the system and a look at the clock, nothing else:
//! `GetThreadContext`, `ReadProcessMemory` for the top of its stack,
//! `ResumeThread` ([`stop`]).
//! The stopped thread may hold any lock of the process (the heap's, the
//! loader's, the log's), so no lock is taken, nothing is allocated and
//! nothing can panic there. The walk up the stack is done on the copy after
//! the thread runs again ([`unwind`]), by tables noted before.
//!
//! No thread is left stopped:
//! - the resume follows the stop on every path;
//! - whoever ends threads or stops them itself (the process's exit, the
//!   crash dump, the stack dump) takes a [`Hold`] first, which waits until
//!   no thread is stopped and keeps it so;
//! - the writer resumes a thread that has stood for [`STUCK`] because this
//!   module's own thread was stopped or ended by someone else (a mod that
//!   places hooks stops every thread).
//!
//! What remains: code outside this program that stops this module's thread
//! in the few microseconds in which that has stopped the very thread that
//! does it, and stops the writer too. Sampling begins only after
//! [`FROM_FRAME`] frames, when mods and drivers have placed their hooks.
//!
//! Around the stop its priority is one step higher ([`Lifted`]), put back at
//! once. Were this module's thread ended just then, the step would stay; a
//! change of priority the thread makes itself in those microseconds is lost.
//!
//! # Threads that have not run
//! A thread at a system call whose cycle count has not moved still stands
//! there: it is not stopped again, and nothing is written. Being stopped
//! costs a waiting thread some cycles too, so a few cycles with the same
//! bytes on top of the stack count as standing as well.
//!
//! # Cost
//! Two figures, kept near one per cent by the time between two rounds
//! ([`next_period`]): how long the thread stopped most was stopped, which is
//! what a frame can feel, and this module's own processor time as a share of
//! all processors. Both are in the log and in the file. (`SuspendThread` only
//! asks; `GetThreadContext` returns once the thread has stopped, for which it
//! must have a processor. On a full machine that can take a time slice, in
//! which the thread is not held up by this but has no turn: see [`REACH`].)
//!
//! Neither figure shows what a stop does to a thread's turn. Where every
//! processor is taken, a thread that is let go may find its turn given to
//! another, and lose it again at each look: one that never rests was seen to
//! run from a tenth of its usual time to four times as much, for seconds, at
//! a cost of 0.8% by the first figure. The third figure in the log and in the
//! file is for that: how often a thread at work had hardly run since the look
//! before ([`Idled`]). Where it is high, how long they ran and waited is not to
//! be trusted, only what they did with the time they had. It is one figure for
//! all threads: a single one that keeps losing its turn hides among many that
//! do not, but the file's samples show it thread by thread. Nor does it show
//! the gain of a thread that keeps its turn from other programs' threads: only
//! processors to spare rule that out.

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use larp_core::marks::{self, counter};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::Diagnostics::Debug::{
    CONTEXT, CONTEXT_CONTROL_AMD64, CONTEXT_INTEGER_AMD64, GetThreadContext, ReadProcessMemory,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThreadId, GetThreadPriority, ResumeThread, SetThreadPriority, SuspendThread,
    THREAD_PRIORITY_HIGHEST, THREAD_PRIORITY_IDLE, THREAD_PRIORITY_NORMAL, THREAD_PRIORITY_TIME_CRITICAL,
};

mod unwind;
mod writer;

use unwind::{Image, Registers, Stack};

/// The title's frame from which on threads are sampled.
const FROM_FRAME: u64 = 300;
/// The most of a stack that is copied.
const COPY: usize = 24 << 10;
/// The callers kept of a sample.
const DEPTH: usize = 24;
/// The bytes on top of a waiting thread's stack that are compared.
const TOP: usize = 256;
/// Cycles that a thread at a system call may have run and still count as
/// standing there, if its stack is the same: what being stopped costs it.
const FEW: u64 = 60_000;
/// The least and the most time between two rounds, in the timer's 100 ns.
const PERIODS: (i64, i64) = (10_000, 200_000);
/// The share of a thread's time, and of all processors', that is aimed at.
const SHARE: f64 = 0.01;
/// Of the wait until a thread has stopped, what counts as its being stopped,
/// in microseconds: longer than an interrupt and a switch of threads take, the
/// thread had no processor (or was in a system call, and went on there).
const REACH: u64 = 30;
/// So long a stop is not one of ours any more.
const STUCK: Duration = Duration::from_millis(100);

/// What the sampler is told by the parts of the program it does not see.
#[derive(Clone, Copy)]
pub struct Sources {
    /// The title's frame begun last.
    pub frame: fn() -> u64,
    /// The threads that are sorted by what they do: id, group, and a title
    /// thread's entry in the title (else 0).
    pub groups: fn() -> Vec<(u32, &'static str, usize)>,
}

// ---------------------------------------------------------------- holding it off

/// How many want no thread stopped.
static HOLDS: AtomicU32 = AtomicU32::new(0);
/// Odd while a thread is stopped, or about to be.
static INSIDE: AtomicU64 = AtomicU64::new(0);
/// The thread stopped now, for the writer to resume should this one not.
static STOPPED: AtomicUsize = AtomicUsize::new(0);

/// While this lives, no thread is stopped by the sampler.
pub struct Hold(());

/// Waits until no thread is stopped by the sampler and keeps it so while the
/// result lives. Free where nothing is sampled. It takes no lock and
/// allocates nothing, so a crash handler may call it.
pub fn hold() -> Hold {
    HOLDS.fetch_add(1, Ordering::SeqCst);
    let mut tries = 0u32;
    while INSIDE.load(Ordering::SeqCst) & 1 == 1 && tries < 2000 {
        tries += 1;
        // SAFETY: a plain sleep.
        unsafe { windows_sys::Win32::System::Threading::Sleep(u32::from(tries > 100)) };
    }
    Hold(())
}

impl Hold {
    /// Nothing is sampled any more.
    pub fn for_good(self) {
        std::mem::forget(self);
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        HOLDS.fetch_sub(1, Ordering::SeqCst);
    }
}

/// `CONTEXT` is written with aligned stores.
#[repr(C, align(16))]
struct Aligned(CONTEXT);

/// What a stopped thread's place is read into; made once.
struct Seen {
    context: Aligned,
    copy: Box<[u8]>,
    /// Of `copy`, what was read.
    len: usize,
    /// When it had stopped, and how long it was held up, by the counter.
    at: u64,
    ticks: u64,
    /// The priority it has of its own.
    own: i32,
}

/// A thread above the priorities the title gives its own while this lives.
/// One that is let go again joins the queue behind all others of its
/// priority: on a machine that is full it would lose its turn (up to a time
/// slice, a hundred times what the stop itself takes), and one without a turn
/// first has to get one to be stopped at all, which holds up the whole round.
/// (One step is not enough: the title's recording threads are at the highest
/// ordinary priority themselves, and with 3 or 4 busy threads there beside 4
/// processors the looks fell from about 500 a second to 2 to 17.)
///
/// It is put back some microseconds before the thread runs again. To wait for
/// that was tried and did not keep a thread's turn on a full machine either.
struct Lifted(Option<(HANDLE, i32)>);

impl Lifted {
    /// With `own`, the thread's priority as it was.
    fn new(thread: HANDLE, own: i32) -> Lifted {
        #[cfg(test)]
        if tests::NOT_LIFTED.load(Ordering::Relaxed) {
            return Lifted(None);
        }
        // SAFETY: a handle that may do this; plain calls.
        unsafe {
            // (Those at the time-critical one already need nothing. The
            // driver's background threads are at the idle one: left there,
            // each look waited up to 4.5 s for one of them to get a turn.)
            let may = (THREAD_PRIORITY_IDLE..=THREAD_PRIORITY_HIGHEST).contains(&own);
            Lifted((may && SetThreadPriority(thread, THREAD_PRIORITY_TIME_CRITICAL) != 0).then_some((thread, own)))
        }
    }
}

impl Drop for Lifted {
    fn drop(&mut self) {
        if let Some((thread, own)) = self.0 {
            // SAFETY: as above.
            unsafe { SetThreadPriority(thread, own) };
        }
    }
}

/// Stops `thread` (not this one), reads its registers and the top of its
/// stack (which ends at `end`) and lets it run again. False: it was not
/// stopped (it ended, or someone holds the sampler off).
///
/// Between the stop and the resume there are system calls only, of
/// functions this program was bound to at its start.
fn stop(thread: HANDLE, end: u64, seen: &mut Seen) -> bool {
    INSIDE.fetch_add(1, Ordering::SeqCst);
    if HOLDS.load(Ordering::SeqCst) != 0 {
        INSIDE.fetch_add(1, Ordering::SeqCst);
        return false;
    }
    STOPPED.store(thread as usize, Ordering::SeqCst);
    // SAFETY: a plain query.
    seen.own = unsafe { GetThreadPriority(thread) };
    let lifted = Lifted::new(thread, seen.own);
    seen.context.0.ContextFlags = CONTEXT_CONTROL_AMD64 | CONTEXT_INTEGER_AMD64;
    let asked = counter();
    let mut stood = asked;
    let mut read = 0usize;
    // SAFETY: a handle that may do this, and outputs of the right kind that
    // were made before; the read goes through the system, which gives what
    // there is where the memory ends.
    let known = unsafe {
        if SuspendThread(thread) == u32::MAX {
            false
        } else {
            let known = GetThreadContext(thread, &mut seen.context.0) != 0;
            stood = counter();
            if known {
                let rsp = seen.context.0.Rsp;
                let want = match end.wrapping_sub(rsp) as usize {
                    left @ 1..=0x400_0000 => left.min(COPY),
                    _ => 4096, // on a stack that is not its own
                };
                ReadProcessMemory(GetCurrentProcess(), rsp as *const c_void, seen.copy.as_mut_ptr().cast(), want, &mut read);
            }
            ResumeThread(thread);
            known
        }
    };
    drop(lifted);
    seen.at = stood;
    seen.ticks = counter().wrapping_sub(stood) + stood.wrapping_sub(asked).min(second() * REACH / 1_000_000);
    seen.len = read.min(seen.copy.len());
    STOPPED.store(0, Ordering::SeqCst);
    INSIDE.fetch_add(1, Ordering::SeqCst);
    known
}

/// The writer's look, `last` being what it returned before: a thread that
/// has stood since then is let go.
fn rescue(last: (u64, u32)) -> (u64, u32) {
    let now = INSIDE.load(Ordering::SeqCst);
    if now & 1 == 0 || now != last.0 {
        return (now, 0);
    }
    if u128::from(last.1) * writer::LOOK.as_millis() < STUCK.as_millis() {
        return (now, last.1 + 1);
    }
    let thread = STOPPED.load(Ordering::SeqCst);
    if thread != 0 {
        // SAFETY: the sampler's own handle, which only it closes, and it
        // stands inside `stop`. A thread that is not stopped stays as it is.
        let before = unsafe { ResumeThread(thread as HANDLE) };
        if before != 0 && before != u32::MAX {
            tracing::warn!("sampling: a thread stood for {} ms because the sampler was stopped itself; it runs again", STUCK.as_millis());
        }
    }
    (now, 0)
}

// ---------------------------------------------------------------- what goes to the file

/// The file's first bytes.
const MAGIC: &[u8; 8] = b"LRPSMP01";

/// The kinds of the file's records: a kind, a byte free, how many bytes
/// follow (16 bits), and those.
#[derive(Clone, Copy)]
#[repr(u8)]
enum Kind {
    Header = b'H',
    Image = b'M',
    Thread = b'T',
    Ended = b'E',
    Round = b'R',
    Sample = b'S',
    Chain = b'C',
    ChainsAnew = b'N',
    Mark = b'K',
    Cost = b'P',
}

/// A record being put together, without the heap.
struct Record {
    bytes: [u8; 256],
    len: usize,
}

impl Record {
    fn new(kind: Kind) -> Record {
        let mut bytes = [0; 256];
        bytes[0] = kind as u8;
        Record { bytes, len: 4 }
    }

    fn put(mut self, bytes: &[u8]) -> Self {
        if let Some(to) = self.bytes.get_mut(self.len..self.len + bytes.len()) {
            to.copy_from_slice(bytes);
            self.len += bytes.len();
        }
        self
    }

    fn done(&mut self) -> &[u8] {
        let len = (self.len - 4) as u16;
        self.bytes[2..4].copy_from_slice(&len.to_le_bytes());
        &self.bytes[..self.len]
    }
}

const FREE: u8 = 0;
const FILLING: u8 = 1;
const FULL: u8 = 2;
const CHUNKS: usize = 16;
const CHUNK: usize = 1 << 20;

/// A piece of the fixed memory between the sampler, which fills it, and the
/// writer, which empties it: whose it is, is its state.
struct Chunk {
    state: AtomicU8,
    len: AtomicUsize,
    bytes: std::cell::UnsafeCell<Box<[u8]>>,
}

// SAFETY: the bytes are the sampler's while `FILLING` or `FREE` and the
// writer's while `FULL`; each hands them on with a release store.
unsafe impl Sync for Chunk {}

/// A thread to be sampled, as the writer found it.
struct Newcomer {
    number: u16,
    /// The sampler's, which closes it.
    handle: usize,
    /// Where its stack ends (its highest address).
    end: u64,
}

/// What the two threads share.
struct Shared {
    sources: Sources,
    chunks: Vec<Chunk>,
    /// Threads come and gone; the sampler only tries for it.
    inbox: Mutex<Inbox>,
    /// The images threads may stand in, each kept loaded, in the order found.
    images: Mutex<Vec<Image>>,
    image_count: AtomicUsize,
    /// The writer's own thread id and the sampler's.
    own: [AtomicU32; 2],
    /// The file is full, or could not be written: the sampler ends.
    ended: AtomicBool,
    /// Per second, for the log: rounds, samples, most stopped and own time in
    /// millionths, the time between rounds in microseconds, samples lost,
    /// threads at work that had hardly run in millionths.
    said: [AtomicU64; 7],
}

#[derive(Default)]
struct Inbox {
    new: Vec<Newcomer>,
    gone: Vec<u16>,
}

// ---------------------------------------------------------------- the sampler

/// A thread as the sampler knows it.
struct Known {
    number: u16,
    handle: usize,
    end: u64,
    /// Its cycles when it was sampled last, and when it was looked at last.
    sampled: u64,
    cycles: u64,
    /// It stood at a system call, with these bytes on top of its stack.
    stands: bool,
    top: (u64, [u8; TOP]),
    /// How long it was stopped since the last account.
    stopped: u64,
}

/// Where the sampler writes: the chunk in hand.
struct Out<'a> {
    chunks: &'a [Chunk],
    at: usize,
    len: usize,
    began: u64,
    lost: u64,
}

impl Out<'_> {
    /// Adds a whole record; one that finds no room is lost and counted. Never
    /// called while a thread is stopped, though it neither waits nor
    /// allocates.
    fn add(&mut self, record: &[u8]) {
        if self.len + record.len() > CHUNK {
            self.hand_over();
        }
        let chunk = &self.chunks[self.at];
        if self.len == 0 {
            if chunk.state.load(Ordering::Acquire) != FREE {
                self.lost += 1;
                return;
            }
            chunk.state.store(FILLING, Ordering::Relaxed);
            self.began = counter();
        }
        // SAFETY: the chunk is ours until handed over, and has the room.
        unsafe {
            let to = (*chunk.bytes.get()).as_mut_ptr().add(self.len);
            to.copy_from_nonoverlapping(record.as_ptr(), record.len());
        }
        self.len += record.len();
    }

    fn hand_over(&mut self) {
        if self.len == 0 {
            return;
        }
        let chunk = &self.chunks[self.at];
        chunk.len.store(self.len, Ordering::Relaxed);
        chunk.state.store(FULL, Ordering::Release);
        self.at = (self.at + 1) % self.chunks.len();
        self.len = 0;
    }
}

/// The callers' chains written so far, by their hash: a sample names its
/// chain by its place here. Emptied when three quarters are taken.
struct Chains {
    hashes: Box<[u64]>,
    taken: usize,
}

const CHAINS: usize = 1 << 16;

impl Chains {
    /// The chain's place, and whether it is new.
    fn place(&mut self, chain: &[u64]) -> (u32, bool) {
        let mut hash = 0x9E37_79B9_7F4A_7C15u64 ^ chain.len() as u64;
        for &a in chain {
            hash = (hash ^ a).wrapping_mul(0xFF51_AFD7_ED55_8CCD);
            hash ^= hash >> 32;
        }
        let hash = hash | 1;
        let mut i = hash as usize >> 8;
        loop {
            i %= CHAINS;
            match self.hashes[i] {
                0 => {
                    self.hashes[i] = hash;
                    self.taken += 1;
                    return (i as u32, true);
                }
                h if h == hash => return (i as u32, false),
                _ => i += 1,
            }
        }
    }
}

/// The time to the next round after a second in which the thread stopped
/// most was stopped for `stopped` of its time and the sampler ran for `own`
/// of all processors' time.
fn next_period(period: i64, stopped: f64, own: f64) -> i64 {
    let cost = stopped.max(own) / SHARE;
    let to = if cost > 1.0 {
        period as f64 * cost.min(4.0)
    } else if cost < 0.7 {
        period as f64 * cost.max(0.5) / 0.85
    } else {
        period as f64
    };
    // (The timer ends on the system's half milliseconds.)
    ((to / 5_000.0).round() as i64 * 5_000).clamp(PERIODS.0, PERIODS.1)
}

fn cycles_of(thread: usize) -> u64 {
    let mut cycles = 0;
    // SAFETY: a thread's handle and an output of the right kind.
    unsafe { windows_sys::Win32::System::WindowsProgramming::QueryThreadCycleTime(thread as HANDLE, &mut cycles) };
    cycles
}

/// The time stamp counter, which cycles are counted in.
fn stamp() -> u64 {
    // SAFETY: every processor this program runs on has it.
    unsafe { std::arch::x86_64::_rdtsc() }
}

/// Threads at work when looked at, and those of them that were at work at the
/// next look too and had run no longer in between than the stop itself takes:
/// they had no processor. (One that waits is at a system call. Those below the
/// ordinary priority are left out: they are meant to go without.)
#[derive(Default)]
struct Idled {
    looks: u64,
    idled: u64,
}

impl Idled {
    fn add(&mut self, own: i32, ran: bool) {
        if own >= THREAD_PRIORITY_NORMAL {
            self.looks += 1;
            self.idled += u64::from(!ran);
        }
    }

    /// The share since the last call.
    fn take(&mut self) -> f64 {
        let Idled { looks, idled } = std::mem::take(self);
        idled as f64 / looks.max(1) as f64
    }
}

struct Sampler<'a> {
    shared: &'a Shared,
    out: Out<'a>,
    chains: Chains,
    known: Vec<Known>,
    images: Vec<Image>,
    seen: Seen,
    marks_read: u64,
    idled: Idled,
}

impl Sampler<'_> {
    /// Threads come and gone, and images found since the last round.
    fn news(&mut self) {
        if let Ok(mut inbox) = self.shared.inbox.try_lock() {
            for new in inbox.new.drain(..) {
                self.known.push(Known {
                    number: new.number,
                    handle: new.handle,
                    end: new.end,
                    sampled: 0,
                    cycles: 0,
                    stands: false,
                    top: (0, [0; TOP]),
                    stopped: 0,
                });
            }
            for gone in inbox.gone.drain(..) {
                if let Some(i) = self.known.iter().position(|k| k.number == gone) {
                    let known = self.known.swap_remove(i);
                    // SAFETY: the sampler's handle, closed once.
                    unsafe { CloseHandle(known.handle as HANDLE) };
                }
            }
        }
        if self.shared.image_count.load(Ordering::Acquire) != self.images.len()
            && let Ok(images) = self.shared.images.try_lock()
        {
            self.images.clone_from(&images);
            self.images.sort_unstable_by_key(|i| i.base);
        }
    }

    /// Looks at every thread once.
    fn round(&mut self, turn: usize) {
        let began = counter();
        let n = self.known.len();
        let mut samples = 0u16;
        for i in 0..n {
            // (Another first each time: the first are nearer to the timer's
            // tick, on which sleeping threads wake.)
            if self.look((i + turn) % n, began) {
                samples += 1;
            }
        }
        let mut lost = 0;
        let out = &mut self.out;
        lost += marks::take(&mut self.marks_read, |at, what, value, thread| {
            out.add(Record::new(Kind::Mark).put(&at.to_le_bytes()).put(&[what]).put(&value.to_le_bytes()).put(&thread.to_le_bytes()).done());
        });
        self.out.lost += lost;
        let took = counter() - began;
        let frame = (self.shared.sources.frame)() as u32;
        self.out.add(
            Record::new(Kind::Round)
                .put(&began.to_le_bytes())
                .put(&(took as u32).to_le_bytes())
                .put(&frame.to_le_bytes())
                .put(&samples.to_le_bytes())
                .done(),
        );
        if self.out.len > 0 && counter() - self.out.began > second() / 2 {
            self.out.hand_over();
        }
    }

    /// One thread: nothing if it still stands where it was seen last, else a
    /// sample. Whether there was one.
    fn look(&mut self, i: usize, began: u64) -> bool {
        let known = &mut self.known[i];
        let cycles = cycles_of(known.handle);
        let ran = cycles.wrapping_sub(known.cycles);
        if known.stands && (ran == 0 || ran < FEW && same_top(known)) {
            known.cycles = cycles;
            return false;
        }
        known.cycles = cycles;
        if !stop(known.handle as HANDLE, known.end, &mut self.seen) {
            return false;
        }
        known.stopped += self.seen.ticks;
        let c = &self.seen.context.0;
        let at = Registers {
            rip: c.Rip,
            general: [
                c.Rax, c.Rcx, c.Rdx, c.Rbx, c.Rsp, c.Rbp, c.Rsi, c.Rdi, c.R8, c.R9, c.R10, c.R11, c.R12, c.R13, c.R14, c.R15,
            ],
        };
        let copy = &self.seen.copy[..self.seen.len];
        let stood = std::mem::replace(&mut known.stands, unwind::at_system_call(&self.images, at.rip) && copy.len() >= TOP);
        if known.sampled != 0 && !stood {
            let ran = known.stands || cycles.wrapping_sub(known.sampled) > 2 * FEW;
            self.idled.add(self.seen.own, ran);
        }
        if known.stands {
            known.top.0 = c.Rsp;
            known.top.1.copy_from_slice(&copy[..TOP]);
        }
        let mut chain = [0u64; DEPTH];
        let depth = unwind::walk(&self.images, Stack { at: c.Rsp, bytes: copy }, at, &mut chain);
        let (place, new) = self.chains.place(&chain[..depth]);
        if new {
            let mut record = Record::new(Kind::Chain).put(&place.to_le_bytes());
            for a in &chain[..depth] {
                record = record.put(&a.to_le_bytes());
            }
            self.out.add(record.done());
        }
        let after = (self.seen.at.saturating_sub(began) as f64 * 1e6 / second() as f64).min(65_535.0) as u16;
        let ran = ((cycles.wrapping_sub(known.sampled)) >> 4).min(u64::from(u32::MAX)) as u32;
        let first = known.sampled == 0;
        known.sampled = cycles;
        // A system call's first argument: what is waited for or signalled.
        let argument = if known.stands { [c.Rcx, c.R10] } else { [0; 2] };
        self.out.add(
            Record::new(Kind::Sample)
                .put(&known.number.to_le_bytes())
                .put(&[u8::from(known.stands) | u8::from(first) << 1, 0])
                .put(&after.to_le_bytes())
                .put(&[0; 2])
                .put(&(if first { 0 } else { ran }).to_le_bytes())
                .put(&place.to_le_bytes())
                .put(&at.rip.to_le_bytes())
                .put(&argument[0].to_le_bytes())
                .put(&argument[1].to_le_bytes())
                .done(),
        );
        if self.chains.taken > CHAINS * 3 / 4 {
            self.chains.hashes.fill(0);
            self.chains.taken = 0;
            self.out.add(Record::new(Kind::ChainsAnew).done());
        }
        true
    }
}

/// Whether the bytes on top of a standing thread's stack are as they were.
/// (Read while it may run: the system copies what is there, and a thread
/// that ran on has other bytes there or gets another look.)
fn same_top(known: &Known) -> bool {
    let mut now = [0u8; TOP];
    let mut read = 0;
    // SAFETY: a read through the system, which fails where nothing is.
    let ok = unsafe {
        ReadProcessMemory(GetCurrentProcess(), known.top.0 as *const c_void, now.as_mut_ptr().cast(), TOP, &mut read)
    };
    ok != 0 && read == TOP && now == known.top.1
}

/// The counter's ticks in a second.
fn second() -> u64 {
    static TICKS: OnceLock<u64> = OnceLock::new();
    *TICKS.get_or_init(|| {
        let mut ticks = 0;
        // SAFETY: an output of the right kind.
        unsafe { windows_sys::Win32::System::Performance::QueryPerformanceFrequency(&mut ticks) };
        (ticks as u64).max(1)
    })
}

/// A timer of this thread's that ends on the system's half milliseconds.
struct Timer(HANDLE);

impl Timer {
    fn new() -> Timer {
        use windows_sys::Win32::System::Threading::{CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW, TIMER_ALL_ACCESS};
        // SAFETY: a plain call; a refusal is a null handle.
        Timer(unsafe {
            CreateWaitableTimerExW(std::ptr::null(), std::ptr::null(), CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS)
        })
    }

    fn wait(&self, period: i64) {
        use windows_sys::Win32::System::Threading::{INFINITE, SetWaitableTimerEx, WaitForSingleObject};
        // (A little less, so that it ends on the tick and not on the next.)
        let due = -(period - 2_500);
        // SAFETY: this thread's timer, set and waited for by it alone.
        let set = !self.0.is_null()
            && unsafe { SetWaitableTimerEx(self.0, &due, 0, None, std::ptr::null(), std::ptr::null(), 0) } != 0
            && unsafe { WaitForSingleObject(self.0, INFINITE) } == 0;
        if !set {
            std::thread::sleep(Duration::from_micros(period as u64 / 10));
        }
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: ours, closed once.
            unsafe { CloseHandle(self.0) };
        }
    }
}

fn sampler(shared: &Shared) {
    use windows_sys::Win32::System::Threading::GetCurrentThread;
    // Above every thread it stops: one that is preempted meanwhile would
    // leave a thread standing for a whole time slice.
    // SAFETY: this thread's own priority and id.
    unsafe {
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
        shared.own[0].store(GetCurrentThreadId(), Ordering::Release);
    }
    let timer = Timer::new();
    while (shared.sources.frame)() < FROM_FRAME {
        std::thread::sleep(Duration::from_millis(100));
        if shared.ended.load(Ordering::Relaxed) {
            return;
        }
    }
    marks::listen(true);
    // SAFETY: zeroed is a valid CONTEXT.
    let context = Aligned(unsafe { std::mem::zeroed() });
    let mut s = Sampler {
        shared,
        out: Out { chunks: &shared.chunks, at: 0, len: 0, began: 0, lost: 0 },
        chains: Chains { hashes: vec![0; CHAINS].into_boxed_slice(), taken: 0 },
        known: Vec::with_capacity(1024),
        images: Vec::with_capacity(1024),
        seen: Seen { context, copy: vec![0; COPY].into_boxed_slice(), len: 0, at: 0, ticks: 0, own: 0 },
        marks_read: 0,
        idled: Idled::default(),
    };
    let processors = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
    // SAFETY: the calling thread's own pseudo-handle, used by it alone.
    let me = unsafe { GetCurrentThread() } as usize;
    let mut period = 2 * PERIODS.0;
    let (mut since, mut stamped, mut own) = (counter(), stamp(), cycles_of(me));
    let (mut rounds, mut lost) = (0u64, 0);
    let mut turn = 0usize;
    while !shared.ended.load(Ordering::Relaxed) {
        timer.wait(period);
        if HOLDS.load(Ordering::SeqCst) != 0 {
            continue;
        }
        s.news();
        s.round(turn);
        turn = turn.wrapping_add(7);
        rounds += 1;
        let now = counter();
        if now - since < second() {
            continue;
        }
        let most = s.known.iter_mut().map(|k| (std::mem::take(&mut k.stopped), k.number)).max().unwrap_or((0, 0));
        let stopped = most.0 as f64 / (now - since) as f64;
        let (stamp_now, own_now) = (stamp(), cycles_of(me));
        let used = (own_now - own) as f64 / (stamp_now - stamped).max(1) as f64;
        let idled = s.idled.take();
        s.out.add(
            Record::new(Kind::Cost)
                .put(&now.to_le_bytes())
                .put(&stamp_now.to_le_bytes())
                .put(&(period as u32).to_le_bytes())
                .put(&(rounds as u32).to_le_bytes())
                .put(&(stopped as f32).to_le_bytes())
                .put(&(used as f32).to_le_bytes())
                .put(&most.1.to_le_bytes())
                .put(&(s.known.len() as u16).to_le_bytes())
                .put(&((s.out.lost - lost) as u32).to_le_bytes())
                .put(&(idled as f32).to_le_bytes())
                .done(),
        );
        for (to, value) in shared.said.iter().zip([
            rounds,
            s.known.len() as u64,
            (stopped * 1e6) as u64,
            (used * 1e6) as u64,
            period as u64 / 10,
            s.out.lost,
            (idled * 1e6) as u64,
        ]) {
            to.store(value, Ordering::Relaxed);
        }
        period = next_period(period, stopped, used / processors);
        (since, stamped, own, rounds, lost) = (now, stamp_now, own_now, 0, s.out.lost);
    }
    marks::listen(false);
    s.out.hand_over();
}

// ---------------------------------------------------------------- starting it

/// `LARP_SAMPLE`: samples the threads from the title's 300th frame on, into
/// a new file in `folder`. Nothing at all without it.
pub fn start(folder: &Path, sources: Sources) {
    if !larp_core::switch::on("LARP_SAMPLE") {
        return;
    }
    let seconds = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let file = folder.join(format!("samples-{seconds}-{}.lsmp", std::process::id()));
    match begin(&file, sources) {
        Ok(_) => tracing::info!(
            "sampling: every thread's place from the title's frame {FROM_FRAME} on, to {} (LARP_SAMPLE=1); this costs about a \
             hundredth of a thread's time: not for play, and not for comparing frame rates",
            file.display()
        ),
        Err(e) => tracing::warn!("sampling: LARP_SAMPLE=1, but {} cannot be written ({e}); nothing is sampled", file.display()),
    }
}

/// Starts the two threads; they end once `ended` is set.
fn begin(file: &PathBuf, sources: Sources) -> std::io::Result<std::sync::Arc<Shared>> {
    let to = std::fs::File::create(file)?;
    let chunk = || Chunk {
        state: AtomicU8::new(FREE),
        len: AtomicUsize::new(0),
        bytes: std::cell::UnsafeCell::new(vec![0; CHUNK].into_boxed_slice()),
    };
    let shared = std::sync::Arc::new(Shared {
        sources,
        chunks: (0..CHUNKS).map(|_| chunk()).collect(),
        inbox: Mutex::default(),
        images: Mutex::default(),
        image_count: AtomicUsize::new(0),
        own: [const { AtomicU32::new(0) }; 2],
        ended: AtomicBool::new(false),
        said: [const { AtomicU64::new(0) }; 7],
    });
    let theirs = shared.clone();
    std::thread::Builder::new().name("larp-sampler".into()).spawn(move || sampler(&theirs))?;
    let theirs = shared.clone();
    let writer = std::thread::Builder::new().name("larp-sample-writer".into()).spawn(move || writer::run(&theirs, to));
    if let Err(e) = writer {
        shared.ended.store(true, Ordering::Release);
        return Err(e);
    }
    Ok(shared)
}

#[cfg(test)]
mod tests;
