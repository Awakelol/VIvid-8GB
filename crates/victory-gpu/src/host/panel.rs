//! The stats panel is drawn into the presented image. Its CPU bitmap
//! is rebuilt twice a second, and the present list blends it over the game.

use std::collections::VecDeque;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};
use victory_core::settings::PanelMode;

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_F3};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

use super::{Host, HostList, transition};
use crate::klbf_bench;
use crate::settings_menu;

mod font;
mod modes;
mod paint;
pub(super) mod r3;
mod spec;

const EVERY: Duration = Duration::from_millis(500);
// The legacy GPU buffer uses a fixed stride and fits its viewport to the text.
const CELL: u32 = 7;
const WIDTH: u32 = 64 * CELL;
const PANEL_WIDTH: u32 = 35 * CELL;
const PAD: u32 = CELL;
const ROW: u32 = 12;
const MENU_ROW: u32 = 18;
const MENU_GAP: u32 = 6;
const PERF_TOP: u32 = 1 + ROW;
const PERF_HEIGHT: u32 = 2 * ROW;
const LOAD_TOP: u32 = SPARK_TOP + SPARK_HEIGHT + GRAPH_GAP;
const MEMORY_TOP: u32 = LOAD_TOP + ROW;
const SETUP_TOP: u32 = MEMORY_TOP + ROW;
const HEIGHT: u32 = SETUP_TOP + ROW + 1;
const BAR_WIDTH: u32 = 8 * CELL;
const BAR_TOP: u32 = MEMORY_TOP;
const BAR_HEIGHT: u32 = ROW - 1;
const GIB: u64 = 1 << 30;
/// Gap between the designed panel or menu and the window's top-left corner, at 1x.
const R3_INSET: u32 = 12;

const FPS_NORMAL: f64 = 15.0;
const FPS_WARNING: f64 = 10.0;
const FRAME_MS_NORMAL: f64 = 67.0;
const FRAME_MS_WARNING: f64 = 100.0;
const PRESSURE_WARNING: f64 = 85.0;
const PRESSURE_CRITICAL: f64 = 95.0;
const RAM_FREE_NORMAL: u64 = 4 * GIB;
const RAM_FREE_CRITICAL: u64 = 2 * GIB;

// Black Pearl, Turquoise Sea, and Flush Orange from the reference palette.
const BLACK_PEARL: u32 = 0x04_141e;
const TURQUOISE_SEA: u32 = 0x64_dbe8;
const WORDMARK_ORANGE: u32 = 0xff_6d04;
const CRITICAL: u32 = 0xff_737d;
const VRAM_BLUE: u32 = 0x59_a6ff;
const VRAM_YELLOW: u32 = 0xff_d65a;
const STATUS_OFF: u32 = 0xc5_727e;
const STATUS_ON: u32 = 0x59_ff78;
const NORMAL: u32 = 0xcf_f4f8;
const NEAR_LIMIT: u32 = 0xff_b780;
const DIM: u32 = 0x52_b6c4;
const TRACK: u32 = 0x70_447480;

const SPARK_SAMPLES: usize = 60;
const SPARK_TOP: u32 = PERF_TOP + PERF_HEIGHT;
const SPARK_HEIGHT: u32 = 2 * ROW;
const SPARK_MAX_MS: f64 = 200.0;
const GRAPH_GAP: u32 = 4;
const STUTTER_LIMIT: Duration = Duration::from_millis(200);
const STUTTER_WINDOW: Duration = Duration::from_secs(60);
// The bench and world capture recognise the first world frame by this draw count.
const WORLD_DRAWS: u64 = 500;

static SKIPPED_DRAWS: AtomicU64 = AtomicU64::new(f64::NAN.to_bits());

pub(super) fn note_skipped_draws(per_frame: f64) {
    if settings_menu::panel_modes_enabled() {
        SKIPPED_DRAWS.store(per_frame.to_bits(), Ordering::Relaxed);
    }
}

struct Text {
    value: String,
    area: [u32; 4],
    size: TextSize,
    colour: u32,
    italic: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TextSize {
    Normal,
    Fps,
}

impl TextSize {
    const fn fifths(self) -> u32 {
        match self {
            Self::Normal => 5,
            Self::Fps => 8,
        }
    }

    const fn advance(self) -> u32 {
        (CELL * self.fifths() + 2) / 5
    }
}

struct Layout {
    r3: Option<paint::Picture>,
    text: Vec<Text>,
    width: u32,
    bar_left: u32,
    bar_width: u32,
    vram: Option<(f64, u32)>,
    spark: [Option<f64>; SPARK_SAMPLES],
    height: u32,
    stride: u32,
    spark_top: Option<u32>,
    bar_top: u32,
    menu_rows: Vec<(usize, std::ops::Range<u32>)>,
    rules: Vec<u32>,
    charts: Vec<modes::Chart>,
    compact: bool,
    pixel_sharp: bool,
}

impl Layout {
    fn bitmap_size(&self, scale: Scale) -> (u32, u32) {
        if let Some(picture) = &self.r3 {
            return picture.size(scale.0 as f32 / SCALE_UNIT as f32);
        }
        (scale.pixels(self.stride), scale.pixels(self.height))
    }
}

struct History {
    spark: [Option<f64>; SPARK_SAMPLES],
    stutters: VecDeque<Instant>,
    drawn: u64,
    in_world: bool,
}

impl History {
    fn new(drawn: u64) -> Self {
        Self {
            spark: [None; SPARK_SAMPLES],
            stutters: VecDeque::new(),
            drawn,
            in_world: false,
        }
    }

    fn frame(&mut self, now: Instant, elapsed: Duration, drawn: u64) {
        self.spark.rotate_left(1);
        self.spark[SPARK_SAMPLES - 1] = Some(elapsed.as_secs_f64() * 1000.0);
        while self
            .stutters
            .front()
            .is_some_and(|&at| now.duration_since(at) >= STUTTER_WINDOW)
        {
            self.stutters.pop_front();
        }
        let in_world = drawn.saturating_sub(self.drawn) >= WORLD_DRAWS;
        // An interval that crosses into or out of a loading screen can
        // include loading time even if one endpoint has a world frame.
        if self.in_world && in_world && elapsed > STUTTER_LIMIT {
            self.stutters.push_back(now);
        }
        self.drawn = drawn;
        self.in_world = in_world;
    }
}

fn fps_colour(fps: f64) -> u32 {
    if fps >= FPS_NORMAL {
        NORMAL
    } else if fps >= FPS_WARNING {
        NEAR_LIMIT
    } else {
        CRITICAL
    }
}

fn frame_colour(ms: f64) -> u32 {
    if ms <= FRAME_MS_NORMAL {
        NORMAL
    } else if ms <= FRAME_MS_WARNING {
        NEAR_LIMIT
    } else {
        CRITICAL
    }
}

fn pressure_colour(percent: f64) -> u32 {
    if percent > PRESSURE_CRITICAL {
        CRITICAL
    } else if percent >= PRESSURE_WARNING {
        NEAR_LIMIT
    } else {
        NORMAL
    }
}

fn ram_colour(free: u64) -> u32 {
    if free > RAM_FREE_NORMAL {
        NORMAL
    } else if free < RAM_FREE_CRITICAL {
        CRITICAL
    } else {
        NEAR_LIMIT
    }
}

/// Whether the panel or settings menu owns the overlay. The window caption leaves out its
/// figures while the overlay is in use.
pub(crate) fn showing() -> bool {
    settings_menu::open() || settings_menu::panel_mode() != PanelMode::Off
}

pub(super) fn client_pixels() -> bool {
    settings_menu::open()
        || (r3::enabled() && settings_menu::panel_mode() != PanelMode::Off)
        || (settings_menu::panel_modes_enabled()
            && settings_menu::panel_mode() == PanelMode::Detailed)
}

fn pressed() -> bool {
    static DOWN: AtomicBool = AtomicBool::new(false);
    // SAFETY: plain queries with room for the process ID.
    unsafe {
        let down = GetAsyncKeyState(i32::from(VK_F3)) < 0;
        if DOWN.swap(down, Ordering::Relaxed) || !down {
            return false;
        }
        let mut process = 0;
        GetWindowThreadProcessId(GetForegroundWindow(), &mut process);
        process == std::process::id()
    }
}

const SCALE_UNIT: u32 = 720;

/// One unit of scale per pixel of output height, with 720 units per layout
/// pixel. At 2160p this keeps the approved 3× layout and VT323 sizes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Scale(u32);

impl Scale {
    const ONE: Self = Self(SCALE_UNIT);

    fn for_output(height: u32, proportional: bool) -> Self {
        if proportional {
            // At 1× the smallest VT323 size has a 16 px em and its design
            // pixel grid is still legible. Keep that floor for shorter outputs.
            Self(height.max(Self::ONE.0))
        } else {
            Self((height.saturating_add(360) / SCALE_UNIT).clamp(1, 6) * SCALE_UNIT)
        }
    }

    fn pixels(self, position: u32) -> u32 {
        position * self.0 / SCALE_UNIT
    }

