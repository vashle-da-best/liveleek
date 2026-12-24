//! Tables bound and walked against the real staging of views (a D3D12
//! device, a view heap): what a table's list names for the records the
//! title wrote, and what its direct constants read. The title's side, its
//! table memory, is the tests' own (`crate::tablefill::test_table`).

use std::sync::MutexGuard;
use std::time::Instant;

use super::*;
use crate::descriptor::stage::{self, TestRegion};
use crate::descriptor::{Heap, staged_record, test_write, test_write_carried};
use crate::tablefill::{CBV, SRV, UAV, TEST_ARENA_SLOTS, TEST_TABLE_SLOTS, TEST_TABLES, test_arena, test_layout, test_table};

struct Walk {
    list: HostList,
    heap: Option<Box<Heap>>,
    _region: TestRegion,
    _one: [MutexGuard<'static, ()>; 2],
}

impl Drop for Walk {
    fn drop(&mut self) {
        BUFFERS_AND_FRAME_TEST.set(None);
        self.list.close();
        crate::descriptor::test_release_heap(self.heap.take().unwrap());
        crate::shadow::unregister(1, placed_bytes());
    }
}

impl Walk {
    /// The host side; none without a D3D12 device.
    fn new() -> Option<Self> {
        static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let one = [ONE.lock().unwrap_or_else(|e| e.into_inner()), crate::host::test_alone()];
        let list = crate::host::host()?.new_list().ok()?;
        let count = (TEST_TABLES * TEST_TABLE_SLOTS + TEST_ARENA_SLOTS) as u32;
        let host = crate::descriptor::host::HostHeap::new(false, count)?;
        let region = TestRegion::over(&host)?;
        let heap = crate::descriptor::test_registered_view_heap(test_table(0), count, host);
        BUFFERS_AND_FRAME_TEST.set(Some((1, 1)));
        crate::shadow::register(1, placed_bytes(), PLACED_BYTES);
        Some(Self { list, heap: Some(heap), _region: region, _one: one })
    }

    fn heap(&self) -> &Heap {
        self.heap.as_deref().unwrap()
    }

    fn state(&self) -> Box<State> {
        let mut state = Box::<State>::default();
        self.heaps(&mut state);
        state
    }

    fn heaps(&self, state: &mut State) {
        state.set_heaps(&[std::ptr::from_ref(self.heap()).cast_mut().cast()]);
    }

    /// What a bind does before its tables (`State::bind`).
    fn begin(&self, state: &mut State) -> Counts {
        let live = state.live.begin();
        state.seen.begin(&self.list, live);
        let moved = stage::moved();
        state.seen.refreshes_now(&self.list);
        state.seen.textures_now(&self.list);
        state.seen.objects_now();
        Counts {
            moved,
            buffers: state.seen.buffers_emptied,
            textures: state.seen.textures_emptied,
            objects: state.seen.objects_emptied,
        }
    }

    /// A stage that reads the entries `reads` of the table bound at compute
    /// root parameter `slot`: the slow way of `State::stage_lists`.
    fn bind(&self, state: &mut State, slot: u8, reads: &Read) {
        let now = self.begin(state);
        let heap = self.heap();
        let s = &state.table_slots[1][usize::from(slot)];
        let (table, described) = (s.table, s.described);
        let at = at(state, slot);
        let lent = state.lent.take().unwrap_or_default();
        let mut built = std::mem::replace(state.built_mut(true, at), lent);
        let stood = state.stand(
            &self.list,
            heap.host().unwrap(),
            heap,
            std::ptr::from_ref(heap) as usize,
            true,
            (table, heap.index(table).unwrap(), described),
            now,
            reads.reads(),
            &mut built,
        );
        state.lent = Some(std::mem::replace(state.built_mut(true, at), built));
        stood.expect("the list stands");
    }
}

/// Where the list of the table at `slot` is.
fn at(state: &State, slot: u8) -> At {
    match state.table_slots[1][usize::from(slot)].described {
        Described::Transient(_) => At::Slot(slot),
        Described::Persistent(i) => At::Persistent(i),
        Described::None => panic!("a table nothing described"),
    }
}

/// The words of the list of the table at `slot`.
fn words(state: &State, slot: u8) -> Vec<u32> {
    state.built_ref(true, at(state, slot)).words.clone()
}

/// The entries a stage reads.
struct Read {
    named: Vec<Option<ResourceType>>,
    bits: Vec<u64>,
}

impl Read {
    fn of(n: usize, kind: impl Fn(usize) -> ResourceType, read: impl Fn(usize) -> bool) -> Self {
        let named: Vec<_> = (0..n).map(|k| read(k).then(|| kind(k))).collect();
        let mut bits = vec![0u64; n.div_ceil(64)];
        for (k, _) in named.iter().enumerate().filter(|(_, n)| n.is_some()) {
            bits[k / 64] |= 1 << (k % 64);
        }
        Self { named, bits }
    }

    fn all(n: usize) -> Self {
        Self::of(n, |_| ResourceType::Srv, |_| true)
    }

    fn none(n: usize) -> Self {
        Self::of(n, |_| ResourceType::Srv, |_| false)
    }

    fn reads(&self) -> Reads<'_> {
        Reads { named: &self.named, bits: &self.bits, picks: &[] }
    }
}

/// A null buffer view no other test names: `n` its first element.
fn buffer_view(n: u32) -> View {
    let mut desc = [0u32; 10];
    desc[0] = 41; // R32_FLOAT
    desc[1] = D3D12_SRV_DIMENSION_BUFFER.0 as u32;
    desc[2] = 0x1688;
    (desc[4], desc[6]) = (0x4000_0000 + n, 4);
    View::Shader(0, Some(desc))
}

