//! The opt-in stats panel is drawn into the presented image. Its CPU bitmap
//! is rebuilt twice a second, and the present list blends it over the game.

use std::collections::VecDeque;
use std::ptr::null_mut;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_F3};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

use super::{Host, HostList, transition};
use crate::klbf_bench;

const EVERY: Duration = Duration::from_millis(500);
// None selects the built-in pixel font. Some selects a Windows font face.
const GDI_FONT: Option<&str> = None;
// The GPU buffer has a fixed row stride. The viewport follows the longest
// line so changing digit counts never requires a new GPU resource.
const WIDTH: u32 = 384;
const CELL: u32 = 6;
const PAD: u32 = CELL;
const ROW: u32 = 10;
const PERF_TOP: u32 = 1 + ROW;
const PERF_HEIGHT: u32 = 18;
const LOAD_TOP: u32 = PERF_TOP + PERF_HEIGHT + 2 * ROW;
const MEMORY_TOP: u32 = LOAD_TOP + ROW;
const SETUP_TOP: u32 = MEMORY_TOP + ROW;
const HEIGHT: u32 = SETUP_TOP + ROW + 1;
const BAR_WIDTH: u32 = 8 * CELL;
const GLYPH_HEIGHT: u32 = GLYPH.1 + 1;
const BAR_TOP: u32 = MEMORY_TOP + (ROW - GLYPH_HEIGHT) / 2;
const GIB: u64 = 1 << 30;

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
const STUTTER_LIMIT: Duration = Duration::from_millis(200);
const STUTTER_WINDOW: Duration = Duration::from_secs(60);
// The bench and world capture recognise the first world frame by this draw count.
const WORLD_DRAWS: u64 = 500;

struct Text {
    value: String,
    area: [u32; 4],
    zoom: u32,
    colour: u32,
}

struct Layout {
    text: Vec<Text>,
    width: u32,
    bar_left: u32,
    vram: Option<(f64, u32)>,
    spark: [Option<f64>; SPARK_SAMPLES],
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
const GLYPH: (u32, u32) = (5, 7);

fn shown() -> &'static AtomicBool {
    static SHOWN: OnceLock<AtomicBool> = OnceLock::new();
    // (VIvid 1/12, user) On by default: the panel is the one place the stats show; `VICTORY_PANEL=0` hides it.
    SHOWN.get_or_init(|| {
        let on = std::env::var_os("VICTORY_PANEL").is_none_or(|v| v != "0");
        AtomicBool::new(on)
    })
}

