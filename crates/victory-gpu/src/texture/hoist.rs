//! The frame's heap pass put in the order lists are submitted, not the order
//! they were translated (`VICTORY_THIN_UPLOAD_ORDER=1`, off by default; only
//! with thin lists, `crate::list::thin`).
//!
//! The mechanism (ported, GPL-3.0): uploads a texture pass records are
//! queued, and the next submission claims them ahead of its own lists. Here
//! the pass records into a host list of its own (a *pass list*) instead of the
//! list being translated, and the queue holds those lists; the submission that
//! goes next in the line (`crate::queue::behind`) runs them first.
//!
//! Why: the texture pass (`crate::draw::State::heap_textures`) runs once a
//! frame, in whichever list reaches it first, and takes the slots it uploads
//! out of the due queue; the copies go in that list, and the lists that sample
//! the slots afterwards upload nothing. With thin lists our threads translate
//! lists out of submission order: a list translated after the pass but
//! submitted before the pass's list samples a host copy the copy has not
//! reached yet. With this a submission that goes after the pass took its
//! slots finds the pass list in the queue (or waits for the pass still under
//! way, at most [`wait_limit`]) and runs it before its own lists.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed, Ordering::SeqCst};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Whether `VICTORY_THIN_UPLOAD_ORDER=1` is asked for.
fn wanted() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        victory_core::env::var_os("VICTORY_THIN_UPLOAD_ORDER").is_some_and(|v| v == "1")
    })
}

/// Whether texture passes record into a pass list the next submission claims
/// (`VICTORY_THIN_UPLOAD_ORDER=1` with `VICTORY_THIN=1`).
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let asked = wanted();
        let on = asked && crate::list::thin::on();
        if on {
            tracing::info!(
                limit_us = wait_limit().as_micros() as u64,
                "thin lists: texture-pass uploads go in a pass list the next submission runs first (VICTORY_THIN_UPLOAD_ORDER=1)"
            );
        } else if asked {
            tracing::warn!("VICTORY_THIN_UPLOAD_ORDER=1 needs VICTORY_THIN=1: texture passes record into their list, as before");
        }
        on
    })
}

/// Whether any pass records into a pass list (this or
/// `crate::host::heap_order`).
pub(crate) fn any() -> bool {
    on() || crate::host::heap_order::on()
}

/// The longest a submission waits for a pass still under way
/// (`VICTORY_THIN_UPLOAD_WAIT_US`, 50,000 us by default).
pub(crate) fn wait_limit() -> Duration {
    static US: OnceLock<u64> = OnceLock::new();
    Duration::from_micros(*US.get_or_init(|| {
        victory_core::env::var("VICTORY_THIN_UPLOAD_WAIT_US")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(50_000)
    }))
}

thread_local! {
    /// Guards this thread holds, so that [`Hoist::take`] does not wait for
    /// itself.
    static HELD: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// A queue, and the passes that may still add to it: two epochs that take
/// turns. A pass opens in the current epoch; [`Hoist::take`] closes it (the
/// next one opens) and waits until the passes of the closed one are done.
pub(crate) struct Hoist<T> {
    queue: Mutex<Vec<T>>,
    epoch: AtomicU64,
    open: [AtomicU64; 2],
    waiting: AtomicU64,
    lock: Mutex<()>,
    closed: Condvar,
}

/// What [`Hoist::take`] found.
pub(crate) struct Taken<T> {
    pub(crate) items: Vec<T>,
    pub(crate) waited: Duration,
    /// Passes of the closed epoch were still under way at the limit.
    pub(crate) timed_out: bool,
}

/// A pass under way: its epoch stays open until this is dropped.
pub(crate) struct Open<'a, T> {
    hoist: &'a Hoist<T>,
    side: usize,
}

impl<T> Hoist<T> {
    pub(crate) const fn new() -> Self {
        Self {
            queue: Mutex::new(Vec::new()),
            epoch: AtomicU64::new(0),
            open: [AtomicU64::new(0), AtomicU64::new(0)],
            waiting: AtomicU64::new(0),
            lock: Mutex::new(()),
            closed: Condvar::new(),
        }
    }

