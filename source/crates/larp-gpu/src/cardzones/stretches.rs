//! Every timed stretch of the card's work by itself (`LARP_CARD_TIMES_RAW`),
//! for laying beside another tool's reading of the card, such as the counters
//! NVIDIA Nsight Systems samples: sums a frame cannot say which work a dip in
//! a counter belongs to.
//!
//! `card-stretches.tsv` in the run's data folder (`LARP_DATA_DIR`, else beside
//! the log) holds three kinds of rows:
//!
//! - `N`, number, name: a kind of work, before its first use;
//! - `C`, queue, the queue's clock, the processor's counter as it stood then,
//!   the queue's ticks a second, the counter's: once a second and queue;
//! - `S`, queue, the list's first timestamp, then for each stretch the ticks
//!   since the one before began and the number of its name, and last the ticks
//!   to the list's end.

use super::Mark;
use std::collections::HashMap;
use std::fmt::Write;
use std::sync::mpsc::Sender;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

/// The names given numbers so far, and when each queue's clock was last said.
#[derive(Default)]
struct Said {
    names: HashMap<String, usize>,
    clocks: [Option<Instant>; super::QUEUES],
}

static SAID: OnceLock<Mutex<Said>> = OnceLock::new();

/// Where rows go, unless `LARP_CARD_TIMES_RAW` is off or the file cannot be
/// made.
fn to() -> Option<&'static Sender<String>> {
    static FILE: OnceLock<Option<Sender<String>>> = OnceLock::new();
    FILE.get_or_init(|| {
        if !larp_core::switch::on("LARP_CARD_TIMES_RAW") {
            return None;
        }
        super::rows_file("LARP_CARD_TIMES_RAW", "card-stretches.tsv")
    })
    .as_ref()
}

/// A landed list's stretches, with the timestamps the card took for them.
pub(super) fn landed(queue: usize, marks: &[Mark], t: &[u64]) {
    let Some(to) = to() else {
        return;
    };
    let mut said = SAID.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    let mut text = String::with_capacity(marks.len() * 12 + 64);
    if said.clocks[queue].is_none_or(|at| at.elapsed().as_secs() >= 1)
        && let Some(c) = crate::host::host().and_then(|h| h.queue_clocks(queue))
    {
        said.clocks[queue] = Some(Instant::now());
        let _ = writeln!(text, "C\t{queue}\t{}\t{}\t{}\t{}", c.card, c.ours, c.hz, c.ours_hz);
    }
    rows(&mut said.names, queue, marks.iter().map(|m| m.name.as_ref()), t, &mut text);
    let _ = to.send(text);
}

/// The rows of one list: names not seen before, then its stretches.
fn rows<'a>(names: &mut HashMap<String, usize>, queue: usize, marks: impl Iterator<Item = &'a str>, t: &[u64], text: &mut String) {
    let mut row = format!("S\t{queue}\t{}", t[0]);
    let mut last = t[0];
    let mut n = 0;
    for name in marks {
        let number = match names.get(name) {
            Some(&number) => number,
            None => {
                let number = names.len();
                names.insert(name.to_owned(), number);
                let _ = writeln!(text, "N\t{number}\t{}", name.replace(['\t', '\n', '\r'], " "));
                number
            }
        };
        let _ = write!(row, "\t{} {number}", t[n].saturating_sub(last));
        last = last.max(t[n]);
        n += 1;
    }
    let _ = writeln!(text, "{row}\t{}", t[n].saturating_sub(last));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_said_once_and_every_stretch_by_its_number() {
        let mut names = HashMap::new();
        let mut text = String::new();
        rows(&mut names, 0, ["a", "b\tc", "a"].into_iter(), &[100, 105, 112, 120], &mut text);
        assert_eq!(text, "N\t0\ta\nN\t1\tb c\nS\t0\t100\t0 0\t5 1\t7 0\t8\n");
        text.clear();
        rows(&mut names, 1, ["b\tc"].into_iter(), &[7, 9], &mut text);
        assert_eq!(text, "S\t1\t7\t0 1\t2\n");
    }

    #[test]
    fn a_timestamp_before_the_last_one_takes_no_time() {
        let mut text = String::new();
        rows(&mut HashMap::new(), 0, ["a", "b"].into_iter(), &[50, 40, 60], &mut text);
        assert_eq!(text, "N\t0\ta\nN\t1\tb\nS\t0\t50\t0 0\t0 1\t10\n");
    }
}
