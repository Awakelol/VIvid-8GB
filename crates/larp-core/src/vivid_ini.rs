//! `vivid.ini`: the switches the settings menu keeps for the next start.
//!
//! The file sits in the package's root: the folder of the executable, or
//! its parent when that folder is named `bin` ([`path`]). It is an ini of
//! `NAME = value` lines under one `[env]` section, with `;` or `#`
//! comments, as `settings.ini` is. At the very start of `larp`
//! ([`load_into_env`]) each line becomes an environment variable of the
//! process, unless the environment has that variable already: what the
//! launcher or the shell sets wins over the file. A line with no value
//! sets nothing.
//!
//! One key is not a variable: `console = series-s` or `series-x`
//! ([`console`]), which takes the place of the `--console` argument.
//!
//! The menu changes a line with [`set`], which keeps every other line and
//! comment as it is. A `larp` started again by this one
//! (`larp_hle::modules::lifecycle::relaunch`) is given its environment
//! without the variables the file set here ([`loaded`]), so that it reads
//! the file again and not this run's values.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The file's name in the package's root.
pub const FILE: &str = "vivid.ini";
/// The section of the variables.
const SECTION: &str = "env";
/// The key of the console, which is not a variable.
pub const CONSOLE: &str = "console";

/// What [`load_into_env`] did: the variables it set with their values,
/// and the names it left as the environment had them.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Loaded {
    pub set: Vec<(String, String)>,
    pub kept: Vec<String>,
}

impl Loaded {
    /// The line for the log: `vivid.ini: set A=1, B=2 (kept from the
    /// environment: C)`.
    pub fn line(&self) -> String {
        let set: Vec<String> = self.set.iter().map(|(k, v)| format!("{k}={v}")).collect();
        let mut line = format!(
            "vivid.ini: set {}",
            if set.is_empty() {
                "nothing".to_owned()
            } else {
                set.join(", ")
            }
        );
        if !self.kept.is_empty() {
            line.push_str(&format!(
                " (kept from the environment: {})",
                self.kept.join(", ")
            ));
        }
        line
    }
}

/// The names [`load_into_env`] set, for [`loaded`].
static LOADED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// `vivid.ini` in the package's root: beside the executable, or one folder
/// up when the executable's folder is named `bin`. `None` without the
/// executable's path.
pub fn path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    Some(root_of(&exe).join(FILE))
}

/// The package's root for an executable at `exe`.
fn root_of(exe: &Path) -> PathBuf {
    let folder = exe.parent().unwrap_or(Path::new("."));
    let is_bin = folder
        .file_name()
        .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("bin"));
    match folder.parent() {
        Some(up) if is_bin => up.to_path_buf(),
        _ => folder.to_path_buf(),
    }
}

/// A line's key and value, if it is a `key = value` line: trimmed, the
/// value without an inline comment.
fn entry(line: &str) -> Option<(&str, &str)> {
    let t = line.trim();
    if t.is_empty() || t.starts_with([';', '#', '[']) {
        return None;
    }
    let (key, value) = t.split_once('=')?;
    let value = value.split([';', '#']).next().unwrap_or("");
    Some((key.trim(), value.trim()))
}

/// Whether `name` can be an environment variable's name here: letters,
/// digits and `_`, not starting with a digit.
fn variable_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The file's text, kept as its lines.
#[derive(Debug, Default, Clone)]
struct Text {
    lines: Vec<String>,
}

impl Text {
    fn parse(text: &str) -> Text {
        Text {
            lines: text
                .trim_start_matches('\u{FEFF}')
                .lines()
                .map(str::to_owned)
                .collect(),
        }
    }

    /// Every `key = value` line, in order (a key given twice: the last
    /// wins where they are read into a map).
    fn entries(&self) -> impl Iterator<Item = (&str, &str)> {
        self.lines.iter().filter_map(|l| entry(l))
    }

    fn get(&self, key: &str) -> Option<&str> {
        self.entries()
            .filter(|(k, _)| k.eq_ignore_ascii_case(key))
            .last()
            .map(|(_, v)| v)
    }

    /// `key = value` in place of the key's last line, or at the end of the
    /// `[env]` section (the section made at the end if there is none);
    /// `None` takes away every line of the key.
    fn set(&mut self, key: &str, value: Option<&str>) {
        let same = |l: &String| entry(l).is_some_and(|(k, _)| k.eq_ignore_ascii_case(key));
        let Some(value) = value else {
            self.lines.retain(|l| !same(l));
            return;
        };
        let line = format!("{key} = {value}");
        if let Some(i) = self.lines.iter().rposition(same) {
            self.lines[i] = line;
            return;
        }
        let header = format!("[{SECTION}]");
        match self
            .lines
            .iter()
            .position(|l| l.trim().eq_ignore_ascii_case(&header))
        {
            Some(start) => {
                let end = self.lines[start + 1..]
                    .iter()
                    .position(|l| l.trim().starts_with('['))
                    .map_or(self.lines.len(), |n| start + 1 + n);
                let after = (start + 1..end)
                    .rev()
                    .find(|&i| entry(&self.lines[i]).is_some())
                    .unwrap_or(start);
                self.lines.insert(after + 1, line);
            }
            None => {
                if self.lines.is_empty() {
                    self.lines.push(
                        "; VIvid's switches for the next start, written by the settings menu (F10).".to_owned(),
                    );
                    self.lines.push(
                        "; A variable set in the environment wins over its line here.".to_owned(),
                    );
                }
                if self.lines.last().is_some_and(|l| !l.trim().is_empty()) {
                    self.lines.push(String::new());
                }
                self.lines.push(header);
                self.lines.push(line);
            }
        }
    }

