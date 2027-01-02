//! Editing projects of different sizes, and a long session of random edits.

use super::{Random, text};
use crate::command::Command;
use crate::evaluate::{layers_at, volume_at};
use crate::model::*;
use std::fmt::Write;
use std::hint::black_box;
use std::path::Path;
use std::time::Instant;

pub const SIZES: [usize; 3] = [100, 1_000, 10_000];
const CLIP_MS: Ms = 2_000;

/// What is measured, and how many times in a row for each size.
pub const WORK: [(&str, [usize; 3]); 9] = [
    ("rotate and undo", [5_000, 1_000, 100]),
    ("split and undo", [5_000, 1_000, 100]),
    ("find a free place", [50_000, 5_000, 500]),
    ("close a gap and undo", [200, 10, 1]),
    ("layers of a frame", [50_000, 10_000, 1_000]),
    ("copy a project", [500, 50, 5]),
    ("write a project", [100, 10, 1]),
    ("read a project", [100, 10, 1]),
    ("check a project", [100, 10, 1]),
];

fn media(asset: &str, source_in_ms: Ms) -> ClipContent {
    ClipContent::Media(MediaProps {
        asset_id: asset.into(),
        source_in_ms,
        ..Default::default()
    })
}

fn asset(id: &str, name: &str, kind: AssetKind, duration_ms: Ms) -> Asset {
    Asset {
        id: id.into(),
        name: name.into(),
        path: name.into(),
        kind,
        duration_ms,
        width: 1920,
        height: 1080,
        has_audio: kind != AssetKind::Lut,
        size_bytes: 1_000_000_000,
        color_space: "bt709".into(),
        transfer: "bt709".into(),
        missing: false,
        hidden_areas: Vec::new(),
        facecam: None,
    }
}

fn empty(name: &str) -> Project {
    let mut p = Project::new(name, ProjectKind::Vertical);
    p.id = "prj_0".into();
    p.sequences[0].id = "seq_0".into();
    for (i, track) in p.sequences[0].tracks.iter_mut().enumerate() {
        track.id = format!("trk_{i}");
    }
    p
}

/// A video with cuts, animated titles over it and sound under it, like in `benches/editing.rs`.
fn project(clips: usize) -> Project {
    let mut r = Random(clips as u64 + 1);
    let mut p = empty("Benchmark");
    let video = asset("ast_video", "video.mp4", AssetKind::Video, 3_600_000);
    p.assets.push(video);
    for i in 0..clips {
        let track = i % 3;
        let content = if track == 1 {
            ClipContent::Text(TextProps {
                text: format!("Title number {i}"),
                animation: TextAnimation::Rise,
                ..Default::default()
            })
        } else {
            media("ast_video", (i as Ms * 700) % 3_000_000)
        };
        let mut clip = Clip::new((i / 3) as Ms * CLIP_MS, CLIP_MS, content);
        // As long as the ids in the app.
        clip.id = format!("clip_{:012x}", r.below(1 << 48));
        if track == 1 {
            clip.keyframes = [(0, 0.4), (500, 0.2)]
                .map(|(at_ms, value)| Keyframe {
                    property: KeyframeProperty::Y,
                    at_ms,
                    value,
                    easing: Easing::default(),
                })
                .to_vec();
        } else if track == 0 && i % 2 == 0 {
            clip.transition = Some(Transition {
                kind: TransitionKind::Fade,
                duration_ms: 400,
            });
        }
        p.sequences[0].tracks[track].clips.push(clip);
    }
    p.checked().expect("the project is valid")
}

pub fn create(size: usize) -> Vec<u8> {
    serde_json::to_vec(&project(size)).expect("a project")
}

pub struct Edits {
    json: String,
    project: Project,
    /// The clip in the middle of the video track.
    clip: Clip,
    rotate: Command,
    split: Command,
    remove: Command,
}

impl Edits {
    pub fn read(dir: &Path, size: usize) -> Edits {
        let json = text(dir, &format!("project_{size}.json"));
        let project: Project = serde_json::from_str(&json).expect("a project");
        let clips = &project.sequences[0].tracks[0].clips;
        let clip = clips[clips.len() / 2].clone();
        Edits {
            rotate: Command::SetTransform {
                clip_id: clip.id.clone(),
                patch: TransformPatch {
                    rotation: Some(30.0),
                    ..Default::default()
                },
            },
            split: Command::SplitClip {
                clip_id: clip.id.clone(),
                at_ms: clip.start_ms + 900,
                new_clip_id: "clip_right".into(),
            },
            remove: Command::RemoveClip {
                clip_id: clip.id.clone(),
                ripple: true,
            },
            json,
            project,
            clip,
        }
    }

    fn free_start(&self) -> Ms {
        let track = &self.project.sequences[0].tracks[0];
        let wanted = black_box(self.clip.start_ms + 700);
        track.free_start(wanted, CLIP_MS, Some(&self.clip.id))
    }

