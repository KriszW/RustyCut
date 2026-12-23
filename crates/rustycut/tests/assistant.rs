//! Runs the assistant against a scripted server that speaks the OpenAI chat format.

use rustycut::assistant::{self, AssistantRequest, LlmConfig};
use rustycut::skills::Skill;
use rustycut::workspace::Workspace;
use rustycut::{Command, ProjectKind};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::mpsc::{Receiver, channel};

/// Answers each request with the next message and passes on what was asked.
fn fake_llm(answers: Vec<Value>) -> (LlmConfig, Receiver<Value>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let config = LlmConfig {
        base_url: format!("http://{}/v1", listener.local_addr().unwrap()),
        model: "fake".into(),
        ..Default::default()
    };
    let (sender, requests) = channel();
    std::thread::spawn(move || {
        for answer in answers {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = v.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            sender.send(serde_json::from_slice(&body).unwrap()).unwrap();
            let body = json!({"choices": [{"message": answer}]}).to_string();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    (config, requests)
}

fn call(name: &str, arguments: Value) -> Value {
    json!({"role": "assistant", "content": null, "tool_calls": [{
        "id": "1", "type": "function",
        "function": {"name": name, "arguments": arguments.to_string()},
    }]})
}

fn say(text: &str) -> Value {
    json!({"role": "assistant", "content": text})
}

fn workspace() -> (tempfile::TempDir, Workspace) {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = Workspace::create(dir.path(), "Test", ProjectKind::Vertical).unwrap();
    ws.apply(Command::SaveSkill {
        skill: Skill {
            name: "house-style".into(),
            description: "How our channel looks".into(),
            instructions: "Every title is TURQUOISE.".into(),
        },
    })
    .unwrap();
    (dir, ws)
}

fn ask(message: &str) -> AssistantRequest {
    AssistantRequest {
        message: message.into(),
        ..Default::default()
    }
}

fn content(request: &Value, index: usize) -> &str {
    request["messages"][index]["content"].as_str().unwrap()
}

#[test]
fn edits_are_planned_on_a_copy_and_errors_go_back_to_the_model() {
    let (_dir, ws) = workspace();
    let track = &ws.project().sequences[0].tracks[1].id;
    let clip =
        json!({"start_ms": 0, "duration_ms": 900, "content": {"type": "text", "text": "Hi"}});
    let (config, requests) = fake_llm(vec![
        call("add_clip", json!({"track_id": "wrong", "clip": clip})),
        call("add_clip", json!({"track_id": track, "clip": clip})),
        call("export_video", json!({})),
        say("Added a title."),
    ]);
    let answer = assistant::run(&ws, &config, &ask("add a title")).unwrap();
    assert_eq!(answer.reply, "Added a title.");
    let Some(Command::Batch { commands, .. }) = answer.command else {
        panic!("no edit");
    };
    assert_eq!(commands.len(), 1);
    assert!(ws.project().sequences[0].tracks[1].clips.is_empty());

    let requests: Vec<Value> = requests.iter().collect();
    assert!(content(&requests[1], 3).contains("track not found"));
    assert!(content(&requests[2], 5).contains("applied"));
    assert!(content(&requests[3], 7).contains("unknown tool"));
}

#[test]
fn the_assistant_sees_all_skills_and_loads_one_when_needed() {
    let (_dir, ws) = workspace();
    let (config, requests) = fake_llm(vec![
        call("use_skill", json!({"name": "house-style"})),
        say("Done."),
    ]);
    let answer = assistant::run(&ws, &config, &ask("make a title")).unwrap();
    assert!(answer.command.is_none());

    let requests: Vec<Value> = requests.iter().collect();
    let system = content(&requests[0], 0);
    assert!(system.contains("How our channel looks") && system.contains("viral-hook"));
    assert!(!system.contains("TURQUOISE"), "loaded without being needed");
    assert!(content(&requests[1], 3).contains("TURQUOISE"));
}

#[test]
fn a_skill_can_be_called_by_name() {
    let (_dir, ws) = workspace();
    let (config, requests) = fake_llm(vec![say("Done."), say("Done.")]);
    assistant::run(&ws, &config, &ask("/house-style add a title")).unwrap();
    assistant::run(&ws, &config, &ask("/house-style")).unwrap();

    let first = requests.recv().unwrap();
    assert!(content(&first, 0).contains("Every title is TURQUOISE."));
    assert_eq!(content(&first, 1), "add a title");
    let second = requests.recv().unwrap();
    assert!(content(&second, 1).contains("house-style"));
}
