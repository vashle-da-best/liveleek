//! Tests of `crate::pathlite`: the switches, what each grade leaves out, the
//! decision for a picture, and the flat light itself on known pictures with
//! the title's kind of tables (WARP: no card is used).

use super::*;
use std::collections::BTreeSet;
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter, IDXGIFactory4};

// ----------------------------------------------------------------------------
// The switches and the grades

fn asked(mode: &str, leave: &str, diffuse: &str) -> Option<(Grade, bool)> {
    let [mode, leave, diffuse] = [mode, leave, diffuse].map(|v| (v != "unset").then(|| OsStr::new(v)));
    parse(mode, leave, diffuse).map(|s| (s.grade, s.flat))
}

#[test]
fn the_mode_is_on_for_its_own_word_only() {
    for off in ["unset", "", "off", "0", "1", "on", "light", "full"] {
        assert_eq!(asked(off, "all", "flat"), None, "{off:?}");
    }
    assert_eq!(asked("lite", "unset", "unset"), Some((Grade::All, true)));
    assert_eq!(asked(" LITE ", "", ""), Some((Grade::All, true)));
}

#[test]
fn the_grades_and_the_light_by_their_words() {
    for (word, grade) in
        [("0", Grade::Nothing), ("gather", Grade::Gather), ("Filters", Grade::Filters), ("asks", Grade::Asks), ("all", Grade::All)]
    {
        assert_eq!(asked("lite", word, "flat"), Some((grade, true)));
        assert_eq!(asked("lite", word, "0"), Some((grade, false)));
        assert!(Grade::WORDS[grade as usize].eq_ignore_ascii_case(word));
    }
    // A slip of the pen leaves nothing out, and writes nothing.
    assert_eq!(asked("lite", "gathers", "flat"), Some((Grade::Nothing, true)));
    assert_eq!(asked("lite", "all", "1"), Some((Grade::All, false)));
}

#[test]
fn each_grade_names_these_programs() {
    let of = |grade: Grade| -> BTreeSet<&str> {
        PROGRAMS.iter().enumerate().filter(|(i, _)| grade.named() >> i & 1 != 0).map(|(_, p)| p.0).collect()
    };
    let gather = ["2dc364df5d3278b8", "940c2635dc1312f4"];
    let filters = ["6bb493a39685ddcc", "8cb27ccf2d50c606", "51b2cf55e244b3f5", "17e736204a05a105"];
    let hits = ["ffdb43445541c981", "b48d48f8304e5bd3"];
    // These make the world cache its requests: only the last grade starves it.
    let asks = [
        "af702fa3ced4e6be", "b538852f58c99307", "39f0e9aeb156a61c", "cb6adcc6da2613ff", "66d8f8f6a74feddb", "f22a76fcb967ee59",
    ];
    let mut wanted = BTreeSet::new();
    assert_eq!(of(Grade::Nothing), wanted);
    for (grade, more) in
        [(Grade::Gather, &gather[..]), (Grade::Filters, &filters[..]), (Grade::Asks, &hits[..]), (Grade::All, &asks[..])]
    {
        wanted.extend(more);
        assert_eq!(of(grade), wanted, "{grade:?}");
    }
    assert_eq!(wanted.len(), PROGRAMS.len());
    assert_eq!(Grade::Gather.named(), GATHERS);
}

#[test]
fn the_titles_clears_and_kept_passes_are_no_step() {
    for (i, p) in PROGRAMS.iter().enumerate() {
        assert_eq!(step(p.0, false), Some(Step::Named(i)));
    }
    assert_eq!(step(PLACE, true), Some(Step::Place));
    assert_eq!(step("2fc5d11ece80c884", true), Some(Step::Sibling));
    // The clears of the counts, the makers of the arguments, the bent cones
    // and the widening between the gathers and the hand-over.
    for kept in [
        "570f1473f4641b30", "df93b9fe80e2b9c2", "76fdb58dbf701cbe", "cc6c9f45e334afb7", "2809db6c31de483d", "8dd8d739047fe557",
        "117143a278e9a631", "3811b0734e389cd6", "",
    ] {
        assert_eq!(step(kept, false), None, "{kept}");
    }
}

// ----------------------------------------------------------------------------
// The decision

const G0: usize = 12;
const G1: usize = 13;

fn decider(grade: Grade, flat: bool) -> Decider {
    Decider::new(Settings { grade, flat })
}

/// What was sent of a picture, a bit a program, and what became of the hand-over.
fn picture_but(d: &mut Decider, frame: u64, skip: u32, able: Result<(), Why>) -> (u32, Take) {
    let mut sent = 0;
    for i in 0..PROGRAMS.len() {
        if skip >> i & 1 == 0 {
            // The trace, the filters and the gathers lie in three lists.
            let list = frame * 10 + [0, 1, 1, 2][(i >= 6) as usize + (i >= 8) as usize + (i >= 12) as usize];
            match d.named(list, i) {
                Take::Send => sent |= 1 << i,
                Take::Leave => {}
                other => panic!("{other:?}"),
            }
        }
    }
    (sent, d.place(frame * 10 + 2, frame, able))
}

fn picture(d: &mut Decider, frame: u64) -> (u32, Take) {
    picture_but(d, frame, 0, Ok(()))
}

const WHOLE: u32 = (1 << PROGRAMS.len()) - 1;

/// Whether a picture is one or the other, never half of each.
fn sound(grade: Grade, (sent, place): (u32, Take)) {
    match place {
        Take::Send => assert_eq!(sent, WHOLE, "the title's end of a chain that was not sent whole"),
        Take::Ours | Take::Leave => assert_eq!(sent & grade.named() & GATHERS, 0),
        Take::Behind => assert_eq!(sent, WHOLE),
    }
}

#[test]
fn ours_takes_over_after_three_good_pictures_and_stays() {
    for grade in [Grade::Gather, Grade::Filters, Grade::Asks, Grade::All] {
        let mut d = decider(grade, true);
        for frame in 1..=3 {
            assert_eq!(picture(&mut d, frame), (WHOLE, Take::Send), "{grade:?}");
        }
        for frame in 4..50 {
            assert_eq!(picture(&mut d, frame), (WHOLE & !grade.named(), Take::Ours), "{grade:?}");
        }
        assert_eq!((d.tally.title, d.tally.ours, d.tally.none, d.tally.most), (3, 46, 0, 1));
        assert_eq!(d.tally.why, [0; WHYS.len()]);
    }
}

