//! Layer-owned compaction of prebuilt (rehydrated) bottom-level acceleration
//! structures (`LARP_RT_OWN_COMPACTION`, default on for discrete NVIDIA GPUs).
//!
//! Static rehydrated BLASes are initially allocated at `ResultDataMaxSizeInBytes`
//! inside pooled [`super::Lease`] slabs; their compacted size reported via
//! `POSTBUILD_INFO_COMPACTED_SIZE` is typically ~40-55% smaller. Compacting them
//! asynchronously on the GPU reduces both static RT BVH VRAM and L2 cache
//! pressure during ray traversal (NVIDIA DXR Compaction best practice).
//!
//! Adapted from `larp-more-better` v0.6.3 / `funk-larp` (GPL-3.0-or-later):
//! - Uses an atomic per-`Lease` [`Use`] state machine (`NEW` -> `REBUILT` vs
//!   `COPIED`) so a lease is never both rebuilt in place and copied as a
//!   compaction source (eliminating the `COMPACT_PENDING` overwrite race).
//! - Explicitly skips top-level, updatable, OMM-linked, and title-allocated
//!   structures so Hardware OMM linkage and title-owned compaction are untouched.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use windows::Win32::Graphics::Direct3D12::{
    D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE_CLONE, D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE_COMPACT,
    ID3D12GraphicsCommandList4,
};

use super::{Lease, PostBuild, Structure, map, map_read, put};
use crate::host::{HostList, host};

/// Whether `LARP_RT_OWN_COMPACTION` enables compaction given platform `default`.
fn asked(value: Option<&str>, default: bool) -> bool {
    match value.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("1" | "on" | "true" | "yes") => true,
        Some("0" | "off" | "false" | "no") => false,
        _ => default,
    }
}

/// Default policy: enabled on native discrete NVIDIA GPUs, disabled on AMD and
/// Wine (where AMD/vkd3d drivers can hang on layer-driven compaction copies).
fn default_for(discrete_nvidia: bool, amd: bool, wine: bool) -> bool {
    discrete_nvidia && !amd && !wine
}

pub(super) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    if let Some(&on) = ON.get() {
        return on;
    }
    let Some(host) = host() else { return false };
    *ON.get_or_init(|| {
        let default = default_for(host.is_discrete_nvidia(), host.is_amd(), crate::host::on_wine());
        let on = asked(std::env::var("LARP_RT_OWN_COMPACTION").ok().as_deref(), default);
        tracing::info!(
            on,
            default,
            "host ray tracing: prebuilt BLAS compaction (LARP_RT_OWN_COMPACTION)"
        );
        on
    })
}

/// `LARP_RT_COMPACT_CLONE=1`: the same copies, made in clone mode at the
/// source's full size instead of compact mode, so nothing is saved. A
/// diagnostic, as NVIDIA's "Tips: Acceleration Structure Compaction" advises
/// for crashes or corruption after adding compaction: if a hang stays with
/// clone copies, the compacted layout is not the cause; if it goes, it is.
/// Off by default.
fn clone_asked() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = asked(std::env::var("LARP_RT_COMPACT_CLONE").ok().as_deref(), false);
        if on {
            tracing::info!("host ray tracing: prebuilt BLAS copies made in clone mode, nothing compacted (LARP_RT_COMPACT_CLONE)");
        }
        on
    })
}

/// Exclusive ownership transition for a [`Lease`]'s bytes after its initial build:
/// either rebuilt in place or copied as a compaction source, never both.
pub(super) struct Use(AtomicU8);

impl Use {
    const NEW: u8 = 0;
    const REBUILT: u8 = 1;
    const COPIED: u8 = 2;

    pub(super) const fn new() -> Use {
        Use(AtomicU8::new(Self::NEW))
    }

    /// Claims the lease for an in-place rebuild; returns `false` if a compaction
    /// copy has already claimed it (caller must allocate a fresh lease instead).
    pub(super) fn rebuild(&self) -> bool {
        match self.0.compare_exchange(Self::NEW, Self::REBUILT, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => true,
            Err(now) => now == Self::REBUILT,
        }
    }

    /// Claims the lease as a compaction source; prevents future in-place rebuilds.
    fn copy(&self) -> bool {
        self.0.compare_exchange(Self::NEW, Self::COPIED, Ordering::AcqRel, Ordering::Acquire).is_ok()
    }

    /// Releases a compaction claim if the copy was aborted before mapping.
    fn give_up(&self) {
        let _ = self.0.compare_exchange(Self::COPIED, Self::NEW, Ordering::AcqRel, Ordering::Acquire);
    }
}

