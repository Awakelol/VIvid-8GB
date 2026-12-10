//! `LARP_PLACE_LINE=report|<percent>` (off by default): the copies of title
//! memory that [`super::may_place`] leaves in the PC's memory, which shaders
//! then read over the bus.
//!
//! - unset, `0` or `off`: nothing here runs past one cached load per copy
//!   made or asked, and the line stays four fifths of the budget;
//! - `report`: a line every 5 s: the copies refused card placement (title
//!   buffers' copies of 1 MiB and more, `crate::shadow` `card_for`, and
//!   windows outside buffers, `window_mapped_for`) since the start and alive
//!   now, by why (the line, the copies' own cap, the runtime) and by class
//!   (who first asked for the copy: vertex and index buffers; constant
//!   views; shader-read buffers; ray tracing; other: indirect arguments,
//!   copies, fills); the draws and dispatches a frame that asked at least
//!   one such copy, and how many such copies (and MB) were asked a frame.
//!   Who asked is known in diagnostics builds only (`crate::askwhy`); in
//!   other builds every ask is one class and every ask counts for the draw
//!   (an upper bound). A binding that stands across draws without being
//!   asked again counts only at the draw that asked it.
//! - `<percent>` (50 to 99): the same, and [`super::may_place`] places while
//!   the use stays under that share of the budget instead of 80 %.
//!
//! Must be zero: looks at the system with the use over the budget, card
//! placements the runtime refused after `may_place` allowed them.
//!
//! The other tree's `LARP_PLACE_MOVE` (copies made again on the card once
//! there is room under the line) is not ported.
//!
//! From another tree (GPL-3.0).

use std::cell::Cell;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering::Relaxed};

use crate::askwhy::Ask;

/// What `LARP_PLACE_LINE` asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Report,
    /// The line in percent of the budget.
    Line(u64),
}

fn mode() -> Option<Mode> {
    static SET: OnceLock<Option<Mode>> = OnceLock::new();
    *SET.get_or_init(|| {
        let v = std::env::var("LARP_PLACE_LINE").unwrap_or_default();
        let mode = parse(&v);
        if let Some(mode) = mode {
            tracing::info!(
                "LARP_PLACE_LINE={}: {}; a line every 5 s",
                v.trim(),
                match mode {
                    Mode::Report => "report only (the placement line stays 80 % of the budget)".to_owned(),
                    Mode::Line(p) => format!(
                        "copies of title memory are placed on the card while the use stays under {p} % of the budget"
                    ),
                }
            );
        }
        mode
    })
}

fn parse(value: &str) -> Option<Mode> {
    let v = value.trim().to_ascii_lowercase();
    match v.as_str() {
        "" | "0" | "off" => None,
        "report" => Some(Mode::Report),
        n => match n.trim_end_matches('%').parse::<u64>() {
            Ok(p) if (50..=99).contains(&p) => Some(Mode::Line(p)),
            _ => {
                tracing::warn!(
                    "LARP_PLACE_LINE: {v:?} is not report or a percent of 50 to 99; off"
                );
                None
            }
        },
    }
}

/// Whether `LARP_PLACE_LINE` is set (report or a line).
#[inline]
pub(crate) fn on() -> bool {
    mode().is_some()
}

/// The placement line for `budget`: what [`super::may_place`] keeps the
/// use, with what it allowed since the look, at or under.
#[inline]
pub(crate) fn line_for(budget: u64) -> u64 {
    match mode() {
        Some(Mode::Line(p)) => budget / 100 * p,
        _ => budget / 10 * 8,
    }
}

// ---------------------------------------------------------------------------
// The mark each copy carries.

/// Why a copy is in the PC's memory: the line.
pub(crate) const WHY_LINE: u8 = 1;
/// The copies' own cap (`crate::shadow` `CARD_MOST`, `WINDOW_MAPPED_MOST`).
pub(crate) const WHY_CAP: u8 = 2;
/// The runtime refused the card buffer.
pub(crate) const WHY_RUNTIME: u8 = 3;

