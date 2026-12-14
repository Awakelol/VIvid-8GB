//! VIvid launcher: the window over the package's own scripts. It starts the game exactly as series-s.cmd /
//! series-x.cmd do (bin\launch.ps1), so the launcher and the scripts never disagree, and reads back what the
//! game writes: logs\play.log (the last session), logs\progress.txt (pipelines being made, `VIVID_PROGRESS_FILE`).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod process;
mod session;
mod settings;
mod system;
mod xess;

use serde::Serialize;
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use tauri::{Manager, State};

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work).await.map_err(|e| e.to_string())?
}

const NO_WINDOW: u32 = 0x0800_0000;
const REPO: &str = "Awakelol/VIvid-8GB";
/// The file a valid game folder holds (as configure.ps1 checks).
const GAME_EXE: &str = "game_scarlett_master.exe";

#[derive(Default)]
struct Observation {
    run: Option<(process::Record, OwnedHandle)>,
    finished: Option<process::Record>,
    local_run: Option<String>,
    failure: Option<Failure>,
}

struct Failure {
    minutes: u64,
    profile: String,
    startup: Option<String>,
}

#[derive(Default)]
struct Launcher {
    observed: Mutex<Observation>,
    session: Mutex<session::Cache>,
    xess: Arc<xess::Download>,
}

fn lock_idle(root: &Path) -> Result<std::fs::File, String> {
    let lock = process::lock(root)?;
    if process::active(root)? || !process::package_games(root)?.is_empty() {
        return Err("Stop the game before changing these settings.".into());
    }
    Ok(lock)
}

/// The package's folder: the one with bin\launch.ps1 (the launcher sits there or in bin\).
fn root() -> PathBuf {
    if let Some(dir) = std::env::var_os("VIVID_ROOT") {
        let dir = PathBuf::from(dir);
        return std::path::absolute(&dir).unwrap_or(dir);
    }
    let exe = std::env::current_exe().unwrap_or_default();
    let dir = exe.parent().map(Path::to_path_buf).unwrap_or_default();
    if dir.join("bin").join("launch.ps1").is_file() {
        dir
    } else if dir.join("launch.ps1").is_file() {
        dir.parent().map(Path::to_path_buf).unwrap_or(dir)
    } else {
        dir
    }
}

fn profile_state(root: &Path) -> serde_json::Value {
    std::fs::read(root.join("launcher-state.json")).ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .filter(|state| state.is_object())
        .unwrap_or_else(|| serde_json::json!({}))
}

fn save_profile(root: &Path, profile: &str) -> Result<(), String> {
    settings::set_profile(root, profile)?;
    let mut state = profile_state(root);
    state["profile"] = profile.into();
    settings::replace(&root.join("launcher-state.json"), state.to_string().as_bytes())
}

fn saved_profile(root: &Path) -> String {
    if let Ok(Some(profile)) = settings::profile(root) {
        return profile.into();
    }
    profile_state(root).get("profile").and_then(|p| p.as_str()).map(str::to_owned)
        .filter(|p| p == "S" || p == "X")
        .or_else(|| {
            let text = std::fs::read_to_string(root.join("launcher.ini")).ok()?;
            match text.trim().to_ascii_uppercase().as_str() {
                "S" => Some("S".into()),
                "X" => Some("X".into()),
                _ => None,
            }
        })
        .unwrap_or_else(|| "S".to_owned())
}

fn game_dir(root: &Path) -> Option<PathBuf> {
    let bytes = std::fs::read(root.join("game-dir.txt")).ok()?;
    let text = if let Some(bytes) = bytes.strip_prefix(&[0xff, 0xfe]) {
        let units: Vec<_> = bytes.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
        String::from_utf16(&units).ok()?
    } else {
        String::from_utf8(bytes).ok()?
    };
    let line = text.trim_start_matches('\u{feff}').lines().next()?.trim().to_owned();
    (!line.is_empty()).then(|| root.join(line))
}

fn version(root: &Path) -> String {
    std::fs::read_to_string(root.join("BUILD.txt"))
        .ok()
        .and_then(|t| t.lines().next().map(|l| l.trim().trim_start_matches("VIvid ").to_owned()))
        .unwrap_or_else(|| "dev".to_owned())
}

#[derive(Serialize)]
struct Bootstrap {
    root: String,
    version: String,
    notes: Option<String>,
    profile: String,
    game_dir: Option<String>,
    game_ok: bool,
}

