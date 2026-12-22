//! What a disc and its tracks are called, whoever says so.

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrackMetadata {
    pub artist: String,
    pub sort_name: String,
    pub title: String,
    /// In milliseconds.
    pub duration: Option<i64>,
    pub mbid: Option<String>,
    pub mbid_recording: Option<String>,
    pub mbid_artists: Vec<String>,
    pub mbid_works: Vec<String>,
    pub composers: Vec<String>,
    pub performers: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DiscMetadata {
    pub artist: String,
    pub sort_name: String,
    /// Title of the release.
    pub title: String,
    /// Title with the disambiguation comment, disc number and disc title.
    pub release_title: String,
    pub disambiguation: Option<String>,
    pub release_type: Option<String>,
    /// Release date: `YYYY`, `YYYY-MM` or `YYYY-MM-DD`.
    pub date: Option<String>,
    pub medium_title: Option<String>,
    pub disc_number: Option<usize>,
    pub disc_total: Option<usize>,
    pub countries: Vec<String>,
    pub catalog_numbers: Vec<String>,
    pub barcode: Option<String>,
    pub url: Option<String>,
    pub mbid: Option<String>,
    pub mbid_release_group: Option<String>,
    pub mbid_artists: Vec<String>,
    /// In milliseconds; 0 when the length of a track isn't known.
    pub duration: i64,
    pub tracks: Vec<TrackMetadata>,
}

impl DiscMetadata {
    /// Metadata from a source that knows only an artist and a title.
    pub fn basic(artist: &str, title: &str) -> Self {
        DiscMetadata {
            artist: artist.to_string(),
            sort_name: artist.to_string(),
            title: title.to_string(),
            release_title: title.to_string(),
            ..DiscMetadata::default()
        }
    }

    /// Metadata of a track, counting from 1.
    pub fn track(&self, number: usize) -> Option<&TrackMetadata> {
        self.tracks.get(number.checked_sub(1)?)
    }
}
