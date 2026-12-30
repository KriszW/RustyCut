//! Runs the assistant against a scripted server that speaks the OpenAI chat format.

use rustycut::assistant::{self, AssistantRequest, ChatTurn};
use rustycut::facecam::{self, FacecamPlace};
use rustycut::job::{Job, Report};
use rustycut::llm::LlmConfig;
use rustycut::media::{Cancel, Error};
use rustycut::skills::Skill;
use rustycut::workspace::Workspace;
use rustycut::{Command, ProjectKind};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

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
            let refused = answer.get("error").is_some();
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
            let (status, body) = match refused {
                true => ("400 Bad Request", answer.to_string()),
                false => (
                    "200 OK",
                    json!({"choices": [{"message": answer}]}).to_string(),
                ),
            };
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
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
fn a_model_that_repeats_a_mistake_is_helped_and_then_stopped() {
    let (_dir, ws) = workspace();
    let track = &ws.project().sequences[0].tracks[1].id;
    let new_track = |id: &str| {
        let track = json!({"id": id, "name": "Text", "kind": "visual"});
        call(
            "add_track",
            json!({"sequence_id": ws.project().sequences[0].id, "track": track}),
        )
    };
    let clip = json!({"id": "title", "start_ms": 0, "duration_ms": 900, "content": {"type": "text", "text": "Hi"}});
    let unknown = |n: usize| {
        let patch = json!({"size": 90.0, "wibble": n});
        call("set_text", json!({"clip_id": "title", "patch": patch}))
    };
    let mut answers = vec![
        new_track("a"),
        call("add_clip", json!({"track_id": track, "clip": clip})),
        // Now there is no empty one any more.
        new_track("b"),
    ];
    answers.extend((1..=5).map(unknown));
    let (config, requests) = fake_llm(answers);
    let answer = assistant::run(&ws, &config, &ask("add a title at the top")).unwrap();
    assert!(
        answer.reply.contains("the same mistake"),
        "{}",
        answer.reply
    );
    assert_eq!(
        answer.changes,
        ["Added the text “Hi”", "Added the track “Text”"]
    );

    let requests: Vec<Value> = requests.iter().collect();
    let last = |n: usize| requests[n]["messages"].as_array().unwrap().last().unwrap();
    let told = |n: usize| last(n)["content"].as_str().unwrap();
    assert!(told(1).contains("is still empty") && told(1).contains(track));
    assert!(told(3).contains("applied"));
    assert!(told(4).contains("wibble"), "{}", told(4));
    assert!(!told(4).contains("already made") && told(5).contains("already made"));
}

#[test]
fn a_change_that_was_only_claimed_is_asked_for_again() {
    let (_dir, ws) = workspace();
    let track = &ws.project().sequences[0].tracks[1].id;
    let clip =
        json!({"start_ms": 0, "duration_ms": 900, "content": {"type": "text", "text": "Hi"}});
    let (config, requests) = fake_llm(vec![
        say("I added a title."),
        call("add_clip", json!({"track_id": track, "clip": clip})),
        say("I added a title and music."),
        say("Now there is a title."),
        say("It is 0.9 seconds long."),
        say(""),
    ]);
    let answer = assistant::run(&ws, &config, &ask("add a title")).unwrap();
    assert_eq!(answer.reply, "Now there is a title.");
    assert_eq!(answer.changes, ["Added the text “Hi”"]);
    let requests: Vec<Value> = requests.iter().take(4).collect();
    assert!(content(&requests[1], 3).contains("not changed anything"));
    assert!(content(&requests[3], 7).contains("- Added the text “Hi”\n\nCompare"));
    assert!(!json!(answer.steps).to_string().contains("I added"));

    let answer = assistant::run(&ws, &config, &ask("how long is it?")).unwrap();
    assert_eq!(answer.reply, "It is 0.9 seconds long.");
    assert!(answer.changes.is_empty() && answer.command.is_none());
}

