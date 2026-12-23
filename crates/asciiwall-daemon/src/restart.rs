//! Following the config file: a daemon that runs on its own polls the file's
//! modification time and replaces itself when it changes.

use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// A file and the modification time it had at startup.
pub struct Watch {
    path: PathBuf,
    stamp: Option<SystemTime>,
}

impl Watch {
    pub fn new(path: &Path) -> Self {
        Watch {
            path: path.into(),
            stamp: modified(path),
        }
    }

    pub fn changed(&self) -> bool {
        modified(&self.path) != self.stamp
    }
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Replaces this process with a fresh copy of itself; returns only on failure.
pub fn restart() -> anyhow::Error {
    let mut args = std::env::args_os();
    // argv[0], not current_exe(): after a rebuild /proc/self/exe names the
    // deleted old binary.
    let program = args.next().unwrap_or_else(|| "asciiwall".into());
    let err = std::process::Command::new(program).args(args).exec();
    anyhow::Error::new(err).context("restarting after a change")
}
