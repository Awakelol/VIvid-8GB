//! Frame-paced clocks for title imports, enabled by `VICTORY_CLOCK_FLOOR_MS`.

use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use windows_sys::Win32::System::Performance::{
    QueryPerformanceCounter as host_qpc, QueryPerformanceFrequency,
};
use windows_sys::Win32::System::SystemInformation::{
    GetTickCount as host_tick_count, GetTickCount64 as host_tick_count64,
};

use crate::{HleModule, hle_export};

const RATE_SCALE: i64 = 1_000_000_000;
const DEFAULT_RATE: i64 = RATE_SCALE / 25;

#[derive(Clone, Copy)]
struct Settings {
    budget: Duration,
    rate: i64,
}

impl Settings {
    fn parse(floor_ms: &str, slow: Option<&str>) -> Option<Self> {
        let ms = floor_ms.trim().parse::<f64>().ok()?;
        let budget = Duration::try_from_secs_f64(ms / 1000.0).ok()?;
        if budget.is_zero() {
            return None;
        }
        let rate = slow
            .and_then(|s| s.trim().parse::<f64>().ok())
            .filter(|&rate| rate > 0.0 && rate <= 1.0)
            .map_or(DEFAULT_RATE, |rate| {
                ((rate * RATE_SCALE as f64).round() as i64).max(1)
            });
        Some(Self { budget, rate })
    }
}

static SETTINGS: LazyLock<Option<Settings>> = LazyLock::new(|| {
    let ms = victory_core::env::var("VICTORY_CLOCK_FLOOR_MS").ok()?;
    let slow = victory_core::env::var("VICTORY_CLOCK_SLOW").ok();
    Settings::parse(&ms, slow.as_deref())
});

struct Clock {
    frequency: i64,
    origin_qpc: i64,
    origin_ms: u64,
    last_real: i64,
    virtual_qpc: i64,
    frame: u64,
    budget: i64,
    budget_left: i64,
    rate: i64,
    remainder: i64,
}

impl Clock {
    fn new(settings: Settings, frequency: i64, now: i64, ms: u64, frame: u64) -> Self {
        let ticks = settings.budget.as_nanos().saturating_mul(frequency as u128) / 1_000_000_000;
        let budget = ticks.clamp(1, i64::MAX as u128) as i64;
        Self {
            frequency,
            origin_qpc: now,
            origin_ms: ms,
            last_real: now,
            virtual_qpc: now,
            frame,
            budget,
            budget_left: budget,
            rate: settings.rate,
            remainder: 0,
        }
    }

    fn advance(&mut self, now: i64, frame: u64) -> i64 {
        let now = now.max(self.last_real);
        let elapsed = now - self.last_real;
        self.last_real = now;
        // Attribute the interval since the last read to the frame observed now.
        if frame != self.frame {
            self.frame = frame;
            self.budget_left = self.budget;
        }
        let fast = elapsed.min(self.budget_left);
        self.budget_left -= fast;
        let slow = i128::from(elapsed - fast) * i128::from(self.rate) + i128::from(self.remainder);
        self.remainder = (slow % i128::from(RATE_SCALE)) as i64;
        self.virtual_qpc += fast + (slow / i128::from(RATE_SCALE)) as i64;
        self.virtual_qpc
    }

    fn tick_count(&self) -> u64 {
        let elapsed = i128::from(self.virtual_qpc - self.origin_qpc) * 1000;
        self.origin_ms + (elapsed / i128::from(self.frequency)) as u64
    }
}

fn read<T>(real: impl FnOnce() -> T, virtual_time: impl FnOnce(&Clock) -> T) -> T {
    static CLOCK: Mutex<Option<Clock>> = Mutex::new(None);
    let mut state = CLOCK.lock().unwrap_or_else(|err| err.into_inner());
    // Sample under the lock so concurrent readers cannot apply timestamps out of order.
    let frame = victory_gpu::frame::current();
    if frame == 0 {
        return real();
    }
    let mut now = 0;
    // SAFETY: Windows writes the counter into a valid local.
    let sampled = unsafe { host_qpc(&mut now) } != 0;
    if let Some(clock) = state.as_mut() {
        if sampled {
            clock.advance(now, frame);
        }
        return virtual_time(clock);
    }
    if !sampled {
        return real();
    }
    let mut frequency = 0;
    // SAFETY: valid output.
    if unsafe { QueryPerformanceFrequency(&mut frequency) } == 0 || frequency <= 0 {
        return real();
    }
    // SAFETY: the tick count takes no arguments.
    let ms = unsafe { host_tick_count64() };
    // Exports are registered only when SETTINGS is present.
    virtual_time(state.insert(Clock::new(SETTINGS.unwrap(), frequency, now, ms, frame)))
}

extern "system" fn QueryPerformanceCounter(out: *mut i64) -> i32 {
    if out.is_null() {
        return 0;
    }
    read(
        // SAFETY: the title supplies the output buffer.
        || unsafe { host_qpc(out) },
        |clock| {
            // SAFETY: the same output buffer is used for the virtual counter.
            unsafe { out.write_unaligned(clock.virtual_qpc) };
            1
        },
    )
}

extern "system" fn GetTickCount64() -> u64 {
    // SAFETY: the host call takes no arguments.
    read(|| unsafe { host_tick_count64() }, Clock::tick_count)
}

extern "system" fn GetTickCount() -> u32 {
    // SAFETY: the host call takes no arguments.
    read(
        || unsafe { host_tick_count() },
        |clock| clock.tick_count() as u32,
    )
}

