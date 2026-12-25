//! Environment-variable feature flags for GPU CPU-overhead optimizations.
//! Every optimization defaults to ON; set `<FLAG>=0` or `<FLAG>=off` to
//! disable it for A/B testing without rebuilding. Each says its state once,
//! at info level.

use std::sync::OnceLock;

#[inline]
pub(crate) fn env_bool(cell: &OnceLock<bool>, var: &str, label: &str) -> bool {
    *cell.get_or_init(|| {
        let on = flag_on(std::env::var_os(var).as_deref());
        tracing::info!(on, "perf: {label} ({var})");
        on
    })
}

/// Whether a flag's value leaves its optimization on: unset, or anything but
/// `0` / `off`. The value is trimmed first: `set LARP_OPT_COPY_BATCH=0 ` in a
/// `.cmd` keeps the space, and the switch must still turn the path off.
fn flag_on(value: Option<&std::ffi::OsStr>) -> bool {
    value
        .and_then(|v| v.to_str())
        .map(str::trim)
        .is_none_or(|v| v != "0" && !v.eq_ignore_ascii_case("off"))
}

/// `LARP_OVERLAY_OFF_PRESENT` (on unless `0`/`off`): the performance panel
/// is made and drawn into a picture on a thread of its own
/// (`crate::overlay::off_present`); the present takes the last finished
/// picture and never waits for one. Off, both run on the present (about
/// 15 ms at each refresh at 4K). For A/B runs.
#[inline]
pub(crate) fn overlay_off_present() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_OVERLAY_OFF_PRESENT", "overlay: the panel made and drawn off the present")
}

/// `LARP_KEPT_EMPTY_AT_RESET` (on unless `0`/`off`): the kept-mips store
/// is emptied when the title resets its frame (`crate::dlss::resetting`),
/// so the rebuild's new render targets land with headroom under the
/// card's budget (#2784).
#[inline]
pub(crate) fn kept_empty_at_reset() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_KEPT_EMPTY_AT_RESET", "kept mips emptied at the title's frame reset")
}

/// `LARP_KEEP_LAST_COMPLETE` (off unless `1`/`on`): a streamed mip change
/// replaces the handle's texture only whole: none of its reads failed, every
/// piece it brings was uploaded, every level it keeps can be copied from the
/// texture shown, and the host could make its texture. Otherwise the handle
/// keeps showing its last complete texture (#403). A handle's first texture
/// also waits for its copies, and the slots made before it are made again at
/// that drain. Off: the rules before #403 (a change publishes with what it
/// has).
pub(crate) fn keep_last_complete() -> bool {
    #[cfg(test)]
    match KEEP_LAST_COMPLETE_TEST.load(std::sync::atomic::Ordering::Relaxed) {
        1 => return false,
        2 => return true,
        _ => {}
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var("LARP_KEEP_LAST_COMPLETE")
            .ok()
            .map(|v| v.trim().to_ascii_lowercase())
            .is_some_and(|v| v == "1" || v == "on");
        tracing::info!(on, "mips: keep the last complete texture (LARP_KEEP_LAST_COMPLETE)");
        on
    })
}

/// Tests: 0 reads the variable, 1 forces [`keep_last_complete`] off, 2 on.
#[cfg(test)]
pub(crate) static KEEP_LAST_COMPLETE_TEST: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

#[inline]
pub(crate) fn fast_heap_tables() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_FAST_HEAP_TABLES", "fast heap table cache")
}

#[inline]
pub(crate) fn opt_copy_batch() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_OPT_COPY_BATCH", "copy-upload batching & coalescing")
}

/// `LARP_RT_OMM_STREAM_HDR` (on unless `0`/`off`): enables mesh/bindless
/// `STREAM_HEADER` OMM source extraction and compute-UAV range tracking.
#[inline]
pub(crate) fn rt_omm_stream_hdr() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_RT_OMM_STREAM_HDR", "OMM mesh stream-header capture")
}

