//! Ways a made pipeline could be lost, or the file grow without end, over
//! several starts (`Starts`).

use std::os::windows::fs::OpenOptionsExt;

use super::*;

const ALL: usize = COMPACT_MIN + 8;

/// A file of [`ALL`] pipelines whose rebuild an earlier selective start began
/// and left: 3 moved, the old file beside it.
fn left_rebuild(tag: &str, more: usize) -> Starts {
    let s = Starts::new(tag, ALL + more);
    let backend = s.start([1; 32], false);
    assert_eq!(s.compiled(&backend, 0..ALL), ALL);
    s.hold_over(&backend);
    backend.close();
    drop(backend);
    fs::write(s.path(".compact"), b"").unwrap();
    let backend = s.start([1; 32], true);
    assert_eq!(s.compiled(&backend, 0..3), 0);
    s.hold_over(&backend);
    backend.close();
    drop(backend);
    assert_eq!((s.stored(""), s.stored(".source")), (3, ALL));
    s
}

/// The long first start after an update, closed by the person before its hold
/// is over, with a rebuild still under way: `graphics.plib` and its source are
/// both whole, so what the hold compiled can be written, and is wanted.
#[test]
fn closing_in_the_hold_keeps_what_it_compiled_while_a_rebuild_goes_on() {
    let _starts = one_start_at_a_time();
    let s = left_rebuild("keep-hold", 5);
    let backend = s.start([2; 32], true);
    assert_eq!(s.compiled(&backend, ALL..ALL + 5), 5);
    backend.flush();
    backend.close();
    drop(backend);
    let backend = s.start([2; 32], true);
    assert_eq!(s.compiled(&backend, ALL..ALL + 5), 0, "compiled a second time");
}

/// Another program (a scanner, a backup) has the old file open for a moment
/// as the game starts.
#[test]
fn a_source_that_cannot_be_opened_once_is_not_given_up() {
    let _starts = one_start_at_a_time();
    let s = left_rebuild("keep-source", 0);
    let held = fs::OpenOptions::new().read(true).share_mode(0).open(s.path(".source")).unwrap();
    let backend = s.start([1; 32], true);
    assert_eq!(s.compiled(&backend, 0..3), 0);
    drop(held);
    s.hold_over(&backend);
    backend.close();
    drop(backend);
    let backend = s.start([1; 32], true);
    assert_eq!(s.compiled(&backend, 0..ALL), 0, "the old file was deleted with these in it");
}

/// The same with the library's own file: that run goes without it, and does
/// not put a file of its few in its place.
#[test]
fn a_library_that_cannot_be_opened_once_is_not_replaced() {
    let _starts = one_start_at_a_time();
    let s = Starts::new("keep-busy", ALL);
    let backend = s.start([1; 32], false);
    assert_eq!(s.compiled(&backend, 0..ALL), ALL);
    s.hold_over(&backend);
    backend.close();
    drop(backend);
    let held = fs::OpenOptions::new().read(true).share_mode(0).open(s.path("")).unwrap();
    let backend = s.start([1; 32], false);
    assert!(!backend.graphics.open(&s.device), "no library: each pipeline by its own file");
    drop(held);
    s.hold_over(&backend);
    backend.close();
    drop(backend);
    assert_eq!(s.stored(""), ALL);
}

/// What D3D12 says of a file that is of no use any more, and what may pass.
#[test]
fn only_a_file_of_no_use_is_given_up() {
    use windows::Win32::Foundation::E_OUTOFMEMORY;
    use windows::Win32::Graphics::Dxgi::DXGI_ERROR_DEVICE_REMOVED;
    assert!(refused_for_good(D3D12_ERROR_DRIVER_VERSION_MISMATCH));
    assert!(refused_for_good(D3D12_ERROR_ADAPTER_NOT_FOUND));
    assert!(refused_for_good(E_INVALIDARG));
    assert!(!refused_for_good(E_OUTOFMEMORY));
    assert!(!refused_for_good(DXGI_ERROR_DEVICE_REMOVED));
}

/// The write that opens the library again holds its lock for the whole of it:
/// not at the loading screen or in play, unless very many are kept by then.
#[test]
fn a_world_near_the_library_is_not_opened_again_for_a_few() {
    assert!(!reopens(REOPEN_MIN - 1, false));
    assert!(reopens(REOPEN_MIN, false));
    assert!(!reopens(REOPEN_NEAR_WORLD - 1, true));
    assert!(reopens(REOPEN_NEAR_WORLD, true));
}

