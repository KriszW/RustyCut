//! Runs FFmpeg and FFprobe as separate programs.

use crate::analysis::Span;
use crate::hdr::Hdr;
use crate::lut::Lut;
use crate::model::*;
use serde::Serialize;
use serde_json::Value;
use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0} was not found. Install FFmpeg 7 or newer, or set {1}")]
    MissingTool(String, &'static str),
    #[error(
        "this FFmpeg was built without the filter {0}. Install a complete build, on macOS with: brew install ffmpeg-full"
    )]
    MissingFilter(String),
    #[error("FFmpeg failed: {0}")]
    Ffmpeg(String),
    #[error("{0}: {1}")]
    Io(String, #[source] std::io::Error),
    #[error(transparent)]
    Edit(#[from] crate::command::EditError),
    #[error("the language model did not answer in the expected form")]
    Form,
    #[error("there is no language model at {0}. The address usually ends in /v1")]
    NoLlm(String),
    #[error("this needs the speech model, which has not been downloaded yet")]
    NoSpeechModel,
    #[error("{0}")]
    Other(String),
    #[error("cancelled")]
    Cancelled,
}

pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn io_err(context: impl std::fmt::Display) -> impl FnOnce(std::io::Error) -> Error {
    let context = context.to_string();
    move |e| Error::Io(context, e)
}

pub(crate) fn other<T>(message: impl Into<String>) -> Result<T> {
    Err(Error::Other(message.into()))
}

/// Shared flag that stops a running job.
#[derive(Clone, Default)]
pub struct Cancel {
    flag: Arc<AtomicBool>,
    whole: Option<Arc<Cancel>>,
}

impl Cancel {
    /// For a part of the job. It stops with the job, but the job does not stop with it.
    pub fn part(&self) -> Cancel {
        Cancel {
            flag: Arc::default(),
            whole: Some(Arc::new(self.clone())),
        }
    }
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::Relaxed);
    }
    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::Relaxed) || self.whole.as_ref().is_some_and(|w| w.is_cancelled())
    }
    pub fn check(&self) -> Result<()> {
        if self.is_cancelled() {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }
}

struct KillOnDrop(Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn program(name: &str, env: &'static str) -> PathBuf {
    if let Some(path) = std::env::var_os(env).filter(|p| !p.is_empty()) {
        return path.into();
    }
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(&file)))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| launcher::program(&file))
}

/// Package managers for Windows do not put a program itself on the path but a small launcher. If that
/// was stopped, the program would go on, so it has to be started directly.
#[cfg(windows)]
mod launcher {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    pub fn program(file: &str) -> PathBuf {
        static KNOWN: Mutex<Option<HashMap<String, PathBuf>>> = Mutex::new(None);
        let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
        let known = known.get_or_insert_default();
        if let Some(path) = known.get(file) {
            return path.clone();
        }
        let folders = std::env::var_os("PATH").unwrap_or_default();
        let mut places = std::env::split_paths(&folders)
            .chain(installed_by_winget())
            .map(|dir| dir.join(file));
        // It can be installed while the app is running, so a miss is not remembered.
        let Some(found) = places.find(|p| p.is_file()) else {
            return file.into();
        };
        let path = behind(&found).filter(|p| p.is_file()).unwrap_or(found);
        known.insert(file.into(), path.clone());
        path
    }

    /// Programs that are already running do not hear that the path was extended.
    fn installed_by_winget() -> Vec<PathBuf> {
        let Some(local) = std::env::var_os("LOCALAPPDATA") else {
            return Vec::new();
        };
        winget_folders(&Path::new(&local).join(r"Microsoft\WinGet"))
    }

    fn winget_folders(winget: &Path) -> Vec<PathBuf> {
        let inside = |dir: &Path| {
            let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
            entries.map(|e| e.path()).collect::<Vec<_>>()
        };
        let is_ffmpeg = |p: &PathBuf| {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            name.starts_with("Gyan.FFmpeg")
        };
        let packages = inside(&winget.join("Packages"));
        let builds = packages
            .iter()
            .filter(|p| is_ffmpeg(p))
            .flat_map(|p| inside(p));
        std::iter::once(winget.join("Links"))
            .chain(builds.map(|build| build.join("bin")))
            .collect()
    }

