//! The command line.

use clap::error::ErrorKind;
use clap::{Arg, ArgAction, Args, Command, CommandFactory, FromArgMatches, Parser, Subcommand, ValueEnum};

use crate::commands;
use crate::config::{parse_bool, Config};
use crate::drive;
use crate::error::{Error, Result};
use crate::http::Client;
use crate::logging;
use crate::musicbrainz::MusicBrainz;
use crate::naming::{DEFAULT_DISC_TEMPLATE, DEFAULT_TRACK_TEMPLATE};

const TEMPLATE_HELP: &str = "\
Tracks are named according to the track template, filling in the variables
and adding the file extension. Variables exclusive to the track template are:
 - %t: track number
 - %a: track artist
 - %n: track title
 - %s: track sort name

Disc files (.cue, .log, .m3u, .toc) are named according to the disc template,
filling in the variables and adding the file extension. Variables for both
disc and track template are:
 - %A: release artist
 - %S: release sort name
 - %B: release barcode
 - %C: release catalog number
 - %c: release disambiguation comment
 - %d: release title (with disambiguation)
 - %D: disc title (without disambiguation)
 - %I: MusicBrainz Disc ID
 - %M: total number of discs in the chosen release
 - %N: number of current disc
 - %T: medium title
 - %y: release year
 - %r: release type, lowercase
 - %R: release type, normal case
 - %x: audio extension, lowercase
 - %X: audio extension, uppercase

Paths to track files referenced in .cue and .m3u files will be made
relative to the directory of the disc files.

All files will be created relative to the given output directory.
Log files will log the path to tracks relative to this directory.

The default of every option can be changed in the configuration file; see
whipsaw(1).";

#[derive(Debug, Parser)]
#[command(
    name = "whipsaw",
    version,
    disable_version_flag = true,
    infer_long_args = true,
    about = "whipsaw is a CD ripping utility focusing on accuracy over speed.",
    arg = Arg::new("version").short('v').long("version").action(ArgAction::Version).help("Print version"),
    after_help = "You can get help on subcommands by using the -h option to the subcommand."
)]
pub struct Cli {
    #[command(flatten)]
    pub top: TopArguments,
    #[command(subcommand)]
    command: Option<TopCommand>,
}

#[derive(Debug, Args)]
pub struct TopArguments {
    /// Record API requests for playback
    #[arg(short = 'R', long)]
    pub record: bool,
    /// When to eject the disc
    #[arg(short, long, value_name = "WHEN", default_value = "success")]
    pub eject: Eject,
    /// Whether to close the drive's tray before reading a CD
    #[arg(short = 'c', long, action = ArgAction::Set, value_name = "BOOL", default_value = "true", value_parser = yes_or_no)]
    pub drive_auto_close: bool,
}