#[test]
fn nothing_left_out_puts_ours_behind_and_no_light_leaves_the_title_alone() {
    let mut d = decider(Grade::Nothing, true);
    let all: Vec<_> = (1..6).map(|f| picture(&mut d, f)).collect();
    assert!(all.iter().all(|p| p.0 == WHOLE));
    assert_eq!(all.iter().map(|p| p.1).collect::<Vec<_>>(), [Take::Send, Take::Send, Take::Send, Take::Behind, Take::Behind]);
    // Without a view the title's is still sent.
    assert_eq!(picture_but(&mut d, 6, 0, Err(Why::View)), (WHOLE, Take::Send));
    for grade in [Grade::Nothing, Grade::All] {
        let mut d = decider(grade, false);
        assert!((1..100).all(|f| picture(&mut d, f) == (WHOLE, Take::Send)));
        assert_eq!(d.tally.title, 99);
    }
}

#[test]
fn a_program_that_never_comes_keeps_the_title_and_is_named() {
    let mut d = decider(Grade::Filters, true);
    for frame in 1..40 {
        assert_eq!(picture_but(&mut d, frame, 1 << 10, Ok(())).1, Take::Send);
    }
    assert_eq!(d.tally.why[Why::Missing as usize], 39);
    assert!(d.line(39).contains("did not come: ResponsivenessSpatialFilter 51b2cf55e244b3f5"));
    // One the grade does not name is none of its business.
    let mut d = decider(Grade::Gather, true);
    let all: Vec<_> = (1..5).map(|f| picture_but(&mut d, f, 1 << 10, Ok(())).1).collect();
    assert_eq!(all, [Take::Send, Take::Send, Take::Send, Take::Ours]);
}

#[test]
fn whatever_goes_wrong_no_picture_is_half_a_chain() {
    let faults: [(u32, Result<(), Why>); 5] =
        [(1 << 9, Ok(())), (1 << G1, Ok(())), (0, Err(Why::View)), (0, Err(Why::Sibling)), (0, Err(Why::Indirect))];
    for grade in [Grade::Gather, Grade::Filters, Grade::Asks, Grade::All] {
        for (skip, able) in faults {
            let mut d = decider(grade, true);
            (1..10).for_each(|f| sound(grade, picture(&mut d, f)));
            assert_eq!(d.phase, Phase::Ours);
            // (The fault stays for two pictures: a program seen the picture
            // before still counts, as lists of two may lie side by side.)
            // Where only the gathers were left out, they are sent again from
            // the next picture on, whatever is still wrong with it.
            let at_once = grade == Grade::Gather;
            let mut places = Vec::new();
            for f in 10..12 {
                let p = picture_but(&mut d, f, skip, able);
                if skip == 0 {
                    sound(grade, p);
                }
                assert!(p.1 != Take::Send || (at_once && f == 11), "{grade:?} {f}");
                places.push(p.1);
            }
            if able.is_err() {
                // The title's end without its gathers' light is not sent either.
                assert_eq!(places, [Take::Leave, if at_once { Take::Send } else { Take::Leave }]);
                assert_eq!(d.tally.none, if at_once { 1 } else { 2 });
            }
            let named = grade.named() & skip != 0 || skip & GATHERS != 0 || able.is_err();
            assert_eq!(d.phase != Phase::Ours, named, "{grade:?} {skip:#x} {able:?}");
            // Then whole pictures only, the title's for longer than at first.
            let after: Vec<_> = (12..40).map(|f| picture(&mut d, f)).collect();
            after.iter().for_each(|&p| sound(grade, p));
            let title = after.iter().filter(|p| p.1 == Take::Send).count();
            assert_eq!(title, if named { 6 } else { 0 }, "{grade:?} {skip:#x} {able:?}");
            assert_eq!(after[27].1, Take::Ours);
        }
    }
}

#[test]
fn the_first_passes_run_before_the_end_of_the_chain_is_sent_again() {
    let mut d = decider(Grade::All, true);
    (1..5).for_each(|f| {
        picture(&mut d, f);
    });
    assert_eq!(picture_but(&mut d, 5, 0, Err(Why::View)).1, Take::Leave);
    for f in 6..9 {
        assert_eq!(picture(&mut d, f), (WHOLE & !GATHERS, Take::Ours), "{f}");
    }
    assert_eq!(picture(&mut d, 9), (WHOLE, Take::Send));
}

#[test]
fn the_hand_over_before_its_gathers_or_in_another_list_is_out_of_order() {
    // Before them.
    let mut d = decider(Grade::Gather, true);
    for f in 0..20 {
        assert_eq!(d.place(f, f, Ok(())), Take::Send);
        assert_eq!((d.named(f, G0), d.named(f, G1)), (Take::Send, Take::Send));
    }
    assert_eq!(d.tally.why[Why::Order as usize] + d.tally.why[Why::Missing as usize], 20);
    // In another list.
    let mut d = decider(Grade::Gather, true);
    for f in 0..20 {
        assert_eq!((d.named(2 * f, G0), d.named(2 * f, G1)), (Take::Send, Take::Send));
        assert_eq!(d.place(2 * f + 1, f, Ok(())), Take::Send);
    }
    assert_eq!((d.tally.why[Why::Order as usize], d.open.len()), (20, 8));
    // While ours stands in: the light is still ours, once, and then it ends.
    let mut d = decider(Grade::Gather, true);
    (1..5).for_each(|f| {
        picture(&mut d, f);
    });
    assert_eq!((d.named(100, G0), d.named(100, G1)), (Take::Leave, Take::Leave));
    assert_eq!(d.place(101, 5, Ok(())), Take::Ours);
    assert_eq!(d.phase, Phase::Title(0));
}

