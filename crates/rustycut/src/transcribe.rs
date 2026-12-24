//! Local speech recognition with Whisper: either the program `whisper-cli` from whisper.cpp or the
//! filter that some builds of FFmpeg 8 and newer contain.

use crate::analysis::Segment;
use crate::media::{self, Cancel, Error, Result, io_err, other};
use crate::model::Ms;
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const MODEL_FILE: &str = "ggml-base.bin";
const MODEL_URL: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base.bin";

/// Folder for things that are shared by all projects of a user.
pub fn data_dir() -> PathBuf {
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".local/share")))
    };
    base.unwrap_or_else(std::env::temp_dir).join("rustycut")
}

/// Where the speech model is stored. `RUSTYCUT_WHISPER_MODEL` overrides it.
pub fn model_path() -> PathBuf {
    match std::env::var_os("RUSTYCUT_WHISPER_MODEL").filter(|p| !p.is_empty()) {
        Some(path) => path.into(),
        None => data_dir().join("models").join(MODEL_FILE),
    }
}

/// The speech model, if it has been downloaded.
pub fn installed_model() -> Option<PathBuf> {
    Some(model_path()).filter(|p| p.is_file())
}

/// Downloads the multilingual base model, about 148 MB.
pub fn download_model() -> Result<PathBuf> {
    let target = model_path();
    if target.is_file() {
        return Ok(target);
    }
    if engine().is_none() {
        return other(NO_ENGINE);
    }
    let dir = target.parent().expect("the model path has a folder");
    std::fs::create_dir_all(dir).map_err(io_err(dir.display()))?;
    let mut response = ureq::get(MODEL_URL)
        .call()
        .map_err(|e| Error::Other(format!("cannot download the speech model: {e}")))?;
    let partial = target.with_extension("partial");
    let mut file = std::fs::File::create(&partial).map_err(io_err(partial.display()))?;
    std::io::copy(&mut response.body_mut().as_reader(), &mut file)
        .map_err(io_err("downloading the speech model"))?;
    drop(file);
    std::fs::rename(&partial, &target).map_err(io_err(target.display()))?;
    Ok(target)
}

const NO_ENGINE: &str = "speech recognition needs an FFmpeg build with Whisper, or the program whisper-cli from whisper.cpp";

#[derive(Clone, Copy, PartialEq)]
enum Engine {
    WhisperCli,
    FfmpegFilter,
}

fn whisper_cli() -> std::process::Command {
    media::command("whisper-cli", "RUSTYCUT_WHISPER_CLI")
}

fn engine() -> Option<Engine> {
    static ENGINE: OnceLock<Option<Engine>> = OnceLock::new();
    *ENGINE.get_or_init(|| {
        if media::output(whisper_cli().arg("--help")).is_ok() {
            return Some(Engine::WhisperCli);
        }
        let filters = media::output(media::ffmpeg().arg("-filters")).unwrap_or_default();
        let filters = String::from_utf8_lossy(&filters);
        let found = filters
            .lines()
            .any(|l| l.split_whitespace().nth(1) == Some("whisper"));
        found.then_some(Engine::FfmpegFilter)
    })
}

pub fn transcribe(source: &Path, model: &Path, work_dir: &Path) -> Result<Vec<Segment>> {
    let source = source.canonicalize().map_err(io_err(source.display()))?;
    let temp = tempfile::Builder::new()
        .prefix("speech-")
        .tempdir_in(work_dir)
        .map_err(io_err("creating a temporary folder"))?;
    let mut segments = match engine() {
        Some(Engine::WhisperCli) => with_cli(&source, model, temp.path())?,
        Some(Engine::FfmpegFilter) => with_filter(&source, model, temp.path())?,
        None => return other(NO_ENGINE),
    };
    for s in &mut segments {
        s.text = s.text.trim().to_string();
    }
    segments.retain(|s| {
        !s.text.is_empty()
            // Whisper describes noises as "[Music]" or "(applause)".
            && !s.text.starts_with(['[', '(', '*'])
            && s.end_ms > s.start_ms
    });
    Ok(segments)
}

fn with_cli(source: &Path, model: &Path, temp: &Path) -> Result<Vec<Segment>> {
    let sound = temp.join("speech.wav");
    let mut convert = media::ffmpeg();
    convert
        .args(media::input(source))
        .args(["-vn", "-ar", "16000", "-ac", "1", "-c:a", "pcm_s16le"])
        .arg(&sound);
    media::run(&mut convert, &Cancel::default())?;

    let threads = std::thread::available_parallelism().map_or(4, |n| n.get().min(16));
    let mut c = whisper_cli();
    c.arg("-m")
        .arg(model)
        .arg("-f")
        .arg(&sound)
        .args([
            "-l",
            "auto",
            "-t",
            &threads.to_string(),
            "-np",
            "-oj",
            "-of",
        ])
        .arg(temp.join("speech"));
    media::run(&mut c, &Cancel::default())?;
    let file = temp.join("speech.json");
    let bytes = std::fs::read(&file).map_err(io_err(file.display()))?;
    parse_cli_output(&String::from_utf8_lossy(&bytes))
}

fn parse_cli_output(json: &str) -> Result<Vec<Segment>> {
    #[derive(Deserialize)]
    struct Output {
        transcription: Vec<Part>,
    }
    #[derive(Deserialize)]
    struct Part {
        offsets: Offsets,
        text: String,
    }
    #[derive(Deserialize)]
    struct Offsets {
        from: Ms,
        to: Ms,
    }
    let output: Output = serde_json::from_str(json)
        .map_err(|e| Error::Other(format!("whisper-cli wrote an unknown format: {e}")))?;
    let parts = output.transcription.into_iter();
    Ok(parts
        .map(|p| Segment {
            start_ms: p.offsets.from,
            end_ms: p.offsets.to,
            text: p.text,
        })
        .collect())
}

fn with_filter(source: &Path, model: &Path, temp: &Path) -> Result<Vec<Segment>> {
    #[derive(Deserialize)]
    struct Line {
        start: Ms,
        end: Ms,
        text: String,
    }
    let model = model.to_string_lossy().replace('\\', "/");
    if model.contains('\'') {
        return other("the path of the speech model must not contain an apostrophe");
    }
    // A relative output name avoids having to escape the project path.
    let filter = format!(
        "whisper=model='{}':language=auto:queue=20:destination=speech.json:format=json",
        model.replace(':', "\\:")
    );
    let mut c = media::ffmpeg();
    c.current_dir(temp)
        .args(media::input(source))
        .args(["-vn", "-ar", "16000", "-ac", "1", "-af", &filter])
        .args(["-f", "null", "-"]);
    media::run(&mut c, &Cancel::default())?;
    let text = std::fs::read_to_string(temp.join("speech.json")).unwrap_or_default();
    Ok(text
        .lines()
        .filter_map(|l| serde_json::from_str::<Line>(l).ok())
        .map(|l| Segment {
            start_ms: l.start,
            end_ms: l.end,
            text: l.text,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_output_of_whisper_cli() {
        let json = r#"{"result": {"language": "en"}, "transcription": [{
            "timestamps": {"from": "00:00:00,000", "to": "00:00:02,500"},
            "offsets": {"from": 0, "to": 2500}, "text": " Hello there."
        }]}"#;
        let segments = parse_cli_output(json).unwrap();
        assert_eq!((segments[0].start_ms, segments[0].end_ms), (0, 2500));
        assert_eq!(segments[0].text, " Hello there.");
        assert!(parse_cli_output("{}").is_err());
    }
}
