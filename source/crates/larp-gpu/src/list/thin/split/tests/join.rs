//! Lists joined in one host list (`LARP_SUBRENDER_JOIN`): which are, what a
//! list finds that goes on behind another, and what the title may do with them
//! before and after.

use super::*;
use crate::host::pix_test_support::{MockListPixOp, TELLS_MORE, mock_host_list};
use crate::list::thin;

/// While it lives lists are joined, and lists made at once have no host side.
struct Joins;
impl Joins {
    fn new() -> Self {
        JOINS.store(true, Relaxed);
        SEEN.set(Some(nothing));
        OPENED.set(Some(|_| {}));
        Joins
    }
}
impl Drop for Joins {
    fn drop(&mut self) {
        JOINS.store(false, Relaxed);
        SEEN.set(None);
        OPENED.set(None);
    }
}

/// `n` lists written down in one run of the task, each with a draw, closed.
fn written<const N: usize>() -> [Box<List>; N] {
    begin(0);
    let lists = std::array::from_fn(|_| {
        let list = plain_list();
        reset(&list);
        draw(at(&list));
        close(&list);
        list
    });
    end();
    lists
}

fn joined_by(f: impl FnOnce()) -> u64 {
    let before = said(N::Joined);
    f();
    said(N::Joined) - before
}

fn backs_free(back: This) -> bool {
    held(&BACKS).contains(&(back as usize))
}

#[test]
fn the_switch_takes_its_words() {
    for (text, asked) in [(None, Some(false)), (Some("0"), Some(false)), (Some(" 1 "), Some(true)), (Some("2"), None)] {
        assert_eq!(parse_join(text), asked, "{text:?}");
    }
}

/// Off (the default) nothing is joined, but counted.
#[test]
fn nothing_is_joined_with_the_switch_off() {
    let _alone = alone();
    let _joins = Joins::new();
    JOINS.store(false, Relaxed);
    let could = said(N::Joinable);
    let lists = written::<4>();
    let n = joined_by(|| assert_eq!(submitted(&lists.each_ref().map(|l| at(l))).len(), 4));
    assert_eq!((n, said(N::Joinable) - could), (0, 2));
}

/// Neighbours of one submission go in one host list; one boundary behind the
/// middle stays. Submitted again, whole or in part, they are what they were.
#[test]
fn neighbours_of_a_submission_go_in_one_host_list() {
    let _alone = alone();
    let _joins = Joins::new();
    let [a, b, c, d, e, f] = written::<6>();
    let all = [&a, &b, &c, &d, &e, &f].map(|l| at(l));
    let mut given = Vec::new();
    // (a b c | d e f)
    assert_eq!(joined_by(|| given = submitted(&all)), 4);
    assert_eq!(given.len(), 2);
    assert_ne!(given[0], given[1]);
    for (list, back) in [(&a, 0), (&b, 0), (&c, 0), (&d, 1), (&e, 1), (&f, 1)] {
        assert_eq!(submitted_as(at(list)), given[back]);
        assert_eq!(submitted(&[at(list)]), [given[back]], "again, alone");
    }
    assert_eq!(submitted(&all), given, "again");
    assert_eq!(submitted(&[at(&d), at(&a)]), [given[1], given[0]], "again, in another order");
    assert_eq!(submitted(&[at(&b), at(&a)]), [given[0]], "again, two of one host list the other way round");
    assert_eq!(submitted(&[at(&a), at(&d), at(&b), at(&e)]), given, "again, two host lists by turns");
    assert!(held(&LINE).is_empty());
}

/// The host list is another's only once the last list joined in it is reset
/// or gone, in whatever order that happens.
#[test]
fn a_shared_host_list_is_let_go_of_with_its_last_list() {
    let _alone = alone();
    let _joins = Joins::new();
    for first_gone in 0..3 {
        let mut lists: Vec<_> = written::<3>().into();
        // (Weights 1 1 1: the boundary kept is the second; so with a fourth.)
        let [d] = written::<1>();
        let mut named: Vec<This> = lists.iter().map(|l| at(l)).collect();
        named.push(at(&d));
        let given = submitted(&named);
        let back = given[0];
        assert_eq!(submitted_as(at(&lists[1])), back);
        lists.remove(2);
        let gone = lists.remove(first_gone % 2);
        drop(gone);
        assert!(!backs_free(back));
        WRITES.set(false);
        reset(&lists[0]);
        assert!(backs_free(back));
    }
}

