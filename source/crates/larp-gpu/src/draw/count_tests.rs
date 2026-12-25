//! The counts, by hand and over real draws on WARP, Windows' own software
//! device: a pair the count calls one is drawn as one there and gives the same
//! picture, and a pair that only looks it gives another.

use super::*;
use crate::draw::{IndexView, VertexView};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{
    D3D_FEATURE_LEVEL_11_0, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, ID3DBlob,
};
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter, IDXGIFactory4};
use windows::core::{PCSTR, s};

thread_local! {
    /// This thread counts, whatever the variable says.
    pub(super) static FORCED: Cell<bool> = const { Cell::new(false) };
}

/// A draw state with these fields and the rest as at the start. (The struct
/// syntax does not take the rest of a type with a destructor.)
macro_rules! state {
    ($($field:ident: $value:expr),* $(,)?) => {{
        let mut state = State::default();
        $(state.$field = $value;)*
        state
    }};
}

// ---------------------------------------------------------------------------
// By hand.

fn records(at: u64) -> Records {
    Records { buffer: 1, at, stride: 16, most: 1, counted: false, parts: false }
}

/// A walk over calls of `kind`, each made by one of `calls` from the last.
fn walked(kind: usize, calls: &[&dyn Fn(&mut Call)]) -> [u32; COUNTS] {
    let mut walk = Walk::default();
    let mut call = Call { items: vec![(item(CONSTANT, 0, 0), 7), (item(ROOT_BUFFER, 1, 0), 8)], ..Call::default() };
    for change in calls {
        change(&mut call);
        walk.now = Call {
            state: call.state,
            items: call.items.clone(),
            tables: call.tables,
            whole: call.whole,
            numbers: call.numbers,
            records: call.records,
            events: call.events,
            thread: call.thread,
        };
        walk.call(kind, 1, 2, &"a pair".into());
    }
    let counts = walk.end().expect("counted");
    assert!(counts.by.iter().enumerate().all(|(k, n)| k == kind || n.iter().all(|&n| n == 0)));
    counts.by[kind]
}

#[test]
fn what_differs_between_neighbours_has_one_name() {
    let base: Vec<Item> = [CONSTANT, ROOT_BUFFER, ROOT_VIEW, TABLE_BUFFER, TABLE_VIEW, TABLE_SAMPLER, TABLE, VERTICES, INDICES]
        .iter()
        .flat_map(|&class| [(item(class, 3, 0), 1), (item(class, 5, 8), 1)])
        .collect();
    let with = |changed: &[usize]| {
        let mut now = base.clone();
        changed.iter().for_each(|&i| now[i].1 = 2);
        difference(&base, &now)
    };
    let d = |what, dwords, items| Difference { what, dwords, items };
    assert_eq!(with(&[]), d(EQUAL, 0, 0));
    assert_eq!(with(&[0]), d(CONSTANTS, 1, 1));
    assert_eq!(with(&[0, 1]), d(CONSTANTS, 2, 2));
    assert_eq!(with(&[2]), d(ONE_BUFFER, 0, 1));
    assert_eq!(with(&[6]), d(ONE_BUFFER, 0, 1), "in a table");
    assert_eq!(with(&[2, 6]), d(BUFFERS, 0, 2));
    assert_eq!(with(&[0, 6]), d(CONSTANTS_AND_BUFFERS, 1, 2));
    assert_eq!(with(&[4]), d(VIEWS, 0, 1));
    assert_eq!(with(&[8]), d(ONE_TABLE, 0, 1));
    assert_eq!(with(&[8, 12]), d(ONE_TABLE, 0, 2), "both of root parameter 3");
    assert_eq!(with(&[8, 9]), d(TABLES, 0, 2));
    assert_eq!(with(&[10]), d(SAMPLERS, 0, 1));
    assert_eq!(with(&[14, 16]), d(INPUTS, 0, 2));
    assert_eq!(with(&[0, 8]), d(MIXED, 1, 2));
    assert_eq!(with(&[2, 14]), d(MIXED, 0, 2));
}

#[test]
fn the_names_and_the_places_fit() {
    assert_eq!(COUNTS, WIDTHS.iter().sum::<usize>());
    assert_eq!(WIDTHS[Order::OTHER_STATE as usize], STATE.len());
    assert_eq!(WIDTHS[Order::DIFFERS as usize], DIFFERENCES.len());
    assert_eq!(WIDTHS[Order::LIES_EQUAL as usize], PLACES_OF.len());
    assert_eq!(WIDTHS[Order::LIES_OTHER as usize], PLACES_OF.len());
    assert_eq!(WIDTHS[Order::WRITTEN as usize], WRITERS.len());
    assert_eq!([DIFFERENCES[MIXED], DIFFERENCES[ONE_TABLE], DIFFERENCES[SAMPLERS]], ["several of these", "one table only", "samplers only"]);
    assert_eq!([PLACES_OF[BEHIND], PLACES_OF[ELSEWHERE]], ["right behind", "in another buffer"]);
    assert_eq!(KINDS[MESH + 1], "mesh, indirect");
    let of = item(TABLE_VIEW, 200, 640);
    assert_eq!((class_of(of), slot_of(of), of & 0xF_FFFF), (TABLE_VIEW, 200, 640));
}

/// What a program says it reads: the constants it takes, not all that are
/// set, and each table entry by its kind.
#[test]
fn a_programs_reads_are_its_constants_and_its_tables_entries() {
    let user = |slot, root, dword| larp_shader::emit::UserData { index: 0, slot, root, dword };
    let used = |kind, root, slot, at| UsedResource {
        kind,
        root,
        table_offset_dwords: at,
        lower_bound: 0,
        stride: 0,
        dwords: 8,
        user_data: 0,
        slot,
    };
    let mut reads = Vec::new();
    program_reads(
        &[user(2, RootType::Constants, 3), user(4, RootType::Table, 0)],
        &[
            used(ResourceType::Srv, RootType::Table, 4, 16),
            used(ResourceType::Uav, RootType::Table, 4, 8),
            used(ResourceType::Cbv, RootType::Table, 5, 0),
            used(ResourceType::Sampler, RootType::Table, 6, 4),
            used(ResourceType::Cbv, RootType::Descriptor, 7, 0),
        ],
        // (Two of them are named already, one of these as a buffer.)
        [(4, 16), (4, 24), (5, 0)].into_iter(),
        &mut reads,
    );
    assert_eq!(
        reads,
        [
            item(CONSTANT, 2, 3),
            item(TABLE_VIEW, 4, 16),
            item(TABLE_VIEW, 4, 8),
            item(TABLE_BUFFER, 5, 0),
            item(TABLE_SAMPLER, 6, 4),
            item(TABLE_VIEW, 4, 24),
        ]
    );
}

