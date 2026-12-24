use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32};
use std::sync::{Condvar, MutexGuard};
use std::time::{Duration, Instant};

use super::super::waves::tests::ONE;
use super::*;

/// The queue's lock and its two functions, as the title has them.
const QUEUE: usize = 0x9C3_BE30;
const UNLOCK: usize = 0x4E9_B630;
/// The hook's place, for the test of the start; and as before `install`.
pub(in crate::subrender) const SITE: usize = LOCK.0;
pub(in crate::subrender) fn forget() {
    BASE.store(0, Ordering::Relaxed);
    ASKED.store(0, Ordering::Relaxed);
}
/// Where the title's own code for a take and for queueing goes on.
const TAKEN: usize = 0x43C_42E1;
const QUEUED: usize = 0x43C_3CC8;
/// Entries of ours into those two.
const TAKES: usize = 0x43C_5000;
const QUEUES: usize = 0x43C_5080;

/// Memory laid out as the title, with its own code for taking an entry off
/// the queue and for putting one there ([`CODE`], which `waves` compares
/// with the title's file), the hook placed in the first.
struct Image {
    base: usize,
    _one: MutexGuard<'static, ()>,
}

extern "system" fn lock(queue: usize) -> usize {
    // SAFETY: the queue's count of holders, in the image.
    let held = unsafe { &*((queue + 8) as *const AtomicU32) };
    while held.compare_exchange_weak(0, 1, Ordering::Acquire, Ordering::Relaxed).is_err() {
        std::thread::yield_now();
    }
    0
}

extern "system" fn unlock(queue: usize) -> usize {
    // SAFETY: as `lock`.
    unsafe { &*((queue + 8) as *const AtomicU32) }.store(0, Ordering::Release);
    0
}

