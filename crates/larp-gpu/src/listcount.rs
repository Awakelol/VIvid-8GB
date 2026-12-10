//! `LARP_LIST_COUNT=1` (off by default): what the title's lists hold, by
//! kind, counted in a release build. Each call the title records into a
//! list is noted on the host list it goes to ([`note`]): work (draws,
//! dispatches, indirect executions, copies, clears, resolves, value writes),
//! barriers, waits for earlier work (pipeline sync 0x420, a global barrier),
//! or other (cache syncs that record nothing, queries). At each submission
//! every list it runs is put in one class ([`class`]): with work, the
//! layer's side work only (uploads, copies, holds: not
//! `HostList::untouched`), barriers only, other only, or empty; and the
//! submission's `ExecuteCommandLists` calls are counted ([`calls`]). One
//! info line with the frame line gives them per frame ([`report`]).
//!
//! What it is for: each list in a call and each call on the graphics queue
//! costs the card a stretch before it begins (card times). Lists that are
//! empty or hold barriers only could be skipped or folded into the next
//! one; this says how many there are before anything is changed.
//!
//! `LARP_SKIP_EMPTY_LISTS=1` (off by default until measured) leaves out of
//! its submission a title list that is empty by the same count: the title
//! recorded nothing into it (no work, barrier, wait, query or cache sync)
//! and the layer no side work (`HostList::untouched`). Nothing it would run
//! on the card is lost; its marks of the card's time are dropped with it.
//! Counted with this line, or every 30 reports without `LARP_LIST_COUNT`
//! ([`report`]).

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Kinds of calls a list records ([`note`]).
pub(crate) const WORK: usize = 0;
pub(crate) const BARRIER: usize = 1;
pub(crate) const WAIT: usize = 2;
pub(crate) const OTHER: usize = 3;
pub(crate) const KINDS: usize = 4;

/// Classes of a list at its submission ([`class`]).
const WITH_WORK: usize = 0;
const LAYER_ONLY: usize = 1;
const BARRIERS_ONLY: usize = 2;
const BARRIERS_WITH_WAIT: usize = 3;
const OTHER_ONLY: usize = 4;
const EMPTY: usize = 5;
const CLASSES: usize = 6;

/// `LARP_LIST_COUNT`, read once; said once when on.
#[inline]
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = parse(std::env::var("LARP_LIST_COUNT").ok().as_deref());
        if on {
            tracing::info!(
                "lists: LARP_LIST_COUNT=1 in effect: the title's lists counted by what they hold, one line per report"
            );
        }
        on
    })
}

fn parse(value: Option<&str>) -> bool {
    value.map(str::trim) == Some("1")
}

/// `LARP_SKIP_EMPTY_LISTS`, read once; said once.
#[inline]
pub(crate) fn skip_empty() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        // On unless set to 0 (bench: frames over 50 ms 9.2% -> 1.0%).
        let on = std::env::var("LARP_SKIP_EMPTY_LISTS").ok().as_deref().map(str::trim) != Some("0");
        tracing::info!(
            on,
            "lists: empty title lists left out of their submission (LARP_SKIP_EMPTY_LISTS)"
        );
        on
    })
}

/// Whether the title's calls are counted on its lists: for the line, for
/// leaving out empty lists or for folding lists of barriers only
/// (`crate::barrierfold`).
#[inline]
fn counting() -> bool {
    on() || skip_empty() || crate::barrierfold::on()
}

/// Whether a list that recorded `counts` (by kind), with the layer's side
/// work in it or not (`layer`), is empty: [`skip_empty`] leaves it out.
pub(crate) fn empty(counts: [u32; KINDS], layer: bool) -> bool {
    class(counts, layer) == EMPTY
}

/// Whether such a list holds barriers only, with no query or cache sync:
/// `crate::barrierfold` may leave it out.
pub(crate) fn barriers_only(counts: [u32; KINDS], layer: bool) -> bool {
    class(counts, layer) == BARRIERS_ONLY && counts[OTHER] == 0
}

/// Lists left out as empty since the last report, by host queue, and the
/// reports and frames since the last line without `LARP_LIST_COUNT`.
static SKIPPED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static SKIP_REPORTS: AtomicU64 = AtomicU64::new(0);
static SKIP_FRAMES: AtomicU64 = AtomicU64::new(0);

/// A submission to host queue `queue` left out an empty list.
pub(crate) fn skipped(queue: usize) {
    SKIPPED[queue.min(1)].fetch_add(1, Relaxed);
}

/// The title recorded a call of `kind` into the list `this` (its host list
/// now), when counting.
#[inline]
pub(crate) fn note(this: crate::object::This, kind: usize) {
    if counting()
        && let Some(list) = crate::list::host_list(this)
    {
        list.count_command(kind);
    }
}

/// The class of a list from what it recorded (`counts`, by kind) and
/// whether the layer recorded side work into it (`layer`).
fn class(counts: [u32; KINDS], layer: bool) -> usize {
    if counts[WORK] > 0 {
        WITH_WORK
    } else if layer {
        LAYER_ONLY
    } else if counts[WAIT] > 0 {
        BARRIERS_WITH_WAIT
    } else if counts[BARRIER] > 0 {
        BARRIERS_ONLY
    } else if counts[OTHER] > 0 {
        OTHER_ONLY
    } else {
        EMPTY
    }
}

/// Per host queue: lists by class, then the submissions' calls.
static COUNTS: [[AtomicU64; CLASSES + 1]; 2] =
    [const { [const { AtomicU64::new(0) }; CLASSES + 1] }; 2];