fn yes_or_no(text: &str) -> std::result::Result<bool, String> {
    parse_bool(text).ok_or_else(|| "expected true or false".to_string())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Eject {
    Never,
    Failure,
    Success,
    Always,
}

#[derive(Debug, Subcommand)]
enum TopCommand {
    /// Handle AccurateRip information
    #[command(infer_long_args = true)]
    Accurip {
        #[command(subcommand)]
        command: Option<AccuripCommand>,
    },
    /// Handle CDs
    #[command(infer_long_args = true)]
    Cd {
        #[command(flatten)]
        device: DeviceArguments,
        #[command(subcommand)]
        command: Option<CdCommand>,
    },
    /// Handle drives
    #[command(infer_long_args = true)]
    Drive {
        #[command(subcommand)]
        command: Option<DriveCommand>,
    },
    /// Handle images
    #[command(infer_long_args = true)]
    Image {
        #[command(subcommand)]
        command: Option<ImageCommand>,
    },
    /// Look up a MusicBrainz entry
    ///
    /// You can get the MusicBrainz Disc ID with whipsaw cd info.
    ///
    /// Example Disc ID: KnpGsLhvH.lPrNc1PBL21lb9Bg4-
    Mblookup {
        /// MusicBrainz Disc ID or Release ID to look up
        mbid: String,
    },
    /// Handle drive offsets
    #[command(infer_long_args = true)]
    Offset {
        #[command(subcommand)]
        command: Option<OffsetCommand>,
    },
}

#[derive(Debug, Args)]
struct DeviceArguments {
    /// CD drive to use [default: the first one]
    #[arg(short, long)]
    device: Option<String>,
}

#[derive(Debug, Subcommand)]
enum AccuripCommand {
    /// Retrieve and display AccurateRip data from the given URL
    Show {
        /// AccurateRip URL to load data from
        url: String,
    },
}

#[derive(Debug, Subcommand)]
enum CdCommand {
    /// Retrieve information about the currently inserted CD
    #[command(infer_long_args = true)]
    Info(IdentifyArguments),
    /// Rip a CD
    #[command(infer_long_args = true, after_help = TEMPLATE_HELP)]
    Rip(RipArguments),
}

#[derive(Debug, Args)]
pub struct IdentifyArguments {
    /// MusicBrainz release ID to match to (if there are multiple); its last few characters are enough
    #[arg(short = 'R', long, value_name = "ID")]
    pub release_id: Option<String>,
    /// Prompt if there are multiple matching releases
    #[arg(short, long)]
    pub prompt: bool,
    /// Filter releases by country
    #[arg(short, long)]
    pub country: Option<String>,
    /// Artist and title to search Discogs for if MusicBrainz and FreeDB don't know the disc
    #[arg(long, value_name = "TEXT")]
    pub search: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum CoverArt {
    /// Save it as a separate file
    File,
    /// Embed it into the tracks
    Embed,
    /// Do both
    Complete,
}

#[derive(Debug, Args)]
pub struct RipArguments {
    #[command(flatten)]
    pub identify: IdentifyArguments,
    /// Logger to use; "whipsaw" is the only one
    #[arg(short = 'L', long, default_value = "whipsaw")]
    pub logger: String,
    /// Sample read offset [default: the one configured for the drive]
    #[arg(short, long, value_name = "SAMPLES", allow_hyphen_values = true)]
    pub offset: Option<i32>,
    /// Read into the lead-out portion of the disc; needs a patched cd-paranoia and a drive that can do it
    #[arg(short = 'x', long = "force-overread", id = "overread")]
    pub overread: bool,
    /// Output directory; will be included in file paths in the log
    #[arg(short = 'O', long, value_name = "DIR", default_value = ".")]
    pub output_directory: String,
    /// Directory to change to; files will be created relative to it when not absolute
    #[arg(short = 'W', long, value_name = "DIR")]
    pub working_directory: Option<String>,
    /// Template for track file naming
    #[arg(long, value_name = "TEMPLATE", default_value = DEFAULT_TRACK_TEMPLATE)]
    pub track_template: String,
    /// Template for disc file naming
    #[arg(long, value_name = "TEMPLATE", default_value = DEFAULT_DISC_TEMPLATE)]
    pub disc_template: String,
    /// Continue ripping if the CD is unknown
    #[arg(short = 'U', long)]
    pub unknown: bool,
    /// Continue ripping if the disc is a CD-R
    #[arg(long)]
    pub cdr: bool,
    /// Fetch cover art
    #[arg(short = 'C', long, value_name = "WHAT")]
    pub cover_art: Option<CoverArt>,
    /// Number of attempts before giving up on a track; 0 means infinity
    #[arg(short = 'r', long, value_name = "NUMBER", default_value_t = 5)]
    pub max_retries: u32,
    /// Continue with the next track instead of giving up if a track can't be ripped
    #[arg(short, long)]
    pub keep_going: bool,
}

#[derive(Debug, Subcommand)]
enum DriveCommand {
    /// Determine whether cd-paranoia can defeat the audio cache of the drive
    #[command(infer_long_args = true)]
    Analyze(DeviceArguments),
    /// List available CD drives
    List,
}

#[derive(Debug, Subcommand)]
enum ImageCommand {
    /// Verify the images described by .cue files against the AccurateRip database
    Verify {
        /// Cue file to load rip image from
        #[arg(required = true)]
        cuefile: Vec<String>,
    },
}

#[derive(Debug, Subcommand)]
enum OffsetCommand {
    /// Find the drive's read offset by ripping tracks from a CD in the AccurateRip database
    #[command(infer_long_args = true)]
    Find {
        /// Offsets to try, comma-separated, with colons for ranges
        #[arg(
            short,
            long,
            allow_hyphen_values = true,
            hide_default_value = true,
            default_value = commands::offset::COMMON_OFFSETS
        )]
        offsets: String,
        #[command(flatten)]
        device: DeviceArguments,
    },
}