impl Image {
    fn new(asked: usize) -> Image {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc};
        let one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: memory of ours, as long as the title up to its counts.
        let base = unsafe { VirtualAlloc(std::ptr::null(), FREE_PAGES + 0x2000, MEM_RESERVE, PAGE_EXECUTE_READWRITE) } as usize;
        assert_ne!(base, 0);
        let commit = |at: usize, len: usize| {
            // SAFETY: inside the memory reserved above.
            assert!(!unsafe { VirtualAlloc((base + at) as *const _, len, MEM_COMMIT, PAGE_EXECUTE_READWRITE) }.is_null());
        };
        let write = |at: usize, code: &[u8]| {
            commit(at, code.len());
            // SAFETY: committed above.
            unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), (base + at) as *mut u8, code.len()) };
        };
        commit(RING, FREE_PAGES + 4 - RING);
        for (at, code) in CODE {
            write(at, code);
        }
        // mov rax, f; jmp rax
        let to = |f: *const ()| [&[0x48, 0xB8][..], &(f as u64).to_le_bytes(), &[0xFF, 0xE0]].concat();
        write(TAKE_LOCK, &to(lock as *const ()));
        write(UNLOCK, &to(unlock as *const ()));
        let near = |opcode: u8, from: usize, to: usize| {
            [&[opcode][..], &((to as i64 - from as i64 - 5) as i32).to_le_bytes()].concat()
        };
        let wide = |a: u8, b: u8, at: usize| [&[a, b][..], &((base + at) as u64).to_le_bytes()].concat();
        // push r14; push rbx; push rbp; sub rsp, 0x20; mov rbx, queue; mov rbp, ring; jmp the title's code
        let mut enter = vec![0x41, 0x56, 0x53, 0x55, 0x48, 0x83, 0xEC, 0x20];
        enter.extend(wide(0x48, 0xBB, QUEUE));
        enter.extend(wide(0x48, 0xBD, RING));
        enter.extend(near(0xE9, TAKES + enter.len(), CODE[0].0));
        write(TAKES, &enter);
        // mov rax, r14; add rsp, 0x20; pop rbp; pop rbx; pop r14; ret
        let leave = [0x4C, 0x89, 0xF0, 0x48, 0x83, 0xC4, 0x20, 0x5D, 0x5B, 0x41, 0x5E, 0xC3];
        write(TAKEN, &leave);
        // The same with r14 = rcx, the entry; the title's unlock at its end.
        let mut enter = vec![0x41, 0x56, 0x53, 0x55, 0x48, 0x83, 0xEC, 0x20, 0x49, 0x89, 0xCE];
        enter.extend(wide(0x48, 0xBB, QUEUE));
        enter.extend(near(0xE9, QUEUES + enter.len(), 0x43C_3C8D));
        write(QUEUES, &enter);
        write(QUEUED, &[&near(0xE8, QUEUED, UNLOCK)[..], &leave].concat());
        // SAFETY: the code written above, which nothing runs yet.
        unsafe { larp_loader::call_site(base + LOCK.0, &LOCK.1, takes as *const () as usize) }.unwrap();
        BASE.store(base, Ordering::Relaxed);
        ASKED.store(asked, Ordering::Relaxed);
        // SAFETY: the tests that have a wave hold `one`.
        unsafe { *WAVE.0.get() = Wave::default() };
        let _ = TALLY.line(WANTED.len());
        let image = Image { base, _one: one };
        image.put(THREADS, 8);
        image.put(FREE_PAGES, 11);
        image
    }

    fn put(&self, at: usize, word: u32) {
        // SAFETY: a word of the image.
        unsafe { &*((self.base + at) as *const AtomicU32) }.store(word, Ordering::Relaxed);
    }

    /// The title's constructor of the wave's `n`-th task.
    fn make(&self, n: usize, phase: &Phase) -> usize {
        let task = self.base + TASKS + n * TASK;
        // SAFETY: a task of the image's array.
        unsafe {
            (task as *mut usize).write_volatile(std::ptr::from_ref(phase) as usize);
            ((task + ID) as *mut u32).write_volatile(phase.id);
            ((task + ENDED) as *mut u8).write_volatile(0);
            ((task + BUDGET) as *mut u32).write_volatile(0);
        }
        task
    }

    /// The title's queueing of an entry (0 at a wave's end), by its code.
    fn queue(&self, entry: usize) {
        // SAFETY: the code written in `new`.
        let queue: extern "system" fn(usize) -> usize = unsafe { std::mem::transmute(self.base + QUEUES) };
        lock(self.base + QUEUE);
        queue(entry);
    }

    /// The title's take, by its code and through the hook.
    fn take(&self) -> usize {
        // SAFETY: the code written in `new`.
        let take: extern "system" fn() -> usize = unsafe { std::mem::transmute(self.base + TAKES) };
        take()
    }

    /// Queues a whole wave of `ids`, takes it with nothing in between, and
    /// gives the places in the order taken.
    fn wave(&self, phases: &[Phase]) -> Vec<usize> {
        for (n, phase) in phases.iter().enumerate() {
            self.queue(self.make(n, phase));
        }
        for _ in 0..8 {
            self.queue(0);
        }
        self.rest()
    }

    /// Takes until the wave's end.
    fn rest(&self) -> Vec<usize> {
        let mut places = Vec::new();
        loop {
            match self.take() {
                0 => break,
                task => places.push((task - self.base - TASKS) / TASK),
            }
        }
        for _ in 1..8 {
            assert_eq!(self.take(), 0, "a task behind the wave's end");
        }
        places
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        ASKED.store(0, Ordering::Relaxed);
        BASE.store(0, Ordering::Relaxed);
        // SAFETY: the memory `new` reserved; no thread runs in it.
        unsafe { windows_sys::Win32::System::Memory::VirtualFree(self.base as *mut _, 0, windows_sys::Win32::System::Memory::MEM_RELEASE) };
    }
}

/// A culling job as the title has it: 0, one more for each that waits,
/// 0x80000000 added when it is done.
#[derive(Default)]
#[repr(C)]
struct Job {
    word: AtomicI32,
}

/// A phase: its job, its id at 0x1C.
#[repr(C)]
struct Phase {
    job: *const Job,
    rest: [u32; 5],
    id: u32,
}
// SAFETY: the job is an atomic that outlives the phase in each test.
unsafe impl Sync for Phase {}
// SAFETY: as above.
unsafe impl Send for Phase {}

