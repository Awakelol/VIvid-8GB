//! The stats panel (Compact, Standard, Detailed) and the settings menu, drawn from the design in
//! `spec.rs`: each surface starts as the design's element list and only the live parts (values,
//! colours, bar widths, graph points, focus) are filled in here. `paint.rs` draws the result.

use super::paint::{self, Font, Item, Kind, Picture};
use super::spec::{self, *};
use super::*;
use crate::settings_menu::{Menu, Row};

const WINDOW: Duration = Duration::from_secs(5);
const SPIKE: f64 = 80.0;
const MISSING: &str = "—";
/// Rows of the settings menu: first row, row pitch, rows shown at once.
const ROW_TOP: f32 = 226.0;
const ROW_STEP: f32 = 26.0;
const ROWS_SHOWN: usize = 12;

pub(super) use settings_menu::panel_r3_enabled as enabled;

#[derive(Default)]
pub(super) struct Frames {
    last: Option<Instant>,
    samples: VecDeque<(Instant, f64)>,
    stutters: u64,
}

impl Frames {
    pub fn frame(&mut self, now: Instant) {
        if let Some(last) = self.last.replace(now) {
            let ms = (now - last).as_secs_f64() * 1000.0;
            self.samples.push_back((now, ms));
            self.stutters += u64::from(ms > SPIKE);
        }
        while self
            .samples
            .front()
            .is_some_and(|(at, _)| now - *at >= WINDOW)
        {
            self.samples.pop_front();
        }
    }

    fn worst(&self) -> Option<f64> {
        self.samples.iter().map(|&(_, ms)| ms).reduce(f64::max)
    }

    fn recent_stutters(&self) -> usize {
        self.samples.iter().filter(|(_, ms)| *ms > SPIKE).count()
    }

    fn median(&self) -> Option<f64> {
        let mut all: Vec<f64> = self.samples.iter().map(|&(_, ms)| ms).collect();
        all.sort_unstable_by(f64::total_cmp);
        all.get(all.len() / 2).copied()
    }

    /// Frame times of the last 5 s: values, places across the graph (by time), stutter indices.
    fn graph(&self, now: Instant) -> (Vec<f32>, Vec<f32>, Vec<usize>) {
        let mut values = Vec::new();
        let mut places = Vec::new();
        let mut marks = Vec::new();
        for &(at, ms) in &self.samples {
            let age = now.saturating_duration_since(at).as_secs_f64() / WINDOW.as_secs_f64();
            if ms > SPIKE {
                marks.push(values.len());
            }
            values.push(ms as f32);
            places.push((1.0 - age).clamp(0.0, 1.0) as f32);
        }
        (values, places, marks)
    }
}

#[derive(Clone, Copy)]
pub(super) struct GpuTiming {
    pub busy: f64,
    pub waiting: f64,
    pub total: f64,
}

// ---------- number and colour rules ----------

fn gib(n: u64) -> f64 {
    n as f64 / GIB as f64
}

fn fps(s: &Stats) -> f64 {
    let base = 1000.0 / s.ms;
    if s.fg { s.shown_fps.max(base) } else { base }
}

/// At most 4 characters: "16.3", "144", "999".
fn fps_text(fps: f64) -> String {
    if !fps.is_finite() || fps < 0.0 {
        MISSING.into()
    } else if fps < 99.95 {
        format!("{fps:.1}")
    } else {
        format!("{:.0}", fps.min(999.0))
    }
}

fn ms_text(ms: f64) -> String {
    if !ms.is_finite() {
        MISSING.into()
    } else if ms < 999.95 {
        format!("{ms:.1}")
    } else {
        "999+".into()
    }
}

fn fps_colour(fps: f64) -> u32 {
    if fps >= 55.0 {
        CYAN
    } else if fps >= 28.0 {
        TEXT
    } else {
        ORANGE
    }
}

fn low_colour(fps: f64) -> u32 {
    if fps >= 45.0 {
        CYAN
    } else if fps >= 24.0 {
        TEXT
    } else {
        PINK
    }
}

/// Limiter box and dot: pink below 28 fps, orange below 55, cyan above.
fn severity(fps: f64) -> u32 {
    if fps < 28.0 {
        PINK
    } else if fps < 55.0 {
        ORANGE
    } else {
        CYAN
    }
}

fn load_colour(percent: f64, below: u32) -> u32 {
    if percent >= 97.0 {
        PINK
    } else if percent >= 85.0 {
        ORANGE
    } else {
        below
    }
}

fn status(on: bool) -> (&'static str, u32) {
    if on { ("On", CYAN) } else { ("Off", OFF) }
}

/// `colour` at `amount` over the panel colour.
fn mix(colour: u32, amount: f32) -> u32 {
    let channel = |shift: u32| {
        let fg = ((colour >> shift) & 255) as f32;
        let bg = ((spec::STANDARD.background >> shift) & 255) as f32;
        ((fg * amount + bg * (1.0 - amount)).round() as u32) << shift
    };
    channel(16) | channel(8) | channel(0)
}