    fn behind(launcher: &Path) -> Option<PathBuf> {
        // Scoop writes it into a file next to the launcher.
        if let Ok(text) = std::fs::read_to_string(launcher.with_extension("shim")) {
            return scoop_target(&text);
        }
        // Those of Chocolatey say it themselves.
        let folder = launcher.parent()?;
        let name = |p: &Path| p.file_name().map(|n| n.to_ascii_lowercase());
        if name(folder)? != "bin" || name(folder.parent()?)? != "chocolatey" {
            return None;
        }
        let mut c = std::process::Command::new(launcher);
        super::hide_window(c.arg("--shimgen-noop"));
        let output = c.stdin(std::process::Stdio::null()).output().ok()?;
        chocolatey_target(&String::from_utf8_lossy(&output.stdout))
    }

    fn scoop_target(text: &str) -> Option<PathBuf> {
        let mut settings = text.lines().filter_map(|l| l.split_once('='));
        let (_, path) = settings.find(|(name, _)| name.trim() == "path")?;
        Some(path.trim().trim_matches('"').into())
    }

    fn chocolatey_target(text: &str) -> Option<PathBuf> {
        let mut lines = text.lines().map(str::trim);
        let path = lines.find_map(|l| l.strip_prefix("path to executable:"))?;
        Some(path.trim().into())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn launchers_reveal_the_program_behind_them() {
            let scoop = "path = \"C:\\scoop\\apps\\ffmpeg\\current\\bin\\ffmpeg.exe\"\nargs =\n";
            let expected = PathBuf::from(r"C:\scoop\apps\ffmpeg\current\bin\ffmpeg.exe");
            assert_eq!(scoop_target(scoop), Some(expected));
            let chocolatey = "[shim]: Set up Shim to run with the following parameters:\r\n  \
                              path to executable: C:\\tools\\ffmpeg.exe\r\n  is gui? False\r\n";
            let expected = PathBuf::from(r"C:\tools\ffmpeg.exe");
            assert_eq!(chocolatey_target(chocolatey), Some(expected));
            assert_eq!(chocolatey_target("ffmpeg version 9.1"), None);
        }

        #[test]
        fn ffmpeg_is_found_where_winget_puts_it() {
            let winget = tempfile::tempdir().unwrap();
            let package = winget
                .path()
                .join("Packages")
                .join("Gyan.FFmpeg_Source_8wekyb");
            let bin = package.join("ffmpeg-9.1-full_build").join("bin");
            std::fs::create_dir_all(&bin).unwrap();
            std::fs::create_dir_all(winget.path().join("Packages").join("Other.Tool")).unwrap();
            let expected = [winget.path().join("Links"), bin];
            assert_eq!(winget_folders(winget.path()), expected);
        }
    }
}

/// Apps that are opened from the Dock are not told where Homebrew and MacPorts keep programs.
#[cfg(target_os = "macos")]
mod launcher {
    use std::path::PathBuf;

    /// Homebrew never puts its complete build of FFmpeg on the path.
    const COMPLETE: [&str; 2] = [
        "/opt/homebrew/opt/ffmpeg-full/bin",
        "/usr/local/opt/ffmpeg-full/bin",
    ];
    const USUAL: [&str; 3] = ["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin"];

    pub fn program(file: &str) -> PathBuf {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let complete = COMPLETE.into_iter().map(PathBuf::from);
        let mut places = complete
            .chain(std::env::split_paths(&path))
            .chain(USUAL.into_iter().map(PathBuf::from))
            .map(|dir| dir.join(file));
        places.find(|p| p.is_file()).unwrap_or_else(|| file.into())
    }

    /// For programs that look for others themselves.
    pub fn search_path() -> std::ffi::OsString {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let places = std::env::split_paths(&path).chain(USUAL.into_iter().map(PathBuf::from));
        std::env::join_paths(places).unwrap_or(path)
    }
}
#[cfg(target_os = "macos")]
pub(crate) use launcher::search_path;