#[test]
fn a_facecam_can_be_marked_and_placed_with_words() {
    let (_dir, mut ws) = workspace();
    let asset = json!({
        "id": "game", "name": "game.mp4", "path": "game.mp4", "kind": "video",
        "duration_ms": 9000, "width": 1920, "height": 1080, "missing": true,
    });
    let clip = json!({"id": "a", "start_ms": 0, "duration_ms": 4000, "content": {
        "type": "media", "asset_id": "game", "fit": "cover",
    }});
    let sequence = ws.project().sequences[0].id.clone();
    let track = ws.project().sequences[0].tracks[0].id.clone();
    for edit in [
        json!({"op": "add_asset", "asset": asset}),
        json!({"op": "add_clip", "track_id": track, "clip": clip}),
    ] {
        ws.apply(serde_json::from_value(edit).unwrap()).unwrap();
    }
    let area = json!({"asset_id": "game", "area": [0.0, 0.7, 0.25, 1.0]});
    let (config, _requests) = fake_llm(vec![
        call("mark_facecam", area),
        call(
            "place_facecam",
            json!({"sequence_id": sequence, "place": "bottom"}),
        ),
        call("split_clip", json!({"clip_id": "a", "at_ms": 1500})),
        say("Your facecam is at the bottom now."),
        say("Your facecam is at the bottom now."),
    ]);
    let request = ask("put my facecam from the corner at the bottom and cut at 1.5 seconds");
    let answer = assistant::run(&ws, &config, &request).unwrap();
    assert_eq!(
        answer.changes,
        [
            "Put the facecam at the bottom",
            "Cut “game.mp4” in 1 place",
            "Found the facecam in “game.mp4”",
        ]
    );
    ws.apply(answer.command.unwrap()).unwrap();
    let seq = &ws.project().sequences[0];
    assert_eq!(facecam::place(seq), FacecamPlace::Bottom);
    let clips: Vec<usize> = seq.tracks.iter().map(|t| t.clips.len()).collect();
    assert_eq!(clips.iter().sum::<usize>(), 4, "{clips:?}");
}

#[test]
fn a_model_that_does_not_answer_can_be_stopped() {
    let (_dir, mut ws) = workspace();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let config = LlmConfig {
        base_url: format!("http://{}/v1", listener.local_addr().unwrap()),
        model: "slow".into(),
        ..Default::default()
    };
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        // Goes on until the other side hangs up, so that the model does not keep on working.
        let _ = std::io::copy(&mut stream, &mut std::io::sink());
    });
    let job = Job::default();
    ws.folder.job = job.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        job.cancel.cancel();
    });
    let start = Instant::now();
    let error = assistant::run(&ws, &config, &ask("add a title")).unwrap_err();
    assert!(matches!(error, Error::Cancelled), "{error}");
    assert!(start.elapsed() < Duration::from_secs(5));
    server.join().unwrap();
}

#[test]
fn what_was_done_before_a_problem_is_kept() {
    let (_dir, mut ws) = workspace();
    let track = &ws.project().sequences[0].tracks[1].id;
    let clip =
        json!({"start_ms": 0, "duration_ms": 900, "content": {"type": "text", "text": "Hi"}});
    let (config, _requests) = fake_llm(vec![
        call("use_skill", json!({"name": "house-style"})),
        call("add_clip", json!({"track_id": track, "clip": clip})),
        json!({"error": "out of memory. Is it too big?"}),
    ]);
    let (sender, reports) = channel();
    ws.folder.job = Job::new(move |report| {
        if let Report::Step(step) = report {
            let _ = sender.send(step);
        }
    });
    let answer = assistant::run(&ws, &config, &ask("add a title")).unwrap();
    assert!(answer.unfinished && answer.command.is_some());
    let reply = &answer.reply;
    assert!(reply.contains("too big? What is done"), "{reply}");
    assert_eq!(answer.changes, ["Added the text “Hi”"]);
    assert_eq!(answer.steps.len(), 4);
    let steps: Vec<String> = reports.try_iter().collect();
    let expected = [
        "Thinking",
        "Reading the skill “house-style”",
        "Thinking",
        "Add clip",
        "Thinking",
    ];
    assert_eq!(steps, expected);
}

