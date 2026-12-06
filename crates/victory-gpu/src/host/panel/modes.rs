use super::*;

const HISTORY_LENGTH: Duration = Duration::from_secs(120);
const SAMPLES: usize = (HISTORY_LENGTH.as_millis() / EVERY.as_millis()) as usize;
const EXPANDED_WIDTH: u32 = 37 * CELL;
const PANEL_TOP: u32 = ROW + 1;
const NEON_TURQUOISE: u32 = 0x00_f0ff;
const NEON_PINK: u32 = 0xff_2bd6;
const NEON_YELLOW: u32 = 0xff_e600;
const NEON_BLUE: u32 = 0x2f_8bff;
const NEON_GREEN: u32 = 0x39_ff14;
const NEON_ORANGE: u32 = 0xff_9a1f;
const NEON_RED: u32 = 0xff_3355;
const LABEL: u32 = 0xf4_f4ee;
const GRAPH_LOW: u32 = 0x12_2b42;
const FRAME_GRAPH_COOL: u32 = 0x1c_657a;

pub(super) fn bright(colour: u32) -> u32 {
    match colour {
        TURQUOISE_SEA => 0x45_e9fa,
        CRITICAL => 0xff_6270,
        VRAM_BLUE => 0x49_9fff,
        VRAM_YELLOW => 0xff_de43,
        STATUS_OFF => 0xee_8493,
        STATUS_ON => 0x4b_ff6c,
        DIM => 0x8c_d9e4,
        NEAR_LIMIT => 0xff_b36f,
        _ => colour,
    }
}

pub(super) fn neon(colour: u32) -> u32 {
    match colour {
        TURQUOISE_SEA => NEON_TURQUOISE,
        VRAM_YELLOW => NEON_YELLOW,
        VRAM_BLUE => NEON_BLUE,
        STATUS_ON => NEON_GREEN,
        WORDMARK_ORANGE | NEAR_LIMIT => NEON_ORANGE,
        CRITICAL | STATUS_OFF => NEON_RED,
        DIM | NORMAL => LABEL,
        _ => colour,
    }
}

fn metric_colour(status: u32, accent: u32) -> u32 {
    if status == NORMAL { accent } else { status }
}

#[derive(Default)]
pub(super) struct Details {
    pub frame_quality: Option<(f64, u64)>,
    pub longest: f64,
    pub upscaler: String,
    pub gpu_wait: Option<f64>,
    pub draws: f64,
    pub skipped: Option<f64>,
    pub shared: Option<u64>,
    pub pc_cpu: Option<f64>,
    pub commit: Option<u64>,
    pub shaders: u64,
    pub thin: bool,
}

pub(super) struct Specs {
    pub cpu: String,
    pub threads: usize,
    pub ram: f64,
    pub gpu: String,
    pub vram: f64,
}

#[derive(Default)]
pub(super) struct Trends(VecDeque<(Instant, [Option<f64>; 4])>);

impl Trends {
    pub fn record(&mut self, now: Instant, s: &Stats, vram_available: bool) {
        while self.0.len() >= SAMPLES
            || self
                .0
                .front()
                .is_some_and(|(at, _)| now - *at >= HISTORY_LENGTH)
        {
            self.0.pop_front();
        }
        self.0.push_back((
            now,
            [
                Some(fps(s)),
                s.cpu,
                (s.ram > 0).then(|| gib(s.ram)),
                vram_available.then(|| gib(s.vram)),
            ],
        ));
    }

    /// The last two minutes of one value in `count` equal time buckets, oldest first: each the
    /// average of its samples; an empty bucket repeats the one before; NaN before the first sample.
    pub(super) fn buckets(&self, now: Instant, index: usize, count: usize) -> Vec<f32> {
        let span = HISTORY_LENGTH.as_secs_f64();
        let mut sums = vec![(0.0f64, 0u32); count];
        let mut first = None;
        for (at, values) in &self.0 {
            let Some(value) = values[index] else { continue };
            let age = now.saturating_duration_since(*at).as_secs_f64();
            if age >= span {
                continue;
            }
            let bucket = (((span - age) / span * count as f64) as usize).min(count - 1);
            first = Some(first.map_or(bucket, |f: usize| f.min(bucket)));
            sums[bucket].0 += value;
            sums[bucket].1 += 1;
        }
        let mut out = vec![f32::NAN; count];
        let Some(first) = first else { return out };
        let mut last = f32::NAN;
        for (bucket, (sum, n)) in sums.into_iter().enumerate().skip(first) {
            if n > 0 {
                last = (sum / f64::from(n)) as f32;
            }
            out[bucket] = last;
        }
        out
    }

