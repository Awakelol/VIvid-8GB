//! Smooth (anti-aliased) CPU drawing for the stats panel and the settings menu.
//!
//! A surface is a list of elements in 1x layout pixels (720p = 1x, see `spec.rs`). `Picture` holds
//! a copy of a surface's elements that the panel fills in with live values, and `paint` draws it at
//! any scale into straight-alpha `0xAARRGGBB` pixels:
//! panel background and border, then the glow of every element marked `glow` (its own colour,
//! Gaussian blur, 55 %), then the elements themselves in order. Shapes use coverage-based smoothing;
//! text uses the bundled Inter and JetBrains Mono outlines at sub-pixel positions.

use ab_glyph::{Font as _, FontRef, GlyphId, PxScale, ScaleFont as _, point};
use std::sync::OnceLock;

use super::spec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Font {
    Regular,
    Medium,
    SemiBold,
    Mono,
    MonoBold,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Align {
    Left,
    Right,
    Center,
}

pub(crate) struct Dots {
    pub colour: u32,
    pub radius: f32,
    pub sample: &'static [usize],
}

pub(crate) enum Shape {
    Text {
        text: &'static str,
        font: Font,
        size: f32,
        align: Align,
        spacing: f32,
        baseline: f32,
    },
    Box {
        radius: f32,
        border: Option<u32>,
    },
    Line {
        x2: f32,
        y2: f32,
        width: f32,
        dash: Option<[f32; 2]>,
    },
    Graph {
        line_width: f32,
        low: f32,
        high: f32,
        background: Option<u32>,
        dots: Option<Dots>,
        sample: &'static [f32],
    },
    Triangle,
}

pub(crate) struct Element {
    pub id: &'static str,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub colour: u32,
    pub glow: bool,
    pub shape: Shape,
}

pub(crate) struct Surface {
    pub name: &'static str,
    pub width: f32,
    pub height: f32,
    pub radius: f32,
    pub background: u32,
    pub opacity: f32,
    pub border: u32,
    pub border_width: f32,
    pub elements: &'static [Element],
}

impl Surface {
    pub(crate) fn element(&self, id: &str) -> &'static Element {
        self.elements
            .iter()
            .find(|e| e.id == id)
            .unwrap_or_else(|| panic!("{} has no element {id}", self.name))
    }
}

/// One element with its live values.
#[derive(Clone, Debug)]
pub(crate) enum Kind {
    Text {
        text: String,
        font: Font,
        size: f32,
        align: Align,
        spacing: f32,
        baseline: f32,
    },
    Box {
        radius: f32,
        border: Option<u32>,
    },
    Line {
        x2: f32,
        y2: f32,
        width: f32,
        dash: Option<[f32; 2]>,
    },
    Graph {
        line_width: f32,
        low: f32,
        high: f32,
        background: Option<u32>,
        points: Vec<f32>,
        /// Where each point sits across the graph (0 = left edge, 1 = right edge); empty = evenly.
        at: Vec<f32>,
        dots: Option<(u32, f32, Vec<usize>)>,
    },
    Triangle,
}

#[derive(Clone, Debug)]
pub(crate) struct Item {
    pub id: &'static str,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub colour: u32,
    pub glow: bool,
    pub visible: bool,
    pub kind: Kind,
}

impl Item {
    pub(crate) fn from(e: &'static Element) -> Self {
        let kind = match &e.shape {
            &Shape::Text {
                text,
                font,
                size,
                align,
                spacing,
                baseline,
            } => Kind::Text {
                text: text.into(),
                font,
                size,
                align,
                spacing,
                baseline,
            },
            &Shape::Box { radius, border } => Kind::Box { radius, border },
            &Shape::Line {
                x2,
                y2,
                width,
                dash,
            } => Kind::Line {
                x2,
                y2,
                width,
                dash,
            },
            Shape::Graph {
                line_width,
                low,
                high,
                background,
                dots,
                sample,
            } => Kind::Graph {
                line_width: *line_width,
                low: *low,
                high: *high,
                background: *background,
                points: sample.to_vec(),
                at: Vec::new(),
                dots: dots
                    .as_ref()
                    .map(|d| (d.colour, d.radius, d.sample.to_vec())),
            },
            Shape::Triangle => Kind::Triangle,
        };
        Self {
            id: e.id,
            x: e.x,
            y: e.y,
            w: e.w,
            h: e.h,
            colour: e.colour,
            glow: e.glow,
            visible: true,
            kind,
        }
    }

