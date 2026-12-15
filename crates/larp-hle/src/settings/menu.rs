//! The settings menu over the game: the earlier VIvid menu's pages (Picture,
//! Memory, Frame generation, Display and info, Stats panel, Controls, Tools,
//! Advanced) with this build's options on them, drawn in the VIvid design
//! (`docs/panel-v2`, section 6) docked at the output's top left. Toggled
//! with F1 or F10, driven by a pad's d-pad or left stick, A and B and the
//! shoulders, or by the keyboard's arrows, Enter, Escape, Tab and the page
//! keys (`crate::modules::gameinput` gives the buttons held at each of its
//! polls). While it is open, and until everything is let go after it
//! closes, the title is given no pad or keyboard input.
//!
//! Up and Down move the focus: preset, page header, the page's rows, then
//! the buttons. Left and Right change the focused value (kept at once: the
//! settings file, or `vivid.ini` for what applies at the next start),
//! switch pages on the header or move between buttons. Enter applies the
//! preset, runs a tool (twice for one that clears or resets), or presses a
//! button.

use std::time::{Duration, Instant};

use larp_game::settings::{Page, Target, When};
use larp_gpu::overlay::{
    self,
    vivid::{Drawing, SETTINGS_ROWS, Size, Values, colour},
};

use super::{Pick, QUEUED, State, file, save, state};
use crate::modules::lifecycle;

/// The menu's actions, as bits of what is held.
pub const UP: u32 = 1;
pub const DOWN: u32 = 2;
pub const LEFT: u32 = 4;
pub const RIGHT: u32 = 8;
pub const CONFIRM: u32 = 0x10;
pub const BACK: u32 = 0x20;
pub const PREV_PAGE: u32 = 0x40;
pub const NEXT_PAGE: u32 = 0x80;
pub const TOGGLE: u32 = 0x100;
/// Not the menu's: F7 switches the `first_person` option, menu open or not.
pub const FIRST_PERSON: u32 = 0x200;

const DIRECTIONS: u32 = UP | DOWN | LEFT | RIGHT;
/// A direction held repeats after this, then this often.
const REPEAT_AFTER: Duration = Duration::from_millis(350);
const REPEAT_EVERY: Duration = Duration::from_millis(90);

/// Rows shown at once; the list scrolls past them.
const VISIBLE: usize = SETTINGS_ROWS.len();
/// Help lines and their width in characters (408 layout pixels at 10 px).
const HELP_ROWS: usize = 3;
const HELP_COLUMNS: usize = 68;

/// A switch kept in `vivid.ini`, set in the environment at the next start:
/// its variable, label, help and choices (value, shown), the first the
/// default (no line).
#[derive(Debug, PartialEq)]
struct EnvRow {
    var: &'static str,
    label: &'static str,
    help: &'static str,
    choices: &'static [(&'static str, &'static str)],
}