    /// A pass begins in the current epoch.
    pub(crate) fn open(&self) -> Open<'_, T> {
        loop {
            let epoch = self.epoch.load(SeqCst);
            let side = (epoch & 1) as usize;
            self.open[side].fetch_add(1, SeqCst);
            // (Closed meanwhile: in the next one.)
            if self.epoch.load(SeqCst) == epoch {
                HELD.set(HELD.get() + 1);
                return Open { hoist: self, side };
            }
            self.close(side);
        }
    }

    fn close(&self, side: usize) {
        if self.open[side].fetch_sub(1, SeqCst) == 1 && self.waiting.load(SeqCst) > 0 {
            let _lock = self.lock.lock().unwrap_or_else(|e| e.into_inner());
            self.closed.notify_all();
        }
    }

    pub(crate) fn push(&self, item: T) {
        self.queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(item);
    }

    /// Closes the current epoch, waits at most `limit` for the passes of it
    /// still under way, and takes everything queued.
    pub(crate) fn take(&self, limit: Duration) -> Taken<T> {
        let started = Instant::now();
        let mut timed_out = false;
        let mut waited = false;
        {
            let mut lock = self.lock.lock().unwrap_or_else(|e| e.into_inner());
            let side = (self.epoch.fetch_add(1, SeqCst) & 1) as usize;
            if HELD.get() == 0 {
                self.waiting.fetch_add(1, SeqCst);
                while self.open[side].load(SeqCst) > 0 {
                    waited = true;
                    let left = limit.saturating_sub(started.elapsed());
                    if left.is_zero() {
                        timed_out = true;
                        break;
                    }
                    lock = self
                        .closed
                        .wait_timeout(lock, left)
                        .unwrap_or_else(|e| e.into_inner())
                        .0;
                }
                self.waiting.fetch_sub(1, SeqCst);
            }
        }
        let waited = if waited {
            started.elapsed()
        } else {
            Duration::ZERO
        };
        let items = std::mem::take(&mut *self.queue.lock().unwrap_or_else(|e| e.into_inner()));
        Taken {
            items,
            waited,
            timed_out,
        }
    }
}

impl<T> Drop for Open<'_, T> {
    fn drop(&mut self) {
        HELD.set(HELD.get().saturating_sub(1));
        self.hoist.close(self.side);
    }
}

/// A pass list, closed.
pub(crate) struct PassList {
    list: crate::list::Detached,
}

// SAFETY: D3D12 objects are free-threaded; a pass list is touched by the
// thread that recorded it and then, once taken, by the thread that sends it,
// never by both (as for the jobs of `crate::queue::behind`).
unsafe impl Send for PassList {}

static PASSES: Hoist<PassList> = Hoist::new();

/// Since the last line: pass lists queued, uploads and buffer ranges in them;
/// pass lists claimed ahead of a submission's own lists; claims that waited
/// for a pass under way, the microseconds in all, the longest, and those that
/// stopped waiting at the limit; passes with nothing to send.
static STATS: [AtomicU64; 9] = [const { AtomicU64::new(0) }; 9];

/// A pass under way, which records into [`Pass::list`].
pub(crate) struct Pass {
    _open: Open<'static, PassList>,
    list: Option<crate::list::Detached>,
}

impl Pass {
    /// The list the pass records into.
    pub(crate) fn list(&self) -> Option<&crate::host::HostList> {
        self.list.as_ref().map(crate::list::Detached::host)
    }
}

