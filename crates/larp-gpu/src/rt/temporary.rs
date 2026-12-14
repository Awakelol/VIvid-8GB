//! Temporary build buffers for DRED. Keep only address metadata. A private
//! data callback on the resource observes its actual release, even when the
//! last reference belongs to a list or a compacted-size record.
use std::collections::{BTreeMap, VecDeque};
use std::fmt::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;

use crate::overlay::perf::present_count;

#[derive(Clone, Copy)]
pub(super) enum Kind {
    // The three passes write consecutive regions of one buffer.
    Decoded { vertices_at: u64, direct_at: u64 },
    Scratch,
    Compacted,
    Instances,
}

impl Kind {
    fn slot(self) -> usize {
        match self {
            Self::Decoded { .. } => 0,
            Self::Scratch => 1,
            Self::Compacted => 2,
            Self::Instances => 3,
        }
    }

    fn name(self, offset: u64) -> &'static str {
        match self {
            Self::Decoded { vertices_at, .. } if offset < vertices_at => "decoded indices",
            Self::Decoded { direct_at, .. } if offset < direct_at => "decoded vertices",
            Self::Decoded { .. } => "clamped direct indices",
            Self::Scratch => "rehydrate scratch",
            Self::Compacted => "compacted sizes",
            Self::Instances => "instance descriptions",
        }
    }
}

#[derive(Clone, Copy)]
struct Buffer {
    kind: Kind,
    start: u64,
    len: u64,
}

impl Buffer {
    /// Distance to the closest byte, zero only for a containing range.
    fn distance(self, va: u64) -> u64 {
        self.start.saturating_sub(va).max(va.saturating_sub(self.start).saturating_sub(self.len - 1))
    }

    fn describe(self, text: &mut String, va: u64, age: Option<u64>) {
        let offset = va.saturating_sub(self.start).min(self.len - 1);
        let name = self.kind.name(offset);
        let distance = self.distance(va);
        let relation = if distance == 0 { "inside" } else { "nearest" };
        let _ = write!(text, "; RT temp {relation} {name} {:#x}+{:#x}", self.start, self.len);
        if let Some(frames) = age {
            let _ = write!(text, " released {frames} frames ago");
        } else {
            text.push_str(" live");
        }
        if distance == 0 {
            let _ = write!(text, " offset {offset:#x}");
        } else {
            let side = if va < self.start { "below" } else { "above" };
            let _ = write!(text, " (fault {distance:#x} bytes {side} range)");
        }
    }
}

// Bound each class separately so instance churn cannot evict all the scratch records.
const RECENT: usize = 512;

#[derive(Default)]
struct Registry {
    live: BTreeMap<u64, Buffer>,
    recent: [VecDeque<(Buffer, u64)>; 4],
}

impl Registry {
    fn release(&mut self, id: u64, frame: u64) {
        let Some(buffer) = self.live.remove(&id) else { return };
        let history = &mut self.recent[buffer.kind.slot()];
        if history.len() == RECENT {
            history.pop_front();
        }
        history.push_back((buffer, frame));
    }

    fn describe(&self, text: &mut String, va: u64, frame: u64) {
        // A freed address may already be in use again. Report both candidates.
        if let Some(buffer) = self.live.values().min_by_key(|b| b.distance(va)) {
            buffer.describe(text, va, None);
        } else {
            text.push_str("; RT temp none live");
        }
        let recent = self.recent.iter().flat_map(|q| q.iter().rev());
        if let Some(&(buffer, when)) = recent.min_by_key(|(b, when)| (b.distance(va), std::cmp::Reverse(*when))) {
            buffer.describe(text, va, Some(frame.saturating_sub(when)));
        } else {
            text.push_str("; RT temp no recent releases");
        }
    }
}

static BUFFERS: Mutex<Option<Registry>> = Mutex::new(None);

fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_D3D12_DRED").is_ok_and(|v| v.trim() == "1"))
}

/// The actual resource extent, independent of DRED recording.
pub(super) fn extent(resource: &ID3D12Resource) -> (u64, u64) {
    // SAFETY: the caller owns a live reference.
    unsafe { (resource.GetGPUVirtualAddress(), resource.GetDesc().Width) }
}

pub(super) fn track(resource: &ID3D12Resource, kind: Kind) {
    if !enabled() {
        return;
    }
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    // Never call COM under BUFFERS. The caller owns a live reference through
    // registration. A failed attachment must not leave a phantom live range.
    if !crate::host::watch_rt_temp(resource, id) {
        return;
    }
    let (start, len) = extent(resource);
    if start != 0 && len != 0 {
        let mut buffers = BUFFERS.lock().unwrap_or_else(|e| e.into_inner());
        buffers.get_or_insert_with(Registry::default).live.insert(id, Buffer { kind, start, len });
    }
}

pub(crate) fn released(id: u64) {
    if let Some(buffers) = BUFFERS.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        buffers.release(id, present_count());
    }
}

pub(super) fn describe(text: &mut String, va: u64) {
    if !enabled() {
        return;
    }
    match BUFFERS.try_lock() {
        Ok(buffers) => match buffers.as_ref() {
            Some(registry) => registry.describe(text, va, present_count()),
            None => text.push_str("; RT temp no buffers recorded"),
        },
        Err(_) => text.push_str("; RT temp registry busy"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoded_regions_and_exclusive_end() {
        let kind = Kind::Decoded { vertices_at: 256, direct_at: 768 };
        let b = Buffer { kind, start: 4096, len: 1024 };
        assert_eq!(kind.name(255), "decoded indices");
        assert_eq!(kind.name(256), "decoded vertices");
        assert_eq!(kind.name(768), "clamped direct indices");
        assert_eq!([4095, 4096, 5119, 5120].map(|va| b.distance(va)), [1, 0, 0, 1]);
    }

    #[test]
    fn reused_address_reports_both_lifetimes() {
        let mut r = Registry::default();
        let b = Buffer { kind: Kind::Scratch, start: 0x120000000, len: 0x1000 };
        r.live.insert(1, b);
        r.release(1, 6);
        r.live.insert(2, Buffer { kind: Kind::Instances, ..b });
        let mut text = String::new();
        r.describe(&mut text, b.start + 8, 9);
        assert!(text.contains("inside instance descriptions 0x120000000+0x1000 live offset 0x8"));
        assert!(text.contains("inside rehydrate scratch 0x120000000+0x1000 released 3 frames ago offset 0x8"));
    }

    #[test]
    fn closest_range_then_latest_release_wins() {
        let mut r = Registry::default();
        for (id, kind) in [(1, Kind::Scratch), (2, Kind::Compacted), (3, Kind::Instances)] {
            r.live.insert(id, Buffer { kind, start: if id == 3 { 512 } else { 256 }, len: 16 });
            r.release(id, id);
        }
        let mut text = String::new();
        r.describe(&mut text, 272, 7);
        assert!(text.contains("nearest compacted sizes 0x100+0x10 released 5 frames ago (fault 0x1 bytes above range)"));
    }
}
