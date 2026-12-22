//! What is known about a rip, collected for the log.

use crate::accuraterip::TrackStatus;
use crate::config::DriveId;
use crate::metadata::DiscMetadata;
use crate::table::Table;

#[derive(Clone, Debug, Default)]
pub struct TrackResult {
    /// 0 for audio hidden before track 1.
    pub number: usize,
    /// `None` for hidden audio that turned out to be silence.
    pub filename: Option<String>,
    /// In frames.
    pub pregap: i64,
    /// Not known for hidden audio.
    pub pre_emphasis: Option<bool>,
    /// Largest absolute sample value.
    pub peak: u32,
    /// 1.0 when no sector had to be read again.
    pub quality: f64,
    /// Speed of the copy read, as a multiple of playing speed.
    pub copy_speed: f64,
    pub test_crc: Option<u32>,
    pub copy_crc: Option<u32>,
    pub accuraterip: TrackStatus,
    /// The track couldn't be ripped and `--keep-going` was given.
    pub skipped: bool,
}

#[derive(Clone, Debug, Default)]
pub struct RipResult {
    /// Read offset, in samples.
    pub offset: i32,
    pub overread: bool,
    pub is_cdr: bool,
    pub table: Table,
    pub musicbrainz_url: String,
    pub metadata: Option<DiscMetadata>,
    pub metadata_source: Option<&'static str>,
    pub cover_art_source: Option<String>,
    pub output_format: Option<String>,
    pub drive: Option<DriveId>,
    pub cdrdao_version: String,
    pub cdparanoia_version: String,
    pub defeats_cache: Option<bool>,
    pub tracks: Vec<TrackResult>,
}