/// The title writes other records into a table where it lies, between two
/// calls: they differ if the program reads the entry, or picks from the table
/// by a number; else they are equal, and not in all the table holds.
#[test]
fn a_table_written_anew_at_its_place_is_another_table() {
    let heap = crate::descriptor::test_mirrored_view_heap();
    let entry = |k: u32| heap.handle(k).expect("an entry");
    // SAFETY: records of the test's own heap, which nothing else reads.
    let write = |k: u32, word: u64| unsafe { (entry(k) as *mut [u64; 4]).write([9, word, 0, 0]) };
    // A layout as the title's: two slots, two shader views at entries 0 and 1.
    let mut layout = [0u32; 8];
    (layout[2], layout[6], layout[7]) = (2 | 2 << 24, 0, 1 << 16);
    let layout = layout.as_ptr() as u64;
    let read = [item(TABLE_VIEW, 0, 0), item(ALL_TABLES, 0, 0)];
    let picked = [item(TABLE_VIEW, 0, 0), item(TABLE, 0, 0), item(ALL_TABLES, 0, 0)];
    // Two calls with the table at `tables`, `between` done after the first.
    let of = |reads: &[u32], tables: [u32; 2], between: &dyn Fn()| {
        for k in 0..4 {
            write(k, u64::from(k % 2));
        }
        let mut walk = Walk::default();
        for (i, table) in tables.into_iter().enumerate() {
            let mut state = state!(heaps: [std::ptr::from_ref(heap.as_ref()) as usize, 0]);
            state.set_table_noted(true, 0, entry(table), Some(layout));
            describe(&mut walk.now, &state, COMPUTE, (1, 2), reads, 0);
            walk.call(COMPUTE, 1, 1, &"a program".into());
            if i == 0 {
                between();
            }
        }
        let n = walk.end().expect("counted").by[COMPUTE];
        ((0..DIFFERENCES.len()).find(|i| n[DIFFERS + i] == 1).expect("a neighbour"), n[MOVED], n[WHOLE])
    };
    assert_eq!(of(&read, [0, 0], &|| {}), (EQUAL, 0, 1));
    assert_eq!(of(&read, [0, 0], &|| write(0, 7)), (ONE_TABLE, 0, 0));
    assert_eq!(of(&read, [0, 0], &|| write(1, 7)), (EQUAL, 0, 0), "an entry it does not name");
    assert_eq!(of(&picked, [0, 0], &|| write(1, 7)), (ONE_TABLE, 0, 0), "an entry it may pick");
    assert_eq!(of(&read, [0, 0], &|| write(2, 7)), (EQUAL, 0, 1), "past the table");
    assert_eq!(of(&picked, [0, 2], &|| {}), (EQUAL, 1, 1), "the same elsewhere");
    assert_eq!(of(&picked, [0, 2], &|| write(3, 7)), (ONE_TABLE, 0, 0));
    crate::descriptor::test_release_heap(heap);
}

/// What is recorded between two calls parts them; what was before both does not.
#[test]
fn a_barrier_or_other_work_between_parts_two_calls() {
    let n = walked(
        MESH,
        &[
            &|c| c.events = [5, 9, 2, 1],
            &|_| {},
            &|c| c.events = [7, 14, 2, 1],
            &|c| (c.events, c.items[0].1) = ([8, 15, 2, 1], 0),
            &|c| c.events = [8, 15, 3, 1],
            &|c| c.events = [8, 15, 3, 2],
            &|c| c.thread = 1,
            &|c| c.state[3] = 1,
        ],
    );
    assert_eq!((n[CALLS], n[FIRST], n[SAME_STATE], n[OTHER_STATE + 3]), (8, 1, 6, 1));
    assert_eq!((n[BEHIND_BARRIERS], n[BARRIER_CALLS], n[BARRIERS], n[BARRIERS_EQUAL]), (2, 3, 6, 1));
    assert_eq!((n[BEHIND_WORK], n[NEIGHBOURS], n[PIPELINE_AGAIN]), (2, 2, 1));
    assert_eq!((n[DIFFERS + EQUAL], n[SAME_NUMBERS], n[ITEMS], n[ITEMS_DIFFER]), (2, 2, 4, 0));
}

#[test]
fn records_make_one_call_only_if_they_lie_so_and_take_no_count() {
    let kind = COMPUTE + 1;
    let after = |change: &dyn Fn(&mut Records)| {
        let n = walked(
            kind,
            &[&|c| c.records = Some(records(64)), &|c| {
                let mut r = records(80);
                change(&mut r);
                c.records = Some(r);
            }],
        );
        let lies: Vec<usize> = (0..5).filter(|i| n[LIES_EQUAL + i] == 1).collect();
        assert_eq!(lies.len(), 1);
        (lies[0], n[ONE_CALL], n[ONE_CALL_GAP], n[COUNTED])
    };
    assert_eq!(after(&|_| {}), (BEHIND, 1, 0, 0));
    assert_eq!(after(&|r| r.counted = true), (BEHIND, 0, 0, 1));
    assert_eq!(after(&|r| r.parts = true), (BEHIND, 0, 0, 0));
    assert_eq!(after(&|r| r.at = 96), (FURTHER, 0, 1, 0));
    assert_eq!(after(&|r| (r.at, r.most) = (96, 2)), (FURTHER, 0, 0, 0), "a larger stride serves one record each");
    assert_eq!(after(&|r| r.at = 72), (FURTHER, 0, 0, 0), "over the one before");
    assert_eq!(after(&|r| r.at = 64), (THE_SAME, 0, 0, 0));
    assert_eq!(after(&|r| r.at = 16), (BEFORE, 0, 0, 0));
    assert_eq!(after(&|r| r.buffer = 2), (ELSEWHERE, 0, 0, 0));
    let n = walked(
        kind,
        &[&|c| c.records = Some(Records { most: 3, ..records(0) }), &|c| (c.records, c.items[1].1) = (Some(records(48)), 9)],
    );
    assert_eq!((n[LIES_OTHER + BEHIND], n[ONE_CALL], n[MOST_RECORDS], n[MANY]), (1, 0, 4, 1), "another constant buffer");
    assert_eq!(n[DIFFERS + ONE_BUFFER], 1);
}

#[test]
fn runs_are_counted_by_their_length_where_they_end() {
    let same: &dyn Fn(&mut Call) = &|_| {};
    let constant: &dyn Fn(&mut Call) = &|c| c.items[0].1 += 1;
    let state: &dyn Fn(&mut Call) = &|c| c.state[1] += 1;
    // 2 equal, then one more with another constant and 4 like it, another
    // pipeline alone, then 17 of a third.
    let mut calls = vec![same, same, constant, same, same, same, same, state, state];
    calls.extend([same; 16]);
    let n = walked(PLAIN, &calls);
    assert_eq!(n[RUNS..RUNS + 5], [0, 0, 1, 0, 1]);
    assert_eq!(n[RUNS_EQUAL..RUNS_EQUAL + 5], [1, 0, 1, 0, 1]);
    assert_eq!((n[NEIGHBOURS], n[DIFFERS + CONSTANTS], n[DWORDS]), (22, 1, 1));
    assert_eq!([1, 2, 3, 4, 5, 8, 9, 16, 17].map(run_bucket), [None, Some(0), Some(1), Some(1), Some(2), Some(2), Some(3), Some(3), Some(4)]);
}

/// Lists closed on many threads while the report takes them: none lost.
#[test]
fn counts_of_many_threads_are_joined_without_a_lock() {
    static STACK: AtomicPtr<Counts> = AtomicPtr::new(null_mut());
    let mut sums = Sums::new();
    std::thread::scope(|scope| {
        let threads: Vec<_> = (0..8)
            .map(|t| {
                scope.spawn(move || {
                    for _ in 0..500 {
                        let mut c = Counts::new(t % 2 == 1);
                        c.by[t][CALLS] = 3;
                        c.pairs.push(Pair { pipeline: t, name: "same".into(), kind: 0, calls: [1, 0, 0, 0, 0] });
                        push(&STACK, c);
                    }
                })
            })
            .collect();
        while !threads.iter().all(|t| t.is_finished()) {
            drain(&STACK, |c| sums.add(*c));
        }
    });
    drain(&STACK, |c| sums.add(*c));
    for t in 0..8 {
        assert_eq!((sums.by[t % 2][t][CALLS], sums.by[1 - t % 2][t][CALLS]), (1500, 0));
    }
    assert_eq!(sums.lists, [2000, 2000]);
    assert_eq!(sums.pairs[&("same".into(), 0, true)][0], 2000);
}

#[test]
fn a_place_says_something_only_of_the_frame_before_and_alone() {
    let mut p = Places::default();
    assert_eq!(p.seen(0, 1, 8, true), None);
    assert_eq!(p.seen(0, 1, 9, false), Some(true));
    assert_eq!(p.seen(0, 1, 11, true), None, "a frame between");
    assert_eq!(p.seen(0, 1, 12, true), Some(true));
    assert_eq!(p.seen(1, 1, 13, true), None, "the other way of naming");
    assert_eq!(p.seen(0, 2, 12, true), None);
    assert_eq!(p.seen(0, 2, 12, true), None, "two calls with one place");
    assert_eq!(p.seen(0, 2, 13, true), None);
    p.forget_before(13);
    assert_eq!((p.0[0].len(), p.0[1].len()), (1, 1));
    // One in 32 a frame on the whole, the same places in two frames running.
    let places: Vec<u64> = (0..4096).map(|i| mixed([i])).collect();
    let of = |frame| places.iter().filter(|&&p| chosen(p, frame)).collect::<Vec<_>>();
    assert_eq!(of(16), of(17));
    assert!((350..700).contains(&of(16).len()) && of(18).is_empty() && of(16) != of(24));
}

