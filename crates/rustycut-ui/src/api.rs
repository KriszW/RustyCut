//! Client for the self-hosted server.

use crate::Route;
use gloo_net::http::{Method, RequestBuilder};
use leptos::prelude::window;
use rustycut::Asset;
use rustycut::skills::Skill;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use wasm_bindgen::JsValue;

const STORAGE_KEY: &str = "rustycut.account";
const PIECE: f64 = 8.0 * 1024.0 * 1024.0;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct User {
    pub id: String,
    pub email: String,
    pub name: String,
    pub is_admin: bool,
}

/// A signed-in account.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Account {
    /// Empty on the website, which lives on the server itself.
    pub server: String,
    pub token: String,
    pub user: User,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ServerInfo {
    pub version: String,
    pub needs_first_account: bool,
    pub assistant: bool,
    pub speech_model: bool,
}

/// What is available besides the project itself.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Installed {
    pub skills: Vec<Skill>,
    pub assistant: bool,
    pub speech_model: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Deserialize)]
pub struct SpeechModel {
    pub id: String,
    pub megabytes: u32,
    pub installed: bool,
    pub used: bool,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct ProjectSummary {
    pub id: String,
    pub name: String,
    pub kind: rustycut::ProjectKind,
    pub role: String,
    pub updated_at: String,
}

/// A project in the trash.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct DeletedProject {
    pub id: String,
    pub name: String,
    /// Until then it can be restored.
    pub gone_at: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct MediaStatus {
    pub asset_id: String,
    pub status: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ProjectAccess {
    pub media_query: String,
    pub media: Vec<MediaStatus>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Deserialize)]
pub struct ProjectMember {
    pub user_id: String,
    pub name: String,
    pub email: String,
    pub role: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Job {
    pub id: String,
    pub status: String,
    pub progress: u32,
    /// What it is doing at the moment.
    pub step: Option<String>,
    pub result: Option<Value>,
    pub error: Option<String>,
}

#[derive(Deserialize)]
struct Upload {
    id: String,
    received: f64,
    asset: Option<Asset>,
}

fn storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok()?
}

impl Account {
    pub fn load() -> Option<Account> {
        serde_json::from_str(&storage()?.get_item(STORAGE_KEY).ok()??).ok()
    }

    pub fn save(account: Option<&Account>) {
        let Some(storage) = storage() else { return };
        let _ = match account {
            Some(a) => storage.set_item(STORAGE_KEY, &json!(a).to_string()),
            None => storage.remove_item(STORAGE_KEY),
        };
    }

    async fn call<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<T, String> {
        request(&self.server, Some(&self.token), method, path, body).await
    }

    pub async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, String> {
        self.call(Method::GET, path, None).await
    }

    pub async fn post<T: DeserializeOwned>(&self, path: &str, body: Value) -> Result<T, String> {
        self.call(Method::POST, path, Some(body)).await
    }

    pub async fn put(&self, path: &str, body: Value) -> Result<(), String> {
        self.call(Method::PUT, path, Some(body)).await
    }

    pub async fn delete(&self, path: &str) -> Result<(), String> {
        self.call(Method::DELETE, path, None).await
    }

    /// Creates a token with a request and returns the address of the page that uses it.
    async fn link(
        &self,
        path: &str,
        body: Value,
        page: fn(String) -> Route,
    ) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Created {
            token: String,
        }
        let created: Created = self.post(path, body).await?;
        let base = if self.server.is_empty() {
            window().location().origin().unwrap_or_default()
        } else {
            self.server.clone()
        };
        Ok(format!("{base}/{}", page(created.token).hash()))
    }

    /// An invitation for a new account, optionally with access to a project.
    pub async fn invite_link(&self, project: Option<&str>) -> Result<String, String> {
        let body = json!({ "project_id": project });
        self.link("/invites", body, Route::Join).await
    }