#[test]
fn lists_of_two_pictures_side_by_side_are_no_fault() {
    let mut d = decider(Grade::All, true);
    // The next picture's trace and filters come before this one's gathers.
    let front = |d: &mut Decider, f: u64| (0..12).filter(|&i| d.named(f * 10, i) == Take::Leave).count();
    front(&mut d, 1);
    let mut ours = 0;
    for f in 1..30u64 {
        let ahead = front(&mut d, f + 1);
        let gathers = (d.named(f * 10 + 2, G0), d.named(f * 10 + 2, G1));
        match d.place(f * 10 + 2, f, Ok(())) {
            Take::Ours => {
                assert_eq!((ahead, gathers), (12, (Take::Leave, Take::Leave)));
                ours += 1;
            }
            Take::Send => assert_eq!((ahead, gathers), (0, (Take::Send, Take::Send))),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!((ours, d.tally.why), (26, [0; WHYS.len()]));
}

#[test]
fn a_second_view_in_a_picture_is_counted_and_ours_too() {
    let mut d = decider(Grade::Filters, true);
    for f in 1..10 {
        picture(&mut d, f);
        // It comes with its own gathers and none of the rest.
        let left = d.named(f * 10 + 5, G0);
        assert_eq!(d.named(f * 10 + 5, G1), left);
        let place = d.place(f * 10 + 5, f, Ok(()));
        assert_eq!(place == Take::Ours, left == Take::Leave);
    }
    assert_eq!((d.tally.most, d.phase), (2, Phase::Ours));
    assert!(d.line(9).contains("18 times in 9 frames (2.00 a frame, at most 2 under one frame number)"));
}

#[test]
fn gathers_without_a_hand_over_bring_the_title_back_from_its_first_pass_on() {
    for (grade, views) in [(Grade::Filters, 1), (Grade::Asks, 1), (Grade::All, 1), (Grade::All, 2)] {
        let mut d = decider(grade, true);
        (1..5).for_each(|f| {
            picture(&mut d, f);
        });
        // Whole pictures but for the hand-over, one or two views in each.
        let (mut whole, mut back) = (0, None);
        for f in 5..40u64 {
            let first = (0..12).filter(|&i| d.named(f * 10, i) == Take::Send).count();
            whole = if first == 12 { whole + 1 } else { 0 };
            let gathers: Vec<_> = (0..2 * views).map(|n| d.named(f * 10 + 1 + n / 2, [G0, G1][n as usize % 2])).collect();
            if gathers.contains(&Take::Send) {
                // Not before the first passes ran for as many pictures as
                // after any other fault.
                assert!(whole > BACK, "{grade:?} {f}: {whole}");
                back = Some(f);
                break;
            }
        }
        assert!(back.is_some(), "{grade:?}");
        assert_eq!((d.phase, d.tally.why[Why::NoPlace as usize]), (Phase::Title(0), 2));
        // And when hand-overs come again, the first one sent has its whole chain.
        assert_eq!(picture(&mut d, 50), (WHOLE, Take::Send));
    }
    // Where the first passes never stopped, the gathers are back at once.
    let mut d = decider(Grade::Gather, true);
    (1..5).for_each(|f| {
        picture(&mut d, f);
    });
    let sent = (0..20).position(|n| d.named(1000 + n / 2, [G0, G1][n as usize % 2]) == Take::Send);
    assert_eq!(sent, Some(LOST as usize));
    assert_eq!((d.phase, d.tally.why[Why::NoPlace as usize]), (Phase::Title(0), 1));
}

#[test]
fn a_long_good_run_makes_the_wait_short_again() {
    let mut d = decider(Grade::All, true);
    let mut f = 0;
    let mut until_ours = |d: &mut Decider| {
        let from = f;
        while d.phase != Phase::Ours {
            f += 1;
            sound(Grade::All, picture(d, f));
        }
        f - from
    };
    let run = |d: &mut Decider, n: u32| (0..n).for_each(|i| assert_eq!(picture(d, 100_000 + u64::from(i)).1, Take::Ours));
    let fault = |d: &mut Decider| assert_eq!(picture_but(d, 200_000, 0, Err(Why::View)).1, Take::Leave);
    assert_eq!(until_ours(&mut d), u64::from(GOOD));
    for wait in [6, 12, 24] {
        // One short of it is not enough, and faults do not add up to it.
        run(&mut d, STEADY - 1);
        fault(&mut d);
        assert_eq!((d.wanted, d.steady), (wait, 0));
        assert_eq!(until_ours(&mut d), u64::from(BACK + wait));
    }
    run(&mut d, STEADY);
    assert_eq!(d.wanted, GOOD);
    fault(&mut d);
    assert_eq!(until_ours(&mut d), u64::from(BACK + 2 * GOOD));
}

#[test]
fn whose_hits_are_lit_is_told_by_the_buffers_of_one_list() {
    use ResourceType::{Srv, Uav};
    // The buffers of a picture: the trace's count, the lists', the pass over
    // the places' two and the lighting's count; the lighting's other tables
    // name some of them too and must not count.
    let picture = |h: &mut Hits, list: u64, [trace, lists, a, b, lit]: [u64; 5]| {
        let at = |v: u64| (v != 0).then_some((v, 4096));
        assert_eq!(h.see(list - 1, TRACE, &|k, r| if (k, r) == (Uav, 45) { at(trace) } else { at(lists) }), None);
        assert_eq!(h.see(list, PLACES, &|k, r| at(match (k, r) { (Srv, 328) => a, (Srv, 329) => b, _ => 0 })), None);
        assert_eq!(h.see(list, LISTS, &|k, r| if (k, r) == (Uav, 44) { at(lists) } else { at(trace) }), None);
        h.see(list, LIT, &|k, r| if (k, r) == (Srv, 352) { at(lit) } else { at(trace) })
    };
    let mut h = Hits::default();
    let line = picture(&mut h, 10, [100, 200, 300, 100, 200]).expect("an answer");
    assert!(line.contains("no old ray of the probes is lit") && line.contains("still run for the probes' hits"), "{line}");
    // The same again, at other places in memory, is not said again.
    assert_eq!(picture(&mut h, 20, [101, 201, 301, 101, 201]), None);
    // The later reflections' lighting, in another list or once more in this one.
    assert_eq!(h.see(30, LIT, &|_, _| Some((101, 4096))), None);
    assert_eq!(h.see(20, LIT, &|_, _| Some((101, 4096))), None);
    let line = picture(&mut h, 40, [100, 200, 300, 0, 100]).expect("another answer");
    assert!(line.contains("OLD RAYS ARE LIT") && line.contains("do not go by the trace's counts"), "{line}");
    let line = picture(&mut h, 50, [100, 200, 300, 0, 0]).expect("a third");
    assert!(line.contains("not known whether"), "{line}");
}

#[test]
fn a_dispatch_that_could_not_be_bound_ends_ours_and_waits_grow_to_a_limit() {
    let mut d = decider(Grade::Gather, true);
    let mut f = 0;
    for _ in 0..12 {
        while d.phase != Phase::Ours {
            f += 1;
            sound(Grade::Gather, picture(&mut d, f));
        }
        f += 1;
        assert_eq!(picture(&mut d, f).1, Take::Ours);
        d.unbound();
        assert_eq!(d.phase, Phase::Title(0));
    }
    assert_eq!((d.wanted, d.tally.why[Why::Unbound as usize]), (GOOD_MOST, 12));
}

#[test]
fn the_pictures_must_be_there_and_of_one_size() {
    let (full, half) = (Some([2000, 832]), Some([1000, 416]));
    let whole = PICTURES.map(|p| if p.2 { half } else { full });
    assert!(sizes_fit(&whole));
    for i in 0..whole.len() {
        let mut one = whole;
        one[i] = None;
        assert_eq!(sizes_fit(&one), i >= ALWAYS, "without u{}", PICTURES[i].0);
        one[i] = Some([1999, 832]);
        assert!(!sizes_fit(&one), "u{} of another size", PICTURES[i].0);
    }
    let mut none = whole;
    (none[5], none[6]) = (None, None);
    assert!(!sizes_fit(&none));
    // Odd pictures, their halves rounded either way.
    for h in [[997, 417], [998, 418]] {
        assert!(sizes_fit(&PICTURES.map(|p| Some(if p.2 { h } else { [1995, 835] }))));
    }
    assert!(!sizes_fit(&[Some([0, 0]); PICTURES.len()]));
}

// ----------------------------------------------------------------------------
// The shader

const SOURCE: &str = include_str!("flat.hlsl");
/// `fnv1a64` of the source [`SHIPPED`] was compiled from, its lines ending in
/// `\n` alone.
const SHIPPED_SOURCE: u64 = 0xf13b_1dc2_19de_fb9f;

fn fnv1a64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

#[test]
fn the_shipped_programs_are_of_this_source_and_signed() {
    let source = fnv1a64(SOURCE.replace("\r\n", "\n").as_bytes());
    assert_eq!(source, SHIPPED_SOURCE, "compile flat.hlsl again as it says ({source:#x})");
    for (views, code) in SHIPPED {
        assert_eq!(&code[..4], b"DXBC", "{views}");
        // (The validator's signature; an unsigned program has none and is refused.)
        assert_ne!(code[4..20], [0; 16], "{views}: not validated");
    }
    assert_ne!(SHIPPED[0].1, SHIPPED[1].1);
}

/// Where the Windows SDK has its compiler: the programs are its output for
/// this source, byte for byte, and pass its validator.
#[test]
fn the_source_compiles_to_the_shipped_programs() {
    let Some(dxc) = dxc() else {
        eprintln!("no dxc.exe of the 10.0.26100.0 SDK: not compiled again");
        return;
    };
    let from = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/pathlite/flat.hlsl");
    for (views, code) in SHIPPED {
        let to = std::env::temp_dir().join(format!("larp-pathlite-{}-{views}.dxil", std::process::id()));
        let ran = std::process::Command::new(&dxc)
            .args(["-nologo", "-T", "cs_6_6", "-E", "main", "-HV", "2021", "-O3", "-Qstrip_debug", "-Qstrip_reflect"])
            .arg(format!("-DLARP_VIEW_HEAP_SIZE={views}u"))
            .arg("-Fo")
            .arg(&to)
            .arg(&from)
            .output()
            .expect("dxc.exe runs");
        assert!(ran.status.success(), "{}", String::from_utf8_lossy(&ran.stderr));
        let made = std::fs::read(&to).expect("its output");
        let _ = std::fs::remove_file(&to);
        assert!(made == code, "for {views} views the shipped program is another");
    }
}

/// A colour as R9G9B9E5 holds it, by the format's definition (one exponent
/// for the largest, 9 bits each, rounded) and in whole numbers' arithmetic.
fn rgb9e5(c: [f64; 3]) -> u32 {
    let most = c.iter().copied().fold(0.0, f64::max);
    // The smallest exponent whose 511 steps still reach the largest.
    let e = (0..32).find(|&e| (most / 2f64.powi(e - 24) + 0.5).floor() <= 511.0).expect("within the format");
    let m = c.map(|v| (v / 2f64.powi(e - 24) + 0.5).floor() as u32);
    m[0] | m[1] << 9 | m[2] << 18 | (e as u32) << 27
}

/// The same by the shader's way, on the bits of floats.
fn rgb9e5_by_bits(c: [f32; 3]) -> u32 {
    let most = c.iter().copied().fold(1.525_878_9e-5, f32::max);
    let e = most.to_bits().wrapping_add(125_845_504) & 2_139_095_040;
    let [r, g, b] = c.map(|v| (f32::from_bits(e) + v).to_bits());
    ((e << 4).wrapping_add(268_435_456)) | b << 18 | g << 9 | r & 511
}

fn unpacked(v: u32) -> [f64; 3] {
    [0, 9, 18].map(|at| f64::from(v >> at & 511) * 2f64.powi((v >> 27) as i32 - 24))
}

/// The light at exposure `x`, as the shader has it.
fn level(x: f32) -> f32 {
    x.clamp(0.0, 256.0) / 512.0
}

#[test]
fn the_flat_light_packs_the_same_two_ways() {
    // (The exposures of the saved frames, and past both ends.)
    for x in [256.0, 184.575, 5.801_22, 5.384_76, 2.729_07, 300.0, 1.0, 0.01, 0.0, -1.0] {
        let v = level(x);
        let word = rgb9e5([f64::from(v); 3]);
        assert_eq!(rgb9e5_by_bits([v; 3]), word, "exposure {x}");
        let back = unpacked(word)[0];
        assert!((back - f64::from(v)).abs() <= f64::from(v) / 511.0 + 2f64.powi(-25), "{v} came back as {back}");
    }
    assert_eq!(level(256.0), 0.5);
    assert_eq!(unpacked(rgb9e5([0.5; 3])), [0.5; 3]);
    // And colours, near a step of the exponent too.
    for c in [[1.0, 0.5, 0.25], [0.999, 0.1, 0.0], [511.0, 3.0, 0.001], [0.0; 3], [65408.0, 1.0, 1.0]] {
        assert_eq!(rgb9e5_by_bits(c), rgb9e5(c.map(f64::from)), "{c:?}");
    }
}

/// A picture on the software device, its memory the system's.
struct Picture {
    made: ID3D12Resource,
    size: [u32; 2],
    bytes: u32,
}

struct Bench {
    device: ID3D12Device,
    heap: ID3D12DescriptorHeap,
    slot: std::cell::Cell<u32>,
}

const READ: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
const WRITTEN: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;

impl Bench {
    fn new(views: u32) -> Bench {
        // SAFETY: plain DXGI and D3D12 calls.
        unsafe {
            let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).expect("a factory");
            let adapter: IDXGIAdapter = factory.EnumWarpAdapter().expect("the WARP adapter");
            let mut device: Option<ID3D12Device> = None;
            D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut device).expect("a device");
            let device = device.expect("a device");
            let heap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: views,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .expect("a heap");
            Bench { device, heap, slot: std::cell::Cell::new(7) }
        }
    }

    fn next(&self) -> (u32, D3D12_CPU_DESCRIPTOR_HANDLE) {
        let slot = self.slot.replace(self.slot.get() + 1);
        // SAFETY: plain queries.
        let at = unsafe {
            self.heap.GetCPUDescriptorHandleForHeapStart().ptr
                + (slot * self.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV)) as usize
        };
        (slot, D3D12_CPU_DESCRIPTOR_HANDLE { ptr: at })
    }

    fn picture<T>(&self, size: [u32; 2], format: DXGI_FORMAT, state: D3D12_RESOURCE_STATES, texels: &[T]) -> Picture {
        assert_eq!(texels.len(), (size[0] * size[1]) as usize);
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_CUSTOM,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
            MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
            ..Default::default()
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: u64::from(size[0]),
            Height: size[1],
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Flags: if state == WRITTEN { D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS } else { D3D12_RESOURCE_FLAG_NONE },
            ..Default::default()
        };
        let bytes = size_of::<T>() as u32;
        let mut made: Option<ID3D12Resource> = None;
        // SAFETY: a CPU-visible picture of this size and as many texels.
        unsafe {
            self.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made).expect("a picture");
            let made = made.expect("a picture");
            made.Map(0, None, None).expect("mapped");
            made.WriteToSubresource(0, None, texels.as_ptr().cast(), size[0] * bytes, 0).expect("written");
            made.Unmap(0, None);
            Picture { made, size, bytes }
        }
    }

    /// A read-only view of it; its slot.
    fn read(&self, p: &Picture) -> u32 {
        let (slot, at) = self.next();
        // SAFETY: a live picture and a slot of the heap.
        unsafe { self.device.CreateShaderResourceView(&p.made, None, at) };
        slot
    }

    fn written(&self, p: &Picture) -> u32 {
        let (slot, at) = self.next();
        // SAFETY: as above.
        unsafe { self.device.CreateUnorderedAccessView(&p.made, None::<&ID3D12Resource>, None, at) };
        slot
    }

    /// A buffer of these words, and the slot of its raw view.
    fn words(&self, words: &[u32]) -> (ID3D12Resource, u32) {
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: size_of_val(words) as u64,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let view = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_R32_TYPELESS,
            ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Buffer: D3D12_BUFFER_SRV { NumElements: words.len() as u32, Flags: D3D12_BUFFER_SRV_FLAG_RAW, ..Default::default() },
            },
        };
        let (slot, at) = self.next();
        let mut made: Option<ID3D12Resource> = None;
        let mut to = std::ptr::null_mut();
        // SAFETY: an upload buffer of as many words, and a slot of the heap.
        unsafe {
            let state = D3D12_RESOURCE_STATE_GENERIC_READ;
            self.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made).expect("a buffer");
            let made = made.expect("a buffer");
            made.Map(0, None, Some(&mut to)).expect("mapped");
            std::ptr::copy_nonoverlapping(words.as_ptr(), to.cast(), words.len());
            made.Unmap(0, None);
            self.device.CreateShaderResourceView(&made, Some(&view), at);
            (made, slot)
        }
    }

    /// The part of the title's root signature that ours asks for.
    fn root(&self) -> ID3D12RootSignature {
        let list = |register| D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_SRV,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                Descriptor: D3D12_ROOT_DESCRIPTOR { ShaderRegister: register, RegisterSpace: 1 },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        };
        let params = [crate::host::root_param_constants(0, 8), list(252), list(253)];
        // (The title's program samples; ours does not.)
        let sampler = |register, filter| D3D12_STATIC_SAMPLER_DESC {
            Filter: filter,
            AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            MaxLOD: f32::MAX,
            ShaderRegister: register,
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            ..Default::default()
        };
        let samplers = [sampler(0, D3D12_FILTER_MIN_MAG_MIP_POINT), sampler(1, D3D12_FILTER_MIN_MAG_MIP_LINEAR)];
        let desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: 3,
            pParameters: params.as_ptr(),
            NumStaticSamplers: 2,
            pStaticSamplers: samplers.as_ptr(),
            Flags: D3D12_ROOT_SIGNATURE_FLAG_CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED,
            ..Default::default()
        };
        // SAFETY: the description points at live parameters, the blob lives
        // past its use.
        unsafe {
            let mut blob: Option<windows::Win32::Graphics::Direct3D::ID3DBlob> = None;
            D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None).expect("a root signature");
            let blob = blob.expect("a blob");
            let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
            self.device.CreateRootSignature(0, bytes).expect("a root signature")
        }
    }

    fn run(&self, code: &[u8], user: [u32; 8], [tables, shifts]: [&ID3D12Resource; 2], groups: [u32; 3]) {
        let root = self.root();
        let pipeline = make(&self.device, &root, code).expect("the flat light's pipeline");
        // SAFETY: objects of this device, alive until the wait below ends.
        unsafe {
            let kind = D3D12_COMMAND_LIST_TYPE_COMPUTE;
            let queue: ID3D12CommandQueue =
                self.device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: kind, ..Default::default() }).expect("a queue");
            let allocator: ID3D12CommandAllocator = self.device.CreateCommandAllocator(kind).expect("an allocator");
            let l: ID3D12GraphicsCommandList = self.device.CreateCommandList(0, kind, &allocator, None).expect("a list");
            l.SetDescriptorHeaps(&[Some(self.heap.clone())]);
            l.SetComputeRootSignature(&root);
            l.SetComputeRoot32BitConstants(0, 8, user.as_ptr().cast(), 0);
            l.SetComputeRootShaderResourceView(1, tables.GetGPUVirtualAddress());
            l.SetComputeRootShaderResourceView(2, shifts.GetGPUVirtualAddress());
            l.SetPipelineState(&pipeline);
            let [x, y, z] = groups_of_ours(groups);
            l.Dispatch(x, y, z);
            l.Close().expect("closed");
            queue.ExecuteCommandLists(&[Some(l.cast().expect("a command list"))]);
            let fence: ID3D12Fence = self.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).expect("a fence");
            queue.Signal(&fence, 1).expect("a signal");
            let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
            while fence.GetCompletedValue() < 1 {
                assert!(std::time::Instant::now() < until, "the pass did not run");
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            assert_ne!(fence.GetCompletedValue(), u64::MAX, "the device was lost: {:?}", self.device.GetDeviceRemovedReason());
            self.device.GetDeviceRemovedReason().expect("the device is there");
        }
    }
}