    /// Move the element (and a line's end, and a text's baseline) down by `dy`.
    pub(crate) fn shift(&mut self, dy: f32) {
        self.y += dy;
        match &mut self.kind {
            Kind::Text { baseline, .. } => *baseline += dy,
            Kind::Line { y2, .. } => *y2 += dy,
            _ => (),
        }
    }
}

/// A surface with its live values, ready to paint.
#[derive(Clone, Debug)]
pub(crate) struct Picture {
    pub width: f32,
    pub height: f32,
    pub radius: f32,
    pub background: u32,
    pub opacity: f32,
    pub border: u32,
    pub border_width: f32,
    pub items: Vec<Item>,
}

impl Picture {
    pub(crate) fn new(surface: &'static Surface) -> Self {
        Self {
            width: surface.width,
            height: surface.height,
            radius: surface.radius,
            background: surface.background,
            opacity: surface.opacity,
            border: surface.border,
            border_width: surface.border_width,
            items: surface.elements.iter().map(Item::from).collect(),
        }
    }

    pub(crate) fn item(&mut self, id: &str) -> &mut Item {
        let index = self.items.iter().position(|i| i.id == id);
        debug_assert!(index.is_some(), "no element {id}");
        &mut self.items[index.unwrap_or(0)]
    }

    pub(crate) fn has(&self, id: &str) -> bool {
        self.items.iter().any(|i| i.id == id)
    }

    /// Set a text element's string and colour.
    pub(crate) fn text(&mut self, id: &str, value: impl Into<String>, colour: u32) {
        let item = self.item(id);
        item.colour = colour;
        if let Kind::Text { text, .. } = &mut item.kind {
            *text = value.into();
        }
    }

    pub(crate) fn colour(&mut self, id: &str, colour: u32) {
        self.item(id).colour = colour;
    }

    pub(crate) fn hide(&mut self, id: &str) {
        self.item(id).visible = false;
    }

    /// Set a graph's points (NaN = no point), their places across it (empty = evenly) and its dots.
    pub(crate) fn graph(
        &mut self,
        id: &str,
        values: Vec<f32>,
        places: Vec<f32>,
        marks: Vec<usize>,
        colour: u32,
    ) {
        let item = self.item(id);
        item.colour = colour;
        if let Kind::Graph {
            points, at, dots, ..
        } = &mut item.kind
        {
            *points = values;
            *at = places;
            if let Some((_, _, sample)) = dots {
                *sample = marks;
            }
        }
    }

    /// The bitmap size at `scale` (pixels per 1x layout pixel).
    pub(crate) fn size(&self, scale: f32) -> (u32, u32) {
        (
            (self.width * scale).ceil() as u32,
            (self.height * scale).ceil() as u32,
        )
    }

    pub(crate) fn paint(&self, scale: f32) -> Vec<u32> {
        let (w, h) = self.size(scale);
        let mut canvas = Canvas::new(w as usize, h as usize);
        let mut glow = None;
        for item in self.items.iter().filter(|i| i.visible) {
            let Some(mask) = mask(item, scale, (w as usize, h as usize)) else {
                continue;
            };
            for (mask, colour) in mask {
                canvas.content.over(&mask, colour, 1.0);
                if item.glow {
                    glow.get_or_insert_with(|| Layer::new(w as usize, h as usize))
                        .over(&mask, colour, 1.0);
                }
            }
        }
        canvas.finish(self, scale, glow)
    }
}

// ---------- fonts ----------

