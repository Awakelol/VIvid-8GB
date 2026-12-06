//! Launch settings for the in-window menu. Set VICTORY_SETTINGS=1 to opt in.

pub mod options;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{ErrorKind, Write};
use std::path::PathBuf;
use std::sync::OnceLock;

use anyhow::{Context, Result};

pub type Values = BTreeMap<String, String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Maintenance {
    None,
    WarmPipelines,
    ClearShaders,
}

pub const CONSOLE: &str = "VICTORY_CONSOLE";
pub const OUTPUT: &str = "VICTORY_OUTPUT";
pub const SCALE: &str = "VICTORY_RENDER_SCALE";
pub const FSR: &str = "KLBF_X_FSR";
pub const FSR_QUALITY: &str = "KLBF_X_FSR_QUALITY";
pub const FRAMEGEN: &str = "KLBF_FRAMEGEN";
pub const FRAME_INTERVAL: &str = "VICTORY_FRAME_INTERVAL_MS";
pub const FPS_CAP: &str = "KLBF_FPS_CAP";
pub const LOD: &str = "VICTORY_LOD_SCALE";
pub const PANEL: &str = "VICTORY_PANEL";
pub const PANEL_MODE: &str = "VICTORY_PANEL_MODE";
pub const PANEL_SCALE: &str = "VICTORY_PANEL_SCALE";
pub const JOIN: &str = "VICTORY_JOIN_PARTS";
pub const GUARDS: &str = "VICTORY_GUARDS_FAST";
pub const FILL: &str = "VICTORY_FILL_TITLE";
pub const EYES: &str = "KLBF_EYES_FIX";
pub const S_OUTPUT_FIX: &str = "VICTORY_S_OUTPUT_FIX";
pub const CUSTOM: &str = "VICTORY_SETTINGS_CUSTOM";
pub const PRESET: &str = "VICTORY_SETTINGS_PRESET";
pub const BALANCED: usize = 2;
pub const PRESET_NAMES: [&str; 6] = [
    "ultra-performance",
    "performance",
    "balanced",
    "quality",
    "high",
    "ultra",
];

const SWITCH: &str = "VICTORY_SETTINGS";
pub const KEYS: &[&str] = &[
    CONSOLE,
    OUTPUT,
    SCALE,
    FSR,
    FSR_QUALITY,
    FRAMEGEN,
    FRAME_INTERVAL,
    FPS_CAP,
    LOD,
    PANEL,
    PANEL_MODE,
    PANEL_SCALE,
    JOIN,
    GUARDS,
    FILL,
    EYES,
    S_OUTPUT_FIX,
    CUSTOM,
    PRESET,
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PanelMode {
    Off,
    Compact,
    #[default]
    Standard,
    Detailed,
}

impl PanelMode {
    pub const ALL: [Self; 4] = [Self::Off, Self::Compact, Self::Standard, Self::Detailed];

    pub fn key(self) -> &'static str {
        ["off", "compact", "standard", "detailed"][self as usize]
    }

    pub fn label(self) -> &'static str {
        ["OFF", "COMPACT", "STANDARD", "DETAILED"][self as usize]
    }

    pub fn step(self, step: isize) -> Self {
        Self::ALL[(self as isize + step).rem_euclid(Self::ALL.len() as isize) as usize]
    }

    pub fn f3(self, modes_enabled: bool) -> Self {
        if modes_enabled {
            self.step(1)
        } else if self == Self::Off {
            Self::Standard
        } else {
            Self::Off
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        // "mini" and "expanded" are the 0.3.0 names, still read from saved settings.
        let key = match key {
            "mini" => "compact",
            "expanded" => "detailed",
            key => key,
        };
        Self::ALL.into_iter().find(|mode| mode.key() == key)
    }

    pub fn resolve(legacy: Option<&str>, mode: Option<&str>) -> Self {
        if legacy == Some("0") {
            Self::Off
        } else {
            mode.and_then(Self::from_key).unwrap_or_default()
        }
    }
}
pub const OVERRIDE_CLI: &str = "VICTORY_SETTINGS_OVERRIDE_CLI";