const TEXTURE_MAX: EnvRow = EnvRow {
    var: "LARP_TEXTURE_MAX",
    label: "Texture size limit",
    help: "Limit the largest texture size the card is given.",
    choices: &[("", "Default (full)"), ("4096", "4096 px"), ("2048", "2048 px"), ("1024", "1024 px")],
};
const HEAP_DIRECT: EnvRow = EnvRow {
    var: "LARP_HEAP_DIRECT",
    label: "Fast heap",
    help: "Let the card read the title's graphics heap directly instead of a copy of it.",
    choices: &[("", "Default (on)"), ("0", "Off"), ("1", "On")],
};
const KEPT_HOPELESS: EnvRow = EnvRow {
    var: "LARP_KEPT_HOPELESS",
    label: "Keep textures over budget",
    help: "Keep some unused textures when the card is over its memory budget, instead of dropping and reloading them.",
    choices: &[("", "Default (off)"), ("0", "Off"), ("1", "On")],
};
const ALIAS_POOL_RESIDENT: EnvRow = EnvRow {
    var: "LARP_RESIDENCY_ALIAS_POOL",
    label: "Keep target pool on card",
    help: "Ask Windows to keep the shared render-target memory on the card when memory runs short, as it keeps the render targets.",
    choices: &[("", "Default (off)"), ("0", "Off"), ("1", "On")],
};
const ALIAS_SHARE: EnvRow = EnvRow {
    var: "LARP_ALIAS_SHARE",
    label: "Shared target memory",
    help: "Let render targets share memory as on the console (on by default under 10 GiB). Off uses about 1.3 GB more.",
    choices: &[("", "Default (by card)"), ("0", "Off"), ("1", "On")],
};
const ALIAS_SHORELINE: EnvRow = EnvRow {
    var: "LARP_ALIAS_SHORELINE",
    label: "Keep water-edge buffers apart (fixes blue water outline)",
    help: "Give water-edge textures separate memory when they overlap only partly on the console.",
    choices: &[("", "Default (on)"), ("0", "Off"), ("1", "On")],
};
const ALIAS_SHARE_EXACT: EnvRow = EnvRow {
    var: "LARP_ALIAS_SHARE_EXACT",
    label: "Exact target sharing",
    help: "Share render-target memory only where the console's bytes overlap, not whole pages (a test for outlines at water edges).",
    choices: &[("", "Default (off)"), ("0", "Off"), ("1", "On")],
};
const ALIAS_SHARE_MOST: EnvRow = EnvRow {
    var: "LARP_ALIAS_SHARE_MOST",
    label: "Targets share most",
    help: "Share render-target memory only between targets the console overlaps over most of the smaller one (a fix for outlines at water edges). Report: logs what it would cost.",
    choices: &[("", "Default (off)"), ("report", "Report"), ("1", "On")],
};
const WARM_MANIFEST: EnvRow = EnvRow {
    var: "LARP_WARM_MANIFEST",
    label: "Skip cached pipelines at startup",
    help: "Remember graphics pipeline blobs for faster starts. Verify checks saved names without skipping translation.",
    choices: &[("", "Default (on)"), ("0", "Off"), ("1", "On"), ("verify", "Verify")],
};
const ALIAS_OVERLAP_LIMIT: EnvRow = EnvRow {
    var: "LARP_ALIAS_OVERLAP_LIMIT",
    label: "Limit target overlap",
    help: "Lets two render targets share memory only as far as they do on the console (a fix for outlines at water edges).",
    choices: &[("", "Default (off)"), ("0", "Off"), ("1", "On")],
};
const HEAP_GIVE_BACK: EnvRow = EnvRow {
    var: "LARP_HEAP_GIVE_BACK",
    label: "Give back spare memory",
    help: "While the card is over its memory budget, give back the spare 128 MB buffer heap it keeps empty.",
    choices: &[("", "Default (off)"), ("0", "Off"), ("1", "On")],
};
const TEXTURE_HEAP: EnvRow = EnvRow {
    var: "LARP_TEXTURE_HEAP_MB",
    label: "Texture heap size",
    help: "Place streamed textures in heaps of 32 MB instead of 64, so that less memory is held in heaps that are partly used.",
    choices: &[("", "Default (64 MB)"), ("32", "32 MB"), ("64", "64 MB")],
};
const BUFFER_HEAP: EnvRow = EnvRow {
    var: "LARP_BUFFER_HEAP_MB",
    label: "Buffer heap size",
    help: "Place the card's buffers in heaps of 64 MB instead of 128, so that unused heaps are given back sooner.",
    choices: &[("", "Default (128 MB)"), ("64", "64 MB")],
};
const KEPT_BY_HEAP: EnvRow = EnvRow {
    var: "LARP_KEPT_BY_HEAP",
    label: "Free whole texture heaps",
    help: "When unused textures must go, drop first those whose heap holds nothing else, so that the heap is given back.",
    choices: &[("", "Default (off)"), ("0", "Off"), ("1", "On")],
};
const LIST_COUNT: EnvRow = EnvRow {
    var: "LARP_LIST_COUNT",
    label: "Count command lists",
    help: "Log once a second what the game's command lists hold: empty, barriers only, or work (for tests).",
    choices: &[("", "Default (off)"), ("1", "On")],
};
const FOLD_SENDS: EnvRow = EnvRow {
    var: "LARP_FOLD_SENDS",
    label: "Fold texture uploads",
    help: "Send the layer's texture upload lists in the same call as the game's lists, instead of one call each.",
    choices: &[("", "Default (on)"), ("0", "Off"), ("1", "On")],
};
const DOF_DISCARD: EnvRow = EnvRow {
    var: "LARP_DOF_DISCARD",
    label: "Faster depth of field",
    help: "Depth-of-field composite that skips the pixels it would leave unchanged (a test: compare the picture).",
    choices: &[("", "Default (off)"), ("0", "Off"), ("1", "On")],
};
const THREAD_PRIORITY_CAP: EnvRow = EnvRow {
    var: "LARP_THREAD_PRIORITY_CAP",
    label: "Cap game thread priority",
    help: "Give the game's threads at most above-normal priority, so the driver's and the layer's threads are not starved.",
    choices: &[("", "Default (off)"), ("0", "Off"), ("1", "On")],
};
const RT_COUNTERS: EnvRow = EnvRow {
    var: "LARP_RT_COUNTERS",
    label: "Ray-tracing counters",
    help: "Count lanes in the ray-tracing replacement shaders for the diagnostics report (costs card time; for tests).",
    choices: &[("", "Default (off)"), ("1", "On")],
};
const SKIP_EMPTY_LISTS: EnvRow = EnvRow {
    var: "LARP_SKIP_EMPTY_LISTS",
    label: "Skip empty command lists",
    help: "Leave out of each submission the game's command lists that hold nothing for the card.",
    choices: &[("", "Default (on)"), ("0", "Off"), ("1", "On")],
};
const SHADER_CFG_SIMPLIFY: EnvRow = EnvRow {
    var: "LARP_SHADER_CFG_SIMPLIFY",
    label: "Simplify shader branches",
    help: "Remove redundant branches and merge blocks in translated shaders. Applies on restart.",
    choices: &[("", "Default (off)"), ("0", "Off"), ("1", "On")],
};
const SHADER_FOLD_DIAMONDS: EnvRow = EnvRow {
    var: "LARP_SHADER_FOLD_DIAMONDS",
    label: "Fold shader diamonds",
    help: "Replace short shader branches with selects and combine eligible descriptor loads. Applies on restart.",
    choices: &[("", "Default (off)"), ("0", "Off"), ("1", "On")],
};
const FOLD_BARRIER_LISTS: EnvRow = EnvRow {
    var: "LARP_FOLD_BARRIER_LISTS",
    label: "Fold barrier-only lists",
    help: "Leave out the game's command lists that hold only barriers and run their barriers in a list sent anyway.",
    choices: &[("", "Default (off)"), ("0", "Off"), ("1", "On")],
};
const RT_FAST_TRACE: EnvRow = EnvRow {
    var: "LARP_RT_FAST_TRACE",
    label: "Ray-tracing fast trace",
    help: "Build ray-tracing structures for faster tracing instead of faster building (same picture; a test).",
    choices: &[
        ("", "Default (off)"),
        ("0", "Off"),
        ("report", "Count only"),
        ("1", "On"),
        ("all", "On, all builds"),
    ],
};
const SEND_AS_PREPARED: EnvRow = EnvRow {
    var: "LARP_SEND_AS_PREPARED",
    label: "Send lists as prepared",
    help: "Send the game's command lists in groups, each as soon as it is prepared, so the card starts sooner.",
    choices: &[
        ("", "Default (off)"),
        ("0", "Off"),
        ("report", "Count only"),
        ("1", "On"),
    ],
};
const SEND_AS_PREPARED_PARTS: EnvRow = EnvRow {
    var: "LARP_SEND_AS_PREPARED_PARTS",
    label: "Groups per submission",
    help: "With lists sent as prepared, the most groups one submission is split into.",
    choices: &[("", "Default (3)"), ("2", "2"), ("4", "4"), ("8", "8")],
};
const HOST_RT: EnvRow = EnvRow {
    var: "LARP_HOST_RT",
    label: "Host ray tracing",
    help: "Off: run as on a card without ray tracing (no ray-traced shadows). For a card whose start stops in it.",
    choices: &[("", "Default (on)"), ("0", "Off")],
};
const USER_ZERO: EnvRow = EnvRow {
    var: "LARP_USER_ZERO",
    label: "User data at a hidden row",
    help: "On: graphics shaders read their constants at a row the driver cannot know, against black or flashing objects on NVIDIA. Translates every shader again.",
    choices: &[("", "Default (NVIDIA)"), ("1", "On"), ("0", "Off")],
};
const HEAP_INDEX_APART: EnvRow = EnvRow {
    var: "LARP_HEAP_INDEX_APART",
    label: "Size-query index apart",
    help: "On: a buffer's size query and its loads keep separate heap indices in translated shaders, against an AMD shader compiler crash (RX 9070 XT). Translates every shader again.",
    choices: &[("", "Default (off)"), ("1", "On")],
};
const RT_BUILT_GUARD: EnvRow = EnvRow {
    var: "LARP_RT_BUILT_GUARD",
    label: "Trace built structures only",
    help: "Ray-traced passes trace a scene only once its first build has run on the card (a fix for a device loss entering the world). Off only for tests.",
    choices: &[("", "Default (on)"), ("0", "Off")],
};
const ALIAS_KEEP: EnvRow = EnvRow {
    var: "LARP_ALIAS_KEEP",
    label: "Keep targets apart",
    help: "Render targets matching the rule get memory of their own instead of sharing (a test for the line on the waterline). Costs some memory.",
    choices: &[
        ("", "Default (none)"),
        ("ds", "Depth/stencil"),
        ("w<=640", "Small targets"),
        ("ds,w<=640", "Both"),
    ],
};
const RT_TAIL_SAFE: EnvRow = EnvRow {
    var: "LARP_RT_TAIL_SAFE",
    label: "Check complete ray-tracing triangles",
    help: "Use only complete triangles from streamed indices and clamp all build indices. Overrides index clamp and pin settings for these indices. Takes effect on restart.",
    choices: &[("", "Default (on)"), ("0", "Off")],
};
const RT_INDEX_CLAMP: EnvRow = EnvRow {
    var: "LARP_RT_INDEX_CLAMP",
    label: "Clamp ray-tracing indices",
    help: "Objects' decoded triangle indices stay inside their own vertices before ray tracing builds them (a fix for a device loss entering the world). Off only for tests.",
    choices: &[("", "Default (on)"), ("0", "Off")],
};
const ALIAS_DISCARD: EnvRow = EnvRow {
    var: "LARP_ALIAS_DISCARD",
    label: "Discard shared targets",
    help: "Render targets that take over shared memory start clean (a test for the line on the waterline). Report only lists them in the log.",
    choices: &[("", "Default (off)"), ("report", "Report"), ("1", "On")],
};
const RT_ENTRY_DELAY: EnvRow = EnvRow {
    var: "LARP_RT_ENTRY_DELAY_MS",
    label: "Ray tracing start delay",
    help: "Ray-traced passes start this long after a world's first scene is built (a fix for a device loss entering the world). 0 starts them at once.",
    choices: &[
        ("", "Default (4 s)"),
        ("2000", "2 s"),
        ("8000", "8 s"),
        ("0", "Off"),
    ],
};
const RT_BLAS_GUARD: EnvRow = EnvRow {
    var: "LARP_RT_BLAS_GUARD",
    label: "Trace built objects only",
    help: "A ray-traced scene leaves out objects whose own structure is not built yet, for a frame or two (a fix for a device loss entering the world). Off only for tests.",
    choices: &[("", "Default (on)"), ("0", "Off")],
};
const RT_PIN_CHECK: EnvRow = EnvRow {
    var: "LARP_RT_PIN_CHECK",
    label: "Check streamed ray-tracing inputs",
    help: "Check and pin streamed inputs. Refusing pieces can make indoor lighting look cold. Takes effect on restart.",
    choices: &[("", "Default (off)"), ("1", "On"), ("0", "Off")],
};
const RT_SKIN_CHECK: EnvRow = EnvRow {
    var: "LARP_RT_SKIN_CHECK",
    label: "Check skinned ray-tracing vertices",
    help: "Copy raw float3 vertices outside streamed pieces before ray-tracing builds. Replace invalid positions with zero and log replacement counts. Takes effect on restart.",
    choices: &[("", "Default (on)"), ("1", "On"), ("0", "Off")],
};
const RT_BUILD_GUARD: EnvRow = EnvRow {
    var: "LARP_RT_BUILD_GUARD",
    label: "Check ray-tracing build addresses",
    help: "Check final vertex, index and transform ranges. Replace invalid geometry with an empty slot and log the failure. Takes effect on restart.",
    choices: &[("", "Default (on)"), ("0", "Off")],
};
const RT_BUILD_BARRIER: EnvRow = EnvRow {
    var: "LARP_RT_BUILD_BARRIER",
    label: "Guard ray-tracing builds",
    help: "Separate builds that write overlapping memory in a batch and fall back to full builds for incompatible updates. Off only for tests.",
    choices: &[("", "Default (on)"), ("0", "Off")],
};
const RT_REHYDRATE_REUSE: EnvRow = EnvRow {
    var: "LARP_RT_REHYDRATE_REUSE",
    label: "Reuse ray-tracing geometry",
    help: "Clone a completed bottom level when streamed geometry and build inputs match. Takes effect on restart.",
    choices: &[("", "Default (off)"), ("1", "On")],
};
const RT_TOP_UPDATE: EnvRow = EnvRow {
    var: "LARP_RT_TOP_UPDATE",
    label: "Update ray-tracing scenes",
    help: "Refit a completed scene in place when its instance count and build flags match. Takes effect on restart.",
    choices: &[("", "Default (off)"), ("1", "On")],
};
const RT_SKIP_UNBUILT: EnvRow = EnvRow {
    var: "LARP_RT_SKIP_UNBUILT",
    label: "Skip traces of unbuilt scenes",
    help: "A ray-traced pass whose scene is not built yet is left out for that frame, not run with an empty scene (a fix for a device loss entering the world). Off only for tests.",
    choices: &[("", "Default (on)"), ("0", "Off")],
};
const RT_POOL_BOUND: EnvRow = EnvRow {
    var: "LARP_RT_POOL_BOUND",
    label: "Bounded triangle reads",
    help: "Ray-traced passes read the triangle copies only inside their pool (a fix for a device loss entering the world). Off only for tests.",
    choices: &[("", "Default (on)"), ("0", "Off")],
};
const PLACE_LINE: EnvRow = EnvRow {
    var: "LARP_PLACE_LINE",
    label: "Card placement line",
    help: "Count copies of game memory left in PC memory (read over the bus), or set the share of the card's budget they may fill.",
    choices: &[
        ("", "Default (80 %, off)"),
        ("0", "Off"),
        ("report", "Count only"),
        ("70", "70 %"),
        ("90", "90 %"),
    ],
};
const FULL_PC_QUALITY: EnvRow = EnvRow {
    var: "LARP_FULL_PC_QUALITY",
    label: "Full PC quality",
    help: "Options left at default get PC values for the console's cuts (decoration textures, grass distance, HD vehicles, tinted shadows, texture bias).",
    choices: &[("", "Default (off)"), ("1", "On")],
};
const AUTO_SETTINGS: EnvRow = EnvRow {
    var: super::AUTO_SETTINGS,
    label: "Automatic settings",
    help: "Fill missing picture settings for this graphics card the next time the game starts.",
    choices: &[("", "Default (on)"), ("0", "Off")],
};
const PIPELINE_DEDUP: EnvRow = EnvRow {
    var: "LARP_PIPELINE_DEDUP",
    label: "Avoid duplicate compiles",
    help: "Pipeline workers take a later pipeline when another worker is compiling one of its shaders for the first time.",
    choices: &[("", "Default (off)"), ("0", "Off"), ("1", "On")],
};
const AMD_ROOTSIG: EnvRow = EnvRow {
    var: "LARP_AMD_ROOTSIG",
    label: "AMD root signatures",
    help: "Prioritize shader root constants on AMD. Enabling recompiles pipelines once after restart.",
    choices: &[("", "Default (off)"), ("0", "Off"), ("1", "On")],
};
const RELEASE_FIXES: EnvRow = EnvRow {
    var: "LARP_RELEASE_FIXES",
    label: "Limit background releases",
    help: "Queue as many completed items as fit the worker budget and release the rest inline. Off restores whole batches. Takes effect on restart.",
    choices: &[("", "Default (on)"), ("0", "Off")],
};
const PIPELINE_WAIT: EnvRow = EnvRow {
    var: "LARP_PIPELINE_WAIT_MS",
    label: "Pipeline wait per frame",
    help: "Set the time a frame may wait for pipelines still being built; 0 draws without them.",
    choices: &[("", "Default (0 ms)"), ("20", "20 ms"), ("80", "80 ms"), ("250", "250 ms")],
};
const PIPELINE_WORKERS: EnvRow = EnvRow {
    var: "LARP_PIPELINE_WORKERS",
    label: "Pipeline workers",
    help: "Choose how many workers compile pipelines after the next restart. Windows commit pressure can slow bulk compilation.",
    choices: &[
        ("", "Default"),
        ("1", "Single worker"),
        ("low", "Low"),
        ("medium", "Medium"),
        ("high", "High"),
        ("max", "Max"),
    ],
};

