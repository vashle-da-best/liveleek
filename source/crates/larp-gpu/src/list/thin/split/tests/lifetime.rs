//! What the title lets go of while a list written down may still name it, and
//! what it makes in that memory next.

use super::*;
use crate::resource::{ObjectAt, object_at, textures_at};

/// A streamed texture's handle released: a view of it is answered as before
/// until the lists of that time have ended, and then no more.
#[test]
fn a_streamed_texture_released_under_an_unfinished_list_is_still_found() {
    let _alone = alone();
    let _asks = Asks::new();
    let mut desc = [0u32; 14];
    for (at, word) in [(0, 3), (2, 64), (4, 64), (6, 1), (7, 1), (8, 28), (9, 1)] {
        desc[at] = word;
    }
    let range = crate::mips::Range {
        kind: crate::mips::Kind::Whole,
        texinfo: 0x5000,
        class: 0,
        desc,
        first: 0,
        size: 1 << 16,
        cpu_read: false,
        shifted: false,
        content: None,
        slot: None,
    };
    let handle = crate::mips::hand_out(&range);
    assert!(crate::mips::is_handle(handle));
    let key = crate::resource::placed_desc_key(&desc);
    let shape = crate::texevents::handle_shape(&key, 0).expect("a layout");
    let hosted = Arc::new(crate::texevents::Hosted::for_test(Default::default(), key));
    hosted.set_sent(1);
    crate::texevents::handle_shows(handle, key, 0, shape, hosted);
    let mut words = [0u32; 16];
    for (at, word) in [(0, 28), (1, 4), (5, 1), (10, handle as u32), (11, (handle >> 32) as u32)] {
        words[at] = word;
    }
    let view = crate::descriptor::View::Placed(false, desc, words);
    let shown = || crate::texevents::lookup(&view).is_ok();
    assert!(shown());
    let mut list = super::super::super::held_tests::title_list();
    draw(at(&list));
    let before = said(N::Handles);
    crate::mips::release(handle);
    assert!(shown(), "a draw translated now gets no texture");
    assert_eq!(said(N::Handles), before + 1);
    give_all_back();
    assert!(shown());
    submitted(&[at(&list)]);
    list.thin.leave();
    give_until(|| !shown());
}

/// A buffer object, as `gbuf_create_resource` makes one.
fn buffer(start: usize, len: usize) -> Arc<crate::bufobj::Object> {
    use crate::bufobj;
    let object = bufobj::Object::new(start, len, 0, 0, bufobj::Heap::WcHeap, false, false);
    crate::shadow::register_object(object.clone());
    bufobj::created(&object);
    object
}

/// What the title's creation of a buffer tells the layer at its return,
/// before anything is registered.
fn created(start: usize, len: usize) {
    crate::wcheap::created(
        crate::wcheap::Resource { memory: start, len, bind: 0, mem_flags: 4 },
        false,
    );
}

/// A buffer released: its entry answers until the lists of that time have
/// ended, or the title makes another there.
#[test]
fn a_buffer_released_under_an_unfinished_list_is_still_found() {
    let _alone = alone();
    let _asks = Asks::new();
    let start = title_memory(1 << 16) as usize;
    let there = || crate::shadow::meets_registered(start, 4096);
    for anew in [false, true] {
        let _object = buffer(start, 4096);
        let mut list = super::super::super::held_tests::title_list();
        draw(at(&list));
        crate::wcheap::released(start, 0);
        assert!(there(), "no entry answers for the buffer a list still names");
        give_all_back();
        assert!(there());
        if anew {
            let before = said(N::Anew);
            created(start + 256, 64);
            assert!(!there(), "the old buffer answers for the new one's memory");
            assert_eq!(said(N::Anew), before + 1);
        }
        submitted(&[at(&list)]);
        list.thin.leave();
        give_until(|| !there());
    }
    // With no list unfinished it goes at once, as without the split.
    let _object = buffer(start, 4096);
    ASKS.set(false);
    crate::wcheap::released(start, 0);
    assert!(!there());
}