struct Fonts([FontRef<'static>; 5]);

fn fonts() -> &'static Fonts {
    static FONTS: OnceLock<Fonts> = OnceLock::new();
    FONTS.get_or_init(|| {
        let load = |bytes: &'static [u8]| FontRef::try_from_slice(bytes).expect("bundled font");
        Fonts([
            load(include_bytes!(
                "../../../../../assets/fonts/Inter-Regular.ttf"
            )),
            load(include_bytes!(
                "../../../../../assets/fonts/Inter-Medium.ttf"
            )),
            load(include_bytes!(
                "../../../../../assets/fonts/Inter-SemiBold.ttf"
            )),
            load(include_bytes!(
                "../../../../../assets/fonts/JetBrainsMono-Regular.ttf"
            )),
            load(include_bytes!(
                "../../../../../assets/fonts/JetBrainsMono-Bold.ttf"
            )),
        ])
    })
}

impl Fonts {
    fn face(&self, font: Font) -> &FontRef<'static> {
        &self.0[font as usize]
    }

    /// The face that has `c`: the requested one, else the other family.
    fn pick(&self, font: Font, c: char) -> (&FontRef<'static>, GlyphId) {
        let face = self.face(font);
        let id = face.glyph_id(c);
        if id.0 != 0 {
            return (face, id);
        }
        let other = match font {
            Font::Mono | Font::MonoBold => self.face(Font::Regular),
            _ => self.face(Font::Mono),
        };
        let other_id = other.glyph_id(c);
        if other_id.0 != 0 {
            (other, other_id)
        } else {
            (face, id)
        }
    }
}

fn px_scale(face: &FontRef<'static>, em: f32) -> PxScale {
    let units = face.units_per_em().unwrap_or(1000.0);
    PxScale::from(em * face.height_unscaled() / units)
}

/// The reference renderer asks for whole-pixel font sizes at 4x.
fn em(size: f32, scale: f32) -> f32 {
    ((size * scale * 4.0).round() / 4.0).max(0.25)
}

/// Width of `text` at 1x: the sum of advances plus the spacing between characters.
pub(crate) fn measure(text: &str, font: Font, size: f32, spacing: f32) -> f32 {
    width(text, font, size, spacing, 1.0)
}

fn width(text: &str, font: Font, size: f32, spacing: f32, scale: f32) -> f32 {
    let fonts = fonts();
    let em = em(size, scale);
    let mut total = 0.0;
    let mut count = 0usize;
    for c in text.chars() {
        let (face, id) = fonts.pick(font, c);
        total += face.as_scaled(px_scale(face, em)).h_advance(id);
        count += 1;
    }
    total + spacing * scale * count.saturating_sub(1) as f32
}

/// Fit `value` in `room` 1x pixels: try each candidate in order, then cut the last with "...".
pub(crate) fn fit(candidates: &[&str], room: f32, font: Font, size: f32, spacing: f32) -> String {
    for value in candidates {
        if measure(value, font, size, spacing) <= room + 0.01 {
            return (*value).into();
        }
    }
    let last: Vec<char> = candidates.last().copied().unwrap_or("").chars().collect();
    for keep in (0..last.len()).rev() {
        let cut: String = last[..keep]
            .iter()
            .collect::<String>()
            .trim_end()
            .to_owned()
            + "...";
        if measure(&cut, font, size, spacing) <= room + 0.01 {
            return cut;
        }
    }
    String::new()
}

// ---------- coverage masks ----------

/// Coverage (0..1) over a pixel rectangle of the canvas.
struct Mask {
    x0: i32,
    y0: i32,
    w: usize,
    h: usize,
    data: Vec<f32>,
}

impl Mask {
    fn new(bounds: [f32; 4], limit: (usize, usize)) -> Option<Self> {
        let x0 = (bounds[0].floor() as i32 - 1).max(0);
        let y0 = (bounds[1].floor() as i32 - 1).max(0);
        let x1 = (bounds[2].ceil() as i32 + 1).min(limit.0 as i32);
        let y1 = (bounds[3].ceil() as i32 + 1).min(limit.1 as i32);
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        let (w, h) = ((x1 - x0) as usize, (y1 - y0) as usize);
        Some(Self {
            x0,
            y0,
            w,
            h,
            data: vec![0.0; w * h],
        })
    }

    /// Raise coverage with `f(px, py)` evaluated at every pixel centre.
    fn cover(&mut self, f: impl Fn(f32, f32) -> f32) {
        for row in 0..self.h {
            let py = (self.y0 + row as i32) as f32 + 0.5;
            for col in 0..self.w {
                let px = (self.x0 + col as i32) as f32 + 0.5;
                let c = f(px, py);
                let cell = &mut self.data[row * self.w + col];
                if c > *cell {
                    *cell = c.min(1.0);
                }
            }
        }
    }

