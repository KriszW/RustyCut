//! A project is a folder. `project.rustycut` holds the edit and every media file in the folder
//! belongs to the project.

use crate::analysis::Analysis;
use crate::command::{Command, is_safe_relative_path};
use crate::document;
use crate::git;
use crate::hdr::Hdr;
use crate::job::Job;
use crate::media::{self, Cancel, Error, Result, io_err, other};
use crate::model::*;
use crate::versions::{self, Version};
use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const PROJECT_FILE: &str = "project.rustycut";
/// Thumbnails, proxies, analysis results and earlier versions. The project works without it.
const CACHE_DIR: &str = ".rustycut";
pub const EXPORT_DIR: &str = "exports";
const TEMP_PREFIX: &str = "temp-";

#[derive(Clone, Debug)]
pub struct Folder {
    root: PathBuf,
    /// Where new files go, unless it is the folder itself.
    new_files: Option<PathBuf>,
    /// The work that this is used for. It hears about slow steps and can stop them.
    pub job: Job,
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
        Ok(Folder {
            root,
            new_files: None,
            job: Job::default(),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Writes through a temporary file so a crash never leaves a half-written project.
    pub fn save(&self, project: &Project) -> Result<()> {
        self.write(&document::write(project))
    }

    pub(crate) fn write(&self, text: &str) -> Result<()> {
        let target = self.root.join(PROJECT_FILE);
        let temp = self.cache_path(&format!("{PROJECT_FILE}.tmp"))?;
        std::fs::write(&temp, text).map_err(io_err(temp.display()))?;
        std::fs::rename(&temp, &target).map_err(io_err(target.display()))
    }

    /// Writes a project file from an earlier version the way it is written now, so that the next
    /// edit is a small change to it.
    pub(crate) fn tidy(&self) -> Result<()> {
        let _lock = self.lock()?;
        let file = self.root.join(PROJECT_FILE);
        let old = std::fs::read_to_string(&file).map_err(io_err(file.display()))?;
        let new = document::write(&parse_project(&old)?);
        if new == old { Ok(()) } else { self.write(&new) }
    }

    /// Keeps other programs from changing the project file until the result is dropped. Everybody
    /// who reads, changes and writes the project has to hold this.
    pub fn lock(&self) -> Result<std::fs::File> {
        let path = self.cache_path("lock")?;
        let file = std::fs::File::create(&path).map_err(io_err(path.display()))?;
        file.lock().map_err(io_err(path.display()))?;
        Ok(file)
    }

    /// Puts the files that tools make into another folder. The server moves them into the project
    /// once everything went well, so nothing is left behind after a failure.
    pub fn with_new_files_in(mut self, dir: &Path) -> Folder {
        self.new_files = Some(dir.to_path_buf());
        self
    }

    pub fn asset_path(&self, asset: &Asset) -> Result<PathBuf> {
        if !is_safe_relative_path(&asset.path) {
            return other(format!("{} is outside the project folder", asset.path));
        }
        let mut path = self.root.join(&asset.path);
        if let Some(dir) = self.new_files.as_ref().filter(|_| !path.is_file()) {
            path = dir.join(&asset.path);
        }
        if !path.is_file() {
            return other(format!("{} is missing from the project folder", asset.path));
        }
        if path
            .metadata()
            .is_ok_and(|m| git::is_pointer(&path, m.len()))
        {
            return other(format!(
                "{} was not downloaded yet. Run \"git lfs pull\" in the project folder",
                asset.path
            ));
        }
        Ok(path)
    }

    pub fn cache_path(&self, name: &str) -> Result<PathBuf> {
        Ok(self.private_dir(CACHE_DIR)?.join(name))
    }

    /// A folder for files that Git should leave alone.
    fn private_dir(&self, name: &str) -> Result<PathBuf> {
        let dir = self.root.join(name);
        std::fs::create_dir_all(&dir).map_err(io_err(dir.display()))?;
        let ignore = dir.join(".gitignore");
        if !ignore.exists() {
            // Everything else works without it.
            let _ = std::fs::write(&ignore, "*\n");
        }
        Ok(dir)
    }

    /// A folder that is deleted when the result is dropped. The server sets `RUSTYCUT_TEMP_DIR` to
    /// clean up even after a program was killed.
    pub fn temp_dir(&self) -> Result<tempfile::TempDir> {
        let parent = match std::env::var_os("RUSTYCUT_TEMP_DIR").filter(|p| !p.is_empty()) {
            Some(path) => path.into(),
            None => self.cache_path("")?,
        };
        tempfile::Builder::new()
            .prefix(TEMP_PREFIX)
            .tempdir_in(parent)
            .map_err(io_err("creating a temporary folder"))
    }

    /// Removes temporary folders that were left behind by a crash.
    pub fn clean_up(&self) {
        if self.root.join(EXPORT_DIR).is_dir() {
            // Earlier versions did not hide it from Git.
            let _ = self.private_dir(EXPORT_DIR);
        }
        let entries = self
            .cache_path("")
            .and_then(|dir| std::fs::read_dir(&dir).map_err(io_err(dir.display())));
        for entry in entries.into_iter().flatten().flatten() {
            let old = entry.metadata().and_then(|m| m.modified()).is_ok_and(|t| {
                t.elapsed()
                    .is_ok_and(|age| age > Duration::from_secs(86_400))
            });
            if old && entry.file_name().to_string_lossy().starts_with(TEMP_PREFIX) {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }

    pub fn export_path(&self, file_name: &str) -> Result<PathBuf> {
        if file_name.contains('/') || !is_safe_relative_path(file_name) {
            return other("the export name must be a plain file name");
        }
        Ok(self.private_dir(EXPORT_DIR)?.join(file_name))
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
            // Earlier versions did not store how the brightness of a video is stored.
            let old = |a: &Asset| a.color_space.starts_with("bt2020") && a.transfer.is_empty();
            if known.is_some_and(|a| a.size_bytes == *size && !a.missing && !old(a)) {
                continue;
            }
            let Some(mut asset) = probe_once(&self.root.join(path), path) else {
                continue;
            };
            commands.push(match known {
                Some(old) => {
                    asset.id = old.id.clone();
                    Command::UpdateAsset { asset }
                }
                None => {
                    asset.id = self.planned_id(path).unwrap_or_else(|| new_id("ast"));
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
        // One odd file must not keep the rest of the project from working.
        commands.retain(|c| project.apply(c).is_ok());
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
            let target = unused_path(&self.root, Path::new(name), &HashSet::new());
            std::fs::copy(source, &target).map_err(io_err(source.display()))?;
        }
        Ok(())
    }

    fn planned_id_path(&self, path: &str) -> Result<PathBuf> {
        let mut hasher = std::hash::DefaultHasher::new();
        path.hash(&mut hasher);
        self.cache_path(&format!("{:016x}.id", hasher.finish()))
    }

    fn planned_id(&self, path: &str) -> Option<String> {
        std::fs::read_to_string(self.planned_id_path(path).ok()?).ok()
    }

    /// Moves a finished file into the folder and returns it as an asset that still has to be added
    /// to the project. If somebody finds the file earlier by scanning the folder, it gets the same
    /// id there.
    pub fn adopt(&self, project: &Project, file: &Path, name: &str) -> Result<Asset> {
        let dir = self.new_files.as_ref().unwrap_or(&self.root);
        // A file that was deleted from the folder is still part of the project.
        let known: HashSet<&str> = project.assets.iter().map(|a| a.path.as_str()).collect();
        let target = unused_path(dir, Path::new(name), &known);
        let path = target
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let id = new_id("ast");
        let note = self.planned_id_path(&path)?;
        std::fs::write(&note, &id).map_err(io_err(note.display()))?;
        // The file can come from another disk, and nobody may see half of it.
        let partial = self.cache_path(&format!("{id}.partial"))?;
        if std::fs::rename(file, &partial).is_err() {
            std::fs::copy(file, &partial).map_err(io_err(partial.display()))?;
        }
        std::fs::rename(&partial, &target).map_err(io_err(target.display()))?;
        let mut asset = media::probe(&target, &path)?;
        asset.id = id;
        Ok(asset)
    }

    fn cache_key(asset: &Asset) -> String {
        format!("{}-{}", asset.id, asset.size_bytes)
    }

    /// For copies of the picture. Those of HDR video used to have the wrong colours.
    fn picture_key(asset: &Asset) -> String {
        let kind = Hdr::of(asset).map_or("", |_| "-sdr");
        format!("{}{kind}", Self::cache_key(asset))
    }

    /// Path of a picture from the asset, created on first use.
    pub fn thumbnail(&self, asset: &Asset, at_ms: Ms) -> Result<PathBuf> {
        let at_ms = at_ms.clamp(0, (asset.duration_ms - 100).max(0));
        let path = self.cache_path(&format!("{}-{at_ms}.jpg", Self::picture_key(asset)))?;
        if !path.exists() {
            media::thumbnail(&self.asset_path(asset)?, asset, at_ms, 180, &path)?;
        }
        Ok(path)
    }

    /// Path of the peaks of the sound, created on first use. See [`media::waveform`].
    pub fn waveform(&self, asset: &Asset) -> Result<PathBuf> {
        let path = self.cache_path(&format!("{}.peaks", Self::cache_key(asset)))?;
        if !path.exists() {
            media::waveform(&self.asset_path(asset)?, &path)?;
        }
        Ok(path)
    }

    fn proxy_path(&self, asset: &Asset) -> Result<PathBuf> {
        // Browsers showed those of small videos with the wrong colours.
        let kind = if asset.kind == AssetKind::Video && asset.height < 720 {
            "-tagged"
        } else {
            ""
        };
        self.cache_path(&format!("{}{kind}-proxy.mp4", Self::picture_key(asset)))
    }

    /// The preview copy, if it has been created already.
    pub fn existing_proxy(&self, asset: &Asset) -> Option<PathBuf> {
        if !asset.kind.is_converted() {
            return self.asset_path(asset).ok();
        }
        self.proxy_path(asset).ok().filter(|p| p.is_file())
    }

    /// Path of a small playable copy for the preview, created on first use.
    pub fn proxy(&self, asset: &Asset, cancel: &Cancel) -> Result<PathBuf> {
        if !asset.kind.is_converted() {
            return self.asset_path(asset);
        }
        let path = self.proxy_path(asset)?;
        if !path.exists() {
            media::proxy(&self.asset_path(asset)?, asset, &path, cancel)?;
        }
        Ok(path)
    }

    fn analysis_path(&self, asset: &Asset) -> Result<PathBuf> {
        self.cache_path(&format!("{}-analysis.json", Self::cache_key(asset)))
    }

    /// What was found out about a file earlier.
    pub(crate) fn known_analysis(&self, asset: &Asset) -> Option<Analysis> {
        let json = std::fs::read(self.analysis_path(asset).ok()?).ok()?;
        serde_json::from_slice(&json).ok()
    }

    pub fn analysis(&self, asset: &Asset, model: Option<&Path>) -> Result<Analysis> {
        let path = self.analysis_path(asset)?;
        let cached = self.known_analysis(asset);
        let name = |m: &Path| {
            m.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        };
        let model_name = model.map(name);
        let complete = |a: &Analysis| match &model_name {
            None => true,
            // There was only this model before the name was stored.
            Some(name) if a.transcript_by.is_empty() => {
                a.transcript.is_some() && name == "ggml-base.bin"
            }
            Some(name) => a.transcript_by == *name,
        };
        if let Some(a) = cached.as_ref().filter(|a| complete(a)) {
            return Ok(a.clone());
        }
        let source = self.asset_path(asset)?;
        let mut analysis = match cached {
            Some(a) => a,
            None => {
                self.job.step(format!("Looking through “{}”", asset.name));
                Analysis::measure(&source, asset, &self.job.cancel)?
            }
        };
        if let Some(model) = model.filter(|_| asset.has_audio) {
            let temp = self.temp_dir()?;
            self.job.step(format!("Listening to “{}”", asset.name));
            let said =
                crate::transcribe::transcribe(&source, model, temp.path(), &self.job.cancel)?;
            analysis.transcript = Some(said);
            analysis.transcript_by = name(model);
        }
        let json = serde_json::to_vec(&analysis).expect("analysis serialises");
        std::fs::write(&path, json).map_err(io_err(path.display()))?;
        Ok(analysis)
    }
}

fn since_1970(time: SystemTime) -> Ms {
    let time = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    time.as_millis() as Ms
}

impl Folder {
    fn version_path(&self, file_name: &str) -> Result<PathBuf> {
        let dir = self.cache_path("versions")?;
        std::fs::create_dir_all(&dir).map_err(io_err(dir.display()))?;
        Ok(dir.join(file_name))
    }

    /// Earlier versions, the latest first.
    pub fn versions(&self) -> Result<Vec<Version>> {
        let dir = self.version_path("")?;
        let entries = std::fs::read_dir(&dir).map_err(io_err(dir.display()))?;
        let mut all: Vec<Version> = entries
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                let id = path.file_stem()?.to_str()?.to_string();
                let at = id.parse().ok()?;
                let name = std::fs::read_to_string(path.with_extension("name")).ok();
                (path.extension()? == "json").then_some(Version { id, name, at })
            })
            .collect();
        all.sort_by_key(|v| std::cmp::Reverse(v.at));
        Ok(all)
    }

    pub fn version(&self, id: &str) -> Result<Project> {
        // It is part of a path.
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
            return other("this version does not exist");
        }
        let path = self.version_path(&format!("{id}.json"))?;
        parse_project(&std::fs::read_to_string(&path).map_err(io_err(path.display()))?)
    }

    /// Keeps the content of a project file as a version.
    pub fn keep_version(&self, content: &str, at: SystemTime, name: Option<&str>) -> Result<()> {
        let id = since_1970(at);
        if let Some(name) = name {
            let path = self.version_path(&format!("{id}.name"))?;
            std::fs::write(&path, name).map_err(io_err(path.display()))?;
        }
        let path = self.version_path(&format!("{id}.json"))?;
        let temp = path.with_extension("tmp");
        std::fs::write(&temp, content).map_err(io_err(temp.display()))?;
        std::fs::rename(&temp, &path).map_err(io_err(path.display()))
    }

    /// Keeps a version if the latest one is not recent any more. `at` is when the project got this
    /// content.
    pub(crate) fn keep_version_sometimes(&self, content: &str, at: SystemTime) -> Result<()> {
        let all = self.versions()?;
        if !versions::is_due(&all, since_1970(at)) {
            return Ok(());
        }
        self.keep_version(content, at, None)?;
        for id in versions::outdated(&all, since_1970(SystemTime::now())) {
            let _ = std::fs::remove_file(self.version_path(&format!("{id}.json"))?);
        }
        Ok(())
    }
}

fn unused_path(dir: &Path, name: &Path, taken: &HashSet<&str>) -> PathBuf {
    let stem = name.file_stem().unwrap_or_default().to_string_lossy();
    let ext = name.extension().unwrap_or_default().to_string_lossy();
    (1..)
        .map(|n| match n {
            1 => name.to_string_lossy().into_owned(),
            n => format!("{stem} ({n}).{ext}"),
        })
        .find(|name| !taken.contains(name.as_str()) && !dir.join(name).exists())
        .map(|name| dir.join(name))
        .expect("some name is free")
}

pub fn parse_project(json: &str) -> Result<Project> {
    let project: Project = serde_json::from_str(json).map_err(|e| {
        Error::Other(if json.lines().any(|l| l.starts_with("<<<<<<< ")) {
            "Git could not merge the project file and left both versions in it. Choose one with \"git checkout --ours project.rustycut\" or \"--theirs\"".into()
        } else {
            format!("the project file is damaged: {e}")
        })
    })?;
    if project.schema_version > SCHEMA_VERSION {
        return other("this project was made with a newer version of RustyCut");
    }
    Ok(project.checked()?)
}

/// Reads a file unless that failed before. The app scans every second or so, and a damaged file
/// should not be examined each time. A file that is still being copied changes, so it is retried.
/// So is every file while FFmpeg is missing, because it can be installed at any time.
fn probe_once(file: &Path, relative: &str) -> Option<Asset> {
    type Failed = HashSet<(PathBuf, u64, Option<SystemTime>)>;
    static FAILED: Mutex<Option<Failed>> = Mutex::new(None);
    let info = std::fs::metadata(file).ok()?;
    let key = (file.to_path_buf(), info.len(), info.modified().ok());
    let failed = || FAILED.lock().unwrap_or_else(PoisonError::into_inner);
    if failed().get_or_insert_default().contains(&key) {
        return None;
    }
    match media::probe(file, relative) {
        Ok(asset) => Some(asset),
        Err(Error::MissingTool(..)) => None,
        Err(_) => {
            failed().get_or_insert_default().insert(key);
            None
        }
    }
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
            // Taking the note for the file would change the project for everybody.
            if !git::is_pointer(&entry.path(), size) {
                out.push((path, size));
            }
        }
    }
    Ok(())
}