/// What the title may do instead: then each list has its own host list.
#[test]
fn a_list_alone_late_in_another_order_twice_or_never_is_its_own() {
    let _alone = alone();
    let _joins = Joins::new();
    let own = |named: &[This], n: usize, what: &str| {
        let mut given = Vec::new();
        assert_eq!(joined_by(|| given = submitted(named)), 0, "{what}");
        assert_eq!(given.len(), n, "{what}");
    };
    let [a, b, c, d] = written::<4>();
    own(&[at(&d), at(&c), at(&b), at(&a)], 4, "backwards");
    let [a, b, c, d] = written::<4>();
    own(&[at(&a), at(&c)], 2, "one left out");
    own(&[at(&b)], 1, "the one left out, later");
    own(&[at(&d)], 1, "one by one");
    let [a, b, c, d] = written::<4>();
    let mut given = Vec::new();
    // (b is reset and never submitted.)
    WRITES.set(false);
    reset(&b);
    assert_eq!(joined_by(|| given = submitted(&[at(&a), at(&c), at(&d)])), 1, "a and c, neighbours now");
    assert_eq!(given.len(), 2);
    let [a, b, c, d] = written::<4>();
    own(&[at(&a), at(&b), at(&a), at(&c), at(&c), at(&d)], 6, "named twice");
    // A list recorded at once stands between.
    let [a, b, c, d] = written::<4>();
    let at_once = plain_list();
    own(&[at(&a), at(&at_once), at(&b)], 3, "another between");
    own(&[at(&c), at(&d)], 2, "the only boundary is the middle");
    // One the title opened between the two and has not submitted yet.
    let [a, b, c, d, e] = written::<5>();
    let n = joined_by(|| assert_eq!(submitted(&[at(&a), at(&c), at(&d), at(&e)]).len(), 3));
    assert_eq!(n, 1, "d e; b lies between a and c");
    own(&[at(&b)], 1, "the one between, later");
    // Two runs of the task.
    let ([a, b], [c, d]) = (written::<2>(), written::<2>());
    let n = joined_by(|| assert_eq!(submitted(&[at(&a), at(&b), at(&c), at(&d)]).len(), 2));
    assert_eq!(n, 2, "a b, c d");
    let ([a], [b], [c, d]) = (written::<1>(), written::<1>(), written::<2>());
    let n = joined_by(|| assert_eq!(submitted(&[at(&a), at(&b), at(&c), at(&d)]).len(), 3));
    assert_eq!(n, 1, "c d alone");
    assert!(held(&LINE).is_empty());
}

/// A list that has begun, or stands behind one at its end, is left as it is.
#[test]
fn what_has_begun_or_ended_is_not_joined() {
    let _alone = alone();
    let _joins = Joins::new();
    let lists = written::<6>();
    // The first is done, the second has its turn.
    let first = held(&READY).pop_front().unwrap();
    first.run_guarded();
    assert!(first.done());
    drop(first);
    let mut given = Vec::new();
    let named = lists.each_ref().map(|l| at(l));
    assert_eq!(joined_by(|| given = submitted(&named)), 3, "b c, d e f");
    assert_eq!(given.len(), 3);
    // Asked between the close of the list before and the next one's turn:
    // found out as the next begins.
    let [a, b] = written::<2>();
    let (ra, rb) = (a.thin.recording.clone().unwrap(), b.thin.recording.clone().unwrap());
    let late = said(N::JoinLate);
    assert!(ra.claim());
    ra.run_guarded();
    held(&rb.inner).waits = true;
    ask(&ra, &rb);
    held(&rb.inner).waits = false;
    assert_eq!(submitted(&[at(&a), at(&b)]).len(), 2);
    assert_eq!(said(N::JoinLate) - late, 1);
    assert!(!held(&rb.inner).joined);
}