    /// Does one piece of work several times in a row and returns the nanoseconds.
    pub fn time(&mut self, name: &str, times: usize) -> u128 {
        let undo = match name {
            "rotate and undo" => Some(&self.rotate),
            "split and undo" => Some(&self.split),
            "close a gap and undo" => Some(&self.remove),
            _ => None,
        };
        if let Some(command) = undo {
            let started = Instant::now();
            for _ in 0..times {
                let inverse = self.project.apply(command).expect("an edit");
                black_box(self.project.apply(&inverse).expect("the inverse"));
            }
            return started.elapsed().as_nanos();
        }
        let p = &self.project;
        match name {
            "find a free place" => {
                let started = Instant::now();
                for _ in 0..times {
                    black_box(self.free_start());
                }
                started.elapsed().as_nanos()
            }
            "layers of a frame" => {
                let started = Instant::now();
                for _ in 0..times {
                    let at = black_box(self.clip.start_ms + 100);
                    black_box(layers_at(&p.sequences[0], at));
                }
                started.elapsed().as_nanos()
            }
            // The results are thrown away after the time is taken.
            "copy a project" => keep(times, |_| black_box(p).clone()),
            "write a project" => keep(times, |_| serde_json::to_string(black_box(p)).unwrap()),
            "read a project" => keep(times, |_| {
                serde_json::from_str::<Project>(black_box(&self.json)).unwrap()
            }),
            "check a project" => {
                let mut copies = vec![p.clone(); times];
                keep(times, |_| copies.pop().unwrap().checked().unwrap())
            }
            _ => panic!("unknown work {name}"),
        }
    }

    /// What the same edits lead to.
    pub fn report(mut self) -> String {
        let mut out = format!("{}\n", self.free_start());
        write_layers(&mut out, &self.project, self.clip.start_ms + 100);
        for command in [&self.rotate, &self.split, &self.remove] {
            self.project.apply(command).expect("an edit");
        }
        out + &serde_json::to_string(&self.project).expect("a project")
    }
}

fn keep<T>(times: usize, mut work: impl FnMut(usize) -> T) -> u128 {
    let mut kept = Vec::with_capacity(times);
    let started = Instant::now();
    for i in 0..times {
        kept.push(work(i));
    }
    let spent = started.elapsed().as_nanos();
    black_box(kept);
    spent
}

fn write_layers(out: &mut String, p: &Project, at_ms: Ms) {
    for l in layers_at(&p.sequences[0], at_ms) {
        let _ = writeln!(
            out,
            "{} {} {} {} {} {} {} {} {:?} {}",
            l.track_id,
            l.clip_id,
            l.x,
            l.y,
            l.scale,
            l.rotation,
            l.opacity,
            l.source_ms,
            l.covered,
            l.circle.unwrap_or(-1.0),
        );
        let (_, _, clip) = p.find_clip(&l.clip_id).expect("the clip of a layer");
        let _ = writeln!(out, "{}", volume_at(clip, at_ms - clip.start_ms));
    }
}

/// Makes random edits and undoes some of them. Many are not allowed. Writes down what happens.
pub fn session(steps: usize) -> String {
    let mut p = empty("Session");
    p.assets = vec![
        asset("vid", "a.mp4", AssetKind::Video, 60_000),
        asset("song", "b.mp3", AssetKind::Audio, 30_000),
        asset("look", "c.cube", AssetKind::Lut, 0),
    ];
    let mut p = p.checked().expect("a project");
    let mut r = Random(99);
    let mut undo = Vec::new();
    let mut out = String::new();
    for n in 0..steps {
        let back = if r.below(6) == 0 { undo.pop() } else { None };
        let undoes = back.is_some();
        let command = back.unwrap_or_else(|| random_edit(&p, &mut r, n));
        match p.apply(&command) {
            Ok(inverse) => {
                let _ = writeln!(out, "{n} ok");
                if !undoes {
                    undo.push(inverse);
                }
            }
            Err(e) => {
                let _ = writeln!(out, "{n} {e}");
            }
        }
        if n % 10 == 0 {
            write_layers(&mut out, &p, r.below(40_000) as Ms);
        }
        if n % 50 == 0 {
            out += &serde_json::to_string(&p).expect("a project");
            out.push('\n');
        }
    }
    out
}

