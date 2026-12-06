//! Admission happens on title threads. A replay worker never waits for an earlier list.
use super::{Destroy, ERROR_PARAMETER, key};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use victory_gpu::external;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) fn safe() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = victory_core::env::var_os("VICTORY_FSR_SAFE").is_some_and(|v| v == "1");
        if on {
            tracing::info!("FidelityFX calls run in context order and recorded work keeps its context through GPU completion");
        }
        on
    })
}

fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Relaxed)
}

pub(super) struct Context {
    handle: usize,
    destroy: Option<Destroy>,
    generation: AtomicU64,
    pub fence: Arc<AtomicU64>,
    retired: Mutex<bool>,
    next: AtomicU64,
    serving: Mutex<u64>,
    moved: Condvar,
}

type Registry = HashMap<usize, Arc<Context>>;
fn registry() -> &'static Mutex<Registry> {
    static LIVE: OnceLock<Mutex<Registry>> = OnceLock::new();
    LIVE.get_or_init(Mutex::default)
}

impl Context {
    fn new(handle: usize, destroy: Option<Destroy>) -> Arc<Self> {
        Arc::new(Self {
            handle,
            destroy,
            generation: AtomicU64::new(next_id()),
            fence: Arc::default(),
            retired: Mutex::default(),
            next: AtomicU64::default(),
            serving: Mutex::default(),
            moved: Condvar::new(),
        })
    }

    pub(super) fn register(context: *mut *mut c_void, destroy: Destroy) {
        let mut live = lock(registry());
        let handle = key(context);
        let ctx = Self::new(handle, safe().then_some(destroy));
        let token = if safe() { ctx.id() as usize } else { handle };
        live.insert(token, ctx);
        if safe() {
            // SAFETY: create succeeded and supplied this writable output.
            unsafe { context.write(token as *mut c_void) };
        }
    }

    pub(super) fn lookup(context: *mut *mut c_void) -> (usize, Option<Arc<Self>>) {
        let live = lock(registry());
        let token = key(context);
        (token, live.get(&token).cloned())
    }

    pub(super) fn remove(context: *mut *mut c_void) -> Option<Arc<Self>> {
        let mut live = lock(registry());
        let ctx = live.remove(&key(context))?;
        if safe() {
            // SAFETY: all shim access to the title's token is under the registry lock.
            unsafe { context.write(std::ptr::null_mut()) };
        }
        Some(ctx)
    }

    pub(super) fn id(&self) -> u64 {
        self.generation.load(Relaxed)
    }

    pub(super) fn event(&self, operation: &'static str, list: usize) {
        let fence = if list == 0 {
            self.fence.load(Relaxed)
        } else {
            0
        };
        external::provider_event(operation, list, self.id(), fence);
    }

    pub(super) fn retire(&self) {
        let mut retired = lock(&self.retired);
        self.event("destroy requested", 0);
        *retired = true;
    }

    pub(super) fn admit(self: &Arc<Self>) -> Turn {
        let ticket = self.next.fetch_add(1, Relaxed);
        let serving = self
            .moved
            .wait_while(lock(&self.serving), |s| *s != ticket)
            .unwrap_or_else(|e| e.into_inner());
        drop(serving);
        Turn(self.clone(), self.id())
    }

    pub(super) fn configured(&self) {
        self.generation.store(next_id(), Relaxed);
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        if let Some(destroy) = self.destroy {
            self.event("native destroy", 0);
            let mut native = self.handle as *mut c_void;
            // SAFETY: the last recording and CPU reference have been released.
            let code = unsafe { destroy(&mut native, std::ptr::null()) };
            if code != 0 {
                tracing::error!(code, "FidelityFX could not destroy a retired context");
            }
        }
    }
}

pub(super) struct Turn(pub Arc<Context>, u64);
impl Turn {
    pub(super) fn enter(&self, list: usize, call: impl FnOnce(*mut *mut c_void) -> u32) -> u32 {
        let retired = lock(&self.0.retired);
        if *retired || self.0.id() != self.1 {
            self.0.event("retired call skipped", list);
            super::warn_skipped("the context was retired");
            return ERROR_PARAMETER;
        }
        let mut native = self.0.handle as *mut c_void;
        call(&mut native)
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        *lock(&self.0.serving) += 1;
        self.0.moved.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn retirement_during_queued_work_waits_for_recorded_work() {
        static DESTROYS: AtomicU64 = AtomicU64::new(0);
        unsafe extern "system" fn destroy(_: *mut *mut c_void, _: *const c_void) -> u32 {
            DESTROYS.fetch_add(1, Relaxed);
            0
        }
        let ctx = Context::new(123, Some(destroy));
        let recorded = ctx.clone();
        let queued = ctx.admit();
        ctx.retire();
        drop(ctx);
        assert_eq!(
            queued.enter(17, |_| panic!("retired dispatch")),
            ERROR_PARAMETER
        );
        drop(queued);
        assert_eq!(DESTROYS.load(Relaxed), 0);
        drop(recorded);
        assert_eq!(DESTROYS.load(Relaxed), 1);
    }

    #[test]
    fn a_stale_generation_cannot_enter_a_reconfigured_context() {
        let ctx = Context::new(7, None);
        let stale = ctx.admit();
        ctx.configured();
        assert_eq!(
            stale.enter(1, |_| panic!("stale generation")),
            ERROR_PARAMETER
        );
        drop(stale);
        assert_eq!(ctx.admit().enter(1, |_| 0), 0);
    }

    #[test]
    fn next_call_waits_for_replay_or_cancellation() {
        let ctx = Context::new(1, None);
        let first = ctx.admit();
        let (send, receive) = mpsc::channel();
        std::thread::scope(|threads| {
            threads.spawn(|| {
                let second = ctx.admit();
                second.enter(2, |_| {
                    send.send(2).unwrap();
                    0
                });
            });
            while ctx.next.load(Relaxed) < 2 {
                std::thread::yield_now();
            }
            assert!(receive.try_recv().is_err());
            first.enter(1, |_| {
                send.send(1).unwrap();
                0
            });
            drop(first);
        });
        assert_eq!(receive.try_iter().collect::<Vec<_>>(), [1, 2]);
    }
}