/// Whether the panel is on screen now (on unless `VICTORY_PANEL=0`, toggled with F3). While it is, the window
/// title carries no figures of its own, so only one set of stats is ever shown.
pub(crate) fn showing() -> bool {
    shown().load(Ordering::Relaxed)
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

/// The pixel font scales in whole steps based on the output height.
fn scale(height: u32) -> u32 {
    // (user 2 Dec: "immensely small") the 4K output is usually shown in a ~1080p window: 1.5x the old scale (2x was too big)
    (height.saturating_add(360) / 720).clamp(1, 6)
}

const fn size(scale: u32) -> (u32, u32) {
    (WIDTH * scale, HEIGHT * scale)
}

/// Seven rows of five dots, the leftmost the highest bit.
#[rustfmt::skip]
const fn glyph(c: u8) -> [u8; 7] {
    match c {
        b'0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        b'1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        b'2' => [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111],
        b'3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        b'4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        b'5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        b'6' => [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
        b'7' => [0b11111, 0b00001, 0b00010, 0b00010, 0b00100, 0b00100, 0b00100],
        b'8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        b'9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
        b'A' => [0b00100, 0b01010, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001],
        b'B' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110],
        b'C' => [0b01111, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b01111],
        b'D' => [0b11110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11110],
        b'E' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
        b'F' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000],
        b'G' => [0b01111, 0b10000, 0b10000, 0b10011, 0b10001, 0b10001, 0b01111],
        b'H' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        b'I' => [0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        b'J' => [0b00111, 0b00010, 0b00010, 0b00010, 0b00010, 0b10010, 0b01100],
        b'K' => [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001],
        b'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
        b'M' => [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001],
        b'N' => [0b10001, 0b11001, 0b11001, 0b10101, 0b10011, 0b10011, 0b10001],
        b'O' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        b'P' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
        b'Q' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101],
        b'R' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
        b'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
        b'T' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        b'U' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        b'V' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
        b'W' => [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001],
        b'X' => [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001],
        b'Y' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
        b'a' => [0, 0, 0b01110, 0b00001, 0b01111, 0b10001, 0b01111],
        b'b' => [0b10000, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b11110],
        b'c' => [0, 0, 0b01111, 0b10000, 0b10000, 0b10000, 0b01111],
        b'e' => [0, 0, 0b01110, 0b10001, 0b11111, 0b10000, 0b01111],
        b'f' => [0b00011, 0b00100, 0b01110, 0b00100, 0b00100, 0b00100, 0b00100],
        b'm' => [0, 0, 0b11010, 0b10101, 0b10101, 0b10101, 0b10101],
        b'n' => [0, 0, 0b11110, 0b10001, 0b10001, 0b10001, 0b10001],
        b's' => [0, 0, 0b01111, 0b10000, 0b01110, 0b00001, 0b11110],
        b'i' => [0b00100, 0, 0b01100, 0b00100, 0b00100, 0b00100, 0b01110],
        b'v' => [0, 0, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
        b'd' => [0b00001, 0b00001, 0b01101, 0b10011, 0b10001, 0b10011, 0b01101],
        b'Z' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111],
        b'.' => [0, 0, 0, 0, 0, 0b01100, 0b01100],
        b'(' => [0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010],
        b')' => [0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000],
        b'/' => [0b00001, 0b00010, 0b00010, 0b00100, 0b01000, 0b01000, 0b10000],
        b'-' => [0, 0, 0, 0b11111, 0, 0, 0],
        b'+' => [0, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0],
        0xb7 => [0, 0, 0, 0b00100, 0, 0, 0],
        b'%' => [0b11001, 0b11001, 0b00010, 0b00100, 0b01000, 0b10011, 0b10011],
        b'|' => [0b00100; 7],
        b'>' => [0, 0b10000, 0b01000, 0b00100, 0b01000, 0b10000, 0],
        b' ' => [0; 7],
        _ if c.is_ascii_lowercase() => glyph(c.to_ascii_uppercase()),
        _ => [0b11111, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11111],
    }
}

fn spark_x(width: u32, sample: usize) -> u32 {
    PAD + sample as u32 * (width - 2 * PAD - 1) / (SPARK_SAMPLES as u32 - 1)
}

fn panel_marks(layout: &Layout, scale: u32, picture: &mut [u32]) {
    let width = (WIDTH * scale) as usize;
    for row in picture.chunks_exact_mut(width) {
        row[..(2 * scale) as usize].fill(0xff00_0000 | TURQUOISE_SEA);
    }
    let mut previous = None;
    for (i, sample) in layout.spark.iter().copied().enumerate() {
        let Some(ms) = sample else {
            previous = None;
            continue;
        };
        let y = SPARK_TOP + SPARK_HEIGHT
            - 1
            - (ms.clamp(0.0, 200.0) / 200.0 * f64::from(SPARK_HEIGHT - 1)).round() as u32;
        let pixel = 0xff00_0000 | frame_colour(ms);
        let x = (spark_x(layout.width, i) * scale) as usize;
        let (last_x, last_y) = previous.unwrap_or((x, y));
        for py in last_y * scale..(last_y + 1) * scale {
            let start = py as usize * width;
            picture[start + last_x..start + x + scale as usize].fill(pixel);
        }
        for py in y.min(last_y) * scale..(y.max(last_y) + 1) * scale {
            let start = py as usize * width + x;
            picture[start..start + scale as usize].fill(pixel);
        }
        previous = Some((x + scale as usize, y));
    }
    vram_bar(layout, scale, picture);
}

