//! How the editing core copes with large projects.
//!
//! ```text
//! cargo bench -p rustycut
//! cargo bench -p rustycut -- 10000     # only the largest project
//! ```

use criterion::{BatchSize, BenchmarkId, Criterion, criterion_group, criterion_main};
use rustycut::command::Command;
use rustycut::evaluate::layers_at;
use rustycut::model::*;
use rustycut::replica::Replica;
use rustycut::svg;
use std::hint::black_box;

const SIZES: [usize; 3] = [100, 1_000, 10_000];
const CLIP_MS: Ms = 2_000;

fn key(property: KeyframeProperty, at_ms: Ms, value: f64) -> Keyframe {
    Keyframe {
        property,
        at_ms,
        value,
        easing: Easing::default(),
    }
}

/// A video with cuts, animated titles over it and sound under it.
fn project(clips: usize) -> Project {
    let mut p = Project::new("Benchmark", ProjectKind::Vertical);
    let asset = Asset {
        id: "ast_video".into(),
        name: "video.mp4".into(),
        path: "video.mp4".into(),
        kind: AssetKind::Video,
        duration_ms: 3_600_000,
        width: 1920,
        height: 1080,
        has_audio: true,
        size_bytes: 1_000_000_000,
        color_space: "bt709".into(),
        transfer: "bt709".into(),
        missing: false,
        hidden_areas: Vec::new(),
        facecam: None,
    };
    p.assets.push(asset);
    let media = |i: usize| {
        ClipContent::Media(MediaProps {
            asset_id: "ast_video".into(),
            source_in_ms: (i as Ms * 700) % 3_000_000,
            ..Default::default()
        })
    };
    let title = |i: usize| {
        ClipContent::Text(TextProps {
            text: format!("Title number {i}"),
            animation: TextAnimation::Rise,
            ..Default::default()
        })
    };
    for i in 0..clips {
        let start = (i / 3) as Ms * CLIP_MS;
        let track = [0, 1, 2][i % 3];
        let content = if track == 1 { title(i) } else { media(i) };
        let mut clip = Clip::new(start, CLIP_MS, content);
        clip.id = format!("clip_{i}");
        if track == 1 {
            clip.keyframes = vec![
                key(KeyframeProperty::Y, 0, 0.4),
                key(KeyframeProperty::Y, 500, 0.2),
            ];
        } else if track == 0 && i % 2 == 0 {
            clip.transition = Some(Transition {
                kind: TransitionKind::Fade,
                duration_ms: 400,
            });
        }
        p.sequences[0].tracks[track].clips.push(clip);
    }
    p.checked().expect("the project for the benchmark is valid")
}

/// The clip in the middle of the video track.
fn middle(p: &Project) -> Clip {
    let clips = &p.sequences[0].tracks[0].clips;
    clips[clips.len() / 2].clone()
}

fn turn(clip_id: &str, degrees: f64) -> Command {
    Command::SetTransform {
        clip_id: clip_id.into(),
        patch: TransformPatch {
            rotation: Some(degrees),
            ..Default::default()
        },
    }
}

fn editing(c: &mut Criterion) {
    let mut group = c.benchmark_group("editing");
    for size in SIZES {
        let mut p = project(size);
        let clip = middle(&p);
        group.bench_with_input(BenchmarkId::new("rotate and undo", size), &size, |b, _| {
            b.iter(|| {
                let inverse = p.apply(&turn(&clip.id, 30.0)).unwrap();
                p.apply(&inverse).unwrap()
            })
        });
        let split = Command::SplitClip {
            clip_id: clip.id.clone(),
            at_ms: clip.start_ms + 900,
            new_clip_id: "clip_right".into(),
        };
        group.bench_with_input(BenchmarkId::new("split and undo", size), &size, |b, _| {
            b.iter(|| {
                let inverse = p.apply(&split).unwrap();
                p.apply(&inverse).unwrap()
            })
        });
        // Runs for every movement of the mouse while a clip is dragged.
        let track = p.sequences[0].tracks[0].clone();
        group.bench_with_input(BenchmarkId::new("free place", size), &size, |b, _| {
            b.iter(|| track.free_start(black_box(clip.start_ms + 700), CLIP_MS, Some(&clip.id)))
        });
        let remove = Command::RemoveClip {
            clip_id: clip.id.clone(),
            ripple: true,
        };
        let name = "delete, close the gap and undo";
        // Undoing moves half of the clips one by one, and a batch has a maximum size.
        group.bench_with_input(BenchmarkId::new(name, size), &size, |b, _| {
            b.iter(|| {
                let inverse = p.apply(&remove).unwrap();
                p.apply(&inverse).unwrap()
            })
        });
    }
    group.finish();
}

fn collaborating(c: &mut Criterion) {
    let mut group = c.benchmark_group("collaborating");
    for size in SIZES {
        let p = project(size);
        let clip = middle(&p);
        // Somebody else's edits arrive while five own ones are still on their way.
        for pending in [0, 5] {
            let mut replica = Replica::new(p.clone(), 0);
            for i in 0..pending {
                replica.submit(turn("clip_0", i as f64)).unwrap();
            }
            let name = format!("edit of somebody else, {pending} pending");
            group.bench_with_input(BenchmarkId::new(name, size), &size, |b, _| {
                b.iter(|| {
                    let next = replica.revision() + 1;
                    let command = turn(&clip.id, (next % 90) as f64);
                    replica.on_applied(next, Some("other"), &command).unwrap();
                })
            });
        }
    }
    group.finish();
}

fn playing(c: &mut Criterion) {
    let mut group = c.benchmark_group("playing");
    for size in SIZES {
        let p = project(size);
        let at = middle(&p).start_ms + 100;
        group.bench_with_input(
            BenchmarkId::new("layers of a frame", size),
            &size,
            |b, _| b.iter(|| layers_at(black_box(&p.sequences[0]), black_box(at))),
        );
    }
    let text = TextProps {
        text: "Every word of this title appears on its own".into(),
        animation: TextAnimation::Rise,
        ..Default::default()
    };
    group.bench_function("animated title", |b| {
        b.iter(|| svg::text_at(black_box(&text), black_box(400), 2_000))
    });
    group.finish();
}

fn storing(c: &mut Criterion) {
    let mut group = c.benchmark_group("storing");
    for size in SIZES {
        let p = project(size);
        let json = serde_json::to_string(&p).unwrap();
        group.bench_with_input(BenchmarkId::new("write", size), &size, |b, _| {
            b.iter(|| serde_json::to_string(black_box(&p)).unwrap())
        });
        group.bench_with_input(BenchmarkId::new("read", size), &size, |b, _| {
            b.iter(|| serde_json::from_str::<Project>(black_box(&json)).unwrap())
        });
        group.bench_with_input(BenchmarkId::new("check", size), &size, |b, _| {
            b.iter_batched(
                || p.clone(),
                |p| p.checked().unwrap(),
                BatchSize::LargeInput,
            )
        });
    }
    group.finish();
}

criterion_group!(benches, editing, collaborating, playing, storing);
criterion_main!(benches);
