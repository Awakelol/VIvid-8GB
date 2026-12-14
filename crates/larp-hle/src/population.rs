//! Live scaling for the title's pedestrian and vehicle density getters.
// From another tree (GPL-3.0)

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard};

const STOCK: f32 = 1.0;

/// Effective crowd multiplier read by the title's getter detours.
pub static CROWD_SCALE: AtomicU32 = AtomicU32::new(STOCK.to_bits());
/// Effective traffic multiplier read by the title's getter detours.
pub static TRAFFIC_SCALE: AtomicU32 = AtomicU32::new(STOCK.to_bits());

struct Population {
    enabled: bool,
    crowd: f32,
    traffic: f32,
}

static STATE: Mutex<Population> = Mutex::new(Population {
    enabled: false,
    crowd: STOCK,
    traffic: STOCK,
});

fn state() -> MutexGuard<'static, Population> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn clamp_scale(scale: Option<f32>) -> f32 {
    match scale {
        Some(value) if value.is_finite() => value.clamp(0.0, STOCK),
        _ => STOCK,
    }
}

/// Publishes the requested startup values after all getter detours are installed.
pub fn enable() {
    let mut state = state();
    state.enabled = true;
    CROWD_SCALE.store(state.crowd.to_bits(), Ordering::Relaxed);
    TRAFFIC_SCALE.store(state.traffic.to_bits(), Ordering::Relaxed);
}

/// Updates the pedestrian spawn multiplier.
pub fn set_crowd(scale: Option<f32>) {
    let mut state = state();
    state.crowd = clamp_scale(scale);
    if state.enabled {
        CROWD_SCALE.store(state.crowd.to_bits(), Ordering::Relaxed);
    }
}

/// Updates the vehicle spawn multiplier.
pub fn set_traffic(scale: Option<f32>) {
    let mut state = state();
    state.traffic = clamp_scale(scale);
    if state.enabled {
        TRAFFIC_SCALE.store(state.traffic.to_bits(), Ordering::Relaxed);
    }
}

/// Reports unavailable density controls in the settings menu.
pub fn status() -> String {
    if state().enabled {
        String::new()
    } else {
        "Population density hooks are unavailable for this build.".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::clamp_scale;

    #[test]
    fn density_scale_clamps_to_stock_range() {
        assert_eq!(clamp_scale(None), 1.0);
        assert_eq!(clamp_scale(Some(-0.5)), 0.0);
        assert_eq!(clamp_scale(Some(0.0)), 0.0);
        assert_eq!(clamp_scale(Some(0.75)), 0.75);
        assert_eq!(clamp_scale(Some(1.0)), 1.0);
        assert_eq!(clamp_scale(Some(2.5)), 1.0);
        for nonfinite in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(clamp_scale(Some(nonfinite)), 1.0);
        }
    }
}
