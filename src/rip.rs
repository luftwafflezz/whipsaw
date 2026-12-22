//! Ripping the tracks of a disc and writing everything that goes with them.

use std::path::Path;

use crate::accuraterip;
use crate::art;
use crate::audio;
use crate::cdparanoia::Reader;
use crate::cleanup::Scratch;
use crate::config::Config;
use crate::error::{Error, Result};
use crate::ffmpeg::{self, Format};
use crate::frames::FRAMES_PER_SECOND;
use crate::http::Http;
use crate::naming::Names;
use crate::paths::{relative_path, shrink_path, truncate_filename};
use crate::result::{RipResult, TrackResult};
use crate::riplog;
use crate::tags;

/// What to do and how often to try.
pub struct Ripper<'a> {
    pub reader: Reader<'a>,
    pub config: &'a Config,
    pub format: Format,
    pub names: Names<'a>,
    pub output_directory: &'a str,
    pub track_template: &'a str,
    /// Cover art to put into the tracks.
    pub cover: Option<&'a art::Picture>,
    /// How often to try to read a track; `None` for as often as it takes.
    pub max_retries: Option<u32>,
    /// Go on with the next track if one can't be read.
    pub keep_going: bool,
}

/// Audio that was read twice with the same result.
struct Audio {
    samples: Vec<u8>,
    /// Holds the samples as a WAV file.
    file: Scratch,
}

/// Create the directory a file is going to be in.
pub fn create_parent(path: &str) -> Result<()> {
    if let Some(parent) = Path::new(path).parent().filter(|p| !p.as_os_str().is_empty() && !p.exists()) {
        info!("creating output directory {}", parent.display());
        std::fs::create_dir_all(parent).map_err(|e| Error::refused(format!("{}: {e}", parent.display())))?;
    }
    Ok(())
}

pub fn write_file(path: &str, contents: impl AsRef<[u8]>) -> Result<()> {
    std::fs::write(path, contents).map_err(|e| Error::failed(format!("{path}: {e}")))
}

