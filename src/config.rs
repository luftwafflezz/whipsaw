//! The configuration file, `~/.config/whipsaw/whipsaw.conf`.
//!
//! The format is the INI dialect whipsaw has always used: `key = value`
//! pairs in `[section]`s, `#` or `;` comments, `; comments` after a value,
//! and indented continuation lines. Saving a setting edits only the lines it
//! needs to, so comments and layout survive.

use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

pub const DEFAULT_ART_CHAIN: [&str; 6] =
    ["caa_release", "caa_release_group", "itunes", "fanarttv", "discogs", "lastfm"];

#[derive(Clone, Debug)]
struct Entry {
    key: String,
    value: String,
    /// First and one-past-last line of the entry in the file.
    lines: (usize, usize),
}

#[derive(Clone, Debug)]
struct Section {
    name: String,
    /// Line after which a new entry can be added.
    end: usize,
    entries: Vec<Entry>,
}

#[derive(Clone, Debug)]
pub struct Config {
    path: PathBuf,
    lines: Vec<String>,
    sections: Vec<Section>,
}

/// Identifies a drive model; its settings are stored under this.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DriveId {
    pub vendor: String,
    pub model: String,
    pub release: String,
}

fn default_path() -> Result<PathBuf> {
    let base = match std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        Some(directory) => PathBuf::from(directory),
        None => PathBuf::from(std::env::var_os("HOME").ok_or_else(|| Error::refused("HOME is not set"))?)
            .join(".config"),
    };
    Ok(base.join("whipsaw").join("whipsaw.conf"))
}

/// Remove a comment that follows a value: a `;` after whitespace.
fn strip_inline_comment(line: &str) -> &str {
    let mut previous = ' ';
    for (i, c) in line.char_indices() {
        if c == ';' && previous.is_whitespace() {
            return &line[..i];
        }
        previous = c;
    }
    line
}

impl Config {
    /// Load the user's configuration file; a missing file is an empty one.
    pub fn load() -> Result<Self> {
        Config::open(default_path()?)
    }