/// A prebuilt BLAS candidate recorded by a rehydrate pass.
pub(super) struct Built {
    dest: u64,
    lease: Weak<Lease>,
    size: (Arc<PostBuild>, u32),
}

impl Built {
    pub(super) fn of(dest: u64, s: &Structure) -> Option<Built> {
        let lease = s.lease.as_ref().filter(|_| can(s))?;
        Some(Built { dest, lease: Arc::downgrade(lease), size: s.compacted.clone()? })
    }
}

/// Only static, non-updatable, non-OMM-linked, lease-backed BLASes are compacted.
fn can(s: &Structure) -> bool {
    !s.top
        && !s.updatable
        && s.compactable
        && s.updated.is_none()
        && s.omm_arrays.iter().all(|&a| a == 0)
        && s.omms.is_none()
        && s.lease.is_some()
}

fn is_build(s: &Structure, lease: &Arc<Lease>, size: &(Arc<PostBuild>, u32)) -> bool {
    s.lease.as_ref().is_some_and(|l| Arc::ptr_eq(l, lease))
        && s.compacted.as_ref().is_some_and(|c| Arc::ptr_eq(&c.0, &size.0) && c.1 == size.1)
}

struct Copy {
    dest: u64,
    from: Arc<Lease>,
    size: (Arc<PostBuild>, u32),
    to: Arc<Lease>,
    bytes: u64,
    placed: AtomicBool,
}

impl Copy {
    fn is_of(&self, s: &Structure) -> bool {
        can(s) && is_build(s, &self.from, &self.size)
    }

    fn place(&self, m: &mut BTreeMap<u64, Structure>) -> bool {
        if !m.get(&self.dest).is_some_and(|s| self.is_of(s)) {
            return false;
        }
        let Some(old) = m.remove(&self.dest) else { return false };
        self.placed.store(true, Ordering::Release);
        put(
            m,
            self.dest,
            Structure {
                resource: self.to.resource.clone(),
                gpu: self.to.gpu,
                size: self.bytes,
                lease: Some(self.to.clone()),
                compactable: false,
                compacted: None,
                ..old
            },
        );
        true
    }
}

impl Drop for Copy {
    fn drop(&mut self) {
        if !*self.placed.get_mut() {
            self.from.used.give_up();
        }
    }
}

struct Waiting {
    ready: Vec<Built>,
    copied: Vec<Arc<Copy>>,
    at: u64,
}

static WAITING: Mutex<Waiting> = Mutex::new(Waiting { ready: Vec::new(), copied: Vec::new(), at: 0 });
static WAITING_N: AtomicU64 = AtomicU64::new(0);

fn waiting<R>(f: impl FnOnce(&mut Waiting) -> R) -> R {
    let mut w = WAITING.lock().unwrap_or_else(|e| e.into_inner());
    let r = f(&mut w);
    WAITING_N.store((w.ready.len() + w.copied.len()) as u64, Ordering::Release);
    r
}

struct BuildsRun(Option<Vec<Built>>);

impl Drop for BuildsRun {
    fn drop(&mut self) {
        if let Some(mut built) = self.0.take() {
            waiting(|w| w.ready.append(&mut built));
        }
    }
}

struct CopiesRun(Vec<Arc<Copy>>);

impl Drop for CopiesRun {
    fn drop(&mut self) {
        waiting(|w| w.copied.append(&mut self.0));
    }
}

/// Defers `built` candidates until their GPU build submission retires.
pub(super) fn built(l: &HostList, built: Vec<Built>) {
    if built.is_empty() {
        return;
    }
    let built = Mutex::new(Some(built));
    l.defer_host(move || {
        if let Some(built) = built.lock().unwrap_or_else(|e| e.into_inner()).take() {
            crate::host::retire(BuildsRun(Some(built)));
        }
    });
}

