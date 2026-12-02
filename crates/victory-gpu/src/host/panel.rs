//! The opt-in stats panel is drawn into the presented image. Its CPU bitmap
//! is rebuilt twice a second, and the present list blends it over the game.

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
const WIDTH: u32 = 432;
const ROWS: usize = 7;
const ROW_HEIGHT: u32 = 22;
const PAD: u32 = 8;
const FONT_PX: u32 = 17;
const GLYPH: (u32, u32) = (5, 7);
const CELL: (u32, u32) = (6, 9);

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

/// Pixels at 1080p and 4K use one and two times the base layout.
fn scale(height: u32) -> u32 {
    (height.saturating_add(540) / 1080).clamp(1, 4)
}

const fn size(scale: u32) -> (u32, u32) {
    (WIDTH * scale, (ROWS as u32 * ROW_HEIGHT + 2 * PAD) * scale)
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
        b'Z' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111],
        b'.' => [0, 0, 0, 0, 0, 0b01100, 0b01100],
        b'/' => [0b00001, 0b00010, 0b00010, 0b00100, 0b01000, 0b01000, 0b10000],
        b'-' => [0, 0, 0, 0b11111, 0, 0, 0],
        b'%' => [0b11001, 0b11001, 0b00010, 0b00100, 0b01000, 0b10011, 0b10011],
        b'|' => [0b00100; 7],
        b'>' => [0, 0b10000, 0b01000, 0b00100, 0b01000, 0b10000, 0],
        b' ' => [0; 7],
        _ => [0b11111, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11111],
    }
}

/// The fallback uses the same bitmap and row positions as the GDI text.
fn dots(rows: &[String; ROWS], scale: u32) -> Vec<u32> {
    let (width, height) = size(scale);
    let mut picture = vec![0; (width * height) as usize];
    let columns = ((WIDTH - 2 * PAD) / CELL.0) as usize;
    for (row, text) in rows.iter().enumerate() {
        for (column, c) in text.bytes().take(columns).enumerate() {
            let x = PAD + column as u32 * CELL.0;
            let y = PAD + row as u32 * ROW_HEIGHT + (ROW_HEIGHT - GLYPH.1) / 2;
            for (dy, bits) in glyph(c.to_ascii_uppercase()).into_iter().enumerate() {
                for dx in 0..GLYPH.0 {
                    if (bits >> (GLYPH.0 - 1 - dx)) & 1 != 0 {
                        let left = (x + dx) * scale;
                        let top = (y + dy as u32) * scale;
                        for py in top..top + scale {
                            let at = (py * width + left) as usize;
                            picture[at..at + scale as usize].fill(255);
                        }
                    }
                }
            }
        }
    }
    picture
}

