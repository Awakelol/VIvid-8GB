//! Host objects for PC libraries the title's calls are redirected to (the
//! FidelityFX upscaler of the PC, `VICTORY_FSR_DLL`). The title holds our
//! console objects; a PC library needs the host device, the host command
//! list the title's list records onto, and the host textures behind the
//! title's.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use crate::object::This;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Debug)]
struct Event {
    operation: &'static str,
    list: usize,
    generation: u64,
    fence: u64,
}

static TRACE: Mutex<std::collections::VecDeque<Event>> =
    Mutex::new(std::collections::VecDeque::new());

pub fn provider_event(operation: &'static str, list: usize, generation: u64, fence: u64) {
    let mut trace = TRACE.lock().unwrap_or_else(|e| e.into_inner());
    if trace.len() == 256 {
        trace.pop_front();
    }
    trace.push_back(Event {
        operation,
        list,
        generation,
        fence,
    });
}

pub fn dump_provider_trace() {
    let events = std::mem::take(&mut *TRACE.lock().unwrap_or_else(|e| e.into_inner()));
    for Event {
        operation,
        list,
        generation,
        fence,
    } in events
    {
        tracing::error!(
            operation,
            list,
            generation,
            fence,
            "FidelityFX recording history"
        );
    }
}

pub(crate) struct ProviderUse {
    list: usize,
    generation: u64,
    fence: Arc<AtomicU64>,
    submission: AtomicU64,
    owner: Option<Arc<dyn Send + Sync>>,
}

impl ProviderUse {
    pub(crate) fn submitted(&self, fence: u64) {
        self.submission.fetch_max(fence, Ordering::Relaxed);
        self.fence.fetch_max(fence, Ordering::Relaxed);
        provider_event("submission", self.list, self.generation, fence);
    }
}

impl Drop for ProviderUse {
    fn drop(&mut self) {
        let required = *self.submission.get_mut();
        if required == 0 || self.owner.is_none() {
            return;
        }
        let completed = crate::host::provider_fence_completed();
        if completed == u64::MAX || completed < required {
            // A failed host wait can reach recycle. Keep the native owner alive
            // even if the failure handler unwinds through this destructor.
            std::mem::forget(self.owner.take());
            crate::host::fail(format_args!(
                "a recorded FidelityFX call was released before fence {required} completed (observed {completed})"
            ));
        }
    }
}

/// Owns the title reference through replay, including cancellation.
pub struct TextureRef(usize);

impl TextureRef {
    /// # Safety
    /// The caller owns a live title reference if this address names a texture.
    pub unsafe fn acquire(address: usize) -> Option<Self> {
        if !is_title_texture(address as _) {
            return None;
        }
        // The caller owns a live title reference during this call.
        crate::object::add_ref(address as _);
        Some(Self(address))
    }
}

impl Drop for TextureRef {
    fn drop(&mut self) {
        crate::resource::resource_release(self.0 as _);
    }
}

pub struct ProviderTexture {
    title: usize,
    copy: Arc<crate::resource::HostTexture>,
    write: bool,
}

impl ProviderTexture {
    /// # Safety
    /// The caller keeps the title object alive through preparation on its recording.
    pub unsafe fn resolve(title: usize, write: bool) -> Option<Self> {
        if !is_title_texture(title as _) {
            return None;
        }
        let copy = crate::resource::host_copy(title as _)?;
        let required = if write { 0x8 } else { 0x40 };
        (crate::host::legal_for(copy.flags(), required) == required).then_some(Self {
            title,
            copy,
            write,
        })
    }

    pub fn address(&self) -> usize {
        windows::core::Interface::as_raw(&self.copy.texture) as usize
    }
}

/// The host `ID3D12Device` (no reference taken), if there is a host GPU.
pub fn host_device() -> Option<*mut c_void> {
    crate::host::host().map(|h| windows::core::Interface::as_raw(&h.device))
}

/// `f` given a throwaway D3D12 device on the card the host will use (the
/// high-performance one, else Windows' default), before the host is made: to try a PC library first.
/// `None` without a D3D12 card.
pub fn with_probe_device<R>(f: impl FnOnce(*mut c_void) -> R) -> Option<R> {
    let device = crate::host::high_performance_adapter()
        .and_then(|adapter| crate::runtime::create_device(Some((&adapter).into())).ok())
        .or_else(|| crate::runtime::create_device(None).ok())?;
    Some(f(windows::core::Interface::as_raw(&device)))
}

/// Whether `object` is the device the title created.
pub fn is_title_device(object: *const c_void) -> bool {
    std::ptr::eq(object, (&raw const crate::device::DEVICE).cast())
}

/// Whether `object` is a command list of ours.
pub fn is_title_list(object: *const c_void) -> bool {
    crate::list::is_list(object.cast_mut().cast())
}