fn bootstrap_at(root: &Path) -> Bootstrap {
    let dir = game_dir(root);
    Bootstrap {
        root: root.display().to_string(),
        version: version(root),
        notes: std::fs::read_to_string(root.join("NOTES.md")).ok(),
        profile: saved_profile(root),
        game_ok: dir.as_ref().is_some_and(|d| d.join(GAME_EXE).is_file()),
        game_dir: dir.map(|d| d.display().to_string()),
    }
}

#[tauri::command]
async fn bootstrap() -> Result<Bootstrap, String> {
    blocking(|| Ok(bootstrap_at(&root()))).await
}

#[tauri::command]
async fn set_profile(profile: String) -> Result<(), String> {
    blocking(move || {
        let root = root();
        let _lock = lock_idle(&root)?;
        save_profile(&root, &profile)
    }).await
}

#[tauri::command]
async fn before_game_settings() -> Result<settings::Settings, String> {
    blocking(move || {
        let (gpu, _) = system::graphics_card();
        settings::read_settings(&root(), &gpu)
    }).await
}

#[tauri::command]
async fn set_before_game_setting(key: String, value: String) -> Result<(), String> {
    blocking(move || {
        let root = root();
        let _lock = lock_idle(&root)?;
        settings::set(&root, &key, &value)
    }).await
}

fn apply_recommended(
    root: &Path, gpu: &str, vram: Option<f64>, choice: Option<&str>,
) -> Result<Option<(String, settings::Settings)>, String> {
    let Some(profile) = settings::recommend(root, gpu, vram, choice)? else {
        return Ok(None);
    };
    save_profile(root, profile)?;
    Ok(Some((profile.to_owned(), settings::read_settings(root, gpu)?)))
}

#[tauri::command]
async fn use_recommended_settings(profile: Option<String>) -> Result<Option<(String, settings::Settings)>, String> {
    blocking(move || {
        let (gpu, vram) = system::graphics_card();
        let root = root();
        let _lock = lock_idle(&root)?;
        apply_recommended(&root, &gpu, vram, profile.as_deref())
    }).await
}

fn save_game_folder(root: &Path, picked: PathBuf) -> Result<String, String> {
    let found = [picked.clone(), picked.join("Content")].into_iter().find(|d| d.join(GAME_EXE).is_file());
    let Some(dir) = found else {
        return Err(format!("No game in {}: pick the folder that holds the game's .exe.", picked.display()));
    };
    // Windows PowerShell reads a BOM-marked path as UTF-8.
    settings::replace(&root.join("game-dir.txt"), format!("\u{feff}{}\r\n", dir.display()).as_bytes())?;
    Ok(dir.display().to_string())
}

/// Windows' folder picker; the folder (or its Content folder) must hold the game's executable.
#[tauri::command]
async fn pick_game_folder() -> Result<Option<String>, String> {
    blocking(move || {
        let Some(picked) = system::pick_folder("Pick the game's folder (the one with the game's .exe)")? else {
            return Ok(None);
        };
        let root = root();
        let _lock = lock_idle(&root)?;
        save_game_folder(&root, PathBuf::from(picked)).map(Some)
    }).await
}

#[tauri::command]
async fn checks() -> Result<Vec<system::Check>, String> {
    blocking(move || {
        let mut all = Vec::new();
        let dir = game_dir(&root());
        all.push(match &dir {
            Some(d) if d.join(GAME_EXE).is_file() => system::Check::ok("game", "GAME FOLDER", "Found", &d.display().to_string()),
            Some(d) => system::Check::warn("game", "GAME FOLDER", "Not found", &d.display().to_string(), Some("pick")),
            None => system::Check::warn("game", "GAME FOLDER", "Not set", "Pick the game's folder", Some("pick")),
        });
        let shaders = std::fs::read_dir(root().join("bin").join("shader-replace"))
            .map(|d| d.filter_map(Result::ok).filter(|e| e.path().extension().is_some_and(|x| x == "dxil")).count())
            .unwrap_or(0);
        all.push(if shaders > 0 {
            system::Check::ok("shaders", "SHADER PACK", "Found", &format!("{shaders} replacement shaders"))
        } else {
            system::Check::warn("shaders", "SHADER PACK", "Missing", "Unpack the whole release zip again", None)
        });
        all.extend(system::pc_checks());
        Ok(all)
    }).await
}

#[tauri::command]
async fn fix(id: String) -> Result<(), String> {
    blocking(move || {
        match id.as_str() {
            "pagefile" => system::open_pagefile_settings(),
            _ => Err(format!("no fix for {id}")),
        }
    }).await
}

