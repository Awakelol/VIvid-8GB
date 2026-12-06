//! Settings menu state and the host window's input handling.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, OnceLock};

use victory_core::settings::{self, options as opt, *};
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, MAPVK_VSC_TO_VK_EX, MapVirtualKeyW, ReleaseCapture, SetCapture, VK_DOWN, VK_ESCAPE,
    VK_F1, VK_LBUTTON, VK_LEFT, VK_MBUTTON, VK_RBUTTON, VK_RETURN, VK_RIGHT, VK_UP, VK_XBUTTON1,
    VK_XBUTTON2,
};
use windows_sys::Win32::UI::WindowsAndMessaging as wm;

const CONSOLES: [&str; 2] = ["series-s", "series-x"];
const OUTPUTS: [&str; 3] = ["1920x1080", "2560x1440", "3840x2160"];
const SCALES: [&str; 11] = [
    "0.5", "0.55", "0.6", "0.65", "0.7", "0.75", "0.8", "0.85", "0.9", "0.95", "1.0",
];
const UPSCALERS: [&str; 5] = [
    "OFF",
    "FSR ULTRA PERF",
    "FSR PERF",
    "FSR BALANCED",
    "FSR QUALITY",
];
const QUALITIES: [&str; 4] = ["ultraperformance", "performance", "balanced", "quality"];
const FRAME_RATES: [&str; 5] = ["UNLOCKED", "GAME'S OWN", "CAP 30", "CAP 45", "CAP 60"];
const CAPS: [&str; 3] = ["30", "45", "60"];
const PRESETS: [&str; 6] = [
    "ULTRA PERFORMANCE",
    "PERFORMANCE",
    "BALANCED",
    "QUALITY",
    "HIGH",
    "ULTRA",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Row {
    Page,
    Preset,
    Console,
    Output,
    Scale,
    Upscaler,
    FrameRate,
    Framegen,
    Lod,
    Panel,
    PanelSize,
    Join,
    Guards,
    Fill,
    Setting(&'static opt::OptionRow),
    Generator,
    PauseGeneration,
    ControlMap,
    SettingsLocation,
    Reset,
    WarmShaders,
    ClearShaders,
    Close,
    Save,
    SaveAndClose,
    SaveAndRestart,
}

use Row::*;

const PAGES: &[(&str, &[Row])] = &[
    (
        "PICTURE",
        &[
            Preset,
            Page,
            Console,
            Output,
            Scale,
            Upscaler,
            FrameRate,
            Setting(&opt::RAYS),
            Close,
            Save,
            SaveAndRestart,
            SaveAndClose,
        ],
    ),
    (
        "LIGHTING",
        &[
            Preset,
            Page,
            Setting(&opt::AMBIENT),
            Setting(&opt::AMBIENT_FALLBACK),
            Setting(&opt::AMBIENT_SHADE),
            Setting(&opt::AMBIENT_DARKS),
            Setting(&opt::PROBES),
            Setting(&opt::AMBIENT_SATURATION),
            Setting(&opt::AMBIENT_AIR),
            Setting(&opt::EYE_FIX),
            Close,
            Save,
            SaveAndRestart,
            SaveAndClose,
        ],
    ),
    (
        "MEMORY",
        &[
            Preset,
            Page,
            Setting(&opt::SKIP_BACK),
            Setting(&opt::EXACT_BACK),
            Setting(&opt::INPLACE),
            Setting(&opt::VRAM_RECLAIM),
            Setting(&opt::SOFT_VIEWS),
            Setting(&opt::TEXTURE_NO_WAIT),
            Setting(&opt::TEX_CAP),
            Setting(&opt::TARGET_ROOM),
            Close,
            Save,
            SaveAndRestart,
            SaveAndClose,
        ],
    ),
    (
        "FRAME GENERATION",
        &[
            Preset,
            Page,
            Framegen,
            Generator,
            PauseGeneration,
            Close,
            Save,
            SaveAndRestart,
            SaveAndClose,
        ],
    ),
    (
        "DISPLAY AND INFO",
        &[
            Preset,
            Page,
            Setting(&opt::LIMIT_HINT),
            Setting(&opt::CAPTION_FPS),
            Setting(&opt::PANEL_CORNER),
            Setting(&opt::BORDERLESS),
            Close,
            Save,
            SaveAndRestart,
            SaveAndClose,
        ],
    ),
    (
        "STATS PANEL",
        &[
            Preset,
            Page,
            Panel,
            PanelSize,
            Setting(&opt::PANEL_ALPHA),
            Setting(&opt::PANEL_FPS),
            Setting(&opt::PANEL_LOAD),
            Setting(&opt::PANEL_MEMORY),
            Setting(&opt::PANEL_PROFILE),
            Setting(&opt::PANEL_GRAPH),
            Close,
            Save,
            SaveAndRestart,
            SaveAndClose,
        ],
    ),
    (
        "CONTROLS",
        &[
            Preset,
            Page,
            ControlMap,
            Setting(&opt::ONE_PAD),
            Setting(&opt::RUMBLE),
            Close,
            Save,
            SaveAndRestart,
            SaveAndClose,
        ],
    ),
    (
        "TOOLS",
        &[
            Preset,
            Page,
            SettingsLocation,
            Reset,
            WarmShaders,
            ClearShaders,
            Close,
            Save,
            SaveAndRestart,
            SaveAndClose,
        ],
    ),
    (
        "ADVANCED (FOR TESTS)",
        &[
            Preset,
            Page,
            Setting(&opt::THIN),
            Setting(&opt::INPLACE),
            Join,
            Guards,
            Fill,
            Setting(&opt::EARLY_DEPTH),
            Setting(&opt::PIPE_WAIT),
            Setting(&opt::SCREEN_WAIT),
            Setting(&opt::WAIT_CAP),
            Setting(&opt::PRIORITY),
            Lod,
            Setting(&opt::SMALL_CULL),
            Setting(&opt::JOIN_COPIES),
            Setting(&opt::REFRESH_ONCE),
            Setting(&opt::ASYNC_SUBMIT),
            Setting(&opt::KEEP_SNAPSHOTS),
            Setting(&opt::PORT_CONSTANTS),
            Setting(&opt::MESH_ONE_DIM),
            Setting(&opt::POOL_DISCARD),
            Setting(&opt::POOL_TRIM),
            Setting(&opt::POOL_CAP),
            Setting(&opt::COPY_DEST_KEEP),
            Setting(&opt::TABLE_MEMO),
            Setting(&opt::ALIAS_EXACT),
            Setting(&opt::MAP_LOCK),
            Setting(&opt::WIDE_BACK),
            Setting(&opt::WIDE_MERGE),
            Setting(&opt::QUEUE2),
            Setting(&opt::INDIRECT_WINDOW),
            Setting(&opt::WIDE_TEXTURES),
            Setting(&opt::RELAY_COPY),
            Setting(&opt::LEVELS_ON_DEMAND),
            Setting(&opt::PARTIAL_DELTA),
            Setting(&opt::BAKE_DELTA),
            Setting(&opt::PLANE_NOW),
            Setting(&opt::POOL_CLASSES),
            Setting(&opt::UPLOAD_AHEAD),
            Setting(&opt::CARD_REHASH),
            Setting(&opt::SHOW_AFTER),
            Setting(&opt::CARD_STEPS),
            Setting(&opt::INDIRECT_BATCH),
            Setting(&opt::LATE_WAIT_LISTS),
            Setting(&opt::BAKE_TEXTURE_WAIT),
            Setting(&opt::FRAME_LOG),
            Setting(&opt::CARD_METER),
            Setting(&opt::PIPELINE_BOOK),
            Setting(&opt::RELAY),
            Setting(&opt::CARD_AWAKE),
            Close,
            Save,
            SaveAndRestart,
            SaveAndClose,
        ],
    ),
];

impl Row {
    pub(crate) fn starts_group(self) -> bool {
        [
            opt::PIPE_WAIT.key,
            opt::JOIN_COPIES.key,
            opt::POOL_DISCARD.key,
        ]
        .contains(&self.key().unwrap_or(""))
    }

    pub(crate) fn action(self) -> bool {
        matches!(
            self,
            Close
                | Save
                | SaveAndClose
                | SaveAndRestart
                | PauseGeneration
                | ControlMap
                | SettingsLocation
                | Reset
                | WarmShaders
                | ClearShaders
        )
    }

    fn needs_restart(self) -> bool {
        matches!(self, SaveAndRestart | WarmShaders | ClearShaders)
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Page => "PAGE",
            Preset => "PRESET",
            Console => "CONSOLE",
            Output => "OUTPUT",
            Scale => "RENDER SCALE",
            Upscaler => "UPSCALER",
            FrameRate => "FRAME RATE",
            Framegen => "FRAME GENERATION",
            Lod => "DRAW DISTANCE",
            Panel => "PANEL MODE",
            PanelSize => "PANEL SIZE",
            Join => "JOIN PARTS",
            Guards => "FAST GUARDS",
            Fill => "FILL TITLE",
            Setting(option) => option.label,
            Generator => "Active generator",
            PauseGeneration => "Pause generation",
            ControlMap => "Keyboard and mouse map",
            SettingsLocation => "Open settings folder",
            Reset => "Reset to defaults",
            WarmShaders => "Preload shaders and restart",
            ClearShaders => "Clear shaders and restart",
            Close => "CLOSE",
            Save => "SAVE FOR NEXT START",
            SaveAndClose => "SAVE AND CLOSE GAME",
            SaveAndRestart => "SAVE AND RESTART",
        }
    }

    pub(crate) fn timing(self) -> &'static str {
        match self {
            Panel | PanelSize | Generator | PauseGeneration => "LIVE",
            Setting(option) if option.live => "LIVE",
            Page | ControlMap | SettingsLocation | Reset | Close | Save | SaveAndClose
            | SaveAndRestart => "",
            _ => "APPLIES AT NEXT START",
        }
    }

    fn key(self) -> Option<&'static str> {
        Some(match self {
            Console => CONSOLE,
            Output => OUTPUT,
            Scale => SCALE,
            Framegen => FRAMEGEN,
            Lod => LOD,
            Panel => PANEL_MODE,
            PanelSize => PANEL_SCALE,
            Join => JOIN,
            Guards => GUARDS,
            Fill => FILL,
            Setting(option) => option.key,
            _ => return None,
        })
    }

    pub(crate) fn help(self, menu: &Menu) -> &'static str {
        match self {
            Page => "Use Left or Right to switch pages.",
            Preset => "Set the profile, output, render scale and upscaler together.",
            Console => "Choose the console profile and its memory limits.",
            Output => "Choose the resolution presented to the window.",
            Scale if menu.upscaler() != 0 => {
                "FSR uses its own scale. This sets the built-in scaler."
            }
            Scale => "Set the render size as a fraction of the output resolution.",
            Upscaler if !menu.fsr => "Set VICTORY_FSR_DLL to an available PC FSR DLL.",
            Upscaler => "Choose a PC FSR mode or use the built-in scaler.",
            FrameRate => "Use the game's pacing, unlock it, or cap real frames.",
            Framegen if !menu.fsr => "Frame generation needs VICTORY_FSR_DLL.",
            Framegen => "Add generated frames. PC FSR must also be active.",
            Lod => "Lower this to reduce the distance for detailed objects.",
            Panel => "Choose the stats panel mode. F3 cycles modes in the game.",
            PanelSize => "Auto follows output height. Fixed uses whole-number steps.",
            Join => "On joins up to eight submission parts. Off uses one.",
            Guards => "Toggle the fast paths for memory guards.",
            Fill => "Let the host handle supported title fills.",
            Setting(option) => option.help,
            Generator => "The card and driver choose the active FidelityFX generator.",
            PauseGeneration => {
                "Pause or resume the active generator. This action is unavailable during benchmarks."
            }
            ControlMap => {
                "Open the folder for controls.json. Click the game to capture the camera or press F9 to release it."
            }
            SettingsLocation => "Open the cache folder and show the full path of settings.txt.",
            Reset => {
                "Reset the pending choices and live panel controls. Save to keep the defaults for the next launch."
            }
            WarmShaders => "Save, then compile known pipelines before the next run.",
            ClearShaders => {
                "Save and restart with an empty translated-shader cache. Press Enter twice to confirm."
            }
            Close => "Return to the game. Save to keep changes for next start.",
            Save => "Write these choices to settings.txt for the next launch.",
            SaveAndClose => "Write settings.txt, then suspend and close the game.",
            SaveAndRestart => "Save and start again with the original launch options.",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Key {
    Up,
    Down,
    Left,
    Right,
    Enter,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Close,
    Save,
    SaveAndClose,
    Restart(Maintenance),
    OpenSettings,
    OpenControls,
}

pub(crate) struct Menu {
    page: usize,
    cursor: usize,
    values: Values,
    preset: Option<usize>,
    base_preset: Option<usize>,
    initial_preset: Option<usize>,
    initial: Values,
    initial_defaults: Values,
    launch: settings::MenuLaunch,
    edited: BTreeSet<String>,
    fsr: bool,
    restart: bool,
    restarting: bool,
    pointer: Option<PointerRows>,
    clear_confirmed: bool,
    pub(crate) scroll: usize,
    pub(crate) status: String,
    pub(crate) revision: u64,
}

fn same_value(key: &str, a: &str, b: &str) -> bool {
    let (a, b) = (a.trim(), b.trim());
    let numeric = [
        SCALE,
        LOD,
        FRAME_INTERVAL,
        FPS_CAP,
        opt::SMALL_CULL.key,
        opt::AMBIENT.key,
        opt::AMBIENT_AIR.key,
        opt::AMBIENT_SATURATION.key,
    ]
    .contains(&key);
    a.eq_ignore_ascii_case(b)
        || numeric
            && a.parse::<f64>()
                .ok()
                .zip(b.parse::<f64>().ok())
                .is_some_and(|(a, b)| a == b)
}

fn defaults(profiles: &[Values; 2], preset: Option<usize>, console: &str) -> Values {
    let profile = usize::from(console == CONSOLES[1]);
    let mut defaults: Values = opt::ALL
        .iter()
        .filter_map(|option| {
            let default = if !option.default.is_empty() {
                option.default
            } else if option.choices.contains(&("0", "OFF"))
                && option.choices.contains(&("1", "ON"))
            {
                "0"
            } else {
                return None;
            };
            Some((option.key.to_owned(), default.to_owned()))
        })
        .collect();
    for (key, value) in [
        (CONSOLE, CONSOLES[profile]),
        (OUTPUT, OUTPUTS[profile * 2]),
        (SCALE, if profile == 0 { "1.0" } else { "0.5" }),
        (FSR, "0"),
        (EYES, "0"),
        (FRAMEGEN, "0"),
        (LOD, "1.0"),
        (PANEL, "1"),
        (PANEL_MODE, "standard"),
        (PANEL_SCALE, "1"),
        (JOIN, "1"),
        (GUARDS, "0"),
        (FILL, "0"),
        (opt::EARLY_DEPTH.key, "1"),
        (opt::EXACT_BACK.key, "1"),
        (opt::SKIP_BACK.key, "1"),
        (opt::ONE_PAD.key, "1"),
        (opt::RUMBLE.key, "1"),
        (opt::INPLACE.key, "0"),
        (opt::SOFT_VIEWS.key, "0"),
        (opt::TEX_CAP.key, "0"),
        (opt::SMALL_CULL.key, "1"),
    ] {
        defaults.insert(key.into(), value.into());
    }
    defaults.extend(profiles[profile].clone());
    if let Some(preset) = preset {
        defaults.extend(settings::preset(preset));
    }
    defaults
}

fn cycle(index: usize, count: usize, step: isize) -> usize {
    (index as isize + step).rem_euclid(count as isize) as usize
}

impl Menu {
    #[cfg(test)]
    pub(crate) fn from_values(values: Values, fsr: bool) -> Self {
        Self::from_launch(values, fsr, settings::MenuLaunch::default())
    }

    fn from_launch(values: Values, fsr: bool, launch: settings::MenuLaunch) -> Self {
        let mut menu = Self {
            page: 0,
            cursor: 0,
            initial: values.clone(),
            values,
            preset: None,
            base_preset: None,
            initial_preset: None,
            initial_defaults: Values::new(),
            launch,
            edited: BTreeSet::new(),
            fsr,
            restart: false,
            restarting: false,
            pointer: None,
            clear_confirmed: false,
            scroll: 1,
            status: String::new(),
            revision: 0,
        };
        let matched = (0..PRESETS.len()).find(|&index| {
            settings::preset(index)
                .iter()
                .all(|(key, value)| match key.as_str() {
                    EYES => true,
                    FSR_QUALITY => menu.upscaler() == 0 || QUALITIES[menu.upscaler() - 1] == value,
                    _ => same_value(key, menu.get(key), value),
                })
        });
        let saved = menu.launch.saved.as_ref();
        menu.base_preset = match saved.and_then(|saved| saved.get(PRESET)) {
            Some(name) => settings::preset_index(name),
            None => matched,
        };
        menu.initial_preset = menu.base_preset;
        menu.initial_defaults =
            defaults(&menu.launch.profiles, menu.base_preset, menu.get(CONSOLE));
        let saved_custom = saved
            .filter(|saved| saved.contains_key(PRESET))
            .is_some_and(|saved| {
                let baseline = defaults(&menu.launch.profiles, menu.base_preset, menu.get(CONSOLE));
                saved.iter().any(|(key, value)| {
                    !matches!(key.as_str(), PRESET | CUSTOM | S_OUTPUT_FIX)
                        && !same_value(key, value, baseline.get(key).map_or("", String::as_str))
                })
            });
        if menu.get(CUSTOM) != "1" && !saved_custom {
            menu.preset = matched;
        }
        menu
    }

    fn current() -> Self {
        let mut values: Values = settings::KEYS
            .iter()
            .copied()
            .chain(opt::ALL.iter().map(|option| option.key))
            .filter_map(|key| settings::current(key).map(|value| (key.into(), value)))
            .collect();
        let profile = usize::from(crate::console::current() == crate::console::Console::SeriesX);
        for (key, value) in [
            (CONSOLE, CONSOLES[profile]),
            (OUTPUT, OUTPUTS[profile * 2]),
            (SCALE, if profile == 0 { "1.0" } else { "0.5" }),
        ] {
            values.entry(key.into()).or_insert_with(|| value.into());
        }
        let fsr = victory_core::env::var_os("VICTORY_FSR_DLL")
            .is_some_and(|path| std::path::Path::new(&path).is_file());
        values
            .entry(FSR.into())
            .or_insert_with(|| bit(profile == 0 && fsr).into());
        if !settings::file_loaded()
            && !values.contains_key(FRAME_INTERVAL)
            && !values.contains_key(FPS_CAP)
            && victory_core::env::var_os("KLBF_LAUNCHER").is_none()
            && !crate::klbf_bench::active()
        {
            values.insert(FRAME_INTERVAL.into(), "0".into());
        }
        let launch = settings::menu_launch().cloned().unwrap_or_default();
        let mut menu = Self::from_launch(values, fsr, launch);
        menu.restart = RESTART_AVAILABLE.load(Relaxed);
        menu.set(PANEL_MODE, configured_panel_mode().key());
        menu.set(PANEL_SCALE, bit(proportional()));
        menu.initial = menu.values.clone();
        menu.sync_panel();
        menu
    }

    fn sync_panel(&mut self) {
        self.change_panel_mode(panel_mode());
        self.set(PANEL_SCALE, bit(proportional()));
    }

    fn change_panel_mode(&mut self, mode: PanelMode) {
        if self.get(PANEL_MODE) != mode.key() {
            self.edit(PANEL_MODE, mode.key());
            self.edit(PANEL, "");
        }
    }

    /// The rows of the current page. Rows that restart the game are left out when a restart is
    /// not possible.
    pub(crate) fn rows(&self) -> Vec<Row> {
        PAGES[self.page]
            .1
            .iter()
            .copied()
            .filter(|row| self.restart || !row.needs_restart())
            .collect()
    }

    pub(crate) fn page_index(&self) -> usize {
        self.page
    }

    #[cfg(test)]
    pub(crate) fn set_page(&mut self, page: usize) {
        self.page = page % PAGES.len();
        self.cursor = 0;
    }

    pub(crate) fn page_count() -> usize {
        PAGES.len()
    }

    pub(crate) fn cursor(&self) -> usize {
        self.cursor
    }

    /// Left and Right on a button move to the other button in its line.
    fn button_partner(row: Row) -> Option<Row> {
        match row {
            Close => Some(Save),
            Save => Some(Close),
            SaveAndRestart => Some(SaveAndClose),
            SaveAndClose => Some(SaveAndRestart),
            _ => None,
        }
    }

    pub(crate) fn visible_rows(&mut self, capacity: usize) -> std::ops::Range<usize> {
        let total = self.rows().len();
        let capacity = capacity.max(1).min(total - 1);
        self.scroll = self.scroll.clamp(1, total - capacity);
        if self.cursor != 0 {
            self.scroll = self.scroll.clamp(
                (self.cursor + 1).saturating_sub(capacity).max(1),
                self.cursor,
            );
        }
        self.scroll..self.scroll + capacity
    }

    pub(crate) fn limit_hint(&self) -> bool {
        self.get(opt::LIMIT_HINT.key) != "0"
    }

    pub(crate) fn selected(&self) -> Row {
        self.rows()[self.cursor]
    }

    fn get(&self, key: &str) -> &str {
        self.values.get(key).map_or("", String::as_str)
    }

    fn set(&mut self, key: &str, value: &str) {
        if value.is_empty() {
            self.values.remove(key);
        } else {
            self.values.insert(key.into(), value.into());
        }
    }

    fn edit(&mut self, key: &str, value: &str) {
        self.edited.insert(key.to_owned());
        self.set(key, value);
    }

    pub(crate) fn pending(&self, row: Row) -> bool {
        if row.timing() != "APPLIES AT NEXT START" || row.action() {
            return false;
        }
        let changed = |key| {
            let value = self.get(key);
            !value.is_empty()
                && !same_value(key, value, self.initial.get(key).map_or("", String::as_str))
                && !same_value(
                    key,
                    value,
                    self.initial_defaults.get(key).map_or("", String::as_str),
                )
        };
        match row {
            Preset => {
                self.base_preset != self.initial_preset
                    && self.base_preset != Some(settings::BALANCED)
            }
            Upscaler => changed(FSR) || self.upscaler() != 0 && changed(FSR_QUALITY),
            FrameRate => changed(FRAME_INTERVAL) || changed(FPS_CAP),
            row => row.key().is_some_and(changed),
        }
    }

    fn upscaler(&self) -> usize {
        if self.get(FSR) != "1" {
            return 0;
        }
        let quality = self.get(FSR_QUALITY).trim().to_ascii_lowercase();
        let quality = if quality == "ultra performance" {
            "ultraperformance"
        } else {
            &quality
        };
        QUALITIES
            .iter()
            .position(|&value| value == quality)
            .map_or(4, |i| i + 1)
    }

    fn frame_rate(&self) -> Option<usize> {
        let cap = self.get(FPS_CAP).trim().parse::<f64>().ok();
        match cap {
            Some(30.0) => Some(2),
            Some(45.0) => Some(3),
            Some(60.0) => Some(4),
            Some(fps) if fps > 0.0 && fps <= 1000.0 => None,
            _ => match self.get(FRAME_INTERVAL).trim().parse::<f64>() {
                Ok(0.0) => Some(0),
                Ok(interval) if interval > 0.0 && interval <= 1000.0 => None,
                _ => Some(1),
            },
        }
    }

    fn advanced(&self, row: Row, value: &str) -> usize {
        if value.is_empty() {
            0
        } else {
            let on = match row {
                Join => value.parse::<u32>().is_ok_and(|parts| parts > 1),
                Guards => matches!(value.trim(), "1" | "verify"),
                _ => value == "1",
            };
            if on { 2 } else { 1 }
        }
    }

    pub(crate) fn disabled(&self, row: Row) -> bool {
        (!self.fsr && matches!(row, Upscaler | Framegen))
            || (row == PauseGeneration
                && (crate::framegen::kind() == 0 || crate::klbf_bench::active()))
    }

    pub(crate) fn value(&self, row: Row) -> &str {
        let value = row.key().map_or("", |key| self.get(key));
        match row {
            Page => PAGES[self.page].0,
            Setting(option) => {
                let value = if value.is_empty() {
                    option.default
                } else {
                    value
                };
                option
                    .choices
                    .iter()
                    .find(|&&(key, _)| key == value)
                    .map_or(value, |&(_, label)| label)
            }
            Generator => match crate::framegen::kind() {
                3 => "FSR 3.1",
                4 => "FSR 4",
                _ => "INACTIVE",
            },
            PauseGeneration => {
                if crate::framegen::kind() == 0 {
                    "INACTIVE"
                } else if crate::framegen::paused() {
                    "PAUSED"
                } else {
                    "RUNNING"
                }
            }
            Preset => self.preset.map_or("CUSTOM", |index| PRESETS[index]),
            Console if value == CONSOLES[0] => "SERIES S",
            Console => "SERIES X",
            Upscaler if !self.fsr => "UNAVAILABLE",
            Upscaler => UPSCALERS[self.upscaler()],
            FrameRate => self
                .frame_rate()
                .map_or("CUSTOM", |index| FRAME_RATES[index]),
            Panel => PanelMode::from_key(value).unwrap_or_default().label(),
            Framegen => {
                if value == "1" {
                    "ON"
                } else {
                    "OFF"
                }
            }
            PanelSize => {
                if value == "1" {
                    "AUTO"
                } else {
                    "FIXED"
                }
            }
            Join | Guards | Fill => ["NOT SET", "OFF", "ON"][self.advanced(row, value)],
            Lod if value.is_empty() => "1.0",
            _ => value,
        }
    }

    fn move_value(&mut self, row: Row, step: isize) {
        if self.disabled(row) {
            return;
        }
        match row {
            Page => {
                self.page = cycle(self.page, PAGES.len(), step);
                self.pointer = None;
                self.scroll = 1;
            }
            Preset => {
                let next = self.preset.map_or(2, |i| cycle(i, PRESETS.len(), step));
                for (key, value) in settings::preset(next) {
                    self.edit(&key, &value);
                }
                self.base_preset = Some(next);
                self.preset = Some(next);
            }
            Upscaler => {
                let next = cycle(self.upscaler(), UPSCALERS.len(), step);
                self.edit(FSR, bit(next != 0));
                self.edit(
                    FSR_QUALITY,
                    next.checked_sub(1).map_or("", |i| QUALITIES[i]),
                );
                self.preset = None;
            }
            FrameRate => {
                let initial = if step > 0 { FRAME_RATES.len() - 1 } else { 0 };
                let next = cycle(
                    self.frame_rate().unwrap_or(initial),
                    FRAME_RATES.len(),
                    step,
                );
                self.edit(FRAME_INTERVAL, if next == 1 { "" } else { "0" });
                self.edit(FPS_CAP, next.checked_sub(2).map_or("", |i| CAPS[i]));
                self.preset = None;
            }
            Panel => self.change_panel_mode(
                PanelMode::from_key(self.get(PANEL_MODE))
                    .unwrap_or_default()
                    .step(step),
            ),
            Generator => (),
            row if row.action() => (),
            _ => {
                let key = row.key().unwrap();
                let value = self.get(key);
                let next = match row {
                    Console => next_choice(value, &CONSOLES, step),
                    Output => next_choice(value, &OUTPUTS, step),
                    Scale | Lod => step_scale(value, step),
                    Join | Guards | Fill => {
                        let on = if row == Join { "8" } else { "1" };
                        let off = if row == Join { "1" } else { "0" };
                        ["", off, on][cycle(self.advanced(row, value), 3, step)]
                    }
                    Framegen | PanelSize => bit(value != "1"),
                    Setting(option) => {
                        let current = if value.is_empty() {
                            option.default
                        } else {
                            value
                        };
                        let index = option.choices.iter().position(|&(key, _)| key == current);
                        option.choices[index.map_or(0, |i| cycle(i, option.choices.len(), step))].0
                    }
                    _ => unreachable!(),
                };
                if next == value {
                    return;
                }
                self.edit(key, next);
                self.preset = None;
            }
        }
    }

    fn keypress(&mut self, key: Key) -> Option<Action> {
        if self.restarting {
            return None;
        }
        self.revision += 1;
        self.status.clear();
        if key != Key::Enter || self.selected() != ClearShaders {
            self.clear_confirmed = false;
        }
        match key {
            Key::Up => self.cursor = cycle(self.cursor, self.rows().len(), -1),
            Key::Down => self.cursor = cycle(self.cursor, self.rows().len(), 1),
            Key::Left | Key::Right if Self::button_partner(self.selected()).is_some() => {
                let partner = Self::button_partner(self.selected());
                if let Some(index) = self.rows().iter().position(|&row| Some(row) == partner) {
                    self.cursor = index;
                }
            }
            Key::Left => self.move_value(self.selected(), -1),
            Key::Right => self.move_value(self.selected(), 1),
            Key::Enter => {
                return match self.selected() {
                    Close => Some(Action::Close),
                    Save => Some(Action::Save),
                    SaveAndClose => Some(Action::SaveAndClose),
                    SaveAndRestart => Some(Action::Restart(Maintenance::None)),
                    WarmShaders => Some(Action::Restart(Maintenance::WarmPipelines)),
                    ClearShaders if self.clear_confirmed => {
                        self.clear_confirmed = false;
                        Some(Action::Restart(Maintenance::ClearShaders))
                    }
                    ClearShaders => {
                        self.clear_confirmed = true;
                        self.status = "Press Enter again to clear translated shaders.".into();
                        None
                    }
                    Reset => {
                        self.values = settings::balanced();
                        self.launch.saved = None;
                        self.edited.clear();
                        self.set(FRAME_INTERVAL, "0");
                        self.set(PANEL, "");
                        self.set(PANEL_MODE, PanelMode::Standard.key());
                        self.set(PANEL_SCALE, "1");
                        self.base_preset = Some(settings::BALANCED);
                        self.preset = self.base_preset;
                        self.status = "Defaults selected. Save to keep them.".into();
                        None
                    }
                    PauseGeneration if !self.disabled(PauseGeneration) => {
                        let _ = crate::framegen::toggle();
                        None
                    }
                    SettingsLocation => Some(Action::OpenSettings),
                    ControlMap => Some(Action::OpenControls),
                    _ => None,
                };
            }
        }
        None
    }

    fn saved_values(&self) -> Values {
        let old = self.launch.saved.as_ref();
        let console = if self.edited.contains(CONSOLE) {
            self.get(CONSOLE)
        } else {
            old.and_then(|saved| saved.get(CONSOLE))
                .map_or_else(|| self.get(CONSOLE), String::as_str)
        };
        let baseline = defaults(&self.launch.profiles, self.base_preset, console);
        let mut values = Values::new();
        let keys = self
            .edited
            .iter()
            .chain(old.into_iter().flat_map(|saved| saved.keys()));
        for key in keys {
            if matches!(key.as_str(), CONSOLE | PRESET | CUSTOM | S_OUTPUT_FIX) {
                continue;
            }
            let before = old.and_then(|saved| saved.get(key)).map(String::as_str);
            let edited = self.edited.contains(key);
            let value = if edited {
                self.get(key)
            } else {
                before.unwrap_or("")
            };
            let default = baseline.get(key).map_or("", String::as_str);
            if value.is_empty() || same_value(key, value, default) {
                continue;
            }
            if edited
                && before.is_none()
                && same_value(key, value, self.initial.get(key).map_or("", String::as_str))
            {
                continue;
            }
            values.insert(key.clone(), value.into());
        }
        // A saved cap also needs the unlocked interval when the menu selected it.
        if values.contains_key(FPS_CAP)
            && self.edited.contains(FPS_CAP)
            && self.get(FRAME_INTERVAL) == "0"
        {
            values.insert(FRAME_INTERVAL.into(), "0".into());
        }
        values.insert(CONSOLE.into(), console.into());
        values.insert(
            PRESET.into(),
            self.base_preset
                .map_or("profile", |index| settings::PRESET_NAMES[index])
                .into(),
        );
        values
    }
}

fn bit(on: bool) -> &'static str {
    if on { "1" } else { "0" }
}

