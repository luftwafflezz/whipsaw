//! Naming files after what is known about the disc.

use crate::error::{Error, Result};
use crate::metadata::DiscMetadata;
use crate::paths::PathFilter;

pub const DEFAULT_TRACK_TEMPLATE: &str = "%r/%A - %d/%t. %a - %n";
pub const DEFAULT_DISC_TEMPLATE: &str = "%r/%A - %d/%A - %d";

pub const HIDDEN_TRACK_TITLE: &str = "Hidden Track One Audio";

const DISC_VARIABLES: &str = "ABCDIMNRSTXcdrxy";
const TRACK_VARIABLES: &str = "ABCDIMNRSTXacdnrstxy";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Disc,
    Track,
}

/// Check that a template uses only variables that exist.
pub fn validate(template: &str, kind: Kind) -> Result<()> {
    let (name, allowed) = match kind {
        Kind::Disc => ("disc", DISC_VARIABLES),
        Kind::Track => ("track", TRACK_VARIABLES),
    };
    let invalid: Vec<String> = template
        .split('%')
        .skip(1)
        .filter(|rest| !rest.starts_with(|c| allowed.contains(c)))
        .map(|rest| format!("%{}", rest.chars().next().map(String::from).unwrap_or_default()))
        .collect();
    if invalid.is_empty() {
        Ok(())
    } else {
        Err(Error::refused(format!(
            "{name} template string contains invalid variable(s): {}",
            invalid.join(", ")
        )))
    }
}

/// Everything a name can be made of.
pub struct Names<'a> {
    pub disc_id: &'a str,
    pub metadata: Option<&'a DiscMetadata>,
    /// Extension of the audio files.
    pub extension: &'a str,
    pub filter: PathFilter,
}

impl Names<'_> {
    fn variable(&self, variable: char, track: Option<usize>) -> String {
        let disc = self.metadata;
        let of_track = track.and_then(|number| disc?.track(number));
        let text = |value: Option<&String>| value.cloned().unwrap_or_default();
        let number = |value: Option<usize>| value.map(|n| n.to_string()).unwrap_or_default();
        let artist = || disc.map_or("Unknown Artist".to_string(), |d| d.artist.clone());
        let release_type = || disc.and_then(|d| d.release_type.clone());
        match variable {
            'A' => artist(),
            'S' => disc.map_or("Unknown Artist".to_string(), |d| d.sort_name.clone()),
            'd' => disc.map_or(self.disc_id.to_string(), |d| d.release_title.clone()),
            'D' => disc.map_or(self.disc_id.to_string(), |d| d.title.clone()),
            'I' => self.disc_id.to_string(),
            'B' => text(disc.and_then(|d| d.barcode.as_ref())),
            'C' => disc.map(|d| d.catalog_numbers.join(", ")).unwrap_or_default(),
            'c' => text(disc.and_then(|d| d.disambiguation.as_ref())),
            'M' => number(disc.and_then(|d| d.disc_total)),
            'N' => number(disc.and_then(|d| d.disc_number)),
            'T' => text(disc.and_then(|d| d.medium_title.as_ref())),
            'R' => release_type().unwrap_or_else(|| "Unknown".into()),
            'r' => release_type().unwrap_or_else(|| "unknown".into()).to_lowercase(),
            'y' => match disc.and_then(|d| d.date.as_deref()) {
                Some(date) => date.chars().take(4).collect(),
                None => "0000".to_string(),
            },
            'x' => self.extension.to_string(),
            'X' => self.extension.to_uppercase(),
            'a' => of_track.map_or_else(artist, |t| t.artist.clone()),
            's' => text(of_track.map(|t| &t.sort_name)),
            't' => track.map(|t| format!("{t:02}")).unwrap_or_default(),
            'n' => match (track, of_track) {
                (_, Some(track)) => track.title.clone(),
                (Some(0), None) => HIDDEN_TRACK_TITLE.to_string(),
                (Some(number), None) => format!("Unknown Track {number}"),
                (None, None) => String::new(),
            },
            _ => String::new(),
        }
    }

    /// Fill in a template, giving a path inside `directory` without its
    /// extension.
    pub fn path(&self, directory: &str, template: &str, track: Option<usize>) -> String {
        let mut path = String::new();
        let mut chars = template.trim_matches('/').chars();
        while let Some(c) = chars.next() {
            match c {
                '%' => {
                    let value = chars.next().map(|v| self.variable(v, track)).unwrap_or_default();
                    path.push_str(&self.filter.filter(&value));
                }
                c => path.push(c),
            }
        }
        match directory {
            "" | "." => path,
            _ if directory.ends_with('/') => format!("{directory}{path}"),
            _ => format!("{directory}/{path}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::metadata::TrackMetadata;

    fn path(
        metadata: Option<&DiscMetadata>,
        directory: &str,
        template: &str,
        track: Option<usize>,
    ) -> String {
        let filter = PathFilter::from_config(&Config::parse("x", "").unwrap()).unwrap();
        Names { disc_id: "mbdiscid", metadata, extension: "opus", filter }.path(directory, template, track)
    }

    fn grace() -> DiscMetadata {
        DiscMetadata {
            tracks: vec![TrackMetadata {
                artist: "Jeff/Gary".into(),
                title: "Mojo Pin".into(),
                ..TrackMetadata::default()
            }],
            ..DiscMetadata::basic("Jeff Buckley", "Grace")
        }
    }

    #[test]
    fn unknown_disc() {
        assert_eq!(
            path(None, "/tmp", DEFAULT_DISC_TEMPLATE, None),
            "/tmp/unknown/Unknown Artist - mbdiscid/Unknown Artist - mbdiscid"
        );
        assert_eq!(path(None, "/tmp", "%t %n %a", Some(3)), "/tmp/03 Unknown Track 3 Unknown Artist");
        assert_eq!(path(None, "/tmp", "%y%c%M%N%T%B%s", Some(3)), "/tmp/0000");
    }

    #[test]
    fn known_disc() {
        let grace = grace();
        assert_eq!(
            path(Some(&grace), "/tmp", DEFAULT_DISC_TEMPLATE, None),
            "/tmp/unknown/Jeff Buckley - Grace/Jeff Buckley - Grace"
        );
        assert_eq!(path(Some(&grace), "/tmp", "%A/%d/", None), "/tmp/Jeff Buckley/Grace");
        assert_eq!(path(Some(&grace), ".", "%t %a %n", Some(1)), "01 Jeff_Gary Mojo Pin");
        assert_eq!(path(Some(&grace), "x/", "%t %n", Some(0)), "x/00 Hidden Track One Audio");
        assert_eq!(path(Some(&grace), "x", "%a %n", Some(2)), "x/Jeff Buckley Unknown Track 2");
        assert_eq!(path(Some(&grace), "x", "%x %X", Some(1)), "x/opus OPUS");
    }

    #[test]
    fn rejects_unknown_variables() {
        assert!(validate(DEFAULT_DISC_TEMPLATE, Kind::Disc).is_ok());
        assert!(validate(DEFAULT_TRACK_TEMPLATE, Kind::Track).is_ok());
        assert!(validate("no variables", Kind::Disc).is_ok());
        let message = validate("%A/%t %q %", Kind::Disc).unwrap_err().to_string();
        assert_eq!(message, "disc template string contains invalid variable(s): %t, %q, %");
        assert!(validate("%%", Kind::Track).is_err());
    }
}