    pub(super) fn series(&self, now: Instant, index: usize) -> [Option<f64>; SAMPLES] {
        let mut samples = [None; SAMPLES];
        for (at, values) in &self.0 {
            let age = (now.saturating_duration_since(*at).as_millis() / EVERY.as_millis()) as usize;
            if age < SAMPLES {
                samples[SAMPLES - age - 1] = values[index];
            }
        }
        samples
    }
}

pub(super) struct Chart {
    top: u32,
    bottom: u32,
    samples: [Option<f64>; SAMPLES],
    max: f64,
    colour: u32,
}

impl Chart {
    pub fn paint(&self, layout: &Layout, scale: Scale, pixels: &mut [u32]) {
        paint_strip(
            layout,
            scale,
            scale.pixels(self.top)..scale.pixels(self.bottom),
            &self.samples,
            |value| colour_ramp(GRAPH_LOW, self.colour, value / self.max),
            pixels,
        );
    }
}

fn colour_ramp(from: u32, to: u32, fraction: f64) -> u32 {
    let fraction = fraction.clamp(0.0, 1.0);
    let mut colour = 0;
    for shift in [0, 8, 16] {
        let low = f64::from((from >> shift) & 255);
        let high = f64::from((to >> shift) & 255);
        colour |= ((low + (high - low) * fraction).round() as u32) << shift;
    }
    colour
}

fn paint_strip(
    layout: &Layout,
    scale: Scale,
    rows: std::ops::Range<u32>,
    samples: &[Option<f64>],
    sample_colour: impl Fn(f64) -> u32,
    pixels: &mut [u32],
) {
    let stride = scale.pixels(layout.stride) as usize;
    let left = scale.pixels(PAD) as usize;
    let width = scale.pixels(layout.width - PAD) as usize - left;
    debug_assert!(width >= samples.len());
    let mut value = 0.0;
    for (i, sample) in samples.iter().enumerate() {
        value = sample.unwrap_or(value);
        let colour = 0xff00_0000 | sample_colour(value);
        let start = left + i * width / samples.len();
        let end = left + (i + 1) * width / samples.len();
        for y in rows.clone() {
            let offset = y as usize * stride;
            pixels[offset + start..offset + end].fill(colour);
        }
    }
}

pub(super) fn paint_frame_strip(layout: &Layout, scale: Scale, top: u32, pixels: &mut [u32]) {
    paint_strip(
        layout,
        scale,
        scale.pixels(top)..spark_bottom(top, scale),
        &layout.spark,
        |ms| {
            if ms <= FRAME_MS_NORMAL {
                colour_ramp(GRAPH_LOW, FRAME_GRAPH_COOL, ms / FRAME_MS_NORMAL)
            } else if ms <= FRAME_MS_WARNING {
                let fraction = (ms - FRAME_MS_NORMAL) / (FRAME_MS_WARNING - FRAME_MS_NORMAL);
                colour_ramp(FRAME_GRAPH_COOL, NEON_ORANGE, fraction)
            } else {
                let fraction = (ms - FRAME_MS_WARNING) / (SPARK_MAX_MS - FRAME_MS_WARNING);
                colour_ramp(NEON_ORANGE, NEON_RED, fraction)
            }
        },
        pixels,
    );
}

fn fps(s: &Stats) -> f64 {
    if s.ms <= 0.0 {
        return 0.0;
    }
    let base = 1000.0 / s.ms;
    if s.fg { s.shown_fps.max(base) } else { base }
}

fn gib(bytes: u64) -> f64 {
    bytes as f64 / GIB as f64
}

fn decimal(value: f64) -> String {
    if value >= 99_999.5 {
        format!("{value:.0e}")
    } else if value >= 9999.5 {
        format!("{:.1}k", value / 1000.0)
    } else if value >= 99.95 {
        format!("{value:.0}")
    } else {
        format!("{value:.1}")
    }
}

fn compact_gib(bytes: u64) -> String {
    decimal(gib(bytes))
}

fn bounded_count(n: u64) -> String {
    if n >= 10_000 {
        "10k+".into()
    } else {
        n.to_string()
    }
}