#[cfg(not(any(windows, target_os = "macos")))]
mod launcher {
    pub fn program(file: &str) -> std::path::PathBuf {
        file.into()
    }
}

/// Programs without any console would lose their input and output if they start another one.
#[cfg(windows)]
pub(crate) fn hide_window(c: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    c.creation_flags(CREATE_NO_WINDOW);
}

pub(crate) fn command(name: &str, env: &'static str) -> Command {
    let mut c = Command::new(program(name, env));
    c.stdin(Stdio::null());
    #[cfg(windows)]
    hide_window(&mut c);
    c
}

/// Whether the programs are there that read and write media.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Tools {
    Ready,
    Missing,
    TooOld,
}

const OLDEST_FFMPEG: u32 = 7;

pub fn tools() -> Tools {
    let version = |name, env| {
        let output = command(name, env).arg("-version").output().ok()?;
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        output.status.success().then_some(text)
    };
    let programs = [
        version("ffmpeg", "RUSTYCUT_FFMPEG"),
        version("ffprobe", "RUSTYCUT_FFPROBE"),
    ];
    if programs.iter().any(Option::is_none) {
        Tools::Missing
    } else if programs.iter().flatten().any(|text| is_too_old(text)) {
        Tools::TooOld
    } else {
        Tools::Ready
    }
}

/// Builds from the newest source have a name instead of a number, for example `N-118000-g1a2b3c`.
fn is_too_old(version: &str) -> bool {
    let number = version.split_whitespace().nth(2).unwrap_or_default();
    let major = number.trim_start_matches('n').split(['.', '-']).next();
    major
        .and_then(|m| m.parse::<u32>().ok())
        .is_some_and(|m| m < OLDEST_FFMPEG)
}

pub fn ffmpeg() -> Command {
    let mut c = command("ffmpeg", "RUSTYCUT_FFMPEG");
    c.args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y"]);
    c
}

/// Playlists and similar formats can make FFmpeg open other files or web addresses, so only real
/// media formats are accepted, whatever the file is called.
pub const FORMATS: &str = "mov,matroska,avi,mpegts,mpeg,mp3,wav,aac,flac,ogg,image2,png_pipe,jpeg_pipe,webp_pipe,bmp_pipe";

/// Arguments that open a media file as an input.
pub fn input(path: &Path) -> [std::ffi::OsString; 4] {
    [
        "-format_whitelist".into(),
        FORMATS.into(),
        "-i".into(),
        path.into(),
    ]
}

fn spawn(c: &mut Command) -> Result<KillOnDrop> {
    c.stderr(Stdio::piped());
    c.spawn().map(KillOnDrop).map_err(|e| {
        let name = c.get_program().to_string_lossy().into_owned();
        if e.kind() == std::io::ErrorKind::NotFound {
            let env = if name.contains("ffprobe") {
                "RUSTYCUT_FFPROBE"
            } else {
                "RUSTYCUT_FFMPEG"
            };
            Error::MissingTool(name, env)
        } else {
            Error::Io(name, e)
        }
    })
}

/// Runs a program while `talk` uses its input or output. Standard error is collected so it can be
/// shown if the program fails.
fn attend(c: &mut Command, talk: impl FnOnce(&mut Child) -> Result<()>) -> Result<()> {
    let mut child = spawn(c)?;
    let stderr = child.0.stderr.take().expect("stderr is piped");
    let errors = std::thread::spawn(move || {
        let mut tail: Vec<String> = Vec::new();
        for line in BufReader::new(stderr).split(b'\n').map_while(|l| l.ok()) {
            if tail.len() == 12 {
                tail.remove(0);
            }
            tail.push(String::from_utf8_lossy(&line).trim().to_string());
        }
        tail.join("\n")
    });
    match talk(&mut child.0) {
        // The program closed the connection, and will say why.
        Err(Error::Io(_, e)) if e.kind() == std::io::ErrorKind::BrokenPipe => {}
        other => other?,
    }
    let status = child.0.wait().map_err(io_err("waiting for FFmpeg"))?;
    let message = errors.join().unwrap_or_default();
    let filter = message.split_once("No such filter: '");
    if status.success() {
        Ok(())
    } else if let Some((name, _)) = filter.and_then(|(_, rest)| rest.split_once('\'')) {
        Err(Error::MissingFilter(name.into()))
    } else {
        Err(Error::Ffmpeg(if message.is_empty() {
            status.to_string()
        } else {
            message
        }))
    }
}

