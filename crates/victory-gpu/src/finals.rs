//! Completion events for byte ranges shared with the GPU.
//! Approach after a GPL-3.0 runner fork.
use std::collections::BTreeMap;
use std::sync::atomic::{
    AtomicU32, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};
use std::sync::{Arc, Mutex, OnceLock, RwLock, RwLockReadGuard, RwLockWriteGuard, TryLockError};
use std::time::Instant;

#[derive(Debug, Clone, Copy)]
pub enum Class {
    Streamed,
}

#[derive(Clone)]
struct Range {
    end: usize,
    origin: usize,
    generation: u64,
    _class: Class,
    snapshot: Option<Arc<Snapshot>>,
}

// A placement owns exactly the published bytes. Submissions can reconcile a
// shadow created later without reading title memory or touching an in-flight
// shadow on the streaming thread.
const PIECE: usize = 64 << 10;
struct Page {
    bytes: Vec<u8>,
    stamp: u64,
}
struct Snapshot {
    pages: Vec<Arc<Page>>,
    // A release waits for a reconciliation already writing staging memory.
    live: RwLock<bool>,
}

impl Snapshot {
    fn capture(
        start: usize,
        len: usize,
        previous: Option<&Self>,
        mut unchanged: impl FnMut(usize, usize, u64) -> bool,
        mut stamp: impl FnMut(usize, usize) -> u64,
        mut read: impl FnMut(usize, &mut [u8]) -> bool,
    ) -> Option<Self> {
        let mut pages = Vec::new();
        for offset in (0..len).step_by(PIECE) {
            let at = start + offset;
            let n = (len - offset).min(PIECE);
            if let Some(old) = previous.and_then(|s| s.pages.get(pages.len()))
                && old.bytes.len() == n
                && old.stamp != 0
                && unchanged(at, at + n, old.stamp)
            {
                pages.push(old.clone());
                continue;
            }
            let stamp = stamp(at, at + n);
            let mut bytes = vec![0; n];
            if !read(at, &mut bytes) {
                return None;
            }
            READ_BYTES.fetch_add(n as u64, Relaxed);
            pages.push(Arc::new(Page { bytes, stamp }));
        }
        Some(Self {
            pages,
            live: RwLock::new(true),
        })
    }

    fn apply(
        &self,
        start: usize,
        from: usize,
        to: usize,
        mut copy: impl FnMut(usize, &[u8]) -> usize,
    ) -> usize {
        let mut at = from;
        let mut copied = 0;
        while at < to {
            let offset = at - start;
            let page = &self.pages[offset / PIECE].bytes;
            let within = offset % PIECE;
            let n = (to - at).min(page.len() - within);
            copied += copy(at, &page[within..within + n]);
            at += n;
        }
        copied
    }
}

#[derive(Default)]
pub(crate) struct Registry {
    // Disjoint intervals in each address space. The origin index points into bound.
    bound: BTreeMap<usize, Range>,
    origins: BTreeMap<usize, usize>,
    generation: u64,
}

fn end(snapshots: Vec<Option<Arc<Snapshot>>>) {
    for snapshot in snapshots.into_iter().flatten() {
        *snapshot.live.write().unwrap_or_else(|e| e.into_inner()) = false;
    }
}

// Lock-free first answer for the write paths (most title
// writes touch no final range and must not take the registry lock). Every live
// range counts once in each 64 KiB block slot it covers, in both of its address
// spaces; slots are shared by address modulo SLOTS, so a slot only says "maybe".
// Counts change under the registry's write lock; a reader that sees zero runs
// as if it came just before a placement it raced with.
const BLOCK_SHIFT: u32 = 16;
const SLOTS: usize = 1 << 16;
static BLOCKS: [AtomicU32; SLOTS] = [const { AtomicU32::new(0) }; SLOTS];
// Ranges too wide to count per slot (they cover every slot).
static WIDE: AtomicU32 = AtomicU32::new(0);
static LIVE: AtomicU32 = AtomicU32::new(0);

fn blocks(start: usize, end: usize) -> (usize, usize) {
    (start >> BLOCK_SHIFT, (end - 1) >> BLOCK_SHIFT)
}