impl Layout {
    fn compact(width: u32) -> Self {
        Self {
            r3: None,
            text: Vec::new(),
            width,
            height: PANEL_TOP,
            stride: width,
            compact: true,
            pixel_sharp: false,
            bar_left: 0,
            bar_width: 0,
            bar_top: 0,
            vram: None,
            spark: [None; SPARK_SAMPLES],
            spark_top: None,
            charts: Vec::new(),
            menu_rows: Vec::new(),
            rules: Vec::new(),
        }
    }

    fn run(&mut self, value: &str, left: u32, top: u32, height: u32, size: TextSize, colour: u32) {
        if value.is_empty() {
            return;
        }
        let right = left + value.chars().count() as u32 * size.advance();
        self.text.push(Text {
            value: value.into(),
            area: [left, top, right, top + height],
            size,
            colour: if self.pixel_sharp {
                neon(colour)
            } else {
                bright(colour)
            },
            italic: false,
        });
    }

    fn pair_at(&mut self, top: u32, label: &str, value: &str, colour: u32) {
        let columns = (self.width - 2 * PAD) / CELL;
        let available = columns as usize - label.chars().count() - 1;
        let value = if value.chars().count() > available {
            let mut short: String = value.chars().take(available - 1).collect();
            short.push('~');
            short
        } else {
            value.to_owned()
        };
        self.run(label, PAD, top, ROW, TextSize::Normal, DIM);
        let left = self.width - PAD - value.chars().count() as u32 * CELL;
        self.run(&value, left, top, ROW, TextSize::Normal, colour);
    }

    fn pair(&mut self, label: &str, value: &str, colour: u32) {
        self.pair_at(self.height, label, value, colour);
        self.height += ROW;
    }

    fn section(&mut self) {
        self.rules.push(self.height + 2);
        self.height += 5;
    }
}

pub(super) fn mini(s: &Stats) -> Layout {
    let mut panel = Layout::compact(17 * CELL);
    panel.pair("FPS", &decimal(fps(s)), fps_colour(fps(s)));
    panel.pair("1% LOW", &decimal(s.low), fps_colour(s.low));
    panel.pair(
        "FRAME",
        &format!("{} ms", decimal(s.ms)),
        frame_colour(s.ms),
    );
    panel.height += 1;
    panel
}