/// `[compacted_count, bytes_before, bytes_after, discarded_copies]`.
pub(super) static DONE: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// Swaps completed compacted BLAS copies into the live `MAP`.
pub(super) fn settle() {
    if WAITING_N.load(Ordering::Acquire) == 0 {
        return;
    }
    let copied = waiting(|w| std::mem::take(&mut w.copied));
    if copied.is_empty() {
        return;
    }
    {
        let mut m = map();
        let Some(m) = m.as_mut() else { return };
        for c in &copied {
            if c.place(m) {
                DONE[0].fetch_add(1, Ordering::Relaxed);
                DONE[1].fetch_add(c.from.len, Ordering::Relaxed);
                DONE[2].fetch_add(c.to.len, Ordering::Relaxed);
            } else {
                DONE[3].fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    drop(copied);
}

const EVERY: u64 = 4;
const MOST_COPIES: usize = 64;
const MOST_BYTES: u64 = 16 << 20;

/// Worth compacting if at least 10% and >= 1 KiB are reclaimed.
fn worth(len: u64, bytes: u64) -> bool {
    let to = bytes.next_multiple_of(256);
    bytes != 0 && to < len && len - to >= (len / 10).max(1024)
}

/// Records GPU compaction copies for retired prebuilt BLASes right ahead of the
/// trailing UAV barrier of `record_jobs`.
pub(super) fn record(l: &HostList, l4: &ID3D12GraphicsCommandList4) {
    if WAITING_N.load(Ordering::Acquire) == 0 || !enabled() {
        return;
    }
    let now = crate::frame::current();
    let ready = waiting(|w| {
        if w.ready.is_empty() || now.wrapping_sub(w.at) < EVERY {
            return Vec::new();
        }
        w.at = now;
        let most = w.ready.len().min(MOST_COPIES);
        w.ready.drain(..most).collect()
    });
    let mut later: Vec<Built> = Vec::new();
    let mut copies: Vec<Arc<Copy>> = Vec::new();
    let mut bytes = 0;
    for b in ready {
        let Some(from) = b.lease.upgrade() else { continue };
        let stands = map_read()
            .as_ref()
            .and_then(|m| m.get(&b.dest))
            .is_some_and(|s| can(s) && is_build(s, &from, &b.size));
        let clone = clone_asked();
        let compacted = if clone { from.len } else { Structure::qword(&b.size) };
        if !stands || (!clone && !worth(from.len, compacted)) {
            continue;
        }
        if bytes + from.len > MOST_BYTES && bytes != 0 {
            later.push(b);
            continue;
        }
        if !from.used.copy() {
            continue;
        }
        let Some(to) = Lease::take(compacted) else {
            from.used.give_up();
            continue;
        };
        bytes += from.len;
        copies.push(Arc::new(Copy {
            dest: b.dest,
            from,
            size: b.size,
            to: Arc::new(to),
            bytes: compacted,
            placed: AtomicBool::new(false),
        }));
    }
    if !later.is_empty() {
        waiting(|w| w.ready.append(&mut later));
    }
    if copies.is_empty() {
        return;
    }
    for c in &copies {
        #[cfg(not(feature = "diagnostics"))]
        l.note_program(|| format!("rt compact_blas [from={} to={}]", c.from.len, c.bytes));
        // SAFETY: an open list; source was built in a retired submission, destination is a
        // freshly allocated lease of at least `c.bytes`, and both are pinned via `l.hold`.
        unsafe {
            l4.CopyRaytracingAccelerationStructure(
                c.to.gpu,
                c.from.gpu,
                if clone_asked() {
                    D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE_CLONE
                } else {
                    D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE_COMPACT
                },
            );
        }
    }
    l.hold(Box::new(copies.clone()));
    l.defer_host(move || crate::host::retire(CopiesRun(copies.clone())));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_policy_targets_native_discrete_nvidia_only() {
        assert!(default_for(true, false, false));
        assert!(!default_for(false, true, false));
        assert!(!default_for(true, false, true));
        assert!(!default_for(false, false, false));
        for default in [false, true] {
            assert_eq!(asked(None, default), default);
            assert_eq!(asked(Some("invalid"), default), default);
            assert!(asked(Some(" 1 "), default));
            assert!(asked(Some("ON"), default));
            assert!(!asked(Some("0"), default));
            assert!(!asked(Some("off"), default));
        }
    }

    #[test]
    fn use_state_prevents_concurrent_rebuild_and_compaction() {
        let u1 = Use::new();
        assert!(u1.rebuild());
        assert!(u1.rebuild());
        assert!(!u1.copy());

        let u2 = Use::new();
        assert!(u2.copy());
        assert!(!u2.rebuild());
        assert!(!u2.copy());
        u2.give_up();
        assert!(u2.rebuild());
    }

    #[test]
    fn worth_requires_meaningful_savings() {
        assert!(!worth(4096, 0));
        assert!(!worth(4096, 4096));
        assert!(!worth(4096, 3584)); // 512 B < 1 KiB
        assert!(worth(4096, 2048));
        assert!(!worth(100_000, 95_000)); // < 10%
        assert!(worth(100_000, 50_000));
    }
}