fn phase(id: u32) -> Phase {
    Phase { job: std::ptr::null(), rest: [0; 5], id }
}
fn phases(ids: &[u32]) -> Vec<Phase> {
    ids.iter().map(|&id| phase(id)).collect()
}

#[test]
fn the_switch_is_two_unless_asked() {
    let of = |v: &str| asked(Some(std::ffi::OsStr::new(v)));
    assert_eq!(asked(None), 2);
    assert_eq!(["0", "off", "false", "no"].map(of), [0; 4]);
    assert_eq!(["", "4", "yes please"].map(of), [2; 3]);
    assert_eq!(["1", "on", " 1 ", "2", "3"].map(of), [1, 1, 1, 2, 3]);
}

#[test]
fn the_wanted_tasks_come_first_and_the_rest_keep_their_order() {
    assert_eq!(std::mem::offset_of!(Phase, id), 0x1C);
    let list = phases(&[66, 69, 76, 20, 21, 21, 1, 11, 13]);
    for (asked, expected) in
        [(0, vec![0, 1, 2, 3, 4, 5, 6, 7, 8]), (1, vec![6, 0, 1, 2, 3, 4, 5, 7, 8]), (2, vec![6, 7, 0, 1, 2, 3, 4, 5, 8])]
    {
        let image = Image::new(asked);
        // (More than once round the ring.)
        for _ in 0..40 {
            assert_eq!(image.wave(&list), expected);
        }
        let line = TALLY.line(asked);
        if asked == 0 {
            assert_eq!(line, None);
            continue;
        }
        let line = line.unwrap();
        println!("{line}");
        assert!(line.contains(", 40 waves: id 1 moved in 40 over 6 tasks, taken in its turn in 0, not there in 0"), "{line}");
        assert!(line.ends_with("; left in the title's order: none"), "{line}");
        assert_eq!(line.contains("id 11 moved in 40 over 6 tasks"), asked == 2, "{line}");
        assert_eq!(TALLY.line(asked), None, "counted once");
    }
}

#[test]
fn a_list_may_have_any_of_them_anywhere_and_be_queued_while_it_is_taken() {
    let image = Image::new(2);
    let of = |ids: &[u32]| image.wave(&phases(ids));
    assert_eq!(of(&[5, 6, 7]), [0, 1, 2]);
    assert_eq!(of(&[1, 6, 11]), [0, 2, 1], "the front is taken as it is");
    assert_eq!(of(&[6, 11, 7, 1]), [3, 1, 0, 2], "the lighting first though it is later");
    assert_eq!(of(&[11]), [0]);
    let most: Vec<u32> = (0..119).map(|n| if n == 118 { 1 } else { 30 }).collect();
    assert_eq!(of(&most)[..3], [118, 0, 1]);
    // Queued one by one: three are taken before the lighting is there.
    let list = phases(&[66, 69, 76, 20, 1, 11]);
    for n in 0..4 {
        image.queue(image.make(n, &list[n]));
    }
    let mut order: Vec<usize> = (0..3).map(|_| image.take()).collect();
    for n in 4..6 {
        image.queue(image.make(n, &list[n]));
    }
    for _ in 0..8 {
        image.queue(0);
    }
    order = order.iter().map(|t| (t - image.base - TASKS) / TASK).collect();
    order.extend(image.rest());
    assert_eq!(order, [0, 1, 2, 4, 5, 3]);
}

