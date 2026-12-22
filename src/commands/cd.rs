//! `whipsaw cd info` and `whipsaw cd rip`

use std::path::Path;

use crate::art;
use crate::cdparanoia;
use crate::cdrdao;
use crate::cdtext;
use crate::cli::{CoverArt, Eject, IdentifyArguments, RipArguments, TopArguments};
use crate::config::Config;
use crate::discogs;
use crate::drive;
use crate::error::{Error, Result};
use crate::ffmpeg::{self, Format};
use crate::frames::format_time;
use crate::freedb;
use crate::http::Http;
use crate::metadata::DiscMetadata;
use crate::musicbrainz::MusicBrainz;
use crate::naming::{self, Kind, Names};
use crate::paths::{expand_user, truncate_filename, PathFilter};
use crate::result::RipResult;
use crate::rip::{self, Ripper};
use crate::table::Table;

/// Exit code when some tracks were skipped.
const SKIPPED_TRACKS: i32 = 5;

/// A disc and what the lookup services say about it.
struct Disc {
    table: Table,
    id: String,
    metadata: Option<DiscMetadata>,
    source: Option<&'static str>,
}

/// Get the drive ready.
pub fn prepare(device: &str, top: &TopArguments) -> Result<()> {
    info!("checking device {device}");
    if top.drive_auto_close {
        drive::load(device);
    }
    drive::unmount(device);
    if drive::is_empty(device) {
        return Err(Error::refused("no CD detected, please insert one and retry"));
    }
    Ok(())
}

fn print_release(release: &DiscMetadata) {
    println!("\nArtist   : {}", release.artist);
    println!("Title    : {}", release.release_title);
    println!("Duration : {}", format_time(release.duration));
    println!("URL      : {}", release.url.as_deref().unwrap_or_default());
    println!("Release  : {}", release.mbid.as_deref().unwrap_or_default());
    println!("Type     : {}", release.release_type.as_deref().unwrap_or("None"));
    if let Some(barcode) = &release.barcode {
        println!("Barcode  : {barcode}");
    }
    if !release.countries.is_empty() {
        println!("Country  : {}", release.countries.join(", "));
    }
    if !release.catalog_numbers.is_empty() {
        println!("Cat no(s): {}", release.catalog_numbers.join(", "));
    }
}

/// Pick the release that a disc of the given duration most likely is.
///
/// `wanted` is the end of a release ID; `ask` gets the best guess and returns
/// what the person typed.
fn choose_release(
    mut releases: Vec<DiscMetadata>,
    duration: i64,
    wanted: Option<&str>,
    ask: Option<&mut dyn FnMut(&str) -> String>,
) -> Option<DiscMetadata> {
    let mut wanted = wanted.map(str::to_lowercase);
    let delta = |release: &DiscMetadata| (release.duration - duration).abs();
    let closest = releases.iter().map(delta).min()?;
    let equally_close = releases.iter().all(|r| delta(r) == closest);
    if wanted.is_none() && releases.len() > 1 {
        if let Some(ask) = ask {
            let guess = releases.iter().find(|r| delta(r) == closest)?.mbid.clone().unwrap_or_default();
            let answer = ask(&guess).trim().to_lowercase();
            wanted = Some(if answer.is_empty() { guess } else { answer });
        }
    }
    if let Some(wanted) = &wanted {
        releases.retain(|r| r.mbid.as_ref().is_some_and(|id| id.ends_with(wanted.as_str())));
        match releases.as_slice() {
            [] => {
                warning!("requested release id '{wanted}', but none of the found releases match");
                return None;
            }
            [release] => {
                info!("picked requested release id {}", release.mbid.as_deref().unwrap_or_default());
                println!("Artist: {}", release.artist);
                println!("Title : {}", release.release_title);
            }
            _ => {}
        }
    } else {
        releases.retain(|r| delta(r) == closest);
        if !equally_close {
            warning!("picked closest match in duration. Others may be wrong in MusicBrainz, please correct");
            println!("Artist : {}", releases[0].artist);
            println!("Title :  {}", releases[0].title);
        }
    }
    let first = releases[0].clone();
    for (i, release) in releases.iter().enumerate().skip(1) {
        if release.artist != first.artist {
            warning!("artist 0: '{}' and artist {i}: '{}' are not the same", first.artist, release.artist);
        }
        if release.title != first.title {
            warning!("title 0: '{}' and title {i}: '{}' are not the same", first.title, release.title);
        }
    }
    Some(first)
}