pub(super) fn standard(
    s: &Stats,
    commit: &str,
    spark: [Option<f64>; SPARK_SAMPLES],
    groups: [bool; 5],
) -> Layout {
    let mut panel = Layout::compact(PANEL_WIDTH);
    panel.height = HEIGHT;
    panel.spark = spark;
    panel.spark_top = Some(SPARK_TOP);
    panel.bar_top = BAR_TOP;
    panel.run("VIvid", PAD, 1, ROW, TextSize::Normal, WORDMARK_ORANGE);
    let sha: String = commit.chars().take(7).collect();
    panel.run(
        &sha,
        PANEL_WIDTH - PAD - 7 * CELL,
        1,
        ROW,
        TextSize::Normal,
        DIM,
    );
    let rate = fps(s);
    panel.run("FPS", PAD, PERF_TOP, PERF_HEIGHT, TextSize::Normal, DIM);
    panel.run(
        &decimal(rate),
        PAD + 4 * CELL,
        PERF_TOP,
        PERF_HEIGHT,
        TextSize::Fps,
        fps_colour(rate),
    );
    let right = PANEL_WIDTH - PAD;
    let ms = format!("{} ms", decimal(s.ms));
    panel.run(
        &ms,
        right - ms.chars().count() as u32 * CELL,
        PERF_TOP + ROW,
        ROW,
        TextSize::Normal,
        frame_colour(s.ms),
    );
    let low = format!("1% {}", decimal(s.low));
    panel.run(
        &low,
        right - low.chars().count() as u32 * CELL,
        PERF_TOP,
        ROW,
        TextSize::Normal,
        fps_colour(s.low),
    );

    let usage = |value: Option<f64>| value.map_or_else(|| "n/a".into(), |n| format!("{n:.0}"));
    let load = [
        ("CPU", usage(s.cpu), s.cpu.map_or(NORMAL, pressure_colour)),
        ("GPU", usage(s.gpu), s.gpu.map_or(NORMAL, pressure_colour)),
        ("PREP", pipe_time(s.pipe_ms[0]), NORMAL),
        ("IDLE", pipe_time(s.pipe_ms[1]), NORMAL),
    ];
    for (i, (label, value, colour)) in load.into_iter().enumerate() {
        let left = PAD + i as u32 * 8 * CELL;
        panel.run(label, left, LOAD_TOP, ROW, TextSize::Normal, DIM);
        let offset = (7 - value.chars().count() as u32) * CELL;
        panel.run(
            &value,
            left + offset,
            LOAD_TOP,
            ROW,
            TextSize::Normal,
            colour,
        );
    }

    let budget = if s.budget == 0 {
        "n/a".into()
    } else {
        compact_gib(s.budget)
    };
    let used = format!("{}/{budget}", compact_gib(s.vram));
    let percent = 100.0 * s.vram as f64 / s.budget.max(1) as f64;
    panel.vram = (s.budget != 0).then_some((percent, pressure_colour(percent)));
    panel.run("VRAM", PAD, MEMORY_TOP, ROW, TextSize::Normal, DIM);
    panel.run(
        &used,
        PAD + 5 * CELL,
        MEMORY_TOP,
        ROW,
        TextSize::Normal,
        panel.vram.map_or(NORMAL, |(_, c)| c),
    );
    let ram = format!("RAM {}", compact_gib(s.ram));
    let ram_left = right - ram.chars().count() as u32 * CELL;
    panel.run(
        &ram,
        ram_left,
        MEMORY_TOP,
        ROW,
        TextSize::Normal,
        s.ram_free.map_or(NORMAL, ram_colour),
    );
    panel.bar_left = PAD + (6 + used.chars().count() as u32) * CELL;
    panel.bar_width = (ram_left - CELL - panel.bar_left).min(BAR_WIDTH);

    let profile = if s.profile.ends_with('S') { "S" } else { "X" };
    panel.run(profile, PAD, SETUP_TOP, ROW, TextSize::Normal, DIM);
    for (offset, label, on) in [(2, "RT", s.rt), (9, "FG", s.fg)] {
        panel.run(
            label,
            PAD + offset * CELL,
            SETUP_TOP,
            ROW,
            TextSize::Normal,
            DIM,
        );
        panel.run(
            on_off(on),
            PAD + (offset + 3) * CELL,
            SETUP_TOP,
            ROW,
            TextSize::Normal,
            status(on),
        );
    }
    let render = if s.internal == s.output || s.internal.contains(&0) {
        rows(s.output)
    } else {
        format!("{}>{}", rows(s.internal), rows(s.output))
    };
    let setup = format!("{render} Stut {}", bounded_count(s.stutters as u64));
    let setup = if setup.chars().count() > 17 {
        format!("{render} S{}", bounded_count(s.stutters as u64))
    } else {
        setup
    };
    panel.run(
        &setup,
        right - setup.chars().count() as u32 * CELL,
        SETUP_TOP,
        ROW,
        TextSize::Normal,
        NORMAL,
    );
    // Compact the shared row positions before adding the common top inset.
    let mut panel = panel_groups(panel, groups);
    let inset = PANEL_TOP - 1;
    for text in &mut panel.text {
        text.area[1] += inset;
        text.area[3] += inset;
    }
    panel.spark_top = panel.spark_top.map(|top| top + inset);
    panel.bar_top += inset;
    panel.height += inset;
    panel
}

fn rows([width, height]: [u32; 2]) -> String {
    match (width, height) {
        (0, _) | (_, 0) => "n/a".into(),
        (3840, 2160) => "4K".into(),
        (7680, 4320) => "8K".into(),
        (_, 10_000..) => "10k+".into(),
        (_, h) => format!("{h}p"),
    }
}

fn pipe_time(ms: f64) -> String {
    if ms >= 999.5 {
        "1k+".into()
    } else {
        format!("{ms:.0}")
    }
}

fn on_off(on: bool) -> &'static str {
    if on { "ON" } else { "OFF" }
}

fn status(on: bool) -> u32 {
    if on { STATUS_ON } else { STATUS_OFF }
}

