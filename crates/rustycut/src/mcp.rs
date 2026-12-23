//! Model Context Protocol server over standard input and output, so AI agents can edit videos.

use crate::media::{Result, other};
use crate::model::ProjectKind;
use crate::skills::{self, Skill};
use crate::workspace::{self, ToolOutput, Workspace};
use base64::Engine as _;
use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

const VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "RustyCut edits videos. A project is a folder: every media file in it \
belongs to the project. Open or create a project, call get_project, then edit with the tools. \
Times are in milliseconds. Clips on one track cannot overlap; tracks later in the list are drawn \
on top. Skills hold instructions for common jobs: if one matches the task, read it with \
use_skill first. Use preview_frame to check the result and export_video to render it.";

pub struct Server {
    workspace: Option<Workspace>,
}

impl Server {
    pub fn new(project: Option<&Path>) -> Result<Server> {
        Ok(Server {
            workspace: project.map(Workspace::open).transpose()?,
        })
    }

    /// Serves requests until the input ends.
    pub fn serve(&mut self, input: impl BufRead, mut output: impl Write) -> std::io::Result<()> {
        for line in input.lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            if let Some(reply) = self.handle(&line) {
                writeln!(output, "{reply}")?;
                output.flush()?;
            }
        }
        Ok(())
    }

    fn handle(&mut self, line: &str) -> Option<Value> {
        let failure = |id: Value, code: i32, message: String| json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}});
        let request: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => return Some(failure(Value::Null, -32700, e.to_string())),
        };
        // Messages without an id are notifications and get no answer.
        let id = request.get("id").filter(|id| !id.is_null())?.clone();
        let params = &request["params"];
        let result = match request["method"].as_str().unwrap_or_default() {
            "initialize" => {
                let wanted = params["protocolVersion"].as_str().unwrap_or_default();
                let version = VERSIONS
                    .iter()
                    .find(|v| **v == wanted)
                    .unwrap_or(&VERSIONS[0]);
                json!({
                    "protocolVersion": version,
                    "capabilities": {"tools": {}, "prompts": {}},
                    "serverInfo": {"name": "rustycut", "version": env!("CARGO_PKG_VERSION")},
                    "instructions": INSTRUCTIONS,
                })
            }
            "ping" => json!({}),
            "tools/list" => json!({"tools": tools()}),
            "prompts/list" => json!({"prompts": self.prompts()}),
            "prompts/get" => {
                let name = params["name"].as_str().unwrap_or_default();
                let Some(skill) = self.skills().into_iter().find(|s| s.name == name) else {
                    return Some(failure(id, -32602, format!("skill not found: {name}")));
                };
                let request = params["arguments"]["request"].as_str().unwrap_or_default();
                let text = format!("{}\n\n{request}", skill.instructions);
                json!({
                    "description": skill.description,
                    "messages": [{
                        "role": "user",
                        "content": {"type": "text", "text": text.trim_end()},
                    }],
                })
            }
            "tools/call" => {
                let Some(name) = params["name"].as_str() else {
                    return Some(failure(id, -32602, "the tool name is missing".into()));
                };
                match self.call(name, params["arguments"].clone()) {
                    Ok(ToolOutput::Json(v)) => json!({
                        "content": [{"type": "text", "text": v.to_string()}],
                    }),
                    Ok(ToolOutput::Png(bytes)) => json!({
                        "content": [{
                            "type": "image",
                            "mimeType": "image/png",
                            "data": base64::engine::general_purpose::STANDARD.encode(bytes),
                        }],
                    }),
                    Err(e) => json!({
                        "isError": true,
                        "content": [{"type": "text", "text": e.to_string()}],
                    }),
                }
            }
            method => return Some(failure(id, -32601, format!("unknown method: {method}"))),
        };
        Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
    }

    fn skills(&self) -> Vec<Skill> {
        match &self.workspace {
            Some(ws) => ws.skills(),
            None => skills::merge(&[], &skills::installed()),
        }
    }

    /// Skills are also offered as prompts, which many clients show as slash commands.
    fn prompts(&self) -> Vec<Value> {
        self.skills()
            .into_iter()
            .map(|s| {
                json!({
                    "name": s.name,
                    "description": s.description,
                    "arguments": [{
                        "name": "request",
                        "description": "What to do with this skill",
                        "required": false,
                    }],
                })
            })
            .collect()
    }

    fn call(&mut self, name: &str, args: Value) -> Result<ToolOutput> {
        match name {
            "create_project" | "open_project" => {
                let Some(path) = args["path"].as_str().map(PathBuf::from) else {
                    return other("path is missing");
                };
                let ws = if name == "open_project" {
                    Workspace::open(&path)?
                } else {
                    let kind = match args["kind"].as_str() {
                        Some("vertical") => ProjectKind::Vertical,
                        Some("horizontal") => ProjectKind::Horizontal,
                        _ => return other("kind must be \"vertical\" or \"horizontal\""),
                    };
                    let name = args["name"].as_str().unwrap_or("Untitled");
                    Workspace::create(&path, name, kind)?
                };
                let overview = workspace::overview(&ws);
                self.workspace = Some(ws);
                Ok(ToolOutput::Json(overview))
            }
            _ => match &mut self.workspace {
                Some(ws) => workspace::call(ws, name, args),
                None => other("no project is open; use open_project or create_project first"),
            },
        }
    }
}

fn tools() -> Vec<Value> {
    let path = json!({"type": "string", "description": "Absolute path of the project folder"});
    let mut all = vec![
        json!({
            "name": "create_project",
            "description": "Create a project in a folder. Media already in the folder is included.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": path,
                    "name": {"type": "string"},
                    "kind": {"type": "string", "enum": ["vertical", "horizontal"], "description": "vertical is 9:16 for shorts, horizontal is 16:9"},
                },
                "required": ["path", "name", "kind"],
            },
        }),
        json!({
            "name": "open_project",
            "description": "Open an existing project folder.",
            "inputSchema": {"type": "object", "properties": {"path": path}, "required": ["path"]},
        }),
    ];
    all.extend(workspace::specs().into_iter().map(
        |t| json!({"name": t.name, "description": t.description, "inputSchema": t.input_schema}),
    ));
    all
}
