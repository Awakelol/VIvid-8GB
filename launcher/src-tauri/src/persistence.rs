//! Exercise the command paths against isolated packages, without changing VIVID_ROOT.
use super::*;
use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};

const PICTURE: &str = "data/7952987A/settings.ini";
const OPTIONS: &str = include_str!("../../../packaging/options.ini");

struct Package(PathBuf);

impl Package {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("launcher-persist-{}-{id}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let package = Self(root);
        let root = &package.0;
        fs::create_dir(root.join("bin")).unwrap();
        fs::create_dir_all(root.join("data/7952987A")).unwrap();
        fs::write(root.join("bin/launch.ps1"), "# stub").unwrap();
        fs::write(root.join("BUILD.txt"), "VIvid 1.2.3\n").unwrap();
        fs::write(root.join("options.ini"), OPTIONS).unwrap();
        fs::write(root.join(PICTURE), "").unwrap();
        package
    }
}

impl Drop for Package {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn read(root: &Path, file: &str) -> String {
    fs::read_to_string(root.join(file)).unwrap()
}

fn reopened(root: &Path, gpu: &str) -> serde_json::Value {
    serde_json::to_value(settings::read_settings(root, gpu).unwrap()).unwrap()
}

fn assert_profile(root: &Path, profile: &str) {
    assert_eq!(bootstrap_at(root).profile, profile);
    assert_eq!(settings::profile(root).unwrap(), Some(profile));
    let state: serde_json::Value = serde_json::from_str(&read(root, "launcher-state.json")).unwrap();
    assert_eq!(state["profile"], profile);
    let console = format!("console = series-{}", profile.to_ascii_lowercase());
    assert!(read(root, "vivid.ini").lines().any(|line| line == console));
}

#[test]
fn profile_survives_reopen_and_loss_of_the_console_setting() {
    let package = Package::new();
    let root = &package.0;
    fs::write(root.join("launcher-state.json"), r#"{"other":true}"#).unwrap();
    for profile in ["X", "S", "X"] {
        save_profile(root, profile).unwrap();
        assert_profile(root, profile);
        assert_eq!(profile_state(root)["other"], true);
        fs::remove_file(root.join("vivid.ini")).unwrap();
        assert_eq!(bootstrap_at(root).profile, profile);
    }
}

#[test]
fn game_folder_round_trips_direct_and_content_paths() {
    let package = Package::new();
    let root = &package.0;
    assert!(!bootstrap_at(root).game_ok);
    let direct = root.join("Game Files");
    let parent = root.join("Jeu \u{00e9}dition \u{65e5}\u{672c}");
    for (picked, dir) in [(&direct, direct.clone()), (&parent, parent.join("Content"))] {
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(GAME_EXE), "").unwrap();
        save_game_folder(root, picked.to_owned()).unwrap();
        let fresh = bootstrap_at(root);
        assert_eq!(fresh.version, "1.2.3");
        assert!(fresh.game_ok);
        assert_eq!(fresh.game_dir, Some(dir.display().to_string()));
        assert_eq!(read(root, "game-dir.txt"), format!("\u{feff}{}\r\n", dir.display()));
    }
}

#[test]
fn picture_and_cap_choices_survive_reopen() {
    let package = Package::new();
    let root = &package.0;
    for upscaler in ["fsr", "dlss", "off"] {
        settings::set(root, "upscaler", upscaler).unwrap();
        assert_eq!(reopened(root, "NVIDIA")["upscaler"], upscaler);
    }
    for cap in ["40", "60", "30"] {
        settings::set(root, "frame_rate", cap).unwrap();
        assert_eq!(reopened(root, "NVIDIA")["frame_rate"], cap);
        assert_eq!(read(root, "options.ini"), OPTIONS.replace("frame_rate = 30", &format!("frame_rate = {cap}")));
    }
}

#[test]
fn ray_tracing_preserves_the_rest_of_vivid_ini() {
    let package = Package::new();
    let root = &package.0;
    let original = "; keep\r\n[env]\r\nconsole = series-x\r\n[other]\r\nkey = value\r\n";
    fs::write(root.join("vivid.ini"), original).unwrap();
    settings::set(root, "host_rt", "off").unwrap();
    assert_eq!(reopened(root, "")["host_rt"], "off");
    assert_eq!(read(root, "vivid.ini"), original.replace("[env]\r\n", "[env]\r\nLARP_HOST_RT = 0\r\n"));
    settings::set(root, "host_rt", "on").unwrap();
    assert_eq!(reopened(root, "")["host_rt"], "on");
    assert_eq!(read(root, "vivid.ini"), original);
}

fn assert_keys(root: &Path, file: &str, expected: &[(&str, &str)]) {
    let text = read(root, file);
    for &(key, value) in expected {
        let values: Vec<_> = text.lines().filter_map(|line| {
            let (name, setting) = line.split_once('=')?;
            (name.trim() == key).then(|| setting.trim())
        }).collect();
        assert_eq!(values, [value], "{file}: {key}");
    }
}

#[test]
fn recommendations_replace_all_keys_for_detected_and_unknown_vram() {
    for (gpu, vram, choice, profile) in [
        ("NVIDIA", Some(12.0), None, "X"),
        ("AMD", Some(8.0), None, "S"),
        ("Intel", None, Some("X"), "X"),
        ("NVIDIA", None, Some("S"), "S"),
    ] {
        let package = Package::new();
        let root = &package.0;
        let upscaler = if gpu == "NVIDIA" { "dlss" } else { "fsr" };
        let picture = [
            ("texture_detail", if profile == "S" { "1 level down" } else { "full" }),
            ("upscaler", upscaler), ("upscaler_mode", "balanced"), ("frame_generation", "off"),
            ("frame_generator", "fsr"), ("reflex", if gpu == "NVIDIA" { "on" } else { "off" }),
            ("antilag2", if gpu == "AMD" { "on" } else { "off" }), ("frame_rate", "30"),
        ];
        let options = [
            ("heap_first_lane", "default"), ("wave_lanes", "default"), ("fsr_fg_version", "default"),
            ("gpu_debug", "on"), ("pipeline_wait", "full"), ("cpu_cores", "fast"),
            ("compile_threads", "max"), ("pipeline_hold", "all"), ("fg_proxy", "on"),
            ("xess_fg", "off"), ("game_taa", "keep"), ("fg_hudless", "on"), ("frame_rate", "30"),
            ("darner_mouse", "default"), ("antilag2", "menu"),
        ];
        // All packaged options already match the recommendations. Force each one to change.
        let mut text = OPTIONS.to_owned();
        for (key, value) in options {
            text = text.replace(&format!("{key} = {value}"), &format!("{key} = old"));
        }
        fs::write(root.join("options.ini"), text).unwrap();
        if vram.is_none() {
            let before = read(root, "options.ini");
            assert!(apply_recommended(root, gpu, None, None).unwrap().is_none());
            assert_eq!(read(root, "options.ini"), before);
            assert_eq!(read(root, PICTURE), "");
            assert!(!root.join("launcher-state.json").exists());
        }
        let (selected, _) = apply_recommended(root, gpu, vram, choice).unwrap().unwrap();
        assert_eq!(selected, profile);
        assert_profile(root, profile);
        assert_eq!(read(root, "launcher.ini").trim(), profile.to_ascii_lowercase());
        assert_keys(root, PICTURE, &picture);
        assert_keys(root, "options.ini", &options);
        let fresh = reopened(root, gpu);
        assert_eq!(fresh["upscaler"], upscaler);
        assert_eq!(fresh["frame_rate"], "30");
    }
}

#[test]
fn xess_detection_requires_both_libraries() {
    let package = Package::new();
    let root = &package.0;
    let dir = root.join("bin/xess");
    assert!(!settings::xess_enabled(root).unwrap());
    assert!(!xess::installed(root));
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("libxell.dll"), "").unwrap();
    assert!(!xess::installed(root));
    fs::write(dir.join("libxess_fg.dll"), "").unwrap();
    assert!(xess::installed(root));
    fs::remove_file(dir.join("libxell.dll")).unwrap();
    assert!(!xess::installed(root));
}