    fn fit_expanded(self, layout: &Layout, (width, height): (u32, u32)) -> Option<Self> {
        let units = self
            .0
            .min(width * SCALE_UNIT / layout.width)
            .min(height * SCALE_UNIT / layout.height);
        // At least one pixel per history slot and a legible font.
        (units >= SCALE_UNIT).then_some(Self(units))
    }

    fn gap(self, gap: u32) -> u32 {
        (gap * self.0).div_ceil(SCALE_UNIT)
    }

    #[cfg(test)]
    fn size(self) -> (u32, u32) {
        (self.pixels(WIDTH), self.pixels(HEIGHT))
    }
}

fn spark_x(width: u32, sample: usize) -> u32 {
    PAD + sample as u32 * (width - 2 * PAD - 1) / (SPARK_SAMPLES as u32 - 1)
}

fn spark_bottom(top: u32, scale: Scale) -> u32 {
    scale.pixels(top + SPARK_HEIGHT + GRAPH_GAP) - scale.gap(GRAPH_GAP)
}

fn panel_marks(layout: &Layout, scale: Scale, picture: &mut [u32]) {
    let width = scale.pixels(layout.stride) as usize;
    let accent = if layout.pixel_sharp {
        modes::neon(TURQUOISE_SEA)
    } else if layout.compact {
        modes::bright(TURQUOISE_SEA)
    } else {
        TURQUOISE_SEA
    };
    for row in picture.chunks_exact_mut(width) {
        row[..scale.pixels(2) as usize].fill(0xff00_0000 | accent);
    }
    for &top in &layout.rules {
        let y = scale.pixels(top) as usize;
        let start = y * width + scale.pixels(PAD) as usize;
        let end = y * width + scale.pixels(layout.width - PAD) as usize;
        picture[start..end].fill(TRACK);
    }
    if let Some(top) = layout.spark_top {
        if layout.compact {
            modes::paint_frame_strip(layout, scale, top, picture);
        } else {
            legacy_spark(layout, scale, top, picture);
        }
    }
    vram_bar(layout, scale, picture);
    for chart in &layout.charts {
        chart.paint(layout, scale, picture);
    }
}

fn legacy_spark(layout: &Layout, scale: Scale, top: u32, picture: &mut [u32]) {
    let width = scale.pixels(layout.stride) as usize;
    let mut previous = None;
    let bottom = spark_bottom(top, scale);
    let graph_y = |y| scale.pixels(y).min(bottom - 1);
    for (i, sample) in layout.spark.iter().copied().enumerate() {
        let Some(ms) = sample else {
            previous = None;
            continue;
        };
        let y = top + SPARK_HEIGHT
            - 1
            - (ms.clamp(0.0, SPARK_MAX_MS) / SPARK_MAX_MS * f64::from(SPARK_HEIGHT - 1)).round()
                as u32;
        let pixel = 0xff00_0000 | frame_colour(ms);
        let column = spark_x(layout.width, i);
        let x = scale.pixels(column) as usize;
        let right = scale.pixels(column + 1) as usize;
        let (last_x, last_y) = previous.unwrap_or((x, y));
        for py in graph_y(last_y)..scale.pixels(last_y + 1).min(bottom) {
            let start = py as usize * width;
            picture[start + last_x..start + right].fill(pixel);
        }
        for py in graph_y(y.min(last_y))..scale.pixels(y.max(last_y) + 1).min(bottom) {
            let start = py as usize * width + x;
            picture[start..start + right - x].fill(pixel);
        }
        previous = Some((right, y));
    }
}

fn vram_bar(layout: &Layout, scale: Scale, picture: &mut [u32]) {
    let Some((percent, pressure)) = layout.vram else {
        return;
    };
    let colour = match pressure {
        CRITICAL => CRITICAL,
        NEAR_LIMIT => VRAM_YELLOW,
        _ => VRAM_BLUE,
    };
    let colour = if layout.compact {
        modes::bright(colour)
    } else {
        colour
    };
    let width = scale.pixels(layout.stride);
    let left = scale.pixels(layout.bar_left);
    let extent = scale.pixels(layout.bar_left + layout.bar_width) - left;
    let filled = (percent.clamp(0.0, 100.0) * f64::from(extent) / 100.0).round() as usize;
    for y in scale.pixels(layout.bar_top)..scale.pixels(layout.bar_top + BAR_HEIGHT) {
        let start = (y * width + left) as usize;
        picture[start..start + filled].fill(0xff00_0000 | colour);
        picture[start + filled..start + extent as usize].fill(TRACK);
    }
}

fn pixel_buffer(len: usize) -> Option<Vec<u32>> {
    let mut picture = Vec::new();
    picture.try_reserve_exact(len).ok()?;
    picture.resize(len, 0);
    Some(picture)
}

/// Draw the old 5×7 dot font if VT323 or GDI is unavailable.
fn dots(layout: &Layout, scale: Scale, picture: &mut [u32]) {
    let width = scale.pixels(layout.stride);
    for text in &layout.text {
        let [left, top, _, bottom] = text.area;
        let dot = |n| scale.pixels(n * text.size.fifths()) / 5;
        let top = scale.pixels(top);
        let bottom = scale.pixels(bottom);
        let y = top + (bottom - top - dot(7)) / 2;
        for (column, c) in text.value.chars().enumerate() {
            let x = scale.pixels(left + column as u32 * text.size.advance());
            let glyph = font::glyph(u8::try_from(c).unwrap_or(b'?'));
            for (dy, &bits) in glyph.iter().enumerate() {
                let dy = dy as u32;
                for dx in 0..5 {
                    if bits & (1 << (4 - dx)) == 0 {
                        continue;
                    }
                    for py in y + dot(dy)..y + dot(dy + 1) {
                        let at = py * width + x + italic_shift(text.italic, bottom, py);
                        picture[(at + dot(dx)) as usize..(at + dot(dx + 1)) as usize]
                            .fill(0xff00_0000 | text.colour);
                    }
                }
            }
        }
    }
}

/// Shear the bitmap by one pixel per five scanlines, with the baseline anchored.
fn italic_shift(italic: bool, bottom: u32, y: u32) -> u32 {
    if italic { (bottom - y - 1) / 5 } else { 0 }
}

fn rasterize(layout: &Layout, scale: Scale, font_loaded: bool) -> Option<Vec<u32>> {
    let (width, height) = layout.bitmap_size(scale);
    let mut picture = pixel_buffer((width * height) as usize)?;
    if let Some(r3) = &layout.r3 {
        let pixels = r3.paint(scale.0 as f32 / SCALE_UNIT as f32);
        picture[..pixels.len()].copy_from_slice(&pixels);
        return Some(picture);
    }
    if !font_loaded || !font::gdi(layout, scale, &mut picture) {
        dots(layout, scale, &mut picture);
    }
    panel_marks(layout, scale, &mut picture);
    Some(picture)
}

#[derive(Default)]
struct Stats {
    ms: f64,
    low: f64,
    shown_fps: f64,
    cpu: Option<f64>,
    gpu: Option<f64>,
    vram: u64,
    ram: u64,
    ram_free: Option<u64>,
    budget: u64,
    profile: &'static str,
    output: [u32; 2],
    internal: [u32; 2],
    rt: bool,
    fg: bool,
    pipe_ms: [f64; 2],
    stutters: usize,
}

fn layout(s: &Stats, commit: &str, spark: [Option<f64>; SPARK_SAMPLES]) -> Layout {
    use TextSize::{Fps, Normal};

    let gib = |bytes: u64| bytes as f64 / GIB as f64;
    let usage = |n: Option<f64>| n.map_or_else(|| "n/a".into(), |n| format!("{n:.0}"));
    let dims = |[w, h]: [u32; 2]| -> String {
        match (w, h) {
            (0, _) | (_, 0) => "n/a".into(),
            (3840, 2160) => "4K".into(),
            (7680, 4320) => "8K".into(),
            _ => format!("{h}p"),
        }
    };
    let status = |enabled| {
        if enabled {
            ("on", Normal, STATUS_ON)
        } else {
            ("off", Normal, STATUS_OFF)
        }
    };
    let base = 1000.0 / s.ms.max(0.001);
    let fps = if s.fg { s.shown_fps.max(base) } else { base };
    let render = if s.internal == s.output || s.internal.contains(&0) {
        dims(s.output)
    } else {
        format!("{} > {}", dims(s.internal), dims(s.output))
    };
    let vram = (s.budget != 0).then(|| {
        let percent = 100.0 * s.vram as f64 / s.budget as f64;
        (percent, pressure_colour(percent))
    });
    let budget = vram.map_or_else(|| "n/a".into(), |_| format!("{:.1}", gib(s.budget)));
    let used = format!("{:.1}/{budget}", gib(s.vram));
    let profile = s.profile.strip_prefix("Profile ").unwrap_or(s.profile);
    let profile = if profile.is_empty() { "?" } else { profile };
    let mut text = Vec::new();
    let mut width = 2 * PAD;
    let mut row = |top, height, runs: &[(&str, TextSize, u32)]| {
        let mut left = PAD;
        for &(value, size, colour) in runs {
            let ink = value.trim();
            let advance = size.advance();
            let end = left + value.chars().count() as u32 * advance;
            if end + PAD > WIDTH {
                break;
            }
            if !ink.is_empty() {
                let start = left
                    + (value.chars().count() - value.trim_start().chars().count()) as u32 * advance;
                let right = start + ink.chars().count() as u32 * advance;
                text.push(Text {
                    value: ink.into(),
                    area: [start, top, right, top + height],
                    size,
                    colour,
                    italic: false,
                });
            }
            left = end;
        }
        width = width.max(left + PAD);
    };
    row(
        1,
        ROW,
        &[
            ("VIvid", Normal, WORDMARK_ORANGE),
            (
                &format!(" \u{b7} {}", commit.chars().take(7).collect::<String>()),
                Normal,
                DIM,
            ),
        ],
    );
    row(
        PERF_TOP,
        PERF_HEIGHT,
        &[
            ("FPS ", Normal, DIM),
            (&format!("{fps:.1}"), Fps, fps_colour(fps)),
            (" 1% ", Normal, DIM),
            (&format!("{:.1}", s.low), Normal, fps_colour(s.low)),
            (" ", Normal, DIM),
            (&format!("{:.0}", s.ms), Normal, frame_colour(s.ms)),
            (" ms", Normal, DIM),
        ],
    );
    row(
        LOAD_TOP,
        ROW,
        &[
            ("CPU ", Normal, DIM),
            (&usage(s.cpu), Normal, s.cpu.map_or(NORMAL, pressure_colour)),
            (" GPU ", Normal, DIM),
            (&usage(s.gpu), Normal, s.gpu.map_or(NORMAL, pressure_colour)),
            (" PREP ", Normal, DIM),
            (&format!("{:.0}", s.pipe_ms[0]), Normal, NORMAL),
            (" IDLE ", Normal, DIM),
            (&format!("{:.0}", s.pipe_ms[1]), Normal, NORMAL),
        ],
    );
    let bar_left = PAD + (6 + used.chars().count() as u32) * CELL;
    row(
        MEMORY_TOP,
        ROW,
        &[
            ("VRAM ", Normal, DIM),
            (&used, Normal, vram.map_or(NORMAL, |(_, colour)| colour)),
            ("         ", Normal, DIM), // One space and eight characters for the meter.
            (" RAM ", Normal, DIM),
            (
                &format!("{:.1}", gib(s.ram)),
                Normal,
                s.ram_free.map_or(NORMAL, ram_colour),
            ),
        ],
    );
    row(
        SETUP_TOP,
        ROW,
        &[
            (&format!("Series {profile}  RT "), Normal, DIM),
            status(s.rt),
            (" FG ", Normal, DIM),
            status(s.fg),
            (&format!(" {render} Stut {}", s.stutters), Normal, DIM),
        ],
    );
    Layout {
        r3: None,
        text,
        width,
        bar_left,
        bar_width: BAR_WIDTH,
        vram,
        spark,
        height: HEIGHT,
        stride: WIDTH,
        spark_top: Some(SPARK_TOP),
        bar_top: BAR_TOP,
        menu_rows: Vec::new(),
        rules: Vec::new(),
        charts: Vec::new(),
        compact: false,
        pixel_sharp: false,
    }
}

fn limit_line(frame_ms: f64, idle_ms: f64, gpu: Option<f64>) -> String {
    if gpu.is_some_and(|busy| busy >= 90.0) {
        "GPU LIMIT. LOWER SCALE OR FSR MODE.".into()
    } else if frame_ms > 0.0 && idle_ms >= frame_ms * 0.45 && gpu.is_some_and(|busy| busy < 80.0) {
        format!(
            "CPU: WAIT {:.0}/{frame_ms:.0} MS. TRY FRAME GEN.",
            idle_ms.min(frame_ms)
        )
    } else {
        "LIMIT UNCLEAR. WAIT FOR STEADY FPS.".into()
    }
}

fn panel_groups(mut layout: Layout, [fps, load, memory, profile, graph]: [bool; 5]) -> Layout {
    if fps && load && memory && profile && graph {
        return layout;
    }
    let sections = [
        (PERF_TOP, PERF_HEIGHT, fps),
        (SPARK_TOP, SPARK_HEIGHT + GRAPH_GAP, graph),
        (LOAD_TOP, ROW, load),
        (MEMORY_TOP, ROW, memory),
        (SETUP_TOP, ROW, profile),
    ];
    let removed_before = |top| {
        sections
            .iter()
            .filter(|&&(start, _, shown)| start < top && !shown)
            .map(|&(_, height, _)| height)
            .sum::<u32>()
    };
    layout.text.retain_mut(|text| {
        let top = text.area[1];
        if sections
            .iter()
            .any(|&(start, height, shown)| !shown && (start..start + height).contains(&top))
        {
            return false;
        }
        let removed = removed_before(top);
        text.area[1] -= removed;
        text.area[3] -= removed;
        true
    });
    if !layout.compact {
        layout.width = layout
            .text
            .iter()
            .map(|text| text.area[2] + PAD)
            .max()
            .unwrap_or(2 * PAD);
    }
    layout.height -= removed_before(HEIGHT);
    layout.spark_top = layout
        .spark_top
        .filter(|_| graph)
        .map(|top| top - removed_before(top));
    layout.bar_top -= removed_before(BAR_TOP);
    if !memory {
        layout.vram = None;
    }
    if !graph {
        layout.spark.fill(None);
    }
    layout
}

fn wrap_menu_text(mut value: &str, columns: usize) -> Vec<&str> {
    let mut lines = Vec::new();
    while !value.is_empty() {
        let end = value
            .char_indices()
            .nth(columns)
            .map_or(value.len(), |(i, _)| i);
        let wrap = if end == value.len() {
            end
        } else {
            value[..end].rfind(' ').filter(|&i| i > 0).unwrap_or(end)
        };
        lines.push(&value[..wrap]);
        value = value[wrap..].trim_start();
    }
    lines
}

fn menu_width(panel_width: u32) -> u32 {
    (panel_width * 8 / (5 * CELL) * CELL).min(WIDTH * 8 / 5)
}

/// Scale units for the designed panel and menu: two thirds of the panel size setting (Auto: 1x at
/// 1080p output), shrunk so `size` plus the corner gap fits the output.
fn r3_units(scale: Scale, (width, height): (u32, u32), size: (u32, u32)) -> u32 {
    (scale.0 * 2 / 3)
        .min(width * SCALE_UNIT / (size.0 + 2 * R3_INSET))
        .min(height * SCALE_UNIT / (size.1 + 2 * R3_INSET))
}

fn menu_dimensions(scale: Scale, (width, height): (u32, u32)) -> (Scale, (u32, u32)) {
    let preferred_width = menu_width(PANEL_WIDTH);
    let scale = Scale(
        scale
            .0
            .min(width * SCALE_UNIT / preferred_width)
            .max(SCALE_UNIT),
    );
    let width = preferred_width.min(width * SCALE_UNIT / scale.0);
    (scale, (width, height * SCALE_UNIT / scale.0))
}

fn menu_layout(
    menu: &mut settings_menu::Menu,
    limit: &str,
    width: u32,
    available: u32,
) -> Option<Layout> {
    if width < PANEL_WIDTH {
        return None;
    }
    let mut text = Vec::new();
    let mut rules = Vec::new();
    let mut menu_rows = Vec::new();
    let columns = ((width - 2 * PAD) / CELL).max(1) as usize;
    let mut line =
        |left, top, height, slots, value: &str, colour, (size, italic): (TextSize, bool)| {
            let value: String = value.chars().take(slots).collect();
            if !value.is_empty() {
                let right = left + size.advance() * value.chars().count() as u32;
                text.push(Text {
                    value,
                    area: [left, top, right, top + height],
                    size,
                    colour: modes::neon(colour),
                    italic,
                });
            }
        };

    let header_top = MENU_ROW + 1;
    let mut top = header_top;
    line(
        PAD,
        top,
        MENU_ROW,
        (columns * CELL as usize) / TextSize::Fps.advance() as usize,
        "SETTINGS",
        WORDMARK_ORANGE,
        (TextSize::Fps, false),
    );
    top += MENU_ROW;
    if menu.limit_hint() {
        line(
            PAD,
            top,
            MENU_ROW,
            columns,
            limit,
            TURQUOISE_SEA,
            (TextSize::Normal, false),
        );
        top += MENU_ROW;
    }
    for hint in wrap_menu_text("ARROWS / WHEEL   ENTER / CLICK   ESC", columns) {
        line(
            PAD,
            top,
            MENU_ROW,
            columns,
            hint,
            DIM,
            (TextSize::Normal, false),
        );
        top += MENU_ROW;
    }
    top += MENU_GAP;
    rules.push(top - 3);

    let selected = menu.selected();
    let help = wrap_menu_text(selected.help(menu), columns);
    let status_text = menu.status.clone();
    let status = wrap_menu_text(&status_text, columns);
    let legend = wrap_menu_text(
        "Orange italic = changed, applies at the next start",
        columns,
    );
    let fixed = top + MENU_ROW + 2 * MENU_GAP + 1; // page, footer separator, bottom edge
    let footer_limit = available.checked_sub(fixed + MENU_ROW + MENU_GAP)? / MENU_ROW;
    let footer: Vec<_> = help
        .into_iter()
        .map(|line| (line, TURQUOISE_SEA))
        .chain(status.into_iter().take(8).map(|line| (line, NORMAL)))
        .chain(legend.into_iter().map(|line| (line, WORDMARK_ORANGE)))
        .take(footer_limit as usize)
        .collect();
    let row_space = available - fixed - footer.len() as u32 * MENU_ROW;
    let mut capacity = row_space / MENU_ROW;
    let visible = loop {
        let visible = menu.visible_rows(capacity as usize);
        let rows = menu.rows();
        let required = visible
            .clone()
            .map(|index| MENU_ROW + menu_group_gap(&rows, index))
            .sum::<u32>();
        if required <= row_space {
            break visible;
        }
        capacity = visible.len() as u32 - 1;
    };
    let rows = menu.rows();
    let value_col = (columns * 11 / 20).max(1);
    let timing_col = columns.saturating_sub(5).max(value_col);
    if visible.len() + 1 < rows.len() {
        let range = format!("{}-{} / {}", visible.start, visible.end - 1, rows.len() - 1);
        let x = width
            .saturating_sub(PAD + range.len() as u32 * CELL)
            .max(PAD);
        line(
            x,
            header_top,
            MENU_ROW,
            range.len(),
            &range,
            DIM,
            (TextSize::Normal, false),
        );
    }
    for index in std::iter::once(0).chain(visible) {
        let row = rows[index];
        top += menu_group_gap(&rows, index);
        let selected = row == selected;
        let italic = menu.pending(row);
        let colour = if italic {
            WORDMARK_ORANGE
        } else if menu.disabled(row) {
            0x8c_a0a9
        } else {
            NORMAL
        };
        if selected {
            line(
                PAD,
                top,
                MENU_ROW,
                1,
                ">",
                TURQUOISE_SEA,
                (TextSize::Normal, false),
            );
        }
        line(
            PAD + 2 * CELL,
            top,
            MENU_ROW,
            value_col.saturating_sub(3),
            row.label(),
            colour,
            (TextSize::Normal, italic),
        );
        let live = row.timing() == "LIVE";
        let value_end = if live { timing_col } else { columns };
        let value = menu.value(row);
        let value_colour = if colour == NORMAL {
            match value {
                "ON" | "RUNNING" => STATUS_ON,
                "OFF" | "PAUSED" => STATUS_OFF,
                _ => TURQUOISE_SEA,
            }
        } else {
            colour
        };
        line(
            PAD + value_col as u32 * CELL,
            top,
            MENU_ROW,
            value_end.saturating_sub(value_col + usize::from(italic)),
            value,
            value_colour,
            (TextSize::Normal, italic),
        );
        if live {
            line(
                PAD + timing_col as u32 * CELL,
                top,
                MENU_ROW,
                4,
                "LIVE",
                VRAM_BLUE,
                (TextSize::Normal, false),
            );
        }
        menu_rows.push((index, top..top + MENU_ROW));
        top += MENU_ROW;
    }
    top += MENU_GAP;
    rules.push(top);
    top += MENU_GAP;
    for (value, colour) in footer {
        line(
            PAD,
            top,
            MENU_ROW,
            columns,
            value,
            colour,
            (TextSize::Normal, false),
        );
        top += MENU_ROW;
    }

    let layout = Layout {
        r3: None,
        text,
        width,
        stride: width,
        height: top + 1,
        bar_left: 0,
        bar_width: 0,
        vram: None,
        spark_top: None,
        bar_top: 0,
        spark: [None; SPARK_SAMPLES],
        menu_rows,
        rules,
        charts: Vec::new(),
        compact: false,
        pixel_sharp: true,
    };
    Some(layout)
}

fn menu_group_gap(rows: &[settings_menu::Row], index: usize) -> u32 {
    let row = rows[index];
    if index != 0 && (index == 1 || row.starts_group() || row.action() && !rows[index - 1].action())
    {
        MENU_GAP
    } else {
        0
    }
}

fn pipe_totals() -> [u64; 2] {
    use crate::framelog::{T, total};
    [total(T::PrepareUs), total(T::CardIdleBehindUs)]
}

fn card_wait() -> u64 {
    crate::framelog::total(crate::framelog::T::CardWaitUs)
}

fn cpu_time() -> u64 {
    let (user, kernel) = crate::framelog::process_times();
    user + kernel
}

fn utilisation(before: [u64; 2], after: [u64; 2]) -> Option<f64> {
    let elapsed = after[1].checked_sub(before[1]).filter(|&n| n > 0)?;
    let busy = after[0].checked_sub(before[0])?;
    Some(100.0 * busy.min(elapsed) as f64 / elapsed as f64)
}

const SOURCE: &str = r#"
#define RS "SRV(t0, visibility=SHADER_VISIBILITY_PIXEL), RootConstants(num32BitConstants=4, b0)"
ByteAddressBuffer pixels : register(t0);
cbuffer C : register(b0) { uint width; uint originX; uint originY; uint opacity; };
[RootSignature(RS)]
float4 vs(uint id : SV_VertexID) : SV_Position {
    float2 uv = float2((id << 1) & 2, id & 2);
    return float4(uv * float2(2, -2) + float2(-1, 1), 0, 1);
}
[RootSignature(RS)]
float4 ps(float4 pos : SV_Position) : SV_Target {
    // The viewport origin is in whole pixels. Load the matching bitmap pixel directly.
    uint2 xy = uint2(pos.xy) - uint2(originX, originY);
    uint pixel = pixels.Load(4 * (xy.y * width + xy.x));
    float text = (pixel >> 24) / 255.0;
    float3 colour = float3((pixel >> 16) & 255, (pixel >> 8) & 255, pixel & 255) / 255.0;
    float3 background = float3((PANEL_BACKGROUND >> 16) & 255, (PANEL_BACKGROUND >> 8) & 255, PANEL_BACKGROUND & 255) / 255.0;
    float base = (opacity / 100.0) * (1.0 - text);
    float alpha = base + text;
    return float4((colour * text + background * base) / max(alpha, 0.0001), alpha);
}
"#;

struct Blit {
    viewport: D3D12_VIEWPORT,
    scissor: RECT,
}

impl Blit {
    fn new((w, h): (u32, u32), (width, height): (u32, u32), corner: u32) -> Self {
        let (w, h) = (w.min(width), h.min(height));
        let x = if corner & 1 != 0 { width - w } else { 0 };
        let y = if corner & 2 != 0 { height - h } else { 0 };
        Self {
            viewport: D3D12_VIEWPORT {
                TopLeftX: x as f32,
                TopLeftY: y as f32,
                Width: w as f32,
                Height: h as f32,
                MaxDepth: 1.0,
                ..Default::default()
            },
            scissor: RECT {
                left: x as i32,
                top: y as i32,
                right: (x + w) as i32,
                bottom: (y + h) as i32,
            },
        }
    }
}

struct Bitmap {
    format: DXGI_FORMAT,
    scale: Scale,
    width: u32,
    height: u32,
    card: ID3D12Resource,
    root: ID3D12RootSignature,
    pipeline: ID3D12PipelineState,
}

impl Bitmap {
    fn new(
        host: &Host,
        format: DXGI_FORMAT,
        scale: Scale,
        (width, height): (u32, u32),
        previous: Option<&Self>,
    ) -> windows::core::Result<Self> {
        let (root, pipeline) =
            if let Some(bitmap) = previous.filter(|bitmap| bitmap.format == format) {
                (bitmap.root.clone(), bitmap.pipeline.clone())
            } else {
                let source = format!("#define PANEL_BACKGROUND {BLACK_PEARL}u\n{SOURCE}");
                crate::klbf_keys::blended_pipeline(&host.device, format, &source)?
            };
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            ..Default::default()
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: u64::from(width) * u64::from(height) * 4,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let mut card = None;
        // SAFETY: plain creation of a buffer.
        unsafe {
            host.device.CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &desc,
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut card,
            )?;
        }
        Ok(Self {
            format,
            scale,
            width,
            height,
            card: card.ok_or_else(windows::core::Error::empty)?,
            root,
            pipeline,
        })
    }
}