fn next_choice(value: &str, choices: &'static [&str], step: isize) -> &'static str {
    let index = choices
        .iter()
        .position(|&option| option.eq_ignore_ascii_case(value));
    choices[index.map_or(0, |i| cycle(i, choices.len(), step))]
}

fn step_scale(value: &str, step: isize) -> &'static str {
    let current = value.parse::<f32>().unwrap_or(1.0);
    let mut scales = SCALES.iter().copied();
    let target = if step > 0 {
        scales.find(|scale| scale.parse::<f32>().unwrap() > current)
    } else {
        scales.rfind(|scale| scale.parse::<f32>().unwrap() < current)
    };
    target.unwrap_or(if step > 0 { "1.0" } else { "0.5" })
}

pub(crate) fn panel_modes_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        settings::enabled() || settings::current(PANEL_MODE).is_some() || panel_r3_enabled()
    })
}

pub(crate) fn panel_r3_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    // On by default; `VICTORY_PANEL_R3=0` brings back the previous panel and menu.
    *ENABLED.get_or_init(|| {
        victory_core::env::var_os("VICTORY_PANEL_R3").is_none_or(|value| value != "0")
    })
}

fn configured_panel_mode() -> PanelMode {
    PanelMode::resolve(
        settings::current(PANEL).as_deref(),
        settings::current(PANEL_MODE).as_deref(),
    )
}