/// A list that got its turn between the look and the asking (out of turn, by
/// a thread that waits for memory used anew) has begun, though it has no host
/// list yet: asked then, the one before would leave its host list open for a
/// list that never takes it, and an open list would be submitted.
#[test]
fn a_list_that_just_got_its_turn_is_not_asked() {
    let _alone = alone();
    let _joins = Joins::new();
    let [a, b] = written::<2>();
    let (ra, rb) = (a.thin.recording.clone().unwrap(), b.thin.recording.clone().unwrap());
    // Its turn, and the first step of its run; the asking; the rest of it.
    turn(&rb);
    rb.goes_on();
    ask(&ra, &rb);
    let asked = (held(&rb.inner).before.is_some(), held(&ra.inner).seam);
    // (So that nothing is left behind for the next test either way.)
    held(&rb.inner).before = None;
    held(&ra.inner).seam = Seam::Closes;
    assert_eq!(submitted(&[at(&a), at(&b)]).len(), 2);
    drop((a, b, ra, rb));
    assert!(held(&LINE).is_empty());
    assert_eq!(asked, (false, Seam::Closes));
}

/// Waits for memory values and writes behind the work, at the start, in the
/// midst and at the end of lists: on real host lists the queue is given the
/// same waits, copies and writes in the same order, joined or not.
#[test]
fn waits_and_writes_of_joined_lists_stand_where_they_stood() {
    let _alone = alone();
    if crate::host::host().is_none() {
        println!("no device: nothing looked at");
        return;
    }
    let memory = title_memory(16384);
    let lists: Vec<_> = (0..8).map(|_| plain_list()).collect();
    let run = |join: bool| {
        JOINS.store(join, Relaxed);
        begin(0);
        for (k, list) in lists.iter().enumerate() {
            reset(list);
            let this = at(list);
            let k = k as u64;
            let word = memory + 8192 + 16 * k;
            if k % 3 == 1 {
                thin::wait_value(this, word, 3, 1, u32::MAX, 0);
            }
            thin::stencil_ref(this, k as u32);
            by_copy(this, memory + 4096 + 128 * k, memory + 128 * k);
            if k % 4 == 2 {
                thin::wait_value64(this, word + 8, 3, 1, 0);
                by_copy(this, memory + 4160 + 128 * k, memory + 64 + 128 * k);
            }
            if k % 4 == 3 {
                // (Into a word a list before waits for: it ends the host list.)
                thin::write32(this, memory + 8192 + 16 * (k - 2), k as u32, 0, 0);
            }
            if k % 5 == 0 {
                thin::wait_value(this, word + 4, 3, 1, u32::MAX, 0);
            }
            close(list);
        }
        end();
        let given = submitted(&lists.iter().map(|l| at(l)).collect::<Vec<_>>());
        JOINS.store(false, Relaxed);
        let mut told = Vec::new();
        for (waits, taken, order) in crate::list::detach_parts(&given) {
            told.extend(waits.iter().map(|w| format!("wait {:?}", w.place())));
            for i in order {
                told.extend(taken[i].host().steps_told());
                if taken[i].host().ends_at_write() {
                    told.push("a write ends it".to_owned());
                }
            }
        }
        (given.len(), told)
    };
    let (own, one) = (run(false), run(true));
    assert_eq!((own.0, one.0), (8, 2));
    println!("{:#?}", own.1);
    assert_eq!(own.1.iter().filter(|t| t.starts_with("wait")).count(), 7);
    assert_eq!(own.1.iter().filter(|t| t.ends_with("ends it")).count(), 2);
    assert_eq!(own.1, one.1);
}

