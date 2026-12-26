//! Several cameras next to each other. A click shows one of them from the playhead on.

use super::stage::MediaElement;
use crate::session::Session;
use leptos::prelude::*;
use rustycut::cameras::{Cut, cameras, clip_at, shown, switch};
use rustycut::evaluate::played;
use rustycut::{AssetKind, Clip, Command, Ms, Track, TrackKind, TrackRole};
use serde_json::json;

impl Session {
    pub fn has_cameras(self) -> bool {
        let is_camera = |t: &Track| t.role == TrackRole::Camera;
        self.sequence.with(|s| s.tracks.iter().any(is_camera))
    }

    /// Shows another camera from the playhead until the next cut. 1 is the first one.
    pub fn switch_camera(self, camera: usize) {
        let sequence = self.sequence.with_untracked(|s| s.id.clone());
        let at_ms = self.playhead.get_untracked();
        let cut = Cut { at_ms, camera };
        let switch = self
            .project
            .with_untracked(|p| switch(p, &sequence, &[cut]));
        match switch {
            Ok(Command::Batch { commands, .. }) if commands.is_empty() => {}
            Ok(command) => {
                self.apply(command);
            }
            Err(e) => self.toasts.error(crate::ui::capitalise(&e.to_string())),
        }
    }

    /// The selected clips with sound, and how many of them are videos. In the order of the timeline,
    /// so the first camera is the one on the lowest track.
    fn recordings(self) -> (Vec<String>, usize) {
        let selection = self.selection.get();
        let project = self.project.get();
        self.sequence.with(|s| {
            let tracks = s.tracks.iter().filter(|t| t.role == TrackRole::Normal);
            let clips = tracks.flat_map(|t| t.clips.iter().map(move |c| (t, c)));
            let chosen = clips.filter(|(_, c)| selection.contains(&c.id));
            let asset = |c: &Clip| project.asset(&c.media()?.asset_id);
            let heard: Vec<_> = chosen
                .filter(|(_, c)| asset(c).is_some_and(|a| a.has_audio && !a.missing))
                .collect();
            let video = |t: &Track, c: &Clip| {
                t.kind == TrackKind::Visual && asset(c).is_some_and(|a| a.kind == AssetKind::Video)
            };
            let videos = heard.iter().filter(|(t, c)| video(t, c)).count();
            (heard.iter().map(|(_, c)| c.id.clone()).collect(), videos)
        })
    }

    pub fn can_match_sound(self) -> bool {
        self.recordings().0.len() > 1
    }

    pub fn can_make_multicam(self) -> bool {
        self.recordings().1 > 1
    }

    pub fn match_sound(self) {
        let (ids, _) = untrack(|| self.recordings());
        if let Some((first, others)) = ids.split_first() {
            let options = json!({"tool": "sync_sound", "clip_id": first, "other_ids": others});
            self.run_tool("Match by sound", options);
        }
    }

    pub fn make_multicam(self) {
        let (ids, _) = untrack(|| self.recordings());
        let options = json!({"tool": "make_multicam", "clip_ids": ids});
        self.run_tool("Multi-camera", options);
    }
}

/// What every camera sees at the moment.
#[component]
pub fn Cameras() -> impl IntoView {
    let session = expect_context::<Session>();
    let tracks = Memo::new(move |_| {
        session.sequence.with(|s| {
            let all = cameras(s).into_iter().enumerate();
            all.map(|(n, t)| (n + 1, t.id.clone(), t.name.clone()))
                .collect::<Vec<_>>()
        })
    });
    let visible = Memo::new(move |_| {
        let at = session.playhead.get();
        session.sequence.with(|s| shown(s, at)).map(|n| n + 1)
    });
    view! {
        <div class="cameras" role="group" aria-label="Cameras">
            <For each=move || tracks.get() key=|t| t.clone() let:item>
                <Camera number=item.0 track=item.1 name=item.2 visible />
            </For>
        </div>
    }
}

#[component]
fn Camera(
    number: usize,
    track: String,
    name: String,
    visible: Memo<Option<usize>>,
) -> impl IntoView {
    let session = expect_context::<Session>();
    let clip = Memo::new(move |_| {
        let at = session.playhead.get();
        session
            .sequence
            .with(|s| s.track(&track).and_then(|t| clip_at(t, at)).cloned())
    });
    let asset = Memo::new(move |_| clip.with(|c| Some(c.as_ref()?.media()?.asset_id.clone())));
    let active = Signal::derive(move || {
        let (clip, at) = (clip.get()?, session.playhead.get());
        let local = (at - clip.start_ms) as f64;
        Some(clip.media()?.source_in_ms + played(&clip, local) as Ms)
    });
    view! {
        <button
            type="button"
            class="camera"
            title=format!("{name}. Key: {number}")
            aria-pressed=move || (visible.get() == Some(number)).to_string()
            disabled=move || asset.with(Option::is_none) || !session.can_edit.get()
            on:click=move |_| session.switch_camera(number)
        >
            {move || {
                asset.get().map(|asset| view! { <MediaElement clip asset active style="" /> })
            }}
            <span class="camera-name">
                <kbd>{number}</kbd>
                {name.clone()}
            </span>
        </button>
    }
}
