//! A finished rip: the audio that a cue sheet describes.

use std::collections::HashMap;
use std::path::Path;

use crate::audio;
use crate::cue::{self, Cue};
use crate::error::{Error, Result};
use crate::ffmpeg;
use crate::paths::find_referenced_file;
use crate::table::{Index, Table, Track};

pub struct Image {
    /// The layout of the disc as far as it follows from the files.
    pub table: Table,
    /// The samples of each track.
    pub tracks: Vec<Vec<u8>>,
}

/// Decode the files of a cue sheet, by the names it has for them.
fn decode_files(path: &Path, cue: &Cue) -> Result<HashMap<String, Vec<u8>>> {
    let mut files = HashMap::new();
    for name in cue.tracks.iter().flat_map(|t| t.indexes.values()).filter_map(|i| i.path.as_ref()) {
        if files.contains_key(name) {
            continue;
        }
        let file = find_referenced_file(path, name)
            .ok_or_else(|| Error::refused(format!("{}: can't find the file {name}", path.display())))?;
        let samples = ffmpeg::decode(&file)?;
        if audio::length_in_frames(&samples).is_none() {
            return Err(Error::refused(format!(
                "{} isn't a whole number of CD frames long; only lossless rips can be verified",
                file.display()
            )));
        }
        files.insert(name.clone(), samples);
    }
    Ok(files)
}

impl Image {
    pub fn open(path: &Path) -> Result<Self> {
        let cue = cue::read(path)?;
        let files = decode_files(path, &cue)?;
        Image::assemble(&cue, &files).ok_or_else(|| {
            Error::refused(format!("{}: the files are shorter than the cue sheet says", path.display()))
        })
    }

    fn assemble(cue: &Cue, files: &HashMap<String, Vec<u8>>) -> Option<Self> {
        let audio_tracks: Vec<&Track> = cue.tracks.iter().filter(|t| t.audio).collect();
        let place = |index: &Index| -> Option<(i64, &[u8], usize)> {
            let samples = files.get(index.path.as_ref()?)?;
            Some((
                index.counter?,
                samples,
                usize::try_from(index.relative?).ok()? * crate::frames::BYTES_PER_FRAME as usize,
            ))
        };

        // What comes before track 1: silence that isn't in any file, or
        // audio in the same file or in one of its own.
        let first = audio_tracks.first()?;
        let mut position = cue.pregap;
        let start = &first.indexes[&1];
        position += match first.indexes.get(&0) {
            Some(hidden) if hidden.counter != start.counter => {
                audio::length_in_frames(files.get(hidden.path.as_ref()?)?)?
            }
            _ => start.relative?,
        };

        let mut table = Table::default();
        let mut tracks = Vec::new();
        for (i, track) in audio_tracks.iter().enumerate() {
            let (counter, samples, begin) = place(&track.indexes[&1])?;
            let next =
                audio_tracks.get(i + 1).map(|t| place(&t.indexes[&1])).map_or(Some(None), |p| p.map(Some))?;
            let audio = match next {
                Some((next_counter, _, end)) if next_counter == counter => samples.get(begin..end)?.to_vec(),
                // The next file can start with the end of this track.
                Some((_, next_samples, end)) => [samples.get(begin..)?, next_samples.get(..end)?].concat(),
                None => samples.get(begin..)?.to_vec(),
            };
            let mut entry = Track::new(i + 1, true);
            entry.indexes.insert(1, Index { absolute: Some(position), ..Index::default() });
            table.tracks.push(entry);
            position += audio::length_in_frames(&audio)?;
            tracks.push(audio);
        }
        table.leadout = position;
        Some(Image { table, tracks })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frames::BYTES_PER_FRAME;

    fn frames(count: usize, value: u8) -> Vec<u8> {
        vec![value; count * BYTES_PER_FRAME as usize]
    }

    fn assemble(cue: &str, files: &[(&str, Vec<u8>)]) -> Option<(Vec<i64>, i64, Vec<usize>)> {
        let files = files.iter().map(|(name, samples)| (name.to_string(), samples.clone())).collect();
        let image = Image::assemble(&cue::parse(cue).unwrap(), &files)?;
        let starts = (1..=image.tracks.len()).map(|n| image.table.track_start(n)).collect();
        let lengths = image.tracks.iter().map(|t| t.len() / BYTES_PER_FRAME as usize).collect();
        Some((starts, image.table.leadout, lengths))
    }

    #[test]
    fn one_file_per_track() {
        let cue = "FILE \"1\" WAVE\n  TRACK 01 AUDIO\n    PREGAP 00:00:32\n    INDEX 01 00:00:00\n  \
                   TRACK 02 AUDIO\n    INDEX 00 00:01:00\nFILE \"2\" WAVE\n    INDEX 01 00:00:00\n";
        let files = [("1", frames(100, 1)), ("2", frames(50, 2))];
        assert_eq!(assemble(cue, &files), Some((vec![32, 132], 182, vec![100, 50])));
    }

    #[test]
    fn hidden_track_in_its_own_file() {
        let cue = "FILE \"0\" WAVE\n  TRACK 01 AUDIO\n    INDEX 00 00:00:00\nFILE \"1\" WAVE\n    INDEX 01 00:00:00\n";
        let files = [("0", frames(75, 1)), ("1", frames(50, 2))];
        assert_eq!(assemble(cue, &files), Some((vec![75], 125, vec![50])));
    }

    #[test]
    fn everything_in_one_file() {
        let cue = "FILE \"a\" WAVE\n  TRACK 01 AUDIO\n    INDEX 00 00:00:00\n    INDEX 01 00:00:10\n  \
                   TRACK 02 AUDIO\n    INDEX 01 00:01:00\n";
        assert_eq!(assemble(cue, &[("a", frames(100, 1))]), Some((vec![10, 75], 100, vec![65, 25])));
        assert_eq!(assemble(cue, &[("a", frames(50, 1))]), None);
    }

    #[test]
    fn gap_at_the_start_of_the_next_file() {
        let cue = "FILE \"1\" WAVE\n  TRACK 01 AUDIO\n    INDEX 01 00:00:00\nFILE \"2\" WAVE\n  \
                   TRACK 02 AUDIO\n    INDEX 00 00:00:00\n    INDEX 01 00:00:05\n";
        let files = [("1", frames(100, 1)), ("2", frames(50, 2))];
        assert_eq!(assemble(cue, &files), Some((vec![0, 105], 150, vec![105, 45])));
    }
}
