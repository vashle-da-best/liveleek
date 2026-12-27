//! How the title's recording threads share out a wave of render phases
//! (with the processor lines, `larp_gpu::cpuline`): a line every five
//! seconds, nothing of the title's order changed.
//!
//! `run_phases` hands the parallel phases of a list to the recording threads
//! as tasks: at the first of a wave it wakes every thread
//! ([`WAKE`]), each takes the next task off one queue and runs it ([`TASK`]),
//! and before the wave ends the calling thread waits for every task's event.
//! So the wake that follows is after the end of all of them, and what they
//! left here can be read without a lock. A wave is as long as its slowest
//! chain of tasks: a long task that begins late, while the other threads
//! stand idle, is what a better order would save.
//!
//! What a wave's figures are:
//! - its length: from its first wake to its last task's end (the calling
//!   thread's own work after that is not in it);
//! - idle: the threads' time in that length that no task ran in: before the
//!   first, between two, waiting for a phase the next one depends on, and
//!   after the last;
//! - late: how long after the wave's begin a task began.
//!
//! [`TASK`] is hooked as well where only the lighting's lists are to be
//! written down (`LARP_SUBRENDER_SPLIT`, `larp_gpu::list::split_task`): the
//! layer is told which task a thread begins, and nothing is timed.
//!
//! A second line says what the tasks' lengths are made of: the thread's time
//! on a processor, and the two waits the title has inside a task (both in
//! one function, [`STAND`], split by who called it): for a page of command
//! memory, and until the task is the next to be sent. Before a task begins
//! its thread may stand for the phase's culling job: from when the task is
//! taken ([`claims`]) to its begin. And the render thread's own wait for
//! each task it is to send ([`SENT`]): that one holds up the card. A task
//! that is long for a wait is not shortened by beginning earlier. For the
//! lighting ([`LIGHTING`]) the line always says when that thread came to it
//! and how long it stood, and what the task asked of its lists
//! (`larp_gpu::listcount`); for all, which task ended a wave last and by how
//! much: more than that a shorter one does not save.
//!
//! Costs: three clock reads, two of the thread's cycles and a few stores to
//! memory of its own for a task, two clock reads for each wait and for each
//! task sent, one and a sort of the tasks for a wave. A lock is only tried
//! for, once a wave; the line's reader has it for a moment every five
//! seconds, and a wave that meets it is left out.

use std::cell::Cell;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use larp_gpu::listcount::KINDS as ASKED;
use larp_hle::modules::waits;
use larp_hle::smallwins::{self, Win};

use super::first;

/// The function whose code is hooked here, as the build's table has it: with
/// it elsewhere the places below are another build's.
pub(super) const RUN_PHASES: usize = 0x43C_38A0;
/// In `run_phases`, for each recording thread at a wave's first task:
/// `SetEvent(its event)`.
const WAKE: (usize, [u8; 5]) = (0x43C_407A, [0xE8, 0xB1, 0x18, 0xC4, 0xFB]);
/// In the recording threads' loop: `run_task(task, context, async context)`.
const TASK: (usize, [u8; 5]) = (0x43C_430F, [0xE8, 0x5C, 0x00, 0x00, 0x00]);
/// In `run_phases` at a wave's end, for each task in the list's order: the
/// wait for its event, before its lists are sent.
const SENT: (usize, [u8; 5]) = (0x43C_3D58, [0xE8, 0x73, 0x47, 0xDB, 0xFB]);
/// The end of `wait_for_page_or_turn(budget, for a page, or its turn)`:
/// `jmp wait(semaphore, 1)`. It gets there only if the task has to wait.
const STAND: (usize, [u8; 5]) = (0x3_7AC5, [0xE9, 0x16, 0xA1, 0x26, 0x00]);
/// The function's four calls for a page; the other 803 are for the turn.
const PAGE: [(usize, [u8; 5]); 4] = [
    (0x4A14, [0xE8, 0x37, 0x30, 0x03, 0x00]),
    (0x4AD2, [0xE8, 0x79, 0x2F, 0x03, 0x00]),
    (0x3_1BF4, [0xE8, 0x57, 0x5E, 0x00, 0x00]),
    (0x3_1CB9, [0xE8, 0x92, 0x5D, 0x00, 0x00]),
];
/// What the calls and the jump name.
const SET_EVENT: usize = 0x5930;
const RUN_TASK: usize = 0x43C_4370;
const WAIT_EVENT: usize = 0x17_84D0;
const PAGE_OR_TURN: usize = 0x3_7A50;
const WAIT_SEMAPHORE: usize = 0x2A_1BE0;
/// How many threads a wave wakes, written just before the first is.
const THREADS: usize = 0x9C3_D7DC;

/// The code that what is read here goes by, all of it as in the title's
/// file. None of it addresses an array that `recording_threads` moves or
/// loads the TLS pointer: those instructions are rewritten before this looks,
/// and one of them here would refuse every hook (`subrender::tests` asks).
pub(super) const CODE: [(usize, &[u8]); 15] = [
    // mov [threads], eax; test eax, eax; je
    (0x43C_4062, &[0x89, 0x05, 0x74, 0x97, 0x87, 0x05, 0x85, 0xC0, 0x74, 0x27]),
    // xor r13d, r13d; mov rcx, [r12]
    (0x43C_4073, &[0x45, 0x31, 0xED, 0x49, 0x8B, 0x0C, 0x24]),
    (WAKE.0, &WAKE.1),
    // mov eax, [threads]; inc r13; add r12, 0x40; cmp r13, rax; jb
    (
        0x43C_407F,
        &[0x8B, 0x05, 0x57, 0x97, 0x87, 0x05, 0x49, 0xFF, 0xC5, 0x49, 0x83, 0xC4, 0x40, 0x49, 0x39, 0xC5, 0x72, 0xE5],
    ),
    // mov rcx, r14
    (0x43C_430C, &[0x4C, 0x89, 0xF1]),
    (TASK.0, &TASK.1),
    // mov rcx, [r14 + 0x18] (the task's event); call SetEvent
    (0x43C_4314, &[0x49, 0x8B, 0x4E, 0x18, 0xE8, 0x13, 0x16, 0xC4, 0xFB]),
    // In run_task: mov rbx, rcx; mov r14, [rcx] (the phase); mov rsi, r8; mov rdi, rdx
    (0x43C_4389, &[0x48, 0x89, 0xCB, 0x4C, 0x8B, 0x31, 0x4C, 0x89, 0xC6, 0x48, 0x89, 0xD7]),
    // In run_task: mov edx, [r14 + 0x1C], the phase's id.
    (0x43C_4492, &[0x41, 0x8B, 0x56, 0x1C]),
    // At a wave's end, for each task from the first on: its budget told that
    // it is next, its event waited for, its lists sent.
    (
        0x43C_3D41,
        &[
            0x4C, 0x8D, 0x35, 0x40, 0x81, 0x87, 0x05, 0x4C, 0x89, 0xF1, 0x49, 0x8D, 0x6E, 0xD8, 0xE8, 0xBC, 0x91, 0x1E, 0x01,
            0x49, 0x8B, 0x4E, 0xF0, 0xE8, 0x73, 0x47, 0xDB, 0xFB, 0x49, 0x8B, 0x4E, 0xE8, 0x4C, 0x89, 0x79, 0x18, 0x48, 0x89,
            0x69, 0x20, 0xE8, 0x32, 0xC9, 0xDA, 0x00, 0x49, 0x83, 0xC6, 0x30, 0x49, 0xFF, 0xCC, 0x75, 0xD1,
        ],
    ),
    // mov edx, 1; mov rcx, [rax + r10 * 8]; pop rsi; jmp wait. (Not the lea
    // before it: the threads' semaphores, in rax, are one of the moved arrays.)
    (0x3_7ABB, &[0xBA, 0x01, 0x00, 0x00, 0x00, 0x4A, 0x8B, 0x0C, 0xD0, 0x5E, 0xE9, 0x16, 0xA1, 0x26, 0x00]),
    // mov rcx, rdi; mov dl, 1; mov r8b, 1 or xor r8d, r8d; the call
    (0x4A0C, &[0x48, 0x89, 0xF9, 0xB2, 0x01, 0x41, 0xB0, 0x01, 0xE8, 0x37, 0x30, 0x03, 0x00]),
    (0x4ACA, &[0x48, 0x89, 0xF9, 0xB2, 0x01, 0x45, 0x31, 0xC0, 0xE8, 0x79, 0x2F, 0x03, 0x00]),
    (0x3_1BEC, &[0x48, 0x89, 0xF9, 0xB2, 0x01, 0x41, 0xB0, 0x01, 0xE8, 0x57, 0x5E, 0x00, 0x00]),
    (0x3_1CB1, &[0x48, 0x89, 0xF9, 0xB2, 0x01, 0x45, 0x31, 0xC0, 0xE8, 0x92, 0x5D, 0x00, 0x00]),
];