impl Picture {
    /// The bytes of each texel.
    fn texels(&self) -> Vec<Vec<u8>> {
        let row = self.size[0] * self.bytes;
        let mut all = vec![0u8; (row * self.size[1]) as usize];
        // SAFETY: a CPU-visible picture the device is done with, and room for it.
        unsafe {
            self.made.Map(0, None, None).expect("mapped");
            self.made.ReadFromSubresource(all.as_mut_ptr().cast(), row, 0, 0, None).expect("read");
            self.made.Unmap(0, None);
        }
        all.chunks_exact(self.bytes as usize).map(<[u8]>::to_vec).collect()
    }
}

/// What a texel of a written picture should be.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Want {
    /// What it was: nothing is written there.
    Kept,
    Word(u32),
    Floats([f32; 4]),
    /// Two values of 16 bits, one step off at most.
    Pair([f32; 2]),
}

/// The title's facing, by the definition of the octahedral map in doubles.
fn facing(texel: [u8; 4]) -> [f32; 2] {
    // (255 * (n / 255) may come out just under n: the shader cuts it, as the
    // title does, so the test's texels are ones that do not.)
    let bits = u32::from_le_bytes([texel[0], texel[1], texel[2], 0]);
    let e = [bits & 4095, bits >> 12].map(|v| f64::from(v) * 0.000_488_400_517 - 1.0);
    let z = 1.0 - e[0].abs() - e[1].abs();
    let sign = |v: f64| if v >= 0.0 { 1.0 } else { -1.0 };
    let n = if z >= 0.0 { [e[0], e[1], z] } else { [e[0] + z * sign(e[0]), e[1] + z * sign(e[1]), z] };
    let l = n.iter().map(|v| v.abs()).sum::<f64>();
    let [x, y, z] = n.map(|v| v / l);
    let o = if z >= 0.0 { [x, y] } else { [x - z * sign(x), y - z * sign(y)] };
    o.map(|v| (v * 0.5 + 0.5) as f32)
}

