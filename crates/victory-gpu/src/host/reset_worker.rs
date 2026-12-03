//! A FIFO of completed lists. The ready pool sees them only after reset.

use crate::host::HostList;
use std::sync::OnceLock;
use std::sync::mpsc::{SyncSender, sync_channel};

pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| victory_core::env::var_os("VICTORY_RESET_ASIDE").is_some_and(|v| v == "1"))
}

type Job = Box<dyn FnOnce(bool) + Send>;

pub(crate) fn run(job: impl FnOnce(bool) + Send + 'static) {
    static WORKER: OnceLock<Option<SyncSender<Job>>> = OnceLock::new();
    if on()
        && let Some(worker) = WORKER.get_or_init(|| start(64, |job: Job| job(true)))
    {
        if worker.try_send(Box::new(job)).is_err() {
            // Keeping a list is optional. Bound the backlog of allocators
            // without making the submitter wait for a reset.
            crate::framelog::add(crate::framelog::T::ResetDiscarded, 1);
        }
    } else {
        job(false);
    }
}

pub(crate) fn reset(list: &HostList, aside: bool) {
    use crate::framelog::{T, add};
    let began = std::time::Instant::now();
    list.reset();
    add(T::RecycledResets, 1);
    add(
        if aside {
            T::ResetAsideUs
        } else {
            T::ResetInlineUs
        },
        began.elapsed().as_micros() as u64,
    );
}

fn start<T: Send + 'static>(
    capacity: usize,
    mut reset: impl FnMut(T) + Send + 'static,
) -> Option<SyncSender<T>> {
    let (to, from) = sync_channel(capacity);
    std::thread::Builder::new()
        .name("victory-reset".into())
        .spawn(move || from.into_iter().for_each(&mut reset))
        .inspect_err(|error| tracing::warn!(%error, "no worker for completed list resets"))
        .ok()?;
    Some(to)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{TrySendError, channel};
    use std::time::Duration;

    #[test]
    fn completed_lists_are_reset_in_order_before_becoming_ready() {
        let (began, resetting) = channel();
        let (finish, reset) = channel();
        let (publish, ready) = channel();
        let to = start(2, move |list| {
            began.send(list).unwrap();
            reset.recv().unwrap();
            publish.send(list).unwrap();
        })
        .unwrap();
        let timeout = Duration::from_secs(5);
        to.try_send(1).unwrap();
        assert_eq!(resetting.recv_timeout(timeout).unwrap(), 1);
        to.try_send(2).unwrap();
        to.try_send(3).unwrap();
        assert!(matches!(to.try_send(4), Err(TrySendError::Full(4))));
        assert!(ready.try_recv().is_err());
        for list in 1..=3 {
            if list > 1 {
                assert_eq!(resetting.recv_timeout(timeout).unwrap(), list);
            }
            finish.send(()).unwrap();
            assert_eq!(ready.recv_timeout(timeout).unwrap(), list);
        }
    }
}