/// A one-press tool of the Tools page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tool {
    OpenFolder,
    Reset,
    ClearShaders,
}

/// A row of a page.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Item {
    /// The settings file's option of this key.
    Opt(&'static str),
    /// A switch for the next start.
    Env(&'static EnvRow),
    Console,
    PanelMode,
    PanelSize,
    PanelCorner,
    PanelOpacity,
    /// A section of the stats panel shown or hidden (`overlay::PANEL_PARTS`).
    PanelPart(usize),
    /// Every option of the title's untested fields not placed on a page.
    Untested,
    Tool(Tool),
}

use Item::*;

/// The pages, as the earlier VIvid menu had them. Its Lighting page and
/// most of its Memory and Advanced rows switched the earlier renderer's own
/// work, which this build does not have.
const PAGES: &[(&str, &[Item])] = &[
    (
        "PICTURE",
        &[
            Console,
            Opt("resolution"),
            Opt("upscaler"),
            Opt("upscaler_mode"),
            Opt("upscaler_sharpening"),
            Opt("frame_rate"),
            Opt("scaling_mode"),
            Opt("taa"),
            Opt("motion_blur"),
            Opt("motion_blur_limit"),
            Opt("motion_blur_scale"),
            Opt("exposure"),
            Opt("gamma"),
        ],
    ),
    (
        "WORLD",
        &[Opt("crowd_density"), Opt("traffic_density"), Opt("lod_scale"), Opt("small_cull_threshold")],
    ),
    (
        "MEMORY",
        &[
            Opt("texture_detail"),
            Env(&TEXTURE_MAX),
            Env(&HEAP_DIRECT),
            Env(&KEPT_HOPELESS),
            Env(&ALIAS_POOL_RESIDENT),
            Env(&ALIAS_SHARE),
            Env(&ALIAS_SHORELINE),
            Env(&ALIAS_SHARE_EXACT),
            Env(&HEAP_GIVE_BACK),
            Env(&TEXTURE_HEAP),
            Env(&BUFFER_HEAP),
            Env(&KEPT_BY_HEAP),
        ],
    ),
    ("FRAME GENERATION", &[Opt("frame_generation"), Opt("frame_generator")]),
    (
        "DISPLAY AND INFO",
        &[Opt("borderless"), Opt("sync_interval"), Opt("reflex"), Opt("antilag2"), Opt("language")],
    ),
    (
        "STATS PANEL",
        &[
            PanelMode,
            PanelSize,
            PanelCorner,
            PanelOpacity,
            PanelPart(0),
            PanelPart(1),
            PanelPart(2),
            PanelPart(3),
            PanelPart(4),
        ],
    ),
    ("CONTROLS", &[Opt("darner_mouse"), Opt("first_person")]),
    ("TOOLS", &[Tool(Tool::OpenFolder), Tool(Tool::Reset), Tool(Tool::ClearShaders)]),
    (
        "ADVANCED (FOR TESTS)",
        &[
            Env(&RELEASE_FIXES),
            Env(&PIPELINE_WAIT),
            Env(&PIPELINE_WORKERS),
            Env(&PIPELINE_DEDUP),
            Env(&AMD_ROOTSIG),
            Env(&SKIP_EMPTY_LISTS),
            Env(&FOLD_BARRIER_LISTS),
            Env(&SHADER_CFG_SIMPLIFY),
            Env(&SHADER_FOLD_DIAMONDS),
            Env(&SEND_AS_PREPARED),
            Env(&SEND_AS_PREPARED_PARTS),
            Env(&FOLD_SENDS),
            Env(&LIST_COUNT),
            Env(&RT_COUNTERS),
            Env(&RT_FAST_TRACE),
            Env(&HOST_RT),
            Env(&RT_BUILT_GUARD),
            Env(&RT_SKIP_UNBUILT),
            Env(&RT_BLAS_GUARD),
            Env(&RT_PIN_CHECK),
            Env(&RT_SKIN_CHECK),
            Env(&RT_BUILD_GUARD),
            Env(&RT_BUILD_BARRIER),
            Env(&RT_REHYDRATE_REUSE),
            Env(&RT_TOP_UPDATE),
            Env(&RT_ENTRY_DELAY),
            Env(&ALIAS_DISCARD),
            Env(&RT_TAIL_SAFE),
            Env(&RT_INDEX_CLAMP),
            Env(&ALIAS_KEEP),
            Env(&RT_POOL_BOUND),
            Env(&ALIAS_SHARE_MOST),
            Env(&ALIAS_OVERLAP_LIMIT),
            Env(&WARM_MANIFEST),
            Env(&USER_ZERO),
            Env(&HEAP_INDEX_APART),
            Env(&PLACE_LINE),
            Env(&THREAD_PRIORITY_CAP),
            Env(&DOF_DISCARD),
            Env(&FULL_PC_QUALITY),
            Env(&AUTO_SETTINGS),
            Untested,
        ],
    ),
];

/// The presets: name, console, resolution, upscaler, its mode.
const PRESETS: [(&str, &str, &str, &str, &str); 6] = [
    ("Ultra performance", "series-s", "1920x1080", "fsr", "performance"),
    ("Performance", "series-s", "1920x1080", "fsr", "balanced"),
    ("Balanced", "series-s", "1920x1080", "fsr", "quality"),
    ("Quality", "series-s", "1920x1080", "fsr", "native"),
    ("High", "series-x", "3840x2160", "fsr", "performance"),
    ("Ultra", "series-x", "3840x2160", "fsr", "quality"),
];

const CONSOLES: [(&str, &str); 2] = [("series-s", "Series S"), ("series-x", "Series X")];
const PANEL_MODES: [&str; 4] = ["Off", "Compact", "Standard", "Detailed"];
const PANEL_SIZES: [(f32, &str); 5] =
    [(0.75, "75%"), (1.0, "Auto (100%)"), (1.25, "125%"), (1.5, "150%"), (2.0, "200%")];
const CORNERS: [&str; 4] = ["Top left", "Top right", "Bottom left", "Bottom right"];

/// What has the focus.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Focus {
    Preset,
    #[default]
    Page,
    Row,
    Button(usize),
}

