//! Temporary files that also go away when whipsaw is interrupted.

use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::{Mutex, MutexGuard};

use crate::error::{Error, Result};

/// What an interrupt has to clean up: a running program and files.
struct Pending {
    child: Option<u32>,
    paths: Vec<PathBuf>,
}

static PENDING: Mutex<Pending> = Mutex::new(Pending { child: None, paths: Vec::new() });

fn pending() -> MutexGuard<'static, Pending> {
    PENDING.lock().unwrap_or_else(|e| e.into_inner())
}

fn remove(path: &Path) {
    let _ = if path.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) };
}

/// Clean up and exit with code 2 on Ctrl-C and friends.
pub fn on_interrupt() -> Result<()> {
    ctrlc::set_handler(|| {
        let pending = pending();
        if let Some(pid) = pending.child {
            // SAFETY: kill() has no memory safety requirements. The process
            // hasn't been waited for yet, so the ID can't belong to another.
            unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
        }
        pending.paths.iter().for_each(|path| remove(path));
        crate::progress::clear();
        std::process::exit(2);
    })
    .map_err(|e| Error::failed(format!("can't handle interrupts: {e}")))
}

/// A file or directory that is removed when this goes out of scope.
#[derive(Debug)]
pub struct Scratch(PathBuf);

impl Scratch {
    pub fn directory() -> Result<Self> {
        let directory = tempfile::Builder::new().prefix("whipsaw.").tempdir()?.keep();
        Ok(Scratch::adopt(directory))
    }

    /// Take over a file, whether it exists already or not.
    pub fn adopt(path: PathBuf) -> Self {
        pending().paths.push(path.clone());
        Scratch(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Move the file to where it is meant to stay.
    pub fn persist(self, target: &Path) -> std::io::Result<()> {
        std::fs::rename(&self.0, target)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        remove(&self.0);
        pending().paths.retain(|p| p != &self.0);
    }
}

/// A running program that is stopped when this goes out of scope.
pub struct Running(Child);

impl Running {
    pub fn new(child: Child) -> Self {
        pending().child = Some(child.id());
        Running(child)
    }

    pub fn child(&mut self) -> &mut Child {
        &mut self.0
    }

    pub fn wait(mut self) -> std::io::Result<std::process::ExitStatus> {
        self.0.wait()
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let mut pending = pending();
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
        pending.child = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scratch_files_go_away() {
        let directory = Scratch::directory().unwrap();
        let path = directory.path().to_path_buf();
        let file = Scratch::adopt(path.join("a"));
        std::fs::write(file.path(), "x").unwrap();
        file.persist(&path.join("b")).unwrap();
        assert!(path.join("b").exists());
        drop(Scratch::adopt(path.join("b")));
        assert!(!path.join("b").exists());
        drop(directory);
        assert!(!path.exists());
    }
}
