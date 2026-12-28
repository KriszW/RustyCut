//! Talks to any server that offers the OpenAI chat format.

use crate::media::{Cancel, Error, Result, other};
use crate::net;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Duration;
use ureq::Body;
use ureq::http::Response;

/// Models that think before they answer can take minutes, above all on a home computer.
const PATIENCE: Duration = Duration::from_secs(600);
/// A server that is there answers the phone right away.
const CONNECT: Duration = Duration::from_secs(15);
/// How much a model has to remember, in tokens. The tools alone take more than ten thousand.
pub const CONTEXT: u32 = 24576;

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
        let mut body = json!({"model": self.model, "messages": messages});
        if !tools.is_empty() {
            body["tools"] = json!(tools);
        }
        let agent = net::agent(CONNECT, Some(PATIENCE));
        let (config, own) = (self.clone(), agent.clone());
        net::stoppable(&agent, cancel, move || config.ask(&own, &body))
    }

    fn ask(&self, agent: &ureq::Agent, body: &Value) -> Result<Value> {
        let url = format!("{}/chat/completions", self.base_url.trim_end_matches('/'));
        let send = |body: &Value| match self.authorized(agent.post(&url)).send_json(body) {
            Err(ureq::Error::Timeout(ureq::Timeout::Global)) => other(format!(
                "the language model did not finish within {} minutes. A smaller one is faster",
                PATIENCE.as_secs() / 60
            )),
            sent => sent.map_err(|e| net::unreachable(&self.base_url, e)),
        };
        let mut response = send(body)?;
        let mut again = body.clone();
        for _ in 0..2 {
            if !response.status().is_server_error() {
                break;
            }
            // Ollama does this when the model wrote a tool call that is not valid. If it does not know
            // about it, it often writes the same again.
            if let (Err(e), Some(messages)) =
                (self.read(response), again["messages"].as_array_mut())
                && ["JSON", "invalid character"]
                    .iter()
                    .any(|w| e.to_string().contains(w))
            {
                let hint = "Your last tool call was not valid JSON, so nothing was done. Most often a \
closing bracket is missing. Send it again, with every bracket closed.";
                messages.push(json!({"role": "user", "content": hint}));
            }
            again["temperature"] = json!(1);
            response = send(&again)?;
        }
        let message = self.read(response)?["choices"][0]["message"].take();
        if message.is_object() {
            Ok(message)
        } else {
            Err(Error::NoLlm(self.base_url.clone()))
        }
    }

    fn authorized<B>(&self, request: ureq::RequestBuilder<B>) -> ureq::RequestBuilder<B> {
        if self.api_key.is_empty() {
            return request;
        }
        request.header("Authorization", format!("Bearer {}", self.api_key))
    }

    /// The answer, or what has to be repaired.
    fn read(&self, mut response: Response<Body>) -> Result<Value> {
        let status = response.status();
        let text = response.body_mut().with_config().limit(1 << 26);
        let text = text
            .read_to_string()
            .map_err(|e| net::unreachable(&self.base_url, e))?;
        let body: Option<Value> = serde_json::from_str(&text).ok();
        let message = body.as_ref().and_then(|b| {
            // Google sends a list with one error.
            let error = &b.get(0).unwrap_or(b)["error"];
            // Ollama only sends a text.
            error["message"].as_str().or(error.as_str())
        });
        let said = message.map(|m| format!(": {m}")).unwrap_or_default();
        let has = |word: &str| said.to_lowercase().contains(word);
        other(match status.as_u16() {
            401 | 403 => format!("the API key is missing or wrong{said}"),
            400 if has("api key") => format!("the API key is missing or wrong{said}"),
            402 | 429 => format!("your account cannot send more requests right now{said}"),
            404 if has("model") => {
                format!("there is no model “{}” on this server{said}", self.model)
            }
            // LM Studio answers unknown addresses as if everything was fine.
            200 if has("endpoint") => return Err(Error::NoLlm(self.base_url.clone())),
            200..300 if message.is_none() => {
                return body.ok_or_else(|| Error::NoLlm(self.base_url.clone()));
            }
            404 | 405 => return Err(Error::NoLlm(self.base_url.clone())),
            _ if has("context") => format!(
                "the language model cannot remember enough{said}. Give it a context length of at least {CONTEXT}"
            ),
            _ => format!("the language model answered {status}{said}"),
        })
    }

    /// Does something with the address as it was entered. If there is no language model, the usual
    /// ending is tried, which is easy to forget. Returns the settings that worked as well.
    pub(crate) fn find<T>(&self, work: impl Fn(&LlmConfig) -> Result<T>) -> Result<(LlmConfig, T)> {
        let mut config = self.clone();
        let address = config.base_url.trim().trim_end_matches('/');
        let address = address.trim_end_matches("/chat/completions");
        config.base_url = address.to_string();
        let first = work(&config);
        if matches!(first, Err(Error::NoLlm(_))) && !config.base_url.ends_with("/v1") {
            let mut usual = config.clone();
            usual.base_url += "/v1";
            match work(&usual) {
                Err(Error::NoLlm(_)) => {}
                second => return second.map(|value| (usual, value)),
            }
        }
        first.map(|value| (config, value))
    }

    /// The models of the server that can probably edit, the newest first.
    pub fn models(&self) -> Result<Vec<String>> {
        let agent = net::agent(CONNECT, Some(Duration::from_secs(30)));
        let (_, answer) = self.find(|config| {
            let url = format!("{}/models", config.base_url);
            let sent = config.authorized(agent.get(&url)).call();
            let answer = config.read(sent.map_err(|e| net::unreachable(&config.base_url, e))?)?;
            match answer["data"].as_array() {
                Some(models) => Ok(models.clone()),
                None => Err(Error::NoLlm(config.base_url.clone())),
            }
        })?;
        let mut models: Vec<&Value> = answer.iter().filter(|m| can_edit(m)).collect();
        models.sort_by_key(|m| std::cmp::Reverse(m["created"].as_i64()));
        let name = |m: &Value| {
            let id = m["id"].as_str().unwrap_or_default();
            // Google writes it like this.
            id.trim_start_matches("models/").to_string()
        };
        Ok(models.into_iter().map(name).collect())
    }
}

/// Services also list models for other purposes, and hardly say so.
fn can_edit(model: &Value) -> bool {
    const OTHERS: [&str; 13] = [
        "audio",
        // Answers hours later.
        ":batch",
        "dall-e",
        "embed",
        "image",
        "moderation",
        "realtime",
        "sora",
        "transcribe",
        "tts",
        "veo",
        "video",
        "whisper",
    ];
    let name = model["id"].as_str().unwrap_or_default().to_lowercase();
    // OpenRouter says what they can do.
    let abilities = model["supported_parameters"].as_array();
    !name.is_empty()
        && !OTHERS.iter().any(|o| name.contains(o))
        && abilities.is_none_or(|a| a.iter().any(|a| a == "tools"))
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