#[derive(Clone, Default)]
pub struct MenuLaunch {
    pub saved: Option<Values>,
    /// Baseline launcher defaults for Series S and Series X.
    pub profiles: [Values; 2],
}

#[cfg(test)]
mod panel_mode_tests {
    use super::*;

    #[test]
    fn panel_mode_cycles_only_when_enabled() {
        use PanelMode::*;
        let mut mode = Off;
        for expected in [Compact, Standard, Detailed, Off] {
            mode = mode.f3(true);
            assert_eq!(mode, expected);
        }
        assert_eq!(Off.step(-1), Detailed);
        assert_eq!(PanelMode::from_key("mini"), Some(Compact));
        assert_eq!(PanelMode::from_key("expanded"), Some(Detailed));
        assert_eq!(Standard.f3(false), Off);
        assert_eq!(Off.f3(false), Standard);
    }

    #[test]
    fn saved_panel_mode_round_trips_and_legacy_off_wins() {
        assert_eq!(PanelMode::resolve(None, None), PanelMode::Standard);
        assert_eq!(PanelMode::resolve(None, Some("invalid")), PanelMode::Standard);
        for mode in PanelMode::ALL {
            let values = Values::from([(PANEL_MODE.into(), mode.key().into())]);
            let saved = parse(&serialize(&values));
            assert_eq!(saved, values);
            let key = saved.get(PANEL_MODE).map(String::as_str);
            assert_eq!(PanelMode::resolve(None, key), mode);
            assert_eq!(PanelMode::resolve(Some("0"), key), PanelMode::Off);
        }
    }
}

static MENU_LAUNCH: OnceLock<MenuLaunch> = OnceLock::new();

fn opted_in(get: impl Fn(&str) -> Option<OsString>) -> bool {
    get(SWITCH).is_some_and(|value| value == "1")
}

pub fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| opted_in(crate::env::var_os))
}

fn alternate(key: &str) -> Option<&'static str> {
    match key {
        OUTPUT => Some("KLBF_X_OUTPUT"),
        SCALE => Some("KLBF_X_RENDER_SCALE"),
        "VICTORY_SKIP_WC_BACK" => Some("KLBF_SKIP_WC_BACK"),
        _ => None,
    }
}

pub fn current(key: &str) -> Option<String> {
    if let Some(primary) = alternate(key) {
        crate::env::var_with_fallback(primary, key).ok()
    } else {
        crate::env::var(key).ok()
    }
}

fn parse(text: &str) -> Values {
    text.lines()
        .filter_map(|line| line.trim().split_once('='))
        .filter(|(key, value)| allowed(key) && !value.is_empty() && !value.contains('\0'))
        .map(|(key, value)| (key.into(), value.into()))
        .collect()
}

fn allowed(key: &str) -> bool {
    KEYS.contains(&key) || options::ALL.iter().any(|row| row.key == key)
}

pub fn serialize(values: &Values) -> String {
    let mut text = String::new();
    for (key, value) in values {
        if allowed(key) && !value.is_empty() && !value.contains(['\r', '\n', '\0']) {
            use std::fmt::Write as _;
            let _ = writeln!(text, "{key}={value}");
        }
    }
    text
}

pub fn path() -> Result<&'static PathBuf> {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    if let Some(path) = PATH.get() {
        return Ok(path);
    }
    Ok(PATH.get_or_init({
        let path = crate::Config::settings_path().context("finding the settings folder")?;
        move || path
    }))
}

/// Use the same picture values for the initial profile and the menu's Balanced preset.
pub fn balanced() -> Values {
    preset(BALANCED)
}