/// `LARP_DIRECT_TABLE` (on unless `0`/`off`): a table keeps where its direct
/// constants read (`crate::draw`'s `DirectAnswers`).
#[inline]
pub(crate) fn direct_table() -> bool {
    #[cfg(test)]
    if let Some(on) = DIRECT_TABLE_TEST.get() {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_DIRECT_TABLE", "a table's answers for its direct constants")
}

/// `LARP_PIECE_ROOM` (on unless `0`/`off`): a buffer of pieces says how wide it
/// is (`crate::shadow::Shadow::pieces`), so what lies in it is read there.
/// `0`: it says 0 bytes, as before 1.3.60.
#[inline]
pub(crate) fn piece_room() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_PIECE_ROOM", "the width of a buffer of pieces")
}

#[cfg(test)]
thread_local! {
    /// Tests: [`direct_table`]'s answer on this thread, if set.
    pub(crate) static DIRECT_TABLE_TEST: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// The shorter walk of a table's entries (`crate::draw`'s `State::stand` and
/// `list_entry`), by its parts: [`AHEAD`] with `LARP_LIST_AHEAD`, [`KEYED`]
/// with `LARP_LIST_WALK` (each on unless `0`/`off`).
#[inline]
pub(crate) fn list_walk() -> u8 {
    #[cfg(test)]
    if let Some(parts) = LIST_WALK_TEST.get() {
        return parts;
    }
    static KEY: OnceLock<bool> = OnceLock::new();
    static NEAR: OnceLock<bool> = OnceLock::new();
    let key = env_bool(&KEY, "LARP_LIST_WALK", "the shorter walk of a table's entries");
    let near = env_bool(&NEAR, "LARP_LIST_AHEAD", "a table's changed views fetched before its walk");
    u8::from(near) * AHEAD | u8::from(key) * KEYED
}

/// Of [`list_walk`]: a build fetches the kept views its changed records name
/// before it walks them.
pub(crate) const AHEAD: u8 = 1;
/// An entry the stage does not read takes its slot from the kept view's key.
pub(crate) const KEYED: u8 = 2;

#[cfg(test)]
thread_local! {
    /// Tests: [`list_walk`]'s answer on this thread, if set.
    pub(crate) static LIST_WALK_TEST: std::cell::Cell<Option<u8>> = const { std::cell::Cell::new(None) };
}

#[inline]
pub(crate) fn opt_view_mirror() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_OPT_VIEW_MIRROR", "descriptor view mirror fast path")
}

#[inline]
pub(crate) fn opt_list_reuse() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_OPT_LIST_REUSE", "command-list reset/recycle fast path")
}

#[inline]
pub(crate) fn opt_release_held() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(
        &ON,
        "LARP_OPT_RELEASE_HELD",
        "non-blocking release_held + bounded COM reaper",
    )
}

/// Whether to install the title's native fence wait detour on supported builds.
pub fn opt_fence_wait() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_OPT_FENCE_WAIT", "title fence wait")
}

#[inline]
pub(crate) fn opt_skip_untouched_lists() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(
        &ON,
        "LARP_OPT_SKIP_UNTOUCHED_LISTS",
        "skip submitting untouched title command lists",
    )
}

/// `LARP_OPT_RECORD_PRIORITY` (opt-in, unlike the flags above): 1 (`1` or
/// `on`) raises the title's recording threads to `THREAD_PRIORITY_HIGHEST`
/// (`crate::list`'s `recording_priority`); 2 (`ab`) switches that at every
/// frame-rate line, for a measurement in one run; 0 (unset or anything
/// else) leaves them as the title made them.
pub(crate) fn opt_record_priority() -> u8 {
    *RECORD_PRIORITY.get_or_init(|| {
        let mode = record_priority_mode(std::env::var("LARP_OPT_RECORD_PRIORITY").ok().as_deref());
        tracing::info!(mode, "perf: title recording threads at HIGHEST priority (LARP_OPT_RECORD_PRIORITY)");
        mode
    })
}

/// [`opt_record_priority`]'s mode, read once.
static RECORD_PRIORITY: OnceLock<u8> = OnceLock::new();

/// [`opt_record_priority`]'s mode if it has been read (at the first reset of
/// a title list), else 0, without reading it: a report line asks this and
/// says nothing of the setting before the title has recorded anything.
pub(crate) fn record_priority_if_read() -> u8 {
    RECORD_PRIORITY.get().copied().unwrap_or(0)
}

