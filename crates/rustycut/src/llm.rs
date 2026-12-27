//! Talks to any server that offers the OpenAI chat format.

use crate::media::{Cancel, Error, Result, other};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

/// Models that think before they answer can take minutes, above all on a home computer.
const PATIENCE: Duration = Duration::from_secs(600);
/// A server that is there answers the phone right away.
const CONNECT: Duration = Duration::from_secs(15);

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LlmConfig {
    /// For example `https://api.openai.com/v1` or `http://localhost:11434/v1` for Ollama.
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    /// Whether the assistant may look at pictures from the video. They are sent to the server.
    pub pictures: bool,
}

impl LlmConfig {
    pub fn from_env() -> LlmConfig {
        let get = |name| std::env::var(name).unwrap_or_default();
        LlmConfig {
            base_url: get("RUSTYCUT_LLM_BASE_URL"),
            api_key: get("RUSTYCUT_LLM_API_KEY"),
            model: get("RUSTYCUT_LLM_MODEL"),
            pictures: matches!(get("RUSTYCUT_LLM_PICTURES").as_str(), "1" | "true" | "yes"),
        }
    }

    pub fn is_complete(&self) -> bool {
        !self.base_url.is_empty() && !self.model.is_empty()
    }

    /// Sends a conversation and returns the next message of the model.
    pub fn chat(&self, messages: &[Value], tools: &[Value], cancel: &Cancel) -> Result<Value> {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(PATIENCE))
            .timeout_connect(Some(CONNECT))
            .http_status_as_error(false)
            .build()
            .into();
        let (finished, waiting) = mpsc::channel::<()>();
        let answer = std::thread::scope(|scope| {
            let connections = agent.clone();
            scope.spawn(move || {
                let pause = Duration::from_millis(100);
                while waiting.recv_timeout(pause) == Err(RecvTimeoutError::Timeout) {
                    if cancel.check().is_err() {
                        // The model stops as well when nobody is listening any more.
                        connections.shutdown();
                        return;
                    }
                }
            });
            let answer = self.ask(&agent, messages, tools);
            drop(finished);
            answer
        });
        cancel.check()?;
        answer
    }

    fn ask(&self, agent: &ureq::Agent, messages: &[Value], tools: &[Value]) -> Result<Value> {
        let url = format!("{}/chat/completions", self.base_url.trim_end_matches('/'));
        let send = |body: &Value| {
            let mut request = agent.post(&url);
            if !self.api_key.is_empty() {
                request = request.header("Authorization", &format!("Bearer {}", self.api_key));
            }
            request
                .send_json(body)
                .map_err(|e| Error::Other(format!("cannot reach the LLM server: {e}")))
        };
        let mut body = json!({"model": self.model, "messages": messages});
        if !tools.is_empty() {
            body["tools"] = json!(tools);
        }
        let mut response = send(&body)?;
        if response.status().is_server_error() {
            // Ollama does this when the model wrote a tool call that is not valid. The next answer is
            // usually better.
            response = send(&body)?;
        }
        let status = response.status();
        let body: Value = response
            .body_mut()
            .read_json()
            .map_err(|e| Error::Other(format!("the LLM server sent an invalid answer: {e}")))?;
        if !status.is_success() {
            let error = &body["error"];
            // Ollama only sends a text.
            let message = error["message"].as_str().or(error.as_str());
            let message = message.unwrap_or("unknown error");
            return other(format!("the LLM server answered {status}: {message}"));
        }
        let message = body["choices"][0]["message"].clone();
        if message.is_object() {
            Ok(message)
        } else {
            other("the LLM server sent an answer without a message")
        }
    }
}

/// A picture as a part of a message. `pixels` has three bytes for each pixel.
pub fn image(pixels: &[u8], width: u16, height: u16) -> Result<Value> {
    use base64::Engine;
    let mut jpeg = Vec::new();
    jpeg_encoder::Encoder::new(&mut jpeg, 80)
        .encode(pixels, width, height, jpeg_encoder::ColorType::Rgb)
        .map_err(|e| Error::Other(format!("cannot store the picture: {e}")))?;
    let data = base64::engine::general_purpose::STANDARD.encode(jpeg);
    let url = format!("data:image/jpeg;base64,{data}");
    Ok(json!({"type": "image_url", "image_url": {"url": url}}))
}
