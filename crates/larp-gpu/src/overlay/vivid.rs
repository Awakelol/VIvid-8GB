//! The VIvid stats panel (design v2, `docs/panel-v2`): its three sizes
//! (Mini, Standard, Expanded) as elements laid out at 720p
//! ([`super::vivid_spec`], generated from the design's tables), and the
//! drawing of them into a [`Picture`] at any scale.
//!
//! The elements are boxes, lines, text, brackets, cell meters, bar graphs
//! and strips of squares. Edges fall on fractions of a pixel at most
//! scales: each pixel takes the share of it a shape covers, so edges stay
//! smooth. Text is JetBrains Mono (embedded, OFL 1.1), drawn a glyph at a
//! time through GDI at the scaled size; letters are 0.6 em apart, so a
//! text's width is known without measuring it.
//!
//! The canvas starts with the panel's black background. Where requested,
//! the raster also records which pixels receive foreground paint.

use super::Picture;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Align {
    Left,
    Right,
    Center,
}

/// One element of a surface, in layout pixels (720p) from the panel's top
/// left corner; colours as 0xRRGGBB.
#[derive(Debug)]
pub(super) enum El {
    Line {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        w: f32,
        c: u32,
    },
    Rect {
        id: &'static str,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        c: u32,
    },
    Text {
        id: &'static str,
        x: f32,
        w: f32,
        size: f32,
        bold: bool,
        align: Align,
        spacing: f32,
        c: u32,
        glow: bool,
        text: &'static str,
        baseline: f32,
    },
    Bracket {
        x: f32,
        y: f32,
        h: f32,
        left: bool,
        stroke: f32,
        tick: f32,
        c: u32,
    },
    Meter {
        id: &'static str,
        x: f32,
        y: f32,
        cells: u32,
        cell_w: f32,
        cell_h: f32,
        gap: f32,
    },
    Bars {
        id: &'static str,
        x: f32,
        y: f32,
        h: f32,
        bars: u32,
        bar_w: f32,
        gap: f32,
        y_max: f32,
        bands: &'static [(f32, u32)],
    },
    Strip {
        id: &'static str,
        x: f32,
        y: f32,
        squares: u32,
        size: f32,
        gap: f32,
    },
    /// A 1-pixel outline (a focused chip or button).
    Frame {
        id: &'static str,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        c: u32,
    },
    /// Text in the segment font (the menu's title), its cap's top at `y`.
    Seg {
        x: f32,
        y: f32,
        unit: f32,
        stroke: f32,
        c: u32,
        text: &'static str,
    },
}

pub use super::vivid_spec::SETTINGS_ROWS;

/// A surface: its size in layout pixels and its elements, back to front.
#[derive(Debug)]
pub(super) struct Surface {
    pub(super) w: f32,
    pub(super) h: f32,
    pub(super) elements: &'static [El],
}

/// The panel's sizes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Size {
    Mini,
    Standard,
    Expanded,
    /// The settings menu, docked left.
    Settings,
    /// The pipeline progress panel, centred at the top.
    PipelineProgress,
}

impl Size {
    pub(super) fn surface(self) -> &'static Surface {
        match self {
            Size::Mini => &super::vivid_spec::MINI,
            Size::Standard => &super::vivid_spec::STANDARD,
            Size::Expanded => &super::vivid_spec::EXPANDED,
            Size::Settings => &super::vivid_spec::SETTINGS,
            Size::PipelineProgress => &PIPELINE_PROGRESS,
        }
    }
}

const PIPELINE_HEADER_H: f32 = 30.0;
/// The tip-and-count row under the bar: wide enough for the longest tip in full beside a six-digit count.
pub(crate) const PIPELINE_ROW_WIDTH: f32 = 620.0;
pub(crate) const PIPELINE_ROW_SIZE: f32 = 10.0;
const PIPELINE_W: f32 = PIPELINE_ROW_WIDTH + 40.0;

static PIPELINE_PROGRESS: Surface = Surface {
    w: PIPELINE_W,
    h: 76.0,
    elements: &[
        El::Line { x1: 1.0, y1: PIPELINE_HEADER_H, x2: PIPELINE_W - 1.0, y2: PIPELINE_HEADER_H, w: 1.0, c: colour::BORDER },
        El::Bracket { x: 12.0, y: 9.0, h: 14.0, left: true, stroke: 2.0, tick: 4.0, c: 0xE6E6E6 },
        El::Bracket { x: PIPELINE_W - 12.0, y: 9.0, h: 14.0, left: false, stroke: 2.0, tick: 4.0, c: 0xE6E6E6 },
        El::Text { id: "title", x: 20.0, w: PIPELINE_ROW_WIDTH, size: 11.0, bold: true, align: Align::Left, spacing: 0.0, c: colour::TEXT, glow: false, text: "", baseline: 20.0 },
        El::Meter { id: "progress", x: 20.0, y: 40.0, cells: 57, cell_w: (PIPELINE_ROW_WIDTH - 56.0 * 2.0) / 57.0, cell_h: 10.0, gap: 2.0 },
        El::Text { id: "hint", x: 20.0, w: PIPELINE_ROW_WIDTH, size: PIPELINE_ROW_SIZE, bold: false, align: Align::Left, spacing: 0.0, c: colour::KEY, glow: false, text: "", baseline: 64.0 },
        El::Text { id: "count", x: 20.0, w: PIPELINE_ROW_WIDTH, size: PIPELINE_ROW_SIZE, bold: true, align: Align::Right, spacing: 0.0, c: colour::STEP3, glow: false, text: "", baseline: 64.0 },
    ],
};