pub(crate) fn module() -> Option<HleModule> {
    // The registry is initialized once. When off, the title binds directly to Windows.
    (*SETTINGS)?;
    Some(HleModule {
        name: "kernel clock",
        dlls: &[
            "kernel32.dll",
            "kernelbase.dll",
            "api-ms-win-core-profile-*",
            "api-ms-win-core-sysinfo-*",
        ],
        exports: vec![
            hle_export!(QueryPerformanceCounter),
            hle_export!(GetTickCount64),
            hle_export!(GetTickCount),
        ],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HleResolver;
    use victory_loader::{ImportResolver, Provenance, Resolution};
    use victory_pe::ImportSymbol;

    #[test]
    fn title_clock_imports_follow_switch() {
        const CHILD: &str = "VICTORY_TEST_CLOCK_FLOOR_CHILD";
        if let Ok(mode) = std::env::var(CHILD) {
            let resolver = HleResolver::default();
            let kernel32 = super::super::GetModuleHandleA(c"kernel32.dll".as_ptr().cast());
            assert!(!kernel32.is_null());
            for (dll, name) in [
                ("kernel32.dll", "QueryPerformanceCounter"),
                ("kernelbase.dll", "GetTickCount64"),
                ("kernel32.dll", "GetTickCount"),
                ("kernel32.dll", "QueryPerformanceFrequency"),
            ] {
                let symbol = ImportSymbol::Name {
                    hint: 0,
                    name: name.into(),
                };
                let Resolution::Found {
                    address,
                    provenance,
                } = resolver.resolve(dll, &symbol)
                else {
                    panic!("missing {dll}!{name}");
                };
                if mode == "on" && name != "QueryPerformanceFrequency" {
                    assert_eq!(provenance, Provenance::Hle);
                    assert_eq!(crate::registry::lookup(dll, name), Some(address));
                } else {
                    assert_eq!(provenance, Provenance::Host);
                    assert_eq!(crate::host::function(dll, name), Some(address));
                }
                if dll == "kernel32.dll" {
                    let name = std::ffi::CString::new(name).unwrap();
                    let dynamic = super::super::GetProcAddress(kernel32, name.as_ptr().cast());
                    assert_eq!(dynamic as usize, address);
                }
            }
            if mode == "on" {
                assert!(
                    crate::registry::lookup(
                        "api-ms-win-core-profile-l1-1-0.dll",
                        "QueryPerformanceCounter"
                    )
                    .is_some()
                );
                assert!(
                    crate::registry::lookup("api-ms-win-core-sysinfo-l1-2-0.dll", "GetTickCount64")
                        .is_some()
                );
                assert_eq!(victory_gpu::frame::current(), 0);
                let mut before = 0;
                let mut during = 0;
                let mut after = 0;
                // SAFETY: valid local outputs and a tick count with no arguments.
                unsafe {
                    assert_ne!(host_qpc(&mut before), 0);
                    assert_ne!(QueryPerformanceCounter(&mut during), 0);
                    assert_ne!(host_qpc(&mut after), 0);
                    assert!((before..=after).contains(&during));
                    let before = host_tick_count64();
                    let during = GetTickCount64();
                    assert!((before..=host_tick_count64()).contains(&during));
                }
            }
            return;
        }

        let (_, module) = module_path!().split_once("::").unwrap();
        let test = format!("{module}::title_clock_imports_follow_switch");
        for (floor, mode) in [(None, "off"), (Some("0"), "off"), (Some("125"), "on")] {
            let mut command = std::process::Command::new(std::env::current_exe().unwrap());
            command
                .args(["--exact", &test])
                .env(CHILD, mode)
                .env_remove("VICTORY_CLOCK_FLOOR_MS");
            if let Some(floor) = floor {
                command.env("VICTORY_CLOCK_FLOOR_MS", floor);
            }
            let output = command.output().unwrap();
            assert!(
                output.status.success(),
                "{floor:?}: {}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        }
    }

    #[test]
    fn frame_budget_and_fractional_ticks() {
        let settings = Settings::parse("125", None).unwrap();
        let mut clock = Clock::new(settings, 1000, 1000, 5000, 1);
        assert_eq!(clock.advance(1120, 1), 1120);
        assert_eq!(clock.advance(1150, 1), 1126);
        assert_eq!(clock.advance(1160, 1), 1126);
        assert_eq!(clock.advance(1160, 2), 1126);
        assert_eq!(clock.advance(1285, 2), 1251);
        assert_eq!(clock.advance(1300, 2), 1252);
        assert_eq!(clock.tick_count(), 5252);

        let settings = Settings::parse("125", Some("0.5")).unwrap();
        let mut clock = Clock::new(settings, 1000, 0, 0, 1);
        assert_eq!(clock.advance(175, 1), 150);
    }

    #[test]
    fn concurrent_reads_share_a_monotonic_clock() {
        let settings = Settings::parse("125", None).unwrap();
        let state = Mutex::new((Clock::new(settings, 1000, 0, 0, 1), 0));
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    for _ in 0..100 {
                        let (clock, now) = &mut *state.lock().unwrap();
                        let previous = clock.virtual_qpc;
                        let previous_ms = clock.tick_count();
                        *now += 25;
                        assert!(clock.advance(*now, 1 + (*now / 250) as u64) > previous);
                        assert!(clock.tick_count() > previous_ms);
                    }
                });
            }
        });
        let (mut clock, now) = state.into_inner().unwrap();
        let end = clock.virtual_qpc;
        assert!(end < now);
        assert_eq!(clock.advance(now - 1, clock.frame), end);
        assert_eq!(clock.advance(now + 1, clock.frame), end + 1);
    }
}