impl Ripper<'_> {
    /// Rip all tracks, adding them to `result` and their files to its table.
    pub fn rip_tracks(&self, result: &mut RipResult) -> Result<()> {
        self.reader.warn_about_limits(&result.table);
        if let Some((start, stop)) = result.table.hidden_track() {
            info!("found Hidden Track One Audio from frame {start} to {stop}");
            self.rip_track(result, 0, start, stop)?;
        }
        for number in 1..=result.table.tracks.len() {
            if result.table.tracks[number - 1].audio {
                let (start, stop) = (result.table.track_start(number), result.table.track_end(number));
                self.rip_track(result, number, start, stop)?;
            } else {
                warning!("skipping data track {number}, not implemented");
            }
        }
        Ok(())
    }

    fn rip_track(&self, result: &mut RipResult, number: usize, start: i64, stop: i64) -> Result<()> {
        let table = &mut result.table;
        let name = self.names.path(self.output_directory, self.track_template, Some(number));
        let mut path = format!("{name}.{}", self.format.extension());
        let mut track = TrackResult { number, ..TrackResult::default() };
        let mut isrc = None;
        if let Some(details) = number.checked_sub(1).map(|i| &table.tracks[i]) {
            track.pregap = details.pregap();
            track.pre_emphasis = Some(details.pre_emphasis);
            isrc = details.isrc.as_deref();
        }

        match self.read_until_good(table, &mut track, start, stop, &path)? {
            Some(audio) if number > 0 || track.peak > 0 => {
                let tags = tags::for_track(self.names.metadata, number, self.names.disc_id, isrc);
                path = self.save(&audio, &path, &tags)?;
                info!("CRCs match for track {number}");
                println!("Peak level: {:.6}", f64::from(track.peak) / 32768.0);
                println!("Rip quality: {:.2}%", track.quality * 100.0);
                if number > 0 {
                    // Numbered by their place among the audio tracks, which
                    // is what AccurateRip knows.
                    let place = table.tracks[..number].iter().filter(|t| t.audio).count();
                    let local = audio::accuraterip_checksums(&audio.samples, place, table.audio_tracks());
                    track.accuraterip.local = Some(local);
                }
                track.filename = Some(path);
            }
            Some(_) => info!("HTOA discarded, contains digital silence"),
            None => {
                warning!("track {number} failed to rip");
                println!("Skipping CRC comparison for track {number} due to rip failure");
                track.skipped = true;
                if number > 0 {
                    track.filename = Some(path);
                } else {
                    info!("HTOA could not be ripped, discarded");
                }
            }
        }

        let first = if number == 0 { (1, 0) } else { (number, 1) };
        table.set_file(first.0, first.1, track.filename.as_deref(), stop - start + 1, number as i64);
        result.tracks.push(track);
        Ok(())
    }

    /// Read a track until two reads agree. `None` if that didn't happen but
    /// the rip is supposed to go on.
    fn read_until_good(
        &self,
        table: &crate::table::Table,
        track: &mut TrackResult,
        start: i64,
        stop: i64,
        path: &str,
    ) -> Result<Option<Audio>> {
        let number = track.number;
        let name = path.rsplit('/').next().unwrap_or(path);
        let mut attempt = 1;
        loop {
            let again = if attempt > 1 { format!(" (try {attempt})") } else { String::new() };
            let what = format!("track {number} of {}{again}", table.tracks.len());
            info!("ripping {what}: {name}");
            match self.read_twice(table, track, start, stop, &what) {
                Ok(audio) => return Ok(Some(audio)),
                Err(e @ Error::MissingDependency(_)) => return Err(e),
                Err(e) => warning!("{e}"),
            }
            if self.max_retries.is_some_and(|max| attempt >= max) {
                critical!("giving up on track {number} after {attempt} times");
                if self.keep_going {
                    return Ok(None);
                }
                return Err(Error::refused(format!(
                    "track can't be ripped. Rip attempts number is equal to {attempt}"
                )));
            }
            attempt += 1;
        }
    }

    fn read_twice(
        &self,
        table: &crate::table::Table,
        track: &mut TrackResult,
        start: i64,
        stop: i64,
        what: &str,
    ) -> Result<Audio> {
        let directory = Scratch::directory()?;
        let wav = directory.path().join("track.wav");
        let test = self.reader.read(table, start, stop, &wav, &format!("Reading {what}"))?;
        let test_crc = audio::crc32(&audio::read_wav(&wav)?);
        let copy = self.reader.read(table, start, stop, &wav, &format!("Verifying {what}"))?;
        let samples = audio::read_wav(&wav)?;
        let copy_crc = audio::crc32(&samples);
        if test_crc != copy_crc {
            return Err(Error::failed(format!(
                "read and verify failed: checksums do not match, {test_crc:08x} {copy_crc:08x}"
            )));
        }
        track.test_crc = Some(test_crc);
        track.copy_crc = Some(copy_crc);
        track.quality = test.quality.max(copy.quality);
        track.copy_speed = copy.speed;
        track.peak = audio::peak(&samples);
        Ok(Audio { samples, file: directory })
    }

    /// Encode, check and tag the audio, and only then give it its final name.
    /// Returns that name, which is a shorter one if `path` is too long.
    fn save(&self, audio: &Audio, path: &str, tags: &tags::Tags) -> Result<String> {
        create_parent(path)?;
        let mut path = path.to_string();
        let mut part = format!("{path}.part");
        match std::fs::File::create(&part) {
            Err(e) if e.raw_os_error() == Some(libc::ENAMETOOLONG) => {
                path = truncate_filename(&shrink_path(&path));
                part = truncate_filename(&format!("{path}.part"));
                info!("name too long, using {path}");
                create_parent(&path)?;
            }
            Err(e) => return Err(Error::failed(format!("{part}: {e}"))),
            Ok(_) => {}
        }
        let part = Scratch::adopt(part.into());
        ffmpeg::encode(&audio.file.path().join("track.wav"), part.path(), self.format, self.config)?;
        ffmpeg::verify(&audio.samples, part.path(), self.format)?;
        tags::write(part.path(), self.format, tags, self.cover)?;
        part.persist(Path::new(&path)).map_err(|e| Error::failed(format!("{path}: {e}")))?;
        Ok(path)
    }
}

fn m3u(result: &RipResult, m3u_path: &str) -> String {
    let mut text = String::from("#EXTM3U\n");
    for track in result.tracks.iter().filter(|t| !t.skipped) {
        let Some(filename) = &track.filename else { continue };
        let frames = match track.number {
            0 => result.table.track_start(1),
            number => result.table.track_length(number),
        };
        let target = relative_path(filename, m3u_path);
        text.push_str(&format!("#EXTINF:{},{target}\n{target}\n", frames / FRAMES_PER_SECOND));
    }
    text
}

/// Write the cue sheet, playlist and log of a finished rip, checking it
/// against AccurateRip on the way.
pub fn finish(http: &dyn Http, result: &mut RipResult, disc_name: &str) -> Result<()> {
    let file = |extension: &str| truncate_filename(&format!("{disc_name}.{extension}"));
    let cue = file("cue");
    if result.tracks.iter().any(|t| t.filename.is_some()) {
        write_file(&cue, result.table.cue(&cue)?)?;
    } else {
        warning!("no track was ripped, not writing a cue sheet");
    }
    let playlist = file("m3u");
    write_file(&playlist, m3u(result, &playlist))?;

    let skipped = result.tracks.iter().filter(|t| t.skipped && t.filename.is_some()).count();
    if skipped > 0 {
        warning!(
            "the generated cue sheet references {skipped} track(s) which failed to rip so the associated \
             file(s) won't be available"
        );
    }
    match accuraterip::fetch(http, &result.table.accuraterip_path()) {
        Ok(responses) => {
            info!("{} AccurateRip response(s) found", responses.len());
            accuraterip::verify(&mut result.tracks, &responses);
        }
        Err(Error::EntryNotFound) => warning!("AccurateRip entry not found"),
        Err(e) => warning!("{e}"),
    }
    print!("{}", accuraterip::report(&result.tracks));
    write_file(&file("log"), riplog::create(result, std::time::SystemTime::now()))
}