/// Off, a list is given nothing and tells nothing; on, what it was told is on
/// the stack at its close.
#[test]
fn a_list_counts_only_when_asked() {
    std::thread::spawn(|| {
        let (list, log) = crate::host::pix_test_support::mock_host_list();
        let state = state!(pipeline: 5);
        let events = EVENTS.get();
        event(N::BarrierCalls, 1);
        pipeline_set(&state, &list, 5 as _);
        assert_eq!(EVENTS.get(), events);
        assert!(!on() && list.counted.lock().0.counts.is_none());
        FORCED.set(true);
        event(N::BarrierCalls, 1);
        event(N::Tables, 1);
        assert_eq!(EVENTS.get(), [events[0] + 1, events[1], events[2], events[3]]);
        pipeline_set(&state, &list, 5 as _);
        pipeline_set(&state, &list, 6 as _);
        pipeline_set(&state!(quad_mask: Some(1)), &list, null_mut());
        [7, 7, 8].into_iter().for_each(|s| signature_set(&list, 0, s));
        signature_set(&list, 1, 8);
        signed(|| Some(&list), &[[105, 0, 0, 0]]);
        signed(|| Some(&list), &[[5, 0, 0, 0], [1, 0, 0, 0]]);
        list.close();
        let mut all = Vec::new();
        drain(&DONE, |c| all.push(c));
        let [counts] = &all[..] else { panic!("{} lists", all.len()) };
        assert_eq!(counts.sets, [3, 1, 4, 1]);
        assert_eq!((counts.signed[3], counts.signed[7], counts.signed[1], counts.signed[SIGNED - 1]), (1, 1, 1, 1));
        FORCED.set(false);
        log.assert_no_failures();
    })
    .join()
    .unwrap();
}

/// Behind a draw of the layer's own: what the state holds goes through the
/// pipeline into the list's count, and with the list to the report.
#[test]
fn a_recorded_call_is_counted_with_its_pipeline_and_state() {
    std::thread::spawn(|| {
        let warp = Warp::new();
        let root = warp.root(&[root_view(D3D12_ROOT_PARAMETER_TYPE_UAV, 0)], false);
        let pipeline = Arc::new(HostPipeline {
            compute: true,
            mesh: false,
            pso: warp.compute(&root, ADD),
            root,
            stages: Vec::new(),
            slots: 0,
            inputs: Arc::new([]),
            input_ranges: [(0, 0); 32],
            rects: false,
            name: "the adder".into(),
            blob_name: None,
            state: String::new(),
            samples: 1,
            sample_mask: u32::MAX,
            quad_stage: false,
            card_name: OnceLock::new(),
            omm_hook: None,
            omm_tries: AtomicU32::new(0),
            omm_regs: AtomicU32::new(0),
            omm_giveup_frame: AtomicU32::new(0),
        });
        let (list, log) = crate::host::pix_test_support::mock_host_list();
        let state = state!(pipeline: 5, host_pipeline: pipeline.pso.as_raw() as usize, cached_pipeline: Some((5, pipeline.clone())));
        direct(&state, &list, COMPUTE, [1, 1, 1, 0, 0]);
        assert!(list.counted.lock().0.counts.is_none(), "off");
        FORCED.set(true);
        direct(&state, &list, COMPUTE, [1, 1, 1, 0, 0]);
        direct(&state, &list, COMPUTE, [1, 0, 1, 0, 0]);
        event(N::Copies, 1);
        direct(&state, &list, COMPUTE, [1, 0, 1, 0, 0]);
        let counts = list.counted.lock().0.end().expect("counted");
        FORCED.set(false);
        let n = &counts.by[COMPUTE];
        assert_eq!((n[CALLS], n[NEIGHBOURS], n[DIFFERS + EQUAL], n[SAME_NUMBERS], n[BEHIND_WORK], n[NOTHING]), (3, 1, 1, 0, 1, 2));
        assert_eq!((counts.pairs.len(), &*counts.pairs[0].name, counts.pairs[0].calls), (1, "the adder", [3, 1, 1, 0, 0]));
        log.assert_no_failures();
    })
    .join()
    .unwrap();
}

/// Each kind of call the title's come to on the host tells the count, right
/// behind it: one left out is missing, and makes neighbours of the calls
/// around it. (By the text: a title pipeline cannot be made here.)
#[test]
fn every_kind_of_call_is_told() {
    let text = include_str!("../draw.rs").replace("\r\n", "\n");
    for (call, told) in [
        (".DrawInstanced(count, instances, from, first_instance)", "count::direct(self, list, count::PLAIN, "),
        (".DrawIndexedInstanced(indices, instances, first, base, first_instance)", "count::direct(self, list, count::INDEXED, "),
        ("list.list7.DispatchMesh(x, 1, 1)", "count::direct(self, list, count::MESH, "),
        ("_ => unsafe { list.list.Dispatch(x, y, z) },", "count::direct(self, list, count::COMPUTE, [x, y, z, "),
        ("list.list.ExecuteIndirect(\n                    signature,\n                    max,", "count::indirect(self, list, "),
    ] {
        let parts: Vec<&str> = text.split(call).collect();
        assert_eq!(parts.len(), 2, "{call}: once in draw.rs");
        assert!(parts[1].find(told).is_some_and(|at| at < 700), "{call} is not told");
    }
}

/// A buffer of pieces has room to its end: at a width of 0 (1.3.27 to 1.3.59)
/// each table's constants in it were copied on the card before they were read.
#[test]
fn a_buffer_of_pieces_has_room_to_its_end() {
    std::thread::spawn(|| {
        let warp = Warp::new();
        let pieces = crate::shadow::Shadow::pieces(warp.upload(&[0; 1024]), 0x10_0000, 1024);
        assert_eq!([0, 256, 768, 1024].map(|at| pieces.room(0x10_0000 + at)), [1024, 768, 256, 0]);
    })
    .join()
    .unwrap();
}

/// A copy written down with the bytes it reads is work between two calls, as
/// one made at once is.
#[test]
fn a_copy_of_a_written_down_list_parts_two_calls() {
    std::thread::spawn(|| {
        let warp = Warp::new();
        let source = Arc::new(crate::shadow::Shadow::pieces(warp.upload(&[0; 64]), 0x10_0000, 256));
        FORCED.set(true);
        let before = EVENTS.get();
        crate::list::copy_taken(std::ptr::null(), crate::list::Copied::Memory, 8, 0x10_0000, 16, &source);
        FORCED.set(false);
        assert_eq!(EVENTS.get(), [before[0], before[1], before[2] + 1, before[3]]);
    })
    .join()
    .unwrap();
}

