//! A single value with separate reader gates for recording threads.

use std::cell::UnsafeCell;
use std::ops::{Deref, DerefMut};
use std::sync::{OnceLock, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard, TryLockError};

const STRIPES: usize = 32;

pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| victory_core::env::var_os("VICTORY_STRIPED_LOCKS").is_some_and(|v| v == "1"))
}

fn stripe() -> usize {
    thread_local! {
        static MINE: usize = {
            #[cfg(windows)]
            {
                // SAFETY: this query takes no arguments.
                let id = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
                ((id >> 2).wrapping_mul(0x9e37_79b9)) as usize % STRIPES
            }
            #[cfg(not(windows))]
            {
                use std::hash::{DefaultHasher, Hash, Hasher};
                let mut hash = DefaultHasher::new();
                std::thread::current().id().hash(&mut hash);
                hash.finish() as usize % STRIPES
            }
        };
    }
    MINE.with(|&i| i)
}

#[repr(align(64))]
struct Stripe(RwLock<()>);

/// `EXCLUSIVE` keeps readers exclusive in the default mode for former mutexes.
pub(crate) struct StripedRwLock<T, const EXCLUSIVE: bool = false> {
    stripes: [Stripe; STRIPES],
    value: UnsafeCell<T>,
}

// SAFETY: a reader holds one gate. A writer holds every active gate, in
// ascending order, before it can access the value. The active set never changes.
unsafe impl<T: Send + Sync, const EXCLUSIVE: bool> Sync for StripedRwLock<T, EXCLUSIVE> {}

impl<T, const EXCLUSIVE: bool> StripedRwLock<T, EXCLUSIVE> {
    pub(crate) const fn new(value: T) -> Self {
        Self {
            stripes: [const { Stripe(RwLock::new(())) }; STRIPES],
            value: UnsafeCell::new(value),
        }
    }

    pub(crate) fn read(&self) -> ReadGuard<'_, T> {
        let guard = if enabled() {
            ReadGate::Shared(
                self.stripes[stripe()]
                    .0
                    .read()
                    .unwrap_or_else(PoisonError::into_inner),
            )
        } else if EXCLUSIVE {
            ReadGate::Exclusive(
                self.stripes[0]
                    .0
                    .write()
                    .unwrap_or_else(PoisonError::into_inner),
            )
        } else {
            ReadGate::Shared(
                self.stripes[0]
                    .0
                    .read()
                    .unwrap_or_else(PoisonError::into_inner),
            )
        };
        ReadGuard {
            value: &self.value,
            _guard: guard,
        }
    }

    pub(crate) fn write(&self) -> WriteGuard<'_, T> {
        let take = |i: usize| {
            self.stripes[i]
                .0
                .write()
                .unwrap_or_else(PoisonError::into_inner)
        };
        let guards = if enabled() {
            // `from_fn` calls `take` in ascending index order.
            WriteGates::Striped(std::array::from_fn(take))
        } else {
            WriteGates::Single(take(0))
        };
        WriteGuard {
            value: &self.value,
            _guards: guards,
        }
    }
}

impl<T> StripedRwLock<T> {
    pub(crate) fn try_read(&self) -> Result<ReadGuard<'_, T>, TryLockError<ReadGuard<'_, T>>> {
        let i = if enabled() { stripe() } else { 0 };
        let wrap = |g| ReadGuard {
            value: &self.value,
            _guard: ReadGate::Shared(g),
        };
        match self.stripes[i].0.try_read() {
            Ok(g) => Ok(wrap(g)),
            Err(TryLockError::WouldBlock) => Err(TryLockError::WouldBlock),
            Err(TryLockError::Poisoned(e)) => Err(TryLockError::Poisoned(PoisonError::new(wrap(
                e.into_inner(),
            )))),
        }
    }
}

enum ReadGate<'a> {
    Shared(#[allow(dead_code)] RwLockReadGuard<'a, ()>),
    Exclusive(#[allow(dead_code)] RwLockWriteGuard<'a, ()>),
}

pub(crate) struct ReadGuard<'a, T> {
    value: &'a UnsafeCell<T>,
    _guard: ReadGate<'a>,
}

impl<T> Deref for ReadGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        // SAFETY: the reader's gate excludes every writer.
        unsafe { &*self.value.get() }
    }
}

pub(crate) struct WriteGuard<'a, T> {
    value: &'a UnsafeCell<T>,
    _guards: WriteGates<'a>,
}

// Keep writers allocation-free in both modes.
#[allow(clippy::large_enum_variant)]
enum WriteGates<'a> {
    Single(#[allow(dead_code)] RwLockWriteGuard<'a, ()>),
    Striped(#[allow(dead_code)] [RwLockWriteGuard<'a, ()>; STRIPES]),
}

impl<T> Deref for WriteGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        // SAFETY: all active gates are held exclusively.
        unsafe { &*self.value.get() }
    }
}

impl<T> DerefMut for WriteGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: all active gates are held exclusively.
        unsafe { &mut *self.value.get() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writer_excludes_every_active_reader_gate() {
        let lock = StripedRwLock::<u32>::new(0);
        let mut writer = lock.write();
        let active = if enabled() { STRIPES } else { 1 };
        for stripe in &lock.stripes[..active] {
            assert!(matches!(stripe.0.try_read(), Err(TryLockError::WouldBlock)));
        }
        *writer = 42;
        drop(writer);
        assert_eq!(*lock.read(), 42);
    }

    #[test]
    fn former_mutex_keeps_exclusive_reads_in_default_mode() {
        let lock = StripedRwLock::<(), true>::new(());
        let _reader = lock.read();
        if enabled() {
            let other = (stripe() + 1) % STRIPES;
            assert!(lock.stripes[other].0.try_read().is_ok());
            assert!(matches!(
                lock.stripes[stripe()].0.try_write(),
                Err(TryLockError::WouldBlock)
            ));
        } else {
            assert!(matches!(
                lock.stripes[0].0.try_read(),
                Err(TryLockError::WouldBlock)
            ));
        }
    }
}