/// Left open for a list that then is let go of: closed, and given back once.
#[test]
fn a_host_list_left_open_for_nobody_is_closed() {
    let _alone = alone();
    let _joins = Joins::new();
    let [a, b] = written::<2>();
    let (ra, rb) = (a.thin.recording.clone().unwrap(), b.thin.recording.clone().unwrap());
    ask(&ra, &rb);
    assert!(ra.claim());
    ra.run_guarded();
    assert_eq!(held(&ra.inner).seam, Seam::Left);
    let (host, log) = mock_host_list();
    let back = ra.back();
    // SAFETY: the list of ours this test has alone.
    unsafe { (*back.cast_mut().cast::<List>()).host = Some(host) };
    {
        // (Never begun: as after a panic.)
        let mut ready = held(&READY);
        ready.retain(|r| !Arc::ptr_eq(r, &rb));
    }
    drop((a, ra));
    assert!(!backs_free(back));
    drop(b);
    drop(rb);
    assert!(backs_free(back));
    assert!(log.ops.lock().unwrap().iter().any(|op| *op == MockListPixOp::Close));
    // SAFETY: as above.
    unsafe { (*back.cast_mut().cast::<List>()).host = None };
    assert!(held(&LINE).is_empty());
}

/// Real threads: runs of 19 lists written, translated by a helper and by the
/// submitting thread, submitted whole or with one left out. No call is lost,
/// doubled or out of order, and no host list has lists of two submissions.
#[test]
fn runs_of_lists_joined_by_real_threads_keep_every_call_in_order() {
    const RUNS: u32 = 3000;
    struct Sent(Vec<Box<List>>);
    // SAFETY: handed from the recording thread to the submitting one, as in the title.
    unsafe impl Send for Sent {}
    let _alone = alone();
    let _joins = Joins::new();
    let _on = On::new();
    held(&RAN).clear();
    STREAM.set(Some(into_ran));
    let differ = said(N::Differ);
    let (joined, late, could) = (said(N::Joined), said(N::JoinLate), said(N::Joinable));
    let helpers = Helpers::new(1, into_ran);
    let (to_queue, queue) = mpsc::sync_channel::<(u32, Sent)>(2);
    let (to_title, back) = mpsc::channel::<Sent>();
    for _ in 0..2 {
        to_title.send(Sent((0..19).map(|_| plain_list()).collect())).unwrap();
    }
    let title = std::thread::spawn(move || {
        OPENED.set(Some(|_| {}));
        for run in 0..RUNS {
            let Sent(lists) = back.recv().unwrap();
            begin(0);
            for (k, list) in lists.iter().enumerate() {
                reset(list);
                for _ in 0..(if (run + k as u32) % 5 == 0 { 300 } else { 8 }) {
                    topology(list, run * 32 + k as u32);
                }
                draw_by_table(list);
                close(list);
            }
            end();
            to_queue.send((run, Sent(lists))).unwrap();
        }
    });
    let mut left_out = Vec::new();
    for (run, Sent(lists)) in queue {
        let mut named: Vec<This> = lists.iter().map(|l| at(l)).collect();
        if run % 4 == 1 {
            let k = run as usize % 19;
            named.remove(k);
            left_out.push(run * 32 + k as u32);
        }
        let given = submitted(&named);
        let mut once = given.clone();
        once.sort();
        once.dedup();
        assert_eq!(once.len(), given.len(), "run {run}: a host list twice");
        for &list in &named {
            assert!(front(list).recording.as_ref().unwrap().done(), "run {run}");
            assert!(given.contains(&submitted_as(list)), "run {run}");
        }
        let _ = to_title.send(Sent(lists));
    }
    title.join().unwrap();
    drop(helpers);
    STREAM.set(None);
    let names = std::mem::take(&mut *held(&RAN));
    assert!(names.is_sorted(), "out of order");
    for run in 0..RUNS {
        for k in 0..19 {
            let name = run * 32 + k;
            if left_out.contains(&name) {
                continue;
            }
            let n = names.partition_point(|&x| x <= name) - names.partition_point(|&x| x < name);
            assert_eq!(n, if (run + k) % 5 == 0 { 300 } else { 8 }, "list {k} of run {run}");
        }
    }
    let (joined, late, could) = (said(N::Joined) - joined, said(N::JoinLate) - late, said(N::Joinable) - could);
    println!("{RUNS} runs: {could} could be joined, {joined} were, {late} found the one before closed");
    assert!(joined > 0);
    // (One may have begun between the look and the asking.)
    assert!(joined + late <= could);
    assert_eq!(said(N::Differ), differ);
    assert!(held(&LINE).is_empty());
}

fn next(seed: &mut u64) -> u64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    *seed
}