/// A null texture view no other test names: `n` in its last word.
fn texture_view(n: u32) -> View {
    let mut desc = [0u32; 10];
    desc[0] = 28; // R8G8B8A8_UNORM
    desc[1] = D3D12_SRV_DIMENSION_TEXTURE2D.0 as u32;
    desc[2] = 0x1688;
    desc[5] = 1;
    desc[9] = 0x3f00_0000 + n;
    View::Shader(0, Some(desc))
}

/// The heap slot the record at `handle` is staged at now.
fn slot_of(handle: u64) -> u32 {
    let r = staged_record(handle).expect("a view's record");
    stage::quick_decoded(&r, &stage::decode_carried(&r)).expect("its staged view").index
}

/// A table bound again after a fill with other records names the new
/// records' views, whichever thread wrote them; bound again with no fill it
/// is the list it was, at the same place; and equal records name equal
/// slots.
#[test]
fn a_table_names_the_views_its_records_hold_at_its_fill() {
    let Some(w) = Walk::new() else { return };
    let mut state = w.state();
    const N: usize = 20;
    let layout = test_layout(N as u16, &[SRV; N]);
    let (a, b) = (test_arena(0), test_arena(64));
    let place = |state: &State, slot: u8| {
        let b = state.built_ref(true, At::Slot(slot));
        (b.chunk, b.offset)
    };
    for k in 0..N as u32 {
        let v = if k % 3 == 0 { texture_view(k) } else { buffer_view(k) };
        assert!(test_write(a + 32 * u64::from(k), v));
    }
    for (read, slot) in [(Read::all(N), 0u8), (Read::none(N), 1)] {
        state.set_table_noted(true, slot.into(), a, Some(layout));
        w.bind(&mut state, slot, &read);
        let first = words(&state, slot);
        for (k, &word) in first.iter().enumerate() {
            assert_eq!(table_word_slot(word), slot_of(a + 32 * k as u64), "entry {k}");
        }
        let lies = place(&state, slot);
        // Bound again with no fill: the list stands.
        state.set_table_noted(true, slot.into(), a, None);
        w.bind(&mut state, slot, &read);
        assert_eq!(words(&state, slot), first);
        assert_eq!(place(&state, slot), lies);
        // Filled elsewhere with the same records but three, on another thread.
        std::thread::spawn(move || {
            for k in 0..N as u32 {
                let v = match k {
                    4 | 5 | 9 => buffer_view(1000 + 10 * u32::from(slot) + k),
                    k if k % 3 == 0 => texture_view(k),
                    k => buffer_view(k),
                };
                assert!(test_write(b + 32 * u64::from(k), v));
            }
        })
        .join()
        .unwrap();
        state.set_table_noted(true, slot.into(), b, Some(layout));
        w.bind(&mut state, slot, &read);
        let second = words(&state, slot);
        for k in 0..N {
            assert_eq!(table_word_slot(second[k]), slot_of(b + 32 * k as u64), "entry {k}");
            assert_eq!(second[k] == first[k], !matches!(k, 4 | 5 | 9), "entry {k}");
        }
    }
    state.clear();
}

/// An entry no stage read is made readable at the first bind of a stage that
/// reads it, and only that one.
#[test]
fn an_entry_read_later_is_made_readable_then() {
    let Some(w) = Walk::new() else { return };
    let mut state = w.state();
    const N: usize = 12;
    let layout = test_layout(N as u16, &[SRV; N]);
    let a = test_arena(128);
    for k in 0..N as u32 {
        assert!(test_write(a + 32 * u64::from(k), if k & 1 == 0 { buffer_view(200 + k) } else { texture_view(200 + k) }));
    }
    state.set_table_noted(true, 0, a, Some(layout));
    let owed = |state: &State| state.built_ref(true, At::Slot(0)).owing[0];
    w.bind(&mut state, 0, &Read::none(N));
    assert_eq!(owed(&state), (1 << N) - 1, "nothing read: all owed");
    w.bind(&mut state, 0, &Read::of(N, |_| ResourceType::Srv, |k| k == 3 || k == 6));
    assert_eq!(owed(&state), ((1 << N) - 1) & !(1 << 3 | 1 << 6));
    w.bind(&mut state, 0, &Read::all(N));
    assert_eq!(owed(&state), 0);
    state.clear();
}

/// A view that ended between two binds is staged again and the standing list
/// takes its new slot, read or not.
#[test]
fn a_view_that_ended_is_taken_again() {
    let Some(w) = Walk::new() else { return };
    let mut state = w.state();
    const N: usize = 6;
    let layout = test_layout(N as u16, &[SRV; N]);
    let a = test_arena(192);
    for k in 0..N as u32 {
        assert!(test_write(a + 32 * u64::from(k), buffer_view(300 + k)));
    }
    state.set_table_noted(true, 0, a, Some(layout));
    w.bind(&mut state, 0, &Read::none(N));
    let first = words(&state, 0);
    std::thread::spawn(move || {
        stage::test_end_view(&staged_record(a + 64).unwrap());
        stage::test_end_view(&staged_record(a + 96).unwrap());
    })
    .join()
    .unwrap();
    w.bind(&mut state, 0, &Read::of(N, |_| ResourceType::Srv, |k| k == 2));
    let second = words(&state, 0);
    for k in 0..N {
        assert_eq!(table_word_slot(second[k]), slot_of(a + 32 * k as u64), "entry {k}");
        assert_eq!(second[k] == first[k], !(2..4).contains(&k), "entry {k}");
    }
    state.clear();
}

