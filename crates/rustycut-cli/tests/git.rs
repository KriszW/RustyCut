//! Projects in real Git repositories.

use rustycut::workspace::Workspace;
use rustycut::{Clip, ClipContent, Command as Edit, Ms, ProjectKind, TextProps};
use std::path::Path;
use std::process::{Command, Output};

const PROGRAM: &str = env!("CARGO_BIN_EXE_rustycut");

fn run(program: &str, dir: &Path, args: &[&str]) -> Output {
    let mut c = Command::new(program);
    // The settings of whoever runs the tests must not matter.
    c.env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", dir.join("no-settings"));
    c.current_dir(dir).args(args).output().unwrap()
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = run("git", dir, args);
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let problem = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "git {args:?}: {text}{problem}");
    text
}

fn commit(dir: &Path, message: &str) {
    git(dir, &["add", "--all"]);
    git(dir, &["commit", "--quiet", "-m", message]);
}

/// A repository with a project that has one text on its first track.
fn repository(dir: &Path) {
    git(dir, &["init", "--quiet", "--initial-branch=main"]);
    git(dir, &["config", "user.name", "Test"]);
    git(dir, &["config", "user.email", "test@example.com"]);
    git(dir, &["config", "commit.gpgsign", "false"]);
    Workspace::create(dir, "Trip", ProjectKind::Vertical).unwrap();
    add_text(dir, "title", 0);
    let output = run(PROGRAM, dir, &["git", "."]);
    assert!(output.status.success(), "{output:?}");
    commit(dir, "Start");
}

fn add_text(dir: &Path, id: &str, start: Ms) {
    let mut clip = Clip::new(start, 1000, ClipContent::Text(TextProps::default()));
    clip.id = id.into();
    let mut ws = Workspace::open(dir).unwrap();
    let track_id = ws.project().sequences[0].tracks[0].id.clone();
    ws.apply(Edit::AddClip { track_id, clip }).unwrap();
}

fn rename(dir: &Path, name: &str) {
    let mut ws = Workspace::open(dir).unwrap();
    ws.apply(Edit::RenameProject { name: name.into() }).unwrap();
}

fn texts(dir: &Path) -> Vec<String> {
    let ws = Workspace::open(dir).unwrap();
    let clips = ws.project().sequences[0].tracks[0].clips.iter();
    clips.map(|c| c.id.clone()).collect()
}

#[test]
fn small_edits_are_small_changes_and_nothing_else_gets_into_the_repository() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    repository(dir);
    assert_eq!(
        git(dir, &["ls-files"]),
        ".gitattributes\nproject.rustycut\n"
    );
    Workspace::open(dir)
        .unwrap()
        .keep_version(Some("Mine"))
        .unwrap();
    let made = Workspace::open(dir).unwrap().folder.export_path("a.mp4");
    std::fs::write(made.unwrap(), "a finished video").unwrap();
    assert_eq!(git(dir, &["status", "--porcelain"]), "");
    rename(dir, "Holiday");
    assert_eq!(git(dir, &["diff", "--numstat"]), "1\t1\tproject.rustycut\n");
}

#[test]
fn branches_are_merged_and_conflicts_leave_a_project_that_works() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    repository(dir);
    git(dir, &["switch", "--quiet", "--create", "other"]);
    add_text(dir, "theirs", 3000);
    commit(dir, "Their text");
    git(dir, &["switch", "--quiet", "main"]);
    // Both add a clip right after the same one, which Git alone cannot merge.
    add_text(dir, "ours", 1000);
    commit(dir, "Our text");
    git(dir, &["merge", "--quiet", "--no-edit", "other"]);
    assert_eq!(texts(dir), ["title", "ours", "theirs"]);
    assert_eq!(git(dir, &["status", "--porcelain"]), "");

    git(dir, &["switch", "--quiet", "other"]);
    rename(dir, "Their name");
    commit(dir, "Their name");
    git(dir, &["switch", "--quiet", "main"]);
    rename(dir, "Our name");
    commit(dir, "Our name");
    let output = run("git", dir, &["merge", "--no-edit", "other"]);
    assert_eq!(output.status.code(), Some(1));
    let message = String::from_utf8_lossy(&output.stderr);
    assert!(
        message.contains("name was changed on both sides"),
        "{message}"
    );
    assert_eq!(Workspace::open(dir).unwrap().project().name, "Our name");
    assert_eq!(
        git(dir, &["status", "--porcelain"]),
        "UU project.rustycut\n"
    );
    commit(dir, "Keep our name");
    assert_eq!(git(dir, &["status", "--porcelain"]), "");
}

/// Whoever did not set up the folder gets both versions with marks from Git.
#[test]
fn a_file_with_marks_from_git_is_explained() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    repository(dir);
    git(dir, &["config", "--remove-section", "merge.rustycut"]);
    git(dir, &["switch", "--quiet", "--create", "other"]);
    rename(dir, "Their name");
    commit(dir, "Their name");
    git(dir, &["switch", "--quiet", "main"]);
    rename(dir, "Our name");
    commit(dir, "Our name");
    assert!(!run("git", dir, &["merge", "other"]).status.success());
    let error = Workspace::open(dir).err().unwrap().to_string();
    assert!(error.contains("git checkout --ours"), "{error}");
}
