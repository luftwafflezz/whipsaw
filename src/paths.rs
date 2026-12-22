//! File names: filtering, shortening and finding files referenced by cue sheets.

use std::path::{Component, Path, PathBuf};

use unicode_normalization::UnicodeNormalization;

use crate::config::Config;

/// Filters path components for safe storage on file systems.
#[derive(Clone, Copy, Debug)]
pub struct PathFilter {
    /// Replace a leading dot.
    pub dot: bool,
    /// Replace characters that are illegal on POSIX systems.
    pub posix: bool,
    /// Replace characters that are illegal on VFAT.
    pub vfat: bool,
    /// Replace all whitespace.
    pub whitespace: bool,
    /// Replace everything that isn't printable ASCII.
    pub printable: bool,
}

impl Default for PathFilter {
    fn default() -> Self {
        PathFilter { dot: true, posix: true, vfat: false, whitespace: false, printable: false }
    }
}

impl PathFilter {
    /// Read the `path_filter_*` settings of the `[main]` section.
    pub fn from_config(config: &Config) -> crate::error::Result<Self> {
        let default = PathFilter::default();
        let get = |key: &str, default: bool| -> crate::error::Result<bool> {
            Ok(config.get_bool("main", &format!("path_filter_{key}"))?.unwrap_or(default))
        };
        Ok(PathFilter {
            dot: get("dot", default.dot)?,
            posix: get("posix", default.posix)?,
            vfat: get("vfat", default.vfat)?,
            whitespace: get("whitespace", default.whitespace)?,
            printable: get("printable", default.printable)?,
        })
    }

    pub fn filter(&self, component: &str) -> String {
        component
            .chars()
            .enumerate()
            .map(|(i, c)| {
                let replace = (self.dot && i == 0 && c == '.')
                    || (self.posix && matches!(c, '/' | '\0'))
                    || (self.vfat
                        && matches!(
                            c,
                            '\0'..='\x1f' | '\x7f' | '"' | '*' | '/' | ':' | '<' | '>' | '?' | '\\' | '|'
                        ))
                    || (self.whitespace && c.is_whitespace())
                    || (self.printable && !matches!(c, ' '..='~'));
                if replace {
                    '_'
                } else {
                    c
                }
            })
            .collect()
    }
}

/// Split into name and extension the way file names on disk are split: a
/// leading dot doesn't start an extension.
fn split_extension(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if !name[..i].trim_start_matches('.').is_empty() => name.split_at(i),
        _ => (name, ""),
    }
}

/// Longest file name, in bytes, allowed in `directory`.
fn name_limit(directory: &Path) -> usize {
    use std::os::unix::ffi::OsStrExt;
    let directory = if directory.as_os_str().is_empty() { Path::new(".") } else { directory };
    let limit = std::ffi::CString::new(directory.as_os_str().as_bytes())
        .map(|path| unsafe { libc::pathconf(path.as_ptr(), libc::_PC_NAME_MAX) })
        .unwrap_or(-1);
    if limit > 0 {
        limit as usize
    } else {
        255
    }
}

/// Shorten the file name of `path`, keeping its extension, so that the file
/// system accepts it.
pub fn truncate_filename(path: &str) -> String {
    let path = Path::new(path);
    let directory = path.parent().unwrap_or(Path::new(""));
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let (stem, extension) = split_extension(&name);
    let stem: String = stem.nfc().collect();
    let mut end = name_limit(directory).saturating_sub(extension.len()).min(stem.len());
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    directory.join(format!("{}{extension}", &stem[..end])).to_string_lossy().into_owned()
}

/// Shorten the file name of `path` by dropping whole words from its end.
pub fn shrink_path(path: &str) -> String {
    let path = Path::new(path);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let length = name.chars().count();
    let mut target = 127;
    if length <= target {
        target = (1 << length.max(1).ilog2()) - 1;
    }
    let (stem, extension) = split_extension(&name);
    let target = target.saturating_sub(extension.chars().count() + 1);

    let mut used = 0;
    let mut words = Vec::new();
    for word in stem.split(' ') {
        used += 1 + word.chars().count();
        if used > target {
            break;
        }
        words.push(word);
    }
    // A single enormous word: cut inside it rather than drop the whole name.
    let short = if words.is_empty() { stem.chars().take(target).collect() } else { words.join(" ") };
    path.with_file_name(format!("{short}{extension}")).to_string_lossy().into_owned()
}

/// Find the file a cue sheet at `reference` means by `file`: as written, next
/// to the sheet, with Windows separators, or with a .wav or .flac extension.
pub fn find_referenced_file(reference: &Path, file: &str) -> Option<PathBuf> {
    if Path::new(file).exists() {
        return Some(PathBuf::from(file));
    }
    let directory = reference.parent().unwrap_or(Path::new(""));
    let mut candidates = Vec::new();
    for path in [file.to_string(), file.replace('\\', "/")] {
        let path = PathBuf::from(path);
        if path.is_absolute() {
            candidates.push(path);
        } else {
            candidates.push(directory.join(&path));
            candidates.push(directory.join(path.file_name().unwrap_or_default()));
        }
    }
    if let Some(found) = candidates.iter().find(|c| c.is_file()) {
        return Some(found.clone());
    }
    candidates
        .iter()
        .flat_map(|c| ["wav", "flac"].map(|extension| c.with_extension(extension)))
        .find(|c| c.is_file())
}