pub(super) fn expanded(
    s: &Stats,
    d: &Details,
    specs: Option<&Specs>,
    trends: &Trends,
    now: Instant,
    commit: &str,
    [perf, load, memory, profile, graph]: [bool; 5],
) -> Layout {
    let mut panel = Layout::compact(EXPANDED_WIDTH);
    panel.pixel_sharp = true;
    panel.pair("VIvid", "DETAILED", TURQUOISE_SEA);
    if perf {
        panel.section();
        let rate = fps(s);
        panel.pair(
            "FPS",
            &decimal(rate),
            metric_colour(fps_colour(rate), TURQUOISE_SEA),
        );
        panel.pair(
            "1% LOW",
            &decimal(s.low),
            metric_colour(fps_colour(s.low), TURQUOISE_SEA),
        );
        panel.pair(
            "FRAME",
            &format!("{} ms", decimal(s.ms)),
            frame_colour(s.ms),
        );
        panel.pair(
            "LONGEST",
            &format!("{} ms", decimal(d.longest)),
            frame_colour(d.longest),
        );
        if let Some((low, over100)) = d.frame_quality {
            panel.pair("0.1% LOW (1 MIN)", &decimal(low), fps_colour(low));
            panel.pair("FRAMES >100 MS (1 MIN)", &over100.to_string(), NORMAL);
        }
    }
    if profile {
        panel.section();
        panel.pair("CONSOLE", &s.profile.replace("Profile", "Series"), NORMAL);
        panel.pair("BUILD", &commit.chars().take(7).collect::<String>(), NORMAL);
        for (label, [w, h]) in [("RENDER", s.internal), ("OUTPUT", s.output)] {
            if w > 0 && h > 0 {
                panel.pair(label, &format!("{w}x{h}"), NORMAL);
            }
        }
        panel.pair("UPSCALER", &d.upscaler, NORMAL);
        panel.pair("FRAME GEN", on_off(s.fg), status(s.fg));
        panel.pair("RAY TRACING", on_off(s.rt), status(s.rt));
        panel.pair("THIN LISTS", on_off(d.thin), status(d.thin));
    }
    if load {
        panel.section();
        if let Some(gpu) = s.gpu {
            panel.pair(
                "GPU BUSY",
                &format!("{} ms", decimal(s.ms * gpu / 100.0)),
                pressure_colour(gpu),
            );
        }
        if let Some(wait) = d.gpu_wait {
            panel.pair("GPU WAIT", &format!("{} ms", decimal(wait)), NORMAL);
        }
        panel.pair("DRAWS / FRAME", &decimal(d.draws), NORMAL);
        if let Some(skipped) = d.skipped {
            panel.pair(
                "SKIPPED / FRAME",
                &decimal(skipped),
                if skipped > 0.0 { NEAR_LIMIT } else { NORMAL },
            );
        }
        for (label, cpu) in [("CPU GAME", s.cpu), ("CPU PC", d.pc_cpu)] {
            if let Some(cpu) = cpu {
                panel.pair(
                    label,
                    &format!("{cpu:.0}%"),
                    metric_colour(pressure_colour(cpu), VRAM_YELLOW),
                );
            }
        }
        panel.pair("SHADERS COMPILING", &d.shaders.to_string(), NORMAL);
    }
    if memory {
        panel.section();
        if s.ram > 0 {
            panel.pair(
                "GAME RAM",
                &format!("{} GiB", compact_gib(s.ram)),
                NEON_PINK,
            );
        }
        if s.budget > 0 {
            let colour = metric_colour(
                pressure_colour(100.0 * s.vram as f64 / s.budget as f64),
                VRAM_BLUE,
            );
            panel.pair(
                "VRAM",
                &format!("{} / {} GiB", compact_gib(s.vram), compact_gib(s.budget)),
                colour,
            );
        } else if d.shared.is_some() {
            panel.pair("VRAM", &format!("{} GiB", compact_gib(s.vram)), VRAM_BLUE);
        }
        for (label, bytes) in [
            ("SHARED", d.shared),
            ("FREE RAM", s.ram_free),
            ("COMMIT LEFT", d.commit),
        ] {
            if let Some(bytes) = bytes {
                let colour = if label == "SHARED" {
                    NORMAL
                } else {
                    ram_colour(bytes)
                };
                panel.pair(label, &format!("{} GiB", compact_gib(bytes)), colour);
            }
        }
    }
    if profile && let Some(specs) = specs {
        panel.section();
        panel.pair("PC SPECS", "", NORMAL);
        if !specs.cpu.is_empty() {
            panel.pair("CPU", &specs.cpu, NORMAL);
        }
        panel.pair("THREADS", &specs.threads.to_string(), NORMAL);
        if specs.ram > 0.0 {
            panel.pair("RAM", &format!("{:.0} GiB", specs.ram), NORMAL);
        }
        if !specs.gpu.is_empty() {
            panel.pair("GPU", &specs.gpu, NORMAL);
        }
        if specs.vram > 0.0 {
            panel.pair("GPU VRAM", &format!("{:.0} GiB", specs.vram), NORMAL);
        }
    }
    if graph {
        panel.section();
        panel.pair("HISTORY", "2 MIN", DIM);
        for (index, (label, unit, colour, minimum)) in [
            ("FPS", "", NEON_TURQUOISE, 60.0),
            ("CPU GAME", "%", NEON_YELLOW, 100.0),
            ("GAME RAM", " GiB", NEON_PINK, 1.0),
            ("VRAM", " GiB", NEON_BLUE, 1.0),
        ]
        .into_iter()
        .enumerate()
        {
            let samples = trends.series(now, index);
            let max = samples
                .iter()
                .flatten()
                .copied()
                .fold(minimum, f64::max)
                .ceil();
            panel.pair(label, &format!("0-{}{unit}", decimal(max)), colour);
            let top = panel.height;
            panel.charts.push(Chart {
                top,
                bottom: top + 16,
                samples,
                max,
                colour,
            });
            panel.height += 19;
        }
    }
    panel.height += 1;
    panel
}

