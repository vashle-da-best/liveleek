//! A wave's longest tasks taken first (`LARP_SUBRENDER_LPT`, 2 by default).
//!
//! The recording threads take a wave's tasks off one queue, first in, first
//! out, in the order of the list. The lighting ([`LIGHTING`]) is one task
//! and the longest, and stands near the list's end: measured in heavy
//! scenes it began 16 ms into a wave of 43 and ended it. Longest task first
//! is the usual order for such work. Here a thread that takes a task looks
//! whether one of the wanted ones is in the queue and moves it to the front:
//! - `1`: the lighting;
//! - `2`, the default: the lighting, then the scene and its water
//!   ([`SCENE`]). In flights of one scene each 3 to 7 ms a frame less than
//!   the title's order, 23 pictures compared alike;
//! - `3`: then the first half of the batches drawn into the g-buffer as well
//!   ([`BATCHES`]), the next to end a wave once the lighting is short.
//!
//! What stays as it is: the tasks, their places and page budgets, and the
//! order in which the render thread sends their lists, which is the list's.
//! Each task counts its uses of a texture anew (`run_task` raises the
//! context's number), so a context may record a later task before an earlier
//! one.
//!
//! **Where**: in place of the lock call of the threads' loop ([`LOCK`]):
//! the title's lock is taken, then the queue is changed while it is held,
//! then the title takes the front of it and unlocks, all as written. Nothing
//! is called with the lock held and nothing is waited for. The threads are
//! woken at a wave's first task and the rest is queued while they run, so a
//! wanted task is moved by the first take after it is there.
//!
//! **What a moved task may wait for**, by the title's code:
//! - its phase's culling job, before it begins: it is moved only if there is
//!   none or it is done (the job's word is negative, `0x80000000` added);
//! - a page of command memory. Tasks with few unfinished ones before them
//!   have pages of their own; taken in the list's order every running task
//!   is such a one, a moved one is not, and lives on the pages that belong
//!   to none ([`FREE_PAGES`]) until its turn is near. It is moved only while
//!   there are [`PAGES`] of them beside what a task moved before it has yet
//!   to take of its own [`PAGES`] (both are moved in a wave's first moment,
//!   before either has used one). A task that takes more than that can still
//!   use them up: the lighting stands at that many, and so do the batches,
//!   the scene does not;
//! - to be the next to be sent, if it holds more than half of the first
//!   place's pages. Then its thread stands until all before it are sent.
//!
//! Both of the last end when the tasks before it are done, so the other
//! threads must be able to do those: there are always [`SPARE`] more threads
//! than tasks moved. Those take the rest in the list's order, so the first
//! unfinished task is always on one of them, and the title lets that one go
//! on. How often a task waits is in the processor lines ([`super::waves`]).
//!
//! What the batches' task (title+0x16EF290) reads and writes on the processor
//! was followed through its direct calls, seven levels deep: its own data
//! (title+0x8406348 to +0x8420808) is touched by no other task but the one of
//! the second half (37), which stands behind it in the list; what else it
//! shares are caches that the tasks beside it use at the same time already.
//! The table at title+0x999B440, which has no lock, is only read: the code
//! that would put an entry in runs after the same key was found. (Calls
//! through pointers were not followed.)
//!
//! **On any doubt** (a place out of the list's order, a task of no known
//! kind, two of a wanted kind, too many, too few threads) the rest of that
//! wave is left in the title's order and counted. The end of a wave (an
//! empty entry for each thread) is never passed.

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use super::waves;

/// The phases that can be wanted, in the order they are moved.
const LIGHTING: u32 = 1;
const SCENE: u32 = 11;
const BATCHES: u32 = 78;
pub(super) const WANTED: [u32; 3] = [LIGHTING, SCENE, BATCHES];

