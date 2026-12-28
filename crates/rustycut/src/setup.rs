//! Gets what RustyCut needs from others onto this computer.

use crate::assistant;
use crate::job::Job;
use crate::llm::{CONTEXT, LlmConfig};
use crate::media::{self, Cancel, Error, Result, Tools, io_err, other};
use crate::net;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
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

/// A program that runs language models on this computer.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Program {
    Ollama,
    LmStudio,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LocalModel {
    pub program: Program,
    pub name: String,
    /// Whether it was tried with RustyCut.
    pub recommended: bool,
    /// How much has to be downloaded first.
    pub gigabytes: Option<f32>,
}

/// Free models that were tried with RustyCut, for people who have none yet.
const RECOMMENDED: [(&str, f32); 1] = [("qwen3-vl:8b-instruct", 6.2)];
/// Usually a model starts within half a minute.
const SLOW_START: Duration = Duration::from_secs(45);
/// Models that are prepared for RustyCut get this in front of their name.
const PREPARED: &str = "rustycut/";

/// The language models of this computer that can edit, and those that are worth a download. Empty
/// if no program for them is running.
pub fn local_models() -> Vec<LocalModel> {
    let (ollama, others) = std::thread::scope(|scope| {
        let others = scope.spawn(|| lm_studio(String::new()).models().unwrap_or_default());
        let ollama = Ollama::here().models().unwrap_or_default();
        (ollama, others.join().unwrap_or_default())
    });
    let others = others.into_iter().map(|name| LocalModel {
        program: Program::LmStudio,
        name,
        recommended: false,
        gigabytes: None,
    });
    ollama.into_iter().chain(others).collect()
}

/// Gets a model of this computer ready for the assistant and tests it. Downloads it if necessary.
pub fn use_local_model(program: Program, model: &str, job: &Job) -> Result<LlmConfig> {
    let config = match program {
        Program::LmStudio => lm_studio(model.into()),
        Program::Ollama => Ollama::here().prepare(model, job)?,
    };
    job.step("Starting the language model");
    job.progress(0.0);
    let why = "Still starting. Another program, such as a game, may be using the graphics card.";
    job.explain(SLOW_START, why, || assistant::check(&config, &job.cancel))
}

/// Where the programs of this computer can be reached. Containers have an own name for it.
fn this_computer() -> &'static str {
    match Path::new("/.dockerenv").exists() {
        true => "host.docker.internal",
        false => "127.0.0.1",
    }
}

fn lm_studio(model: String) -> LlmConfig {
    LlmConfig {
        base_url: format!("http://{}:1234/v1", this_computer()),
        model,
        ..Default::default()
    }
}

/// Runs models for everybody on the computer, <https://ollama.com>.
#[derive(Clone)]
pub struct Ollama {
    address: String,
}

impl Ollama {
    pub fn at(address: impl Into<String>) -> Ollama {
        Ollama {
            address: address.into(),
        }
    }

    /// Understands the setting that Ollama itself uses.
    fn here() -> Ollama {
        let own = std::env::var("OLLAMA_HOST").unwrap_or_default();
        Ollama::at(ollama_address(&own, this_computer()))
    }

    fn agent(&self) -> ureq::Agent {
        // Closed ports take long to notice on Windows, and this one is close.
        net::agent(Duration::from_secs(1), None)
    }

    fn ask(&self, path: &str, body: Option<Value>, cancel: &Cancel) -> Result<Value> {
        let agent = self.agent();
        let url = format!("{}/api/{path}", self.address);
        let (address, own) = (self.address.clone(), agent.clone());
        net::stoppable(&agent, cancel, move || {
            let sent = match body {
                Some(body) => own.post(&url).send_json(body),
                None => own.get(&url).call(),
            };
            let mut response = sent.map_err(|e| net::unreachable(&address, e))?;
            let status = response.status();
            let answer: Value = response.body_mut().read_json().unwrap_or_default();
            match answer["error"].as_str() {
                Some(e) => other(format!("Ollama: {e}")),
                None if !status.is_success() => other(format!("Ollama answered {status}")),
                None => Ok(answer),
            }
        })
    }

    /// What a model can do, for example "tools" and "vision".
    fn abilities(&self, model: &str, cancel: &Cancel) -> Result<Vec<String>> {
        let details = self.ask("show", Some(json!({ "model": model })), cancel)?;
        let abilities = details["capabilities"].as_array();
        let abilities = abilities.into_iter().flatten().filter_map(Value::as_str);
        Ok(abilities.map(String::from).collect())
    }

    fn installed(&self) -> Result<Vec<String>> {
        let answer = self.ask("tags", None, &Cancel::default())?;
        let models = answer["models"].as_array().into_iter().flatten();
        let names = models
            // These only look local but run at a service.
            .filter(|m| !m["remote_host"].is_string())
            .filter_map(|m| m["name"].as_str())
            .filter(|name| !name.starts_with(PREPARED));
        Ok(names.map(String::from).collect())
    }

