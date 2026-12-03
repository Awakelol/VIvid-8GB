//! Compatibility reads for runtime and build-time environment settings.

use std::env::{self, VarError};
use std::ffi::OsString;

/// The Vivid spelling of a legacy name, also used to register Cargo input dependencies.
pub fn alias_name(name: &str) -> Option<String> {
    let suffix = name
        .strip_prefix("VICTORY_")
        .or_else(|| name.strip_prefix("KLBF_"))?;
    Some(format!("VIVID_{suffix}"))
}

fn lookup_alias(names: &[&str], mut get: impl FnMut(&str) -> Option<OsString>) -> Option<OsString> {
    names
        .iter()
        .filter_map(|name| alias_name(name))
        .find_map(|alias| get(&alias))
}

fn lookup(name: &str, mut get: impl FnMut(&str) -> Option<OsString>) -> Option<OsString> {
    lookup_alias(&[name], &mut get).or_else(|| get(name))
}

/// Read a setting, preferring the Vivid spelling whenever it exists, even if it is empty.
pub fn var_os(name: &str) -> Option<OsString> {
    lookup(name, |key| env::var_os(key))
}

/// Read a Unicode setting with the same precedence as [`var_os`].
pub fn var(name: &str) -> Result<String, VarError> {
    var_os(name)
        .ok_or(VarError::NotPresent)?
        .into_string()
        .map_err(VarError::NotUnicode)
}

/// Read a setting with two legacy spellings. Check both Vivid spellings in the
/// same order as their legacy names before falling back to the legacy reads.
pub fn var_with_fallback(name: &str, fallback: &str) -> Result<String, VarError> {
    match lookup_alias(&[name, fallback], |key| env::var_os(key)) {
        Some(value) => value.into_string().map_err(VarError::NotUnicode),
        None => env::var(name).or_else(|_| env::var(fallback)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn precedence() {
        let read = |name, vivid: Option<&str>| {
            lookup(name, |key| {
                match key {
                    "VICTORY_SAMPLE" => Some("victory"),
                    "KLBF_SAMPLE" => Some("klbf"),
                    "VIVID_SAMPLE" => vivid,
                    "SAMPLE" => Some("ordinary"),
                    _ => None,
                }
                .map(OsString::from)
            })
        };
        for (name, legacy) in [("VICTORY_SAMPLE", "victory"), ("KLBF_SAMPLE", "klbf")] {
            assert_eq!(read(name, Some("vivid")), Some("vivid".into()));
            assert_eq!(read(name, Some("")), Some("".into()));
            assert_eq!(read(name, None), Some(legacy.into()));
        }
        assert_eq!(read("SAMPLE", Some("vivid")), Some("ordinary".into()));
        assert_eq!(read("KLBF_MISSING", None), None);
    }

    #[test]
    fn both_vivid_spellings_precede_a_legacy_fallback() {
        let names = ["KLBF_X_OUTPUT", "VICTORY_OUTPUT"];
        let read = |primary: Option<OsString>| {
            lookup_alias(&names, |key| match key {
                "VIVID_X_OUTPUT" => primary.clone(),
                "VIVID_OUTPUT" => Some("fallback".into()),
                _ => panic!("unexpected alias {key}"),
            })
        };
        assert_eq!(read(Some(OsString::new())), Some(OsString::new()));
        assert_eq!(read(None), Some("fallback".into()));
    }
}