fn mark(start: usize, end: usize, add: bool) {
    if start >= end {
        return;
    }
    let step = |c: &AtomicU32| {
        if add {
            c.fetch_add(1, Release);
        } else {
            c.fetch_sub(1, Release);
        }
    };
    step(&LIVE);
    let (a, b) = blocks(start, end);
    if b - a + 1 >= SLOTS {
        step(&WIDE);
    } else {
        (a..=b).for_each(|block| step(&BLOCKS[block % SLOTS]));
    }
}

// False only if no live range touches [from, to).
fn maybe(from: usize, to: usize) -> bool {
    if from >= to || LIVE.load(Acquire) == 0 {
        return false;
    }
    let (a, b) = blocks(from, to);
    WIDE.load(Acquire) != 0
        || b - a + 1 >= SLOTS
        || (a..=b).any(|block| BLOCKS[block % SLOTS].load(Acquire) != 0)
}

fn intersecting<T>(
    map: &BTreeMap<usize, T>,
    from: usize,
    to: usize,
) -> impl Iterator<Item = (&usize, &T)> {
    let first = map.range(..=from).next_back().map_or(from, |(&p, _)| p);
    map.range(first..to)
}

impl Registry {
    fn touches(&self, at: usize, end: usize) -> bool {
        intersecting(&self.bound, at, end).any(|(_, r)| r.end > at)
            || intersecting(&self.origins, at, end)
                .any(|(&origin, &p)| origin + (self.bound[&p].end - p) > at)
    }

    // Ends the ranges touching [at, at + len) in either address space. Their
    // snapshots are returned so the caller can end them after dropping the
    // registry lock: ending one waits for a reconciliation still copying it.
    #[must_use]
    fn remove(&mut self, at: usize, len: usize) -> Vec<Option<Arc<Snapshot>>> {
        if len == 0 {
            return Vec::new();
        }
        let end = at.saturating_add(len);
        let mut keys: Vec<_> = intersecting(&self.bound, at, end)
            .filter(|(_, r)| r.end > at)
            .map(|(&p, _)| p)
            .collect();
        keys.extend(
            intersecting(&self.origins, at, end).filter_map(|(&origin, &p)| {
                let r = &self.bound[&p];
                (origin + (r.end - p) > at).then_some(p)
            }),
        );
        let mut removed = Vec::new();
        for p in keys {
            if let Some(r) = self.bound.remove(&p) {
                mark(p, r.end, false);
                mark(r.origin, r.origin + (r.end - p), false);
                self.origins.remove(&r.origin);
                removed.push(r.snapshot);
            }
        }
        removed
    }

    fn place(
        &mut self,
        class: Class,
        origin: usize,
        bound: usize,
        len: usize,
        ended: &mut Vec<Option<Arc<Snapshot>>>,
    ) -> Option<(u64, Option<Arc<Snapshot>>)> {
        let previous = self
            .bound
            .get(&bound)
            .filter(|r| r.origin == origin && r.end - bound == len)
            .and_then(|r| r.snapshot.clone());
        ended.extend(self.remove(origin, len));
        ended.extend(self.remove(bound, len));
        if len == 0 || origin == 0 || bound == 0 || origin.checked_add(len).is_none() {
            return None;
        }
        let end = bound.checked_add(len)?;
        mark(bound, end, true);
        mark(origin, origin + len, true);
        self.generation = self
            .generation
            .checked_add(1)
            .expect("final range generation exhausted");
        self.bound.insert(
            bound,
            Range {
                end,
                origin,
                generation: self.generation,
                _class: class,
                snapshot: None,
            },
        );
        self.origins.insert(origin, bound);
        Some((self.generation, previous))
    }
}

static REGISTRY: OnceLock<RwLock<Registry>> = OnceLock::new();
static READ_BYTES: AtomicU64 = AtomicU64::new(0);
static COPIED: AtomicU64 = AtomicU64::new(0);
static FAILED: AtomicU64 = AtomicU64::new(0);
static TOTAL_TAKEN: AtomicU64 = AtomicU64::new(0);
static WAITS: AtomicU64 = AtomicU64::new(0);
static WAIT_NS: AtomicU64 = AtomicU64::new(0);

// Only contended acquisitions are timed (the 5-second line's registry waits).
fn timed<G>(quick: impl FnOnce() -> Result<G, TryLockError<G>>, slow: impl FnOnce() -> G) -> G {
    match quick() {
        Ok(g) => g,
        Err(TryLockError::Poisoned(e)) => e.into_inner(),
        Err(TryLockError::WouldBlock) => {
            let start = Instant::now();
            let g = slow();
            WAITS.fetch_add(1, Relaxed);
            WAIT_NS.fetch_add(start.elapsed().as_nanos() as u64, Relaxed);
            g
        }
    }
}