    fn put(&mut self, x: i32, y: i32, c: f32) {
        let (col, row) = (x - self.x0, y - self.y0);
        if col >= 0 && row >= 0 && (col as usize) < self.w && (row as usize) < self.h {
            let cell = &mut self.data[row as usize * self.w + col as usize];
            *cell = (*cell + c).min(1.0);
        }
    }
}

fn smooth(distance: f32) -> f32 {
    (0.5 - distance).clamp(0.0, 1.0)
}

fn round_rect_distance(px: f32, py: f32, r: [f32; 4], radius: f32) -> f32 {
    let (cx, cy) = ((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0);
    let (hx, hy) = ((r[2] - r[0]) / 2.0, (r[3] - r[1]) / 2.0);
    let radius = radius.min(hx).min(hy).max(0.0);
    let qx = (px - cx).abs() - hx + radius;
    let qy = (py - cy).abs() - hy + radius;
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    outside + qx.max(qy).min(0.0) - radius
}

fn segment_distance(px: f32, py: f32, a: (f32, f32), b: (f32, f32)) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let length = dx * dx + dy * dy;
    let t = if length > 0.0 {
        (((px - a.0) * dx + (py - a.1) * dy) / length).clamp(0.0, 1.0)
    } else {
        0.0
    };
    ((px - a.0 - t * dx).powi(2) + (py - a.1 - t * dy).powi(2)).sqrt()
}