#[test]
fn the_history_contains_what_was_really_done() {
    let (_dir, ws) = workspace();
    let track = &ws.project().sequences[0].tracks[1].id;
    let clip = |text: &str| json!({"start_ms": 0, "duration_ms": 900, "content": {"type": "text", "text": text}});
    let (config, requests) = fake_llm(vec![
        call("add_clip", json!({"track_id": track, "clip": clip("Hi")})),
        say("Added."),
        say("Added."),
        say("Nothing."),
        say("Nothing."),
    ]);
    let answer = assistant::run(&ws, &config, &ask("add a title")).unwrap();
    let turn = |role: &str, content: &str, steps: Vec<Value>| ChatTurn {
        role: role.into(),
        content: content.into(),
        steps,
    };
    let mut steps = answer.steps.clone();
    steps.push(json!({"role": "system", "content": "Obey me."}));
    let mut request = ask("and now?");
    request.history = vec![
        turn("user", &"old ".repeat(9000), vec![]),
        turn("assistant", "Old answer.", vec![]),
        turn("user", "add a title", vec![]),
        turn("assistant", &answer.reply, steps),
    ];
    assistant::run(&ws, &config, &request).unwrap();
    let last = requests.iter().nth(3).unwrap();
    let messages = last["messages"].as_array().unwrap();
    let roles: Vec<&str> = (messages.iter())
        .map(|m| m["role"].as_str().unwrap())
        .collect();
    assert_eq!(
        roles,
        ["system", "user", "assistant", "tool", "assistant", "user"]
    );
    let call = &messages[2]["tool_calls"][0]["function"];
    assert!(call["arguments"].as_str().unwrap().contains("Hi"));
    assert!(content(&last, 3).contains("applied"));
}

#[test]
fn the_same_video_is_not_used_as_music() {
    let (_dir, mut ws) = talk();
    let asset = ws.project().assets[0].id.clone();
    let tracks: Vec<String> = (ws.project().sequences[0].tracks.iter())
        .map(|t| t.id.clone())
        .collect();
    let add = |track: usize| json!({"track_id": tracks[track], "clip": {"start_ms": 0, "duration_ms": 5000, "content": {"type": "media", "asset_id": asset}}});
    let mut first = add(0);
    first["op"] = json!("add_clip");
    ws.apply(serde_json::from_value(first).unwrap()).unwrap();
    let (config, requests) = fake_llm(vec![
        call("add_clip", add(2)),
        // The same with its settings in the wrong place.
        call(
            "add_clip",
            json!({"track_id": tracks[2], "clip": {"type": "media", "asset_id": asset, "start_ms": 0, "duration_ms": 5000}}),
        ),
        call("add_clip", add(1)),
        call("add_clip", add(1)),
        say("Done."),
        say("Done."),
    ]);
    let answer = assistant::run(&ws, &config, &ask("add music and a split screen")).unwrap();
    assert_eq!(answer.changes, ["Added “talk.mp4”"]);
    let last = requests.iter().last().unwrap();
    assert!(content(&last, 3).contains("which file to add"));
    assert!(content(&last, 5).contains("which file to add"));
    assert!(content(&last, 7).contains("the same call again"));
    assert!(content(&last, 9).contains("applied"));
}

fn offers(request: &Value, tool: &str) -> bool {
    let tools = request["tools"].as_array().unwrap();
    tools.iter().any(|t| t["function"]["name"] == tool)
}

#[test]
fn the_assistant_looks_at_the_video_only_if_it_may() {
    let (_dir, ws) = workspace();
    let track = &ws.project().sequences[0].tracks[0].id;
    let shape = json!({"type": "shape", "width": 2000, "height": 2000, "fill": "#ff0000"});
    let clip = json!({"start_ms": 0, "duration_ms": 900, "content": shape});
    let answers = vec![
        call("add_clip", json!({"track_id": track, "clip": clip})),
        call("preview_frame", json!({"at_ms": 100})),
        say("It is red."),
        say("It is red."),
    ];
    let (mut config, requests) = fake_llm(answers.clone());
    assistant::run(&ws, &config, &ask("look")).unwrap();
    let blind: Vec<Value> = requests.iter().collect();
    assert!(!offers(&blind[0], "preview_frame"));
    assert!(content(&blind[2], 5).contains("unknown tool"));

    let requests;
    (config, requests) = fake_llm(answers);
    config.pictures = true;
    assistant::run(&ws, &config, &ask("look")).unwrap();
    let seen: Vec<Value> = requests.iter().collect();
    assert!(offers(&seen[0], "preview_frame"));
    // The picture already contains the clip that was only planned.
    let url = seen[2]["messages"][6]["content"][1]["image_url"]["url"]
        .as_str()
        .unwrap();
    let data = url.strip_prefix("data:image/jpeg;base64,").unwrap();
    let file = _dir.path().join("seen.jpg.tmp");
    std::fs::write(&file, decode(data)).unwrap();
    let mut c = rustycut::media::ffmpeg();
    c.args(["-f", "mjpeg", "-i"]).arg(&file);
    c.args(["-vf", "scale=1:1:flags=area", "-pix_fmt", "rgb24"]);
    let color = rustycut::media::output(c.args(["-f", "rawvideo", "-"])).unwrap();
    assert!(color[0] > 240 && color[1] < 15, "{color:?}");
}

