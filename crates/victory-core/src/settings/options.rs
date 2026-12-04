//! The additional settings the menu persists. The launch readers own the defaults.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OptionRow {
    pub key: &'static str,
    pub label: &'static str,
    pub help: &'static str,
    pub choices: &'static [(&'static str, &'static str)],
    pub default: &'static str,
    pub live: bool,
}

const TOGGLE: &[(&str, &str)] = &[("", "NOT SET"), ("0", "OFF"), ("1", "ON")];
const LIVE: &[(&str, &str)] = &[("0", "HIDDEN"), ("1", "SHOWN")];

macro_rules! options {
    ($($name:ident, $key:literal, $label:literal, $help:literal, $choices:expr, $default:literal, $live:literal;)*) => {
        $(pub const $name: OptionRow = OptionRow {
            key: $key, label: $label, help: $help, choices: $choices, default: $default, live: $live,
        };)*

        pub const ALL: &[OptionRow] = &[$($name),*];
    };
}

options! {
    RAYS, "VICTORY_BVH_BUILDER", "Ray tracing", "Build ray-tracing structures for the title. This can substantially increase GPU and memory load.", TOGGLE, "", false;
    AMBIENT, "VICTORY_AMBIENT", "Light estimate", "Scale the estimated indoor light. Default follows the profile's lighting settings.", &[("", "DEFAULT"), ("0", "OFF"), ("0.5", "50%"), ("0.8", "80%"), ("1", "100%"), ("1.25", "125%")], "", false;
    AMBIENT_FALLBACK, "KLBF_AMBIENT_EST", "Estimated light default", "Use the full estimate when Light estimate is set to Default.", TOGGLE, "", false;
    AMBIENT_SHADE, "VICTORY_AMBIENT_SHADE", "Contact shadows", "Change the estimated light at creases and contact surfaces.", &[("", "DEFAULT"), ("0,0.6", "OFF"), ("0.5,0.6", "SOFT"), ("1,0.6", "STRONG")], "", false;
    AMBIENT_DARKS, "VICTORY_AMBIENT_DARKS", "Occluded light", "Reduce estimated light in dark or occluded areas.", TOGGLE, "", false;
    PROBES, "VICTORY_PROBE_RAYS", "Probe fallback", "Read empty ray structures for lighting when the ray builder is off.", TOGGLE, "", false;
    AMBIENT_AIR, "VICTORY_AMBIENT_AIR", "Fog light cap", "Limit indoor fog lighting to a multiple of the estimated local light.", &[("", "DEFAULT"), ("0", "PROFILE"), ("1", "1.0x"), ("1.5", "1.5x"), ("2", "2.0x")], "", false;
    AMBIENT_SATURATION, "VICTORY_AMBIENT_SATURATION", "Estimate saturation", "Choose how much colour the estimated light retains.", &[("", "DEFAULT"), ("0", "GRAY"), ("0.4", "40%"), ("0.7", "70%"), ("1", "100%")], "", false;
    EYE_FIX, "KLBF_EYES_FIX", "Eye fix", "Limit excess light around eyes and correct selected reflection passes.", TOGGLE, "", false;
    SKIP_BACK, "VICTORY_SKIP_WC_BACK", "Skip large copy-backs", "Keep eligible large write-combining buffers on the GPU instead of fetching them back.", TOGGLE, "", false;
    EXACT_BACK, "VICTORY_EXACT_BACK", "Copy changed bytes", "Copy only changed GPU writes back to title memory when supported.", TOGGLE, "", false;
    INPLACE, "VICTORY_INPLACE", "Direct memory reads", "Let the GPU use suitable title memory in place. The Buffers mode is incompatible with late waits.", &[("", "NOT SET"), ("0", "OFF"), ("1", "WINDOWS"), ("2", "BUFFERS")], "", false;
    VRAM_RECLAIM, "VICTORY_VRAM_RAW_PCT", "VRAM reclaim target", "Reclaim idle copies when raw VRAM use crosses this share of the Windows budget.", &[("", "OFF"), ("85", "85%"), ("90", "90%"), ("95", "95%"), ("99", "99%")], "", false;
    SOFT_VIEWS, "VICTORY_SOFT_VIEWS", "Soft views", "Defer creating views for eligible GPU mapping copies until they are touched.", &[("", "NOT SET"), ("0", "OFF"), ("copies", "COPIES"), ("verify", "VERIFY")], "", false;
    TEXTURE_NO_WAIT, "VICTORY_TEXTURE_NO_WAIT", "Skip texture waits", "Skip waiting for title memory to hold still before refreshing textures.", TOGGLE, "", false;
    TEX_CAP, "KLBF_TEX_CAP", "Texture quality", "Limit the largest streamed texture levels. Auto lowers the cap as video memory fills.", &[("", "DEFAULT"), ("0", "FULL"), ("1", "AUTO"), ("4096", "4096 PX"), ("2048", "2048 PX"), ("1024", "1024 PX"), ("512", "512 PX")], "", false;
    TARGET_ROOM, "VICTORY_CARD_ROOM_FOR_TARGETS_MB", "Render target reserve", "Reserve this much video memory for render targets that have yet to be allocated.", &[("", "DEFAULT"), ("0", "OFF"), ("512", "512 MIB"), ("1024", "1024 MIB"), ("1536", "1536 MIB"), ("2048", "2048 MIB"), ("3072", "3072 MIB")], "", false;
    BORDERLESS, "KLBF_BORDERLESS", "Borderless fullscreen", "Start in borderless fullscreen. Alt+Enter switches modes during play.", TOGGLE, "", false;
    ONE_PAD, "VICTORY_ONE_PAD", "Controller devices", "Combine host controllers into one device, or let the title see each controller.", &[("", "DEFAULT"), ("1", "ONE PAD"), ("0", "SEPARATE")], "", false;
    RUMBLE, "KLBF_RUMBLE", "Controller rumble", "Allow the title to send vibration to the controller.", TOGGLE, "", false;
    THIN, "VICTORY_THIN", "Threaded list recording", "Record command lists for worker threads to translate.", TOGGLE, "", false;
    EARLY_DEPTH, "VICTORY_EARLY_DEPTH", "Early depth tests", "Let eligible shaders test depth before running their full work.", TOGGLE, "", false;
    PIPE_WAIT, "VICTORY_PIPELINE_WAIT_MS", "Pipeline wait per frame", "Set the shared time budget for waiting for pipelines each rendered frame.", &[("", "DEFAULT"), ("0", "0 MS"), ("20", "20 MS"), ("80", "80 MS"), ("250", "250 MS"), ("500", "500 MS"), ("1000", "1000 MS")], "", false;
    SCREEN_WAIT, "VICTORY_SCREEN_WAIT_MS", "Screen pass wait", "Give screen passes their own wait budget. Zero uses the normal pipeline budget.", &[("", "DEFAULT"), ("0", "SHARED"), ("500", "500 MS"), ("1000", "1 S"), ("5000", "5 S"), ("10000", "10 S")], "", false;
    WAIT_CAP, "VICTORY_PIPELINE_WAIT_CAP_MS", "Total wait per pipeline", "Stop waiting for an unfinished pipeline after this much total time across frames.", &[("", "DEFAULT"), ("0", "NO CAP"), ("500", "500 MS"), ("1000", "1 S"), ("2500", "2.5 S"), ("5000", "5 S"), ("10000", "10 S")], "", false;
    PRIORITY, "KLBF_PRIORITY", "High process priority", "Run the process and selected frame-critical threads at higher priority.", TOGGLE, "", false;
    SMALL_CULL, "VICTORY_SMALL_CULL", "Small object culling", "Raise the threshold to cull more small objects. The title's threshold is 1.0.", &[("", "DEFAULT"), ("0.25", "0.25"), ("0.5", "0.5"), ("1", "1.0"), ("2", "2.0"), ("4", "4.0"), ("8", "8.0"), ("16", "16.0")], "", false;
    JOIN_COPIES, "VICTORY_JOIN_COPIES", "Join copy steps", "Group adjacent compatible copies into one submission step.", TOGGLE, "", false;
    REFRESH_ONCE, "VICTORY_REFRESH_ONCE", "Reuse fresh copies", "Skip a repeated refresh of a range that is already current within a submission.", TOGGLE, "", false;
    ASYNC_SUBMIT, "VICTORY_ASYNC_SUBMIT", "Async submission", "Send eligible GPU work through the submission thread.", TOGGLE, "", false;
    KEEP_SNAPSHOTS, "VICTORY_KEEP_SNAPSHOTS", "Keep copy snapshots", "Reuse snapshots of eligible ranges between submissions.", TOGGLE, "", false;
    PORT_CONSTANTS, "VICTORY_PORT_CONSTANTS", "Contiguous constants", "Use the measured path for contiguous graphics constants.", TOGGLE, "", false;
    MESH_ONE_DIM, "VICTORY_MESH_ONE_DIM", "One-dimensional mesh", "Use the measured one-dimensional mesh dispatch path where supported.", TOGGLE, "", false;
    POOL_DISCARD, "VICTORY_POOL_DISCARD", "Discard idle pool pages", "Release eligible unmapped pool pages under memory pressure.", TOGGLE, "", false;
    POOL_TRIM, "VICTORY_POOL_TRIM", "Trim empty texture pools", "Return empty GPU texture blocks under budget pressure.", TOGGLE, "", false;
    POOL_CAP, "VICTORY_POOL_CAP", "Cap pool growth", "Limit new texture pool blocks when raw video memory use is high.", TOGGLE, "", false;
    COPY_DEST_KEEP, "VICTORY_COPY_DEST_KEEP", "Preserve GPU copies", "Keep a GPU-written texture when a delayed CPU upload would overwrite it.", TOGGLE, "", false;
    TABLE_MEMO, "VICTORY_TABLE_MEMO", "Reuse descriptor work", "Skip repeated descriptor work when its inputs are still current.", TOGGLE, "", false;
    ALIAS_EXACT, "VICTORY_LIST_ALIAS_EXACT", "Check aliased textures", "Keep exact texture alias checks when reusing descriptor tables.", TOGGLE, "", false;
    MAP_LOCK, "VICTORY_MAP_LOCK_FINE", "Fine mapping locks", "Make a memory reader wait only for changes in the range it uses.", TOGGLE, "", false;
    WIDE_BACK, "VICTORY_WIDE_BACK", "Wide copy-back", "Combine compatible copy-back work across multiple ranges.", TOGGLE, "", false;
    WIDE_MERGE, "VICTORY_WIDE_MERGE", "Wide upload merges", "Group compatible uploads over wider ranges.", TOGGLE, "", false;
    QUEUE2, "VICTORY_QUEUE2", "Separate copy queue", "Route eligible transfer work through the second queue.", TOGGLE, "", false;
    INDIRECT_WINDOW, "VICTORY_INDIRECT_WINDOW", "Indirect buffer window", "Use a mapped window for eligible indirect arguments.", TOGGLE, "", false;
    WIDE_TEXTURES, "VICTORY_WIDE_TEXTURES", "Wide texture uploads", "Use the wide path for compatible texture uploads.", TOGGLE, "", false;
    RELAY_COPY, "VICTORY_RELAY_COPY", "Relay GPU copies", "Put eligible copy steps through the GPU submission relay.", TOGGLE, "", false;
    LEVELS_ON_DEMAND, "VICTORY_LEVELS_ON_DEMAND", "Texture levels on demand", "Bring individual texture levels in when they are needed.", TOGGLE, "", false;
    PARTIAL_DELTA, "VICTORY_PARTIAL_DELTA", "Partial memory deltas", "Restrict eligible memory refreshes to updated portions.", TOGGLE, "", false;
    BAKE_DELTA, "VICTORY_BAKE_DELTA", "Bake changed textures", "Skip eligible texture bakes when their source bytes did not change.", TOGGLE, "", false;
    PLANE_NOW, "VICTORY_PLANE_NOW", "Immediate depth plane", "Record eligible depth-plane updates immediately.", TOGGLE, "", false;
    POOL_CLASSES, "VICTORY_POOL_CLASSES", "Texture pool classes", "Keep texture allocations in separate block classes.", TOGGLE, "", false;
    UPLOAD_AHEAD, "VICTORY_UPLOAD_AHEAD", "Prefetch texture uploads", "Prepare eligible texture uploads before a draw needs them.", TOGGLE, "", false;
    CARD_REHASH, "VICTORY_CARD_REHASH_RUNS", "Group buffer hashes", "Hash eligible ranges together when checking GPU buffer contents.", TOGGLE, "", false;
    SHOW_AFTER, "VICTORY_SHOW_AFTER", "Show textures after upload", "Wait until the GPU upload finishes before displaying a new texture.", TOGGLE, "", false;
    FRAME_LOG, "VICTORY_FRAME_LOG", "Frame timing log", "Write detailed frame timing counters to the run log.", TOGGLE, "", false;
    CARD_METER, "VICTORY_CARD_METER", "GPU timing meter", "Measure card busy and idle times for the panel and timing logs.", TOGGLE, "", false;
    PIPELINE_BOOK, "VICTORY_PIPELINE_BOOK", "Record known pipelines", "Record pipelines requested during play so the preload tool can build them later.", TOGGLE, "", false;
    CARD_STEPS, "VICTORY_CARD_STEPS", "GPU submission steps", "Move eligible constant uploads and optionally buffer copies into GPU submission steps.", &[("", "DEFAULT"), ("0", "OFF"), ("1", "UPLOADS"), ("2", "UPLOADS + COPIES")], "", false;
    INDIRECT_BATCH, "VICTORY_INDIRECT_BATCH", "Batch indirect draws", "Group indirect argument clamps by batch. Extended keeps batches across eligible dispatches.", &[("", "DEFAULT"), ("0", "OFF"), ("1", "ON"), ("2", "EXTENDED")], "", false;
    LATE_WAIT_LISTS, "VICTORY_LATE_WAIT_LISTS", "In-flight host lists", "Set how many host lists can remain in flight before late waits settle them.", &[("", "DEFAULT"), ("128", "128"), ("256", "256"), ("512", "512"), ("1024", "1024")], "", false;
    BAKE_TEXTURE_WAIT, "VICTORY_BAKE_TEXTURES_MS", "Bake texture wait", "Set the texture upload wait budget before decoration bakes.", &[("", "DEFAULT"), ("0", "OFF"), ("500", "0.5 S"), ("1500", "1.5 S"), ("5000", "5 S"), ("10000", "10 S")], "", false;
    RELAY, "VICTORY_RELAY", "GPU submission relay", "Overlap title submissions. Stage 2 uses the narrower dependency waits.", &[("", "DEFAULT"), ("0", "OFF"), ("1", "STAGE 1"), ("2", "STAGE 2")], "", false;
    CARD_AWAKE, "VICTORY_CARD_AWAKE", "Keep GPU clocks awake", "Keep GPU clocks up between submissions. This can increase power use.", TOGGLE, "", false;
    LIMIT_HINT, "VICTORY_SETTINGS_LIMIT_HINT", "FPS limit hint", "Show the estimated CPU or GPU limit at the top of the menu.", LIVE, "1", true;
    CAPTION_FPS, "VICTORY_SETTINGS_CAPTION_FPS", "FPS in window title", "Choose when the window title shows frame-rate statistics.", &[("", "AUTO"), ("0", "HIDDEN"), ("1", "SHOWN")], "", true;
    PANEL_CORNER, "VICTORY_SETTINGS_PANEL_CORNER", "Stats panel corner", "Place the stats panel in the chosen corner of the game window.", &[("0", "TOP LEFT"), ("1", "TOP RIGHT"), ("2", "BOTTOM LEFT"), ("3", "BOTTOM RIGHT")], "0", true;
    PANEL_ALPHA, "VICTORY_SETTINGS_PANEL_ALPHA", "Background opacity", "Set the opacity behind the stats. Text and indicators keep their own colours.", &[("", "DEFAULT"), ("0", "0%"), ("25", "25%"), ("50", "50%"), ("75", "75%")], "", true;
    PANEL_FPS, "VICTORY_SETTINGS_PANEL_FPS", "FPS and frame time", "Show FPS, the 1% low, and average frame time.", LIVE, "1", true;
    PANEL_LOAD, "VICTORY_SETTINGS_PANEL_LOAD", "CPU and GPU load", "Show CPU and GPU use, plus prepare and idle time.", LIVE, "1", true;
    PANEL_MEMORY, "VICTORY_SETTINGS_PANEL_MEMORY", "VRAM and RAM", "Show memory use and the video memory pressure bar.", LIVE, "1", true;
    PANEL_PROFILE, "VICTORY_SETTINGS_PANEL_PROFILE", "Active profile", "Show console, render and output sizes, ray tracing, frame generation, and stutters.", LIVE, "1", true;
    PANEL_GRAPH, "VICTORY_SETTINGS_PANEL_GRAPH", "Frame time graph", "Show the recent frame times as a graph.", LIVE, "1", true;
}