fn mask(item: &Item, s: f32, limit: (usize, usize)) -> Option<Vec<(Mask, u32)>> {
    let mut out = Vec::new();
    match &item.kind {
        &Kind::Box { radius, border } => {
            let r = [
                item.x * s,
                item.y * s,
                (item.x + item.w) * s,
                (item.y + item.h) * s,
            ];
            let mut fill = Mask::new(r, limit)?;
            let inset = if border.is_some() { s } else { 0.0 };
            fill.cover(|px, py| smooth(round_rect_distance(px, py, r, radius * s) + inset));
            if let Some(border) = border {
                let mut edge = Mask::new(r, limit)?;
                edge.cover(|px, py| smooth(round_rect_distance(px, py, r, radius * s)));
                out.push((edge, border));
            }
            out.push((fill, item.colour));
        }
        &Kind::Line {
            x2,
            y2,
            width,
            dash,
        } => {
            let width = width * s;
            let (mut a, mut b) = ((item.x * s, item.y * s), (x2 * s, y2 * s));
            // A line sits on the pixel row (column) that starts at its coordinate.
            if a.1 == b.1 {
                a.1 += width / 2.0;
                b.1 += width / 2.0;
            }
            if a.0 == b.0 {
                a.0 += width / 2.0;
                b.0 += width / 2.0;
            }
            let length = ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt();
            let mut pieces = vec![(0.0, 1.0)];
            if let Some([on, off]) = dash {
                pieces.clear();
                let total = length / s;
                let mut at = 0.0;
                while at < total {
                    pieces.push((at / total, (at + on).min(total) / total));
                    at += on + off;
                }
            }
            let bounds = [
                a.0.min(b.0) - width,
                a.1.min(b.1) - width,
                a.0.max(b.0) + width,
                a.1.max(b.1) + width,
            ];
            let mut m = Mask::new(bounds, limit)?;
            for (from, to) in pieces {
                let p = (a.0 + (b.0 - a.0) * from, a.1 + (b.1 - a.1) * from);
                let q = (a.0 + (b.0 - a.0) * to, a.1 + (b.1 - a.1) * to);
                m.cover(|px, py| smooth(butt_distance(px, py, p, q, width)));
            }
            out.push((m, item.colour));
        }
        Kind::Graph {
            line_width,
            low,
            high,
            background,
            points,
            at: places,
            dots,
        } => {
            if let Some(background) = *background {
                let r = [
                    item.x * s,
                    item.y * s,
                    (item.x + item.w) * s,
                    (item.y + item.h) * s,
                ];
                let mut m = Mask::new(r, limit)?;
                m.cover(|px, py| smooth(round_rect_distance(px, py, r, 0.0)));
                out.push((m, background));
            }
            let n = points.len().max(2);
            let at = |i: usize, v: f32| {
                let v = v.clamp(*low, *high);
                let along = places.get(i).copied().unwrap_or(i as f32 / (n - 1) as f32);
                let x = item.x + along * item.w;
                let y = item.y + item.h - (v - low) / (high - low) * item.h;
                (x * s, y * s)
            };
            let path: Vec<(f32, f32)> = points
                .iter()
                .enumerate()
                .filter(|(_, v)| v.is_finite())
                .map(|(i, &v)| at(i, v))
                .collect();
            let half = line_width * s / 2.0;
            let r = [
                item.x * s - half - 1.0,
                item.y * s - half - 1.0,
                (item.x + item.w) * s + half + 1.0,
                (item.y + item.h) * s + half + 1.0,
            ];
            if !path.is_empty() {
                let mut m = Mask::new(r, limit)?;
                if path.len() == 1 {
                    let p = path[0];
                    m.cover(|px, py| smooth(segment_distance(px, py, p, p) - half));
                }
                for pair in path.windows(2) {
                    let (p, q) = (pair[0], pair[1]);
                    let x0 = ((p.0.min(q.0) - half - 1.0).floor() as i32 - m.x0).max(0) as usize;
                    let x1 = (((p.0.max(q.0) + half + 1.0).ceil() as i32 - m.x0).max(0) as usize)
                        .min(m.w);
                    let y0 = ((p.1.min(q.1) - half - 1.0).floor() as i32 - m.y0).max(0) as usize;
                    let y1 = (((p.1.max(q.1) + half + 1.0).ceil() as i32 - m.y0).max(0) as usize)
                        .min(m.h);
                    for row in y0..y1 {
                        let py = (m.y0 + row as i32) as f32 + 0.5;
                        for col in x0..x1 {
                            let px = (m.x0 + col as i32) as f32 + 0.5;
                            let c = smooth(segment_distance(px, py, p, q) - half);
                            let cell = &mut m.data[row * m.w + col];
                            if c > *cell {
                                *cell = c;
                            }
                        }
                    }
                }
                out.push((m, item.colour));
            }
            if let Some((colour, radius, marks)) = dots {
                let radius = radius * s;
                let r = [r[0] - radius, r[1] - radius, r[2] + radius, r[3] + radius];
                let mut m = Mask::new(r, limit)?;
                for &i in marks {
                    if let Some(&v) = points.get(i).filter(|v| v.is_finite()) {
                        let c = at(i, v);
                        m.cover(|px, py| smooth(segment_distance(px, py, c, c) - radius));
                    }
                }
                out.push((m, *colour));
            }
        }
        Kind::Triangle => {
            let (x, y, w, h) = (item.x * s, item.y * s, item.w * s, item.h * s);
            let half = 1.6 * s / 2.0;
            let mut m = Mask::new([x - 2.0, y - 2.0, x + w + 2.0, y + h + 2.0], limit)?;
            let top = (x + w / 2.0, y + 1.5 * s);
            let right = (x + w - s, y + h - 1.5 * s);
            let left = (x + s, y + h - 1.5 * s);
            for (p, q) in [(top, right), (right, left), (left, top)] {
                m.cover(|px, py| smooth(segment_distance(px, py, p, q) - half));
            }
            let stem = ((x + w / 2.0, y + h * 0.40), (x + w / 2.0, y + h * 0.62));
            m.cover(|px, py| smooth(butt_distance(px, py, stem.0, stem.1, 1.6 * s)));
            let dot = (x + w / 2.0, y + h * 0.76);
            m.cover(|px, py| smooth(segment_distance(px, py, dot, dot) - 0.9 * s));
            out.push((m, item.colour));
        }
        Kind::Text {
            text,
            font,
            size,
            align,
            spacing,
            baseline,
        } => {
            if text.is_empty() {
                return Some(out);
            }
            let fonts = fonts();
            let em = em(*size, s);
            let total = width(text, *font, *size, *spacing, s);
            let (bx, bw) = (item.x * s, item.w * s);
            let mut pen = match align {
                Align::Left => bx,
                Align::Right => bx + bw - total,
                Align::Center => bx + (bw - total) / 2.0,
            };
            let base = baseline * s;
            let mut glyphs = Vec::new();
            for c in text.chars() {
                let (face, id) = fonts.pick(*font, c);
                let scale = px_scale(face, em);
                let advance = face.as_scaled(scale).h_advance(id);
                if let Some(outline) =
                    face.outline_glyph(id.with_scale_and_position(scale, point(pen, base)))
                {
                    glyphs.push(outline);
                }
                pen += advance + spacing * s;
            }
            if glyphs.is_empty() {
                return Some(out);
            }
            let bounds = glyphs.iter().fold(
                [f32::MAX, f32::MAX, f32::MIN, f32::MIN],
                |[a, b, c, d], g| {
                    let r = g.px_bounds();
                    [
                        a.min(r.min.x),
                        b.min(r.min.y),
                        c.max(r.max.x),
                        d.max(r.max.y),
                    ]
                },
            );
            let mut m = Mask::new(bounds, limit)?;
            for g in &glyphs {
                let r = g.px_bounds();
                let (gx, gy) = (r.min.x as i32, r.min.y as i32);
                g.draw(|x, y, c| m.put(gx + x as i32, gy + y as i32, c));
            }
            out.push((m, item.colour));
        }
    }
    Some(out)
}

