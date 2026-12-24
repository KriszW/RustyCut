//! A project is a folder. `project.rustycut` holds the edit and every media file in the folder
//! belongs to the project.

use crate::analysis::Analysis;
use crate::command::{Command, is_safe_relative_path};
use crate::media::{self, Cancel, Error, Result, io_err, other};
use crate::model::*;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub const PROJECT_FILE: &str = "project.rustycut";
/// Thumbnails, proxies and analysis results. Safe to delete at any time.
const CACHE_DIR: &str = ".rustycut";
pub const EXPORT_DIR: &str = "exports";

#[derive(Clone, Debug)]
pub struct Folder {
    root: PathBuf,
}

impl Folder {
    pub fn create(root: &Path, name: &str, kind: ProjectKind) -> Result<(Folder, Project)> {
        std::fs::create_dir_all(root).map_err(io_err(root.display()))?;
        if root.join(PROJECT_FILE).exists() {
            return other(format!("{} already contains a project", root.display()));
        }
        let folder = Folder::at(root)?;
        let mut project = Project::new(name, kind);
        folder.rescan(&mut project)?;
        folder.save(&project)?;
        Ok((folder, project))
    }

    pub fn open(root: &Path) -> Result<(Folder, Project)> {
        let folder = Folder::at(root)?;
        let file = folder.root.join(PROJECT_FILE);
        let text = std::fs::read_to_string(&file).map_err(io_err(file.display()))?;
        let project = parse_project(&text)?;
        Ok((folder, project))
    }

