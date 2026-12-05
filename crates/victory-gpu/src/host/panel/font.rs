//! Privately loaded VT323 and the 5×7 fallback.

use std::ptr::null_mut;
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::Graphics::Gdi::*;

use super::{Layout, SCALE_UNIT, Scale, TextSize};
use crate::klbf_bench;

const FACE: &[u16] = &[
    b'V' as u16,
    b'T' as u16,
    b'3' as u16,
    b'2' as u16,
    b'3' as u16,
    0,
];
const VT323: &[u8] = include_bytes!("../../../../../assets/fonts/VT323-Regular.ttf");

pub(super) fn em(size: TextSize, scale: Scale) -> u32 {
    let denominator = 5 * SCALE_UNIT;
    (16 * size.fifths() * scale.0 + denominator / 2) / denominator
}

pub(super) fn loaded() -> bool {
    static LOADED: OnceLock<bool> = OnceLock::new();
    *LOADED.get_or_init(|| register(VT323))
}

pub(super) fn register(bytes: &[u8]) -> bool {
    let mut count = 0;
    // SAFETY: GDI copies the bytes during this call. The registered font
    // stays private to the process and Windows unloads it on exit.
    unsafe {
        !AddFontMemResourceEx(
            bytes.as_ptr().cast(),
            bytes.len() as u32,
            null_mut(),
            &raw mut count,
        )
        .is_null()
    }
}

/// Draw white glyphs into a DIB, then pack their coverage with each run's colour.
pub(super) fn gdi(layout: &Layout, scale: Scale, picture: &mut [u32]) -> bool {
    let (width, height) = layout.bitmap_size(scale);
    let len = (width * height) as usize;
    assert_eq!(picture.len(), len);
    // SAFETY: this call owns the DC, fonts and DIB. Read the DIB only
    // after GdiFlush, and destroy the DC before the objects selected into it.
    unsafe {
        let dc = CreateCompatibleDC(null_mut());
        if dc.is_null() {
            return false;
        }
        let fonts = [TextSize::Normal, TextSize::Fps].map(|size| {
            CreateFontW(
                -(em(size, scale) as i32),
                scale.pixels(size.advance()) as i32,
                0,
                0,
                FW_NORMAL as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_TT_ONLY_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32,
                if layout.pixel_sharp {
                    NONANTIALIASED_QUALITY as u32
                } else {
                    ANTIALIASED_QUALITY as u32
                },
                0,
                FACE.as_ptr(),
            )
        });
        let info = klbf_bench::dib_info(width as i32, height as i32);
        let mut bits = null_mut();
        let dib = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        let drawn = (|| {
            if dib.is_null() || bits.is_null() || SelectObject(dc, dib).is_null() {
                return false;
            }
            std::ptr::write_bytes(bits.cast::<u32>(), 0, len);
            // GDI can silently substitute a face. Verify both sizes before drawing.
            for &font in &fonts {
                let mut actual = [0; LF_FACESIZE as usize];
                if font.is_null()
                    || SelectObject(dc, font).is_null()
                    || GetTextFaceW(dc, actual.len() as i32, actual.as_mut_ptr()) <= 0
                    || !actual.starts_with(FACE)
                {
                    return false;
                }
            }
            if SetBkMode(dc, TRANSPARENT as i32) == 0
                || SetTextColor(dc, 0x00ff_ffff) == u32::MAX
                || SetTextAlign(dc, TA_LEFT | TA_BASELINE) == GDI_ERROR as u32
            {
                return false;
            }
            layout.text.iter().all(|text| {
                let font = match text.size {
                    TextSize::Normal => fonts[0],
                    TextSize::Fps => fonts[1],
                };
                if SelectObject(dc, font).is_null() {
                    return false;
                }
                let [left, top, right, bottom] = text.area.map(|p| scale.pixels(p) as i32);
                let rect = RECT {
                    left,
                    top,
                    right,
                    bottom,
                };
                // VT323's caps and descenders extend 560 and 160 units from
                // the baseline in its 1000-unit em. Centre that ink in the row.
                let baseline = (top + bottom + (em(text.size, scale) * 400 / 1000) as i32) / 2;
                let encoded: Vec<u16> = text.value.encode_utf16().collect();
                let mut advances = Vec::with_capacity(encoded.len());
                let mut position = text.area[0];
                let mut start = left;
                for c in text.value.chars() {
                    advances.extend(std::iter::repeat_n(0, c.len_utf16() - 1));
                    // Round each cell boundary so fractional advances do
                    // not accumulate a gap between runs.
                    position += text.size.advance();
                    let end = scale.pixels(position) as i32;
                    advances.push(end - start);
                    start = end;
                }
                ExtTextOutW(
                    dc,
                    left,
                    baseline,
                    ETO_CLIPPED,
                    &rect,
                    encoded.as_ptr(),
                    encoded.len() as u32,
                    advances.as_ptr(),
                ) != 0
            })
        })();
        let flushed = GdiFlush() != 0;
        if drawn && flushed {
            let pixels = std::slice::from_raw_parts(bits.cast::<u32>(), len);
            for text in &layout.text {
                let [left, top, right, bottom] = text.area.map(|p| scale.pixels(p));
                for y in top..bottom {
                    let range = (y * width + left) as usize..(y * width + right) as usize;
                    let shift = super::italic_shift(text.italic, bottom, y) as usize;
                    let target = (range.start + shift)..(range.end + shift);
                    for (dst, &src) in picture[target].iter_mut().zip(&pixels[range]) {
                        let coverage = (src >> 8) & 255;
                        if coverage != 0 {
                            *dst = (coverage << 24) | text.colour;
                        }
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
        drawn && flushed
    }
}

/// Seven rows of five dots, the leftmost the highest bit.
#[rustfmt::skip]
pub(super) const fn glyph(c: u8) -> [u8; 7] {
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
        b'\'' => [0b00100, 0b00100, 0b01000, 0, 0, 0, 0],
        b':' => [0, 0b00100, 0b00100, 0, 0b00100, 0b00100, 0],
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

fn blend(dst: &mut u32, colour: u32, coverage: u32) {
    if coverage == 0 {
        return;
    }
    let back = ((*dst >> 24) * (255 - coverage) + 127) / 255;
    let alpha = coverage + back;
    let mut result = alpha << 24;
    for shift in [0, 8, 16] {
        let front = (colour >> shift) & 255;
        let behind = (*dst >> shift) & 255;
        result |= ((front * coverage + behind * back + alpha / 2) / alpha) << shift;
    }
    *dst = result;
}