fn live_panel_mode() -> &'static AtomicU32 {
    static MODE: OnceLock<AtomicU32> = OnceLock::new();
    MODE.get_or_init(|| AtomicU32::new(configured_panel_mode() as u32))
}

pub(crate) fn panel_mode() -> PanelMode {
    PanelMode::ALL[live_panel_mode().load(Relaxed) as usize]
}

pub(crate) fn cycle_panel_mode() {
    let _ = live_panel_mode().fetch_update(Relaxed, Relaxed, |current| {
        let mode = PanelMode::ALL[current as usize];
        Some(mode.f3(panel_modes_enabled()) as u32)
    });
}

fn panel_size() -> &'static AtomicBool {
    static SIZE: OnceLock<AtomicBool> = OnceLock::new();
    SIZE.get_or_init(|| {
        AtomicBool::new(panel_auto(
            victory_core::env::var_os(PANEL_SCALE).as_deref(),
        ))
    })
}

fn panel_auto(setting: Option<&std::ffi::OsStr>) -> bool {
    setting.is_none_or(|value| value != "0")
}

pub(crate) fn proportional() -> bool {
    panel_size().load(Relaxed)
}

const GROUP_KEYS: [&str; 5] = [
    opt::PANEL_FPS.key,
    opt::PANEL_LOAD.key,
    opt::PANEL_MEMORY.key,
    opt::PANEL_PROFILE.key,
    opt::PANEL_GRAPH.key,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Visuals(u32);

impl Visuals {
    pub(crate) const DEFAULT: Self = Self(0x1f | (88 << 8));

    fn read(get: impl Fn(&str) -> Option<String>) -> Self {
        let groups = GROUP_KEYS.iter().enumerate().fold(0, |bits, (index, key)| {
            bits | (u32::from(get(key).as_deref() != Some("0")) << index)
        });
        let alpha = get(opt::PANEL_ALPHA.key)
            .and_then(|v| v.parse::<u32>().ok())
            .filter(|&value| value <= 100)
            .unwrap_or(88);
        let corner = get(opt::PANEL_CORNER.key)
            .and_then(|v| v.parse::<u32>().ok())
            .filter(|&value| value < 4)
            .unwrap_or(0);
        let caption = match get(opt::CAPTION_FPS.key).as_deref() {
            Some("0") => 1,
            Some("1") => 2,
            _ => 0,
        };
        Self(groups | (alpha << 8) | (corner << 16) | (caption << 18))
    }

    pub(crate) fn groups(self) -> [bool; 5] {
        std::array::from_fn(|index| self.0 & (1 << index) != 0)
    }

    pub(crate) fn alpha(self) -> u32 {
        (self.0 >> 8) & 0xff
    }

    pub(crate) fn corner(self) -> u32 {
        (self.0 >> 16) & 3
    }

    pub(crate) fn caption(self) -> Option<bool> {
        match self.0 >> 18 {
            1 => Some(false),
            2 => Some(true),
            _ => None,
        }
    }
}

fn visual_state() -> &'static AtomicU32 {
    static VISUALS: OnceLock<AtomicU32> = OnceLock::new();
    VISUALS.get_or_init(|| {
        let initial = if settings::enabled() {
            Visuals::read(settings::current)
        } else {
            Visuals::DEFAULT
        };
        AtomicU32::new(initial.0)
    })
}

