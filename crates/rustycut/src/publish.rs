//! Copies a local project to a self-hosted server.

use crate::folder::Folder;
use crate::media::{Error, Result, io_err, other};
use crate::model::{Asset, Project};
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{Read, Seek, SeekFrom};
use std::time::Duration;

const PIECE: u64 = 8 * 1024 * 1024;

#[derive(Deserialize)]
struct Created {
    id: String,
}

#[derive(Deserialize)]
struct Upload {
    id: String,
    received: u64,
    asset: Option<Value>,
}

struct Server {
    agent: ureq::Agent,
    url: String,
    token: String,
}

impl Server {
    fn post<T: serde::de::DeserializeOwned>(&self, path: &str, body: Value) -> Result<T> {
        let answer = self
            .agent
            .post(format!("{}/api{path}", self.url))
            .header("Authorization", format!("Bearer {}", self.token))
            .send_json(body);
        read(answer)
    }

    fn put(&self, path: &str, body: &[u8]) -> Result<Upload> {
        let answer = self
            .agent
            .put(format!("{}/api{path}", self.url))
            .header("Authorization", format!("Bearer {}", self.token))
            .send(body);
        read(answer)
    }

    fn send_file(
        &self,
        project_id: &str,
        folder: &Folder,
        asset: &Asset,
        sent: impl Fn(u64),
    ) -> Result<()> {
        let source = folder.asset_path(asset)?;
        let mut file = std::fs::File::open(&source).map_err(io_err(source.display()))?;
        let size = file.metadata().map_err(io_err(source.display()))?.len();
        let path = format!("/projects/{project_id}/uploads");
        let name = asset.path.rsplit('/').next().unwrap_or(&asset.path);
        let mut upload: Upload = self.post(
            &path,
            json!({"file_name": name, "size": size, "asset_id": asset.id}),
        )?;
        let mut piece = Vec::new();
        while upload.asset.is_none() {
            folder.job.cancel.check()?;
            file.seek(SeekFrom::Start(upload.received))
                .map_err(io_err(source.display()))?;
            piece.clear();
            file.by_ref()
                .take(PIECE)
                .read_to_end(&mut piece)
                .map_err(io_err(source.display()))?;
            if piece.is_empty() {
                return other(format!("{} changed while it was copied", asset.name));
            }
            let target = format!("{path}/{}?offset={}", upload.id, upload.received);
            upload = self.put(&target, &piece)?;
            sent(upload.received);
        }
        Ok(())
    }
}

fn read<T: serde::de::DeserializeOwned>(
    answer: std::result::Result<ureq::http::Response<ureq::Body>, ureq::Error>,
) -> Result<T> {
    let mut answer =
        answer.map_err(|e| Error::Other(format!("the server cannot be reached: {e}")))?;
    let status = answer.status();
    let body: Value = answer
        .body_mut()
        .read_json()
        .map_err(|e| Error::Other(format!("the server sent an invalid answer: {e}")))?;
    if !status.is_success() {
        let reason = body["detail"].as_str().unwrap_or("unknown error");
        return other(format!("the server answered {status}: {reason}"));
    }
    serde_json::from_value(body)
        .map_err(|e| Error::Other(format!("the server sent an unexpected answer: {e}")))
}

/// Creates the project on the server and uploads its media. Returns the id it has there. If
/// something fails or the job of the folder is stopped, the unfinished copy is removed again.
pub fn publish(folder: &Folder, project: &Project, url: &str, token: &str) -> Result<String> {
    let server = Server {
        agent: ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(20)))
            .http_status_as_error(false)
            .build()
            .into(),
        url: url.trim_end_matches('/').to_string(),
        token: token.to_string(),
    };
    let created: Created = server.post(
        "/projects",
        json!({"name": project.name, "kind": project.kind, "document": project}),
    )?;
    let files: Vec<&Asset> = project.assets.iter().filter(|a| !a.missing).collect();
    let total: u64 = files.iter().map(|a| a.size_bytes).sum::<u64>().max(1);
    let mut done = 0;
    let result = files.iter().try_for_each(|asset| {
        folder.job.step(format!("Copying “{}”", asset.name));
        server.send_file(&created.id, folder, asset, |sent| {
            folder.job.progress((done + sent) as f64 / total as f64);
        })?;
        done += asset.size_bytes;
        Ok(())
    });
    if let Err(e) = result {
        let _ = server
            .agent
            .delete(format!("{}/api/projects/{}", server.url, created.id))
            .header("Authorization", format!("Bearer {}", server.token))
            .call();
        return Err(e);
    }
    Ok(created.id)
}
