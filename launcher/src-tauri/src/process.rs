use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::time::{Duration, Instant, SystemTime};

#[link(name = "kernel32")]
extern "system" {
    fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> RawHandle;
    fn Process32FirstW(snapshot: RawHandle, entry: *mut ProcessEntry) -> i32;
    fn Process32NextW(snapshot: RawHandle, entry: *mut ProcessEntry) -> i32;
    fn QueryFullProcessImageNameW(process: RawHandle, flags: u32, path: *mut u16, size: *mut u32) -> i32;
    fn CompareStringOrdinal(left: *const u16, left_len: i32, right: *const u16, right_len: i32, ignore_case: i32) -> i32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> RawHandle;
    fn GetProcessTimes(process: RawHandle, created: *mut [u32; 2], exited: *mut [u32; 2],
        kernel: *mut [u32; 2], user: *mut [u32; 2]) -> i32;
    fn WaitForSingleObject(handle: RawHandle, millis: u32) -> u32;
    fn TerminateProcess(process: RawHandle, code: u32) -> i32;
    fn GetExitCodeProcess(process: RawHandle, code: *mut u32) -> i32;
}

fn created(handle: RawHandle) -> io::Result<[u32; 2]> {
    let (mut created, mut exited, mut kernel, mut user) = ([0; 2], [0; 2], [0; 2], [0; 2]);
    if unsafe { GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(created)
}

// Windows drops this exclusive file handle when the launcher closes. Keep the file
// in place so all launchers use the same lock, including through package path aliases.
pub fn lock(root: &Path) -> Result<File, String> {
    lock_file(&root.join("launcher.lock"))
}

pub fn lock_file(path: &Path) -> Result<File, String> {
    for attempt in 0..=10 {
        match OpenOptions::new().write(true).create(true).share_mode(0).open(path) {
            Ok(file) => return Ok(file),
            Err(e) if e.raw_os_error() == Some(32) && attempt < 10 => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) if e.raw_os_error() == Some(32) => {
                return Err("The launcher is busy. Try again in a moment.".into());
            }
            Err(e) => return Err(format!("Could not lock the VIvid folder: {e}")),
        }
    }
    unreachable!()
}

#[derive(Serialize, Deserialize)]
pub struct Record {
    pid: u32,
    created: [u32; 2],
    pub started_at: SystemTime,
    pub profile: String,
    pub stopped: bool,
    #[serde(default)]
    pub xess_fallback: bool,
    pub previous_log: Option<super::session::Stamp>,
}

impl Record {
    pub fn new(child: &Child, profile: String, started_at: SystemTime, previous_log: Option<super::session::Stamp>) -> io::Result<Self> {
        Ok(Self { pid: child.id(), created: created(child.as_raw_handle())?, started_at, profile, stopped: false, xess_fallback: false, previous_log })
    }

    pub fn elapsed(&self) -> Duration {
        self.started_at.elapsed().unwrap_or_default()
    }

    pub fn open(&self) -> io::Result<Option<OwnedHandle>> {
        const QUERY_LIMITED_AND_SYNCHRONIZE: u32 = 0x0010_1000;
        let handle = unsafe { OpenProcess(QUERY_LIMITED_AND_SYNCHRONIZE, 0, self.pid) };
        if handle.is_null() {
            let error = io::Error::last_os_error();
            return if error.raw_os_error() == Some(87) { Ok(None) } else { Err(error) };
        }
        let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
        Ok((created(handle.as_raw_handle())? == self.created).then_some(handle))
    }

    pub fn id(&self) -> String {
        format!("{}-{:08x}{:08x}", self.pid, self.created[1], self.created[0])
    }

    pub fn same_process(&self, other: &Self) -> bool {
        self.pid == other.pid && self.created == other.created
    }