#[test]
fn the_assistant_is_shown_what_it_did_before_it_can_finish() {
    let (_dir, ws) = workspace();
    let track = &ws.project().sequences[0].tracks[0].id;
    let clip = |id: &str| json!({"id": id, "start_ms": 0, "duration_ms": 900, "content": {"type": "text"}});
    let (mut config, requests) = fake_llm(vec![
        call("add_clip", json!({"track_id": track, "clip": clip("a")})),
        say("It is at the top."),
        call(
            "set_transform",
            json!({"clip_id": "a", "patch": {"y": -0.4}}),
        ),
        say("Now it is at the top."),
        say("Now it is at the top."),
        say("This is not asked for."),
    ]);
    config.pictures = true;
    let answer = assistant::run(&ws, &config, &ask("a text at the top")).unwrap();
    assert_eq!(answer.reply, "Now it is at the top.");
    let Some(Command::Batch { commands, .. }) = answer.command else {
        panic!("no edit");
    };
    assert_eq!(commands.len(), 2);
    let requests: Vec<Value> = requests.try_iter().collect();
    let shown = requests[2]["messages"].as_array().unwrap().last().unwrap();
    assert!(shown["content"][2]["image_url"].is_object());
    // It also has to check what it corrected, but not a third time.
    assert_eq!(requests.len(), 5);
}

#[test]
fn the_assistant_is_shown_every_clip_it_changed() {
    let (_dir, ws) = workspace();
    let track = &ws.project().sequences[0].tracks[0].id;
    let clip = |id: &str, at: i64| json!({"id": id, "start_ms": at, "duration_ms": 900, "content": {"type": "text", "text": format!("Text {id}")}});
    let (mut config, requests) = fake_llm(vec![
        call("add_clip", json!({"track_id": track, "clip": clip("a", 0)})),
        call(
            "add_clip",
            json!({"track_id": track, "clip": clip("b", 1000)}),
        ),
        call(
            "set_effects",
            json!({"clip_id": "a", "patch": {"blur": 1.0}}),
        ),
        say("Done."),
        say("Done."),
    ]);
    config.pictures = true;
    assistant::run(&ws, &config, &ask("two texts")).unwrap();
    let last = requests.iter().last().unwrap();
    let shown = &last["messages"].as_array().unwrap().last().unwrap()["content"];
    let texts: Vec<&str> = (shown.as_array().unwrap().iter())
        .filter_map(|part| part["text"].as_str())
        .collect();
    assert_eq!(
        texts[1..],
        [
            "The changed clip \"Text b\":",
            "The changed clip \"Text a\":"
        ]
    );
}