/// The scene of the pictures, and with a margin past it that nobody may touch.
const SEEN: [u32; 2] = [19, 13];
const SIZE: [u32; 2] = [24, 16];
const HALF: [u32; 2] = [12, 8];
const COUNT: usize = (SIZE[0] * SIZE[1]) as usize;
fn xy(i: usize) -> [u32; 2] {
    [i as u32 % SIZE[0], i as u32 / SIZE[0]]
}
/// What every byte of an output is before.
const OLD: u8 = 0x2B;
const EXPOSURE: f32 = 184.575;
const NEAR: f32 = 0.37;
const FAR: f32 = 0.002;
const AWAY: f32 = 4321.5;

/// What the pictures a program reads hold.
struct Scene {
    depth: Vec<f32>,
    wants: Vec<[u8; 2]>,
    kinds: Vec<[u8; 2]>,
    rough: Vec<u8>,
    normal: Vec<[u8; 4]>,
    tiles: [u32; 2],
    /// Last frame's half-size words.
    previous: Vec<u32>,
}

/// Every kind of texel, each with every other.
fn scene() -> Scene {
    let count = COUNT;
    let depth: Vec<f32> = (0..count).map(|i| if i % 7 == 3 { 0.0 } else { 0.1 + 0.001 * i as f32 }).collect();
    let wants: Vec<[u8; 2]> = (0..count).map(|i| [0xF3, (i as u8 & 3) << 2 | 0xC1]).collect();
    let kinds: Vec<[u8; 2]> = (0..count).map(|i| [0x55, [0, 1, 2, 3, 64, 5, 7][i % 7]]).collect();
    let rough: Vec<u8> = (0..count).map(|i| (i * 37 % 256) as u8).collect();
    // Texels whose 255ths come back whole through a float.
    let whole: Vec<u8> = (0..=255u8).filter(|&n| (255.0 * (f32::from(n) / 255.0)) as u8 == n).collect();
    let normal: Vec<[u8; 4]> =
        (0..count).map(|i| [i * 5, i * 11 + 3, i * 23 + 9].map(|v| whole[v % whole.len()])).map(|[a, b, c]| [a, b, c, 7]).collect();
    let previous: Vec<u32> = (0..HALF[0] * HALF[1]).map(|i| 0x1234 + i * 77).collect();
    // One tile of the two is left out by the title.
    Scene { depth, wants, kinds, rough, normal, tiles: [0, 1], previous }
}

