use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{LazyLock, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::{GUID, HRESULT, IUnknown, Interface};

const MIB: u64 = 1 << 20;

pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| victory_core::env::var_os("VICTORY_MEMORY_TARGET").is_some_and(|v| v == "1"))
}

pub(crate) fn texture_reserve_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    enabled()
        && *ON.get_or_init(|| {
            victory_core::env::var_os("VICTORY_TEXTURE_FREE_RESERVE").is_some_and(|v| v == "1")
        })
}

pub(crate) fn copy_admission_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    enabled()
        && *ON.get_or_init(|| {
            victory_core::env::var_os("VICTORY_COPY_SAMPLE_ADMISSION").is_some_and(|v| v == "1")
        })
}

// Approach after a GPL-3.0 runner fork.
fn free_target(budget: u64, used: u64, target: u64) -> u64 {
    let reserve = (budget / 16).clamp(256 * MIB, 1024 * MIB);
    used.saturating_add(reserve).saturating_sub(target)
}

pub(crate) fn texture_free_target([budget, used, ..]: [u64; 4]) -> u64 {
    free_target(budget, used, target(budget, reserve()))
}

#[derive(Default)]
struct CopyAdmission {
    sample: Option<[u64; 4]>,
    sampled_at: Option<u64>,
    added: u64,
    in_progress: u64,
    admitted: u64,
    refused: u64,
}

impl CopyAdmission {
    fn reserve(&mut self, now: u64, bytes: u64, sample: impl FnOnce() -> Option<[u64; 4]>) -> bool {
        if self
            .sampled_at
            .is_none_or(|at| now.saturating_sub(at) >= 50)
        {
            self.sample = sample();
            self.sampled_at = Some(now);
            self.added = 0;
        }
        // Approach after a GPL-3.0 runner fork.
        let projected = self.in_progress.saturating_add(bytes);
        if self.sample.is_some_and(|[budget, used, ..]| {
            used.saturating_add(self.added).saturating_add(projected) > budget / 10 * 8
        }) {
            self.refused += bytes;
            return false;
        }
        self.in_progress = projected;
        true
    }

    fn finish(&mut self, bytes: u64, made: bool) {
        self.in_progress -= bytes;
        if made {
            self.added = self.added.saturating_add(bytes);
            self.admitted += bytes;
        }
    }
}

static COPIES: LazyLock<Mutex<CopyAdmission>> =
    LazyLock::new(|| Mutex::new(CopyAdmission::default()));

pub(crate) fn admit_copy<T>(
    bytes: u64,
    sample: impl FnOnce() -> Option<[u64; 4]>,
    make: impl FnOnce() -> Option<T>,
) -> Option<T> {
    let reserved = COPIES.lock().unwrap_or_else(|e| e.into_inner()).reserve(
        crate::host::now_ms(),
        bytes,
        sample,
    );
    if !reserved {
        return None;
    }
    let made = make();
    COPIES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .finish(bytes, made.is_some());
    made
}

fn ledger() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| victory_core::env::var_os("VICTORY_MEMORY_LEDGER").is_some_and(|v| v == "1"))
}

fn reserve() -> u64 {
    static RESERVE: OnceLock<u64> = OnceLock::new();
    *RESERVE.get_or_init(|| {
        victory_core::env::var("VICTORY_MEMORY_RESERVE_MB")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(384)
            .saturating_mul(MIB)
    })
}

fn target(budget: u64, reserve: u64) -> u64 {
    budget.saturating_sub(reserve)
}

pub(crate) fn excess(memory: [u64; 4], growth: u64) -> u64 {
    memory[1]
        .saturating_add(growth)
        .saturating_sub(target(memory[0], reserve()))
}

static NEEDED: AtomicU64 = AtomicU64::new(0);
static GROWTH_PAST: AtomicU64 = AtomicU64::new(0);
static EMPTY_RECLAIMED: AtomicU64 = AtomicU64::new(0);
static IDLE_RECLAIMED: AtomicU64 = AtomicU64::new(0);