pub(crate) fn visuals() -> Visuals {
    Visuals(visual_state().load(Relaxed))
}

static OPEN: AtomicBool = AtomicBool::new(false);
static RESTART_AVAILABLE: AtomicBool = AtomicBool::new(false);
struct Captured([AtomicBool; 256]);

impl Captured {
    const fn new() -> Self {
        Self([const { AtomicBool::new(false) }; 256])
    }

    fn press(&self, vk: usize) {
        if let Some(key) = self.0.get(vk) {
            key.store(true, Relaxed);
        }
    }

    fn contains(&self, vk: usize) -> bool {
        self.0.get(vk).is_some_and(|key| key.load(Relaxed))
    }

    fn release(&self, vk: usize) -> bool {
        self.0.get(vk).is_some_and(|key| key.swap(false, Relaxed))
    }

    fn clear(&self) {
        for key in &self.0 {
            key.store(false, Relaxed);
        }
    }
}

static CAPTURED: Captured = Captured::new();
const POINTER_BUTTONS: [u16; 5] = [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON, VK_XBUTTON1, VK_XBUTTON2];

pub fn open() -> bool {
    OPEN.load(Relaxed)
}

pub fn allow_restart() {
    RESTART_AVAILABLE.store(true, Relaxed);
}

pub fn restart_failed() {
    let mut menu = state();
    menu.restarting = false;
    menu.status = "Saved. Could not restart the game. Check the restart log.".into();
    menu.revision += 1;
}

