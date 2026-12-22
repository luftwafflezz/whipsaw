//! Encoding with ffmpeg, and making sure the result is right.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};

use crate::audio;
use crate::config::Config;
use crate::error::{Error, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Flac,
    Wav,
    Alac,
    Mp3,
    Opus,
    Vorbis,
    Aac,
}

impl Format {
    pub const ALL: [Format; 7] =
        [Format::Flac, Format::Wav, Format::Alac, Format::Mp3, Format::Opus, Format::Vorbis, Format::Aac];

    /// The name used in the configuration file.
    pub fn name(self) -> &'static str {
        match self {
            Format::Flac => "flac",
            Format::Wav => "wav",
            Format::Alac => "alac",
            Format::Mp3 => "mp3",
            Format::Opus => "opus",
            Format::Vorbis => "vorbis",
            Format::Aac => "aac",
        }
    }

    pub fn from_name(name: &str) -> Result<Self> {
        Format::ALL.into_iter().find(|f| f.name() == name.to_lowercase()).ok_or_else(|| {
            let names = Format::ALL.map(Format::name).join(", ");
            Error::refused(format!("[encoding] format: unknown format '{name}' (choose from {names})"))
        })
    }

    pub fn extension(self) -> &'static str {
        match self {
            Format::Alac | Format::Aac => "m4a",
            Format::Vorbis => "ogg",
            other => other.name(),
        }
    }

    pub fn is_lossless(self) -> bool {
        matches!(self, Format::Flac | Format::Wav | Format::Alac)
    }

    fn codec(self) -> &'static str {
        match self {
            Format::Flac => "flac",
            Format::Wav => "pcm_s16le",
            Format::Alac => "alac",
            Format::Mp3 => "libmp3lame",
            Format::Opus => "libopus",
            Format::Vorbis => "libvorbis",
            Format::Aac => "aac",
        }
    }

    fn container(self) -> &'static str {
        match self {
            Format::Alac | Format::Aac => "mp4",
            Format::Opus | Format::Vorbis => "ogg",
            other => other.name(),
        }
    }

    fn quality_arguments(self, config: &Config) -> Vec<String> {
        match self {
            Format::Flac => vec!["-compression_level".into(), config.flac_compression_level().to_string()],
            Format::Mp3 => vec!["-q:a".into(), config.mp3_quality().to_string()],
            Format::Opus => vec!["-b:a".into(), config.opus_bitrate()],
            Format::Aac => vec!["-b:a".into(), config.aac_bitrate()],
            Format::Wav | Format::Alac | Format::Vorbis => Vec::new(),
        }
    }

    /// How many samples a lossy encoder may add or drop at the ends.
    fn length_tolerance(self) -> usize {
        match self {
            Format::Aac => 2048,
            Format::Opus => 2000,
            _ => 200,
        }
    }
}

fn ffmpeg() -> Command {
    let mut command = Command::new("ffmpeg");
    command.args(["-nostdin", "-hide_banner", "-loglevel", "error"]).stdin(Stdio::null());
    command
}

fn run(command: &mut Command, what: &str) -> Result<Vec<u8>> {
    let output = command.output().map_err(|e| Error::from_spawn("ffmpeg", e))?;
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr);
        return Err(Error::failed(format!("ffmpeg failed to {what}: {}", message.trim_end())));
    }
    Ok(output.stdout)
}

/// A path that ffmpeg can't mistake for an option or a URL.
fn file(path: &Path) -> std::ffi::OsString {
    let mut argument = std::ffi::OsString::from("file:");
    argument.push(path);
    argument
}

/// Make sure that ffmpeg is there and can write `format`.
pub fn check_available(format: Format) -> Result<()> {
    let listing = run(ffmpeg().arg("-encoders"), "list its encoders")?;
    let listing = String::from_utf8_lossy(&listing);
    if listing.lines().any(|line| line.split_whitespace().nth(1) == Some(format.codec())) {
        Ok(())
    } else {
        Err(Error::refused(format!(
            "this ffmpeg can't encode to {}: it was built without {}",
            format.name(),
            format.codec()
        )))
    }
}