pub(crate) fn empty_reclaimed(bytes: u64) {
    EMPTY_RECLAIMED.fetch_add(bytes, Relaxed);
}

pub(crate) fn idle_reclaimed(bytes: u64) {
    IDLE_RECLAIMED.fetch_add(bytes, Relaxed);
}

pub(crate) fn needed() -> u64 {
    NEEDED.load(Relaxed)
}

static REQUESTED: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
struct Acquisitions {
    sample: Option<(u64, [u64; 4])>,
    added: u64,
    in_progress: u64,
}

static ACQUISITIONS: LazyLock<Mutex<Acquisitions>> =
    LazyLock::new(|| Mutex::new(Acquisitions::default()));

/// Reserve growth across local pools before making a driver call. Count
/// successful allocations since the DXGI sample and concurrent reservations.
pub(crate) fn grow<T>(bytes: u64, make: impl FnOnce() -> Option<T>) -> Option<T> {
    if ledger() {
        REQUESTED.fetch_add(bytes, Relaxed);
    }
    if !enabled() {
        return make();
    }
    let mut state = ACQUISITIONS.lock().unwrap_or_else(|e| e.into_inner());
    let now = crate::host::now_ms();
    if state
        .sample
        .is_none_or(|(at, _)| now.saturating_sub(at) >= 50)
    {
        state.sample = crate::host::host()
            .and_then(|h| h.video_memory())
            .map(|memory| (now, memory));
        state.added = 0;
    }
    let projected = state.in_progress.saturating_add(bytes);
    if let Some((_, memory)) = state.sample {
        let past = excess(memory, state.added.saturating_add(projected));
        if past != 0 {
            NEEDED.fetch_max(bytes, Relaxed);
            GROWTH_PAST.fetch_max(past, Relaxed);
            return None;
        }
    }
    state.in_progress = projected;
    drop(state);
    let allocation = make();
    let mut state = ACQUISITIONS.lock().unwrap_or_else(|e| e.into_inner());
    state.in_progress -= bytes;
    if allocation.is_some() {
        state.added = state.added.saturating_add(bytes);
    }
    allocation
}

pub(crate) fn reclaim_need() -> u64 {
    NEEDED.swap(0, Relaxed)
}

pub(crate) fn keep_reclaim_need(bytes: u64) {
    NEEDED.fetch_max(bytes, Relaxed);
}

#[derive(Clone, Copy)]
pub(crate) enum Purpose {
    Buffers,
    Targets,
    Transfer,
    Copies,
    Textures,
    TextureFallback,
}

#[derive(Clone, Copy)]
struct Charge {
    purpose: Option<Purpose>,
    bytes: u64,
    local: bool,
    pending: bool,
}

static CHARGES: LazyLock<Mutex<HashMap<usize, Charge>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static MISSED: AtomicU64 = AtomicU64::new(0);

/// A private-data interface keeps the charge alive through the last host reference.
#[repr(C)]
struct Notice {
    vtable: &'static Vtable,
    refs: AtomicU32,
    key: usize,
}

#[repr(C)]
struct Vtable {
    query: unsafe extern "system" fn(*mut Notice, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut Notice) -> u32,
    release: unsafe extern "system" fn(*mut Notice) -> u32,
}

static VTABLE: Vtable = Vtable {
    query,
    add_ref,
    release,
};

unsafe extern "system" fn query(
    this: *mut Notice,
    iid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return HRESULT(0x8000_4003_u32 as i32);
    }
    // SAFETY: COM supplies these arguments.
    unsafe {
        *out = std::ptr::null_mut();
        if iid.as_ref() == Some(&IUnknown::IID) {
            add_ref(this);
            *out = this.cast();
            return HRESULT(0);
        }
    }
    HRESULT(0x8000_4002_u32 as i32)
}