fn random_edit(p: &Project, r: &mut Random, n: usize) -> Command {
    let track = r.below(3) as usize;
    let track_id = format!("trk_{track}");
    let clips = &p.sequences[0].tracks[track].clips;
    let i = r.below(clips.len().max(1) as u64) as usize;
    let id_at = |i: usize| clips.get(i).map_or("gone".to_string(), |c| c.id.clone());
    let clip_id = id_at(i);
    let start = clips.get(i).map_or(0, |c| c.start_ms);
    let at_ms = r.below(40_000) as Ms;
    match r.below(22) {
        kind @ 0..=3 => {
            let content = match kind {
                0 | 1 => {
                    let asset = ["vid", "vid", "song", "look"][r.below(4) as usize];
                    media(asset, r.below(50_000) as Ms)
                }
                2 => ClipContent::Text(TextProps {
                    text: format!("Text {n}"),
                    ..Default::default()
                }),
                _ => ClipContent::Shape(ShapeProps::default()),
            };
            let mut clip = Clip::new(at_ms, 200 + r.below(6_000) as Ms, content);
            clip.id = format!("n{n}");
            Command::AddClip { track_id, clip }
        }
        4 => Command::MoveClip {
            clip_id,
            start_ms: at_ms - 500,
            track_id: (r.below(2) == 0).then(|| format!("trk_{}", r.below(4))),
        },
        5 => Command::TrimClip {
            clip_id,
            start_ms: start + r.below(2_000) as Ms - 1_000,
            duration_ms: r.below(5_000) as Ms,
        },
        6 => Command::SplitClip {
            clip_id,
            at_ms: start + r.below(4_000) as Ms,
            new_clip_id: format!("s{n}"),
        },
        7 => Command::JoinClip {
            clip_id,
            next_clip_id: id_at(i + 1),
        },
        8 => Command::RemoveClip {
            clip_id,
            ripple: r.below(2) == 0,
        },
        9 => Command::SetSpeed {
            clip_id,
            speed: r.below(45) as f64 / 10.0,
            duration_ms: (r.below(3) == 0).then(|| r.below(4_000) as Ms),
        },
        10 => Command::SetTransform {
            clip_id,
            patch: TransformPatch {
                x: Some(r.below(25) as f64 - 12.0),
                scale: Some(r.below(100) as f64 / 25.0),
                flip_h: Some(r.below(2) == 0),
                crop_left: Some(r.below(12) as f64 / 10.0),
                ..Default::default()
            },
        },
        11 => Command::SetEffects {
            clip_id,
            patch: EffectsPatch {
                saturation: Some(r.below(22) as f64 / 10.0),
                blur: Some(r.below(110) as f64),
                lut: Some(["", "look", "vid", "gone"][r.below(4) as usize].into()),
                ..Default::default()
            },
        },
        12 | 13 => Command::SetKeyframes {
            clip_id,
            keyframes: (0..r.below(5)).map(|_| random_key(r)).collect(),
        },
        14 => Command::SetTransition {
            clip_id,
            transition: Some(random_transition(r)),
        },
        15 => Command::SetExit {
            clip_id,
            exit: Some(random_transition(r)),
        },
        16 => Command::SetFades {
            clip_id,
            fade_in_ms: r.below(2_000) as Ms - 100,
            fade_out_ms: r.below(2_000) as Ms,
        },
        17 => Command::SetAudio {
            clip_id,
            patch: AudioPatch {
                volume: Some(r.below(22) as f64 / 10.0),
                fade_in_ms: Some(r.below(2_000) as Ms),
                ..Default::default()
            },
        },
        18 => {
            let mask = Mask {
                width: r.below(35) as f64 / 10.0,
                ..Default::default()
            };
            Command::SetMask {
                clip_id,
                mask: Some(mask),
            }
        }
        19 => Command::UpdateTrack {
            track_id,
            name: Some(format!("Track {n}")),
            muted: None,
            hidden: None,
            locked: Some(r.below(4) == 0),
        },
        20 => Command::AddMarker {
            sequence_id: "seq_0".into(),
            marker: Marker {
                id: format!("m{}", r.below(50)),
                at_ms,
                label: "Here".into(),
                color: "#ffffff".into(),
            },
        },
        _ => Command::batch(
            "Both",
            vec![
                Command::SetText {
                    clip_id: clip_id.clone(),
                    patch: TextPatch {
                        size: Some(r.below(200) as f64),
                        ..Default::default()
                    },
                },
                Command::MoveClip {
                    clip_id,
                    start_ms: at_ms,
                    track_id: None,
                },
            ],
        ),
    }
}

fn random_key(r: &mut Random) -> Keyframe {
    use KeyframeProperty::*;
    Keyframe {
        property: [X, Speed, Volume, Blur, Opacity, Scale][r.below(6) as usize],
        at_ms: r.below(5_000) as Ms - 500,
        value: 0.1 + r.below(20) as f64 / 10.0,
        easing: [
            Easing::Linear,
            Easing::EaseInOut,
            Easing::EaseIn,
            Easing::EaseOut,
            Easing::Back,
            Easing::Hold,
        ][r.below(6) as usize],
    }
}

fn random_transition(r: &mut Random) -> Transition {
    use TransitionKind::*;
    let kinds = [
        Fade, SlideLeft, SlideRight, SlideUp, SlideDown, Zoom, WipeLeft, WipeRight, WipeUp,
        WipeDown, Circle, Spin, Pop,
    ];
    Transition {
        kind: kinds[r.below(13) as usize],
        duration_ms: r.below(3_000) as Ms,
    }
}