#[cfg(test)]
mod tests {
    use super::*;

    const GROUPS: [bool; 5] = [true; 5];

    #[test]
    fn modes_fit_at_1080p_1440p_and_2160p() {
        let now = Instant::now();
        let stats = Stats {
            ms: 265.0,
            low: 4.5,
            shown_fps: 1009.0,
            cpu: Some(100.0),
            gpu: Some(99.0),
            vram: 230 * GIB,
            ram: 1024 * GIB,
            ram_free: Some(GIB),
            budget: 256 * GIB,
            profile: "Profile X",
            output: [3840, 2160],
            internal: [2560, 1440],
            rt: false,
            fg: true,
            pipe_ms: [1000.0, 998.0],
            stutters: 1000,
        };
        let details = Details {
            frame_quality: None,
            longest: 650.0,
            upscaler: "FSR Ultra Perf".into(),
            gpu_wait: Some(55.0),
            draws: 25_000.0,
            skipped: Some(35.0),
            shared: Some(7 * GIB),
            pc_cpu: Some(100.0),
            commit: Some(2 * GIB),
            shaders: 1024,
            thin: true,
        };
        let specs = Specs {
            cpu: "Very Long CPU Model With Many Characters".into(),
            threads: 128,
            ram: 4096.0,
            gpu: "Very Long Graphics Adapter Model With Many Characters".into(),
            vram: 256.0,
        };
        let mut trends = Trends::default();
        trends.record(now, &stats, true);
        let spark = [Some(150.0); SPARK_SAMPLES];
        let legacy = layout(&stats, "1234567", spark);
        let mini = mini(&stats);
        let standard = standard(&stats, "1234567", spark, GROUPS);
        let expanded = expanded(
            &stats,
            &details,
            Some(&specs),
            &trends,
            now,
            "1234567",
            GROUPS,
        );
        assert!(standard.width < legacy.width);
        assert!(standard.width < expanded.width);
        assert!(mini.width < standard.width);
        assert_eq!(
            mini.text
                .iter()
                .filter(|run| run.area[0] == PAD)
                .map(|run| run.value.as_str())
                .collect::<Vec<_>>(),
            ["FPS", "1% LOW", "FRAME"]
        );
        assert_eq!(expanded.charts.len(), 4);
        let mut off = Panel::new();
        off.update_stats_layout(PanelMode::Off, GROUPS);
        assert!(off.layout.is_none());

        for height in [1080, 1201, 1440, 2160] {
            let client = (height * 16 / 9, height);
            let scale = Scale::for_output(height, true);
            let fitted = scale.fit_expanded(&expanded, client).unwrap();
            assert_eq!(fitted, scale);
            for corner in 0..4 {
                let bitmap = expanded.bitmap_size(fitted);
                let blit = Blit::new(bitmap, client, corner);
                let rect = blit.scissor;
                assert_eq!(
                    (blit.viewport.Width as u32, blit.viewport.Height as u32),
                    bitmap
                );
                assert_eq!(
                    (
                        (rect.right - rect.left) as u32,
                        (rect.bottom - rect.top) as u32
                    ),
                    bitmap
                );
                assert!(rect.left >= 0 && rect.top >= 0);
                assert!(rect.right <= client.0 as i32 && rect.bottom <= client.1 as i32);
            }
            assert_eq!(legacy.text[0].area[1], 1);
            for panel in [&mini, &standard, &expanded] {
                let first = panel.text.first().unwrap().area.map(|v| scale.pixels(v));
                assert_eq!(first[1], scale.pixels(PANEL_TOP), "{height}p");
                assert!(first[1] >= first[3] - first[1], "{height}p");
                assert!(scale.pixels(panel.height) < height);
                assert!(scale.pixels(panel.width) < height * 16 / 9);
                for (i, run) in panel.text.iter().enumerate() {
                    let [left, top, right, bottom] = run.area.map(|n| scale.pixels(n));
                    let end = run.area[0] + run.value.chars().count() as u32 * run.size.advance();
                    assert_eq!(right, scale.pixels(end), "{height}p: {}", run.value);
                    assert!(
                        left >= scale.pixels(PAD) && right <= scale.pixels(panel.width - PAD),
                        "{height}p: {:?}",
                        run.value
                    );
                    assert!(top < bottom && bottom <= scale.pixels(panel.height));
                    assert!(font::em(run.size, scale) >= 16);
                    for other in &panel.text[i + 1..] {
                        let [l, t, r, b] = other.area.map(|n| scale.pixels(n));
                        assert!(
                            right <= l || r <= left || bottom <= t || b <= top,
                            "{height}p: {:?} overlaps {:?}",
                            run.value,
                            other.value
                        );
                    }
                    for chart in &panel.charts {
                        assert!(
                            bottom <= scale.pixels(chart.top) || top >= scale.pixels(chart.bottom)
                        );
                    }
                    if panel.vram.is_some() && run.area[1] == panel.bar_top {
                        assert!(
                            right <= scale.pixels(panel.bar_left)
                                || left >= scale.pixels(panel.bar_left + panel.bar_width)
                        );
                    }
                }
                assert!(rasterize(panel, scale, font::loaded()).is_some());
            }
        }
    }

