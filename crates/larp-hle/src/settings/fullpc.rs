//! `LARP_FULL_PC_QUALITY=1`: the title's console cuts left at `default`
//! get PC values. Off by default. With it on, five options whose file
//! value is `default` (and that no variable sets) are given, at every
//! apply of a settings block and in every change given while the game
//! runs, the value below in place of the title's own; an explicit file
//! value still wins.
//!
//! The title's own values on Series S (every run with the first apply's
//! line, tasks/FULLPC-NOTES.md): decoration textures one size down
//! (shift 1), grass at 0.8 of its detail distance, no high-detail
//! vehicles, no tinted see-through shadows, and a texture level bias of
//! -1.5 by hand. A line at the first apply says what was set.

use std::sync::OnceLock;

/// The variable.
pub(super) const VAR: &str = "LARP_FULL_PC_QUALITY";

/// Each option's key and its PC value: the full decoration texture size,
/// grass detail at its full distance, the most high-detail vehicles the
/// option offers, tinted shadows on, and no texture level bias.
const PC: &[(&str, f64)] = &[
    ("decoration_resolution_shift", 0.0),
    ("grass_lod", 1.0),
    ("vehicle_hd_count", 8.0),
    ("shadow_alpha_tinted_shadows", 1.0),
    ("manual_mip_bias", 0.0),
];

/// Whether the variable asks for it (`1`, `on`, `true` or `yes`).
fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var(VAR).is_ok_and(|v| asks(&v)))
}

fn asks(v: &str) -> bool {
    let v = v.trim();
    ["1", "on", "true", "yes"]
        .iter()
        .any(|w| v.eq_ignore_ascii_case(w))
}

/// The PC value of the option `key`, for an option left at `default`:
/// `None` when the switch is off or the option is not one of the cuts.
pub(super) fn value(key: &str) -> Option<f64> {
    if !on() {
        return None;
    }
    pc_value(key)
}

fn pc_value(key: &str) -> Option<f64> {
    PC.iter().find(|(k, _)| *k == key).map(|&(_, v)| v)
}

/// The line of the first apply: what the switch set, as `key console ->
/// PC`; `None` when it set nothing.
pub(super) fn line(set: &[String]) -> Option<String> {
    (!set.is_empty()).then(|| {
        format!(
            "settings       full PC quality ({VAR}) put in place of the title's own values: {}",
            set.join(", ")
        )
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_the_five_cuts_have_pc_values() {
        assert_eq!(super::pc_value("decoration_resolution_shift"), Some(0.0));
        assert_eq!(super::pc_value("grass_lod"), Some(1.0));
        assert_eq!(super::pc_value("vehicle_hd_count"), Some(8.0));
        assert_eq!(super::pc_value("shadow_alpha_tinted_shadows"), Some(1.0));
        assert_eq!(super::pc_value("manual_mip_bias"), Some(0.0));
        assert_eq!(super::pc_value("taa"), None);
        assert_eq!(super::pc_value("texture_quality"), None);
    }

    /// Each PC value is one of its option's choices, so the menu names it.
    #[test]
    fn every_pc_value_is_a_choice_of_its_option() {
        for &(key, v) in super::PC {
            let s = larp_game::settings::SETTINGS
                .iter()
                .find(|s| s.key == key)
                .expect(key);
            assert!(
                s.choices.iter().any(|c| (c.value - v).abs() < 1e-4),
                "{key}"
            );
        }
    }

    #[test]
    fn the_switch_takes_the_usual_words() {
        for w in ["1", "on", "ON", " true ", "yes"] {
            assert!(super::asks(w), "{w}");
        }
        for w in ["", "0", "off", "2"] {
            assert!(!super::asks(w), "{w}");
        }
        assert!(super::line(&[]).is_none());
    }
}