    /// Lets somebody choose a new password.
    pub async fn reset_link(&self, user_id: &str) -> Result<String, String> {
        let path = format!("/users/{user_id}/reset");
        self.link(&path, json!({}), Route::Reset).await
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}/api{path}", self.server)
    }

    pub fn socket_url(&self, project_id: &str) -> String {
        let origin = if self.server.is_empty() {
            web_sys::window()
                .and_then(|w| w.location().origin().ok())
                .unwrap_or_default()
        } else {
            self.server.clone()
        };
        format!(
            "{}/api/projects/{project_id}/live",
            origin.replacen("http", "ws", 1)
        )
    }

    pub async fn installed(&self) -> Result<Installed, String> {
        let info: ServerInfo = server_info(&self.server).await?;
        Ok(Installed {
            skills: self.get("/skills").await?,
            assistant: info.assistant,
            speech_model: info.speech_model,
        })
    }

    /// Sends a file in pieces. After an interruption it continues where it stopped.
    pub async fn upload(
        &self,
        project_id: &str,
        file: &web_sys::File,
        progress: impl Fn(f64),
    ) -> Result<Asset, String> {
        let path = format!("/projects/{project_id}/uploads");
        let size = file.size();
        let mut upload: Upload = self
            .post(
                &path,
                json!({"file_name": file.name(), "size": size as u64}),
            )
            .await?;
        let mut failures = 0;
        loop {
            if let Some(asset) = upload.asset {
                return Ok(asset);
            }
            let from = upload.received;
            let piece = file
                .slice_with_f64_and_f64(from, (from + PIECE).min(size))
                .map_err(|_| "this file cannot be read")?;
            let url = self.url(&format!("{path}/{}?offset={from}", upload.id));
            let sent = RequestBuilder::new(&url)
                .method(Method::PUT)
                .header("Authorization", &format!("Bearer {}", self.token))
                .body(JsValue::from(piece))
                .map_err(|e| e.to_string())?
                .send()
                .await;
            match sent {
                Ok(response) => {
                    upload = read(response).await?;
                    failures = 0;
                    progress(upload.received / size);
                }
                Err(_) if failures < 5 => {
                    failures += 1;
                    gloo_timers::future::TimeoutFuture::new(1000 * failures).await;
                    upload = self
                        .post(
                            &path,
                            json!({"file_name": file.name(), "size": size as u64}),
                        )
                        .await
                        .unwrap_or(Upload {
                            asset: None,
                            ..upload
                        });
                }
                Err(_) => return Err("the connection to the server was lost".into()),
            }
        }
    }
}

async fn request<T: DeserializeOwned>(
    server: &str,
    token: Option<&str>,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> Result<T, String> {
    let mut request = RequestBuilder::new(&format!("{server}/api{path}")).method(method);
    if let Some(token) = token {
        request = request.header("Authorization", &format!("Bearer {token}"));
    }
    let response = match body {
        Some(body) => request.json(&body).map_err(|e| e.to_string())?.send().await,
        None => request.send().await,
    };
    read(response.map_err(|_| "The server cannot be reached.".to_string())?).await
}

async fn read<T: DeserializeOwned>(response: gloo_net::http::Response) -> Result<T, String> {
    let text = response.text().await.map_err(|e| e.to_string())?;
    if response.ok() {
        let text = if text.is_empty() { "null" } else { &text };
        return serde_json::from_str(text).map_err(|e| e.to_string());
    }
    let body: Value = serde_json::from_str(&text).unwrap_or_default();
    Err(match &body["detail"] {
        Value::String(message) => message.clone(),
        // Validation errors are a list.
        Value::Array(errors) => errors
            .iter()
            .filter_map(|e| e["msg"].as_str())
            .collect::<Vec<_>>()
            .join(". "),
        _ => format!("The server answered with error {}.", response.status()),
    })
}

pub async fn server_info(server: &str) -> Result<ServerInfo, String> {
    request(server, None, Method::GET, "/server", None).await
}

/// Signs in or registers, depending on the path.
pub async fn sign_in(server: &str, path: &str, body: Value) -> Result<Account, String> {
    #[derive(Deserialize)]
    struct SignedIn {
        token: String,
        user: User,
    }
    let answer: SignedIn = request(server, None, Method::POST, path, Some(body)).await?;
    Ok(Account {
        server: server.to_string(),
        token: answer.token,
        user: answer.user,
    })
}