fn bound(timing: GpuTiming) -> bool {
    timing.busy >= timing.total * 0.85
}

fn resolution(dims: [u32; 2]) -> String {
    match dims {
        [0, _] | [_, 0] => MISSING.into(),
        [w, h] if w * 9 == h * 16 => format!("{h}p"),
        [w, h] => format!("{w}×{h}"),
    }
}

fn dimensions(dims: [u32; 2]) -> String {
    if dims.contains(&0) {
        MISSING.into()
    } else {
        format!("{}×{}", dims[0], dims[1])
    }
}

fn profile_name(profile: &str) -> &'static str {
    let name = profile.strip_prefix("Profile ").unwrap_or(profile);
    if name.contains('X') {
        "Series X"
    } else if name.contains('S') {
        "Series S"
    } else {
        MISSING
    }
}

fn clean_name(name: &str) -> String {
    let mut name = name.to_owned();
    for drop in [
        "AMD ",
        "Intel(R) ",
        "NVIDIA ",
        "Core(TM) ",
        "(R)",
        "(TM)",
        " Processor",
    ] {
        name = name.replace(drop, "");
    }
    name.split_whitespace()
        .filter(|w| !w.ends_with("-Core"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Fit `candidates` (the overflow steps, longest first, then "...") into a text item's box.
fn fit_item(item: &mut Item, candidates: &[&str]) {
    let room = item.w;
    if let Kind::Text {
        text,
        font,
        size,
        spacing,
        ..
    } = &mut item.kind
    {
        *text = paint::fit(candidates, room, *font, *size, *spacing);
    }
}

fn fitted(p: &mut Picture, id: &str, candidates: &[&str], colour: u32) {
    let item = p.item(id);
    item.colour = colour;
    fit_item(item, candidates);
}

fn bar(p: &mut Picture, id: &str, full: f32, fraction: Option<f64>, colour: u32) {
    match fraction {
        Some(f) if f > 0.0 => {
            let item = p.item(id);
            item.w = (full * f.clamp(0.0, 1.0) as f32).round().max(6.0);
            item.colour = colour;
        }
        _ => p.hide(id),
    }
}

/// The FPS unit follows the number: x = left + characters * advance + gap.
fn fps_unit(p: &mut Picture, value: &str, left: f32, advance: f32, gap: f32) {
    p.item("fps_unit").x = left + value.chars().count() as f32 * advance + gap;
}

fn frame_graph(p: &mut Picture, id: &str, data: &Frames, now: Instant, dots: bool) {
    let (values, places, marks) = data.graph(now);
    let colour = if data.median().is_some_and(|ms| ms > 33.3) {
        ORANGE
    } else {
        CYAN
    };
    let marks = if dots { marks } else { Vec::new() };
    p.graph(id, values, places, marks, colour);
}

fn finish(picture: Picture) -> Layout {
    let (width, height) = (picture.width.ceil() as u32, picture.height.ceil() as u32);
    Layout {
        r3: Some(picture),
        text: Vec::new(),
        width,
        stride: width,
        height,
        bar_left: 0,
        bar_width: 0,
        vram: None,
        spark_top: None,
        bar_top: 0,
        spark: [None; SPARK_SAMPLES],
        menu_rows: Vec::new(),
        rules: Vec::new(),
        charts: Vec::new(),
        compact: false,
        pixel_sharp: false,
    }
}

// ---------- the three panel modes ----------

pub(super) fn mini(s: &Stats, data: &Frames, now: Instant, timing: Option<GpuTiming>) -> Layout {
    let mut p = Picture::new(&spec::MINI);
    let fps = fps(s);
    let value = fps_text(fps);
    fps_unit(&mut p, &value, 12.0, 13.2, 4.0);
    p.text("fps_value", value, fps_colour(fps));
    p.text("low_value", fps_text(s.low), low_colour(s.low));
    p.text("frame_value", format!("{} ms", ms_text(s.ms)), TEXT);
    frame_graph(&mut p, "sparkline", data, now, false);
    match timing {
        Some(t) => {
            let colour = severity(fps);
            p.colour("limit_dot", colour);
            p.text("limit_text", if bound(t) { "GPU" } else { "CPU" }, colour);
        }
        None => {
            p.hide("limit_dot");
            p.hide("limit_text");
        }
    }
    finish(p)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn full(
    s: &Stats,
    d: &modes::Details,
    specs: Option<&modes::Specs>,
    trends: &modes::Trends,
    data: &Frames,
    now: Instant,
    commit: &str,
    timing: Option<GpuTiming>,
    expanded: bool,
) -> Layout {
    let mut p = Picture::new(if expanded {
        &spec::EXPANDED
    } else {
        &spec::STANDARD
    });
    // The mode name is not shown: the user asked for no "STANDARD" / "EXPANDED" label.
    p.hide("mode");
    p.text(
        "commit",
        commit.chars().take(7).collect::<String>(),
        TEXT_SECONDARY,
    );
    let fps = fps(s);
    let value = fps_text(fps);
    fps_unit(
        &mut p,
        &value,
        if expanded { 16.0 } else { 14.0 },
        24.0,
        6.0,
    );
    p.text("fps_value", value, fps_colour(fps));
    p.text("low_value", fps_text(s.low), low_colour(s.low));
    p.text("frame_value", ms_text(s.ms), TEXT);
    frame_graph(&mut p, "frametime", data, now, true);

    let upscaler = if d.upscaler.is_empty() {
        "Off".to_owned()
    } else {
        d.upscaler.clone()
    };
    let profile = profile_name(s.profile);
    let installed = specs.map(|s| s.ram).filter(|&r| r > 0.0);
    let used_ram = (s.ram > 0).then(|| gib(s.ram));
    let vram_fraction = (s.budget != 0).then(|| s.vram as f64 / s.budget as f64);
    let (rt, rt_colour) = status(s.rt);
    let (fg, fg_colour) = status(s.fg);
    let (thin, thin_colour) = status(d.thin);
    let pct = |n: Option<f64>| n.map_or_else(|| MISSING.into(), |n| format!("{n:.0}%"));

    if !expanded {
        let recent = data.recent_stutters();
        let noun = if recent == 1 { "stutter" } else { "stutters" };
        fitted(
            &mut p,
            "stutter_text",
            &[
                &format!("{recent} {noun} > 80 ms"),
                &format!("{recent} {noun}"),
            ],
            TEXT_SECONDARY,
        );
        if recent == 0 {
            p.colour("stutter_square", OFF);
        }
        let pair = |used: Option<f64>, total: Option<f64>, whole: bool| match (used, total) {
            (Some(u), Some(t)) if whole => format!("{u:.1} / {t:.0} G"),
            (Some(u), Some(t)) => format!("{u:.1} / {t:.1} G"),
            _ => MISSING.into(),
        };
        let vram = pair(
            (s.budget != 0).then(|| gib(s.vram)),
            (s.budget != 0).then(|| gib(s.budget)),
            false,
        );
        let ram = pair(used_ram, installed, true);
        for (id, value) in [
            ("gpu_value", pct(s.gpu)),
            ("cpu_value", pct(s.cpu)),
            ("vram_value", vram),
            ("ram_value", ram),
        ] {
            let compact = value.replace(" / ", "/");
            fitted(&mut p, id, &[&value, &compact], TEXT);
        }
        let ram_fraction = used_ram.zip(installed).map(|(u, t)| u / t);
        for (id, fraction) in [
            ("gpu_fill", s.gpu.map(|n| n / 100.0)),
            ("cpu_fill", s.cpu.map(|n| n / 100.0)),
            ("vram_fill", vram_fraction),
            ("ram_fill", ram_fraction),
        ] {
            let colour = load_colour(fraction.unwrap_or(0.0) * 100.0, CYAN);
            bar(&mut p, id, 150.0, fraction, colour);
        }
        match timing {
            Some(t) => {
                let tint = severity(fps);
                let item = p.item("limit_box");
                item.colour = mix(tint, 0.12);
                if let Kind::Box { border, .. } = &mut item.kind {
                    *border = Some(mix(tint, 0.35));
                }
                if fps >= 55.0 {
                    p.hide("limit_icon");
                } else {
                    p.colour("limit_icon", tint);
                }
                let gpu = bound(t);
                p.text(
                    "limit_title",
                    if gpu { "GPU-bound" } else { "CPU-bound" },
                    tint,
                );
                let part = if gpu { t.busy } else { t.waiting };
                let long = if gpu {
                    format!("GPU busy {part:.1} of {:.1} ms", t.total)
                } else {
                    format!("GPU waits {part:.1} of {:.1} ms", t.total)
                };
                let short = format!("{part:.1} / {:.1} ms", t.total);
                fitted(&mut p, "limit_detail", &[&long, &short], TEXT);
            }
            None => {
                for id in ["limit_box", "limit_icon", "limit_title", "limit_detail"] {
                    p.hide(id);
                }
            }
        }
        let res = format!("{} → {}", resolution(s.internal), resolution(s.output));
        fitted(&mut p, "res_value", &[&res], TEXT);
        fitted(&mut p, "upscaler_value", &[&upscaler], TEXT);
        p.text("rt_value", rt, rt_colour);
        p.text("fg_value", fg, fg_colour);
        p.text("profile_value", profile, TEXT);
        p.text("thin_value", thin, thin_colour);
        return finish(p);
    }

    // Detailed.
    if let Some((low, over100)) = d.frame_quality {
        fitted(
            &mut p,
            "frame_quality",
            &[&format!(
                "1 MIN   0.1% LOW {} FPS   >100 MS: {over100}",
                fps_text(low)
            )],
            TEXT_SECONDARY,
        );
    } else {
        p.hide("frame_quality");
    }
    let worst = data.worst();
    p.text(
        "worst_value",
        worst.map_or_else(|| MISSING.into(), ms_text),
        if worst.is_some_and(|w| w > SPIKE) {
            PINK
        } else {
            TEXT
        },
    );
    match timing {
        Some(t) => {
            let gpu = bound(t);
            p.text(
                "budget_title",
                if gpu { "GPU-bound" } else { "CPU-bound" },
                severity(fps),
            );
            fitted(
                &mut p,
                "budget_caption",
                &[&format!("where the {} ms goes", ms_text(t.total))],
                TEXT_TERTIARY,
            );
            let full = 348.0;
            let share = (t.busy / (t.busy + t.waiting).max(1e-6)) as f32;
            let busy_width = ((full - 2.0) * share).round();
            let wait_width = full - busy_width - 2.0;
            let x = p.item("budget_busy").x;
            if wait_width < 1.0 || t.waiting <= 0.0 {
                p.item("budget_busy").w = full;
                p.hide("budget_wait");
            } else {
                p.item("budget_busy").w = busy_width;
                let wait = p.item("budget_wait");
                wait.x = x + busy_width + 2.0;
                wait.w = wait_width;
            }
            fitted(
                &mut p,
                "busy_text",
                &[&format!("GPU busy {} ms", ms_text(t.busy))],
                TEXT_SECONDARY,
            );
            fitted(
                &mut p,
                "wait_text",
                &[&format!("GPU waiting on CPU {} ms", ms_text(t.waiting))],
                TEXT_SECONDARY,
            );
        }
        None => {
            for id in [
                "budget_title",
                "budget_caption",
                "budget_busy",
                "budget_wait",
                "busy_square",
                "busy_text",
                "wait_square",
                "wait_text",
            ] {
                p.hide(id);
            }
        }
    }
    for (id, value) in [
        ("gpu_value", s.gpu),
        ("cpu_game_value", s.cpu),
        ("cpu_pc_value", d.pc_cpu),
    ] {
        p.text(id, pct(value), load_colour(value.unwrap_or(0.0), TEXT));
    }
    p.text("draws_value", thousands(d.draws.round() as u64), TEXT);
    p.text(
        "shaders_value",
        d.shaders.to_string(),
        if d.shaders == 0 { CYAN } else { ORANGE },
    );
    let recent = data.recent_stutters();
    fitted(
        &mut p,
        "stutters_value",
        &[&format!("{recent} / {}", data.stutters)],
        if recent > 0 { PINK } else { TEXT },
    );
    p.text("internal_value", dimensions(s.internal), TEXT);
    p.text("output_value", dimensions(s.output), TEXT);
    fitted(&mut p, "upscaler_value", &[&upscaler], TEXT);
    p.text("profile_value", profile, TEXT);
    p.text("thin_value", thin, thin_colour);
    p.text("rt_value", rt, rt_colour);
    p.text("fg_value", fg, fg_colour);

    let gib_text = |n: Option<f64>| n.map_or_else(|| MISSING.into(), |n| format!("{n:.1} GiB"));
    match vram_fraction {
        Some(f) => {
            let colour = load_colour(f * 100.0, TEXT);
            let value = format!(
                "{:.1} / {:.1} GiB · {:.0}%",
                gib(s.vram),
                gib(s.budget),
                f * 100.0
            );
            fitted(&mut p, "vram_value", &[&value], colour);
            let fill = load_colour(f * 100.0, CYAN);
            bar(&mut p, "vram_fill", 348.0, Some(f), fill);
        }
        None => {
            p.text("vram_value", MISSING, TEXT);
            p.hide("vram_fill");
        }
    }
    p.text("game_ram_value", gib_text(used_ram), TEXT);
    p.text("shared_value", gib_text(d.shared.map(gib)), TEXT);
    p.text("free_value", gib_text(s.ram_free.map(gib)), TEXT);
    p.text("commit_value", gib_text(d.commit.map(gib)), TEXT);
    let (cpu, gpu, ram) = specs.map_or_else(
        || (MISSING.to_owned(), MISSING.to_owned(), MISSING.to_owned()),
        |sp| {
            let cpu = if sp.cpu.is_empty() {
                MISSING.into()
            } else {
                format!("{} · {} threads", clean_name(&sp.cpu), sp.threads)
            };
            let gpu = if sp.gpu.is_empty() {
                MISSING.into()
            } else if sp.vram > 0.0 {
                format!("{} · {:.0} GiB", clean_name(&sp.gpu), sp.vram.round())
            } else {
                clean_name(&sp.gpu)
            };
            let ram = if sp.ram > 0.0 {
                format!("{:.0} GiB", sp.ram.round())
            } else {
                MISSING.into()
            };
            (cpu, gpu, ram)
        },
    );
    fitted(&mut p, "sys_cpu_value", &[&cpu], TEXT);
    fitted(&mut p, "sys_gpu_value", &[&gpu], TEXT);
    p.text("sys_ram_value", ram, TEXT);

    // History: one point per 1x pixel column over the last two minutes.
    let columns = p.item("h_fps_graph").w.round().max(2.0) as usize;
    let peak = |values: &[f32]| {
        values
            .iter()
            .copied()
            .filter(|v| v.is_finite())
            .fold(0.0f32, f32::max)
    };
    let series: Vec<Vec<f32>> = (0..4).map(|i| trends.buckets(now, i, columns)).collect();
    let highs = [
        60.0f32.max((peak(&series[0]) / 30.0).ceil() * 30.0),
        100.0,
        (peak(&series[2]) * 1.1).max(0.1),
        if s.budget != 0 {
            gib(s.budget) as f32
        } else {
            peak(&series[3]).max(0.1)
        },
    ];
    for ((id, values), high) in [
        "h_fps_graph",
        "h_cpu_game_graph",
        "h_game_ram_graph",
        "h_vram_graph",
    ]
    .into_iter()
    .zip(series)
    .zip(highs)
    {
        let colour = p.item(id).colour;
        p.graph(id, values, Vec::new(), Vec::new(), colour);
        if let Kind::Graph { low, high: top, .. } = &mut p.item(id).kind {
            *low = 0.0;
            *top = high;
        }
    }
    p.text("h_fps_value", fps_text(fps), TEXT);
    p.text("h_cpu_game_value", pct(s.cpu), TEXT);
    p.text(
        "h_game_ram_value",
        used_ram.map_or_else(|| MISSING.into(), |n| format!("{n:.1} G")),
        TEXT,
    );
    p.text(
        "h_vram_value",
        if s.budget != 0 {
            format!("{:.1} G", gib(s.vram))
        } else {
            MISSING.into()
        },
        TEXT,
    );
    finish(p)
}

// ---------- settings menu ----------

const ACRONYMS: &[&str] = &[
    "FPS", "GPU", "CPU", "RAM", "VRAM", "DLSS", "RTX", "NIS", "LOD", "HDR", "KB", "MB", "GB",
    "GIB", "MIB", "F1", "F2", "F3", "FSR", "RT", "AMD", "UI", "HUD", "XESS", "TAA", "AA", "VSYNC",
];

/// Sentence case for the menu's capitalised labels and values, keeping acronyms in capitals.
pub(super) fn sentence(text: &str) -> String {
    if text.chars().any(char::is_lowercase) {
        return text.into();
    }
    let mut out = String::new();
    let mut first = true;
    for (i, word) in text.split(' ').enumerate() {
        if i > 0 {
            out.push(' ');
        }
        let core: String = word.chars().filter(|c| c.is_alphanumeric()).collect();
        let keep = ACRONYMS.contains(&core.as_str())
            || (i > 0 && core.len() == 1 && core.chars().all(char::is_alphabetic))
            || core.chars().any(|c| c.is_ascii_digit()) && core.len() > 1;
        if keep {
            out.push_str(word);
        } else {
            let lower = word.to_lowercase();
            if first {
                let mut chars = lower.chars();
                if let Some(c) = chars.next() {
                    out.extend(c.to_uppercase());
                    out.push_str(chars.as_str());
                }
            } else {
                out.push_str(&lower);
            }
        }
        if word.chars().any(char::is_alphanumeric) {
            first = false;
        }
    }
    out
}

fn is_button(row: Row) -> bool {
    matches!(
        row,
        Row::Close | Row::Save | Row::SaveAndRestart | Row::SaveAndClose
    )
}

fn value_off(value: &str) -> bool {
    matches!(
        value.to_ascii_uppercase().as_str(),
        "OFF" | "NOT SET" | "HIDDEN" | "INACTIVE" | "UNAVAILABLE"
    )
}

fn value_on(value: &str) -> bool {
    matches!(
        value.to_ascii_uppercase().as_str(),
        "ON" | "SHOWN" | "RUNNING"
    )
}

/// Action rows: warn (orange) for those that clear or reset, safe (cyan) for those that open
/// or export, plain otherwise.
fn action_colour(row: Row) -> u32 {
    match row {
        Row::Reset | Row::ClearShaders => MENU_ACTION_WARN,
        Row::SettingsLocation | Row::ControlMap => MENU_ACTION_SAFE,
        _ => TEXT,
    }
}

/// Word-wrap `text` into lines of at most `room` 1x pixels.
fn wrap(text: &str, room: f32, font: Font, size: f32) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let candidate = if line.is_empty() {
            word.to_owned()
        } else {
            format!("{line} {word}")
        };
        if line.is_empty() || paint::measure(&candidate, font, size, 0.0) <= room {
            line = candidate;
        } else {
            lines.push(std::mem::replace(&mut line, word.to_owned()));
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// A copy of a design row element, moved from row `k` of the design to the row at `y`.
fn row_item(element: &'static paint::Element, k: usize, y: f32) -> Item {
    let mut item = Item::from(element);
    item.shift(y - (ROW_TOP + k as f32 * ROW_STEP));
    item
}

/// The settings menu for the current page, and its clickable areas (row index and
/// `[left, top, right, bottom]` in 1x pixels).
pub(super) fn menu(m: &mut Menu) -> (Layout, Vec<(usize, [f32; 4], isize)>) {
    let base = &spec::SETTINGS_STATS_PANEL_PAGE;
    let mut p = Picture::new(base);
    let rows = m.rows();
    let cursor = m.cursor().min(rows.len().saturating_sub(1));
    let focused = rows.get(cursor).copied();
    let mut areas = Vec::new();

    // The design's sample rows are templates: row 2 for settings (with its LIVE badge), row 3 of
    // the tools page for actions.
    let setting_label = base.element("row2_label");
    let live_box = base.element("row2_live");
    let live_text = base.element("row2_live_text");
    let setting_value = base.element("row2_value");
    let action_label = spec::SETTINGS_TOOLS_PAGE.element("row3_label");
    p.items.retain(|i| !i.id.starts_with("row"));

    // Preset card.
    let preset_focus = focused == Some(Row::Preset);
    if preset_focus {
        let card = p.item("preset_card");
        card.colour = MENU_SELECTED_ROW;
        if let Kind::Box { border, .. } = &mut card.kind {
            *border = Some(MENU_FOCUS_BORDER);
        }
    } else {
        p.hide("preset_hint");
    }
    let preset = sentence(m.value(Row::Preset));
    fitted(&mut p, "preset_value", &[&preset], CYAN);
    if let Some(i) = rows.iter().position(|&r| r == Row::Preset) {
        arrows(&mut areas, i, base, "preset_arrow");
        areas.push((i, [20.0, 96.0, 500.0, 144.0], 1));
    }

    // Page block.
    let page = m.page_index();
    let count = Menu::page_count();
    if focused != Some(Row::Page) {
        p.hide("page_focus");
    }
    p.text(
        "page_label",
        format!("PAGE {} OF {count}", page + 1),
        TEXT_SECONDARY,
    );
    let name = sentence(m.value(Row::Page));
    fitted(&mut p, "page_name", &[&name], TEXT);
    for i in 0..9 {
        let id = format!("page_seg{i}");
        if i < count {
            p.colour(&id, if i == page { PINK } else { MENU_PAGE_SEGMENT });
        } else {
            p.hide(&id);
        }
    }
    if let Some(i) = rows.iter().position(|&r| r == Row::Page) {
        arrows(&mut areas, i, base, "page_arrow");
        areas.push((i, [12.0, 152.0, 508.0, 212.0], 1));
    }

    // Rows, scrolled to keep the focused one in view.
    let list: Vec<(usize, Row)> = rows
        .iter()
        .copied()
        .enumerate()
        .filter(|&(_, r)| !matches!(r, Row::Preset | Row::Page) && !is_button(r))
        .collect();
    let max_scroll = list.len().saturating_sub(ROWS_SHOWN);
    let mut scroll = m.scroll.min(max_scroll);
    if let Some(f) = list.iter().position(|&(i, _)| i == cursor) {
        if f < scroll {
            scroll = f;
        } else if f >= scroll + ROWS_SHOWN {
            scroll = f + 1 - ROWS_SHOWN;
        }
    }
    m.scroll = scroll;
    let mut extra = Vec::new();
    for (slot, &(index, row)) in list.iter().skip(scroll).take(ROWS_SHOWN).enumerate() {
        let mut value_arrows = None;
        let y = ROW_TOP + slot as f32 * ROW_STEP;
        let on_row = Some(row) == focused;
        if on_row {
            let mut back = Item::from(base.element("preset_card"));
            back.id = "row_focus";
            (back.x, back.y, back.w, back.h) = (20.0, y, 480.0, ROW_STEP);
            back.colour = MENU_SELECTED_ROW;
            back.kind = Kind::Box {
                radius: 6.0,
                border: None,
            };
            extra.push(back.clone());
            back.id = "row_focus_bar";
            back.w = 3.0;
            back.colour = MENU_FOCUS_BORDER;
            back.kind = Kind::Box {
                radius: 1.5,
                border: None,
            };
            extra.push(back);
        }
        if row.action() {
            let mut label = row_item(action_label, 3, y);
            label.colour = if m.disabled(row) {
                OFF
            } else {
                action_colour(row)
            };
            if on_row {
                let mut enter = row_item(setting_value, 2, y);
                enter.colour = TEXT_SECONDARY;
                fit_item(&mut enter, &["Enter ›"]);
                extra.push(enter);
            }
            label.w = if on_row { 380.0 } else { 460.0 };
            fit_item(&mut label, &[&sentence(row.label())]);
            extra.push(label);
        } else {
            let value = match m.value(row) {
                "" => "Default".to_owned(),
                value => value.to_owned(),
            };
            let shown = sentence(&value);
            let off = value_off(&value) || m.disabled(row);
            let mut label = row_item(setting_label, 2, y);
            label.colour = if off { TEXT_TERTIARY } else { TEXT };
            let live = row.timing() == "LIVE";
            if !live {
                label.w = 260.0;
            }
            fit_item(&mut label, &[&sentence(row.label())]);
            extra.push(label);
            if live {
                extra.push(row_item(live_box, 2, y));
                extra.push(row_item(live_text, 2, y));
            }
            let mut item = row_item(setting_value, 2, y);
            item.colour = if off {
                MENU_VALUE_OFF
            } else if value_on(&value) {
                MENU_VALUE_ON
            } else {
                MENU_VALUE_SET
            };
            let full = format!("‹ {shown} ›");
            let short = match shown.find(" (") {
                Some(cut) => format!("‹ {} ›", &shown[..cut]),
                None => full.clone(),
            };
            fit_item(&mut item, &[&full, &short]);
            if let Kind::Text {
                text,
                font,
                size,
                spacing,
                ..
            } = &item.kind
            {
                // "‹" and "›" step back and forward; the rest of the row steps forward.
                let right = item.x + item.w;
                let left = right - paint::measure(text, *font, *size, *spacing);
                value_arrows = Some([
                    [left - 6.0, y, left + 14.0, y + ROW_STEP],
                    [right - 14.0, y, right + 6.0, y + ROW_STEP],
                ]);
            }
            extra.push(item);
        }
        areas.extend(
            value_arrows
                .take()
                .map(|[back, next]| [(index, back, -1), (index, next, 1)])
                .into_iter()
                .flatten(),
        );
        areas.push((index, [20.0, y, 500.0, y + ROW_STEP], 1));
    }
    let above = scroll;
    let below = list.len().saturating_sub(scroll + ROWS_SHOWN);
    let hint = match (above, below) {
        (0, 0) => String::new(),
        (0, b) => format!("▼ {b} more"),
        (a, 0) => format!("▲ {a} more"),
        (a, b) => format!("▲ {a} more   ▼ {b} more"),
    };
    p.text("more_hint", hint, TEXT_SECONDARY);
    // Rows draw after the dividers and before the buttons.
    let at = p
        .items
        .iter()
        .position(|i| i.id == "more_hint")
        .unwrap_or(p.items.len());
    p.items.splice(at..at, extra);

    // Buttons: Close, Save for next start, Save and restart now, Save and close game.
    for (id, text, row) in [
        ("btn0", "btn0_text", Row::Close),
        ("btn1", "btn1_text", Row::Save),
        ("btn2", "btn2_text", Row::SaveAndRestart),
        ("btn3", "btn3_text", Row::SaveAndClose),
    ] {
        let index = rows.iter().position(|&r| r == row);
        let item = p.item(id);
        let rect = [item.x, item.y, item.x + item.w, item.y + item.h];
        match index {
            Some(i) => {
                if Some(row) == focused {
                    item.colour = MENU_SELECTED_ROW;
                    if let Kind::Box { border, .. } = &mut item.kind {
                        *border = Some(MENU_FOCUS_BORDER);
                    }
                }
                areas.push((i, rect, 1));
            }
            // Not possible here (a restart while it cannot restart): dimmed.
            None => p.colour(text, OFF),
        }
    }

    // Help for the focused item: 3 lines of 480 px, the last cut with "..." if needed.
    let help = focused.map_or("", |row| row.help(m));
    let lines = wrap(help, 480.0, Font::Regular, 11.0);
    for (i, id) in ["help0", "help1", "help2"].into_iter().enumerate() {
        let line = if i == 2 && lines.len() > 3 {
            lines[2..].join(" ")
        } else {
            lines.get(i).cloned().unwrap_or_default()
        };
        fitted(&mut p, id, &[&line], TEXT_TERTIARY);
    }
    let status = m.status.clone();
    fitted(&mut p, "status", &[&status], ORANGE);
    (finish(p), areas)
}

/// Click areas of a design's two arrow buttons (`<prefix>0` steps back, `<prefix>1` forward).
fn arrows(
    areas: &mut Vec<(usize, [f32; 4], isize)>,
    index: usize,
    surface: &'static paint::Surface,
    prefix: &str,
) {
    for (n, step) in [(0, -1), (1, 1)] {
        let e = surface.element(&format!("{prefix}{n}"));
        areas.push((
            index,
            [e.x - 2.0, e.y - 2.0, e.x + e.w + 2.0, e.y + e.h + 2.0],
            step,
        ));
    }
}

// ---------- GPU timing from the host ----------

static GPU_CLOCK_STARTED: AtomicBool = AtomicBool::new(false);

pub(in crate::host) fn note_gpu_clock_started() {
    GPU_CLOCK_STARTED.store(true, Ordering::Release);
}

static GPU_TIMING: std::sync::Mutex<Option<GpuTiming>> = std::sync::Mutex::new(None);

pub(in crate::host) fn note_gpu_timing(total: f64, idle: f64, behind: f64) {
    let timing = (GPU_CLOCK_STARTED.load(Ordering::Acquire)
        && total > 0.0
        && (0.0..=total).contains(&idle)
        && (0.0..=idle).contains(&behind))
    .then_some(GpuTiming {
        total,
        busy: total - idle,
        waiting: behind,
    });
    *GPU_TIMING.lock().unwrap_or_else(|e| e.into_inner()) = timing;
}

pub(super) fn gpu_timing() -> Option<GpuTiming> {
    *GPU_TIMING.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stutters_count_only_intervals_over_eighty_ms_and_expire_from_the_graph() {
        let mut data = Frames::default();
        let start = Instant::now();
        for ms in [0, 80, 161, 177, 5177] {
            data.frame(start + Duration::from_millis(ms));
        }
        assert_eq!(data.stutters, 2);
        assert_eq!(data.recent_stutters(), 1);
        assert_eq!(data.worst(), Some(5000.0));
        data.frame(start + Duration::from_millis(5178));
        assert_eq!(data.stutters, 2);
    }

    #[test]
    fn menu_arrows_step_back_and_forward() {
        let mut m = Menu::from_values(Default::default(), false);
        let (_, areas) = menu(&mut m);
        let rows = m.rows();
        for row in [Row::Preset, Row::Page] {
            let index = rows.iter().position(|&r| r == row).unwrap();
            let steps: Vec<isize> = areas.iter().filter(|a| a.0 == index).map(|a| a.2).collect();
            assert_eq!(steps, [-1, 1, 1], "{row:?}");
        }
        // Each setting row: back arrow, forward arrow, then the whole row.
        assert!(areas.iter().any(|a| a.2 == -1 && a.1[1] >= ROW_TOP));
    }

    #[test]
    fn numbers_and_labels_follow_the_design_rules() {
        assert_eq!(fps_text(16.34), "16.3");
        assert_eq!(fps_text(144.2), "144");
        assert_eq!(fps_text(2000.0), "999");
        assert_eq!(ms_text(1500.0), "999+");
        assert_eq!(resolution([1280, 720]), "720p");
        assert_eq!(resolution([1280, 800]), "1280×800");
        assert_eq!(profile_name("Profile Series S"), "Series S");
        assert_eq!(thousands(5961), "5,961");
        assert_eq!(sentence("SAVE FOR NEXT START"), "Save for next start");
        assert_eq!(sentence("SERIES S"), "Series S");
        assert_eq!(sentence("FPS LIMIT"), "FPS limit");
        assert_eq!(sentence("Ray tracing"), "Ray tracing");
        assert_eq!(
            clean_name("AMD Ryzen 7 5700X 8-Core Processor"),
            "Ryzen 7 5700X"
        );
    }

    #[test]
    fn all_modes_and_the_menu_paint() {
        let s = Stats {
            ms: 61.4,
            low: 11.1,
            cpu: Some(69.0),
            gpu: Some(89.0),
            vram: 6 * GIB,
            budget: 7 * GIB,
            ram: 18 * GIB,
            profile: "Series S",
            internal: [1280, 720],
            output: [1920, 1080],
            ..Stats::default()
        };
        let now = Instant::now();
        let mut data = Frames::default();
        data.frame(now - Duration::from_millis(90));
        data.frame(now);
        let timing = Some(GpuTiming {
            busy: 56.4,
            waiting: 4.8,
            total: 61.4,
        });
        let details = modes::Details {
            upscaler: "FSR Quality".into(),
            ..Default::default()
        };
        let trends = modes::Trends::default();
        let full = |expanded| {
            full(
                &s, &details, None, &trends, &data, now, "f2139d6", timing, expanded,
            )
        };
        let mut layouts = vec![mini(&s, &data, now, timing), full(false), full(true)];
        for page in 0..Menu::page_count() {
            let mut m = Menu::from_values(Default::default(), false);
            m.set_page(page);
            layouts.push(menu(&mut m).0);
        }
        for (n, layout) in layouts.into_iter().enumerate() {
            let picture = layout.r3.as_ref().unwrap();
            for scale in [1.0, 1.5, 2.0] {
                let pixels = picture.paint(scale);
                let (w, h) = picture.size(scale);
                assert_eq!(pixels.len(), (w * h) as usize);
                // VIVID_PANEL_DUMP=<folder> writes each picture as raw RGBA to compare by eye.
                if let Ok(dir) = std::env::var("VIVID_PANEL_DUMP") {
                    let bytes: Vec<u8> = pixels
                        .iter()
                        .flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, (p >> 24) as u8])
                        .collect();
                    std::fs::write(format!("{dir}/live{n}@{scale}x_{w}x{h}.rgba"), bytes).unwrap();
                }
                // Transparent outside the rounded corner, solid inside.
                assert_eq!(pixels[0] >> 24, 0);
                assert!(pixels.iter().any(|p| p >> 24 == 255));
            }
        }
    }
}