pub(super) struct Panel {
    since: Option<Instant>,
    last: Instant,
    frame_ms: Vec<f64>,
    history: History,
    recent: r3::Frames,
    pipe: [u64; 2],
    cpu: u64,
    gpu: [u64; 2],
    gpu_pct: Option<f64>,
    mode: PanelMode,
    details: modes::Details,
    trends: modes::Trends,
    specs: Option<modes::Specs>,
    drawn: u64,
    card_wait: u64,
    system_cpu: Option<[u64; 2]>,
    layout: Option<Layout>,
    stats: Option<Stats>,
    groups: [bool; 5],
    menu_layout: Option<Layout>,
    menu_revision: u64,
    menu_size: (u32, u32),
    menu_areas: Vec<(usize, [f32; 4], isize)>,
    limit: String,
    drawing_menu: bool,
    changed: bool,
    bitmap: Option<Bitmap>,
}

impl Panel {
    pub(super) fn new() -> Self {
        Self {
            since: None,
            last: Instant::now(),
            frame_ms: Vec::new(),
            history: History::new(0),
            recent: r3::Frames::default(),
            pipe: [0; 2],
            cpu: 0,
            gpu: [0; 2],
            gpu_pct: None,
            mode: PanelMode::Off,
            details: modes::Details::default(),
            trends: modes::Trends::default(),
            specs: None,
            drawn: 0,
            card_wait: 0,
            system_cpu: None,
            layout: None,
            stats: None,
            groups: [true; 5],
            menu_layout: None,
            menu_revision: 0,
            menu_size: (0, 0),
            menu_areas: Vec::new(),
            limit: limit_line(0.0, 0.0, None),
            drawing_menu: false,
            changed: false,
            bitmap: None,
        }
    }