#[derive(Default)]
pub(super) struct Menu {
    open: bool,
    page: usize,
    focus: Focus,
    /// Per page: the row the cursor is on and the first one shown.
    cursor: [usize; PAGES.len()],
    top: [usize; PAGES.len()],
    /// The preset shown on the chip, applied with Enter.
    preset: Option<usize>,
    /// A tool that clears or resets, pressed once: the next Enter runs it.
    armed: Option<Tool>,
    /// What was held at the last poll.
    held: u32,
    /// The direction repeating and when it repeats next.
    repeat: Option<(u32, Instant)>,
    /// Closed, and the title gets nothing until all is let go.
    swallow: bool,
    /// A line for the next drawing (a refused change, a save).
    note: Option<String>,
}

/// The option of key `key`, by index into the state's.
fn opt_of(s: &State, key: &str) -> Option<usize> {
    s.opts.iter().position(|o| o.def.key == key)
}

/// The rows of page `page`: the page's items, options this build lacks left
/// out, [`Untested`] as the title's untested options not placed elsewhere.
fn rows(s: &State, page: usize) -> Vec<Item> {
    let placed: Vec<&str> = PAGES
        .iter()
        .flat_map(|p| p.1.iter())
        .filter_map(|i| match i {
            Opt(k) => Some(*k),
            _ => None,
        })
        .collect();
    let mut out = Vec::new();
    for &item in PAGES[page].1 {
        match item {
            Opt(k) if opt_of(s, k).is_none() => {}
            Untested => out.extend(
                s.opts
                    .iter()
                    .filter(|o| o.def.page == Page::Untested && !placed.contains(&o.def.key))
                    .map(|o| Opt(o.def.key)),
            ),
            _ => out.push(item),
        }
    }
    out
}

/// Where `pick` stands in an option's picks: the default first.
fn index(pick: Pick) -> usize {
    pick.map_or(0, |i| i + 1)
}

fn pick(index: usize) -> Pick {
    index.checked_sub(1)
}

/// The next of `n` choices from `now`, a step left or right.
fn step(now: usize, n: usize, left: bool) -> usize {
    if left { (now + n - 1) % n } else { (now + 1) % n }
}

/// `vivid.ini`'s value of `var`, empty when it has none.
fn ini(var: &str) -> String {
    larp_core::vivid_ini::get(var).unwrap_or_default()
}

/// Keeps `value` for `var` in `vivid.ini` (empty: no line); a note if it
/// fails.
fn keep(s: &mut State, var: &str, value: &str) {
    let value = (!value.is_empty()).then_some(value);
    if let Err(e) = larp_core::vivid_ini::set(var, value) {
        s.menu.note = Some(format!("Not saved to vivid.ini ({e})"));
    }
}

/// The console the next start uses.
fn console_now() -> usize {
    let file = ini(larp_core::vivid_ini::CONSOLE);
    CONSOLES.iter().position(|c| c.0 == file).unwrap_or(match larp_gpu::console::current() {
        larp_gpu::console::Console::SeriesS => 0,
        larp_gpu::console::Console::SeriesX => 1,
    })
}

/// The panel size choice nearest the one in use.
fn panel_size_now() -> usize {
    let now = overlay::panel_scale();
    (0..PANEL_SIZES.len())
        .min_by(|&a, &b| (PANEL_SIZES[a].0 - now).abs().total_cmp(&(PANEL_SIZES[b].0 - now).abs()))
        .unwrap_or(1)
}

const PANEL_OPACITIES: [u32; 6] = [overlay::DEFAULT_PANEL_OPACITY, 0, 25, 50, 75, 100];

/// The opacity choice nearest the current percentage.
fn panel_opacity_now() -> usize {
    let now = overlay::panel_opacity();
    PANEL_OPACITIES
        .iter()
        .enumerate()
        .min_by_key(|(_, opacity)| opacity.abs_diff(now))
        .map_or(0, |(i, _)| i)
}

/// The preset the current values match, if one does.
fn preset_now(s: &State) -> Option<usize> {
    let text = |key: &str| {
        opt_of(s, key)
            .and_then(|o| s.opts[o].wanted.map(|i| s.opts[o].def.choices[i].text))
            .unwrap_or("")
    };
    let console = CONSOLES[console_now()].0;
    PRESETS.iter().position(|p| {
        p.1 == console && text("resolution") == p.2 && text("upscaler") == p.3 && text("upscaler_mode") == p.4
    })
}