fn read(registry: &RwLock<Registry>) -> RwLockReadGuard<'_, Registry> {
    timed(
        || registry.try_read(),
        || registry.read().unwrap_or_else(|e| e.into_inner()),
    )
}

fn write(registry: &RwLock<Registry>) -> RwLockWriteGuard<'_, Registry> {
    timed(
        || registry.try_write(),
        || registry.write().unwrap_or_else(|e| e.into_inner()),
    )
}
static TAKEN: AtomicU64 = AtomicU64::new(0);
static QUERIES: AtomicU64 = AtomicU64::new(0);
static FAULTS: AtomicU64 = AtomicU64::new(0);
static GUARDED: AtomicU64 = AtomicU64::new(0);
static SKIPPED: AtomicU64 = AtomicU64::new(0);
static WRITTEN: AtomicU64 = AtomicU64::new(0);

pub fn enable() {
    REGISTRY.get_or_init(Default::default);
}
#[cfg(windows)]
pub fn placed(class: Class, origin: usize, bound: usize, len: usize) {
    if let Some(registry) = REGISTRY.get() {
        publish(registry, class, origin, bound, len, |previous| {
            // A direct watch asking records changed pages in the ordinary journal,
            // advancing their block stamps. Already guarded bytes need no asking.
            let watched = !crate::watch::known_by_bits(bound, bound + len)
                && crate::watch::placement_watched(bound, bound + len);
            Snapshot::capture(
                bound,
                len,
                previous,
                |a, b, stamp| {
                    (watched || crate::watch::known_by_bits(a, b))
                        && crate::watch::blocks_unchanged_since(a, b, stamp)
                },
                |a, b| {
                    let stamp = crate::watch::block_seq_now();
                    if watched || crate::watch::known_by_bits(a, b) {
                        stamp
                    } else {
                        0
                    }
                },
                |at, bytes| crate::host::read_into(at as *const u8, bytes),
            )
        });
    }
}

fn publish(
    registry: &RwLock<Registry>,
    class: Class,
    origin: usize,
    bound: usize,
    len: usize,
    capture: impl FnOnce(Option<&Snapshot>) -> Option<Snapshot>,
) {
    let mut ended = Vec::new();
    let placed = write(registry).place(class, origin, bound, len, &mut ended);
    end(ended);
    let Some((generation, previous)) = placed else {
        return;
    };
    // Reserve before the read. A concurrent write, release or re-placement
    // can cancel it; finishing the old read must never revive that lifetime.
    let snapshot = capture(previous.as_deref());
    if snapshot.is_none() {
        FAILED.fetch_add(1, Relaxed);
    }
    let mut live = write(registry);
    if let Some(entry) = live
        .bound
        .get_mut(&bound)
        .filter(|r| r.generation == generation)
    {
        if let Some(snapshot) = snapshot {
            entry.snapshot = Some(Arc::new(snapshot));
            TAKEN.fetch_add(1, Relaxed);
            TOTAL_TAKEN.fetch_add(1, Relaxed);
        } else {
            let ended = live.remove(bound, len);
            drop(live);
            end(ended);
        }
    }
}
pub fn released(at: usize, len: usize) {
    mapping_changed(at, len.max(1));
}
pub(crate) fn mapping_changed(at: usize, len: usize) {
    if let Some(r) = REGISTRY.get() {
        end_touching(r, at, len);
    }
}
pub(crate) fn written(at: usize, len: usize) {
    if let Some(r) = REGISTRY.get() {
        WRITTEN.fetch_add(end_touching(r, at, len) as u64, Relaxed);
    }
}

// The write paths: no lock unless a live range may be touched, and the write
// lock only when one is.
fn end_touching(registry: &RwLock<Registry>, at: usize, len: usize) -> usize {
    let to = at.saturating_add(len);
    if !maybe(at, to) || !read(registry).touches(at, to) {
        return 0;
    }
    let ended = write(registry).remove(at, len);
    let n = ended.len();
    end(ended);
    n
}