fn ask_for_release(guess: &str) -> String {
    use std::io::Write;
    println!("\nPlease select a release. You only need to match the last few characters.");
    print!("With no input the release will be [{guess}]: ");
    let _ = std::io::stdout().flush();
    let mut answer = String::new();
    let _ = std::io::stdin().read_line(&mut answer);
    answer
}

fn look_up_musicbrainz(
    musicbrainz: &MusicBrainz<'_>,
    table: &Table,
    disc_id: &str,
    arguments: &IdentifyArguments,
) -> Option<DiscMetadata> {
    println!("Disc duration: {}, {} audio tracks", format_time(table.duration()), table.audio_tracks());
    let releases = musicbrainz.releases_of_disc(disc_id, arguments.country.as_deref()).unwrap_or_else(|e| {
        warning!("{e}");
        Vec::new()
    });
    if releases.is_empty() {
        warning!("continuing without metadata");
        println!("Submit this disc to MusicBrainz at the above URL.\n");
        return None;
    }
    println!("\nMatching releases:");
    releases.iter().for_each(print_release);
    let mut ask = ask_for_release;
    let ask = arguments.prompt.then_some(&mut ask as &mut dyn FnMut(&str) -> String);
    let chosen = choose_release(releases, table.duration(), arguments.release_id.as_deref(), ask);
    println!();
    chosen
}

/// Read the table of contents and ask the lookup services about it.
fn identify(
    http: &dyn Http,
    config: &Config,
    device: &str,
    top: &TopArguments,
    arguments: &IdentifyArguments,
) -> Result<Disc> {
    prepare(device, top)?;
    let table = cdrdao::read_toc(device, true)?.table;
    let id = table.musicbrainz_disc_id();
    let server = config.musicbrainz_server()?;
    println!("CDDB disc id: {}", table.cddb_disc_id());
    println!("MusicBrainz disc id {id}");
    println!("MusicBrainz lookup URL {}", table.musicbrainz_submit_url(&server));

    let musicbrainz = MusicBrainz { http, server, record: top.record };
    let mut source = Some("musicbrainz");
    let mut metadata = look_up_musicbrainz(&musicbrainz, &table, &id, arguments);
    if metadata.is_none() {
        source = Some("freedb");
        metadata = freedb::lookup(http, &table.cddb_values());
        if let Some(found) = &metadata {
            info!("FreeDB identifies disc as {} - {}", found.artist, found.title);
        }
    }
    if let (None, Some(search)) = (&metadata, &arguments.search) {
        source = Some("discogs");
        metadata = discogs::search(http, config, search);
        if let Some(found) = &metadata {
            info!("Discogs identifies disc as {} - {}", found.artist, found.title);
        }
    }
    Ok(Disc { source: source.filter(|_| metadata.is_some()), table, id, metadata })
}

pub fn info(
    http: &dyn Http,
    config: &Config,
    device: &str,
    top: &TopArguments,
    arguments: &IdentifyArguments,
) -> Result<i32> {
    let disc = identify(http, config, device, top, arguments)?;
    if disc.metadata.is_none() {
        return Err(Error::failed("unable to retrieve disc metadata"));
    }
    if top.eject == Eject::Always {
        drive::eject(device);
    }
    Ok(0)
}

pub fn rip(
    http: &dyn Http,
    config: &Config,
    device: &str,
    top: &TopArguments,
    arguments: &RipArguments,
) -> Result<i32> {
    let plan = check(config, device, arguments)?;
    let outcome = rip_disc(http, config, device, top, arguments, &plan);
    let when = if outcome.is_ok() { Eject::Success } else { Eject::Failure };
    if top.eject == Eject::Always || top.eject == when {
        drive::eject(device);
    }
    outcome
}