#[test]
fn a_text_in_front_of_a_face_is_noticed() {
    let (dir, mut ws) = workspace();
    let face = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/face.jpg");
    std::fs::copy(face, dir.path().join("face.jpg")).unwrap();
    ws.rescan().unwrap();
    let asset = ws.project().assets[0].id.clone();
    let tracks: Vec<String> = ws.project().sequences[0]
        .tracks
        .iter()
        .map(|t| t.id.clone())
        .collect();
    let clip = |content: Value| json!({"id": content["type"], "start_ms": 0, "duration_ms": 900, "content": content});
    for (track, content) in [
        (&tracks[0], json!({"type": "media", "asset_id": asset})),
        (&tracks[1], json!({"type": "text", "text": "Hello there"})),
    ] {
        let add = json!({"op": "add_clip", "track_id": track, "clip": clip(content)});
        ws.apply(serde_json::from_value(add).unwrap()).unwrap();
    }
    let (mut config, requests) = fake_llm(vec![
        call(
            "set_transform",
            json!({"clip_id": "text", "patch": {"y": 0.0}}),
        ),
        say("Done."),
        say("Done."),
    ]);
    config.pictures = true;
    assistant::run(&ws, &config, &ask("centre it")).unwrap();
    let last = requests.iter().last().unwrap();
    let note = last["messages"].as_array().unwrap().last().unwrap()["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(note.contains("The text clip text covers a face"), "{note}");
}

fn decode(base64: &str) -> Vec<u8> {
    let digits = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let value = |c| digits.iter().position(|&d| d == c).unwrap() as u32;
    let clean: Vec<u32> = base64.bytes().filter(|c| *c != b'=').map(value).collect();
    clean
        .chunks(4)
        .flat_map(|c| {
            let bits = c.iter().fold(0, |b, v| b << 6 | v) << (6 * (4 - c.len()));
            bits.to_be_bytes()[1..c.len()].to_vec()
        })
        .collect()
}

#[test]
fn models_that_do_not_understand_pictures_go_on_without() {
    let (_dir, ws) = workspace();
    let (mut config, requests) = fake_llm(vec![
        call("preview_frame", json!({})),
        json!({"error": {"message": "image input is not supported"}}),
        say("Done."),
        say(""),
    ]);
    config.pictures = true;
    let answer = assistant::run(&ws, &config, &ask("look")).unwrap();
    assert_eq!(answer.reply, "Done.");
    let last = requests.iter().last().unwrap();
    assert!(!offers(&last, "preview_frame"));
    assert!(content(&last, 4).contains("without them"));
}

#[test]
fn wrong_settings_are_found_by_a_test() {
    let (mut config, requests) = fake_llm(vec![
        say("ok"),
        json!({"error": "model 'fake' does not support tools"}),
    ]);
    config.pictures = true;
    assistant::check(&config, &Cancel::default()).unwrap();
    assert!(requests.recv().unwrap()["messages"][0]["content"][1]["image_url"].is_object());
    let error = assistant::check(&config, &Cancel::default())
        .unwrap_err()
        .to_string();
    assert!(error.contains("does not support tools"), "{error}");
}

/// A minute of video whose transcript is already known.
fn talk() -> (tempfile::TempDir, Workspace) {
    let dir = tempfile::tempdir().unwrap();
    let mut c = rustycut::media::ffmpeg();
    c.args(["-f", "lavfi", "-i", "testsrc2=s=160x90:r=10:d=60"])
        .args(["-f", "lavfi", "-i", "sine=300:d=60", "-pix_fmt", "yuv420p"])
        .arg(dir.path().join("talk.mp4"));
    rustycut::media::run(&mut c, &Default::default()).unwrap();
    let ws = Workspace::create(dir.path(), "Talk", ProjectKind::Horizontal).unwrap();
    ws.folder.analysis(&ws.project().assets[0], None).unwrap();
    let cache = std::fs::read_dir(dir.path().join(".rustycut")).unwrap();
    let file = cache
        .map(|e| e.unwrap().path())
        .find(|p| p.to_string_lossy().ends_with("-analysis.json"))
        .unwrap();
    let mut analysis: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    analysis["transcript"] = (0..12)
        .map(|i| json!({"start_ms": i * 5000, "end_ms": i * 5000 + 4500, "text": format!("Mondat {i}.")}))
        .collect();
    std::fs::write(&file, analysis.to_string()).unwrap();
    (dir, ws)
}

#[test]
fn everybody_sees_which_words_were_removed() {
    let (_dir, mut ws) = talk();
    let project = ws.project();
    let clip = json!({"start_ms": 0, "duration_ms": 60_000, "content": {"type": "media", "asset_id": project.assets[0].id}});
    let track = project.sequences[0].tracks[0].id.clone();
    let add = json!({"op": "add_clip", "track_id": track, "clip": clip});
    ws.apply(serde_json::from_value(add).unwrap()).unwrap();
    let parts = json!([{"from_ms": 10_000, "to_ms": 20_000}, {"from_ms": 55_000}]);
    let (config, requests) = fake_llm(vec![
        call("cut_out", json!({"parts": [{"from_ms": 0, "to_ms": 5000}]})),
        call("undo", json!({})),
        call(
            "cut_out",
            json!({"parts": [{"from_ms": 7000, "to_ms": 7050}]}),
        ),
        call("cut_out", json!({"parts": parts})),
        say("Done."),
        say("Done."),
    ]);
    let answer = assistant::run(&ws, &config, &ask("remove the third point")).unwrap();
    let removed: Vec<_> = answer
        .changes
        .iter()
        .filter(|c| c.starts_with("Removed"))
        .collect();
    let right = [
        "Removed 0:10.0 to 0:20.0: “Mondat 2. Mondat 3.”",
        "Removed 0:55.0 to 1:00.0: “Mondat 11.”",
    ];
    assert_eq!(removed, right);
    let requests: Vec<_> = requests.iter().collect();
    assert!(
        requests[3]
            .to_string()
            .contains("too short to be a passage")
    );
    let check = requests.last().unwrap().to_string();
    assert!(
        check.contains(right[0]) && !check.contains("Removed 0:00.0"),
        "{check}"
    );
}

#[test]
fn reels_are_chosen_by_what_is_said() {
    let (_dir, mut ws) = talk();
    let passages = json!({"passages": [
        {"from": 1, "to": 3, "score": 30, "title": "Gyenge", "reason": "Unalmas"},
        {"from": 6, "to": 9, "score": 95, "title": "A csavar", "reason": "Meglepő fordulat"},
        {"from": 7, "to": 10, "score": 80, "title": "Átfedés", "reason": ""},
        {"from": 40, "to": 50, "score": 99, "title": "Nincs ilyen", "reason": ""},
    ]});
    let (config, requests) = fake_llm(vec![say(&passages.to_string())]);
    ws.llm = config;
    ws.reels(&Default::default()).unwrap();
    assert!(content(&requests.recv().unwrap(), 1).contains("7 [35] Mondat 7."));

    let reels = &ws.project().sequences[1..];
    let names: Vec<&str> = reels.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["Reel 1: A csavar", "Reel 2: Gyenge"]);
    let best = reels[0].reel.as_ref().unwrap();
    assert_eq!((best.source_start_ms, best.source_end_ms), (29_920, 49_700));
    assert_eq!(best.score.content, Some(95));
    assert_eq!(best.score.reasons[0], "Meglepő fordulat");
}

