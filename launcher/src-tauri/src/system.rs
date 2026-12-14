//! What the launcher asks Windows, through PowerShell (no extra packages): the folder picker, the PC's facts
//! for the checks, zipping the logs, the latest release. Pagefile rule and overlay list as another GPL-3.0 tree's
//! launcher has them (commit limit of at least 36 GB; a managed pagefile needs ~20 GB free to grow).
use serde::Serialize;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const NO_WINDOW: u32 = 0x0800_0000;

#[derive(Serialize, Clone)]
pub struct Check {
    pub id: String,
    pub label: String,
    pub value: String,
    pub detail: String,
    pub ok: bool,
    /// A button that fixes it: "pick" (game folder), "pagefile".
    pub fix: Option<String>,
}

impl Check {
    pub fn ok(id: &str, label: &str, value: &str, detail: &str) -> Self {
        Self { id: id.into(), label: label.into(), value: value.into(), detail: detail.into(), ok: true, fix: None }
    }
    pub fn warn(id: &str, label: &str, value: &str, detail: &str, fix: Option<&str>) -> Self {
        Self { id: id.into(), label: label.into(), value: value.into(), detail: detail.into(), ok: false, fix: fix.map(Into::into) }
    }
}

fn powershell(script: &str, sta: bool) -> Result<String, String> {
    let mut cmd = Command::new("powershell.exe");
    cmd.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass"]);
    if sta {
        cmd.arg("-STA");
    }
    let script = format!("[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false); {script}");
    let out = cmd
        .arg("-Command")
        .arg(script)
        .creation_flags(NO_WINDOW)
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_owned());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn quoted(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

pub fn pick_folder(title: &str) -> Result<Option<String>, String> {
    let script = format!(
        "Add-Type -AssemblyName System.Windows.Forms; \
         $owner = New-Object System.Windows.Forms.Form; \
         $d = New-Object System.Windows.Forms.FolderBrowserDialog; \
         try {{ \
           $owner.TopMost = $true; $owner.ShowInTaskbar = $false; $owner.Opacity = 0; \
           $owner.Show(); $owner.Activate(); \
           $d.Description = {}; $d.ShowNewFolderButton = $false; \
           if ($d.ShowDialog($owner) -eq [System.Windows.Forms.DialogResult]::OK) {{ $d.SelectedPath }} \
         }} finally {{ $d.Dispose(); $owner.Dispose() }}",
        quoted(title)
    );
    let out = powershell(&script, true)?;
    Ok((!out.is_empty()).then_some(out))
}

#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "PascalCase")]
struct Facts {
    gpu: Option<String>,
    vram_gb: Option<f64>,
    driver: Option<String>,
    ram_gb: Option<f64>,
    paging: Option<String>,
    sys_free_gb: Option<f64>,
    procs: Option<Vec<String>>,
}

const FACTS: &str = r#"
$ErrorActionPreference = 'SilentlyContinue'
$all = @(Get-CimInstance Win32_VideoController | Where-Object { $_.Name -notmatch 'Basic|Virtual|Parsec|Remote' })
$builtIn = '^(AMD )?Radeon\(TM\) Graphics$|^AMD Radeon Graphics$|Radeon(\(TM\))? [0-9]+M|Vega [0-9]+ Graphics|Intel\(R\) (UHD|HD|Iris|Arc\(TM\) Graphics$)|^Intel\(R\) Graphics'
$v = $all | Where-Object { $_.Name -notmatch $builtIn } | Select-Object -First 1
if (-not $v) { $v = $all | Select-Object -First 1 }
$mem = $null
foreach ($k in (Get-ChildItem 'HKLM:\SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}' | Where-Object { $_.PSChildName -match '^\d{4}$' })) {
  $p = Get-ItemProperty $k.PSPath
  if (-not $p -or $p.DriverDesc -ne $v.Name) { continue }
  $size = $p.'HardwareInformation.qwMemorySize'
  if ($size -is [byte[]] -and $size.Length -ge 8) { $size = [BitConverter]::ToUInt64($size, 0) }
  if ($size) { $mem = [double]$size; break }
}
$paging = (Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management').PagingFiles -join ';'
$sys = (Get-PSDrive ($env:SystemDrive.TrimEnd(':'))).Free
[pscustomobject]@{
  Gpu = $v.Name; VramGb = if ($mem) { $mem / 1GB } else { $null }; Driver = $v.DriverVersion
  RamGb = (Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory / 1GB
  Paging = $paging; SysFreeGb = $sys / 1GB
  Procs = @(Get-Process | ForEach-Object { $_.ProcessName.ToLower() + '.exe' } | Sort-Object -Unique)
} | ConvertTo-Json -Compress
"#;

fn facts() -> Facts {
    powershell(FACTS, false)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

pub fn graphics_card() -> (String, Option<f64>) {
    let facts = facts();
    (facts.gpu.unwrap_or_default(), facts.vram_gb.filter(|gb| gb.is_finite() && *gb > 0.0))
}

pub fn pc_checks() -> Vec<Check> {
    let facts = facts();
    let mut out = Vec::new();
    let gpu = facts.gpu.clone().unwrap_or_else(|| "Unknown".into());
    let vram = facts.vram_gb.map(|g| format!(" · {:.0} GB", g)).unwrap_or_default();
    let small = facts.vram_gb.is_some_and(|g| g < 7.5);
    let driver = facts.driver.clone().map(|d| format!("Driver {d}")).unwrap_or_default();
    out.push(if facts.gpu.is_none() {
        Check::warn("gpu", "GRAPHICS CARD", "Unknown", "Could not read the graphics adapter", None)
    } else if small {
        Check::warn("gpu", "GRAPHICS CARD", &format!("{gpu}{vram}"), "Under 8 GB of video memory: expect low frame rates", None)
    } else {
        Check::ok("gpu", "GRAPHICS CARD", &format!("{gpu}{vram}"), &driver)
    });

    let ram_mb = facts.ram_gb.unwrap_or(16.0) * 1024.0;
    let wanted_mb = (36.0 * 1024.0 - ram_mb).max(16.0 * 1024.0);
    let paging = facts.paging.clone().unwrap_or_default();
    let managed = paging.split(';').any(|entry| {
        entry.to_ascii_lowercase().contains("?:\\pagefile.sys") || entry.trim().ends_with(" 0 0")
    });
    let custom_mb: f64 = paging
        .split(';')
        .filter_map(|p| p.split_whitespace().nth(2).and_then(|m| m.parse::<f64>().ok()))
        .sum();
    out.push(if facts.paging.is_none() {
        Check::warn("pagefile", "PAGEFILE", "Unknown", "Could not read the pagefile settings", Some("pagefile"))
    } else if paging.trim().is_empty() {
        Check::warn("pagefile", "PAGEFILE", "Turned off", "The game needs one: crashes are likely", Some("pagefile"))
    } else if managed {
        match facts.sys_free_gb {
            Some(free) if free < 20.0 => Check::warn(
                "pagefile",
                "PAGEFILE",
                "Little room to grow",
                &format!("Managed by Windows, {free:.0} GB free, about 20 GB advised"),
                None,
            ),
            _ => Check::ok("pagefile", "PAGEFILE", "Managed by Windows", "Grows when the game needs it"),
        }
    } else if custom_mb >= wanted_mb {
        Check::ok("pagefile", "PAGEFILE", "Large enough", &format!("Up to {:.0} GB", custom_mb / 1024.0))
    } else {
        Check::warn(
            "pagefile",
            "PAGEFILE",
            "Too small",
            &format!("{:.0} GB now, {:.0} GB advised", custom_mb / 1024.0, wanted_mb / 1024.0),
            Some("pagefile"),
        )
    });

    let ram = facts.ram_gb.unwrap_or(0.0);
    out.push(if facts.ram_gb.is_none() {
        Check::warn("ram", "MEMORY", "Unknown", "Could not read the installed memory", None)
    } else if ram < 15.0 {
        Check::warn("ram", "MEMORY", &format!("{ram:.0} GB"), "16 GB or more advised", None)
    } else {
        Check::ok("ram", "MEMORY", &format!("{ram:.0} GB"), "Enough")
    });

    let overlays: Vec<&str> = [("rtss.exe", "RivaTuner Statistics Server"), ("msiafterburner.exe", "MSI Afterburner")]
        .iter()
        .filter(|(exe, _)| facts.procs.as_ref().is_some_and(|p| p.iter().any(|q| q == exe)))
        .map(|(_, n)| *n)
        .collect();
    out.push(if facts.procs.is_none() {
        Check::warn("overlays", "OVERLAYS", "Unknown", "Could not read running programs", None)
    } else if overlays.is_empty() {
        Check::ok("overlays", "OVERLAYS", "None that conflict", "")
    } else {
        Check::warn("overlays", "OVERLAYS", &overlays.join(", "), "Its overlay can crash frame generation: close it if you have problems", None)
    });
    out
}

/// Windows' own page for the pagefile (Performance Options); the user sets it there.
pub fn open_pagefile_settings() -> Result<(), String> {
    Command::new("SystemPropertiesPerformance.exe").spawn().map(|_| ()).map_err(|e| e.to_string())
}

pub fn zip_logs(root: &Path) -> Result<PathBuf, String> {
    let root = std::path::absolute(root).map_err(|e| format!("Could not locate the VIvid folder: {e}"))?;
    let out = Command::new(root.join("bin").join("VIvid.exe"))
        .arg("zip-logs")
        .current_dir(&root)
        .creation_flags(NO_WINDOW)
        .output()
        .map_err(|e| format!("Could not run VIvid.exe zip-logs: {e}"))?;
    if !out.status.success() {
        let error = String::from_utf8_lossy(&out.stderr);
        return Err(format!("Could not bundle the logs ({}). {}", out.status, error.trim()));
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    stdout.lines().rev().find_map(|line| {
        let (_, path) = line.strip_prefix("Logs zipped (")?.split_once("Windows username stripped): ")?;
        let zip = PathBuf::from(path);
        zip.is_file().then_some(zip)
    }).ok_or_else(|| "VIvid.exe did not report a log archive.".into())
}

#[derive(Serialize)]
pub struct Release {
    pub current: String,
    pub latest: String,
    pub newer: bool,
    pub url: String,
    pub notes: Option<String>,
    pub name: Option<String>,
    pub published_at: Option<String>,
}

#[derive(serde::Deserialize)]
struct GithubRelease {
    tag_name: String,
    name: Option<String>,
    published_at: String,
    body: Option<String>,
    html_url: String,
}

pub fn latest_release(repo: &str, current: &str) -> Result<Release, String> {
    let releases = format!("https://github.com/{repo}/releases");
    let api = format!(
        "$ErrorActionPreference = 'Stop'; \
         Invoke-RestMethod -TimeoutSec 15 -UserAgent 'VIvid-Launcher' \
         -Uri 'https://api.github.com/repos/{repo}/releases/latest' | \
         Select-Object tag_name,name,published_at,body,html_url | ConvertTo-Json -Compress"
    );
    if let Some(info) = powershell(&api, false).ok()
        .and_then(|json| serde_json::from_str::<GithubRelease>(&json).ok())
        .filter(|r| !r.tag_name.is_empty() && r.html_url.starts_with(&format!("{releases}/tag/")))
    {
        let latest = info.tag_name.trim_start_matches('v').to_owned();
        return Ok(Release {
            current: current.into(),
            newer: newer_than(&latest, current),
            latest,
            url: info.html_url,
            notes: Some(info.body.unwrap_or_default()),
            name: info.name,
            published_at: Some(info.published_at),
        });
    }

    // The public redirect still works when the API rate limit is reached.
    let script = format!(
        "$ErrorActionPreference = 'Stop'; \
         $response = Invoke-WebRequest -UseBasicParsing -TimeoutSec 15 '{releases}/latest'; \
         $response.BaseResponse.ResponseUri.AbsoluteUri"
    );
    let url = powershell(&script, false)?;
    let tag = url.strip_prefix(&format!("{releases}/tag/"))
        .filter(|tag| !tag.is_empty() && !tag.contains(['/', '?', '#']))
        .ok_or_else(|| format!("Unexpected latest release URL: {url}"))?;
    let latest = tag.trim_start_matches('v').to_owned();
    let newer = newer_than(&latest, current);
    Ok(Release {
        current: current.into(),
        latest,
        newer,
        url,
        notes: None,
        name: None,
        published_at: None,
    })
}

/// "1.0.2" against "1.0.1-t23": numbers compared part by part; a test build counts as its base version.
fn newer_than(latest: &str, current: &str) -> bool {
    fn parts(version: &str) -> Option<Vec<u64>> {
        let base = version.trim_start_matches('v').split(['-', '+']).next()?;
        let mut parts: Vec<u64> = base.split('.').map(str::parse).collect::<Result<_, _>>().ok()?;
        while parts.last() == Some(&0) {
            parts.pop();
        }
        Some(parts)
    }
    match (parts(latest), parts(current)) {
        (Some(latest), Some(current)) => latest > current,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn versions_compare_by_number() {
        assert!(super::newer_than("1.0.2", "1.0.1-t23"));
        assert!(!super::newer_than("1.0.1", "1.0.1-t23"));
        assert!(super::newer_than("1.1.0", "1.0.9"));
        assert!(!super::newer_than("1.0.0", "dev"));
        assert!(!super::newer_than("1.0.0", "1"));
        assert!(super::newer_than("1.1.0", "v1.0.9"));
        assert!(!super::newer_than("1.broken", "1.0.0"));
    }
}