/// Segoe UI rasterized into a top-down 32-bit DIB, returned as grayscale coverage.
fn gdi(rows: &[String; ROWS], scale: u32) -> Option<Vec<u32>> {
    let (width, height) = size(scale);
    let face: Vec<u16> = "Segoe UI".encode_utf16().chain([0]).collect();
    // SAFETY: the DC, font and bitmap belong to this call. The DIB is read
    // only after GdiFlush, within its width * height * 4 bytes.
    unsafe {
        let dc = CreateCompatibleDC(null_mut());
        if dc.is_null() {
            return None;
        }
        let font = CreateFontW(
            -((FONT_PX * scale) as i32),
            0,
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
        );
        let info = klbf_bench::dib_info(width as i32, height as i32);
        let mut bits = null_mut();
        let dib = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        let mut picture = None;
        if !font.is_null() && !dib.is_null() && !bits.is_null() {
            let old_font = SelectObject(dc, font);
            let old_bitmap = SelectObject(dc, dib);
            if !old_font.is_null() && !old_bitmap.is_null() {
                let len = (width * height) as usize;
                std::ptr::write_bytes(bits.cast::<u32>(), 0, len);
                let configured = SetBkMode(dc, TRANSPARENT as i32) != 0
                    && SetTextColor(dc, 0x00ff_ffff) != u32::MAX;
                let drawn = configured
                    && rows.iter().enumerate().all(|(row, text)| {
                        let text: Vec<u16> = text.encode_utf16().collect();
                        let top = (PAD + row as u32 * ROW_HEIGHT) * scale;
                        let mut rect = windows_sys::Win32::Foundation::RECT {
                            left: (PAD * scale) as i32,
                            top: top as i32,
                            right: (width - PAD * scale) as i32,
                            bottom: (top + ROW_HEIGHT * scale) as i32,
                        };
                        DrawTextW(
                            dc,
                            text.as_ptr(),
                            text.len() as i32,
                            &mut rect,
                            DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
                        ) != 0
                    });
                if GdiFlush() != 0 && drawn {
                    let pixels = std::slice::from_raw_parts(bits.cast::<u32>(), len);
                    picture = Some(pixels.iter().map(|pixel| (pixel >> 8) & 255).collect());
                }
            }
        }
        DeleteDC(dc);
        if !font.is_null() {
            DeleteObject(font);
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
    total: u64,
    ram: u64,
    pool: u64,
    budget: u64,
    profile: &'static str,
    output: [u32; 2],
    internal: [u32; 2],
    upscaler: &'static str,
    rt: bool,
    fg: bool,
}

fn rows(s: &Stats, build: &str, commit: &str) -> [String; ROWS] {
    let gib = |bytes: u64| bytes as f64 / (1u64 << 30) as f64;
    let usage = |n: Option<f64>| n.map_or_else(|| "n/a".into(), |n| format!("{n:.0}%"));
    let on = |enabled: bool| if enabled { "On" } else { "Off" };
    let dims = |[w, h]: [u32; 2]| -> String {
        if w == 0 || h == 0 {
            "n/a".into()
        } else {
            format!("{w}x{h}")
        }
    };
    let cpu = usage(s.cpu);
    let load = s.gpu.map_or_else(
        || format!("CPU {cpu}"),
        |gpu| format!("CPU {cpu}  |  GPU {gpu:.0}%"),
    );
    let base_fps = 1000.0 / s.ms.max(0.001);
    let fps = if s.fg && s.shown_fps > base_fps {
        format!("{:.1} FPS (base {base_fps:.1})", s.shown_fps)
    } else {
        format!("{base_fps:.1} FPS")
    };
    [
        format!("{fps}  |  1% {:.1}  |  {:.1} ms", s.low, s.ms),
        load,
        format!(
            "VRAM {:.1}/{:.1} GiB  |  RAM {:.1} GiB",
            gib(s.vram),
            gib(s.total),
            gib(s.ram)
        ),
        format!("Texture pool {:.1}/{:.1} GiB", gib(s.pool), gib(s.budget)),
        format!(
            "{}  |  RT {}  |  FG {}",
            s.profile,
            on(s.rt),
            on(s.fg)
        ),
        // (30 Nov, user) The picture's own size first, then what it is scaled up to; only FSR is named
        // (the title's upscaler is the usual case, so no name), and one size when nothing is scaled.
        match (s.internal == s.output || s.internal[1] == 0, s.upscaler) {
            (true, _) => dims(s.output),
            (false, "FSR") => format!("{} -> {}  (FSR)", dims(s.internal), dims(s.output)),
            (false, _) => format!("{} -> {}", dims(s.internal), dims(s.output)),
        },
        format!("{build}  |  {commit}"),
    ]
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
    float text = pixels.Load(4 * (xy.y * width + xy.x)) / 255.0;
    float alpha = lerp(0.76, 1.0, text);
    return float4(float3(1, 1, 1) * (text / alpha), alpha);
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
        let (root, pipeline) = crate::klbf_keys::blended_pipeline(&host.device, format, SOURCE)?;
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
    cpu: u64,
    gpu: [u64; 2],
    gpu_pct: Option<f64>,
    rows: Option<[String; ROWS]>,
    changed: bool,
    bitmap: Option<Bitmap>,
}

impl Panel {
    pub(super) fn new() -> Self {
        Self {
            since: None,
            last: Instant::now(),
            frame_ms: Vec::new(),
            cpu: 0,
            gpu: [0; 2],
            gpu_pct: None,
            rows: None,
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
            self.rows = None;
            return;
        }
        let now = Instant::now();
        let gpu = || {
            super::CARD_BUSY_US
                .each_ref()
                .map(|n| n.load(Ordering::Relaxed))
        };
        let Some(since) = self.since else {
            self.since = Some(now);
            self.last = now;
            self.cpu = cpu_time();
            self.gpu = gpu();
            self.gpu_pct = None;
            return;
        };
        self.frame_ms.push((now - self.last).as_secs_f64() * 1000.0);
        self.last = now;
        let elapsed = now - since;
        if elapsed < EVERY {
            return;
        }
        let ms = elapsed.as_secs_f64() * 1000.0 / self.frame_ms.len() as f64;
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
        let (profile, output, internal, upscaler) = klbf_bench::panel_output();
        static BUILD: OnceLock<String> = OnceLock::new();
        let build = BUILD.get_or_init(|| {
            // (30 Nov, user) The build's name, never a path: KLBF_PANEL_BUILD (play.ps1), else the runner's
            // folder (e.g. vivid-main-1130b), else "VIvid".
            std::env::var("KLBF_PANEL_BUILD")
                .ok()
                .filter(|b| !b.trim().is_empty() && !b.contains(['/', '\\']))
                .or_else(|| {
                    let exe = std::env::current_exe().ok()?;
                    let dir = exe.parent()?.file_name()?.to_string_lossy().into_owned();
                    // target\release and target\diag say nothing: the folder above them names the build.
                    if matches!(dir.as_str(), "release" | "diag" | "debug") {
                        Some(exe.parent()?.parent()?.parent()?.file_name()?.to_string_lossy().into_owned())
                    } else {
                        Some(dir)
                    }
                })
                .unwrap_or_else(|| "VIvid".into())
        });
        self.rows = Some(rows(
            &Stats {
                ms,
                low,
                shown_fps: crate::framegen::shown_fps(),
                cpu: cpu_pct,
                gpu: self.gpu_pct,
                vram,
                total: klbf_bench::vram_installed(),
                ram: klbf_bench::ram_bytes(),
                pool: crate::pool::texture_pool_bytes(),
                budget,
                profile,
                output,
                internal,
                upscaler,
                rt: crate::switch::on("VICTORY_BVH_BUILDER"),
                fg: framegen && !crate::framegen::paused(),
            },
            build,
            env!("KLBF_SHA"),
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
        let Some(rows) = &self.rows else { return };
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
            let pixels = gdi(rows, scale).unwrap_or_else(|| dots(rows, scale));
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
        let (w_clip, h_clip) = (w.min(width), h.min(height));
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
    fn overlay_rows_and_layout() {
        let gib = 1 << 30;
        let mut stats = Stats {
            ms: 20.0,
            low: 35.0,
            cpu: Some(25.0),
            vram: 8 * gib,
            total: 16 * gib,
            ram: 12 * gib,
            pool: 4 * gib,
            budget: 14 * gib,
            profile: "Profile S",
            output: [3840, 2160],
            internal: [2560, 1440],
            upscaler: "FSR",
            rt: true,
            fg: false,
            ..Stats::default()
        };
        let expected = [
            "50.0 FPS  |  1% 35.0  |  20.0 ms",
            "CPU 25%",
            "VRAM 8.0/16.0 GiB  |  RAM 12.0 GiB",
            "Texture pool 4.0/14.0 GiB",
            "Profile S  |  RT On  |  FG Off",
            "2560x1440 -> 3840x2160  (FSR)",
            "nightly  |  abc1234",
        ];
        assert_eq!(
            rows(&stats, "nightly", "abc1234"),
            expected.map(str::to_owned)
        );
        stats.gpu = Some(80.0);
        assert_eq!(rows(&stats, "nightly", "abc1234")[1], "CPU 25%  |  GPU 80%");
        stats.upscaler = "Title upscaler";
        assert_eq!(rows(&stats, "nightly", "abc1234")[5], "2560x1440 -> 3840x2160");
        stats.internal = stats.output;
        assert_eq!(rows(&stats, "nightly", "abc1234")[5], "3840x2160");
        let (w, h) = size(scale(1080));
        assert_eq!(size(scale(2160)), (2 * w, 2 * h));
        assert!(
            expected
                .iter()
                .all(|line| line.len() as u32 * CELL.0 <= w - 2 * PAD)
        );
    }
}
