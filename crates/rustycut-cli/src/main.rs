//! Command line interface to the shared editing library.

mod engine;

use clap::{Args, Parser, Subcommand, ValueEnum};
use rustycut::assistant::{self, AssistantRequest};
use rustycut::clip_tools::ClipTool;
use rustycut::folder::{Folder, parse_project};
use rustycut::git;
use rustycut::job::{Job, Report};
use rustycut::llm::LlmConfig;
use rustycut::media::{Cancel, Error, Result};
use rustycut::render::{self, Encoder, ExportOptions, Format, Quality, Renderer};
use rustycut::setup::{self, Program};
use rustycut::smart::{ReelOptions, SmartEditOptions};
use rustycut::workspace::Workspace;
use rustycut::{Asset, Command as Edit, Ms, ProjectKind, mcp, media, transcribe};
use serde_json::{Value, json};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicI32, Ordering};

#[derive(Parser)]
#[command(
    name = "rustycut",
    version,
    about = "Edit videos without a user interface"
)]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Args)]
struct Target {
    /// Project folder
    folder: PathBuf,
    /// Read the project document from this file instead of the folder, and only print the
    /// resulting edits. The server uses this for projects that are stored in its database.
    #[arg(long)]
    state: Option<PathBuf>,
    /// With --state: put files that tools make into this folder instead of the project
    #[arg(long, requires = "state")]
    new_files: Option<PathBuf>,
}

impl Target {
    fn open(&self) -> Result<Workspace> {
        match &self.state {
            None => Workspace::open(&self.folder),
            Some(file) => {
                let mut folder = Folder::at(&self.folder)?;
                if let Some(dir) = &self.new_files {
                    folder = folder.with_new_files_in(dir);
                }
                Ok(Workspace::detached(folder, parse_project(&read(file)?)?))
            }
        }
    }

