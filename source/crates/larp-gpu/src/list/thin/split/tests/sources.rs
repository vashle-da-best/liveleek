//! With two helpers: where a mesh's opacity comes from is told in the lists'
//! order (the last to tell it is kept), and what is made of a ray pass's
//! materials is made in it, with no list standing for either.

use super::two::Two;
use super::*;
use crate::draw::sources::{Counts, Seen, Taken};
use crate::rt_omm_bake::{AlphaSource, source_for_test, source_for_vertex};

/// How often a pipeline looked in vain, found something, and gave up in.
struct Counted([AtomicU32; 3]);
impl Counts for Counted {
    fn counts(&self) -> [&AtomicU32; 3] {
        self.0.each_ref()
    }
}

fn counted() -> Arc<Counted> {
    Arc::new(Counted([const { AtomicU32::new(0) }; 3]))
}

const MESHES: u32 = 24;
const MATERIALS: u32 = 5;
/// Where the lists' meshes lie, and those of the one thread they are held to.
const OURS: u64 = 0x6A_0000_0000;
const ALONE: u64 = 0x6B_0000_0000;

struct Told {
    sources: Vec<AlphaSource>,
    /// The lists' pipelines, and the one thread's.
    of: [Vec<Arc<Counted>>; 2],
    frame: AtomicU32,
}
static TOLD: Mutex<Option<Told>> = Mutex::new(None);

/// Draw `value`: a mesh, a material, and whether it finds anything; made in the
/// lists (0) or by the one thread (1).
fn draw_of(told: &Told, value: u32, who: usize) -> (u64, u32, Taken) {
    let (mesh, rest) = (value % MESHES, value / MESHES);
    let (material, kind) = (rest % MATERIALS, rest / MATERIALS % 8);
    let frame = told.frame.load(SeqCst);
    // (An entry for each: one pushed out by a list before is the one thing told a
    // while later than with one thread, `split::source_seen`.)
    let sig = u64::from(value) << 1 | 1;
    let at = [OURS, ALONE][who] + u64::from(mesh) * 0x1_0000;
    let found = if kind == 0 { Vec::new() } else { vec![(at, told.sources[material as usize].clone())] };
    let counts = told.of[who][material as usize].clone();
    (sig, frame, Taken::of(counts, sig, frame, found, kind == 0 && mesh == 1))
}

/// Each topology call of the stream stands for a draw with an alpha test.
fn draws(stream: &[u64]) {
    for value in topologies(stream) {
        assert!(in_line());
        let (sig, frame, taken) = draw_of(held(&TOLD).as_ref().unwrap(), value, 0);
        if !source_seen(sig, frame, false) {
            source(taken);
        }
        std::hint::spin_loop();
    }
}

fn generation(at: u64) -> Option<u64> {
    source_for_vertex(at).map(|s| s.generation)
}

/// Real threads, runs of lists of all lengths, few meshes with many materials:
/// after each run each mesh has the source it has where one thread makes the
/// same draws list by list, and so do the pipelines' counts.
#[test]
fn sources_are_told_as_with_one_thread() {
    let _alone = alone();
    let sources: Option<Vec<AlphaSource>> = (0..MATERIALS).map(|m| source_for_test(100 + u64::from(m))).collect();
    let Some(sources) = sources else {
        println!("no device: nothing is tried");
        return;
    };
    let _on = On::new();
    let _two = Two::new();
    let pipelines = || (0..MATERIALS).map(|_| counted()).collect::<Vec<_>>();
    *held(&TOLD) = Some(Told { sources, of: [pipelines(), pipelines()], frame: AtomicU32::new(1000) });
    let counts = [N::NoteLate, N::OrderEarly, N::Ordered, N::NotesDiffer];
    let was = counts.map(said);
    let (ahead, other, swapped) = (said(N::SourceAhead), said(N::SourceOther), said(N::SourceSwapped));
    let checked = CHECKED.swap(true, SeqCst);
    let helpers = Helpers::new(2, draws);
    let mut seen: Box<Seen> = vec![(0, 0); 1 << 14].into_boxed_slice();
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut rnd = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) % n
    };
    OPENED.set(Some(|_| {}));
    for run in 0..600 {
        let mut asked = Vec::new();
        begin(0);
        let lists: Vec<Box<List>> = (0..6)
            .map(|_| {
                let list = plain_list();
                reset(&list);
                for _ in 0..if rnd(4) == 0 { 300 } else { 8 } {
                    let value = rnd(u64::from(MESHES * MATERIALS * 8)) as u32;
                    topology(&list, value);
                    asked.push(value);
                }
                draw_by_table(&list);
                close(&list);
                list
            })
            .collect();
        end();
        let from = Instant::now();
        while !held(&LINE).is_empty() || !held(&NOTES).lists.is_empty() {
            assert!(from.elapsed() < Duration::from_secs(20), "a list is left");
            std::thread::yield_now();
        }
        drop(lists);
        let told = held(&TOLD);
        let told = told.as_ref().unwrap();
        for value in asked {
            draw_of(told, value, 1).2.give(&mut seen);
        }
        for mesh in 0..u64::from(MESHES) {
            let [ours, alone] = [OURS, ALONE].map(|at| generation(at + mesh * 0x1_0000));
            assert_eq!(ours, alone, "mesh {mesh} after run {run}");
        }
        for (ours, alone) in told.of[0].iter().zip(&told.of[1]) {
            let read = |c: &Counted| c.0.each_ref().map(|n| n.load(SeqCst));
            assert_eq!(read(ours), read(alone), "how often a pipeline looked, after run {run}");
        }
        told.frame.fetch_add(47, SeqCst);
    }
    OPENED.set(None);
    drop(helpers);
    CHECKED.store(checked, SeqCst);
    let [ahead, other, swapped] = [said(N::SourceAhead) - ahead, said(N::SourceOther) - other, said(N::SourceSwapped) - swapped];
    println!("{ahead} draws put by; {other} times another source for a mesh, {swapped} would have been told the wrong way round");
    assert!(ahead > 0 && swapped > 0, "no list was ever ahead of another that mattered: nothing was tried");
    assert_eq!(counts.map(said), was);
    *held(&TOLD) = None;
}