    /// Uses a folder whose project document is stored somewhere else, such as in a database.
    pub fn at(root: &Path) -> Result<Folder> {
        let root = root.canonicalize().map_err(io_err(root.display()))?;
        // FFmpeg does not understand the \\?\ prefix that Windows adds.
        let text = root.to_string_lossy();
        let root = match text.strip_prefix(r"\\?\") {
            Some(plain) if !plain.starts_with("UNC") => PathBuf::from(plain),
            _ => root,
        };
        Ok(Folder { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Writes through a temporary file so a crash never leaves a half-written project.
    pub fn save(&self, project: &Project) -> Result<()> {
        let target = self.root.join(PROJECT_FILE);
        let temp = self.root.join(format!("{PROJECT_FILE}.tmp"));
        let json = serde_json::to_vec_pretty(project).expect("projects serialise");
        std::fs::write(&temp, json).map_err(io_err(temp.display()))?;
        std::fs::rename(&temp, &target).map_err(io_err(target.display()))
    }

    /// Keeps other programs from changing the project file until the result is dropped. Everybody
    /// who reads, changes and writes the project has to hold this.
    pub fn lock(&self) -> Result<std::fs::File> {
        let path = self.cache_path("lock")?;
        let file = std::fs::File::create(&path).map_err(io_err(path.display()))?;
        file.lock().map_err(io_err(path.display()))?;
        Ok(file)
    }

    pub fn asset_path(&self, asset: &Asset) -> Result<PathBuf> {
        if !is_safe_relative_path(&asset.path) {
            return other(format!("{} is outside the project folder", asset.path));
        }
        let path = self.root.join(&asset.path);
        if !path.is_file() {
            return other(format!("{} is missing from the project folder", asset.path));
        }
        Ok(path)
    }

    pub fn cache_path(&self, name: &str) -> Result<PathBuf> {
        let dir = self.root.join(CACHE_DIR);
        std::fs::create_dir_all(&dir).map_err(io_err(dir.display()))?;
        Ok(dir.join(name))
    }

    pub fn export_path(&self, file_name: &str) -> Result<PathBuf> {
        if file_name.contains('/') || !is_safe_relative_path(file_name) {
            return other("the export name must be a plain file name");
        }
        let dir = self.root.join(EXPORT_DIR);
        std::fs::create_dir_all(&dir).map_err(io_err(dir.display()))?;
        Ok(dir.join(file_name))
    }

    /// Brings the asset list in line with the files in the folder and returns what changed.
    pub fn rescan(&self, project: &mut Project) -> Result<Vec<Command>> {
        let mut files = Vec::new();
        collect(&self.root, "", &mut files)?;
        files.sort();
        let present: HashSet<&str> = files.iter().map(|(path, _)| path.as_str()).collect();
        let mut commands = Vec::new();
        for (path, size) in &files {
            let known = project.assets.iter().find(|a| a.path == *path);
            if known.is_some_and(|a| a.size_bytes == *size && !a.missing) {
                continue;
            }
            // A file that is still being copied cannot be read yet; the next scan picks it up.
            let Ok(mut asset) = media::probe(&self.root.join(path), path) else {
                continue;
            };
            commands.push(match known {
                Some(old) => {
                    asset.id = old.id.clone();
                    Command::UpdateAsset { asset }
                }
                None => {
                    asset.id = new_id("ast");
                    Command::AddAsset { asset }
                }
            });
        }
        for asset in &project.assets {
            if !asset.missing && !present.contains(asset.path.as_str()) {
                let mut gone = asset.clone();
                gone.missing = true;
                commands.push(Command::UpdateAsset { asset: gone });
            }
        }
        for c in &commands {
            project.apply(c)?;
        }
        Ok(commands)
    }

    /// Copies files into the folder, which is what makes them part of the project.
    pub fn import(&self, sources: &[PathBuf]) -> Result<()> {
        for source in sources {
            if !media::is_media_file(source) {
                return other(format!(
                    "{} is not a supported media file",
                    source.display()
                ));
            }
            if source
                .canonicalize()
                .ok()
                .and_then(|p| Some(p.parent()? == self.root))
                == Some(true)
            {
                continue;
            }
            let name = source
                .file_name()
                .ok_or_else(|| Error::Other("the file has no name".into()))?;
            let target = self.unused_path(Path::new(name));
            std::fs::copy(source, &target).map_err(io_err(source.display()))?;
        }
        Ok(())
    }

    fn unused_path(&self, name: &Path) -> PathBuf {
        let stem = name.file_stem().unwrap_or_default().to_string_lossy();
        let ext = name.extension().unwrap_or_default().to_string_lossy();
        (1..)
            .map(|n| match n {
                1 => self.root.join(name),
                n => self.root.join(format!("{stem} ({n}).{ext}")),
            })
            .find(|p| !p.exists())
            .expect("some name is free")
    }

    fn cache_key(asset: &Asset) -> String {
        format!("{}-{}", asset.id, asset.size_bytes)
    }

    /// Path of a picture from the asset, created on first use.
    pub fn thumbnail(&self, asset: &Asset, at_ms: Ms) -> Result<PathBuf> {
        let at_ms = at_ms.clamp(0, (asset.duration_ms - 100).max(0));
        let path = self.cache_path(&format!("{}-{at_ms}.jpg", Self::cache_key(asset)))?;
        if !path.exists() {
            media::thumbnail(&self.asset_path(asset)?, at_ms, 180, &path)?;
        }
        Ok(path)
    }

    fn proxy_path(&self, asset: &Asset) -> Result<PathBuf> {
        self.cache_path(&format!("{}-proxy.mp4", Self::cache_key(asset)))
    }

    /// The preview copy, if it has been created already.
    pub fn existing_proxy(&self, asset: &Asset) -> Option<PathBuf> {
        if asset.kind == AssetKind::Image {
            return self.asset_path(asset).ok();
        }
        self.proxy_path(asset).ok().filter(|p| p.is_file())
    }

    /// Path of a small playable copy for the preview, created on first use.
    pub fn proxy(&self, asset: &Asset, cancel: &Cancel) -> Result<PathBuf> {
        if asset.kind == AssetKind::Image {
            return self.asset_path(asset);
        }
        let path = self.proxy_path(asset)?;
        if !path.exists() {
            media::proxy(&self.asset_path(asset)?, asset, &path, cancel)?;
        }
        Ok(path)
    }

    pub fn analysis(&self, asset: &Asset, model: Option<&Path>) -> Result<Analysis> {
        let path = self.cache_path(&format!("{}-analysis.json", Self::cache_key(asset)))?;
        let cached: Option<Analysis> = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok());
        let complete = |a: &Analysis| a.transcript.is_some() || model.is_none();
        if let Some(a) = cached.as_ref().filter(|a| complete(a)) {
            return Ok(a.clone());
        }
        let source = self.asset_path(asset)?;
        let mut analysis = match cached {
            Some(a) => a,
            None => Analysis::measure(&source, asset)?,
        };
        if let Some(model) = model.filter(|_| asset.has_audio) {
            let dir = self.cache_path("")?;
            analysis.transcript = Some(crate::transcribe::transcribe(&source, model, &dir)?);
        }
        let json = serde_json::to_vec(&analysis).expect("analysis serialises");
        std::fs::write(&path, json).map_err(io_err(path.display()))?;
        Ok(analysis)
    }
}

pub fn parse_project(json: &str) -> Result<Project> {
    let project: Project = serde_json::from_str(json)
        .map_err(|e| Error::Other(format!("the project file is damaged: {e}")))?;
    if project.schema_version > SCHEMA_VERSION {
        return other("this project was made with a newer version of RustyCut");
    }
    if project.sequences.is_empty() {
        return other("the project file is damaged: it has no sequences");
    }
    // Replaying the parts through the normal checks rejects hand-edited or hostile files.
    let mut checked = Project {
        assets: Vec::new(),
        sequences: Vec::new(),
        skills: Vec::new(),
        ..project.clone()
    };
    for skill in &project.skills {
        checked.apply(&Command::SaveSkill {
            skill: skill.clone(),
        })?;
    }
    for asset in &project.assets {
        checked.apply(&Command::AddAsset {
            asset: asset.clone(),
        })?;
    }
    for sequence in &project.sequences {
        checked.apply(&Command::AddSequence {
            sequence: sequence.clone(),
        })?;
    }
    Ok(checked)
}

fn collect(root: &Path, prefix: &str, out: &mut Vec<(String, u64)>) -> Result<()> {
    let dir = root.join(prefix);
    for entry in std::fs::read_dir(&dir).map_err(io_err(dir.display()))? {
        let entry = entry.map_err(io_err(dir.display()))?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let path = format!("{prefix}{name}");
        // Links are skipped so a project cannot pull in files from elsewhere on the disk.
        let kind = entry.file_type().map_err(io_err(&path))?;
        if kind.is_dir() {
            let skip = name.starts_with('.') || (prefix.is_empty() && name == EXPORT_DIR);
            if !skip {
                collect(root, &format!("{path}/"), out)?;
            }
        } else if kind.is_file()
            && !name.starts_with('.')
            && media::is_media_file(Path::new(&name))
            && is_safe_relative_path(&path)
        {
            let size = entry.metadata().map_err(io_err(&path))?.len();
            out.push((path, size));
        }
    }
    Ok(())
}
