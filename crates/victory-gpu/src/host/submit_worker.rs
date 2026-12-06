use super::*;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};

/// There is at most one handoff outstanding. The submission lock orders
/// publication and drain, and the relay sees the flight before publication.
struct Worker {
    jobs: Sender<Handoff>,
    sent: Mutex<Receiver<()>>,
}

static WORKER: OnceLock<Option<Worker>> = OnceLock::new();
static PENDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(super) fn enabled(host: &Host) -> bool {
    static REQUESTED: OnceLock<bool> = OnceLock::new();
    *REQUESTED.get_or_init(|| victory_core::env::var_os("VICTORY_SUBMIT_SPLIT").is_some_and(|v| v == "1"))
        && relay_exact()
        && relay_copy()
        && send::own()
        && !upcheck::on()
        // These paths issue mapping calls or waits directly on the drawing
        // queue, outside the submission lock.
        && !crate::tiles::wanted()
        && !victory_core::env::var("VICTORY_PAGE_POOL").is_ok_and(|value| matches!(value.trim(), "1" | "verify"))
        && host.relay_copying().is_some()
        && WORKER.get_or_init(start).is_some()
}

pub(super) fn active() -> bool {
    WORKER.get().is_some_and(Option::is_some)
}

pub(super) fn off_line() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| victory_core::env::var_os("VICTORY_OFF_LINE").is_some_and(|v| v == "1"))
}

fn start() -> Option<Worker> {
    let (jobs, incoming) = mpsc::channel::<Handoff>();
    let (done, sent) = mpsc::channel();
    std::thread::Builder::new()
        .name("victory-send".into())
        .spawn(move || {
            crate::cores::keep_on_fast_cores("victory-send");
            crate::cores::priority_if_asked(
                "victory-send",
                windows_sys::Win32::System::Threading::THREAD_PRIORITY_ABOVE_NORMAL,
            );
            let host = host().expect("the sender requires a live host");
            for job in incoming {
                if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job.send(host)))
                    .is_err()
                {
                    fail(format_args!(
                        "the submission sender panicked before acknowledging a flight"
                    ));
                }
                if done.send(()).is_err() {
                    break;
                }
            }
        })
        .inspect_err(|error| tracing::warn!(%error, "no submission sender"))
        .ok()?;
    tracing::info!("prepared submissions use the sender (VICTORY_SUBMIT_SPLIT=1)");
    Some(Worker {
        jobs,
        sent: Mutex::new(sent),
    })
}

pub(super) fn publish(job: Handoff) {
    let worker = WORKER
        .get()
        .and_then(Option::as_ref)
        .expect("submission sender initialized before publication");
    if worker.jobs.send(job).is_err() {
        fail(format_args!("the submission sender stopped"));
    }
    PENDING.store(true, Ordering::Relaxed);
}

/// Must be called under the submission lock before issuing other drawing
/// queue work or starting a descriptor round for the next submission.
pub(super) fn wait() {
    if PENDING.swap(false, Ordering::Relaxed) {
        let worker = WORKER
            .get()
            .and_then(Option::as_ref)
            .expect("published submission has a sender");
        worker.wait();
    }
}

pub(super) struct CardTake {
    pub(super) declared: Vec<Declared>,
    pub(super) looked: Vec<crate::picked::Range>,
    pub(super) sent_as: u64,
    pub(super) dirty: Vec<Declared>,
    pub(super) whole: Vec<Arc<crate::shadow::Shadow>>,
    pub(super) own: Option<send::Own>,
}

impl CardTake {
    pub(super) fn can_defer(&self) -> bool {
        self.own.is_some() || self.dirty.iter().all(|(_, ranges)| ranges.is_empty())
    }
}

pub(super) struct Handoff {
    pub(super) fence: u64,
    pub(super) number: u64,
    pub(super) lists: Vec<Option<ID3D12CommandList>>,
    pub(super) cuts: Vec<usize>,
    pub(super) take: Option<CardTake>,
    pub(super) heaps: Option<crate::descriptor::SyncedHeaps>,
    pub(super) slots: Option<card_steps::Slots>,
    #[cfg(feature = "diagnostics")]
    pub(super) stamp: Option<usize>,
    #[cfg(feature = "diagnostics")]
    pub(super) sending: u64,
    #[cfg(feature = "diagnostics")]
    pub(super) trailing: usize,
}

impl Handoff {
    pub(super) fn send(mut self, host: &Host) {
        if let Some(card) = self
            .take
            .take()
            .and_then(|take| host.card_record(take, None, true))
        {
            if let Some(check) = &card.check {
                let end = self.lists.len();
                #[cfg(feature = "diagnostics")]
                let end = end - self.trailing;
                self.lists.insert(end, Some(check.clone()));
            }
            let mut line = line();
            let flight = line.line.iter_mut().find_map(|item| match item {
                Late::Run(flight) if flight.number == self.number => Some(flight),
                _ => None,
            });
            match flight {
                Some(flight) => flight.card = Some(card),
                None => fail(format_args!(
                    "published submission is missing from the relay line"
                )),
            }
        }
        if let Some(heaps) = self.heaps.take() {
            drop(heaps);
            crate::descriptor::make_waiting();
            crate::descriptor::publish_new_textures();
        }
        if let Some(slots) = self.slots.take() {
            slots.write(true);
        }
        let mut from = 0;
        // SAFETY: the flight owns the closed lists. The submission lock
        // reserved this fence value and ordered the sends.
        let signalled = unsafe {
            for to in self.cuts.into_iter().chain([self.lists.len()]) {
                host.queue.ExecuteCommandLists(&self.lists[from..to]);
                from = to;
            }
            host.queue.Signal(&host.fence, self.fence)
        };
        awake::sent(&host.device);
        #[cfg(feature = "diagnostics")]
        crate::timeline::sent(self.sending, self.fence, self.stamp);
        host.card_sent();
        if let Err(e) = signalled {
            fail(format_args!(
                "a submission sent ahead could not be followed by a signal ({e})"
            ));
        }
    }
}

impl Worker {
    fn wait(&self) {
        if self
            .sent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .recv()
            .is_err()
        {
            fail(format_args!(
                "the submission sender stopped before signalling"
            ));
        }
    }
}

#[cfg(test)]
#[test]
fn the_next_send_waits_for_the_published_send() {
    let (jobs, incoming) = mpsc::channel::<Handoff>();
    let (done, sent) = mpsc::channel();
    let worker = Worker {
        jobs,
        sent: Mutex::new(sent),
    };
    assert!(
        worker
            .jobs
            .send(Handoff {
                fence: 7,
                number: 3,
                lists: Vec::new(),
                cuts: Vec::new(),
                take: None,
                heaps: None,
                slots: None,
                #[cfg(feature = "diagnostics")]
                stamp: None,
                #[cfg(feature = "diagnostics")]
                sending: 0,
                #[cfg(feature = "diagnostics")]
                trailing: 0,
            })
            .is_ok()
    );
    let signalled = std::sync::atomic::AtomicU64::new(0);
    std::thread::scope(|scope| {
        let signalled = &signalled;
        scope.spawn(move || {
            let job = incoming.recv().unwrap();
            signalled.store(job.fence, Ordering::Relaxed);
            done.send(()).unwrap();
        });
        worker.wait();
        assert_eq!(signalled.load(Ordering::Relaxed), 7);
    });
}