/// Runs a program and lets `read` take what it needs from its standard output.
pub(crate) fn read_from(
    c: &mut Command,
    read: impl FnOnce(&mut dyn Read) -> Result<()>,
) -> Result<()> {
    attend(c.stdout(Stdio::piped()), |child| {
        let mut stdout = child.stdout.take().expect("stdout is piped");
        read(&mut stdout)?;
        // Whatever is left has to go somewhere, or the program would wait forever.
        std::io::copy(&mut stdout, &mut std::io::sink()).map_err(io_err("reading output"))?;
        Ok(())
    })
}

/// Runs a program and lets `write` send something to its standard input.
pub(crate) fn write_to(
    c: &mut Command,
    write: impl FnOnce(&mut dyn Write) -> Result<()>,
) -> Result<()> {
    attend(c.stdin(Stdio::piped()).stdout(Stdio::null()), |child| {
        let mut stdin = child.stdin.take().expect("stdin is piped");
        write(&mut stdin)
    })
}

/// Runs a program and hands its standard output to `read`, piece by piece.
pub fn stream(
    c: &mut Command,
    cancel: &Cancel,
    mut read: impl FnMut(&[u8]) -> Result<()>,
) -> Result<()> {
    read_from(c, |stdout| {
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            cancel.check()?;
            let n = stdout.read(&mut buffer).map_err(io_err("reading output"))?;
            if n == 0 {
                return Ok(());
            }
            read(&buffer[..n])?;
        }
    })
}

pub fn run(c: &mut Command, cancel: &Cancel) -> Result<()> {
    stream(c, cancel, |_| Ok(()))
}

pub fn output(c: &mut Command) -> Result<Vec<u8>> {
    output_unless(c, &Cancel::default())
}

/// Everything that a program writes, unless it is cancelled.
pub fn output_unless(c: &mut Command, cancel: &Cancel) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    stream(c, cancel, |bytes| {
        out.extend_from_slice(bytes);
        Ok(())
    })?;
    Ok(out)
}

/// Runs FFmpeg with progress reports in seconds of finished output.
pub fn run_with_progress(
    c: &mut Command,
    cancel: &Cancel,
    mut progress: impl FnMut(f64),
) -> Result<()> {
    c.args(["-progress", "pipe:1", "-stats_period", "0.25"]);
    let mut pending = String::new();
    stream(c, cancel, |bytes| {
        pending.push_str(&String::from_utf8_lossy(bytes));
        while let Some(end) = pending.find('\n') {
            let line: String = pending.drain(..=end).collect();
            if let Some(us) = line
                .trim()
                .strip_prefix("out_time_us=")
                .and_then(|v| v.parse::<f64>().ok())
            {
                progress(us / 1e6);
            }
        }
        Ok(())
    })
}

/// Endings of the files that belong to a project.
pub const EXTENSIONS: &[&str] = &[
    "mp4", "mov", "mkv", "webm", "avi", "m4v", "mts", "m2ts", "mpg", "mpeg", "mp3", "wav", "m4a",
    "aac", "flac", "ogg", "opus", "png", "jpg", "jpeg", "webp", "bmp", "cube",
];
const IMAGES: &[&str] = &["png", "jpg", "jpeg", "webp", "bmp"];

fn has_extension(path: &Path, list: &[&str]) -> bool {
    path.extension()
        .and_then(OsStr::to_str)
        .is_some_and(|e| list.contains(&e.to_ascii_lowercase().as_str()))
}

pub fn is_media_file(path: &Path) -> bool {
    has_extension(path, EXTENSIONS)
}

/// Reads a file with a finished look.
pub fn read_lut(path: &Path) -> Result<Lut> {
    let text = std::fs::read_to_string(path).map_err(io_err(path.display()))?;
    Lut::parse(&text).map_err(|e| Error::Other(format!("{}: {e}", path.display())))
}

