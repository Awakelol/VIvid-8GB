//! Exports the two data symbols the D3D12 loader reads to pick the Agility
//! SDK's runtime (`src/agility.rs`), compiles the replacement shaders,
//! and embeds the VIvid icon on Windows MSVC targets when the Windows
//! Kits' resource compiler is available.
//!
//! The replacement shaders (`shaders/replace/`, its `README.md`) are loaded
//! by the layer from `target/shader-replace/`, compiled. They are compiled
//! here so that no build of the program leaves them out or behind their
//! sources: each `<16 hex>.<stage>.hlsl` into `<16 hex>.<stage>.dxil` when
//! that is missing or older than the source or than any include (`*.hlsli`,
//! `*.h` under `shaders/`); and a `.views` or `.interface` file beside a
//! source is copied beside the output. A file that fails, or is misnamed,
//! fails the build.
//!
//! The compiler is dxc: the one `DXC` names, else on a Windows host the
//! newest of the Windows Kits, else `dxc` on the path. Flags: `-O3` (dxc's
//! default, stated); validation on, which also writes the container's hash
//! (native D3D12 refuses a container without one outside developer mode);
//! `-Qstrip_reflect` drops the reflection part, which no runtime reads.
//!
//! A source named `<16 hex>.<stage>.<variant>.hlsl`, a variant of
//! [`VARIANTS`], is compiled to `<16 hex>.<stage>.<variant>.dxil`: a build
//! the layer takes only when its switch asks for it.
//!
//! A source that names `RT_COUNTERS` (the ray-tracing replacements' lane
//! counters) is compiled twice: as `<16 hex>.<stage>.dxil` without them,
//! and with `-D RT_COUNTERS=1` as `<16 hex>.<stage>.counters.dxil`, which the
//! layer takes in their place in a diagnostics build or with
//! `LARP_RT_COUNTERS=1` (`larp_gpu` `shader_replace`).
//!
//! A source that names `RT_POOL_BOUND` (the ray-tracing replacements' bound
//! on the positions' pool, on in the plain build) is also compiled with
//! `-D RT_POOL_BOUND=0` as `<16 hex>.<stage>.unbounded.dxil`, which the layer
//! takes with `LARP_RT_POOL_BOUND=0` or a pool made larger than the bound
//! (`larp_gpu` `rt::pool_unbounded`).
//!
//! The script runs again when anything under `shaders/` changes, and when
//! the output folder does: a compiled file taken out of it (to see a fault
//! go with a replacement) is put back by the next build. A build that
//! wrote into that folder is therefore followed by one more run of the
//! script, which writes nothing.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=vivid.rc");
    println!("cargo:rerun-if-changed=vivid.ico");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/EXPORT:D3D12SDKVersion,DATA");
        println!("cargo:rustc-link-arg-bins=/EXPORT:D3D12SDKPath,DATA");
        if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
            vivid_icon();
        }
    }
    // The build the command line and `zip-logs` name: the tag the checkout is
    // at, with -dirty for local changes (`git describe`);
    // LARP_RELEASE_VERSION for a build whose sources have no git (a release
    // zip); and nothing, read as "source", otherwise. A rebuild picks up a
    // new tag: cargo watches .git/HEAD, not the tags.
    println!("cargo:rerun-if-changed=../../.git/HEAD");
    println!("cargo:rerun-if-env-changed=LARP_RELEASE_VERSION");
    let version = std::env::var("LARP_RELEASE_VERSION")
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
        .or_else(|| {
            let out = std::process::Command::new("git")
                .args(["describe", "--tags", "--always", "--dirty"])
                .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(".."))
                .output()
                .ok()?;
            (out.status.success())
                .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
                .filter(|v| !v.is_empty())
        });
    if let Some(version) = version {
        println!("cargo:rustc-env=LARP_VERSION={version}");
    }
    replacements();
}

/// A replacement's stage names and dxc's target profiles.
const STAGES: [(&str, &str); 4] = [("compute", "cs_6_6"), ("pixel", "ps_6_6"), ("vertex", "vs_6_6"), ("mesh", "ms_6_6")];

/// The variants a source may be named for (`larp_gpu` `shader_replace`, its
/// switches).
const VARIANTS: [&str; 1] = ["dof-discard"];

/// The target profile of a file named `<16 hex>.<stage>` or
/// `<16 hex>.<stage>.<variant>` (without its extension); `None` for any
/// other name.
fn profile(name: &str) -> Option<&'static str> {
    let (hash, rest) = name.split_once('.')?;
    let stage = match rest.split_once('.') {
        Some((stage, variant)) if VARIANTS.contains(&variant) => stage,
        Some(_) => return None,
        None => rest,
    };
    if hash.len() != 16 || !hash.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return None;
    }
    STAGES.iter().find(|(s, _)| *s == stage).map(|(_, p)| *p)
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// The newest include under `dir`, by modification time.
fn newest_include(dir: &Path, newest: &mut Option<SystemTime>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            newest_include(&path, newest);
        } else if matches!(path.extension().and_then(|e| e.to_str()), Some("hlsli" | "h")) {
            *newest = (*newest).max(modified(&path));
        }
    }
}

