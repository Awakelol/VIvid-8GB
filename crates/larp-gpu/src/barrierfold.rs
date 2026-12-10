//! `LARP_FOLD_BARRIER_LISTS=1` (off by default): a title list that holds
//! barriers only is left out of its submission, and its barrier calls run
//! in a list of ours instead, in the same place in the queue's order.
//!
//! Each list in an `ExecuteCommandLists` call costs the card a gap before
//! it begins (card times: about 6.6 µs a list). The calls a left-out list
//! recorded are carried ([`Carried`]) to the next list the submission
//! sends and recorded at its head: the title's wait recorded again
//! (`Host::sync_list`), a prelude (`HostList::prelude`), or, where the
//! next list is the title's own, one list of ours made for every left-out
//! list since the last one sent. A run of such lists costs one list, and
//! one ahead of a wait or a prelude costs none.
//!
//! Which lists: those the list counter puts in its "barriers only" class
//! (`crate::listcount`), with no query or cache sync: no work, no wait for
//! earlier work, no side work of the layer's (texture barriers are that:
//! `HostList::stated` names their textures), and every barrier call kept
//! as it was recorded ([`note`]): global barriers (`Barrier`) and the
//! legacy aliasing and unordered-access barriers (`ResourceBarrier`). A
//! call that recorded anything else (a twin's copy, a wait) keeps the list
//! as recorded ([`spoil`]). Not a list sent again with no reset, the last
//! list of a submission, one that ends at a value write a queue waits for,
//! the layer's own submissions, nor with PIX capturing or
//! `LARP_GPU_TIMING`. Where no list of ours can be had, the left-out lists
//! go as recorded after all.
//!
//! A line every 30 reports counts the lists left out and the lists of ours
//! made for them.
//!
//! The idea is from another tree (GPL-3.0), adapted to this base's
//! submission path.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::{
    ID3D12CommandList, ID3D12GraphicsCommandList, ID3D12GraphicsCommandList7,
};
use windows::core::Interface;

use crate::host::HostList;

/// `LARP_FOLD_BARRIER_LISTS`, read once; said once.
#[inline]
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = parse(std::env::var("LARP_FOLD_BARRIER_LISTS").ok().as_deref());
        tracing::info!(
            on,
            "lists: title lists of barriers only left out, their barriers run in a list sent anyway \
             (LARP_FOLD_BARRIER_LISTS)"
        );
        on
    })
}

fn parse(value: Option<&str>) -> bool {
    value.map(str::trim) == Some("1")
}

/// One barrier call of the title's, as recorded into its list.
#[derive(Clone)]
pub(crate) enum Call {
    /// `Barrier`: global barriers, one group (`crate::barriers`).
    Globals(Vec<crate::barriers::Global>),
    /// `ResourceBarrier`: aliasing and unordered-access barriers on host
    /// resources (`crate::list`).
    Legacy(Vec<crate::list::Barrier>),
}

/// What a host list keeps of its barrier calls since its reset.
#[derive(Default)]
pub(crate) struct Kept {
    calls: Vec<Call>,
    /// A barrier call recorded something not kept: the list goes as
    /// recorded.
    spoiled: bool,
}

// SAFETY: the legacy barriers borrow host resources by raw pointer. The
// title list that recorded them names the same resources and holds them
// until it has run, and they are recorded again before that, at its
// submission, on the thread that submits it.
unsafe impl Send for Kept {}

impl Kept {
    /// Forgets the calls: the list was reset.
    pub(crate) fn reset(&mut self) {
        self.calls.clear();
        self.spoiled = false;
    }
}

/// The title recorded the barrier call `call` into `list`, which holds
/// nothing else of it: kept, when on. Once the list has recorded work, a
/// wait, a query or a cache sync (`crate::listcount`), nothing more is
/// kept: it is not left out.
pub(crate) fn note(list: &HostList, call: impl FnOnce() -> Call) {
    if on() {
        let mut kept = list.fold.lock().unwrap_or_else(|e| e.into_inner());
        if kept.spoiled {
            return;
        }
        let counts = list.commands();
        if [
            crate::listcount::WORK,
            crate::listcount::WAIT,
            crate::listcount::OTHER,
        ]
        .iter()
        .any(|&k| counts[k] > 0)
        {
            kept.spoiled = true;
            kept.calls.clear();
            return;
        }
        kept.calls.push(call());
    }
}

/// A barrier call recorded into `list` something [`note`] does not keep:
/// the list is not left out.
pub(crate) fn spoil(list: &HostList) {
    if on() {
        list.fold.lock().unwrap_or_else(|e| e.into_inner()).spoiled = true;
    }
}

/// At submission, for a list of barriers only: its calls, taken, if every
/// one was kept and there are any.
pub(crate) fn take(list: &HostList) -> Option<Vec<Call>> {
    let mut kept = list.fold.lock().unwrap_or_else(|e| e.into_inner());
    if kept.spoiled || kept.calls.is_empty() {
        return None;
    }
    Some(std::mem::take(&mut kept.calls))
}