    pub fn models(&self) -> Result<Vec<LocalModel>> {
        let model = |name: &str, gigabytes| LocalModel {
            program: Program::Ollama,
            name: name.into(),
            recommended: RECOMMENDED.iter().any(|(n, _)| *n == name),
            gigabytes,
        };
        let installed = self.installed()?;
        let can_edit = |name: &&String| {
            let abilities = self.abilities(name, &Cancel::default());
            abilities.is_ok_and(|a| a.iter().any(|a| a == "tools"))
        };
        let there = installed.iter().filter(can_edit).map(|n| model(n, None));
        let missing = RECOMMENDED
            .iter()
            .filter(|(name, _)| !installed.iter().any(|i| i == name))
            .map(|(name, size)| model(name, Some(*size)));
        Ok(there.chain(missing).collect())
    }

    /// Downloads a model if necessary and lets it remember enough, which the usual settings of
    /// Ollama do not.
    pub fn prepare(&self, model: &str, job: &Job) -> Result<LlmConfig> {
        if !self.installed()?.iter().any(|i| i == model) {
            self.download(model, job)?;
        }
        let abilities = self.abilities(model, &job.cancel)?;
        let has = |name: &str| abilities.iter().any(|a| a == name);
        if !has("tools") {
            return other(format!("{model} cannot use tools, so it cannot edit"));
        }
        // This is only a few lines. The model itself is shared.
        let prepared = format!("{PREPARED}{}", model.replace('/', "-"));
        let new = json!({
            "model": prepared,
            "from": model,
            // The usual temperature is made for stories. With it, models get times wrong.
            "parameters": {"num_ctx": CONTEXT, "temperature": 0.3},
            "stream": false,
        });
        self.ask("create", Some(new), &job.cancel)?;
        Ok(LlmConfig {
            base_url: format!("{}/v1", self.address),
            model: prepared,
            // They do not leave the computer.
            pictures: has("vision"),
            ..Default::default()
        })
    }

    fn download(&self, model: &str, job: &Job) -> Result<()> {
        let size = RECOMMENDED.iter().find(|(name, _)| *name == model);
        let size = size.map(|(_, s)| format!(" ({s} GB)")).unwrap_or_default();
        job.step(format!("Downloading {model}{size}"));
        let agent = self.agent();
        let broken = |e: std::io::Error| Error::Io("the download".into(), e);
        let (address, own) = (self.address.clone(), agent.clone());
        let (model, listener) = (model.to_string(), job.clone());
        net::stoppable(&agent, &job.cancel, move || {
            let response = own
                .post(format!("{address}/api/pull"))
                .send_json(json!({ "model": model }))
                .map_err(|e| net::unreachable(&address, e))?;
            // The parts are downloaded one after the other. The first one is by far the largest.
            let mut parts = HashMap::new();
            for line in BufReader::new(response.into_body().into_reader()).lines() {
                let news: Value = serde_json::from_str(&line.map_err(broken)?).unwrap_or_default();
                if let Some(e) = news["error"].as_str() {
                    return other(format!("Ollama cannot download {model}: {e}"));
                }
                match news["status"].as_str() {
                    Some("success") => return Ok(()),
                    // Takes a while for so many gigabytes and has no numbers.
                    Some(status) if status.starts_with("verifying") => {
                        listener.step("Checking the download");
                        listener.progress(0.0);
                    }
                    _ => {}
                }
                if let (Some(part), Some(total)) = (news["digest"].as_str(), news["total"].as_f64())
                {
                    let done = news["completed"].as_f64().unwrap_or(0.0);
                    parts.insert(part.to_string(), (done, total));
                    let (done, total) = parts
                        .values()
                        .fold((0.0, 0.0), |(d, t), (done, total)| (d + done, t + total));
                    listener.progress(done / f64::max(total, 1.0));
                }
            }
            other(format!("Ollama stopped downloading {model}"))
        })
    }
}

/// Where Ollama is, by its own setting, which is meant for the program that listens.
fn ollama_address(own: &str, here: &str) -> String {
    let own = own.trim().trim_end_matches('/');
    let (scheme, host) = own.split_once("://").unwrap_or(("http", own));
    let host = host.replace("0.0.0.0", here).replace("[::]", here);
    let host = match host.strip_prefix(':') {
        Some(port) => format!("{here}:{port}"),
        None if host.is_empty() => here.to_string(),
        None => host,
    };
    if host.contains(':') || own.contains("://") {
        format!("{scheme}://{host}")
    } else {
        format!("{scheme}://{host}:11434")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ollama_is_found_by_its_own_setting() {
        let at = |own| ollama_address(own, "127.0.0.1");
        assert_eq!(at(""), "http://127.0.0.1:11434");
        assert_eq!(at("0.0.0.0"), "http://127.0.0.1:11434");
        assert_eq!(at("0.0.0.0:9000"), "http://127.0.0.1:9000");
        assert_eq!(at(":9000"), "http://127.0.0.1:9000");
        assert_eq!(at("box.local"), "http://box.local:11434");
        assert_eq!(at("https://box.local/"), "https://box.local");
    }
}