#[tauri::command]
async fn xess_start(launcher: State<'_, Arc<Launcher>>) -> Result<(), String> {
    let download = Arc::clone(&launcher.xess);
    blocking(move || download.start(root())).await
}

#[tauri::command]
fn xess_status(launcher: State<'_, Arc<Launcher>>) -> xess::Status {
    launcher.xess.status()
}

#[tauri::command]
fn xess_skip(launcher: State<'_, Arc<Launcher>>) {
    launcher.xess.skip();
}

#[derive(Serialize)]
struct Poll {
    phase: &'static str,
    made: u64,
    of: u64,
    minutes_left: Option<u64>,
    ran_minutes: u64,
    profile: String,
    session: Option<session::Session>,
    crash_profile: Option<String>,
    startup_error: Option<String>,
    run_id: Option<String>,
    xess_fallback: bool,
}

#[tauri::command]
async fn play(app: tauri::AppHandle, launcher: State<'_, Arc<Launcher>>) -> Result<(), String> {
    let launcher = Arc::clone(launcher.inner());
    blocking(move || {
        let mut observed = launcher.observed.lock().unwrap_or_else(|e| e.into_inner());
        let root = root();
        let _lock = process::lock(&root)?;
        let script = root.join("bin").join("launch.ps1");
        if !script.is_file() {
            return Err(format!("No bin\\launch.ps1 in {}: the launcher belongs in the VIvid folder.", root.display()));
        }
        let skip_xess = !xess::installed(&root);
        if skip_xess {
            xess::cancel_for_play(&root)?;
            launcher.xess.shutdown();
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        stop_record(&root, None, deadline)?;
        loop {
            let games = process::package_games(&root)?;
            if games.is_empty() {
                break;
            }
            for game in games {
                game.stop(&root, deadline)?;
            }
        }
        let xess_fallback = settings::sync_generation(&root)? && skip_xess;
        let logs = root.join("logs");
        std::fs::create_dir_all(&logs).map_err(|e| format!("Could not create the log folder: {e}"))?;
        let progress = logs.join("progress.txt");
        let exit_file = process::exit_file(&root);
        for path in [&progress, &exit_file] {
            match std::fs::remove_file(path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("Could not reset {}: {e}", path.display())),
            }
        }
        let profile = saved_profile(&root);
        settings::set_profile(&root, &profile)?;
        let output = std::fs::File::create(process::start_log(&root))
            .map_err(|e| format!("Could not open the launcher log: {e}"))?;
        let errors = output.try_clone().map_err(|e| e.to_string())?;
        let mut cmd = Command::new("powershell.exe");
        cmd.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", process::LAUNCH_COMMAND]);
        cmd.env_remove("VIVID_XESS_SKIP");
        if skip_xess {
            cmd.env("VIVID_XESS_SKIP", "1");
        }
        let previous_log = session::stamp(&logs.join("play.log"));
        let started_at = SystemTime::now();
        let mut child = cmd
            .current_dir(&root)
            .env("VIVID_PROGRESS_FILE", &progress)
            .env("VIVID_LAUNCH_SCRIPT", &script)
            .env("VIVID_LAUNCH_EXIT", &exit_file)
            .env("VIVID_SERIES_S", if profile == "S" { "1" } else { "0" })
            .creation_flags(NO_WINDOW)
            .stdout(output)
            .stderr(errors)
            .spawn()
            .map_err(|e| format!("Could not start the game: {e}"))?;
        let mut record = match process::Record::new(&child, profile, started_at, previous_log) {
            Ok(record) => record,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("Could not track the launch: {e}"));
            }
        };
        record.xess_fallback = xess_fallback;
        if let Err(e) = process::save(&root, &record) {
            if let Ok(Some(handle)) = record.open() {
                let _ = record.stop(&root, &handle, Instant::now() + Duration::from_secs(10));
            }
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
        let handle: OwnedHandle = child.into();
        if let (Ok(wait_handle), Some(window)) = (handle.try_clone(), app.get_webview_window("main")) {
            if window.minimize().is_ok() {
                // A minimized webview can throttle its timers. Wait on Windows directly to restore it.
                std::thread::spawn(move || {
                    if process::wait_for_exit(&wait_handle) {
                        let _ = window.unminimize();
                        let _ = window.set_focus();
                    }
                });
            }
        }
        observed.local_run = Some(record.id());
        observed.run = Some((record, handle));
        observed.failure = None;
        Ok(())
    }).await
}

