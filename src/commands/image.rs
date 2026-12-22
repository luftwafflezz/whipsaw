//! `whipsaw image verify`

use crate::accuraterip::{self, TrackStatus};
use crate::audio;
use crate::error::{Error, Result};
use crate::http::Http;
use crate::image::Image;
use crate::result::TrackResult;

/// Check rips against AccurateRip. All of them are checked, even if one fails.
pub fn verify(http: &dyn Http, cue_sheets: &[String]) -> Result<i32> {
    let mut all_verified = true;
    for cue_sheet in cue_sheets {
        let image = Image::open(cue_sheet.as_ref())?;
        let count = image.tracks.len();
        let mut tracks: Vec<TrackResult> = image
            .tracks
            .iter()
            .enumerate()
            .map(|(i, samples)| TrackResult {
                number: i + 1,
                accuraterip: TrackStatus {
                    local: Some(audio::accuraterip_checksums(samples, i + 1, count)),
                    ..TrackStatus::default()
                },
                ..TrackResult::default()
            })
            .collect();
        match accuraterip::fetch(http, &image.table.accuraterip_path()) {
            Ok(responses) => {
                info!("{} AccurateRip response(s) found", responses.len());
                all_verified &= accuraterip::verify(&mut tracks, &responses);
            }
            Err(Error::EntryNotFound) => {
                println!("AccurateRip entry not found");
                all_verified = false;
            }
            Err(e) => return Err(e),
        }
        print!("{}", accuraterip::report(&tracks));
    }
    Ok(i32::from(!all_verified))
}