    #[test]
    fn expanded_uses_neon_accents_and_off_white_labels() {
        assert_eq!(
            [
                TURQUOISE_SEA,
                NEON_PINK,
                VRAM_YELLOW,
                VRAM_BLUE,
                STATUS_ON,
                NEAR_LIMIT,
                CRITICAL,
                DIM
            ]
            .map(neon),
            [
                0x00_f0ff, 0xff_2bd6, 0xff_e600, 0x2f_8bff, 0x39_ff14, 0xff_9a1f, 0xff_3355,
                0xf4_f4ee
            ]
        );
        let panel = expanded(
            &Stats::default(),
            &Details::default(),
            None,
            &Trends::default(),
            Instant::now(),
            "abcdef0",
            GROUPS,
        );
        assert_eq!(panel.text[0].colour, LABEL);
        assert_eq!(panel.text[1].colour, NEON_TURQUOISE);
        assert_eq!(
            panel
                .charts
                .iter()
                .map(|chart| chart.colour)
                .collect::<Vec<_>>(),
            [NEON_TURQUOISE, NEON_YELLOW, NEON_PINK, NEON_BLUE]
        );
    }

    #[test]
    fn standard_fills_each_frame_column_from_top_to_bottom() {
        let mut spark = [None; SPARK_SAMPLES];
        spark[1] = Some(FRAME_MS_NORMAL);
        spark[3] = Some(FRAME_MS_WARNING);
        spark[4] = Some(SPARK_MAX_MS);
        let stats = Stats::default();
        for height in [1080, 1440, 2160] {
            let scale = Scale::for_output(height, true);
            let panel = standard(&stats, "abcdef0", spark, GROUPS);
            let pixels = rasterize(&panel, scale, false).unwrap();
            let stride = scale.pixels(panel.stride) as usize;
            let left = scale.pixels(PAD) as usize;
            let right = scale.pixels(panel.width - PAD) as usize;
            let slot = |i| left + i * (right - left) / SPARK_SAMPLES;
            let top = panel.spark_top.unwrap();
            for y in scale.pixels(top) as usize..spark_bottom(top, scale) as usize {
                for (start, end, expected) in [
                    (slot(0), slot(1), GRAPH_LOW),
                    (slot(1), slot(3), FRAME_GRAPH_COOL),
                    (slot(3), slot(4), NEON_ORANGE),
                    (slot(4), right, NEON_RED),
                ] {
                    assert!(start < end);
                    assert!(
                        pixels[y * stride + start..y * stride + end]
                            .iter()
                            .all(|&pixel| pixel == 0xff00_0000 | expected),
                        "{height}p at row {y}"
                    );
                }
            }
            let no_fps = standard(&stats, "abcdef0", spark, [false, true, true, true, true]);
            assert_eq!(no_fps.spark_top, Some(top - PERF_HEIGHT));
            let no_graph = standard(&stats, "abcdef0", spark, [true, true, true, true, false]);
            assert!(no_graph.spark_top.is_none());
            assert_eq!(no_graph.height, panel.height - SPARK_HEIGHT - GRAPH_GAP);

            let legacy = layout(&stats, "abcdef0", [Some(0.0); SPARK_SAMPLES]);
            let stride = scale.pixels(legacy.stride) as usize;
            let pixels = rasterize(&legacy, scale, false).unwrap();
            let y = scale.pixels(legacy.spark_top.unwrap()) as usize;
            assert_eq!(pixels[y * stride + left], 0, "legacy graph at {height}p");
        }
    }

