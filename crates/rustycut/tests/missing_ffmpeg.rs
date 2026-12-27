//! Changes the environment of the whole process, so this is the only test in here.

use rustycut::ProjectKind;
use rustycut::media::{self, Tools};
use rustycut::workspace::Workspace;
use std::path::PathBuf;

fn find(name: &str) -> PathBuf {
    let path = std::env::var_os("PATH").unwrap();
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let mut places = std::env::split_paths(&path).map(|dir| dir.join(&file));
    places.find(|p| p.is_file()).expect("FFmpeg is installed")
}

#[test]
fn videos_appear_as_soon_as_ffmpeg_is_installed() {
    let dir = tempfile::tempdir().unwrap();
    let later = dir
        .path()
        .join("later")
        .with_extension(std::env::consts::EXE_EXTENSION);
    // SAFETY: no other thread is running yet that could read it.
    unsafe { std::env::set_var("RUSTYCUT_FFPROBE", &later) };
    assert_eq!(media::tools(), Tools::Missing);

    let folder = dir.path().join("project");
    std::fs::create_dir(&folder).unwrap();
    let mut picture = media::ffmpeg();
    picture.args(["-f", "lavfi", "-i", "color=red:s=64x64", "-frames:v", "1"]);
    assert!(
        picture
            .arg(folder.join("red.png"))
            .status()
            .unwrap()
            .success()
    );

    let mut ws = Workspace::create(&folder, "Test", ProjectKind::Horizontal).unwrap();
    ws.rescan().unwrap();
    assert!(ws.project().assets.is_empty());

    std::fs::copy(find("ffprobe"), &later).unwrap();
    assert_eq!(media::tools(), Tools::Ready);
    ws.rescan().unwrap();
    assert_eq!(ws.project().assets[0].name, "red.png");
}