/// A persistent table written between two binds, by a copy (counted by its
/// caller, `crate::tablefill::written`) on another thread, is built again.
#[test]
fn a_persistent_table_copied_into_is_built_again() {
    let Some(w) = Walk::new() else { return };
    let mut state = w.state();
    let t = test_table(3);
    for k in 0..TEST_TABLE_SLOTS as u32 - 1 {
        assert!(test_write(t + 32 * u64::from(k), buffer_view(400 + k)));
    }
    let read = Read::all(TEST_TABLE_SLOTS);
    state.set_table_noted(true, 2, t, None);
    w.bind(&mut state, 2, &read);
    let first = words(&state, 2);
    std::thread::spawn(move || {
        assert!(test_write(t + 32 * 5, buffer_view(450)));
        crate::tablefill::written(t + 32 * 5, 32);
    })
    .join()
    .unwrap();
    w.bind(&mut state, 2, &read);
    let second = words(&state, 2);
    for k in 0..TEST_TABLE_SLOTS - 1 {
        assert_eq!(table_word_slot(second[k]), slot_of(t + 32 * k as u64), "entry {k}");
        assert_eq!(second[k] == first[k], k != 5, "entry {k}");
    }
    state.clear();
}

fn direct(table_param: u8, entry: u32, end: u32) -> larp_shader::emit::DirectConstant {
    larp_shader::emit::DirectConstant { root_slot: larp_shader::emit::SLOT_DIRECT_BASE, table_param, entry, end }
}