/// The third stands before the other two in the title's list, and the task of
/// its second half (37) between them. It is moved after them, when the pages
/// each of them was moved for are free or taken; 37 keeps its place.
#[test]
fn the_batches_come_third_and_their_second_half_keeps_its_place() {
    let list = phases(&[66, 69, 76, 78, 20, 37, 21, 1, 11, 13]);
    let image = Image::new(3);
    image.put(FREE_PAGES, 3 * PAGES);
    for _ in 0..40 {
        assert_eq!(image.wave(&list), [7, 8, 3, 0, 1, 2, 4, 5, 6, 9]);
    }
    let line = TALLY.line(3).unwrap();
    println!("{line}");
    assert!(line.contains("(LARP_SUBRENDER_LPT=3), 40 waves"), "{line}");
    assert!(line.contains("id 78 moved in 40 over 3 tasks, taken in its turn in 0"), "{line}");
    // One page short: it is taken when the lighting has one.
    for (n, phase) in list.iter().enumerate() {
        image.queue(image.make(n, phase));
    }
    for _ in 0..8 {
        image.queue(0);
    }
    image.put(FREE_PAGES, 3 * PAGES - 1);
    let place = |task: usize| (task - image.base - TASKS) / TASK;
    assert_eq!([image.take(), image.take(), image.take()].map(place), [7, 8, 0]);
    image.put(TASKS + 7 * TASK + BUDGET, 0x0001_0101);
    assert_eq!(place(image.take()), 3);
    assert_eq!(image.rest(), [1, 2, 4, 5, 6, 9]);
    // Three moved and four that keep the order: with six threads none is.
    let _ = TALLY.line(3);
    image.put(FREE_PAGES, 3 * PAGES);
    image.put(THREADS, 6);
    assert!(image.wave(&list).is_sorted());
    let line = TALLY.line(3).unwrap();
    assert!(line.ends_with("left in the title's order: 1 for too few threads"), "{line}");
}

#[test]
fn a_task_is_moved_only_with_its_culling_done_and_pages_free() {
    let image = Image::new(2);
    let job = Job::default();
    let mut list = phases(&[66, 69, 76, 20, 1, 11, 13]);
    list[5].job = &job;
    for (n, phase) in list.iter().enumerate() {
        image.queue(image.make(n, phase));
    }
    for _ in 0..8 {
        image.queue(0);
    }
    let place = |task: usize| (task - image.base - TASKS) / TASK;
    image.put(FREE_PAGES, PAGES - 1);
    assert_eq!(place(image.take()), 0, "no pages");
    image.put(FREE_PAGES, PAGES);
    assert_eq!(place(image.take()), 4);
    // Two that wait for it already: still not done.
    job.word.store(2, Ordering::Relaxed);
    image.put(FREE_PAGES, 2 * PAGES);
    assert_eq!(place(image.take()), 1);
    job.word.fetch_add(i32::MIN, Ordering::Relaxed);
    assert_eq!(place(image.take()), 5);
    assert_eq!(image.rest(), [2, 3, 6]);
    let line = TALLY.line(2).unwrap();
    assert!(line.contains("id 1 moved in 1 over 3 tasks, taken in its turn in 0, not there in 0, passed over for want of free command pages in 1 and of its culling in 0"), "{line}");
    assert!(line.contains("id 11 moved in 1 over 2 tasks, taken in its turn in 0, not there in 0, passed over for want of free command pages in 0 and of its culling in 1"), "{line}");
}

/// Two tasks moved in a wave's first moment have used no page yet: the
/// second needs the first one's share free beside its own.
#[test]
fn the_second_task_leaves_the_first_ones_pages_alone() {
    let image = Image::new(2);
    let list = phases(&[66, 69, 76, 20, 1, 11, 13]);
    // Free pages at the second take, the lighting's budget and whether it has
    // ended by then; whether the scene is moved.
    for (free, budget, ended, moved) in [
        (2 * PAGES, 0, 0, true),
        (2 * PAGES - 1, 0, 0, false),
        // It has taken one, then all of its share, then more than that.
        (2 * PAGES - 1, 0x0001_0101, 0, true),
        (2 * PAGES - 2, 0x0001_0101, 0, false),
        (PAGES, 0x0001_0100 * PAGES + PAGES, 0, true),
        (PAGES, 0x0009_0909, 0, true),
        (PAGES - 1, 0x0009_0909, 0, false),
        // Its budget holds unused pages of its place: those are its own too.
        (PAGES, PAGES, 0, true),
        // Ended with one used.
        (PAGES, 0x0001_0101, 1, true),
    ] {
        for (n, phase) in list.iter().enumerate() {
            image.queue(image.make(n, phase));
        }
        for _ in 0..8 {
            image.queue(0);
        }
        let place = |task: usize| (task - image.base - TASKS) / TASK;
        image.put(FREE_PAGES, 2 * PAGES);
        assert_eq!(place(image.take()), 4);
        image.put(FREE_PAGES, free);
        image.put(TASKS + 4 * TASK + BUDGET, budget);
        image.put(TASKS + 4 * TASK + ENDED, ended);
        let second = if moved { 5 } else { 0 };
        assert_eq!(place(image.take()), second, "{free} free, the lighting's budget {budget:#x}, ended {ended}");
        // It is not held up for good.
        image.put(FREE_PAGES, 2 * PAGES);
        assert_eq!(image.rest(), if moved { vec![0, 1, 2, 3, 6] } else { vec![5, 1, 2, 3, 6] });
        let line = TALLY.line(2).unwrap();
        assert!(line.contains(&format!("id 11 moved in 1 over {} tasks", if moved { 4 } else { 3 })), "{line}");
        assert!(line.contains(&format!("pages in {} and of its culling in 0; left", u32::from(!moved))), "{line}");
    }
    assert_eq!((allowed(0x0004_0307), used(0x0004_0307)), (7, 3));
}

