//! Tags and embedded cover art, for each kind of audio file.

use std::fs::File;
use std::path::Path;

use lofty::config::{ParseOptions, WriteOptions};
use lofty::file::AudioFile;
use lofty::flac::FlacFile;
use lofty::id3::v2::{ExtendedTextFrame, Frame, FrameId, Id3v2Tag, TextInformationFrame};
use lofty::iff::wav::WavFile;
use lofty::mp4::{Atom, AtomData, AtomIdent, Ilst, Mp4File};
use lofty::mpeg::MpegFile;
use lofty::ogg::tag::VorbisComments;
use lofty::ogg::{OggPictureStorage, OpusFile, VorbisFile};
use lofty::picture::{MimeType, Picture, PictureInformation, PictureType};
use lofty::tag::TagExt;
use lofty::TextEncoding;

use crate::art;
use crate::error::{Error, Result};
use crate::ffmpeg::Format;
use crate::metadata::DiscMetadata;
use crate::naming::HIDDEN_TRACK_TITLE;

/// Tags by their Vorbis comment name; each can have several values.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tags(Vec<(&'static str, Vec<String>)>);

impl Tags {
    fn add(&mut self, name: &'static str, values: impl IntoIterator<Item = impl ToString>) {
        let values: Vec<String> =
            values.into_iter().map(|v| v.to_string()).filter(|v| !v.is_empty()).collect();
        if !values.is_empty() {
            self.0.push((name, values));
        }
    }

    fn get(&self, name: &str) -> Option<&str> {
        self.0.iter().find(|(n, _)| *n == name).map(|(_, values)| values[0].as_str())
    }

    /// `number` or `number/total`
    fn position(&self, number: &str, total: &str) -> Option<String> {
        let number = self.get(number)?;
        Some(self.get(total).map_or(number.to_string(), |total| format!("{number}/{total}")))
    }
}

/// The tags of a track; number 0 is the audio hidden before track 1.
pub fn for_track(metadata: Option<&DiscMetadata>, number: usize, disc_id: &str, isrc: Option<&str>) -> Tags {
    let mut tags = Tags::default();
    let track = metadata.and_then(|m| m.track(number));
    if number > 0 {
        tags.add("MUSICBRAINZ_DISCID", [disc_id]);
    }
    let artist = metadata.map_or("Unknown Artist", |m| m.artist.as_str());
    if metadata.is_some() {
        tags.add("ALBUMARTIST", [artist]);
    }
    tags.add("ARTIST", [track.map_or(artist, |t| &t.artist)]);
    let untitled = if number == 0 && metadata.is_some() { HIDDEN_TRACK_TITLE } else { "Unknown Track" };
    tags.add("TITLE", [track.map_or(untitled, |t| &t.title)]);
    tags.add("ALBUM", [metadata.map_or("Unknown Album", |m| m.title.as_str())]);
    tags.add("TRACKNUMBER", [number]);
    if let Some(metadata) = metadata {
        tags.add("DATE", &metadata.date);
        tags.add("TRACKTOTAL", Some(metadata.tracks.len()).filter(|&count| count > 0));
        tags.add("DISCTOTAL", metadata.disc_total);
        tags.add("DISCNUMBER", metadata.disc_number);
        if let Some(track) = track {
            tags.add("MUSICBRAINZ_RELEASETRACKID", &track.mbid);
            tags.add("MUSICBRAINZ_TRACKID", &track.mbid_recording);
            tags.add("MUSICBRAINZ_ARTISTID", &track.mbid_artists);
            tags.add("MUSICBRAINZ_ALBUMID", &metadata.mbid);
            tags.add("MUSICBRAINZ_RELEASEGROUPID", &metadata.mbid_release_group);
            tags.add("MUSICBRAINZ_ALBUMARTISTID", &metadata.mbid_artists);
            tags.add("MUSICBRAINZ_WORKID", &track.mbid_works);
            tags.add("COMPOSER", &track.composers);
            tags.add("PERFORMER", &track.performers);
        }
    }
    tags.add("ISRC", isrc);
    tags
}