pub fn show_status(status: String) {
    let mut menu = state();
    menu.status = status;
    menu.revision += 1;
}

/// Also used by the title's polled keyboard device and keyboard-to-pad path.
pub fn captures_key(vk: usize) -> bool {
    settings::enabled() && (open() || vk == usize::from(VK_F1) || CAPTURED.contains(vk))
}

fn state() -> MutexGuard<'static, Menu> {
    static MENU: OnceLock<Mutex<Menu>> = OnceLock::new();
    MENU.get_or_init(|| Mutex::new(Menu::current()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn with_open_menu<T>(read: impl FnOnce(&mut Menu) -> T) -> Option<T> {
    open().then(|| read(&mut state()))
}

/// Clickable areas of the menu (row index, x range, y range), in pixels of the presented buffer.
pub(crate) struct PointerRows {
    buffer: (u32, u32),
    /// Row index, x and y ranges, and the step a left click makes (-1 on a "back" arrow).
    rows: Vec<(usize, std::ops::Range<u32>, std::ops::Range<u32>, isize)>,
}

impl PointerRows {
    /// Rows that span the menu's whole width.
    pub(crate) fn publish(
        menu: &mut Menu,
        buffer: (u32, u32),
        width: u32,
        rows: impl Iterator<Item = (usize, std::ops::Range<u32>)>,
    ) {
        Self::publish_areas(menu, buffer, rows.map(|(index, y)| (index, 0..width, y, 1)));
    }

    pub(crate) fn publish_areas(
        menu: &mut Menu,
        buffer: (u32, u32),
        areas: impl Iterator<Item = (usize, std::ops::Range<u32>, std::ops::Range<u32>, isize)>,
    ) {
        let pointer = menu.pointer.get_or_insert_with(|| Self {
            buffer,
            rows: Vec::new(),
        });
        pointer.buffer = buffer;
        pointer.rows.clear();
        pointer.rows.extend(areas);
    }

    fn row_at(&self, client: (u32, u32), point: (i32, i32)) -> Option<(usize, isize)> {
        let to_buffer = |position: i32, span: u32, buffer: u32| {
            let position = u32::try_from(position).ok()?;
            (position < span).then(|| u64::from(position) * u64::from(buffer) / u64::from(span))
        };
        let x = to_buffer(point.0, client.0, self.buffer.0)?;
        let y = to_buffer(point.1, client.1, self.buffer.1)?;
        self.rows.iter().find_map(|(index, xs, ys, step)| {
            (u64::from(xs.start) <= x
                && x < u64::from(xs.end)
                && u64::from(ys.start) <= y
                && y < u64::from(ys.end))
            .then_some((*index, *step))
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Message {
    Pass,
    Handled,
    CloseGame,
    RestartGame(Maintenance),
    OpenSettings,
    OpenControls,
}

pub fn on_message(hwnd: HWND, message: u32, wparam: usize, lparam: isize) -> Message {
    if !settings::enabled() {
        return Message::Pass;
    }
    if let Some(result) = pointer_message(hwnd, message, wparam, lparam) {
        return result;
    }
    match message {
        wm::WM_KILLFOCUS | wm::WM_NCDESTROY => {
            let had_pointer = pointer_button_held();
            CAPTURED.clear();
            if had_pointer {
                release_pointer_capture(hwnd);
            }
            if message == wm::WM_NCDESTROY {
                OPEN.store(false, Relaxed);
            }
        }
        wm::WM_CAPTURECHANGED => {
            for button in POINTER_BUTTONS {
                CAPTURED.release(usize::from(button));
            }
        }
        wm::WM_CHAR
        | wm::WM_SYSCHAR
        | wm::WM_DEADCHAR
        | wm::WM_SYSDEADCHAR
        | wm::WM_UNICHAR
        | wm::WM_IME_CHAR => {
            let mut scan = (lparam as u32 >> 16) & 0xff;
            if lparam & (1 << 24) != 0 {
                scan |= 0xe000;
            }
            // SAFETY: maps the scan code in the window message without modifying keyboard state.
            let vk = unsafe { MapVirtualKeyW(scan, MAPVK_VSC_TO_VK_EX) };
            if open() || CAPTURED.contains(vk as usize) {
                return Message::Handled;
            }
        }
        wm::WM_KEYUP | wm::WM_SYSKEYUP => {
            let captured = CAPTURED.release(wparam);
            if captured || captures_key(wparam) {
                return Message::Handled;
            }
        }
        wm::WM_KEYDOWN | wm::WM_SYSKEYDOWN if captures_key(wparam) => {
            CAPTURED.press(wparam);
            let repeat = lparam & (1 << 30) != 0;
            match wparam as u16 {
                VK_F1 if !repeat => {
                    if !OPEN.fetch_xor(true, Relaxed) {
                        let mut menu = state();
                        menu.pointer = None;
                        menu.sync_panel();
                        menu.revision += 1;
                    }
                }
                VK_ESCAPE => OPEN.store(false, Relaxed),
                vk if open() => {
                    let key = match vk {
                        VK_UP => Key::Up,
                        VK_DOWN => Key::Down,
                        VK_LEFT => Key::Left,
                        VK_RIGHT => Key::Right,
                        VK_RETURN if !repeat => Key::Enter,
                        _ => return Message::Handled,
                    };
                    return handle_key(state(), key);
                }
                _ => {}
            }
            return Message::Handled;
        }
        _ => {}
    }
    Message::Pass
}

fn handle_key(mut menu: MutexGuard<'static, Menu>, key: Key) -> Message {
    let action = menu.keypress(key);
    let mode = PanelMode::from_key(menu.get(PANEL_MODE)).unwrap_or_default();
    live_panel_mode().store(mode as u32, Relaxed);
    panel_size().store(menu.get(PANEL_SCALE) == "1", Relaxed);
    visual_state().store(
        Visuals::read(|key| menu.values.get(key).cloned()).0,
        Relaxed,
    );
    match action {
        Some(Action::Close) => OPEN.store(false, Relaxed),
        Some(Action::OpenSettings) => return Message::OpenSettings,
        Some(Action::OpenControls) => return Message::OpenControls,
        Some(Action::Save | Action::SaveAndClose | Action::Restart(_)) => {
            let values = menu.saved_values();
            drop(menu);
            let result = settings::save(&values);
            let mut menu = state();
            menu.revision += 1;
            match result {
                Ok(()) if action == Some(Action::SaveAndClose) => {
                    OPEN.store(false, Relaxed);
                    return Message::CloseGame;
                }
                Ok(()) => {
                    if let Some(Action::Restart(maintenance)) = action {
                        menu.restarting = true;
                        menu.status = "Saved. Restarting the game.".into();
                        return Message::RestartGame(maintenance);
                    }
                    menu.status = "Saved for next start.".into();
                }
                Err(error) => {
                    tracing::warn!(%error, "Could not save settings");
                    menu.status = "Save failed. Check the cache folder.".into();
                }
            }
        }
        None => {}
    }
    Message::Handled
}

fn pointer_message(hwnd: HWND, message: u32, wparam: usize, lparam: isize) -> Option<Message> {
    let x_button = if wparam >> 16 == 1 {
        VK_XBUTTON1
    } else {
        VK_XBUTTON2
    };
    let button = match message {
        wm::WM_LBUTTONDOWN | wm::WM_LBUTTONDBLCLK | wm::WM_LBUTTONUP => Some(VK_LBUTTON),
        wm::WM_RBUTTONDOWN | wm::WM_RBUTTONDBLCLK | wm::WM_RBUTTONUP => Some(VK_RBUTTON),
        wm::WM_MBUTTONDOWN | wm::WM_MBUTTONDBLCLK | wm::WM_MBUTTONUP => Some(VK_MBUTTON),
        wm::WM_XBUTTONDOWN | wm::WM_XBUTTONDBLCLK | wm::WM_XBUTTONUP => Some(x_button),
        wm::WM_MOUSEMOVE | wm::WM_MOUSEWHEEL | wm::WM_MOUSEHWHEEL | wm::WM_CONTEXTMENU => None,
        _ => return None,
    };
    let open = open();
    if let Some(button) = button.map(usize::from) {
        if matches!(
            message,
            wm::WM_LBUTTONUP | wm::WM_RBUTTONUP | wm::WM_MBUTTONUP | wm::WM_XBUTTONUP
        ) {
            let captured = CAPTURED.release(button);
            if captured && !pointer_button_held() {
                release_pointer_capture(hwnd);
            }
            return (captured || open).then_some(Message::Handled);
        }
        if open {
            CAPTURED.press(button);
            // SAFETY: this window is handling the press on its thread. Capture pairs
            // the release with the menu even after a click closes it.
            unsafe { SetCapture(hwnd) };
        } else if CAPTURED.contains(button) {
            return Some(Message::Handled);
        }
    }
    if !open {
        return None;
    }
    if message == wm::WM_MOUSEWHEEL {
        let mut menu = state();
        let delta = ((wparam >> 16) as i16).signum() as isize * -3;
        menu.cursor = menu
            .cursor
            .saturating_add_signed(delta)
            .clamp(1, menu.rows().len() - 1);
        menu.clear_confirmed = false;
        menu.pointer = None;
        menu.revision += 1;
        return Some(Message::Handled);
    }
    if matches!(
        message,
        wm::WM_MOUSEMOVE | wm::WM_LBUTTONDOWN | wm::WM_RBUTTONDOWN
    ) {
        let mut rect = RECT::default();
        // SAFETY: the window procedure supplied its window and the rect is writable.
        if unsafe { wm::GetClientRect(hwnd, &mut rect) } != 0 {
            let client = (rect.right as u32, rect.bottom as u32);
            let point = (i32::from(lparam as i16), i32::from((lparam >> 16) as i16));
            let mut menu = state();
            let hit = menu
                .pointer
                .as_ref()
                .and_then(|rows| rows.row_at(client, point));
            if message != wm::WM_MOUSEMOVE {
                let (buffer, areas) = menu
                    .pointer
                    .as_ref()
                    .map_or(((0, 0), 0), |rows| (rows.buffer, rows.rows.len()));
                tracing::info!(
                    ?client,
                    ?point,
                    ?buffer,
                    areas,
                    ?hit,
                    "settings menu: click"
                );
            }
            if let Some((row, step)) = hit {
                if menu.cursor != row {
                    menu.cursor = row;
                    menu.clear_confirmed = false;
                    menu.revision += 1;
                }
                let action = menu.selected().action();
                match message {
                    wm::WM_LBUTTONDOWN => {
                        return Some(handle_key(
                            menu,
                            if action {
                                Key::Enter
                            } else if step < 0 {
                                Key::Left
                            } else {
                                Key::Right
                            },
                        ));
                    }
                    wm::WM_RBUTTONDOWN if !action => return Some(handle_key(menu, Key::Left)),
                    _ => {}
                }
            }
        }
    }
    Some(Message::Handled)
}

fn pointer_button_held() -> bool {
    POINTER_BUTTONS
        .iter()
        .any(|&button| CAPTURED.contains(usize::from(button)))
}

fn release_pointer_capture(hwnd: HWND) {
    // SAFETY: only release capture owned by the current window on this thread.
    unsafe {
        if GetCapture() == hwnd {
            ReleaseCapture();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_captures_regular_keys_and_buttons_until_release() {
        let capture = Captured::new();
        let letter = usize::from(b'W');
        let button = usize::from(VK_LBUTTON);
        capture.press(letter);
        capture.press(button);
        assert!(capture.contains(letter));
        assert!(capture.contains(button));
        assert!(capture.release(letter));
        assert!(!capture.release(letter));
        assert!(capture.contains(button));
        capture.clear();
        assert!(!capture.contains(button));
    }

    #[test]
    fn pages_cover_the_supported_catalog_and_actions() {
        let pages: [(&str, &[Row]); 9] = [
            (
                "PICTURE",
                &[
                    Preset,
                    Scale,
                    Console,
                    Output,
                    Upscaler,
                    FrameRate,
                    Setting(&opt::RAYS),
                ],
            ),
            (
                "LIGHTING",
                &[
                    Setting(&opt::AMBIENT),
                    Setting(&opt::AMBIENT_AIR),
                    Setting(&opt::EYE_FIX),
                ],
            ),
            (
                "MEMORY",
                &[
                    Setting(&opt::SKIP_BACK),
                    Setting(&opt::INPLACE),
                    Setting(&opt::SOFT_VIEWS),
                    Setting(&opt::TEX_CAP),
                ],
            ),
            ("FRAME GENERATION", &[Framegen, Generator, PauseGeneration]),
            (
                "DISPLAY AND INFO",
                &[
                    Setting(&opt::LIMIT_HINT),
                    Setting(&opt::CAPTION_FPS),
                    Setting(&opt::PANEL_CORNER),
                    Setting(&opt::BORDERLESS),
                ],
            ),
            (
                "STATS PANEL",
                &[
                    Panel,
                    PanelSize,
                    Setting(&opt::PANEL_ALPHA),
                    Setting(&opt::PANEL_GRAPH),
                ],
            ),
            (
                "CONTROLS",
                &[ControlMap, Setting(&opt::ONE_PAD), Setting(&opt::RUMBLE)],
            ),
            (
                "TOOLS",
                &[SettingsLocation, Reset, WarmShaders, ClearShaders],
            ),
            (
                "ADVANCED (FOR TESTS)",
                &[
                    Setting(&opt::THIN),
                    Setting(&opt::EARLY_DEPTH),
                    Join,
                    Guards,
                    Fill,
                    Setting(&opt::PIPE_WAIT),
                    Setting(&opt::SCREEN_WAIT),
                    Setting(&opt::WAIT_CAP),
                    Setting(&opt::PRIORITY),
                    Lod,
                    Setting(&opt::SMALL_CULL),
                ],
            ),
        ];
        assert_eq!(PAGES.len(), pages.len());
        for ((name, rows), (expected, required)) in PAGES.iter().zip(pages) {
            assert_eq!(*name, expected);
            assert!(required.iter().all(|row| rows.contains(row)), "{name}");
        }
        for option in opt::ALL {
            assert!(
                PAGES
                    .iter()
                    .any(|(_, rows)| rows.iter().any(|row| row.key() == Some(option.key))),
                "{}",
                option.key
            );
        }
    }

    #[test]
    fn scroll_keeps_the_selection_visible_and_live_groups_save_independently() {
        let mut menu = Menu::from_values(settings::balanced(), true);
        assert_eq!(menu.selected(), Preset);
        menu.keypress(Key::Down);
        menu.keypress(Key::Left);
        let last = menu.rows().len() - 1;
        menu.keypress(Key::Up);
        menu.keypress(Key::Up);
        assert_eq!(menu.visible_rows(5), last - 4..last + 1);
        menu.keypress(Key::Down);
        assert_eq!(menu.selected(), Preset);
        let group = Setting(&opt::PANEL_GRAPH);
        assert_eq!(menu.value(group), "SHOWN");
        assert_eq!(group.timing(), "LIVE");
        menu.move_value(group, -1);
        assert_eq!(menu.value(group), "HIDDEN");
        assert_eq!(menu.saved_values()[opt::PANEL_GRAPH.key], "0");
        let visuals = Visuals::read(|key| menu.values.get(key).cloned());
        assert_eq!(visuals.groups(), [true, true, true, true, false]);
        assert_eq!(menu.value(Preset), "CUSTOM");
    }

    #[test]
    fn pointer_selects_only_drawn_rows_in_a_resized_client() {
        let mut menu = Menu::from_values(settings::balanced(), true);
        let count = menu.rows().len();
        let positions = (0..count).map(|index| {
            let top = 50 + index as u32 * 24;
            (index, top..top + 24)
        });
        PointerRows::publish(&mut menu, (1920, 1080), 600, positions);
        let rows = menu.pointer.as_ref().unwrap();
        let hit = |point| rows.row_at((960, 540), point).map(|(row, _)| row);
        assert_eq!(hit((0, 25)), Some(0));
        assert_eq!(hit((299, 37)), Some(1));
        assert_eq!(hit((300, 37)), None);
        assert_eq!(hit((0, 24)), None);
        assert_eq!(hit((-1, 25)), None);
        assert_eq!(hit((0, 25 + count as i32 * 12)), None);
        menu.move_value(Page, 1);
        assert!(menu.pointer.is_none());
    }

    #[test]
    fn navigation_wraps_and_actions_require_enter() {
        let mut menu = Menu::from_values(settings::balanced(), true);
        menu.keypress(Key::Up);
        assert_eq!(menu.selected(), SaveAndClose);
        // Save and restart is left out when a restart is not possible, so Left stays put.
        menu.keypress(Key::Left);
        assert_eq!(menu.selected(), SaveAndClose);
        menu.keypress(Key::Up);
        assert_eq!(menu.selected(), Save);
        menu.keypress(Key::Left);
        assert_eq!(menu.selected(), Close);
        assert_eq!(menu.keypress(Key::Right), None);
        assert_eq!(menu.selected(), Save);
        menu.keypress(Key::Right);
        assert_eq!(menu.keypress(Key::Enter), Some(Action::Close));
        menu.cursor = 1;
        menu.keypress(Key::Left);
        assert_eq!(menu.value(Page), "ADVANCED (FOR TESTS)");
        menu.keypress(Key::Down);
        for _ in 0..2 {
            menu.keypress(Key::Down);
        }
        assert_eq!(menu.selected(), Join);
        menu.keypress(Key::Left);
        assert_eq!(menu.value(Join), "ON");
        assert_eq!(menu.saved_values()[JOIN], "8");
    }

    #[test]
    fn presets_map_to_launch_values_and_any_edit_is_custom() {
        let mut menu = Menu::from_values(settings::balanced(), true);
        assert_eq!(menu.value(Preset), "BALANCED");
        for (index, (console, output, scale, fsr, quality)) in [
            ("series-s", "1920x1080", "1.0", "1", "performance"),
            ("series-s", "1920x1080", "1.0", "1", "balanced"),
            ("series-s", "1920x1080", "1.0", "1", "quality"),
            ("series-s", "1920x1080", "0.8", "0", ""),
            ("series-x", "3840x2160", "0.5", "0", ""),
            ("series-x", "3840x2160", "0.667", "0", ""),
        ]
        .into_iter()
        .enumerate()
        {
            menu.preset = Some(cycle(index, PRESETS.len(), -1));
            menu.move_value(Preset, 1);
            let saved = menu.saved_values();
            assert_eq!(saved.len(), 2);
            let values = settings::expand_saved(&saved);
            assert_eq!(
                (
                    &values[CONSOLE][..],
                    &values[OUTPUT][..],
                    &values[SCALE][..],
                    &values[FSR][..],
                    menu.get(FSR_QUALITY)
                ),
                (console, output, scale, fsr, quality)
            );
            assert_eq!(values[EYES], bit(console == "series-x"));
        }
        menu.move_value(Scale, 1);
        assert_eq!(menu.value(Scale), "0.7");
        assert_eq!(menu.value(Preset), "CUSTOM");
        let saved = menu.saved_values();
        let reloaded = Menu::from_launch(
            settings::expand_saved(&saved),
            true,
            settings::MenuLaunch {
                saved: Some(saved),
                ..Default::default()
            },
        );
        assert_eq!(reloaded.value(Preset), "CUSTOM");
        assert!(!reloaded.pending(Scale));
        menu.move_value(Console, -1);
        assert_eq!(menu.saved_values()[CONSOLE], "series-s");
        assert_eq!(
            settings::expand_saved(&menu.saved_values())[OUTPUT],
            "3840x2160"
        );
    }

    #[test]
    fn missing_dll_disables_the_fsr_and_framegen_rows() {
        let mut menu = Menu::from_values(settings::balanced(), false);
        menu.move_value(Upscaler, 1);
        menu.move_value(Framegen, 1);
        assert_eq!(menu.value(Upscaler), "UNAVAILABLE");
        assert_eq!(menu.saved_values().len(), 2);
        assert_eq!(
            settings::expand_saved(&menu.saved_values()),
            settings::balanced()
        );
    }

    #[test]
    fn panel_mode_row_replaces_a_saved_legacy_off_switch() {
        let values = Values::from([(PANEL.into(), "0".into()), (PANEL_MODE.into(), "off".into())]);
        let launch = settings::MenuLaunch {
            saved: Some(Values::from([(PANEL.into(), "0".into())])),
            ..Default::default()
        };
        let mut menu = Menu::from_launch(values, false, launch);
        assert_eq!(menu.value(Panel), "OFF");
        assert_eq!(menu.saved_values().get(PANEL).map(String::as_str), Some("0"));
        menu.move_value(Panel, 1);
        assert_eq!(menu.value(Panel), "COMPACT");
        assert!(!menu.pending(Panel));
        let saved = menu.saved_values();
        assert!(!saved.contains_key(PANEL));
        assert_eq!(saved.get(PANEL_MODE).map(String::as_str), Some("compact"));
        menu.move_value(Panel, 1);
        assert_eq!(menu.value(Panel), "STANDARD");
        assert!(!menu.saved_values().contains_key(PANEL_MODE));
    }

    #[test]
    fn frame_rate_choices_control_both_pacing_switches() {
        let mut values = settings::balanced();
        values.insert(FRAME_INTERVAL.into(), "0".into());
        let mut menu = Menu::from_values(values, true);
        assert!(menu.rows().contains(&FrameRate));
        assert_eq!(FrameRate.timing(), "APPLIES AT NEXT START");
        for (label, interval, cap) in [
            ("UNLOCKED", None, None),
            ("GAME'S OWN", None, None),
            ("CAP 30", Some("0"), Some("30")),
            ("CAP 45", Some("0"), Some("45")),
            ("CAP 60", Some("0"), Some("60")),
            ("UNLOCKED", None, None),
        ] {
            assert_eq!(menu.value(FrameRate), label);
            let values = menu.saved_values();
            assert_eq!(values.get(FRAME_INTERVAL).map(String::as_str), interval);
            assert_eq!(values.get(FPS_CAP).map(String::as_str), cap);
            menu.move_value(FrameRate, 1);
        }
        assert_eq!(menu.value(Preset), "CUSTOM");
    }

    #[test]
    fn panel_scale_defaults_to_auto_and_respects_explicit_fixed() {
        use std::ffi::OsStr;
        assert!(panel_auto(None));
        assert!(panel_auto(Some(OsStr::new("1"))));
        assert!(!panel_auto(Some(OsStr::new("0"))));
    }

    #[test]
    fn saving_one_edit_writes_only_its_key_and_the_preset_console() {
        let mut initial = settings::balanced();
        let profile: Values = [
            (opt::CARD_STEPS.key.into(), "2".into()),
            (opt::EARLY_DEPTH.key.into(), "1".into()),
        ]
        .into();
        initial.extend(profile.clone());
        let launch = settings::MenuLaunch {
            profiles: [profile, Values::new()],
            ..Default::default()
        };
        let mut menu = Menu::from_launch(initial, true, launch);
        let row = Setting(&opt::CARD_STEPS);
        assert!(!menu.pending(row));
        menu.move_value(row, -1);
        assert!(menu.pending(row));
        let file = settings::serialize(&menu.saved_values());
        assert_eq!(
            file,
            "VICTORY_CARD_STEPS=1\nVICTORY_CONSOLE=series-s\nVICTORY_SETTINGS_PRESET=balanced\n"
        );
        menu.move_value(row, 1);
        assert!(!menu.pending(row));
        assert_eq!(menu.saved_values().len(), 2);
        menu.move_value(Setting(&opt::PANEL_GRAPH), -1);
        assert!(!menu.pending(Setting(&opt::PANEL_GRAPH)));
    }

    #[test]
    fn resaving_legacy_full_file_keeps_only_nondefault_overrides() {
        let profile: Values = [(opt::CARD_STEPS.key.into(), "2".into())].into();
        let mut original = settings::balanced();
        original.extend(profile.clone());
        original.insert(LOD.into(), "0.85".into());
        let mut menu = Menu::from_launch(
            original.clone(),
            true,
            settings::MenuLaunch {
                saved: Some(original),
                profiles: [profile, Values::new()],
            },
        );
        assert!(!menu.pending(Lod));
        assert_eq!(menu.saved_values()[LOD], "0.85");
        assert!(!menu.saved_values().contains_key(opt::CARD_STEPS.key));
        menu.move_value(Lod, 1);
        assert!(menu.pending(Lod));
        for _ in 0..2 {
            menu.move_value(Lod, 1);
        }
        assert_eq!(menu.value(Lod), "1.0");
        assert!(!menu.pending(Lod));
        assert!(!menu.saved_values().contains_key(LOD));
    }
}