#[test]
fn calls_of_nothing_are_told_by_their_numbers_scissors_and_viewports() {
    let whole = RECT { left: 0, top: 0, right: 4, bottom: 4 };
    let view = D3D12_VIEWPORT { Width: 4.0, Height: 4.0, ..Default::default() };
    let state = |scissors: &[RECT], viewports: &[D3D12_VIEWPORT]| state!(scissors: scissors.to_vec(), viewports: viewports.to_vec());
    let of = |state: &State, kind: usize, numbers| {
        let mut walk = Walk::default();
        nothing(&mut walk, state, kind, numbers);
        let n = walk.counts().by[kind];
        [NOTHING, SCISSOR_EMPTY, VIEWPORT_EMPTY, SCISSOR_NONE, MASKED].map(|i| n[i])
    };
    let full = state(&[whole], &[view]);
    assert_eq!(of(&full, PLAIN, [3, 1, 0, 0, 0]), [0; 5]);
    assert_eq!(of(&full, PLAIN, [0, 1, 0, 0, 0]), [1, 0, 0, 0, 0]);
    assert_eq!(of(&full, INDEXED, [3, 0, 0, 0, 0]), [1, 0, 0, 0, 0]);
    assert_eq!(of(&full, MESH, [1, 0, 0, 0, 0]), [0; 5], "one group");
    assert_eq!(of(&full, MESH, [0, 1, 1, 0, 0]), [1, 0, 0, 0, 0]);
    assert_eq!(of(&State::default(), COMPUTE, [1, 1, 0, 0, 0]), [1, 0, 0, 0, 0]);
    let turned = D3D12_VIEWPORT { Height: -4.0, ..view };
    assert_eq!(of(&state(&[whole], &[turned]), PLAIN + 1, [1; 5]), [0; 5]);
    assert_eq!(of(&state(&[RECT { right: 0, ..whole }], &[view]), PLAIN, [1; 5]), [0, 1, 0, 0, 0]);
    assert_eq!(of(&state(&[RECT { right: 0, ..whole }, whole], &[view]), PLAIN, [1; 5]), [0; 5]);
    assert_eq!(of(&state(&[], &[D3D12_VIEWPORT { Width: 0.0, ..view }]), PLAIN, [1; 5]), [0, 0, 1, 1, 0]);
    let mut hidden = state(&[whole], &[view]);
    hidden.quad_hidden = true;
    assert_eq!(of(&hidden, PLAIN, [1; 5]), [0, 0, 0, 0, 1]);
}

#[test]
fn memory_a_shader_may_write_is_known_by_its_page() {
    let at = 0x7_1234_5000;
    assert!(!is_declared(at, 16));
    FORCED.set(true);
    declared(at + 0x100, 0x2000);
    FORCED.set(false);
    assert!(is_declared(at, 16) && is_declared(at + 0x2000, 1) && !is_declared(at + 0x3000, 0x1000) && !is_declared(at - 1, 1));
}

#[test]
fn a_report_says_each_part() {
    let mut sums = Sums::new();
    let mut c = Counts::new(false);
    let n = &mut c.by[MESH + 1];
    (n[CALLS], n[FIRST], n[SAME_STATE], n[NEIGHBOURS]) = (600, 30, 300, 300);
    (n[DIFFERS + EQUAL], n[DIFFERS + ONE_BUFFER], n[MOST_RECORDS], n[LIES_EQUAL + BEHIND], n[ONE_CALL]) = (150, 150, 600, 120, 120);
    n[RUNS + 1] = 60;
    c.pairs.push(Pair { pipeline: 1, name: "mesh aa + pixel bb".into(), kind: MESH + 1, calls: [600, 300, 150, 0, 150] });
    sums.add(*c);
    let mut c = Counts::new(false);
    let n = &mut c.by[MESH + 1];
    (n[READ], n[READ_ZERO], n[RECORDS], n[RECORDS_ZERO]) = (8, 2, 8, 2);
    (n[WRITTEN], n[WRITTEN_ZERO], n[THEN_ZERO], n[STAYED_ZERO]) = (8, 2, 2, 1);
    sums.add(*c);
    let mut c = Counts::new(true);
    (c.by[COMPUTE][CALLS], c.by[COMPUTE][NOTHING]) = (300, 3);
    (c.by[PLAIN + 1][READ], c.by[PLAIN + 1][READ_ZERO]) = (3, 3);
    sums.add(*c);
    let text = said(&sums, 300.0, 4).join("\n");
    for part in [
        "recording threads, mesh, indirect: 2.0 calls a frame; first of their list 0.1",
        "with nothing between 1.0 (50.0 %)",
        "what differs: nothing 0.5, one constant buffer address only 0.5",
        "same state of 3-4 0.2; reading the same none",
        "of the equal ones: right behind 0.4; of the others: none",
        "could be one execution as they stand 0.4",
        "lighting helper, compute, direct: 1.0 calls a frame",
        "of nought vertices, instances or groups 0.0",
        "sampled in all, recording threads, mesh, indirect: 8 calls read back, nothing ran in 2 (25.0 %)",
        "sampled in all, lighting helper, plain, indirect: 3 calls read back, nothing ran in 3 (100.0 %)",
        "written by: memory only the card has 8 (25.0 % nought)",
        "of 2 nought 1 again (50.0 %)",
        "for want of room, in all: 4",
        "by neighbours that read the same, 1: mesh aa + pixel bb, mesh, indirect: 2.0 calls a frame",
        "recording threads: 0.0 lists with calls",
    ] {
        assert!(text.contains(part), "{part:?} in\n{text}");
    }
}

// ---------------------------------------------------------------------------
// On WARP.

const SIDE: u32 = 4;

/// Every pixel gets the sum of what each call reads: root constant 0, the
/// root constant buffer's first number, the table's buffer's first, the
/// vertex buffer's. (Constant 1 is declared and not read.)
const DRAW: &str = "
cbuffer Constants : register(b0) { float read; float unread; };
cbuffer Buffered : register(b1) { float buffered; };
Buffer<float> viewed : register(t0);
struct V { float4 at : SV_Position; float value : VALUE; };
V draw_vertex(float value : VALUE, uint i : SV_VertexID) {
    V v;
    v.at = float4(i == 1 ? 3 : -1, i == 2 ? -3 : 1, 0, 1);
    v.value = value;
    return v;
}
float draw_pixel(V v) : SV_Target { return read + buffered + viewed[0] + v.value; }
";

const ADD: &str = "
RWByteAddressBuffer sum : register(u0);
[numthreads(1, 1, 1)] void main() { uint was; sum.InterlockedAdd(0, 1, was); }
";

/// Writes three words of root constants at the start of the buffer.
const WRITE: &str = "
cbuffer Constants : register(b0) { uint3 value; };
RWByteAddressBuffer to : register(u0);
[numthreads(1, 1, 1)] void main() { to.Store3(0, value); }
";

fn compiled(source: &str, entry: PCSTR, target: PCSTR) -> Vec<u8> {
    let (mut code, mut errors): (Option<ID3DBlob>, Option<ID3DBlob>) = (None, None);
    // SAFETY: text and out pointers of ours; the blobs are read while they live.
    unsafe {
        let made = D3DCompile(source.as_ptr().cast(), source.len(), None, None, None, entry, target, 0, 0, &mut code, Some(&mut errors));
        let bytes = |b: ID3DBlob| std::slice::from_raw_parts(b.GetBufferPointer().cast::<u8>(), b.GetBufferSize()).to_vec();
        if let Err(e) = made {
            panic!("{e}: {}", errors.map(|b| String::from_utf8_lossy(&bytes(b)).into_owned()).unwrap_or_default());
        }
        bytes(code.expect("code"))
    }
}

struct Warp {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
}

