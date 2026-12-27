//! Local speech recognition with Whisper: either the program `whisper-cli` from whisper.cpp or the
//! filter that some builds of FFmpeg 8 and newer contain.

use crate::analysis::Segment;
use crate::media::{self, Cancel, Error, Result, io_err, other};
use crate::model::Ms;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Models that can be downloaded, from fast to accurate. All of them know about 100 languages, but
/// the first one is only good at English and a few others.
const MODELS: [Model; 3] = [
    Model {
        id: "base",
        file: "ggml-base.bin",
        megabytes: 148,
    },
    Model {
        id: "small",
        file: "ggml-small-q5_1.bin",
        megabytes: 190,
    },
    Model {
        id: "large-v3-turbo",
        file: "ggml-large-v3-turbo-q5_0.bin",
        megabytes: 574,
    },
];
const SOURCE: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main";
/// File with the name of the model that is used.
const CHOICE: &str = "chosen";

struct Model {
    id: &'static str,
    file: &'static str,
    megabytes: u32,
}

/// A speech model as the interface shows it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ModelInfo {
    pub id: &'static str,
    pub megabytes: u32,
    pub installed: bool,
    pub used: bool,
}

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

fn models_dir() -> PathBuf {
    match std::env::var_os("RUSTYCUT_MODELS_DIR").filter(|p| !p.is_empty()) {
        Some(path) => path.into(),
        None => data_dir().join("models"),
    }
}

/// A model that does not come from here. There is nothing to choose then.
fn own_model() -> Option<PathBuf> {
    let path = std::env::var_os("RUSTYCUT_WHISPER_MODEL").filter(|p| !p.is_empty())?;
    Some(path.into())
}

/// The model to use from a folder: the chosen one, or any other that is there.
fn model_in(dir: &Path) -> Option<&'static Model> {
    let is_there = |m: &&Model| dir.join(m.file).is_file();
    let chosen = std::fs::read_to_string(dir.join(CHOICE)).unwrap_or_default();
    let mut installed = MODELS.iter().filter(is_there);
    installed
        .clone()
        .find(|m| m.id == chosen.trim())
        .or_else(|| installed.next())
}

/// The speech model, if one has been downloaded.
pub fn installed_model() -> Option<PathBuf> {
    if let Some(path) = own_model() {
        return Some(path).filter(|p| p.is_file());
    }
    let dir = models_dir();
    model_in(&dir).map(|m| dir.join(m.file))
}

/// The models to choose from.
pub fn models() -> Vec<ModelInfo> {
    if own_model().is_some() {
        return Vec::new();
    }
    let dir = models_dir();
    let used = model_in(&dir).map(|m| m.id);
    let info = |m: &Model| ModelInfo {
        id: m.id,
        megabytes: m.megabytes,
        installed: dir.join(m.file).is_file(),
        used: used == Some(m.id),
    };
    MODELS.iter().map(info).collect()
}

/// Uses a model from now on, and downloads it if necessary.
pub fn choose_model(id: &str) -> Result<PathBuf> {
    if own_model().is_some() {
        return other("the speech model is set by RUSTYCUT_WHISPER_MODEL");
    }
    let Some(model) = MODELS.iter().find(|m| m.id == id) else {
        return other(format!("unknown speech model: {id}"));
    };
    if engine().is_none() {
        return other(NO_ENGINE);
    }
    let dir = models_dir();
    std::fs::create_dir_all(&dir).map_err(io_err(dir.display()))?;
    let target = dir.join(model.file);
    if !target.is_file() {
        download(&format!("{SOURCE}/{}", model.file), &target)?;
    }
    let choice = dir.join(CHOICE);
    std::fs::write(&choice, model.id).map_err(io_err(choice.display()))?;
    Ok(target)
}

fn download(url: &str, target: &Path) -> Result<()> {
    let mut response = ureq::get(url)
        .call()
        .map_err(|e| Error::Other(format!("cannot download the speech model: {e}")))?;
    let partial = target.with_extension("partial");
    let mut file = std::fs::File::create(&partial).map_err(io_err(partial.display()))?;
    std::io::copy(&mut response.body_mut().as_reader(), &mut file)
        .map_err(io_err("downloading the speech model"))?;
    drop(file);
    std::fs::rename(&partial, target).map_err(io_err(target.display()))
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

pub fn transcribe(
    source: &Path,
    model: &Path,
    temp: &Path,
    cancel: &Cancel,
) -> Result<Vec<Segment>> {
    let source = source.canonicalize().map_err(io_err(source.display()))?;
    let mut segments = match engine() {
        Some(Engine::WhisperCli) => with_cli(&source, model, temp, cancel)?,
        Some(Engine::FfmpegFilter) => with_filter(&source, model, temp, cancel)?,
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

fn with_cli(source: &Path, model: &Path, temp: &Path, cancel: &Cancel) -> Result<Vec<Segment>> {
    let sound = temp.join("speech.wav");
    let mut convert = media::ffmpeg();
    convert
        .args(media::input(source))
        .args(["-vn", "-ar", "16000", "-ac", "1", "-c:a", "pcm_s16le"])
        .arg(&sound);
    media::run(&mut convert, cancel)?;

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
    media::run(&mut c, cancel)?;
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

fn with_filter(source: &Path, model: &Path, temp: &Path, cancel: &Cancel) -> Result<Vec<Segment>> {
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
    // A relative output name avoids having to escape the project path. Whisper always works on 30
    // seconds. With less at once, it left out most of what was said while music was playing.
    let filter = format!(
        "whisper=model='{}':language=auto:queue=30:destination=speech.json:format=json",
        model.replace(':', "\\:")
    );
    let mut c = media::ffmpeg();
    c.current_dir(temp)
        .args(media::input(source))
        .args(["-vn", "-ar", "16000", "-ac", "1", "-af", &filter])
        .args(["-f", "null", "-"]);
    media::run(&mut c, cancel)?;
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
    fn the_chosen_model_is_used_if_it_is_there() {
        let dir = tempfile::tempdir().unwrap();
        let used = || model_in(dir.path()).map(|m| m.id);
        assert_eq!(used(), None);
        std::fs::write(dir.path().join("ggml-base.bin"), "").unwrap();
        assert_eq!(used(), Some("base"), "from before there was a choice");
        std::fs::write(dir.path().join(CHOICE), "small").unwrap();
        assert_eq!(used(), Some("base"));
        std::fs::write(dir.path().join("ggml-small-q5_1.bin"), "").unwrap();
        assert_eq!(used(), Some("small"));
    }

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