/// With a device: a draw of the lighting's names a buffer the title releases
/// and makes anew right after. Translated, it finds the first buffer's copy
/// (with the first buffer's bytes), and a draw after the second is made finds
/// the second's. The first draw is not even handed over at the release.
/// (To be run alone: a helper another device test has started takes the lists
/// and tells nothing.)
#[test]
#[ignore = "requires a D3D12 device"]
fn a_draw_finds_the_buffer_it_named_though_its_memory_has_the_next() {
    type Copies = Vec<Option<Arc<crate::shadow::Shadow>>>;
    static START: AtomicUsize = AtomicUsize::new(0);
    static FOUND: Mutex<Copies> = Mutex::new(Vec::new());
    let _alone = alone();
    let _asks = Asks::new();
    let _on = On::new();
    STREAM.set(Some(|s| {
        for _ in topologies(s) {
            held(&FOUND).push(crate::shadow::find(START.load(Relaxed) as u64, 256));
        }
    }));
    OPENED.set(Some(|_| {}));
    let start = title_memory(1 << 16) as usize;
    START.store(start, Relaxed);
    let object_of = |copy: &Option<Arc<crate::shadow::Shadow>>| copy.as_ref().and_then(|c| c.object().cloned());
    begin(0);
    let list = plain_list();
    reset(&list);
    // (Of the first no copy is made before the release.)
    let first = buffer(start, 4096);
    topology(&list, 1);
    draw_by_table(&list);
    crate::wcheap::released(start, 0);
    let late = said(N::AnewLate);
    created(start, 8192);
    let second = buffer(start, 8192);
    topology(&list, 2);
    draw_by_table(&list);
    close(&list);
    end();
    assert_eq!(submitted(&[at(&list)]).len(), 1);
    let found = std::mem::take(&mut *held(&FOUND));
    assert_eq!(found.len(), 2);
    assert!(object_of(&found[0]).is_some_and(|o| Arc::ptr_eq(&o, &first)), "the first draw reads something else");
    assert!(object_of(&found[1]).is_some_and(|o| Arc::ptr_eq(&o, &second)), "the second draw reads something else");
    assert_eq!(said(N::AnewLate), late);
    drop(list);
    crate::wcheap::released(start, 0);
    give_until(|| !crate::shadow::meets_registered(start, 8192));
    STREAM.set(None);
    OPENED.set(None);
}

/// With a device: the copy a draw binds is the same before and after the
/// release, and one released with no copy yet has one made then.
#[test]
#[ignore = "requires a D3D12 device"]
fn the_copy_a_draw_binds_is_the_same_before_and_after_the_release() {
    let _alone = alone();
    let _asks = Asks::new();
    let start = title_memory(1 << 16) as usize;
    let find = || crate::shadow::find(start as u64, 256);
    for asked_before in [true, false] {
        let object = buffer(start, 4096);
        let before = asked_before.then(|| find().unwrap());
        let mut list = super::super::super::held_tests::title_list();
        draw(at(&list));
        crate::wcheap::released(start, 0);
        let after = find().expect("a copy");
        assert!(before.is_none_or(|b| Arc::ptr_eq(&b, &after)), "the draw translated late binds something else");
        assert!(after.object().is_some_and(|o| Arc::ptr_eq(o, &object)));
        list.thin.leave();
        give_until(|| !crate::shadow::meets_registered(start, 4096));
    }
}

/// Memory used anew: whatever shares a byte with it leaves, wherever it
/// begins; nothing beside it does.
#[test]
fn whatever_shares_a_byte_with_the_new_leaves_first() {
    static LEFT: AtomicBool = AtomicBool::new(false);
    let _alone = alone();
    let _asks = Asks::new();
    const AT: u64 = 0x7_0000_0000;
    const MB: u64 = 1 << 20;
    for (new, len, goes) in [
        (AT + MB / 2, 0x1_0000, true),
        (AT - MB, 4 * MB, true),
        (AT - 1, 2, true),
        (AT + MB - 1, 1, true),
        (AT - 1, 1, false),
        (AT + MB, MB, false),
    ] {
        LEFT.store(false, SeqCst);
        let mut list = super::super::super::held_tests::title_list();
        draw(at(&list));
        keep_back(0x1000 as This, AT, MB, |_| LEFT.store(true, SeqCst), |_| 0);
        made_anew(new, || len);
        assert_eq!(LEFT.load(SeqCst), goes, "{new:#x} {len:#x}");
        list.thin.leave();
        give_until(|| !held(&BACK).back.iter().any(|b| matches!(b.what, What::Object { object: 0x1000, .. })));
    }
    // (Nothing kept back: the length is not worked out.)
    if BACK_COUNT.load(Acquire) == 0 {
        made_anew(AT, || unreachable!());
    }
}