/// Whether `object` is a live title texture.
pub fn is_title_texture(object: *const c_void) -> bool {
    crate::resource::is_texture(object.cast_mut().cast())
}

/// One title list's host list, open for a PC library to record onto.
pub struct Pass<'a> {
    list: &'a crate::host::HostList,
}

impl Pass<'_> {
    pub fn keep_provider(
        &self,
        list: usize,
        generation: u64,
        fence: Arc<AtomicU64>,
        owner: Option<Arc<dyn Send + Sync>>,
    ) {
        self.list.keep_provider(ProviderUse {
            list,
            generation,
            fence,
            submission: AtomicU64::default(),
            owner,
        });
    }

    pub fn prepare(&mut self, texture: &ProviderTexture) {
        let title = texture.title as _;
        let host = &texture.copy.texture;
        if !texture.write && crate::texture::title_written(host) {
            crate::texture::upload(self.list, title, host);
        }
        self.list.twin_use(title, false, texture.write);
        self.list
            .settle(&texture.copy, if texture.write { 0x8 } else { 0x40 });
        if texture.write && crate::texture::title_written(host) {
            crate::texture::host_written(title);
        }
    }

    /// The host `ID3D12GraphicsCommandList` (no reference taken).
    pub fn command_list(&self) -> *mut c_void {
        windows::core::Interface::as_raw(&self.list.list)
    }

    /// The host texture behind title texture `texture`, moved to the host
    /// resource state `state` (a D3D12 state, as the library will see it)
    /// on this list; `write` if the library writes it. `None` if the title
    /// has no texture there or the host refuses it.
    pub fn texture(&mut self, texture: *const c_void, state: u32, write: bool) -> Option<*mut c_void> {
        let title: This = texture.cast_mut().cast();
        if !crate::resource::is_texture(title) {
            return None;
        }
        let host = crate::resource::host_resource(title)?;
        // What the title fills itself is uploaded first, as for a copy.
        if !write && crate::texture::title_written(host) {
            crate::texture::upload(self.list, title, host);
        }
        // Depth textures shaders also write: what they wrote, first.
        self.list.twin_use(title, false, write);
        crate::list::ensure_state(self.list, title, state);
        if write && crate::texture::title_written(host) {
            crate::texture::host_written(title);
        }
        Some(windows::core::Interface::as_raw(host))
    }
}

/// Runs `f` with title list `list`'s host list; afterwards the title's
/// bindings are set again on it (the library set its own). `false` if
/// `list` is not a list of ours with a host list (a thin list, `VICTORY_THIN=1`,
/// has none: the upscale is then skipped, said once).
pub fn record(list: *const c_void, f: impl FnOnce(&mut Pass)) -> bool {
    crate::list::with_host(list.cast_mut().cast(), |host, state| {
        f(&mut Pass { list: host });
        state.replay(host);
    })
}

/// Whether title list `list` writes its calls down (`VICTORY_THIN=1`): it has
/// no host list while the title records it, and [`record`] refuses it.
pub fn written_down(list: *const c_void) -> bool {
    crate::list::is_thin(list.cast_mut().cast())
}

/// [`record`] for a list whose calls are written down
/// (`VICTORY_THIN_EXTERNAL=1`): `f` is done where the list is translated, at
/// this place among its calls, on the host list it goes to. `f` must not read
/// what the title may change after this call returns (copy it now). `false`
/// if the switch is off or `list` is not such a list.
pub fn record_later(list: *const c_void, f: impl FnOnce(&mut Pass) + Send + 'static) -> bool {
    record_deferred(list, false, f)
}

pub fn record_deferred(
    list: *const c_void,
    publish: bool,
    f: impl FnOnce(&mut Pass) + Send + 'static,
) -> bool {
    crate::list::thin::defer_external(
        list.cast_mut().cast(),
        publish,
        Box::new(move |back: This| {
            if !record(back.cast(), f) {
                tracing::warn!("a PC library's work written down found no host list where it was translated: left out");
            }
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_submitted_recording_keeps_the_provider_until_completion() {
        let Some(host) = crate::host::host() else {
            return;
        };
        let list = host.new_list().unwrap();
        let owner = Arc::new(());
        let weak = Arc::downgrade(&owner);
        let fence = Arc::new(AtomicU64::new(0));
        Pass { list: &list }.keep_provider(1, 7, fence.clone(), Some(owner));
        list.close();
        assert!(weak.upgrade().is_some());
        assert_eq!(fence.load(Ordering::Relaxed), 0);
        host.execute_sync_internal(&list);
        let required = fence.load(Ordering::Relaxed);
        assert_ne!(required, 0);
        assert!((required..u64::MAX).contains(&crate::host::provider_fence_completed()));
        assert!(weak.upgrade().is_some());
        list.reset();
        assert!(weak.upgrade().is_none());
    }
}
