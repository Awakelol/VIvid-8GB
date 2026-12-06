use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};

use crate::queue::PublicationWork;
use crate::resource::HostTexture;

use windows::core::Interface;

use super::{
    D3D12_CPU_DESCRIPTOR_HANDLE, D3D12_DESCRIPTOR_HEAP_DESC,
    D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, D3D12_RESOURCE_DIMENSION_BUFFER,
    D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
    D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, HostHeap, ID3D12DescriptorHeap, ID3D12Resource,
    Kept, View, host, is_texture_view, make_twinned, make_with_owner, null_for, record_key,
    view_at,
};

pub(crate) fn show_new_later() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        victory_core::env::var_os("VICTORY_SHOW_NEW_LATER").is_some_and(|value| value == "1")
    })
}

// approach after a GPL-3.0 runner fork
// A backing takes its cutoff before it can be shared. Every descriptor of
// the backing uses the same cutoff, including views written much later.
pub(crate) struct Cutoff {
    queued_through: Option<u64>,
    after: u64,
}

impl Cutoff {
    pub(crate) fn new() -> Self {
        Self {
            queued_through: PublicationWork::queued_through(),
            after: crate::host::submissions().0,
        }
    }

    fn ready(&mut self) -> bool {
        let handed_off = self.queued_through.is_none_or(PublicationWork::handed_off);
        let (started, finished) = crate::host::submissions();
        self.completed(handed_off, started, finished)
    }

    fn completed(&mut self, handed_off: bool, started: u64, finished: u64) -> bool {
        if self.queued_through.is_some() {
            if !handed_off {
                return false;
            }
            self.queued_through = None;
            // Older jobs have a host serial or were discarded. Later jobs
            // can still be queued and do not prevent this cutoff advancing.
            self.after = started;
        }
        finished >= self.after
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Write {
    Mirror,
    Remake,
    Uploaded,
}

struct Pending {
    key: u64,
    uploaded: bool,
    backing: ID3D12Resource,
    owner: Arc<HostTexture>,
    since: u64,
}

#[derive(Default)]
pub(super) struct PendingTextures {
    // A CPU-only heap page holds the pending bytes for its title slots.
    pages: HashMap<u32, ID3D12DescriptorHeap>,
    slots: HashMap<u32, Pending>,
    owners: HashMap<u32, Arc<HostTexture>>,
}

impl PendingTextures {
    fn stage(
        &mut self,
        index: u32,
        step: u32,
        neutral: bool,
    ) -> Option<D3D12_CPU_DESCRIPTOR_HANDLE> {
        const PAGE: u32 = 256;
        use std::collections::hash_map::Entry;
        let heap = match self.pages.entry(index / PAGE) {
            Entry::Occupied(page) => page.into_mut(),
            Entry::Vacant(page) => {
                // SAFETY: a CPU-only descriptor heap.
                let heap = unsafe {
                    host()?
                        .device
                        .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                            Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                            NumDescriptors: PAGE + 1,
                            ..Default::default()
                        })
                }
                .inspect_err(
                    |error| tracing::warn!(%error, "no CPU descriptor heap for delayed textures"),
                )
                .ok()?;
                page.insert(heap)
            }
        };
        // SAFETY: the heap stays live. The real descriptor is protected by
        // the title slot lock and the spare null slot by the staging lock.
        let start = unsafe { heap.GetCPUDescriptorHandleForHeapStart().ptr };
        let index = if neutral { PAGE } else { index % PAGE };
        Some(D3D12_CPU_DESCRIPTOR_HANDLE {
            ptr: start + (index * step) as usize,
        })
    }
}

/// A GPU write and the barriers around it must use the same backing.
fn sampled_only(flags: u32) -> bool {
    let writable = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET
        | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL
        | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
    flags & writable.0 as u32 == 0
}

fn publication_ready(owner: &HostTexture) -> bool {
    owner.publication.as_ref().is_none_or(|cutoff| {
        cutoff
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .ready()
    })
}

