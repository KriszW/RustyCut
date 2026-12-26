// Without this, Windows opens a console next to the app.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    #[cfg(desktop)]
    if let Some(done) = rustycut_app::merge_for_git() {
        std::process::exit(if done { 0 } else { 1 });
    }
    rustycut_app::run();
}