/// Reads the details of a media file. `relative` is the path stored in the project.
pub fn probe(file: &Path, relative: &str) -> Result<Asset> {
    let name = || {
        let name = file.file_name().and_then(OsStr::to_str);
        name.unwrap_or(relative).chars().take(200).collect()
    };
    if has_extension(file, &["cube"]) {
        read_lut(file)?;
        let size = std::fs::metadata(file).map_err(io_err(file.display()))?;
        return Ok(Asset {
            id: String::new(),
            name: name(),
            path: relative.into(),
            kind: AssetKind::Lut,
            duration_ms: 0,
            width: 0,
            height: 0,
            has_audio: false,
            size_bytes: size.len(),
            color_space: String::new(),
            transfer: String::new(),
            missing: false,
            hidden_areas: Vec::new(),
            facecam: None,
        });
    }
    let mut c = command("ffprobe", "RUSTYCUT_FFPROBE");
    c.args([
        "-v",
        "error",
        "-of",
        "json",
        "-show_format",
        "-show_streams",
        "-format_whitelist",
        FORMATS,
    ])
    .arg(file);
    let json: Value = serde_json::from_slice(&output(&mut c)?)
        .map_err(|e| Error::Other(format!("ffprobe returned invalid JSON: {e}")))?;
    let streams = json["streams"].as_array().cloned().unwrap_or_default();
    let of_type = |kind: &str| {
        streams.iter().find(|s| {
            // Cover art in audio files is reported as a video stream.
            s["codec_type"] == kind && s["disposition"]["attached_pic"] != 1
        })
    };
    let video = of_type("video");
    let has_audio = of_type("audio").is_some();
    let kind = match video {
        Some(_) if has_extension(file, IMAGES) => AssetKind::Image,
        Some(_) => AssetKind::Video,
        None if has_audio => AssetKind::Audio,
        None => return other(format!("{relative} contains no video, image or sound")),
    };
    let seconds = |v: &Value| v.as_str().and_then(|s| s.parse::<f64>().ok());
    let duration = video
        .and_then(|v| seconds(&v["duration"]))
        .or_else(|| seconds(&json["format"]["duration"]))
        .filter(|d| *d > 0.0);
    let duration = match duration {
        Some(duration) => duration,
        None if kind == AssetKind::Image => 0.0,
        // Recordings made in a browser do not say how long they are.
        None => measured_seconds(file)?,
    };
    let (mut width, mut height) = video.map_or((0, 0), |v| {
        let sar = v["sample_aspect_ratio"]
            .as_str()
            .and_then(|s| s.split_once(':'))
            .and_then(|(a, b)| Some(a.parse::<f64>().ok()? / b.parse::<f64>().ok()?))
            .filter(|r| r.is_finite() && *r > 0.0)
            .unwrap_or(1.0);
        let w = v["width"].as_f64().unwrap_or(0.0) * sar;
        (w.round() as u32, v["height"].as_u64().unwrap_or(0) as u32)
    });
    let rotation = video
        .and_then(|v| v["side_data_list"].as_array())
        .and_then(|l| l.iter().find_map(|d| d["rotation"].as_f64()))
        .unwrap_or(0.0);
    if (rotation.abs() / 90.0).round() as i64 % 2 == 1 {
        std::mem::swap(&mut width, &mut height);
    }
    Ok(Asset {
        id: String::new(),
        name: name(),
        path: relative.to_string(),
        kind,
        duration_ms: if kind == AssetKind::Image {
            0
        } else {
            (duration * 1000.0).round() as Ms
        },
        width,
        height,
        has_audio,
        size_bytes: std::fs::metadata(file).map(|m| m.len()).unwrap_or(0),
        color_space: video
            .and_then(|v| v["color_space"].as_str())
            .unwrap_or_default()
            .to_string(),
        transfer: video
            .and_then(|v| v["color_transfer"].as_str())
            .unwrap_or_default()
            .to_string(),
        missing: false,
        hidden_areas: Vec::new(),
        facecam: None,
    })
}

