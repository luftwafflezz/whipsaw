//! `whipsaw mblookup` and `whipsaw accurip show`

use std::sync::LazyLock;

use regex::Regex;

use crate::accuraterip;
use crate::error::{Error, Result};
use crate::http::Http;
use crate::metadata::DiscMetadata;
use crate::musicbrainz::MusicBrainz;

static RELEASE_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9A-Fa-f]{8}-(?:[0-9A-Fa-f]{4}-){3}[0-9A-Fa-f]{12}$").unwrap());
static DISC_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9A-Za-z._]{27}-$").unwrap());

fn print_release(release: &DiscMetadata) {
    println!("    Artist:    {}", release.artist);
    println!("    Title:     {}", release.release_title);
    println!("    Type:      {}", release.release_type.as_deref().unwrap_or("None"));
    println!("    URL:       {}", release.url.as_deref().unwrap_or_default());
    println!("    Tracks:    {}", release.tracks.len());
    if !release.catalog_numbers.is_empty() {
        println!("    Cat no(s): {}", release.catalog_numbers.join(", "));
    }
    if let Some(barcode) = &release.barcode {
        println!("    Barcode:   {barcode}");
    }
    for (i, track) in release.tracks.iter().enumerate() {
        println!("      Track {:2}: {} - {}", i + 1, track.artist, track.title);
    }
}

pub fn musicbrainz(musicbrainz: &MusicBrainz<'_>, id: &str) -> Result<i32> {
    let id = id.trim();
    if RELEASE_ID.is_match(id) {
        match musicbrainz.release(id, None, None)? {
            Some(release) => print_release(&release),
            None => return Err(Error::refused(format!("MusicBrainz has no release {id}"))),
        }
    } else if DISC_ID.is_match(id) {
        let releases = musicbrainz.releases_of_disc(id, None)?;
        println!("{} releases", releases.len());
        for (i, release) in releases.iter().enumerate() {
            println!("- Release {}:", i + 1);
            print_release(release);
        }
    } else {
        return Err(Error::refused(format!("'{id}' is neither a MusicBrainz Disc ID nor a Release ID")));
    }
    Ok(0)
}

pub fn accuraterip(http: &dyn Http, url: &str) -> Result<i32> {
    let path = url.strip_prefix(accuraterip::URL).unwrap_or(url);
    let responses = accuraterip::fetch(http, path)?;
    let count = responses[0].tracks.len();
    info!("found {} responses for {count} tracks", responses.len());
    for (i, response) in responses.iter().enumerate() {
        if response.tracks.len() != count {
            warning!("response {i} has {} tracks instead of {count}", response.tracks.len());
        }
    }
    for track in 0..count {
        println!("Track {}:", track + 1);
        // Checksums with who found them, the most common one first.
        let mut checksums: Vec<(u32, Vec<(u8, usize)>)> = Vec::new();
        for (i, response) in responses.iter().enumerate().filter(|(_, r)| r.tracks.len() == count) {
            let found = response.tracks[track];
            let entry = (found.confidence, i + 1);
            match checksums.iter_mut().find(|(checksum, _)| *checksum == found.checksum) {
                Some((_, entries)) => entries.push(entry),
                None => checksums.push((found.checksum, vec![entry])),
            }
        }
        checksums.sort_by_key(|(checksum, entries)| {
            std::cmp::Reverse((entries.iter().map(|e| e.0).max(), *checksum))
        });
        for (checksum, entries) in checksums {
            let details: Vec<String> = entries
                .iter()
                .map(|(confidence, response)| {
                    format!("{{'confidence': {confidence}, 'response': {response}}}")
                })
                .collect();
            println!("  {} result(s) for checksum {checksum:08x}: [{}]", entries.len(), details.join(", "));
        }
    }
    Ok(0)
}