/// Take defaults from the configuration file: those for `whipsaw cd rip` are
/// in the section `[whipsaw.cd.rip]`, with dashes in option names written as
/// underscores.
fn with_configured_defaults(command: Command, section: &str, config: &Config) -> Result<Command> {
    let mut problem = None;
    let mut command = command.mut_args(|arg| {
        let key = arg.get_id().as_str().to_string();
        if arg.is_positional() || matches!(arg.get_action(), ArgAction::Help | ArgAction::Version) {
            return arg;
        }
        if matches!(arg.get_action(), ArgAction::SetTrue) {
            return match config.get_bool(section, &key) {
                Ok(Some(value)) => arg.default_value(value.to_string()),
                Ok(None) => arg,
                Err(e) => {
                    problem = Some(e);
                    arg
                }
            };
        }
        match config.get(section, &key) {
            Some(value) => arg.default_value(value),
            None => arg,
        }
    });
    if let Some(problem) = problem {
        return Err(problem);
    }
    let names: Vec<String> = command.get_subcommands().map(|c| c.get_name().to_string()).collect();
    for name in names {
        let section = format!("{section}.{name}");
        let mut result = Ok(());
        command = command.mut_subcommand(name, |subcommand| {
            let unchanged = subcommand.clone();
            with_configured_defaults(subcommand, &section, config).unwrap_or_else(|e| {
                result = Err(e);
                unchanged
            })
        });
        result?;
    }
    Ok(command)
}

/// The drive to use, as the path of the device itself.
fn find_device(arguments: &[&DeviceArguments]) -> Result<String> {
    let device = match arguments.iter().find_map(|a| a.device.clone()) {
        Some(device) => device,
        None => drive::list().into_iter().next().ok_or_else(|| Error::refused("no CD-DA drives found"))?,
    };
    let path = std::fs::canonicalize(&device)
        .map_err(|_| Error::refused(format!("CD-DA device {device} not found")))?;
    Ok(path.to_string_lossy().into_owned())
}

/// Print the help of a command that needs a subcommand but got none.
fn print_help(command: &mut Command, name: Option<&str>) -> Result<i32> {
    command.build();
    let command = match name {
        Some(name) => command.find_subcommand_mut(name).expect("the subcommand exists"),
        None => command,
    };
    command.print_help()?;
    Ok(0)
}

fn run(cli: Cli, command: &mut Command, config: &mut Config) -> Result<i32> {
    crate::cleanup::on_interrupt()?;
    let http = Client::default();
    let top = &cli.top;
    match cli.command {
        None => print_help(command, None),
        Some(TopCommand::Accurip { command: None }) => print_help(command, Some("accurip")),
        Some(TopCommand::Accurip { command: Some(AccuripCommand::Show { url }) }) => {
            commands::lookup::accuraterip(&http, &url)
        }
        Some(TopCommand::Cd { command: None, .. }) => print_help(command, Some("cd")),
        Some(TopCommand::Cd { device, command: Some(CdCommand::Info(arguments)) }) => {
            commands::cd::info(&http, config, &find_device(&[&device])?, top, &arguments)
        }
        Some(TopCommand::Cd { device, command: Some(CdCommand::Rip(arguments)) }) => {
            commands::cd::rip(&http, config, &find_device(&[&device])?, top, &arguments)
        }
        Some(TopCommand::Drive { command: None }) => print_help(command, Some("drive")),
        Some(TopCommand::Drive { command: Some(DriveCommand::List) }) => commands::drive::list(config),
        Some(TopCommand::Drive { command: Some(DriveCommand::Analyze(device)) }) => {
            commands::drive::analyze(config, &find_device(&[&device])?)
        }
        Some(TopCommand::Image { command: None }) => print_help(command, Some("image")),
        Some(TopCommand::Image { command: Some(ImageCommand::Verify { cuefile }) }) => {
            commands::image::verify(&http, &cuefile)
        }
        Some(TopCommand::Mblookup { mbid }) => {
            let server = config.musicbrainz_server()?;
            commands::lookup::musicbrainz(&MusicBrainz { http: &http, server, record: top.record }, &mbid)
        }
        Some(TopCommand::Offset { command: None }) => print_help(command, Some("offset")),
        Some(TopCommand::Offset { command: Some(OffsetCommand::Find { offsets, device }) }) => {
            commands::offset::find(&http, config, &find_device(&[&device])?, top, &offsets)
        }
    }
}