pub fn preset(index: usize) -> Values {
    let (console, output, scale, quality, eyes) = match index {
        0 => ("series-s", "1920x1080", "1.0", "performance", "0"),
        1 => ("series-s", "1920x1080", "1.0", "balanced", "0"),
        BALANCED => ("series-s", "1920x1080", "1.0", "quality", "0"),
        3 => ("series-s", "1920x1080", "0.8", "", "0"),
        4 => ("series-x", "3840x2160", "0.5", "", "1"),
        5 => ("series-x", "3840x2160", "0.667", "", "1"),
        _ => unreachable!(),
    };
    [
        (CONSOLE, console),
        (OUTPUT, output),
        (SCALE, scale),
        (FSR, if quality.is_empty() { "0" } else { "1" }),
        (FSR_QUALITY, quality),
        (EYES, eyes),
    ]
    .into_iter()
    .map(|(key, value)| (key.into(), value.into()))
    .collect()
}

pub fn preset_index(name: &str) -> Option<usize> {
    PRESET_NAMES.iter().position(|&preset| preset == name)
}

/// Legacy files already contain their choices. New files layer overrides over a named preset.
pub fn expand_saved(saved: &Values) -> Values {
    let mut values = saved
        .get(PRESET)
        .and_then(|name| preset_index(name))
        .map(preset)
        .unwrap_or_default();
    values.extend(
        saved
            .iter()
            .map(|(key, value)| (key.clone(), value.clone())),
    );
    values.remove(PRESET);
    values
}

fn pending(
    saved: Option<Values>,
    explicit_console: bool,
    get: impl Fn(&str) -> Option<OsString>,
) -> Values {
    if !opted_in(&get) {
        return Values::new();
    }
    let saved_overrides_cli = saved.is_some() && get(OVERRIDE_CLI).is_some_and(|v| v == "1");
    let mut values = saved.as_ref().map(expand_saved).unwrap_or_else(|| {
        if explicit_console || get(CONSOLE).is_some() {
            Values::new()
        } else {
            balanced()
        }
    });
    let external_pacing = get(FRAME_INTERVAL).is_some() || get(FPS_CAP).is_some();
    values.retain(|key, value| {
        !value.is_empty()
            && !(get(key).is_some()
                || alternate(key).is_some_and(|primary| get(primary).is_some())
                || external_pacing && matches!(key.as_str(), FRAME_INTERVAL | FPS_CAP)
                || explicit_console && key == CONSOLE && !saved_overrides_cli)
    });
    values
}

/// Read the settings before the caller applies profile defaults.
pub fn launch_values(explicit_console: bool, profiles: [Values; 2]) -> Result<Values> {
    if !enabled() {
        return Ok(Values::new());
    }
    let path = path()?;
    let saved = match std::fs::read_to_string(path) {
        Ok(text) => Some(parse(&text)),
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => return Err(error).context("reading settings.txt"),
    };
    let values = pending(saved.clone(), explicit_console, crate::env::var_os);
    let _ = MENU_LAUNCH.set(MenuLaunch { saved, profiles });
    Ok(values)
}

pub fn menu_launch() -> Option<&'static MenuLaunch> {
    MENU_LAUNCH.get()
}

pub fn file_loaded() -> bool {
    menu_launch().is_some_and(|launch| launch.saved.is_some())
}

pub fn save(values: &Values) -> Result<()> {
    anyhow::ensure!(enabled(), "settings menu is disabled");
    save_to(path()?, values)
}

