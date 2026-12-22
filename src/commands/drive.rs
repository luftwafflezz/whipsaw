//! `whipsaw drive list` and `whipsaw drive analyze`

use crate::cdparanoia;
use crate::config::Config;
use crate::drive;
use crate::error::{Error, Result};

pub fn list(config: &Config) -> Result<i32> {
    let devices = drive::list();
    if devices.is_empty() {
        critical!("no drives found");
    }
    for device in devices {
        let Some(id) = drive::identify(&device) else {
            println!("drive: {device}");
            continue;
        };
        println!("drive: {device}, vendor: {}, model: {}, release: {}", id.vendor, id.model, id.release);
        match config.read_offset(&id) {
            Some(offset) => println!("       Configured read offset: {offset}"),
            None => warning!("no read offset found. Run 'whipsaw offset find'"),
        }
        match config.defeats_cache(&id) {
            Some(true) => println!("       Can defeat audio cache: True"),
            Some(false) => println!("       Can defeat audio cache: False"),
            None => {
                warning!("unknown whether audio cache can be defeated. Run 'whipsaw drive analyze'");
            }
        }
    }
    Ok(0)
}

pub fn analyze(config: &mut Config, device: &str) -> Result<i32> {
    println!("Analyzing the caching behaviour of the drive, this can take a few minutes");
    let Some(defeats_cache) = cdparanoia::analyze(device)? else {
        return Err(Error::refused("cannot analyze the drive: is there a CD in it?"));
    };
    let verb = if defeats_cache { "can" } else { "cannot" };
    info!("cdparanoia {verb} defeat the audio cache on this drive");
    match drive::identify(device) {
        Some(id) => {
            info!("adding drive cache behaviour to configuration file");
            config.set_defeats_cache(&id, defeats_cache)?;
        }
        None => error!("drive caching behaviour not saved: could not get device info"),
    }
    Ok(0)
}
