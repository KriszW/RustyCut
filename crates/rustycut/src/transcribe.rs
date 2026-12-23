//! Local speech recognition through the Whisper filter that is built into FFmpeg 8 and newer.

use crate::analysis::Segment;
use crate::media::{self, Cancel, Error, Result, io_err, other};
use crate::model::Ms;
use serde::Deserialize;
use std::path::{Path, PathBuf};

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

#[derive(Deserialize)]
struct Line {
    start: Ms,
    end: Ms,
    text: String,
}

pub fn transcribe(source: &Path, model: &Path, work_dir: &Path) -> Result<Vec<Segment>> {
    let model = model.to_string_lossy().replace('\\', "/");
    if model.contains('\'') {
        return other("the path of the speech model must not contain an apostrophe");
    }
    // A relative output name avoids having to escape the project path.
    let name = format!("transcript-{}.json", uuid::Uuid::new_v4().simple());
    let filter = format!(
        "whisper=model='{}':language=auto:queue=20:destination={name}:format=json",
        model.replace(':', "\\:")
    );
    let source = source.canonicalize().map_err(io_err(source.display()))?;
    let mut c = media::ffmpeg();
    c.current_dir(work_dir)
        .args(media::input(&source))
        .args(["-vn", "-ar", "16000", "-ac", "1", "-af", &filter])
        .args(["-f", "null", "-"]);
    let result = media::run(&mut c, &Cancel::default());
    let output = work_dir.join(&name);
    let text = std::fs::read_to_string(&output).unwrap_or_default();
    let _ = std::fs::remove_file(&output);
    result?;
    Ok(text
        .lines()
        .filter_map(|l| serde_json::from_str::<Line>(l).ok())
        .map(|l| Segment {
            start_ms: l.start,
            end_ms: l.end,
            text: l.text.trim().to_string(),
        })
        // Whisper describes noises as "[Music]" or "(applause)".
        .filter(|s| {
            !s.text.is_empty() && !s.text.starts_with(['[', '(', '*']) && s.end_ms > s.start_ms
        })
        .collect())
}
