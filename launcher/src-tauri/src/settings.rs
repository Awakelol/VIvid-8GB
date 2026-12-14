use std::fs;
use std::io::ErrorKind;
use std::path::Path;

const PICTURE: &str = "data/7952987A/settings.ini";
const DEFAULT_FRAME_RATE: &str = "30";
const OPTIONS: &str = "options.ini";
const VIVID: &str = "vivid.ini";
const HOST_RT: &str = "LARP_HOST_RT";

fn section(line: &str) -> Option<&str> {
    let rest = line.trim_start().strip_prefix('[')?;
    Some(rest.split_once(']')?.0.trim())
}

fn entries<'a, 'b>(
    text: &'a str, scope: Option<&'b str>, key: &'b str,
) -> impl Iterator<Item = (usize, &'a str, usize, &'a str)> + 'b
where
    'a: 'b,
{
    let mut in_scope = scope.is_none();
    let mut offset = 0;
    text.split_inclusive('\n').filter_map(move |line| {
        let start = offset;
        offset += line.len();
        if line.trim_start().starts_with('[') {
            in_scope = scope.is_none_or(|s| section(line).is_some_and(|name| name.eq_ignore_ascii_case(s)));
            return None;
        }
        let clean = line.trim_end_matches(['\r', '\n']).split([';', '#']).next()?;
        let (name, raw) = clean.split_once('=')?;
        let value = raw.trim();
        let leading = if value.is_empty() { 0 } else { raw.len() - raw.trim_start().len() };
        (in_scope && name.trim().eq_ignore_ascii_case(key))
            .then_some((start, line, name.len() + 1 + leading, value))
    })
}

/// Edits the effective assignment, preserving comments and the surrounding text.
fn edit_ini(text: &str, scope: Option<&str>, insert_in: Option<&str>, key: &str, value: Option<&str>) -> String {
    let body = text.strip_prefix('\u{feff}').unwrap_or(text);
    let bom = text.len() - body.len();
    let mut edited = text.to_owned();
    let Some(value) = value else {
        let lines: Vec<_> = entries(body, scope, key).collect();
        for (start, line, _, _) in lines.into_iter().rev() {
            let comment = line.find([';', '#']).map_or("", |at| &line[at..]);
            edited.replace_range(bom + start..bom + start + line.len(), comment);
        }
        return edited;
    };
    if let Some((start, _, value_start, old)) = entries(body, scope, key).last() {
        let start = bom + start + value_start;
        edited.replace_range(start..start + old.len(), value);
        return edited;
    }

    let newline = if body.contains("\r\n") || body.is_empty() { "\r\n" } else { "\n" };
    let mut offset = bom;
    if let Some(header) = insert_in {
        for line in body.split_inclusive('\n') {
            offset += line.len();
            if section(line).is_some_and(|s| s.eq_ignore_ascii_case(header)) {
                let gap = if line.ends_with('\n') { "" } else { newline };
                edited.insert_str(offset, &format!("{gap}{key} = {value}{newline}"));
                return edited;
            }
        }
    }
    if !body.is_empty() && !body.ends_with('\n') {
        edited.push_str(newline);
    }
    if let Some(header) = insert_in {
        edited.push_str(&format!("[{header}]{newline}"));
    }
    edited.push_str(&format!("{key} = {value}{newline}"));
    edited
}

fn read(path: &Path) -> Result<String, String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(format!("Could not read {}: {e}", path.display())),
    }
}

fn edit_file(
    path: &Path, scope: Option<&str>, section: Option<&str>, changes: &[(&str, &str)],
) -> Result<(), String> {
    let original = read(path)?;
    let mut text = original.clone();
    for &(key, value) in changes {
        text = edit_ini(&text, scope, section, key, (!value.is_empty()).then_some(value));
    }
    if text == original {
        return Ok(());
    }
    replace(path, text.as_bytes())
}

pub fn replace(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let new = path.with_extension(format!("{}.launcher-new", path.extension().unwrap_or_default().to_string_lossy()));
    let save = || {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&new, bytes)?;
        fs::rename(&new, path)
    };
    save().map_err(|e| format!("Could not save {}: {e}", path.display()))
}