/// A box's left edge and width as the design has them.
pub(super) fn rect_of(size: Size, id: &str) -> Option<(f32, f32)> {
    size.surface().elements.iter().find_map(|e| match *e {
        El::Rect { id: i, x, w, .. } if i == id => Some((x, w)),
        _ => None,
    })
}

pub(super) fn text_layout(size: Size, id: &str) -> Option<(f32, f32, f32)> {
    size.surface().elements.iter().find_map(|e| match *e {
        El::Text { id: i, x, w, size, .. } if i == id => Some((x, w, size)),
        _ => None,
    })
}

/// A bar graph's bar count as the design has it.
pub(super) fn bar_count(size: Size, id: &str) -> Option<usize> {
    size.surface().elements.iter().find_map(|e| match *e {
        El::Bars { id: i, bars, .. } if i == id => Some(bars as usize),
        _ => None,
    })
}

/// What changes from one drawing to the next, by element id. Elements
/// with no entry are drawn as the design has them (its sample values for
/// meters, bars and strips are not kept: those draw empty).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Values {
    /// A text's string and, if given, its colour.
    pub texts: Vec<(&'static str, String, Option<u32>)>,
    /// A text's left edge, width, and font size, replacing the design's.
    pub text_layouts: Vec<(&'static str, f32, f32, f32)>,
    /// A cell meter's lit share (0..=1) and the lit cells' colour.
    pub meters: Vec<(&'static str, f32, u32)>,
    /// A bar graph's values, oldest first (at most its bar count are used,
    /// the newest), on its own scale; `y_max` given here replaces the
    /// design's.
    pub bars: Vec<(&'static str, Vec<f32>, Option<f32>)>,
    /// A strip's squares' colours, oldest first; `None` draws the unlit
    /// colour.
    pub strips: Vec<(&'static str, Vec<Option<u32>>)>,
    /// A box's left edge and width, replacing the design's.
    pub rects: Vec<(&'static str, f32, f32)>,
    /// Elements not drawn.
    pub hidden: Vec<&'static str>,
    /// A box's or frame's colour, replacing the design's.
    pub fills: Vec<(&'static str, u32)>,
    /// Bands of the layout (top, bottom, in layout pixels) cut out of the
    /// picture: a section the user hid; what is below moves up.
    pub cut: Vec<(f32, f32)>,
}

/// A drawing of the panel: its size and its values.
#[derive(Debug, Clone, PartialEq)]
pub struct Drawing {
    pub size: Size,
    pub values: Values,
}

/// Colours of the design (`docs/panel-v2/SPEC.md`, section 3).
pub mod colour {
    pub const TEXT: u32 = 0xF2F2F2;
    pub const KEY: u32 = 0x8C8C8C;
    pub const OFF: u32 = 0x7A7A7A;
    pub const CELL_OFF: u32 = 0x242424;
    // The purple ramp, pale to strong: best / on, ok, warning (the brand purple), bad / stutter / focus.
    pub const STEP1: u32 = 0xE2D8FF;
    pub const STEP2: u32 = 0xB9A2FF;
    pub const STEP3: u32 = 0x7D53FF;
    pub const STEP4: u32 = 0xC04BFF;
    pub(super) const BORDER: u32 = 0x2A2A2A;
}

/// The glow under glowing text: its blur radius in layout pixels and its
/// strength.
const GLOW_RADIUS: f32 = 6.0;
const GLOW_STRENGTH: f32 = 0.55;

fn rgb(c: u32) -> [f32; 3] {
    [
        ((c >> 16) & 0xFF) as f32,
        ((c >> 8) & 0xFF) as f32,
        (c & 0xFF) as f32,
    ]
}

/// Pixels being drawn: display values 0..=255 as floats.
struct Canvas {
    w: usize,
    h: usize,
    px: Vec<[f32; 3]>,
    coverage: Option<Vec<u8>>,
}

impl Canvas {
    fn new(w: usize, h: usize, track_coverage: bool) -> Canvas {
        Canvas {
            w,
            h,
            px: vec![[0.0; 3]; w * h],
            coverage: track_coverage.then(|| vec![0; w * h]),
        }
    }

    fn blend(&mut self, x: usize, y: usize, c: [f32; 3], a: f32) {
        if a <= 0.0 {
            return;
        }
        let at = y * self.w + x;
        if let Some(coverage) = &mut self.coverage {
            coverage[at] = 255;
        }
        let p = &mut self.px[at];
        let a = a.min(1.0);
        for i in 0..3 {
            p[i] += (c[i] - p[i]) * a;
        }
    }

    /// Fills [x0, x1) x [y0, y1) in pixels, each pixel by the share of it
    /// covered.
    fn fill(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, c: u32) {
        let (x0, y0) = (x0.max(0.0), y0.max(0.0));
        let (x1, y1) = (x1.min(self.w as f32), y1.min(self.h as f32));
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let c = rgb(c);
        for py in y0.floor() as usize..(y1.ceil() as usize).min(self.h) {
            let cy = (y1.min(py as f32 + 1.0) - y0.max(py as f32)).max(0.0);
            for px in x0.floor() as usize..(x1.ceil() as usize).min(self.w) {
                let cx = (x1.min(px as f32 + 1.0) - x0.max(px as f32)).max(0.0);
                self.blend(px, py, c, cx * cy);
            }
        }
    }

    /// Lays a coverage mask (0..=255, `mw` wide) with its top left corner
    /// at (`x`, `y`) in `c`, times `strength`.
    fn mask(&mut self, x: i32, y: i32, mw: usize, mask: &[u8], c: [f32; 3], strength: f32) {
        let mh = mask.len() / mw.max(1);
        for my in 0..mh {
            let py = y + my as i32;
            if py < 0 || py as usize >= self.h {
                continue;
            }
            for mx in 0..mw {
                let px = x + mx as i32;
                if px < 0 || px as usize >= self.w {
                    continue;
                }
                let a = f32::from(mask[my * mw + mx]) / 255.0 * strength;
                self.blend(px as usize, py as usize, c, a);
            }
        }
    }
}

/// A text's width in layout pixels: 0.6 em a character, the spacing after
/// each but the last.
pub(crate) fn text_width(text: &str, size: f32, spacing: f32) -> f32 {
    let n = text.chars().count() as f32;
    if n == 0.0 {
        0.0
    } else {
        n * 0.6 * size + (n - 1.0) * spacing
    }
}

/// `text` cut to `w` layout pixels, if it is wider: without its bracketed
/// part first, then with "..." at its end.
fn fit(text: &str, w: f32, size: f32, spacing: f32) -> String {
    if text_width(text, size, spacing) <= w + 0.01 {
        return text.to_owned();
    }
    if let (Some(open), Some(close)) = (text.find(" ("), text.find(')'))
        && close > open
    {
        let shorter = format!("{}{}", &text[..open], &text[close + 1..]);
        if text_width(&shorter, size, spacing) <= w + 0.01 {
            return shorter;
        }
    }
    let mut out: String = text.chars().collect();
    while !out.is_empty() {
        out.pop();
        let cut = format!("{}...", out.trim_end());
        if text_width(&cut, size, spacing) <= w + 0.01 {
            return cut;
        }
    }
    String::new()
}

/// Draws `drawing` at `scale` picture pixels for each layout pixel.
pub(super) fn raster(drawing: &Drawing, scale: f32, track_coverage: bool) -> Picture {
    let surface = drawing.size.surface();
    let v = &drawing.values;
    let (w, h) = (
        (surface.w * scale).ceil() as usize,
        (surface.h * scale).ceil() as usize,
    );
    let mut canvas = Canvas::new(w.max(1), h.max(1), false);
    let s = scale;
    // The header background follows the panel opacity.
    if drawing.size == Size::PipelineProgress {
        canvas.fill(0.0, 0.0, surface.w * s, PIPELINE_HEADER_H * s, 0x141414);
    }
    canvas.coverage = track_coverage.then(|| vec![0; canvas.w * canvas.h]);
    // The border, a layout pixel wide.
    let (fw, fh) = (surface.w * s, surface.h * s);
    canvas.fill(0.0, 0.0, fw, s, colour::BORDER);
    canvas.fill(0.0, fh - s, fw, fh, colour::BORDER);
    canvas.fill(0.0, 0.0, s, fh, colour::BORDER);
    canvas.fill(fw - s, 0.0, fw, fh, colour::BORDER);
    let hidden = |id: &str| !id.is_empty() && v.hidden.contains(&id);
    let text_of = |id: &str, text: &'static str, c: u32| -> (String, u32) {
        match v.texts.iter().find(|t| t.0 == id) {
            Some((_, t, colour)) => (t.clone(), colour.unwrap_or(c)),
            None => (text.to_owned(), c),
        }
    };
    let text_layout = |id, x, w, size| {
        v.text_layouts.iter().find(|t| t.0 == id).map_or((x, w, size), |t| (t.1, t.2, t.3))
    };
    // Glows first, under everything drawn after.
    for e in surface.elements {
        if let El::Text {
            id,
            x,
            w,
            size,
            bold,
            align,
            spacing,
            c,
            glow: true,
            text,
            baseline,
            ..
        } = *e
        {
            if hidden(id) {
                continue;
            }
            let (x, w, size) = text_layout(id, x, w, size);
            let (t, c) = text_of(id, text, c);
            let t = fit(&t, w, size, spacing);
            glow_text(
                &mut canvas,
                &t,
                x,
                w,
                size,
                bold,
                align,
                spacing,
                baseline,
                c,
                s,
            );
        }
    }
    for e in surface.elements {
        match *e {
            El::Line {
                x1,
                y1,
                x2,
                y2,
                w,
                c,
            } => {
                // A line of width w lies on the row or column that starts at
                // its coordinate.
                let (x2, y2) = if y1 == y2 { (x2, y1 + w) } else { (x1 + w, y2) };
                canvas.fill(
                    x1.min(x2) * s,
                    y1.min(y2) * s,
                    x1.max(x2) * s,
                    y1.max(y2) * s,
                    c,
                );
            }
            El::Rect { id, x, y, w, h, c } => {
                if hidden(id) {
                    continue;
                }
                let c = v.fills.iter().find(|f| f.0 == id).map_or(c, |f| f.1);
                let (x, w) = v
                    .rects
                    .iter()
                    .find(|r| r.0 == id)
                    .map_or((x, w), |r| (r.1, r.2));
                if w > 0.0 {
                    canvas.fill(x * s, y * s, (x + w) * s, (y + h) * s, c);
                }
            }
            El::Text {
                id,
                x,
                w,
                size,
                bold,
                align,
                spacing,
                c,
                text,
                baseline,
                ..
            } => {
                if hidden(id) {
                    continue;
                }
                let (x, w, size) = text_layout(id, x, w, size);
                let (t, c) = text_of(id, text, c);
                let t = fit(&t, w, size, spacing);
                draw_text(
                    &mut canvas,
                    &t,
                    x,
                    w,
                    size,
                    bold,
                    align,
                    spacing,
                    baseline,
                    c,
                    s,
                    1.0,
                );
            }
            El::Bracket {
                x,
                y,
                h,
                left,
                stroke,
                tick,
                c,
            } => {
                let (x0, xt) = if left { (x, x) } else { (x - stroke, x - tick) };
                canvas.fill(x0 * s, y * s, (x0 + stroke) * s, (y + h) * s, c);
                canvas.fill(xt * s, y * s, (xt + tick) * s, (y + stroke) * s, c);
                canvas.fill(
                    xt * s,
                    (y + h - stroke) * s,
                    (xt + tick) * s,
                    (y + h) * s,
                    c,
                );
            }
            El::Meter {
                id,
                x,
                y,
                cells,
                cell_w,
                cell_h,
                gap,
            } => {
                if hidden(id) {
                    continue;
                }
                let (share, on) = v
                    .meters
                    .iter()
                    .find(|m| m.0 == id)
                    .map_or((0.0, colour::CELL_OFF), |m| (m.1, m.2));
                let lit = (cells as f32 * share.clamp(0.0, 1.0)).round() as u32;
                for i in 0..cells {
                    let cx = x + i as f32 * (cell_w + gap);
                    let c = if i < lit { on } else { colour::CELL_OFF };
                    canvas.fill(cx * s, y * s, (cx + cell_w) * s, (y + cell_h) * s, c);
                }
            }
            El::Bars {
                id,
                x,
                y,
                h,
                bars,
                bar_w,
                gap,
                y_max,
                bands,
            } => {
                if hidden(id) {
                    continue;
                }
                let Some((_, values, max)) = v.bars.iter().find(|b| b.0 == id) else {
                    continue;
                };
                let y_max = max.unwrap_or(y_max).max(f32::MIN_POSITIVE);
                let skip = values.len().saturating_sub(bars as usize);
                // Fewer values than bars: drawn from the right.
                let start = bars as usize - (values.len() - skip);
                let bottom = (y + h) * s;
                for (i, &value) in values[skip..].iter().enumerate() {
                    let bx = x + (start + i) as f32 * (bar_w + gap);
                    let top = value.min(y_max);
                    let mut lo = 0.0f32;
                    for &(up_to, c) in bands.iter() {
                        let hi = top.min(up_to);
                        if hi > lo {
                            let y1 = bottom - hi / y_max * h * s;
                            let y0 = bottom - lo / y_max * h * s;
                            canvas.fill(bx * s, y1, (bx + bar_w) * s, y0, c);
                        }
                        lo = lo.max(up_to);
                        if lo >= top {
                            break;
                        }
                    }
                }
            }
            El::Strip {
                id,
                x,
                y,
                squares,
                size,
                gap,
            } => {
                if hidden(id) {
                    continue;
                }
                let colours = v
                    .strips
                    .iter()
                    .find(|t| t.0 == id)
                    .map(|t| t.1.as_slice())
                    .unwrap_or(&[]);
                let skip = colours.len().saturating_sub(squares as usize);
                let start = squares as usize - (colours.len() - skip);
                for i in 0..squares as usize {
                    let c = if i >= start {
                        colours[skip + i - start].unwrap_or(colour::CELL_OFF)
                    } else {
                        colour::CELL_OFF
                    };
                    let sx = x + i as f32 * (size + gap);
                    canvas.fill(sx * s, y * s, (sx + size) * s, (y + size) * s, c);
                }
            }
            // Drawn after the rest, over it.
            El::Frame { .. } | El::Seg { .. } => {}
        }
    }
    for e in surface.elements {
        match *e {
            El::Frame { id, x, y, w, h, c } => {
                if hidden(id) {
                    continue;
                }
                let c = v.fills.iter().find(|f| f.0 == id).map_or(c, |f| f.1);
                let (x0, y0, x1, y1) = (x * s, y * s, (x + w) * s, (y + h) * s);
                canvas.fill(x0, y0, x1, y0 + s, c);
                canvas.fill(x0, y1 - s, x1, y1, c);
                canvas.fill(x0, y0, x0 + s, y1, c);
                canvas.fill(x1 - s, y0, x1, y1, c);
            }
            El::Seg {
                x,
                y,
                unit,
                stroke,
                c,
                text,
            } => seg_text(&mut canvas, text, x, y, unit, stroke, c, s),
            _ => {}
        }
    }
    let pixels = canvas
        .px
        .iter()
        .map(|p| p.map(|v| v.round().clamp(0.0, 255.0) as u8))
        .collect();
    cut_rows(
        Picture {
            width: canvas.w as u32,
            height: canvas.h as u32,
            pixels,
            coverage: canvas.coverage,
        },
        &v.cut,
        s,
    )
}

/// `picture` without the rows of the layout's `bands` (top, bottom) at
/// `scale`; the rows below them move up.
fn cut_rows(picture: Picture, bands: &[(f32, f32)], scale: f32) -> Picture {
    if bands.is_empty() {
        return picture;
    }
    let w = (picture.width as usize).max(1);
    let gone = |row: usize| {
        bands.iter().any(|&(top, bottom)| {
            row >= (top * scale).round() as usize && row < (bottom * scale).round() as usize
        })
    };
    let pixels: Vec<[u8; 3]> = picture
        .pixels
        .chunks_exact(w)
        .enumerate()
        .filter(|(row, _)| !gone(*row))
        .flat_map(|(_, px)| px.iter().copied())
        .collect();
    let coverage = picture.coverage.map(|c| {
        c.chunks_exact(w)
            .enumerate()
            .filter(|(row, _)| !gone(*row))
            .flat_map(|(_, px)| px.iter().copied())
            .collect()
    });
    Picture {
        width: picture.width,
        height: (pixels.len() / w) as u32,
        pixels,
        coverage,
    }
}

/// The pen's start of a text in layout pixels, by its alignment in its box.
fn pen_x(text: &str, x: f32, w: f32, size: f32, align: Align, spacing: f32) -> f32 {
    let tw = text_width(text, size, spacing);
    match align {
        Align::Left => x,
        Align::Right => x + w - tw,
        Align::Center => x + (w - tw) / 2.0,
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_text(
    canvas: &mut Canvas,
    text: &str,
    x: f32,
    w: f32,
    size: f32,
    bold: bool,
    align: Align,
    spacing: f32,
    baseline: f32,
    c: u32,
    s: f32,
    strength: f32,
) {
    let px_size = (size * s).round().max(1.0) as u32;
    let mut pen = pen_x(text, x, w, size, align, spacing);
    let c = rgb(c);
    for ch in text.chars() {
        if ch != ' '
            && let Some(g) = glyphs::glyph(ch, px_size, bold)
        {
            let gx = (pen * s).round() as i32 - g.origin_x;
            let gy = (baseline * s).round() as i32 - g.baseline;
            canvas.mask(gx, gy, g.w, &g.mask, c, strength);
        }
        pen += 0.6 * size + spacing;
    }
}

/// Text's glow: the text drawn into a layer of its own, blurred
/// (Gaussian, [`GLOW_RADIUS`]) and laid under at [`GLOW_STRENGTH`].
#[allow(clippy::too_many_arguments)]
fn glow_text(
    canvas: &mut Canvas,
    text: &str,
    x: f32,
    w: f32,
    size: f32,
    bold: bool,
    align: Align,
    spacing: f32,
    baseline: f32,
    c: u32,
    s: f32,
) {
    let mut layer = Canvas::new(canvas.w, canvas.h, false);
    // White coverage, so the layer's first channel is the text's alpha.
    draw_text(
        &mut layer, text, x, w, size, bold, align, spacing, baseline, 0xFFFFFF, s, 1.0,
    );
    let mut alpha: Vec<f32> = layer.px.iter().map(|p| p[0] / 255.0).collect();
    blur(&mut alpha, canvas.w, canvas.h, GLOW_RADIUS * s / 2.0);
    let c = rgb(c);
    for (i, a) in alpha.iter().enumerate() {
        canvas.blend(i % canvas.w, i / canvas.w, c, a * GLOW_STRENGTH);
    }
}

/// A separable Gaussian blur of `sigma` pixels.
fn blur(values: &mut [f32], w: usize, h: usize, sigma: f32) {
    if sigma <= 0.0 || w == 0 || h == 0 {
        return;
    }
    let r = (sigma * 3.0).ceil() as i32;
    let kernel: Vec<f32> = (-r..=r)
        .map(|i| (-(i * i) as f32 / (2.0 * sigma * sigma)).exp())
        .collect();
    let sum: f32 = kernel.iter().sum();
    let kernel: Vec<f32> = kernel.iter().map(|k| k / sum).collect();
    let mut tmp = vec![0.0f32; values.len()];
    for y in 0..h {
        for x in 0..w {
            let mut acc = 0.0;
            for (k, weight) in kernel.iter().enumerate() {
                let sx = x as i32 + k as i32 - r;
                if sx >= 0 && (sx as usize) < w {
                    acc += values[y * w + sx as usize] * weight;
                }
            }
            tmp[y * w + x] = acc;
        }
    }
    for y in 0..h {
        for x in 0..w {
            let mut acc = 0.0;
            for (k, weight) in kernel.iter().enumerate() {
                let sy = y as i32 + k as i32 - r;
                if sy >= 0 && (sy as usize) < h {
                    acc += tmp[sy as usize * w + x] * weight;
                }
            }
            values[y * w + x] = acc;
        }
    }
}

/// JetBrains Mono's glyphs through GDI, cached by character, pixel size
/// and weight.
mod glyphs {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, OnceLock};

    /// A glyph's coverage mask: `w` pixels wide, and where in it the pen
    /// stands (`origin_x`) and the baseline lies (`baseline`).
    pub(super) struct Glyph {
        pub(super) w: usize,
        pub(super) mask: Vec<u8>,
        pub(super) origin_x: i32,
        pub(super) baseline: i32,
    }

    type Cache = HashMap<(char, u32, bool), Option<Arc<Glyph>>>;

    pub(super) fn glyph(c: char, px: u32, bold: bool) -> Option<Arc<Glyph>> {
        static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
        let mut cache = CACHE
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        cache
            .entry((c, px, bold))
            .or_insert_with(|| draw(c, px, bold).map(Arc::new))
            .clone()
    }

    #[cfg(not(windows))]
    fn draw(_c: char, _px: u32, _bold: bool) -> Option<Glyph> {
        None
    }

    #[cfg(windows)]
    fn draw(c: char, px: u32, bold: bool) -> Option<Glyph> {
        gdi::draw(c, px, bold)
    }

    #[cfg(windows)]
    mod gdi {
        use std::ffi::c_void;
        use std::sync::OnceLock;

        use super::Glyph;

        #[repr(C)]
        struct BitmapInfoHeader {
            size: u32,
            width: i32,
            height: i32,
            planes: u16,
            bit_count: u16,
            compression: u32,
            size_image: u32,
            x_pels_per_meter: i32,
            y_pels_per_meter: i32,
            clr_used: u32,
            clr_important: u32,
        }

        #[repr(C)]
        struct BitmapInfo {
            header: BitmapInfoHeader,
            colors: [u32; 1],
        }

        #[link(name = "gdi32")]
        unsafe extern "system" {
            fn AddFontMemResourceEx(
                data: *const c_void,
                size: u32,
                reserved: *mut c_void,
                fonts: *mut u32,
            ) -> *mut c_void;
            fn CreateCompatibleDC(hdc: *mut c_void) -> *mut c_void;
            fn DeleteDC(hdc: *mut c_void) -> i32;
            fn CreateDIBSection(
                hdc: *mut c_void,
                info: *const BitmapInfo,
                usage: u32,
                bits: *mut *mut c_void,
                section: *mut c_void,
                offset: u32,
            ) -> *mut c_void;
            fn SelectObject(hdc: *mut c_void, object: *mut c_void) -> *mut c_void;
            fn DeleteObject(object: *mut c_void) -> i32;
            #[allow(clippy::too_many_arguments)]
            fn CreateFontW(
                height: i32,
                width: i32,
                escapement: i32,
                orientation: i32,
                weight: i32,
                italic: u32,
                underline: u32,
                strikeout: u32,
                charset: u32,
                out_precision: u32,
                clip_precision: u32,
                quality: u32,
                pitch_and_family: u32,
                face: *const u16,
            ) -> *mut c_void;
            fn SetBkMode(hdc: *mut c_void, mode: i32) -> i32;
            fn SetTextColor(hdc: *mut c_void, color: u32) -> u32;
            fn SetTextAlign(hdc: *mut c_void, align: u32) -> u32;
            fn TextOutW(hdc: *mut c_void, x: i32, y: i32, text: *const u16, count: i32) -> i32;
            fn GdiFlush() -> i32;
        }

        const TRANSPARENT: i32 = 1;
        const ANTIALIASED_QUALITY: u32 = 4;
        const TA_BASELINE: u32 = 24;
        const FW_NORMAL: i32 = 400;
        const FW_BOLD: i32 = 700;
        const OUT_TT_ONLY_PRECIS: u32 = 7;

        static REGULAR: &[u8] = include_bytes!("../../assets/fonts/JetBrainsMono-Regular.ttf");
        static BOLD: &[u8] = include_bytes!("../../assets/fonts/JetBrainsMono-Bold.ttf");

        /// The face to ask GDI for: JetBrains Mono once both files are
        /// added to the process's private fonts, else Consolas (also
        /// 0.6 em a character).
        fn face() -> &'static [u16] {
            static FACE: OnceLock<Vec<u16>> = OnceLock::new();
            FACE.get_or_init(|| {
                let mut added = true;
                for data in [REGULAR, BOLD] {
                    let mut fonts = 0u32;
                    // SAFETY: the bytes live for the process; GDI copies them.
                    let handle = unsafe {
                        AddFontMemResourceEx(
                            data.as_ptr().cast(),
                            data.len() as u32,
                            std::ptr::null_mut(),
                            &mut fonts,
                        )
                    };
                    added &= !handle.is_null() && fonts > 0;
                }
                if !added {
                    tracing::warn!(
                        "stats panel: JetBrains Mono could not be added; Consolas is used"
                    );
                }
                let name = if added { "JetBrains Mono" } else { "Consolas" };
                name.encode_utf16().chain([0]).collect()
            })
        }

        pub(super) fn draw(c: char, px: u32, bold: bool) -> Option<Glyph> {
            let w = (px as usize * 6 / 5).max(4) + 4;
            let h = (px as usize * 8 / 5).max(4) + 4;
            let origin_x = 2;
            let baseline = (px as f32 * 1.1).round() as i32 + 2;
            let mut units = [0u16; 2];
            let text = c.encode_utf16(&mut units);
            // SAFETY: self-owned DC, bitmap and font, released before
            // returning; the bitmap's bits are read while selected and
            // flushed.
            unsafe {
                let dc = CreateCompatibleDC(std::ptr::null_mut());
                if dc.is_null() {
                    return None;
                }
                let info = BitmapInfo {
                    header: BitmapInfoHeader {
                        size: size_of::<BitmapInfoHeader>() as u32,
                        width: w as i32,
                        height: -(h as i32),
                        planes: 1,
                        bit_count: 32,
                        compression: 0,
                        size_image: 0,
                        x_pels_per_meter: 0,
                        y_pels_per_meter: 0,
                        clr_used: 0,
                        clr_important: 0,
                    },
                    colors: [0],
                };
                let mut bits: *mut c_void = std::ptr::null_mut();
                let bitmap = CreateDIBSection(dc, &info, 0, &mut bits, std::ptr::null_mut(), 0);
                if bitmap.is_null() || bits.is_null() {
                    DeleteDC(dc);
                    return None;
                }
                std::ptr::write_bytes(bits.cast::<u8>(), 0, w * h * 4);
                let old_bitmap = SelectObject(dc, bitmap);
                let weight = if bold { FW_BOLD } else { FW_NORMAL };
                let font = CreateFontW(
                    -(px as i32),
                    0,
                    0,
                    0,
                    weight,
                    0,
                    0,
                    0,
                    1,
                    OUT_TT_ONLY_PRECIS,
                    0,
                    ANTIALIASED_QUALITY,
                    0,
                    face().as_ptr(),
                );
                let old_font = if font.is_null() {
                    std::ptr::null_mut()
                } else {
                    SelectObject(dc, font)
                };
                SetBkMode(dc, TRANSPARENT);
                SetTextColor(dc, 0x00FF_FFFF);
                SetTextAlign(dc, TA_BASELINE);
                TextOutW(dc, origin_x, baseline, text.as_ptr(), text.len() as i32);
                GdiFlush();
                let pixels = std::slice::from_raw_parts(bits.cast::<u8>(), w * h * 4);
                // Blue, green, red, unused: green is the coverage.
                let mask: Vec<u8> = pixels.chunks_exact(4).map(|p| p[1]).collect();
                if !old_font.is_null() {
                    SelectObject(dc, old_font);
                }
                if !font.is_null() {
                    DeleteObject(font);
                }
                SelectObject(dc, old_bitmap);
                DeleteObject(bitmap);
                DeleteDC(dc);
                Some(Glyph {
                    w,
                    mask,
                    origin_x,
                    baseline,
                })
            }
        }
    }
}

/// Draws `text` in the segment font with its first glyph's left edge at `x`
/// and its cap's top at `y`, strokes `stroke` wide with round ends.
#[allow(clippy::too_many_arguments)]
fn seg_text(canvas: &mut Canvas, text: &str, x: f32, y: f32, unit: f32, stroke: f32, c: u32, s: f32) {
    let mut pen = x;
    for ch in text.chars() {
        let Some(&(_, width, polys)) = super::vivid_spec::SEG_GLYPHS.iter().find(|g| g.0 == ch) else {
            pen += (4.0 + super::vivid_spec::SEG_GAP) * unit;
            continue;
        };
        for poly in polys {
            let at = |p: &(f32, f32)| ((pen + p.0 * unit) * s, (y + p.1 * unit) * s);
            match poly.len() {
                0 => {}
                1 => stroke_segment(canvas, at(&poly[0]), at(&poly[0]), stroke * s / 2.0, c),
                _ => {
                    for pair in poly.windows(2) {
                        stroke_segment(canvas, at(&pair[0]), at(&pair[1]), stroke * s / 2.0, c);
                    }
                }
            }
        }
        pen += (width + super::vivid_spec::SEG_GAP) * unit;
    }
}

/// A segment from `a` to `b` in pixels, `half` wide on each side, each
/// pixel by how far its centre lies inside.
fn stroke_segment(canvas: &mut Canvas, a: (f32, f32), b: (f32, f32), half: f32, c: u32) {
    let colour = rgb(c);
    let x0 = (a.0.min(b.0) - half - 1.0).floor().max(0.0) as usize;
    let y0 = (a.1.min(b.1) - half - 1.0).floor().max(0.0) as usize;
    let x1 = ((a.0.max(b.0) + half + 1.0).ceil() as usize).min(canvas.w);
    let y1 = ((a.1.max(b.1) + half + 1.0).ceil() as usize).min(canvas.h);
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len2 = dx * dx + dy * dy;
    for py in y0..y1 {
        for px in x0..x1 {
            let (cx, cy) = (px as f32 + 0.5, py as f32 + 0.5);
            let t = if len2 > 0.0 { (((cx - a.0) * dx + (cy - a.1) * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
            let (nx, ny) = (a.0 + t * dx - cx, a.1 + t * dy - cy);
            let d = (nx * nx + ny * ny).sqrt();
            let cover = (half + 0.5 - d).clamp(0.0, 1.0);
            if cover > 0.0 {
                // Overlapping strokes keep the strongest cover, not the sum.
                let p = &mut canvas.px[py * canvas.w + px];
                let target = colour;
                let now = (0..3).map(|i| if target[i] != 0.0 { p[i] / target[i] } else { 1.0 }).fold(1.0f32, f32::min);
                if cover > now {
                    canvas.blend(px, py, colour, (cover - now) / (1.0 - now).max(f32::MIN_POSITIVE));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Drawing, Size, Values, fit, raster, text_width};

    #[test]
    fn coverage_tracks_foreground_even_when_the_paint_is_black() {
        let mut drawing = Drawing {
            size: Size::Mini,
            values: Values {
                bars: vec![("spark_bars", vec![20.0], None)],
                ..Values::default()
            },
        };
        let picture = raster(&drawing, 1.0, true);
        let coverage = picture.coverage.unwrap();
        let at = |x, y| coverage[y * picture.width as usize + x];
        assert_eq!(at(0, 0), 255);
        assert_eq!(at(2, 2), 0);
        assert_eq!(at(8, 16), 255);
        drawing.values.bars.clear();
        let without_bars = raster(&drawing, 1.0, true).coverage.unwrap();
        assert!(without_bars.iter().zip(&coverage).any(|(&before, &after)| before == 0 && after == 255));

        let mut canvas = super::Canvas::new(2, 1, true);
        canvas.fill(0.0, 0.0, 0.5, 1.0, 0);
        assert_eq!(canvas.coverage.unwrap(), [255, 0]);
    }

    #[test]
    fn widths_are_six_tenths_of_an_em_a_character() {
        assert_eq!(text_width("FPS", 10.0, 0.0), 18.0);
        assert_eq!(text_width("FPS", 10.0, 1.5), 21.0);
        assert_eq!(text_width("", 10.0, 1.5), 0.0);
    }

    #[test]
    fn long_text_is_cut_with_dots() {
        assert_eq!(fit("FSR Quality", 66.0, 10.0, 0.0), "FSR Quality");
        assert_eq!(fit("FSR Quality", 42.0, 10.0, 0.0), "FSR...");
    }

    /// Writes each size at 1x and 2x as BMP files into `VIVID_PANEL_OUT`,
    /// with made-up meters, bars and strips, to set beside the design's
    /// reference pictures (`docs/panel-v2/reference`).
    #[test]
    #[ignore = "writes pictures for a look by eye"]
    fn pictures_for_the_reference() {
        let Ok(dir) = std::env::var("VIVID_PANEL_OUT") else {
            return;
        };
        let mut values = Values::default();
        for id in [
            "gpu_cells",
            "cpu_cells",
            "cpu_game_cells",
            "cpu_pc_cells",
            "vram_cells",
            "ram_cells",
        ] {
            values.meters.push((id, 0.8, super::colour::STEP3));
        }
        let ft: Vec<f32> = (0..52)
            .map(|i| 55.0 + (i % 7) as f32 * 4.0 + if i % 13 == 5 { 30.0 } else { 0.0 })
            .collect();
        for id in ["frametime_bars", "spark_bars"] {
            values.bars.push((id, ft.clone(), None));
        }
        let hist: Vec<f32> = (0..40).map(|i| if i < 8 { 50.0 } else { 16.0 }).collect();
        for id in ["h_fps_bars", "h_cpu_bars", "h_ram_bars", "h_vram_bars"] {
            values.bars.push((id, hist.clone(), Some(60.0)));
        }
        let strip = (0..22)
            .map(|i| {
                Some(if i % 6 == 3 {
                    super::colour::STEP4
                } else {
                    super::colour::STEP3
                })
            })
            .collect();
        values.strips.push(("second_strip", strip));
        for (size, name) in [
            (Size::Mini, "mini"),
            (Size::Standard, "standard"),
            (Size::Expanded, "expanded"),
        ] {
            for scale in [1u32, 2] {
                let p = raster(
                    &Drawing {
                        size,
                        values: values.clone(),
                    },
                    scale as f32,
                    false,
                );
                let path = std::path::Path::new(&dir).join(format!("{name}@{scale}x.bmp"));
                std::fs::write(path, bmp(&p)).expect("written");
            }
            // Each section hidden in turn (the F1 menu's panel sections).
            for part in 0..5 {
                let mut cut = values.clone();
                cut.cut = crate::overlay::perf::v2::cut_bands(size, |p| p != part);
                let p = raster(&Drawing { size, values: cut }, 1.0, false);
                let path = std::path::Path::new(&dir).join(format!("{name}-without-{part}.bmp"));
                std::fs::write(path, bmp(&p)).expect("written");
            }
        }
    }

    fn bmp(p: &super::Picture) -> Vec<u8> {
        let row = (p.width as usize * 3).next_multiple_of(4);
        let size = 54 + row * p.height as usize;
        let mut out = Vec::with_capacity(size);
        out.extend_from_slice(b"BM");
        out.extend_from_slice(&(size as u32).to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&54u32.to_le_bytes());
        out.extend_from_slice(&40u32.to_le_bytes());
        out.extend_from_slice(&(p.width as i32).to_le_bytes());
        out.extend_from_slice(&(-(p.height as i32)).to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&24u16.to_le_bytes());
        out.extend_from_slice(&[0; 24]);
        for y in 0..p.height as usize {
            let start = out.len();
            for x in 0..p.width as usize {
                let [r, g, b] = p.pixels[y * p.width as usize + x];
                out.extend_from_slice(&[b, g, r]);
            }
            out.resize(start + row, 0);
        }
        out
    }

    #[test]
    fn every_size_draws_at_its_scaled_size() {
        for (size, w, h) in [
            (Size::Mini, 300, 40),
            (Size::Standard, 264, 412),
            (Size::Expanded, 288, 692),
        ] {
            let d = Drawing {
                size,
                values: Values::default(),
            };
            let p = raster(&d, 1.0, false);
            assert_eq!((p.width, p.height), (w, h));
            let p = raster(&d, 1.5, false);
            assert_eq!((p.width, p.height), (w * 3 / 2, h * 3 / 2));
        }
    }
}