/// Records `calls` into `list`, open, in order.
pub(crate) fn record(
    list: &ID3D12GraphicsCommandList,
    calls: &[Call],
) -> windows::core::Result<()> {
    let list7: Option<ID3D12GraphicsCommandList7> =
        if calls.iter().any(|c| matches!(c, Call::Globals(_))) {
            Some(list.cast()?)
        } else {
            None
        };
    for call in calls {
        match (call, &list7) {
            (Call::Globals(globals), Some(list7)) => crate::barriers::globals_on(list7, globals),
            (Call::Legacy(barriers), _) => crate::list::resource_barriers(list, barriers),
            (Call::Globals(_), None) => {}
        }
    }
    Ok(())
}

/// The barrier calls of the title lists a submission left out, not yet
/// recorded again, and those lists, sent as recorded where no list of
/// ours can be had for the calls.
#[derive(Default)]
pub(crate) struct Carried {
    calls: Vec<Call>,
    lists: Vec<Option<ID3D12CommandList>>,
}

impl Carried {
    pub(crate) fn is_empty(&self) -> bool {
        self.lists.is_empty()
    }

    /// A title list left out (`list`), with the calls it recorded.
    pub(crate) fn add(&mut self, mut calls: Vec<Call>, list: Option<ID3D12CommandList>) {
        FOLDED.fetch_add(1, Relaxed);
        self.calls.append(&mut calls);
        self.lists.push(list);
    }

    /// The calls, to be recorded at the head of a list of ours.
    pub(crate) fn calls(&self) -> &[Call] {
        &self.calls
    }

    /// The calls were recorded into a list that is sent (`into`: a wait,
    /// a prelude or a list of their own, [`INTO`]).
    pub(crate) fn sent(&mut self, into: usize) {
        if !self.is_empty() {
            INTO[into.min(INTO.len() - 1)].fetch_add(1, Relaxed);
        }
        self.calls.clear();
        self.lists.clear();
    }

    /// No list of ours could be had: the lists left out go as recorded,
    /// into `lists`.
    pub(crate) fn as_recorded(&mut self, lists: &mut Vec<Option<ID3D12CommandList>>) {
        AS_RECORDED.fetch_add(self.lists.len() as u64, Relaxed);
        self.calls.clear();
        lists.append(&mut self.lists);
    }
}

/// Places carried calls were recorded into ([`Carried::sent`]).
pub(crate) const INTO_WAIT: usize = 0;
pub(crate) const INTO_PRELUDE: usize = 1;
pub(crate) const INTO_OWN: usize = 2;

/// Lists left out, the lists of ours their calls went into by place, and
/// the lists sent as recorded after all, since the last line.
static FOLDED: AtomicU64 = AtomicU64::new(0);
static INTO: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
static AS_RECORDED: AtomicU64 = AtomicU64::new(0);
static REPORTS: AtomicU64 = AtomicU64::new(0);
static FRAMES: AtomicU64 = AtomicU64::new(0);

/// With the frame line, when on: every 30 reports a line of the lists left
/// out per frame and the lists of ours their barriers ran in.
pub(crate) fn report(frames: f64) {
    if !on() {
        return;
    }
    FRAMES.fetch_add(frames as u64, Relaxed);
    if REPORTS.fetch_add(1, Relaxed) + 1 < 30 {
        return;
    }
    REPORTS.store(0, Relaxed);
    let frames = FRAMES.swap(0, Relaxed).max(1) as f64;
    let per = |n: &AtomicU64| n.swap(0, Relaxed) as f64 / frames;
    let folded = per(&FOLDED);
    let [wait, prelude, own] = [0, 1, 2].map(|i| per(&INTO[i]));
    let as_recorded = per(&AS_RECORDED);
    tracing::info!(
        "lists of barriers only (LARP_FOLD_BARRIER_LISTS), per frame over {frames} frames: {folded:.2} left out; \
         their barriers ran ahead of a repeated wait {wait:.2}, in a prelude {prelude:.2}, in a list of their own \
         {own:.2}; sent as recorded (no list of ours) {as_recorded:.2}"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folding_is_off_unless_asked() {
        assert!(!parse(None));
        assert!(!parse(Some("0")));
        assert!(!parse(Some("on")));
        assert!(parse(Some("1")));
        assert!(parse(Some(" 1 ")));
    }

    #[test]
    fn carried_calls_keep_their_order_and_go_once() {
        let global = |sync| crate::barriers::Global {
            sync: [sync, sync],
            access: [0, 0],
        };
        let mut carried = Carried::default();
        assert!(carried.is_empty());
        carried.add(
            vec![
                Call::Globals(vec![global(1)]),
                Call::Globals(vec![global(2)]),
            ],
            None,
        );
        carried.add(vec![Call::Globals(vec![global(3)])], None);
        assert!(!carried.is_empty());
        let order: Vec<u32> = carried
            .calls()
            .iter()
            .filter_map(|c| match c {
                Call::Globals(g) => Some(g[0].sync[0]),
                Call::Legacy(_) => None,
            })
            .collect();
        assert_eq!(order, [1, 2, 3]);
        carried.sent(INTO_OWN);
        assert!(carried.is_empty());
        assert!(carried.calls().is_empty());

        carried.add(vec![Call::Globals(vec![global(4)])], None);
        let mut lists = vec![None];
        carried.as_recorded(&mut lists);
        assert_eq!(lists.len(), 2);
        assert!(carried.is_empty());
        assert!(carried.calls().is_empty());
    }
}