/// One call of the title's that sets something, by chance.
fn set_something(l: This, r: &mut u64, pipelines: &[This; 2], heaps: &[This; 2], memory: u64) {
    let v = next(r);
    let few = (v >> 8) as u32 % 3;
    let compute = v >> 16 & 1 != 0;
    match v % 19 {
        0 => thin::set_pipeline(l, pipelines[few as usize % 2]),
        1 => thin::topology(l, 1 + few),
        2 => {
            let views = [D3D12_VIEWPORT { Width: 10.0 + few as f32, Height: 20.0, MaxDepth: 1.0, ..Default::default() }; 2];
            thin::viewports(l, 1 + (v >> 20) as u32 % 2, views.as_ptr());
        }
        3 => {
            let rects = [RECT { left: few as i32, top: 1, right: 100, bottom: 200 }; 3];
            thin::scissors(l, 1 + (v >> 20) as u32 % 3, rects.as_ptr());
        }
        4 => thin::blend_factor(l, &[0.5, few as f32, 0.25, 1.0]),
        5 => thin::stencil_ref(l, few),
        6 => thin::depth_bounds(l, 0.0, 0.25 * few as f32),
        7 => thin::quad_mask(l, u64::from(few)),
        8 => thin::heaps(l, 1, [heaps[few as usize % 2]].as_ptr()),
        9 | 10 => {
            static LAYOUT: [u64; 8] = [0; 8];
            let table = memory + 64 * u64::from(few);
            if v >> 21 & 1 != 0 {
                crate::tablefill::filled(table, LAYOUT.as_ptr() as u64);
            }
            if compute { thin::compute_table(l, few, table) } else { thin::graphics_table(l, few, table) }
        }
        11 => {
            if compute { thin::compute_constant(l, 4, few, few) } else { thin::graphics_constant(l, 4, few, few) }
        }
        12 => {
            let values = [few, 2, 3, 4];
            if compute { thin::compute_constants(l, 5, 4, values.as_ptr(), few) } else { thin::graphics_constants(l, 5, 4, values.as_ptr(), few) }
        }
        13 => {
            if compute { thin::compute_view(l, 6, memory + v % 7 * 256) } else { thin::graphics_view(l, 6, memory + v % 7 * 256) }
        }
        14 => {
            let index = [memory + v % 5, 0x39_0000_0100u64];
            thin::index_buffer(l, index.as_ptr().cast());
        }
        15 => {
            let vertex = [[memory + v % 5, 0x10_0000_0200u64], [memory + 512, 0x20_0000_0300]];
            thin::vertex_buffers(l, few, 2, vertex.as_ptr().cast());
        }
        16 | 17 => {
            let mut slots = [[0u64; 16]; 2];
            for s in &mut slots {
                s[0] = u64::from(u32::from_le_bytes(*b"vRTV"));
            }
            let handles = [slots[0].as_ptr() as u64, slots[1].as_ptr() as u64];
            thin::targets(l, few, handles.as_ptr(), 0, std::ptr::null());
        }
        _ => {
            let _ = by_copy(l, memory + 1024, memory + 2048 + v % 9);
        }
    }
}

fn by_copy(l: This, dst: u64, src: u64) {
    by!(table(false), 60, (This, u64, u64, u64, u32), l, dst, src, 64, 0);
}

/// What stands on the host list after `ops`, of what the state calls set, a
/// new list's defaults where nothing is.
fn stands(ops: &[MockListPixOp]) -> Vec<String> {
    let mut now = [
        ("topology", "0"),
        ("viewports", "none"),
        ("scissors", "none"),
        ("blend factor", "None"),
        ("stencil reference", "0"),
        ("targets", "0 false"),
        ("depth bounds", "0 1"),
    ]
    .map(|(what, value)| (what, value.to_owned()));
    let nothing = [format!("{:?}", [D3D12_VIEWPORT::default()]), format!("{:?}", [RECT::default()]), "[]".to_owned()];
    for op in ops {
        let MockListPixOp::State(text) = op else { continue };
        let (what, value) = now.iter_mut().find(|(what, _)| text.starts_with(what)).unwrap_or_else(|| panic!("{text}"));
        let said = text[what.len()..].trim();
        *value = if nothing.iter().any(|n| n == said) { "none".to_owned() } else { said.to_owned() };
        if *what == "blend factor" && said == "Some([1.0, 1.0, 1.0, 1.0])" {
            *value = "None".to_owned();
        }
    }
    now.map(|(what, value)| format!("{what} {value}")).to_vec()
}