#[test]
fn a_wave_in_doubt_is_left_in_the_titles_order() {
    let image = Image::new(1);
    let list = phases(&[66, 69, 76, 1, 13]);
    let in_order = |why: &str| {
        let line = TALLY.line(1).unwrap();
        assert!(line.ends_with(&format!("left in the title's order: 1 for {why}")), "{line}");
        // The next wave goes as ever.
        image.put(THREADS, 8);
        assert_eq!(image.wave(&list), [3, 0, 1, 2, 4]);
        let _ = TALLY.line(1);
    };
    assert_eq!(image.wave(&phases(&[66, 1, 5, 1])), [0, 1, 2, 3]);
    in_order(DOUBTS[Doubt::Twice as usize]);
    assert_eq!(image.wave(&phases(&[66, 300, 5, 1])), [0, 1, 2, 3]);
    in_order(DOUBTS[Doubt::Kind as usize]);
    image.put(THREADS, 4);
    assert_eq!(image.wave(&list), [0, 1, 2, 3, 4]);
    in_order(DOUBTS[Doubt::Threads as usize]);
    // Tasks that do not stand where the list has them.
    for n in [1, 0, 2, 3] {
        image.queue(image.make(n, &list[n]));
    }
    for _ in 0..8 {
        image.queue(0);
    }
    assert_eq!(image.rest(), [1, 0, 2, 3]);
    in_order(DOUBTS[Doubt::Place as usize]);
}

/// A semaphore, or an event that one wait resets.
#[derive(Default)]
struct Signal(std::sync::Mutex<u32>, Condvar);
impl Signal {
    fn post(&self) {
        *self.0.lock().unwrap() += 1;
        self.1.notify_one();
    }
    fn wait(&self) {
        let mut n = self.0.lock().unwrap();
        while *n == 0 {
            n = self.1.wait(n).unwrap();
        }
        *n -= 1;
    }
}

/// A small generator of numbers, the same each run.
struct Numbers(u64);
impl Numbers {
    fn below(&mut self, n: u32) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 20) as u32 % n
    }
}

/// What the wave's threads and the render thread share in the model.
struct Shared {
    image: Image,
    queued: Signal,
    wake: [Signal; 8],
    over: [Signal; 8],
    /// By place: the task's event, its runs, whether all before it are sent,
    /// and whether it stands until then.
    done: Vec<Signal>,
    runs: Vec<AtomicU32>,
    next: Vec<Signal>,
    stands: Vec<AtomicBool>,
    order: std::sync::Mutex<Vec<usize>>,
    quit: AtomicBool,
}

