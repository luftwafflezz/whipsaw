//! whipsaw: a CD-DA ripper that puts accuracy first.
//!
//! The audio itself is read by `cd-paranoia`, the disc layout by `cdrdao`
//! and encoding is done by `ffmpeg`; everything else lives here.

#[macro_use]
pub mod logging;

pub mod accuraterip;
pub mod art;
pub mod audio;
pub mod cdparanoia;
pub mod cdrdao;
pub mod cdtext;
pub mod cleanup;
pub mod cli;
pub mod commands;
pub mod config;
pub mod cue;
pub mod discogs;
pub mod drive;
pub mod error;
pub mod ffmpeg;
pub mod frames;
pub mod freedb;
pub mod http;
pub mod image;
pub mod metadata;
pub mod musicbrainz;
pub mod naming;
pub mod paths;
pub mod progress;
pub mod result;
pub mod rip;
pub mod riplog;
pub mod table;
pub mod tags;
pub mod toc;
pub mod yaml;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
