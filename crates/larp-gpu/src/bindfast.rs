//! `LARP_BIND_FAST=1` (off): a bind that changes the host list's pipeline
//! back to one the list already had skips the list's keep of it. From
//! DropItLikeItsHot (larp-dilih 1.2.4.2, GPL-3.0).
//!
//! At every change of pipeline the bind has the list keep the pipeline and
//! its root signature (`HostList::keep_pair`: a lock and set inserts). The
//! name note (`HostList::used_pipeline`) is already once per list here
//! (`crate::draw`'s `should_note_pipeline`); the keep is once per list
//! too in effect: the second time it changes nothing. [`Noted`] remembers, per
//! list, which pipeline, root signature and name it was told already, so a
//! list that goes back and forth between pipelines does the three once
//! each.
//!
//! The same as without it: the list's names and kept objects are only ever
//! added to until its reset, which gives it a new number (`HostList::id`),
//! and a new number empties [`Noted`]. A pipeline and root signature the
//! list keeps cannot be released before that reset, so their addresses
//! name them while it lasts; the name is compared whole.

use std::sync::OnceLock;

use crate::host::FastMap;

/// Whether `LARP_BIND_FAST=1` (asked once).
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var_os("LARP_BIND_FAST").is_some_and(|v| v == "1");
        if on {
            tracing::info!("draw: a list's notes of a pipeline it had already skipped (LARP_BIND_FAST=1)");
        }
        on
    })
}

/// The pipelines (with root signature and name) one host list was told of
/// since its reset.
#[derive(Default)]
pub(crate) struct Noted {
    list: u64,
    told: FastMap<(usize, usize), Box<str>>,
}

impl Noted {
    /// Whether list number `list` must be told of pipeline `pso` with root
    /// signature `root` named `name`: not if it was, under this number.
    pub(crate) fn first(&mut self, list: u64, pso: usize, root: usize, name: &str) -> bool {
        if self.list != list {
            self.told.clear();
            self.list = list;
        }
        match self.told.get(&(pso, root)) {
            Some(told) if **told == *name => false,
            _ => {
                self.told.insert((pso, root), name.into());
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeSet, HashSet};

    #[test]
    fn once_per_list_and_pipeline() {
        let mut n = Noted::default();
        assert!(n.first(7, 0x100, 0x200, "a"));
        assert!(!n.first(7, 0x100, 0x200, "a"));
        // Another pipeline, root signature or name misses.
        assert!(n.first(7, 0x101, 0x200, "a"));
        assert!(n.first(7, 0x100, 0x201, "a"));
        assert!(n.first(7, 0x100, 0x200, "b"));
        // A new list number (a reset) misses everything.
        assert!(n.first(8, 0x101, 0x200, "a"));
        assert!(n.first(8, 0x100, 0x201, "a"));
        assert!(!n.first(8, 0x101, 0x200, "a"));
        // And back: list 7's number is gone.
        assert!(n.first(7, 0x101, 0x200, "a"));
    }

    /// What a list ends up with (names, kept objects) for a sequence of
    /// binds is the same with and without the skip: the old path tells the
    /// list at every change of pipeline, the new one only where `first`.
    #[test]
    fn same_notes_as_every_change() {
        struct Rng(u64);
        impl Rng {
            fn below(&mut self, n: u64) -> u64 {
                self.0 ^= self.0 << 13;
                self.0 ^= self.0 >> 7;
                self.0 ^= self.0 << 17;
                self.0 % n
            }
        }
        #[derive(Default)]
        struct List {
            names: BTreeSet<String>,
            kept: HashSet<usize>,
        }
        impl List {
            fn tell(&mut self, pso: usize, root: usize, name: &str) {
                self.names.insert(name.to_owned());
                self.kept.insert(pso);
                self.kept.insert(root);
            }
        }
        let mut rng = Rng(0x1357_9BDF);
        let mut noted = Noted::default();
        let (mut old, mut new) = (List::default(), List::default());
        let mut fewer = 0;
        let mut list = 1;
        let mut host_pipeline = 0;
        for _ in 0..20_000 {
            if rng.below(500) == 0 {
                // A reset: the list's notes go, with a new number.
                (old, new, list, host_pipeline) = (List::default(), List::default(), list + 1, 0);
            }
            // A few pipelines, some sharing a pipeline object or root under another name.
            let k = rng.below(12) as usize;
            let (pso, root, name) = (0x1000 + (k % 9) * 64, 0x9000 + (k % 4) * 64, format!("pipeline {}", k % 10));
            if host_pipeline == pso {
                continue;
            }
            host_pipeline = pso;
            old.tell(pso, root, &name);
            if noted.first(list, pso, root, &name) {
                new.tell(pso, root, &name);
            } else {
                fewer += 1;
            }
            assert_eq!((&old.names, &old.kept), (&new.names, &new.kept));
        }
        assert!(fewer > 1000, "the skip took {fewer}");
    }
}