fn vorbis_comments(tags: &Tags) -> VorbisComments {
    let mut comments = VorbisComments::default();
    for (name, values) in &tags.0 {
        for value in values {
            comments.push(name.to_string(), value.clone());
        }
    }
    comments
}

fn id3(tags: &Tags) -> Id3v2Tag {
    let mut id3 = Id3v2Tag::default();
    let mut text = |id: &'static str, value: String| {
        let frame = TextInformationFrame::new(FrameId::Valid(id.into()), TextEncoding::UTF8, value);
        id3.insert(Frame::Text(frame));
    };
    if let Some(position) = tags.position("TRACKNUMBER", "TRACKTOTAL") {
        text("TRCK", position);
    }
    if let Some(position) = tags.position("DISCNUMBER", "DISCTOTAL") {
        text("TPOS", position);
    }
    let mut others = Vec::new();
    for (name, values) in &tags.0 {
        // ID3v2.4 separates several values with a null character.
        let value = values.join("\0");
        match *name {
            "ARTIST" => text("TPE1", value),
            "ALBUMARTIST" => text("TPE2", value),
            "TITLE" => text("TIT2", value),
            "ALBUM" => text("TALB", value),
            "DATE" => text("TDRC", value),
            "COMPOSER" => text("TCOM", value),
            "ISRC" => text("TSRC", value),
            "TRACKNUMBER" | "TRACKTOTAL" | "DISCNUMBER" | "DISCTOTAL" => {}
            name => others.push(ExtendedTextFrame::new(TextEncoding::UTF8, name, value)),
        }
    }
    for frame in others {
        id3.insert(Frame::UserText(frame));
    }
    id3
}

fn mp4(tags: &Tags) -> Ilst {
    let mut ilst = Ilst::default();
    for (name, ident) in [("TRACK", *b"trkn"), ("DISC", *b"disk")] {
        let number = |what: &str| -> u16 {
            tags.get(&format!("{name}{what}")).and_then(|v| v.parse().ok()).unwrap_or(0)
        };
        let ([a, b], [c, d]) = (number("NUMBER").to_be_bytes(), number("TOTAL").to_be_bytes());
        if tags.get(&format!("{name}NUMBER")).is_some() {
            // Track positions have two more bytes at the end than disc positions.
            let mut data = vec![0, 0, a, b, c, d];
            if name == "TRACK" {
                data.extend([0, 0]);
            }
            let data = AtomData::Unknown { code: lofty::mp4::DataType::Reserved, data };
            ilst.insert(Atom::new(AtomIdent::Fourcc(ident), data));
        }
    }
    for (name, values) in &tags.0 {
        let ident = match *name {
            "ARTIST" => AtomIdent::Fourcc(*b"\xa9ART"),
            "ALBUMARTIST" => AtomIdent::Fourcc(*b"aART"),
            "TITLE" => AtomIdent::Fourcc(*b"\xa9nam"),
            "ALBUM" => AtomIdent::Fourcc(*b"\xa9alb"),
            "DATE" => AtomIdent::Fourcc(*b"\xa9day"),
            "COMPOSER" => AtomIdent::Fourcc(*b"\xa9wrt"),
            "TRACKNUMBER" | "TRACKTOTAL" | "DISCNUMBER" | "DISCTOTAL" => continue,
            name => AtomIdent::Freeform { mean: "com.apple.iTunes".into(), name: name.into() },
        };
        let data = values.iter().map(|v| AtomData::UTF8(v.clone())).collect();
        if let Some(atom) = Atom::from_collection(ident, data) {
            ilst.insert(atom);
        }
    }
    ilst
}