unsafe extern "system" fn add_ref(this: *mut Notice) -> u32 {
    // SAFETY: the caller holds a reference.
    unsafe { (*this).refs.fetch_add(1, Relaxed) + 1 }
}

unsafe extern "system" fn release(this: *mut Notice) -> u32 {
    // SAFETY: the last COM reference owns the box.
    let left = unsafe {
        (*this)
            .refs
            .fetch_sub(1, std::sync::atomic::Ordering::AcqRel)
            - 1
    };
    if left == 0 {
        let notice = unsafe { Box::from_raw(this) };
        CHARGES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&notice.key);
    }
    left
}

pub(crate) fn committed(
    device: &ID3D12Device,
    object: &ID3D12Resource,
    desc: &D3D12_RESOURCE_DESC,
    heap: &D3D12_HEAP_PROPERTIES,
    purpose: Purpose,
) {
    if !ledger() {
        return;
    }
    // SAFETY: the same description used for the successful creation.
    let bytes = unsafe { device.GetResourceAllocationInfo(0, &[*desc]) }.SizeInBytes;
    if bytes == u64::MAX {
        MISSED.fetch_add(1, Relaxed);
        return;
    }
    let local = matches!(
        heap.Type,
        D3D12_HEAP_TYPE_DEFAULT | D3D12_HEAP_TYPE_GPU_UPLOAD
    ) || heap.Type == D3D12_HEAP_TYPE_CUSTOM
        && heap.MemoryPoolPreference == D3D12_MEMORY_POOL_L1;
    track(object, Some(purpose), bytes, local);
}

pub(crate) fn pooled(object: &ID3D12Resource, bytes: u64) {
    if ledger() {
        track(object, None, bytes, true);
    }
}

fn track(object: &ID3D12Object, purpose: Option<Purpose>, bytes: u64, local: bool) {
    let key = object.as_raw() as usize;
    CHARGES.lock().unwrap_or_else(|e| e.into_inner()).insert(
        key,
        Charge {
            purpose,
            bytes,
            local,
            pending: false,
        },
    );
    const KEY: GUID = GUID::from_u128(0x0289cc35_6f52_43ae_8df7_e7c8fca694bb);
    let notice = Box::into_raw(Box::new(Notice {
        vtable: &VTABLE,
        refs: AtomicU32::new(1),
        key,
    }));
    // SAFETY: the box implements IUnknown and transfers its first reference.
    unsafe {
        let notice = IUnknown::from_raw(notice.cast());
        if object.SetPrivateDataInterface(&KEY, &notice).is_err() {
            MISSED.fetch_add(1, Relaxed);
        }
    }
}

pub(crate) fn copy_buffer(object: &ID3D12Resource) {
    if ledger()
        && let Some(charge) = CHARGES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&(object.as_raw() as usize))
    {
        charge.purpose = Some(Purpose::Copies);
    }
}

pub(crate) fn pending(object: &ID3D12Resource) {
    if ledger()
        && let Some(charge) = CHARGES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&(object.as_raw() as usize))
    {
        charge.pending = true;
    }
}