    pub fn open(path: impl Into<PathBuf>) -> Result<Self> {
        let path = path.into();
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(Error::refused(format!("{}: {e}", path.display()))),
        };
        Config::parse(path, &text)
    }

    pub fn parse(path: impl Into<PathBuf>, text: &str) -> Result<Self> {
        let mut config = Config {
            path: path.into(),
            lines: text.lines().map(str::to_string).collect(),
            sections: Vec::new(),
        };
        config.reparse()?;
        debug!("loaded {} sections from config file", config.sections.len());
        Ok(config)
    }

    fn reparse(&mut self) -> Result<()> {
        let mut sections: Vec<Section> = Vec::new();
        let fail = |number: usize, what: &str| {
            Error::refused(format!("{}, line {}: {what}", self.path.display(), number + 1))
        };
        // Whether an indented line would continue the previous entry.
        let mut open_entry = false;
        for (number, raw) in self.lines.iter().enumerate() {
            if raw.trim_start().starts_with(['#', ';']) {
                continue;
            }
            let line = strip_inline_comment(raw);
            let text = line.trim();
            if text.is_empty() {
                continue;
            }
            if open_entry && line.starts_with(char::is_whitespace) {
                let section = sections.last_mut().expect("an entry is inside a section");
                let entry = section.entries.last_mut().expect("open_entry is set");
                entry.value.push('\n');
                entry.value.push_str(text);
                entry.lines.1 = number + 1;
                section.end = number + 1;
                continue;
            }
            if let Some(rest) = text.strip_prefix('[') {
                let name = rest.rfind(']').map(|i| &rest[..i]).ok_or_else(|| fail(number, "missing ']'"))?;
                if sections.iter().any(|s| s.name == name) {
                    return Err(fail(number, &format!("section [{name}] appears twice")));
                }
                sections.push(Section { name: name.to_string(), end: number + 1, entries: Vec::new() });
                open_entry = false;
                continue;
            }
            let split = text.find(['=', ':']).ok_or_else(|| fail(number, "expected 'key = value'"))?;
            let section =
                sections.last_mut().ok_or_else(|| fail(number, "setting outside of a [section]"))?;
            let key = text[..split].trim().to_lowercase();
            if section.entries.iter().any(|e| e.key == key) {
                return Err(fail(number, &format!("'{key}' appears twice in [{}]", section.name)));
            }
            let value = text[split + 1..].trim().to_string();
            section.entries.push(Entry { key, value, lines: (number, number + 1) });
            section.end = number + 1;
            open_entry = true;
        }
        self.sections = sections;
        Ok(())
    }

    fn save(&self) -> Result<()> {
        let context = |e: std::io::Error| Error::refused(format!("{}: {e}", self.path.display()));
        // Follow a symlinked config file (dotfile managers) instead of replacing it.
        let path = std::fs::canonicalize(&self.path).unwrap_or_else(|_| self.path.clone());
        let directory = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        std::fs::create_dir_all(directory).map_err(context)?;
        let mut text = self.lines.join("\n");
        text.push('\n');
        let mut file = tempfile::NamedTempFile::new_in(directory).map_err(context)?;
        std::io::Write::write_all(&mut file, text.as_bytes()).map_err(context)?;
        file.persist(&path).map_err(|e| context(e.error))?;
        Ok(())
    }

    fn section(&self, name: &str) -> Option<&Section> {
        self.sections.iter().find(|s| s.name == name)
    }

    fn raw(&self, section: &str, key: &str) -> Option<&str> {
        [section, "DEFAULT"]
            .iter()
            .find_map(|name| self.section(name)?.entries.iter().find(|e| e.key == key))
            .map(|e| e.value.as_str())
    }

    pub fn get(&self, section: &str, key: &str) -> Option<String> {
        // Settings of [DEFAULT] apply only to sections that exist.
        self.section(section)?;
        // A literal percent sign used to need doubling; still accept that.
        self.raw(section, &key.to_lowercase()).map(|value| value.replace("%%", "%"))
    }

    pub fn get_bool(&self, section: &str, key: &str) -> Result<Option<bool>> {
        self.get(section, key)
            .map(|value| {
                parse_bool(&value).ok_or_else(|| {
                    Error::refused(format!("[{section}] {key}: '{value}' is not a yes or no value"))
                })
            })
            .transpose()
    }

    fn number<T: std::str::FromStr>(&self, section: &str, key: &str, default: T) -> T {
        self.get(section, key).and_then(|v| v.parse().ok()).unwrap_or(default)
    }

    /// An empty value counts as unset.
    fn text(&self, section: &str, key: &str) -> Option<String> {
        self.get(section, key).filter(|v| !v.is_empty())
    }

    /// Change one setting and save the file.
    pub fn set(&mut self, section: &str, key: &str, value: &str) -> Result<()> {
        self.edit(section, key, value)?;
        self.save()
    }

    fn edit(&mut self, section: &str, key: &str, value: &str) -> Result<()> {
        let line = format!("{key} = {}", value.replace('%', "%%"));
        match self.section(section) {
            Some(found) => match found.entries.iter().find(|e| e.key == key) {
                Some(entry) => {
                    let (start, end) = entry.lines;
                    self.lines.splice(start..end, [line]);
                }
                None => {
                    let end = found.end;
                    self.lines.insert(end, line);
                }
            },
            None => {
                if self.lines.last().is_some_and(|l| !l.trim().is_empty()) {
                    self.lines.push(String::new());
                }
                self.lines.push(format!("[{section}]"));
                self.lines.push(line);
            }
        }
        self.reparse()
    }

    // [musicbrainz]

    /// The MusicBrainz server as `scheme://host`.
    pub fn musicbrainz_server(&self) -> Result<String> {
        let server = self.text("musicbrainz", "server").unwrap_or_else(|| "https://musicbrainz.org".into());
        let (scheme, rest) = server
            .split_once("://")
            .filter(|(scheme, _)| matches!(*scheme, "http" | "https"))
            .ok_or_else(|| Error::refused("Invalid MusicBrainz server: unsupported or missing scheme"))?;
        Ok(format!("{scheme}://{}", rest.split('/').next().unwrap_or_default()))
    }

    // [cover_art] and [art:*]

    /// Cover art providers to try, in order, without the disabled ones.
    pub fn art_chain(&self) -> Result<Vec<String>> {
        let names: Vec<String> = match self.text("cover_art", "chain") {
            Some(chain) => chain.split(',').map(|n| n.trim().to_string()).filter(|n| !n.is_empty()).collect(),
            None => DEFAULT_ART_CHAIN.map(str::to_string).to_vec(),
        };
        let mut enabled = Vec::new();
        for name in names {
            if self.get_bool(&format!("art:{name}"), "enabled")? != Some(false) {
                enabled.push(name);
            }
        }
        Ok(enabled)
    }

    pub fn art_max_dimension(&self) -> u32 {
        self.number("cover_art", "max_dimension", 1200)
    }

    pub fn art_format(&self) -> String {
        self.text("cover_art", "format").unwrap_or_else(|| "jpeg".into()).to_lowercase()
    }

    /// An API key or token; `None` when missing or left empty.
    pub fn credential(&self, section: &str, key: &str) -> Option<String> {
        self.text(section, key)
    }

    // [encoding]

    pub fn encoding_format(&self) -> String {
        self.text("encoding", "format").unwrap_or_else(|| "flac".into())
    }

    pub fn flac_compression_level(&self) -> u32 {
        self.number("encoding", "flac_compression_level", 8)
    }

    pub fn mp3_quality(&self) -> u32 {
        self.number("encoding", "mp3_quality", 0)
    }

    pub fn opus_bitrate(&self) -> String {
        self.text("encoding", "opus_bitrate").unwrap_or_else(|| "320k".into())
    }

    pub fn aac_bitrate(&self) -> String {
        self.text("encoding", "aac_bitrate").unwrap_or_else(|| "320k".into())
    }

    // [drive:*]

    fn drive_section(&self, drive: &DriveId) -> Option<&str> {
        let matches = |section: &Section| {
            [("vendor", &drive.vendor), ("model", &drive.model), ("release", &drive.release)]
                .iter()
                .all(|(key, wanted)| self.get(&section.name, key).as_deref() == Some(wanted.trim()))
        };
        self.sections
            .iter()
            .filter(|s| s.name.starts_with("drive:"))
            .find(|s| matches(s))
            .map(|s| s.name.as_str())
    }

    fn drive_option(&self, drive: &DriveId, key: &str) -> Option<String> {
        self.get(self.drive_section(drive)?, key)
    }

    fn set_drive_option(&mut self, drive: &DriveId, key: &str, value: &str) -> Result<()> {
        let section = match self.drive_section(drive) {
            Some(section) => section.to_string(),
            None => {
                let name = format!("{}:{}:{}", drive.vendor, drive.model, drive.release);
                let section = format!("drive:{}", crate::http::quote(&name, "/"));
                self.edit(&section, "vendor", drive.vendor.trim())?;
                self.edit(&section, "model", drive.model.trim())?;
                self.edit(&section, "release", drive.release.trim())?;
                section
            }
        };
        self.set(&section, key, value)
    }

    pub fn read_offset(&self, drive: &DriveId) -> Option<i32> {
        self.drive_option(drive, "read_offset")?.parse().ok()
    }

    pub fn set_read_offset(&mut self, drive: &DriveId, offset: i32) -> Result<()> {
        self.set_drive_option(drive, "read_offset", &offset.to_string())
    }

    pub fn defeats_cache(&self, drive: &DriveId) -> Option<bool> {
        self.drive_option(drive, "defeats_cache").map(|v| v.eq_ignore_ascii_case("true"))
    }

    pub fn set_defeats_cache(&mut self, drive: &DriveId, defeats: bool) -> Result<()> {
        self.set_drive_option(drive, "defeats_cache", if defeats { "True" } else { "False" })
    }
}