pub(crate) fn overlaps(from: usize, to: usize) -> bool {
    maybe(from, to)
        && REGISTRY.get().is_some_and(|r| {
            intersecting(&read(r).bound, from, to)
                .any(|(_, r)| r.end > from && r.snapshot.is_some())
        })
}

#[derive(Default)]
pub(crate) struct Held {
    ranges: BTreeMap<usize, (u64, Vec<(usize, usize)>)>,
    prune_at: usize,
}

impl Held {
    fn covers(&self, p: usize, generation: u64, a: usize, b: usize) -> bool {
        self.ranges.get(&p).is_some_and(|(g, spans)| {
            *g == generation && spans.iter().any(|&(x, y)| x <= a && b <= y)
        })
    }

    fn take(
        &mut self,
        p: usize,
        generation: u64,
        from: usize,
        to: usize,
        mut apply: impl FnMut(usize, usize) -> usize,
    ) -> (usize, usize) {
        let (old, spans) = self.ranges.entry(p).or_default();
        if *old != generation {
            spans.clear();
            *old = generation;
        }
        let mut at = from;
        let mut copied = 0;
        let mut skipped = 0;
        for &(a, b) in spans.iter() {
            if b <= at {
                continue;
            }
            if a >= to {
                break;
            }
            if at < a {
                copied += apply(at, a);
            }
            skipped += b.min(to) - at.max(a);
            at = b.min(to);
        }
        if at < to {
            copied += apply(at, to);
        }
        if skipped != to - from {
            let i = spans.partition_point(|&(_, b)| b < from);
            let j = spans.partition_point(|&(a, _)| a <= to);
            let span = if i == j {
                (from, to)
            } else {
                (from.min(spans[i].0), to.max(spans[j - 1].1))
            };
            spans.splice(i..j, [span]);
        }
        (copied, skipped)
    }
}

fn skipped(bytes: usize, watch: (bool, bool)) {
    if bytes != 0 {
        QUERIES.fetch_add(watch.0 as u64, Relaxed);
        GUARDED.fetch_add(watch.1 as u64, Relaxed);
        SKIPPED.fetch_add(bytes as u64, Relaxed);
    }
}

// None leaves the ordinary clean test in charge. A partly covered request
// still has to process its gaps and any not-yet-reconciled snapshot bytes.
pub(crate) fn known(
    held: &Mutex<Held>,
    from: usize,
    to: usize,
    watch: (bool, bool),
) -> Option<bool> {
    let registry = REGISTRY.get()?;
    if !maybe(from, to) {
        return None;
    }
    let held = held.lock().unwrap();
    let live = read(registry);
    // Only a whole held span answers. Anything else stays with the ordinary
    // clean test: answering "changed" for a span that merely touches a final
    // range sent every such span to a refresh (twice the refreshes in RDC1).
    covered(&held, &live, from, to, watch).filter(|&known| known)
}

fn covered(
    held: &Held,
    live: &Registry,
    from: usize,
    to: usize,
    watch: (bool, bool),
) -> Option<bool> {
    let mut at = from;
    for (&p, r) in
        intersecting(&live.bound, from, to).filter(|(_, r)| r.end > from && r.snapshot.is_some())
    {
        if p > at || !held.covers(p, r.generation, at, r.end.min(to)) {
            return Some(false);
        }
        at = r.end.min(to);
        if at == to {
            skipped(to - from, watch);
            return Some(true);
        }
    }
    (at != from).then_some(false)
}

pub(crate) fn registry() -> Option<&'static RwLock<Registry>> {
    REGISTRY.get()
}