fn recording_thread(shared: &Shared, me: usize) {
    loop {
        shared.wake[me].wait();
        if shared.quit.load(Ordering::Acquire) {
            return;
        }
        loop {
            shared.queued.wait();
            let task = shared.image.take();
            if task == 0 {
                break;
            }
            let n = (task - shared.image.base - TASKS) / TASK;
            shared.order.lock().unwrap().push(n);
            // SAFETY: the phase of a task of this wave, which outlives it.
            let phase = unsafe { &*(*(task as *const usize) as *const Phase) };
            if !phase.job.is_null() {
                // The title's wait for the culling.
                // SAFETY: the wave's job.
                while unsafe { &*phase.job }.word.load(Ordering::Acquire) >= 0 {
                    std::thread::yield_now();
                }
            }
            if shared.stands[n].load(Ordering::Acquire) {
                // It has no page left, or too many: not before its turn.
                shared.next[n].wait();
            }
            for _ in 0..(phase.id % 5) * 40 {
                std::hint::spin_loop();
            }
            // SAFETY: the task's byte, which the thread that ran it sets.
            unsafe { ((task + ENDED) as *mut u8).write_volatile(1) };
            shared.runs[n].fetch_add(1, Ordering::AcqRel);
            shared.done[n].post();
        }
        shared.over[me].post();
    }
}

/// Eight threads and the render thread, with the title's code for the queue
/// and its protocol around it, over thousands of waves whose lists differ:
/// every task runs once, the lists are sent in their order, no wave stands
/// still, though tasks stand until their turn and culling ends late. (The
/// order they are taken in: the test after this.)
#[test]
fn real_threads_run_every_task_once_and_no_wave_stands_still() {
    for asked in [0, 1, 2, 3] {
        const WAVES: u32 = 12_000;
        let shared = Shared {
            image: Image::new(asked),
            queued: Signal::default(),
            wake: Default::default(),
            over: Default::default(),
            done: (0..128).map(|_| Signal::default()).collect(),
            runs: (0..128).map(|_| AtomicU32::new(0)).collect(),
            next: (0..128).map(|_| Signal::default()).collect(),
            stands: (0..128).map(|_| AtomicBool::new(false)).collect(),
            order: std::sync::Mutex::new(Vec::new()),
            quit: AtomicBool::new(false),
        };
        let wave = AtomicU32::new(0);
        let (mut most, mut longest, start) = (0, Duration::ZERO, Instant::now());
        std::thread::scope(|s| {
            for me in 0..8 {
                let shared = &shared;
                s.spawn(move || recording_thread(shared, me));
            }
            // A wave that stands still would stand for good.
            s.spawn(|| {
                let (mut last, mut since) = (0, Instant::now());
                while !shared.quit.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(50));
                    let now = wave.load(Ordering::Relaxed);
                    if now != last {
                        (last, since) = (now, Instant::now());
                    } else if since.elapsed() > Duration::from_secs(30) {
                        eprintln!("wave {now} stands still, value {asked}: taken {:?}", shared.order.lock().unwrap());
                        std::process::abort();
                    }
                }
            });
            let mut numbers = Numbers(0x9E37_79B9_7F4A_7C15 ^ asked as u64);
            for w in 0..WAVES {
                wave.store(w, Ordering::Relaxed);
                let began = Instant::now();
                let job = Job::default();
                // A list like the title's, another each time.
                let count = 1 + numbers.below(if w % 4 == 0 { 100 } else { 24 }) as usize;
                let mut list: Vec<Phase> = (0..count).map(|_| phase(20 + numbers.below(70))).collect();
                if numbers.below(8) != 0 {
                    list[numbers.below(count as u32) as usize].id = LIGHTING;
                }
                if numbers.below(4) != 0 {
                    let at = numbers.below(count as u32) as usize;
                    if list[at].id != LIGHTING {
                        list[at].id = SCENE;
                        list[at].job = &job;
                    }
                }
                // (78 is among the numbers above: here once at the most.)
                let mut batches = 0;
                for phase in list.iter_mut().filter(|p| p.id == BATCHES) {
                    batches += 1;
                    if batches > 1 {
                        phase.id = 20;
                    }
                    phase.job = &job;
                }
                for (n, phase) in list.iter_mut().enumerate() {
                    if phase.id != LIGHTING && numbers.below(6) == 0 {
                        phase.job = &job;
                    }
                    let stands = [LIGHTING, BATCHES].contains(&phase.id) && numbers.below(3) == 0 || numbers.below(9) == 0;
                    shared.stands[n].store(stands, Ordering::Release);
                }
                shared.image.put(FREE_PAGES, numbers.below(12));
                let culled = numbers.below(count as u32) as usize;
                for (n, phase) in list.iter().enumerate() {
                    shared.image.queue(shared.image.make(n, phase));
                    shared.queued.post();
                    if n == 0 {
                        shared.wake.iter().for_each(Signal::post);
                    }
                    if n == culled {
                        // Its end comes while the tasks are taken.
                        job.word.fetch_add(i32::MIN, Ordering::AcqRel);
                    }
                }
                for _ in 0..8 {
                    shared.image.queue(0);
                    shared.queued.post();
                }
                for n in 0..count {
                    let stood = shared.stands[n].load(Ordering::Acquire);
                    if stood {
                        shared.next[n].post();
                    }
                    shared.done[n].wait();
                }
                shared.over.iter().for_each(Signal::wait);
                // The wave is over.
                for n in 0..count {
                    assert_eq!(shared.runs[n].swap(0, Ordering::AcqRel), 1, "wave {w}, task {n}");
                }
                let order = std::mem::take(&mut *shared.order.lock().unwrap());
                assert_eq!(order.iter().collect::<HashSet<_>>().len(), count);
                assert_eq!(order.len(), count);
                // SAFETY: no thread takes anything now.
                assert!(!unsafe { &*WAVE.0.get() }.open);
                most = most.max(count);
                longest = longest.max(began.elapsed());
            }
            shared.quit.store(true, Ordering::Release);
            shared.wake.iter().for_each(Signal::post);
        });
        println!("value {asked}: {WAVES} waves in {:.1?}, the longest {longest:.1?}", start.elapsed());
        let Some(line) = TALLY.line(asked) else {
            assert_eq!(asked, 0);
            continue;
        };
        println!("{line}");
        let of = |text: &str| text.split(' ').next().unwrap().parse::<u64>().unwrap();
        let moved = of(line.split("id 1 moved in ").nth(1).unwrap());
        assert!(line.contains(&format!("{WAVES} waves")) && line.ends_with("left in the title's order: none"), "{line}");
        assert!(moved > u64::from(WAVES) / 4 && most > 90, "{line}");
    }
}