fn console_profile(text: &str) -> Option<&'static str> {
    match value(text, None, "console")? {
        v if v.eq_ignore_ascii_case("series-s") => Some("S"),
        v if v.eq_ignore_ascii_case("series-x") => Some("X"),
        _ => None,
    }
}

pub fn profile(root: &Path) -> Result<Option<&'static str>, String> {
    Ok(console_profile(&read(&root.join(VIVID))?))
}

pub fn set_profile(root: &Path, profile: &str) -> Result<(), String> {
    let console = match profile {
        "S" => "series-s",
        "X" => "series-x",
        _ => return Err("Choose Series S or Series X.".into()),
    };
    edit_file(&root.join(VIVID), None, Some("env"), &[("console", console)])
}

fn value<'a>(text: &'a str, scope: Option<&str>, key: &str) -> Option<&'a str> {
    let body = text.strip_prefix('\u{feff}').unwrap_or(text);
    entries(body, scope, key).last().map(|(_, _, _, value)| value)
}

fn generation(picture: &str) -> &'static str {
    match value(picture, None, "frame_generation").unwrap_or_default().to_ascii_lowercase().as_str() {
        "2x" | "1" => "2x",
        "3x" | "2" => "3x",
        "4x" | "3" => "4x",
        _ => "off",
    }
}

fn generator(picture: &str) -> &'static str {
    match value(picture, None, "frame_generator").unwrap_or_default().to_ascii_lowercase().as_str() {
        "dlss" | "1" => "dlss",
        "fsr" | "2" => "fsr",
        "xess" | "3" => "xess",
        _ => "default",
    }
}

fn xess_multiplier(picture: &str) -> &'static str {
    if generator(picture) == "xess" {
        return generation(picture).trim_end_matches('x');
    }
    "off"
}

pub fn xess_enabled(root: &Path) -> Result<bool, String> {
    Ok(xess_multiplier(&read(&root.join(PICTURE))?) != "off")
}

// The old package shipped xess_fg = 2 even for players who never chose XeSS.
// Recompute it on Play too, since F1 writes only the picture settings.
pub fn sync_generation(root: &Path) -> Result<bool, String> {
    let multiplier = xess_multiplier(&read(&root.join(PICTURE))?);
    edit_file(&root.join(VIVID), None, None, &[
        ("LARP_XESS_FG", ""), ("LARP_FRAME_GENERATION", ""), ("LARP_FRAME_GENERATOR", ""),
    ])?;
    edit_file(&root.join(OPTIONS), None, None, &[("xess_fg", multiplier)])?;
    Ok(multiplier != "off")
}

#[derive(serde::Serialize)]
pub struct Settings {
    upscaler: String,
    frame_generation: &'static str,
    frame_generator: &'static str,
    host_rt: &'static str,
    frame_rate: &'static str,
    dlss_available: bool,
}

pub fn read_settings(root: &Path, gpu: &str) -> Result<Settings, String> {
    let picture = read(&root.join(PICTURE))?;
    let options = read(&root.join(OPTIONS))?;
    let vivid = read(&root.join(VIVID))?;
    let (nvidia, _, _) = vendors(gpu);
    let upscaler = value(&picture, None, "upscaler").unwrap_or_default().to_ascii_lowercase();
    let upscaler = match upscaler.as_str() {
        "dlss" | "fsr" | "off" => upscaler,
        _ => if nvidia { "dlss" } else { "fsr" }.into(),
    };
    let host_rt = match value(&vivid, None, HOST_RT) {
        Some(v) if v == "0" || v.eq_ignore_ascii_case("off") => "off",
        _ => "on",
    };
    let frame_rate = match value(&options, None, "frame_rate") {
        Some("40") => "40",
        Some("60") => "60",
        _ => DEFAULT_FRAME_RATE,
    };
    let frame_generation = generation(&picture);
    let frame_generator = generator(&picture);
    Ok(Settings { upscaler, frame_generation, frame_generator, host_rt, frame_rate, dlss_available: nvidia })
}