/// Classes by who first asked (module comment); [`ANY`] where the build
/// does not know who asked; [`NOT_ASKED`] until the first ask.
const CLASSES: usize = 7;
const CLASS_WORDS: [&str; CLASSES] = [
    "vertex/index",
    "constants",
    "shader-read buffers",
    "ray tracing",
    "other",
    "asked (who not known in this build)",
    "not asked yet",
];
#[cfg(not(feature = "diagnostics"))]
const ANY: u8 = 5;
const NOT_ASKED: u8 = 6;

/// The class of an ask, and whether it is a draw's or a dispatch's binding
/// (not a copy, a fill or the structure builder's input).
#[cfg(feature = "diagnostics")]
fn class_of(ask: Ask) -> (u8, bool) {
    use crate::askwhy::Who;
    let who = ask.who();
    let class = match who {
        Who::Vertex | Who::Index => 0,
        Who::RootCbv | Who::TableCbv => 1,
        Who::RootSrvSized
        | Who::RootSrv
        | Who::RootUav
        | Who::TableSrv
        | Who::TableUav
        | Who::TableOther
        | Who::HeapViews => 2,
        Who::RtRange | Who::RtWhole => 3,
        Who::Indirect | Who::CopySource | Who::CopyDest | Who::Fill => 4,
    };
    let binds = !matches!(
        who,
        Who::CopySource | Who::CopyDest | Who::Fill | Who::RtRange
    );
    (class, binds)
}

/// Outside diagnostics builds who asked is not known: one class, and every
/// ask counts for the draw.
#[cfg(not(feature = "diagnostics"))]
fn class_of(_ask: Ask) -> (u8, bool) {
    (ANY, true)
}

/// A copy's mark: whether it was refused card placement, and what it was
/// asked for since. All zero for every copy with the switch off.
pub(crate) struct Mark {
    why: AtomicU8,
    class: AtomicU8,
    bytes: AtomicU64,
    /// The frame it was last asked in, plus one (0: never).
    frame: AtomicU64,
}

impl Mark {
    pub(crate) const fn new() -> Mark {
        Mark {
            why: AtomicU8::new(0),
            class: AtomicU8::new(NOT_ASKED),
            bytes: AtomicU64::new(0),
            frame: AtomicU64::new(0),
        }
    }

    /// The copy of `bytes` was refused card placement for `why` (0: it was
    /// not). Counted with the switch on only.
    pub(crate) fn refused(&self, why: u8, bytes: u64) {
        if why == 0 || !on() {
            return;
        }
        self.bytes.store(bytes, Relaxed);
        self.why.store(why, Relaxed);
        add(&REFUSED[usize::from(why - 1)], bytes);
        add(&LIVE[usize::from(NOT_ASKED)], bytes);
    }

    /// An ask for the copy (`Shadow::refresh` and its kin).
    #[inline]
    pub(crate) fn asked(&self, ask: Ask) {
        if self.why.load(Relaxed) != 0 {
            self.asked_marked(ask);
        }
    }

    fn asked_marked(&self, ask: Ask) {
        let bytes = self.bytes.load(Relaxed);
        let (class, binds) = class_of(ask);
        if self
            .class
            .compare_exchange(NOT_ASKED, class, Relaxed, Relaxed)
            .is_ok()
        {
            sub(&LIVE[usize::from(NOT_ASKED)], bytes);
            add(&LIVE[usize::from(class)], bytes);
            add(&ASKED[usize::from(class)], bytes);
        }
        if binds {
            HIT.set(true);
        }
        let frame = crate::frame::current() + 1;
        if self.frame.swap(frame, Relaxed) != frame {
            let class = self.class.load(Relaxed);
            add(&BOUND[usize::from(class)], bytes);
        }
    }
}