impl Warp {
    fn new() -> Warp {
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: plain creations.
        unsafe {
            let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).expect("a factory");
            let adapter: IDXGIAdapter = factory.EnumWarpAdapter().expect("the WARP adapter");
            D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut device).expect("a WARP device");
            let device = device.expect("a WARP device");
            let queue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default()).expect("a queue");
            Warp { device, queue }
        }
    }

    fn buffer(&self, kind: D3D12_HEAP_TYPE, bytes: &[u32]) -> ID3D12Resource {
        let heap = D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: (bytes.len() * 4).max(256) as u64,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: if kind == D3D12_HEAP_TYPE_DEFAULT { D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS } else { D3D12_RESOURCE_FLAG_NONE },
            ..Default::default()
        };
        let state = match kind {
            D3D12_HEAP_TYPE_UPLOAD => D3D12_RESOURCE_STATE_GENERIC_READ,
            D3D12_HEAP_TYPE_READBACK => D3D12_RESOURCE_STATE_COPY_DEST,
            _ => D3D12_RESOURCE_STATE_COMMON,
        };
        let mut made: Option<ID3D12Resource> = None;
        // SAFETY: a plain creation; an upload buffer is mapped and holds these words.
        unsafe {
            self.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made).expect("a buffer");
            let made = made.expect("a buffer");
            if kind == D3D12_HEAP_TYPE_UPLOAD {
                let mut at = null_mut();
                made.Map(0, None, Some(&mut at)).expect("mapped");
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), at.cast(), bytes.len());
                made.Unmap(0, None);
            }
            made
        }
    }

    fn upload(&self, words: &[u32]) -> ID3D12Resource {
        self.buffer(D3D12_HEAP_TYPE_UPLOAD, words)
    }

    /// Records with `record`, runs it and waits; then `then`.
    fn run<R>(&self, record: impl FnOnce(&ID3D12GraphicsCommandList, &ID3D12GraphicsCommandList7) -> R) -> R {
        // SAFETY: objects of this device, alive until the wait below ends.
        unsafe {
            let kind = D3D12_COMMAND_LIST_TYPE_DIRECT;
            let allocator: ID3D12CommandAllocator = self.device.CreateCommandAllocator(kind).expect("an allocator");
            let list: ID3D12GraphicsCommandList = self.device.CreateCommandList(0, kind, &allocator, None).expect("a list");
            let result = record(&list, &list.cast().expect("a list with enhanced barriers"));
            list.Close().expect("closed");
            self.queue.ExecuteCommandLists(&[Some(list.cast().expect("a list"))]);
            let fence: ID3D12Fence = self.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).expect("a fence");
            self.queue.Signal(&fence, 1).expect("a signal");
            let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
            while fence.GetCompletedValue() < 1 {
                assert!(std::time::Instant::now() < until, "the list did not run");
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            assert_ne!(fence.GetCompletedValue(), u64::MAX, "the device is lost: {:?}", self.device.GetDeviceRemovedReason());
            result
        }
    }

    fn root(&self, parameters: &[D3D12_ROOT_PARAMETER], input: bool) -> ID3D12RootSignature {
        let desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: parameters.len() as u32,
            pParameters: parameters.as_ptr(),
            Flags: if input { D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT } else { D3D12_ROOT_SIGNATURE_FLAG_NONE },
            ..Default::default()
        };
        let mut blob: Option<ID3DBlob> = None;
        // SAFETY: a description that lives through the calls.
        unsafe {
            D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None).expect("a root signature");
            let blob = blob.expect("a root signature");
            let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
            self.device.CreateRootSignature(0, bytes).expect("a root signature")
        }
    }

    fn compute(&self, root: &ID3D12RootSignature, source: &str) -> ID3D12PipelineState {
        let code = compiled(source, s!("main"), s!("cs_5_0"));
        let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: borrowed(root),
            CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
            ..Default::default()
        };
        // SAFETY: a description that lives through the call.
        unsafe { self.device.CreateComputePipelineState(&desc).expect("a pipeline") }
    }

    fn signature(&self, kind: D3D12_INDIRECT_ARGUMENT_TYPE, stride: u32) -> ID3D12CommandSignature {
        let argument = D3D12_INDIRECT_ARGUMENT_DESC { Type: kind, ..Default::default() };
        let desc =
            D3D12_COMMAND_SIGNATURE_DESC { ByteStride: stride, NumArgumentDescs: 1, pArgumentDescs: &argument, NodeMask: 0 };
        let mut made: Option<ID3D12CommandSignature> = None;
        // SAFETY: a description that lives through the call.
        unsafe { self.device.CreateCommandSignature(&desc, None, &mut made).expect("a command signature") };
        made.expect("a command signature")
    }
}

/// `it` for a description that only borrows it.
fn borrowed<T: Interface>(it: &T) -> std::mem::ManuallyDrop<Option<T>> {
    // SAFETY: a pointer to the same object, never released.
    unsafe { std::mem::transmute_copy(it) }
}

fn parameter(kind: D3D12_ROOT_PARAMETER_TYPE, of: D3D12_ROOT_PARAMETER_0) -> D3D12_ROOT_PARAMETER {
    D3D12_ROOT_PARAMETER { ParameterType: kind, Anonymous: of, ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL }
}
fn constants(dwords: u32) -> D3D12_ROOT_PARAMETER {
    let of = D3D12_ROOT_CONSTANTS { ShaderRegister: 0, RegisterSpace: 0, Num32BitValues: dwords };
    parameter(D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS, D3D12_ROOT_PARAMETER_0 { Constants: of })
}
fn root_view(kind: D3D12_ROOT_PARAMETER_TYPE, register: u32) -> D3D12_ROOT_PARAMETER {
    let of = D3D12_ROOT_DESCRIPTOR { ShaderRegister: register, RegisterSpace: 0 };
    parameter(kind, D3D12_ROOT_PARAMETER_0 { Descriptor: of })
}

fn words_of(buffer: &ID3D12Resource, count: usize) -> Vec<u32> {
    let mut at = null_mut();
    // SAFETY: a read-back buffer the finished list wrote.
    unsafe {
        buffer.Map(0, None, Some(&mut at)).expect("mapped");
        let words = std::slice::from_raw_parts(at.cast::<u32>(), count).to_vec();
        buffer.Unmap(0, None);
        words
    }
}

/// What a call of the test's title has set.
#[derive(Clone, Copy)]
struct Set {
    constants: [f32; 2],
    /// Which of the constant buffers, vertex buffers.
    buffer: usize,
    vertex: usize,
    /// The table starts at this entry.
    table: usize,
    scissor: i32,
    /// Its record, and whether it takes a count from a buffer.
    record: u64,
    counted: bool,
}

const FIRST_CALL: Set =
    Set { constants: [1.0, 0.0], buffer: 0, vertex: 0, table: 0, scissor: SIDE as i32, record: 0, counted: false };

/// Everything the draws of the test need.
struct Scene {
    warp: Warp,
    root: ID3D12RootSignature,
    pipeline: ID3D12PipelineState,
    signature: ID3D12CommandSignature,
    target: ID3D12Resource,
    targets: ID3D12DescriptorHeap,
    /// The title's table entries and the host's, each showing the view of its
    /// number: entries 0 and 1 the same.
    title: Box<crate::descriptor::Heap>,
    views: ID3D12DescriptorHeap,
    buffers: [ID3D12Resource; 2],
    vertices: [ID3D12Resource; 2],
    records: ID3D12Resource,
    count: ID3D12Resource,
    _viewed: ID3D12Resource,
}