static GO: AtomicBool = AtomicBool::new(false);
static AHEAD: AtomicBool = AtomicBool::new(false);
fn wait_for(what: &AtomicBool) {
    let from = Instant::now();
    while !what.load(SeqCst) {
        assert!(from.elapsed() < Duration::from_secs(20));
        std::thread::yield_now();
    }
}

fn two_lists(first: u32, second: &[u32]) -> [Box<List>; 2] {
    OPENED.set(Some(|_| {}));
    begin(0);
    let lists = [plain_list(), plain_list()];
    for (list, values) in lists.iter().zip([&[first][..], second]) {
        reset(list);
        values.iter().for_each(|&v| topology(list, v));
        draw_by_table(list);
        close(list);
    }
    end();
    OPENED.set(None);
    let from = Instant::now();
    while !held(&LINE).is_empty() || !held(&NOTES).lists.is_empty() {
        assert!(from.elapsed() < Duration::from_secs(20), "a list is left");
        std::thread::yield_now();
    }
    lists
}

/// The second list tells its source first; the first list's is told before it
/// all the same. The second list's own draw is not looked at twice, and what
/// the log says of it is right.
#[test]
fn a_list_ahead_sees_its_own_draws_and_tells_them_after_the_list_before() {
    const AT: u64 = 0x6C_0000_0000;
    static LOOKED: AtomicU32 = AtomicU32::new(0);
    static EARLY: AtomicBool = AtomicBool::new(false);
    fn stream(s: &[u64]) {
        for value in topologies(s) {
            if value == 1 {
                wait_for(&AHEAD);
            }
            let sig = u64::from(value) << 1 | 1;
            if source_seen(sig, 5000, false) {
                continue;
            }
            LOOKED.fetch_add(1, SeqCst);
            let found = vec![(AT, source_for_test(200 + u64::from(value)).unwrap())];
            source(Taken::of(counted(), sig, 5000, found, false));
            if value == 2 {
                EARLY.store(generation(AT) == Some(202), SeqCst);
                AHEAD.store(true, SeqCst);
            }
        }
    }
    let _alone = alone();
    if source_for_test(1).is_none() {
        println!("no device: nothing is tried");
        return;
    }
    let _on = On::new();
    let _two = Two::new();
    (AHEAD.store(false, SeqCst), LOOKED.store(0, SeqCst));
    let which = [N::Sought, N::SourceAhead, N::SourceSame, N::SourceOther, N::SourceSwapped, N::Ordered, N::NoteLate];
    let was = which.map(said);
    let helpers = Helpers::new(2, stream);
    let lists = two_lists(1, &[2, 2, 2]);
    drop((lists, helpers));
    assert!(!EARLY.load(SeqCst), "told while the list before might still tell another");
    assert_eq!(generation(AT), Some(202));
    assert_eq!(LOOKED.load(SeqCst), 2);
    assert_eq!(std::array::from_fn(|i| said(which[i]) - was[i]), [2, 1, 0, 1, 1, 0, 0]);
}