    pub(super) fn frame(&mut self, host: &Host, framegen: bool) {
        if pressed() && !settings_menu::captures_key(usize::from(VK_F3)) {
            settings_menu::cycle_panel_mode();
        }
        let now = Instant::now();
        let redesigned = r3::enabled();
        if redesigned {
            self.recent.frame(now);
        }
        let menu_open = settings_menu::open();
        let mode = settings_menu::panel_mode();
        if mode == PanelMode::Off && !menu_open {
            self.since = None;
            self.frame_ms.clear();
            self.layout = None;
            self.stats = None;
            return;
        }
        let modes = settings_menu::panel_modes_enabled();
        let expanded = mode == PanelMode::Detailed;
        let drawn = crate::draw::drawn();
        let gpu = || {
            super::CARD_BUSY_US
                .each_ref()
                .map(|n| n.load(Ordering::Relaxed))
        };
        let Some(since) = self.since else {
            self.since = Some(now);
            self.last = now;
            self.history = History::new(drawn);
            self.pipe = pipe_totals();
            self.cpu = cpu_time();
            self.gpu = gpu();
            self.gpu_pct = None;
            if modes {
                self.drawn = drawn;
                self.card_wait = card_wait();
                self.system_cpu = klbf_bench::system_cpu_times();
            }
            return;
        };
        let frame = now - self.last;
        self.history.frame(now, frame, drawn);
        self.frame_ms.push(frame.as_secs_f64() * 1000.0);
        self.last = now;
        let elapsed = now - since;
        if elapsed < EVERY {
            return;
        }
        let frames = self.frame_ms.len() as f64;
        let ms = elapsed.as_secs_f64() * 1000.0 / frames;
        self.frame_ms.sort_unstable_by(f64::total_cmp);
        let low = klbf_bench::low_pct_fps(&self.frame_ms, 0.01);
        let longest = self.frame_ms.last().copied().unwrap_or_default();
        self.frame_ms.clear();
        self.since = Some(now);

        static CPUS: OnceLock<usize> = OnceLock::new();
        let cpus =
            *CPUS.get_or_init(|| std::thread::available_parallelism().map_or(1, |n| n.get()));
        let cpu = cpu_time();
        let cpu_pct = cpu
            .checked_sub(self.cpu)
            .map(|us| (100.0 * us as f64 / (elapsed.as_secs_f64() * 1e6 * cpus as f64)).min(100.0));
        self.cpu = cpu;
        let gpu_now = gpu();
        if gpu_now != self.gpu {
            self.gpu_pct = utilisation(self.gpu, gpu_now);
            self.gpu = gpu_now;
        }

        let memory = host.video_memory();
        let [budget, vram, _, shared] = memory.unwrap_or_default();
        let (profile, output, internal, upscaler) =
            klbf_bench::panel_output(expanded || redesigned);
        let pipe = pipe_totals();
        let pipe_ms =
            std::array::from_fn(|i| pipe[i].saturating_sub(self.pipe[i]) as f64 / 1000.0 / frames);
        self.pipe = pipe;
        if menu_open {
            self.limit = limit_line(ms, pipe_ms[1], self.gpu_pct);
            // The designed menu shows no limit line, so it keeps its layout between refreshes.
            if !r3::enabled() {
                self.menu_layout = None;
            }
        }
        let stats = Stats {
            ms,
            low,
            shown_fps: crate::framegen::shown_fps(),
            cpu: cpu_pct,
            gpu: self.gpu_pct,
            vram,
            ram: klbf_bench::ram_bytes(),
            ram_free: super::available_physical_ram(),
            budget,
            profile,
            output,
            internal,
            rt: crate::switch::on("VICTORY_BVH_BUILDER"),
            fg: framegen && !crate::framegen::paused(),
            pipe_ms,
            stutters: self.history.stutters.len(),
        };
        if modes {
            let wait = card_wait();
            let system_cpu = klbf_bench::system_cpu_times();
            let pc_cpu = self
                .system_cpu
                .zip(system_cpu)
                .and_then(|(before, after)| utilisation(before, after))
                .map(|idle| 100.0 - idle);
            let skipped = f64::from_bits(SKIPPED_DRAWS.load(Ordering::Relaxed));
            self.details = modes::Details {
                frame_quality: super::frame_quality::panel(),
                longest,
                upscaler,
                gpu_wait: wait
                    .checked_sub(self.card_wait)
                    .map(|us| us as f64 / 1000.0 / frames),
                draws: drawn.saturating_sub(self.drawn) as f64 / frames,
                skipped: skipped.is_finite().then_some(skipped),
                shared: memory.map(|_| shared),
                pc_cpu,
                commit: expanded.then(crate::residency::commit_left).flatten(),
                shaders: if redesigned {
                    crate::pipeline::compiling()
                } else {
                    crate::pipeline::making()
                },
                thin: crate::list::thin::on(),
            };
            (self.drawn, self.card_wait, self.system_cpu) = (drawn, wait, system_cpu);
            self.trends.record(now, &stats, memory.is_some());
            if (expanded || redesigned) && self.specs.is_none() {
                let specs = klbf_bench::read_sys(host.adapter.as_ref());
                self.specs = Some(modes::Specs {
                    cpu: if specs.cpu == "CPU" {
                        String::new()
                    } else {
                        crate::pixels::short_cpu(&specs.cpu)
                    },
                    threads: cpus,
                    ram: specs.ram_gb,
                    gpu: if specs.gpu == "GPU" {
                        String::new()
                    } else {
                        crate::pixels::short_gpu(&specs.gpu)
                    },
                    vram: specs.vram_gb,
                });
            }
        }
        self.stats = Some(stats);
        self.update_stats_layout(mode, settings_menu::visuals().groups());
    }

