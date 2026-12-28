//! Setting up the assistant with pretend servers, among them one that behaves like Ollama.

use rustycut::assistant;
use rustycut::job::{Job, Report};
use rustycut::llm::LlmConfig;
use rustycut::media::{Cancel, Error};
use rustycut::setup::Ollama;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type Answer = (u16, String);

/// Answers every request by its path and returns the address.
fn server(answer: impl Fn(&str, Value, &mut TcpStream) -> Answer + Send + 'static) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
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
            let body = serde_json::from_slice(&body).unwrap_or_default();
            let path = first.split(' ').nth(1).unwrap_or_default();
            let (status, text) = answer(path, body, &mut stream);
            let _ = write!(
                stream,
                "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                text.len()
            );
        }
    });
    address
}

fn config(base_url: String) -> LlmConfig {
    LlmConfig {
        base_url,
        model: "tiny".into(),
        ..Default::default()
    }
}

fn check(config: &LlmConfig) -> Result<LlmConfig, Error> {
    assistant::check(config, &Cancel::default())
}

fn ok() -> Answer {
    let message = json!({"role": "assistant", "content": "ok"});
    let answer = json!({"choices": [{ "message": message }]});
    (200, answer.to_string())
}

#[test]
fn the_end_of_the_address_can_be_forgotten() {
    let address = server(|path, _, _| match path {
        "/v1/chat/completions" => ok(),
        "/v1/models" => {
            let models = json!({"data": [
                {"id": "old", "created": 1},
                {"id": "models/new", "created": 3},
                {"id": "text-embedding-9", "created": 4},
                {"id": "new:batch", "created": 4},
                {"id": "chatty", "created": 2, "supported_parameters": ["temperature"]},
            ]});
            (200, models.to_string())
        }
        _ => (404, "404 page not found".into()),
    });
    let right = format!("{address}/v1");
    for entered in [
        address.clone(),
        format!("{address}/"),
        right.clone(),
        format!("{right}/chat/completions"),
    ] {
        let config = config(entered);
        assert_eq!(check(&config).unwrap().base_url, right);
        assert_eq!(config.models().unwrap(), ["new", "old"]);
    }
}

