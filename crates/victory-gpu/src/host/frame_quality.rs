//! Base-frame intervals ending in the last minute, and totals for the run.

use std::collections::VecDeque;
use std::io::Write;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const WINDOW: Duration = Duration::from_secs(60);
const REPORT_EVERY: Duration = Duration::from_secs(5);
const CAPACITY: usize = 65_536;
const BIN_US: u64 = 100;
const FINE_BINS: usize = 10_000;
const LONG_BINS: usize = 1024;
const BINS: usize = FINE_BINS + LONG_BINS;
const THRESHOLDS: [Duration; 3] = [
    Duration::from_millis(50),
    Duration::from_millis(100),
    Duration::from_millis(200),
];

#[derive(Clone, Copy, Default)]
struct Bin {
    count: u64,
    ms: f64,
}

struct Histogram {
    bins: Vec<Bin>,
    count: u64,
    over: [u64; 3],
}

impl Histogram {
    fn new() -> Self {
        Self {
            bins: vec![Bin::default(); BINS],
            count: 0,
            over: [0; 3],
        }
    }

    fn change(&mut self, elapsed: Duration, add: bool) {
        let units = elapsed.as_micros() / u128::from(BIN_US);
        // Keep 0.1 ms resolution through 1 s, and use progressively wider bins for stalls.
        let i = if units < FINE_BINS as u128 {
            units as usize
        } else {
            let long = units * 16 / FINE_BINS as u128;
            let shift = long.ilog2() - 4;
            let slot = (long >> shift) as usize - 16;
            FINE_BINS + (shift as usize * 16 + slot).min(LONG_BINS - 1)
        };
        let bin = &mut self.bins[i];
        let ms = elapsed.as_secs_f64() * 1000.0;
        if add {
            self.count += 1;
            bin.count += 1;
            bin.ms += ms;
        } else {
            self.count -= 1;
            bin.count -= 1;
            bin.ms = if bin.count == 0 { 0.0 } else { bin.ms - ms };
        }
        for (count, threshold) in self.over.iter_mut().zip(THRESHOLDS) {
            if elapsed > threshold {
                if add {
                    *count += 1;
                } else {
                    *count -= 1;
                }
            }
        }
    }