/// One picture of `scene` through the program `code`, which is of a heap of
/// `views`: the texels of each output, in the order of their bytes in the
/// title's table, 512 to 832.
///
/// The title's integer pictures have 32 bits a value here. The shader reads
/// and writes their views as floats of those bits, as the title's own does.
///
/// The pictures only the title's program reads are there too: its own light
/// of this frame is the flat one, and nothing is reprojected (main constants,
/// byte 32).
fn through(scene: &Scene, (views, code): (u32, &[u8]), pack_light: bool, pack_shine: bool) -> Vec<Vec<Vec<u8>>> {
    let bench = Bench::new(views);
    let Scene { depth, wants, kinds, rough, normal, tiles, previous } = scene;
    let (seen, size, half, count) = (SEEN, SIZE, HALF, COUNT);
    let read = |p: &Picture| bench.read(p);
    let depth_p = bench.picture(size, DXGI_FORMAT_R32_FLOAT, READ, depth);
    let (one, two) = (DXGI_FORMAT_R32_UINT, DXGI_FORMAT_R32G32_UINT);
    let wide = |v: &[[u8; 2]]| v.iter().map(|v| v.map(u32::from)).collect::<Vec<_>>();
    let wants_p = bench.picture(size, two, READ, &wide(wants));
    let kinds_p = bench.picture(size, two, READ, &wide(kinds));
    let rough_p = bench.picture(size, one, READ, &rough.iter().map(|&v| u32::from(v)).collect::<Vec<_>>());
    let normal_p = bench.picture(size, DXGI_FORMAT_R8G8B8A8_UNORM, READ, normal);
    let tiles_p = bench.picture([2, 1], one, READ, tiles);
    let previous_p = bench.picture(half, one, READ, previous);
    let flat_p = bench.picture(size, DXGI_FORMAT_R32G32B32A32_FLOAT, READ, &vec![[level(EXPOSURE); 4]; count]);
    let nothing_p = bench.picture(size, DXGI_FORMAT_R32G32B32A32_FLOAT, READ, &vec![[0f32; 4]; count]);
    let small = |format| bench.picture(size, format, WRITTEN, &vec![[OLD; 4]; count]);
    let plain = || bench.picture(size, DXGI_FORMAT_R32G32B32A32_FLOAT, WRITTEN, &vec![[OLD; 16]; count]);
    let outputs = [
        small(DXGI_FORMAT_R32_FLOAT),    // 512 distance
        small(one),                      // 544 kind
        small(DXGI_FORMAT_R16G16_UNORM), // 576 facing
        small(one),                      // 608 shine, packed
        small(one),                      // 640 through, packed
        plain(),                         // 672 through, plain
        plain(),                         // 704 light, plain
        small(one),                      // 736 light, packed
        plain(),                         // 768 shine, always
        plain(),                         // 800 shine, plain
        bench.picture(half, one, WRITTEN, &vec![[OLD; 4]; previous.len()]), // 832 the half-size word
    ];
    let floats = |at: &[(usize, f32)], len: usize| {
        let mut w = vec![0xDEAD_BEEFu32; len];
        at.iter().for_each(|&(i, v)| w[i / 4] = v.to_bits());
        w
    };
    let mut main_c = floats(&[(16, seen[0] as f32), (20, seen[1] as f32)], 64);
    main_c[11] = u32::from(pack_light) * 5;
    main_c[8] = 0;
    let camera = floats(&[(8, NEAR), (12, FAR), (56, AWAY), (76, 1.0), (80, 1.0)], 32);
    let mut tile_c = vec![0u32; 700];
    (tile_c[630], tile_c[631]) = (1, 9);
    let mut tone = vec![0u32; 256];
    tone[168] = u32::from(pack_shine);
    let main_c = bench.words(&main_c);
    let camera = bench.words(&camera);
    let tile_c = bench.words(&tile_c);
    let tone = bench.words(&tone);
    // (Behind another's bytes in its view, which the shifts say.)
    let exposure_b = bench.words(&floats(&[(16, EXPOSURE), (20, 1.0 / EXPOSURE)], 8));
    let mut shifts = vec![0u32; 256];
    shifts[exposure_b.1 as usize] = 16;
    let shifts = bench.words(&shifts);
    // The two tables' lists, a word for 32 bytes of the title's tables.
    let (at0, at1) = (3u32, 200u32);
    let mut lists = vec![0u32; 400];
    let mut put = |table: u32, byte: u32, slot: u32| lists[(table + byte / 32) as usize] = slot;
    // (Motion, the exposure's own picture, and all of last frame's.)
    [2080, 2560].into_iter().for_each(|byte| put(at0, byte, read(&nothing_p)));
    [32, 128, 160, 224, 288, 416, 448].into_iter().for_each(|byte| put(at1, byte, read(&nothing_p)));
    // This frame's light: through, shine, diffuse; the half-size word.
    [96, 352, 480].into_iter().for_each(|byte| put(at1, byte, read(&flat_p)));
    put(at1, 384, read(&previous_p));
    put(at0, 1216, exposure_b.1);
    put(at1, 864, main_c.1);
    put(at0, 2752, read(&depth_p));
    put(at0, 1792, read(&tiles_p));
    put(at0, 1856, read(&kinds_p));
    put(at0, 736, exposure_b.1);
    put(at0, 3840, tone.1);
    put(at0, 3936, tile_c.1);
    put(at1, 0, camera.1);
    put(at1, 896, main_c.1);
    put(at1, 64, read(&normal_p));
    put(at1, 192, read(&rough_p));
    put(at1, 256, read(&wants_p));
    put(at1, 320, read(&previous_p));
    for (i, p) in outputs.iter().enumerate() {
        put(at1, 512 + 32 * i as u32, bench.written(p));
    }
    let lists = bench.words(&lists);
    let mut user = [0u32; 8];
    (user[4], user[5]) = (at0 << 5, at1 << 5);
    // The title's groups of 8x4 over the picture.
    bench.run(code, user, [&lists.0, &shifts.0], [seen[0].div_ceil(8), seen[1].div_ceil(4), 1]);
    outputs.iter().map(Picture::texels).collect()
}