/// The lighting's phase id.
const LIGHTING: u32 = 1;

/// The tasks of a wave that have room here; a wave with more is only counted.
const TASKS: usize = 128;

/// A task of the present wave, on a line of the cache of its own: its
/// phase's id and when it began and ended, ns since [`ORIGIN`] (an end of 0:
/// it did not come back).
#[repr(align(64))]
struct Slot {
    id: AtomicU32,
    /// Its place in the list.
    place: AtomicU32,
    /// The command pages it holds at its end: used, and not sent before.
    pages: AtomicU32,
    /// When a thread took it off the queue.
    taken: AtomicU64,
    began: AtomicU64,
    ended: AtomicU64,
    /// The thread's cycles in it.
    cycles: AtomicU64,
    /// What it stood for a page, and until it was next to be sent, ns.
    page: AtomicU64,
    turn: AtomicU64,
}

static SLOTS: [Slot; TASKS] =
    [const {
        Slot {
            id: AtomicU32::new(0),
            place: AtomicU32::new(0),
            pages: AtomicU32::new(0),
            taken: AtomicU64::new(0),
            began: AtomicU64::new(0),
            ended: AtomicU64::new(0),
            cycles: AtomicU64::new(0),
            page: AtomicU64::new(0),
            turn: AtomicU64::new(0),
        }
    }; TASKS];
/// The present wave's tasks as the render thread sends them: how many so
/// far, and for each its id, how long that thread stood for it, ns, and when
/// it came to it. (Written and read by that thread only.)
static SENDS: AtomicUsize = AtomicUsize::new(0);
static STOOD: [(AtomicU32, AtomicU64, AtomicU64); TASKS] =
    [const { (AtomicU32::new(0), AtomicU64::new(0), AtomicU64::new(0)) }; TASKS];
/// The pages that belong to no task, asked at each take since the last
/// line: takes, takes with none, the least.
static TAKES: AtomicU64 = AtomicU64::new(0);
static NO_PAGE: AtomicU64 = AtomicU64::new(0);
static LEAST: AtomicU32 = AtomicU32::new(u32::MAX);

thread_local! {
    /// This thread's present task; when it took it; whether it asks for a page.
    static PRESENT: Cell<Option<&'static Slot>> = const { Cell::new(None) };
    static TAKEN: Cell<u64> = const { Cell::new(0) };
    static ASKS_PAGE: Cell<bool> = const { Cell::new(false) };
}
/// The next task's slot.
static NEXT: AtomicUsize = AtomicUsize::new(0);
/// Threads woken for the present wave so far, 0 when all were.
static WOKEN: AtomicU32 = AtomicU32::new(0);
/// The present wave's begin, its threads and its number in the title's frame.
static BEGAN: AtomicU64 = AtomicU64::new(0);
static WAVE_THREADS: AtomicU32 = AtomicU32::new(0);
/// The render thread's own frames: `frame::current()` is raised by the submit thread, in the
/// middle of a frame here.
static RENDER_FRAME: AtomicU64 = AtomicU64::new(0);
static WAVE_FRAME: AtomicU64 = AtomicU64::new(0);
static WAVE_NUMBER: AtomicUsize = AtomicUsize::new(0);

/// The clock's begin, with the processor's counter at it.
static ORIGIN: OnceLock<(Instant, u64)> = OnceLock::new();
static BASE: AtomicUsize = AtomicUsize::new(0);

fn clock() -> u64 {
    // (Never 0, which is "not there".)
    ORIGIN.get().map_or(1, |origin| origin.0.elapsed().as_nanos() as u64 + 1)
}

fn counter() -> u64 {
    // SAFETY: every x86-64 processor has it.
    unsafe { core::arch::x86_64::_rdtsc() }
}

fn origin() {
    let _ = ORIGIN.set((Instant::now(), counter()));
}

/// The cycles this thread has run, in steps of the processor's counter.
fn cycles() -> u64 {
    use windows_sys::Win32::System::{Threading::GetCurrentThread, WindowsProgramming::QueryThreadCycleTime};
    let mut cycles = 0;
    // SAFETY: this thread's own handle and a local. (It leaves 0 if it fails.)
    unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut cycles) };
    cycles
}

/// ns for a cycle, by the run so far.
fn cycle_ns() -> f64 {
    ORIGIN.get().map_or(0.0, |origin| origin.0.elapsed().as_nanos() as f64 / (counter().saturating_sub(origin.1)).max(1) as f64)
}

/// A task of a wave as its slot has it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Ran {
    id: u32,
    place: u32,
    pages: u32,
    taken: u64,
    began: u64,
    ended: u64,
    cycles: u64,
    page: u64,
    turn: u64,
}

/// A task that was among its wave's longest.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Task {
    id: u32,
    ns: u64,
    /// How long after the wave's begin it began.
    late: u64,
}

/// How many of a wave's tasks are told.
const TOLD: usize = 3;
/// From here on a task began late, ns.
const LATE: u64 = 2_000_000;

/// A wave as measured.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Wave {
    ns: u64,
    threads: u32,
    idle: u64,
    tasks: usize,
    /// The longest, longest first.
    longest: Vec<Task>,
}

/// A wave begun at `began` on `threads` threads whose tasks were `tasks`;
/// `None` with none, or with one that did not end.
fn measured(began: u64, threads: u32, tasks: &[Ran]) -> Option<Wave> {
    if tasks.is_empty() || tasks.iter().any(|t| t.ended < t.began || t.began < began) {
        return None;
    }
    let ns = tasks.iter().map(|t| t.ended).max()? - began;
    let ran: u64 = tasks.iter().map(|t| t.ended - t.began).sum();
    let mut longest: Vec<Task> =
        tasks.iter().map(|t| Task { id: t.id, ns: t.ended - t.began, late: t.began - began }).collect();
    longest.sort_unstable_by_key(|t| std::cmp::Reverse(t.ns));
    longest.truncate(TOLD);
    Some(Wave { ns, threads, idle: (ns * u64::from(threads)).saturating_sub(ran), tasks: tasks.len(), longest })
}

/// A task id's sums over the waves in which it was among the longest.
#[derive(Clone, Copy)]
struct ById {
    id: u32,
    waves: u32,
    ns: u64,
    late: u64,
    late_waves: u32,
}

/// A task id's sums over all tasks of the waves measured, ns.
#[derive(Clone, Copy, Default)]
struct Kind {
    id: u32,
    tasks: u32,
    /// Its place in the list, and as the how manieth of its wave it began.
    place: u64,
    number: u64,
    /// From the wave's begin to its being taken, and from that to its begin.
    taken: u64,
    culling: u64,
    ns: u64,
    cycles: u64,
    page: u64,
    turn: u64,
    /// The command pages held at its end.
    pages: u64,
    /// How long the render thread stood for it; how many times it came to
    /// it, and how long after the wave's begin.
    stood: u64,
    sent: u32,
    came: u64,
    /// The waves it ended last in, and how long after all others it did.
    last: u32,
    last_by: u64,
}

/// A task the render thread sent: its id, how long it stood for it, and when
/// it came to it.
type Sent = (u32, u64, u64);

/// What the tasks' lengths are made of, over the waves measured.
#[derive(Default)]
struct Kinds(Vec<Kind>);

impl Kinds {
    fn of(&mut self, id: u32) -> &mut Kind {
        let at = self.0.iter().position(|k| k.id == id).unwrap_or_else(|| {
            self.0.push(Kind { id, ..Kind::default() });
            self.0.len() - 1
        });
        &mut self.0[at]
    }

    /// A wave begun at `began`: its tasks in the order they began, and those
    /// the render thread sent.
    fn add(&mut self, began: u64, tasks: &[Ran], sent: &[Sent]) {
        for (number, t) in tasks.iter().enumerate() {
            let kind = self.of(t.id);
            kind.tasks += 1;
            kind.place += u64::from(t.place) + 1;
            kind.number += number as u64 + 1;
            kind.taken += t.taken.saturating_sub(began);
            kind.culling += t.began.saturating_sub(t.taken);
            kind.ns += t.ended - t.began;
            kind.cycles += t.cycles;
            kind.page += t.page;
            kind.turn += t.turn;
            kind.pages += u64::from(t.pages);
        }
        for &(id, ns, came) in sent {
            let kind = self.of(id);
            kind.stood += ns;
            kind.sent += 1;
            kind.came += came.saturating_sub(began);
        }
        if let Some((at, last)) = tasks.iter().enumerate().max_by_key(|(_, t)| t.ended) {
            let others = tasks.iter().enumerate().filter(|&(i, _)| i != at).map(|(_, t)| t.ended).max();
            let kind = self.of(last.id);
            kind.last += 1;
            kind.last_by += last.ended - others.unwrap_or(began);
        }
    }