/// Lists of calls by chance, each in a host list of its own and all in one:
/// after every single call the title's state is the same, so is all that stands
/// on the host list, and the copies are the same in the same order. So a draw
/// anywhere finds the same, and nothing of a list before it.
#[test]
fn random_lists_find_the_same_state_in_one_host_list_and_in_their_own() {
    let _alone = alone();
    let (pipelines, heaps) = ([probe(), probe()], [probe(), probe()]);
    let memory = Box::leak(vec![7u8; 8192].into_boxed_slice()).as_ptr() as u64;
    TELLS_MORE.set(true);
    let (mut looks, mut seams_with_state) = (0u64, 0u64);
    for seed in 1..=400u64 {
        let mut r = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        // The streams, an op each.
        let mut fronts = Vec::new();
        let lists: Vec<Vec<Vec<u64>>> = (0..2 + next(&mut r) % 5)
            .map(|_| {
                let mut front = plain_list();
                front.thin.begin(0, if next(&mut r) % 2 == 0 { std::ptr::null() } else { pipelines[0].this() });
                for _ in 0..next(&mut r) % 40 {
                    set_something(at(&front), &mut r, &pipelines.map(|p| p.this()), &heaps.map(|p| p.this()), memory);
                }
                let mut words = Vec::new();
                {
                    // (Handed over so far, and the rest; nobody translates it.)
                    let recording = front.thin.recording.as_ref().unwrap();
                    recording.claim();
                    for chunk in &mut held(&recording.inner).chunks {
                        words.extend_from_slice(&chunk.words);
                        chunk.made = true;
                    }
                }
                words.extend(front.thin.unsaid().0);
                fronts.push(front);
                let mut ops = Vec::new();
                let mut i = 0;
                while i < words.len() {
                    let n = 1 + (words[i] >> 16) as usize;
                    ops.push(words[i..i + n].to_vec());
                    i += n;
                }
                ops
            })
            .collect();
        let none = AtomicBool::new(false);
        let run = |joined: bool| {
            let mut seen: Vec<(String, Vec<String>)> = Vec::new();
            let mut steps = Vec::new();
            let mut had: Option<(Box<List>, crate::host::pix_test_support::MockListLog)> = None;
            let mut with = 0;
            for list in &lists {
                assert_eq!(list[0][0] & 0xffff, RESET);
                let pipeline = list[0][1] as This;
                if joined && let Some((back, log)) = &had {
                    with += u64::from(stands(&log.ops.lock().unwrap()) != stands(&[]));
                    crate::list::seam(at(back), pipeline);
                } else {
                    if let Some((back, log)) = had.take() {
                        log.assert_no_failures();
                        steps.extend(back.host.as_ref().unwrap().steps_told());
                    }
                    let (host, log) = mock_host_list();
                    let mut back = plain_list();
                    back.host = Some(host);
                    back.state.lock().unwrap().reset(pipeline);
                    had = Some((back, log));
                }
                let (back, log) = had.as_ref().unwrap();
                let mut look = || {
                    seen.push((back.state.lock().unwrap().told(), stands(&log.ops.lock().unwrap())));
                };
                look();
                for op in &list[1..] {
                    translate(at(back), op, &[], &none, None);
                    look();
                }
            }
            let (back, log) = had.unwrap();
            log.assert_no_failures();
            steps.extend(back.host.as_ref().unwrap().steps_told());
            (seen, steps, with)
        };
        let (own, one) = (run(false), run(true));
        assert_eq!(own.0.len(), one.0.len());
        for (n, (a, b)) in own.0.iter().zip(&one.0).enumerate() {
            assert_eq!(a, b, "seed {seed}, look {n}");
        }
        assert_eq!(own.1, one.1, "seed {seed}: the copies");
        looks += own.0.len() as u64;
        seams_with_state += one.2;
    }
    TELLS_MORE.set(false);
    println!("{looks} looks, {seams_with_state} seams behind a list that left something set");
    assert!(seams_with_state > 300);
}