#[test]
fn reopened_crash_card_keeps_run_details_without_reverting_the_selected_profile() {
    let package = Package::new();
    let root = &package.0;
    let mut record: process::Record = serde_json::from_value(serde_json::json!({
        "pid": 0, "created": [0, 0], "started_at": SystemTime::now(),
        "profile": "S", "stopped": false, "previous_log": null
    })).unwrap();
    process::save(root, &record).unwrap();
    fs::write(process::start_log(root), "Missing game files\n").unwrap();
    fs::write(process::exit_file(root), "1").unwrap();
    assert_eq!(poll_at(root, &Launcher::default()).unwrap().phase, "crashed");
    save_profile(root, "X").unwrap();
    let fresh = poll_at(root, &Launcher::default()).unwrap();
    assert_eq!(fresh.phase, "crashed");
    assert_eq!(fresh.startup_error.as_deref(), Some("Missing game files"));
    assert_eq!(fresh.crash_profile.as_deref(), Some("S"));
    assert_eq!(fresh.profile, "X");
    fs::write(process::exit_file(root), "0").unwrap();
    assert_eq!(poll_at(root, &Launcher::default()).unwrap().phase, "ready");
    record.stopped = true;
    process::save(root, &record).unwrap();
    fs::write(process::exit_file(root), "1").unwrap();
    assert_eq!(poll_at(root, &Launcher::default()).unwrap().phase, "ready");
}