/// Write tags and, if given, the front cover into an audio file.
pub fn write(path: &Path, format: Format, tags: &Tags, cover: Option<&art::Picture>) -> Result<()> {
    let picture = cover.map(|cover| {
        let mime = if cover.png { MimeType::Png } else { MimeType::Jpeg };
        let information =
            PictureInformation { width: cover.width, height: cover.height, color_depth: 24, num_colors: 0 };
        let picture =
            Picture::unchecked(cover.data.clone()).pic_type(PictureType::CoverFront).mime_type(mime).build();
        (picture, information)
    });
    save(path, format, tags, picture)
        .map_err(|e| Error::failed(format!("couldn't tag {}: {e}", path.display())))?;
    // A player that doesn't show the cover is only noticed much later.
    if cover.is_some() && !has_picture(path, format).unwrap_or(false) {
        return Err(Error::failed(format!(
            "the cover art is missing from {} after embedding it",
            path.display()
        )));
    }
    Ok(())
}

fn save(
    path: &Path,
    format: Format,
    tags: &Tags,
    picture: Option<(Picture, PictureInformation)>,
) -> std::result::Result<(), Box<dyn std::error::Error>> {
    let options = WriteOptions::default();
    match format {
        Format::Flac => {
            let mut file = FlacFile::read_from(&mut File::open(path)?, ParseOptions::new())?;
            file.set_vorbis_comments(vorbis_comments(tags));
            if let Some((picture, information)) = picture {
                file.insert_picture(picture, Some(information))?;
            }
            file.save_to_path(path, options)?;
        }
        Format::Opus | Format::Vorbis => {
            let mut comments = vorbis_comments(tags);
            if let Some((picture, information)) = picture {
                comments.insert_picture(picture, Some(information))?;
            }
            if format == Format::Opus {
                let mut file = OpusFile::read_from(&mut File::open(path)?, ParseOptions::new())?;
                file.set_vorbis_comments(comments);
                file.save_to_path(path, options)?;
            } else {
                let mut file = VorbisFile::read_from(&mut File::open(path)?, ParseOptions::new())?;
                file.set_vorbis_comments(comments);
                file.save_to_path(path, options)?;
            }
        }
        Format::Mp3 | Format::Wav => {
            let mut id3 = id3(tags);
            if let Some((mut picture, _)) = picture {
                picture.set_description(Some("cover".to_string()));
                id3.insert_picture(picture);
            }
            id3.save_to_path(path, options)?;
        }
        Format::Alac | Format::Aac => {
            let mut ilst = mp4(tags);
            if let Some((picture, _)) = picture {
                ilst.insert_picture(picture);
            }
            ilst.save_to_path(path, options)?;
        }
    }
    Ok(())
}