    fn text(&self) -> String {
        let mut text = self.lines.join("\n");
        text.push('\n');
        text
    }
}

/// The file as it is now; empty when there is none or it cannot be read.
fn read(path: &Path) -> Text {
    std::fs::read_to_string(path)
        .map(|t| Text::parse(&t))
        .unwrap_or_default()
}

/// What the file asks of the environment: every variable line with a
/// value, the last of a name winning; the console's line left out.
fn wanted(text: &Text) -> Vec<(String, String)> {
    let mut wanted: Vec<(String, String)> = Vec::new();
    for (key, value) in text.entries() {
        if key.eq_ignore_ascii_case(CONSOLE) || value.is_empty() || !variable_name(key) {
            continue;
        }
        wanted.retain(|(k, _)| k != key);
        wanted.push((key.to_owned(), value.to_owned()));
    }
    wanted
}

/// Puts the file's variables into the process's environment, each only
/// where the environment does not have it already, and remembers the names
/// it set ([`loaded`]). Call first in `main`, while the process has one
/// thread. `None` when there is no file.
pub fn load_into_env() -> Option<Loaded> {
    let path = path()?;
    if !path.is_file() {
        return None;
    }
    let text = read(&path);
    let mut loaded = Loaded::default();
    for (name, value) in wanted(&text) {
        if std::env::var_os(&name).is_some() {
            loaded.kept.push(name);
            continue;
        }
        // SAFETY: called at the start of `main`, before any other thread
        // exists that could read the environment.
        unsafe { std::env::set_var(&name, &value) };
        loaded.set.push((name, value));
    }
    *LOADED.lock().unwrap_or_else(|e| e.into_inner()) =
        loaded.set.iter().map(|(k, _)| k.clone()).collect();
    Some(loaded)
}

/// The names [`load_into_env`] put into this process's environment: what a
/// `larp` started again leaves out of its child's environment, so the
/// child reads the file anew.
pub fn loaded() -> Vec<String> {
    LOADED.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The file's value of `name` (a variable, or [`CONSOLE`]); `None` with no
/// line, an empty value or no file.
pub fn get(name: &str) -> Option<String> {
    let path = path()?;
    read(&path)
        .get(name)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
}

/// Writes `name = value` into the file, or takes the name's line away with
/// `None`; every other line and comment stays. The file is written whole
/// to `vivid.ini.new` and moved over the old one.
pub fn set(name: &str, value: Option<&str>) -> std::io::Result<()> {
    let path = path().ok_or_else(|| std::io::Error::other("the executable's path is not known"))?;
    let mut text = read(&path);
    text.set(name, value);
    let new = path.with_extension("ini.new");
    std::fs::write(&new, text.text())?;
    std::fs::rename(&new, &path)
}

/// The console the file asks for (`series-s` or `series-x`, as written,
/// lowercased), which takes the place of the `--console` argument.
pub fn console() -> Option<String> {
    get(CONSOLE).map(|v| v.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_root_is_the_parent_of_a_bin_folder() {
        assert_eq!(
            root_of(Path::new(r"D:\VIvid\bin\VIvid.exe")),
            PathBuf::from(r"D:\VIvid")
        );
        assert_eq!(
            root_of(Path::new(r"D:\VIvid\BIN\VIvid.exe")),
            PathBuf::from(r"D:\VIvid")
        );
        assert_eq!(
            root_of(Path::new(r"D:\VIvid\VIvid.exe")),
            PathBuf::from(r"D:\VIvid")
        );
    }

    #[test]
    fn variables_are_read_with_comments_and_the_console_apart() {
        let text = Text::parse(
            "\u{FEFF}; comment\n[env]\nLARP_A = 1 ; inline\nLARP_B=\nconsole = series-x\nnot a line\nLARP_A = 2\n9BAD = x\n",
        );
        assert_eq!(wanted(&text), vec![("LARP_A".to_owned(), "2".to_owned())]);
        assert_eq!(text.get("console"), Some("series-x"));
        assert_eq!(text.get("LARP_B"), Some(""));
    }

    #[test]
    fn set_keeps_comments_replaces_and_removes() {
        let mut text = Text::parse("; keep me\n[env]\nLARP_A = 1 ; old\n\n[other]\nx = 1\n");
        text.set("LARP_A", Some("0"));
        text.set("LARP_B", Some("2"));
        assert_eq!(
            text.text(),
            "; keep me\n[env]\nLARP_A = 0\nLARP_B = 2\n\n[other]\nx = 1\n"
        );
        text.set("LARP_A", None);
        assert_eq!(
            text.text(),
            "; keep me\n[env]\nLARP_B = 2\n\n[other]\nx = 1\n"
        );
    }

    #[test]
    fn set_on_an_empty_file_makes_the_section() {
        let mut text = Text::default();
        text.set("console", Some("series-s"));
        let out = text.text();
        assert!(out.contains("\n\n[env]\nconsole = series-s\n"), "{out}");
        assert!(out.starts_with("; VIvid's switches"));
    }

    #[test]
    fn the_log_line_names_what_was_set_and_kept() {
        let loaded = Loaded {
            set: vec![("A".into(), "1".into()), ("B".into(), "2".into())],
            kept: vec!["C".into()],
        };
        assert_eq!(
            loaded.line(),
            "vivid.ini: set A=1, B=2 (kept from the environment: C)"
        );
        assert_eq!(Loaded::default().line(), "vivid.ini: set nothing");
    }
}