/// Sets option `key` to its choice shown as `text`.
fn set_text(s: &mut State, key: &str, text: &str) {
    if let Some(o) = opt_of(s, key)
        && s.opts[o].env.is_none()
        && let Some(i) = s.opts[o].def.choices.iter().position(|c| c.text == text)
    {
        change(s, o, Some(i));
    }
}

/// Whether the menu is shown (mouse and keyboard lets the mouse go while it is).
pub fn is_open() -> bool {
    state().as_ref().is_some_and(|s| s.menu.open)
}

/// The menu's share of a poll of the input: `held`, the actions held now,
/// and whether anything at all is pressed. True if the title is to get no
/// input from this poll.
pub fn input(held: u32, anything: bool) -> bool {
    let mut guard = state();
    let Some(s) = guard.as_mut() else {
        return false;
    };
    let pressed = held & !s.menu.held;
    s.menu.held = held;
    if pressed & FIRST_PERSON != 0
        && let Some(o) = s.opts.iter().position(|o| o.def.target == Target::FirstPerson)
    {
        // Its choices are off, on.
        change(s, o, Some(usize::from(!crate::firstperson::on())));
        if s.menu.open {
            show(s);
        }
    }
    if pressed & TOGGLE != 0 {
        if s.menu.open {
            close(s);
        } else {
            s.menu.open = true;
            s.menu.swallow = false;
            show(s);
        }
        return true;
    }
    if !s.menu.open {
        if s.menu.swallow && anything {
            return true;
        }
        s.menu.swallow = false;
        return false;
    }
    let now = Instant::now();
    let mut act = pressed;
    match s.menu.repeat {
        _ if pressed & DIRECTIONS != 0 => {
            let d = pressed & DIRECTIONS;
            s.menu.repeat = Some((d & d.wrapping_neg(), now + REPEAT_AFTER));
        }
        Some((d, _)) if held & d == 0 => s.menu.repeat = None,
        Some((d, at)) if now >= at => {
            act |= d;
            s.menu.repeat = Some((d, now + REPEAT_EVERY));
        }
        _ => {}
    }
    if act != 0 {
        act_on(s, act);
        if s.menu.open {
            show(s);
        }
    }
    true
}

fn close(s: &mut State) {
    s.menu.open = false;
    s.menu.repeat = None;
    s.menu.note = None;
    s.menu.armed = None;
    s.menu.swallow = true;
    overlay::hide();
}

/// Writes the settings file again; true if it was written.
fn save_now(s: &mut State) -> bool {
    match save(&s.path, &s.file.text()) {
        Ok(()) => {
            s.menu.note = Some("Saved. Applies when VIvid starts the game".to_owned());
            true
        }
        Err(e) => {
            s.menu.note = Some(format!("Not saved ({e})"));
            false
        }
    }
}

/// Changes row `item` a step left or right, or applies it (Enter).
fn change_row(s: &mut State, item: Item, left: bool, enter: bool) {
    match item {
        Opt(key) => {
            let Some(o) = opt_of(s, key) else { return };
            match s.opts[o].def.env.filter(|_| s.opts[o].env.is_some()) {
                Some(var) => {
                    s.menu.note = Some(larp_core::i18n::format("menu.note.fixed_by_env", &[&var]));
                }
                None => {
                    let n = s.opts[o].def.choices.len() + 1;
                    let next = step(index(s.opts[o].wanted), n, left);
                    change(s, o, pick(next));
                }
            }
        }
        Env(row) => {
            let file = ini(row.var);
            if std::env::var(row.var).is_ok_and(|v| v != file) {
                s.menu.note = Some(larp_core::i18n::format("menu.note.fixed_by_env", &[&row.var]));
                return;
            }
            let now = row.choices.iter().position(|c| c.0 == file).unwrap_or(0);
            let next = step(now, row.choices.len(), left);
            keep(s, row.var, row.choices[next].0);
        }
        Console => {
            let next = step(console_now(), CONSOLES.len(), left);
            keep(s, larp_core::vivid_ini::CONSOLE, CONSOLES[next].0);
        }
        PanelMode => {
            let next = step(larp_gpu::overlay::perf::mode() as usize, PANEL_MODES.len(), left);
            larp_gpu::overlay::perf::set_mode(next as u32);
            keep(s, "LARP_PERF_OVERLAY", if next == 0 { "0" } else { "1" });
            if next > 0 {
                keep(s, "LARP_PANEL_SIZE", ["mini", "standard", "expanded"][next - 1]);
            }
        }
        PanelSize => {
            let next = step(panel_size_now(), PANEL_SIZES.len(), left);
            overlay::set_panel_scale(PANEL_SIZES[next].0);
            keep(s, "LARP_PANEL_SCALE", &PANEL_SIZES[next].0.to_string());
        }
        PanelCorner => {
            let next = step(overlay::panel_corner() as usize, CORNERS.len(), left);
            overlay::set_panel_corner(next as u32);
            keep(s, "LARP_PANEL_CORNER", &next.to_string());
        }
        PanelOpacity => {
            let opacity = PANEL_OPACITIES[step(panel_opacity_now(), PANEL_OPACITIES.len(), left)];
            overlay::set_panel_opacity(opacity);
            keep(s, "LARP_PANEL_OPACITY", &opacity.to_string());
        }
        PanelPart(part) => {
            let shown = !overlay::panel_shows(part);
            overlay::set_panel_shows(part, shown);
            keep(s, overlay::PANEL_PARTS[part].0, if shown { "" } else { "0" });
        }
        Tool(tool) if enter => run_tool(s, tool),
        Tool(_) | Untested => {}
    }
}

/// Runs `tool`; one that clears or resets asks for a second Enter first.
fn run_tool(s: &mut State, tool: Tool) {
    if tool != Tool::OpenFolder && s.menu.armed != Some(tool) {
        s.menu.armed = Some(tool);
        s.menu.note = Some("Press Enter again to confirm".to_owned());
        return;
    }
    s.menu.armed = None;
    match tool {
        Tool::OpenFolder => {
            s.menu.note = Some(match lifecycle::open_settings_folder() {
                Ok(()) => format!("Opened the folder of {}", s.path.display()),
                Err(e) => format!("Could not open the folder ({e})"),
            });
        }
        Tool::Reset => {
            for o in 0..s.opts.len() {
                if s.opts[o].env.is_none() {
                    change(s, o, None);
                }
            }
            for var in [
                TEXTURE_MAX.var,
                HEAP_DIRECT.var,
                KEPT_HOPELESS.var,
                ALIAS_POOL_RESIDENT.var,
                ALIAS_SHARE.var,
                ALIAS_SHORELINE.var,
                ALIAS_SHARE_EXACT.var,
                HEAP_GIVE_BACK.var,
                TEXTURE_HEAP.var,
                BUFFER_HEAP.var,
                KEPT_BY_HEAP.var,
                RELEASE_FIXES.var,
                PIPELINE_WAIT.var,
                PIPELINE_WORKERS.var,
                PIPELINE_DEDUP.var,
                AMD_ROOTSIG.var,
                SKIP_EMPTY_LISTS.var,
                FOLD_BARRIER_LISTS.var,
                SHADER_CFG_SIMPLIFY.var,
                SHADER_FOLD_DIAMONDS.var,
                SEND_AS_PREPARED.var,
                SEND_AS_PREPARED_PARTS.var,
                FOLD_SENDS.var,
                LIST_COUNT.var,
                RT_COUNTERS.var,
                RT_FAST_TRACE.var,
                HOST_RT.var,
                RT_BUILT_GUARD.var,
                RT_SKIP_UNBUILT.var,
                RT_BLAS_GUARD.var,
                RT_PIN_CHECK.var,
                RT_SKIN_CHECK.var,
                RT_BUILD_GUARD.var,
                RT_BUILD_BARRIER.var,
                RT_REHYDRATE_REUSE.var,
                RT_TOP_UPDATE.var,
                RT_ENTRY_DELAY.var,
                ALIAS_DISCARD.var,
                RT_TAIL_SAFE.var,
                RT_INDEX_CLAMP.var,
                ALIAS_KEEP.var,
                RT_POOL_BOUND.var,
                ALIAS_SHARE_MOST.var,
                ALIAS_OVERLAP_LIMIT.var,
                WARM_MANIFEST.var,
                USER_ZERO.var,
                HEAP_INDEX_APART.var,
                PLACE_LINE.var,
                THREAD_PRIORITY_CAP.var,
                DOF_DISCARD.var,
                FULL_PC_QUALITY.var,
                "LARP_CROWD_DENSITY",
                "LARP_TRAFFIC_DENSITY",
                AUTO_SETTINGS.var,
                larp_core::vivid_ini::CONSOLE,
                "LARP_PANEL_SCALE",
                "LARP_PANEL_CORNER",
                "LARP_PANEL_OPACITY",
            ] {
                keep(s, var, "");
            }
            for (part, (var, _, _)) in overlay::PANEL_PARTS.iter().enumerate() {
                keep(s, var, "");
                overlay::set_panel_shows(part, true);
            }
            overlay::set_panel_scale(1.0);
            overlay::set_panel_corner(0);
            overlay::set_panel_opacity(overlay::DEFAULT_PANEL_OPACITY);
            if s.menu.note.is_none() {
                s.menu.note = Some("Reset to defaults".to_owned());
            }
        }
        Tool::ClearShaders => {
            if save_now(s) {
                match lifecycle::clear_shaders_and_restart() {
                    Ok(()) => close(s),
                    Err(e) => s.menu.note = Some(format!("Could not clear the shaders ({e})")),
                }
            }
        }
    }
}