/// Threads that keep to the list's order beside the ones with a moved task.
const SPARE: u32 = 4;
/// Pages that belong to no task and must be free when one is moved: more
/// than half of the first place's (6 of the title's 28), which is what the
/// lighting can hold before it waits for its turn to be sent.
const PAGES: u32 = 4;

/// In the recording threads' loop, with a task taken off the semaphore:
/// `lock(queue)`, before the front is read.
const LOCK: (usize, [u8; 5]) = (0x43C_42AC, [0xE8, 0x8F, 0x73, 0xAD, 0x00]);
const TAKE_LOCK: usize = 0x4E9_B640;
/// The queue: 128 entries, the last read, the last written, how many.
const RING: usize = 0x9C3_BA30;
const WRITTEN: usize = 0x9C3_BE48;
const READ: usize = 0x9C3_BE4C;
const COUNT: usize = 0x9C3_BE50;
const ENTRIES: u32 = 128;
/// A wave's tasks by their place in the list: the phase first, its id at 8.
pub(super) const TASKS: usize = 0x9C3_BE60;
pub(super) const TASK: usize = 0x30;
pub(super) const ID: usize = 8;
/// Of a task: a byte, not 0 when it has ended (what it did not use of its
/// pages is given back then); and its page budget: how many pages it may use
/// in the low byte (those of its place, and those it took of the ones that
/// belong to none), in the next how many it uses.
const ENDED: usize = 0x20;
pub(super) const BUDGET: usize = 0x28;
/// The recording threads of this wave.
const THREADS: usize = 0x9C3_D7DC;
/// Pages of command memory that belong to no task.
pub(super) const FREE_PAGES: usize = 0x9C3_D7EC;
/// A task of a kind from here on is of none known.
const KINDS: u32 = 256;