/// One picture through the shader: every texel of every output is what the
/// title's hand-over program would leave there, or what it was.
fn runs(program: (u32, &[u8]), pack_light: bool, pack_shine: bool) {
    let scene = scene();
    let outputs = through(&scene, program, pack_light, pack_shine);
    let Scene { depth, wants, kinds, rough, normal, tiles, previous } = scene;
    let (seen, size, half, count) = (SEEN, SIZE, HALF, COUNT);
    let (near, far, away) = (NEAR, FAR, AWAY);
    let light = level(EXPOSURE);
    let packed = Want::Word(rgb9e5([f64::from(light); 3]));
    let flat = Want::Floats([light, light, light, 0.0]);
    let nothing = |packed: bool| if packed { Want::Word(0) } else { Want::Floats([0.0; 4]) };
    let mut wanted = vec![[Want::Kept; 10]; count];
    for (i, w) in wanted.iter_mut().enumerate() {
        let [x, y] = xy(i);
        if x >= seen[0] || y >= seen[1] {
            continue;
        }
        if depth[i] == 0.0 || tiles[(x / 16) as usize] != 0 {
            (w[0], w[2]) = (Want::Floats([away; 4]), Want::Pair([0.0; 2]));
            (w[if pack_light { 7 } else { 6 }], w[if pack_light { 4 } else { 5 }]) = (nothing(pack_light), nothing(pack_light));
            continue;
        }
        let (shine, through) = (wants[i][1] >> 2 & 1 != 0, wants[i][1] >> 3 & 1 != 0);
        let z = near / ((far + 1.0) - depth[i]);
        w[0] = Want::Floats([if shine { -z } else { z }; 4]);
        let kind = match kinds[i][1] {
            1 | 5 => 1,
            2 => 2,
            3 | 64 => 3,
            _ => 0,
        };
        w[1] = Want::Word(kind << 6 | u32::from(rough[i] >> 4 & 7) * 3 / 7 << 4 | 1);
        w[2] = Want::Pair(facing(normal[i]));
        w[if pack_light { 7 } else { 6 }] = if pack_light { packed } else { flat };
        if shine {
            w[if pack_shine { 3 } else { 9 }] = if pack_shine { packed } else { flat };
            w[8] = flat;
        }
        w[if pack_shine { 4 } else { 5 }] = match (through, pack_shine) {
            (false, _) => nothing(pack_shine),
            (true, true) => packed,
            (true, false) => flat,
        };
    }
    for (o, picture) in outputs[..10].iter().enumerate() {
        for (i, texel) in picture.iter().enumerate() {
            let words: Vec<u32> = texel.chunks_exact(4).map(|b| u32::from_le_bytes(b.try_into().expect("four"))).collect();
            let good = match wanted[i][o] {
                Want::Kept => texel.iter().all(|&b| b == OLD),
                Want::Word(w) => words == [w],
                Want::Floats(f) => {
                    words.iter().zip(f).all(|(&w, f)| (f32::from_bits(w) - f).abs() <= f.abs() * 4.0 * f32::EPSILON)
                }
                Want::Pair(p) => (0..2).all(|c| {
                    let v = f32::from(u16::from_le_bytes([texel[2 * c], texel[2 * c + 1]]));
                    (v - p[c] * 65535.0).abs() <= 1.5
                }),
            };
            assert!(good, "output {} texel {:?}: {texel:x?}, wanted {:x?}", 512 + 32 * o, xy(i), wanted[i][o]);
        }
    }
    // The half-size word of last frame, where the whole picture has a texel
    // that is drawn at even places.
    for (i, texel) in outputs[10].iter().enumerate() {
        let [x, y] = [i as u32 % half[0] * 2, i as u32 / half[0] * 2];
        let drawn = x < seen[0] && y < seen[1] && x < 16 && depth[(y * size[0] + x) as usize] != 0.0;
        let want = if drawn { previous[i].to_le_bytes() } else { [OLD; 4] };
        assert_eq!(texel[..], want, "the half-size word at {x}, {y}");
    }
}