/// Drop `.` components and resolve `..` without touching the file system.
fn normalize(path: &Path) -> Vec<Component<'_>> {
    let mut parts = Vec::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir if matches!(parts.last(), Some(Component::Normal(_))) => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    parts
}

/// Path of `target` as seen from the directory that holds `collection`.
pub fn relative_path(target: &str, collection: &str) -> String {
    let target = Path::new(target);
    let collection = Path::new(collection);
    let name = target.file_name().unwrap_or_default();
    let mut from = collection.parent().unwrap_or(Path::new("")).to_path_buf();
    let mut to = target.parent().unwrap_or(Path::new("")).to_path_buf();
    if from.is_absolute() != to.is_absolute() {
        let current = std::env::current_dir().unwrap_or_default();
        from = current.join(from);
        to = current.join(to);
    }
    let (from, to) = (normalize(&from), normalize(&to));
    let common = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let mut path: PathBuf = from[common..].iter().map(|_| Component::ParentDir).collect();
    path.extend(&to[common..]);
    path.push(name);
    path.to_string_lossy().into_owned()
}

/// Expand a leading `~` to the home directory.
pub fn expand_user(path: &str) -> String {
    match (path.strip_prefix('~'), std::env::var("HOME")) {
        (Some(rest), Ok(home)) if rest.is_empty() || rest.starts_with('/') => format!("{home}{rest}"),
        _ => path.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: PathFilter =
        PathFilter { dot: false, posix: false, vfat: false, whitespace: false, printable: false };

    #[test]
    fn filters_path_components() {
        let part = "<<< $&*!' \"()`{}[]spaceship>>>";
        assert_eq!(PathFilter { posix: true, ..NONE }.filter(part), part);
        assert_eq!(PathFilter { dot: true, ..NONE }.filter(".弐"), "_弐");
        assert_eq!(PathFilter { posix: true, ..NONE }.filter("A Charm/A \0Blade"), "A Charm_A _Blade");
        assert_eq!(PathFilter { vfat: true, ..NONE }.filter("A Word: F**k you?"), "A Word_ F__k you_");
        assert_eq!(
            PathFilter { whitespace: true, ..NONE }.filter("This is just a test!"),
            "This_is_just_a_test!"
        );
        assert_eq!(PathFilter { printable: true, ..NONE }.filter("Supper’s Ready† 😽"), "Supper_s Ready_ _");
        let all = PathFilter { dot: true, posix: true, vfat: true, whitespace: true, printable: true };
        assert_eq!(
            all.filter("Greatest Ever! Soul: The Definitive Collection"),
            "Greatest_Ever!_Soul__The_Definitive_Collection"
        );
    }

    #[test]
    fn shrinks_long_names_by_whole_words() {
        let path = "whipsaw/Sufjan Stevens - Illinois/02. Sufjan Stevens - The Black Hawk War, or, How to \
                    Demolish an Entire Civilization and Still Feel Good About Yourself in the Morning, or, We \
                    Apologize for the Inconvenience but You're Going to Have to Leave Now, or, \"I Have Fought \
                    the Big Knives and Will Continue to Fight Them Until They Are Off Our Lands!\".flac";
        let shorter = shrink_path(path);
        assert!(shorter.len() < path.len());
        assert!(shorter.ends_with(".flac"));
        assert!(path.starts_with(shorter.trim_end_matches(".flac")));
    }

    #[test]
    fn shrinking_one_long_word_keeps_part_of_it() {
        let shorter = shrink_path(&format!("dir/{}.flac", "a".repeat(300)));
        assert_eq!(shorter, format!("dir/{}.flac", "a".repeat(121)));
    }

    #[test]
    fn truncates_on_character_boundaries_and_keeps_the_extension() {
        let short = truncate_filename(&format!("/tmp/{}.flac", "é".repeat(200)));
        let name = short.strip_prefix("/tmp/").unwrap();
        assert_eq!(name, format!("{}.flac", "é".repeat(125)));
        assert_eq!(truncate_filename("/tmp/a. b.log"), "/tmp/a. b.log");
    }

    #[test]
    fn makes_paths_relative() {
        let directory = "./.Placebo - Black Market Music (2000)";
        assert_eq!(
            relative_path(
                &format!("{directory}/01. Placebo - Taste in Men.flac"),
                &format!("{directory}/Placebo - Black Market Music (2000)")
            ),
            "01. Placebo - Taste in Men.flac"
        );
        assert_eq!(relative_path("out/a/1.flac", "out/b/x.cue"), "../a/1.flac");
        assert_eq!(relative_path("out/a/CD1/1.flac", "out/a/x.cue"), "CD1/1.flac");
        assert_eq!(relative_path("data.wav", ""), "data.wav");
    }

    #[test]
    fn finds_files_written_with_windows_paths_or_other_extensions() {
        let directory = tempfile::tempdir().unwrap();
        let track = directory.path().join("track.flac");
        std::fs::write(&track, "").unwrap();
        let sheet = directory.path().join("disc.cue");
        for name in ["track.flac", "track.wav", "C:\\music\\track.wav"] {
            assert_eq!(find_referenced_file(&sheet, name).as_deref(), Some(track.as_path()), "{name}");
        }
        assert_eq!(find_referenced_file(&sheet, "other.wav"), None);
    }
}