/// The code all this was read from. (None of it is an instruction that
/// `recording_threads` changes, nor a call that `waves` does.)
pub(super) const CODE: [(usize, &[u8]); 15] = [
    // A thread takes a task: lock, the next place (128: 0), the entry, one
    // less, unlock; without one the wave is over; the phase's job, and the
    // wait for it if its word was not negative.
    (
        0x43C_42A9,
        &[
            0x48, 0x89, 0xD9, 0xE8, 0x8F, 0x73, 0xAD, 0x00, 0x8B, 0x05, 0x95, 0x7B, 0x87, 0x05, 0xFF, 0xC0, 0x89, 0x05, 0x8D,
            0x7B, 0x87, 0x05, 0x3D, 0x80, 0x00, 0x00, 0x00, 0x74, 0x5C, 0x8B, 0x05, 0x80, 0x7B, 0x87, 0x05, 0x48, 0x89, 0xD9,
            0x48, 0x98, 0x4C, 0x8B, 0x74, 0xC5, 0x00, 0xFF, 0x0D, 0x74, 0x7B, 0x87, 0x05, 0xE8, 0x4F, 0x73, 0xAD, 0x00, 0x4D,
            0x85, 0xF6, 0x74, 0x5C, 0x49, 0x8B, 0x06, 0x48, 0x8B, 0x30, 0x48, 0x85, 0xF6, 0x74, 0x05, 0xF0, 0xFF, 0x06, 0x7F,
            0x38,
        ],
    ),
    (0x43C_4322, &[0xC7, 0x05, 0x20, 0x7B, 0x87, 0x05, 0x00, 0x00, 0x00, 0x00, 0xEB, 0x98]),
    // The loop's queue and ring: lea rbx; lea rbp.
    (0x43C_4207, &[0x48, 0x8D, 0x1D, 0x22, 0x7C, 0x87, 0x05, 0x48, 0x8D, 0x2D, 0x1B, 0x78, 0x87, 0x05]),
    // The render thread's task: 0x30 for each before it, from TASKS on.
    (
        0x43C_3C29,
        &[0x4C, 0x8D, 0x34, 0x40, 0x48, 0x89, 0xF9, 0x48, 0x8D, 0x05, 0x29, 0x82, 0x87, 0x05, 0x49, 0xC1, 0xE6, 0x04, 0x49, 0x01, 0xC6],
    ),
    // Made: the phase, and its id.
    (0x55C_C030, &[0x48, 0x89, 0x11]),
    (0x55C_C040, &[0x8B, 0x42, 0x1C]),
    (0x55C_C048, &[0x89, 0x41, 0x08]),
    // Not ended, no pages: mov byte [rcx + 0x20], 0; mov dword [rcx + 0x28], 0.
    (0x55C_C04D, &[0xC6, 0x41, 0x20, 0x00, 0xC7, 0x41, 0x28, 0x00, 0x00, 0x00, 0x00]),
    // Ended: mov byte [rsi + 0x20], 1.
    (0x4DE_B5B6, &[0xC6, 0x46, 0x20, 0x01]),
    // Queued: the next place (128: 0), the entry, one more.
    (
        0x43C_3C8D,
        &[
            0x8B, 0x05, 0xB5, 0x81, 0x87, 0x05, 0xFF, 0xC0, 0x89, 0x05, 0xAD, 0x81, 0x87, 0x05, 0x3D, 0x80, 0x00, 0x00, 0x00,
            0x0F, 0x84, 0x65, 0x03, 0x00, 0x00, 0x8B, 0x05, 0x9C, 0x81, 0x87, 0x05, 0x48, 0x8D, 0x0D, 0x7D, 0x7D, 0x87, 0x05,
            0x48, 0x98, 0x4C, 0x89, 0x34, 0xC1, 0x48, 0x89, 0xD9, 0x8B, 0x05, 0x86, 0x81, 0x87, 0x05, 0xFF, 0x05, 0x88, 0x81,
            0x87, 0x05,
        ],
    ),
    (0x43C_400B, &[0xC7, 0x05, 0x33, 0x7E, 0x87, 0x05, 0x00, 0x00, 0x00, 0x00, 0xE9, 0x8C, 0xFC, 0xFF, 0xFF]),
    // The same with an empty entry, for each thread at a wave's end.
    (
        0x43C_3B57,
        &[
            0x8B, 0x05, 0xEB, 0x82, 0x87, 0x05, 0xFF, 0xC0, 0x89, 0x05, 0xE3, 0x82, 0x87, 0x05, 0x3D, 0x80, 0x00, 0x00, 0x00,
            0x0F, 0x84, 0x86, 0x00, 0x00, 0x00, 0x8B, 0x05, 0xD2, 0x82, 0x87, 0x05, 0x48, 0x8D, 0x0D, 0xB3, 0x7E, 0x87, 0x05,
            0x48, 0x98, 0x48, 0xC7, 0x04, 0xC1, 0x00, 0x00, 0x00, 0x00, 0x48, 0x89, 0xD9, 0x8B, 0x05, 0xB8, 0x82, 0x87, 0x05,
            0xFF, 0x05, 0xBA, 0x82, 0x87, 0x05,
        ],
    ),
    // The wave's threads, before the first is woken: mov [threads], eax.
    (0x43C_4062, &[0x89, 0x05, 0x74, 0x97, 0x87, 0x05]),
    // A page that belongs to none: mov ecx, [free pages].
    (0x49ED, &[0x8B, 0x0D, 0xF9, 0x8D, 0xC3, 0x09]),
    // Taken, it is one more that the task may use: lock add [budget], 0x10001.
    (0x4A26, &[0xF0, 0x81, 0x07, 0x01, 0x00, 0x01, 0x00]),
];

/// The pages a task may use, and those it uses, by its budget.
fn allowed(budget: u32) -> u32 {
    budget & 0xFF
}
pub(super) fn used(budget: u32) -> u32 {
    budget >> 8 & 0xFF
}