/// Run whipsaw and return its exit code.
pub fn main() -> i32 {
    // Stop quietly when the output is piped into something like `head`.
    // SAFETY: resetting a signal to its default action is always sound.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
    if let Err(problem) = logging::init() {
        eprintln!("{problem}");
        return 2;
    }
    let result = Config::load().and_then(|mut config| {
        let mut command = with_configured_defaults(Cli::command(), "whipsaw", &config)?;
        let cli =
            command.try_get_matches_from_mut(std::env::args_os()).and_then(|m| Cli::from_arg_matches(&m));
        match cli {
            Ok(cli) => run(cli, &mut command, &mut config),
            Err(e) => {
                let _ = e.print();
                Ok(if e.kind() == ErrorKind::InvalidSubcommand { 1 } else { e.exit_code() })
            }
        }
    });
    result.unwrap_or_else(|e| {
        critical!("{e}");
        e.exit_code()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(config: &str, arguments: &[&str]) -> std::result::Result<Cli, clap::Error> {
        let config = Config::parse("x", config).unwrap();
        let mut command = with_configured_defaults(Cli::command(), "whipsaw", &config).unwrap();
        let matches = command.try_get_matches_from_mut(std::iter::once(&"whipsaw").chain(arguments))?;
        Cli::from_arg_matches(&matches)
    }

    fn rip(config: &str, arguments: &[&str]) -> RipArguments {
        match parse(config, &[&["cd", "rip"], arguments].concat()).unwrap().command {
            Some(TopCommand::Cd { command: Some(CdCommand::Rip(arguments)), .. }) => arguments,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn definition_is_sound() {
        Cli::command().debug_assert();
    }

    #[test]
    fn options_and_defaults() {
        let defaults = rip("", &[]);
        assert_eq!(defaults.max_retries, 5);
        assert_eq!(defaults.offset, None);
        assert_eq!(defaults.track_template, DEFAULT_TRACK_TEMPLATE);
        assert!(!defaults.keep_going && defaults.cover_art.is_none());
        assert_eq!(rip("", &["-o", "-24"]).offset, Some(-24));
        assert_eq!(rip("", &["--offset=+6"]).offset, Some(6));
        // Long options can be shortened.
        assert!(rip("", &["--keep"]).keep_going);
        assert_eq!(rip("", &["-C", "embed", "-R", "abc"]).identify.release_id.as_deref(), Some("abc"));
        let top = parse("", &["-e", "never", "-c", "False", "drive", "list"]).unwrap().top;
        assert_eq!((top.eject, top.drive_auto_close), (Eject::Never, false));
    }

    #[test]
    fn configuration_changes_defaults() {
        let config = "[whipsaw]\neject = never\n[whipsaw.cd.rip]\nunknown = True\nmax_retries = 9\n\
                      output_directory = ~/Music\ntrack_template = %%A/%t\noverread = yes\ncover_art = file\n";
        let configured = rip(config, &[]);
        assert!(configured.unknown && configured.overread);
        assert_eq!(configured.max_retries, 9);
        assert_eq!(configured.output_directory, "~/Music");
        assert_eq!(configured.track_template, "%A/%t");
        assert_eq!(configured.cover_art, Some(CoverArt::File));
        assert_eq!(rip(config, &["-r", "2"]).max_retries, 2);
        assert_eq!(parse(config, &[]).unwrap().top.eject, Eject::Never);

        assert!(parse("[whipsaw.cd.rip]\nmax_retries = many\n", &["cd", "rip"]).is_err());
        let config = Config::parse("x", "[whipsaw.cd.rip]\nunknown = perhaps\n").unwrap();
        assert!(with_configured_defaults(Cli::command(), "whipsaw", &config).is_err());
    }
}
