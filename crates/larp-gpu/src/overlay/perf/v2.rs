//! The figures of the VIvid stats panel ([`super::super::vivid`]): what the
//! frames, the processor, the card and the memory did, kept while the
//! panel shows, and the panel's values made from them four times a second.
//!
//! The rules (number formats, severity colours, the strips and bars) are
//! the design's (`docs/panel-v2/SPEC.md`, section 5).

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use super::super::vivid::{self, Drawing, Size, Values, colour};

/// How far back the frames are kept: the second strip's 22 seconds.
const KEPT: Duration = Duration::from_secs(22);
/// The frame-time bars, the worst frame and the stutter count: the last
/// 5 seconds.
const WINDOW: Duration = Duration::from_secs(5);
/// A frame slower than this is a stutter.
const STUTTER_MS: f32 = 80.0;
/// The history: 120 seconds in 40 bars of 3 seconds.
const HISTORY: Duration = Duration::from_secs(120);
const HISTORY_BARS: usize = 40;
/// The limiter shows from this much data on.
const LIMIT_AFTER: Duration = Duration::from_millis(500);
/// The card is the limit when it is busy this share of the frame or more.
const GPU_BOUND: f32 = 0.85;

/// The panel's size now: the panel key steps through them ([`super::toggle`]).
pub(super) fn size() -> Size {
    match super::size_step() {
        0 => Size::Mini,
        2 => Size::Expanded,
        _ => Size::Standard,
    }
}

/// The size the panel starts at, from `LARP_PANEL_SIZE` (mini, standard,
/// expanded); Standard unless set.
pub(super) fn size_from_env() -> Size {
    match std::env::var("LARP_PANEL_SIZE")
        .ok()
        .as_deref()
        .map(str::trim)
    {
        Some(s) if s.eq_ignore_ascii_case("mini") => Size::Mini,
        Some(s) if s.eq_ignore_ascii_case("expanded") => Size::Expanded,
        _ => Size::Standard,
    }
}

/// Colours by the design's scales.
fn fps_colour(fps: f32) -> u32 {
    match fps {
        f if f >= 55.0 => colour::STEP1,
        f if f >= 28.0 => colour::STEP2,
        f if f >= 15.0 => colour::STEP3,
        _ => colour::STEP4,
    }
}

fn ms_colour(ms: f32) -> u32 {
    match ms {
        m if m <= 16.7 => colour::STEP1,
        m if m <= 33.3 => colour::STEP2,
        m if m <= 80.0 => colour::STEP3,
        _ => colour::STEP4,
    }
}

fn load_colour(share: f32) -> u32 {
    match share {
        s if s < 0.70 => colour::STEP1,
        s if s < 0.85 => colour::STEP2,
        s if s < 0.97 => colour::STEP3,
        _ => colour::STEP4,
    }
}

/// Number formats.
fn fps_text(fps: f32) -> String {
    match fps {
        f if f >= 999.0 => "999".to_owned(),
        f if f >= 100.0 => format!("{f:.0}"),
        f => format!("{f:.1}"),
    }
}

fn ms_text(ms: f32) -> String {
    if ms >= 999.95 {
        "999+".to_owned()
    } else {
        format!("{ms:.1}")
    }
}

fn gib(bytes: u64) -> f32 {
    bytes as f32 / (1u64 << 30) as f32
}

/// A size as "720p" when it is 16:9, else "W×H".
fn resolution(w: u32, h: u32) -> String {
    if w * 9 == h * 16 {
        format!("{h}p")
    } else {
        format!("{w}\u{d7}{h}")
    }
}