/// The order the queue gives, exactly, with real threads: the place is
/// noted with a lock held over the whole take.
#[test]
fn threads_take_the_rest_in_the_lists_order() {
    let image = Image::new(2);
    let mut numbers = Numbers(0xD1B5_4A32_D192_ED03);
    for w in 0..3_000 {
        let count = 3 + numbers.below(90) as usize;
        let mut list: Vec<Phase> = (0..count).map(|_| phase(20 + numbers.below(70))).collect();
        let (a, b) = (numbers.below(count as u32) as usize, numbers.below(count as u32) as usize);
        list[a].id = LIGHTING;
        if a != b {
            list[b].id = SCENE;
        }
        let order = std::sync::Mutex::new(Vec::new());
        for (n, phase) in list.iter().enumerate() {
            image.queue(image.make(n, phase));
        }
        for _ in 0..8 {
            image.queue(0);
        }
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    loop {
                        let mut order = order.lock().unwrap();
                        let task = image.take();
                        if task == 0 {
                            break;
                        }
                        order.push((task - image.base - TASKS) / TASK);
                    }
                });
            }
        });
        let order = order.into_inner().unwrap();
        // All are there from the start: the first take has the lighting,
        // unless the front was a wanted one already.
        let rest: Vec<usize> = order.iter().copied().filter(|n| ![a, b].contains(n)).collect();
        assert!(rest.is_sorted() && order.len() == count, "wave {w}: {order:?}");
        let lighting = order.iter().position(|&n| n == a).unwrap();
        let scene = order.iter().position(|&n| n == b).unwrap();
        assert!(lighting <= 1 && scene <= 1, "wave {w}: {order:?}, wanted {a} and {b}");
    }
}