fn save_to(path: &std::path::Path, values: &Values) -> Result<()> {
    crate::ensure_outside_repo(path).context("settings must be outside the source tree")?;
    let parent = path
        .parent()
        .context("settings.txt has no parent directory")?;
    std::fs::create_dir_all(parent).context("creating the settings directory")?;
    let mut file =
        tempfile::NamedTempFile::new_in(parent).context("creating temporary settings file")?;
    file.write_all(serialize(values).as_bytes())
        .context("writing settings")?;
    file.as_file().sync_all().context("flushing settings")?;
    file.persist(path)
        .map_err(|error| error.error)
        .context("replacing settings.txt")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_off_and_explicit_zero_ignore_saved_values() {
        for value in [None, Some("0")] {
            assert!(
                pending(Some(balanced()), false, |key| {
                    (key == SWITCH).then_some(value).flatten().map(Into::into)
                })
                .is_empty()
            );
        }
    }

    #[test]
    fn explicit_values_win_over_file_and_file_wins_over_balanced() {
        let saved =
            parse("VICTORY_CONSOLE=series-s\nVICTORY_OUTPUT=3840x2160\nVICTORY_RENDER_SCALE=0.8\n");
        let inherited = |key: &str| match key {
            SWITCH => Some("1".into()),
            "KLBF_X_OUTPUT" => Some("".into()),
            _ => None,
        };
        let values = pending(Some(saved), true, inherited);
        assert_eq!(values, [(SCALE.into(), "0.8".into())].into());
        assert_eq!(
            pending(None, false, |key| (key == SWITCH).then(|| "1".into())),
            balanced()
        );
    }

    #[test]
    fn settings_file_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.txt");
        let values = parse("VICTORY_PANEL=0\r\nVICTORY_FSR_DLL=ignored\r\nVICTORY_JOIN_PARTS=8\n");
        assert_eq!(values.len(), 2);
        std::fs::write(&path, serialize(&values)).unwrap();
        assert_eq!(parse(&std::fs::read_to_string(path).unwrap()), values);
    }

    #[test]
    fn explicit_pacing_preserves_the_launchers_frame_rate() {
        let values = parse("VICTORY_FRAME_INTERVAL_MS=0\nKLBF_FPS_CAP=45\nVICTORY_PANEL=0\n");
        for key in [FRAME_INTERVAL, FPS_CAP] {
            let pending = pending(Some(values.clone()), false, |name| {
                (name == SWITCH || name == key).then(|| "1".into())
            });
            assert_eq!(pending, [(PANEL.into(), "0".into())].into());
        }
    }

    #[test]
    fn fresh_balanced_and_file_console_override_respect_explicit_choices() {
        let get = |key: &str| match key {
            SWITCH | OVERRIDE_CLI | "KLBF_LAUNCHER" => Some("1".into()),
            _ => None,
        };
        assert_eq!(pending(None, false, get), balanced());
        assert!(pending(None, true, get).is_empty());
        let saved = parse("VICTORY_CONSOLE=series-s\nVICTORY_OUTPUT=1920x1080");
        assert_eq!(pending(Some(saved.clone()), true, get)[CONSOLE], "series-s");
        for override_cli in [None, Some("0")] {
            let values = pending(Some(saved.clone()), true, |key| match key {
                OVERRIDE_CLI => override_cli.map(Into::into),
                _ => get(key),
            });
            assert!(!values.contains_key(CONSOLE));
            assert_eq!(values[OUTPUT], "1920x1080");
        }
        assert!(
            !pending(Some(saved), true, |key| {
                if key == CONSOLE {
                    Some("series-x".into())
                } else {
                    get(key)
                }
            })
            .contains_key(CONSOLE)
        );
    }

    #[test]
    fn catalog_settings_round_trip_without_allowing_other_environment_variables() {
        let mut keys = std::collections::BTreeSet::new();
        for row in options::ALL {
            assert!(keys.insert(row.key), "duplicate option {}", row.key);
            let value = row
                .choices
                .iter()
                .find(|(value, _)| !value.is_empty())
                .unwrap()
                .0;
            let values = [(row.key.into(), value.into())].into();
            assert_eq!(parse(&serialize(&values)), values);
        }
        assert!(!allowed(OVERRIDE_CLI));
    }

    #[test]
    fn sparse_preset_expands_before_explicit_environment_wins() {
        let saved =
            parse("VICTORY_CONSOLE=series-x\nVICTORY_SETTINGS_PRESET=ultra\nVICTORY_CARD_STEPS=1");
        let values = pending(Some(saved), false, |key| match key {
            SWITCH => Some("1".into()),
            SCALE => Some("0.8".into()),
            _ => None,
        });
        assert_eq!(values[CONSOLE], "series-x");
        assert_eq!(values[OUTPUT], "3840x2160");
        assert_eq!(values[EYES], "1");
        assert_eq!(values[options::CARD_STEPS.key], "1");
        assert!(!values.contains_key(PRESET));
        assert!(!values.contains_key(SCALE));
    }
}
