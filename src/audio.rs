//! Checksums and levels of CD audio: 16-bit little-endian stereo samples.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::error::{Error, Result};
use crate::frames::{BYTES_PER_FRAME, SAMPLES_PER_FRAME};

/// AccurateRip leaves out this many stereo samples at either end of a disc.
const SKIPPED_SAMPLES: usize = 5 * SAMPLES_PER_FRAME as usize;

/// Read the samples of a WAV file, checking that it holds CD audio.
pub fn read_wav(path: &Path) -> Result<Vec<u8>> {
    let fail = |what: String| Error::failed(format!("{}: {what}", path.display()));
    let mut file = std::fs::File::open(path).map_err(|e| fail(e.to_string()))?;
    let mut header = [0; 12];
    file.read_exact(&mut header).map_err(|_| fail("not a WAV file".into()))?;
    if &header[..4] != b"RIFF" || &header[8..] != b"WAVE" {
        return Err(fail("not a WAV file".into()));
    }
    let mut format_seen = false;
    loop {
        let mut chunk = [0; 8];
        file.read_exact(&mut chunk).map_err(|_| fail("WAV file without audio".into()))?;
        let size = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
        match &chunk[..4] {
            b"fmt " => {
                let mut format = vec![0; size as usize];
                file.read_exact(&mut format).map_err(|e| fail(e.to_string()))?;
                let field = |at: usize| format.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
                let rate = format.get(4..8).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
                if (field(2), rate, field(14)) != (Some(2), Some(44100), Some(16)) {
                    return Err(fail("not 16-bit stereo audio at 44100 Hz".into()));
                }
                format_seen = true;
            }
            b"data" if format_seen => {
                let mut samples = Vec::new();
                file.take(size.into()).read_to_end(&mut samples).map_err(|e| fail(e.to_string()))?;
                return Ok(samples);
            }
            _ => {
                // Chunks are padded to an even size.
                let skip = i64::from(size) + i64::from(size % 2);
                file.seek(SeekFrom::Current(skip)).map_err(|e| fail(e.to_string()))?;
            }
        }
    }
}

pub fn crc32(samples: &[u8]) -> u32 {
    crc32fast::hash(samples)
}

/// The largest absolute sample value, 0 to 32768.
pub fn peak(samples: &[u8]) -> u32 {
    samples
        .chunks_exact(2)
        .map(|s| u32::from(i16::from_le_bytes([s[0], s[1]]).unsigned_abs()))
        .max()
        .unwrap_or(0)
}

/// AccurateRip version 1 and 2 checksums of a track.
///
/// The first and last tracks of a disc are treated specially, so `number`
/// counts from 1 and `total` is the number of tracks on the disc.
pub fn accuraterip_checksums(samples: &[u8], number: usize, total: usize) -> (u32, u32) {
    let count = samples.len() / 4;
    let first = if number == 1 { SKIPPED_SAMPLES } else { 1 };
    let last = if number == total { count.saturating_sub(SKIPPED_SAMPLES) } else { count };
    let (mut low, mut high) = (0u32, 0u32);
    for (i, sample) in samples.chunks_exact(4).enumerate().take(last).skip(first - 1) {
        let sample = u32::from_le_bytes([sample[0], sample[1], sample[2], sample[3]]);
        let product = u64::from(sample) * (i as u64 + 1);
        low = low.wrapping_add(product as u32);
        high = high.wrapping_add((product >> 32) as u32);
    }
    (low, low.wrapping_add(high))
}

/// Length in CD frames; audio cut from a CD is always a whole number.
pub fn length_in_frames(samples: &[u8]) -> Option<i64> {
    let length = samples.len() as i64;
    (length % BYTES_PER_FRAME == 0).then_some(length / BYTES_PER_FRAME)
}

#[cfg(test)]
pub fn wav(channels: u16, extra: &[u8], samples: &[u8]) -> Vec<u8> {
    let mut out = b"RIFF".to_vec();
    out.extend((36 + extra.len() as u32 + samples.len() as u32).to_le_bytes());
    out.extend(b"WAVE");
    out.extend(extra);
    out.extend(b"fmt \x10\0\0\0\x01\0");
    out.extend(channels.to_le_bytes());
    out.extend(44100u32.to_le_bytes());
    out.extend(176400u32.to_le_bytes());
    out.extend([4, 0, 16, 0]);
    out.extend(b"data");
    out.extend((samples.len() as u32).to_le_bytes());
    out.extend(samples);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_wav_files() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("a.wav");
        std::fs::write(&path, wav(2, b"LIST\x03\0\0\0abc\0", &[1, 2, 3, 4])).unwrap();
        assert_eq!(read_wav(&path).unwrap(), [1, 2, 3, 4]);
        std::fs::write(&path, wav(1, b"", &[1, 2])).unwrap();
        assert!(read_wav(&path).is_err());
        std::fs::write(&path, "nonsense that is long enough").unwrap();
        assert!(read_wav(&path).is_err());
    }

    #[test]
    fn measures_the_peak() {
        assert_eq!(peak(&[0; 8]), 0);
        assert_eq!(peak(&[0x00, 0x80, 0xff, 0x7f]), 32768);
        assert_eq!(peak(&[0xff, 0xff, 0x05, 0x00]), 5);
    }

    #[test]
    fn checksums_skip_the_edges_of_the_disc() {
        let samples: Vec<u8> = (0..6000u32).flat_map(|i| (i * 7919).to_le_bytes()).collect();
        let whole = accuraterip_checksums(&samples, 2, 3);
        let first = accuraterip_checksums(&samples, 1, 3);
        let last = accuraterip_checksums(&samples, 3, 3);
        let only = accuraterip_checksums(&samples, 1, 1);
        assert_eq!(whole.0, first.0.wrapping_add(last.0).wrapping_sub(only.0));
        assert_ne!(whole, first);
        assert_ne!(whole.0, whole.1);
        assert_eq!(accuraterip_checksums(&[], 1, 1), (0, 0));
    }
}
