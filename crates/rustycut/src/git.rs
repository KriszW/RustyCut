//! For people who keep their projects in Git, which nobody has to: sets a folder up for it, and
//! merges project files when Git asks.

use crate::document;
use crate::folder::{Folder, PROJECT_FILE, parse_project};
use crate::media::{EXTENSIONS, Result, io_err, other};
use crate::merge::merge;
use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

const ATTRIBUTES: &str = ".gitattributes";
const DRIVER: &str = "rustycut";
/// Git LFS replaces large files with small texts that start like this.
const POINTER: &[u8] = b"version https://git-lfs.github.com/spec/";
const LARGEST_POINTER: u64 = 1024;

/// Whether this is only the note that Git LFS leaves in place of a file it has not downloaded.
pub fn is_pointer(file: &Path, size: u64) -> bool {
    size <= LARGEST_POINTER && std::fs::read(file).is_ok_and(|bytes| bytes.starts_with(POINTER))
}

/// Whether somebody put this folder into a repository. This does not start Git, because it may not
/// be installed, and a Mac would then offer to do that.
pub fn is_in_repository(folder: &Path) -> bool {
    folder.ancestors().any(|dir| dir.join(".git").exists())
}

/// Prepares a project folder for Git. It can be used again at any time, for example after cloning.
/// `program` is what Git starts to merge projects. Returns what somebody should know.
pub fn set_up(folder: &Path, program: &Path) -> Result<Vec<String>> {
    let (folder, _) = Folder::open(folder)?;
    folder.tidy()?;
    let root = folder.root();
    let mut notes = Vec::new();
    let has_lfs = git(root, &["lfs", "version"]).is_some();
    let project = format!("text eol=lf merge={DRIVER} linguist-language=JSON");
    let mut wanted = vec![(PROJECT_FILE.to_string(), project)];
    if has_lfs {
        let names = EXTENSIONS.iter().map(|e| any_case(&format!("*.{e}")));
        let lfs = "filter=lfs diff=lfs merge=lfs -text";
        wanted.extend(names.map(|name| (name, lfs.to_string())));
    }
    add_attributes(&root.join(ATTRIBUTES), &wanted)?;

    if git(root, &["rev-parse", "--is-inside-work-tree"]).is_none() {
        notes.push(match git(root, &["--version"]) {
            Some(_) => {
                "This folder is not in a repository yet. Run \"git init\" in it and do this again."
                    .into()
            }
            None => {
                "Git is not installed. Get it from https://git-scm.com and do this again.".into()
            }
        });
        return Ok(notes);
    }
    // This part is not in the files, so everybody has to do it once. Git gives it to a shell, which
    // has to show the message, because the app cannot write into a console on Windows.
    let driver = format!(
        "message=$(\"{}\" merge %O %A %B 2>&1) || {{ echo \"$message\" >&2; false; }}",
        program.to_string_lossy().replace('\\', "/")
    );
    for (name, value) in [("name", "RustyCut projects"), ("driver", driver.as_str())] {
        let key = format!("merge.{DRIVER}.{name}");
        if git(root, &["config", "--local", &key, value]).is_none() {
            return other("Git did not accept the settings for merging");
        }
    }
    if !has_lfs {
        notes.push(
            "Done. Without Git LFS, videos go into the repository itself, and GitHub refuses files over 100 MB. If you want to avoid that, get it from https://git-lfs.com and do this again."
                .into(),
        );
    } else if git(root, &["lfs", "install", "--local"]).is_none() {
        notes.push("Git LFS could not be switched on. Run \"git lfs install\" yourself.".into());
    }
    Ok(notes)
}

/// Runs Git and returns what it wrote, or nothing if it failed or is not there.
fn git(folder: &Path, args: &[&str]) -> Option<String> {
    let mut c = Command::new("git");
    c.current_dir(folder).args(args);
    #[cfg(windows)]
    crate::media::hide_window(&mut c);
    #[cfg(target_os = "macos")]
    c.env("PATH", crate::media::search_path());
    let output = c.stdin(std::process::Stdio::null()).output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    output.status.success().then_some(text)
}