    /// The line over `waves` waves; `pages` is (takes, takes with no page
    /// that belongs to none, the least of them); `asked` is what the
    /// lighting's tasks asked of their lists.
    fn line(&self, waves: u32, cycle_ns: f64, pages: (u64, u64, u32), asked: &[u64; ASKED]) -> Option<String> {
        if waves == 0 {
            return None;
        }
        let n = f64::from(waves);
        let sum = |of: fn(&Kind) -> u64| self.0.iter().map(of).sum::<u64>() as f64 / 1e6 / n;
        let mut stood: Vec<&Kind> = self.0.iter().filter(|k| k.stood > 0).collect();
        stood.sort_by_key(|k| std::cmp::Reverse(k.stood));
        let stood: Vec<String> =
            stood.iter().take(3).map(|k| format!("id {} ({:.1})", k.id, k.stood as f64 / 1e6 / n)).collect();
        let most = if stood.is_empty() { String::new() } else { format!(", most for {}", stood.join(", ")) };
        let lighting = self.0.iter().find(|k| k.id == LIGHTING);
        let came = lighting.filter(|k| k.sent > 0).map_or_else(String::new, |k| {
            let ms = |ns: u64| ns as f64 / 1e6 / f64::from(k.sent);
            format!("; it came to id {LIGHTING} at {:.1} and stood {:.1} for it", ms(k.came), ms(k.stood))
        });
        let mut last: Vec<&Kind> = self.0.iter().filter(|k| k.last > 0).collect();
        last.sort_by_key(|k| std::cmp::Reverse(k.last));
        let last: Vec<String> = last
            .iter()
            .take(3)
            .map(|k| format!("id {} in {} ({:.1} after the others)", k.id, k.last, k.last_by as f64 / 1e6 / f64::from(k.last)))
            .collect();
        let last = if last.is_empty() { String::new() } else { format!("; the wave's last task to end: {}", last.join(", ")) };
        let asked = lighting.filter(|k| k.tasks > 0).map_or_else(String::new, |k| {
            format!("; what id {LIGHTING} asks of its lists each time: {}", larp_gpu::listcount::said(asked, f64::from(k.tasks)))
        });
        // Those that can be taken first, and the two others that take most.
        let mut told: Vec<&Kind> = first::WANTED.iter().filter_map(|&id| self.0.iter().find(|k| k.id == id && k.tasks > 0)).collect();
        let mut others: Vec<&Kind> = self.0.iter().filter(|k| !first::WANTED.contains(&k.id) && k.tasks > 0).collect();
        others.sort_by_key(|k| std::cmp::Reverse(k.ns));
        told.extend(others.into_iter().take(2));
        let told: Vec<String> = told
            .iter()
            .map(|k| {
                let each = |v: u64| v as f64 / f64::from(k.tasks);
                let ms = |ns: u64| each(ns) / 1e6;
                format!(
                    "id {} {} times: place {:.0}, begun as number {:.0}, taken at {:.1}, for its culling {:.1}, {:.1} long, {:.1} on a \
                     processor, for a page {:.1}, for its turn {:.1}, {:.1} command pages held at its end",
                    k.id,
                    k.tasks,
                    each(k.place),
                    each(k.number),
                    ms(k.taken),
                    ms(k.culling),
                    ms(k.ns),
                    ms(k.cycles) * cycle_ns,
                    ms(k.page),
                    ms(k.turn),
                    each(k.pages)
                )
            })
            .collect();
        let (takes, none, least) = pages;
        let pages = if takes == 0 {
            String::new()
        } else {
            format!("; free command pages at {takes} takes: {least} at least, none at {:.0}% of them", 100.0 * none as f64 / takes as f64)
        };
        Some(format!(
            "  recording tasks, ms a wave: {:.1} long together, {:.1} of it on a processor, standing for a command page {:.1}, \
             standing for their turn to be sent {:.1}; before they began, for their culling {:.1}; the render thread stood {:.1} \
             for tasks it was to send{most}{came}{last}{pages}; {}{asked}",
            sum(|k| k.ns),
            sum(|k| k.cycles) * cycle_ns,
            sum(|k| k.page),
            sum(|k| k.turn),
            sum(|k| k.culling),
            sum(|k| k.stood),
            told.join("; ")
        ))
    }
}

/// The waves since the last line.
struct Totals {
    waves: u32,
    /// Waves with more tasks than have room, or with one that did not end.
    unmeasured: u32,
    ns: u64,
    idle: u64,
    threads_ns: u64,
    tasks: usize,
    /// Waves whose longest task began late.
    longest_late: u32,
    /// By the wave's number in its frame: waves, ns.
    numbers: Vec<(u32, u64)>,
    ids: Vec<ById>,
    /// The longest wave and its number in its frame.
    worst: Option<(Wave, usize)>,
    kinds: Kinds,
}

impl Totals {
    const NEW: Totals = Totals {
        waves: 0,
        unmeasured: 0,
        ns: 0,
        idle: 0,
        threads_ns: 0,
        tasks: 0,
        longest_late: 0,
        numbers: Vec::new(),
        ids: Vec::new(),
        worst: None,
        kinds: Kinds(Vec::new()),
    };

    fn add(&mut self, wave: Option<Wave>, number: usize) {
        let Some(wave) = wave else {
            self.unmeasured += 1;
            return;
        };
        self.waves += 1;
        self.ns += wave.ns;
        self.idle += wave.idle;
        self.threads_ns += wave.ns * u64::from(wave.threads);
        self.tasks += wave.tasks;
        self.longest_late += u32::from(wave.longest.first().is_some_and(|t| t.late >= LATE));
        if number < 64 {
            if self.numbers.len() <= number {
                self.numbers.resize(number + 1, (0, 0));
            }
            self.numbers[number].0 += 1;
            self.numbers[number].1 += wave.ns;
        }
        for task in &wave.longest {
            let at = self.ids.iter().position(|i| i.id == task.id).unwrap_or_else(|| {
                self.ids.push(ById { id: task.id, waves: 0, ns: 0, late: 0, late_waves: 0 });
                self.ids.len() - 1
            });
            let sum = &mut self.ids[at];
            sum.waves += 1;
            sum.ns += task.ns;
            sum.late += task.late;
            sum.late_waves += u32::from(task.late >= LATE);
        }
        if self.worst.as_ref().is_none_or(|(worst, _)| wave.ns > worst.ns) {
            self.worst = Some((wave, number));
        }
    }

    /// The line over `frames` frames; `None` without a wave.
    fn line(mut self, frames: f64) -> Option<String> {
        if self.waves == 0 && self.unmeasured == 0 {
            return None;
        }
        if self.waves == 0 {
            return Some(format!("  recording waves since the last line: {}, none measured", self.unmeasured));
        }
        let ms = |ns: u64| ns as f64 / 1e6;
        let n = f64::from(self.waves);
        // The waves of a frame that take most, in the frame's order.
        let mut numbers: Vec<(usize, u32, u64)> =
            self.numbers.iter().enumerate().filter(|(_, w)| w.0 > 0).map(|(i, w)| (i, w.0, w.1)).collect();
        numbers.sort_by_key(|w| std::cmp::Reverse(w.2));
        numbers.truncate(4);
        numbers.sort_unstable();
        let numbers: Vec<String> =
            numbers.iter().map(|&(i, waves, ns)| format!("wave {} {:.1}", i + 1, ms(ns) / f64::from(waves))).collect();
        self.ids.sort_by_key(|i| std::cmp::Reverse(i.ns));
        let ids: Vec<String> = self
            .ids
            .iter()
            .take(TOLD)
            .map(|i| {
                let waves = f64::from(i.waves);
                format!(
                    "id {} in {} waves, {:.1} long, began at {:.1} ({} times at 2 or later)",
                    i.id,
                    i.waves,
                    ms(i.ns) / waves,
                    ms(i.late) / waves,
                    i.late_waves
                )
            })
            .collect();
        let worst = self.worst.as_ref().map_or_else(String::new, |(wave, number)| {
            let tasks: Vec<String> =
                wave.longest.iter().map(|t| format!("id {} {:.1} from {:.1}", t.id, ms(t.ns), ms(t.late))).collect();
            format!(
                "; the longest, wave {} of its frame, {:.1}: {}, threads idle {:.1}",
                number + 1,
                ms(wave.ns),
                tasks.join(", "),
                ms(wave.idle)
            )
        });
        let unmeasured =
            if self.unmeasured == 0 { String::new() } else { format!(" and {} not measured", self.unmeasured) };
        Some(format!(
            "  recording waves since the last line, ms: {}{unmeasured} ({:.1} a frame, {:.0} tasks each), {:.1} long each \
             ({}), threads idle {:.1} a wave ({:.0}% of theirs); the longest task began at 2 or later in {:.0}% of them; \
             most of the three longest tasks: {}{worst}",
            self.waves,
            n / frames.max(1.0),
            self.tasks as f64 / n,
            ms(self.ns) / n,
            numbers.join(", "),
            ms(self.idle) / n,
            100.0 * self.idle as f64 / (self.threads_ns.max(1)) as f64,
            100.0 * f64::from(self.longest_late) / n,
            ids.join("; ")
        ))
    }
}