fn act_on(s: &mut State, act: u32) {
    let page = s.menu.page;
    let list = rows(s, page);
    let at = s.menu.cursor[page].min(list.len().saturating_sub(1));
    if !(s.menu.armed.is_some() && act & CONFIRM != 0) {
        s.menu.note = None;
        s.menu.armed = None;
    }
    if act & BACK != 0 {
        close(s);
        return;
    }
    if act & (PREV_PAGE | NEXT_PAGE) != 0 {
        s.menu.page = step(page, PAGES.len(), act & PREV_PAGE != 0);
        s.menu.focus = Focus::Page;
        return;
    }
    let left = act & LEFT != 0;
    match s.menu.focus {
        Focus::Preset => {
            if act & (LEFT | RIGHT) != 0 {
                let now = s.menu.preset.or_else(|| preset_now(s)).map_or(0, |p| p + 1);
                s.menu.preset = step(now, PRESETS.len() + 1, left).checked_sub(1);
            } else if act & CONFIRM != 0 {
                if let Some(p) = s.menu.preset.take() {
                    let (name, console, resolution, upscaler, mode) = PRESETS[p];
                    keep(s, larp_core::vivid_ini::CONSOLE, console);
                    set_text(s, "resolution", resolution);
                    set_text(s, "upscaler", upscaler);
                    set_text(s, "upscaler_mode", mode);
                    if s.menu.note.is_none() {
                        s.menu.note = Some(format!("{name}: console and output apply at the next start"));
                    }
                }
            } else if act & DOWN != 0 {
                s.menu.focus = Focus::Page;
            } else if act & UP != 0 {
                s.menu.focus = Focus::Button(2);
            }
        }
        Focus::Page => {
            if act & (LEFT | RIGHT) != 0 {
                s.menu.page = step(page, PAGES.len(), left);
            } else if act & DOWN != 0 {
                s.menu.focus = if list.is_empty() { Focus::Button(0) } else { Focus::Row };
                s.menu.cursor[page] = 0;
            } else if act & UP != 0 {
                s.menu.focus = Focus::Preset;
            }
        }
        Focus::Row => {
            let Some(&item) = list.get(at) else {
                s.menu.focus = Focus::Page;
                return;
            };
            if act & UP != 0 {
                if at == 0 {
                    s.menu.focus = Focus::Page;
                } else {
                    s.menu.cursor[page] = at - 1;
                }
            } else if act & DOWN != 0 {
                if at + 1 >= list.len() {
                    s.menu.focus = Focus::Button(0);
                } else {
                    s.menu.cursor[page] = at + 1;
                }
            } else if act & (LEFT | RIGHT | CONFIRM) != 0 {
                change_row(s, item, left, act & CONFIRM != 0);
                if !s.menu.open {
                    return;
                }
            }
        }
        Focus::Button(b) => {
            if act & (LEFT | RIGHT) != 0 {
                s.menu.focus = Focus::Button(b ^ 1);
            } else if act & UP != 0 {
                s.menu.focus = match b {
                    2 | 3 => Focus::Button(b - 2),
                    _ if list.is_empty() => Focus::Page,
                    _ => {
                        s.menu.cursor[page] = list.len() - 1;
                        Focus::Row
                    }
                };
            } else if act & DOWN != 0 {
                s.menu.focus = if b < 2 { Focus::Button(b + 2) } else { Focus::Preset };
            } else if act & CONFIRM != 0 {
                match b {
                    0 => close(s),
                    1 => {
                        save_now(s);
                    }
                    2 => {
                        if save_now(s) {
                            close(s);
                            lifecycle::restart_game();
                        }
                    }
                    _ => {
                        if save_now(s) {
                            close(s);
                            lifecycle::close_game();
                        }
                    }
                }
                if !s.menu.open {
                    return;
                }
            }
        }
    }
    // The cursor's row stays in view.
    let page = s.menu.page;
    let at = s.menu.cursor[page];
    let top = &mut s.menu.top[page];
    if at < *top {
        *top = at;
    } else if at >= *top + VISIBLE {
        *top = at + 1 - VISIBLE;
    }
}

/// The file's value of option `o` becomes `to`: written to the file at
/// once, and given to the title at once or at the next start.
fn change(s: &mut State, o: usize, to: Pick) {
    let opt = &mut s.opts[o];
    if opt.wanted == to {
        return;
    }
    let (was, def) = (opt.text(opt.wanted), opt.def);
    opt.wanted = to;
    let text = to.map_or("default", |i| def.choices[i].text);
    s.file.set(def.key, text, def.page);
    let saved = match save(&s.path, &s.file.text()) {
        Ok(()) => format!("written to {}", s.path.display()),
        Err(e) => format!("not written to {} ({e})", s.path.display()),
    };
    let opt = &mut s.opts[o];
    let when = match opt.when(s.live) {
        w @ (When::Now | When::Reset) if !def.target.in_block() => {
            opt.running = to;
            super::ours(def.target, to.map(|i| def.choices[i].value));
            if w == When::Now { "at once, by the layer" } else { "at the title's frame reset, which the layer asks for" }
                .to_owned()
        }
        w @ (When::Now | When::Reset) => {
            opt.queued = Some(to);
            QUEUED.store(true, std::sync::atomic::Ordering::Release);
            if w == When::Now { "at once" } else { "at once, by the title's frame reset" }.to_owned()
        }
        When::Start(why) => format!("at the next start ({why})"),
    };
    println!(
        "settings       menu: {} {} -> {}, {when}; {saved}",
        def.key,
        was,
        opt.text(to)
    );
    if def.target == Target::Upscaler
        && s.live
        && let Some(taa) = s.opts.iter_mut().find(|opt| opt.def.key == "taa")
        && taa.wanted.is_none()
        && taa.running.is_none()
        && taa.env.is_none()
    {
        taa.queued = Some(None);
        QUEUED.store(true, std::sync::atomic::Ordering::Release);
    }
}