#[test]
fn every_picture_of_the_hand_over_is_written_and_no_texel_more() {
    for pack_light in [false, true] {
        for pack_shine in [false, true] {
            runs(SHIPPED[0], pack_light, pack_shine);
        }
    }
}

#[test]
fn the_program_for_wide_heaps_does_the_same() {
    runs(SHIPPED[1], true, false);
}

/// The compiler of the Windows SDK the shipped programs are of, if it is here.
fn dxc() -> Option<std::path::PathBuf> {
    std::env::var_os("ProgramFiles(x86)")
        .map(|p| std::path::Path::new(&p).join("Windows Kits/10/bin/10.0.26100.0/x64/dxc.exe"))
        .filter(|p| p.exists())
}

/// The title's own program (as `shaders/replace` has it) and ours, on the same
/// scene. With nothing reprojected and the flat light given to it as this
/// frame's, the title's has to leave what ours does, bit for bit but for the
/// light's own rounding: so what ours writes where, and what it leaves alone,
/// does not rest on one reading of that file.
#[test]
fn the_titles_own_program_leaves_the_same_pictures() {
    let Some(dxc) = dxc() else {
        eprintln!("no dxc.exe of the 10.0.26100.0 SDK: the title's program was not run");
        return;
    };
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../shaders/replace");
    let source = std::fs::read_to_string(folder.join(format!("{PLACE}.compute.hlsl"))).expect("the title's program");
    // For the software device: its waves are narrower, and the program reads
    // no other lane (its header says so); and it is lost where a word of the
    // tables is read behind a branch, so the three words the program reads
    // there are taken where it has read them, or can, before.
    let changes = [
        ("\n[WaveSize(32)]", ""),
        ("uint4 uavPack = t_tables.Load4(t1Base + 80u);", "uint4 uavPack = tab1_640;"),
        ("uint3 uavGbuf = t_tables.Load3(t1Base + 64u);", "uint3 uavGbuf = tab1_512.xyz;"),
        ("const uint wDepth ", "const uint wTiles = table_word_at(t0Base, 1792u); const uint wDepth "),
        ("min(table_word_at(t0Base, 1792u), NULL_VIEW_SLOT)", "min(wTiles, NULL_VIEW_SLOT)"),
    ];
    let source = changes.iter().fold(source, |source, (from, to)| {
        assert_eq!(source.matches(from).count(), 1, "{from}");
        source.replace(from, to)
    });
    let at = |end: &str| std::env::temp_dir().join(format!("larp-pathlite-title-{}.{end}", std::process::id()));
    let (from, to) = (at("hlsl"), at("dxil"));
    std::fs::write(&from, source).expect("written");
    let views = SHIPPED[0].0;
    let ran = std::process::Command::new(&dxc)
        .args(["-nologo", "-T", "cs_6_6", "-E", "main", "-HV", "2021", "-O3"])
        .arg(format!("-DLARP_VIEW_HEAP_SIZE={views}u"))
        .arg("-I")
        .arg(&folder)
        .arg("-Fo")
        .arg(&to)
        .arg(&from)
        .output()
        .expect("dxc.exe runs");
    let title = std::fs::read(&to);
    let _ = (std::fs::remove_file(&from), std::fs::remove_file(&to));
    assert!(ran.status.success(), "{}", String::from_utf8_lossy(&ran.stderr));
    let title = title.expect("its output");

    let mut scene = scene();
    // (The title mixes and packs the half-size word anew, which cuts most
    // values a step short; none is left as none by both.)
    scene.previous.fill(0);
    let word = |b: &[u8]| u32::from_le_bytes(b.try_into().expect("four"));
    for (pack_light, pack_shine) in [(false, false), (false, true), (true, false), (true, true)] {
        let theirs = through(&scene, (views, &title), pack_light, pack_shine);
        let ours = through(&scene, SHIPPED[0], pack_light, pack_shine);
        let mut written = [0; 11];
        for (o, (theirs, ours)) in theirs.iter().zip(&ours).enumerate() {
            for (i, (t, m)) in theirs.iter().zip(ours).enumerate() {
                let kept = |v: &[u8]| v.iter().all(|&b| b == OLD);
                written[o] += usize::from(!kept(t));
                let same = match o {
                    // The light: 608, 640 and 736 packed, 672, 704, 768 and 800 plain.
                    3 | 4 | 7 if !kept(t) && !kept(m) => {
                        let [t, m] = [t, m].map(|v| unpacked(word(v)));
                        t.iter().zip(&m).all(|(t, m)| (t - m).abs() <= m / 256.0)
                    }
                    5 | 6 | 8 | 9 if !kept(t) && !kept(m) => t.chunks_exact(4).zip(m.chunks_exact(4)).all(|(t, m)| {
                        let [t, m] = [t, m].map(|v| f32::from_bits(word(v)));
                        (t - m).abs() <= m * 1e-5
                    }),
                    _ => t == m,
                };
                assert!(same, "byte {} at {i} ({pack_light}, {pack_shine}): the title's {t:x?}, ours {m:x?}", 512 + 32 * o);
            }
        }
        // (The title's program did run, and into the pictures the flags name.)
        let named = [
            true, true, true, pack_shine, pack_light || pack_shine, !pack_light || !pack_shine, !pack_light, pack_light, true,
            !pack_shine, true,
        ];
        assert_eq!(written.map(|n| n != 0), named, "({pack_light}, {pack_shine})");
    }
}