/// What follows from the options and the configuration file, checked before
/// the drive is touched.
struct Plan {
    offset: i32,
    format: Format,
    filter: PathFilter,
}

fn check(config: &Config, device: &str, arguments: &RipArguments) -> Result<Plan> {
    naming::validate(&arguments.track_template, Kind::Track)?;
    naming::validate(&arguments.disc_template, Kind::Disc)?;
    if arguments.logger != "whipsaw" {
        return Err(Error::refused(format!(
            "no logger named {} found: whipsaw 1.0 has only its own and no longer loads logger plugins",
            arguments.logger
        )));
    }
    let configured = || {
        let offset = config.read_offset(&drive::identify(device)?)?;
        info!("using configured read offset {offset}");
        Some(offset)
    };
    let offset = arguments.offset.or_else(configured).ok_or_else(|| {
        Error::refused(
            "drive offset unconfigured. Please run 'whipsaw offset find' to detect your drive's offset or set \
             it manually in the configuration file. It can also be specified at runtime using the \
             '--offset=value' argument",
        )
    })?;
    let format = Format::from_name(&config.encoding_format())?;
    ffmpeg::check_available(format)?;
    Ok(Plan { offset, format, filter: PathFilter::from_config(config)? })
}

fn refuse_finished(disc_name: &str) -> Result<()> {
    if Path::new(&truncate_filename(&format!("{disc_name}.log"))).exists() {
        let directory = disc_name.rsplit_once('/').map_or(".", |(directory, _)| directory);
        return Err(Error::refused(format!("output directory {directory} is a finished rip")));
    }
    Ok(())
}