impl HostHeap {
    /// Writes a title slot under its Made lock. Err leaves publication
    /// pending, with the old backing or a typed null still in the slot.
    pub(super) fn write_title(
        &self,
        index: u32,
        key: u64,
        view: &View,
        write: Write,
    ) -> Result<Option<Kept>, ()> {
        if !show_new_later() || self.sampler || !is_texture_view(view) {
            if show_new_later() && !self.sampler {
                self.cancel_new_texture(index);
            }
            let twin = if write == Write::Mirror {
                self.twin(index)
            } else {
                None
            };
            let kept = make_twinned(view, self.at(index), twin);
            if kept.is_some() {
                self.put(index);
            }
            return Ok(kept);
        }

        let at = self
            .pending_textures()
            .stage(index, self.step, false)
            .ok_or(())?;
        let mut owner = None;
        let Some(Some(backing)) = make_with_owner(view, at, None, Some(&mut owner)) else {
            self.cancel_new_texture(index);
            return Ok(None);
        };
        let Some(owner) = owner else {
            self.cancel_new_texture(index);
            return Ok(None);
        };
        let current = self.kept_in(index);
        let mut textures = self.pending_textures();
        let mut pending = textures.slots.remove(&index);
        if !sampled_only(owner.flags())
            || current
                .as_ref()
                .is_some_and(|old| old.as_raw() == backing.as_raw())
            || publication_ready(&owner)
        {
            if let Some(previous) = pending {
                record_delay(previous.since);
            }
        } else {
            if let Some(previous) = pending.as_ref()
                && (previous.key != key || previous.backing.as_raw() != backing.as_raw())
            {
                record_delay(previous.since);
                pending = None;
            }
            let new = pending.is_none();
            let mut pending = pending.unwrap_or_else(|| Pending {
                key,
                uploaded: false,
                backing: backing.clone(),
                owner: owner.clone(),
                since: crate::host::now_ms(),
            });
            pending.uploaded |= write == Write::Uploaded;
            textures.slots.insert(index, pending);
            if new {
                DELAYED.fetch_add(1, Relaxed);
                KEPT_OLD.fetch_add(u64::from(current.is_some()), Relaxed);
                if current.is_none() && self.made.get(index) == Some(0) {
                    // Initial heap nulls are generic 2D SRVs. A waiting cube,
                    // array or volume needs its own dimension while it waits.
                    let neutral = textures
                        .stage(index, self.step, true)
                        .expect("staging page exists");
                    null_for(view, neutral);
                    self.copy_from(index, neutral);
                }
            }
            return Err(());
        }
        drop(textures);
        self.copy_from(index, at);
        self.clear_twin(index);
        self.keep_tile_owner(index, owner.tiled.is_some().then_some(owner));
        Ok(Some(Some(backing)))
    }

    fn pending_textures(&self) -> std::sync::MutexGuard<'_, PendingTextures> {
        self.new_textures
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    pub(super) fn upload_waits_for_publication(&self, index: u32, key: u64) -> bool {
        self.pending_textures()
            .slots
            .get(&index)
            .is_some_and(|pending| pending.key == key && pending.uploaded)
    }

    pub(super) fn cancel_new_texture(&self, index: u32) {
        if let Some(pending) = self.pending_textures().slots.remove(&index) {
            record_delay(pending.since);
        }
    }

    /// Clearing an older alias must leave a newer staged record in place.
    pub(super) fn cancel_stale_texture(&self, index: u32, key: u64) {
        let mut textures = self.pending_textures();
        if textures
            .slots
            .get(&index)
            .is_some_and(|pending| pending.key == key)
            && let Some(pending) = textures.slots.remove(&index)
        {
            record_delay(pending.since);
        }
    }

    pub(crate) fn publish_new_textures(&self, title: &crate::descriptor::Heap) {
        let slots = self
            .pending_textures()
            .slots
            .keys()
            .copied()
            .collect::<Vec<_>>();
        for index in slots {
            let _made = self.made.lock(index);
            let mut textures = self.pending_textures();
            let Some(pending) = textures.slots.get_mut(&index) else {
                continue;
            };
            if !title
                .handle(index)
                .is_some_and(|handle| record_key(handle) == pending.key)
                || view_at(pending.key as u32, (pending.key >> 32) as u32).is_none()
            {
                let since = pending.since;
                textures.slots.remove(&index);
                record_delay(since);
                continue;
            }
            record_delay(pending.since);
            if !publication_ready(&pending.owner) {
                continue;
            }
            let at = textures
                .stage(index, self.step, false)
                .expect("a pending texture has a CPU descriptor");
            let pending = textures.slots.remove(&index).unwrap();
            drop(textures);
            self.quick_is(index, 0);
            self.copy_from(index, at);
            self.clear_twin(index);
            self.made.set(index, pending.key);
            self.keep_tile_owner(
                index,
                pending.owner.tiled.is_some().then_some(pending.owner),
            );
            self.keep(index, Some(pending.backing));
        }
    }

    fn keep_tile_owner(&self, index: u32, owner: Option<Arc<HostTexture>>) {
        if let Some(owner) = owner {
            let old = self.pending_textures().owners.insert(index, owner.clone());
            if let Some(old) = old
                && !Arc::ptr_eq(&old, &owner)
            {
                retire_backing(Backing::Tiles(old));
            }
        }
    }

    pub(super) fn release_tile_owner(&self, index: u32, resource: Option<&ID3D12Resource>) {
        let mut textures = self.pending_textures();
        if textures.owners.get(&index).is_some_and(|owner| {
            resource.is_none_or(|resource| resource.as_raw() != owner.texture.as_raw())
        }) && let Some(old) = textures.owners.remove(&index)
        {
            drop(textures);
            retire_backing(Backing::Tiles(old));
        }
    }
}