pub(crate) fn sample(memory: impl FnOnce() -> Option<[u64; 4]>) {
    if !ledger() && !enabled() {
        return;
    }
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = crate::host::now_ms();
    let last = LAST.load(Relaxed);
    if now < last.saturating_add(1000)
        || LAST.compare_exchange(last, now, Relaxed, Relaxed).is_err()
    {
        return;
    }
    if copy_admission_enabled() {
        let (admitted, refused) = {
            let mut copies = COPIES.lock().unwrap_or_else(|e| e.into_inner());
            (
                std::mem::take(&mut copies.admitted),
                std::mem::take(&mut copies.refused),
            )
        };
        tracing::info!(
            "card copy admission, admitted {} bytes, refused {} bytes since the last look",
            admitted,
            refused
        );
    }
    let Some(memory @ [budget, used, shared_budget, shared_used]) = memory() else {
        return;
    };
    let mb = |bytes: u64| bytes >> 20;
    let target = target(budget, reserve());
    let needed = needed();
    let growth_past = GROWTH_PAST.swap(0, Relaxed);
    let empty_reclaimed = EMPTY_RECLAIMED.swap(0, Relaxed);
    let idle_reclaimed = IDLE_RECLAIMED.swap(0, Relaxed);
    if !ledger() {
        tracing::info!(
            "memory target, card use {} MB, target {} MB, needed block growth {} MB, returned empty blocks {} MB, retired idle pieces {} MB",
            mb(used),
            mb(target),
            mb(needed),
            mb(empty_reclaimed),
            mb(idle_reclaimed),
        );
        return;
    }
    let [textures, staging, pages] = crate::pool::ledger();
    let tiles = crate::tiles::ledger();
    let mut pooled_pending = 0;
    let mut totals = [[0u64; 2]; 6];
    let requested = REQUESTED.swap(0, Relaxed);
    let mut pending = 0;
    for charge in CHARGES.lock().unwrap_or_else(|e| e.into_inner()).values() {
        if let Some(purpose) = charge.purpose {
            totals[purpose as usize][usize::from(!charge.local)] += charge.bytes;
            if charge.pending {
                pending += charge.bytes;
            }
        } else if charge.pending {
            pooled_pending += charge.bytes;
        }
    }
    let card_backing =
        textures[0] + pages[0] + tiles[0] + totals.iter().map(|group| group[0]).sum::<u64>();
    let pc_backing = staging[0] + totals.iter().map(|group| group[1]).sum::<u64>();
    let committed: u64 = totals.iter().flatten().sum();
    let pool_live = textures[1] + pages[1];
    let pooled_pending = pooled_pending.min(pool_live);
    let live = committed - pending + pool_live - pooled_pending + staging[1] + tiles[1];
    let free = textures[2] + staging[2] + pages[2] + tiles[2];
    let pending = pending + pooled_pending + textures[3] + staging[3] + pages[3];
    let [buffers, targets, transfer, copies, dedicated, fallback] = totals;
    let pair = |totals: [u64; 2]| format!("{}/{}", totals[0], totals[1]);
    tracing::info!(
        "memory ledger, card use {} of {} MB, PC shared use {} of {} MB, card target {} MB (enabled {}), use past target {} bytes; texture blocks {} bytes, texture page heaps {} bytes, on-demand tile heaps {} bytes, staging blocks {} bytes; committed backing by intended card/PC placement in bytes: buffers {}, render targets {}, upload/readback {}, shadows/copies {}, dedicated textures {}, texture fallback {}; DXGI minus tracked card/PC {}/{} bytes; live {} bytes, free in blocks {} bytes, pending release {} bytes, requested block growth {} bytes, needed block growth {} bytes, denied growth past target {} bytes, returned empty blocks {} bytes, retired idle pieces {} bytes, missed charges {}",
        mb(used),
        mb(budget),
        mb(shared_used),
        mb(shared_budget),
        mb(target),
        enabled(),
        excess(memory, 0),
        textures[0],
        pages[0],
        tiles[0],
        staging[0],
        pair(buffers),
        pair(targets),
        pair(transfer),
        pair(copies),
        pair(dedicated),
        pair(fallback),
        i128::from(used) - i128::from(card_backing),
        i128::from(shared_used) - i128::from(pc_backing),
        live,
        free,
        pending,
        requested,
        needed,
        growth_past,
        empty_reclaimed,
        idle_reclaimed,
        MISSED.load(Relaxed),
    );
}