#[test]
fn errors_say_what_has_to_be_repaired() {
    let error = |status: u16, body: &str| {
        let body = body.to_string();
        let address = server(move |_, _, _| (status, body.clone()));
        check(&config(address)).unwrap_err().to_string()
    };
    let wrong_key = error(401, r#"{"error": {"message": "Incorrect API key"}}"#);
    assert_eq!(
        wrong_key,
        "the API key is missing or wrong: Incorrect API key"
    );
    let unknown = error(404, r#"{"error": {"message": "model 'tiny' not found"}}"#);
    assert!(unknown.starts_with("there is no model “tiny” on this server"));
    let google = error(
        400,
        r#"[{"error": {"message": "Please pass a valid API key"}}]"#,
    );
    assert!(google.starts_with("the API key is missing or wrong"));
    let little = error(400, r#"{"error": "the prompt exceeds the context length"}"#);
    assert!(little.contains("at least 24576"));
    let broke = error(429, r#"{"error": {"message": "You exceeded your quota"}}"#);
    assert!(broke.contains("right now: You exceeded your quota"));
    for (status, page) in [
        (200, "<html>Welcome</html>"),
        (404, "<html>Nothing here</html>"),
        (200, r#"{"error": "Unexpected endpoint or method."}"#),
    ] {
        let text = error(status, page);
        assert!(text.starts_with("there is no language model at"), "{text}");
    }

    let closed = TcpListener::bind("127.0.0.1:0").unwrap().local_addr();
    let closed = format!("http://{}/v1", closed.unwrap());
    let text = check(&config(closed)).unwrap_err().to_string();
    assert!(text.starts_with("nothing answers at"), "{text}");
}

/// Knows one model that can edit and three that cannot. Others have to be downloaded.
fn ollama(slow: bool) -> (Ollama, Arc<Mutex<Vec<Value>>>) {
    let created = Arc::new(Mutex::new(Vec::new()));
    let log = created.clone();
    let there = Mutex::new(false);
    let address = server(move |path, body, stream| {
        let mut there = there.lock().unwrap();
        match path {
            "/api/tags" => {
                let mut models = vec![
                    json!({"name": "org/editor:7b"}),
                    json!({"name": "poet:1b"}),
                    json!({"name": "big:cloud", "remote_host": "https://ollama.com"}),
                    json!({"name": "rustycut/org-editor:7b"}),
                ];
                if *there {
                    models.push(json!({"name": "qwen3-vl:8b-instruct"}));
                }
                (200, json!({ "models": models }).to_string())
            }
            "/api/show" => {
                let abilities = match body["model"].as_str().unwrap() {
                    "poet:1b" => json!(["completion"]),
                    "qwen3-vl:8b-instruct" => json!(["completion", "tools", "vision"]),
                    _ => json!(["completion", "tools"]),
                };
                (200, json!({ "capabilities": abilities }).to_string())
            }
            "/api/pull" if body["model"] == "unknown" => {
                (200, r#"{"error": "file does not exist"}"#.into())
            }
            "/api/pull" => {
                write!(stream, "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n").unwrap();
                for done in [10, 50, 100] {
                    let news = json!({"status": "pulling", "digest": "a", "total": 100, "completed": done});
                    if writeln!(stream, "{news}").is_err() {
                        break;
                    }
                    if slow {
                        std::thread::sleep(Duration::from_secs(20));
                    }
                }
                *there = true;
                for status in ["verifying sha256 digest", "success"] {
                    let _ = writeln!(stream, "{}", json!({ "status": status }));
                }
                let _ = stream.shutdown(std::net::Shutdown::Both);
                (200, String::new())
            }
            "/api/create" => {
                log.lock().unwrap().push(body);
                (200, r#"{"status": "success"}"#.into())
            }
            _ => (404, "404 page not found".into()),
        }
    });
    (Ollama::at(address), created)
}

#[test]
fn a_model_is_told_that_its_tool_call_was_broken() {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    let address = server(move |_, body, _| {
        let mut asked = log.lock().unwrap();
        asked.push(body);
        match asked.len() {
            1 => (500, r#"{"error": "unexpected end of JSON input"}"#.into()),
            2 => (503, r#"{"error": "busy"}"#.into()),
            _ => ok(),
        }
    });
    let messages = [json!({"role": "user", "content": "add a title"})];
    let answer = config(address).chat(&messages, &[], &Cancel::default());
    assert_eq!(answer.unwrap()["content"], "ok");
    let asked = asked.lock().unwrap();
    let count = |i: usize| asked[i]["messages"].as_array().unwrap().len();
    assert_eq!([count(0), count(1), count(2)], [1, 2, 2]);
    let hint = asked[1]["messages"][1]["content"].as_str().unwrap();
    assert!(hint.contains("not valid JSON"), "{hint}");
}

#[test]
fn models_of_this_computer_are_offered_if_they_can_edit() {
    let (ollama, _) = ollama(false);
    let models = ollama.models().unwrap();
    let models: Vec<_> = models.iter().map(|m| (&*m.name, m.gigabytes)).collect();
    assert_eq!(
        models,
        [("org/editor:7b", None), ("qwen3-vl:8b-instruct", Some(6.2))]
    );
}

#[test]
fn a_model_is_downloaded_and_remembers_enough() {
    let (ollama, created) = ollama(false);
    let reports = Arc::new(Mutex::new(Vec::new()));
    let log = reports.clone();
    let job = Job::new(move |report| log.lock().unwrap().push(report));
    let config = ollama.prepare("qwen3-vl:8b-instruct", &job).unwrap();
    assert!(config.base_url.ends_with("/v1"));
    assert_eq!(config.model, "rustycut/qwen3-vl:8b-instruct");
    assert!(config.pictures);
    let reports = reports.lock().unwrap();
    assert_eq!(
        reports[0],
        Report::Step("Downloading qwen3-vl:8b-instruct (6.2 GB)".into())
    );
    assert_eq!(reports[2], Report::Progress(0.5));
    assert_eq!(reports[4], Report::Step("Checking the download".into()));
    let new = created.lock().unwrap()[0].clone();
    assert_eq!(new["from"], "qwen3-vl:8b-instruct");
    assert_eq!(new["parameters"]["num_ctx"], 24576);

    let there = ollama.prepare("org/editor:7b", &Job::default()).unwrap();
    assert_eq!(there.model, "rustycut/org-editor:7b");
    assert!(!there.pictures);
    let error = |name| {
        let result = ollama.prepare(name, &Job::default());
        result.unwrap_err().to_string()
    };
    assert_eq!(
        error("poet:1b"),
        "poet:1b cannot use tools, so it cannot edit"
    );
    assert!(error("unknown").contains("file does not exist"));
}

#[test]
fn a_download_can_be_stopped() {
    let (ollama, created) = ollama(true);
    let job = Job::default();
    let cancel = job.cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(500));
        cancel.cancel();
    });
    let start = Instant::now();
    let result = ollama.prepare("qwen3-vl:8b-instruct", &job);
    assert!(matches!(result, Err(Error::Cancelled)));
    assert!(start.elapsed() < Duration::from_secs(5));
    assert!(created.lock().unwrap().is_empty());
}