fn rip_disc(
    http: &dyn Http,
    config: &Config,
    device: &str,
    top: &TopArguments,
    arguments: &RipArguments,
    plan: &Plan,
) -> Result<i32> {
    let cdrdao_version = cdrdao::version()?;
    if cdrdao::has_pregap_bug(&cdrdao_version) {
        warning!(
            "cdrdao {cdrdao_version} gets the length of pre-gaps wrong, please update to 1.2.3 or later"
        );
    }
    let cdparanoia_version = cdparanoia::version()?;

    let disc = identify(http, config, device, top, &arguments.identify)?;
    if disc.metadata.is_none() && !arguments.unknown {
        return Err(Error::failed("unable to retrieve disc metadata, --unknown argument not passed"));
    }
    let is_cdr = cdrdao::is_cdr(device)?;
    if is_cdr && !arguments.cdr {
        return Err(Error::failed("inserted disc seems to be a CD-R, --cdr not passed"));
    }
    if let Some(directory) = &arguments.working_directory {
        info!("changing to working directory {directory}");
        std::env::set_current_dir(expand_user(directory))
            .map_err(|e| Error::refused(format!("{directory}: {e}")))?;
    }
    let output_directory = expand_user(&arguments.output_directory);
    let disc_name = |metadata: Option<&DiscMetadata>| {
        let names = Names {
            disc_id: &disc.id,
            metadata,
            extension: plan.format.extension(),
            filter: plan.filter,
        };
        names.path(&output_directory, &arguments.disc_template, None)
    };
    if disc.metadata.is_some() {
        // Reading the full table takes a while; don't do it for nothing.
        refuse_finished(&disc_name(disc.metadata.as_ref()))?;
    }

    let toc = cdrdao::read_toc(device, false)?;
    if (toc.table.cddb_disc_id(), toc.table.musicbrainz_disc_id())
        != (disc.table.cddb_disc_id(), disc.id.clone())
    {
        return Err(Error::failed("reading the table of contents twice gave different results"));
    }
    let mut metadata = disc.metadata.clone();
    let mut metadata_source = disc.source;
    if config.get_bool("metadata", "cdtext_fallback")? != Some(false) {
        metadata = cdtext::fill_in(metadata, &toc.table);
        if metadata.is_some() {
            metadata_source = metadata_source.or(Some("cdtext"));
        }
    }

    let disc_name = disc_name(metadata.as_ref());
    refuse_finished(&disc_name)?;
    rip::create_parent(&disc_name)?;
    rip::write_file(&truncate_filename(&format!("{disc_name}.toc")), &toc.file)?;

    let mut cover = None;
    let mut cover_art_source = None;
    if let Some(what) = arguments.cover_art {
        match &metadata {
            None => warning!("no cover art will be fetched because disc metadata isn't available"),
            Some(metadata) => match art::fetch(http, config, metadata)? {
                None => warning!("no cover art found for this release"),
                Some((picture, source)) => {
                    if what != CoverArt::Embed {
                        let directory = Path::new(&disc_name).parent().unwrap_or(Path::new("."));
                        let directory =
                            if directory.as_os_str().is_empty() { Path::new(".") } else { directory };
                        art::save(&picture, directory)?;
                    }
                    cover_art_source = Some(source);
                    cover = (what != CoverArt::File).then_some(picture);
                }
            },
        }
    }

    let drive = drive::identify(device);
    let mut result = RipResult {
        offset: plan.offset,
        overread: arguments.overread,
        is_cdr,
        musicbrainz_url: toc.table.musicbrainz_submit_url(&config.musicbrainz_server()?),
        table: toc.table,
        metadata: metadata.clone(),
        metadata_source,
        cover_art_source,
        output_format: Some(plan.format.name().to_string()),
        defeats_cache: drive.as_ref().and_then(|drive| config.defeats_cache(drive)),
        drive,
        cdrdao_version,
        cdparanoia_version,
        tracks: Vec::new(),
    };
    let ripper = Ripper {
        reader: cdparanoia::Reader { device, offset: plan.offset, overread: arguments.overread },
        config,
        format: plan.format,
        names: Names {
            disc_id: &disc.id,
            metadata: metadata.as_ref(),
            extension: plan.format.extension(),
            filter: plan.filter,
        },
        output_directory: &output_directory,
        track_template: &arguments.track_template,
        cover: cover.as_ref(),
        max_retries: Some(arguments.max_retries).filter(|&max| max > 0),
        keep_going: arguments.keep_going,
    };
    ripper.rip_tracks(&mut result)?;
    rip::finish(http, &mut result, &disc_name)?;
    let skipped = result.tracks.iter().filter(|t| t.skipped).count();
    if skipped > 0 {
        warning!("{skipped} tracks have been skipped from this rip attempt");
        return Ok(SKIPPED_TRACKS);
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(id: &str, duration: i64) -> DiscMetadata {
        DiscMetadata { mbid: Some(id.into()), duration, ..DiscMetadata::basic(id, id) }
    }

    fn choose(wanted: Option<&str>, answer: Option<&str>) -> Option<String> {
        let releases = vec![release("aa-01", 900), release("bb-02", 1000), release("cc-12", 1000)];
        let mut guesses = Vec::new();
        let mut ask = |guess: &str| {
            guesses.push(guess.to_string());
            answer.unwrap_or_default().to_string()
        };
        let ask = answer.is_some().then_some(&mut ask as &mut dyn FnMut(&str) -> String);
        let chosen = choose_release(releases, 1000, wanted, ask)?.mbid;
        assert!(guesses.iter().all(|g| g == "bb-02"));
        chosen
    }

    #[test]
    fn picks_the_closest_release() {
        assert_eq!(choose(None, None).as_deref(), Some("bb-02"));
        assert!(choose_release(Vec::new(), 1000, None, None).is_none());
    }

    #[test]
    fn picks_the_requested_release() {
        assert_eq!(choose(Some("01"), None).as_deref(), Some("aa-01"));
        assert_eq!(choose(Some("CC-12"), None).as_deref(), Some("cc-12"));
        assert_eq!(choose(Some("zz"), None), None);
    }

    #[test]
    fn asks_when_told_to() {
        assert_eq!(choose(None, Some("\n")).as_deref(), Some("bb-02"));
        assert_eq!(choose(None, Some("12\n")).as_deref(), Some("cc-12"));
        // A release that was asked for isn't asked about.
        assert_eq!(choose(Some("01"), Some("12\n")).as_deref(), Some("aa-01"));
    }
}