    fn update_stats_layout(&mut self, mode: PanelMode, groups: [bool; 5]) {
        self.mode = mode;
        self.groups = groups;
        if let Some(stats) = &self.stats {
            let commit = env!("KLBF_SHA");
            self.layout = if r3::enabled() {
                let timing = r3::gpu_timing();
                let now = Instant::now();
                match mode {
                    PanelMode::Off => None,
                    PanelMode::Compact => Some(r3::mini(stats, &self.recent, now, timing)),
                    PanelMode::Standard | PanelMode::Detailed => Some(r3::full(
                        stats,
                        &self.details,
                        self.specs.as_ref(),
                        &self.trends,
                        &self.recent,
                        now,
                        commit,
                        timing,
                        mode == PanelMode::Detailed,
                    )),
                }
            } else {
                match mode {
                    PanelMode::Off => None,
                    PanelMode::Compact => Some(modes::mini(stats)),
                    PanelMode::Standard if settings_menu::panel_modes_enabled() => {
                        Some(modes::standard(stats, commit, self.history.spark, groups))
                    }
                    PanelMode::Standard => {
                        let full = layout(stats, commit, self.history.spark);
                        Some(panel_groups(full, groups))
                    }
                    PanelMode::Detailed => Some(modes::expanded(
                        stats,
                        &self.details,
                        self.specs.as_ref(),
                        &self.trends,
                        Instant::now(),
                        commit,
                        groups,
                    )),
                }
            };
            self.changed = true;
        }
    }