/// What became of a wanted task in a wave.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Fate {
    /// Not seen yet; at the wave's end: not in it.
    #[default]
    Unseen,
    /// The n-th entry of the wave, as the queue is now.
    Queued(u32),
    /// Moved over so many.
    Moved(u32),
    /// Taken in its turn.
    InTurn,
}

#[derive(Clone, Copy, Debug, Default)]
struct Target {
    fate: Fate,
    /// Its place in the list, once seen.
    place: u32,
    /// A take passed it over for want of free pages, or of its culling.
    no_pages: bool,
    no_culling: bool,
}

/// The wave whose tasks are being taken. Entries are counted from its first.
#[derive(Clone, Copy, Debug, Default)]
struct Wave {
    open: bool,
    /// The ring's place of the first entry.
    first: u32,
    /// Entries taken, and entries looked at.
    taken: u32,
    seen: u32,
    /// The wave's end is among the ones looked at.
    whole: bool,
    /// Nothing more to do in this wave.
    settled: bool,
    doubt: Option<Doubt>,
    targets: [Target; WANTED.len()],
}

/// Why a wave was left in the title's order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
enum Doubt {
    Queue,
    Place,
    Kind,
    Twice,
    TooMany,
    Threads,
}
const DOUBTS: [&str; 6] =
    ["the queue's counts", "a task's place", "a task's kind", "two of a kind", "too many tasks", "too few threads"];

/// The present wave: changed only with the title's lock of the queue held.
struct Locked(UnsafeCell<Wave>);
// SAFETY: `reorder`, its one user, asks for the lock.
unsafe impl Sync for Locked {}
static WAVE: Locked = Locked(UnsafeCell::new(Wave {
    open: false,
    first: 0,
    taken: 0,
    seen: 0,
    whole: false,
    settled: false,
    doubt: None,
    targets: [const { Target { fate: Fate::Unseen, place: 0, no_pages: false, no_culling: false } }; WANTED.len()],
}));

static BASE: AtomicUsize = AtomicUsize::new(0);
/// How many of [`WANTED`] are moved: the switch's value.
static ASKED: AtomicUsize = AtomicUsize::new(0);

/// The counts of the line, each since the last one.
struct Tally {
    waves: AtomicU64,
    doubts: [AtomicU64; DOUBTS.len()],
    targets: [Counts; WANTED.len()],
}
struct Counts {
    moved: AtomicU64,
    /// Tasks moved over.
    over: AtomicU64,
    in_turn: AtomicU64,
    unseen: AtomicU64,
    no_pages: AtomicU64,
    no_culling: AtomicU64,
}
static TALLY: Tally = Tally {
    waves: AtomicU64::new(0),
    doubts: [const { AtomicU64::new(0) }; DOUBTS.len()],
    targets: [const {
        Counts {
            moved: AtomicU64::new(0),
            over: AtomicU64::new(0),
            in_turn: AtomicU64::new(0),
            unseen: AtomicU64::new(0),
            no_pages: AtomicU64::new(0),
            no_culling: AtomicU64::new(0),
        }
    }; WANTED.len()],
};

impl Tally {
    /// A wave is over.
    fn add(&self, wave: &Wave, asked: usize) {
        let one = |c: &AtomicU64| _ = c.fetch_add(1, Ordering::Relaxed);
        one(&self.waves);
        if let Some(doubt) = wave.doubt {
            one(&self.doubts[doubt as usize]);
        }
        for (target, counts) in wave.targets.iter().zip(&self.targets).take(asked) {
            match target.fate {
                Fate::Moved(over) => {
                    one(&counts.moved);
                    counts.over.fetch_add(u64::from(over), Ordering::Relaxed);
                }
                Fate::InTurn => one(&counts.in_turn),
                Fate::Unseen if wave.doubt.is_none() => one(&counts.unseen),
                Fate::Unseen | Fate::Queued(_) => {}
            }
            if target.no_pages {
                one(&counts.no_pages);
            }
            if target.no_culling {
                one(&counts.no_culling);
            }
        }
    }