/// `mp4` as `[mM][pP]4`. Cameras write MP4, and Git only sees that as the same on some systems.
fn any_case(name: &str) -> String {
    let letter = |c: char| match c.is_ascii_alphabetic() {
        true => format!("[{}{}]", c, c.to_ascii_uppercase()),
        false => c.to_string(),
    };
    name.chars().map(letter).collect()
}

/// Adds the lines for files that have none yet. What somebody wrote there stays as it is.
fn add_attributes(file: &Path, wanted: &[(String, String)]) -> Result<()> {
    let mut text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(io_err(file.display())(e)),
    };
    let known: HashSet<String> = text
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .flat_map(|name| [any_case(&name.to_lowercase()), name.to_string()])
        .collect();
    let missing: Vec<String> = wanted
        .iter()
        .filter(|(name, _)| !known.contains(name))
        .map(|(name, attributes)| format!("{name} {attributes}"))
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&missing.join("\n"));
    text.push('\n');
    std::fs::write(file, text).map_err(io_err(file.display()))
}

/// Called by Git with three temporary files. The result goes into `ours`. Returns the conflicts.
pub fn merge_files(base: &Path, ours: &Path, theirs: &Path) -> Result<Vec<String>> {
    let read = |file: &Path| std::fs::read_to_string(file).map_err(io_err(file.display()));
    let before = read(base)?;
    if before.trim().is_empty() {
        return other("both branches added a project here, and they have nothing in common");
    }
    let (mine, other_side) = (parse_project(&read(ours)?)?, parse_project(&read(theirs)?)?);
    let merged = merge(&parse_project(&before)?, &mine, &other_side)?;
    std::fs::write(ours, document::write(&merged.project)).map_err(io_err(ours.display()))?;
    Ok(merged.conflicts)
}

/// What Git starts to merge a project. It says on the error output what somebody has to look at,
/// and returns whether everything fitted together.
pub fn merge_for_git(base: &Path, ours: &Path, theirs: &Path) -> bool {
    let message = match merge_files(base, ours, theirs) {
        Ok(conflicts) if conflicts.is_empty() => return true,
        Ok(conflicts) => format!(
            "RustyCut merged the project, but please look at this:\n  {}\nWhere both sides differ, it has your version. Open it in RustyCut, then use \"git add\".",
            conflicts.join("\n  ")
        ),
        Err(e) => format!("RustyCut could not merge the project, so it is still your version: {e}"),
    };
    // Without a console there is nobody to tell.
    let _ = writeln!(std::io::stderr(), "{message}");
    false
}

/// The program that is running, at a place where Git still finds it later.
pub fn this_program() -> Result<PathBuf> {
    // An AppImage is unpacked into another folder on every start.
    match std::env::var_os("APPIMAGE").filter(|p| !p.is_empty()) {
        Some(image) => Ok(image.into()),
        None => std::env::current_exe().map_err(io_err("finding this program")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_folders_in_a_repository_are_recognised() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("videos/trip");
        std::fs::create_dir_all(&project).unwrap();
        assert!(!is_in_repository(&project));
        // In a worktree or submodule it is a file.
        std::fs::write(dir.path().join(".git"), "gitdir: elsewhere").unwrap();
        assert!(is_in_repository(&project));
    }

    #[test]
    fn own_attributes_stay_and_nothing_is_added_twice() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(ATTRIBUTES);
        std::fs::write(&file, "# mine\n*.mp4 binary").unwrap();
        let wanted = ["*.mp4", "*.mov"].map(|name| (any_case(name), "filter=lfs".to_string()));
        for _ in 0..2 {
            add_attributes(&file, &wanted).unwrap();
            assert_eq!(
                std::fs::read_to_string(&file).unwrap(),
                "# mine\n*.mp4 binary\n*.[mM][oO][vV] filter=lfs\n"
            );
        }
    }
}