/// The mode a value of `LARP_OPT_RECORD_PRIORITY` asks for: see
/// [`opt_record_priority`].
fn record_priority_mode(value: Option<&str>) -> u8 {
    match value.map(str::trim) {
        Some(v) if v == "1" || v.eq_ignore_ascii_case("on") => 1,
        Some(v) if v.eq_ignore_ascii_case("ab") => 2,
        _ => 0,
    }
}

/// Whether an opt-in flag is explicitly enabled: trimmed value is set and not
/// `0` / `off` / `false` / `no` / empty.
fn flag_opt_in(value: Option<&std::ffi::OsStr>) -> bool {
    value
        .and_then(|v| v.to_str())
        .map(str::trim)
        .is_some_and(|v| {
            !v.is_empty()
                && v != "0"
                && !v.eq_ignore_ascii_case("off")
                && !v.eq_ignore_ascii_case("false")
                && !v.eq_ignore_ascii_case("no")
        })
}

#[inline]
fn opt_heap_scatter_for(on_wine: bool, value: Option<&std::ffi::OsStr>) -> bool {
    on_wine && flag_opt_in(value)
}

/// The fed heap's copies as one compute scatter (`crate::heapscatter`)
/// instead of a `CopyBufferRegion` call each. Opt-in (`LARP_OPT_HEAP_SCATTER=1`,
/// default off) and gated to Wine/Proton (`on_wine()`) because paired Windows
/// NVIDIA A/B showed a graphics-queue wait regression (`-15%` FPS), whereas
/// vkd3d-proton avoids ~9k `vkCmdCopyBuffer` calls per frame.
#[inline]
pub(crate) fn opt_heap_scatter() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let wine = crate::host::on_wine();
        let env_val = std::env::var_os("LARP_OPT_HEAP_SCATTER");
        let asked = flag_opt_in(env_val.as_deref());
        let on = opt_heap_scatter_for(wine, env_val.as_deref());
        if !wine && asked {
            tracing::info!(
                on,
                "perf: LARP_OPT_HEAP_SCATTER ignored on native Windows (gated to Wine/Proton via on_wine())"
            );
        } else if on {
            tracing::info!(
                on,
                "perf: fed heap copies as one compute scatter (LARP_OPT_HEAP_SCATTER, Wine/Proton opt-in)"
            );
        }
        on
    })
}

/// `LARP_UPLOAD_SINGLEFLIGHT` (on by default; `0` to disable): of the threads that find no upload arena with room
/// (`texevents::upload_then`), one makes it and the others wait for it, not each their own (a
/// burst of 12 to 14 heaps of 128 MiB, 1.6 s of `CreateHeap`, nearly all let go again).
#[inline]
pub(crate) fn upload_singleflight() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_UPLOAD_SINGLEFLIGHT", "one upload arena made at a time")
}

/// `LARP_UPLOAD_AHEAD` (on by default; `0` to disable): the next upload arena of `texevents` is made
/// by `crate::ahead`'s thread when the current one is three quarters used, and a heap of `crate::heaps`
/// for upload memory is made ahead when no other has a 32 MiB piece free; emptied ones are kept.
#[inline]
pub(crate) fn upload_ahead() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_UPLOAD_AHEAD", "upload memory made ahead and kept")
}

/// `LARP_COPIES_PLACED` (on by default; `0` to disable): the card's copies of buffer
/// objects (`Shadow::uploaded_copy`) are placed with other copies in heaps of
/// `crate::ownedslab`, made ahead by `crate::ahead`'s thread, instead of each
/// a committed buffer made resident at a title thread's bind; and no copy's
/// heap is made on the thread that places a copy.
#[inline]
pub(crate) fn copies_placed() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_COPIES_PLACED", "copies placed in heaps made ahead")
}

/// `LARP_COPIES_REUSE`: copies of memory the GPU owns of 1 MiB or less are
/// placed in the layer's reusable heaps (`crate::heaps`, as buffer objects'
/// copies are), their bytes zeroed on the copy queue ahead of the next
/// submission's lists, instead of bump-placed in heaps that never place a
/// range twice (`crate::ownedslab`). `0` places them as before 1.3.9.
#[inline]
pub(crate) fn copies_reuse() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_COPIES_REUSE", "owned copies in reusable heaps, zeroed on the card")
}

