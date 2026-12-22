//! Finding and operating CD drives.

use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::process::Command;

use crate::config::DriveId;

const SYS_BLOCK: &str = "/sys/block";

/// Paths of all CD drives.
pub fn list() -> Vec<String> {
    let mut drives = list_in(Path::new(SYS_BLOCK));
    if drives.is_empty() {
        let usual = ["/dev/cdrom", "/dev/cdrecorder"];
        drives.extend(usual.iter().filter(|path| Path::new(path).exists()).map(|path| path.to_string()));
    }
    drives
}

fn list_in(sys: &Path) -> Vec<String> {
    let mut numbers: Vec<u32> = std::fs::read_dir(sys)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.strip_prefix("sr")?.parse().ok())
        .collect();
    numbers.sort_unstable();
    numbers.into_iter().map(|n| format!("/dev/sr{n}")).collect()
}

/// Vendor, model and release of a drive, padded with spaces as the drive
/// reports them.
pub fn identify(device: &str) -> Option<DriveId> {
    identify_in(Path::new(SYS_BLOCK), device)
}

fn identify_in(sys: &Path, device: &str) -> Option<DriveId> {
    let directory = sys.join(Path::new(device).file_name()?).join("device");
    let read = |name| {
        let text = std::fs::read(directory.join(name)).ok()?;
        Some(String::from_utf8_lossy(&text).trim_end_matches('\n').to_string())
    };
    Some(DriveId { vendor: read("vendor")?, model: read("model")?, release: read("rev")? })
}

/// Whether the drive says that there is no disc in it.
pub fn is_empty(device: &str) -> bool {
    const CDROM_DRIVE_STATUS: libc::c_ulong = 0x5326;
    const CDS_NO_DISC: libc::c_int = 1;
    let Ok(file) = std::fs::File::options().read(true).custom_flags(libc::O_NONBLOCK).open(device) else {
        return false;
    };
    // SAFETY: this request takes no pointer and only returns a status.
    unsafe { libc::ioctl(file.as_raw_fd(), CDROM_DRIVE_STATUS as _, 0) == CDS_NO_DISC }
}

fn run(program: &str, arguments: &[&str]) {
    debug!("running {program} {}", arguments.join(" "));
    match Command::new(program).args(arguments).output() {
        Ok(output) if output.status.success() => {}
        Ok(output) => {
            let message = String::from_utf8_lossy(&output.stderr);
            warning!("'{program} {}' failed: {}", arguments.join(" "), message.trim_end());
        }
        Err(e) => warning!("could not run {program}: {e}"),
    }
}

pub fn eject(device: &str) {
    run("eject", &[device]);
}

/// Close the tray.
pub fn load(device: &str) {
    run("eject", &["-t", device]);
}

/// Unmount the disc if a desktop has mounted it.
pub fn unmount(device: &str) {
    let mounts = std::fs::read_to_string("/proc/mounts").unwrap_or_default();
    if mounts.lines().any(|line| line.split(' ').next() == Some(device)) {
        println!("Device {device} is mounted, unmounting");
        run("umount", &[device]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_and_identifies_drives() {
        let sys = tempfile::tempdir().unwrap();
        for name in ["sda", "sr10", "sr2", "srx"] {
            std::fs::create_dir_all(sys.path().join(name).join("device")).unwrap();
        }
        assert_eq!(list_in(sys.path()), ["/dev/sr2", "/dev/sr10"]);
        assert_eq!(identify_in(sys.path(), "/dev/sr2"), None);
        for (name, text) in [("vendor", "PLEXTOR \n"), ("model", "DVDR   PX-L890SA\n"), ("rev", "1.07\n")] {
            std::fs::write(sys.path().join("sr2/device").join(name), text).unwrap();
        }
        assert_eq!(
            identify_in(sys.path(), "/dev/sr2"),
            Some(DriveId {
                vendor: "PLEXTOR ".into(),
                model: "DVDR   PX-L890SA".into(),
                release: "1.07".into()
            })
        );
    }

    #[test]
    fn ordinary_files_are_not_empty_drives() {
        assert!(!is_empty("/dev/null"));
        assert!(!is_empty("/nonexistent"));
    }
}