/// A submission to host queue `queue` runs a list that recorded `counts`
/// (by kind) with the layer's side work in it or not (`layer`).
pub(crate) fn submitted(queue: usize, counts: [u32; KINDS], layer: bool) {
    COUNTS[queue.min(1)][class(counts, layer)].fetch_add(1, Relaxed);
}

/// A submission to host queue `queue` made `n` `ExecuteCommandLists` calls.
pub(crate) fn calls(queue: usize, n: usize) {
    COUNTS[queue.min(1)][CLASSES].fetch_add(n as u64, Relaxed);
}

/// With the frame line, when counting: the lists and calls per frame since
/// the last report, by queue.
pub(crate) fn report(frames: f64) {
    if !on() {
        skip_report(frames);
        return;
    }
    let frames = frames.max(1.0);
    let mut short = [0.0f64; 3];
    let line: Vec<String> = (0..2)
        .map(|queue| {
            let c: [f64; CLASSES + 1] = std::array::from_fn(|i| COUNTS[queue][i].swap(0, Relaxed) as f64 / frames);
            short[0] += c[EMPTY];
            short[1] += c[BARRIERS_ONLY] + c[BARRIERS_WITH_WAIT];
            short[2] += c[WITH_WORK] + c[LAYER_ONLY] + c[OTHER_ONLY];
            let lists: f64 = c[..CLASSES].iter().sum();
            format!(
                "{} queue {lists:.1} lists in {:.1} calls: with work {:.1}, the layer's side work only {:.1}, barriers only \
                 {:.1}, barriers with a wait for earlier work {:.1}, queries or cache syncs only {:.1}, empty {:.1}",
                ["graphics", "compute"][queue],
                c[CLASSES],
                c[WITH_WORK],
                c[LAYER_ONLY],
                c[BARRIERS_ONLY],
                c[BARRIERS_WITH_WAIT],
                c[OTHER_ONLY],
                c[EMPTY],
            )
        })
        .collect();
    let left_out: [f64; 2] = std::array::from_fn(|q| SKIPPED[q].swap(0, Relaxed) as f64 / frames);
    tracing::info!(
        "lists per frame (LARP_LIST_COUNT): {}; in short, empty {:.1}, barriers only {:.1}, other {:.1}; left out as \
         empty (LARP_SKIP_EMPTY_LISTS) {:.1} on the graphics queue, {:.1} on the compute queue",
        line.join("; "),
        short[0],
        short[1],
        short[2],
        left_out[0],
        left_out[1],
    );
}

/// Without `LARP_LIST_COUNT`, with `LARP_SKIP_EMPTY_LISTS`: every 30
/// reports a line of the lists left out per frame.
fn skip_report(frames: f64) {
    if !skip_empty() {
        return;
    }
    SKIP_FRAMES.fetch_add(frames as u64, Relaxed);
    if SKIP_REPORTS.fetch_add(1, Relaxed) + 1 < 30 {
        return;
    }
    SKIP_REPORTS.store(0, Relaxed);
    let frames = SKIP_FRAMES.swap(0, Relaxed).max(1) as f64;
    let [graphics, compute] = [0, 1].map(|q| SKIPPED[q].swap(0, Relaxed) as f64 / frames);
    tracing::info!(
        "lists left out as empty (LARP_SKIP_EMPTY_LISTS), per frame over {frames} frames: {graphics:.2} on the \
         graphics queue, {compute:.2} on the compute queue"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counting_is_off_unless_asked() {
        assert!(!parse(None));
        assert!(!parse(Some("0")));
        assert!(!parse(Some("on")));
        assert!(parse(Some("1")));
        assert!(parse(Some(" 1 ")));
    }

    #[test]
    fn only_a_list_with_nothing_in_it_is_empty() {
        assert!(empty([0; KINDS], false));
        assert!(!empty([0; KINDS], true));
        for kind in 0..KINDS {
            let counts: [u32; KINDS] = std::array::from_fn(|i| u32::from(i == kind));
            assert!(
                !empty(counts, false),
                "a list with a call of kind {kind} is not empty"
            );
        }
    }

    #[test]
    fn a_list_takes_the_class_of_the_most_it_does() {
        let k = |work, barriers, waits, other| [work, barriers, waits, other];
        assert_eq!(class(k(0, 0, 0, 0), false), EMPTY);
        assert_eq!(class(k(0, 0, 0, 2), false), OTHER_ONLY);
        assert_eq!(class(k(0, 3, 0, 1), false), BARRIERS_ONLY);
        assert_eq!(class(k(0, 3, 1, 1), false), BARRIERS_WITH_WAIT);
        assert_eq!(class(k(0, 3, 1, 1), true), LAYER_ONLY);
        assert_eq!(class(k(0, 0, 0, 0), true), LAYER_ONLY);
        assert_eq!(class(k(1, 3, 1, 1), true), WITH_WORK);
        assert_eq!(class(k(5, 0, 0, 0), false), WITH_WORK);
    }

    #[test]
    fn only_barriers_with_nothing_else_are_barriers_only() {
        let k = |work, barriers, waits, other| [work, barriers, waits, other];
        assert!(barriers_only(k(0, 2, 0, 0), false));
        assert!(!barriers_only(k(0, 2, 0, 1), false), "a query stays");
        assert!(!barriers_only(k(0, 2, 1, 0), false), "a wait stays");
        assert!(
            !barriers_only(k(0, 2, 0, 0), true),
            "the layer's side work stays"
        );
        assert!(!barriers_only(k(1, 2, 0, 0), false));
        assert!(
            !barriers_only(k(0, 0, 0, 0), false),
            "empty is not barriers only"
        );
    }
}