/// `LARP_IDLE_COPY_RECLAIM` (1.3.28): under memory pressure, buffer objects' copies held by
/// nothing and unasked for 10 s are let go, least recently asked for first, and made again
/// at their next use (`crate::shadow::let_go_idle_copies`). `0` keeps every copy until its
/// object is released.
#[inline]
pub(crate) fn idle_copy_reclaim() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_IDLE_COPY_RECLAIM", "idle buffer objects' copies let go under memory pressure")
}

/// `LARP_MIRRORED_SLABS` (1.3.27 switch; the placement is the tree's since 1.3.1, #5400's
/// shared pool): mirrored buffers (`crate::shadow`'s, the PC's memory) of 1 MiB or less are
/// placed in shared heaps of their own (`crate::ownedslab`), not each committed (a kernel call
/// of 1 to 3 ms on the render thread). `0` commits each.
#[inline]
pub(crate) fn mirrored_slabs() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_MIRRORED_SLABS", "mirrored buffers placed in shared heaps")
}

/// `LARP_TIGHT_COPIES` (1.3.27): buffer objects' uploaded copies are placed tight
/// (`crate::heaps::Kind::CardCopiesTight`, 256 bytes apart instead of 64 KiB) where the host
/// has D3D12's tight alignment (`crate::heaps::tight_copies`). In the 1.3.23 hour 21,335 copies
/// of about 18 KB each took a 64 KiB piece each: the title memory copies grew 1.2 to 2.2 GB.
/// `0` places them on 64 KiB as before.
#[inline]
pub(crate) fn tight_copies() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_TIGHT_COPIES", "buffer objects' copies placed tight")
}

#[cfg(test)]
mod tests {
    use super::{flag_on, flag_opt_in, opt_heap_scatter_for};
    use std::ffi::OsStr;

    #[test]
    fn unset_or_other_values_leave_the_optimization_on() {
        assert!(flag_on(None));
        assert!(flag_on(Some(OsStr::new("1"))));
        assert!(flag_on(Some(OsStr::new("on"))));
        assert!(flag_on(Some(OsStr::new(""))));
    }

    #[test]
    fn zero_or_off_turn_it_off_even_with_spaces() {
        for v in ["0", "off", "OFF", "Off", "0 ", " 0", "off ", "\t0\r\n"] {
            assert!(
                !flag_on(Some(OsStr::new(v))),
                "{v:?} should turn the flag off"
            );
        }
    }

    #[test]
    fn record_priority_is_opt_in() {
        use super::record_priority_mode;
        for (v, mode) in [
            (None, 0),
            (Some(""), 0),
            (Some("0"), 0),
            (Some("off"), 0),
            (Some("yes"), 0),
            (Some("1"), 1),
            (Some(" on "), 1),
            (Some("ON"), 1),
            (Some("ab"), 2),
            (Some("AB\r\n"), 2),
        ] {
            assert_eq!(record_priority_mode(v), mode, "{v:?}");
        }
    }

    #[test]
    fn opt_in_flags_default_off_and_require_explicit_enable() {
        assert!(!flag_opt_in(None));
        for v in ["", "  ", "0", "0 ", "off", "OFF", "false", "NO", "\t0\r\n"] {
            assert!(
                !flag_opt_in(Some(OsStr::new(v))),
                "{v:?} should leave opt-in flag off"
            );
        }
        for v in ["1", "1 ", " 1", "on", "ON", "true", "yes"] {
            assert!(
                flag_opt_in(Some(OsStr::new(v))),
                "{v:?} should enable opt-in flag"
            );
        }
    }

    #[test]
    fn opt_heap_scatter_is_gated_to_wine() {
        assert!(!opt_heap_scatter_for(false, None));
        assert!(!opt_heap_scatter_for(false, Some(OsStr::new("1"))));
        assert!(!opt_heap_scatter_for(false, Some(OsStr::new("on"))));
        assert!(!opt_heap_scatter_for(true, None));
        assert!(!opt_heap_scatter_for(true, Some(OsStr::new("0"))));
        assert!(!opt_heap_scatter_for(true, Some(OsStr::new("off"))));
        assert!(opt_heap_scatter_for(true, Some(OsStr::new("1"))));
        assert!(opt_heap_scatter_for(true, Some(OsStr::new("true"))));
    }
}