/// Open PIX events of a list end at its seam, and what the host list has from
/// draws (what it was sent) is not forgotten.
#[test]
fn a_seam_ends_events_and_counts_the_work_before_as_unordered() {
    let (host, log) = mock_host_list();
    let mut back = plain_list();
    back.host = Some(host);
    let host = back.host.as_ref().unwrap();
    for name in ["Lighting", "Sun"] {
        host.pix_begin_event(name);
        back.open_events.lock().unwrap().names.push(name.to_owned());
    }
    back.open_events.lock().unwrap().overflow = 3;
    host.note_global_wait();
    assert!(!host.title_work_unordered());
    crate::list::seam(at(&back), std::ptr::null());
    assert!(host.title_work_unordered());
    assert_eq!(host.pix_depth(), 0);
    assert!(back.open_events.lock().unwrap().names.is_empty());
    assert_eq!(back.open_events.lock().unwrap().overflow, 0);
    assert_eq!(log.ops.lock().unwrap().iter().filter(|op| **op == MockListPixOp::EndEvent).count(), 2);
    log.assert_no_failures();
}

/// The lists of one run on real host lists: how many there are, that each
/// closes, and the copies they hold, in order.
fn on_the_device(join: bool, lists: &[Box<List>], memory: u64) -> (usize, Vec<String>) {
    JOINS.store(join, Relaxed);
    begin(0);
    for (k, list) in lists.iter().enumerate() {
        reset(list);
        let this = at(list);
        thin::topology(this, 4);
        thin::viewports(this, 1, &D3D12_VIEWPORT { Width: 64.0, Height: 64.0, MaxDepth: 1.0, ..Default::default() });
        thin::scissors(this, 1, &RECT { left: 0, top: 0, right: 64, bottom: 64 });
        thin::stencil_ref(this, k as u32);
        thin::blend_factor(this, &[0.5; 4]);
        thin::depth_bounds(this, 0.25, 0.5);
        by_copy(this, memory + 4096 + 64 * k as u64, memory + 64 * k as u64);
        close(list);
    }
    end();
    let given = submitted(&lists.iter().map(|l| at(l)).collect::<Vec<_>>());
    JOINS.store(false, Relaxed);
    let (taken, order) = crate::list::detach(&given);
    assert_eq!(order, (0..taken.len()).collect::<Vec<_>>());
    let steps = taken.iter().flat_map(|t| t.host().steps_told()).collect();
    // SAFETY: closed lists that hold state calls alone; the queue is idle before they go.
    unsafe {
        use windows::Win32::Graphics::Direct3D12::*;
        use windows::core::Interface;
        let mut device: Option<ID3D12Device> = None;
        taken[0].host().list.GetDevice(&mut device).unwrap();
        let device = device.unwrap();
        let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default()).unwrap();
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        let run: Vec<Option<ID3D12CommandList>> = taken.iter().map(|t| Some(t.host().list.cast().unwrap())).collect();
        queue.ExecuteCommandLists(&run);
        queue.Signal(&fence, 1).unwrap();
        fence.SetEventOnCompletion(1, windows::Win32::Foundation::HANDLE::default()).unwrap();
        assert_eq!(fence.GetCompletedValue(), 1);
        device.GetDeviceRemovedReason().unwrap();
    }
    (taken.len(), steps)
}

#[test]
fn a_run_on_real_host_lists_closes_runs_and_holds_the_same_copies() {
    let _alone = alone();
    if crate::host::host().is_none() {
        println!("no device: nothing looked at");
        return;
    }
    let memory = title_memory(8192);
    let lists: Vec<_> = (0..19).map(|_| plain_list()).collect();
    let (own, one) = (on_the_device(false, &lists, memory), on_the_device(true, &lists, memory));
    assert_eq!((own.0, one.0), (19, 2));
    assert!(own.1.len() >= 19, "{:?}", own.1);
    assert_eq!(own.1, one.1);
}

