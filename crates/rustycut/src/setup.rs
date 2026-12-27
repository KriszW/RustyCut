//! Gets what RustyCut needs from others onto this computer.

use crate::job::Job;
use crate::media::{self, Result, Tools, io_err, other};
use serde::Serialize;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

#[derive(Clone, Debug, Serialize)]
pub struct Ffmpeg {
    pub state: Tools,
    /// What to enter in a terminal to install it.
    pub command: &'static str,
    /// Whether [`install_ffmpeg`] can do that.
    pub can_install: bool,
}

const INSTALL: &str = if cfg!(windows) {
    "winget install Gyan.FFmpeg"
} else if cfg!(target_os = "macos") {
    // The usual build cannot draw text or recognise speech.
    "brew install ffmpeg-full"
} else {
    "sudo apt install ffmpeg"
};

pub fn ffmpeg() -> Ffmpeg {
    let state = media::tools();
    Ffmpeg {
        state,
        command: INSTALL,
        can_install: state != Tools::Ready && installer().is_some(),
    }
}

/// The package manager of this computer with everything it needs to work without questions.
fn installer() -> Option<Command> {
    let (places, arguments): (Vec<PathBuf>, &[&str]) = if cfg!(windows) {
        let local = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
        let arguments = &[
            "install",
            "--id=Gyan.FFmpeg",
            "--exact",
            "--source=winget",
            "--accept-source-agreements",
            "--accept-package-agreements",
            "--disable-interactivity",
        ];
        (
            vec![local.join(r"Microsoft\WindowsApps\winget.exe")],
            arguments,
        )
    } else if cfg!(target_os = "macos") {
        let places = ["/opt/homebrew/bin/brew", "/usr/local/bin/brew"];
        (
            places.map(PathBuf::from).into(),
            &["install", "ffmpeg-full"],
        )
    } else {
        // Package managers of Linux ask for a password.
        return None;
    };
    // The one of Windows is a link that only the system can follow.
    let program = places.into_iter().find(|p| p.symlink_metadata().is_ok())?;
    let mut c = Command::new(program);
    c.args(arguments).stdin(Stdio::null());
    #[cfg(windows)]
    media::hide_window(&mut c);
    Some(c)
}

/// Installs FFmpeg, which is about 100 MB to download.
pub fn install_ffmpeg(job: &Job) -> Result<()> {
    let Some(mut c) = installer() else {
        return other(format!("enter this in a terminal: {INSTALL}"));
    };
    job.step("Installing FFmpeg");
    let output = tempfile::NamedTempFile::new().map_err(io_err("the output of the installer"))?;
    let file = output
        .reopen()
        .map_err(io_err("the output of the installer"))?;
    let mut child = c
        .stdout(file)
        .stderr(Stdio::null())
        .spawn()
        .map_err(io_err("the installer"))?;
    while child.try_wait().map_err(io_err("the installer"))?.is_none() {
        if let Err(stopped) = job.cancel.check() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(stopped);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    match media::tools() {
        // It can also have been there already, which package managers call a mistake.
        Tools::Ready => Ok(()),
        _ => {
            let text = std::fs::read(output.path()).unwrap_or_default();
            let text = String::from_utf8_lossy(&text);
            let last = text.lines().map(str::trim).rfind(|l| !l.is_empty());
            other(format!(
                "FFmpeg could not be installed: {}",
                last.unwrap_or("the installer did not say why")
            ))
        }
    }
}