pub fn parse_bool(value: &str) -> Option<bool> {
    match value.to_lowercase().as_str() {
        "1" | "yes" | "true" | "on" => Some(true),
        "0" | "no" | "false" | "off" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(text: &str) -> Config {
        Config::parse("test.conf", text).unwrap()
    }

    fn drive(vendor: &str, model: &str, release: &str) -> DriveId {
        DriveId { vendor: vendor.into(), model: model.into(), release: release.into() }
    }

    #[test]
    fn stores_drive_settings() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("new").join("whipsaw.conf");
        let plextor = drive("PLEXTOR ", "DVDR   PX-L890SA", "1.05");
        let slim = drive("Slimtype", "eSAU208   2     ", "ML03");
        let mut config = Config::open(&path).unwrap();
        assert_eq!(config.read_offset(&plextor), None);
        config.set_read_offset(&plextor, 6).unwrap();
        config.set_read_offset(&slim, -24).unwrap();
        config.set_defeats_cache(&plextor, false).unwrap();
        config.set_defeats_cache(&plextor, true).unwrap();

        let config = Config::open(&path).unwrap();
        assert_eq!(config.read_offset(&plextor), Some(6));
        assert_eq!(config.read_offset(&slim), Some(-24));
        assert_eq!(config.defeats_cache(&plextor), Some(true));
        assert_eq!(config.defeats_cache(&slim), None);
    }

    #[test]
    fn reads_drive_sections_written_by_0_1() {
        let config = config(
            "[drive:HL-DT-ST%3ABD-RE%20%20WH14NS40%20%3A1.03]\nvendor = HL-DT-ST\nmodel = BD-RE  WH14NS40\n\
             release = 1.03\nread_offset = 6\ndefeats_cache = True\n\n",
        );
        let id = drive("HL-DT-ST", "BD-RE  WH14NS40 ", "1.03");
        assert_eq!(config.read_offset(&id), Some(6));
        assert_eq!(config.defeats_cache(&id), Some(true));
    }

    #[test]
    fn saving_keeps_comments_and_other_settings() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("whipsaw.conf");
        let original = "# mine\n[encoding]\nformat = opus   ; small\n\n[cover_art]\nformat = png\n";
        std::fs::write(&path, original).unwrap();
        let mut config = Config::open(&path).unwrap();
        config.set("encoding", "mp3_quality", "2").unwrap();
        config.set("cover_art", "format", "jpeg").unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "# mine\n[encoding]\nformat = opus   ; small\nmp3_quality = 2\n\n[cover_art]\nformat = jpeg\n"
        );
    }

    #[test]
    fn parses_the_file_format() {
        let config = config(
            "[Main]\nKey: value ; comment\nurl = http://x/;y\nempty =\nlong = one\n  two\n\
             ; comment\ntemplate = %%A/%%d\nplain = %A/%d\n",
        );
        assert_eq!(config.get("Main", "key").as_deref(), Some("value"));
        assert_eq!(config.get("main", "key"), None);
        assert_eq!(config.get("Main", "url").as_deref(), Some("http://x/;y"));
        assert_eq!(config.get("Main", "empty").as_deref(), Some(""));
        assert_eq!(config.get("Main", "long").as_deref(), Some("one\ntwo"));
        assert_eq!(config.get("Main", "template").as_deref(), Some("%A/%d"));
        assert_eq!(config.get("Main", "plain").as_deref(), Some("%A/%d"));
        assert!(config.get_bool("Main", "key").is_err());
    }

    #[test]
    fn reports_where_a_file_is_broken() {
        let error = Config::parse("x.conf", "[a]\nnonsense\n").unwrap_err();
        assert_eq!(error.to_string(), "x.conf, line 2: expected 'key = value'");
        assert!(Config::parse("x.conf", "key = value\n").is_err());
    }

    #[test]
    fn musicbrainz_server() {
        assert_eq!(config("").musicbrainz_server().unwrap(), "https://musicbrainz.org");
        let with = |server: &str| config(&format!("[musicbrainz]\nserver = {server}\n")).musicbrainz_server();
        assert_eq!(with("http://192.168.2.141:5000").unwrap(), "http://192.168.2.141:5000");
        assert!(with("ftp://example.com").is_err());
        assert!(with("example.com").is_err());
    }

    #[test]
    fn cover_art_settings() {
        assert_eq!(config("").art_chain().unwrap(), DEFAULT_ART_CHAIN);
        assert_eq!(
            config("[cover_art]\nchain = itunes, caa_release\n").art_chain().unwrap(),
            ["itunes", "caa_release"]
        );
        let chain = config("[art:itunes]\nenabled = false\n").art_chain().unwrap();
        assert!(!chain.contains(&"itunes".to_string()) && chain.contains(&"caa_release".to_string()));
        assert_eq!(config("").art_max_dimension(), 1200);
        assert_eq!(config("[cover_art]\nmax_dimension = 500\n").art_max_dimension(), 500);
        assert_eq!(config("[art:fanarttv]\napi_key =\n").credential("art:fanarttv", "api_key"), None);
        assert_eq!(
            config("[art:fanarttv]\napi_key = deadbeef\n").credential("art:fanarttv", "api_key").as_deref(),
            Some("deadbeef")
        );
    }
}