    /// Blend into the same back buffer the title was just copied into.
    pub(super) fn draw(
        &mut self,
        host: &Host,
        commands: &HostList,
        back: &ID3D12Resource,
        (width, height): (u32, u32),
        format: DXGI_FORMAT,
        client_sized: bool,
    ) {
        let visuals = settings_menu::visuals();
        let scale = Scale::for_output(height, settings_menu::proportional());
        let menu_scale = settings_menu::with_open_menu(|menu| {
            if r3::enabled() {
                // The designed menu: 520 x 696 at (12, 12), at the panel's size setting.
                let units = r3_units(scale, (width, height), (520, 696));
                let menu_scale = Scale(units);
                if !self.drawing_menu
                    || self.menu_revision != menu.revision
                    || self.menu_layout.is_none()
                {
                    let (layout, areas) = r3::menu(menu);
                    self.menu_layout = Some(layout);
                    self.menu_areas = areas;
                    self.menu_revision = menu.revision;
                    self.changed = true;
                }
                let f = units as f32 / SCALE_UNIT as f32;
                let inset = menu_scale.pixels(R3_INSET) as f32;
                let span = |a: f32, b: f32| (inset + a * f) as u32..(inset + b * f) as u32;
                // Clicks map from the window to the picture, so they work in any window size.
                let areas: Vec<_> = if units > 0 {
                    self.menu_areas
                        .iter()
                        .map(|&(i, r, step)| (i, span(r[0], r[2]), span(r[1], r[3]), step))
                        .collect()
                } else {
                    Vec::new()
                };
                settings_menu::PointerRows::publish_areas(menu, (width, height), areas.into_iter());
                return menu_scale;
            }
            let (menu_scale, menu_size) = menu_dimensions(scale, (width, height));
            if !self.drawing_menu
                || self.menu_revision != menu.revision
                || self.menu_size != menu_size
            {
                self.menu_layout = menu_layout(menu, &self.limit, menu_size.0, menu_size.1);
                self.menu_revision = menu.revision;
                self.menu_size = menu_size;
                self.changed = true;
            }
            if self.menu_layout.is_none() || !client_sized {
                settings_menu::PointerRows::publish(menu, (width, height), 0, std::iter::empty());
            }
            menu_scale
        });
        let menu_open = menu_scale.is_some();
        let mode = settings_menu::panel_mode();
        if !menu_open && (self.mode != mode || self.groups != visuals.groups()) {
            self.update_stats_layout(mode, visuals.groups());
        }
        if self.drawing_menu != menu_open {
            self.drawing_menu = menu_open;
            self.changed = true;
            if !menu_open {
                self.menu_layout = None;
                self.limit = limit_line(0.0, 0.0, None);
            }
        }
        let layout = if menu_open {
            self.menu_layout.as_ref()
        } else {
            self.layout.as_ref().filter(|_| showing())
        };
        let Some(layout) = layout else { return };
        let (scale, inset) = if layout.r3.is_some() {
            // Placed at (12, 12), at the panel's size setting, shrunk only if it would not fit.
            let fitted = menu_scale.unwrap_or_else(|| {
                Scale(r3_units(
                    scale,
                    (width, height),
                    (layout.width, layout.height),
                ))
            });
            if fitted.0 == 0 {
                return;
            }
            (fitted, fitted.pixels(R3_INSET))
        } else if layout.pixel_sharp {
            if !client_sized {
                return;
            }
            if let Some(menu_scale) = menu_scale {
                (menu_scale, 0)
            } else {
                let Some(scale) = scale.fit_expanded(layout, (width, height)) else {
                    return;
                };
                (scale, 0)
            }
        } else {
            (scale, 0)
        };
        #[cfg(feature = "diagnostics")]
        let _ours = crate::replay::record::unrecorded();
        let (w, h) = layout.bitmap_size(scale);
        if self
            .bitmap
            .as_ref()
            .is_none_or(|b| (b.format, b.scale, b.width, b.height) != (format, scale, w, h))
        {
            if !self.changed && !layout.pixel_sharp && layout.r3.is_none() {
                return;
            }
            match Bitmap::new(host, format, scale, (w, h), self.bitmap.as_ref()) {
                Ok(bitmap) => {
                    self.bitmap = Some(bitmap);
                    self.changed = true;
                }
                Err(error) => {
                    self.changed = false;
                    static WARNED: AtomicBool = AtomicBool::new(false);
                    if !WARNED.swap(true, Ordering::Relaxed) {
                        tracing::warn!(%error, "VIvid stats panel could not create its bitmap");
                    }
                    return;
                }
            }
        }
        let Some(bitmap) = &self.bitmap else { return };
        let list = &commands.list;
        commands.keep(&bitmap.card);
        if self.changed {
            let bytes = u64::from(w) * u64::from(h) * 4;
            let Some((upload, mapped)) = host.upload_buffer(bytes) else {
                return;
            };
            let Some(pixels) = rasterize(layout, scale, layout.r3.is_none() && font::loaded())
            else {
                return;
            };
            commands.keep(&upload);
            // SAFETY: the mapping has room for the whole bitmap. The list
            // keeps the upload alive until the copy finishes. The default
            // buffer promotes to COPY_DEST and decays to COMMON after execution.
            unsafe {
                std::ptr::copy_nonoverlapping(pixels.as_ptr().cast::<u8>(), mapped, bytes as usize);
                list.CopyResource(&bitmap.card, &upload);
                list.ResourceBarrier(&[transition(
                    &bitmap.card,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                )]);
            }
            self.changed = false;
        }
        commands.keep(&bitmap.root);
        commands.keep(&bitmap.pipeline);
        let rtv = host.rtv(Some(back), None);
        let corner = if menu_open || layout.r3.is_some() {
            0
        } else {
            visuals.corner()
        };
        let shown = if layout.r3.is_some() {
            w
        } else {
            scale.pixels(layout.width)
        };
        let mut blit = Blit::new((shown, h), (width, height), corner);
        blit.viewport.TopLeftX += inset as f32;
        blit.viewport.TopLeftY += inset as f32;
        blit.scissor.left += inset as i32;
        blit.scissor.top += inset as i32;
        blit.scissor.right += inset as i32;
        blit.scissor.bottom += inset as i32;
        let opacity = if layout.r3.is_some() {
            0
        } else if menu_open {
            94
        } else {
            visuals.alpha()
        };
        // SAFETY: an open list and live resources. The scissor stays within
        // both the bitmap and the back buffer, which is restored for the caller.
        unsafe {
            list.ResourceBarrier(&[transition(
                back,
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_RENDER_TARGET,
            )]);
            list.OMSetRenderTargets(1, Some(&rtv.handle()), false, None);
            drop(rtv);
            list.SetGraphicsRootSignature(&bitmap.root);
            list.SetPipelineState(&bitmap.pipeline);
            list.SetGraphicsRootShaderResourceView(0, bitmap.card.GetGPUVirtualAddress());
            let constants = [
                w,
                blit.scissor.left as u32,
                blit.scissor.top as u32,
                opacity,
            ];
            for (index, value) in constants.into_iter().enumerate() {
                list.SetGraphicsRoot32BitConstant(1, value, index as u32);
            }
            list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            list.RSSetViewports(&[blit.viewport]);
            list.RSSetScissorRects(&[blit.scissor]);
            list.DrawInstanced(3, 1, 0, 0);
            list.ResourceBarrier(&[transition(
                back,
                D3D12_RESOURCE_STATE_RENDER_TARGET,
                D3D12_RESOURCE_STATE_COPY_DEST,
            )]);
        }
        // The previous menu's rows; the designed menu publishes its own areas above.
        if menu_open && layout.r3.is_none() {
            settings_menu::with_open_menu(|menu| {
                if self.menu_revision == menu.revision {
                    let rows = layout.menu_rows.iter().map(|(index, row)| {
                        (
                            *index,
                            scale.pixels(row.start)..scale.pixels(row.end).min(height),
                        )
                    });
                    settings_menu::PointerRows::publish(
                        menu,
                        (width, height),
                        blit.scissor.right as u32,
                        rows,
                    );
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_uses_the_panel_width_and_wraps_help_inside_it() {
        let panel = layout(&Stats::default(), "0000000", [None; SPARK_SAMPLES]);
        let mut menu = settings_menu::Menu::from_values(victory_core::settings::balanced(), false);
        let layout = menu_layout(
            &mut menu,
            &limit_line(34.0, 32.0, Some(10.0)),
            menu_width(panel.width),
            540,
        )
        .unwrap();
        assert_eq!(layout.width, menu_width(panel.width));
        assert!(layout.height > panel.height);
        assert!(
            layout
                .text
                .iter()
                .any(|line| { line.value == "Orange italic = changed, applies at the next start" })
        );
        assert!(!layout.text.iter().any(|line| line.value == "NEXT"));
        assert!(
            layout
                .text
                .iter()
                .all(|line| line.area[2] + PAD <= layout.width)
        );
        let scale = Scale::for_output(1080, true);
        assert!(rasterize(&layout, scale, false).is_some());
        assert!(limit_line(34.0, 0.0, Some(97.0)).starts_with("GPU"));
        assert!(limit_line(34.0, 0.0, None).starts_with("LIMIT UNCLEAR"));
    }

    #[test]
    fn menu_neon_text_and_rows_fit_the_client_at_native_size() {
        let mut menu = settings_menu::Menu::from_values(victory_core::settings::balanced(), false);
        menu.status = "Saved settings. ".repeat(30);
        for client in [
            (1920, 1080),
            (1000, 1201),
            (2560, 1440),
            (3840, 2160),
            (280, 270),
        ] {
            let (scale, (width, height)) =
                menu_dimensions(Scale::for_output(client.1, true), client);
            let layout = menu_layout(&mut menu, "GPU LIMIT", width, height).unwrap();
            let size = layout.bitmap_size(scale);
            let blit = Blit::new(size, client, 0);
            assert_eq!(
                (blit.viewport.Width as u32, blit.viewport.Height as u32),
                size
            );
            assert_eq!(
                (blit.scissor.right as u32, blit.scissor.bottom as u32),
                size
            );
            assert!(size.0 <= client.0 && size.1 <= client.1);
            assert!(layout.pixel_sharp);
            let title = &layout.text[0];
            assert_eq!(title.colour, 0xff_9a1f);
            let [_, top, _, bottom] = title.area.map(|p| scale.pixels(p));
            assert!(top >= bottom - top);
            assert!(
                layout
                    .text
                    .iter()
                    .any(|line| line.value == ">" && line.colour == 0x00_f0ff)
            );
            assert!(
                layout
                    .text
                    .iter()
                    .all(|line| line.area[2] + PAD <= layout.width && line.area[3] < layout.height)
            );
            assert!(
                layout
                    .menu_rows
                    .iter()
                    .all(|(_, row)| scale.pixels(row.end) <= size.1)
            );
            assert!(layout.menu_rows.len() >= 2);
            assert_eq!(
                rasterize(&layout, scale, font::loaded()).unwrap().len(),
                (size.0 * size.1) as usize
            );
        }
    }

    #[test]
    fn panel_groups_compact_independently() {
        let stats = Stats {
            budget: 8 * GIB,
            vram: 4 * GIB,
            ..Stats::default()
        };
        let original = layout(&stats, "0000000", [Some(16.0); SPARK_SAMPLES]);
        let hidden = panel_groups(original, [false, true, false, true, false]);
        assert_eq!(
            hidden.height,
            HEIGHT - PERF_HEIGHT - ROW - SPARK_HEIGHT - GRAPH_GAP
        );
        assert!(hidden.vram.is_none());
        assert!(hidden.spark.iter().all(Option::is_none));
        assert!(
            hidden
                .text
                .iter()
                .any(|text| text.value == "CPU" && text.area[1] == PERF_TOP)
        );
        assert!(
            hidden
                .text
                .iter()
                .any(|text| text.value.starts_with("Series") && text.area[1] == PERF_TOP + ROW)
        );
        assert!(rasterize(&hidden, Scale::ONE, false).is_some());
    }

    #[test]
    fn auto_scales_leave_an_upward_rounded_gap_below_the_graph() {
        let layout = layout(&Stats::default(), "0000000", [Some(0.0); SPARK_SAMPLES]);
        for height in [1080, 1440, 2160, 1001] {
            let scale = Scale::for_output(height, true);
            let top = layout.spark_top.unwrap();
            let bottom = spark_bottom(top, scale);
            let load_top = scale.pixels(LOAD_TOP);
            assert_eq!(load_top - bottom, (GRAPH_GAP * height).div_ceil(SCALE_UNIT));
            let mut rows: Vec<_> = layout
                .text
                .iter()
                .map(|line| (scale.pixels(line.area[1]), scale.pixels(line.area[3])))
                .collect();
            rows.push((scale.pixels(top), bottom));
            rows.sort_unstable();
            rows.dedup();
            assert!(
                rows.windows(2).all(|rows| rows[0].1 <= rows[1].0),
                "{height}p: {rows:?}"
            );

            let stride = scale.pixels(layout.stride) as usize;
            let mut picture = vec![0; stride * scale.pixels(layout.height) as usize];
            panel_marks(&layout, scale, &mut picture);
            for y in bottom..load_top {
                let at = y as usize * stride;
                assert!(
                    picture[at + scale.pixels(PAD) as usize..at + stride]
                        .iter()
                        .all(|&pixel| pixel == 0)
                );
            }
        }
    }

    #[test]
    fn fallback_italic_shears_ink_without_changing_rows() {
        let mut layout = layout(&Stats::default(), "0000000", [None; SPARK_SAMPLES]);
        layout.text.truncate(1);
        let upright = rasterize(&layout, Scale::ONE, false).unwrap();
        layout.text[0].italic = true;
        let italic = rasterize(&layout, Scale::ONE, false).unwrap();
        let colour = 0xff00_0000 | layout.text[0].colour;
        let [_, top, _, bottom] = layout.text[0].area;
        assert_ne!(upright, italic);
        for y in top..bottom {
            let start = (y * WIDTH) as usize;
            let end = start + WIDTH as usize;
            let shift = italic_shift(true, bottom, y) as usize;
            let upright = upright[start..end]
                .iter()
                .enumerate()
                .filter_map(|(x, &pixel)| (pixel == colour).then_some(x + shift));
            let italic = italic[start..end]
                .iter()
                .enumerate()
                .filter_map(|(x, &pixel)| (pixel == colour).then_some(x));
            assert!(upright.eq(italic));
        }
    }

    #[test]
    fn compact_panel_layout() {
        let mut stats = Stats {
            ms: 118.4,
            low: 6.5,
            cpu: Some(47.0),
            gpu: Some(64.0),
            vram: (6.7 * GIB as f64) as u64,
            budget: (6.9 * GIB as f64) as u64,
            ram: (19.6 * GIB as f64) as u64,
            profile: "Profile X",
            output: [3840, 2160],
            internal: [1920, 1080],
            pipe_ms: [53.0, 8.0],
            stutters: 3,
            ..Stats::default()
        };
        let panel = layout(&stats, "d646c6a1c", [None; SPARK_SAMPLES]);
        let expected = [
            (1, "VIvid \u{b7} d646c6a"),
            (PERF_TOP, "FPS 8.4 1% 6.5 118 ms"),
            (LOAD_TOP, "CPU 47 GPU 64 PREP 53 IDLE 8"),
            (MEMORY_TOP, "VRAM 6.7/6.9          RAM 19.6"),
            (SETUP_TOP, "Series X  RT off FG off 1080p > 4K Stut 3"),
        ];
        for (top, expected) in expected {
            let mut row = String::new();
            let mut x = PAD;
            for text in panel.text.iter().filter(|t| t.area[1] == top) {
                for _ in 0..(text.area[0] - x) / CELL {
                    row.push(' ');
                }
                row.push_str(&text.value);
                x = text.area[2];
            }
            assert_eq!(row, expected);
        }
        assert_eq!(panel.text[0].colour, WORDMARK_ORANGE);
        assert_eq!(
            (&*panel.text[21].value, panel.text[21].colour),
            ("off", STATUS_OFF)
        );
        assert_eq!(
            (&*panel.text[23].value, panel.text[23].colour),
            ("off", STATUS_OFF)
        );
        let longest = panel.text.iter().map(|text| text.area[2]).max().unwrap();
        assert_eq!(panel.width, longest + PAD);
        assert!(panel.width <= WIDTH);
        assert_eq!(panel.bar_left, PAD + "VRAM 6.7/6.9 ".len() as u32 * CELL);
        assert_eq!(spark_x(panel.width, 0), PAD);
        assert_eq!(
            spark_x(panel.width, SPARK_SAMPLES - 1),
            panel.width - PAD - 1
        );
        assert_eq!(SPARK_HEIGHT, 2 * ROW);
        assert_eq!(
            panel
                .text
                .iter()
                .filter(|t| t.size == TextSize::Fps)
                .count(),
            1
        );
        assert_eq!(panel.text[3].size, TextSize::Fps);
        assert_eq!(TextSize::Fps.fifths(), 8);

        stats.rt = true;
        stats.fg = true;
        stats.shown_fps = 80.0;
        stats.internal = stats.output;
        stats.profile = "Profile S";
        let panel = layout(&stats, "d646c6a", [None; SPARK_SAMPLES]);
        assert_eq!(panel.text[3].value, "80.0");
        let setup = &panel.text[20..];
        assert_eq!(setup[0].value, "Series S  RT");
        assert_eq!((&*setup[1].value, setup[1].colour), ("on", STATUS_ON));
        assert_eq!((&*setup[3].value, setup[3].colour), ("on", STATUS_ON));
        assert_eq!(setup[4].value, "4K Stut 3");
    }

    #[test]
    fn wide_values_fit_the_bitmap() {
        let stats = Stats {
            ms: 0.001,
            low: 1_000_000.0,
            cpu: Some(100.0),
            gpu: Some(100.0),
            vram: u64::MAX,
            budget: u64::MAX,
            ram: u64::MAX,
            profile: "Profile X",
            output: [u32::MAX, u32::MAX],
            internal: [u32::MAX - 1, u32::MAX - 1],
            stutters: 300,
            ..Stats::default()
        };
        let panel = layout(&stats, "abcdef0", [None; SPARK_SAMPLES]);
        assert!(panel.width <= WIDTH);
        for text in &panel.text {
            let [left, top, right, bottom] = text.area;
            assert!(left >= PAD && right <= panel.width - PAD);
            assert_eq!(
                right - left,
                text.value.chars().count() as u32 * text.size.advance()
            );
            assert!(bottom <= HEIGHT && bottom - top >= ROW);
        }
        assert!(panel.bar_left + BAR_WIDTH <= panel.width - PAD);
        assert!(rasterize(&panel, Scale::for_output(2160, false), false).is_some());
    }

    #[test]
    fn output_2160_keeps_the_approved_panel_scale() {
        let scale = Scale::for_output(2160, true);
        assert_eq!(scale, Scale::for_output(2160, false));
        assert_eq!(scale.size(), (3 * WIDTH, 3 * HEIGHT));
        assert_eq!(font::em(TextSize::Normal, scale), 48);
        assert_eq!(font::em(TextSize::Fps, scale), 77);
    }

    #[test]
    fn output_1440_uses_two_thirds_of_the_4k_panel_scale() {
        let scale = Scale::for_output(1440, true);
        assert_eq!(scale.size(), (2 * WIDTH, 2 * HEIGHT));
        assert_eq!(font::em(TextSize::Normal, scale), 32);
        assert_eq!(font::em(TextSize::Fps, scale), 51);
    }

    #[test]
    fn output_1080_uses_half_of_the_4k_panel_scale_when_enabled() {
        let scale = Scale::for_output(1080, true);
        assert_eq!(scale.size(), (3 * WIDTH / 2, 3 * HEIGHT / 2));
        assert_eq!(font::em(TextSize::Normal, scale), 24);
        assert_eq!(font::em(TextSize::Fps, scale), 38);
        assert_eq!(
            Scale::for_output(1080, false).size(),
            (2 * WIDTH, 2 * HEIGHT)
        );
    }

    #[test]
    fn short_outputs_keep_the_minimum_vt323_size() {
        for height in [0, 480, 719, 720] {
            let scale = Scale::for_output(height, true);
            assert_eq!(scale, Scale::ONE);
            assert_eq!(font::em(TextSize::Normal, scale), 16);
        }
    }

    #[test]
    fn vt323_draws_coloured_text_at_whole_and_fractional_scales() {
        assert!(font::loaded());
        let panel = layout(&Stats::default(), "abc1234", [None; SPARK_SAMPLES]);
        let whole_scales = (1..=6).map(|step| Scale::for_output(step * SCALE_UNIT, false));
        for scale in whole_scales.chain([Scale::for_output(1080, true)]) {
            let (width, height) = scale.size();
            let mut picture = pixel_buffer((width * height) as usize).unwrap();
            assert!(font::gdi(&panel, scale, &mut picture));
            for text in &panel.text {
                let [left, top, right, bottom] = text.area.map(|p| scale.pixels(p));
                let mut pixels = (top..bottom)
                    .flat_map(|y| {
                        &picture[(y * width + left) as usize..(y * width + right) as usize]
                    })
                    .filter(|&&pixel| pixel != 0)
                    .peekable();
                assert!(pixels.peek().is_some(), "{scale:?} {:?}", text.value);
                assert!(pixels.all(|pixel| pixel & 0xff_ffff == text.colour));
            }
            panel_marks(&panel, scale, &mut picture);
            assert_eq!(rasterize(&panel, scale, true).unwrap(), picture);
        }
    }

    #[test]
    fn frame_history_keeps_last_sixty_frames_and_expires_stutters() {
        let start = Instant::now();
        let mut history = History::new(0);
        let ms = Duration::from_millis;
        history.frame(start + ms(200), ms(200), 500);
        history.frame(start + ms(400), ms(200), 1000);
        assert!(history.stutters.is_empty());
        history.frame(start + ms(601), ms(201), 1500);
        assert_eq!(history.stutters.len(), 1);
        for i in 1..=60 {
            history.frame(start + ms(601 + i * 16), ms(16), 1500 + i * 500);
        }
        assert!(history.spark.iter().all(|&ms| ms == Some(16.0)));
        history.frame(start + ms(60_600), ms(16), 32000);
        assert_eq!(history.stutters.len(), 1);
        history.frame(start + ms(60_601), ms(16), 32500);
        assert!(history.stutters.is_empty());
    }

    #[test]
    fn stutters_exclude_boot_loading_and_boundary_frames() {
        let start = Instant::now();
        let mut history = History::new(1000);
        for (index, drawn) in [1010, 1020, 1520, 2020, 2025, 2030, 2530, 3030]
            .into_iter()
            .enumerate()
        {
            let elapsed = Duration::from_millis(250);
            history.frame(start + elapsed * (index as u32 + 1), elapsed, drawn);
        }
        assert_eq!(history.stutters.len(), 2);
        assert_eq!(history.stutters[0], start + Duration::from_secs(1));
        assert_eq!(history.stutters[1], start + Duration::from_secs(2));
    }

    #[test]
    fn colour_threshold_boundaries() {
        for (fps, colour) in [
            (9.99, CRITICAL),
            (10.0, NEAR_LIMIT),
            (10.01, NEAR_LIMIT),
            (14.99, NEAR_LIMIT),
            (15.0, NORMAL),
            (15.01, NORMAL),
        ] {
            assert_eq!(fps_colour(fps), colour, "{fps} FPS");
        }
        for (ms, colour) in [
            (66.99, NORMAL),
            (67.0, NORMAL),
            (67.01, NEAR_LIMIT),
            (99.99, NEAR_LIMIT),
            (100.0, NEAR_LIMIT),
            (100.01, CRITICAL),
        ] {
            assert_eq!(frame_colour(ms), colour, "{ms} ms");
        }
        for (pct, colour) in [
            (84.99, NORMAL),
            (85.0, NEAR_LIMIT),
            (85.01, NEAR_LIMIT),
            (94.99, NEAR_LIMIT),
            (95.0, NEAR_LIMIT),
            (95.01, CRITICAL),
        ] {
            assert_eq!(pressure_colour(pct), colour, "{pct}%");
        }
        for (free, colour) in [
            (2 * GIB - 1, CRITICAL),
            (2 * GIB, NEAR_LIMIT),
            (2 * GIB + 1, NEAR_LIMIT),
            (4 * GIB - 1, NEAR_LIMIT),
            (4 * GIB, NEAR_LIMIT),
            (4 * GIB + 1, NORMAL),
        ] {
            assert_eq!(ram_colour(free), colour, "{free} bytes free");
        }
    }

    #[test]
    fn failed_font_registration_falls_back_to_five_by_seven_dots() {
        let loaded = font::register(b"invalid font");
        assert!(!loaded);
        let panel = layout(&Stats::default(), "abc1234", [None; SPARK_SAMPLES]);
        for height in [720, 1080, 1440, 2160] {
            let scale = Scale::for_output(height, true);
            let picture = rasterize(&panel, scale, loaded).unwrap();
            // The top of the 5×7 V has one dot at each edge.
            let top =
                scale.pixels(1) + (scale.pixels(1 + ROW) - scale.pixels(1) - scale.pixels(7)) / 2;
            let start = (top * scale.pixels(WIDTH) + scale.pixels(PAD)) as usize;
            let stroke = scale.pixels(1) as usize;
            assert!(
                picture[start..start + stroke]
                    .iter()
                    .all(|&p| p == (0xff00_0000 | WORDMARK_ORANGE))
            );
            assert_eq!(picture[start + stroke], 0);
        }
    }

    #[test]
    fn rasterizer_packs_value_colours_and_vram_bar() {
        let mut stats = Stats {
            ms: 110.0,
            low: 12.0,
            cpu: Some(85.0),
            gpu: Some(96.0),
            vram: 95,
            budget: 100,
            ram_free: Some(GIB),
            ..Stats::default()
        };
        for (used, expected, bar_colour) in [
            (0, NORMAL, VRAM_BLUE),
            (84, NORMAL, VRAM_BLUE),
            (85, NEAR_LIMIT, VRAM_YELLOW),
            (95, NEAR_LIMIT, VRAM_YELLOW),
            (96, CRITICAL, CRITICAL),
            (105, CRITICAL, CRITICAL),
        ] {
            stats.vram = used;
            let mut spark = [None; SPARK_SAMPLES];
            spark[..3].copy_from_slice(&[Some(50.0), Some(80.0), Some(120.0)]);
            let layout = layout(&stats, "abc1234", spark);
            let picture = rasterize(&layout, Scale::ONE, false).unwrap();
            for (index, colour) in [
                (3, CRITICAL),
                (5, NEAR_LIMIT),
                (6, CRITICAL),
                (9, NEAR_LIMIT),
                (11, CRITICAL),
                (17, expected),
                (19, CRITICAL),
            ] {
                let [left, top, right, bottom] = layout.text[index].area;
                let mut pixels = (top..bottom)
                    .flat_map(|y| (left..right).map(move |x| (y * WIDTH + x) as usize))
                    .map(|i| picture[i])
                    .filter(|pixel| *pixel != 0)
                    .peekable();
                assert!(pixels.peek().is_some(), "text {index}");
                assert!(
                    pixels.all(|pixel| pixel & 0xff_ffff == colour),
                    "text {index}"
                );
            }
            let filled = (f64::from(BAR_WIDTH) * used.min(100) as f64 / 100.0).round() as usize;
            for y in BAR_TOP..BAR_TOP + BAR_HEIGHT {
                let start = (y * WIDTH + layout.bar_left) as usize;
                let end = start + BAR_WIDTH as usize;
                assert!(
                    picture[start..start + filled]
                        .iter()
                        .all(|&p| p == (0xff00_0000 | bar_colour))
                );
                assert!(picture[start + filled..end].iter().all(|&p| p == TRACK));
            }
            for y in [BAR_TOP - 1, BAR_TOP + BAR_HEIGHT] {
                assert_eq!(picture[(y * WIDTH + layout.bar_left) as usize], 0);
            }
            assert_eq!(picture[0], 0xff00_0000 | TURQUOISE_SEA);
            for (sample, (offset, colour)) in [(17, NORMAL), (14, NEAR_LIMIT), (9, CRITICAL)]
                .into_iter()
                .enumerate()
            {
                assert_eq!(
                    picture
                        [((SPARK_TOP + offset) * WIDTH + spark_x(layout.width, sample)) as usize],
                    0xff00_0000 | colour
                );
            }
        }
        stats.budget = 0;
        let layout = layout(&stats, "abc1234", [None; SPARK_SAMPLES]);
        assert_eq!(layout.text[17].value, "0.0/n/a");
        assert_eq!(
            rasterize(&layout, Scale::ONE, false).unwrap()
                [(BAR_TOP * WIDTH + layout.bar_left) as usize],
            0
        );
    }
}