/// Real threads: what is put by for the lists before is done in their order,
/// once each, and nobody stands for it.
#[test]
fn work_put_by_is_done_in_the_order_of_the_lists() {
    static DONE: Mutex<Vec<u32>> = Mutex::new(Vec::new());
    static HEAP: AtomicUsize = AtomicUsize::new(0);
    fn stream(s: &[u64]) {
        for value in topologies(s) {
            later(HEAP.load(SeqCst) as This, move |_| {
                if value % 5 == 0 {
                    std::thread::yield_now();
                }
                held(&DONE).push(value);
            });
        }
    }
    let _alone = alone();
    let _on = On::new();
    let _two = Two::new();
    let heap = probe();
    HEAP.store(heap.this() as usize, SeqCst);
    held(&DONE).clear();
    let which = [N::Ordered, N::OrderEarly, N::NoteLate, N::NotesDiffer];
    let (was, looks) = (which.map(said), said(N::Looks));
    let helpers = Helpers::new(2, stream);
    let mut n = 0;
    for run in 0..1500u32 {
        OPENED.set(Some(|_| {}));
        begin(0);
        let lists: Vec<Box<List>> = (0..6)
            .map(|k| {
                let list = plain_list();
                reset(&list);
                for _ in 0..if (run + k) % 4 == 0 { 200 } else { 3 } {
                    topology(&list, n);
                    n += 1;
                }
                draw_by_table(&list);
                close(&list);
                list
            })
            .collect();
        end();
        OPENED.set(None);
        let from = Instant::now();
        while !held(&LINE).is_empty() || !held(&NOTES).lists.is_empty() {
            assert!(from.elapsed() < Duration::from_secs(20), "a list is left");
            std::thread::yield_now();
        }
        drop(lists);
    }
    drop(helpers);
    let done = std::mem::take(&mut *held(&DONE));
    println!("{} pieces of work, {} put by", done.len(), said(N::Looks) - looks);
    assert!(done.iter().copied().eq(0..n), "not once each in the order of the lists");
    assert!(said(N::Looks) > looks, "no list was ever ahead of another: nothing was tried");
    assert_eq!(which.map(said), was);
}

/// A call from outside a list's stream is made only when what the lists before
/// put by is done too; and a look put by is known to its own list, which puts
/// none by twice.
#[test]
fn a_call_from_outside_comes_after_work_put_by() {
    static DONE: AtomicBool = AtomicBool::new(false);
    static PUT_BY: AtomicBool = AtomicBool::new(false);
    static KNOWN: AtomicU32 = AtomicU32::new(0);
    fn stream(s: &[u64]) {
        for value in topologies(s) {
            match value {
                1 => wait_for(&GO),
                2 => {
                    let known = u32::from(looks_again([7; 4]));
                    later(std::ptr::null(), |put_by| {
                        PUT_BY.store(put_by, SeqCst);
                        std::thread::sleep(Duration::from_millis(150));
                        DONE.store(true, SeqCst);
                    });
                    KNOWN.store(known << 2 | u32::from(looks_again([7; 4])) << 1 | u32::from(looks_again([8; 4])), SeqCst);
                    AHEAD.store(true, SeqCst);
                }
                _ => {}
            }
        }
    }
    let _alone = alone();
    let _on = On::new();
    let _two = Two::new();
    for flag in [&GO, &AHEAD, &DONE] {
        flag.store(false, SeqCst);
    }
    let helpers = Helpers::new(2, stream);
    OPENED.set(Some(|_| {}));
    begin(0);
    let lists = [plain_list(), plain_list(), plain_list()];
    let mut put_by = false;
    for (list, value) in lists.iter().zip(1..) {
        reset(list);
        topology(list, value);
        draw_by_table(list);
        if value < 3 {
            close(list);
        }
        if value == 2 {
            wait_for(&AHEAD);
            put_by = !DONE.load(SeqCst);
            GO.store(true, SeqCst);
        }
    }
    assert!(!for_external(at(&lists[2])).is_null());
    let early = !DONE.load(SeqCst);
    close(&lists[2]);
    end();
    OPENED.set(None);
    submitted(&lists.each_ref().map(|l| at(l)));
    drop((lists, helpers));
    assert!(put_by && PUT_BY.load(SeqCst), "made with the list before under way");
    assert_eq!(KNOWN.load(SeqCst), 0b010);
    assert!(!early, "made before what the lists before had put by");
}

/// With one helper nothing is put by.
#[test]
fn with_one_helper_work_is_done_there_and_then() {
    let _alone = alone();
    let was = NOW.replace((5, false));
    let done = Arc::new(AtomicBool::new(false));
    let it = done.clone();
    assert!(!in_line());
    later(std::ptr::null(), move |put_by| it.store(!put_by, SeqCst));
    assert!(done.load(SeqCst));
    assert!(!looks_again([1; 4]) && !looks_again([1; 4]));
    NOW.set(was);
}