    #[test]
    fn expanded_graphs_fill_with_distinct_colours_and_expire_after_two_minutes() {
        let now = Instant::now();
        let stats = Stats {
            ms: 1.0,
            cpu: Some(100.0),
            ram: GIB,
            vram: GIB,
            ..Stats::default()
        };
        let mut trends = Trends::default();
        trends.record(now - HISTORY_LENGTH, &stats, true);
        let lower = Stats {
            ms: 2.0,
            cpu: Some(50.0),
            ram: GIB / 2,
            vram: GIB / 2,
            ..Stats::default()
        };
        trends.record(now - EVERY * 2, &lower, true);
        trends.record(now, &stats, true);
        let scale = Scale::for_output(1080, true);
        let panel = expanded(
            &stats,
            &Details::default(),
            None,
            &trends,
            now,
            "abcdef0",
            GROUPS,
        );
        let pixels = rasterize(&panel, scale, false).unwrap();
        let width = scale.pixels(panel.stride) as usize;
        let right = scale.pixels(panel.width - PAD) as usize;
        let left = scale.pixels(PAD) as usize;
        let slot = |i| left + i * (right - left) / SAMPLES;
        for chart in &panel.charts {
            assert_eq!(chart.samples[0], None);
            assert!(chart.samples[SAMPLES - 3].is_some());
            assert_eq!(chart.samples[SAMPLES - 2], None);
            let top = scale.pixels(chart.top) as usize;
            let first = &pixels[top * width + left..top * width + right];
            let low = 0xff00_0000 | GRAPH_LOW;
            let mid = pixels[top * width + slot(SAMPLES - 3)];
            let high = 0xff00_0000 | chart.colour;
            assert_ne!(mid, low);
            assert_ne!(mid, high);
            for (start, end, colour) in [
                (left, slot(SAMPLES - 3), low),
                (slot(SAMPLES - 3), slot(SAMPLES - 1), mid),
                (slot(SAMPLES - 1), right, high),
            ] {
                assert!(
                    pixels[top * width + start..top * width + end]
                        .iter()
                        .all(|&p| p == colour)
                );
            }
            for y in top..scale.pixels(chart.bottom) as usize {
                assert_eq!(&pixels[y * width + left..y * width + right], first);
            }
        }
    }

    #[test]
    fn expanded_group_toggles_hide_and_compact_their_sections() {
        let stats = Stats {
            ram: GIB,
            profile: "Profile X",
            ..Stats::default()
        };
        let now = Instant::now();
        let build = |groups| {
            expanded(
                &stats,
                &Details::default(),
                None,
                &Trends::default(),
                now,
                "abcdef0",
                groups,
            )
        };
        let full = build(GROUPS);
        for (i, label) in ["LONGEST", "DRAWS / FRAME", "GAME RAM", "CONSOLE", "HISTORY"]
            .into_iter()
            .enumerate()
        {
            let mut groups = GROUPS;
            groups[i] = false;
            let panel = build(groups);
            assert!(full.text.iter().any(|run| run.value == label));
            assert!(!panel.text.iter().any(|run| run.value == label
                && run.area[1] < panel.charts.first().map_or(panel.height, |chart| chart.top)));
            assert!(panel.height < full.height);
            assert_eq!(panel.width, full.width);
        }
    }
}