pub fn set(root: &Path, key: &str, value: &str) -> Result<(), String> {
    match (key, value) {
        ("frame_generation", "off" | "2x" | "3x" | "4x") | ("frame_generator", "default" | "fsr" | "dlss" | "xess") => {
            edit_file(&root.join(PICTURE), None, Some("picture"), &[(key, value)])?;
            sync_generation(root).map(|_| ())
        }
        ("upscaler", "fsr" | "dlss" | "off") => {
            edit_file(&root.join(PICTURE), None, Some("picture"), &[(key, value)])
        }
        ("host_rt", "on" | "off") => {
            let value = if value == "off" { "0" } else { "" };
            edit_file(&root.join(VIVID), None, Some("env"), &[(HOST_RT, value)])
        }
        ("frame_rate", DEFAULT_FRAME_RATE | "40" | "60") => {
            edit_file(&root.join(OPTIONS), None, None, &[(key, value)])
        }
        _ => Err("Unknown launcher setting or value.".into()),
    }
}

fn vendors(gpu: &str) -> (bool, bool, bool) {
    let name = gpu.to_ascii_lowercase();
    let matches = |words: &[&str]| words.iter().any(|word| name.contains(*word));
    (matches(&["nvidia", "geforce", "rtx", "gtx"]), matches(&["amd", "radeon"]), matches(&["intel", "arc"]))
}