static TOTALS: Mutex<Totals> = Mutex::new(Totals::NEW);

fn line(frames: f64) -> Option<String> {
    let totals = std::mem::replace(&mut *TOTALS.lock().unwrap_or_else(|e| e.into_inner()), Totals::NEW);
    let pages = (TAKES.swap(0, Ordering::Relaxed), NO_PAGE.swap(0, Ordering::Relaxed), LEAST.swap(u32::MAX, Ordering::Relaxed));
    // (Taken in any case: they are since the last line.)
    let (asked, late) = (larp_gpu::listcount::take(), larp_gpu::listcount::late());
    let kinds = totals.kinds.line(totals.waves, cycle_ns(), pages, &asked).map(|line| match late {
        Some(late) => format!("{line}; {late}"),
        None => line,
    });
    *KINDS.lock().unwrap_or_else(|e| e.into_inner()) = kinds;
    totals.line(frames)
}

/// The second line of the same waves: what [`line`], called before, left.
static KINDS: Mutex<Option<String>> = Mutex::new(None);

fn kinds_line(_: f64) -> Option<String> {
    KINDS.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// The wave before is over: its tasks into [`TOTALS`].
fn wave_over() {
    let began = BEGAN.load(Ordering::Relaxed);
    let count = NEXT.load(Ordering::Acquire);
    if began == 0 || count == 0 {
        return;
    }
    let Ok(mut totals) = TOTALS.try_lock() else { return };
    let mut tasks = [Ran::default(); TASKS];
    let wave = (count <= TASKS).then(|| {
        for (task, slot) in tasks.iter_mut().zip(&SLOTS[..count]) {
            let ended = slot.ended.load(Ordering::Acquire);
            *task = Ran {
                id: slot.id.load(Ordering::Relaxed),
                place: slot.place.load(Ordering::Relaxed),
                pages: slot.pages.load(Ordering::Relaxed),
                taken: slot.taken.load(Ordering::Relaxed),
                began: slot.began.load(Ordering::Relaxed),
                ended,
                cycles: slot.cycles.load(Ordering::Relaxed),
                page: slot.page.load(Ordering::Relaxed),
                turn: slot.turn.load(Ordering::Relaxed),
            };
        }
        measured(began, WAVE_THREADS.load(Ordering::Relaxed), &tasks[..count])
    });
    let wave = wave.flatten();
    if wave.is_some() {
        let mut stood = [(0, 0, 0); TASKS];
        let sent = SENDS.load(Ordering::Relaxed).min(TASKS);
        for (to, from) in stood.iter_mut().zip(&STOOD[..sent]) {
            *to = (from.0.load(Ordering::Relaxed), from.1.load(Ordering::Relaxed), from.2.load(Ordering::Relaxed));
        }
        totals.kinds.add(began, &tasks[..count], &stood[..sent]);
    }
    totals.add(wave, WAVE_NUMBER.load(Ordering::Relaxed));
}

/// The render thread begins a frame: its next wave is the first again.
pub fn frame_begins() {
    RENDER_FRAME.fetch_add(1, Ordering::Relaxed);
}

/// The title's thread is about to wake the first of `threads` recording
/// threads for a wave, in the render thread's frame `frame`.
fn wave_begins(threads: u32, frame: u64) {
    wave_over();
    let number = if WAVE_FRAME.swap(frame, Ordering::Relaxed) == frame { WAVE_NUMBER.load(Ordering::Relaxed) + 1 } else { 0 };
    WAVE_NUMBER.store(number, Ordering::Relaxed);
    WAVE_THREADS.store(threads, Ordering::Relaxed);
    SENDS.store(0, Ordering::Relaxed);
    NEXT.store(0, Ordering::Release);
    BEGAN.store(clock(), Ordering::Release);
}

/// A recording thread is about to take a task off the queue, `free` pages
/// belonging to none ([`super::first`] calls this, on or off).
pub(super) fn claims(free: u32) {
    if ORIGIN.get().is_none() {
        return;
    }
    TAKEN.set(clock());
    TAKES.fetch_add(1, Ordering::Relaxed);
    if free == 0 {
        NO_PAGE.fetch_add(1, Ordering::Relaxed);
    }
    if free < LEAST.load(Ordering::Relaxed) {
        LEAST.fetch_min(free, Ordering::Relaxed);
    }
}

/// A recording thread begins task `id`, the list's `place`: its slot, if
/// there is room.
fn task_begins(id: u32, place: u32) -> Option<&'static Slot> {
    let slot = SLOTS.get(NEXT.fetch_add(1, Ordering::AcqRel))?;
    slot.id.store(id, Ordering::Relaxed);
    slot.place.store(place, Ordering::Relaxed);
    slot.ended.store(0, Ordering::Relaxed);
    slot.page.store(0, Ordering::Relaxed);
    slot.turn.store(0, Ordering::Relaxed);
    let now = clock();
    let taken = TAKEN.replace(0);
    slot.taken.store(if taken == 0 { now } else { taken }, Ordering::Relaxed);
    slot.began.store(now, Ordering::Relaxed);
    PRESENT.set(Some(slot));
    // (What it ran before, until the end has the difference.)
    slot.cycles.store(cycles(), Ordering::Relaxed);
    Some(slot)
}

fn task_ends(slot: &Slot, pages: u32) {
    PRESENT.set(None);
    slot.pages.store(pages, Ordering::Relaxed);
    slot.cycles.store(cycles().saturating_sub(slot.cycles.load(Ordering::Relaxed)), Ordering::Relaxed);
    slot.ended.store(clock(), Ordering::Release);
}

/// At [`STAND`], in place of the title's `wait(semaphore, count)`: a thread
/// stands for a page or for its task's turn. It returns to the caller of
/// the function it is in.
extern "system-unwind" fn stands(semaphore: usize, count: usize) -> usize {
    if !ASKS_PAGE.get() {
        larp_hle::waits_for_its_turn();
    }
    let from = clock();
    // SAFETY: the function the jump named, with its two arguments.
    let wait: extern "system-unwind" fn(usize, usize) -> usize =
        unsafe { std::mem::transmute(BASE.load(Ordering::Relaxed) + WAIT_SEMAPHORE) };
    let result = wait(semaphore, count);
    // (No task: the render thread's own phases.)
    if let Some(slot) = PRESENT.get() {
        let sum = if ASKS_PAGE.get() { &slot.page } else { &slot.turn };
        sum.store(sum.load(Ordering::Relaxed) + clock().saturating_sub(from), Ordering::Relaxed);
    }
    result
}

/// At each [`PAGE`], in place of the title's `wait_for_page_or_turn`: the
/// same, and what it stands is for a page.
extern "system-unwind" fn page(budget: usize, page: usize, or_turn: usize) -> usize {
    ASKS_PAGE.set(true);
    // SAFETY: the function the calls named, with its three arguments.
    let ask: extern "system-unwind" fn(usize, usize, usize) -> usize =
        unsafe { std::mem::transmute(BASE.load(Ordering::Relaxed) + PAGE_OR_TURN) };
    let result = ask(budget, page, or_turn);
    ASKS_PAGE.set(false);
    result
}

/// At [`SENT`], in place of the title's `wait(event)`: the render thread is
/// to send the next task's lists.
extern "system-unwind" fn sends(event: usize) -> usize {
    let base = BASE.load(Ordering::Relaxed);
    let from = clock();
    // SAFETY: the function the call named, with its one argument.
    let wait: extern "system-unwind" fn(usize) -> usize = unsafe { std::mem::transmute(base + WAIT_EVENT) };
    let result = wait(event);
    let n = SENDS.fetch_add(1, Ordering::Relaxed);
    if let Some((id, stood, came)) = STOOD.get(n) {
        // SAFETY: the wave's n-th task, in the title's array of 128.
        id.store(unsafe { ((base + first::TASKS + n * first::TASK + first::ID) as *const u32).read_volatile() }, Ordering::Relaxed);
        stood.store(clock().saturating_sub(from), Ordering::Relaxed);
        came.store(from, Ordering::Relaxed);
    }
    result
}

