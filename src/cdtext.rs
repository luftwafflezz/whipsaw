//! Metadata from the disc's own CD-Text, for whatever nothing else knew.

use crate::metadata::{DiscMetadata, TrackMetadata};
use crate::table::Table;

/// Fill in what is missing; never replace anything that is already there.
pub fn fill_in(metadata: Option<DiscMetadata>, table: &Table) -> Option<DiscMetadata> {
    let get = |fields: &std::collections::BTreeMap<String, String>, key: &str| {
        fields.get(key).filter(|v| !v.is_empty()).cloned()
    };
    let mut metadata = match metadata {
        Some(metadata) => metadata,
        None => {
            let title = get(&table.cdtext, "TITLE")?;
            let artist = get(&table.cdtext, "PERFORMER").unwrap_or_else(|| "Unknown Artist".into());
            info!("used CD-Text for disc-level metadata: {artist} - {title}");
            DiscMetadata::basic(&artist, &title)
        }
    };
    if metadata.tracks.is_empty() {
        let titled = table.tracks.iter().filter(|t| t.audio && get(&t.cdtext, "TITLE").is_some()).count();
        if titled > 0 {
            info!("used CD-Text for {titled} track title(s)");
            // Tracks without a title still get an entry, so that the ones
            // after them keep their number.
            let last = table.tracks.iter().rposition(|t| t.audio).map_or(0, |i| i + 1);
            for track in &table.tracks[..last] {
                let artist = get(&track.cdtext, "PERFORMER").unwrap_or_else(|| metadata.artist.clone());
                metadata.tracks.push(TrackMetadata {
                    sort_name: artist.clone(),
                    artist,
                    title: get(&track.cdtext, "TITLE")
                        .unwrap_or_else(|| format!("Unknown Track {}", track.number)),
                    ..TrackMetadata::default()
                });
            }
        }
    }
    Some(metadata)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::table::Track;

    fn table(title: Option<&str>, performer: Option<&str>, tracks: &[Option<&str>]) -> Table {
        let mut table = Table::default();
        for (key, value) in [("TITLE", title), ("PERFORMER", performer)] {
            table.cdtext.extend(value.map(|v| (key.to_string(), v.to_string())));
        }
        for (i, title) in tracks.iter().enumerate() {
            let mut track = Track::new(i + 1, true);
            track.cdtext.extend(title.map(|t| ("TITLE".to_string(), t.to_string())));
            table.tracks.push(track);
        }
        table
    }

    fn titles(metadata: &DiscMetadata) -> Vec<&str> {
        metadata.tracks.iter().map(|t| t.title.as_str()).collect()
    }

    #[test]
    fn nothing_to_go_on() {
        assert_eq!(fill_in(None, &table(None, None, &[])), None);
        assert_eq!(fill_in(None, &table(None, Some("CD Artist"), &[])), None);
    }

    #[test]
    fn describes_an_unknown_disc() {
        let table = table(Some("CD Title"), Some("CD Artist"), &[Some("Song One"), Some("Song Two")]);
        let metadata = fill_in(None, &table).unwrap();
        assert_eq!((metadata.artist.as_str(), metadata.title.as_str()), ("CD Artist", "CD Title"));
        assert_eq!(titles(&metadata), ["Song One", "Song Two"]);
    }

    #[test]
    fn keeps_existing_metadata() {
        let mut known = DiscMetadata::basic("Real Artist", "Real Album");
        let table = table(Some("CD Title"), None, &[Some("CD Track")]);
        let filled = fill_in(Some(known.clone()), &table).unwrap();
        assert_eq!(filled.artist, "Real Artist");
        assert_eq!(titles(&filled), ["CD Track"]);

        known.tracks.push(TrackMetadata { title: "Real Track".into(), ..TrackMetadata::default() });
        assert_eq!(fill_in(Some(known.clone()), &table), Some(known));
    }

    #[test]
    fn untitled_tracks_dont_shift_the_others() {
        let metadata = fill_in(None, &table(Some("T"), None, &[Some("One"), None, Some("Three")])).unwrap();
        assert_eq!(titles(&metadata), ["One", "Unknown Track 2", "Three"]);
    }
}