// Keep old backing through the same queue/fence boundary if a slot is
// cleared, superseded or destroyed before the pending texture is shown.
enum Backing {
    Resource(ID3D12Resource),
    Tiles(Arc<HostTexture>),
}

impl Backing {
    fn retire(self) {
        match self {
            Self::Resource(resource) => crate::host::retire_resource(resource),
            Self::Tiles(owner) => crate::host::retire(owner),
        }
    }
}

static RETIRED: Mutex<Vec<(Cutoff, Backing)>> = Mutex::new(Vec::new());

pub(super) fn retire(resource: ID3D12Resource) {
    // SAFETY: a live resource, plain description query.
    if unsafe { resource.GetDesc() }.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
        crate::host::retire_resource(resource);
        return;
    }
    retire_backing(Backing::Resource(resource));
}

fn retire_backing(backing: Backing) {
    let mut cutoff = Cutoff::new();
    if cutoff.ready() {
        backing.retire();
    } else {
        RETIRED
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push((cutoff, backing));
    }
}

impl Drop for HostHeap {
    fn drop(&mut self) {
        if show_new_later() && !self.sampler {
            let textures = self
                .new_textures
                .get_mut()
                .unwrap_or_else(|error| error.into_inner());
            for (_, owner) in textures.owners.drain() {
                retire_backing(Backing::Tiles(owner));
            }
            for kept in self.kept.iter_mut().take(self.count as usize) {
                if let Some(resource) = kept
                    .get_mut()
                    .unwrap_or_else(|error| error.into_inner())
                    .take()
                {
                    retire(resource);
                }
            }
        }
    }
}

static DELAYED: AtomicU64 = AtomicU64::new(0);
static LONGEST: AtomicU64 = AtomicU64::new(0);
static KEPT_OLD: AtomicU64 = AtomicU64::new(0);

fn record_delay(since: u64) {
    LONGEST.fetch_max(crate::host::now_ms().saturating_sub(since), Relaxed);
}

pub(crate) fn poll_retired_textures() {
    let mut ready = Vec::new();
    {
        let mut retired = RETIRED.lock().unwrap_or_else(|error| error.into_inner());
        ready.extend(
            retired
                .extract_if(.., |(cutoff, _)| cutoff.ready())
                .map(|(_, backing)| backing),
        );
    }
    for backing in ready {
        backing.retire();
    }
}

pub(crate) fn line() {
    let delayed = DELAYED.swap(0, Relaxed);
    let longest = LONGEST.swap(0, Relaxed);
    let kept_old = KEPT_OLD.swap(0, Relaxed);
    tracing::info!(
        target: "victory_gpu::host",
        "slots delayed for older GPU work (VICTORY_SHOW_NEW_LATER=1): {delayed}, longest delay {longest} ms, old backing still referenced in {kept_old}"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_texture_waits_for_queued_work_and_then_for_its_fence() {
        let mut cutoff = Cutoff {
            queued_through: Some(9),
            after: 40,
        };
        assert!(!cutoff.completed(false, 40, 40));
        assert!(!cutoff.completed(false, 42, 42));
        // The last older job joined a host submission.
        assert!(!cutoff.completed(true, 43, 42));
        // Later submissions do not extend a cutoff that already has a serial.
        assert!(cutoff.completed(true, 50, 43));
    }

    #[test]
    fn gpu_writable_views_do_not_wait_on_a_previous_backing() {
        let mut resource = [0; 14];
        resource[0] = 3;
        let srv = View::Placed(false, resource, [0; 16]);
        let uav = View::Unordered(0, 0, None);
        assert!(is_texture_view(&srv));
        assert!(!is_texture_view(&uav));
        assert!(sampled_only(0));
        for writable in [
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
            D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL,
        ] {
            assert!(!sampled_only(writable.0 as u32));
        }
    }

    #[test]
    fn a_later_alias_uses_the_backings_already_completed_cutoff() {
        let mut cutoff = Cutoff {
            queued_through: Some(8),
            after: 20,
        };
        assert!(!cutoff.completed(true, 21, 20));
        assert!(cutoff.completed(true, 21, 21));
        // A second slot is written with the same backing while newer work
        // is queued and serial 40 is in flight.
        assert!(cutoff.completed(false, 40, 21));
    }

    #[test]
    fn an_old_backing_is_owned_until_the_fence_completes() {
        let old = Arc::new(());
        let alive = Arc::downgrade(&old);
        let mut retired = vec![(
            Cutoff {
                queued_through: None,
                after: 3,
            },
            old,
        )];
        let released = retired.extract_if(.., |(cutoff, _)| cutoff.completed(true, 3, 2));
        assert_eq!(released.count(), 0);
        assert!(alive.upgrade().is_some());

        let released = retired.extract_if(.., |(cutoff, _)| cutoff.completed(true, 4, 3));
        assert_eq!(released.count(), 1);
        assert!(alive.upgrade().is_none());
    }
}
