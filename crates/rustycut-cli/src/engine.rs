//! Holds one project in memory for a project actor on the server. One JSON request per line on
//! standard input, one JSON answer per line on standard output.

use rustycut::folder::parse_project;
use rustycut::{Command, Project};
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{BufRead, Write};

#[derive(Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
enum Request {
    /// Create a new project document.
    New {
        name: String,
        kind: rustycut::ProjectKind,
    },
    /// Load an existing project document.
    Open {
        project: Value,
    },
    Apply {
        command: Box<Command>,
    },
    Snapshot,
    Name,
}

pub fn serve(input: impl BufRead, mut output: impl Write) -> std::io::Result<()> {
    let mut project: Option<Project> = None;
    for line in input.lines() {
        let answer = match handle(&mut project, &line?) {
            Ok(text) => format!(r#"{{"ok":{text}}}"#),
            Err(e) => json!({ "error": e }).to_string(),
        };
        writeln!(output, "{answer}")?;
        output.flush()?;
    }
    Ok(())
}

/// Returns JSON text. Projects can be large, so they are only converted once.
fn handle(project: &mut Option<Project>, line: &str) -> Result<String, String> {
    fn text(value: &impl serde::Serialize) -> Result<String, String> {
        serde_json::to_string(value).map_err(|e| e.to_string())
    }
    let request: Request = serde_json::from_str(line).map_err(|e| e.to_string())?;
    match request {
        Request::New { name, kind } => text(project.insert(Project::new(name, kind))),
        Request::Open { project: json } => {
            *project = Some(parse_project(&json.to_string()).map_err(|e| e.to_string())?);
            text(&())
        }
        Request::Apply { mut command } => {
            let project = project.as_mut().ok_or("no project is open")?;
            command.assign_ids();
            project.apply(&command).map_err(|e| e.to_string())?;
            text(&command)
        }
        Request::Snapshot => text(project.as_ref().ok_or("no project is open")?),
        Request::Name => text(&project.as_ref().ok_or("no project is open")?.name),
    }
}
