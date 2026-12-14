//! The last session, read from logs\play.log the way the bench's scorer reads a run (scripts\score-run.py):
//! gameplay only (from the first frame with the world drawn, over 1000 draws), mean fps = frames / seconds,
//! 1 % low = 1000 / the 99th-percentile frame time rebuilt from each period's quantiles.
use serde::Serialize;
use std::path::Path;
use std::time::SystemTime;

pub type Stamp = (u64, SystemTime);

pub fn stamp(path: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

#[derive(Default)]
pub struct Cache {
    stamps: Option<(Stamp, Option<Stamp>)>,
    session: Option<Session>,
}

impl Cache {
    pub fn get(&mut self, path: &Path) -> Option<Session> {
        let stamps = stamp(path).map(|log| (log, stamp(&path.with_file_name("system.log"))));
        if stamps != self.stamps {
            self.session = stamps.and_then(|_| read(path));
            self.stamps = stamps;
        }
        self.session.clone()
    }
}

#[derive(Serialize, Clone)]
pub struct Session {
    pub fps: f64,
    pub low1: f64,
    pub played_minutes: f64,
    pub profile: Option<String>,
    pub device_lost: bool,
    /// Frame time (ms, the period's 99th percentile) in up to 60 steps over the session.
    pub bars: Vec<f64>,
    pub ended: Option<u64>,
}

struct Period {
    secs: f64,
    frames: u64,
    q: [f64; 5],
}

fn text_of(bytes: &[u8]) -> String {
    let utf16 = bytes.starts_with(&[0xFF, 0xFE]) || (bytes.len() > 3 && bytes[1] == 0 && bytes[3] == 0);
    let raw = if utf16 {
        let units: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    };
    // Colour codes out.
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.trim_start_matches('\u{feff}').chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            for d in chars.by_ref() {
                if d.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Seconds since the day began, from the ISO time a log line starts with.
fn seconds_of(line: &str) -> Option<f64> {
    if !line.as_bytes().get(..11).is_some_and(|t| {
        t[0..4].iter().all(u8::is_ascii_digit) && t[4] == b'-' && t[7] == b'-' && t[10] == b'T'
    }) {
        return None;
    }
    let t = line.get(11..26)?;
    let h: f64 = t.get(0..2)?.parse().ok()?;
    let m: f64 = t.get(3..5)?.parse().ok()?;
    let s: f64 = t.get(6..)?.trim_end_matches('Z').parse().ok()?;
    Some(h * 3600.0 + m * 60.0 + s)
}

fn number_after(line: &str, key: &str) -> Option<f64> {
    let rest = &line[line.find(key)? + key.len()..];
    let n: String = rest.trim_start().chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
    n.parse().ok()
}

impl Period {
    fn frame_time(&self, i: u64) -> f64 {
        let q = self.q;
        let pts = [(0.0, q[0]), (0.5, q[1]), (0.95, q[2]), (0.99, q[3]), (1.0, q[4])];
        let p = (i as f64 + 0.5) / self.frames as f64;
        pts.windows(2).find(|w| p <= w[1].0)
            .map_or(q[4], |w| w[0].1 + (w[1].1 - w[0].1) * (p - w[0].0) / (w[1].0 - w[0].0))
    }

    fn frames_at_or_below(&self, target: f64) -> u64 {
        let (mut lo, mut hi) = (0, self.frames);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if self.frame_time(mid) <= target {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo
    }
}

fn percentile99(periods: &[Period], frames: u64) -> f64 {
    let rank = ((frames - 1) as f64 * 0.99).round() as u64;
    let mut lo = periods.iter().map(|p| p.q[0]).fold(f64::INFINITY, f64::min);
    let mut hi = periods.iter().map(|p| p.q[4]).fold(0.0, f64::max);
    // Find the same rank as sorting all reconstructed frames, without allocating one value per frame.
    for _ in 0..52 {
        let mid = lo + (hi - lo) / 2.0;
        if mid == lo || mid == hi {
            break;
        }
        if periods.iter().map(|p| p.frames_at_or_below(mid)).sum::<u64>() > rank {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    hi
}

fn system_profile(text: &str) -> Option<String> {
    text.trim_start_matches('\u{feff}').lines()
        .find_map(|line| match line.trim().strip_prefix("console:")?.trim() {
            "Xbox Series S" => Some("Series S".into()),
            "Xbox Series X" => Some("Series X".into()),
            _ => None,
        })
}

fn read(path: &Path) -> Option<Session> {
    let bytes = std::fs::read(path).ok()?;
    let text = text_of(&bytes);
    let mut world_from = None;
    let mut effective_profile = None;
    let mut last_draws = 0u64;
    let mut prev: Option<f64> = None;
    let mut periods = Vec::new();
    let mut device_lost = false;
    let mut day = "";
    let mut day_offset = 0.0;
    for line in text.lines() {
        if let Some(date) = line.get(..10).filter(|_| seconds_of(line).is_some()) {
            if !day.is_empty() && date > day {
                day_offset += 86400.0;
            }
            day = date;
        }
        if let Some(console) = line.strip_prefix("console        ") {
            effective_profile = console.split_once(" (").and_then(|(name, _)| match name {
                "Xbox Series S" => Some("Series S".to_owned()),
                "Xbox Series X" => Some("Series X".to_owned()),
                _ => None,
            });
        }
        if line.contains("0x887A0005") || line.contains("0x887A0006")
            || line.contains("DXGI_ERROR_DEVICE_REMOVED") || line.contains("DXGI_ERROR_DEVICE_HUNG") {
            device_lost = true;
        }
        if line.contains(" draws/frame") && line.contains("host: ") {
            let draws = line
                .split(" draws/frame")
                .next()
                .and_then(|s| s.rsplit(|c: char| !c.is_ascii_digit()).next())
                .and_then(|d| d.parse().ok())
                .unwrap_or(0);
            last_draws = draws;
            if draws > 1000 && world_from.is_none() {
                world_from = seconds_of(line).map(|t| t + day_offset);
            }
            continue;
        }
        if !line.contains("times between presents over ") {
            continue;
        }
        let Some(t) = seconds_of(line) else { continue };
        let t = t + day_offset;
        let frames = number_after(line, "presents over ").unwrap_or(0.0) as u64;
        let q = [
            number_after(line, "shortest "),
            number_after(line, "median "),
            number_after(line, "95th percentile "),
            number_after(line, "99th "),
            number_after(line, "longest "),
        ];
        let before = prev.replace(t);
        let (Some(a), [Some(q0), Some(q1), Some(q2), Some(q3), Some(q4)]) = (before, q) else { continue };
        let Some(from) = world_from else { continue };
        if t <= from || last_draws <= 1000 {
            continue;
        }
        let secs = t - a.max(from);
        let q = [q0, q1, q2, q3, q4];
        if secs > 0.0 && frames > 0 && q4.is_finite() && q4 > 0.0 && q.windows(2).all(|pair| pair[0] <= pair[1]) {
            periods.push(Period { secs, frames, q });
        }
    }
    let secs: f64 = periods.iter().map(|p| p.secs).sum();
    let frames: u64 = periods.iter().try_fold(0u64, |total, p| total.checked_add(p.frames))?;
    if secs < 30.0 || frames == 0 {
        return None;
    }
    let p99 = percentile99(&periods, frames);
    let step = periods.len().div_ceil(60).max(1);
    let bars = periods.chunks(step).map(|c| c.iter().map(|p| p.q[3]).fold(0.0, f64::max)).collect();
    let system = std::fs::read_to_string(path.with_file_name("system.log")).unwrap_or_default();
    let profile = effective_profile.or_else(|| system_profile(&system));
    let ended = std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs());
    Some(Session {
        fps: frames as f64 / secs,
        low1: if p99 > 0.0 { 1000.0 / p99 } else { 0.0 },
        played_minutes: secs / 60.0,
        profile,
        device_lost,
        bars,
        ended,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_scripts_console_format() {
        assert_eq!(system_profile("\u{feff}console:  Xbox Series S\r\n").as_deref(), Some("Series S"));
        assert_eq!(system_profile("graphics: adapter\nconsole:  Xbox Series X").as_deref(), Some("Series X"));
        assert_eq!(system_profile("console: unknown"), None);
    }

    #[test]
    fn rank_matches_sorting_reconstructed_frames() {
        let periods = [
            Period { secs: 5.0, frames: 50, q: [4., 10., 12., 18., 25.] },
            Period { secs: 5.0, frames: 100, q: [5., 9., 15., 20., 30.] },
        ];
        let mut all: Vec<_> = periods.iter().flat_map(|p| (0..p.frames).map(|i| p.frame_time(i))).collect();
        all.sort_by(f64::total_cmp);
        assert!((percentile99(&periods, 150) - all[148]).abs() < 1e-10);
    }

    #[test]
    fn a_session_is_read_from_its_log() {
        let mut log = String::new();
        log.push_str("console        Xbox Series X (vivid.ini)\n");
        log.push_str("2026-12-11T05:00:00.000000Z  INFO larp_gpu::host: 30.0 fps, 33.3 ms/frame, 6000 draws/frame\n");
        for i in 0..40 {
            let s = 5 * i;
            log.push_str(&format!(
                "2026-12-11T05:{:02}:{:02}.000000Z  INFO larp_gpu::host: times between presents over 150 frames: shortest 30.0 ms, median 33.3, 95th percentile 36.0, 99th 40.0, longest 45.0; change from one to the next: median 1.0 ms; over 33.3 ms 75, over 50 ms 0 (0.0% of the frames)\n",
                (s / 60) + 0, s % 60 + 1
            ));
        }
        let dir = std::env::temp_dir().join(format!("vivid-launcher-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("play.log");
        let bytes: Vec<_> = std::iter::once(0xfeff).chain(log.encode_utf16())
            .flat_map(u16::to_le_bytes).collect();
        std::fs::write(&path, bytes).unwrap();
        let mut cache = Cache::default();
        let s = cache.get(&path).expect("a session");
        assert!((s.fps - 30.0).abs() < 0.5, "fps {}", s.fps);
        assert!(s.low1 > 24.0 && s.low1 < 26.0, "low {}", s.low1);
        assert!(!s.bars.is_empty());
        assert_eq!(s.profile.as_deref(), Some("Series X"));
        assert!(cache.get(&path).is_some());
        std::fs::write(&path, "").unwrap();
        assert!(cache.get(&path).is_none());
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir(&dir);
    }
}