    /// For slow work, which tells on standard error what it is doing.
    fn at_work(&self) -> Result<Workspace> {
        let mut ws = self.open()?;
        ws.folder.job = job();
        Ok(ws)
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum Kind {
    Vertical,
    Horizontal,
}

#[derive(Subcommand)]
enum Cmd {
    /// Create a project in a folder
    New {
        folder: PathBuf,
        #[arg(long)]
        name: Option<String>,
        /// vertical is 9:16 for shorts, horizontal is 16:9
        #[arg(long, value_enum)]
        kind: Kind,
    },
    /// Print the project as JSON
    Show {
        #[command(flatten)]
        target: Target,
    },
    /// Apply an edit command given as JSON (a file, or - for standard input)
    Apply {
        #[command(flatten)]
        target: Target,
        edit: PathBuf,
    },
    /// Render one moment as a PNG
    Frame {
        #[command(flatten)]
        target: Target,
        #[arg(long, default_value = "")]
        sequence: String,
        /// Position in milliseconds
        #[arg(long, default_value_t = 0)]
        at: Ms,
        #[arg(long, default_value_t = 1280)]
        max_side: u32,
        #[arg(short, long)]
        output: PathBuf,
    },
    /// Render a sequence to a file
    Export {
        #[command(flatten)]
        target: Target,
        #[arg(long, default_value = "")]
        sequence: String,
        /// draft, standard or high
        #[arg(long, default_value = "standard", value_parser = from_json::<Quality>)]
        quality: Quality,
        /// auto and hardware use the graphics card if it can do it, x264 only the processor
        #[arg(long, default_value = "auto", value_parser = from_json::<Encoder>)]
        encoder: Encoder,
        /// auto uses the graphics card if there is one, gpu and cpu force one of them
        #[arg(long, default_value = "auto", value_parser = from_json::<Renderer>)]
        renderer: Renderer,
        /// mp4, webm, gif, mp3 or wav
        #[arg(long, default_value = "mp4", value_parser = from_json::<Format>)]
        format: Format,
        /// Length of the shorter side in pixels, for example 720
        #[arg(long)]
        size: Option<u32>,
        #[arg(long)]
        fps: Option<u32>,
        #[arg(short, long)]
        output: PathBuf,
    },
    /// Preview feature: build a rough cut from the footage
    SmartEdit {
        #[command(flatten)]
        target: Target,
        /// Options as JSON
        #[arg(long, default_value = "{}")]
        options: String,
    },
    /// Preview feature: turn a long video into vertical reels with a virality score
    Reels {
        #[command(flatten)]
        target: Target,
        /// Options as JSON
        #[arg(long, default_value = "{}")]
        options: String,
    },
    /// Run a tool on a clip, such as reverse, remove_silences or stabilize
    ClipTool {
        #[command(flatten)]
        target: Target,
        /// Tool as JSON, for example {"tool": "reverse", "clip_id": "clip_1"}
        tool: String,
    },
    /// Edit with natural language. Needs RUSTYCUT_LLM_BASE_URL and RUSTYCUT_LLM_MODEL
    Assistant {
        #[command(flatten)]
        target: Target,
        /// The instruction, which can start with /skill-name, or - to read a JSON request from standard input
        message: String,
    },
    /// Ask the language model for a short answer, and print the address that worked as JSON
    CheckAssistant,
    /// Print the models of the server that RUSTYCUT_LLM_BASE_URL names as JSON
    AssistantModels,
    /// Print the language models of this computer that can edit as JSON
    LocalModels,
    /// Get a language model of this computer ready and print the settings for it as JSON
    UseLocalModel {
        /// ollama or lm_studio
        #[arg(value_parser = program)]
        program: Program,
        /// For example qwen3-vl:8b-instruct. Ollama downloads it if necessary
        model: String,
    },
    /// Print the installed skills as JSON
    Skills,
    /// Print the details of a media file
    Probe {
        file: PathBuf,
        /// Path to store in the project
        #[arg(long)]
        relative: Option<String>,
    },
    /// Create the thumbnail, preview copy and waveform of a media file
    Prepare {
        file: PathBuf,
        #[arg(long)]
        thumbnail: PathBuf,
        #[arg(long)]
        proxy: PathBuf,
        #[arg(long)]
        waveform: PathBuf,
    },
    /// Print the speech models for captions as JSON
    SpeechModels,
    /// Use a speech model from now on, and download it if necessary
    DownloadModel {
        /// base (148 MB, fast), small (190 MB) or large-v3-turbo (574 MB, the most accurate)
        #[arg(default_value = "small")]
        model: String,
    },
    /// Start an MCP server on standard input and output
    Mcp {
        /// Project folder to open right away
        #[arg(long)]
        project: Option<PathBuf>,
    },
    /// Validate edits for a server over standard input and output
    Engine,
    /// Only if you use Git: let it merge projects with RustyCut, and print what is still missing
    Git { folder: PathBuf },
    /// Merge two versions of a project file into the second one. Git uses this
    Merge {
        /// The last version that both have in common
        base: PathBuf,
        ours: PathBuf,
        theirs: PathBuf,
    },
}

fn from_json<T: serde::de::DeserializeOwned>(text: &str) -> std::result::Result<T, String> {
    serde_json::from_value(Value::String(text.into())).map_err(|e| e.to_string())
}

fn read(path: &Path) -> Result<String> {
    let mut text = String::new();
    let result = if path == Path::new("-") {
        std::io::stdin().read_to_string(&mut text).map(|_| ())
    } else {
        std::fs::read_to_string(path).map(|t| text = t)
    };
    result.map_err(|e| Error::Io(path.display().to_string(), e))?;
    Ok(text)
}

fn parse<T: serde::de::DeserializeOwned>(what: &str, text: &str) -> Result<T> {
    serde_json::from_str(text).map_err(|e| Error::Other(format!("invalid {what}: {e}")))
}

/// Tells on standard error what is being done, in a form for programs. Progress is limited to whole
/// percents.
fn job() -> Job {
    let last = AtomicI32::new(-1);
    Job::new(move |report| match report {
        Report::Step(step) => eprintln!("{}", json!({ "step": step })),
        Report::Progress(share) => {
            let percent = (share * 100.0) as i32;
            if last.swap(percent, Ordering::Relaxed) != percent {
                eprintln!("{}", json!({ "progress": percent }));
            }
        }
    })
}

fn program(name: &str) -> std::result::Result<Program, String> {
    serde_json::from_value(json!(name)).map_err(|_| "enter ollama or lm_studio".into())
}

fn run(command: Cmd) -> Result<()> {
    let print = |v: Value| println!("{v}");
    match command {
        Cmd::New { folder, name, kind } => {
            let name = name.unwrap_or_else(|| {
                folder
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "Untitled".into())
            });
            let kind = match kind {
                Kind::Vertical => ProjectKind::Vertical,
                Kind::Horizontal => ProjectKind::Horizontal,
            };
            print(json!(Workspace::create(&folder, &name, kind)?.project()));
        }
        Cmd::Show { target } => print(json!(target.open()?.project())),
        Cmd::Apply { target, edit } => {
            let edit: Edit = parse("edit", &read(&edit)?)?;
            print(json!({"command": target.open()?.apply(edit)?}));
        }
        Cmd::Frame {
            target,
            sequence,
            at,
            max_side,
            output,
        } => {
            let ws = target.open()?;
            let seq = ws.sequence(&sequence)?;
            render::frame(&ws.folder, ws.project(), seq, at, max_side, &output)?;
        }
        Cmd::Export {
            target,
            sequence,
            quality,
            encoder,
            renderer,
            format,
            size,
            fps,
            output,
        } => {
            let ws = target.open()?;
            let job = job();
            let how = render::export(
                &ws.folder,
                ws.project(),
                ws.sequence(&sequence)?,
                &ExportOptions {
                    quality,
                    encoder,
                    renderer,
                    format,
                    size,
                    fps,
                },
                &output,
                &job.cancel,
                |p| job.progress(p),
            )?;
            print(json!({
                "file": output,
                "renderer": how.renderer,
                "gpu_error": how.gpu_error,
            }));
        }
        Cmd::SmartEdit { target, options } => {
            let options: SmartEditOptions = parse("options", &options)?;
            print(json!({"command": target.at_work()?.smart_edit(&options)?}));
        }
        Cmd::Reels { target, options } => {
            let options: ReelOptions = parse("options", &options)?;
            print(json!({"command": target.at_work()?.reels(&options)?}));
        }
        Cmd::ClipTool { target, tool } => {
            let tool: ClipTool = parse("tool", &tool)?;
            let mut ws = target.at_work()?;
            let (assets, command) = ws.clip_tool(&tool)?;
            let command = ws.apply(command)?;
            print(json!({"assets": assets, "command": command}));
        }
        Cmd::Assistant { target, message } => {
            let request = if message == "-" {
                parse("request", &read(Path::new("-"))?)?
            } else {
                AssistantRequest {
                    message,
                    ..Default::default()
                }
            };
            let mut ws = target.at_work()?;
            let mut answer = assistant::run(&ws, &LlmConfig::from_env(), &request)?;
            ws.add_assets(&answer.assets)?;
            if let Some(command) = answer.command.take() {
                answer.command = Some(ws.apply(command)?);
            }
            print(json!(answer));
        }
        Cmd::CheckAssistant => {
            let config = assistant::check(&LlmConfig::from_env(), &Cancel::default())?;
            print(json!({"base_url": config.base_url}));
        }
        Cmd::AssistantModels => print(json!(LlmConfig::from_env().models()?)),
        Cmd::LocalModels => print(json!(setup::local_models())),
        Cmd::UseLocalModel { program, model } => {
            print(json!(setup::use_local_model(program, &model, &job())?));
        }
        Cmd::Skills => print(json!(rustycut::skills::installed())),
        Cmd::Probe { file, relative } => {
            let relative = relative.unwrap_or_else(|| {
                file.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            });
            print(json!(media::probe(&file, &relative)?));
        }
        Cmd::Prepare {
            file,
            thumbnail,
            proxy,
            waveform,
        } => {
            let asset: Asset = media::probe(&file, "file")?;
            let kind = asset.kind;
            if kind.is_visible() {
                let at = (asset.duration_ms / 10).min(1000);
                media::thumbnail(&file, &asset, at, 180, &thumbnail)?;
            }
            if kind.is_converted() {
                media::proxy(&file, &asset, &proxy, &Cancel::default())?;
            }
            if asset.has_audio {
                media::waveform(&file, &waveform)?;
            }
        }
        Cmd::SpeechModels => print(json!(transcribe::models())),
        Cmd::DownloadModel { model } => {
            print(json!({"file": transcribe::choose_model(&model, &job())?}));
        }
        Cmd::Mcp { project } => {
            let mut server = mcp::Server::new(project.as_deref())?;
            server
                .serve(std::io::stdin().lock(), std::io::stdout().lock())
                .map_err(|e| Error::Io("standard output".into(), e))?;
        }
        Cmd::Engine => engine::serve(std::io::stdin().lock(), std::io::stdout().lock())
            .map_err(|e| Error::Io("standard output".into(), e))?,
        Cmd::Git { folder } => {
            let notes = git::set_up(&folder, &git::this_program()?)?;
            print(json!({ "notes": notes }));
        }
        Cmd::Merge { base, ours, theirs } => {
            if !git::merge_for_git(&base, &ours, &theirs) {
                std::process::exit(1);
            }
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    match run(Cli::parse().command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{}", json!({"error": e.to_string()}));
            ExitCode::FAILURE
        }
    }
}