    pub fn stop(&self, root: &Path, handle: &OwnedHandle, deadline: Instant) -> Result<(), String> {
        stop_tree(root, self.pid, handle, deadline)
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ProcessEntry {
    size: u32,
    usage: u32,
    pid: u32,
    heap: usize,
    module: u32,
    threads: u32,
    parent: u32,
    priority: i32,
    flags: u32,
    exe: [u16; 260],
}

fn path_eq(left: &Path, right: &Path) -> bool {
    fn normalized(path: &Path) -> Vec<u16> {
        let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        const VERBATIM: &[u16] = &[92, 92, 63, 92];
        const UNC: &[u16] = &[85, 78, 67, 92];
        if let Some(rest) = wide.strip_prefix(VERBATIM) {
            if rest.starts_with(UNC) {
                return [92, 92].into_iter().chain(rest[4..].iter().copied()).collect();
            }
            return rest.to_vec();
        }
        wide
    }
    let left = normalized(left);
    let right = normalized(right);
    unsafe { CompareStringOrdinal(left.as_ptr(), left.len() as i32, right.as_ptr(), right.len() as i32, 1) == 2 }
}

fn package_image(bin: &Path, image: &Path) -> bool {
    ["VIvid.exe", "victory.exe"].iter().any(|exe| path_eq(&bin.join(exe), image))
}

pub struct PackageGame {
    pid: u32,
    created: [u32; 2],
    handle: OwnedHandle,
}

impl PackageGame {
    pub fn id(&self) -> String {
        format!("game-{}-{:08x}{:08x}", self.pid, self.created[1], self.created[0])
    }

    pub fn stop(&self, root: &Path, deadline: Instant) -> Result<(), String> {
        stop_tree(root, self.pid, &self.handle, deadline)
    }
}

fn package_bin(root: &Path) -> PathBuf {
    let bin = root.join("bin");
    fs::canonicalize(&bin).unwrap_or(bin)
}

fn snapshot() -> io::Result<Vec<ProcessEntry>> {
    let snapshot = unsafe { CreateToolhelp32Snapshot(2, 0) };
    if snapshot as isize == -1 {
        return Err(io::Error::last_os_error());
    }
    let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
    // PROCESSENTRY32W contains only integer fields.
    let mut entry: ProcessEntry = unsafe { std::mem::zeroed() };
    entry.size = std::mem::size_of::<ProcessEntry>() as u32;
    let mut entries = Vec::new();
    let mut next = unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) };
    while next != 0 {
        entries.push(entry);
        next = unsafe { Process32NextW(snapshot.as_raw_handle(), &mut entry) };
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() != Some(18) {
        return Err(error);
    }
    Ok(entries)
}

fn image_path(handle: &OwnedHandle) -> io::Result<PathBuf> {
    let mut path = vec![0u16; 32768];
    let mut size = path.len() as u32;
    if unsafe { QueryFullProcessImageNameW(handle.as_raw_handle(), 0, path.as_mut_ptr(), &mut size) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(PathBuf::from(std::ffi::OsString::from_wide(&path[..size as usize])))
}

fn is_game_name(name: &std::ffi::OsStr) -> bool {
    ["vivid.exe", "victory.exe"].iter().any(|n| name.eq_ignore_ascii_case(n))
}

fn open_process(pid: u32, access: u32) -> io::Result<OwnedHandle> {
    let handle = unsafe { OpenProcess(access, 0, pid) };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

const QUERY_AND_WAIT: u32 = 0x0010_1000;
const TERMINATE: u32 = 1;

pub fn package_games(root: &Path) -> Result<Vec<PackageGame>, String> {
    let bin = package_bin(root);
    let entries = snapshot().map_err(|e| format!("Could not look for the game: {e}"))?;
    Ok(entries.iter().filter_map(|entry| {
        let len = entry.exe.iter().position(|&c| c == 0).unwrap_or(entry.exe.len());
        let name = std::ffi::OsString::from_wide(&entry.exe[..len]);
        if !is_game_name(&name) {
            return None;
        }
        let handle = open_process(entry.pid, QUERY_AND_WAIT).ok()?;
        if !package_image(&bin, &image_path(&handle).ok()?)
            || exit_code(handle.as_raw_handle()).ok()?.is_some() {
            return None;
        }
        Some(PackageGame { pid: entry.pid, created: created(handle.as_raw_handle()).ok()?, handle })
    }).collect())
}

fn stop_tree(root: &Path, pid: u32, handle: &OwnedHandle, deadline: Instant) -> Result<(), String> {
    fn stop_error(error: io::Error) -> String {
        format!("Could not stop the game: {error}")
    }

    let timeout = "The game did not stop within 10 seconds.";
    if exit_code(handle.as_raw_handle()).map_err(stop_error)?.is_some() {
        return Ok(());
    }
    let bin = package_bin(root);
    let image = image_path(handle).map_err(stop_error)?;
    if image.file_name().is_some_and(is_game_name) && !package_image(&bin, &image) {
        return Err("The running game belongs to another package.".into());
    }
    let entries = snapshot().map_err(stop_error)?;
    // Held handles prevent PID reuse. A child older than its current parent PID
    // belongs to a different tree.
    let start = open_process(pid, QUERY_AND_WAIT | TERMINATE).map_err(stop_error)?;
    let mut tree = vec![(pid, created(start.as_raw_handle()).map_err(stop_error)?, start)];
    let mut index = 0;
    while index < tree.len() {
        if Instant::now() >= deadline {
            return Err(timeout.into());
        }
        let (parent, parent_time, _) = &tree[index];
        let (parent, parent_time) = (*parent, *parent_time);
        for entry in entries.iter().filter(|e| e.parent == parent) {
            if tree.iter().any(|(pid, _, _)| *pid == entry.pid) {
                continue;
            }
            let child = match open_process(entry.pid, QUERY_AND_WAIT) {
                Ok(child) => child,
                Err(e) if e.raw_os_error() == Some(87) => continue,
                Err(e) => return Err(stop_error(e)),
            };
            let time = created(child.as_raw_handle()).map_err(stop_error)?;
            if (time[1], time[0]) < (parent_time[1], parent_time[0])
                || exit_code(child.as_raw_handle()).map_err(stop_error)?.is_some() {
                continue;
            }
            let path = match image_path(&child) {
                Ok(path) => path,
                Err(_) if exit_code(child.as_raw_handle()).map_err(stop_error)?.is_some() => continue,
                Err(error) => return Err(stop_error(error)),
            };
            if path.file_name().is_some_and(is_game_name) && !package_image(&bin, &path) {
                continue;
            }
            let terminable = open_process(entry.pid, QUERY_AND_WAIT | TERMINATE).map_err(stop_error)?;
            tree.push((entry.pid, time, terminable));
        }
        index += 1;
    }
    for (_, _, process) in &tree {
        if Instant::now() >= deadline {
            return Err(timeout.into());
        }
        if unsafe { TerminateProcess(process.as_raw_handle(), 1) } == 0 {
            let error = io::Error::last_os_error();
            if exit_code(process.as_raw_handle()).map_err(stop_error)?.is_none() {
                return Err(stop_error(error));
            }
        }
    }
    for (_, _, process) in &tree {
        let remaining = deadline.saturating_duration_since(Instant::now()).as_millis() as u32;
        match unsafe { WaitForSingleObject(process.as_raw_handle(), remaining) } {
            0 => {}
            258 => return Err(timeout.into()),
            _ => return Err(stop_error(io::Error::last_os_error())),
        }
    }
    Ok(())
}

pub fn wait_for_exit(handle: &OwnedHandle) -> bool {
    unsafe { WaitForSingleObject(handle.as_raw_handle(), u32::MAX) == 0 }
}

pub fn exit_code(handle: RawHandle) -> io::Result<Option<u32>> {
    match unsafe { WaitForSingleObject(handle, 0) } {
        258 => Ok(None),
        0 => {
            let mut code = 0;
            if unsafe { GetExitCodeProcess(handle, &mut code) } != 0 {
                Ok(Some(code))
            } else {
                Err(io::Error::last_os_error())
            }
        }
        _ => Err(io::Error::last_os_error()),
    }
}

fn record_path(root: &Path) -> PathBuf {
    root.join("logs").join("launcher-run.json")
}

pub fn read(root: &Path) -> Result<Option<Record>, String> {
    match fs::read(record_path(root)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|e| format!("Could not read the launcher run: {e}")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("Could not read the launcher run: {e}")),
    }
}

pub fn save(root: &Path, record: &Record) -> Result<(), String> {
    let bytes = serde_json::to_vec(record).map_err(|e| e.to_string())?;
    super::settings::replace(&record_path(root), &bytes)
}

pub fn active(root: &Path) -> Result<bool, String> {
    if saved_exit_code(root).is_some() {
        return Ok(false);
    }
    if let Some(record) = read(root)? {
        if let Some(handle) = record.open().map_err(|e| e.to_string())? {
            return exit_code(handle.as_raw_handle()).map(|code| code.is_none()).map_err(|e| e.to_string());
        }
    }
    Ok(false)
}

// Run the package script in this process, keeping its exit code available if the window is closed.
pub const LAUNCH_COMMAND: &str = r#"
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false)
$seriesS = $env:VIVID_SERIES_S -eq '1'
try {
    & $env:VIVID_LAUNCH_SCRIPT -SeriesS:$seriesS
    $code = [int]$LASTEXITCODE
} catch {
    [Console]::Error.WriteLine($_.Exception.Message)
    $code = 1
}
[IO.File]::WriteAllText($env:VIVID_LAUNCH_EXIT, [string]$code)
exit $code
"#;

pub fn exit_file(root: &Path) -> PathBuf {
    root.join("logs").join("launcher-exit.txt")
}

pub fn saved_exit_code(root: &Path) -> Option<u32> {
    fs::read_to_string(exit_file(root)).ok()?.trim().parse::<i32>().ok().map(|code| code as u32)
}

pub fn start_log(root: &Path) -> PathBuf {
    root.join("logs").join("launcher-start.log")
}

pub fn last_error(path: &Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let size = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(size.saturating_sub(8192))).ok()?;
    let mut bytes = Vec::new();
    file.take(8192).read_to_end(&mut bytes).ok()?;
    error_line(&String::from_utf8_lossy(&bytes))
}

