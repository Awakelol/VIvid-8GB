use serde::Serialize;
use std::fs::{self, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const URL: &str = "https://github.com/intel/xess/releases/download/v3.0.2/XeSS_SDK_3.0.2.zip";
const SHA256: &str = "88B8A373F30E33F3558A77A93E634F11B8132FC3047EA1A8EDEEAD32B8471990";
const FILES: [&str; 3] = ["LICENSE-XeSS.txt", "libxell.dll", "libxess_fg.dll"];
const INTERVAL: Duration = Duration::from_millis(100);

fn destination(root: &Path) -> PathBuf {
    root.join("bin").join("xess")
}

pub fn installed(root: &Path) -> bool {
    let dir = destination(root);
    FILES[1..].iter().all(|name| dir.join(name).is_file())
}

fn cancellation_file(root: &Path) -> PathBuf {
    root.join("launcher-xess-cancel.txt")
}

fn nonce() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos()
}

// Play calls this under the package lock. Other launcher windows observe the change;
// a subsequent launcher start can use the new value and offer the download again.
pub fn cancel_for_play(root: &Path) -> Result<(), String> {
    super::settings::replace(&cancellation_file(root), nonce().to_string().as_bytes())
}

#[derive(Clone, Default, Serialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum Status {
    #[default]
    Hidden,
    Downloading { done: u64, total: Option<u64> },
    Failed { message: &'static str },
}

#[derive(Default)]
struct State {
    status: Status,
    canceled: bool,
}

#[derive(Default)]
pub struct Download {
    state: Mutex<State>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl Download {
    pub fn status(&self) -> Status {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).status.clone()
    }

    pub fn skip(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.canceled = true;
        state.status = Status::Hidden;
    }

    pub fn shutdown(&self) {
        let mut worker = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        self.skip();
        if let Some(worker) = worker.take() {
            let _ = worker.join();
        }
    }

    pub fn start(self: &Arc<Self>, root: PathBuf) -> Result<(), String> {
        let mut worker = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        if worker.as_ref().is_some_and(|w| !w.is_finished()) {
            return Ok(());
        }
        if installed(&root) || !super::settings::xess_enabled(&root)? {
            self.skip();
            return Ok(());
        }
        // Capture the cancellation version while serialized with Play.
        let marker = fs::read(cancellation_file(&root)).ok();
        let _package_lock = super::process::lock(&root)?;
        if fs::read(cancellation_file(&root)).ok() != marker {
            self.skip();
            return Ok(());
        }
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = State {
            status: Status::Downloading { done: 0, total: None },
            canceled: false,
        };
        let download = Arc::clone(self);
        *worker = Some(thread::spawn(move || {
            let result = download.run(&root, marker.as_deref());
            let mut state = download.state.lock().unwrap_or_else(|e| e.into_inner());
            state.status = match result {
                Err(message) if !state.canceled => Status::Failed { message },
                _ => Status::Hidden,
            };
        }));
        Ok(())
    }

    fn canceled(&self, root: &Path, marker: Option<&[u8]>) -> bool {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).canceled
            || fs::read(cancellation_file(root)).ok().as_deref() != marker
    }

    fn run(&self, root: &Path, marker: Option<&[u8]>) -> Result<(), &'static str> {
        let _download_lock = loop {
            if self.canceled(root, marker) || installed(root) {
                return Ok(());
            }
            match OpenOptions::new().write(true).create(true).share_mode(0)
                .open(root.join("launcher-xess.lock")) {
                Ok(lock) => break lock,
                Err(e) if e.raw_os_error() == Some(32) => thread::sleep(INTERVAL),
                Err(_) => return Err("Could not prepare the XeSS download."),
            }
        };
        if self.canceled(root, marker) || installed(root) {
            return Ok(());
        }
        let scratch = Scratch::new().map_err(|_| "Could not create files for the XeSS download.")?;
        let mut child = Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", include_str!("xess-download.ps1")])
            .env("VIVID_XESS_TEMP", &scratch.0)
            .env("VIVID_XESS_URL", URL)
            .env("VIVID_XESS_SHA256", SHA256)
            .creation_flags(super::NO_WINDOW)
            .stdout(Stdio::null()).stderr(Stdio::null())
            .spawn().map_err(|_| "Could not start the XeSS download.")?;
        let mut last_progress = Instant::now();
        let mut received = 0;
        let progress = scratch.0.join("progress.txt");
        loop {
            if self.canceled(root, marker) || last_progress.elapsed() >= Duration::from_secs(30) {
                let _ = child.kill();
                let _ = child.wait();
                return if self.canceled(root, marker) { Ok(()) } else { Err("The XeSS download timed out.") };
            }
            match child.try_wait() {
                Ok(Some(status)) if status.success() => break,
                Ok(Some(status)) if status.code() == Some(2) => return Err("XeSS download failed verification."),
                Ok(Some(_)) => return Err("Could not download or extract XeSS."),
                Ok(None) => {}
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("Could not read the XeSS download status.");
                }
            }
            if let Ok(text) = fs::read_to_string(&progress) {
                if let Some((done, total)) = progress_counts(&text) {
                    if done > received {
                        received = done;
                        last_progress = Instant::now();
                    }
                    let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if !state.canceled {
                        state.status = Status::Downloading { done, total };
                    }
                }
            }
            thread::sleep(INTERVAL);
        }
        // Serialize installation with Play. Neither operation can see a partly written DLL.
        let _package_lock = super::process::lock(root).map_err(|_| "Could not install XeSS while the launcher is busy.")?;
        if self.canceled(root, marker) || installed(root) {
            return Ok(());
        }
        install(&scratch.0, &destination(root)).map_err(|_| "Could not install XeSS.")
    }
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> io::Result<Self> {
        let path = std::env::temp_dir().join(format!("vivid-xess-{}-{}", std::process::id(), nonce()));
        fs::create_dir(&path)?;
        Ok(Self(path))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn install(source: &Path, dest: &Path) -> io::Result<()> {
    // Stage beside the destination so publishing uses a same-volume rename.
    fs::create_dir_all(dest)?;
    let mut publish = FILES;
    // If one DLL already exists, replace that one before publishing the missing one.
    publish[1..].sort_by_key(|name| !dest.join(name).is_file());
    let result = (|| {
        for name in FILES {
            fs::copy(source.join(name), dest.join(format!("{name}.launcher-new")))?;
        }
        for name in publish {
            fs::rename(dest.join(format!("{name}.launcher-new")), dest.join(name))?;
        }
        Ok(())
    })();
    for name in FILES {
        let _ = fs::remove_file(dest.join(format!("{name}.launcher-new")));
    }
    result
}

fn progress_counts(text: &str) -> Option<(u64, Option<u64>)> {
    let (done, total) = text.strip_suffix('\n')?.split_once(' ')?;
    let done = done.parse().ok()?;
    let total = total.trim_end_matches('\r').parse().ok()?;
    if total != 0 && done > total {
        return None;
    }
    Some((done, (total != 0).then_some(total)))
}

#[cfg(test)]
mod tests {
    #[test]
    fn accepts_complete_progress_with_known_or_unknown_length() {
        assert_eq!(super::progress_counts("42 100\n"), Some((42, Some(100))));
        assert_eq!(super::progress_counts("42 0\n"), Some((42, None)));
        assert_eq!(super::progress_counts("42 10"), None);
        assert_eq!(super::progress_counts("42 10\n"), None);
        assert_eq!(super::progress_counts("42 10 0\n"), None);
    }
}