pub(crate) fn refresh(
    registry: &RwLock<Registry>,
    held: &Mutex<Held>,
    from: usize,
    to: usize,
    watch: (bool, bool),
    mut copy: impl FnMut(usize, &[u8]) -> usize,
    mut plain: impl FnMut(usize, usize) -> usize,
) -> Option<usize> {
    // Serialize generation selection and publication for this shadow. No registry
    // lock spans a memory read, which may enter the mapping or guard handlers.
    if !maybe(from, to) {
        return None;
    }
    let mut held = held.lock().unwrap();
    let live = read(registry);
    match covered(&held, &live, from, to, watch) {
        Some(true) => return Some(0),
        None => return None,
        Some(false) => {}
    }
    if held.ranges.len() >= held.prune_at.max(64) {
        held.ranges
            .retain(|p, (g, _)| live.bound.get(p).is_some_and(|r| r.generation == *g));
        held.prune_at = held.ranges.len().saturating_mul(2).max(64);
    }
    let ranges: Vec<_> = intersecting(&live.bound, from, to)
        .filter(|(_, r)| r.end > from)
        .filter_map(|(&p, r)| Some((p, r.end, r.generation, r.snapshot.as_ref()?.clone())))
        .collect();
    drop(live);
    let mut at = from;
    let mut total = 0;
    let mut gaps = Vec::new();
    for (p, end, generation, snapshot) in ranges {
        let (a, b) = (p.max(from), end.min(to));
        if at < a {
            gaps.push((at, a));
        }
        let active = snapshot.live.read().unwrap();
        if !*active {
            gaps.push((a, b));
            at = b;
            continue;
        }
        let (bytes, already) = held.take(p, generation, a, b, |x, y| {
            snapshot.apply(p, x, y, &mut copy)
        });
        total += bytes;
        COPIED.fetch_add(bytes as u64, Relaxed);
        skipped(already, watch);
        at = b;
    }
    if at < to {
        gaps.push((at, to));
    }
    drop(held);
    for (a, b) in gaps {
        total += plain(a, b);
    }
    Some(total)
}

pub(crate) fn guard_fault() {
    FAULTS.fetch_add(1, Relaxed);
}