    fn line(&self, asked: usize) -> Option<String> {
        let take = |c: &AtomicU64| c.swap(0, Ordering::Relaxed);
        let waves = take(&self.waves);
        let doubts: Vec<String> = self
            .doubts
            .iter()
            .zip(DOUBTS)
            .map(|(count, why)| (take(count), why))
            .filter(|(count, _)| *count > 0)
            .map(|(count, why)| format!("{count} for {why}"))
            .collect();
        let targets: Vec<String> = self
            .targets
            .iter()
            .zip(WANTED)
            .take(asked)
            .map(|(c, id)| {
                let moved = take(&c.moved);
                let over = take(&c.over) as f64 / moved.max(1) as f64;
                format!(
                    "id {id} moved in {moved} over {over:.0} tasks, taken in its turn in {}, not there in {}, passed over for want \
                     of free command pages in {} and of its culling in {}",
                    take(&c.in_turn),
                    take(&c.unseen),
                    take(&c.no_pages),
                    take(&c.no_culling)
                )
            })
            .collect();
        if waves == 0 || asked == 0 {
            return None;
        }
        let doubts = if doubts.is_empty() { "none".to_string() } else { doubts.join(", ") };
        Some(format!(
            "  long tasks first (LARP_SUBRENDER_LPT={asked}), {waves} waves: {}; left in the title's order: {doubts}",
            targets.join("; ")
        ))
    }
}

fn line(_: f64) -> Option<String> {
    TALLY.line(ASKED.load(Ordering::Relaxed))
}

/// The title's queue in the image at `.0`.
#[derive(Clone, Copy)]
struct Queue(usize);

impl Queue {
    /// # Safety
    /// (These three) `.0` is the title's mapped image, and the queue's lock
    /// is held.
    unsafe fn word(self, at: usize) -> u32 {
        // SAFETY: by contract.
        unsafe { ((self.0 + at) as *const u32).read_volatile() }
    }
    unsafe fn entry(self, wave: &Wave, n: u32) -> usize {
        // SAFETY: by contract; the place is inside the ring.
        unsafe { ((self.0 + RING) as *const usize).add(((wave.first + n) % ENTRIES) as usize).read_volatile() }
    }
    unsafe fn set(self, wave: &Wave, n: u32, entry: usize) {
        // SAFETY: by contract; the place is inside the ring.
        unsafe { ((self.0 + RING) as *mut usize).add(((wave.first + n) % ENTRIES) as usize).write_volatile(entry) }
    }

    /// Whether the culling the task at `task` depends on is done (or there
    /// is none), as the title will ask when the task is taken.
    unsafe fn culled(self, task: usize) -> bool {
        // SAFETY: a task in the queue: its phase first, the phase's job
        // first in that, the job's word first in that. The title reads all
        // three when it takes the task.
        unsafe {
            let job = *(*(task as *const usize) as *const usize);
            job == 0 || (job as *const i32).read_volatile() < 0
        }
    }

    /// The pages that the tasks moved in this wave have yet to take of the
    /// [`PAGES`] each was moved for.
    unsafe fn promised(self, wave: &Wave) -> u32 {
        wave.targets
            .iter()
            .filter(|t| matches!(t.fate, Fate::Moved(_)))
            .map(|t| {
                let task = self.0 + TASKS + t.place as usize * TASK;
                // SAFETY: a task of this wave in the title's array, which
                // other threads change by whole words.
                let (ended, budget) =
                    unsafe { (((task + ENDED) as *const u8).read_volatile(), ((task + BUDGET) as *const u32).read_volatile()) };
                if ended != 0 { 0 } else { PAGES.saturating_sub(allowed(budget)) }
            })
            .sum()
    }