impl Scene {
    fn new() -> Scene {
        let warp = Warp::new();
        let range = D3D12_DESCRIPTOR_RANGE {
            RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
            NumDescriptors: 1,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: 0,
        };
        let table = D3D12_ROOT_DESCRIPTOR_TABLE { NumDescriptorRanges: 1, pDescriptorRanges: &range };
        let root = warp.root(
            &[
                constants(2),
                root_view(D3D12_ROOT_PARAMETER_TYPE_CBV, 1),
                parameter(D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE, D3D12_ROOT_PARAMETER_0 { DescriptorTable: table }),
            ],
            true,
        );
        let (vertex, pixel) = (compiled(DRAW, s!("draw_vertex"), s!("vs_5_0")), compiled(DRAW, s!("draw_pixel"), s!("ps_5_0")));
        let code = |c: &[u8]| D3D12_SHADER_BYTECODE { pShaderBytecode: c.as_ptr().cast(), BytecodeLength: c.len() };
        let element = D3D12_INPUT_ELEMENT_DESC {
            SemanticName: s!("VALUE"),
            Format: DXGI_FORMAT_R32_FLOAT,
            InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
            ..Default::default()
        };
        let mut desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
            pRootSignature: borrowed(&root),
            VS: code(&vertex),
            PS: code(&pixel),
            SampleMask: u32::MAX,
            RasterizerState: D3D12_RASTERIZER_DESC {
                FillMode: D3D12_FILL_MODE_SOLID,
                CullMode: D3D12_CULL_MODE_NONE,
                ..Default::default()
            },
            InputLayout: D3D12_INPUT_LAYOUT_DESC { pInputElementDescs: &element, NumElements: 1 },
            PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
            NumRenderTargets: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        desc.RTVFormats[0] = DXGI_FORMAT_R32_FLOAT;
        desc.BlendState.RenderTarget[0] = D3D12_RENDER_TARGET_BLEND_DESC {
            BlendEnable: true.into(),
            SrcBlend: D3D12_BLEND_ONE,
            DestBlend: D3D12_BLEND_ONE,
            BlendOp: D3D12_BLEND_OP_ADD,
            SrcBlendAlpha: D3D12_BLEND_ONE,
            DestBlendAlpha: D3D12_BLEND_ONE,
            BlendOpAlpha: D3D12_BLEND_OP_ADD,
            RenderTargetWriteMask: D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8,
            ..Default::default()
        };
        // SAFETY: descriptions that live through the calls, objects of one device.
        unsafe {
            let device = &warp.device;
            let pipeline = device.CreateGraphicsPipelineState(&desc).expect("a pipeline");
            let heap = |kind, count, flags| {
                let desc = D3D12_DESCRIPTOR_HEAP_DESC { Type: kind, NumDescriptors: count, Flags: flags, NodeMask: 0 };
                device.CreateDescriptorHeap::<ID3D12DescriptorHeap>(&desc).expect("a descriptor heap")
            };
            let targets = heap(D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1, D3D12_DESCRIPTOR_HEAP_FLAG_NONE);
            let views = heap(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, 3, D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE);
            let texture = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: u64::from(SIDE),
                Height: SIDE,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: DXGI_FORMAT_R32_FLOAT,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
                ..Default::default()
            };
            let mut target: Option<ID3D12Resource> = None;
            let card = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
            device
                .CreateCommittedResource(&card, D3D12_HEAP_FLAG_NONE, &texture, D3D12_RESOURCE_STATE_COMMON, None, &mut target)
                .expect("a target");
            let target = target.expect("a target");
            device.CreateRenderTargetView(&target, None, targets.GetCPUDescriptorHandleForHeapStart());
            let viewed = warp.upload(&[100f32.to_bits(), 200f32.to_bits()]);
            let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
            let title = crate::descriptor::test_mirrored_view_heap();
            for (entry, first) in [0u64, 0, 1].into_iter().enumerate() {
                let view = D3D12_SHADER_RESOURCE_VIEW_DESC {
                    Format: DXGI_FORMAT_R32_FLOAT,
                    ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
                    Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                    Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                        Buffer: D3D12_BUFFER_SRV { FirstElement: first, NumElements: 1, ..Default::default() },
                    },
                };
                let mut at = views.GetCPUDescriptorHandleForHeapStart();
                at.ptr += step * entry;
                device.CreateShaderResourceView(&viewed, Some(&view), at);
                // The title's record of it: words that say which view.
                (title.handle(entry as u32).expect("an entry") as *mut [u64; 4]).write([9, first, 0, 0]);
            }
            let number = |v: f32| warp.upload(&[v.to_bits(); 3]);
            // Records 0 and 1 the same; 2 draws two instances; 3 as the first.
            let records = [[3u32, 1, 0, 0], [3, 1, 0, 0], [3, 2, 0, 0], [3, 1, 0, 0]].concat();
            Scene {
                signature: warp.signature(D3D12_INDIRECT_ARGUMENT_TYPE_DRAW, 16),
                buffers: [number(10.0), number(20.0)],
                vertices: [number(1000.0), number(2000.0)],
                records: warp.upload(&records),
                count: warp.upload(&[1]),
                _viewed: viewed,
                root,
                pipeline,
                target,
                targets,
                title,
                views,
                warp,
            }
        }
    }

    /// The first pixel of the picture after `calls` executions, each of so
    /// many records with what a call has set.
    fn drawn(&self, calls: &[(Set, u32)]) -> f32 {
        let back = self.warp.buffer(D3D12_HEAP_TYPE_READBACK, &[0; 256]);
        let turned = |from, to| D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                    pResource: borrowed(&self.target),
                    Subresource: 0,
                    StateBefore: from,
                    StateAfter: to,
                }),
            },
            ..Default::default()
        };
        self.warp.run(|list, _| {
            // SAFETY: an open list, objects of its device kept by the scene.
            unsafe {
                let target = self.targets.GetCPUDescriptorHandleForHeapStart();
                list.ResourceBarrier(&[turned(D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_RENDER_TARGET)]);
                list.ClearRenderTargetView(target, &[0.0; 4], None);
                list.OMSetRenderTargets(1, Some(&target), false, None);
                list.SetGraphicsRootSignature(&self.root);
                list.SetPipelineState(&self.pipeline);
                list.SetDescriptorHeaps(&[Some(self.views.clone())]);
                list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                list.RSSetViewports(&[self.viewport()]);
                let step = self.warp.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
                for (set, count) in calls {
                    list.RSSetScissorRects(&[self.scissor(set)]);
                    list.SetGraphicsRoot32BitConstants(0, 2, set.constants.as_ptr().cast(), 0);
                    list.SetGraphicsRootConstantBufferView(1, self.buffers[set.buffer].GetGPUVirtualAddress());
                    let mut table = self.views.GetGPUDescriptorHandleForHeapStart();
                    table.ptr += u64::from(step) * set.table as u64;
                    list.SetGraphicsRootDescriptorTable(2, table);
                    let v = self.vertex(set);
                    let v = D3D12_VERTEX_BUFFER_VIEW { BufferLocation: v.address, SizeInBytes: v.size, StrideInBytes: v.stride };
                    list.IASetVertexBuffers(0, Some(&[v]));
                    list.ExecuteIndirect(&self.signature, *count, &self.records, set.record * 16, set.counted.then_some(&self.count), 0);
                }
                list.ResourceBarrier(&[turned(D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
                let to = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: borrowed(&back),
                    Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                        PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                            Offset: 0,
                            Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                                Format: DXGI_FORMAT_R32_FLOAT,
                                Width: SIDE,
                                Height: SIDE,
                                Depth: 1,
                                RowPitch: 256,
                            },
                        },
                    },
                };
                let from = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: borrowed(&self.target),
                    Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
                };
                list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
                list.ResourceBarrier(&[turned(D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON)]);
            }
        });
        // The last pixel: outside a smaller scissor.
        let words = words_of(&back, 256);
        f32::from_bits(words[0]) + 0.25 * f32::from_bits(words[(64 * (SIDE - 1) + SIDE - 1) as usize])
    }

    fn viewport(&self) -> D3D12_VIEWPORT {
        D3D12_VIEWPORT { Width: SIDE as f32, Height: SIDE as f32, MaxDepth: 1.0, ..Default::default() }
    }
    fn scissor(&self, set: &Set) -> RECT {
        RECT { left: 0, top: 0, right: set.scissor, bottom: set.scissor }
    }
    fn vertex(&self, set: &Set) -> VertexView {
        // SAFETY: a plain query.
        VertexView { address: unsafe { self.vertices[set.vertex].GetGPUVirtualAddress() }, size: 12, stride: 4 }
    }

    /// The layer's draw state with that set by the title.
    fn state(&self, set: &Set) -> State {
        let mut state = state! {
            pipeline: 1,
            heaps: [std::ptr::from_ref(self.title.as_ref()) as usize, 0],
            graphics: vec![
                Root::Constants(set.constants.map(f32::to_bits).to_vec()),
                // SAFETY: a plain query.
                Root::View(unsafe { self.buffers[set.buffer].GetGPUVirtualAddress() }, 0),
                Root::Table(self.title.handle(set.table as u32).expect("an entry")),
            ],
            targets: vec![7],
            target_handles: vec![7],
            topology: 4,
            viewports: vec![self.viewport()],
            scissors: vec![self.scissor(set)],
        };
        state.vertex[0] = self.vertex(set);
        state
    }

    /// The count of `calls` made one after another.
    fn counted(&self, calls: &[Set]) -> [u32; COUNTS] {
        let mut walk = Walk::default();
        let reads = [item(CONSTANT, 0, 0), item(ROOT_BUFFER, 1, 0), item(TABLE_VIEW, 2, 0)];
        for set in calls {
            let host = (self.pipeline.as_raw() as usize, self.root.as_raw() as usize);
            describe(&mut walk.now, &self.state(set), PLAIN + 1, host, &reads, 1);
            walk.now.records = Some(Records {
                buffer: self.records.as_raw() as usize,
                at: set.record * 16,
                stride: 16,
                most: 1,
                counted: set.counted,
                parts: false,
            });
            walk.call(PLAIN + 1, 1, host.0, &"vertex + pixel".into());
        }
        walk.end().expect("counted").by[PLAIN + 1]
    }
}