thread_local! {
    /// Uploads the texture pass on this thread recorded since it began.
    static UPLOADS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// The texture pass on this thread recorded an upload (counted only into a
/// pass list).
pub(crate) fn uploaded() {
    UPLOADS.set(UPLOADS.get() + 1);
}

/// A pass list refreshes `n` buffer ranges (`crate::host::heap_order`; also
/// on the thread that finds them).
pub(crate) fn refreshed(n: usize) {
    STATS[2].fetch_add(n as u64, Relaxed);
}

impl Drop for Pass {
    /// Its list, if anything was recorded, waits for the next submission;
    /// the epoch closes after it is queued (the guard is dropped after this).
    fn drop(&mut self) {
        let uploads = UPLOADS.replace(0);
        let Some(list) = self.list.take() else { return };
        // (Takes the buffer ranges still being found, `HostList::refreshes_coming`.)
        list.host().close();
        if uploads == 0 && !list.host().has_recorded_work() {
            STATS[8].fetch_add(1, Relaxed);
            crate::list::recycle(vec![list], &[0]);
            return;
        }
        STATS[0].fetch_add(1, Relaxed);
        STATS[1].fetch_add(uploads, Relaxed);
        PASSES.push(PassList { list });
    }
}

/// A pass begins; opened before anything it takes is marked taken. `None`
/// with neither switch on, or without a host list to record into (the pass
/// then records into its own list, as before).
pub(crate) fn begin() -> Option<Pass> {
    if !any() {
        return None;
    }
    let open = PASSES.open();
    let list = crate::list::pass_list()?;
    UPLOADS.set(0);
    Some(Pass {
        _open: open,
        list: Some(list),
    })
}

/// For the next submission to go: the pass lists queued, after the passes
/// still under way when it began (at most [`wait_limit`]). Nothing with
/// neither switch on.
pub(crate) fn take() -> Vec<crate::list::Detached> {
    if !any() {
        return Vec::new();
    }
    let taken = PASSES.take(wait_limit());
    let us = taken.waited.as_micros() as u64;
    if us > 0 {
        STATS[4].fetch_add(1, Relaxed);
        STATS[5].fetch_add(us, Relaxed);
        STATS[6].fetch_max(us, Relaxed);
    }
    STATS[7].fetch_add(u64::from(taken.timed_out), Relaxed);
    STATS[3].fetch_add(taken.items.len() as u64, Relaxed);
    taken.items.into_iter().map(|p| p.list).collect()
}

/// `order` and `parts` of a submission (`crate::queue::behind`) with the
/// `claimed` lists, put at the end of its `lists` (which held `held`), run
/// first: their places go in front of the order, and where each part begins
/// moves behind them.
pub(crate) fn run_first(held: usize, claimed: usize, order: &mut Vec<usize>, parts: &mut [usize]) {
    if claimed == 0 {
        return;
    }
    order.splice(0..0, held..held + claimed);
    for part in parts {
        *part += claimed;
    }
}

/// The line of the log (with the frame-rate line).
pub(crate) fn line() {
    if !any() {
        return;
    }
    let [
        queued,
        uploads,
        refreshes,
        claimed,
        waits,
        wait_us,
        longest,
        timeouts,
        empty,
    ] = STATS.each_ref().map(|s| s.swap(0, Relaxed));
    tracing::info!(
        "thin pass order: {queued} pass lists queued ({uploads} texture uploads, {refreshes} buffer ranges), \
         {claimed} claimed ahead of a submission's lists; {waits} submissions waited for a pass under way \
         ({:.2} ms in all, longest {:.2} ms, {timeouts} at the limit); {empty} passes had nothing to send \
         (VICTORY_THIN_UPLOAD_ORDER, VICTORY_THIN_HEAP_ORDER)",
        wait_us as f64 / 1e3,
        longest as f64 / 1e3,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn take_drains_without_waiting() {
        let hoist = Hoist::<u32>::new();
        hoist.push(1);
        hoist.push(2);
        let taken = hoist.take(Duration::from_secs(5));
        assert!(!taken.timed_out);
        assert_eq!(taken.items, vec![1, 2]);
        assert!(hoist.take(Duration::from_secs(5)).items.is_empty());
    }

    #[test]
    fn take_waits_for_a_pass_under_way_until_it_pushed() {
        let hoist = Arc::new(Hoist::<u32>::new());
        let (opened_tx, opened_rx) = std::sync::mpsc::channel();
        let pass = {
            let hoist = hoist.clone();
            std::thread::spawn(move || {
                let open = hoist.open();
                opened_tx.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(30));
                hoist.push(7);
                drop(open);
            })
        };
        opened_rx.recv().unwrap();
        let taken = hoist.take(Duration::from_secs(10));
        assert!(!taken.timed_out);
        assert_eq!(taken.items, vec![7]);
        assert!(taken.waited >= Duration::from_millis(20));
        pass.join().unwrap();
    }

    #[test]
    fn take_stops_waiting_at_the_limit() {
        let hoist = Arc::new(Hoist::<u32>::new());
        let release = Arc::new(AtomicBool::new(false));
        let (opened_tx, opened_rx) = std::sync::mpsc::channel();
        let pass = {
            let (hoist, release) = (hoist.clone(), release.clone());
            std::thread::spawn(move || {
                let open = hoist.open();
                opened_tx.send(()).unwrap();
                while !release.load(SeqCst) {
                    std::thread::sleep(Duration::from_millis(1));
                }
                hoist.push(9);
                drop(open);
            })
        };
        opened_rx.recv().unwrap();
        let taken = hoist.take(Duration::from_millis(20));
        assert!(taken.timed_out);
        assert!(taken.items.is_empty());
        assert!(taken.waited >= Duration::from_millis(15));
        release.store(true, SeqCst);
        pass.join().unwrap();
        // The next submission claims what came late.
        assert_eq!(hoist.take(Duration::from_secs(5)).items, vec![9]);
    }

    #[test]
    fn take_inside_a_pass_does_not_wait_for_itself() {
        let hoist = Hoist::<u32>::new();
        let _open = hoist.open();
        let taken = hoist.take(Duration::from_secs(5));
        assert!(!taken.timed_out);
        assert!(taken.waited < Duration::from_secs(1));
    }

    #[test]
    fn epochs_take_turns() {
        let hoist = Arc::new(Hoist::<u32>::new());
        let _ = hoist.take(Duration::ZERO);
        let (opened_tx, opened_rx) = std::sync::mpsc::channel();
        let (end_tx, end_rx) = std::sync::mpsc::channel::<()>();
        let pass = {
            let hoist = hoist.clone();
            std::thread::spawn(move || {
                let open = hoist.open();
                opened_tx.send(()).unwrap();
                end_rx.recv().unwrap();
                drop(open);
            })
        };
        opened_rx.recv().unwrap();
        assert!(hoist.take(Duration::from_millis(10)).timed_out);
        end_tx.send(()).unwrap();
        pass.join().unwrap();
        assert!(!hoist.take(Duration::from_millis(10)).timed_out);
        assert!(!hoist.take(Duration::from_millis(10)).timed_out);
    }

    /// The case the switch is for. Thread T1 runs the frame's pass for list A
    /// (its uploads go in the pass list); list B, translated after the pass
    /// took the slot, finds it taken and records no upload. B is submitted
    /// before A: B's submission claims the pass list and runs it before B's
    /// own lists, so the upload is ahead of B's sampling.
    #[test]
    fn a_list_translated_after_a_pass_but_submitted_before_it_claims_the_uploads_first() {
        // The slot: due (0), taken by the pass (1).
        let slot = Arc::new(AtomicU64::new(0));
        let hoist = Arc::new(Hoist::<&'static str>::new());
        let (taken_tx, taken_rx) = std::sync::mpsc::channel();
        let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
        // T1: the pass in list A.
        let pass = {
            let (hoist, slot) = (hoist.clone(), slot.clone());
            std::thread::spawn(move || {
                let open = hoist.open();
                slot.store(1, SeqCst);
                taken_tx.send(()).unwrap();
                // Still uploading while B is translated and submitted.
                go_rx.recv().unwrap();
                std::thread::sleep(Duration::from_millis(20));
                hoist.push("upload of the slot");
                drop(open);
            })
        };
        taken_rx.recv().unwrap();
        // T2: list B is translated: the slot is not due, B uploads nothing.
        let b_uploads: Vec<&str> = if slot.load(SeqCst) == 0 {
            vec!["B's own upload"]
        } else {
            vec![]
        };
        assert!(b_uploads.is_empty());
        // B's submission goes first (A's is behind it): what runs, in order.
        go_tx.send(()).unwrap();
        let mut sent: Vec<&str> = hoist.take(Duration::from_secs(10)).items;
        sent.extend(b_uploads);
        sent.push("B's draws");
        assert_eq!(sent, vec!["upload of the slot", "B's draws"]);
        // A's submission finds nothing left: the upload is not run twice.
        assert!(hoist.take(Duration::from_secs(1)).items.is_empty());
        pass.join().unwrap();
    }

    /// Off by default: no pass list is made and a submission claims
    /// nothing, so the pass records into its own list as before.
    #[test]
    fn off_by_default() {
        if victory_core::env::var_os("VICTORY_THIN_UPLOAD_ORDER").is_some()
            || victory_core::env::var_os("VICTORY_THIN_HEAP_ORDER").is_some()
        {
            return;
        }
        assert!(!any());
        assert!(begin().is_none());
        assert!(take().is_empty());
    }

    /// The claimed lists go first in the submission's order and its parts
    /// begin behind them.
    #[test]
    fn claimed_lists_run_first() {
        // Lists 0..3 of the submission, run 2, 0, 1; a second part begins at 2.
        let mut order = vec![2, 0, 1];
        let mut parts = vec![2];
        run_first(3, 2, &mut order, &mut parts);
        assert_eq!(order, vec![3, 4, 2, 0, 1]);
        assert_eq!(parts, vec![4]);
        let mut order = vec![0];
        let mut parts: Vec<usize> = vec![];
        run_first(1, 0, &mut order, &mut parts);
        assert_eq!(order, vec![0]);
    }
}