/// Plays a whole file to find out how long it is.
fn measured_seconds(file: &Path) -> Result<f64> {
    let mut c = ffmpeg();
    c.args(input(file)).args(["-f", "null", "-"]);
    let mut end = 0.0;
    run_with_progress(&mut c, &Cancel::default(), |t| end = t)?;
    Ok(end)
}

pub(crate) fn seconds(ms: Ms) -> String {
    format!("{:.3}", ms as f64 / 1000.0)
}

/// Writes one JPEG picture from a video or image.
pub fn thumbnail(
    source: &Path,
    asset: &Asset,
    at_ms: Ms,
    height: u32,
    target: &Path,
) -> Result<()> {
    let size = format!("-2:{height}");
    let filter = match Hdr::of(asset) {
        Some(hdr) => hdr.filters(&size)?,
        None => format!("scale={size}"),
    };
    let mut c = ffmpeg();
    if at_ms > 0 {
        c.args(["-ss", &seconds(at_ms)]);
    }
    c.args(input(source))
        .args(["-frames:v", "1", "-vf", &filter])
        .args(["-q:v", "4", "-f", "mjpeg"])
        .arg(target);
    run(&mut c, &Cancel::default())
}

/// Whether to read a video as BT.709 although it does not say so. That is what untagged HD video is
/// in practice, but FFmpeg would assume BT.601 and change the colours.
pub fn is_untagged_hd(asset: &Asset) -> bool {
    matches!(asset.color_space.as_str(), "" | "unknown") && asset.height >= 720
}

/// Writes a small H.264 copy that every browser can play and seek quickly.
pub fn proxy(source: &Path, asset: &Asset, target: &Path, cancel: &Cancel) -> Result<()> {
    let mut c = ffmpeg();
    c.args(input(source));
    if asset.kind == AssetKind::Audio {
        c.args(["-vn"]);
    } else {
        let matrix = if is_untagged_hd(asset) {
            "bt709"
        } else {
            "auto"
        };
        let size = "'if(gt(iw,ih),-2,min(iw,720))':'if(gt(iw,ih),min(ih,720),-2)'";
        let filter = match Hdr::of(asset) {
            Some(hdr) => format!("{},scale=out_color_matrix=bt709", hdr.filters(size)?),
            None => format!("scale={size}:in_color_matrix={matrix}:out_color_matrix=bt709"),
        };
        // Browsers only believe what a video says about its colours if it says everything.
        let colors = "setparams=color_primaries=bt709:color_trc=bt709";
        c.args(["-vf", &format!("{filter},format=yuv420p,{colors}")]);
        c.args([
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-crf",
            "26",
            "-g",
            "15",
            "-bf",
            "0",
            "-colorspace",
            "bt709",
            "-color_primaries",
            "bt709",
            "-color_trc",
            "bt709",
        ]);
    }
    let partial = target.with_extension("partial");
    c.args(["-c:a", "aac", "-b:a", "128k", "-ac", "2"])
        .args([
            "-map_metadata",
            "-1",
            "-movflags",
            "+faststart",
            "-f",
            "mp4",
        ])
        .arg(&partial);
    run(&mut c, cancel)?;
    std::fs::rename(&partial, target).map_err(io_err(target.display()))
}

/// Loudness of the sound in fixed windows, as RMS from 0 to 1.
pub fn rms_windows(
    source: &Path,
    window_ms: u32,
    filter: Option<&str>,
    cancel: &Cancel,
) -> Result<Vec<f32>> {
    const RATE: usize = 8000;
    let mut c = ffmpeg();
    c.args(input(source)).args(["-vn", "-ac", "1"]);
    if let Some(f) = filter {
        c.args(["-af", f]);
    }
    c.args(["-ar", "8000", "-f", "s16le", "pipe:1"]);
    let per_window = RATE * window_ms as usize / 1000;
    let mut out = Vec::new();
    let (mut sum, mut count) = (0f64, 0usize);
    let mut odd: Option<u8> = None;
    stream(&mut c, cancel, |bytes| {
        for &b in bytes {
            let Some(low) = odd.take() else {
                odd = Some(b);
                continue;
            };
            let v = i16::from_le_bytes([low, b]) as f64 / 32768.0;
            sum += v * v;
            count += 1;
            if count == per_window {
                out.push((sum / count as f64).sqrt() as f32);
                (sum, count) = (0.0, 0);
            }
        }
        Ok(())
    })?;
    if count > 0 {
        out.push((sum / count as f64).sqrt() as f32);
    }
    Ok(out)
}