/// At [`WAKE`], in place of the title's `SetEvent`.
extern "system-unwind" fn wakes(event: usize) -> i32 {
    let base = BASE.load(Ordering::Relaxed);
    // SAFETY: the title's word, in its mapped image.
    let threads = unsafe { ((base + THREADS) as *const u32).read_volatile() };
    let woken = WOKEN.load(Ordering::Relaxed);
    if woken == 0 {
        wave_begins(threads, RENDER_FRAME.load(Ordering::Relaxed));
    }
    WOKEN.store(if woken + 1 >= threads { 0 } else { woken + 1 }, Ordering::Relaxed);
    // SAFETY: the function the call named, with its one argument.
    let set: extern "system-unwind" fn(usize) -> i32 = unsafe { std::mem::transmute(base + SET_EVENT) };
    set(event)
}

/// At [`TASK`], in place of the title's `run_task`. (Nothing here has a
/// destructor: an exception of the title's may pass through.)
extern "system-unwind" fn task(task: usize, context: usize, compute: usize) -> usize {
    // SAFETY: a task off the title's queue: its phase's address first, the
    // phase's id at 0x1C (`run_task` reads both, [`CODE`]).
    let id = unsafe { ((task as *const usize).read() as *const u32).byte_add(0x1C).read() };
    let base = BASE.load(Ordering::Relaxed);
    let slot = task_begins(id, (task.wrapping_sub(base + first::TASKS) / first::TASK) as u32);
    // SAFETY: the function the call named, with its three arguments.
    let run: extern "system-unwind" fn(usize, usize, usize) -> usize =
        unsafe { std::mem::transmute(base + RUN_TASK) };
    // (Said anew at each task: an exception may have ended the one before.)
    larp_gpu::listcount::counting(id == LIGHTING);
    larp_hle::split_task(id == LIGHTING, clock().saturating_sub(BEGAN.load(Ordering::Relaxed)));
    waits::in_task(true);
    let result = run(task, context, compute);
    waits::in_task(false);
    larp_hle::split_task(false, 0);
    larp_gpu::listcount::counting(false);
    if let Some(slot) = slot {
        // SAFETY: the same task's budget. Its lists are not sent before the
        // thread sets its event, which comes after this.
        let budget = unsafe { ((task + first::BUDGET) as *const u32).read_volatile() };
        task_ends(slot, first::used(budget));
    }
    result
}

/// Where the `Sleep(0)` of a recording task returns to: a phase's function
/// begins with a call of one that takes a flag byte and, having taken it,
/// goes on to `Sleep(0)`. The thread gives up its time slice there, in the
/// middle of a task whose lists the render thread waits for.
const TASK_SLEEP: usize = 0x98_6B03;
/// The code that says so.
const TASK_SLEEP_CODE: [(usize, &[u8]); 3] = [
    // push rsi; push rdi; sub rsp, 0x28; mov rsi, rcx; mov ecx, 1; call 0x11FA20;
    // then, at TASK_SLEEP: mov edx, [rsi + 8]; mov rcx, rsi; mov r8b, 1
    (
        0x98_6AF0,
        &[
            0x56, 0x57, 0x48, 0x83, 0xEC, 0x28, 0x48, 0x89, 0xCE, 0xB9, 0x01, 0x00, 0x00, 0x00, 0xE8, 0x1D, 0x8F, 0x79, 0xFF,
            0x8B, 0x56, 0x08, 0x48, 0x89, 0xF1, 0x41, 0xB0, 0x01,
        ],
    ),
    // After its load of the TLS array (9 bytes, which the loader may have
    // rewritten): lea rdx, [flags]; mov r8b, 1; mov rax, [rax]; mov [rax + 0xFF0], ecx;
    // mov ecx, ecx; xor eax, eax; lock cmpxchg [rcx + rdx], r8b; je 0x4FB0E90; ret
    (
        0x11_FA29,
        &[
            0x48, 0x8D, 0x15, 0xEC, 0xA6, 0x87, 0x09, 0x41, 0xB0, 0x01, 0x48, 0x8B, 0x00, 0x89, 0x88, 0xF0, 0x0F, 0x00, 0x00, 0x89,
            0xC9, 0x31, 0xC0, 0xF0, 0x44, 0x0F, 0xB0, 0x04, 0x11, 0x0F, 0x84, 0x44, 0x14, 0xE9, 0x04, 0xC3,
        ],
    ),
    // xor ecx, ecx; jmp [Sleep]
    (0x4FB_0E90, &[0x31, 0xC9, 0x48, 0xFF, 0x25, 0xFF, 0x2C, 0x7E, 0x01]),
];

/// Leaves the recording tasks' `Sleep(0)` out ([`Win::TaskSleep`]) if the code
/// at `base` is that one. Call where [`TASK`] is hooked, which says when a
/// thread is in a task.
fn leave_out_sleep(base: usize) {
    if !smallwins::on(Win::TaskSleep) {
        return;
    }
    // SAFETY: the build's image, mapped at `base`; offsets inside its code.
    match differs(&TASK_SLEEP_CODE, |at, len| unsafe { std::slice::from_raw_parts((base + at) as *const u8, len) }.to_vec()) {
        None => {
            waits::leave_out_task_sleep(TASK_SLEEP);
            tracing::info!("hook: recording tasks: their Sleep(0) at title+{TASK_SLEEP:#x} is left out ({})", Win::TaskSleep.name());
        }
        Some((at, found)) => {
            tracing::warn!("hook: recording tasks: title+{at:#x} has other code than known ({found:02x?}); their Sleep(0) stays");
        }
    }
}

/// [`task`] where nothing is timed: only the layer is told of the lighting.
extern "system-unwind" fn task_told(task: usize, context: usize, compute: usize) -> usize {
    // SAFETY: as in [`task`].
    let id = unsafe { ((task as *const usize).read() as *const u32).byte_add(0x1C).read() };
    // SAFETY: the function the call named, with its three arguments.
    let run: extern "system-unwind" fn(usize, usize, usize) -> usize =
        unsafe { std::mem::transmute(BASE.load(Ordering::Relaxed) + RUN_TASK) };
    larp_hle::split_task(id == LIGHTING, 0);
    waits::in_task(true);
    let result = run(task, context, compute);
    waits::in_task(false);
    larp_hle::split_task(false, 0);
    result
}

