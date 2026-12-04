//! Automatic settings for bare starts such as `victory.exe run <game> --execute`.
//!
//! `play.ps1` supplies its own settings and marks its launches with `KLBF_LAUNCHER`.
//! Keep `SET` in sync with the standing entries in `play.ps1`'s `$set`.
//! The 3 Dec profiles update the existing automatic launcher defaults and use the existing
//! `KLBF_DEFAULTS=0` opt-out. Values supplied by the caller always take precedence.

use std::ffi::OsString;

use crate::Console;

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

/// Sets the launcher's settings for a bare start, before logging or runtime initialization.
pub fn apply(console: Option<Console>) {
    configure(console, victory_core::env::var_os, |key, value| {
        // SAFETY: main calls this before logging, runtime initialization, and any other thread.
        unsafe { std::env::set_var(key, value) };
    });
}

#[cfg(windows)]
pub fn menu_profiles() -> [victory_core::settings::Values; 2] {
    [Console::SeriesS, Console::SeriesX].map(|console| {
        let mut values = victory_core::settings::Values::new();
        configure(
            Some(console),
            |_| None,
            |key, value| {
                values.insert(key.to_owned(), value.to_owned());
            },
        );
        values
    })
}

fn configure(
    console: Option<Console>,
    get: impl Fn(&str) -> Option<OsString>,
    mut write: impl FnMut(&str, &str),
) {
    if get("KLBF_DEFAULTS").is_some_and(|v| v == "0") || get("KLBF_LAUNCHER").is_some() {
        return;
    }
    let mut set = |key: &str, value: &str| {
        if get(key).is_none() {
            write(key, value);
        }
    };
    for &(k, v) in SET {
        set(k, v);
    }
    // No violet vegetation with ray tracing off (play.ps1: unless -RayTracing or -NoProbeRays).
    if get("VICTORY_BVH_BUILDER").is_none_or(|v| v != "1") {
        set("VICTORY_PROBE_RAYS", "1");
    }
    if let Some(console) = console {
        // Measured 3 Dec: Series X finished ten PortWatch proof runs without a crash.
        // Series S was measured at 1080p output with the runner's render scale at 1.0.
        let (output, scale) = match console {
            Console::SeriesX => {
                set("KLBF_EYES_FIX", "1");
                set("VICTORY_CARD_ROOM_FOR_TARGETS_MB", "1536");
                ("3840x2160", "0.5")
            }
            Console::SeriesS => {
                // Measured 4 Dec (Series S + FSR Quality): walking the house 14.2 vs 10.1 fps, the boat 16.0 vs 13.5,
                // the world drawn, no rise in crashes. Thin lists need the upscaler's dispatch recorded with them.
                set("VICTORY_THIN", "1");
                set("VICTORY_THIN_EXTERNAL", "1");
                ("1920x1080", "1.0")
            }
        };
        if get("KLBF_X_OUTPUT").is_none() {
            set("VICTORY_OUTPUT", output);
        }
        if get("KLBF_X_RENDER_SCALE").is_none() {
            set("VICTORY_RENDER_SCALE", scale);
        }
    }
    // The caller must explicitly configure PC FSR, even if a DLL sits beside the runner.
    set("KLBF_DEFAULTS_APPLIED", "1");
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::ffi::OsString;

    use super::{Console, configure};

    fn configured(
        console: Option<Console>,
        inherited: &[(&str, &str)],
    ) -> BTreeMap<String, String> {
        let mut defaults = BTreeMap::new();
        configure(
            console,
            |key| {
                inherited
                    .iter()
                    .find(|(name, _)| *name == key)
                    .map(|(_, value)| OsString::from(value))
            },
            |key, value| {
                defaults.insert(key.to_owned(), value.to_owned());
            },
        );
        defaults
    }

    #[test]
    fn bare_launch_uses_measured_profile() {
        let x = configured(Some(Console::SeriesX), &[]);
        assert_eq!(x["VICTORY_OUTPUT"], "3840x2160");
        assert_eq!(x["VICTORY_RENDER_SCALE"], "0.5");
        assert_eq!(x["KLBF_EYES_FIX"], "1");
        assert_eq!(x["VICTORY_CARD_ROOM_FOR_TARGETS_MB"], "1536");
        let s = configured(Some(Console::SeriesS), &[]);
        assert_eq!(s["VICTORY_OUTPUT"], "1920x1080");
        assert_eq!(s["VICTORY_RENDER_SCALE"], "1.0");
        assert!(!s.contains_key("VICTORY_CARD_ROOM_FOR_TARGETS_MB"));
        assert_eq!(s["VICTORY_THIN"], "1");
        assert_eq!(s["VICTORY_THIN_EXTERNAL"], "1");
        assert!(!x.contains_key("VICTORY_THIN"));
        for profile in [x, s] {
            for key in ["VICTORY_FSR_DLL", "KLBF_X_FSR", "KLBF_X_FSR_QUALITY"] {
                assert!(!profile.contains_key(key));
            }
        }
    }

    #[test]
    fn measured_profiles_respect_launcher_and_environment() {
        let console = Some(Console::SeriesX);
        assert!(configured(console, &[("KLBF_DEFAULTS", "0")]).is_empty());
        assert!(configured(console, &[("KLBF_LAUNCHER", "play.ps1")]).is_empty());
        for (output, scale) in [
            ("KLBF_X_OUTPUT", "KLBF_X_RENDER_SCALE"),
            ("VICTORY_OUTPUT", "VICTORY_RENDER_SCALE"),
        ] {
            let overrides = [
                (output, "2560x1440"),
                (scale, "0.75"),
                ("KLBF_EYES_FIX", "0"),
                ("VICTORY_CARD_ROOM_FOR_TARGETS_MB", "0"),
                ("KLBF_X_FSR", "1"),
                ("VICTORY_FSR_DLL", "custom-fsr.dll"),
                ("KLBF_X_FSR_QUALITY", "balanced"),
            ];
            let defaults = configured(console, &overrides);
            for (key, _) in overrides {
                assert!(!defaults.contains_key(key));
            }
            assert!(!defaults.contains_key("VICTORY_OUTPUT"));
            assert!(!defaults.contains_key("VICTORY_RENDER_SCALE"));
        }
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
        assert!(
            script
                .lines()
                .any(|l| l.split_whitespace().collect::<Vec<_>>()
                    == ["KLBF_LAUNCHER", "=", "'play.ps1'"])
        );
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
                assert!(
                    super::SET.contains(&(k, v)),
                    "play.ps1 sets {k}={v}, the built-in list does not"
                );
            }
        }
    }
}