pub(crate) fn report(frames: u64) {
    if let Some(r) = REGISTRY.get() {
        let (live, retained) = read(r)
            .bound
            .iter()
            .filter(|(_, r)| r.snapshot.is_some())
            .fold((0, 0usize), |(n, bytes), (start, r)| {
                (n + 1, bytes + r.end - start)
            });
        let frames = frames.max(1) as f64;
        tracing::info!(target: "victory_gpu::host",
            "streamed buffers: {live} final ranges live ({retained} bytes), {} generations taken this interval ({} since start), \
             {} placement bytes read, {} bytes copied into shadows, {} failed placement reads, \
             {} watched spans skipped, {} guarded spans skipped, {} guard write faults observed, \
             {} already-held bytes skipped, {} ranges ended by layer writes; registry waits/frame {:.2}, {:.3} ms/frame",
            TAKEN.swap(0,Relaxed), TOTAL_TAKEN.load(Relaxed), READ_BYTES.swap(0,Relaxed), COPIED.swap(0,Relaxed),
            FAILED.swap(0,Relaxed), QUERIES.swap(0,Relaxed), GUARDED.swap(0,Relaxed),FAULTS.swap(0,Relaxed),
            SKIPPED.swap(0,Relaxed), WRITTEN.swap(0,Relaxed), WAITS.swap(0,Relaxed) as f64/frames,
            WAIT_NS.swap(0,Relaxed) as f64/1e6/frames);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn place_bytes(registry: &RwLock<Registry>, at: usize, bytes: &[u8]) {
        publish(registry, Class::Streamed, at, at, bytes.len(), |previous| {
            Snapshot::capture(
                at,
                bytes.len(),
                previous,
                |_, _, _| false,
                |_, _| 0,
                |p, out| {
                    out.copy_from_slice(&bytes[p - at..p - at + out.len()]);
                    true
                },
            )
        });
    }

    #[cfg(windows)]
    #[test]
    fn already_taken_or_republished_equal_bytes_do_not_upload() {
        let registry = RwLock::default();
        let held = Mutex::default();
        let mut mapped = [0u8; 12];
        let shadow = crate::shadow::Shadow::unbacked(100, mapped.as_mut_ptr(), 12, true);
        let data = [0, 3, 4, 0, 0, 5];
        place_bytes(&registry, 103, &data);
        let apply = || {
            refresh(
                &registry,
                &held,
                103,
                109,
                (true, false),
                |a, bytes| shadow.apply_final(a, bytes),
                |_, _| panic!("unexpected gap"),
            )
        };
        assert_eq!(apply(), Some(3));
        assert_eq!(&mapped[3..9], &data);
        assert_eq!(shadow.take_dirty(), vec![(4, 6), (8, 9)]);
        assert_eq!(
            refresh(
                &registry,
                &held,
                103,
                109,
                (true, false),
                |_, _| panic!("second refresh copied"),
                |_, _| panic!("second refresh queried")
            ),
            Some(0)
        );
        place_bytes(&registry, 103, &data);
        assert_eq!(apply(), Some(0));
        assert!(shadow.card_dirty_now().is_empty());
    }

    #[test]
    fn failed_placement_leaves_normal_refresh_in_charge_until_replacement() {
        let registry = RwLock::default();
        let held = Mutex::default();
        place_bytes(&registry, 20, &[7; 8]);
        publish(&registry, Class::Streamed, 20, 20, 8, |prev| {
            Snapshot::capture(
                20,
                8,
                prev,
                |_, _, _| false,
                |_, _| 0,
                |_, dst| {
                    dst[0] = 9;
                    false
                },
            )
        });
        let mut plain = 0;
        for _ in 0..2 {
            let bytes = refresh(
                &registry,
                &held,
                20,
                28,
                (false, false),
                |_, _| panic!("failed sample accepted"),
                |_, _| panic!("unexpected gap"),
            )
            .unwrap_or_else(|| {
                plain += 1;
                0
            });
            assert_eq!(bytes, 0);
        }
        assert_eq!(plain, 2);
        place_bytes(&registry, 20, &[2; 8]);
        assert_eq!(
            refresh(
                &registry,
                &held,
                18,
                30,
                (false, false),
                |_, src| {
                    assert_eq!(src, &[2; 8]);
                    src.len()
                },
                |a, b| b - a
            ),
            Some(12)
        );
    }

    #[test]
    fn a_release_during_capture_cancels_publication() {
        let registry = RwLock::default();
        publish(&registry, Class::Streamed, 10, 10, 4, |_| {
            end(write(&registry).remove(10, 4));
            Some(Snapshot {
                pages: Vec::new(),
                live: RwLock::new(true),
            })
        });
        assert!(read(&registry).bound.is_empty());
    }

    #[test]
    fn unchanged_pages_are_shared_and_the_last_read_stops_at_the_published_end() {
        let size = PIECE + 3;
        let mut reads = Vec::new();
        let mut capture = |prev: Option<&Snapshot>| {
            Snapshot::capture(
                100,
                size,
                prev,
                |at, _, _| at == 100,
                |_, _| 1,
                |at, bytes| {
                    reads.push((at, bytes.len()));
                    true
                },
            )
            .unwrap()
        };
        let old = capture(None);
        let new = capture(Some(&old));
        assert!(Arc::ptr_eq(&old.pages[0], &new.pages[0]));
        assert_eq!(reads, [(100, PIECE), (100 + PIECE, 3), (100 + PIECE, 3)]);
    }

    #[test]
    fn generations_and_alias_writes() {
        let mut r = Registry::default();
        r.place(Class::Streamed, 100, 200, 20, &mut Vec::new());
        let old = r.bound[&200].generation;
        r.place(Class::Streamed, 100, 200, 20, &mut Vec::new());
        assert_ne!(r.bound[&200].generation, old);
        r.place(Class::Streamed, 120, 220, 10, &mut Vec::new());
        assert_eq!(r.remove(119, 2).len(), 2);
        assert!(r.bound.is_empty() && r.origins.is_empty());
    }

    #[test]
    fn writes_beside_every_final_range_take_no_lock() {
        // Addresses no other test uses, so the shared block slots are this test's.
        let (origin, bound, len) = (0x5123_0000, 0x6234_0000, 3 << BLOCK_SHIFT);
        let registry = RwLock::default();
        assert!(!maybe(bound, bound + len));
        place_bytes(&registry, bound, &vec![1; len]);
        // place_bytes places at origin == bound; place a second, aliased one too.
        let _ = write(&registry).place(
            Class::Streamed,
            origin,
            origin + (64 << 20),
            len,
            &mut Vec::new(),
        );
        assert!(maybe(bound + len - 1, bound + len));
        assert!(maybe(origin, origin + 1));
        {
            // Held for writing: a write path that touches no final range must
            // return without asking for the lock, or this would deadlock.
            let _held = write(&registry);
            assert_eq!(end_touching(&registry, 0x7345_0000, 4096), 0);
        }
        assert_eq!(end_touching(&registry, bound + 8, 1), 1);
        assert!(!maybe(bound, bound + len));
        assert_eq!(end_touching(&registry, origin, 1), 1);
        assert!(!maybe(origin, origin + len) && read(&registry).bound.is_empty());
    }
}