fn vram_bar(layout: &Layout, scale: u32, picture: &mut [u32]) {
    let Some((percent, pressure)) = layout.vram else {
        return;
    };
    let colour = match pressure {
        CRITICAL => CRITICAL,
        NEAR_LIMIT => VRAM_YELLOW,
        _ => VRAM_BLUE,
    };
    let extent = BAR_WIDTH * scale;
    let filled = (percent.clamp(0.0, 100.0) * f64::from(extent) / 100.0).round() as usize;
    for y in BAR_TOP * scale..(BAR_TOP + GLYPH_HEIGHT) * scale {
        let start = ((y * WIDTH + layout.bar_left) * scale) as usize;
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

/// Rasterize the panel in the built-in pixel font.
fn dots(layout: &Layout, scale: u32) -> Option<Vec<u32>> {
    let (width, height) = size(scale);
    let mut picture = pixel_buffer((width * height) as usize)?;
    for text in &layout.text {
        let [left, top, _, bottom] = text.area;
        let zoom = text.zoom;
        let y = top + (bottom - top - GLYPH_HEIGHT * zoom) / 2;
        let dot = zoom * scale;
        let stroke = dot + dot.div_ceil(2);
        for (column, c) in text.value.chars().enumerate() {
            let c = u8::try_from(c).unwrap_or(b'?');
            let x = left + column as u32 * CELL * zoom;
            let glyph = glyph(c);
            for dy in 0..GLYPH_HEIGHT {
                let bits = glyph[(dy * GLYPH.1 / GLYPH_HEIGHT) as usize];
                for dx in 0..GLYPH.0 {
                    if (bits >> (GLYPH.0 - 1 - dx)) & 1 != 0 {
                        let left = x * scale + dx * dot;
                        // Thicken horizontally while leaving a pixel between characters.
                        let wide = stroke.min((CELL - dx) * dot - 1);
                        let top = y * scale + dy * dot;
                        for py in top..top + dot {
                            let at = (py * width + left) as usize;
                            picture[at..at + wide as usize].fill(0xff00_0000 | text.colour);
                        }
                    }
                }
            }
        }
    }
    panel_marks(layout, scale, &mut picture);
    Some(picture)
}

/// Rasterize white text for coverage, then pack coverage and each cell's RGB.
fn gdi(layout: &Layout, scale: u32, name: &str) -> Option<Vec<u32>> {
    let (width, height) = size(scale);
    let face: Vec<u16> = name.encode_utf16().chain([0]).collect();
    // SAFETY: the DC, font and bitmap belong to this call. The DIB is read
    // only after GdiFlush, within its width * height * 4 bytes.
    unsafe {
        let dc = CreateCompatibleDC(null_mut());
        if dc.is_null() {
            return None;
        }
        let fonts = [1, 2].map(|zoom| {
            CreateFontW(
                -((10 * zoom * scale) as i32),
                (CELL * zoom * scale) as i32,
                0,
                0,
                400,
                0,
                0,
                0,
                1,
                0,
                0,
                ANTIALIASED_QUALITY as u32,
                0,
                face.as_ptr(),
            )
        });
        let info = klbf_bench::dib_info(width as i32, height as i32);
        let mut bits = null_mut();
        let dib = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        let mut picture = None;
        if fonts.iter().all(|font| !font.is_null()) && !dib.is_null() && !bits.is_null() {
            let old_bitmap = SelectObject(dc, dib);
            if !old_bitmap.is_null() {
                let len = (width * height) as usize;
                std::ptr::write_bytes(bits.cast::<u32>(), 0, len);
                // GDI silently substitutes another face when name is unavailable.
                let selected = fonts.iter().all(|&font| {
                    let mut actual = [0u16; LF_FACESIZE as usize];
                    !SelectObject(dc, font).is_null()
                        && GetTextFaceW(dc, actual.len() as i32, actual.as_mut_ptr()) > 0
                        && String::from_utf16_lossy(
                            &actual[..actual.iter().position(|&c| c == 0).unwrap_or(actual.len())],
                        )
                        .eq_ignore_ascii_case(name)
                });
                let configured = selected
                    && SetBkMode(dc, TRANSPARENT as i32) != 0
                    && SetTextColor(dc, 0x00ff_ffff) != u32::MAX;
                let drawn = configured
                    && layout.text.iter().all(|text| {
                        let font = fonts[(text.zoom - 1) as usize];
                        if SelectObject(dc, font).is_null() {
                            return false;
                        }
                        let encoded: Vec<u16> = text.value.encode_utf16().collect();
                        let [left, top, right, bottom] = text.area.map(|p| (p * scale) as i32);
                        let mut rect = windows_sys::Win32::Foundation::RECT {
                            left,
                            top,
                            right,
                            bottom,
                        };
                        DrawTextW(
                            dc,
                            encoded.as_ptr(),
                            encoded.len() as i32,
                            &mut rect,
                            DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
                        ) != 0
                    });
                if GdiFlush() != 0 && drawn {
                    let pixels = std::slice::from_raw_parts(bits.cast::<u32>(), len);
                    if let Some(mut packed) = pixel_buffer(len) {
                        for text in &layout.text {
                            let [left, top, right, bottom] = text.area.map(|p| p * scale);
                            for y in top..bottom {
                                let start = (y * width + left) as usize;
                                let end = (y * width + right) as usize;
                                for (dst, src) in
                                    packed[start..end].iter_mut().zip(&pixels[start..end])
                                {
                                    let coverage = (src >> 8) & 255;
                                    if coverage != 0 {
                                        *dst = (coverage << 24) | text.colour;
                                    }
                                }
                            }
                        }
                        panel_marks(layout, scale, &mut packed);
                        picture = Some(packed);
                    }
                }
            }
        }
        DeleteDC(dc);
        for font in fonts {
            if !font.is_null() {
                DeleteObject(font);
            }
        }
        if !dib.is_null() {
            DeleteObject(dib);
        }
        picture
    }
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
    let gib = |bytes: u64| bytes as f64 / GIB as f64;
    let usage = |n: Option<f64>| n.map_or_else(|| "n/a".into(), |n| format!("{n:.0}"));
    let dims = |[w, h]: [u32; 2]| -> String {
        match (w, h) {
            (0, _) | (_, 0) => "n/a".into(),
            (3840, 2160) => "4K".into(),
            (7680, 4320) => "8K".into(),
            _ => h.to_string(),
        }
    };
    let status = |enabled| {
        if enabled {
            ("ON", 1, STATUS_ON)
        } else {
            ("OFF", 1, STATUS_OFF)
        }
    };
    let base = 1000.0 / s.ms.max(0.001);
    let fps = if s.fg { s.shown_fps.max(base) } else { base };
    let render = if s.internal == s.output || s.internal.contains(&0) {
        dims(s.output)
    } else {
        format!("{}>{}", dims(s.internal), dims(s.output))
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
    let mut row = |top, height, runs: &[(&str, u32, u32)]| {
        let mut left = PAD;
        for &(value, zoom, colour) in runs {
            let ink = value.trim();
            let end = left + value.chars().count() as u32 * CELL * zoom;
            if !ink.is_empty() {
                let start = left + (value.len() - value.trim_start().len()) as u32 * CELL * zoom;
                let right = start + ink.chars().count() as u32 * CELL * zoom;
                text.push(Text {
                    value: ink.into(),
                    area: [start, top, right, top + height],
                    zoom,
                    colour,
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
            ("VIvid", 1, WORDMARK_ORANGE),
            (
                &format!("  \u{b7} {}", commit.chars().take(7).collect::<String>()),
                1,
                DIM,
            ),
        ],
    );
    row(
        PERF_TOP,
        PERF_HEIGHT,
        &[
            ("FPS ", 1, DIM),
            (&format!("{fps:.1}"), 2, fps_colour(fps)),
            ("  1% ", 1, DIM),
            (&format!("{:.1}", s.low), 1, fps_colour(s.low)),
            ("  ", 1, DIM),
            (&format!("{:.0}", s.ms), 1, frame_colour(s.ms)),
            (" ms", 1, DIM),
        ],
    );
    row(
        LOAD_TOP,
        ROW,
        &[
            ("CPU ", 1, DIM),
            (&usage(s.cpu), 1, s.cpu.map_or(NORMAL, pressure_colour)),
            ("  GPU ", 1, DIM),
            (&usage(s.gpu), 1, s.gpu.map_or(NORMAL, pressure_colour)),
            ("  PREP ", 1, DIM),
            (&format!("{:.0}", s.pipe_ms[0]), 1, NORMAL),
            ("  IDLE ", 1, DIM),
            (&format!("{:.0}", s.pipe_ms[1]), 1, NORMAL),
        ],
    );
    let bar_left = PAD + (6 + used.chars().count() as u32) * CELL;
    row(
        MEMORY_TOP,
        ROW,
        &[
            ("VRAM ", 1, DIM),
            (&used, 1, vram.map_or(NORMAL, |(_, colour)| colour)),
            ("         ", 1, DIM), // One space and eight characters for the meter.
            ("  RAM ", 1, DIM),
            (
                &format!("{:.1}", gib(s.ram)),
                1,
                s.ram_free.map_or(NORMAL, ram_colour),
            ),
        ],
    );
    row(
        SETUP_TOP,
        ROW,
        &[
            (&format!("SERIES {profile}  RT "), 1, DIM),
            status(s.rt),
            ("  FG ", 1, DIM),
            status(s.fg),
            (&format!("  {render}  STUT {}", s.stutters), 1, DIM),
        ],
    );
    Layout {
        text,
        width,
        bar_left,
        vram,
        spark,
    }
}

fn pipe_totals() -> [u64; 2] {
    use crate::framelog::{T, total};
    [total(T::PrepareUs), total(T::CardIdleBehindUs)]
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
#define RS "SRV(t0, visibility=SHADER_VISIBILITY_PIXEL), RootConstants(num32BitConstants=1, b0)"
ByteAddressBuffer pixels : register(t0);
cbuffer C : register(b0) { uint width; };
[RootSignature(RS)]
float4 vs(uint id : SV_VertexID) : SV_Position {
    float2 uv = float2((id << 1) & 2, id & 2);
    return float4(uv * float2(2, -2) + float2(-1, 1), 0, 1);
}
[RootSignature(RS)]
float4 ps(float4 pos : SV_Position) : SV_Target {
    uint2 xy = uint2(pos.xy);
    uint pixel = pixels.Load(4 * (xy.y * width + xy.x));
    float text = (pixel >> 24) / 255.0;
    float3 colour = float3((pixel >> 16) & 255, (pixel >> 8) & 255, pixel & 255) / 255.0;
    float3 background = float3((PANEL_BACKGROUND >> 16) & 255, (PANEL_BACKGROUND >> 8) & 255, PANEL_BACKGROUND & 255) / 255.0;
    float base = 0.88 * (1.0 - text);
    float alpha = base + text;
    return float4((colour * text + background * base) / alpha, alpha);
}
"#;

struct Bitmap {
    format: DXGI_FORMAT,
    scale: u32,
    card: ID3D12Resource,
    root: ID3D12RootSignature,
    pipeline: ID3D12PipelineState,
}

impl Bitmap {
    fn new(host: &Host, format: DXGI_FORMAT, scale: u32) -> windows::core::Result<Self> {
        let source = format!("#define PANEL_BACKGROUND {BLACK_PEARL}u\n{SOURCE}");
        let (root, pipeline) = crate::klbf_keys::blended_pipeline(&host.device, format, &source)?;
        let (width, height) = size(scale);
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
    pipe: [u64; 2],
    cpu: u64,
    gpu: [u64; 2],
    gpu_pct: Option<f64>,
    layout: Option<Layout>,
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
            pipe: [0; 2],
            cpu: 0,
            gpu: [0; 2],
            gpu_pct: None,
            layout: None,
            changed: false,
            bitmap: None,
        }
    }

    pub(super) fn frame(&mut self, host: &Host, framegen: bool) {
        if pressed() {
            shown().fetch_xor(true, Ordering::Relaxed);
        }
        if !shown().load(Ordering::Relaxed) {
            self.since = None;
            self.frame_ms.clear();
            self.layout = None;
            return;
        }
        let now = Instant::now();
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

        let [budget, vram, ..] = host.video_memory().unwrap_or_default();
        let (profile, output, internal, _) = klbf_bench::panel_output();
        let pipe = pipe_totals();
        let pipe_ms =
            std::array::from_fn(|i| pipe[i].saturating_sub(self.pipe[i]) as f64 / 1000.0 / frames);
        self.pipe = pipe;
        self.layout = Some(layout(
            &Stats {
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
            },
            env!("KLBF_SHA"),
            self.history.spark,
        ));
        self.changed = true;
    }

    /// Blend into the same back buffer the title was just copied into.
    pub(super) fn draw(
        &mut self,
        host: &Host,
        commands: &HostList,
        back: &ID3D12Resource,
        (width, height): (u32, u32),
        format: DXGI_FORMAT,
    ) {
        let Some(layout) = &self.layout else { return };
        #[cfg(feature = "diagnostics")]
        let _ours = crate::replay::record::unrecorded();
        let scale = scale(height);
        if self
            .bitmap
            .as_ref()
            .is_none_or(|b| (b.format, b.scale) != (format, scale))
        {
            if !self.changed {
                return;
            }
            match Bitmap::new(host, format, scale) {
                Ok(bitmap) => self.bitmap = Some(bitmap),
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
        let (w, h) = size(scale);
        commands.keep(&bitmap.card);
        if self.changed {
            let bytes = u64::from(w) * u64::from(h) * 4;
            let Some((upload, mapped)) = host.upload_buffer(bytes) else {
                return;
            };
            let Some(pixels) = GDI_FONT
                .and_then(|name| gdi(layout, scale, name))
                .or_else(|| dots(layout, scale))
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
        let (w_clip, h_clip) = ((layout.width * scale).min(width), h.min(height));
        // SAFETY: an open list and live resources. The scissor stays within
        // both the bitmap and the back buffer, which is restored for the caller.
        unsafe {
            list.ResourceBarrier(&[transition(
                back,
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_RENDER_TARGET,
            )]);
            list.OMSetRenderTargets(1, Some(&rtv), false, None);
            list.SetGraphicsRootSignature(&bitmap.root);
            list.SetPipelineState(&bitmap.pipeline);
            list.SetGraphicsRootShaderResourceView(0, bitmap.card.GetGPUVirtualAddress());
            list.SetGraphicsRoot32BitConstant(1, w, 0);
            list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            list.RSSetViewports(&[D3D12_VIEWPORT {
                Width: w_clip as f32,
                Height: h_clip as f32,
                MaxDepth: 1.0,
                ..Default::default()
            }]);
            list.RSSetScissorRects(&[RECT {
                left: 0,
                top: 0,
                right: w_clip as i32,
                bottom: h_clip as i32,
            }]);
            list.DrawInstanced(3, 1, 0, 0);
            list.ResourceBarrier(&[transition(
                back,
                D3D12_RESOURCE_STATE_RENDER_TARGET,
                D3D12_RESOURCE_STATE_COPY_DEST,
            )]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            (1, "VIvid  \u{b7} d646c6a"),
            (PERF_TOP, "FPS 8.4  1% 6.5  118 ms"),
            (LOAD_TOP, "CPU 47  GPU 64  PREP 53  IDLE 8"),
            (MEMORY_TOP, "VRAM 6.7/6.9           RAM 19.6"),
            (SETUP_TOP, "SERIES X  RT OFF  FG OFF  1080>4K  STUT 3"),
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
            ("OFF", STATUS_OFF)
        );
        assert_eq!(
            (&*panel.text[23].value, panel.text[23].colour),
            ("OFF", STATUS_OFF)
        );
        let longest = panel.text.iter().map(|text| text.area[2]).max().unwrap();
        assert_eq!(panel.width, longest + PAD);
        assert_eq!(panel.bar_left, PAD + "VRAM 6.7/6.9 ".len() as u32 * CELL);
        assert_eq!(spark_x(panel.width, 0), PAD);
        assert_eq!(
            spark_x(panel.width, SPARK_SAMPLES - 1),
            panel.width - PAD - 1
        );
        assert_eq!(SPARK_HEIGHT, 2 * ROW);
        assert_eq!(panel.text.iter().filter(|t| t.zoom == 2).count(), 1);
        assert_eq!(panel.text[3].zoom, 2);

        stats.rt = true;
        stats.fg = true;
        stats.shown_fps = 80.0;
        stats.internal = stats.output;
        stats.profile = "Profile S";
        let panel = layout(&stats, "d646c6a", [None; SPARK_SAMPLES]);
        assert_eq!(panel.text[3].value, "80.0");
        let setup = &panel.text[20..];
        assert_eq!(setup[0].value, "SERIES S  RT");
        assert_eq!((&*setup[1].value, setup[1].colour), ("ON", STATUS_ON));
        assert_eq!((&*setup[3].value, setup[3].colour), ("ON", STATUS_ON));
        assert_eq!(setup[4].value, "4K  STUT 3");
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
    fn pixel_font_uses_bold_strokes_at_the_same_cell_scale() {
        let panel = layout(&Stats::default(), "abc1234", [None; SPARK_SAMPLES]);
        for scale in [1, 2, 3] {
            let picture = dots(&panel, scale).unwrap();
            // The top of the V has a single dot at the left edge of the cell.
            let start = ((2 * scale) * (WIDTH * scale) + PAD * scale) as usize;
            let stroke = (scale + scale.div_ceil(2)) as usize;
            assert!(
                picture[start..start + stroke]
                    .iter()
                    .all(|&p| p == (0xff00_0000 | WORDMARK_ORANGE))
            );
            assert_eq!(picture[start + stroke], 0);
            assert_eq!(picture[start + (CELL * scale - 1) as usize], 0);
        }
    }

    #[test]
    fn rasterizers_pack_value_colours_and_vram_bar() {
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
            let mut pictures = vec![dots(&layout, 1).unwrap()];
            pictures.extend(gdi(&layout, 1, "Consolas"));
            for picture in pictures {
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
                for y in BAR_TOP..BAR_TOP + GLYPH_HEIGHT {
                    let start = (y * WIDTH + layout.bar_left) as usize;
                    let end = start + BAR_WIDTH as usize;
                    assert!(
                        picture[start..start + filled]
                            .iter()
                            .all(|&p| p == (0xff00_0000 | bar_colour))
                    );
                    assert!(picture[start + filled..end].iter().all(|&p| p == TRACK));
                }
                for y in [BAR_TOP - 1, BAR_TOP + GLYPH_HEIGHT] {
                    assert_eq!(picture[(y * WIDTH + layout.bar_left) as usize], 0);
                }
                assert_eq!(picture[0], 0xff00_0000 | TURQUOISE_SEA);
                for (offset, (y, colour)) in [(43, NORMAL), (40, NEAR_LIMIT), (37, CRITICAL)]
                    .into_iter()
                    .enumerate()
                {
                    assert_eq!(
                        picture[(y * WIDTH + spark_x(layout.width, offset)) as usize],
                        0xff00_0000 | colour
                    );
                }
            }
        }
        stats.budget = 0;
        let layout = layout(&stats, "abc1234", [None; SPARK_SAMPLES]);
        assert_eq!(layout.text[17].value, "0.0/n/a");
        assert!(gdi(&layout, 1, "VIvidMissingFace").is_none());
        assert_eq!(
            dots(&layout, 1).unwrap()[(BAR_TOP * WIDTH + layout.bar_left) as usize],
            0
        );
    }
}
