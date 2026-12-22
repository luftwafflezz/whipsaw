//! `whipsaw offset find`

use crate::accuraterip::{self, Response};
use crate::audio;
use crate::cdparanoia::Reader;
use crate::cdrdao;
use crate::cleanup::Scratch;
use crate::cli::TopArguments;
use crate::commands::cd::prepare;
use crate::config::Config;
use crate::drive;
use crate::error::{Error, Result};
use crate::http::Http;
use crate::table::Table;

/// Offsets of known drives, the most common ones first.
pub const COMMON_OFFSETS: &str = "+6, +667, +48, +102, +30, +12, +103, +618, +96, +738, +594, +98, -472, +733, +696, +116, +120, +691, +685, +99, +702, +97, +600, +676, +690, +1292, +686, +697, -24, +704, +572, +1182, +688, -491, +91, +145, +689, +86, +355, +708, +79, +564, -496, +679, -1164, 0, +1160, -436, +684, +694, +1194, +94, +106, +681, +678, +117, +692, +943, +92, +680, +682, +1268, +1279, +1473, -54, +1263, -582, +674, +687, +1272, +1508, -489, +740, +675, +534, +122, +974, +976, +1303, +111, +108, +1130, +975, +87, +739, +732, -589, -495, -494, -12, +961, +935, +699, +668, +234, +1776, +138, +1364, +1336, +1262, +1161, +1127";

/// Parse a comma-separated list of offsets and `first:last` ranges.
fn parse_offsets(list: &str) -> Result<Vec<i32>> {
    let number = |text: &str| {
        text.trim().parse::<i32>().map_err(|_| Error::refused(format!("invalid offset '{}'", text.trim())))
    };
    let mut offsets = Vec::new();
    for item in list.split(',') {
        match item.split_once(':') {
            Some((first, last)) => offsets.extend(number(first)?..=number(last)?),
            None => offsets.push(number(item)?),
        }
    }
    Ok(offsets)
}

struct Finder<'a> {
    device: &'a str,
    table: &'a Table,
    responses: &'a [Response],
}

impl Finder<'_> {
    /// Whether a track read with an offset is in the database.
    fn matches(&self, number: usize, offset: i32) -> Result<bool> {
        let directory = Scratch::directory()?;
        let wav = directory.path().join("track.wav");
        let (start, stop) = (self.table.track_start(number), self.table.track_end(number));
        let what = format!("Ripping track {number} with read offset {offset}");
        let reader = Reader { device: self.device, offset, overread: false };
        match reader.read(self.table, start, stop, &wav, &what) {
            Err(e @ Error::MissingDependency(_)) => return Err(e),
            Err(e) => {
                warning!("cannot rip with offset {offset}: {e}");
                return Ok(false);
            }
            Ok(_) => {}
        }
        let samples = audio::read_wav(&wav)?;
        let (v1, v2) = audio::accuraterip_checksums(&samples, number, self.table.audio_tracks());
        debug!("track {number} has AccurateRip checksums {v1:08x} and {v2:08x}");
        Ok(self
            .responses
            .iter()
            .filter_map(|response| response.tracks.get(number - 1))
            .any(|track| [v1, v2].contains(&track.checksum)))
    }

    fn find(&self, offsets: &[i32]) -> Result<Option<i32>> {
        // The last track may need samples from beyond the end of the disc.
        let others = 2..self.table.audio_tracks();
        for &offset in offsets {
            info!("trying read offset {offset}...");
            if !self.matches(1, offset)? {
                continue;
            }
            info!("offset of device is likely {offset}, confirming...");
            let mut count = 1;
            for number in others.clone() {
                count += usize::from(self.matches(number, offset)?);
            }
            if count == others.len() + 1 {
                return Ok(Some(offset));
            }
            warning!("only {count} of {} tracks matched, continuing...", others.len() + 1);
        }
        Ok(None)
    }
}

pub fn find(
    http: &dyn Http,
    config: &mut Config,
    device: &str,
    top: &TopArguments,
    offsets: &str,
) -> Result<i32> {
    let offsets = parse_offsets(offsets)?;
    prepare(device, top)?;
    let table = cdrdao::read_toc(device, true)?.table;
    if table.audio_tracks() < 3 || !table.tracks[0].audio {
        error!("whipsaw offset find needs a CD with at least 3 tracks on it to do its job");
        return Ok(0);
    }
    let responses = match accuraterip::fetch(http, &table.accuraterip_path()) {
        Err(Error::EntryNotFound) => {
            warning!(
                "AccurateRip entry not found: drive offset can't be determined, try again with another disc"
            );
            return Ok(0);
        }
        other => other?,
    };
    debug!("{} AccurateRip responses found", responses.len());
    let Some(offset) = (Finder { device, table: &table, responses: &responses }).find(&offsets)? else {
        error!("no matching offset found. Consider trying again with a different disc");
        return Ok(0);
    };
    println!("\nRead offset of device is: {offset}.");
    match drive::identify(device) {
        Some(id) => {
            info!("adding read offset to configuration file");
            config.set_read_offset(&id, offset)?;
        }
        None => error!("offset not saved: could not get device info"),
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_offsets() {
        assert_eq!(parse_offsets("+6, -12,0").unwrap(), [6, -12, 0]);
        assert_eq!(parse_offsets("-2:1,9").unwrap(), [-2, -1, 0, 1, 9]);
        assert!(parse_offsets("six").is_err());
        assert_eq!(parse_offsets(COMMON_OFFSETS).unwrap().len(), 102);
    }
}