/// Pairs of calls drawn on WARP apart and as one execution of two records with
/// what the first has set: the same picture exactly where the count says so.
#[test]
fn what_the_count_calls_one_draws_as_one_on_warp_and_what_only_looks_it_does_not() {
    let scene = Scene::new();
    let next = Set { record: 1, ..FIRST_CALL };
    // The second call; its difference; whether the count makes the two one.
    let cases: [(&str, Set, Option<usize>, bool); 13] = [
        ("the same", next, Some(EQUAL), true),
        ("a constant no program reads", Set { constants: [1.0, 5.0], ..next }, Some(EQUAL), true),
        ("another table with the same view in it", Set { table: 1, ..next }, Some(EQUAL), true),
        ("another table with another view in it", Set { table: 2, ..next }, Some(ONE_TABLE), false),
        ("a constant that is read", Set { constants: [2.0, 0.0], ..next }, Some(CONSTANTS), false),
        ("another constant buffer", Set { buffer: 1, ..next }, Some(ONE_BUFFER), false),
        ("both", Set { constants: [2.0, 0.0], buffer: 1, ..next }, Some(CONSTANTS_AND_BUFFERS), false),
        ("another vertex buffer", Set { vertex: 1, ..next }, Some(INPUTS), false),
        ("a table and a vertex buffer", Set { vertex: 1, table: 2, ..next }, Some(MIXED), false),
        ("another scissor", Set { scissor: 1, ..next }, None, false),
        // All as the first, and yet not one: the record behind is another's.
        ("a record further on", Set { record: 3, ..FIRST_CALL }, Some(EQUAL), false),
        ("the record before", FIRST_CALL, Some(EQUAL), false),
        ("a count from a buffer", Set { counted: true, ..next }, Some(EQUAL), false),
    ];
    for (name, second, differs, one) in cases {
        // (So that the record behind the first is another for the one further on.)
        let first = if second.record == 3 { Set { record: 1, ..FIRST_CALL } } else { FIRST_CALL };
        let n = scene.counted(&[first, second]);
        assert_eq!(n[CALLS], 2, "{name}");
        match differs {
            Some(what) => {
                assert_eq!((n[NEIGHBOURS], n[DIFFERS + what]), (1, 1), "{name}");
            }
            None => assert_eq!((n[NEIGHBOURS], n[OTHER_STATE + 4]), (0, 1), "{name}"),
        }
        assert_eq!(n[ONE_CALL] == 1, one, "{name}");
        assert_eq!(n[MOVED], u32::from(second.table == 1), "{name}");
        assert_eq!(n[ONE_CALL_GAP], u32::from(second.record == 3), "{name}");
        assert_eq!(n[COUNTED], u32::from(second.counted), "{name}");
        let (apart, joined) = (scene.drawn(&[(first, 1), (second, 1)]), scene.drawn(&[(first, 2)]));
        assert!(apart > 0.0, "{name}");
        // (With the count in a buffer the two happen to be the same picture: the
        // count is one there, and only the card knows.)
        if name != "the record before" && !second.counted {
            assert_eq!(apart == joined, one, "{name}: {apart} apart, {joined} as one");
        }
    }
    assert_eq!(scene.drawn(&[(FIRST_CALL, 1)]), 1.25 * 1111.0);
    crate::descriptor::test_release_heap(scene.title);
}

/// The other kinds, and what of the state is a kind's: an index buffer is
/// read by an indexed draw alone, a target by no dispatch.
#[test]
fn the_state_that_counts_is_the_kinds_own() {
    let mut walk = Walk::default();
    let mut by = |kind: usize, change: &dyn Fn(&mut State)| {
        let mut state = state!(compute: vec![Root::Constants(vec![1])], graphics: vec![Root::Constants(vec![1])]);
        for _ in 0..2 {
            describe(&mut walk.now, &state, kind, (1, 2), &[item(CONSTANT, 0, 0)], 0);
            walk.call(kind, 1, 1, &"a pair".into());
            change(&mut state);
        }
        let n = walk.end().expect("counted").by[kind];
        if n[NEIGHBOURS] == 1 {
            Ok((0..DIFFERENCES.len()).find(|i| n[DIFFERS + i] == 1).expect("one"))
        } else {
            Err((0..STATE.len()).find(|i| n[OTHER_STATE + i] == 1).expect("one"))
        }
    };
    let index: &dyn Fn(&mut State) = &|s| s.index = IndexView { address: 4096, size: 6, format: 57 };
    assert_eq!([by(INDEXED, index), by(PLAIN, index), by(MESH, index)], [Ok(INPUTS), Ok(EQUAL), Ok(EQUAL)]);
    let target: &dyn Fn(&mut State) = &|s| s.target_handles.push(3);
    assert_eq!([by(MESH, target), by(COMPUTE, target)], [Err(3), Ok(EQUAL)]);
    let root: &dyn Fn(&mut State) = &|s| s.compute = vec![Root::Constants(vec![2])];
    assert_eq!([by(MESH, root), by(COMPUTE, root)], [Ok(EQUAL), Ok(CONSTANTS)]);
    assert_eq!(by(PLAIN, &|s| s.stencil = Some(0)), Err(5));
    assert_eq!(by(PLAIN, &|s| s.blend = Some([1.0; 4])), Err(5));
    assert_eq!(by(PLAIN, &|s| s.quad_mask = Some(1)), Err(5));
    assert_eq!(by(PLAIN, &|s| s.depth_bounds = Some([0.0, 1.0])), Err(5));
    assert_eq!(by(PLAIN, &|s| s.topology = 5), Err(6));
    assert_eq!(by(PLAIN, &|s| s.viewports.push(D3D12_VIEWPORT::default())), Err(4));
    assert_eq!(by(COMPUTE, &|s| s.heaps = [1, 0]), Err(2));
    assert_eq!(by(PLAIN, &|s| s.graphics = vec![]), Ok(CONSTANTS), "none set reads nought");
}