fn stop_record(root: &Path, target: Option<&str>, deadline: Instant) -> Result<(), String> {
    let Some(mut record) = process::read(root)? else { return Ok(()) };
    if target.is_some_and(|id| id != record.id()) {
        return Err("The active run changed. Try again.".into());
    }
    if process::saved_exit_code(root).is_some() {
        return Ok(());
    }
    let Some(handle) = record.open().map_err(|e| e.to_string())? else { return Ok(()) };
    if process::exit_code(handle.as_raw_handle()).map_err(|e| e.to_string())?.is_some() {
        return Ok(());
    }
    record.stopped = true;
    process::save(root, &record)?;
    if let Err(e) = record.stop(root, &handle, deadline) {
        record.stopped = false;
        process::save(root, &record)?;
        return Err(e);
    }
    Ok(())
}

#[tauri::command]
async fn stop(run_id: String) -> Result<(), String> {
    blocking(move || {
        let root = root();
        let _lock = process::lock(&root)?;
        let deadline = Instant::now() + Duration::from_secs(10);
        if run_id.starts_with("game-") {
            let games = process::package_games(&root)?;
            if let Some(game) = games.iter().find(|game| game.id() == run_id) {
                return game.stop(&root, deadline);
            }
            if !games.is_empty() {
                return Err("The active run changed. Try again.".into());
            }
            return Ok(());
        }
        stop_record(&root, Some(&run_id), deadline)
    }).await
}

fn progress(text: &str) -> Option<(u64, u64, Option<u64>)> {
    let mut parts = text.split_whitespace();
    let made = parts.next()?.parse().ok()?;
    let of = parts.next()?.parse().ok()?;
    let eta = parts.next()?;
    if made > of || parts.next().is_some() {
        return None;
    }
    let minutes_left = if eta == "-" { None } else { Some(eta.parse().ok()?) };
    Some((made, of, minutes_left))
}

fn failure(root: &Path, log: &Path, run: &process::Record, code: u32) -> Option<Failure> {
    if code == 0 || run.stopped {
        return None;
    }
    let fresh = session::stamp(log).is_some_and(|stamp| Some(stamp) != run.previous_log);
    let startup = (!fresh).then(|| process::last_error(&process::start_log(root))
        .unwrap_or_else(|| format!("Could not start the game (exit code {code:#x}).")));
    let elapsed = std::fs::metadata(process::exit_file(root)).and_then(|m| m.modified()).ok()
        .and_then(|end| end.duration_since(run.started_at).ok())
        .unwrap_or_else(|| run.elapsed());
    Some(Failure { minutes: elapsed.as_secs() / 60, profile: run.profile.clone(), startup })
}

fn poll_at(root: &Path, launcher: &Launcher) -> Result<Poll, String> {
    let mut observed = launcher.observed.lock().unwrap_or_else(|e| e.into_inner());
    let log = root.join("logs").join("play.log");
    {
        let _lock = process::lock(root)?;
        if let Some(record) = process::read(root)? {
            if let Some((current, _)) = observed.run.as_mut().filter(|(r, _)| r.same_process(&record)) {
                current.stopped = record.stopped;
            } else if !observed.finished.as_ref().is_some_and(|r| r.same_process(&record)) {
                observed.run = None;
                if let Some(code) = process::saved_exit_code(root) {
                    observed.failure = failure(root, &log, &record, code);
                    observed.finished = Some(record);
                } else if let Some(handle) = record.open().map_err(|e| e.to_string())? {
                    observed.run = Some((record, handle));
                    observed.failure = None;
                } else {
                    observed.failure = None;
                    observed.finished = Some(record);
                }
            }
        }
        if let Some((r, handle)) = observed.run.as_ref() {
            let ran = r.elapsed().as_secs() / 60;
            if let Some(code) = process::exit_code(handle.as_raw_handle()).map_err(|e| e.to_string())? {
                let (r, _) = observed.run.take().expect("observed run");
                observed.failure = failure(root, &log, &r, code);
                observed.finished = Some(r);
            } else {
                let text = std::fs::read_to_string(root.join("logs").join("progress.txt")).unwrap_or_default();
                let progress = progress(&text);
                let mut starting = progress.map_or_else(|| r.elapsed().as_secs() < 20, |(_, of, _)| of > 0);
                if starting && observed.local_run.as_deref() != Some(r.id().as_str()) {
                    starting = process::package_games(root)?.is_empty();
                }
                let (made, of, minutes_left) = progress.unwrap_or_default();
                return Ok(Poll {
                    phase: if starting { "starting" } else { "running" },
                    made, of, minutes_left, ran_minutes: ran, profile: r.profile.clone(),
                    session: None, crash_profile: None, startup_error: None, run_id: Some(r.id()),
                    xess_fallback: r.xess_fallback,
                });
            }
        }
    }
    if let Some(game) = process::package_games(root)?.first() {
        observed.failure = None;
        return Ok(Poll {
            phase: "running", made: 0, of: 0, minutes_left: None, ran_minutes: 0,
            profile: saved_profile(root), session: None, crash_profile: None, startup_error: None, run_id: Some(game.id()),
            xess_fallback: false,
        });
    }
    let failure = observed.failure.as_ref();
    let profile = saved_profile(root);
    let session = launcher.session.lock().unwrap_or_else(|e| e.into_inner()).get(&log);
    Ok(Poll {
        phase: if failure.is_some() { "crashed" } else { "ready" },
        made: 0,
        of: 0,
        minutes_left: None,
        ran_minutes: failure.map_or(0, |f| f.minutes),
        profile,
        session,
        crash_profile: failure.map(|f| f.profile.clone()),
        startup_error: failure.and_then(|f| f.startup.clone()),
        run_id: None,
        xess_fallback: false,
    })
}

