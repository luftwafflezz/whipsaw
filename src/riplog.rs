//! The rip log: what was done, how, and how well it went.

use std::sync::LazyLock;
use std::time::{SystemTime, UNIX_EPOCH};

use regex::Regex;
use sha2::{Digest, Sha256};

use crate::accuraterip::Match;
use crate::frames::frames_to_msf;
use crate::result::{RipResult, TrackResult};
use crate::yaml::{self, Yaml};

static CREATION_DATE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^(Log creation date: )'(.*)'$").unwrap());
static SECTION_END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^(  .*)\n([A-Z].+)").unwrap());
static TRACK_END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^(    .*)\n(  [0-9]+)").unwrap());

type Map = Vec<(String, Yaml)>;

fn add(map: &mut Map, key: impl ToString, value: impl Into<Yaml>) {
    map.push((key.to_string(), value.into()));
}

/// `YYYY-MM-DDTHH:MM:SSZ`
fn timestamp(time: SystemTime) -> String {
    let seconds = time.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    // Count in 400-year cycles of years that start in March, so that leap
    // days come last. See "chrono-Compatible Low-Level Date Algorithms".
    let days = seconds / 86400 + 719_468;
    let day_of_era = days % 146_097;
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 { shifted_month + 3 } else { shifted_month - 9 };
    let year = days / 146_097 * 400 + year_of_era + u64::from(month <= 2);
    let (hour, minute, second) = (seconds / 3600 % 24, seconds / 60 % 60, seconds % 60);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn toc_entry(start: i64, end: i64) -> Yaml {
    let mut entry = Map::new();
    add(&mut entry, "Start", frames_to_msf(start));
    add(&mut entry, "Length", frames_to_msf(end + 1 - start));
    add(&mut entry, "Start sector", start);
    add(&mut entry, "End sector", end);
    Yaml::Map(entry)
}

fn accuraterip(track: &TrackResult, local: Option<u32>, found: Option<Match>) -> Yaml {
    let status = &track.accuraterip;
    let mut entry = Map::new();
    let mismatch = status.best.filter(|_| status.v1.is_none() && status.v2.is_none());
    match (local, found.or(mismatch)) {
        (Some(local), Some(remote)) => {
            let result = if found.is_some() { "Found, exact match" } else { "Found, NO exact match" };
            add(&mut entry, "Result", result);
            add(&mut entry, "Confidence", i64::from(remote.confidence));
            add(&mut entry, "Local CRC", format!("{local:08X}"));
            add(&mut entry, "Remote CRC", format!("{:08X}", remote.checksum));
        }
        _ if track.number != 0 => add(&mut entry, "Result", "Track not present in AccurateRip database"),
        _ => {}
    }
    Yaml::Map(entry)
}

fn track_entry(track: &TrackResult, filename: &str) -> Yaml {
    let mut entry = Map::new();
    add(&mut entry, "Filename", filename);
    if track.pregap != 0 {
        add(&mut entry, "Pre-gap length", frames_to_msf(track.pregap));
    }
    let peak = format!("{:.6}", f64::from(track.peak) / 32768.0);
    add(&mut entry, "Peak level", Yaml::Float(peak.parse().unwrap_or(0.0)));
    add(&mut entry, "Pre-emphasis", track.pre_emphasis.then_some(true));
    if track.copy_speed > 0.0 {
        add(&mut entry, "Extraction speed", format!("{:.1} X", track.copy_speed));
    }
    if track.quality > 0.001 {
        add(&mut entry, "Extraction quality", format!("{:.2} %", track.quality * 100.0));
    }
    for (key, crc) in [("Test CRC", track.test_crc), ("Copy CRC", track.copy_crc)] {
        if let Some(crc) = crc {
            add(&mut entry, key, format!("{crc:08X}"));
        }
    }
    let status = &track.accuraterip;
    add(&mut entry, "AccurateRip v1", accuraterip(track, status.local.map(|l| l.0), status.v1));
    add(&mut entry, "AccurateRip v2", accuraterip(track, status.local.map(|l| l.1), status.v2));
    add(
        &mut entry,
        "Status",
        if track.skipped {
            "Track not ripped (skipped)"
        } else if track.test_crc == track.copy_crc {
            "Copy OK"
        } else {
            "Error, CRC mismatch"
        },
    );
    Yaml::Map(entry)
}

fn accuraterip_summary(tracks: &[&TrackResult]) -> String {
    let count = tracks.iter().filter(|t| t.number != 0).count();
    let accurate = tracks.iter().filter(|t| t.accuraterip.v1.is_some() || t.accuraterip.v2.is_some()).count();
    if tracks.iter().all(|t| t.accuraterip.best.is_none()) {
        "None of the tracks are present in the AccurateRip database".to_string()
    } else if accurate == 0 {
        "No tracks could be verified as accurate \
         (you may have a different pressing from the one(s) in the database)"
            .to_string()
    } else if accurate < count {
        format!("Some tracks could not be verified as accurate ({}/{count} got no match)", count - accurate)
    } else {
        "All tracks accurately ripped".to_string()
    }
}

/// The complete text of the log.
pub fn create(result: &RipResult, time: SystemTime) -> String {
    let table = &result.table;
    let mut log = Map::new();
    add(&mut log, "Log created by", format!("whipsaw {} (internal logger)", crate::VERSION));
    add(&mut log, "Log creation date", timestamp(time));

    let mut ripping = Map::new();
    let drive = result.drive.as_ref().map(|d| format!("{}{} (revision {})", d.vendor, d.model, d.release));
    add(&mut ripping, "Drive", drive);
    add(&mut ripping, "Extraction engine", format!("cdparanoia {}", result.cdparanoia_version));
    add(&mut ripping, "Defeat audio cache", result.defeats_cache);
    add(&mut ripping, "Read offset correction", i64::from(result.offset));
    add(&mut ripping, "Overread into lead-out", result.overread);
    add(&mut ripping, "Gap detection", format!("cdrdao {}", result.cdrdao_version));
    add(&mut ripping, "CD-R detected", result.is_cdr);
    add(&mut ripping, "Output format", result.output_format.clone());
    add(&mut log, "Ripping phase information", Yaml::Map(ripping));

    let metadata = result.metadata.as_ref();
    let mut release = Map::new();
    let known = |text: Option<&String>, unknown: &str| {
        text.filter(|t| !t.is_empty()).cloned().unwrap_or_else(|| unknown.to_string())
    };
    add(&mut release, "Artist", known(metadata.map(|m| &m.artist), "Unknown Artist"));
    add(&mut release, "Title", known(metadata.map(|m| &m.release_title), "Unknown Title"));
    let mut disc = Map::new();
    add(&mut disc, "Release", Yaml::Map(release));
    add(&mut disc, "CDDB Disc ID", table.cddb_disc_id());
    add(&mut disc, "MusicBrainz Disc ID", table.musicbrainz_disc_id());
    add(&mut disc, "MusicBrainz lookup URL", result.musicbrainz_url.clone());
    if let Some(metadata) = metadata {
        add(&mut disc, "MusicBrainz Release URL", metadata.url.clone());
    }
    add(&mut disc, "Metadata source", result.metadata_source);
    add(&mut disc, "Cover art source", result.cover_art_source.clone());
    add(&mut log, "CD metadata", Yaml::Map(disc));

    let mut toc = Map::new();
    if let Some((start, end)) = table.hidden_track() {
        if table.tracks[0].indexes[&0].path.is_some() {
            add(&mut toc, 0, toc_entry(start, end));
        }
    }
    for track in &table.tracks {
        add(
            &mut toc,
            track.number,
            toc_entry(table.track_start(track.number), table.track_end(track.number)),
        );
    }
    add(&mut log, "TOC", Yaml::Map(toc));

    let tracks: Vec<&TrackResult> = result.tracks.iter().filter(|t| t.filename.is_some()).collect();
    let mut entries = Map::new();
    for track in &tracks {
        add(&mut entries, track.number, track_entry(track, track.filename.as_deref().unwrap_or_default()));
    }
    add(&mut log, "Tracks", Yaml::Map(entries));

    let mut report = Map::new();
    add(&mut report, "AccurateRip summary", accuraterip_summary(&tracks));
    let health = if tracks.iter().any(|t| !t.skipped && t.test_crc != t.copy_crc) {
        "There were errors"
    } else if tracks.iter().any(|t| t.skipped) {
        "Some tracks were not ripped (skipped)"
    } else {
        "No errors occurred"
    };
    add(&mut report, "Health status", health);
    add(&mut report, "EOF", "End of status report");
    add(&mut log, "Conclusive status report", Yaml::Map(report));

    let text = yaml::dump(&log);
    let text = CREATION_DATE.replace(&text, "$1$2\n");
    let text = SECTION_END.replace_all(&text, "$1\n\n$2");
    let text = TRACK_END.replace_all(&text, "$1\n\n$2");
    let hash: String = Sha256::digest(text.as_bytes()).iter().map(|byte| format!("{byte:02X}")).collect();
    format!("{text}\nSHA-256 hash: {hash}\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accuraterip::TrackStatus;
    use crate::config::DriveId;
    use crate::metadata::DiscMetadata;
    use crate::table::{Index, Table, Track};

    fn track(
        number: usize,
        name: &str,
        peak: u32,
        speed: f64,
        crc: u32,
        v1: (u32, u8),
        v2: (u32, u8),
    ) -> TrackResult {
        let found = |(checksum, confidence)| Some(Match { checksum, confidence });
        TrackResult {
            number,
            filename: Some(format!(
                "./soundtrack/Various Artists - Shark Tale - Motion Picture Soundtrack/{name}.flac"
            )),
            peak,
            quality: 1.0,
            copy_speed: speed,
            test_crc: Some(crc),
            copy_crc: Some(crc),
            accuraterip: TrackStatus {
                local: Some((v1.0, v2.0)),
                v1: found(v1),
                v2: found(v2),
                best: found(v1),
            },
            ..TrackResult::default()
        }
    }

    fn rip() -> RipResult {
        let mut table = Table { leadout: 227889, ..Table::default() };
        let offsets =
            [150, 16414, 33638, 51378, 69369, 88891, 104871, 121645, 138672, 160748, 178096, 194680, 212628];
        for (i, offset) in offsets.into_iter().enumerate() {
            let mut track = Track::new(i + 1, true);
            track.indexes.insert(1, Index { absolute: Some(offset - 150), ..Index::default() });
            table.tracks.push(track);
        }
        RipResult {
            offset: 6,
            musicbrainz_url: table.musicbrainz_submit_url("https://musicbrainz.org"),
            table,
            metadata: Some(DiscMetadata::basic("Example - Symbol - Artist", "Album With: - Dashes")),
            drive: Some(DriveId {
                vendor: "HL-DT-STBD-RE  ".into(),
                model: "WH14NS40".into(),
                release: "1.03".into(),
            }),
            cdrdao_version: "1.2.4".into(),
            cdparanoia_version: "cdparanoia III 10.2 libcdio 2.0.0 x86_64-pc-linux-gnu".into(),
            defeats_cache: Some(true),
            tracks: vec![
                track(
                    1,
                    "01. Sean Paul & Ziggy Marley - Three Little Birds",
                    29503,
                    7.0,
                    0x0025D726,
                    (0x95E6A189, 14),
                    (0x113FA733, 11),
                ),
                track(
                    2,
                    "02. Christina Aguilera feat. Missy Elliott - Car Wash (Shark Tale mix)",
                    31862,
                    7.7,
                    0xF77C14CB,
                    (0x0B3316DB, 14),
                    (0xA0AE0E57, 10),
                ),
            ],
            ..RipResult::default()
        }
    }

    const CREATED: u64 = 1_572_099_902;

    fn log(result: &RipResult) -> String {
        create(result, UNIX_EPOCH + std::time::Duration::from_secs(CREATED))
    }

    #[test]
    fn looks_like_it_always_has() {
        let actual = log(&rip());
        let expected = include_str!("../tests/fixtures/rip.log");
        // The reference log was made from a table with only two tracks and
        // metadata that didn't say where it came from.
        let (start, end) = (actual.find("\n\n  3:\n").unwrap(), actual.find("\n\nTracks:").unwrap());
        let actual = format!("{}{}", &actual[..start], &actual[end..]);
        let actual = actual.replace("  MusicBrainz Release URL:\n", "");
        let lines = |text: &str| -> Vec<String> {
            let lines: Vec<&str> = text.lines().collect();
            lines[1..lines.len() - 1].iter().map(|l| l.to_string()).collect()
        };
        assert_eq!(lines(&actual), lines(expected));
        assert_eq!(
            actual.lines().next().unwrap(),
            format!("Log created by: whipsaw {} (internal logger)", crate::VERSION)
        );
    }

    #[test]
    fn hash_covers_everything_before_it() {
        let log = log(&rip());
        let (text, hash) = log.trim_end().rsplit_once("\nSHA-256 hash: ").unwrap();
        let expected: String = Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02X}")).collect();
        assert_eq!(hash, expected);
    }

    #[test]
    fn hidden_and_skipped_tracks() {
        let mut result = rip();
        let hidden = Index { absolute: Some(0), path: Some("00.flac".into()), ..Index::default() };
        result.table.tracks[0].indexes.insert(0, hidden);
        result.table.tracks[0].indexes.get_mut(&1).unwrap().absolute = Some(32);
        result.tracks.insert(
            0,
            TrackResult {
                number: 0,
                filename: Some("00.flac".into()),
                test_crc: Some(1),
                copy_crc: Some(1),
                ..TrackResult::default()
            },
        );
        result.tracks[2] = TrackResult {
            number: 2,
            filename: Some("02.flac".into()),
            skipped: true,
            ..TrackResult::default()
        };
        let log = log(&result);
        assert!(log.contains("TOC:\n  0:\n    Start: 00:00:00\n    Length: 00:00:32\n"));
        assert!(log.contains("    AccurateRip v1: {}\n    AccurateRip v2: {}\n    Status: Copy OK\n\n  1:"));
        assert!(log.contains("Some tracks could not be verified as accurate (1/2 got no match)"));
        assert!(log.contains("Health status: Some tracks were not ripped (skipped)"));
    }

    #[test]
    fn different_pressing() {
        let mut result = rip();
        for track in &mut result.tracks {
            track.accuraterip.v1 = None;
            track.accuraterip.v2 = None;
            track.accuraterip.best = Some(Match { checksum: 0xDEADBEEF, confidence: 9 });
        }
        let log = log(&result);
        assert!(log.contains("Result: Found, NO exact match\n      Confidence: 9\n"));
        assert!(log.contains("No tracks could be verified as accurate (you may have"));
    }

    #[test]
    fn timestamps() {
        let at = |seconds| timestamp(UNIX_EPOCH + std::time::Duration::from_secs(seconds));
        assert_eq!(at(CREATED), "2019-10-26T14:25:02Z");
        assert_eq!(at(0), "1970-01-01T00:00:00Z");
        assert_eq!(at(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(at(1_735_689_599), "2024-12-31T23:59:59Z");
    }
}
