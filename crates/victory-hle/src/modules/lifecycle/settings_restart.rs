//! Replacement process for the in-window settings menu.

use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use victory_core::settings::{self, Maintenance};
use windows_sys::Win32::Foundation::{CloseHandle, DuplicateHandle, HANDLE, WAIT_OBJECT_0};
use windows_sys::Win32::System::JobObjects::IsProcessInJob;
use windows_sys::Win32::System::Threading::{
    CREATE_BREAKAWAY_FROM_JOB, DETACHED_PROCESS, GetCurrentProcess, PROCESS_SYNCHRONIZE,
    WaitForSingleObject,
};

const PARENT: &str = "VICTORY_SETTINGS_RESTART_FROM";
const TASK: &str = "VICTORY_SETTINGS_RESTART_TASK";

struct Launch {
    executable: PathBuf,
    directory: PathBuf,
    args: Vec<OsString>,
    environment: Vec<(OsString, OsString)>,
}

impl Launch {
    fn command(&self, handle: usize, task: Maintenance) -> Command {
        let mut command = Command::new(&self.executable);
        command
            .args(&self.args)
            .current_dir(&self.directory)
            .env_clear()
            .envs(self.environment.iter().map(|(key, value)| (key, value)))
            .env_remove(super::RELAUNCHED_FROM)
            .env_remove(TASK)
            .env(PARENT, handle.to_string());
        if let Some(alias) = victory_core::env::alias_name(super::RELAUNCHED_FROM) {
            command.env_remove(alias);
        }
        match task {
            Maintenance::None => {}
            Maintenance::WarmPipelines => {
                command.env(TASK, "warm");
            }
            Maintenance::ClearShaders => {
                command.env(TASK, "clear");
            }
        }
        command
    }
}

static LAUNCH: OnceLock<Launch> = OnceLock::new();

pub(super) fn prepare() -> io::Result<Maintenance> {
    let mut maintenance = Maintenance::None;
    if let Some(parent) = std::env::var_os(PARENT) {
        let handle = parent
            .to_str()
            .and_then(|value| value.parse::<std::num::NonZeroUsize>().ok())
            .ok_or_else(|| io::Error::other("invalid restart handle"))?
            .get() as HANDLE;
        maintenance = match std::env::var_os(TASK).as_deref().and_then(|v| v.to_str()) {
            Some("warm") => Maintenance::WarmPipelines,
            Some("clear") => Maintenance::ClearShaders,
            _ => Maintenance::None,
        };
        // SAFETY: startup runs before the runtime starts any threads.
        unsafe {
            std::env::remove_var(PARENT);
            std::env::remove_var(TASK);
        }
        // SAFETY: the launching process passed its inherited, waitable handle.
        if unsafe { WaitForSingleObject(handle, 30_000) } != WAIT_OBJECT_0 {
            return Err(io::Error::other(
                "restart: the previous instance did not exit",
            ));
        }
        // SAFETY: the inherited handle is no longer needed.
        unsafe { CloseHandle(handle) };
    }

    if let (Ok(executable), Ok(directory)) = (std::env::current_exe(), std::env::current_dir()) {
        let _ = LAUNCH.set(Launch {
            executable,
            directory,
            args: std::env::args_os().skip(1).collect(),
            environment: std::env::vars_os().collect(),
        });
        victory_gpu::settings_menu::allow_restart();
    }
    Ok(maintenance)
}

fn restart_log() -> io::Result<File> {
    let path = settings::path()
        .map_err(io::Error::other)?
        .with_file_name("settings-restart.log");
    victory_core::ensure_outside_repo(&path).map_err(io::Error::other)?;
    OpenOptions::new().create(true).append(true).open(path)
}

pub(super) fn spawn(task: Maintenance) -> io::Result<u32> {
    let launch = LAUNCH
        .get()
        .ok_or_else(|| io::Error::other("original launch unavailable"))?;
    let mut in_job = 0;
    let mut handle = std::ptr::null_mut();
    // SAFETY: both calls receive writable result slots and this process's handle.
    unsafe {
        let me = GetCurrentProcess();
        if IsProcessInJob(me, std::ptr::null_mut(), &mut in_job) == 0
            || DuplicateHandle(me, me, me, &mut handle, PROCESS_SYNCHRONIZE, 1, 0) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    // SAFETY: successful duplication returned an owned process handle.
    let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
    let flags = DETACHED_PROCESS
        | if in_job != 0 {
            CREATE_BREAKAWAY_FROM_JOB
        } else {
            0
        };
    let mut command = launch.command(handle.as_raw_handle() as usize, task);
    command.creation_flags(flags).stdin(Stdio::null());
    match restart_log().and_then(|out| Ok((out.try_clone()?, out))) {
        Ok((out, err)) => {
            command.stdout(out).stderr(err);
        }
        Err(error) => {
            tracing::warn!(%error, "restart: could not open the replacement log");
            command.stdout(Stdio::null()).stderr(Stdio::null());
        }
    }
    let child = command.spawn().map_err(|error| {
        if in_job != 0 {
            io::Error::new(
                error.kind(),
                format!("could not start outside the launcher's job: {error}"),
            )
        } else {
            error
        }
    })?;
    Ok(child.id())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn settings_restart_rebuilds_command_from_the_original_launch() {
        let args = [
            "run",
            "title path.exe",
            "--execute",
            "--console",
            "series-x",
            "--",
            "with spaces",
        ];
        let launch = Launch {
            executable: PathBuf::from("runner.exe"),
            directory: PathBuf::from("original-folder"),
            args: args.into_iter().map(Into::into).collect(),
            environment: [
                ("VICTORY_SETTINGS", "1"),
                ("VICTORY_SETTINGS_OVERRIDE_CLI", "1"),
                ("KLBF_LAUNCHER", "1"),
                (super::super::RELAUNCHED_FROM, "stale"),
                (PARENT, "stale"),
                (TASK, "clear"),
            ]
            .into_iter()
            .map(|(key, value)| (key.into(), value.into()))
            .collect(),
        };
        let command = launch.command(42, Maintenance::WarmPipelines);
        assert_eq!(command.get_program(), OsStr::new("runner.exe"));
        assert_eq!(command.get_current_dir(), Some(launch.directory.as_path()));
        assert_eq!(command.get_args().collect::<Vec<_>>(), args.map(OsStr::new));
        let env = command
            .get_envs()
            .collect::<std::collections::BTreeMap<_, _>>();
        assert_eq!(env[OsStr::new(PARENT)], Some(OsStr::new("42")));
        assert_eq!(env[OsStr::new(TASK)], Some(OsStr::new("warm")));
        assert_eq!(env[OsStr::new("KLBF_LAUNCHER")], Some(OsStr::new("1")));
        assert_eq!(
            env.get(OsStr::new(super::super::RELAUNCHED_FROM))
                .copied()
                .flatten(),
            None
        );
    }
}