/// Words / characters of `text` in lines of at most `width` display columns.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = vec![String::new()];
    let mut col = 0usize;
    let mut is_first_word = true;
    for word in text.split_whitespace() {
        let word_w = larp_core::i18n::display_width(word);
        let need_space = usize::from(!is_first_word && col > 0);
        if col > 0 && col + need_space + word_w <= width {
            let line = lines.last_mut().expect("one line at least");
            if need_space > 0 {
                line.push(' ');
                col += 1;
            }
            line.push_str(word);
            col += word_w;
        } else if word_w <= width {
            if col > 0 {
                lines.push(String::new());
            }
            let line = lines.last_mut().expect("one line at least");
            line.push_str(word);
            col = word_w;
        } else {
            // Long CJK run or unspaced token: break on char boundaries by display width.
            if col > 0 && need_space > 0 {
                let first_cw = word.chars().next().map_or(1, larp_core::i18n::char_width);
                if col + 1 + first_cw <= width {
                    lines.last_mut().expect("one line at least").push(' ');
                    col += 1;
                } else {
                    lines.push(String::new());
                    col = 0;
                }
            }
            for ch in word.chars() {
                let cw = larp_core::i18n::char_width(ch);
                if col > 0 && col + cw > width {
                    lines.push(String::new());
                    col = 0;
                }
                lines.last_mut().expect("one line at least").push(ch);
                col += cw;
            }
        }
        is_first_word = false;
    }
    lines
}

fn setting_label(def: &larp_game::settings::Setting) -> &str {
    let key = format!("setting.{}.label", def.key);
    larp_core::i18n::lookup(&key).unwrap_or(def.label)
}

fn setting_about(def: &larp_game::settings::Setting) -> &str {
    let key = format!("setting.{}.about", def.key);
    larp_core::i18n::lookup(&key).unwrap_or(def.about)
}

/// What a row shows: label, value (none for a tool), the value's colour (a
/// tool's label colour), whether it applies at once, and its help.
struct View {
    label: String,
    value: Option<String>,
    colour: u32,
    live: bool,
    help: String,
}

/// The colour of a value: Off grey, On yellow, others white.
fn value_colour(text: &str) -> u32 {
    let lower = text.to_lowercase();
    if lower == "off" || lower.ends_with("(off)") {
        colour::OFF
    } else if lower == "on" || lower.ends_with("(on)") {
        colour::STEP1
    } else {
        colour::TEXT
    }
}

const NEXT_START: &str = "Applies at the next start.";

/// A row with a value.
fn plain(label: &str, value: String, live: bool, help: String) -> View {
    View { colour: value_colour(&value), label: label.to_owned(), value: Some(value), live, help }
}

fn view(s: &State, item: Item) -> View {
    match item {
        Opt(key) => {
            let Some(o) = opt_of(s, key) else {
                return plain(key, String::new(), false, String::new());
            };
            let o = &s.opts[o];
            let (shown, colour) = match &o.env {
                Some((t, _)) => (format!("{t} (env)"), colour::OFF),
                None => {
                    let t = o.display_text(o.wanted);
                    let c = value_colour(&t);
                    (t, c)
                }
            };
            let when = match (&o.env, o.def.env) {
                (Some((t, _)), Some(var)) => larp_core::i18n::format("menu.effect.env", &[&var, t]),
                _ => file::when_localized(o.when(s.live)),
            };
            View {
                label: setting_label(o.def).to_owned(),
                value: Some(shown),
                colour,
                live: o.env.is_none() && matches!(o.when(s.live), When::Now | When::Reset),
                help: format!("{} {when}", setting_about(o.def)),
            }
        }
        Env(row) => {
            let file = ini(row.var);
            match std::env::var(row.var).ok().filter(|v| *v != file) {
                Some(v) => View {
                    label: row.label.to_owned(),
                    value: Some(format!("{v} (env)")),
                    colour: colour::OFF,
                    live: false,
                    help: format!("{} Set by {} in the environment.", row.help, row.var),
                },
                None => {
                    let shown = row.choices.iter().find(|c| c.0 == file).map_or(file.as_str(), |c| c.1);
                    plain(row.label, shown.to_owned(), false, format!("{} {NEXT_START}", row.help))
                }
            }
        }
        Console => plain(
            "Console",
            CONSOLES[console_now()].1.to_owned(),
            false,
            format!("Choose the console the game sees and its memory limits. {NEXT_START}"),
        ),
        PanelMode => plain(
            "Panel mode",
            PANEL_MODES[larp_gpu::overlay::perf::mode() as usize % PANEL_MODES.len()].to_owned(),
            true,
            "Choose the stats panel mode. F3 cycles modes in the game.".to_owned(),
        ),
        PanelSize => plain(
            "Panel size",
            PANEL_SIZES[panel_size_now()].1.to_owned(),
            true,
            "Auto is 1x at 1080p and follows the output height; the others scale it.".to_owned(),
        ),
        PanelOpacity => {
            let opacity = overlay::panel_opacity();
            let value = if opacity == overlay::DEFAULT_PANEL_OPACITY {
                format!("Default ({opacity}%)")
            } else {
                format!("{opacity}%")
            };
            plain(
                "Background opacity",
                value,
                true,
                "Set how much of the game shows through the stats panel background.".to_owned(),
            )
        }
        PanelCorner => plain(
            "Stats panel corner",
            CORNERS[overlay::panel_corner() as usize % CORNERS.len()].to_owned(),
            true,
            "Place the stats panel in the chosen corner of the game window.".to_owned(),
        ),
        PanelPart(part) => {
            let (_, label, help) = overlay::PANEL_PARTS[part];
            let shown = if overlay::panel_shows(part) { "On" } else { "Off" };
            plain(label, shown.to_owned(), true, help.to_owned())
        }
        Tool(tool) => {
            let (label, colour, help) = match tool {
                Tool::OpenFolder => (
                    "Open settings folder",
                    colour::STEP1,
                    format!("Open the folder of the settings file: {}", s.path.display()),
                ),
                Tool::Reset => (
                    "Reset to defaults",
                    colour::STEP4,
                    "Set every option back to its default. Press Enter twice to confirm.".to_owned(),
                ),
                Tool::ClearShaders => (
                    "Clear shaders and restart",
                    colour::STEP4,
                    "Save and restart with an empty translated-shader cache (the old one is set aside). \
                     Press Enter twice to confirm."
                        .to_owned(),
                ),
            };
            View { label: label.to_owned(), value: None, colour, live: false, help }
        }
        Untested => plain("", String::new(), false, String::new()),
    }
}