fn dxc() -> PathBuf {
    if let Some(named) = std::env::var_os("DXC").filter(|d| !d.is_empty()) {
        return named.into();
    }
    windows_kit_tool("dxc.exe").unwrap_or_else(|| "dxc".into())
}

fn windows_kit_tool(name: &str) -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    let kits = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    std::fs::read_dir(kits)
        .into_iter()
        .flatten()
        .flatten()
        .map(|version| version.path().join("x64").join(name))
        .filter(|exe| exe.is_file())
        .max()
}

fn vivid_icon() {
    let Some(rc) = windows_kit_tool("rc.exe") else {
        println!("cargo:warning=rc.exe was not found in the Windows Kits; building VIvid without its icon");
        return;
    };
    let Some(out_dir) = std::env::var_os("OUT_DIR") else {
        println!("cargo:warning=OUT_DIR is missing; building VIvid without its icon");
        return;
    };
    let resource = PathBuf::from(out_dir).join("vivid.res");
    match Command::new(rc)
        .arg("/fo")
        .arg(&resource)
        .arg("vivid.rc")
        .output()
    {
        Ok(run) if run.status.success() => {
            println!("cargo:rustc-link-arg-bin=VIvid={}", resource.display());
        }
        Ok(run) => println!("cargo:warning=rc.exe exited with {}; building VIvid without its icon", run.status),
        Err(e) => println!("cargo:warning=rc.exe did not start: {e}; building VIvid without its icon"),
    }
}

/// One file compiled; written beside the output and renamed, so a reader
/// never sees half a file, and on failure the old output stays.
fn compile(
    dxc: &Path,
    from: &Path,
    to: &Path,
    profile: &str,
    defines: &[&str],
) -> Result<(), String> {
    let part = to.with_extension("dxil.part");
    let run = Command::new(dxc)
        .args(["-nologo", "-T", profile, "-E", "main", "-HV", "2021", "-O3", "-Qstrip_reflect"])
        .args(defines.iter().flat_map(|&d| ["-D", d]))
        .arg(from)
        .arg("-Fo")
        .arg(&part)
        .output()
        .map_err(|e| format!("dxc ({}) did not start: {e}; name the compiler in DXC", dxc.display()))?;
    if !run.status.success() {
        return Err(format!("{}:\n{}", from.display(), String::from_utf8_lossy(&run.stderr)));
    }
    std::fs::rename(&part, to).map_err(|e| format!("{}: {e}", to.display()))
}

fn replacements() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    let shaders = repo.join("shaders");
    let sources = shaders.join("replace");
    let out = repo.join("target").join("shader-replace");
    println!("cargo:rerun-if-changed={}", shaders.display());
    println!("cargo:rerun-if-changed={}", out.display());
    println!("cargo:rerun-if-env-changed=DXC");
    let Ok(entries) = std::fs::read_dir(&sources) else {
        return;
    };
    let mut files: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    files.sort();
    std::fs::create_dir_all(&out).unwrap_or_else(|e| panic!("{}: {e}", out.display()));
    let mut include = None;
    newest_include(&shaders, &mut include);
    let mut compiler: Option<PathBuf> = None;
    let mut failed: Vec<String> = Vec::new();
    for path in &files {
        let (Some(name), Some(kind)) =
            (path.file_stem().and_then(|s| s.to_str()), path.extension().and_then(|e| e.to_str()))
        else {
            continue;
        };
        if !matches!(kind, "hlsl" | "views" | "interface") {
            continue;
        }
        let Some(profile) = profile(name) else {
            failed.push(format!(
                "{}: not named <16 hex digits>.<compute|pixel|vertex|mesh>[.<variant>].{kind}",
                path.display()
            ));
            continue;
        };
        let from = modified(path);
        if kind != "hlsl" {
            let to = out.join(format!("{name}.{kind}"));
            if modified(&to) < from
                && let Err(e) = std::fs::copy(path, &to)
            {
                failed.push(format!("{}: {e}", to.display()));
            }
            continue;
        }
        // With the lane counters and without the pool's bound as further outputs (module
        // comment).
        let source = std::fs::read_to_string(path).unwrap_or_default();
        const PLAIN: &[&str] = &[];
        const COUNTED: &[&str] = &["RT_COUNTERS=1"];
        const UNBOUNDED: &[&str] = &["RT_POOL_BOUND=0"];
        let mut outputs: Vec<(&str, &[&str])> = vec![("dxil", PLAIN)];
        if source.contains("RT_COUNTERS") {
            outputs.push(("counters.dxil", COUNTED));
        }
        if source.contains("RT_POOL_BOUND") {
            outputs.push(("unbounded.dxil", UNBOUNDED));
        }
        for &(ext, defines) in &outputs {
            let to = out.join(format!("{name}.{ext}"));
            if modified(&to).is_some_and(|made| Some(made) >= from && Some(made) >= include) {
                continue;
            }
            if let Err(e) = compile(
                compiler.get_or_insert_with(dxc),
                path,
                &to,
                profile,
                defines,
            ) {
                failed.push(e);
            }
        }
    }
    assert!(failed.is_empty(), "replacement shaders:\n{}", failed.join("\n"));
}