    fn summary(&self, longest: Duration) -> Summary {
        // Average the slowest ceil(N / divisor) samples, as in the benchmark.
        // When a rank falls within a bin, use that bin's mean.
        let mut tails = [self.count.div_ceil(100), self.count.div_ceil(1000)];
        let mut sums = [0.0; 2];
        let mut rank = self.count / 100;
        let mut p99 = None;
        for bin in self.bins.iter().rev().filter(|bin| bin.count != 0) {
            let mean = bin.ms / bin.count as f64;
            for (remaining, sum) in tails.iter_mut().zip(&mut sums) {
                let take = (*remaining).min(bin.count);
                *sum += if take == bin.count {
                    bin.ms
                } else {
                    take as f64 * mean
                };
                *remaining -= take;
            }
            if p99.is_none() {
                if rank < bin.count {
                    p99 = Some(mean);
                } else {
                    rank -= bin.count;
                }
            }
            if p99.is_some() && tails == [0; 2] {
                break;
            }
        }
        let longest = longest.as_secs_f64() * 1000.0;
        let fps = |count: u64, sum| {
            let sum = if count == 1 { longest } else { sum };
            if sum > 0.0 {
                1000.0 * count as f64 / sum
            } else {
                0.0
            }
        };
        Summary {
            count: self.count,
            low1: fps(self.count.div_ceil(100), sums[0]),
            low01: fps(self.count.div_ceil(1000), sums[1]),
            p99: if self.count < 100 {
                longest
            } else {
                p99.unwrap_or_default()
            },
            longest,
            over: self.over,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Summary {
    count: u64,
    low1: f64,
    low01: f64,
    p99: f64,
    longest: f64,
    over: [u64; 3],
}

struct Frames {
    last: Instant,
    reported: Instant,
    samples: VecDeque<(Instant, Duration)>,
    rolling: Histogram,
    run: Histogram,
    longest: Duration,
    latest: Summary,
    finished: bool,
}

impl Frames {
    fn new(now: Instant) -> Self {
        Self {
            last: now,
            reported: now,
            samples: VecDeque::with_capacity(CAPACITY),
            rolling: Histogram::new(),
            run: Histogram::new(),
            longest: Duration::ZERO,
            latest: Summary::default(),
            finished: false,
        }
    }

    fn record(&mut self, now: Instant) {
        let elapsed = now - self.last;
        self.last = now;
        while self
            .samples
            .front()
            .is_some_and(|&(end, _)| now - end >= WINDOW || self.samples.len() == CAPACITY)
        {
            if let Some((_, old)) = self.samples.pop_front() {
                self.rolling.change(old, false);
            }
        }
        self.samples.push_back((now, elapsed));
        self.rolling.change(elapsed, true);
        self.run.change(elapsed, true);
        self.longest = self.longest.max(elapsed);
    }

    fn rolling_summary(&self) -> Summary {
        let longest = self
            .samples
            .iter()
            .map(|&(_, elapsed)| elapsed)
            .max()
            .unwrap_or_default();
        self.rolling.summary(longest)
    }
}

static FRAMES: Mutex<Option<Frames>> = Mutex::new(None);

pub(super) fn present(now: Instant) {
    let mut state = FRAMES.lock().unwrap_or_else(|e| e.into_inner());
    let Some(frames) = state.as_mut() else {
        *state = Some(Frames::new(now));
        return;
    };
    if frames.finished {
        return;
    }
    frames.record(now);
    if now - frames.reported >= REPORT_EVERY {
        frames.reported = now;
        frames.latest = frames.rolling_summary();
        tracing::info!(target: "victory_gpu::host", "{}", line("last minute", frames.latest));
    }
}

pub(super) fn panel() -> Option<(f64, u64)> {
    let state = FRAMES.lock().unwrap_or_else(|e| e.into_inner());
    let latest = state.as_ref()?.latest;
    (latest.count != 0).then_some((latest.low01, latest.over[1]))
}

/// Logs the final base-frame statistics before the process exits.
pub fn log_run() {
    // Serialize the final line with periodic reports and any other exit caller.
    // Exit and GPU-failure paths must never wait: skip the line if the lock is
    // held (for instance by this very thread, failing inside a report).
    let mut state = match FRAMES.try_lock() {
        Ok(state) => state,
        Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => return,
    };
    if let Some(frames) = state.as_mut().filter(|frames| !frames.finished) {
        frames.finished = true;
        // Process termination can discard queued tracing output.
        let _ = writeln!(
            std::io::stderr().lock(),
            "victory_gpu::host: {}",
            line("whole run", frames.run.summary(frames.longest))
        );
    }
}

fn line(period: &str, s: Summary) -> impl std::fmt::Display {
    struct Line<'a>(&'a str, Summary);
    impl std::fmt::Display for Line<'_> {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            let Self(period, s) = self;
            let [over50, over100, over200] = s.over;
            write!(
                f,
                "base frame times, {period}: {} intervals, 1% low {:.2} fps, 0.1% low {:.2} fps, p99 {:.2} ms, longest {:.2} ms, frames over 50/100/200 ms: {over50}/{over100}/{over200}",
                s.count, s.low1, s.low01, s.p99, s.longest
            )
        }
    }
    Line(period, s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slow_tail_means_percentile_and_strict_thresholds() {
        let mut frames = Frames::new(Instant::now());
        for ms in [10; 995].into_iter().chain([50, 100, 200, 210, 240]) {
            frames.record(frames.last + Duration::from_millis(ms));
        }
        for s in [frames.rolling_summary(), frames.run.summary(frames.longest)] {
            assert_eq!(s.count, 1000);
            assert_eq!(s.low1, 10_000.0 / 850.0);
            assert_eq!(s.low01, 1000.0 / 240.0);
            assert_eq!(s.p99, 10.0);
            assert_eq!(s.longest, 240.0);
            assert_eq!(s.over, [4, 3, 2]);
        }
    }

    #[test]
    fn expires_at_sixty_seconds_without_losing_run_totals() {
        let mut frames = Frames::new(Instant::now());
        let first = frames.last + Duration::from_millis(250);
        frames.record(first);
        frames.record(first + WINDOW - Duration::from_millis(10));
        assert_eq!(frames.rolling_summary().count, 2);
        frames.record(first + WINDOW);
        let s = frames.rolling_summary();
        assert_eq!(s.count, 2);
        assert_eq!(s.over, [1; 3]);
        assert_eq!(s.longest, 59_990.0);
        assert_eq!(frames.run.summary(frames.longest).over, [2; 3]);
    }
}