/// Steps of the pictures of sound that the timeline shows.
pub const WAVEFORM_STEP_MS: u32 = 20;

/// Writes the peaks of the sound, one byte for every [`WAVEFORM_STEP_MS`].
pub fn waveform(source: &Path, target: &Path) -> Result<()> {
    const PER_STEP: usize = 8 * WAVEFORM_STEP_MS as usize;
    let mut c = ffmpeg();
    c.args(input(source))
        .args(["-vn", "-ac", "1", "-ar", "8000", "-f", "s8", "pipe:1"]);
    let mut peaks = Vec::new();
    let (mut peak, mut count) = (0u8, 0);
    stream(&mut c, &Cancel::default(), |bytes| {
        for &b in bytes {
            peak = peak.max((b as i8).unsigned_abs().saturating_mul(2));
            count += 1;
            if count == PER_STEP {
                peaks.push(peak);
                (peak, count) = (0, 0);
            }
        }
        Ok(())
    })?;
    std::fs::write(target, peaks).map_err(io_err(target.display()))
}

/// The first picture after the largest change in a part of a video.
pub(crate) fn largest_change(source: &Path, part: Span, cancel: &Cancel) -> Result<Option<Ms>> {
    let mut c = ffmpeg();
    c.args(["-ss", &seconds(part.start)])
        .args(["-t", &seconds(part.duration())])
        .args(input(source))
        .args(["-an", "-vf"])
        .arg("scale=320:-2,select='gte(scene,0)',metadata=print:file=-")
        .args(["-f", "null", "-"]);
    let text = output_unless(&mut c, cancel)?;
    let mut largest = (0.0, None);
    let mut at = None;
    for line in String::from_utf8_lossy(&text).lines() {
        if let Some(time) = line.split("pts_time:").nth(1) {
            let seconds = time.split_whitespace().next().unwrap_or_default();
            at = seconds.parse::<f64>().ok();
        } else if let Some(score) = line.strip_prefix("lavfi.scene_score=") {
            let score: f64 = score.trim().parse().unwrap_or(0.0);
            if score > largest.0 {
                largest = (score, at);
            }
        }
    }
    // Not later than the picture, or it would still belong to what is before it.
    let before = largest.1.map(|s| (s * 1000.0 + 0.1).floor() as Ms);
    Ok(before.map(|ms| part.start + ms))
}

/// Times where the picture changes abruptly.
pub fn scene_cuts(source: &Path, cancel: &Cancel) -> Result<Vec<Ms>> {
    let mut c = ffmpeg();
    c.args(input(source)).args([
        "-an",
        "-vf",
        "scale=320:-2,select='gt(scene,0.3)',metadata=print:file=-",
        "-f",
        "null",
        "-",
    ]);
    let mut text = Vec::new();
    stream(&mut c, cancel, |bytes| {
        text.extend_from_slice(bytes);
        Ok(())
    })?;
    Ok(text
        .lines()
        .map_while(|l| l.ok())
        .filter_map(|l| {
            let time = l.split("pts_time:").nth(1)?;
            let seconds: f64 = time.split_whitespace().next()?.parse().ok()?;
            Some((seconds * 1000.0).round() as Ms)
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_versions_of_ffmpeg_are_recognised() {
        for old in ["6.1.1-3ubuntu5", "4.4", "n5.0"] {
            assert!(
                is_too_old(&format!("ffmpeg version {old} Copyright")),
                "{old}"
            );
        }
        for new in [
            "9.1-full_build-www.gyan.dev",
            "7",
            "n7.1",
            "N-118000-g1a2b3c",
        ] {
            assert!(
                !is_too_old(&format!("ffmpeg version {new} Copyright")),
                "{new}"
            );
        }
    }
}