/// The first place where the code is not `code`'s, with what is there.
/// `read` gives the bytes at an offset.
pub(super) fn differs(code: &[(usize, &'static [u8])], read: impl Fn(usize, usize) -> Vec<u8>) -> Option<(usize, Vec<u8>)> {
    code.iter()
        .copied()
        .map(|(at, code)| (at, code, read(at, code.len())))
        .find(|(_, code, found)| found != code)
        .map(|(at, _, found)| (at, found))
}

/// Times the recording threads' tasks from here on, if the processor lines
/// are on and the code at `base` is what this was read from; and tells the
/// layer of the lighting's, if its lists are to be written down. Call after
/// `recording_threads` and before the title runs.
pub fn install(blake3_hex: &str, base: usize) {
    let (timed, split) = (larp_hle::cpuline::on(), larp_hle::split_asked());
    if !timed && !split && !smallwins::on(Win::TaskSleep) {
        return;
    }
    const UNTIMED: &str = "the waves of recording tasks are not timed (LARP_CPU_LINE)";
    const PLAIN: &str = "the lighting's lists are not written down (LARP_SUBRENDER_SPLIT has no effect)";
    let without = match (timed, split) {
        (true, true) => format!("{UNTIMED}, and {PLAIN}"),
        (true, false) => UNTIMED.to_owned(),
        (false, true) => PLAIN.to_owned(),
        (false, false) => format!("their Sleep(0) stays ({} has no effect)", Win::TaskSleep.name()),
    };
    if larp_game::hooks::hooks(blake3_hex).and_then(|h| h.subrender).is_none_or(|s| s.run_phases != RUN_PHASES) {
        tracing::info!("hook: none for this build (recording tasks): {without}");
        return;
    }
    // SAFETY: the build's image, mapped at `base`; offsets inside its code.
    if let Some((at, found)) = differs(&CODE, |at, len| unsafe { std::slice::from_raw_parts((base + at) as *const u8, len) }.to_vec()) {
        tracing::warn!("hook: recording tasks: title+{at:#x} has other code than the title's file ({found:02x?}): {without}");
        return;
    }
    BASE.store(base, Ordering::Relaxed);
    if !timed {
        // SAFETY: a direct call just compared, no title code runs yet, and a
        // function of ours with the signature of the one it named.
        match unsafe { larp_loader::call_site(base + TASK.0, &TASK.1, task_told as *const () as usize) } {
            Ok(_) => {
                tracing::info!("hook: recording tasks: told to the layer, untimed (LARP_SUBRENDER_SPLIT, {})", Win::TaskSleep.name());
                leave_out_sleep(base);
            }
            Err(e) => tracing::warn!("hook: recording tasks: run_task at title+{:#x} not placed: {e}; {without}", TASK.0),
        }
        return;
    }
    origin();
    // The wake last: without it the others fill slots that nothing reads.
    let pages = PAGE.map(|site| ("a wait for a page", site, page as *const () as usize));
    let others = [
        ("the waits' end", STAND, stands as *const () as usize),
        ("the wait for a task", SENT, sends as *const () as usize),
        ("run_task", TASK, task as *const () as usize),
        ("the wake", WAKE, wakes as *const () as usize),
    ];
    for (what, (at, branch), hook) in pages.into_iter().chain(others) {
        let place = if branch[0] == 0xE9 { larp_loader::jump_site } else { larp_loader::call_site };
        // SAFETY: a direct call or jump just compared, no title code runs
        // yet, and a function of ours with the signature of the one it named.
        if let Err(e) = unsafe { place(base + at, &branch, hook) } {
            tracing::warn!("hook: recording tasks: {what} at title+{at:#x} not placed: {e}; {without}");
            return;
        }
    }
    leave_out_sleep(base);
    larp_hle::cpuline::on_line(line);
    larp_hle::cpuline::on_line(kinds_line);
    tracing::info!("hook: recording tasks: each wave and its tasks timed for the processor lines (LARP_CPU_LINE)");
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const MS: u64 = 1_000_000;

    fn ran(&(id, began, ended): &(u32, u64, u64)) -> Ran {
        Ran { id, taken: began, began, ended, ..Ran::default() }
    }

    /// Tasks of (id, begin, end).
    fn measured(began: u64, threads: u32, tasks: &[(u32, u64, u64)]) -> Option<Wave> {
        super::measured(began, threads, &tasks.iter().map(ran).collect::<Vec<_>>())
    }

    #[test]
    fn a_wave_has_its_length_its_idle_time_and_its_longest_tasks() {
        // Two threads, begun at 10 ms: one runs 4 then 1 ms, the other 2,
        // waits, then the longest from 5 ms on.
        let at = |ms: u64| (10 + ms) * MS;
        let tasks = [(3, at(0), at(4)), (5, at(0), at(2)), (7, at(4), at(5)), (17, at(5), at(12))];
        let wave = measured(at(0), 2, &tasks).unwrap();
        assert_eq!((wave.ns, wave.idle, wave.tasks), (12 * MS, (24 - 14) * MS, 4));
        assert_eq!(
            wave.longest,
            [Task { id: 17, ns: 7 * MS, late: 5 * MS }, Task { id: 3, ns: 4 * MS, late: 0 }, Task { id: 5, ns: 2 * MS, late: 0 }]
        );
        assert_eq!(measured(at(0), 2, &[]), None);
        // One that did not come back, or one of a wave before.
        assert_eq!(measured(at(0), 2, &[(1, at(0), 0)]), None);
        assert_eq!(measured(at(3), 2, &[(1, at(0), at(1))]), None);
    }

    #[test]
    fn the_second_line_says_what_the_lengths_are_made_of() {
        assert_eq!(Kinds::default().line(0, 1.0, (0, 0, 0), &[0; ASKED]), None);
        let mut kinds = Kinds::default();
        let at = |ms: u64| 100 * MS + ms * MS;
        let task = |id, place, taken, began, ended, cycles, page, turn| Ran {
            id,
            place,
            pages: if id == 1 { 5 } else { 0 },
            taken: at(taken),
            began: at(began),
            ended: at(ended),
            cycles: cycles * MS,
            page: page * MS,
            turn: turn * MS,
        };
        for _ in 0..2 {
            let tasks = [task(69, 0, 0, 1, 9, 16, 0, 0), task(1, 7, 1, 1, 21, 20, 4, 6), task(3, 1, 9, 9, 10, 2, 0, 0)];
            kinds.add(at(0), &tasks, &[(69, 9 * MS, at(0)), (3, 0, at(9)), (1, 11 * MS, at(10))]);
        }
        let mut asked = [0; ASKED];
        asked[0] = 38;
        let line = kinds.line(2, 0.5, (200, 3, 0), &asked).unwrap();
        let (line, asks) = line.split_once("; what id 1 asks of its lists each time: ").unwrap();
        assert!(asks.starts_with("lists opened 19.0, indirect dispatches 0.0, "), "{asks}");
        println!("{line}");
        assert_eq!(
            line,
            "  recording tasks, ms a wave: 29.0 long together, 19.0 of it on a processor, standing for a command page 4.0, \
             standing for their turn to be sent 6.0; before they began, for their culling 1.0; the render thread stood 20.0 for \
             tasks it was to send, most for id 1 (11.0), id 69 (9.0); it came to id 1 at 10.0 and stood 11.0 for it; the wave's \
             last task to end: id 1 in 2 (11.0 after the others); free command pages at 200 takes: 0 at least, none at 2% of \
             them; id 1 2 times: place 8, begun as number 2, taken at 1.0, for its culling 0.0, 20.0 long, 10.0 on a processor, \
             for a page 4.0, for its turn 6.0, 5.0 command pages held at its end; id 69 2 times: place 1, begun as number 1, \
             taken at 0.0, for its culling 1.0, 8.0 long, 8.0 on a processor, for a page 0.0, for its turn 0.0, 0.0 command pages \
             held at its end; id 3 2 times: place 2, begun as number 3, taken at 9.0, for its culling 0.0, 1.0 long, 1.0 on a \
             processor, for a page 0.0, for its turn 0.0, 0.0 command pages held at its end"
        );
    }

    #[test]
    fn the_line_says_the_waves_the_tasks_and_the_longest() {
        assert_eq!(Totals::NEW.line(10.0), None);
        let mut totals = Totals::NEW;
        for _ in 0..10 {
            totals.add(measured(MS, 2, &[(3, MS, 5 * MS), (17, 4 * MS, 11 * MS)]), 0);
            totals.add(measured(MS, 2, &[(9, MS, 3 * MS)]), 1);
        }
        totals.add(measured(MS, 2, &[(3, MS, 2 * MS), (17, 6 * MS, 16 * MS)]), 0);
        totals.add(None, 2);
        let line = totals.line(11.0).unwrap();
        println!("{line}");
        assert_eq!(
            line,
            "  recording waves since the last line, ms: 21 and 1 not measured (1.9 a frame, 2 tasks each), 6.4 long each \
             (wave 1 10.5, wave 2 2.0), threads idle 6.1 a wave (48% of theirs); the longest task began at 2 or later in \
             52% of them; most of the three longest tasks: id 17 in 11 waves, 7.3 long, began at 3.2 (11 times at 2 or \
             later); id 3 in 11 waves, 3.7 long, began at 0.0 (0 times at 2 or later); id 9 in 10 waves, 2.0 long, began \
             at 0.0 (0 times at 2 or later); the longest, wave 1 of its frame, 15.0: id 17 10.0 from 5.0, id 3 1.0 from \
             0.0, threads idle 19.0"
        );
    }

    /// The places of every hook.
    pub(in crate::subrender) fn sites() -> impl Iterator<Item = usize> {
        PAGE.map(|site| site.0).into_iter().chain([STAND.0, SENT.0, TASK.0, WAKE.0])
    }

    /// As before `install`.
    pub(in crate::subrender) fn forget() {
        BASE.store(0, Ordering::Relaxed);
    }

    /// Held by the tests that use the wave's statics.
    pub(in crate::subrender) static ONE: Mutex<()> = Mutex::new(());

    /// Both calls, placed and gone through in memory laid out as the title:
    /// the functions they named get their arguments and give their results.
    #[test]
    fn the_placed_calls_still_reach_what_they_named() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc};
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        static CALLED: Mutex<Vec<[usize; 4]>> = Mutex::new(Vec::new());
        extern "system" fn set_event(event: usize) -> i32 {
            CALLED.lock().unwrap().push([0, event, 0, 0]);
            1
        }
        extern "system" fn run_task(task: usize, context: usize, compute: usize) -> usize {
            CALLED.lock().unwrap().push([1, task, context, compute]);
            // Only the lighting's list calls are counted, and only in it.
            // SAFETY: the test's own task: its phase first, the id at 0x1C.
            let id = unsafe { ((task as *const usize).read() as *const u32).add(7).read() };
            assert_eq!(larp_gpu::listcount::on(), id == LIGHTING);
            std::thread::sleep(std::time::Duration::from_millis(3));
            0x1234_5678_9ABC
        }
        let to = |f: *const ()| {
            // mov rax, f; jmp rax
            let mut code = vec![0x48, 0xB8];
            code.extend((f as u64).to_le_bytes());
            code.extend([0xFF, 0xE0]);
            code
        };
        // sub rsp, 0x28; the call; add rsp, 0x28; ret
        let around = |call: [u8; 5]| [&[0x48, 0x83, 0xEC, 0x28][..], &call, &[0x48, 0x83, 0xC4, 0x28, 0xC3]].concat();
        // SAFETY: memory of ours, as long as the title up to its count of threads.
        let base = unsafe { VirtualAlloc(std::ptr::null(), THREADS + 0x1000, MEM_RESERVE, PAGE_EXECUTE_READWRITE) } as usize;
        assert_ne!(base, 0);
        let write = |at: usize, code: &[u8]| {
            // SAFETY: inside the memory reserved above.
            unsafe {
                assert!(!VirtualAlloc((base + at) as *const _, code.len(), MEM_COMMIT, PAGE_EXECUTE_READWRITE).is_null());
                std::ptr::copy_nonoverlapping(code.as_ptr(), (base + at) as *mut u8, code.len());
            }
        };
        write(SET_EVENT, &to(set_event as *const ()));
        write(RUN_TASK, &to(run_task as *const ()));
        write(THREADS, &2u32.to_le_bytes());
        write(WAKE.0 - 4, &around(WAKE.1));
        write(TASK.0 - 4, &around(TASK.1));
        // SAFETY: the code written above, which nothing runs yet; the
        // functions have the signatures of those the calls name.
        let (wake, run) = unsafe {
            larp_loader::call_site(base + WAKE.0, &WAKE.1, wakes as *const () as usize).unwrap();
            larp_loader::call_site(base + TASK.0, &TASK.1, task as *const () as usize).unwrap();
            (
                std::mem::transmute::<usize, extern "system" fn(usize) -> i32>(base + WAKE.0 - 4),
                std::mem::transmute::<usize, extern "system" fn(usize, usize, usize) -> usize>(base + TASK.0 - 4),
            )
        };
        origin();
        BASE.store(base, Ordering::Relaxed);
        *TOTALS.lock().unwrap() = Totals::NEW;
        BEGAN.store(0, Ordering::Relaxed);
        let mut phase = [0u32; 8];
        phase[7] = 42;
        // A task: its phase, and its budget at 0x28 with 7 pages to use, 3 used.
        let queued = [phase.as_ptr() as usize, 0, 0, 0, 0, 0x0004_0307];
        for wave in 0..2 {
            assert_eq!((wake(100 + wave), wake(200 + wave)), (1, 1));
            assert_eq!(run(queued.as_ptr() as usize, 7, 9), 0x1234_5678_9ABC);
            assert!(!larp_gpu::listcount::on());
            phase[7] = LIGHTING;
        }
        let called = std::mem::take(&mut *CALLED.lock().unwrap());
        let task = [1, queued.as_ptr() as usize, 7, 9];
        assert_eq!(called, [[0, 100, 0, 0], [0, 200, 0, 0], task, [0, 101, 0, 0], [0, 201, 0, 0], task]);
        // The first wave was over at the second's first wake.
        let totals = std::mem::replace(&mut *TOTALS.lock().unwrap(), Totals::NEW);
        assert_eq!((totals.waves, totals.unmeasured, totals.tasks, totals.kinds.0[0].pages), (1, 0, 1, 3));
        let (worst, _) = totals.worst.unwrap();
        assert!(worst.threads == 2 && worst.longest[0].id == 42 && worst.longest[0].ns >= 3 * MS, "{worst:?}");
        BEGAN.store(0, Ordering::Relaxed);
        NEXT.store(0, Ordering::Relaxed);
    }

    /// The waits inside a task and the render thread's for a task, with the
    /// title's own instructions around the placed branches: the arguments
    /// and results pass, the jump returns to the caller of the function it
    /// is in, and the time goes to the right one.
    #[test]
    fn the_waits_reach_what_they_named_and_are_told_apart() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc};
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        static CALLED: Mutex<Vec<[usize; 2]>> = Mutex::new(Vec::new());
        extern "system" fn wait_semaphore(semaphore: usize, count: usize) -> usize {
            CALLED.lock().unwrap().push([semaphore, count]);
            std::thread::sleep(std::time::Duration::from_millis(3));
            0x77
        }
        extern "system" fn wait_event(event: usize) -> usize {
            CALLED.lock().unwrap().push([event, 0]);
            std::thread::sleep(std::time::Duration::from_millis(5));
            0x88
        }
        // SAFETY: memory of ours, as long as the title up to its count of threads.
        let base = unsafe { VirtualAlloc(std::ptr::null(), THREADS + 0x1000, MEM_RESERVE, PAGE_EXECUTE_READWRITE) } as usize;
        assert_ne!(base, 0);
        let write = |at: usize, code: &[u8]| {
            // SAFETY: inside the memory reserved above.
            unsafe {
                assert!(!VirtualAlloc((base + at) as *const _, code.len(), MEM_COMMIT, PAGE_EXECUTE_READWRITE).is_null());
                std::ptr::copy_nonoverlapping(code.as_ptr(), (base + at) as *mut u8, code.len());
            }
        };
        let to = |f: *const ()| [&[0x48, 0xB8][..], &(f as u64).to_le_bytes(), &[0xFF, 0xE0]].concat();
        for (at, code) in CODE {
            write(at, code);
        }
        write(WAIT_SEMAPHORE, &to(wait_semaphore as *const ()));
        write(WAIT_EVENT, &to(wait_event as *const ()));
        // The title's function up to its wait: push rsi; xor r10d, r10d; jmp
        // to the end's first instruction. Its threads' semaphores: 0x5E3A.
        let mut start = vec![0x56, 0x45, 0x31, 0xD2, 0xE9];
        start.extend((0x3_7AB4 - (PAGE_OR_TURN as i32 + 9)).to_le_bytes());
        write(PAGE_OR_TURN, &start);
        // lea rax, [the semaphores], as moved: not where the build has them.
        const MOVED: usize = 0x75E_0000;
        write(0x3_7AB4, &[&[0x48, 0x8D, 0x05][..], &((MOVED - 0x3_7ABB) as u32).to_le_bytes()].concat());
        write(MOVED, &0x5E3Ausize.to_le_bytes());
        // Around each: push rdi; sub rsp, 0x20; mov rdi, rcx; (the title's); add rsp, 0x20; pop rdi; ret
        let leave = [0x48, 0x83, 0xC4, 0x20, 0x5F, 0xC3];
        for (at, _) in PAGE {
            write(at - 16, &[0x57, 0x48, 0x83, 0xEC, 0x20, 0x48, 0x89, 0xCF]);
            write(at + 5, &leave);
        }
        write(SENT.0 - 8, &[0x57, 0x48, 0x83, 0xEC, 0x20, 0x48, 0x89, 0xCF]);
        write(SENT.0 + 5, &leave);
        for (n, id) in [66u32, 1].into_iter().enumerate() {
            write(first::TASKS + n * first::TASK + first::ID, &id.to_le_bytes());
        }
        let of = |at: usize| {
            // SAFETY: the code written above.
            unsafe { std::mem::transmute::<usize, extern "system" fn(usize) -> usize>(base + at) }
        };
        // SAFETY: as above, which nothing runs yet; the hooks have the
        // signatures of what the branches name.
        unsafe {
            for (at, call) in PAGE {
                larp_loader::call_site(base + at, &call, page as *const () as usize).unwrap();
            }
            larp_loader::call_site(base + SENT.0, &SENT.1, sends as *const () as usize).unwrap();
            assert!(larp_loader::call_site(base + STAND.0, &STAND.1, stands as *const () as usize).is_err());
            larp_loader::jump_site(base + STAND.0, &STAND.1, stands as *const () as usize).unwrap();
        }
        origin();
        BASE.store(base, Ordering::Relaxed);
        *TOTALS.lock().unwrap() = Totals::NEW;
        BEGAN.store(0, Ordering::Relaxed);
        // Off a task: nothing is kept.
        assert_eq!(of(PAGE_OR_TURN)(5), 0x77);
        wave_begins(8, 1);
        claims(0);
        let slot = task_begins(1, 1).unwrap();
        assert_eq!(of(PAGE_OR_TURN)(5), 0x77);
        for (at, _) in PAGE {
            assert_eq!(of(at - 16)(5), 0x77);
        }
        assert_eq!(of(PAGE_OR_TURN)(5), 0x77);
        task_ends(slot, 0);
        assert_eq!([of(SENT.0 - 8)(100), of(SENT.0 - 8)(101)], [0x88; 2]);
        let called = std::mem::take(&mut *CALLED.lock().unwrap());
        assert_eq!(called[..7], [[0x5E3A, 1]; 7]);
        assert_eq!(called[7..], [[100, 0], [101, 0]]);
        wave_begins(8, 2);
        let totals = std::mem::replace(&mut *TOTALS.lock().unwrap(), Totals::NEW);
        let mut kinds = totals.kinds;
        let (lighting, other) = (*kinds.of(1), *kinds.of(66));
        assert!(lighting.page >= 12 * MS && lighting.turn >= 6 * MS && lighting.page > lighting.turn, "{} {}", lighting.page, lighting.turn);
        assert!(lighting.page + lighting.turn <= lighting.ns && lighting.cycles as f64 * cycle_ns() < lighting.ns as f64);
        assert_eq!((lighting.tasks, lighting.place, lighting.number, other.tasks), (1, 2, 1, 0));
        assert!(lighting.stood >= 5 * MS && other.stood >= 5 * MS);
        BEGAN.store(0, Ordering::Relaxed);
        NEXT.store(0, Ordering::Relaxed);
        TAKES.store(0, Ordering::Relaxed);
        NO_PAGE.store(0, Ordering::Relaxed);
    }

    /// The hooks' own bookkeeping with threads in place of the title's.
    #[test]
    fn waves_of_real_threads_are_measured_at_the_next_ones_begin() {
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        *TOTALS.lock().unwrap() = Totals::NEW;
        BEGAN.store(0, Ordering::Relaxed);
        origin();
        let wave = |frame: u64, tasks: u32| {
            wave_begins(4, frame);
            std::thread::scope(|s| {
                for thread in 0..4u32 {
                    s.spawn(move || {
                        for id in (0..tasks).filter(|id| id % 4 == thread) {
                            let slot = task_begins(id, id);
                            std::thread::sleep(std::time::Duration::from_millis(2));
                            if let Some(slot) = slot {
                                task_ends(slot, 0);
                            }
                        }
                    });
                }
            });
        };
        wave(7, 8);
        wave(7, TASKS as u32 + 4);
        wave(8, 4);
        // (The last wave is read at the next one's begin.)
        wave_begins(4, 9);
        let totals = std::mem::replace(&mut *TOTALS.lock().unwrap(), Totals::NEW);
        assert_eq!((totals.waves, totals.unmeasured, totals.tasks), (2, 1, 12));
        assert_eq!(totals.numbers.iter().map(|n| n.0).collect::<Vec<_>>(), [2], "each the first of its frame");
        assert!(totals.ns >= 6 * MS && totals.idle < totals.threads_ns, "{} {} {}", totals.ns, totals.idle, totals.threads_ns);
        // What a task costs: printed with `--nocapture`.
        NEXT.store(0, Ordering::Relaxed);
        let start = Instant::now();
        for _ in 0..100 {
            if let Some(slot) = task_begins(1, 0) {
                task_ends(slot, 0);
            }
        }
        println!("a task's begin and end: {:.0} ns", start.elapsed().as_nanos() as f64 / 100.0);
    }

    #[test]
    fn other_code_is_refused_at_its_place() {
        let of = |at: usize, len: usize| {
            let code = CODE.iter().find(|c| c.0 == at).unwrap().1;
            assert_eq!(code.len(), len);
            code.to_vec()
        };
        assert_eq!(differs(&CODE, of), None);
        for wrong in CODE.map(|c| c.0) {
            let other = |at: usize, len: usize| {
                let mut code = of(at, len);
                code[len - 1] ^= u8::from(at == wrong);
                code
            };
            assert_eq!(differs(&CODE, other).map(|d| d.0), Some(wrong));
        }
        // The calls name what is called in their place.
        let pages = PAGE.map(|site| (site, PAGE_OR_TURN));
        let others = [(WAKE, SET_EVENT), (TASK, RUN_TASK), (SENT, WAIT_EVENT), (STAND, WAIT_SEMAPHORE)];
        for ((at, call), to) in pages.into_iter().chain(others) {
            // Each is among what is compared.
            let (from, code) = CODE.iter().find(|c| (c.0..c.0 + c.1.len()).contains(&at)).unwrap();
            assert_eq!(code[at - from..][..5], call);
            let rel = i32::from_le_bytes(call[1..].try_into().unwrap());
            assert_eq!((at as i64 + 5 + i64::from(rel)) as usize, to);
        }
    }

    /// [`CODE`] against the title's file: `LARP_TEST_TITLE` names it.
    #[test]
    #[ignore = "reads the title's file, named by LARP_TEST_TITLE"]
    fn the_code_is_the_title_files() {
        let read = title_file();
        assert_eq!(differs(&CODE, &read), None);
        assert_eq!(differs(&first::CODE, &read), None);
        assert_eq!(differs(&TASK_SLEEP_CODE, &read), None);
    }

    /// The call returns to [`TASK_SLEEP`], the flag's function goes on to the
    /// last piece, and any other byte of the three refuses.
    #[test]
    fn the_tasks_sleep_is_reached_from_the_place_it_returns_to() {
        let code = |at: usize| TASK_SLEEP_CODE.iter().find(|c| c.0 == at).unwrap().1;
        let to = |from: usize, code: &[u8], rel: usize| {
            (from + rel + 4).wrapping_add_signed(i32::from_le_bytes(code[rel..rel + 4].try_into().unwrap()) as isize)
        };
        let phase = code(0x98_6AF0);
        let call = TASK_SLEEP - 5 - 0x98_6AF0;
        assert_eq!(phase[call], 0xE8);
        assert_eq!(to(0x98_6AF0, phase, call + 1) + 9, 0x11_FA29);
        let flag = code(0x11_FA29);
        let je = flag.len() - 7;
        assert_eq!(flag[je..je + 2], [0x0F, 0x84]);
        assert_eq!(to(0x11_FA29, flag, je + 2), 0x4FB_0E90);
        for (at, code) in TASK_SLEEP_CODE {
            for i in 0..code.len() {
                let read = |of: usize, len: usize| {
                    let mut bytes = TASK_SLEEP_CODE.iter().find(|c| c.0 == of).unwrap().1.to_vec();
                    assert_eq!(bytes.len(), len);
                    bytes[i.min(len - 1)] ^= u8::from(of == at);
                    bytes
                };
                assert_eq!(differs(&TASK_SLEEP_CODE, read).map(|d| d.0), Some(at));
            }
        }
    }

    /// Bytes of the title's file at an offset in its image.
    pub(crate) fn title_file() -> impl Fn(usize, usize) -> Vec<u8> {
        let path = std::env::var_os("LARP_TEST_TITLE").expect("LARP_TEST_TITLE");
        use std::io::{Read, Seek, SeekFrom};
        let mut file = std::fs::File::open(path).unwrap();
        let mut head = vec![0u8; 0x1000];
        file.read_exact(&mut head).unwrap();
        let u16_at = |at: usize| usize::from(u16::from_le_bytes(head[at..at + 2].try_into().unwrap()));
        let u32_at = |at: usize| u32::from_le_bytes(head[at..at + 4].try_into().unwrap()) as usize;
        let pe = u32_at(0x3C);
        let (first, sections) = (pe + 24 + u16_at(pe + 20), u16_at(pe + 6));
        let file = std::cell::RefCell::new(file);
        move |at: usize, len: usize| {
            let u32_at = |at: usize| u32::from_le_bytes(head[at..at + 4].try_into().unwrap()) as usize;
            let section = (0..sections).map(|i| first + 40 * i).find(|&s| (u32_at(s + 12)..u32_at(s + 12) + u32_at(s + 8)).contains(&at));
            let section = section.expect("a section");
            let mut file = file.borrow_mut();
            file.seek(SeekFrom::Start((at - u32_at(section + 12) + u32_at(section + 20)) as u64)).unwrap();
            let mut bytes = vec![0u8; len];
            file.read_exact(&mut bytes).unwrap();
            bytes
        }
    }
}