/// A processor's or card's name without its maker and marks (SPEC 5).
pub(super) fn clean(name: &str) -> String {
    let mut n = name.to_owned();
    for cut in [
        "AMD ",
        "Intel(R) ",
        "Intel ",
        "NVIDIA ",
        "(R)",
        "(TM)",
        "Core(TM) ",
        " Processor",
    ] {
        n = n.replace(cut, "");
    }
    n.split_whitespace()
        .filter(|w| !w.ends_with("-Core"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Process and system processor times, 100 ns ticks.
fn cpu_ticks() -> Option<(u64, u64, u64)> {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetProcessTimes, GetSystemTimes,
    };
    let t = |f: FILETIME| (u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime);
    let z = || FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut c, mut e, mut k, mut u) = (z(), z(), z(), z());
    let (mut idle, mut sk, mut su) = (z(), z(), z());
    // SAFETY: our own process and valid out pointers.
    let ok = unsafe {
        GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) != 0
            && GetSystemTimes(&mut idle, &mut sk, &mut su) != 0
    };
    // System kernel time includes idle time.
    ok.then(|| (t(k) + t(u), t(sk) + t(su) - t(idle), t(sk) + t(su)))
}

/// What the panel keeps while it shows.
pub(super) struct Tracker {
    started: Instant,
    /// Frames of the last [`KEPT`]: when each ended and its time in ms.
    frames: VecDeque<(Instant, f32)>,
    /// The processor's last ticks, and the shares made from them.
    ticks: Option<(u64, u64, u64)>,
    cpu_game: f32,
    cpu_pc: f32,
    /// Samples for the history: fps, game CPU %, game RAM GiB, VRAM GiB.
    history: VecDeque<(Instant, [f32; 4])>,
}

/// What [`Tracker::values`] is given from the panel's sampler.
pub(super) struct Inputs<'a> {
    pub(super) fps: Option<f32>,
    pub(super) presented_fps: Option<f64>,
    /// The slowest hundredth of the last minute's frames, as a rate.
    pub(super) low: Option<f32>,
    pub(super) frame_ms: Option<f32>,
    pub(super) busy_percent: Option<f32>,
    pub(super) draws: Option<f32>,
    pub(super) installed: u64,
    /// Available physical memory and commit left, in bytes.
    pub(super) memory: Option<(u64, u64)>,
    pub(super) game_ram: u64,
    /// The card's own and shared memory: budget and use.
    pub(super) groups: Option<[[u64; 4]; 2]>,
    pub(super) rt_on: bool,
    pub(super) upscaler: Option<String>,
    pub(super) render: Option<(u32, u32, u32, u32)>,
    /// Whether frame generation runs.
    pub(super) fg: bool,
    pub(super) cpu_name: &'a str,
    pub(super) gpu_name: Option<&'a str>,
    pub(super) shaders: u64,
}

impl Tracker {
    pub(super) fn new(now: Instant) -> Tracker {
        Tracker {
            started: now,
            frames: VecDeque::new(),
            ticks: cpu_ticks(),
            cpu_game: 0.0,
            cpu_pc: 0.0,
            history: VecDeque::new(),
        }
    }

    pub(super) fn frame(&mut self, now: Instant, ms: f32) {
        self.frames.push_back((now, ms));
        while self
            .frames
            .front()
            .is_some_and(|f| now.duration_since(f.0) > KEPT)
        {
            self.frames.pop_front();
        }
    }

    /// The processor's shares since the last refresh.
    fn sample_cpu(&mut self) {
        let Some(now) = cpu_ticks() else { return };
        if let Some(before) = self.ticks {
            let total = now.2.saturating_sub(before.2) as f32;
            if total > 0.0 {
                // The system's total counts every processor's time.
                self.cpu_game = (now.0.saturating_sub(before.0) as f32 / total).clamp(0.0, 1.0);
                self.cpu_pc = (now.1.saturating_sub(before.1) as f32 / total).clamp(0.0, 1.0);
            }
        }
        self.ticks = Some(now);
    }

    /// The slowest frame in each of `n` equal slices of the last
    /// [`WINDOW`], oldest first; an empty slice repeats the one before.
    fn slices(&self, now: Instant, n: usize) -> Vec<f32> {
        let window = WINDOW.as_secs_f32();
        let mut worst = vec![None::<f32>; n];
        for &(at, ms) in &self.frames {
            let ago = now.duration_since(at).as_secs_f32();
            if ago >= window {
                continue;
            }
            let i = n - 1 - ((ago / window * n as f32) as usize).min(n - 1);
            worst[i] = Some(worst[i].map_or(ms, |w: f32| w.max(ms)));
        }
        let mut last = 0.0;
        worst
            .into_iter()
            .map(|w| {
                last = w.unwrap_or(last);
                last
            })
            .collect()
    }