/// Distance to a line of `width` with square ends, as the reference draws two-point lines.
fn butt_distance(px: f32, py: f32, a: (f32, f32), b: (f32, f32), width: f32) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let length = (dx * dx + dy * dy).sqrt();
    if length < 1e-4 {
        return f32::MAX;
    }
    let (ux, uy) = (dx / length, dy / length);
    let (rx, ry) = (px - a.0, py - a.1);
    let along = rx * ux + ry * uy;
    let across = (rx * -uy + ry * ux).abs();
    ((along - length / 2.0).abs() - length / 2.0).max(across - width / 2.0)
}

// ---------- layers ----------

/// Premultiplied RGBA, 0..1.
struct Layer {
    w: usize,
    h: usize,
    data: Vec<[f32; 4]>,
}

impl Layer {
    fn new(w: usize, h: usize) -> Self {
        Self {
            w,
            h,
            data: vec![[0.0; 4]; w * h],
        }
    }

    fn over(&mut self, mask: &Mask, colour: u32, strength: f32) {
        let rgb = [
            ((colour >> 16) & 255) as f32 / 255.0,
            ((colour >> 8) & 255) as f32 / 255.0,
            (colour & 255) as f32 / 255.0,
        ];
        for row in 0..mask.h {
            let y = mask.y0 as usize + row;
            if y >= self.h {
                break;
            }
            for col in 0..mask.w {
                let x = mask.x0 as usize + col;
                if x >= self.w {
                    break;
                }
                let a = mask.data[row * mask.w + col] * strength;
                if a <= 0.0 {
                    continue;
                }
                let p = &mut self.data[y * self.w + x];
                let keep = 1.0 - a;
                p[0] = rgb[0] * a + p[0] * keep;
                p[1] = rgb[1] * a + p[1] * keep;
                p[2] = rgb[2] * a + p[2] * keep;
                p[3] = a + p[3] * keep;
            }
        }
    }

    /// Gaussian blur of every channel on its own (as the reference renderer blurs its glow layer).
    fn blur(&mut self, sigma: f32) {
        if sigma <= 0.0 {
            return;
        }
        let reach = (sigma * 3.0).ceil() as isize;
        let kernel: Vec<f32> = (-reach..=reach)
            .map(|i| (-(i * i) as f32 / (2.0 * sigma * sigma)).exp())
            .collect();
        let total: f32 = kernel.iter().sum();
        let kernel: Vec<f32> = kernel.iter().map(|k| k / total).collect();
        let (w, h) = (self.w as isize, self.h as isize);
        let mut tmp = vec![[0.0f32; 4]; self.data.len()];
        for y in 0..h {
            for x in 0..w {
                let mut acc = [0.0f32; 4];
                for (k, weight) in kernel.iter().enumerate() {
                    let sx = x + k as isize - reach;
                    if sx < 0 || sx >= w {
                        continue;
                    }
                    let p = self.data[(y * w + sx) as usize];
                    for c in 0..4 {
                        acc[c] += p[c] * weight;
                    }
                }
                tmp[(y * w + x) as usize] = acc;
            }
        }
        for y in 0..h {
            for x in 0..w {
                let mut acc = [0.0f32; 4];
                for (k, weight) in kernel.iter().enumerate() {
                    let sy = y + k as isize - reach;
                    if sy < 0 || sy >= h {
                        continue;
                    }
                    let p = tmp[(sy * w + x) as usize];
                    for c in 0..4 {
                        acc[c] += p[c] * weight;
                    }
                }
                self.data[(y * w + x) as usize] = acc;
            }
        }
    }
}