impl Default for Mark {
    fn default() -> Mark {
        Mark::new()
    }
}

impl Drop for Mark {
    fn drop(&mut self) {
        if *self.why.get_mut() != 0 {
            sub(
                &LIVE[usize::from(*self.class.get_mut())],
                *self.bytes.get_mut(),
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Counts.

/// A count and its bytes.
type Pair = [AtomicU64; 2];

fn add(p: &Pair, bytes: u64) {
    p[0].fetch_add(1, Relaxed);
    p[1].fetch_add(bytes, Relaxed);
}

fn sub(p: &Pair, bytes: u64) {
    p[0].fetch_sub(1, Relaxed);
    p[1].fetch_sub(bytes, Relaxed);
}

fn get(p: &Pair) -> [u64; 2] {
    [p[0].load(Relaxed), p[1].load(Relaxed)]
}

#[allow(clippy::declare_interior_mutable_const)]
const PAIR: Pair = [AtomicU64::new(0), AtomicU64::new(0)];

/// Since the start: refused, by why.
static REFUSED: [Pair; 3] = [PAIR; 3];
/// Alive now, by class.
static LIVE: [Pair; CLASSES] = [PAIR; CLASSES];
/// Since the start, by the class of their first ask.
static ASKED: [Pair; CLASSES] = [PAIR; CLASSES];
/// Since the start: copies asked in a frame (each once a frame), by class.
static BOUND: [Pair; CLASSES] = [PAIR; CLASSES];
/// Since the start: draws and dispatches, and those that asked a refused copy.
static DRAWS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
/// Must be zero: looks with the use over the budget (and the most over,
/// bytes), placements refused by the runtime.
static OVER: AtomicU64 = AtomicU64::new(0);
static OVER_MOST: AtomicU64 = AtomicU64::new(0);
static RUNTIME: AtomicU64 = AtomicU64::new(0);
static REPORTS: AtomicU64 = AtomicU64::new(0);

thread_local! {
    /// The recording thread asked a refused copy for a binding since its last draw.
    static HIT: Cell<bool> = const { Cell::new(false) };
    /// The thread's draws and hit draws not yet added to [`DRAWS`].
    static LOCAL_DRAWS: Cell<(u32, u32)> = const { Cell::new((0, 0)) };
}

/// Draws a recording thread counts before it adds them to [`DRAWS`] (no
/// shared atomic at every draw; the figures lag by at most this per thread).
const DRAWS_BATCH: u32 = 64;

/// A draw, mesh dispatch or dispatch was recorded (`crate::draw`), its
/// bindings set.
#[inline]
pub(crate) fn drawn() {
    if on() {
        let hit = u32::from(HIT.replace(false));
        let (n, h) = LOCAL_DRAWS.get();
        let (n, h) = (n + 1, h + hit);
        if n >= DRAWS_BATCH || hit != 0 {
            DRAWS[0].fetch_add(u64::from(n), Relaxed);
            DRAWS[1].fetch_add(u64::from(h), Relaxed);
            LOCAL_DRAWS.set((0, 0));
        } else {
            LOCAL_DRAWS.set((n, h));
        }
    }
}

/// The runtime refused a card buffer `may_place` allowed.
pub(crate) fn runtime_refused() {
    if on() {
        RUNTIME.fetch_add(1, Relaxed);
    }
}

/// A look at the system gave `f` (`super::look`, once a frame).
pub(crate) fn looked(f: &super::Figures) {
    if on() && f.used > f.budget {
        OVER.fetch_add(1, Relaxed);
        OVER_MOST.fetch_max(f.used - f.budget, Relaxed);
    }
}

// ---------------------------------------------------------------------------
// The line.

/// The line, every 5 reports (about 5 s), since the last.
pub(crate) fn report() {
    const N: usize = 4 + 2 * CLASSES;
    static LAST: std::sync::Mutex<([u64; N], u64)> = std::sync::Mutex::new(([0; N], 0));
    let Some(mode) = mode() else { return };
    if REPORTS.fetch_add(1, Relaxed) + 1 < 5 {
        return;
    }
    REPORTS.store(0, Relaxed);
    let mb = |b: u64| b >> 20;
    let frame = crate::frame::current();
    let mut now = [0u64; N];
    now[0] = DRAWS[0].load(Relaxed);
    now[1] = DRAWS[1].load(Relaxed);
    for (c, p) in BOUND.iter().enumerate() {
        let [n, b] = get(p);
        now[2] += n;
        now[3] += b;
        now[4 + 2 * c] = n;
        now[5 + 2 * c] = b;
    }
    let (before, frames) = {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        let before = *last;
        *last = (now, frame);
        (before.0, frame.saturating_sub(before.1).max(1))
    };
    let d: [u64; N] = std::array::from_fn(|i| now[i].saturating_sub(before[i]));
    let per = |v: u64| v as f64 / frames as f64;
    let budget = super::figures().map_or(String::from("no figures from the system"), |f| {
        format!(
            "the line {} MB ({}), budget {}, in use {}, target {}, reserve {}, kept textures {} MB",
            mb(line_for(f.budget)),
            match mode {
                Mode::Report => "80 % of the budget, today's".to_owned(),
                Mode::Line(p) => format!("{p} % of the budget"),
            },
            mb(f.budget),
            mb(f.used),
            mb(f.target()),
            mb(f.reserve()),
            mb(crate::mips::kept_bytes()),
        )
    });
    let classes = |pairs: &[Pair; CLASSES]| {
        (0..CLASSES)
            .map(|c| {
                let [n, b] = get(&pairs[c]);
                format!("{} {n} ({} MB)", CLASS_WORDS[c], mb(b))
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let bound_classes = (0..CLASSES - 1)
        .map(|c| {
            format!(
                "{} {:.1} ({:.1} MB)",
                CLASS_WORDS[c],
                per(d[4 + 2 * c]),
                per(d[5 + 2 * c]) / (1 << 20) as f64
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    let [line_n, line_b] = get(&REFUSED[0]);
    let [cap_n, cap_b] = get(&REFUSED[1]);
    let [rt_n, rt_b] = get(&REFUSED[2]);
    tracing::info!(
        "card placement (LARP_PLACE_LINE{}): {budget}; copies left in the PC's memory since the start: by the line \
         {line_n} ({} MB), by the copies' cap {cap_n} ({} MB), by the runtime {rt_n} ({} MB); by the class of their \
         first ask: {}; alive now: {}; a frame over {frames} frames: {:.1} of {:.1} draws and dispatches asked a copy \
         in the PC's memory, {:.1} such copies asked ({:.1} MB; by class: {bound_classes}); must be zero: looks with \
         the use over the budget {} (most over {} MB), placements refused by the runtime {}",
        match mode {
            Mode::Report => "=report".to_owned(),
            Mode::Line(p) => format!("={p}"),
        },
        mb(line_b),
        mb(cap_b),
        mb(rt_b),
        classes(&ASKED),
        classes(&LIVE),
        per(d[1]),
        per(d[0]),
        per(d[2]),
        per(d[3]) / (1 << 20) as f64,
        OVER.load(Relaxed),
        mb(OVER_MOST.load(Relaxed)),
        RUNTIME.load(Relaxed),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn place_line_is_off_unless_asked() {
        assert_eq!(parse(""), None);
        assert_eq!(parse("0"), None);
        assert_eq!(parse("off"), None);
        assert_eq!(parse("on"), None);
        assert_eq!(parse("49"), None);
        assert_eq!(parse("100"), None);
        assert_eq!(parse(" report "), Some(Mode::Report));
        assert_eq!(parse("70"), Some(Mode::Line(70)));
        assert_eq!(parse("90%"), Some(Mode::Line(90)));
    }
}
