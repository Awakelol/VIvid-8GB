//! `LARP_RT_FAST_TRACE` (off by default): the flags the host's ray-tracing
//! structures are built with.
//!
//! - unset or `0`: the title's flags, nothing counted;
//! - `report`: the title's flags, the builds counted by kind;
//! - `1`: `PREFER_FAST_TRACE` in place of `PREFER_FAST_BUILD` on top levels
//!   and on bottom levels built without `ALLOW_UPDATE` (never refitted);
//! - `all`: the same on every build.
//!
//! The two preferences exclude each other; every other flag is the title's.
//! The flags are changed in `crate::rt`'s `host_inputs`, which the prebuild
//! (the sizes the title is told) and the build both take, so the sizes fit
//! the build. An update keeps its build's flags: the choice reads only the
//! level and `ALLOW_UPDATE`, which a structure's build and its updates
//! share. Same geometry, same picture; traces through a structure built
//! for tracing are faster, and its build may take longer.
//!
//! A line every 30 reports counts the builds by kind and those built with
//! changed flags.
//!
//! From another tree (GPL-3.0).

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

const OFF: u8 = 0;
const REPORT: u8 = 1;
const ONE: u8 = 2;
const ALL: u8 = 3;

const ALLOW_UPDATE: u32 = 0x1;
const PREFER_FAST_TRACE: u32 = 0x4;
const PREFER_FAST_BUILD: u32 = 0x8;
const PERFORM_UPDATE: u32 = 0x20;

/// `LARP_RT_FAST_TRACE`, read once; said once when set.
#[inline]
fn mode() -> u8 {
    static MODE: OnceLock<u8> = OnceLock::new();
    *MODE.get_or_init(|| {
        let value = std::env::var("LARP_RT_FAST_TRACE").ok();
        let mode = parse(value.as_deref());
        if mode != OFF {
            let what = match mode {
                REPORT => "the title's flags, builds counted",
                ONE => "PREFER_FAST_TRACE on top levels and on bottom levels built without ALLOW_UPDATE",
                _ => "PREFER_FAST_TRACE on every build",
            };
            tracing::info!("host ray tracing: LARP_RT_FAST_TRACE={}: {what}", value.as_deref().unwrap_or("").trim());
        }
        mode
    })
}

fn parse(value: Option<&str>) -> u8 {
    match value.map(str::trim) {
        None | Some("" | "0") => OFF,
        Some("report") => REPORT,
        Some("1") => ONE,
        Some("all") => ALL,
        Some(other) => {
            tracing::warn!(
                value = other,
                "LARP_RT_FAST_TRACE: 0, report, 1 or all; anything else is off"
            );
            OFF
        }
    }
}

/// `flags` (the title's) under `mode`.
fn fast_trace_flags(mode: u8, top: bool, flags: u32) -> u32 {
    let on = match mode {
        ONE => top || flags & ALLOW_UPDATE == 0,
        ALL => true,
        _ => false,
    };
    if on {
        flags & !PREFER_FAST_BUILD | PREFER_FAST_TRACE
    } else {
        flags
    }
}

/// The flags the host builds a structure of level `top` with, which the
/// title asked `flags` of (prebuild and build alike).
#[inline]
pub(crate) fn flags(top: bool, flags: u32) -> u32 {
    match mode() {
        OFF | REPORT => flags,
        m => fast_trace_flags(m, top, flags),
    }
}

/// Builds by kind: top full, top update, bottom refittable full, bottom
/// never-refitted full, bottom update.
static BUILDS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
/// Builds whose flags the switch changed.
static CHANGED: AtomicU64 = AtomicU64::new(0);
static REPORTS: AtomicU64 = AtomicU64::new(0);
static FRAMES: AtomicU64 = AtomicU64::new(0);

/// A build (or update) on the host of a structure of level `top` with the
/// title's `flags`.
#[inline]
pub(crate) fn built(top: bool, flags: u32) {
    let mode = mode();
    if mode == OFF {
        return;
    }
    let kind = match (top, flags & PERFORM_UPDATE != 0, flags & ALLOW_UPDATE != 0) {
        (true, false, _) => 0,
        (true, true, _) => 1,
        (false, false, true) => 2,
        (false, false, false) => 3,
        (false, true, _) => 4,
    };
    BUILDS[kind].fetch_add(1, Relaxed);
    if fast_trace_flags(mode, top, flags) != flags {
        CHANGED.fetch_add(1, Relaxed);
    }
}

/// The line, every 30 reports.
pub(crate) fn report(frames: f64) {
    if mode() == OFF {
        return;
    }
    FRAMES.fetch_add(frames as u64, Relaxed);
    if REPORTS.fetch_add(1, Relaxed) + 1 < 30 {
        return;
    }
    REPORTS.store(0, Relaxed);
    let frames = FRAMES.swap(0, Relaxed).max(1) as f64;
    let b = BUILDS
        .each_ref()
        .map(|n| n.swap(0, Relaxed) as f64 / frames);
    let changed = CHANGED.swap(0, Relaxed) as f64 / frames;
    tracing::info!(
        "host ray tracing (LARP_RT_FAST_TRACE), per frame over {frames} frames: builds {:.2} (top levels {:.2} full, \
         {:.2} updates; bottom levels {:.2} full refittable, {:.2} full never refitted, {:.2} updates); built with \
         PREFER_FAST_TRACE by the switch {changed:.2}",
        b.iter().sum::<f64>(),
        b[0],
        b[1],
        b[2],
        b[3],
        b[4],
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_trace_is_off_unless_asked() {
        assert_eq!(parse(None), OFF);
        assert_eq!(parse(Some("0")), OFF);
        assert_eq!(parse(Some("on")), OFF);
        assert_eq!(parse(Some("report")), REPORT);
        assert_eq!(parse(Some(" 1 ")), ONE);
        assert_eq!(parse(Some("all")), ALL);
    }

    #[test]
    fn fast_trace_replaces_fast_build_where_asked() {
        let fast_build = PREFER_FAST_BUILD | 0x2;
        // Off and report: the title's flags.
        assert_eq!(fast_trace_flags(OFF, true, fast_build), fast_build);
        assert_eq!(fast_trace_flags(REPORT, true, fast_build), fast_build);
        // 1: top levels and never-refitted bottom levels.
        assert_eq!(
            fast_trace_flags(ONE, true, fast_build),
            PREFER_FAST_TRACE | 0x2
        );
        assert_eq!(
            fast_trace_flags(ONE, false, fast_build),
            PREFER_FAST_TRACE | 0x2
        );
        let refittable = fast_build | ALLOW_UPDATE;
        assert_eq!(fast_trace_flags(ONE, false, refittable), refittable);
        // An update keeps its build's choice.
        assert_eq!(
            fast_trace_flags(ONE, true, refittable | PERFORM_UPDATE),
            PREFER_FAST_TRACE | 0x2 | ALLOW_UPDATE | PERFORM_UPDATE
        );
        // all: every build.
        assert_eq!(
            fast_trace_flags(ALL, false, refittable),
            PREFER_FAST_TRACE | 0x2 | ALLOW_UPDATE
        );
    }
}