#[tauri::command]
async fn poll(launcher: State<'_, Arc<Launcher>>) -> Result<Poll, String> {
    let launcher = Arc::clone(launcher.inner());
    blocking(move || poll_at(&root(), &launcher)).await
}

#[tauri::command]
async fn open_logs() -> Result<(), String> {
    blocking(move || {
        let logs = root().join("logs");
        std::fs::create_dir_all(&logs).map_err(|e| format!("Could not open the log folder: {e}"))?;
        Command::new("explorer.exe").arg(&logs).spawn().map(|_| ()).map_err(|e| e.to_string())
    }).await
}

/// Creates the game's redacted log archive, shows it, and opens the issue form.
#[tauri::command]
async fn report_problem() -> Result<(String, bool), String> {
    blocking(move || {
        let root = root();
        let _lock = process::lock_file(&root.join("launcher-report.lock"))?;
        let zip = system::zip_logs(&root)?;
        let _ = Command::new("explorer.exe").arg(format!("/select,{}", zip.display())).spawn();
        let opened = open_url_in_browser(&format!("https://github.com/{REPO}/issues/new/choose")).is_ok();
        Ok((zip.display().to_string(), opened))
    }).await
}

#[tauri::command]
async fn open_url(url: String) -> Result<(), String> {
    blocking(move || {
        open_url_in_browser(&url)
    }).await
}

fn open_url_in_browser(url: &str) -> Result<(), String> {
    let base = format!("https://github.com/{REPO}");
    if !url.strip_prefix(&base).is_some_and(|path| {
        matches!(path, "" | "/releases" | "/issues" | "/issues/new/choose")
            || path.strip_prefix("/releases/tag/").is_some_and(|tag| {
                !tag.is_empty() && tag.bytes().all(|b| b.is_ascii_alphanumeric() || b".-_+".contains(&b))
            })
    }) {
        return Err("link not allowed".into());
    }
    Command::new("rundll32.exe")
        .args(["url.dll,FileProtocolHandler", url])
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn check_update() -> Result<system::Release, String> {
    blocking(move || {
        system::latest_release(REPO, &version(&root()))
    }).await
}

fn main() {
    tauri::Builder::default()
        .manage(Arc::new(Launcher::default()))
        .invoke_handler(tauri::generate_handler![
            bootstrap,
            set_profile,
            before_game_settings,
            set_before_game_setting,
            use_recommended_settings,
            pick_game_folder,
            checks,
            fix,
            play,
            stop,
            poll,
            open_logs,
            report_problem,
            open_url,
            check_update,
            xess_start,
            xess_status,
            xess_skip
        ])
        .build(tauri::generate_context!())
        .expect("the launcher window")
        .run(|app, event| {
            if matches!(event, tauri::RunEvent::Exit) {
                app.state::<Arc<Launcher>>().xess.shutdown();
            }
        });
}

#[cfg(test)]
mod persistence;

#[cfg(test)]
mod tests {
    #[test]
    fn parses_complete_progress_and_rejects_partial_writes() {
        assert_eq!(super::progress("8 12 2\n"), Some((8, 12, Some(2))));
        assert_eq!(super::progress("0 0 -"), Some((0, 0, None)));
        assert_eq!(super::progress("8 12"), None);
        assert_eq!(super::progress("13 12 1"), None);
    }
}
