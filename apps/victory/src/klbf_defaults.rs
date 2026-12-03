//! Our launcher's settings built into the executable, for launchers that start it bare
//! (`victory.exe run <game> --execute`: community launchers). They then get what
//! `play.ps1` gives, not the base's defaults.
//!
//! Applied only when the start is not our launcher's: `play.ps1` sets `KLBF_LAUNCHER` and its own set,
//! which stays as it is (a launcher setting `VICTORY_GAME_DIR` still gets them). A setting already in the
//! environment is never replaced. `KLBF_DEFAULTS=0` applies none. Keep this list the same as `play.ps1`'s `$set` (cache and save folders left to
//! the executable's own defaults).

/// `play.ps1`'s standing set, as of op-amd-v12.
const SET: &[(&str, &str)] = &[
    // The standing set of the fork's runs
    ("VICTORY_JOIN_COPIES", "1"),
    ("VICTORY_REFRESH_ONCE", "1"),
    ("VICTORY_CARD_REHASH_RUNS", "1"),
    ("VICTORY_BACK_OWN_VIEW", "1"),
    ("VICTORY_WIDE_MERGE", "1"),
    ("VICTORY_MIRROR_FAST", "1"),
    ("VICTORY_FRAME_LOG", "1"),
    ("VICTORY_CARD_METER", "1"),
    ("VICTORY_PIPELINE_WAIT_MS", "500"),
    ("VICTORY_ASYNC_SUBMIT", "1"),
    ("VICTORY_QUEUE2", "1"),
    ("VICTORY_INDIRECT_WINDOW", "1"),
    ("VICTORY_TEXTURE_NO_WAIT", "1"),
    ("VICTORY_COPY_PLAIN", "1"),
    ("VICTORY_WIDE_TEXTURES", "1"),
    ("VICTORY_INDIRECT_GATHER", "1"),
    ("VICTORY_LATE_WAIT_LISTS", "1024"),
    ("VICTORY_CARD_FILLS_BATCH", "0"),
    ("VICTORY_GATHER_DISPATCH", "0"),
    // Default launcher settings (without Series S, VICTORY_THIN and the stand-in ambient light)
    ("VICTORY_RELAY", "2"),
    ("VICTORY_WIDE_BACK", "1"),
    ("VICTORY_RELAY_COPY", "1"),
    ("VICTORY_CARD_STEPS", "2"),
    ("VICTORY_INDIRECT_BATCH", "2"),
    ("VICTORY_MAP_THREADS", "1"),
    ("VICTORY_CARD_AWAKE", "0"),
    ("VICTORY_SHOW_AFTER", "1"),
    ("VICTORY_JOIN_PARTS", "8"),
    ("VICTORY_UPLOAD_AHEAD", "1"),
    ("VICTORY_CARD_BUFFERS_MIN_KB", "64"),
    ("VICTORY_LEVELS_ON_DEMAND", "0"),
    // Memory and upload switches
    ("VICTORY_POOL_DISCARD", "1"),
    ("VICTORY_FILL_TITLE", "1"),
    ("VICTORY_PARTIAL_DELTA", "1"),
    ("VICTORY_BAKE_DELTA", "1"),
    ("VICTORY_MAP_LOCK_FINE", "1"),
    ("VICTORY_POOL_CAP", "1"),
    // Draw set-up
    ("VICTORY_TABLE_MEMO", "1"),
    ("VICTORY_LIST_ALIAS_EXACT", "1"),
    // v12: every written descriptor slot passed on in the same frame (the 8 GB caps: black textures)
    ("VICTORY_HEAP_CHANGED_MAX", "0"),
    ("VICTORY_HEAP_PASS_MAX", "0"),
    // Pipelines written down for `victory warm` (the launcher makes them ahead before the game starts)
    ("VICTORY_PIPELINE_BOOK", "1"),
    // Picture
    ("VICTORY_BAKE_TEXTURES_MS", "10000"),
    ("VICTORY_PLANE_NOW", "1"),
    // A texture the title fills by a GPU copy keeps the copy when our late upload lands.
    // A printed shirt speckled without it (run207), clean with it (runs 208, 210); =0 turns it off
    ("VICTORY_COPY_DEST_KEEP", "1"),
    // (VIvid 29/11) Card memory: give empty texture blocks / idle copies back when Windows counts us over budget, and make no new
    // block while raw use is over 95 % of it. Ray tracing stalled or collapsed without them (runs 204, 232), held with them
    // (226, 229, 231); 6/6 long runs clean. =0 turns each off.
    ("VICTORY_POOL_TRIM", "1"),
    ("VICTORY_POOL_CLASSES", "1"),
    // (VIvid 30/11) Indoor light without ray tracing (ambient.rs's estimate from the frame): rooms lit only through
    // windows were black next to a blown-out window; batches 18 + 20 readable rooms, eyes normal, no measurable fps
    // cost. The stand-in is off by itself when ray tracing is on; =0 turns it off.
    ("KLBF_AMBIENT_EST", "1"),
    // (VIvid 1/12) Speed set, batches 25/28/31/33/34 (same runner, scale 0.5, all four on vs off): house +20 %
    // (+29 % over 20 min, memory flat), prison +23 %, boat montage +44 % with fewer mannequins, same picture.
    // KEEP_SNAPSHOTS: copy-back (-17 ms preparing); MESH_ONE_DIM: the beach sand; PORT_CONSTANTS + TEX_CAP: "the combo".
    ("VICTORY_KEEP_SNAPSHOTS", "1"),
    ("VICTORY_MESH_ONE_DIM", "1"),
    ("VICTORY_PORT_CONSTANTS", "1"),
    ("KLBF_TEX_CAP", "1"),
    // v12: LIST_HOLD, WINDOWS_BAR_MB, SOFT_VIEWS, SAMPLERS_MADE, TABLE_NAMED_ONLY and QUEUE_MARKS left off
    // (real play 27/11: T-pose and black textures with them on, clean without). PORT_CONSTANTS is on again since
    // VIvid 1/12: the T-pose was blamed on the group of seven; 40+ bench runs with it on since, no T-pose.
];