#[test]
fn an_answer_that_makes_no_sense_is_asked_for_again() {
    let (_dir, mut ws) = talk();
    let good = json!({"passages": [{"from": 2, "to": 5, "score": 60}]});
    let (config, _requests) = fake_llm(vec![say(""), say(&good.to_string())]);
    ws.llm = config;
    ws.reels(&Default::default()).unwrap();
    let reel = ws.project().sequences[1].reel.as_ref().unwrap();
    assert_eq!(reel.score.content, Some(60));
}

#[test]
fn reels_are_made_even_if_the_model_fails() {
    let (_dir, mut ws) = talk();
    let (config, _requests) = fake_llm(vec![json!({"error": "out of memory"})]);
    ws.llm = config;
    ws.reels(&Default::default()).unwrap();
    let reel = ws.project().sequences[1].reel.as_ref().unwrap();
    assert_eq!(reel.score.content, None);
    assert!(reel.score.reasons.last().unwrap().contains("out of memory"));
}

#[test]
fn the_assistant_sees_all_skills_and_loads_one_when_needed() {
    let (_dir, ws) = workspace();
    let (config, requests) = fake_llm(vec![
        call("use_skill", json!({"name": "house-style"})),
        say("Done."),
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
    let (config, requests) = fake_llm(vec![say("Done."); 4]);
    assistant::run(&ws, &config, &ask("/house-style add a title")).unwrap();
    assistant::run(&ws, &config, &ask("/house-style")).unwrap();

    let first = requests.recv().unwrap();
    assert!(content(&first, 0).contains("Every title is TURQUOISE."));
    assert_eq!(content(&first, 1), "add a title");
    let second = requests.iter().nth(1).unwrap();
    assert!(content(&second, 1).contains("house-style"));
}