/// Saves the choices changed by Set-Recommended and Reset-Problems.
pub fn recommend(
    root: &Path, gpu: &str, vram_gb: Option<f64>, choice: Option<&str>,
) -> Result<Option<&'static str>, String> {
    let (profile, lower_textures) = match (vram_gb.map(f64::round_ties_even), choice) {
        (_, Some("S")) => ("S", true),
        (_, Some("X")) => ("X", false),
        (Some(vram), None) => (if vram == 0.0 || vram >= 11.0 { "X" } else { "S" }, vram > 0.0 && vram <= 8.0),
        (None, None) => return Ok(None),
        (_, Some(_)) => return Err("Choose Series S or Series X.".into()),
    };
    let (nvidia, amd, _) = vendors(gpu);
    edit_file(&root.join(PICTURE), None, Some("picture"), &[
        ("texture_detail", if lower_textures { "1 level down" } else { "full" }),
        ("upscaler", if nvidia { "dlss" } else { "fsr" }),
        ("upscaler_mode", "balanced"),
        ("frame_generation", "off"),
        ("frame_generator", "fsr"),
        ("reflex", if nvidia { "on" } else { "off" }),
        ("antilag2", if amd && !nvidia { "on" } else { "off" }),
        ("frame_rate", DEFAULT_FRAME_RATE),
    ])?;
    edit_file(&root.join(OPTIONS), None, None, &[
        ("heap_first_lane", "default"),
        ("wave_lanes", "default"),
        ("fsr_fg_version", "default"),
        ("gpu_debug", "on"),
        ("pipeline_wait", "full"),
        ("cpu_cores", "fast"),
        ("compile_threads", "max"),
        ("pipeline_hold", "all"),
        ("fg_proxy", "on"),
        ("xess_fg", "off"),
        ("game_taa", "keep"),
        ("fg_hudless", "on"),
        ("frame_rate", DEFAULT_FRAME_RATE),
        ("darner_mouse", "default"),
        ("antilag2", "menu"),
    ])?;
    sync_generation(root)?;
    let legacy_profile = root.join("launcher.ini");
    replace(&legacy_profile, format!("{}\r\n", profile.to_ascii_lowercase()).as_bytes())?;
    Ok(Some(profile))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_rate_reads_legacy_values_and_writes_explicit_caps() {
        let root = std::env::temp_dir().join(format!("launcher-cap-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let options = root.join(OPTIONS);
        assert_eq!(read_settings(&root, "").unwrap().frame_rate, "30");
        for input in ["other = 60", "frame_rate = 30", "frame_rate = default", "frame_rate = unknown"] {
            fs::write(&options, input).unwrap();
            assert_eq!(read_settings(&root, "").unwrap().frame_rate, "30", "{input}");
        }
        for cap in ["30", "40", "60"] {
            set(&root, "frame_rate", cap).unwrap();
            assert_eq!(value(&read(&options).unwrap(), None, "frame_rate"), Some(cap));
            assert_eq!(read_settings(&root, "").unwrap().frame_rate, cap);
        }
        assert!(set(&root, "frame_rate", "default").is_err());
        fs::remove_file(options).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn recommended_frame_rate_is_30_in_both_files() {
        let root = std::env::temp_dir().join(format!("launcher-recommended-cap-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        set(&root, "frame_rate", "60").unwrap();
        recommend(&root, "", Some(8.0), None).unwrap();
        for file in [OPTIONS, PICTURE] {
            let text = read(&root.join(file)).unwrap();
            assert_eq!(value(&text, None, "frame_rate"), Some("30"), "{file}");
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn xess_defaults_off_and_requires_an_explicit_generator() {
        assert_eq!(xess_multiplier(""), "off");
        for generator in ["default", "dlss", "fsr"] {
            assert_eq!(xess_multiplier(&format!("frame_generation = 2x\nframe_generator = {generator}")), "off");
        }
        assert_eq!(xess_multiplier("frame_generation=3x\nframe_generator=fsr\nFRAME_GENERATOR=XeSS # chosen"), "3");
    }

    #[test]
    fn generation_off_clears_legacy_xess_even_with_xess_selected() {
        let root = std::env::temp_dir().join(format!("launcher-fg-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        set(&root, "frame_generator", "xess").unwrap();
        set(&root, "frame_generation", "2x").unwrap();
        assert_eq!(value(&read(&root.join(OPTIONS)).unwrap(), None, "xess_fg"), Some("2"));
        edit_file(&root.join(PICTURE), None, None, &[("frame_generation", "off")]).unwrap();
        fs::write(root.join(VIVID), "[env]\nLARP_XESS_FG=2\nconsole=series-s\n").unwrap();
        assert!(!sync_generation(&root).unwrap());
        assert_eq!(value(&read(&root.join(OPTIONS)).unwrap(), None, "xess_fg"), Some("off"));
        assert_eq!(profile(&root).unwrap(), Some("S"));
        assert!(!read(&root.join(VIVID)).unwrap().contains("LARP_XESS_FG"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn console_uses_the_last_assignment_across_sections() {
        let input = "\u{feff}[env]\r\nconsole = series-s\r\n[other]\r\nConsole = SERIES-X ; keep\r\n";
        assert_eq!(console_profile(input), Some("X"));
        let updated = edit_ini(input, None, Some("env"), "console", Some("series-s"));
        assert_eq!(updated, input.replace("SERIES-X", "series-s"));
        assert_eq!(console_profile(&updated), Some("S"));
    }

    #[test]
    fn replaces_effective_key_and_keeps_comments_bom_and_crlf() {
        let input = "\u{feff}# options\r\nframe_rate=30\r\n Frame_Rate = 40 ; cap\r\nother=on";
        assert_eq!(
            edit_ini(input, None, None, "frame_rate", Some("60")),
            "\u{feff}# options\r\nframe_rate=30\r\n Frame_Rate = 60 ; cap\r\nother=on"
        );
    }

    #[test]
    fn inserts_missing_upscaler_in_picture_section() {
        let input = "; title\n[picture] ; graphics\nresolution = native\n[world]\ntraffic = low\n";
        assert_eq!(
            edit_ini(input, None, Some("picture"), "upscaler", Some("fsr")),
            "; title\n[picture] ; graphics\nupscaler = fsr\nresolution = native\n[world]\ntraffic = low\n"
        );
    }

    #[test]
    fn removes_all_host_rt_assignments_in_env_and_keeps_comments() {
        let input = "[env]\nLARP_HOST_RT = 0 # why\n# LARP_HOST_RT = 0\nlarp_host_rt=off\nOTHER = 1\n[other]\nLARP_HOST_RT=0";
        assert_eq!(
            edit_ini(input, Some("env"), Some("env"), HOST_RT, None),
            "[env]\n# why\n# LARP_HOST_RT = 0\nOTHER = 1\n[other]\nLARP_HOST_RT=0"
        );
    }

    #[test]
    fn creates_env_section_and_leaves_missing_key_alone_on_removal() {
        let input = "# heading";
        assert_eq!(edit_ini(input, Some("env"), Some("env"), HOST_RT, None), input);
        assert_eq!(
            edit_ini(input, Some("env"), Some("env"), HOST_RT, Some("0")),
            "# heading\n[env]\nLARP_HOST_RT = 0\n"
        );
    }
}