    /// Looks at the entries queued since the last take, for `asked` of
    /// [`WANTED`].
    unsafe fn look(self, wave: &mut Wave, queued: u32, asked: usize) -> Result<(), Doubt> {
        while !wave.whole && wave.seen < wave.taken + queued {
            let n = wave.seen;
            // SAFETY: by contract, an entry between the read and the written.
            let task = unsafe { self.entry(wave, n) };
            if task == 0 {
                wave.whole = true;
                break;
            }
            if n >= ENTRIES {
                return Err(Doubt::TooMany);
            }
            if task != self.0 + TASKS + n as usize * TASK {
                return Err(Doubt::Place);
            }
            // SAFETY: the n-th task, made before it was queued.
            let id = unsafe { ((task + ID) as *const u32).read_volatile() };
            if id >= KINDS {
                return Err(Doubt::Kind);
            }
            if let Some(k) = WANTED[..asked].iter().position(|&w| w == id) {
                if wave.targets[k].fate != Fate::Unseen {
                    return Err(Doubt::Twice);
                }
                wave.targets[k].fate = Fate::Queued(n);
                wave.targets[k].place = n;
            }
            wave.seen += 1;
        }
        Ok(())
    }

    /// A thread is about to take the front of the queue: moves one wanted
    /// task there if it may.
    unsafe fn reorder(self, wave: &mut Wave, asked: usize) {
        // SAFETY (all of them): by contract.
        let (written, read, queued) = unsafe { (self.word(WRITTEN), self.word(READ), self.word(COUNT)) };
        if written >= ENTRIES || read >= ENTRIES || !(1..=ENTRIES).contains(&queued) || (read + queued) % ENTRIES != written {
            wave.doubt.get_or_insert(Doubt::Queue);
            wave.settled = true;
            return;
        }
        let first = (read + 1) % ENTRIES;
        let front = Wave { first, ..Wave::default() };
        if unsafe { self.entry(&front, 0) } == 0 {
            // The end of the wave, told to each thread by an entry like this.
            if wave.open {
                TALLY.add(wave, asked);
                *wave = Wave::default();
            }
            return;
        }
        if !wave.open {
            *wave = Wave { open: true, ..front };
        }
        if wave.settled {
            return;
        }
        let looked = if (wave.first + wave.taken) % ENTRIES == first {
            unsafe { self.look(wave, queued, asked) }
        } else {
            // Entries were taken that this did not see.
            Err(Doubt::Queue)
        };
        if let Err(doubt) = looked {
            wave.doubt = Some(doubt);
            wave.settled = true;
            return;
        }
        let front = Fate::Queued(wave.taken);
        if let Some(target) = wave.targets.iter_mut().find(|t| t.fate == front) {
            target.fate = Fate::InTurn;
        } else {
            for k in 0..asked {
                let Fate::Queued(n) = wave.targets[k].fate else { continue };
                if unsafe { self.word(THREADS) } < asked as u32 + SPARE {
                    wave.doubt = Some(Doubt::Threads);
                    wave.settled = true;
                    return;
                }
                let task = unsafe { self.entry(wave, n) };
                if !unsafe { self.culled(task) } {
                    wave.targets[k].no_culling = true;
                    continue;
                }
                if unsafe { self.word(FREE_PAGES) } < PAGES + unsafe { self.promised(wave) } {
                    wave.targets[k].no_pages = true;
                    continue;
                }
                // The ones before it each one place back.
                for m in (wave.taken..n).rev() {
                    unsafe { self.set(wave, m + 1, self.entry(wave, m)) };
                }
                unsafe { self.set(wave, wave.taken, task) };
                for target in &mut wave.targets {
                    if let Fate::Queued(m) = &mut target.fate
                        && *m < n
                    {
                        *m += 1;
                    }
                }
                wave.targets[k].fate = Fate::Moved(n - wave.taken);
                break;
            }
        }
        wave.taken += 1;
        wave.settled = wave.targets[..asked].iter().all(|t| match t.fate {
            Fate::Unseen => wave.whole,
            Fate::Queued(_) => false,
            Fate::Moved(_) | Fate::InTurn => true,
        });
    }
}