/// What a boundary between two of 19 lists costs on real host lists, and what
/// the host list needs anew behind one before its first draw.
#[test]
#[ignore = "benchmark"]
fn benchmark_nineteen_lists_in_their_own_host_lists_against_joined() {
    use windows::Win32::Graphics::Direct3D12::*;
    let _alone = alone();
    CHECKED.store(false, Relaxed);
    let host = crate::host::host().expect("a device");
    let (pipelines, heap) = ([probe(), probe()], probe());
    let memory = title_memory(8192);
    let lists: Vec<_> = (0..19).map(|_| plain_list()).collect();
    let named: Vec<This> = lists.iter().map(|l| at(l)).collect();
    let mut took = [Vec::new(), Vec::new()];
    for round in 0..400 {
        for way in [round % 2, 1 - round % 2] {
            JOINS.store(way == 1, Relaxed);
            begin(0);
            for list in &lists {
                reset(list);
                script(at(list), &table(false), false, &pipelines.map(|p| p.this()), heap.this(), memory);
                close(list);
            }
            end();
            let from = Instant::now();
            let given = submitted(&named);
            let ns = from.elapsed().as_nanos() as f64;
            assert_eq!(given.len(), if way == 1 { 2 } else { 19 });
            let (taken, _) = crate::list::detach(&given);
            let ran: Vec<usize> = (0..taken.len()).collect();
            crate::list::recycle(taken, &ran);
            took[way].push(ns);
            crate::frame::next_for_test();
            crate::queue::presented_for_test();
        }
    }
    JOINS.store(false, Relaxed);
    let middle = |v: &mut Vec<f64>| {
        v.sort_by(f64::total_cmp);
        (v[v.len() / 4], v[v.len() / 2])
    };
    let ((own_low, own), (one_low, one)) = (middle(&mut took[0]), middle(&mut took[1]));
    println!(
        "19 lists of 276 calls: own host lists {:.1} us (lower quarter {:.1}), joined to two {:.1} us ({:.1}): {:.2} us for each of \
         17 boundaries ({:.2})",
        own / 1e3,
        own_low / 1e3,
        one / 1e3,
        one_low / 1e3,
        (own - one) / 17e3,
        (own_low - one_low) / 17e3
    );
    // Heaps, both root signatures and a pipeline: set on a list just opened,
    // against a seam, which needs none of them.
    let list = host.new_list().expect("a list");
    // SAFETY: plain creation, and calls on an open list.
    unsafe {
        let mut device: Option<ID3D12Device> = None;
        list.list.GetDevice(&mut device).unwrap();
        let device = device.unwrap();
        let heap = |kind, count| -> ID3D12DescriptorHeap {
            device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: kind,
                    NumDescriptors: count,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .unwrap()
        };
        let heaps = [
            Some(heap(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, 100_000)),
            Some(heap(D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER, 256)),
        ];
        let mut blob = None;
        D3D12SerializeRootSignature(&D3D12_ROOT_SIGNATURE_DESC::default(), D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None).unwrap();
        let blob = blob.unwrap();
        let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
        let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes).unwrap();
        let (mut sets, mut turns) = (Vec::new(), Vec::new());
        for n in 0..19 * 400 {
            if n % 19 == 0 {
                crate::queue::presented_for_test();
            }
            let from = Instant::now();
            list.close();
            list.reset();
            turns.push(from.elapsed().as_nanos() as f64);
            let from = Instant::now();
            list.list.SetDescriptorHeaps(&heaps);
            list.list.SetGraphicsRootSignature(&root);
            list.list.SetComputeRootSignature(&root);
            sets.push(from.elapsed().as_nanos() as f64);
        }
        list.close();
        let (low, mid) = middle(&mut sets);
        let (turn_low, turn) = middle(&mut turns);
        println!("a host list closed and opened alone: {:.2} us (lower quarter {:.2})", turn / 1e3, turn_low / 1e3);
        println!("heaps and both root signatures on a list just opened: {:.2} us (lower quarter {:.2})", mid / 1e3, low / 1e3);
    }
    CHECKED.store(true, Relaxed);
}