    /// The colour of each of the last `n` seconds, oldest first, by its
    /// slowest frame; `None` for a second with no frames.
    fn seconds(&self, now: Instant, n: usize) -> Vec<Option<u32>> {
        let mut worst = vec![None::<f32>; n];
        for &(at, ms) in &self.frames {
            let ago = now.duration_since(at).as_secs() as usize;
            if ago < n {
                let i = n - 1 - ago;
                worst[i] = Some(worst[i].map_or(ms, |w: f32| w.max(ms)));
            }
        }
        worst.into_iter().map(|w| w.map(ms_colour)).collect()
    }

    /// The history's bars for one figure: the mean of each 3 s bucket,
    /// oldest first; an empty bucket repeats the one before; buckets older
    /// than the first sample are left out.
    fn history_bars(&self, now: Instant, which: usize) -> Vec<f32> {
        let bucket = HISTORY.as_secs_f32() / HISTORY_BARS as f32;
        let mut sums = vec![(0.0f32, 0u32); HISTORY_BARS];
        let mut oldest = HISTORY_BARS;
        for &(at, v) in &self.history {
            let ago = now.duration_since(at).as_secs_f32();
            let i = HISTORY_BARS - 1 - ((ago / bucket) as usize).min(HISTORY_BARS - 1);
            sums[i].0 += v[which];
            sums[i].1 += 1;
            oldest = oldest.min(i);
        }
        let mut last = 0.0;
        sums[oldest.min(HISTORY_BARS)..]
            .iter()
            .map(|&(s, n)| {
                if n > 0 {
                    last = s / n as f32;
                }
                last
            })
            .collect()
    }