fn has_picture(path: &Path, format: Format) -> std::result::Result<bool, Box<dyn std::error::Error>> {
    let mut file = File::open(path)?;
    let options = ParseOptions::new();
    let in_id3 =
        |tag: Option<&Id3v2Tag>| tag.is_some_and(|t| t.into_iter().any(|f| matches!(f, Frame::Picture(_))));
    Ok(match format {
        Format::Flac => !FlacFile::read_from(&mut file, options)?.pictures().is_empty(),
        Format::Opus => !OpusFile::read_from(&mut file, options)?.vorbis_comments().pictures().is_empty(),
        Format::Vorbis => !VorbisFile::read_from(&mut file, options)?.vorbis_comments().pictures().is_empty(),
        Format::Mp3 => in_id3(MpegFile::read_from(&mut file, options)?.id3v2()),
        Format::Wav => in_id3(WavFile::read_from(&mut file, options)?.id3v2()),
        Format::Alac | Format::Aac => Mp4File::read_from(&mut file, options)?
            .ilst()
            .and_then(|ilst| ilst.pictures())
            .is_some_and(|mut pictures| pictures.next().is_some()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::ffmpeg;
    use crate::metadata::TrackMetadata;

    const COVER: &[u8] = include_bytes!("../tests/fixtures/76df3287-6cda-33eb-8e9a-044b5e15ffdd.jpg");

    fn disc() -> DiscMetadata {
        DiscMetadata {
            date: Some("2020-01-01".into()),
            disc_number: Some(1),
            disc_total: Some(2),
            mbid: Some("release".into()),
            mbid_artists: vec!["aa".into(), "ab".into()],
            tracks: vec![
                TrackMetadata {
                    artist: "Track Artist".into(),
                    title: "Tïtle".into(),
                    mbid_recording: Some("recording".into()),
                    composers: vec!["Composer A".into(), "Composer B".into()],
                    ..TrackMetadata::default()
                };
                12
            ],
            ..DiscMetadata::basic("Album Artist", "Album")
        }
    }

    #[test]
    fn tags_of_a_track() {
        let tags = for_track(Some(&disc()), 3, "discid", Some("US1234567890"));
        let expected: Vec<(&str, Vec<String>)> = [
            ("MUSICBRAINZ_DISCID", vec!["discid"]),
            ("ALBUMARTIST", vec!["Album Artist"]),
            ("ARTIST", vec!["Track Artist"]),
            ("TITLE", vec!["Tïtle"]),
            ("ALBUM", vec!["Album"]),
            ("TRACKNUMBER", vec!["3"]),
            ("DATE", vec!["2020-01-01"]),
            ("TRACKTOTAL", vec!["12"]),
            ("DISCTOTAL", vec!["2"]),
            ("DISCNUMBER", vec!["1"]),
            ("MUSICBRAINZ_TRACKID", vec!["recording"]),
            ("MUSICBRAINZ_ALBUMID", vec!["release"]),
            ("MUSICBRAINZ_ALBUMARTISTID", vec!["aa", "ab"]),
            ("COMPOSER", vec!["Composer A", "Composer B"]),
            ("ISRC", vec!["US1234567890"]),
        ]
        .into_iter()
        .map(|(name, values)| (name, values.into_iter().map(String::from).collect()))
        .collect();
        assert_eq!(tags.0, expected);
    }

    #[test]
    fn tags_of_hidden_and_unknown_tracks() {
        let hidden = for_track(Some(&disc()), 0, "discid", None);
        assert_eq!(hidden.get("TITLE"), Some("Hidden Track One Audio"));
        assert_eq!(hidden.get("ARTIST"), Some("Album Artist"));
        assert_eq!(hidden.get("MUSICBRAINZ_DISCID"), None);
        let unknown = for_track(None, 2, "discid", None);
        assert_eq!(unknown.get("TITLE"), Some("Unknown Track"));
        assert_eq!(unknown.get("ALBUMARTIST"), None);
        // FreeDB knows the disc but not its tracks.
        let freedb = for_track(Some(&DiscMetadata::basic("A", "T")), 2, "discid", None);
        assert_eq!((freedb.get("ARTIST"), freedb.get("TITLE")), (Some("A"), Some("Unknown Track")));
    }

    /// Everything ffprobe reads back from a file, in lower case.
    fn probe(path: &Path) -> String {
        let output = std::process::Command::new("ffprobe")
            .args(["-v", "error", "-show_streams", "-show_format"])
            .arg(path)
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap().to_lowercase()
    }

    #[test]
    fn every_format_keeps_tags_picture_and_audio() {
        let directory = tempfile::tempdir().unwrap();
        let config = Config::parse("x", "").unwrap();
        let (samples, wav) = ffmpeg::testing::tone(directory.path());
        let tags = for_track(Some(&disc()), 3, "discid", Some("US1234567890"));
        let cover = art::normalize(COVER, 1200, "jpeg").unwrap();
        for format in Format::ALL {
            // The encoder's output is tagged before it gets its final name.
            let path = directory.path().join(format!("{}.part", format.name()));
            ffmpeg::encode(&wav, &path, format, &config).unwrap();
            write(&path, format, &tags, None).unwrap();
            assert!(!has_picture(&path, format).unwrap(), "{format:?}");
            write(&path, format, &tags, Some(&cover)).unwrap();
            assert!(has_picture(&path, format).unwrap(), "{format:?}");
            ffmpeg::verify(&samples, &path, format).unwrap();

            let info = probe(&path);
            for expected in
                ["artist=track artist", "title=tïtle", "date=2020-01-01", "=recording", "composer a"]
            {
                assert!(info.contains(expected), "{format:?}: no {expected} in {info}");
            }
            assert!(info.contains("track=3/12") || info.contains("track=3"), "{format:?}: {info}");
            assert_eq!(info.matches("us1234567890").count(), 1, "{format:?}: {info}");
        }
    }
}