/// The library so far is shorter than its header: as damaged as one cut later,
/// for which the old file is put back.
#[test]
fn a_library_cut_within_its_header_still_has_its_source() {
    let _starts = one_start_at_a_time();
    let s = left_rebuild("keep-short", 0);
    fs::write(s.path(""), b"VICPL").unwrap();
    let backend = s.start([1; 32], true);
    assert_eq!(s.compiled(&backend, 0..ALL), 0, "compiled with the old file beside it");
}

/// The last one left for later is made while the library is being written.
#[test]
fn a_rebuild_that_becomes_whole_during_a_write_still_ends() {
    let _starts = one_start_at_a_time();
    let s = left_rebuild("keep-end", 0);
    let backend = s.start([1; 32], true);
    assert_eq!(s.compiled(&backend, 0..ALL), 0);
    WARM_OVER.store(true, Ordering::SeqCst);
    backend.graphics.flush_with_headroom(|| {
        deferred(0);
        backend.graphics.all_named();
        None
    });
    // What `deferred_over` asked for, and the end of the run.
    backend.flush();
    backend.flush();
    backend.close();
    drop(backend);
    assert!(!s.path(".source").exists() && !s.path(".compact").exists(), "both files stay, nothing writes again");
}

/// Update after update, each with new shaders, for someone whose menus never
/// make the last one left for later (or `LARP_WARM=used_only`, or
/// `LARP_WARM_LATER=0`): a rebuild keeps its source now, so it can be asked for.
#[test]
fn a_file_of_many_updates_is_compacted_though_some_are_always_left() {
    let _starts = one_start_at_a_time();
    const EACH: usize = 14;
    let s = Starts::new("keep-growing", 4 * EACH);
    for update in 0..4 {
        let backend = s.start([update as u8 + 1; 32], true);
        assert_eq!(s.compiled(&backend, update * EACH..(update + 1) * EACH), EACH);
        s.hold_over(&backend);
        backend.close();
    }
    let stored = s.stored("");
    assert!(
        s.path(".compact").exists() || !rebuild_due(stored, EACH + 1),
        "{stored} stored, {EACH} named and a few left: never marked"
    );
}

/// Starts of both kinds in turn, stamps changed, marks, runs that end
/// well or not. What a write has kept is never compiled again.
#[test]
fn nothing_written_is_lost_over_many_mixed_starts() {
    let _starts = one_start_at_a_time();
    const MANY: usize = 60;
    let s = Starts::new("keep-mixed", MANY);
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut dice = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let mut kept = vec![false; MANY];
    let (mut known, mut stamp, mut rebuilt, mut went_on) = (30, 1u8, 0, 0);
    for turn in 0..300 {
        if dice(5) == 0 {
            stamp = stamp.wrapping_add(1).max(1);
        }
        if known < MANY && dice(8) == 0 {
            known += 1;
        }
        if dice(6) == 0 && s.path("").exists() {
            fs::write(s.path(".compact"), b"").unwrap();
        }
        went_on += usize::from(s.path(".source").exists());
        let selective = dice(3) != 0;
        let backend = s.start([stamp; 32], selective);
        let mut named = vec![false; MANY];
        let mut name = |i: usize, kept: &[bool]| {
            // A key warm on disk is passed over, as the hold does.
            if named[i] || backend.warm_graphics_on_disk(&[i as u8 + 1; 16]) {
                return;
            }
            named[i] = true;
            assert!(!(s.name(&backend, i) && kept[i]), "turn {turn}: {i} was kept and is compiled again");
        };
        for i in 0..if selective { 6 } else { known } {
            name(i, &kept);
        }
        rebuilt += usize::from(backend.graphics.rebuilding.load(Ordering::Acquire));
        // 0: closed in the hold. 1: killed there. Else the hold ends.
        let end = dice(8);
        if end > 1 {
            s.hold_over(&backend);
            for i in 0..if selective { 6 } else { known } {
                kept[i] = true;
            }
            if selective {
                let all = dice(3) == 0;
                for i in 6..known {
                    if all || dice(3) == 0 {
                        name(i, &kept);
                    }
                }
                if all {
                    s.all_made(&backend);
                }
                // Killed now and then before the write.
                if all || dice(4) != 0 {
                    backend.flush();
                    for i in 0..known {
                        kept[i] |= named[i];
                    }
                }
            }
        } else if end == 0 {
            backend.flush();
            for i in 0..known {
                kept[i] |= named[i];
            }
        }
        if dice(4) != 0 {
            backend.close();
        }
    }
    assert!(rebuilt > 20 && went_on > 20, "{rebuilt} rebuilds, {went_on} that went on");
}