fn error_line(text: &str) -> Option<String> {
    text.lines().rev().map(str::trim).find(|line| {
        !line.is_empty() && !line.starts_with(['+', '~', '#'])
            && !line.starts_with("At ") && !line.starts_with("CategoryInfo")
            && !line.starts_with("FullyQualifiedErrorId") && !line.starts_with("exit ")
    }).map(|line| {
        let mut chars = line.chars();
        let mut short: String = chars.by_ref().take(240).collect();
        if chars.next().is_some() {
            short.push('…');
        }
        short
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn matches_only_package_executables_by_full_path() {
        use std::path::Path;
        let bin = Path::new(r"D:\Packages\VIvid\bin");
        for image in [r"d:\packages\vivid\BIN\VIVID.EXE", r"\\?\D:\Packages\VIvid\bin\Victory.exe"] {
            assert!(super::package_image(bin, Path::new(image)), "{image}");
        }
        for image in [r"D:\Packages\Other\bin\VIvid.exe", r"D:\Packages\VIvid\bin-old\VIvid.exe",
            r"D:\Packages\VIvid\bin\sub\VIvid.exe", r"D:\Packages\VIvid\bin\VIvid-launcher.exe", r"VIvid.exe"] {
            assert!(!super::package_image(bin, Path::new(image)), "{image}");
        }
        assert!(super::package_image(Path::new(r"\\?\UNC\server\package\bin"),
            Path::new(r"\\SERVER\Package\BIN\victory.exe")));
    }

    #[test]
    fn keeps_the_error_and_skips_powershell_diagnostics() {
        let stderr = "options.ini: invalid frame_rate\r\nAt C:\\bin\\launch.ps1:20 char:5\r\n+ throw\r\n+ ~~~~~\r\n    + CategoryInfo: error\r\n    + FullyQualifiedErrorId: invalid\r\n";
        assert_eq!(super::error_line(stderr).as_deref(), Some("options.ini: invalid frame_rate"));
        assert_eq!(super::error_line("exit 1\n"), None);
    }
}