/// Sets the launcher's settings for a bare start. Call first in `main`, before any thread.
pub fn apply() {
    if victory_core::env::var_os("KLBF_DEFAULTS").is_some_and(|v| v == "0")
        || victory_core::env::var_os("KLBF_LAUNCHER").is_some()
    {
        return;
    }
    let set = |k: &str, v: &str| {
        if victory_core::env::var_os(k).is_none() {
            // SAFETY: first thing in `main`, before any other thread exists.
            unsafe { std::env::set_var(k, v) };
        }
    };
    for &(k, v) in SET {
        set(k, v);
    }
    // No violet vegetation with ray tracing off (play.ps1: unless -RayTracing or -NoProbeRays).
    if victory_core::env::var_os("VICTORY_BVH_BUILDER").is_none_or(|v| v != "1") {
        set("VICTORY_PROBE_RAYS", "1");
    }
    // (27/11) The universal setting (launcher-menu.ps1's Get-KlbfUniversal): Profile X (no --console
    // series-s), output 3840x2160, AMD FSR Ultra Performance when its DLL is found, no frame generation.
    if victory_core::env::var_os("VICTORY_OUTPUT").is_none() {
        set("KLBF_X_OUTPUT", "3840x2160");
    }
    if victory_core::env::var_os("KLBF_X_FSR").is_none_or(|v| v == "1")
        && let Some(dll) = fsr_dll(std::env::current_exe().ok().as_deref().and_then(std::path::Path::parent)) {
        set("VICTORY_FSR_DLL", &dll.to_string_lossy());
        set("KLBF_X_FSR", "1");
        set("KLBF_X_FSR_QUALITY", "ultraperformance");
    }
    set("KLBF_DEFAULTS_APPLIED", "1");
}

const FSR_DLL: &str = "amd_fidelityfx_upscaler_dx12.dll";

/// The PC FSR DLL: the caller's `VICTORY_FSR_DLL`, else beside the executable, else play.ps1's default
/// `-FfxDir`. `None`: the title keeps its built-in upscaler.
fn fsr_dll(exe_dir: Option<&std::path::Path>) -> Option<std::path::PathBuf> {
    if let Some(p) = victory_core::env::var_os("VICTORY_FSR_DLL").filter(|v| !v.is_empty()) {
        return Some(p.into());
    }
    let ffx_dir = std::path::Path::new(r"D:\KLBF-Lab\ffx-4.1.2");
    exe_dir.map(|d| d.join(FSR_DLL)).into_iter().chain([ffx_dir.join(FSR_DLL)]).find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    #[test]
    fn fsr_only_where_its_dll_is() {
        let dir = std::env::temp_dir().join(format!("klbf-fsr-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // SAFETY: the only test of this crate touching VICTORY_FSR_DLL.
        unsafe { std::env::remove_var("VICTORY_FSR_DLL") };
        let none = super::fsr_dll(Some(&dir));
        assert!(none.is_none() || none.unwrap().starts_with(r"D:\KLBF-Lab"), "no DLL beside the exe");
        std::fs::write(dir.join(super::FSR_DLL), b"").unwrap();
        assert_eq!(super::fsr_dll(Some(&dir)), Some(dir.join(super::FSR_DLL)));
        unsafe { std::env::set_var("VICTORY_FSR_DLL", r"C:\mine.dll") };
        assert_eq!(super::fsr_dll(Some(&dir)), Some(r"C:\mine.dll".into()), "the caller's own wins");
        unsafe { std::env::remove_var("VICTORY_FSR_DLL") };
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Community launchers read this list (one pipeline hash): it stays in the repository.
    #[test]
    fn skip_list_for_other_launchers() {
        let list = include_str!("../../../docs/klbf/skip-amd.txt").trim();
        assert!(!list.is_empty() && list.chars().all(|c| c.is_ascii_hexdigit()));
    }

    /// play.ps1 marks its starts, so the built-in settings never replace its own.
    #[test]
    fn our_launcher_says_so() {
        let script = include_str!("../../../play.ps1");
        assert!(script.lines().any(|l| l.split_whitespace().collect::<Vec<_>>() == ["KLBF_LAUNCHER", "=", "'play.ps1'"]));
    }

    /// The list stays the same as `play.ps1`'s `$set`: every name there with a fixed value is here.
    #[test]
    fn same_as_the_launcher() {
        let script = include_str!("../../../play.ps1");
        let start = script.find("$set = [ordered]@{").unwrap();
        let block = &script[start..start + script[start..].find("\n}").unwrap()];
        for piece in block.split(['\n', ';']) {
            let piece = piece.trim();
            if let Some((k, v)) = piece.split_once('=')
                && k.trim().starts_with("VICTORY_")
                && v.trim().starts_with('\'')
            {
                let (k, v) = (k.trim(), v.trim().trim_matches('\''));
                assert!(super::SET.contains(&(k, v)), "play.ps1 sets {k}={v}, the built-in list does not");
            }
        }
    }
}