/// Title bytes for constant views, 256 apart, that stay.
fn constants() -> u64 {
    #[repr(align(256))]
    struct Bytes(#[allow(dead_code)] [u8; 1 << 16]);
    static AT: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *AT.get_or_init(|| std::ptr::from_mut(Box::leak(Box::new(Bytes([7; 1 << 16])))) as u64)
}

/// A table's direct constants: the same place at every ask while nothing
/// changed; another once the record at the entry is another, written with a
/// fill or, into the table as it is bound, without one, on this thread or
/// another; none for no view; and bytes read anew once the list's refreshes
/// are emptied (the title copied into them).
#[test]
fn direct_constants_follow_the_record() {
    let Some(w) = Walk::new() else { return };
    let mut state = w.state();
    let layout = test_layout(4, &[CBV, CBV, CBV, SRV]);
    let (a, c) = (test_arena(256), constants());
    for k in 0..3u64 {
        assert!(test_write(a + 32 * k, View::Constant(c + 0x100 * k, 0x100)));
    }
    state.set_table_noted(true, 0, a, Some(layout));
    let ask = |state: &mut State, entry, end| state.direct_constants(&w.list, true, direct(0, entry, end));
    let first = [0, 1, 2].map(|k| ask(&mut state, k, 64).expect("a place"));
    assert!(first[0] != first[1] && first[1] != first[2]);
    assert_eq!([0, 1, 2].map(|k| ask(&mut state, k, 64).unwrap()), first);
    // The same address with no fill: the same table.
    state.set_table_noted(true, 0, a, None);
    assert_eq!([0, 1, 2].map(|k| ask(&mut state, k, 64).unwrap()), first);
    // Another record, with a fill at the same address.
    assert!(test_write(a + 32, View::Constant(c + 0x1000, 0x100)));
    state.set_table_noted(true, 0, a, Some(layout));
    let second = ask(&mut state, 1, 64).unwrap();
    assert!(!first.contains(&second));
    assert_eq!([ask(&mut state, 0, 64), ask(&mut state, 2, 64)], [Some(first[0]), Some(first[2])]);
    // Written into the table as it is bound, here and on another thread.
    assert!(test_write(a + 32, View::Constant(c + 0x200, 0x100)));
    assert_eq!(ask(&mut state, 1, 64), Some(first[2]));
    std::thread::spawn(move || assert!(test_write(a + 32, View::Constant(c, 0x100)))).join().unwrap();
    assert_eq!(ask(&mut state, 1, 64), Some(first[0]));
    // The null view, and no view: none, and again a place after.
    assert!(test_write(a + 32, View::Constant(0, 0)));
    assert_eq!(ask(&mut state, 1, 64), None);
    // SAFETY: a slot of the test's table.
    unsafe { ((a + 32) as *mut [u32; 8]).write([0; 8]) };
    assert_eq!(ask(&mut state, 1, 64), None);
    assert!(test_write(a + 32, View::Constant(c, 0x100)));
    assert_eq!(ask(&mut state, 1, 64), Some(first[0]));
    // Another table at the parameter.
    let b = test_arena(264);
    assert!(test_write(b + 32, View::Constant(c + 0x100, 0x100)));
    state.set_table_noted(true, 0, b, Some(layout));
    assert_eq!(ask(&mut state, 1, 64), Some(first[1]));
    state.set_table_noted(true, 0, a, Some(layout));
    // The title copied: the bytes are read again, at another place.
    let mut bytes = [0u8; 4];
    w.list.defer_copy(bytes.as_mut_ptr(), c as *const u8, 4, crate::host::StepFrom::FillTable);
    let third = ask(&mut state, 0, 64).unwrap();
    assert!(!first.contains(&third));
    assert_eq!(ask(&mut state, 0, 64), Some(third));
    // Filled from title memory: a title buffer changed or another frame, the
    // same place (`the_card_s_constants_follow_a_buffer_made_again` for those
    // in a buffer's copy).
    for now in [(2, 1), (2, 2)] {
        BUFFERS_AND_FRAME_TEST.set(Some(now));
        assert_eq!(ask(&mut state, 0, 64), Some(third));
    }
    state.clear();
}

/// Constants in memory the card owns, read from a title buffer's copy: the
/// buffer let go and made again at its place in one list, with no fill. The
/// direct constant and the table's list, standing or built, read the copy
/// that is there now, with each switch; a change that does not meet the
/// constants leaves the list where it is.
#[test]
fn the_card_s_constants_follow_a_buffer_made_again() {
    use crate::perf_flags::{AHEAD, DIRECT_TABLE_TEST, KEYED, LIST_WALK_TEST};
    let Some(w) = Walk::new() else { return };
    // (The process's own counts.)
    BUFFERS_AND_FRAME_TEST.set(None);
    const LEN: u64 = 1 << 14;
    #[repr(align(4096))]
    struct Bytes(#[allow(dead_code)] [u8; 1 << 16]);
    static AT: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    let at = *AT.get_or_init(|| std::ptr::from_mut(Box::leak(Box::new(Bytes([3; 1 << 16])))) as u64);
    assert!(crate::regions::take(at as usize, LEN as usize));
    crate::shadow::register(2, at, LEN);
    let (a, c) = (test_arena(970), at + 256);
    assert!(test_write(a, View::Constant(c, 256)));
    assert!(test_write(a + 32, buffer_view(990)));
    assert!(test_write(a + 64, View::Constant(constants(), 256)));
    let layout = test_layout(3, &[CBV, SRV, CBV]);
    for on in [false, true] {
        DIRECT_TABLE_TEST.set(Some(on));
        LIST_WALK_TEST.set(Some(if on { AHEAD | KEYED } else { 0 }));
        let mut state = w.state();
        let mut held = Vec::new();
        state.set_table_noted(true, 0, a, Some(layout));
        let look = |state: &mut State, held: &mut Vec<_>, what: &str| {
            w.bind(state, 0, &Read::all(3));
            let all = words(state, 0);
            let now = crate::shadow::find(c, 256).unwrap();
            let buffer = state.const_at_cache.iter().find(|(_, v)| **v == all[0]).map(|(k, _)| k.1);
            assert_eq!(buffer, Some(now.buffer.as_raw() as usize), "{what}: the table's list");
            assert_eq!(state.direct_constants(&w.list, true, direct(0, 0, 64)), Some(now.gpu(c)), "{what}: the direct constant");
            assert_eq!(table_word_slot(all[1]), slot_of(a + 32), "{what}");
            held.push(now);
            let built = state.built_ref(true, At::Slot(0));
            assert_eq!((built.copies.as_slice(), built.made), (&[0][..], true), "{what}");
            (all, built.offset)
        };
        let first = look(&mut state, &mut held, "first");
        assert_eq!(look(&mut state, &mut held, "again"), first);
        for round in 0..3 {
            crate::shadow::unregister(2, at);
            crate::shadow::register(2, at, LEN);
            if round == 1 {
                // With a staged view that ended: the whole list taken again.
                stage::test_end_view(&staged_record(a + 32).unwrap());
            }
            let next = look(&mut state, &mut held, "made again");
            assert!(next.0[0] != first.0[0] && next.1 != first.1);
            assert_eq!(next.0[2], first.0[2], "bytes of title memory stay where they were filled");
            stage::changed(at + 2 * LEN, at + 3 * LEN);
            assert_eq!(look(&mut state, &mut held, "a change elsewhere"), next);
        }
        for i in 1..held.len() {
            assert_eq!(std::sync::Arc::ptr_eq(&held[i - 1], &held[i]), i % 2 == 1, "{i}");
        }
        state.set_table_noted(true, 0, a, Some(layout));
        look(&mut state, &mut held, "filled again");
        state.clear();
    }
    DIRECT_TABLE_TEST.set(None);
    LIST_WALK_TEST.set(None);
    crate::shadow::unregister(2, at);
    crate::regions::untake(at as usize);
}

/// ns of what every draw did on memory all recording threads write or with
/// the clock, on 8 threads at once: a count of constants read in place added
/// to one number and by the thread, a count taken and dropped of one
/// pipeline (now lent), the clock and its last tick.
#[test]
#[ignore = "benchmark: run alone, optimised"]
fn bench_what_threads_share() {
    const CALLS: u32 = 200_000;
    fn threads(f: impl Fn() + Sync) -> f64 {
        let start = std::sync::Barrier::new(8);
        let ns: f64 = std::thread::scope(|s| {
            let all: Vec<_> = (0..8)
                .map(|_| {
                    s.spawn(|| {
                        start.wait();
                        let t = Instant::now();
                        (0..CALLS).for_each(|_| f());
                        t.elapsed().as_nanos() as f64 / f64::from(CALLS)
                    })
                })
                .collect();
            all.into_iter().map(|t| t.join().unwrap()).sum()
        });
        ns / 8.0
    }
    // (Moved past 0, at which the clock itself answers.)
    crate::host::now_ms();
    std::thread::sleep(std::time::Duration::from_millis(5));
    crate::host::tick();
    let one = AtomicU64::new(0);
    let pipeline = std::sync::Arc::new([0u64; 16]);
    let epoch = Instant::now();
    let all: [(&str, &(dyn Fn() + Sync)); 5] = [
        ("one count of all threads", &|| {
            one.fetch_add(1, Ordering::Relaxed);
        }),
        ("a count of each thread's", &crate::host::constants_in_place),
        ("a pipeline counted and let go", &|| drop(std::hint::black_box(pipeline.clone()))),
        ("the clock", &|| {
            std::hint::black_box(epoch.elapsed().as_millis());
        }),
        ("the clock's last tick", &|| {
            std::hint::black_box(crate::host::coarse_ms());
        }),
    ];
    for (what, f) in all {
        println!("8 threads, {what}: {} ns", spread((0..RUNS).map(|_| threads(f)).collect()));
    }
}

/// A table's kept answer stands for one stamp, one entry and end, and one
/// record.
#[test]
fn a_kept_direct_answer_is_for_its_stamp_entry_end_and_record() {
    let (a, c) = (test_arena(272), constants());
    assert!(test_write(a + 32, View::Constant(c, 256)));
    let words = || crate::descriptor::plain_words(a + 32);
    let (at, now) = (DirectStamp { list: (5, 1), heap: 9, table: a }, (7, 3));
    let mut kept = DirectAnswers::default();
    let answer = |gpu| DirectAnswer { entry: 1, end: 64, words: words(), place: (gpu, Some(now)) };
    assert_eq!(kept.get(DirectStamp::default(), now, 1, 64), None);
    kept.put(at, answer(Some(0xA000)));
    assert_eq!(kept.get(at, now, 1, 64), Some(Some(0xA000)));
    assert_eq!([kept.get(at, now, 1, 48), kept.get(at, now, 0, 64)], [None, None]);
    for other in [
        DirectStamp { list: (6, 1), ..at },
        DirectStamp { list: (5, 2), ..at },
        DirectStamp { heap: 8, ..at },
        DirectStamp { table: a + 32, ..at },
    ] {
        assert_eq!(kept.get(other, now, 1, 64), None);
    }
    // A place in a title buffer's copy: not past a change or the frame.
    let later = [(8, 3), (7, 4)];
    assert_eq!(later.map(|now| kept.get(at, now, 1, 64)), [None, None]);
    kept.put(at, DirectAnswer { place: (Some(0xB000), None), ..answer(None) });
    assert_eq!(later.map(|now| kept.get(at, now, 1, 64)), [Some(Some(0xB000)); 2]);
    assert!(test_write(a + 32, View::Constant(c, 512)));
    assert_eq!(kept.get(at, now, 1, 64), None);
    kept.put(at, answer(None));
    assert_eq!((kept.get(at, now, 1, 64), kept.kept.len()), (Some(None), 1));
    // Another stamp's first answer lets the others go; no more than the most.
    let next = DirectStamp { list: (5, 2), ..at };
    for entry in 0..DIRECT_KEPT as u32 + 4 {
        kept.put(next, DirectAnswer { entry, ..answer(None) });
    }
    assert_eq!((kept.kept.len(), kept.get(at, now, 1, 64)), (DIRECT_KEPT, None));
}

/// Whether the table at `slot` keeps an answer for `entry`.
fn keeps(state: &State, slot: usize, entry: u32) -> bool {
    state.table_slots[1][slot].direct.kept.iter().any(|k| k.entry == entry)
}

/// What a table keeps: constant views' places, asked with the switch on; not
/// a buffer view's, and nothing once the list ended or with the switch off.
/// With it or without, the same answers as the title writes records at
/// random, some into the table as it is bound and from another thread.
#[test]
fn direct_constants_are_the_same_with_the_table_s_answers_and_without() {
    use crate::perf_flags::DIRECT_TABLE_TEST;
    let Some(w) = Walk::new() else { return };
    let (mut on, mut off) = (w.state(), w.state());
    let layout = test_layout(4, &[CBV, CBV, CBV, CBV]);
    let (a, c) = (test_arena(280), constants());
    let mut seed = 0x1234_5678_9ABC_DEF1u64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for k in 0..16u64 {
        assert!(test_write(a + 32 * k, View::Constant(c + 0x100 * k, 0x100)));
    }
    // One place in `on`'s memory for one in `off`'s, both ways.
    let mut same = std::collections::HashMap::new();
    let mut table = a;
    for state in [&mut on, &mut off] {
        state.set_table_noted(true, 0, table, Some(layout));
    }
    let mut answered = 0;
    for step in 0..4000 {
        match next() % 12 {
            0 => {
                let at = a + 32 * (next() % 16);
                let view = if next() % 6 == 0 { View::Constant(0, 0) } else { View::Constant(c + 0x100 * (next() % 200), 0x100) };
                if next() % 8 == 0 {
                    std::thread::spawn(move || assert!(test_write(at, view))).join().unwrap();
                } else {
                    assert!(test_write(at, view));
                }
            }
            1 => {
                table = a + 128 * (next() % 4);
                for state in [&mut on, &mut off] {
                    state.set_table_noted(true, 0, table, Some(layout));
                }
            }
            2 if step % 5 == 0 => {
                let mut bytes = [0u8; 4];
                w.list.defer_copy(bytes.as_mut_ptr(), c as *const u8, 4, crate::host::StepFrom::FillTable);
                same.clear();
            }
            _ => {
                let d = direct(0, (next() % 4) as u32, [48, 64, 256][next() as usize % 3]);
                DIRECT_TABLE_TEST.set(Some(true));
                answered += u32::from(keeps(&on, 0, d.entry));
                let x = on.direct_constants(&w.list, true, d);
                DIRECT_TABLE_TEST.set(Some(false));
                let y = off.direct_constants(&w.list, true, d);
                DIRECT_TABLE_TEST.set(None);
                assert_eq!(x.is_some(), y.is_some(), "step {step}");
                if let (Some(x), Some(y)) = (x, y) {
                    assert_eq!(*same.entry((false, x)).or_insert(y), y, "step {step}");
                    assert_eq!(*same.entry((true, y)).or_insert(x), x, "step {step}");
                }
            }
        }
    }
    assert!(answered > 500);
    assert!(off.table_slots[1][0].direct.kept.is_empty());
    // A buffer view at a constant entry is asked at every bind.
    DIRECT_TABLE_TEST.set(Some(true));
    let mut desc = [0u32; 16];
    desc[1] = D3D12_SRV_DIMENSION_BUFFER.0 as u32;
    (desc[6], desc[8]) = (64, D3D12_BUFFER_SRV_FLAG_RAW.0 as u32);
    (desc[10], desc[11]) = (c as u32, (c >> 32) as u32);
    let mut resource = [0u32; 14];
    resource[0] = 1;
    let b = test_arena(296);
    assert!(test_write(b, View::Placed(false, resource, desc)));
    assert!(test_write(b + 32, View::Constant(c, 0x100)));
    on.set_table_noted(true, 0, b, Some(layout));
    for entry in [0, 1] {
        assert!(on.direct_constants(&w.list, true, direct(0, entry, 64)).is_some());
    }
    assert_eq!([keeps(&on, 0, 0), keeps(&on, 0, 1)], [false, true]);
    on.tables_done();
    assert!(!keeps(&on, 0, 1));
    DIRECT_TABLE_TEST.set(None);
    on.clear();
    off.clear();
}

/// Tables filled at random, walked with each part of the shorter walk and
/// without: the same words, entries, records and owed work, the same bits of
/// the list, and the kept views' uses noted.
#[test]
fn the_shorter_walk_finds_what_the_longer_does() {
    use crate::perf_flags::{AHEAD, KEYED, LIST_WALK_TEST};
    let Some(w) = Walk::new() else { return };
    let (arena, c) = (test_arena(512), constants());
    let mut seed = 0x0F1E_2D3C_4B5A_6978u64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut lists: Vec<(u8, Box<State>)> =
        [0, AHEAD, KEYED, AHEAD | KEYED].into_iter().map(|parts| (parts, w.state())).collect();
    let (mut late, mut carried) = (0, 0);
    let (mut n, mut classes) = (0, [SRV; 70]);
    let mut layout = test_layout(0, &[]);
    for step in 0..600usize {
        // The same layout for some steps, whose lists carry entries.
        if step % 6 == 0 {
            n = [0, 1, 15, 16, 17, 33, 70][next() as usize % 7];
            for class in &mut classes {
                *class = [SRV, SRV, SRV, UAV, CBV][next() as usize % 5];
            }
            if step % 18 == 0 {
                classes = [SRV; 70];
            }
            layout = test_layout(n as u16, &classes[..n]);
        }
        // Mostly the table before with some records changed.
        let table = arena + 32 * 80 * (step as u64 % 4);
        for k in 0..70u64 {
            let at = table + 32 * k;
            // SAFETY: slots of the test's own.
            unsafe { (at as *mut [u32; 8]).write((((arena + 32 * 80 * ((step as u64 + 3) % 4)) + 32 * k) as *const [u32; 8]).read()) };
            if step < 4 || next() % 3 == 0 {
                let id = 5000 + (next() % 300) as u32;
                match next() % 10 {
                    0 => assert!(test_write(at, View::Constant(c + 256 * (next() % 200), 256))),
                    // SAFETY: as above.
                    1 => unsafe { (at as *mut [u32; 8]).write([0; 8]) },
                    // Junk that carries a number past the table.
                    2 => unsafe { (at as *mut [u32; 8]).write([u32::from_le_bytes(*b"vVIE"), id, 2 << 30, u32::MAX, 0, 0, 0xFFFF_FE00, 9]) },
                    3 | 4 => test_write_carried(at, placed_view(id % 64), 0x5000_0000 + u64::from(id % 64)),
                    5..=7 => assert!(test_write(at, texture_view(id))),
                    _ => assert!(test_write(at, buffer_view(id))),
                }
            }
        }
        let kind = |k: usize| match classes[k] {
            CBV => ResourceType::Cbv,
            UAV => ResourceType::Uav,
            _ => ResourceType::Srv,
        };
        let some = next();
        for bind in 0..3 {
            let reads = Read::of(n, kind, |k| (some >> (k % 60)) & ((1 << bind) - 1 + bind / 2 * 60) != 0);
            if n == 0 {
                break;
            }
            for (parts, state) in &mut lists {
                LIST_WALK_TEST.set(Some(*parts));
                state.set_table_noted(true, 0, table, (bind == 0).then_some(layout));
                let built = state.built_ref(true, At::Slot(0));
                carried += u32::from(*parts == 0 && built.prior && built.layout == layout);
                w.bind(state, 0, &reads);
                LIST_WALK_TEST.set(None);
            }
            let (first, others) = lists.split_first().unwrap();
            let a = first.1.built_ref(true, At::Slot(0));
            late += u32::from(bind > 0 && a.owed > 0);
            for (parts, state) in others {
                let b = state.built_ref(true, At::Slot(0));
                assert_eq!((&a.entries, &a.records, &a.bytes), (&b.entries, &b.records, &b.bytes), "step {step} parts {parts}");
                assert_eq!((&a.owing, a.owed, a.lasts_mask), (&b.owing, b.owed, b.lasts_mask), "step {step} parts {parts}");
                for (i, &e) in a.entries.iter().enumerate() {
                    let k = (e & crate::tablefill::INDEX) as usize;
                    // (A slot of a list's own is each list's.)
                    if Own::of(e) == Own::None {
                        assert_eq!(a.words[k], b.words[k], "step {step} parts {parts} entry {i}");
                    }
                }
                let (x, y) = (&first.1.seen, &state.seen);
                let of = |s: &Seen| {
                    [&s.named, &s.read, &s.write, &s.texture, &s.owned_read, &s.owned_write, &s.object_read]
                        .map(|b| b.words.iter().rposition(|&w| w != 0).map(|l| b.words[..=l].to_vec()))
                };
                assert_eq!(of(x), of(y), "step {step} parts {parts}");
            }
        }
        if step % 97 == 96 {
            for (_, state) in &mut lists {
                state.tables_done();
            }
        }
    }
    assert!(late > 50 && carried > 100, "{late} {carried}");
    for (_, state) in &mut lists {
        state.clear();
    }
}

/// The bytes of a title buffer, registered while a [`Walk`] is.
const PLACED_BYTES: u64 = 1 << 14;

fn placed_bytes() -> u64 {
    #[repr(align(4096))]
    struct Bytes(#[allow(dead_code)] [u8; PLACED_BYTES as usize]);
    static AT: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *AT.get_or_init(|| std::ptr::from_mut(Box::leak(Box::new(Bytes([3; PLACED_BYTES as usize])))) as u64)
}

/// A placed buffer view of that buffer, one in four unordered: `n` its first
/// element.
fn placed_view(n: u32) -> View {
    let mut desc = [0u32; 16];
    let unordered = n % 4 == 3;
    // R32_TYPELESS, a raw view.
    (desc[0], desc[1], desc[2]) = (39, D3D12_SRV_DIMENSION_BUFFER.0 as u32, 0x1688);
    (desc[4], desc[6], desc[8]) = (n * 4, 4, D3D12_BUFFER_SRV_FLAG_RAW.0 as u32);
    (desc[10], desc[11]) = (placed_bytes() as u32, (placed_bytes() >> 32) as u32);
    let mut resource = [0u32; 14];
    (resource[0], resource[4]) = (1, PLACED_BYTES as u32);
    if unordered {
        // Format, dimension, first element (two words), their count, stride,
        // the counter's offset (two words), flags.
        desc[1] = D3D12_UAV_DIMENSION_BUFFER.0 as u32;
        (desc[2], desc[4], desc[6], desc[8]) = (n * 4, 4, 0, D3D12_BUFFER_UAV_FLAG_RAW.0 as u32);
    }
    View::Placed(unordered, resource, desc)
}

/// A slot named from its view's key is noted as used, as one a take gives.
#[test]
fn a_slot_named_from_its_key_is_noted_as_used() {
    use crate::perf_flags::{KEYED, LIST_WALK_TEST};
    let Some(w) = Walk::new() else { return };
    const N: usize = 3;
    let layout = test_layout(N as u16, &[SRV; N]);
    let a = test_arena(960);
    assert!(test_write(a, buffer_view(700)));
    assert!(test_write(a + 32, texture_view(701)));
    test_write_carried(a + 64, placed_view(70), 0x5000_0070);
    let used = |k: u64| stage::test_used(&staged_record(a + 32 * k).unwrap());
    let mut noted = Vec::new();
    // (The first bind makes the views.)
    for parts in [0, 0, KEYED] {
        let mut state = w.state();
        LIST_WALK_TEST.set(Some(parts));
        state.set_table_noted(true, 0, a, Some(layout));
        w.bind(&mut state, 0, &Read::none(N));
        LIST_WALK_TEST.set(None);
        let owns: Vec<_> = state.built_ref(true, At::Slot(0)).entries.iter().map(|&e| Own::of(e) as u32).collect();
        assert_eq!(owns, [Own::None as u32; N], "each entry is a staged view's");
        noted.push([0, 1, 2].map(|k| used(k).swap(0, Ordering::Relaxed)));
        state.clear();
    }
    assert_eq!(noted[1].map(|at| at != 0), [true; 3]);
    assert_eq!(noted[2].map(|at| at != 0), [true; 3]);
}

/// The made-up draw stream of the benchmarks, in the numbers of a sampled
/// flight (`bind-cost.md`): of a draw's asks for a table's list a third
/// build it anew after a fill (12 entries, 4 to 5 of them with the record
/// the fill before had, a third read by the stage), the rest find it
/// standing; two direct constants a draw of the table bound.
struct Stream {
    layout: u64,
    reads: Read,
    /// What a second stage reads of the same tables.
    second: Read,
    /// Tables filled before, taken in turn.
    tables: Vec<u64>,
}

const STREAM_ENTRIES: usize = 12;

impl Stream {
    /// Over `views` distinct null views, `apart` table entries apart (their
    /// keys and pointers some 48 bytes each).
    fn new(views: u32, apart: u32) -> Self {
        let mut classes = [SRV; STREAM_ENTRIES];
        classes[STREAM_ENTRIES - 2..].fill(CBV);
        let layout = test_layout(STREAM_ENTRIES as u16, &classes);
        let filler = test_arena(TEST_ARENA_SLOTS - 2);
        let mut handles = Vec::new();
        for n in 0..views {
            for skip in 1..apart {
                test_write(filler, buffer_view(0x100_0000 + n * apart + skip));
            }
            let id = 0x100_0000 + n * apart;
            handles.push(if n % 2 == 0 { buffer_view(id) } else { texture_view(id) });
            test_write(filler, handles[n as usize].clone());
        }
        let tables: Vec<u64> = (0..(TEST_ARENA_SLOTS - 2048) / 16).map(|i| test_arena(1024 + 16 * i)).collect();
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut row: Vec<u32> = (0..STREAM_ENTRIES).map(|_| (next() % u64::from(views)) as u32).collect();
        for &t in &tables {
            for (k, r) in row.iter_mut().enumerate().take(STREAM_ENTRIES - 2) {
                // (With the constants, never carried, 38% of all entries.)
                if next() % 100 >= 45 {
                    *r = (next() % u64::from(views)) as u32;
                }
                assert!(test_write(t + 32 * k as u64, handles[*r as usize].clone()));
            }
            for k in STREAM_ENTRIES - 2..STREAM_ENTRIES {
                assert!(test_write(t + 32 * k as u64, View::Constant(constants() + (next() % 250) * 256, 256)));
            }
        }
        let kind = |k| if k < STREAM_ENTRIES - 2 { ResourceType::Srv } else { ResourceType::Cbv };
        Self {
            layout,
            reads: Read::of(STREAM_ENTRIES, kind, |k| k % 3 == 0),
            second: Read::of(STREAM_ENTRIES, kind, |k| k % 3 == 1),
            tables,
        }
    }

    /// `draws` draws on a list of their own; the time of each in
    /// nanoseconds: tables that were filled anew, tables that stand, direct
    /// constants, and a second stage's bind of the tables filled anew.
    fn run(&self, w: &Walk, state: &mut State, draws: usize) -> [f64; 4] {
        state.clear();
        w.heaps(state);
        w.list.close();
        w.list.reset();
        let mut ns = [0u128; 4];
        let mut sink = 0;
        for i in 0..draws {
            let filled = i % 3 == 0;
            if filled {
                let t = self.tables[i / 3 % self.tables.len()];
                state.set_table_noted(true, 0, t, Some(self.layout));
            }
            let started = Instant::now();
            w.bind(state, 0, &self.reads);
            let between = Instant::now();
            for d in [direct(0, 10, 64), direct(0, 11, 64)] {
                sink ^= state.direct_constants(&w.list, true, d).unwrap_or(0);
            }
            ns[usize::from(!filled)] += (between - started).as_nanos();
            ns[2] += between.elapsed().as_nanos();
            if filled {
                let started = Instant::now();
                w.bind(state, 0, &self.second);
                ns[3] += started.elapsed().as_nanos();
            }
        }
        std::hint::black_box(sink);
        ns.map(|n| n as f64 / draws as f64)
    }
}

/// The median of `v`, and its least and greatest.
fn spread(mut v: Vec<f64>) -> String {
    v.sort_by(f64::total_cmp);
    format!("{:.1} ({:.1} to {:.1})", v[v.len() / 2], v[0], v[v.len() - 1])
}

const RUNS: usize = 15;
const DRAWS: usize = 11_400;

/// ns a draw of the stream, over few views (their entries in the caches)
/// and over many, their entries together and spread over 64 MB and more.
/// The ways take turns.
#[test]
#[ignore = "benchmark: run alone, optimised"]
fn bench_draw_stream() {
    let Some(w) = Walk::new() else { return };
    let mut state = w.state();
    for (views, apart) in [(2_000, 1), (40_000, 1), (40_000, 36)] {
        let stream = Stream::new(views, apart);
        stream.run(&w, &mut state, DRAWS);
        let ways = ways();
        let mut runs = vec![Vec::new(); ways.len()];
        for _ in 0..RUNS {
            for (way, runs) in ways.iter().zip(&mut runs) {
                runs.push(with_way(way, || stream.run(&w, &mut state, DRAWS)));
            }
        }
        for (way, runs) in ways.iter().zip(&runs) {
            let of = |f: fn(&[f64; 4]) -> f64| spread(runs.iter().map(f).collect());
            println!(
                "draw stream, {views} views {apart} apart, {}: a draw {} ns (tables filled {}, standing {}, direct constants {}, a second stage's {})",
                way.0,
                of(|r| r.iter().sum()),
                of(|r| r[0]),
                of(|r| r[1]),
                of(|r| r[2]),
                of(|r| r[3]),
            );
        }
    }
    state.clear();
}

/// ns an ask for a direct constant: tables of two constant views each filled
/// anew and bound by three draws, as a list's draws are; the views' bytes at
/// `places` places, so the list's memo grows past the caches as a recording's
/// does. The first ask of a table's entry apart from the two after it.
#[test]
#[ignore = "benchmark: run alone, optimised"]
fn bench_direct_constants() {
    let Some(w) = Walk::new() else { return };
    let mut state = w.state();
    let layout = test_layout(2, &[CBV, CBV]);
    const TABLES: usize = 4000;
    let tables: Vec<u64> = (0..TABLES).map(|i| test_arena(1024 + 15 * i)).collect();
    #[repr(align(256))]
    struct Bytes(#[allow(dead_code)] [u8; 256]);
    let bytes: Vec<Bytes> = (0..8000).map(|_| Bytes([1; 256])).collect();
    for places in [250usize, 8000] {
        for (i, t) in tables.iter().enumerate() {
            for k in 0..2 {
                let at = std::ptr::from_ref(&bytes[(i * 2 + k) * 4097 % places]) as u64;
                assert!(test_write(t + 32 * k as u64, View::Constant(at, 256)));
            }
        }
        let ways = ways();
        let mut runs = vec![Vec::new(); ways.len()];
        for _ in 0..RUNS {
            for (way, runs) in ways.iter().zip(&mut runs) {
                runs.push(with_way(way, || {
                    state.clear();
                    w.heaps(&mut state);
                    w.list.close();
                    w.list.reset();
                    let (mut first, mut after, mut sink) = (0, 0, 0);
                    for group in tables.chunks(4) {
                        // (Four tables at four parameters, so the clock is read seldom.)
                        for (p, &t) in group.iter().enumerate() {
                            state.set_table_noted(true, p as u32, t, Some(layout));
                        }
                        let mut ask = |state: &mut State, n: usize| {
                            let started = Instant::now();
                            for _ in 0..n {
                                for p in 0..group.len() as u8 {
                                    for k in 0..2 {
                                        sink ^= state.direct_constants(&w.list, true, direct(p, k, 64)).unwrap_or(0);
                                    }
                                }
                            }
                            started.elapsed().as_nanos()
                        };
                        first += ask(&mut state, 1);
                        after += ask(&mut state, 2);
                    }
                    std::hint::black_box(sink);
                    [first as f64 / (2 * TABLES) as f64, after as f64 / (4 * TABLES) as f64]
                }));
            }
        }
        for (way, runs) in ways.iter().zip(&runs) {
            println!(
                "direct constants, {places} places, {}: an ask first {} ns, again {} ns",
                way.0,
                spread(runs.iter().map(|r| r[0]).collect()),
                spread(runs.iter().map(|r| r[1]).collect()),
            );
        }
    }
    state.clear();
}

/// The ways the benchmark compares: name, and its switches.
type Way = (&'static str, bool, u8);

fn ways() -> Vec<Way> {
    use crate::perf_flags::{AHEAD, KEYED};
    vec![
        ("no switch on", false, 0),
        ("LARP_DIRECT_TABLE", true, 0),
        ("looking ahead", false, AHEAD),
        ("the key alone", false, KEYED),
        ("LARP_LIST_WALK", false, AHEAD | KEYED),
        ("both switches on", true, AHEAD | KEYED),
    ]
}

fn with_way<R>(way: &Way, f: impl FnOnce() -> R) -> R {
    use crate::perf_flags::{DIRECT_TABLE_TEST, LIST_WALK_TEST};
    DIRECT_TABLE_TEST.set(Some(way.1));
    LIST_WALK_TEST.set(Some(way.2));
    let got = f();
    DIRECT_TABLE_TEST.set(None);
    LIST_WALK_TEST.set(None);
    got
}