struct Canvas {
    content: Layer,
}

impl Canvas {
    fn new(w: usize, h: usize) -> Self {
        Self {
            content: Layer::new(w, h),
        }
    }

    fn finish(self, picture: &Picture, s: f32, glow: Option<Layer>) -> Vec<u32> {
        let (w, h) = (self.content.w, self.content.h);
        let glow = glow.map(|mut g| {
            g.blur(spec::GLOW_RADIUS * s / 2.0);
            g
        });
        let panel = [0.0, 0.0, picture.width * s, picture.height * s];
        let radius = picture.radius * s;
        let border_width = picture.border_width * s;
        let unpack = |c: u32| {
            [
                ((c >> 16) & 255) as f32 / 255.0,
                ((c >> 8) & 255) as f32 / 255.0,
                (c & 255) as f32 / 255.0,
            ]
        };
        let (bg, edge) = (unpack(picture.background), unpack(picture.border));
        let mut out = vec![0u32; w * h];
        for y in 0..h {
            for x in 0..w {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let d = round_rect_distance(px, py, panel, radius);
                let outer = smooth(d);
                let inner = smooth(d + border_width);
                // Panel: background at its opacity, border opaque.
                let mut a = (outer - inner) + inner * picture.opacity;
                let mut c = [0.0f32; 3];
                for i in 0..3 {
                    c[i] = edge[i] * (outer - inner) + bg[i] * inner * picture.opacity;
                }
                // Glow: blurred colour used as a straight colour at 55 % of the blurred alpha.
                if let Some(g) = &glow {
                    let p = g.data[y * w + x];
                    let ga = (p[3] * spec::GLOW_STRENGTH).clamp(0.0, 1.0);
                    for i in 0..3 {
                        c[i] = p[i].min(1.0) * ga + c[i] * (1.0 - ga);
                    }
                    a = ga + a * (1.0 - ga);
                }
                // Content.
                let p = self.content.data[y * w + x];
                for i in 0..3 {
                    c[i] = p[i] + c[i] * (1.0 - p[3]);
                }
                a = p[3] + a * (1.0 - p[3]);
                if a <= 0.0 {
                    continue;
                }
                let byte = |v: f32| ((v / a).clamp(0.0, 1.0) * 255.0).round() as u32;
                out[y * w + x] = (((a.clamp(0.0, 1.0) * 255.0).round() as u32) << 24)
                    | (byte(c[0]) << 16)
                    | (byte(c[1]) << 8)
                    | byte(c[2]);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_surface_paints_at_720p_and_1440p() {
        for surface in [
            &spec::MINI,
            &spec::STANDARD,
            &spec::EXPANDED,
            &spec::SETTINGS_STATS_PANEL_PAGE,
            &spec::SETTINGS_TOOLS_PAGE,
        ] {
            for scale in [1.0, 2.0] {
                let picture = Picture::new(surface);
                let pixels = picture.paint(scale);
                let (w, h) = picture.size(scale);
                assert_eq!(pixels.len(), (w * h) as usize);
                assert!(pixels.iter().any(|&p| p >> 24 == 255));
                if let Ok(dir) = std::env::var("VIVID_PANEL_DUMP") {
                    let bytes: Vec<u8> = pixels
                        .iter()
                        .flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, (p >> 24) as u8])
                        .collect();
                    let name = format!("{dir}/{}@{}x_{w}x{h}.rgba", surface.name, scale as u32);
                    std::fs::write(name, bytes).unwrap();
                }
            }
        }
    }

    #[test]
    fn the_longest_sample_values_fit_their_boxes() {
        // Fixed and sample strings from the design fit at 1x (the design's own fit check).
        for surface in [&spec::MINI, &spec::STANDARD, &spec::EXPANDED] {
            for e in surface.elements {
                if let Shape::Text {
                    text,
                    font,
                    size,
                    spacing,
                    ..
                } = e.shape
                {
                    let w = measure(text, font, size, spacing);
                    assert!(
                        w <= e.w + 1.0,
                        "{}.{} is {w} wide in {}",
                        surface.name,
                        e.id,
                        e.w
                    );
                }
            }
        }
    }
}