pub fn encode(input: &Path, output: &Path, format: Format, config: &Config) -> Result<()> {
    let mut command = ffmpeg();
    command.arg("-y").arg("-i").arg(file(input)).args(["-map_metadata", "-1", "-c:a", format.codec()]);
    command.args(format.quality_arguments(config)).args(["-f", format.container()]).arg(file(output));
    run(&mut command, &format!("encode to {}", format.name())).map(drop)
}

/// Decode a file to 16-bit 44.1 kHz stereo samples, as on a CD, handing them
/// over piece by piece: a track can be as long as a whole disc.
fn decode_with(input: &Path, mut take: impl FnMut(&[u8])) -> Result<()> {
    let mut command = ffmpeg();
    command.arg("-i").arg(file(input));
    command.args(["-map", "0:a:0", "-ar", "44100", "-ac", "2", "-c:a", "pcm_s16le", "-f", "s16le", "-"]);
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|e| Error::from_spawn("ffmpeg", e))?;
    let mut stdout = child.stdout.take().expect("stdout is piped");
    let mut buffer = vec![0; 1 << 16];
    loop {
        match stdout.read(&mut buffer)? {
            0 => break,
            length => take(&buffer[..length]),
        }
    }
    let output = child.wait_with_output()?;
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr);
        return Err(Error::failed(format!(
            "ffmpeg failed to decode {}: {}",
            input.display(),
            message.trim_end()
        )));
    }
    Ok(())
}

pub fn decode(input: &Path) -> Result<Vec<u8>> {
    let mut samples = Vec::new();
    decode_with(input, |piece| samples.extend_from_slice(piece))?;
    Ok(samples)
}

/// Check an encoded file against the samples it was made from: they have to
/// be identical for lossless formats, and as long for lossy ones.
pub fn verify(samples: &[u8], encoded: &Path, format: Format) -> Result<()> {
    let mut hash = crc32fast::Hasher::new();
    let mut length = 0;
    decode_with(encoded, |piece| {
        hash.update(piece);
        length += piece.len();
    })?;
    if format.is_lossless() {
        if length != samples.len() || hash.finalize() != audio::crc32(samples) {
            return Err(Error::failed(format!(
                "the encoded {} file differs from what was read",
                format.name()
            )));
        }
        return Ok(());
    }
    let (ours, theirs) = (samples.len() / 4, length / 4);
    if ours.abs_diff(theirs) > format.length_tolerance() {
        return Err(Error::failed(format!(
            "the encoded {} file is {theirs} samples long, but {ours} were read",
            format.name()
        )));
    }
    Ok(())
}

#[cfg(test)]
pub mod testing {
    use super::*;

    /// Eight seconds of a fading chord, as samples and as a WAV file.
    pub fn tone(directory: &Path) -> (Vec<u8>, std::path::PathBuf) {
        let samples: Vec<u8> = (0..44100 * 8)
            .flat_map(|i| {
                let t = f64::from(i) / 44100.0;
                let value = ((t * 2765.0).sin() + (t * 4147.0).sin()) * 12000.0 / (1.0 + t);
                [value as i16, (value / 2.0) as i16]
            })
            .flat_map(i16::to_le_bytes)
            .collect();
        let path = directory.join("tone.wav");
        std::fs::write(&path, audio::wav(2, b"", &samples)).unwrap();
        (samples, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_every_format() {
        let directory = tempfile::tempdir().unwrap();
        let config = Config::parse("x", "").unwrap();
        let (samples, wav) = testing::tone(directory.path());
        for format in Format::ALL {
            check_available(format).unwrap();
            let encoded = directory.path().join(format!("{}.part", format.name()));
            encode(&wav, &encoded, format, &config).unwrap();
            verify(&samples, &encoded, format).unwrap();
            let longer = [samples.as_slice(), &[1; 4 * 4000]].concat();
            assert!(verify(&longer, &encoded, format).is_err(), "{format:?}");
        }
    }

    #[test]
    fn reports_failures() {
        let missing = Path::new("/nonexistent/x.flac");
        let message = decode(missing).unwrap_err().to_string();
        assert!(message.contains("ffmpeg failed to decode /nonexistent/x.flac"), "{message}");
        assert!(Format::from_name("mp4").unwrap_err().to_string().contains("choose from flac, wav"));
        assert_eq!(Format::from_name("FLAC").unwrap(), Format::Flac);
    }
}