/// A texture a call names and the title releases: the title is told 0, one it
/// makes at the address is alone there, and the first is freed once, when no
/// call names it any more.
#[test]
fn a_texture_a_call_named_is_told_gone_and_leaves_for_the_next() {
    let _alone = alone();
    let _asks = Asks::new();
    let address = title_memory(1 << 20);
    for anew in [true, false] {
        let texture = crate::resource::texture_for_test(address);
        assert_eq!(object::add_ref(texture), 2);
        let mut list = super::super::super::held_tests::title_list();
        list.thin.hold(texture);
        // (The title does not see it.)
        assert_eq!(object::add_ref(texture), 3);
        assert_eq!((release(texture), release(texture)), (2, 1));
        draw(at(&list));
        assert_eq!(release(texture), 0);
        assert_eq!(object_at(address), Some(ObjectAt::Created));
        let next = anew.then(|| crate::resource::texture_for_test(address));
        assert_eq!(textures_at(address).len(), 1);
        submitted(&[at(&list)]);
        list.thin.leave();
        if let Some(next) = next {
            give_until(|| held(&BACK).back.is_empty() && LET_GO_COUNT.load(Acquire) == 0);
            assert_eq!(textures_at(address).len(), 1, "the new one went with the old");
            release(next);
        }
        give_until(|| textures_at(address).is_empty());
    }
}

/// The same for an object that is no resource: freed with the last call that
/// names it.
#[test]
fn an_object_a_call_holds_is_freed_with_the_call() {
    let _alone = alone();
    #[repr(C)]
    struct Dropped(object::Object, Arc<AtomicBool>);
    impl Drop for Dropped {
        fn drop(&mut self) {
            self.1.store(true, SeqCst);
        }
    }
    extern "system" fn gives(this: This) -> u32 {
        object::release_boxed::<Dropped>(this)
    }
    static TABLE: object::Table<3> = object::Table([
        object::ignore as *const (),
        object::add_ref as *const (),
        gives as *const (),
    ]);
    let gone = Arc::new(AtomicBool::new(false));
    let this: This = Box::into_raw(Box::new(Dropped(object::Object::new(&TABLE), gone.clone()))).cast_const().cast();
    object::add_ref(this);
    assert!(object::is_ours(this));
    let mut objects = [Objects::default(), Objects::default()];
    for o in &mut objects {
        o.hold(this);
        o.hold(this);
    }
    assert_eq!(objects[0].0.len(), 1);
    assert_eq!(release(this), 0);
    let [one, two] = objects;
    drop(one);
    let_go();
    assert!(!gone.load(SeqCst), "freed while a call names it");
    drop(two);
    give_until(|| gone.load(SeqCst));
}

/// Kept back and read by several lists: freed once, after the last.
#[test]
fn a_resource_read_by_two_lists_goes_once_after_both() {
    let _alone = alone();
    let _asks = Asks::new();
    let address = title_memory(1 << 20);
    for turn in 0..50 {
        let texture = crate::resource::texture_for_test(address);
        let [mut one, mut two] = [(); 2].map(|()| super::super::super::held_tests::title_list());
        draw(at(&one));
        draw(at(&two));
        assert_eq!(release(texture), 0);
        submitted(&[at(&one)]);
        one.thin.leave();
        give_back();
        assert_eq!(object_at(address), Some(ObjectAt::Created), "turn {turn}");
        // (Let go of, not submitted.)
        two.thin.leave();
        give_until(|| object_at(address).is_none());
    }
}

/// Lists reset without a submission while a helper is in them: when the reset
/// returns no thread is in their calls, and nothing stays under way, in line
/// or kept back.
#[test]
fn lists_let_go_of_in_the_middle_leave_nothing() {
    static IN: AtomicBool = AtomicBool::new(false);
    let _alone = alone();
    let _asks = Asks::new();
    let before = UNDER_WAY.load(SeqCst);
    let mut late = 0;
    {
        let _on = On::new();
        let _helpers = Helpers::new(1, |_| {
            IN.store(true, SeqCst);
            let from = Instant::now();
            while from.elapsed() < Duration::from_micros(100) {
                std::hint::spin_loop();
            }
            IN.store(false, SeqCst);
        });
        let list = plain_list();
        for turn in 0..2000u32 {
            begin(0);
            reset(&list);
            late += u32::from(IN.load(SeqCst));
            for i in 0..(turn % 700) {
                topology(&list, i);
            }
            end();
        }
        drop(list);
    }
    // (A helper that has lost its processor for 20 ms is not waited for.)
    assert!(late < 20, "after {late} of 2000 resets a thread was still in the calls");
    let from = Instant::now();
    while UNDER_WAY.load(SeqCst) != before || !held(&LINE).is_empty() {
        assert!(from.elapsed() < Duration::from_secs(20), "{} under way", UNDER_WAY.load(SeqCst));
        std::thread::yield_now();
    }
    give_until(|| held(&BACK).back.is_empty());
}