    pub(super) fn drawing(&mut self, now: Instant, i: &Inputs) -> Drawing {
        let size = size();
        self.sample_cpu();
        let mut v = Values::default();
        let text =
            |v: &mut Values, id: &'static str, t: String, c: Option<u32>| v.texts.push((id, t, c));

        // Frames.
        match i.fps {
            Some(fps) => {
                let rate = fps_text(fps);
                if let (Some(shown), Some((x, _, rate_size)), Some((suffix_x, suffix_slot, suffix_size))) = (
                    i.presented_fps,
                    vivid::text_layout(size, "fps_value"),
                    vivid::text_layout(size, "fps_fg"),
                ) {
                    let suffix = format!("({shown:.0} FG)");
                    let width = suffix_x + suffix_slot - x;
                    let gap = 4.0;
                    // Leave room for the title's rate even when the presented rate has many digits.
                    let suffix_size = suffix_size.min(width * 0.42 / vivid::text_width(&suffix, 1.0, 0.0));
                    let suffix_width = vivid::text_width(&suffix, suffix_size, 0.0);
                    let rate_size = rate_size.min((width - suffix_width - gap) / vivid::text_width(&rate, 1.0, 0.0));
                    let rate_width = vivid::text_width(&rate, rate_size, 0.0);
                    v.text_layouts.push(("fps_value", x, rate_width, rate_size));
                    v.text_layouts.push(("fps_fg", x + rate_width + gap, suffix_width, suffix_size));
                    if size == Size::Mini {
                        v.hidden.push("fps_label");
                    }
                    text(&mut v, "fps_fg", suffix, None);
                }
                text(&mut v, "fps_value", rate, Some(fps_colour(fps)));
            }
            None => text(&mut v, "fps_value", "-".to_owned(), Some(colour::KEY)),
        }
        match i.low {
            Some(low) => text(&mut v, "low_value", fps_text(low), Some(fps_colour(low))),
            None => text(&mut v, "low_value", "-".to_owned(), Some(colour::KEY)),
        }
        let frame_ms = i.frame_ms.unwrap_or(0.0);
        match i.frame_ms {
            Some(ms) => {
                text(
                    &mut v,
                    "frame_value",
                    format!("{} ms", ms_text(ms)),
                    Some(ms_colour(ms)),
                );
                text(
                    &mut v,
                    "budget_frame",
                    format!("FRAME {} ms", ms_text(ms)),
                    None,
                );
            }
            None => text(&mut v, "frame_value", "-".to_owned(), Some(colour::KEY)),
        }
        let recent: Vec<f32> = self
            .frames
            .iter()
            .filter(|f| now.duration_since(f.0) < WINDOW)
            .map(|f| f.1)
            .collect();
        let worst = recent.iter().copied().fold(0.0f32, f32::max);
        text(
            &mut v,
            "worst_value",
            format!("{} ms", ms_text(worst)),
            Some(ms_colour(worst)),
        );
        let stutters = recent.iter().filter(|&&ms| ms > STUTTER_MS).count();
        text(
            &mut v,
            "stutter_value",
            stutters.to_string(),
            Some(if stutters > 0 {
                colour::STEP4
            } else {
                colour::TEXT
            }),
        );
        for id in ["frametime_bars", "spark_bars"] {
            if let Some(n) = vivid::bar_count(size, id) {
                v.bars.push((id, self.slices(now, n), None));
            }
        }
        v.strips.push(("second_strip", self.seconds(now, 22)));

        // The limiter and the frame's budget.
        let busy = i.busy_percent.map(|b| b / 100.0);
        if now.duration_since(self.started) >= LIMIT_AFTER
            && let Some(busy) = busy
        {
            let gpu = busy >= GPU_BOUND;
            let (word, c) = if gpu {
                ("GPU", colour::STEP3)
            } else {
                ("CPU", colour::STEP2)
            };
            text(&mut v, "limit_value", word.to_owned(), Some(c));
            text(&mut v, "limit", word.to_owned(), Some(c));
            text(&mut v, "budget_title", format!("{word}-BOUND"), Some(c));
            let busy_ms = busy * frame_ms;
            text(
                &mut v,
                "bud0_text",
                format!("GPU busy {} ms", ms_text(busy_ms)),
                None,
            );
            text(
                &mut v,
                "bud1_text",
                format!("CPU wait {} ms", ms_text((frame_ms - busy_ms).max(0.0))),
                None,
            );
            if let (Some((x0, w0)), Some((x1, w1))) = (
                vivid::rect_of(size, "budget_busy"),
                vivid::rect_of(size, "budget_wait"),
            ) {
                let (start, end) = (x0.min(x1), (x0 + w0).max(x1 + w1));
                let split = start + (end - start) * busy.clamp(0.0, 1.0);
                v.rects.push(("budget_busy", start, split - start));
                v.rects.push(("budget_wait", split, end - split));
            }
        } else {
            v.hidden.extend([
                "limit_value",
                "limit",
                "limit_key",
                "budget_title",
                "budget_busy",
                "budget_wait",
            ]);
            v.hidden
                .extend(["bud0_text", "bud1_text", "bud0_sq", "bud1_sq"]);
        }

        // Load.
        let pct = |v: &mut Values, cells: &'static str, value: &'static str, share: f32| {
            let c = load_colour(share);
            v.meters.push((cells, share, c));
            v.texts
                .push((value, format!("{:.0}%", share * 100.0), None));
        };
        if let Some(busy) = busy {
            pct(&mut v, "gpu_cells", "gpu_value", busy);
        }
        pct(&mut v, "cpu_cells", "cpu_value", self.cpu_game);
        pct(&mut v, "cpu_game_cells", "cpu_game_value", self.cpu_game);
        pct(&mut v, "cpu_pc_cells", "cpu_pc_value", self.cpu_pc);
        let mut vram_used = 0.0;
        if let Some(g) = i.groups {
            let (budget, used) = (g[0][0], g[0][1]);
            vram_used = gib(used);
            let share = if budget > 0 {
                used as f32 / budget as f32
            } else {
                0.0
            };
            v.meters.push(("vram_cells", share, load_colour(share)));
            // GB as Windows shows it (units of 1024 MB); every box has room
            // for "10.5 / 16.0 GB".
            text(
                &mut v,
                "vram_value",
                format!("{:.1} / {:.1} GB", gib(used), gib(budget)),
                None,
            );
            text(
                &mut v,
                "shared_value",
                format!("{:.1} GB", gib(g[1][1])),
                None,
            );
        }
        if i.installed > 0 {
            let share = i.game_ram as f32 / i.installed as f32;
            v.meters.push(("ram_cells", share, load_colour(share)));
            text(
                &mut v,
                "ram_value",
                format!("{:.1} / {:.0} GB", gib(i.game_ram), gib(i.installed)),
                None,
            );
        }
        if let Some(draws) = i.draws {
            text(
                &mut v,
                "draws_value",
                group_thousands(draws.round() as u64),
                None,
            );
        }
        let shaders_colour = if i.shaders > 0 {
            colour::STEP3
        } else {
            colour::STEP1
        };
        text(
            &mut v,
            "shaders_value",
            group_thousands(i.shaders),
            Some(shaders_colour),
        );

        // Render.
        let on_off = |on: bool| {
            if on {
                ("On".to_owned(), colour::STEP1)
            } else {
                ("Off".to_owned(), colour::OFF)
            }
        };
        if let Some((rw, rh, ow, oh)) = i.render {
            text(
                &mut v,
                "res_value",
                format!("{} \u{2192} {}", resolution(rw, rh), resolution(ow, oh)),
                None,
            );
            text(&mut v, "internal_value", format!("{rw}\u{d7}{rh}"), None);
            text(&mut v, "output_value", format!("{ow}\u{d7}{oh}"), None);
        } else {
            for id in ["res_value", "internal_value", "output_value"] {
                text(&mut v, id, "-".to_owned(), Some(colour::OFF));
            }
        }
        match &i.upscaler {
            Some(u) => text(&mut v, "upscaler_value", u.clone(), None),
            None => text(
                &mut v,
                "upscaler_value",
                "Off".to_owned(),
                Some(colour::OFF),
            ),
        }
        let (rt, rt_c) = on_off(i.rt_on);
        text(&mut v, "rt_value", rt, Some(rt_c));
        let (fg, fg_c) = on_off(i.fg);
        text(&mut v, "fg_value", fg, Some(fg_c));
        let profile = match crate::console::current() {
            crate::console::Console::SeriesS => "Series S",
            crate::console::Console::SeriesX => "Series X",
        };
        text(&mut v, "profile_value", profile.to_owned(), None);
        // The design's "THIN LISTS" row shows this build's direct fed heap,
        // as it runs (not as asked).
        text(&mut v, "thin_key", "FAST HEAP".to_owned(), None);
        let direct = crate::heapfeed::direct_in_effect();
        let (d, d_c) = on_off(direct);
        text(&mut v, "thin_value", d, Some(d_c));

        // Memory and the system.
        text(
            &mut v,
            "game_ram_value",
            format!("{:.1} GB", gib(i.game_ram)),
            None,
        );
        if let Some((free, commit_left)) = i.memory {
            text(&mut v, "free_value", format!("{:.1} GB", gib(free)), None);
            text(
                &mut v,
                "commit_value",
                format!("{:.1} GB", gib(commit_left)),
                None,
            );
        }
        let threads = std::thread::available_parallelism().map_or(0, |n| n.get());
        text(
            &mut v,
            "sys_cpu_value",
            format!("{} \u{b7} {threads} threads", clean(i.cpu_name)),
            None,
        );
        if let Some(name) = i.gpu_name {
            let vram = crate::host::host().map_or(0, |h| h.adapter_memory());
            text(
                &mut v,
                "sys_gpu_value",
                format!("{} \u{b7} {:.0} GB", clean(name), gib(vram)),
                None,
            );
        }
        text(
            &mut v,
            "sys_ram_value",
            format!("{:.0} GB", gib(i.installed)),
            None,
        );

        // History.
        let fps_now = i.fps.unwrap_or(0.0);
        self.history.push_back((
            now,
            [fps_now, self.cpu_game * 100.0, gib(i.game_ram), vram_used],
        ));
        while self
            .history
            .front()
            .is_some_and(|h| now.duration_since(h.0) > HISTORY)
        {
            self.history.pop_front();
        }
        let peak = |which: usize| {
            self.history
                .iter()
                .map(|h| h.1[which])
                .fold(0.0f32, f32::max)
        };
        let fps_max = (peak(0) / 30.0).ceil().max(2.0) * 30.0;
        let vram_budget = i.groups.map_or(8.0, |g| gib(g[0][0]));
        let bars = [
            ("h_fps_bars", 0, fps_max),
            ("h_cpu_bars", 1, 100.0),
            ("h_ram_bars", 2, (peak(2) * 1.1).max(0.1)),
            ("h_vram_bars", 3, vram_budget.max(0.1)),
        ];
        for (id, which, max) in bars {
            v.bars.push((id, self.history_bars(now, which), Some(max)));
        }
        text(&mut v, "h_fps_value", fps_text(fps_now), None);
        text(
            &mut v,
            "h_cpu_value",
            format!("{:.0}%", self.cpu_game * 100.0),
            None,
        );
        text(
            &mut v,
            "h_ram_value",
            format!("{:.1} GB", gib(i.game_ram)),
            None,
        );
        text(&mut v, "h_vram_value", format!("{vram_used:.1} GB"), None);

        v.cut = cut_bands(size, crate::overlay::panel_shows);
        Drawing { size, values: v }
    }
}