/// At [`LOCK`], in place of the title's `lock(queue)`. (Nothing here has a
/// destructor, and nothing panics: every index is held in its range.)
extern "system-unwind" fn takes(lock: usize) -> usize {
    let base = BASE.load(Ordering::Relaxed);
    // SAFETY: the title's word, in its mapped image.
    waves::claims(unsafe { ((base + FREE_PAGES) as *const u32).read_volatile() });
    // SAFETY: the function the call named, with its one argument.
    let take: extern "system-unwind" fn(usize) -> usize = unsafe { std::mem::transmute(base + TAKE_LOCK) };
    let result = take(lock);
    let asked = ASKED.load(Ordering::Relaxed);
    if asked != 0 {
        // SAFETY: the title's image, and its lock of the queue just taken:
        // no other thread has the wave or changes the queue.
        unsafe { Queue(base).reorder(&mut *WAVE.0.get(), asked) };
    }
    result
}

/// `LARP_SUBRENDER_LPT`: how many of [`WANTED`] are moved. A value that is
/// none of the words warns; that and none is 2.
fn asked(value: Option<&std::ffi::OsStr>) -> usize {
    const WORDS: [&str; 10] = ["0", "off", "false", "no", "1", "on", "true", "yes", "2", "3"];
    match larp_core::switch::word_in("LARP_SUBRENDER_LPT", value, &WORDS) {
        Some("0" | "off" | "false" | "no") => 0,
        Some("1" | "on" | "true" | "yes") => 1,
        Some("3") => 3,
        _ => 2,
    }
}

/// Moves what `LARP_SUBRENDER_LPT` asks for to the front of each wave from
/// here on, if the code at `base` is what this was read from; with the
/// processor lines on, also tells `waves` when a task is taken. Call after
/// `recording_threads` and `waves::install`, before the title runs.
pub fn install(blake3_hex: &str, base: usize) {
    let asked = asked(std::env::var_os("LARP_SUBRENDER_LPT").as_deref());
    if asked == 0 && !larp_hle::cpuline::on() {
        return;
    }
    let without = if asked == 0 { "when a task is taken is not timed" } else { "every task is taken in the title's order (LARP_SUBRENDER_LPT)" };
    if larp_game::hooks::hooks(blake3_hex).and_then(|h| h.subrender).is_none_or(|s| s.run_phases != waves::RUN_PHASES) {
        tracing::warn!("hook: none for this build (long recording tasks first): {without}");
        return;
    }
    // SAFETY: the build's image, mapped at `base`; offsets inside its code.
    if let Some((at, found)) =
        waves::differs(&CODE, |at, len| unsafe { std::slice::from_raw_parts((base + at) as *const u8, len) }.to_vec())
    {
        tracing::warn!("hook: long recording tasks first: title+{at:#x} has other code than the title's file ({found:02x?}): {without}");
        return;
    }
    BASE.store(base, Ordering::Relaxed);
    ASKED.store(asked, Ordering::Relaxed);
    // SAFETY: a direct call just compared, no title code runs yet, and a
    // function of ours with the signature of the one it named.
    if let Err(e) = unsafe { larp_loader::call_site(base + LOCK.0, &LOCK.1, takes as *const () as usize) } {
        tracing::warn!("hook: long recording tasks first: title+{:#x} not placed: {e}; {without}", LOCK.0);
        return;
    }
    if asked == 0 {
        return;
    }
    if larp_hle::cpuline::on() {
        larp_hle::cpuline::on_line(line);
    }
    let ids: Vec<String> = WANTED[..asked].iter().map(u32::to_string).collect();
    tracing::info!("hook: long recording tasks first: phase {} before the rest of its wave (LARP_SUBRENDER_LPT={asked})", ids.join(", then "));
}

#[cfg(test)]
pub(super) mod tests;