/// Rank blocks by their most recently used piece. A missing live piece
/// means the block cannot be returned by this sweep.
pub(crate) fn oldest_blocks(
    candidates: Vec<(usize, u64, u64, u64, usize)>,
    limit: usize,
) -> Vec<(u64, usize)> {
    let mut blocks = std::collections::BTreeMap::new();
    for (block, bytes, live, age, at) in candidates {
        let (total, _, newest, pieces) = blocks
            .entry(block)
            .or_insert_with(|| (0, live, 0, Vec::new()));
        *total += bytes;
        *newest = (*newest).max(age);
        pieces.push((age, at));
    }
    let mut eligible: Vec<_> = blocks
        .into_iter()
        .filter_map(|(block, (total, live, newest, pieces))| {
            (total == live).then_some((newest, block, pieces))
        })
        .collect();
    eligible.sort_unstable_by_key(|(newest, block, _)| (*newest, *block));
    eligible
        .into_iter()
        .take(limit)
        .flat_map(|(_, _, pieces)| pieces)
        .collect()
}

pub(crate) fn reserve_order(mut candidates: Vec<(bool, bool, u64, usize)>) -> Vec<(u64, usize)> {
    candidates.sort_unstable_by_key(|&(empties, fits, age, at)| (!empties, !fits, age, at));
    candidates
        .into_iter()
        .map(|(_, _, age, at)| (age, at))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_reserve_clamps_to_the_budget_and_accounts_for_target() {
        assert_eq!(free_target(2 * 1024 * MIB, 400 * MIB, 1500 * MIB), 0);
        assert_eq!(
            free_target(2 * 1024 * MIB, 1450 * MIB, 1500 * MIB),
            206 * MIB
        );
        assert_eq!(free_target(6400 * MIB, 6000 * MIB, 6016 * MIB), 384 * MIB);
        assert_eq!(
            free_target(32 * 1024 * MIB, 30000 * MIB, 30000 * MIB),
            1024 * MIB
        );
    }

    #[test]
    fn reserve_prefers_empty_blocks_then_needed_classes_then_oldest() {
        assert_eq!(
            reserve_order(vec![
                (false, false, 1, 1),
                (false, true, 3, 3),
                (true, false, 4, 4),
                (false, true, 2, 2),
            ]),
            [(4, 4), (2, 2), (3, 3), (1, 1)],
        );
    }

    #[test]
    fn copy_admission_refreshes_budget_and_keeps_in_flight_reservations() {
        let mut copies = CopyAdmission::default();
        assert!(copies.reserve(0, 9, || Some([100, 60, 0, 0])));
        copies.finish(9, true);
        assert!(copies.reserve(1, 10, || unreachable!()));
        assert!(!copies.reserve(2, 2, || unreachable!()));
        assert!(!copies.reserve(50, 4, || Some([80, 51, 0, 0])));
        copies.finish(10, false);
        assert!(copies.reserve(51, 13, || unreachable!()));
        copies.finish(13, true);
        assert!(!copies.reserve(52, 1, || unreachable!()));
        assert!(copies.reserve(100, 1, || Some([110, 64, 0, 0])));
        copies.finish(1, true);
        assert_eq!(
            (copies.admitted, copies.refused, copies.in_progress),
            (23, 7, 0)
        );
    }

    #[test]
    fn reclaim_uses_oldest_complete_block_before_newer_blocks() {
        let candidates = vec![
            (0, 1, 2, 1, 10), // Another piece remains in use.
            (1, 1, 2, 2, 11),
            (1, 1, 2, 8, 12),
            (2, 1, 2, 4, 13),
            (2, 1, 2, 5, 14),
        ];
        assert_eq!(oldest_blocks(candidates, 1), [(4, 13), (5, 14)]);
    }

    #[test]
    fn target_tracks_budget_changes_and_saturates() {
        let budgets = [6163, 6424, 6141];
        assert_eq!(
            budgets.map(|budget| target(budget * MIB, 384 * MIB) / MIB),
            [5779, 6040, 5757]
        );
        assert_eq!(target(200 * MIB, 384 * MIB), 0);
    }
}