fn group_thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}


/// The layout's bands (top, bottom) of each section of
/// [`crate::overlay::PANEL_PARTS`] in `size`, as the design lays them out
/// (`docs/panel-v2/spec`): a section's band runs from its first row to the
/// next section's. The compact panel has no sections.
fn bands(size: Size) -> [&'static [(f32, f32)]; 5] {
    match size {
        Size::Standard => [
            &[(30.0, 104.0)],
            &[(104.0, 254.0)],
            &[(254.0, 291.0)],
            &[(291.0, 328.0)],
            &[(328.0, 402.0)],
        ],
        Size::Expanded => [
            &[(26.0, 90.0)],
            &[(90.0, 218.0)],
            &[(218.0, 336.0), (351.0, 370.0)],
            &[(336.0, 351.0), (459.0, 519.0)],
            &[(370.0, 459.0)],
        ],
        Size::Mini | Size::Settings | Size::PipelineProgress => [&[]; 5],
    }
}

/// The bands of the sections `shows` says are hidden, in `size`.
pub(in crate::overlay) fn cut_bands(size: Size, shows: impl Fn(usize) -> bool) -> Vec<(f32, f32)> {
    bands(size)
        .iter()
        .enumerate()
        .filter(|&(part, _)| !shows(part))
        .flat_map(|(_, b)| b.iter().copied())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{clean, fps_text, group_thousands, ms_text, resolution};

    #[test]
    fn numbers_as_the_design_has_them() {
        assert_eq!(fps_text(16.34), "16.3");
        assert_eq!(fps_text(144.4), "144");
        assert_eq!(fps_text(1500.0), "999");
        assert_eq!(ms_text(61.44), "61.4");
        assert_eq!(ms_text(1200.0), "999+");
        assert_eq!(group_thousands(5961), "5,961");
        assert_eq!(group_thousands(961), "961");
        assert_eq!(group_thousands(1_234_567), "1,234,567");
    }

    #[test]
    fn sizes_and_names() {
        assert_eq!(resolution(1280, 720), "720p");
        assert_eq!(resolution(2560, 1080), "2560\u{d7}1080");
        assert_eq!(clean("AMD Ryzen 7 5700X 8-Core Processor"), "Ryzen 7 5700X");
        assert_eq!(clean("AMD Radeon RX 7600"), "Radeon RX 7600");
    }
}