/// Dispatches on WARP whose groups a dispatch before writes, with their
/// records sampled or not: the same sum either way, and the sampled numbers
/// are those that ran.
fn sampled_dispatches(warp: &Warp) {
    let uav = root_view(D3D12_ROOT_PARAMETER_TYPE_UAV, 0);
    let add_root = warp.root(&[uav], false);
    let write_root = warp.root(&[constants(3), uav], false);
    let (add, write) = (warp.compute(&add_root, ADD), warp.compute(&write_root, WRITE));
    let signature = warp.signature(D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH, 12);
    let card = |words: usize| warp.buffer(D3D12_HEAP_TYPE_DEFAULT, &vec![0; words]);
    let (written, sum, counted) = (card(3), card(1), card(3));
    let given = warp.upload(&[2, 3, 1, 0, 1, 1, 5, 1, 1]);
    use crate::barriers::{
        ACCESS_COPY_SOURCE, ACCESS_INDIRECT_ARGUMENT, ACCESS_UNORDERED_ACCESS, Buffer, SYNC_ALL_SHADING, SYNC_COPY,
        SYNC_EXECUTE_INDIRECT, record_buffers,
    };
    let kind = COMPUTE + 1;
    let run = |samples: Option<&mut Samples>, groups: [[u32; 3]; 2], count: u32| -> u32 {
        let back = warp.buffer(D3D12_HEAP_TYPE_READBACK, &[0]);
        let mut samples = samples;
        warp.run(|list, list7| {
            // SAFETY: an open list, objects of its device that outlive the run.
            unsafe {
                let store = |to: &ID3D12Resource, words: [u32; 3]| {
                    list.SetPipelineState(&write);
                    list.SetComputeRootSignature(&write_root);
                    list.SetComputeRoot32BitConstants(0, 3, words.as_ptr().cast(), 0);
                    list.SetComputeRootUnorderedAccessView(1, to.GetGPUVirtualAddress());
                    list.Dispatch(1, 1, 1);
                };
                let whole = |b: &ID3D12Resource, sync, access| record_buffers(list7, &[Buffer::whole(b, sync, access)]);
                let to_records = ([SYNC_ALL_SHADING, SYNC_EXECUTE_INDIRECT], [ACCESS_UNORDERED_ACCESS, ACCESS_INDIRECT_ARGUMENT]);
                store(&sum, [0; 3]);
                store(&counted, [count; 3]);
                whole(&counted, to_records.0, to_records.1);
                whole(&sum, [SYNC_ALL_SHADING; 2], [ACCESS_UNORDERED_ACCESS; 2]);
                let mut place = 0;
                let mut execute = |(buffer, at): (&ID3D12Resource, u64), most: u32, count: Option<(&ID3D12Resource, u64)>| {
                    list.SetPipelineState(&add);
                    list.SetComputeRootSignature(&add_root);
                    list.SetComputeRootUnorderedAccessView(0, sum.GetGPUVirtualAddress());
                    list.ExecuteIndirect(&signature, most, buffer, at, count.map(|c| c.0), count.map_or(0, |c| c.1));
                    whole(&sum, [SYNC_ALL_SHADING; 2], [ACCESS_UNORDERED_ACCESS; 2]);
                    place += 1;
                    if let Some(samples) = samples.as_deref_mut() {
                        let r = Records { buffer: 0, at, stride: 12, most, counted: count.is_some(), parts: false };
                        let source = Source { buffer, count, address: 0x9_0000_0000 + place * 0x1_0000, card: false };
                        samples.take(list, list7, kind, place, 1, &r, &source);
                    }
                };
                // The same record written, executed, and written again: the title's
                // own barriers order that, with a copy between or not.
                for groups in groups {
                    store(&written, groups);
                    whole(&written, to_records.0, to_records.1);
                    execute((&written, 0), 1, None);
                    whole(&written, [SYNC_EXECUTE_INDIRECT, SYNC_ALL_SHADING], [ACCESS_INDIRECT_ARGUMENT, ACCESS_UNORDERED_ACCESS]);
                }
                // The processor's records; so many as a buffer says.
                execute((&given, 0), 3, None);
                execute((&given, 12), 2, Some((&counted, 4)));
                whole(&sum, [SYNC_ALL_SHADING, SYNC_COPY], [ACCESS_UNORDERED_ACCESS, ACCESS_COPY_SOURCE]);
                list.CopyBufferRegion(&back, 0, &sum, 0, 4);
            }
        });
        words_of(&back, 1)[0]
    };
    assert_eq!(run(None, [[4, 1, 2], [0, 1, 1]], 1), 8 + 11);
    assert_eq!(run(None, [[4, 1, 2], [0, 1, 1]], 2), 8 + 11 + 5);
    let mut samples = Samples::default();
    let mut places = Places::default();
    let mut landed = |samples: &mut Samples| {
        let mut counts = Counts::new(false);
        samples.read(&mut places, &mut counts);
        assert!(samples.taken.is_empty());
        counts.by[kind]
    };
    FORCED.set(true);
    declared(0x9_0001_0000, 12);
    FORCED.set(false);
    let from = FRAME.load(Relaxed);
    assert_eq!(run(Some(&mut samples), [[4, 1, 2], [0, 1, 1]], 1), 8 + 11, "sampled");
    let n = landed(&mut samples);
    assert_eq!((n[READ], n[READ_ZERO], n[READ_COUNT_ZERO]), (4, 2, 0), "the second written one, and the one record the count lets run");
    assert_eq!((n[RECORDS], n[RECORDS_ZERO]), (1 + 1 + 3 + 1, 1 + 1 + 1));
    assert_eq!((n[WRITTEN + 1], n[WRITTEN_ZERO + 1], n[WRITTEN + 2]), (1, 0, 3));
    assert_eq!((n[THEN_ZERO], n[THEN_SOME]), (0, 0), "no frame before");
    // The next frame: the first becomes nought, the second stays so, the count
    // is nought now.
    FRAME.store(from + 1, Relaxed);
    assert_eq!(run(Some(&mut samples), [[4, 0, 2], [1, 1, 0]], 0), 11);
    let n = landed(&mut samples);
    assert_eq!((n[READ], n[READ_ZERO], n[READ_COUNT_ZERO]), (4, 3, 1));
    assert_eq!((n[THEN_ZERO], n[STAYED_ZERO], n[THEN_SOME], n[BECAME_ZERO]), (2, 2, 2, 1));
    assert_eq!((n[THEN_ZERO_AT], n[STAYED_ZERO_AT]), (2, 2));
    // A list holds so much and no more.
    let full = FULL.load(Relaxed);
    samples.used = ROOM - 16;
    samples.taken.push(Taken { kind, frame: 0, place: 0, named: 0, at: 0, stride: 12, records: 0, most: 1, count: None, address: 0, card: true });
    assert_eq!(run(Some(&mut samples), [[1, 1, 1], [1, 1, 1]], 0), 1 + 1 + 11, "and the picture is the same");
    assert_eq!((samples.taken.len(), FULL.load(Relaxed) - full), (2, 3));
    assert_eq!(landed(&mut samples)[READ], 1, "of the odd one nothing was copied: it says nothing");
    // A count above the call's most lets no more run than that: the call's one
    // record is all of it, and nought.
    let data = samples.back.as_ref().expect("made by now").1.cast_mut().cast::<[u32; 4]>();
    // SAFETY: the start of the buffer's mapped memory, which no list writes now.
    unsafe { data.write_unaligned([7, 0, 1, 1]) };
    samples.taken.push(Taken { kind, frame: 0, place: 0, named: 0, at: 4, stride: 12, records: 1, most: 1, count: Some(0), address: 0, card: true });
    let n = landed(&mut samples);
    assert_eq!((n[RECORDS], n[READ], n[READ_ZERO], n[READ_COUNT_ZERO]), (1, 1, 1, 0));
}

#[test]
fn sampled_records_are_those_the_card_ran_and_change_nothing_on_warp() {
    sampled_dispatches(&Warp::new());
}

#[test]
#[ignore = "the D3D12 debug layer (Graphics Tools), for the whole process; run by name"]
fn the_samples_copies_are_legal_by_the_debug_layer_on_warp() {
    let mut debug: Option<ID3D12Debug> = None;
    // SAFETY: before this process makes a device (run by name).
    unsafe {
        D3D12GetDebugInterface(&mut debug).expect("the D3D12 debug layer (install Graphics Tools)");
        let debug = debug.expect("the debug interface");
        debug.EnableDebugLayer();
        debug.cast::<ID3D12Debug1>().expect("validation on the card").SetEnableGPUBasedValidation(true);
    }
    let warp = Warp::new();
    let info: ID3D12InfoQueue = warp.device.cast().expect("the debug layer's messages");
    let errors = || {
        // SAFETY: plain queries, into room of the length asked.
        unsafe {
            let mut bad = 0;
            for i in 0..info.GetNumStoredMessages() {
                let mut len = 0usize;
                let _ = info.GetMessage(i, None, &mut len);
                let mut room = vec![0u64; len.div_ceil(8).max(1)];
                let message = room.as_mut_ptr().cast::<D3D12_MESSAGE>();
                if info.GetMessage(i, Some(message), &mut len).is_ok()
                    && [D3D12_MESSAGE_SEVERITY_ERROR, D3D12_MESSAGE_SEVERITY_CORRUPTION].contains(&(*message).Severity)
                {
                    let text = std::slice::from_raw_parts((*message).pDescription, (*message).DescriptionByteLength);
                    println!("{}", String::from_utf8_lossy(text));
                    bad += 1;
                }
            }
            bad
        }
    };
    sampled_dispatches(&warp);
    assert_eq!(errors(), 0);
    // What it is shown to see: a dispatch with no pipeline.
    warp.device.cast::<ID3D12Device>().map(|_| ()).expect("alive");
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: an open list; the missing pipeline is the point.
        warp.run(|list, _| unsafe { list.Dispatch(1, 1, 1) })
    }));
    assert!(errors() > 0, "the layer sees nothing");
}