/// The menu as it stands, drawn from the next present.
fn show(s: &State) {
    let page = s.menu.page;
    let list = rows(s, page);
    let at = s.menu.cursor[page].min(list.len().saturating_sub(1));
    let top = s.menu.top[page];
    let focus = s.menu.focus;
    let mut v = Values::default();
    let text = |v: &mut Values, id: &'static str, t: String, c: Option<u32>| v.texts.push((id, t, c));

    // The preset chip.
    let preset = match s.menu.preset {
        Some(p) => PRESETS[p].0,
        None => preset_now(s).map_or("Custom", |p| PRESETS[p].0),
    };
    text(&mut v, "preset_value", preset.to_owned(), None);
    if focus == Focus::Preset {
        v.fills.push(("preset", 0x141414));
        text(&mut v, "preset_hint", "\u{2039} \u{203a}  ENTER APPLIES".to_owned(), None);
    } else {
        v.hidden.push("preset_frame");
        text(&mut v, "preset_hint", "\u{2039} \u{203a}".to_owned(), None);
    }

    // The page header.
    text(&mut v, "page_title", PAGES[page].0.to_owned(), None);
    text(&mut v, "page_count", format!("{}/{}", page + 1, PAGES.len()), None);
    v.strips.push((
        "page_strip",
        (0..PAGES.len()).map(|i| Some(if i == page { colour::STEP4 } else { colour::CELL_OFF })).collect(),
    ));
    if focus != Focus::Page {
        v.hidden.extend(["page_focus", "page_focus_bar"]);
    }

    // The rows.
    for (slot, ids) in SETTINGS_ROWS.iter().enumerate() {
        let [focus_id, bar, label, action, enter, live_sq, live, value] = *ids;
        let Some(&item) = list.get(top + slot) else {
            v.hidden.extend([focus_id, bar, label, action, enter, live_sq, live, value]);
            continue;
        };
        let row = view(s, item);
        let focused = focus == Focus::Row && top + slot == at;
        if !focused {
            v.hidden.extend([focus_id, bar]);
        }
        match row.value {
            Some(shown) => {
                v.hidden.extend([action, enter]);
                let label_c = if focused || row.colour != colour::OFF { colour::TEXT } else { colour::KEY };
                text(&mut v, label, row.label, Some(label_c));
                text(&mut v, value, format!("\u{2039} {shown} \u{203a}"), Some(row.colour));
                if !row.live {
                    v.hidden.extend([live_sq, live]);
                }
            }
            None => {
                v.hidden.extend([label, value, live_sq, live]);
                text(&mut v, action, row.label, Some(row.colour));
                if !focused {
                    v.hidden.push(enter);
                }
            }
        }
    }
    let below = list.len().saturating_sub(top + VISIBLE);
    let hint = if below > 0 {
        format!("\u{25bc} {below} more")
    } else if top > 0 {
        format!("\u{25b2} {top} more")
    } else {
        String::new()
    };
    text(&mut v, "more_hint", hint, None);

    // The buttons.
    let buttons = [
        ("btn0", "btn0_frame", "btn0_text", "Close", colour::TEXT),
        ("btn1", "btn1_frame", "btn1_text", "Save for next start", colour::STEP1),
        ("btn2", "btn2_frame", "btn2_text", "Save and restart now", colour::STEP3),
        ("btn3", "btn3_frame", "btn3_text", "Save and close game", colour::STEP3),
    ];
    for (b, (bg, frame, label, name, c)) in buttons.into_iter().enumerate() {
        text(&mut v, label, name.to_owned(), Some(c));
        if focus == Focus::Button(b) {
            v.fills.push((bg, 0x141414));
        } else {
            v.hidden.push(frame);
        }
    }

    // Help: the focused item's.
    let help = match focus {
        Focus::Row => list.get(at).map(|&i| view(s, i).help).unwrap_or_default(),
        Focus::Preset => "Set the console, output, upscaler and its mode together: Ultra performance \
                          (most FPS) up to Ultra. Enter applies it. Console and output apply at the next start."
            .to_owned(),
        Focus::Page => "Use Left or Right to switch pages.".to_owned(),
        Focus::Button(0) => "Return to the game. Changes are kept as they are made.".to_owned(),
        Focus::Button(1) => "Write the settings file for the next start.".to_owned(),
        Focus::Button(2) => "Save and start the game again with the same launch options.".to_owned(),
        Focus::Button(_) => "Save, then suspend and close the game.".to_owned(),
    };
    let mut lines = wrap(&help, HELP_COLUMNS);
    if lines.len() > HELP_ROWS {
        lines.truncate(HELP_ROWS);
        let last = &mut lines[HELP_ROWS - 1];
        while larp_core::i18n::display_width(last) + 3 > HELP_COLUMNS {
            last.pop();
        }
        last.push_str("...");
    }
    lines.resize(HELP_ROWS, String::new());
    for (id, line) in ["help0", "help1", "help2"].into_iter().zip(lines) {
        text(&mut v, id, line, None);
    }
    let selected = match (focus, list.get(at)) {
        (Focus::Row, Some(&Opt(k))) => opt_of(s, k).map(|o| &s.opts[o]),
        _ => None,
    };
    let status = match (&s.menu.note, selected) {
        (Some(note), _) => note.clone(),
        (None, Some(o)) if s.manager.is_none() && o.def.target.in_block() => {
            larp_core::i18n::text("menu.status.no_hooks").to_owned()
        }
        (None, Some(o)) if o.wanted != o.running && !matches!(o.when(s.live), When::Now | When::Reset) => {
            larp_core::i18n::format("menu.status.this_run", &[&o.display_text(o.running)])
        }
        (None, Some(o)) => super::ours_status(o.def.target),
        _ => String::new(),
    };
    text(&mut v, "status", status, None);
    overlay::show_vivid_menu(Drawing { size: Size::Settings, values: v });
}

/// What the mouse did over the window, for [`mouse`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pointer {
    Move,
    Left,
    Right,
    /// The wheel, in notches: up positive.
    Wheel(i32),
}

/// What a point of the menu's layout is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hit {
    Preset { apply: bool },
    Page,
    Row(usize),
    Button(usize),
}

/// The part of the menu at layout point (`x`, `y`), as the design lays it
/// out (`docs/panel-v2/spec/settings_tools_page.json`).
fn hit(x: f32, y: f32) -> Option<Hit> {
    if !(16.0..424.0).contains(&x) {
        return None;
    }
    match y {
        y if (82.0..110.0).contains(&y) => Some(Hit::Preset { apply: x >= 296.0 }),
        y if (122.0..156.0).contains(&y) => Some(Hit::Page),
        y if (162.0..162.0 + 24.0 * VISIBLE as f32).contains(&y) => Some(Hit::Row(((y - 162.0) / 24.0) as usize)),
        y if (528.0..554.0).contains(&y) => Some(Hit::Button(usize::from(x >= 224.0))),
        y if (562.0..588.0).contains(&y) => Some(Hit::Button(2 + usize::from(x >= 224.0))),
        _ => None,
    }
}

/// The mouse over the window while the menu is open, as the earlier VIvid
/// menu took it: moving focuses what is under it, a left click steps a
/// value on (back on the left half of the value), presses a button or runs
/// a tool, a right click steps a value back, the wheel scrolls the rows.
/// `client` is the window's client size, `point` the mouse in it. True if
/// the menu is open (the title then gets none of it).
pub fn mouse(client: (u32, u32), point: (i32, i32), what: Pointer) -> bool {
    let mut guard = state();
    let Some(s) = guard.as_mut() else {
        return false;
    };
    if !s.menu.open {
        return false;
    }
    let page = s.menu.page;
    let count = rows(s, page).len();
    if let Pointer::Wheel(notches) = what {
        if count > 0 {
            let at = s.menu.cursor[page] as i64 - 3 * i64::from(notches.signum());
            s.menu.cursor[page] = at.clamp(0, count as i64 - 1) as usize;
            s.menu.focus = Focus::Row;
            act_on(s, 0);
            show(s);
        }
        return true;
    }
    let Some((x, y)) = overlay::menu_point(client, point) else {
        return true;
    };
    let Some(target) = hit(x, y) else {
        return true;
    };
    let before = (s.menu.focus, s.menu.cursor[page]);
    let row = match target {
        Hit::Preset { .. } => {
            s.menu.focus = Focus::Preset;
            None
        }
        Hit::Page => {
            s.menu.focus = Focus::Page;
            None
        }
        Hit::Row(slot) => {
            let at = s.menu.top[page] + slot;
            if at >= count {
                return true;
            }
            s.menu.focus = Focus::Row;
            s.menu.cursor[page] = at;
            Some(at)
        }
        Hit::Button(b) => {
            s.menu.focus = Focus::Button(b);
            None
        }
    };
    let act = match (what, target) {
        (Pointer::Move, _) | (Pointer::Wheel(_), _) => 0,
        (Pointer::Left, Hit::Preset { apply: true }) | (Pointer::Left, Hit::Button(_)) => CONFIRM,
        (Pointer::Left, Hit::Row(_)) if row.is_some_and(|at| matches!(rows(s, page)[at], Tool(_))) => CONFIRM,
        (Pointer::Left, Hit::Row(_) | Hit::Page | Hit::Preset { .. }) if (248.0..330.0).contains(&x) => LEFT,
        (Pointer::Left, _) => RIGHT,
        (Pointer::Right, Hit::Button(_)) => 0,
        (Pointer::Right, _) => LEFT,
    };
    if act != 0 {
        act_on(s, act);
        if s.menu.open {
            show(s);
        }
    } else if (s.menu.focus, s.menu.cursor[page]) != before {
        show(s);
    }
    true
}
