//! End-to-end checks with real files. They need FFmpeg 7 or newer on the PATH.

use resvg::tiny_skia::Pixmap;
use rustycut::clip_tools::{self, ClipTool};
use rustycut::evaluate::layers_at;
use rustycut::folder::Folder;
use rustycut::lut::Lut;
use rustycut::media::{self, Cancel};
use rustycut::render::{self, ExportOptions};
use rustycut::workspace::Workspace;
use rustycut::*;
use std::path::Path;

fn ffmpeg(args: &[&str], output: &Path) {
    media::run(media::ffmpeg().args(args).arg(output), &Cancel::default()).unwrap();
}

fn project() -> (tempfile::TempDir, Folder, Project) {
    let dir = tempfile::tempdir().unwrap();
    let (folder, mut project) =
        Folder::create(dir.path(), "Test", ProjectKind::Horizontal).unwrap();
    let seq = &mut project.sequences[0];
    (seq.width, seq.height, seq.fps) = (320, 180, 30);
    (dir, folder, project)
}

fn rect(start: Ms, duration: Ms, fill: &str, width: f64, height: f64) -> Clip {
    Clip::new(
        start,
        duration,
        ClipContent::Shape(ShapeProps {
            fill: fill.into(),
            width,
            height,
            ..Default::default()
        }),
    )
}

fn media_clip(asset: &str, start: Ms, duration: Ms, source: Ms, speed: f64) -> Clip {
    Clip::new(
        start,
        duration,
        ClipContent::Media(MediaProps {
            asset_id: asset.into(),
            source_in_ms: source,
            speed,
            fit: Fit::Contain,
        }),
    )
}

fn add(p: &mut Project, track: usize, clip: Clip) {
    let track_id = p.sequences[0].tracks[track].id.clone();
    p.apply(&Command::AddClip { track_id, clip }).unwrap();
}

fn frame(folder: &Folder, p: &Project, at: Ms) -> Pixmap {
    let out = folder.root().join("frame.png.tmp");
    render::frame(folder, p, &p.sequences[0], at, 320, &out).unwrap();
    Pixmap::decode_png(&std::fs::read(out).unwrap()).unwrap()
}

fn rgb(p: &Pixmap, x: u32, y: u32) -> [i32; 3] {
    let c = p.pixel(x, y).unwrap();
    [c.red() as i32, c.green() as i32, c.blue() as i32]
}

fn close(a: [i32; 3], b: [i32; 3], tolerance: i32) -> bool {
    a.iter().zip(b).all(|(a, b)| (a - b).abs() <= tolerance)
}

/// Average colour of every frame.
fn frame_colors(file: &Path) -> Vec<[i32; 3]> {
    let mut c = media::ffmpeg();
    c.arg("-i").arg(file).args([
        "-vf",
        "scale=1:1:flags=area:in_color_matrix=bt709,format=rgb24",
        "-f",
        "rawvideo",
        "pipe:1",
    ]);
    media::output(&mut c)
        .unwrap()
        .chunks(3)
        .map(|p| [p[0] as i32, p[1] as i32, p[2] as i32])
        .collect()
}

fn export(folder: &Folder, p: &Project) -> std::path::PathBuf {
    let out = folder.export_path("out.mp4").unwrap();
    let mut last = 0.0;
    render::export(
        folder,
        p,
        &p.sequences[0],
        &ExportOptions::default(),
        &out,
        &Cancel::default(),
        |v| {
            assert!(v >= last, "progress went backwards");
            last = v;
        },
    )
    .unwrap();
    assert_eq!(last, 1.0);
    out
}

/// Phones record in HDR. White paper has 75 % there and must not become grey.
#[test]
fn hdr_video_has_normal_colors_everywhere() {
    let (_dir, folder, mut p) = project();
    for (name, transfer, white) in [
        ("hlg", "arib-std-b67", "0xbfbfbf"),
        ("pq", "smpte2084", "0x949494"),
    ] {
        let source = format!(
            "color={white}:s=320x180:r=30:d=0.5,scale=out_color_matrix=bt2020,format=yuv420p10le,\
             setparams=colorspace=bt2020nc:color_primaries=bt2020:color_trc={transfer}"
        );
        let file = folder.root().join(format!("{name}.mkv"));
        ffmpeg(&["-f", "lavfi", "-i", &source, "-c:v", "ffv1"], &file);
    }
    folder.rescan(&mut p).unwrap();
    let assets = p.assets.clone();
    for (i, asset) in assets.iter().enumerate() {
        add(&mut p, 0, media_clip(&asset.id, i as Ms * 500, 500, 0, 1.0));
    }
    let bright = |color: [i32; 3], what: &str| {
        assert!(close(color, [241, 241, 241], 7), "{what}: {color:?}");
    };
    // A crop converts the colours at another place.
    let mut cropped = p.clone();
    for clip in &mut cropped.sequences[0].tracks[0].clips {
        clip.transform.crop_top = 0.2;
    }
    for (project, name) in [(&p, "whole"), (&cropped, "cropped")] {
        let color = |at| rgb(&frame(&folder, project, at), 160, 100);
        bright(color(200), &format!("HLG {name}"));
        bright(color(700), &format!("PQ {name}"));
    }
    for color in frame_colors(&export(&folder, &p)) {
        bright(color, "export");
    }
    for asset in &assets {
        let proxy = folder.proxy(asset, &Cancel::default()).unwrap();
        bright(frame_colors(&proxy)[3], "preview");
        bright(
            frame_colors(&folder.thumbnail(asset, 100).unwrap())[0],
            "thumbnail",
        );
    }
}

/// Two copies of a portrait. The left one moves its lips in the first half and the right one in the
/// second. The portrait of the astronaut Eileen Collins was made by NASA and is in the public domain.
#[test]
fn a_vertical_clip_follows_the_speaker() {
    let (_dir, folder, mut p) = project();
    let face = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/face.jpg");
    let lips = |from: u32, to: u32| {
        format!(
            "drawbox=x=88:y=112:w=26:h=10:color=black@0.8:t=fill:enable='between(t,{from},{to})*lt(mod(t+0.05,0.2),0.1)'"
        )
    };
    let graph = format!(
        "[0:v]split[a][b];[a]{}[left];[b]{}[right];[1:v][left]overlay=60:80[c];[c][right]overlay=960:80",
        lips(0, 5),
        lips(5, 10)
    );
    ffmpeg(
        &[
            "-loop",
            "1",
            "-framerate",
            "30",
            "-i",
            face,
            "-f",
            "lavfi",
            "-i",
            "color=gray:s=1280x360:r=30",
            "-filter_complex",
            &graph,
            "-t",
            "10",
            "-pix_fmt",
            "yuv420p",
        ],
        &folder.root().join("talk.mp4"),
    );
    folder.rescan(&mut p).unwrap();
    (p.sequences[0].width, p.sequences[0].height) = (360, 360);
    let id = p.assets[0].id.clone();
    let mut clip = media_clip(&id, 0, 10_000, 0, 1.0);
    clip.id = "c".into();
    let ClipContent::Media(m) = &mut clip.content else {
        unreachable!()
    };
    m.fit = Fit::Cover;
    add(&mut p, 0, clip);

    let tool = ClipTool::FollowSpeaker {
        clip_id: "c".into(),
    };
    let outcome = clip_tools::run(&folder, &p, &tool, &Cancel::default(), |_| {}).unwrap();
    p.apply(&outcome.command).unwrap();
    let path = &p.find_clip("c").unwrap().2.keyframes;
    assert_eq!(path.len(), 2, "{path:?}");
    // The faces are at 160 and 1060 of 1280, but the picture ends at the edge of the video.
    assert!((path[0].value - 1.27).abs() < 0.05, "{path:?}");
    assert!((path[1].value + 1.17).abs() < 0.05, "{path:?}");
    assert!((4400..5600).contains(&path[1].at_ms), "{path:?}");
}

/// More clips than fit into one piece, so this also checks the joins between pieces.
#[test]
fn every_frame_of_a_long_edit_shows_the_right_clip() {
    let (_dir, folder, mut p) = project();
    let palette = ["#c81414", "#14c814", "#1414c8", "#c8c814", "#c814c8"];
    let colors = [
        [200, 20, 20],
        [20, 200, 20],
        [20, 20, 200],
        [200, 200, 20],
        [200, 20, 200],
    ];
    // 170 ms is not a whole number of frames.
    for i in 0..50 {
        add(
            &mut p,
            0,
            rect(i * 170, 170, palette[i as usize % 5], 320.0, 180.0),
        );
    }
    let frames = frame_colors(&export(&folder, &p));
    assert_eq!(frames.len(), 255);
    for (n, got) in frames.iter().enumerate() {
        let clip = (0..50)
            .rfind(|i| ((i * 170) as f64 * 0.03).round() as usize <= n)
            .unwrap();
        let want = colors[clip as usize % 5];
        assert!(
            close(*got, want, 12),
            "frame {n}: {got:?}, expected {want:?}"
        );
    }
}

#[test]
fn an_export_that_fails_or_is_cancelled_stops_as_a_whole() {
    let (_dir, folder, mut p) = project();
    ramp(&folder);
    folder.rescan(&mut p).unwrap();
    let asset = p.assets[0].clone();
    for i in 0..20 {
        add(&mut p, 0, media_clip(&asset.id, i * 1000, 1000, 0, 1.0));
    }
    let run = |cancel: &Cancel, progress: &mut dyn FnMut(f64)| {
        let (seq, options) = (&p.sequences[0], ExportOptions::default());
        let out = folder.export_path("out.mp4").unwrap();
        let result = render::export(&folder, &p, seq, &options, &out, cancel, progress);
        assert!(!out.exists());
        result.unwrap_err()
    };
    let cancel = Cancel::default();
    let error = run(&cancel, &mut |_| cancel.cancel());
    assert!(matches!(error, media::Error::Cancelled), "{error}");

    // The reason is reported, not that the other pieces were stopped because of it.
    std::fs::write(folder.root().join(&asset.path), "not a video").unwrap();
    let error = run(&Cancel::default(), &mut |_| {});
    assert!(matches!(error, media::Error::Ffmpeg(_)), "{error}");
}

#[test]
fn a_filter_that_ffmpeg_was_built_without_is_named() {
    let mut c = media::ffmpeg();
    c.args([
        "-f", "lavfi", "-i", "color", "-vf", "steady", "-f", "null", "-",
    ]);
    let error = media::run(&mut c, &Cancel::default()).unwrap_err();
    assert!(
        matches!(&error, media::Error::MissingFilter(name) if name == "steady"),
        "{error}"
    );
}

#[test]
fn source_position_speed_and_sound_are_exact() {
    let (_dir, folder, mut p) = project();
    ramp(&folder);
    folder.rescan(&mut p).unwrap();
    let asset = p.assets[0].clone();
    assert_eq!((asset.kind, asset.duration_ms), (AssetKind::Video, 3000));
    add(&mut p, 0, media_clip(&asset.id, 500, 1000, 700, 1.0));
    add(&mut p, 0, media_clip(&asset.id, 2000, 500, 1000, 2.0));
    let out = export(&folder, &p);

    let brightness: Vec<i32> = frame_colors(&out).iter().map(|c| c[0]).collect();
    assert_eq!(brightness.len(), 75);
    let ramp = |n: i32| 20 + 2 * n;
    let expected = [(15, 21), (30, 36), (44, 50), (60, 30), (65, 40), (74, 58)];
    for (at, source) in expected {
        let (got, want) = (brightness[at], ramp(source));
        // At double speed a source frame can fall halfway between two output frames.
        let tolerance = if at < 60 { 1 } else { 3 };
        assert!(
            (got - want).abs() <= tolerance,
            "frame {at}: {got}, expected {want}"
        );
    }
    assert!(brightness[14] < 5 && brightness[45] < 5, "gaps are black");

    // The tone starts 300 ms into the first clip, and lasts half as long in the fast one.
    let loud: Vec<usize> = media::rms_windows(&out, 50, None, &Cancel::default())
        .unwrap()
        .iter()
        .enumerate()
        .filter(|(_, v)| **v > 0.1)
        .map(|(i, _)| i * 50)
        .collect();
    let first: Vec<usize> = loud.iter().copied().filter(|t| *t < 1700).collect();
    let second: Vec<usize> = loud.iter().copied().filter(|t| *t >= 1700).collect();
    assert!((750..=850).contains(&first[0]) && (1200..=1300).contains(first.last().unwrap()));
    assert!((1950..=2050).contains(&second[0]) && (2150..=2300).contains(second.last().unwrap()));
}

/// The preview places layers with `layers_at`; the exporter uses FFmpeg expressions. Both must
/// agree for static values, keyframes and transitions.
#[test]
fn preview_and_export_agree_on_positions() {
    let (_dir, folder, mut p) = project();
    let key = |property, at_ms, value| Keyframe {
        property,
        at_ms,
        value,
        easing: Easing::EaseInOut,
    };
    let mut moving = rect(0, 2000, "#ff0000", 40.0, 40.0);
    moving.keyframes = vec![
        key(KeyframeProperty::X, 200, -0.3),
        key(KeyframeProperty::X, 1800, 0.3),
        key(KeyframeProperty::Scale, 0, 0.5),
        key(KeyframeProperty::Scale, 2000, 1.5),
    ];
    moving.transform.y = -0.2;
    add(&mut p, 0, moving);
    let mut sliding = rect(500, 1500, "#00ff00", 40.0, 40.0);
    sliding.transform.y = 0.25;
    sliding.transition = Some(Transition {
        kind: TransitionKind::SlideLeft,
        duration_ms: 600,
    });
    add(&mut p, 1, sliding);

    for at in [0, 400, 700, 1000, 1500, 1900] {
        let picture = frame(&folder, &p, at);
        for layer in layers_at(&p.sequences[0], at) {
            let green = layer.y > 0.0;
            let row = ((0.5 + layer.y) * 180.0) as u32;
            let hits: Vec<u32> = (0..320)
                .filter(|&x| rgb(&picture, x, row)[green as usize] > 128)
                .collect();
            let center = (0.5 + layer.x) * 320.0;
            let half = 20.0 * layer.scale;
            let (left, right) = ((center - half).max(0.0), (center + half).min(320.0));
            if right <= left {
                assert!(hits.is_empty());
                continue;
            }
            let (got_left, got_right) = (hits[0] as f64, *hits.last().unwrap() as f64 + 1.0);
            assert!(
                (got_left - left).abs() <= 1.6 && (got_right - right).abs() <= 1.6,
                "{at} ms: drawn {got_left}-{got_right}, expected {left}-{right}"
            );
        }
    }
}

/// The graphics card and the filters of FFmpeg have to make the same video. Skipped if there is no
/// graphics card, unless `RUSTYCUT_RENDERER=gpu` asks for one.
#[test]
fn both_renderers_make_the_same_video() {
    use rustycut::render::{Encoder, PROCESSOR, Renderer};
    let (_dir, folder, mut p) = project();
    let source = "testsrc2=s=640x360:r=25:d=3,gblur=sigma=2";
    let args = ["-f", "lavfi", "-i", source, "-pix_fmt", "yuv420p"];
    ffmpeg(&args, &folder.root().join("moving.mp4"));
    folder.rescan(&mut p).unwrap();
    let asset = p.assets[0].id.clone();
    let moving = |kind, duration_ms| Some(Transition { kind, duration_ms });
    let (look, _) = add_look(&folder, &mut p);
    let changes: [&dyn Fn(&mut Clip); 13] = [
        &|c| c.transform.rotation = 20.0,
        &|c| (c.effects.blur, c.transform.y) = (18.0, 0.1),
        &|c| c.key = Some(ChromaKey::default()),
        &|c| (c.effects.sharpen, c.effects.vignette, c.effects.temperature) = (0.5, 0.7, 0.5),
        &|c| {
            c.mask = Some(Mask {
                shape: ShapeKind::Heart,
                feather: 0.2,
                ..Default::default()
            })
        },
        &|c| (c.transform.crop_left, c.transform.flip_h, c.transform.x) = (0.3, true, -0.2),
        &|c| (c.effects.hue, c.effects.contrast, c.transform.opacity) = (90.0, 1.4, 0.7),
        &|c| (c.effects.blend, c.effects.blur) = (BlendMode::Screen, 3.0),
        &|c| {
            c.effects.curves.master = vec![[0.0, 0.1], [0.5, 0.3], [1.0, 1.0]];
            c.effects.wheels.gamma = [0.4, 0.0, -0.3];
        },
        &|c| (c.effects.lut, c.effects.lut_strength) = (look.clone(), 0.7),
        &|c| {
            (c.effects.blur, c.effects.saturation) = (12.0, 0.0);
            c.look_area = Some(Mask {
                shape: ShapeKind::Ellipse,
                width: 0.6,
                height: 0.6,
                feather: 0.3,
                ..Default::default()
            });
        },
        &|c| {
            let keys = [
                (KeyframeProperty::Hue, 0, 0.0),
                (KeyframeProperty::Hue, 600, 120.0),
                (KeyframeProperty::Contrast, 100, 0.6),
                (KeyframeProperty::Contrast, 500, 1.5),
            ];
            c.keyframes = keys.map(|(p, at, v)| key(p, at, v)).to_vec();
        },
        &|c| {
            let keys = [(0, 20.0), (400, 0.0)];
            c.keyframes = keys
                .map(|(at, v)| key(KeyframeProperty::Blur, at, v))
                .to_vec();
        },
    ];
    let kinds = [
        TransitionKind::SlideLeft,
        TransitionKind::WipeUp,
        TransitionKind::Circle,
        TransitionKind::Pop,
    ];
    for (i, change) in changes.iter().enumerate() {
        let start = i as Ms * 700;
        add(&mut p, 0, media_clip(&asset, start, 700, 300, 1.0));
        let mut clip = media_clip(&asset, start, 700, 1000, 1.5);
        clip.transform.scale = 0.8;
        clip.transition = moving(kinds[i % 4], 300);
        clip.exit = moving(kinds[(i + 1) % 4], 200);
        change(&mut clip);
        add(&mut p, 1, clip);
    }
    // Over some of them, something changes everything underneath.
    p.sequences[0]
        .tracks
        .insert(2, Track::new("Above", TrackKind::Visual));
    for (i, start) in [300, 2500, 6000].into_iter().enumerate() {
        let mut clip = Clip::new(start, 1200, ClipContent::Adjustment);
        clip.effects.temperature = 0.8;
        clip.transition = moving(kinds[i], 400);
        match i {
            0 => (clip.effects.blur, clip.effects.vignette) = (6.0, 0.6),
            1 => {
                (
                    clip.transform.scale,
                    clip.transform.x,
                    clip.transform.rotation,
                ) = (0.5, 0.2, 30.0);
                clip.effects.saturation = 0.0;
                clip.transform.opacity = 0.6;
            }
            _ => {
                clip.effects.blend = BlendMode::Multiply;
                clip.mask = Some(Mask {
                    shape: ShapeKind::Star,
                    feather: 0.2,
                    ..Default::default()
                });
            }
        }
        add(&mut p, 2, clip);
    }
    let make = |renderer| {
        let out = folder.export_path(&format!("{renderer:?}.mp4")).unwrap();
        let options = ExportOptions {
            renderer,
            encoder: Encoder::X264,
            ..Default::default()
        };
        let (seq, none) = (&p.sequences[0], Cancel::default());
        let how = render::export(&folder, &p, seq, &options, &out, &none, |_| {}).unwrap();
        (out, how)
    };
    let (drawn, how) = make(Renderer::Auto);
    assert_eq!(how.gpu_error, None);
    if how.renderer == PROCESSOR {
        eprintln!("skipped, because there is no graphics card");
        return;
    }
    let (filtered, _) = make(Renderer::Cpu);
    let pixels = |file: &Path| {
        let mut c = media::ffmpeg();
        c.arg("-i").arg(file);
        c.args(["-vf", "scale=80:45:flags=area,format=rgb24"]);
        c.args(["-f", "rawvideo", "pipe:1"]);
        media::output(&mut c).unwrap()
    };
    let (drawn, filtered) = (pixels(&drawn), pixels(&filtered));
    assert_eq!(
        (drawn.len(), filtered.len()),
        (13 * 21 * 80 * 45 * 3, drawn.len())
    );
    for (n, (a, b)) in drawn
        .chunks(80 * 45 * 3)
        .zip(filtered.chunks(80 * 45 * 3))
        .enumerate()
    {
        let differences = || a.iter().zip(b).map(|(a, b)| a.abs_diff(*b) as f64);
        let mean = differences().sum::<f64>() / a.len() as f64;
        let far = differences().filter(|d| *d > 60.0).count();
        assert!(
            mean < 6.0 && far < 150,
            "frame {n}: {mean:.2}, {far} far off"
        );
    }
}

/// Both ways to draw hide the same place in the file, whatever happens to the clip.
#[test]
fn what_is_hidden_cannot_be_recognised_in_any_clip() {
    use rustycut::evaluate::Mapping;
    use rustycut::render::{Encoder, Renderer};
    let (_dir, folder, mut p) = project();
    let squares = "mod(floor(X/20)+floor(Y/20),2)";
    let source = format!(
        "color=s=640x360:r=30:d=2,format=gbrp,geq=r='255*{squares}':g='90':b='255-255*{squares}'"
    );
    let args = ["-f", "lavfi", "-i", &source, "-pix_fmt", "yuv420p"];
    ffmpeg(&args, &folder.root().join("squares.mp4"));
    folder.rescan(&mut p).unwrap();
    let asset = p.assets[0].id.clone();
    let path = vec![[0, 2500, 4000, 2000, 3600], [2000, 7500, 6000, 2000, 3600]];
    p.apply(&Command::SetHidden {
        asset_id: asset.clone(),
        areas: vec![HiddenArea {
            id: "face".into(),
            name: "Face".into(),
            path,
        }],
    })
    .unwrap();
    let changes: [fn(&mut Clip); 6] = [
        |_| {},
        |c| (c.transform.scale, c.transform.x) = (2.0, 0.2),
        |c| (c.transform.crop_left, c.transform.flip_h) = (0.2, true),
        |c| (c.transform.rotation, c.transform.scale) = (30.0, 0.9),
        |c| (c.effects.contrast, c.effects.sharpen) = (1.2, 0.5),
        |c| {
            c.effects.saturation = 1.3;
            c.look_area = Some(Mask {
                width: 0.3,
                height: 0.3,
                ..Default::default()
            });
        },
    ];
    for (i, change) in changes.iter().enumerate() {
        let speed = if i == 0 { 2.0 } else { 1.0 };
        let mut clip = media_clip(&asset, i as Ms * 500, 500, 300 + i as Ms * 150, speed);
        change(&mut clip);
        add(&mut p, 0, clip);
    }
    let seq = &p.sequences[0];
    for renderer in [Renderer::Auto, Renderer::Cpu] {
        let out = folder.export_path(&format!("{renderer:?}.mp4")).unwrap();
        let options = ExportOptions {
            renderer,
            encoder: Encoder::X264,
            ..Default::default()
        };
        let none = Cancel::default();
        render::export(&folder, &p, seq, &options, &out, &none, |_| {}).unwrap();
        let mut c = media::ffmpeg();
        c.arg("-i").arg(&out);
        c.args(["-vf", "format=rgb24", "-f", "rawvideo", "pipe:1"]);
        let video = media::output(&mut c).unwrap();
        let pictures: Vec<&[u8]> = video.chunks(320 * 180 * 3).collect();
        assert_eq!(pictures.len(), 90);
        for (n, picture) in pictures.iter().enumerate() {
            let clip = &seq.tracks[0].clips[n / 15];
            let local = (n % 15) as f64 * 1000.0 / 30.0;
            let map = Mapping::new(&p, seq, clip, local);
            let at = layers_at(seq, clip.start_ms + local as Ms)[0].source_ms as f64;
            let [x, y, width, height] = p.assets[0].hidden_at(at).next().unwrap();
            // The difference between red and blue changes from one square to the next.
            let spread = |points: &mut dyn Iterator<Item = (f64, f64)>| {
                let colors = points.filter_map(|(u, v)| {
                    if !(clip.transform.crop_left + 0.02..0.98).contains(&u) {
                        return None;
                    }
                    let (x, y) = map.on_canvas(u, v);
                    let at = |v: f64, size: f64| ((v + 0.5) * size).floor();
                    let (x, y) = (at(x, 320.0), at(y, 180.0));
                    if !(2.0..318.0).contains(&x) || !(2.0..178.0).contains(&y) {
                        return None;
                    }
                    let i = (y as usize * 320 + x as usize) * 3;
                    Some(picture[i] as i32 - picture[i + 2] as i32)
                });
                let colors: Vec<i32> = colors.collect();
                let least = colors.iter().min().copied().unwrap_or_default();
                (colors.len(), colors.iter().max().map_or(0, |m| m - least))
            };
            let around = |reach: f64| {
                let steps = (0..400).map(|i| (i % 20, i / 20));
                let part = move |i: i32| (i as f64 / 19.0 - 0.5) * reach;
                steps.map(move |(i, j)| (x + part(i) * width, y + part(j) * height))
            };
            let what = format!("{renderer:?}, picture {n}");
            let (points, inside) = spread(&mut around(0.5));
            assert!(points > 0 && inside < 130, "{what}: {inside} of {points}");
            let far =
                |(u, v): &(f64, f64)| ((u - x) / width * 2.0).hypot((v - y) / height * 2.0) > 1.05;
            let (points, outside) = spread(&mut around(1.8).filter(far));
            assert!(points > 0 && outside > 380, "{what}: {outside} of {points}");
        }
    }
}

/// Only the part of a picture that can be seen is enlarged. A mask that hides nothing turns that
/// off, and the video has to look the same.
#[test]
fn what_is_outside_the_canvas_can_be_left_out() {
    let (_dir, folder, mut p) = project();
    (p.sequences[0].width, p.sequences[0].height) = (180, 320);
    let source = "testsrc2=s=640x360:r=30:d=2,gblur=sigma=1";
    let args = ["-f", "lavfi", "-i", source, "-pix_fmt", "yuv420p"];
    ffmpeg(&args, &folder.root().join("wide.mp4"));
    folder.rescan(&mut p).unwrap();
    let asset = p.assets[0].id.clone();
    let key = |property, at_ms, value| Keyframe {
        property,
        at_ms,
        value,
        easing: Easing::Linear,
    };
    let moving = |kind| {
        Some(Transition {
            kind,
            duration_ms: 300,
        })
    };
    let changes: [fn(&mut Clip); 5] = [
        |c| (c.transform.x, c.transform.flip_h) = (0.3, true),
        |c| (c.transform.rotation, c.transform.scale) = (20.0, 1.3),
        |c| (c.effects.blur, c.transform.scale) = (12.0, 1.1),
        |c| (c.effects.vignette, c.transform.y) = (0.6, 0.1),
        |_| {},
    ];
    let mut masked = p.clone();
    for (i, change) in changes.into_iter().enumerate() {
        let mut clip = media_clip(&asset, i as Ms * 700, 700, 500, 1.0);
        if let ClipContent::Media(m) = &mut clip.content {
            m.fit = Fit::Cover;
        }
        change(&mut clip);
        if i == 3 {
            clip.keyframes = vec![
                key(KeyframeProperty::Scale, 0, 1.5),
                key(KeyframeProperty::Scale, 700, 1.0),
                key(KeyframeProperty::X, 0, 0.0),
                key(KeyframeProperty::X, 700, 0.5),
            ];
        } else if i == 4 {
            clip.transition = moving(TransitionKind::SlideLeft);
            clip.exit = moving(TransitionKind::SlideUp);
        }
        add(&mut p, 0, clip.clone());
        clip.mask = Some(Mask {
            width: 3.0,
            height: 3.0,
            ..Default::default()
        });
        add(&mut masked, 0, clip);
    }
    let pixels = |p: &Project| {
        let file = export(&folder, p);
        let mut c = media::ffmpeg();
        c.arg("-i").arg(file);
        c.args(["-vf", "scale=60:-1:flags=area,format=rgb24"]);
        c.args(["-f", "rawvideo", "pipe:1"]);
        media::output(&mut c).unwrap()
    };
    let (some, all) = (pixels(&p), pixels(&masked));
    assert_eq!(some.len(), all.len());
    let size = some.len() / 105;
    for (n, (a, b)) in some.chunks(size).zip(all.chunks(size)).enumerate() {
        let differences = || a.iter().zip(b).map(|(a, b)| a.abs_diff(*b) as f64);
        let worst = differences().fold(0.0, f64::max);
        let mean = differences().sum::<f64>() / size as f64;
        // Rotating and zooming round to whole pixels, which depends on the size. The first clip
        // does neither, so it must not move at all.
        let limit = if n < 21 { 1.0 } else { 3.0 };
        assert!(worst < 100.0 && mean < limit, "frame {n}: {worst}, {mean}");
    }
}

/// Compares the exported picture with `layers_at` at many points, for every way to enter and leave.
#[test]
fn preview_and_export_agree_on_transitions() {
    use TransitionKind::*;
    let kinds = [
        Fade, SlideLeft, SlideRight, SlideUp, SlideDown, Zoom, WipeLeft, WipeRight, WipeUp,
        WipeDown, Circle, Spin, Pop,
    ];
    let (_dir, folder, mut p) = project();
    let (w, h) = (120.0, 80.0);
    let mut clip = rect(100, 1000, "#ffffff", w, h);
    clip.transform.flip_h = true;
    clip.keyframes = [(0, 1.0), (600, 0.4)]
        .map(|(at_ms, value)| Keyframe {
            property: KeyframeProperty::Opacity,
            at_ms,
            value,
            easing: Easing::Back,
        })
        .to_vec();
    add(&mut p, 0, clip);
    let clip_id = p.sequences[0].tracks[0].clips[0].id.clone();
    for kind in kinds {
        let duration_ms = 400;
        let half = Some(Transition { kind, duration_ms });
        let commands = vec![
            Command::SetTransition {
                clip_id: clip_id.clone(),
                transition: half.clone(),
            },
            Command::SetExit {
                clip_id: clip_id.clone(),
                exit: half,
            },
        ];
        p.apply(&Command::batch("", commands)).unwrap();
        for at in [200, 400, 1000] {
            let picture = frame(&folder, &p, at);
            let layer = &layers_at(&p.sequences[0], at)[0];
            let (sin, cos) = (-layer.rotation).to_radians().sin_cos();
            for (px, py) in (0..320)
                .step_by(9)
                .flat_map(|x| (0..180).step_by(9).map(move |y| (x, y)))
            {
                let dx = px as f64 + 0.5 - 320.0 * (0.5 + layer.x);
                let dy = py as f64 + 0.5 - 180.0 * (0.5 + layer.y);
                // Position inside the clip, before it was scaled, rotated and mirrored.
                let x = -(dx * cos - dy * sin) / layer.scale + w / 2.0;
                let y = (dx * sin + dy * cos) / layer.scale + h / 2.0;
                let [top, right, bottom, left] = layer.covered;
                let mut inside = [
                    x - w * left,
                    w * (1.0 - right) - x,
                    y - h * top,
                    h * (1.0 - bottom) - y,
                ]
                .into_iter()
                .fold(f64::MAX, f64::min);
                if let Some(circle) = layer.circle {
                    let radius = circle * (w / 2.0).hypot(h / 2.0);
                    inside = inside.min(radius - (x - w / 2.0).hypot(y - h / 2.0));
                }
                let distance = inside * layer.scale;
                if distance.abs() < 2.5 {
                    continue;
                }
                let want = if distance > 0.0 {
                    layer.opacity.clamp(0.0, 1.0) * 255.0
                } else {
                    0.0
                };
                let got = rgb(&picture, px, py)[0];
                assert!(
                    (got as f64 - want).abs() < 6.0,
                    "{kind:?} at {at} ms, point {px},{py}: {got}, expected {want:.0}"
                );
            }
        }
    }
}

/// A video that gets brighter with every frame, with a tone from 1.0 to 1.5 s.
fn ramp(folder: &Folder) {
    ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=black:s=320x180:r=30:d=3,format=gray,geq=lum='20+2*N'",
            "-f",
            "lavfi",
            "-i",
            "sine=1000:r=48000:d=3,volume='if(between(t,1,1.5),4,0)':eval=frame",
            "-c:v",
            "libx264",
            "-qp",
            "0",
            "-c:a",
            "pcm_s16le",
        ],
        &folder.root().join("ramp.mkv"),
    );
}

#[test]
fn clips_can_be_reversed_frozen_and_cut_at_silences() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = Workspace::create(dir.path(), "Test", ProjectKind::Horizontal).unwrap();
    ramp(&ws.folder);
    ws.rescan().unwrap();
    let seq = &ws.project().sequences[0];
    let (sequence_id, track_id) = (seq.id.clone(), seq.tracks[0].id.clone());
    ws.apply(Command::UpdateSequence {
        sequence_id,
        name: None,
        width: Some(320),
        height: Some(180),
        fps: None,
        background: None,
    })
    .unwrap();
    let mut clip = media_clip(&ws.project().assets[0].id, 1000, 2000, 500, 1.0);
    clip.id = "c".into();
    ws.apply(Command::AddClip { track_id, clip }).unwrap();
    let start = ws.project().clone();
    let brightness = |ws: &Workspace, at| rgb(&frame(&ws.folder, ws.project(), at), 160, 90)[0];
    let run = |ws: &mut Workspace, name: &str, args: serde_json::Value| {
        rustycut::workspace::call(ws, name, args).map(|_| ())
    };

    run(&mut ws, "reverse", serde_json::json!({"clip_id": "c"})).unwrap();
    // The clip showed source frames 15 to 74, which are now in the opposite order.
    for (at, source) in [(1000, 74), (1500, 59), (2900, 17)] {
        let (got, want) = (brightness(&ws, at), 20 + 2 * source);
        assert!((got - want).abs() <= 2, "{at} ms: {got}, expected {want}");
    }
    let sound = export(&ws.folder, ws.project());
    let loudness = media::rms_windows(&sound, 50, None, &Cancel::default()).unwrap();
    let loud: Vec<usize> = (0..loudness.len()).filter(|i| loudness[*i] > 0.1).collect();
    assert!(
        (39..=41).contains(&loud[0]) && (48..=50).contains(loud.last().unwrap()),
        "{loud:?}"
    );
    assert!(ws.folder.root().join("ramp (reversed).mp4").is_file());
    let files = ws.project().assets.len();
    ws.rescan().unwrap();
    assert_eq!(
        ws.project().assets.len(),
        files,
        "the new file is known already"
    );
    ws.undo().unwrap();
    assert_eq!(ws.project().sequences, start.sequences);

    let freeze = serde_json::json!({"clip_id": "c", "at_ms": 2000, "duration_ms": 700});
    run(&mut ws, "freeze_frame", freeze).unwrap();
    for (at, source) in [(1900, 42), (2000, 45), (2600, 45), (2800, 48)] {
        let (got, want) = (brightness(&ws, at), 20 + 2 * source);
        assert!((got - want).abs() <= 2, "{at} ms: {got}, expected {want}");
    }
    ws.undo().unwrap();

    // The last picture of the file, where nothing comes after it.
    let trim = |start_ms, duration_ms| Command::TrimClip {
        clip_id: "c".into(),
        start_ms,
        duration_ms,
    };
    ws.apply(trim(1000, 2500)).unwrap();
    let end = serde_json::json!({"clip_id": "c", "at_ms": 3490});
    run(&mut ws, "freeze_frame", end).unwrap();
    let got = brightness(&ws, 4000);
    assert!((got - (20 + 2 * 89)).abs() <= 2, "{got}");
    ws.undo().unwrap();
    ws.undo().unwrap();

    // A tool can run again after its first result was deleted from the folder.
    run(&mut ws, "reverse", serde_json::json!({"clip_id": "c"})).unwrap();
    ws.undo().unwrap();
    for name in ["ramp (reversed).mp4", "ramp (reversed) (2).mp4"] {
        std::fs::remove_file(ws.folder.root().join(name)).unwrap();
    }
    run(&mut ws, "reverse", serde_json::json!({"clip_id": "c"})).unwrap();
    ws.undo().unwrap();

    let title = Clip::new(3000, 500, ClipContent::Text(TextProps::default()));
    let track_id = ws.project().sequences[0].tracks[1].id.clone();
    let add = Command::AddClip {
        track_id,
        clip: title,
    };
    ws.apply(add).unwrap();
    let options = serde_json::json!({"clip_id": "c", "padding_ms": 0, "min_silence_ms": 200});
    run(&mut ws, "remove_silences", options).unwrap();
    let tracks = &ws.project().sequences[0].tracks;
    let clips = &tracks[0].clips;
    assert_eq!(tracks[1].clips[0].start_ms, clips[0].end_ms());
    assert_eq!(clips.len(), 1);
    assert_eq!((clips[0].id.as_str(), clips[0].start_ms), ("c", 1000));
    // At least 100 ms stay on both sides, whatever is asked for.
    assert!(
        (650..=800).contains(&clips[0].duration_ms),
        "{}",
        clips[0].duration_ms
    );
    ws.undo().unwrap();
    ws.undo().unwrap();

    for tool in [
        "remove_noise",
        "enhance_voice",
        "normalize_sound",
        "stabilize",
        "detach_audio",
        "blur_background",
    ] {
        run(&mut ws, tool, serde_json::json!({"clip_id": "c"}))
            .unwrap_or_else(|e| panic!("{tool}: {e}"));
        frame(&ws.folder, ws.project(), 1500);
        ws.undo().unwrap();
    }
    assert!(run(&mut ws, "split_scenes", serde_json::json!({"clip_id": "c"})).is_err());
}

/// Tools that calculate a new file must not make a hidden face visible again.
#[test]
fn what_is_hidden_stays_hidden_in_new_files() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = Workspace::create(dir.path(), "Test", ProjectKind::Horizontal).unwrap();
    ramp(&ws.folder);
    ws.rescan().unwrap();
    let asset_id = ws.project().assets[0].id.clone();
    let mut clip = media_clip(&asset_id, 1000, 2000, 500, 1.0);
    clip.id = "c".into();
    let track_id = ws.project().sequences[0].tracks[0].id.clone();
    ws.apply(Command::AddClip { track_id, clip }).unwrap();
    let area = |path| HiddenArea {
        id: String::new(),
        name: "Face".into(),
        path,
    };
    let moving = vec![[800, 1000, 5000, 500, 900], [2800, 9000, 3000, 500, 900]];
    let areas = vec![area(moving), area(vec![[0, 2000, 2000, 300, 300]])];
    ws.apply(Command::SetHidden { asset_id, areas }).unwrap();
    let hidden = |ws: &Workspace, at: Ms| -> Vec<[i32; 4]> {
        let p = ws.project();
        let layer = &layers_at(&p.sequences[0], at)[0];
        let clip = p.find_clip(&layer.clip_id).unwrap().2;
        let asset = p.asset(&clip.media().unwrap().asset_id).unwrap();
        let areas = asset.hidden_at(layer.source_ms as f64);
        areas
            .map(|a| a.map(|v| (v * 1000.0).round() as i32))
            .collect()
    };
    let near = |a: &[[i32; 4]], b: &[[i32; 4]]| {
        let pairs = || a.iter().flatten().zip(b.iter().flatten());
        a.len() == b.len() && pairs().all(|(a, b)| (a - b).abs() <= 1)
    };
    let before: Vec<_> = (1000..3000)
        .step_by(100)
        .map(|at| hidden(&ws, at))
        .collect();
    assert_eq!((before[2].len(), before[10].len()), (1, 2));

    for tool in ["reverse", "normalize_sound"] {
        rustycut::workspace::call(&mut ws, tool, serde_json::json!({"clip_id": "c"})).unwrap();
        for (i, before) in before.iter().enumerate() {
            let at = 1000 + 100 * i as Ms;
            // The first picture is now the last one, which began 33 ms before the end.
            let at = if tool == "reverse" { 3967 - at } else { at };
            let now = hidden(&ws, at);
            assert!(near(&now, before), "{tool} at {at}: {now:?}, {before:?}");
        }
        ws.undo().unwrap();
    }
    let freeze = serde_json::json!({"clip_id": "c", "at_ms": 2000, "duration_ms": 700});
    rustycut::workspace::call(&mut ws, "freeze_frame", freeze).unwrap();
    assert!(near(&hidden(&ws, 2600), &before[10]));
    ws.undo().unwrap();
    // This one would have to know how the picture moves.
    let steady = serde_json::json!({"clip_id": "c"});
    let refused = rustycut::workspace::call(&mut ws, "stabilize", steady);
    assert!(refused.err().unwrap().to_string().contains("hidden"));
}

/// Three shots: one person walks and another one stands at x 1060, nobody, and one person at x 600.
fn people(folder: &Folder) {
    let face = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/face.jpg");
    let graph = "[1:v]drawbox=color=white:t=fill:enable='between(t,3,3.99)',drawbox=color=navy:t=fill:enable='gte(t,4)'[bg];\
                 [0:v]split=3[a][b][c];\
                 [bg][a]overlay=x=60+100*t:y=80:enable='lt(t,2.99)'[d];\
                 [d][b]overlay=x=960:y=200:enable='lt(t,2.99)'[e];\
                 [e][c]overlay=x=500:y=300:enable='gte(t,4)'";
    ffmpeg(
        &[
            "-loop",
            "1",
            "-framerate",
            "30",
            "-i",
            face,
            "-f",
            "lavfi",
            "-i",
            "color=gray:s=1280x720:r=30",
            "-filter_complex",
            graph,
            "-t",
            "6",
            "-pix_fmt",
            "yuv420p",
        ],
        &folder.root().join("people.mp4"),
    );
}

/// How much neighbouring pixels differ in a part of a picture.
fn detail(picture: &Pixmap, x: std::ops::Range<u32>, y: std::ops::Range<u32>) -> f64 {
    let count = (x.len() * y.len()) as f64;
    let pairs = y.flat_map(|y| x.clone().map(move |x| (x, y)));
    let differ = pairs.map(|(x, y)| (rgb(picture, x, y)[1] - rgb(picture, x + 1, y)[1]).abs());
    differ.sum::<i32>() as f64 / count
}

#[test]
fn faces_stay_hidden_whatever_happens_to_a_clip() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = Workspace::create(dir.path(), "Test", ProjectKind::Horizontal).unwrap();
    people(&ws.folder);
    let photo = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/face.jpg");
    std::fs::copy(photo, ws.folder.root().join("photo.jpg")).unwrap();
    ws.rescan().unwrap();
    let of = |ws: &Workspace, name: &str| {
        let mut assets = ws.project().assets.iter();
        assets.find(|a| a.name == name).unwrap().clone()
    };
    let track_id = ws.project().sequences[0].tracks[0].id.clone();
    for (id, file, start, length) in [("c", "people.mp4", 0, 6000), ("p", "photo.jpg", 7000, 1000)]
    {
        let mut clip = media_clip(&of(&ws, file).id, start, length, 0, 1.0);
        clip.id = id.into();
        let track_id = track_id.clone();
        ws.apply(Command::AddClip { track_id, clip }).unwrap();
    }
    let run = |ws: &mut Workspace, name: &str, args: serde_json::Value| {
        rustycut::workspace::call(ws, name, args).map(|_| ())
    };
    let looks = |ws: &Workspace, at| frame(&ws.folder, ws.project(), at);
    // The faces in the first and in the last shot, in a picture with a width of 320.
    let left = |p: &Pixmap| detail(p, 55..80, 32..60);
    let right = |p: &Pixmap| detail(p, 253..278, 62..90);
    let last = |p: &Pixmap| detail(p, 138..163, 87..115);
    let (first_before, last_before) = (looks(&ws, 1000), looks(&ws, 5000));

    let which = serde_json::json!({"clip_id": "c", "which": "left"});
    run(&mut ws, "hide_faces", which).unwrap();
    let now = looks(&ws, 1000);
    assert!(left(&now) < left(&first_before) / 4.0);
    assert!((right(&now) - right(&first_before)).abs() < 0.2);
    // Alone in the last shot.
    assert!(last(&looks(&ws, 5000)) < last(&last_before) / 4.0);

    run(&mut ws, "hide_faces", serde_json::json!({"clip_id": "c"})).unwrap();
    let areas = of(&ws, "people.mp4").hidden_areas;
    let names: Vec<&str> = areas.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, ["Face", "Face 2", "Face 3"], "{areas:?}");
    assert!(areas.iter().all(|a| a.path.len() < 12), "{areas:?}");
    assert_eq!(of(&ws, "people.mp4").hidden_at(3500.0).count(), 0);
    let again = run(&mut ws, "hide_faces", serde_json::json!({"clip_id": "c"}));
    assert!(again.unwrap_err().to_string().contains("already"));
    run(&mut ws, "hide_faces", serde_json::json!({"clip_id": "p"})).unwrap();
    assert_eq!(of(&ws, "photo.jpg").hidden_areas[0].path.len(), 1);

    // Nobody can be found in what comes out, also when the clip is zoomed, turned round and cut.
    run(&mut ws, "reverse", serde_json::json!({"clip_id": "c"})).unwrap();
    let patch =
        serde_json::json!({"clip_id": "c", "patch": {"scale": 1.4, "x": 0.1, "flip_h": true}});
    run(&mut ws, "set_transform", patch).unwrap();
    run(
        &mut ws,
        "split_clip",
        serde_json::json!({"clip_id": "c", "at_ms": 3700}),
    )
    .unwrap();
    let made = export(&ws.folder, ws.project());
    std::fs::copy(made, ws.folder.root().join("made.mp4")).unwrap();
    ws.rescan().unwrap();
    let mut clip = media_clip(&of(&ws, "made.mp4").id, 20_000, 1000, 0, 1.0);
    clip.id = "m".into();
    ws.apply(Command::AddClip { track_id, clip }).unwrap();
    let found = run(&mut ws, "hide_faces", serde_json::json!({"clip_id": "m"}));
    let areas = of(&ws, "made.mp4").hidden_areas;
    assert!(
        found.unwrap_err().to_string().contains("no faces"),
        "{areas:?}"
    );

    run(&mut ws, "show_hidden", serde_json::json!({"clip_id": "p"})).unwrap();
    assert!(of(&ws, "photo.jpg").hidden_areas.is_empty());
    assert!(run(&mut ws, "show_hidden", serde_json::json!({"clip_id": "p"})).is_err());
}

#[test]
fn a_chosen_thing_stays_hidden_while_it_moves() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = Workspace::create(dir.path(), "Test", ProjectKind::Horizontal).unwrap();
    people(&ws.folder);
    ws.rescan().unwrap();
    let asset_id = ws.project().assets[0].id.clone();
    let track_id = ws.project().sequences[0].tracks[0].id.clone();
    // The clip begins in the middle of the shot and is zoomed.
    let mut clip = media_clip(&asset_id, 500, 1000, 1000, 1.0);
    clip.id = "c".into();
    clip.transform.scale = 2.0;
    clip.transform.x = 0.5;
    ws.apply(Command::AddClip { track_id, clip }).unwrap();
    // The walking face is at x 310 and y 180 of 1280 x 720 after 1.5 seconds.
    let (x, y) = (
        0.5 + (310.0 / 1280.0 - 0.5) * 2.0,
        (180.0 / 720.0 - 0.5) * 2.0,
    );
    let object = serde_json::json!({
        "clip_id": "c", "at_ms": 1000, "x": x, "y": y, "width": 0.2, "height": 0.4
    });
    rustycut::workspace::call(&mut ws, "hide_object", object).unwrap();
    let asset = &ws.project().assets[0];
    // Also in the parts of the shot that the clip does not show, but not in the next one.
    for ms in [0, 500, 1500, 2500, 2950] {
        let at: Vec<_> = asset.hidden_at(ms as f64).collect();
        let [x, y, w, _] = at[0];
        let want = (160.0 + 0.1 * ms as f64) / 1280.0;
        assert!(
            (x - want).abs() < 0.012 && (y - 0.25).abs() < 0.02,
            "{ms}: {at:?}, {want}"
        );
        assert!((0.14..0.2).contains(&w), "{ms}: {at:?}");
    }
    assert_eq!(asset.hidden_at(3200.0).count(), 0);
}

#[test]
fn a_vertical_version_shows_the_people_and_keeps_texts_inside() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = Workspace::create(dir.path(), "Test", ProjectKind::Horizontal).unwrap();
    people(&ws.folder);
    let sky = ws.folder.root().join("sky.mp4");
    ffmpeg(&["-f", "lavfi", "-i", "testsrc2=s=1280x720:r=30:d=2"], &sky);
    ws.rescan().unwrap();
    let id = |name: &str| {
        let mut assets = ws.project().assets.iter();
        assets.find(|a| a.name == name).unwrap().id.clone()
    };
    let (people, sky) = (id("people.mp4"), id("sky.mp4"));
    let tracks: Vec<String> = ws.project().sequences[0]
        .tracks
        .iter()
        .map(|t| t.id.clone())
        .collect();
    let mut title = Clip::new(
        0,
        2000,
        ClipContent::Text(TextProps {
            text: "A long title that goes over the whole width".into(),
            size: 80.0,
            ..Default::default()
        }),
    );
    title.transform.y = -0.42;
    let mut logo = rect(2000, 2000, "#ff0000", 300.0, 100.0);
    logo.transform.x = -0.4;
    for (track, clip) in [
        // Only the last shot, then only the one without anybody, then another file.
        (0, media_clip(&people, 0, 1500, 4200, 1.0)),
        (0, media_clip(&people, 1500, 500, 3200, 1.0)),
        (0, media_clip(&sky, 2000, 2000, 0, 1.0)),
        (1, title),
        (1, logo),
    ] {
        let track_id = tracks[track].clone();
        ws.apply(Command::AddClip { track_id, clip }).unwrap();
    }
    let lock = serde_json::json!({"track_id": tracks[0], "locked": true});
    rustycut::workspace::call(&mut ws, "update_track", lock).unwrap();
    let before = ws.project().sequences[0].clone();
    let made = rustycut::workspace::call(&mut ws, "make_vertical", serde_json::json!({}));
    let Ok(rustycut::workspace::ToolOutput::Json(made)) = made else {
        unreachable!()
    };
    let p = ws.project();
    assert_eq!(made["new_sequence_id"], p.sequences[1].id);
    assert_eq!((p.sequences.len(), &p.sequences[0]), (2, &before));
    let new = &p.sequences[1];
    assert_eq!((new.width, new.height), (1080, 1920));
    let names: Vec<&str> = new.tracks.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["Background", "Video", "Overlay", "Audio"]);
    let video = &new.tracks[1];
    assert!(video.locked);
    // The face is at 600 of 1280. The picture stays there when it is gone for a moment.
    let want = (0.5 - 600.0 / 1280.0) * 1920.0 * 1280.0 / 720.0 / 1080.0;
    for clip in &video.clips[..2] {
        let x = clip.keyframes[0].value;
        assert_eq!(
            (clip.media().unwrap().fit, clip.keyframes.len()),
            (Fit::Cover, 1)
        );
        assert!((x - want).abs() < 0.03, "{x}, expected {want}");
    }
    assert_eq!(video.clips[2].media().unwrap().fit, Fit::Contain);
    assert_eq!(new.tracks[0].clips.len(), 1);
    let [title, logo] = &new.tracks[2].clips[..] else {
        unreachable!()
    };
    let size = |clip| rustycut::evaluate::natural_size(p, new, clip);
    let ClipContent::Text(text) = &title.content else {
        unreachable!()
    };
    assert!(text.text.contains('\n') && text.size == 80.0, "{text:?}");
    assert!(size(title).0 <= 1080.0);
    let top = title.transform.y * 1920.0 - size(title).1 / 2.0;
    assert!((-960.0..-900.0).contains(&top), "{top}");
    let edge = logo.transform.x * 1080.0 - size(logo).0 * logo.transform.scale / 2.0;
    assert!((-540.0..-480.0).contains(&edge), "{edge}");
    let refused = serde_json::json!({"sequence_id": new.id});
    assert!(rustycut::workspace::call(&mut ws, "make_vertical", refused).is_err());
}

/// Somebody plays for eight seconds, with a camera at x 40 to 360 and y 500 to 680 of 1280 x 720. After
/// that the camera fills the picture.
fn stream(folder: &Folder) {
    let face = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/face.jpg");
    let graph = "[1:v]scroll=h=0.013:v=0.007,drawbox=x=40:y=500:w=320:h=180:color=navy:t=fill,\
                 drawbox=color=navy:t=fill:enable='gte(t,8)'[game];\
                 [0:v]split[a][b];[a]scale=130:-2[a];[b]scale=400:-2[b];\
                 [game][a]overlay=x=140:y=520:enable='lt(t,8)'[c];\
                 [c][b]overlay=x=700:y=150:enable='gte(t,8)'[out]";
    ffmpeg(
        &[
            "-loop",
            "1",
            "-framerate",
            "30",
            "-i",
            face,
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=1280x720:r=30",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=300",
            "-filter_complex",
            graph,
            "-map",
            "[out]",
            "-map",
            "2:a",
            "-t",
            "16",
            "-pix_fmt",
            "yuv420p",
        ],
        &folder.root().join("stream.mp4"),
    );
}

fn assert_facecam(facecam: Option<Facecam>) {
    let facecam = facecam.unwrap();
    assert_eq!(facecam.found_by, FoundBy::Edges);
    let expected = [40.0 / 1280.0, 500.0 / 720.0, 360.0 / 1280.0, 680.0 / 720.0];
    for (found, expected) in facecam.edges().into_iter().zip(expected) {
        assert!((found - expected).abs() < 0.008, "{facecam:?}");
    }
}

#[test]
fn a_facecam_is_found_and_put_above_or_below_the_game() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = Workspace::create(dir.path(), "Test", ProjectKind::Horizontal).unwrap();
    stream(&ws.folder);
    ws.rescan().unwrap();
    let asset_id = ws.project().assets[0].id.clone();
    let track_id = ws.project().sequences[0].tracks[0].id.clone();
    for (start, source) in [(0, 1000), (3000, 10_000)] {
        let clip = media_clip(&asset_id, start, 3000, source, 1.0);
        let track_id = track_id.clone();
        ws.apply(Command::AddClip { track_id, clip }).unwrap();
    }
    let before = ws.project().clone();
    let run = |ws: &mut Workspace, name: &str, args: serde_json::Value| {
        rustycut::workspace::call(ws, name, args).map(|_| ())
    };
    let bottom = serde_json::json!({"facecam": "bottom"});
    run(&mut ws, "make_vertical", bottom).unwrap();
    assert_facecam(ws.project().assets[0].facecam);
    let id = ws.project().sequences[1].id.clone();
    let seq = |ws: &Workspace| ws.project().sequence(&id).unwrap().clone();
    let cameras = |ws: &Workspace| {
        let tracks = seq(ws).tracks.into_iter();
        let tracks = tracks.filter(|t| t.name == facecam::TRACK);
        tracks.flat_map(|t| t.clips).collect::<Vec<_>>()
    };
    // Only the first clip shows a game. The other one follows the person.
    let [camera] = &cameras(&ws)[..] else {
        panic!("{:?}", seq(&ws))
    };
    assert_eq!((camera.start_ms, camera.end_ms()), (0, 3000));
    let video = seq(&ws).tracks.into_iter().find(|t| t.name == "Video");
    let x = &video.unwrap().clips[1].keyframes[0];
    assert!(x.property == KeyframeProperty::X && x.value < -0.3, "{x:?}");

    // The colours at the left edge, close to the top and to the bottom.
    let ends = |ws: &Workspace, at: Ms| {
        let out = ws.folder.root().join("frame.png.tmp");
        render::frame(&ws.folder, ws.project(), &seq(ws), at, 320, &out).unwrap();
        let picture = Pixmap::decode_png(&std::fs::read(out).unwrap()).unwrap();
        let navy = |y| close(rgb(&picture, 4, y), [0, 0, 128], 24);
        (navy(8), navy(picture.height() - 8))
    };
    assert_eq!(ends(&ws, 1000), (false, true));
    assert_eq!(ends(&ws, 4000), (true, true));
    // Everything was one step.
    assert!(ws.undo().unwrap());
    assert_eq!(ws.project().sequences, before.sequences);
    assert_eq!(ws.project().assets, before.assets);
    assert!(ws.redo().unwrap());

    let top = serde_json::json!({"sequence_id": id, "place": "top"});
    run(&mut ws, "place_facecam", top).unwrap();
    assert_eq!(ends(&ws, 1000), (true, false));
    assert_eq!(cameras(&ws).len(), 1);

    // A smaller part of the camera, chosen by hand.
    let area = serde_json::json!({"asset_id": asset_id, "area": [0.1, 0.72, 0.22, 0.92]});
    run(&mut ws, "mark_facecam", area).unwrap();
    let facecam = ws.project().assets[0].facecam.unwrap();
    assert_eq!(facecam.found_by, FoundBy::Hand);
    let crop = cameras(&ws)[0].transform.crop_left;
    assert!((crop - 0.1).abs() < 0.02, "{crop}");
    let wrong = serde_json::json!({"asset_id": asset_id, "area": [0.5, 0.1, 0.4, 0.3]});
    assert!(run(&mut ws, "mark_facecam", wrong).is_err());
    let again = serde_json::json!({"asset_id": asset_id});
    run(&mut ws, "mark_facecam", again).unwrap();
    assert_facecam(ws.project().assets[0].facecam);

    let none = serde_json::json!({"sequence_id": id, "place": "none"});
    run(&mut ws, "place_facecam", none).unwrap();
    assert!(cameras(&ws).is_empty());
    let main = serde_json::json!({"place": "top"});
    let refused = run(&mut ws, "place_facecam", main).unwrap_err();
    assert!(refused.to_string().contains("vertical"), "{refused}");
}

#[test]
fn a_clip_is_cut_where_the_camera_fills_the_picture() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = Workspace::create(dir.path(), "Test", ProjectKind::Horizontal).unwrap();
    stream(&ws.folder);
    ws.rescan().unwrap();
    let asset_id = ws.project().assets[0].id.clone();
    let track_id = ws.project().sequences[0].tracks[0].id.clone();
    let clip = media_clip(&asset_id, 0, 7500, 1000, 2.0);
    ws.apply(Command::AddClip { track_id, clip }).unwrap();
    let before = ws.project().clone();
    let parts = |ws: &Workspace, track: &str| {
        let seq = &ws.project().sequences[1];
        let tracks = seq.tracks.iter().filter(|t| t.name == track);
        let clips = tracks.flat_map(|t| &t.clips);
        clips
            .map(|c| (c.start_ms, c.end_ms(), c.media().unwrap().source_in_ms))
            .collect::<Vec<_>>()
    };
    let args = serde_json::json!({"facecam": "top"});
    rustycut::workspace::call(&mut ws, "make_vertical", args).unwrap();
    // The camera fills the picture from 8000 ms on, which is 3500 ms at twice the speed.
    assert_eq!(parts(&ws, "Video"), [(0, 3500, 1000), (3500, 7500, 8000)]);
    assert_eq!(parts(&ws, facecam::TRACK), [(0, 3500, 1000)]);
    let video = ws.project().sequences[1].tracks.iter();
    let video = video.clone().find(|t| t.name == "Video").unwrap();
    let x = &video.clips[1].keyframes[0];
    assert!(x.property == KeyframeProperty::X && x.value < -0.3, "{x:?}");
    assert!(ws.undo().unwrap());
    assert_eq!(ws.project(), &before);

    // The same for a vertical version that is there already.
    rustycut::workspace::call(&mut ws, "make_vertical", serde_json::json!({})).unwrap();
    assert_eq!(parts(&ws, "Video").len(), 1);
    let id = ws.project().sequences[1].id.clone();
    let args = serde_json::json!({"sequence_id": id, "place": "bottom"});
    rustycut::workspace::call(&mut ws, "place_facecam", args).unwrap();
    assert_eq!(parts(&ws, "Video"), [(0, 3500, 1000), (3500, 7500, 8000)]);
    assert_eq!(parts(&ws, facecam::TRACK), [(0, 3500, 1000)]);
}

#[test]
fn a_video_without_a_facecam_is_not_divided() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = Workspace::create(dir.path(), "Test", ProjectKind::Horizontal).unwrap();
    let face = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/face.jpg");
    ffmpeg(
        &[
            "-loop",
            "1",
            "-i",
            face,
            "-t",
            "6",
            "-vf",
            "scale=-2:720,pad=1280:720:(ow-iw)/2:0:navy,format=yuv420p",
        ],
        &ws.folder.root().join("person.mp4"),
    );
    ws.rescan().unwrap();
    let asset_id = ws.project().assets[0].id.clone();
    let track_id = ws.project().sequences[0].tracks[0].id.clone();
    let clip = media_clip(&asset_id, 0, 6000, 0, 1.0);
    ws.apply(Command::AddClip { track_id, clip }).unwrap();
    let before = ws.project().clone();
    for (tool, args) in [
        ("make_vertical", serde_json::json!({"facecam": "top"})),
        ("create_reels", serde_json::json!({"facecam": "top"})),
        ("mark_facecam", serde_json::json!({"asset_id": asset_id})),
    ] {
        let refused = rustycut::workspace::call(&mut ws, tool, args)
            .err()
            .unwrap();
        assert!(refused.to_string().contains("no facecam"), "{refused}");
    }
    assert_eq!(ws.project(), &before);
}

#[test]
fn reels_show_the_facecam_where_there_is_one() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = Workspace::create(dir.path(), "Test", ProjectKind::Horizontal).unwrap();
    stream(&ws.folder);
    ws.rescan().unwrap();
    let options = serde_json::json!({
        "facecam": "top", "count": 2, "min_ms": 5000, "max_ms": 7000, "captions": false,
        "judge_content": false
    });
    let made = rustycut::workspace::call(&mut ws, "create_reels", options);
    let rustycut::workspace::ToolOutput::Json(made) = made.unwrap() else {
        unreachable!()
    };
    assert_facecam(ws.project().assets[0].facecam);
    let reels = &ws.project().sequences[1..];
    assert!(!reels.is_empty());
    for (reel, told) in reels.iter().zip(made["reels"].as_array().unwrap()) {
        let cameras: Vec<_> = (reel.tracks.iter())
            .filter(|t| t.name == facecam::TRACK)
            .flat_map(|t| &t.clips)
            .map(|c| (c.start_ms, c.end_ms()))
            .collect();
        let main = &reel.tracks[0].clips;
        // One picture where the camera fills it.
        let expected: Vec<_> = (main.iter())
            .filter(|c| c.media().unwrap().source_in_ms < 8000)
            .map(|c| (c.start_ms, c.end_ms()))
            .collect();
        assert_eq!(cameras, expected, "{told}");
        for clip in main {
            let from = clip.media().unwrap().source_in_ms;
            assert!(from >= 8000 || from + clip.duration_ms <= 8000, "{clip:?}");
        }
    }
    assert!(ws.undo().unwrap());
    assert_eq!(ws.project().sequences.len(), 1);
    assert_eq!(ws.project().assets[0].facecam, None);
}

/// Browsers write recordings while they happen, so the length is not known at the beginning.
#[test]
fn recordings_without_a_length_are_measured() {
    let (_dir, folder, mut p) = project();
    let mut live = media::ffmpeg();
    live.args(["-f", "lavfi", "-i", "sine=300:d=2.5", "-c:a", "libopus"])
        .args(["-f", "webm", "-live", "1", "pipe:1"]);
    let bytes = media::output(&mut live).unwrap();
    std::fs::write(folder.root().join("Voice 1.webm"), bytes).unwrap();
    folder.rescan(&mut p).unwrap();
    assert_eq!(p.assets[0].kind, AssetKind::Audio);
    assert!(
        (p.assets[0].duration_ms - 2500).abs() < 40,
        "{:?}",
        p.assets[0]
    );
}

/// HD video without colour information has to look the same in the preview copy and in the export.
#[test]
fn preview_copies_have_the_colours_of_the_export() {
    let (_dir, folder, mut p) = project();
    ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=0x20c040:s=1280x720:r=30:d=0.5,scale=out_color_matrix=bt709,format=yuv420p,setparams=colorspace=unknown",
            "-c:v",
            "libx264",
        ],
        &folder.root().join("hd.mp4"),
    );
    folder.rescan(&mut p).unwrap();
    let asset = p.assets[0].clone();
    assert!(media::is_untagged_hd(&asset), "{asset:?}");
    let proxy = folder.proxy(&asset, &Cancel::default()).unwrap();
    // Without this, browsers guess how the colours are stored.
    let copy = media::probe(&proxy, "copy.mp4").unwrap();
    assert_eq!((&*copy.color_space, &*copy.transfer), ("bt709", "bt709"));
    add(&mut p, 0, media_clip(&asset.id, 0, 400, 0, 1.0));
    let exported = rgb(&frame(&folder, &p, 0), 160, 90);
    let preview = frame_colors(&proxy)[3];
    let want = [32, 192, 64];
    assert!(
        close(preview, want, 8) && close(exported, want, 8),
        "preview {preview:?}, export {exported:?}"
    );
}

#[test]
fn exports_come_in_other_formats_and_sizes() {
    use rustycut::render::Format;
    let (_dir, folder, mut p) = project();
    ramp(&folder);
    folder.rescan(&mut p).unwrap();
    let clip = media_clip(&p.assets[0].id, 0, 1500, 0, 1.0);
    add(&mut p, 0, clip);
    for (format, size, fps, want) in [
        (Format::Mp4, Some(360), Some(60), (640, 360, 90)),
        (Format::Webm, None, None, (320, 180, 45)),
        (Format::Gif, Some(90), None, (160, 90, 23)),
        (Format::Mp3, None, None, (0, 0, 0)),
        (Format::Wav, None, None, (0, 0, 0)),
    ] {
        let out = folder
            .export_path(&format!("out.{}", format.extension()))
            .unwrap();
        let options = ExportOptions {
            format,
            size,
            fps,
            ..Default::default()
        };
        let none = Cancel::default();
        render::export(&folder, &p, &p.sequences[0], &options, &out, &none, |_| {}).unwrap();
        if format == Format::Gif {
            assert!(std::fs::read(&out).unwrap().starts_with(b"GIF89a"));
            assert_eq!(frame_colors(&out).len(), want.2);
            continue;
        }
        let info = media::probe(&out, "out").unwrap();
        assert_eq!((info.width, info.height), (want.0, want.1), "{format:?}");
        assert!(
            (info.duration_ms - 1500).abs() < 60,
            "{format:?}: {}",
            info.duration_ms
        );
        assert!(info.has_audio);
        if want.2 > 0 {
            assert_eq!(frame_colors(&out).len(), want.2, "{format:?}");
        }
    }
    let peaks = std::fs::read(folder.waveform(&p.assets[0]).unwrap()).unwrap();
    assert_eq!(peaks.len(), 150);
    assert!(
        peaks[25] < 3 && peaks[60] > 60 && peaks[100] < 3,
        "{peaks:?}"
    );
}

/// Undoing it must not take more edits than doing it, or long recordings become too large to send.
#[test]
fn many_silences_are_removed_and_restored_with_few_edits() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = Workspace::create(dir.path(), "Test", ProjectKind::Horizontal).unwrap();
    let sound = "sine=300:d=40,volume='if(lt(mod(t,2),1),4,0)':eval=frame";
    ffmpeg(
        &["-f", "lavfi", "-i", sound],
        &ws.folder.root().join("talk.wav"),
    );
    ws.rescan().unwrap();
    let track_id = ws.project().sequences[0].tracks[2].id.clone();
    let asset = ws.project().assets[0].id.clone();
    for (id, start, duration) in [("a", 500, 40_000), ("after", 41_000, 1000)] {
        let mut clip = media_clip(&asset, start, duration, 0, 1.0);
        clip.id = id.into();
        let track_id = track_id.clone();
        ws.apply(Command::AddClip { track_id, clip }).unwrap();
    }
    let before = ws.project().clone();
    let tool = serde_json::from_str(r#"{"tool":"remove_silences","clip_id":"a","padding_ms":0}"#);
    let (_, command) = ws.clip_tool(&tool.unwrap()).unwrap();
    let mut project = before.clone();
    let undo = project.apply(&command).unwrap();
    let clips = &project.sequences[0].tracks[2].clips;
    assert_eq!(clips.len(), 21);
    assert!(
        clips
            .windows(2)
            .take(19)
            .all(|w| w[0].end_ms() == w[1].start_ms)
    );
    let removed = 40_000 - clips[..20].iter().map(|c| c.duration_ms).sum::<Ms>();
    assert_eq!(clips[20].start_ms, 41_000 - removed);
    let count = |c: &Command| match c {
        Command::Batch { commands, .. } => commands.len(),
        _ => 1,
    };
    assert!(count(&undo) <= count(&command));
    assert!(serde_json::to_string(&undo).unwrap().len() < 60_000);
    project.apply(&undo).unwrap();
    assert_eq!(project, before);
}

#[test]
fn music_gets_quiet_while_somebody_speaks() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = Workspace::create(dir.path(), "Test", ProjectKind::Horizontal).unwrap();
    ramp(&ws.folder);
    ffmpeg(
        &["-f", "lavfi", "-i", "sine=200:d=6"],
        &ws.folder.root().join("music.wav"),
    );
    ws.rescan().unwrap();
    let id = |name: &str| {
        let mut assets = ws.project().assets.iter();
        assets.find(|a| a.name == name).unwrap().id.clone()
    };
    let (voice, music) = (id("ramp.mkv"), id("music.wav"));
    let tracks: Vec<String> = ws.project().sequences[0]
        .tracks
        .iter()
        .map(|t| t.id.clone())
        .collect();
    let mut song = media_clip(&music, 0, 6000, 0, 1.0);
    song.id = "song".into();
    for (track, clip) in [(0, media_clip(&voice, 1000, 3000, 0, 1.0)), (2, song)] {
        let track_id = tracks[track].clone();
        ws.apply(Command::AddClip { track_id, clip }).unwrap();
    }
    let duck = serde_json::json!({"clip_id": "song", "level": 0.25});
    rustycut::workspace::call(&mut ws, "duck_music", duck)
        .ok()
        .unwrap();
    // The voice is audible from 2.0 to 2.5 s.
    let song = ws.project().find_clip("song").unwrap().2;
    let volumes = [500, 2250, 4000].map(|at| evaluate::volume_at(song, at));
    assert_eq!(volumes, [1.0, 0.25, 1.0]);
}

/// FFmpeg only accepts about 90 conditions inside each other.
#[test]
fn a_clip_with_very_many_keyframes_can_be_exported() {
    let (_dir, folder, mut p) = project();
    let mut clip = rect(0, 20_000, "#ff0000", 40.0, 40.0);
    clip.keyframes = (0..480)
        .map(|i| Keyframe {
            property: [KeyframeProperty::X, KeyframeProperty::Opacity][i as usize % 2],
            at_ms: i / 2 * 80,
            value: if i / 2 % 2 == 0 { 0.2 } else { 0.8 } * if i % 2 == 0 { 0.4 } else { 1.0 },
            easing: Easing::Linear,
        })
        .collect();
    add(&mut p, 0, clip);
    for at in [400, 10_000, 19_200] {
        let layer = &layers_at(&p.sequences[0], at)[0];
        let picture = frame(&folder, &p, at);
        let row: Vec<i32> = (0..320).map(|x| rgb(&picture, x, 90)[0]).collect();
        let hits: Vec<usize> = (0..320).filter(|x| row[*x] > 20).collect();
        let center = (hits[0] + hits[hits.len() - 1] + 1) as f64 / 2.0;
        assert!(
            (center - (0.5 + layer.x) * 320.0).abs() < 2.0,
            "{at}: {center}"
        );
        let brightness = row[center as usize] as f64 / 255.0;
        assert!(
            (brightness - layer.opacity).abs() < 0.03,
            "{at}: {brightness}"
        );
    }
}

#[test]
fn volume_follows_its_keyframes() {
    let (_dir, folder, mut p) = project();
    ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "sine=1000:r=48000:d=3",
            "-c:a",
            "pcm_s16le",
        ],
        &folder.root().join("tone.wav"),
    );
    folder.rescan(&mut p).unwrap();
    let mut tone = media_clip(&p.assets[0].id, 500, 2000, 0, 1.0);
    tone.keyframes = [(500, 0.0), (1500, 1.0)]
        .map(|(at_ms, value)| Keyframe {
            property: KeyframeProperty::Volume,
            at_ms,
            value,
            easing: Easing::Linear,
        })
        .to_vec();
    let clip = tone.clone();
    add(&mut p, 2, tone);
    let loudness = media::rms_windows(&export(&folder, &p), 50, None, &Cancel::default()).unwrap();
    let full = loudness[45];
    for at in [900, 1250, 1500, 1750, 2100] {
        let got = loudness[at as usize / 50] / full;
        let want = evaluate::volume_at(&clip, at + 25 - 500) as f32;
        assert!((got - want).abs() < 0.04, "{at} ms: {got}, expected {want}");
    }
}

#[test]
fn effects_follow_the_css_filter_formulas() {
    let (_dir, folder, mut p) = project();
    add(&mut p, 0, rect(0, 1000, "#c86432", 320.0, 180.0));
    let id = p.sequences[0].tracks[0].clips[0].id.clone();
    let cases: [(EffectsPatch, [i32; 3]); 4] = [
        (
            EffectsPatch {
                brightness: Some(0.5),
                ..Default::default()
            },
            [100, 50, 25],
        ),
        (
            EffectsPatch {
                contrast: Some(0.5),
                ..Default::default()
            },
            [164, 114, 89],
        ),
        (
            EffectsPatch {
                saturation: Some(0.0),
                ..Default::default()
            },
            [118, 118, 118],
        ),
        (
            EffectsPatch {
                hue: Some(180.0),
                ..Default::default()
            },
            [35, 135, 185],
        ),
    ];
    for (patch, want) in cases {
        let undo = p
            .apply(&Command::SetEffects {
                clip_id: id.clone(),
                patch: patch.clone(),
            })
            .unwrap();
        let got = rgb(&frame(&folder, &p, 100), 160, 90);
        assert!(close(got, want, 4), "{patch:?}: {got:?}, expected {want:?}");
        p.apply(&undo).unwrap();
    }
}

/// Writes a look that swaps colours and changes their brightness, and returns its id.
fn add_look(folder: &Folder, p: &mut Project) -> (String, Lut) {
    let lut = Lut::from_fn(17, |[r, g, b]| [b * b, r, 1.0 - g * 0.6]);
    std::fs::write(folder.root().join("My look.CUBE"), lut.text()).unwrap();
    folder.rescan(p).unwrap();
    let asset = p.assets.iter().find(|a| a.kind == AssetKind::Lut).unwrap();
    assert_eq!(asset.name, "My look.CUBE");
    (asset.id.clone(), lut)
}

/// The export has to do the same with colours as `Grade`, which the preview uses.
#[test]
fn colours_change_as_calculated() {
    let (_dir, folder, mut p) = project();
    let colors = ["#c86432", "#1e2850", "#f0e6d2", "#5ab43c", "#808080"];
    for (i, color) in colors.iter().enumerate() {
        let mut patch = rect(0, 1000, color, 60.0, 180.0);
        patch.transform.x = (i as f64 - 2.0) * 0.2;
        p.sequences[0]
            .tracks
            .insert(0, Track::new("Patch", TrackKind::Visual));
        add(&mut p, 0, patch);
    }
    let (id, lut) = add_look(&folder, &mut p);
    let old = Effects {
        temperature: 0.6,
        tint: -0.4,
        shadows: 0.7,
        highlights: -0.8,
        fade: 0.5,
        ..Default::default()
    };
    let curves = Curves {
        master: vec![[0.0, 0.0], [0.25, 0.1], [0.75, 0.9], [1.0, 1.0]],
        red: vec![[0.1, 0.0], [0.9, 1.0]],
        blue: vec![[0.0, 1.0], [1.0, 0.0]],
        ..Default::default()
    };
    let wheels = Wheels {
        lift: [-0.3, 0.1, 0.8],
        gamma: [0.3, -0.5, 0.0],
        gain: [0.4, 0.0, -0.6],
    };
    let cases = [
        old.clone(),
        Effects {
            curves: curves.clone(),
            ..Default::default()
        },
        Effects {
            wheels: wheels.clone(),
            ..Default::default()
        },
        Effects {
            lut: id.clone(),
            ..Default::default()
        },
        Effects {
            brightness: 1.1,
            contrast: 1.2,
            saturation: 1.3,
            hue: 20.0,
            curves,
            wheels,
            lut: id,
            lut_strength: 0.4,
            ..old
        },
    ];
    for (n, effects) in cases.into_iter().enumerate() {
        for track in &mut p.sequences[0].tracks[..colors.len()] {
            track.clips[0].effects = effects.clone();
        }
        let picture = frame(&folder, &p.clone().checked().unwrap(), 100);
        for (i, color) in colors.iter().enumerate() {
            let graded = look::Grade::new(&effects).at(look::rgb(color).unwrap());
            let mut want = graded;
            if !effects.lut.is_empty() {
                let full = lut.at(graded.map(|v| v as f32));
                want = [0, 1, 2]
                    .map(|c| graded[c] + (full[c] as f64 - graded[c]) * effects.lut_strength);
            }
            let want = want.map(|v| (v * 255.0).round() as i32);
            let got = rgb(&picture, 32 + 64 * i as u32, 90);
            // FFmpeg rounds after each of the up to nine changes.
            assert!(
                close(got, want, 5),
                "case {n}, {color}: {got:?}, expected {want:?}"
            );
        }
    }
}

fn key(property: KeyframeProperty, at_ms: Ms, value: f64) -> Keyframe {
    Keyframe {
        property,
        at_ms,
        value,
        easing: Easing::Linear,
    }
}

/// What the effects make of a colour, in whole numbers.
fn graded(effects: &Effects, color: &str) -> [i32; 3] {
    let color = look::Grade::new(effects).at(look::rgb(color).unwrap());
    color.map(|v| (v * 255.0).round() as i32)
}

#[test]
fn an_adjustment_changes_what_is_underneath_it_and_nothing_else() {
    let (_dir, folder, mut p) = project();
    add(&mut p, 0, rect(0, 3000, "#c86432", 320.0, 180.0));
    let mut layer = Clip::new(1000, 1000, ClipContent::Adjustment);
    layer.effects.hue = 120.0;
    layer.effects.brightness = 0.8;
    // It covers the right half.
    (layer.transform.scale, layer.transform.x) = (0.5, 0.25);
    layer.mask = Some(Mask {
        shape: ShapeKind::Ellipse,
        ..Default::default()
    });
    let effects = layer.effects.clone();
    add(&mut p, 1, layer);
    let sequence_id = p.sequences[0].id.clone();
    let track = Track::new("Above", TrackKind::Visual);
    p.apply(&Command::AddTrack {
        sequence_id,
        track,
        index: Some(2),
    })
    .unwrap();
    let mut above = rect(0, 3000, "#5ab43c", 20.0, 20.0);
    above.transform.x = 0.25;
    add(&mut p, 2, above);

    let (plain, changed) = ([200, 100, 50], graded(&effects, "#c86432"));
    for at in [500, 1500, 2500] {
        let picture = frame(&folder, &p, at);
        let inside = if at == 1500 { changed } else { plain };
        for (x, y, want) in [
            (210, 90, inside),
            (240, 90, [90, 180, 60]),
            (80, 90, plain),
            // Outside of the ellipse, but within its rectangle.
            (165, 50, plain),
            (240, 20, plain),
        ] {
            let got = rgb(&picture, x, y);
            assert!(
                close(got, want, 4),
                "{at} ms, {x} {y}: {got:?}, expected {want:?}"
            );
        }
    }
    // Half of it is half of the change.
    p.sequences[0].tracks[1].clips[0].transform.opacity = 0.5;
    let got = rgb(&frame(&folder, &p, 1500), 210, 90);
    let want = [0, 1, 2].map(|i| (plain[i] + changed[i]) / 2);
    assert!(close(got, want, 4), "{got:?}, expected {want:?}");
}

#[test]
fn a_look_can_be_limited_to_a_part_of_the_picture() {
    let (_dir, folder, mut p) = project();
    let mut clip = rect(0, 1000, "#c86432", 320.0, 180.0);
    clip.effects.saturation = 0.0;
    clip.effects.blur = 5.0;
    clip.look_area = Some(Mask {
        x: -0.25,
        width: 0.5,
        ..Default::default()
    });
    let grey = graded(&clip.effects, "#c86432");
    add(&mut p, 0, clip);
    let picture = frame(&folder, &p, 100);
    for (x, want) in [
        (20, grey),
        (140, grey),
        (180, [200, 100, 50]),
        (300, [200, 100, 50]),
    ] {
        let got = rgb(&picture, x, 90);
        assert!(close(got, want, 4), "{x}: {got:?}, expected {want:?}");
    }
}

#[test]
fn colours_change_over_time() {
    let (_dir, folder, mut p) = project();
    let (look, lut) = add_look(&folder, &mut p);
    let mut clip = rect(500, 2000, "#c86432", 320.0, 180.0);
    clip.effects.lut = look;
    clip.effects.contrast = 1.2;
    clip.keyframes = vec![
        key(KeyframeProperty::Saturation, 200, 1.5),
        key(KeyframeProperty::Saturation, 1200, 0.0),
        key(KeyframeProperty::LutStrength, 1000, 0.0),
        key(KeyframeProperty::LutStrength, 1800, 1.0),
    ];
    add(&mut p, 0, clip.clone());
    let want = |n: usize| {
        let local = n as f64 * 1000.0 / 30.0;
        let e = evaluate::effects_at(&clip, local);
        let c = look::Grade::new(&e).at(look::rgb("#c86432").unwrap());
        let full = lut.at(c.map(|v| v as f32));
        [0, 1, 2].map(|i| {
            let v = c[i] + (full[i] as f64 - c[i]) * e.lut_strength;
            (v * 255.0).round() as i32
        })
    };
    let picture = rgb(&frame(&folder, &p, 500 + 1500), 160, 90);
    assert!(
        close(picture, want(45), 5),
        "{picture:?}, expected {:?}",
        want(45)
    );
    let frames = frame_colors(&export(&folder, &p));
    for n in [0, 3, 10, 20, 30, 40, 50, 59] {
        let got = frames[15 + n];
        assert!(
            close(got, want(n), 8),
            "frame {n}: {got:?}, expected {:?}",
            want(n)
        );
    }
}

/// Every frame is a little brighter than the one before, and a beep starts every half second.
#[test]
fn the_speed_can_change_within_a_clip() {
    use rustycut::render::Renderer;
    let (_dir, folder, mut p) = project();
    let beeps =
        "sine=f=1000:r=48000:d=6,volume='if(lt(mod(t,0.5),0.2),6,0)':eval=frame,asetnsamples=96";
    let args = [
        "-f",
        "lavfi",
        "-i",
        "color=black:s=320x180:r=30:d=6,format=yuv420p,geq=lum='40+N':cb=128:cr=128",
        "-f",
        "lavfi",
        "-i",
        beeps,
        "-c:v",
        "libx264",
        "-crf",
        "1",
        "-c:a",
        "pcm_s16le",
    ];
    ffmpeg(&args, &folder.root().join("count.mkv"));
    folder.rescan(&mut p).unwrap();
    let asset = p.assets[0].id.clone();
    add(&mut p, 0, media_clip(&asset, 0, 5600, 300, 1.0));
    let id = p.sequences[0].tracks[0].clips[0].id.clone();
    let still = |p: &Project, at: usize| {
        let ms = (at as f64 * 1000.0 / 30.0).ceil() as Ms;
        layers_at(&p.sequences[0], ms)[0].source_ms
    };
    for ramp in [arrange::Ramp::Bullet, arrange::Ramp::SlowMiddle] {
        let change = arrange::set_ramp(&p, &id, ramp.points()).unwrap();
        p.apply(&change).unwrap();
        let clip = p.sequences[0].tracks[0].clips[0].clone();
        for renderer in [Renderer::Cpu, Renderer::Auto] {
            let out = folder.export_path("ramp.mp4").unwrap();
            let options = ExportOptions {
                renderer,
                ..Default::default()
            };
            let seq = &p.sequences[0];
            render::export(&folder, &p, seq, &options, &out, &Cancel::default(), |_| {}).unwrap();
            let frames = frame_colors(&out);
            assert_eq!(
                frames.len(),
                (clip.duration_ms as f64 * 0.03).round() as usize
            );
            // Brightness 16 to 235 is shown as 0 to 255.
            let shown = |c: [i32; 3]| (c[1] as f64 * 219.0 / 255.0 + 16.0 - 40.0).round() as i64;
            for (n, color) in frames.iter().enumerate() {
                let off = (shown(*color) - still(&p, n) * 30 / 1000).abs();
                // Half a frame can be several of the file.
                let speed = evaluate::speed_at(&clip, n as f64 * 1000.0 / 30.0);
                let most = (speed / 2.0).ceil() as i64;
                assert!(
                    off <= most,
                    "{ramp:?} {renderer:?}, frame {n}: {off} off at {speed:.1}"
                );
            }

            let loud = media::rms_windows(&out, 5, None, &Cancel::default()).unwrap();
            let mut last = -100;
            let mut heard: Vec<Ms> = Vec::new();
            for (i, _) in loud.iter().enumerate().filter(|(_, v)| **v > 0.05) {
                let at = i as Ms * 5;
                if at - last > 15 {
                    heard.push(at);
                }
                last = at;
            }
            let beeps = (1..12).map(|i| i as f64 * 500.0 - 300.0);
            let want: Vec<f64> = beeps.map(|at| evaluate::local_at(&clip, at)).collect();
            assert_eq!(
                heard.len(),
                want.len(),
                "{ramp:?}: {heard:?}, expected {want:?}"
            );
            for (heard, want) in heard.iter().zip(&want) {
                assert!(
                    (*heard as f64 - want).abs() < 35.0,
                    "{ramp:?}: {heard}, expected {want:.0}"
                );
            }
        }
    }
}

/// A picture moves in a circle over a detailed background, and the video itself is small, turned and
/// speeds up. A text that was put beside the picture has to keep its distance.
#[test]
fn a_clip_follows_an_object_in_a_video() {
    let (_dir, folder, mut p) = project();
    let source = "testsrc2=s=640x360:r=30:d=4,gblur=sigma=3,eq=saturation=0.4[b];\
                  mandelbrot=s=60x60:r=30:start_scale=0.8:end_scale=0.8,trim=duration=4[o];\
                  [b][o]overlay=x='290+180*cos(t*1.6)':y='150+90*sin(t*1.6)':shortest=1";
    let args = ["-filter_complex", source, "-c:v", "libx264", "-crf", "12"];
    ffmpeg(&args, &folder.root().join("circle.mp4"));
    folder.rescan(&mut p).unwrap();
    let asset = p.assets[0].id.clone();
    let mut video = media_clip(&asset, 0, 3600, 0, 1.0);
    video.transform.scale = 0.8;
    video.transform.rotation = 10.0;
    add(&mut p, 0, video);
    let id = p.sequences[0].tracks[0].clips[0].id.clone();
    p.apply(&arrange::set_ramp(&p, &id, arrange::Ramp::SpeedUp.points()).unwrap())
        .unwrap();
    let video = p.sequences[0].tracks[0].clips[0].clone();
    // Where the middle of the picture is on the canvas.
    let object = |p: &Project, ms: Ms| {
        let source = layers_at(&p.sequences[0], ms)[0].source_ms as f64 / 1000.0;
        let (x, y) = (
            320.0 + 180.0 * (source * 1.6).cos(),
            180.0 + 90.0 * (source * 1.6).sin(),
        );
        let map = evaluate::Mapping::new(p, &p.sequences[0], &video, ms as f64);
        map.on_canvas(x / 640.0, y / 360.0)
    };
    let mut text = Clip::new(300, 1500, ClipContent::Text(TextProps::default()));
    let at_ms = 900;
    let (x, y) = object(&p, at_ms);
    (text.transform.x, text.transform.y) = (x + 0.1, y - 0.15);
    text.keyframes = vec![key(KeyframeProperty::Opacity, 0, 0.5)];
    let clip_id = text.id.clone();
    add(&mut p, 1, text);
    let tool = ClipTool::FollowObject {
        clip_id,
        target_id: String::new(),
        at_ms,
        x,
        y,
        width: 0.07,
        height: 0.13,
        resize: None,
    };
    let result = clip_tools::run(&folder, &p, &tool, &Cancel::default(), |_| {}).unwrap();
    p.apply(&result.command).unwrap();
    let text = &p.sequences[0].tracks[1].clips[0];
    assert_eq!(
        evaluate::animated(text, KeyframeProperty::Opacity, 0.0),
        0.5
    );
    assert!(text.keyframes.len() < 80, "{}", text.keyframes.len());
    for ms in (300..1800).step_by(100) {
        let (x, y) = object(&p, ms);
        let local = (ms - 300) as f64;
        let got =
            [KeyframeProperty::X, KeyframeProperty::Y].map(|k| evaluate::animated(text, k, local));
        let off = ((got[0] - 0.1 - x) * 320.0).hypot((got[1] + 0.15 - y) * 180.0);
        // The object moves up to 5 pixels from one frame to the next.
        assert!(off < 6.0, "{ms} ms: {off:.1} pixels beside the object");
    }
}

/// Two cameras and a microphone recorded the same event, but began at other times.
#[test]
fn recordings_are_matched_by_their_sound_and_cameras_switched() {
    let (_dir, folder, mut p) = project();
    // Tones of changing pitch and length that do not repeat.
    let event = "aevalsrc='sin(2*PI*(250+90*mod(floor(t*5)*floor(t*5)*7,23))*t)*gt(mod(floor(t*5)*floor(t*5)*13,17),5)\
                 *exp(-4*mod(t*5,1))':s=48000:d=14";
    let far = format!(
        "{event}[e];anoisesrc=a=0.01:d=14[n];[e]volume=0.3,lowpass=f=1500[q];[q][n]amix=normalize=0"
    );
    for (name, sound, color, from, length) in [
        ("one.mp4", event, "red", "0", "10"),
        ("two.mp4", &far, "blue", "3.37", "9"),
        ("mic.wav", event, "", "1.2", "7"),
    ] {
        let picture = format!("color={color}:s=320x180:r=30:d={length}");
        let sound = format!("{sound},atrim=start={from},asetpts=PTS-STARTPTS");
        let mut args = vec!["-filter_complex", &sound, "-t", length];
        if !color.is_empty() {
            args = [&["-f", "lavfi", "-i", &picture][..], &args].concat();
        }
        ffmpeg(&args, &folder.root().join(name));
    }
    folder.rescan(&mut p).unwrap();
    let id = |name: &str| p.assets.iter().find(|a| a.name == name).unwrap().id.clone();
    let clips = [
        (0, media_clip(&id("one.mp4"), 2000, 9000, 500, 1.0)),
        (0, media_clip(&id("two.mp4"), 11_000, 8000, 1000, 1.0)),
        (2, media_clip(&id("mic.wav"), 0, 7000, 0, 1.0)),
    ];
    let ids = clips.clone().map(|(_, c)| c.id);
    for (track, clip) in clips {
        add(&mut p, track, clip);
    }
    let run = |p: &mut Project, tool: ClipTool| {
        let result = clip_tools::run(&folder, p, &tool, &Cancel::default(), |_| {});
        p.apply(&result.unwrap().command).unwrap();
    };
    let starts = |p: &Project| ids.clone().map(|id| p.find_clip(&id).unwrap().2.start_ms);
    // The event began at 1500 on the timeline.
    let check = |got: [Ms; 3], want: [Ms; 3]| {
        let off = got.iter().zip(want).map(|(a, b)| (a - b).abs()).max();
        assert!(off < Some(6), "{got:?} instead of {want:?}");
    };
    let mut synced = p.clone();
    let tool = ClipTool::SyncSound {
        clip_id: ids[0].clone(),
        other_ids: ids[1..].to_vec(),
    };
    run(&mut synced, tool);
    check(starts(&synced), [2000, 1500 + 3370 + 1000, 1500 + 1200]);

    let tool = ClipTool::MakeMulticam {
        clip_ids: ids[..2].to_vec(),
        sync: true,
    };
    run(&mut p, tool);
    check(starts(&p), [2000, 5870, 0]);
    let sequence = p.sequences[0].id.clone();
    let cuts = [(7000, 2), (9000, 1)].map(|(at_ms, camera)| cameras::Cut { at_ms, camera });
    let switch = cameras::switch(&p, &sequence, &cuts).unwrap();
    p.apply(&switch).unwrap();
    for (at, color) in [
        (6900, [255, 0, 0]),
        (7100, [0, 0, 255]),
        (8900, [0, 0, 255]),
        (9100, [255, 0, 0]),
        (12_000, [0, 0, 255]),
    ] {
        let got = rgb(&frame(&folder, &p, at), 160, 90);
        assert!(close(got, color, 6), "{at}: {got:?}");
    }
}

#[test]
fn blend_modes_follow_the_css_formulas() {
    let (_dir, folder, mut p) = project();
    let (below, above) = ([200.0f64, 100.0, 50.0], [100.0f64, 180.0, 230.0]);
    add(&mut p, 0, rect(0, 1000, "#c86432", 320.0, 180.0));
    let mut top = rect(0, 1000, "#64b4e6", 100.0, 100.0);
    top.transform.opacity = 0.5;
    add(&mut p, 1, top);
    let clip_id = p.sequences[0].tracks[1].clips[0].id.clone();
    let hard = |a: f64, b: f64| {
        if b <= 0.5 {
            2.0 * a * b
        } else {
            1.0 - 2.0 * (1.0 - a) * (1.0 - b)
        }
    };
    type Formula<'a> = &'a dyn Fn(f64, f64) -> f64;
    let modes: [(BlendMode, Formula); 8] = [
        (BlendMode::Multiply, &|a, b| a * b),
        (BlendMode::Screen, &|a, b| a + b - a * b),
        (BlendMode::Overlay, &|a, b| hard(b, a)),
        (BlendMode::HardLight, &hard),
        (BlendMode::Darken, &f64::min),
        (BlendMode::Lighten, &f64::max),
        (BlendMode::Add, &|a, b| (a + b).min(1.0)),
        (BlendMode::Difference, &|a, b| (a - b).abs()),
    ];
    for (blend, formula) in modes {
        let patch = EffectsPatch {
            blend: Some(blend),
            ..Default::default()
        };
        p.apply(&Command::SetEffects {
            clip_id: clip_id.clone(),
            patch,
        })
        .unwrap();
        let want = [0, 1, 2].map(|i| {
            if blend == BlendMode::Add {
                // Light is added after it was made transparent.
                return (below[i] + above[i] / 2.0).min(255.0) as i32;
            }
            let mixed = formula(below[i] / 255.0, above[i] / 255.0) * 255.0;
            ((below[i] + mixed) / 2.0).round() as i32
        });
        let picture = frame(&folder, &p, 100);
        let got = rgb(&picture, 160, 90);
        assert!(close(got, want, 4), "{blend:?}: {got:?}, expected {want:?}");
        let outside = rgb(&picture, 20, 20);
        assert!(
            close(outside, [200, 100, 50], 3),
            "{blend:?} outside: {outside:?}"
        );
    }
}

/// Typed text gets wider with every letter, so its right edge shows which frame was drawn.
#[test]
fn animated_text_changes_on_the_right_frames() {
    let (_dir, folder, mut p) = project();
    let text = TextProps {
        text: "IIIIIIIIII".into(),
        size: 40.0,
        align: Align::Left,
        animation: TextAnimation::Typewriter,
        animation_ms: 1000,
        ..Default::default()
    };
    add(&mut p, 0, Clip::new(500, 2000, ClipContent::Text(text)));
    let widths: Vec<u32> = [500, 800, 1000, 1500, 2400]
        .map(|at| {
            let picture = frame(&folder, &p, at);
            (0..320).filter(|x| rgb(&picture, *x, 92)[0] > 128).count() as u32
        })
        .to_vec();
    let letter = widths[4] / 10;
    let letters: Vec<u32> = widths.iter().map(|w| (w + letter / 2) / letter).collect();
    assert_eq!(letters, [0, 3, 5, 10, 10], "{widths:?}");
    let video = frame_colors(&export(&folder, &p));
    assert_eq!(video.len(), 75);
    let steps: Vec<usize> = (1..75).filter(|&n| video[n][0] > video[n - 1][0]).collect();
    assert_eq!(steps.first(), Some(&18));
    assert!(steps.last().is_some_and(|n| *n <= 45), "{steps:?}");
}

#[test]
fn a_green_screen_becomes_transparent() {
    let (_dir, folder, mut p) = project();
    // Green on the left, skin in the middle, and skin with green light on it on the right.
    ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=0x20b040:s=320x180,format=rgb24,drawbox=x=100:w=100:color=0xe0ac90:t=fill,drawbox=x=200:w=120:color=0xc0c890:t=fill",
            "-frames:v",
            "1",
        ],
        &folder.root().join("person.png"),
    );
    folder.rescan(&mut p).unwrap();
    add(&mut p, 0, rect(0, 1000, "#0000ff", 320.0, 180.0));
    let mut person = media_clip(&p.assets[0].id, 0, 1000, 0, 1.0);
    person.key = Some(ChromaKey {
        color: "#20b040".into(),
        spill: 1.0,
        ..Default::default()
    });
    add(&mut p, 1, person);
    let picture = frame(&folder, &p, 100);
    let [green, skin, spill] = [50, 150, 260].map(|x| rgb(&picture, x, 90));
    assert!(close(green, [0, 0, 255], 4), "{green:?}");
    assert!(close(skin, [224, 172, 144], 4), "{skin:?}");
    assert!(close(spill, [192, 168, 144], 4), "{spill:?}");
}

#[test]
fn masks_cut_out_shapes() {
    let (_dir, folder, mut p) = project();
    let mut clip = rect(0, 1000, "#ff0000", 160.0, 120.0);
    clip.transform.flip_h = true;
    add(&mut p, 0, clip);
    let clip_id = p.sequences[0].tracks[0].clips[0].id.clone();
    let mut show = |mask: Mask| {
        p.apply(&Command::SetMask {
            clip_id: clip_id.clone(),
            mask: Some(mask),
        })
        .unwrap();
        frame(&folder, &p, 100)
    };
    let red = |p: &Pixmap, x, y| rgb(p, x, y)[0];
    let ellipse = Mask {
        shape: ShapeKind::Ellipse,
        ..Default::default()
    };
    let picture = show(ellipse.clone());
    assert!(red(&picture, 160, 90) > 250 && red(&picture, 84, 34) < 5);
    let picture = show(Mask {
        invert: true,
        ..ellipse.clone()
    });
    assert!(red(&picture, 160, 90) < 5 && red(&picture, 84, 34) > 250);
    // The clip is mirrored, so its left half is on the right.
    let picture = show(Mask {
        x: -0.25,
        width: 0.5,
        ..Default::default()
    });
    assert!(red(&picture, 200, 90) > 250 && red(&picture, 120, 90) < 5);
    let picture = show(Mask {
        feather: 1.0,
        width: 0.6,
        height: 0.6,
        ..ellipse
    });
    let edge = red(&picture, 160 + 48, 90);
    assert!((60..200).contains(&edge), "soft edge: {edge}");
}

#[test]
fn opacity_rotation_crop_and_text_are_drawn() {
    let (_dir, folder, mut p) = project();
    let mut half = rect(0, 1000, "#ffffff", 200.0, 20.0);
    half.transform.opacity = 0.5;
    half.transform.rotation = 90.0;
    add(&mut p, 0, half);
    let picture = frame(&folder, &p, 0);
    assert!(close(rgb(&picture, 160, 20), [128; 3], 4), "rotated bar");
    assert!(close(rgb(&picture, 240, 90), [0; 3], 4), "outside the bar");

    let id = p.sequences[0].tracks[0].clips[0].id.clone();
    p.apply(&Command::SetTransform {
        clip_id: id,
        patch: TransformPatch {
            rotation: Some(0.0),
            crop_left: Some(0.5),
            ..Default::default()
        },
    })
    .unwrap();
    let picture = frame(&folder, &p, 0);
    assert!(close(rgb(&picture, 160, 90), [128; 3], 4));
    assert!(close(rgb(&picture, 220, 90), [0; 3], 4), "cropped to half");

    let text = Clip::new(
        0,
        1000,
        ClipContent::Text(TextProps {
            text: "Árvíztűrő <b>&".into(),
            size: 30.0,
            color: "#00ff00".into(),
            background: "#0000ff".into(),
            ..Default::default()
        }),
    );
    add(&mut p, 1, text);
    let picture = frame(&folder, &p, 0);
    let count = |want: [i32; 3]| {
        (0..320 * 180)
            .filter(|i| close(rgb(&picture, i % 320, i / 320), want, 40))
            .count()
    };
    assert!(count([0, 255, 0]) > 500 && count([0, 0, 255]) > 3000);
}

#[test]
fn files_in_the_folder_belong_to_the_project() {
    let (_dir, folder, _) = project();
    let photo = &["-f", "lavfi", "-i", "color=red:s=64x64", "-frames:v", "1"];
    std::fs::create_dir(folder.root().join("day 1")).unwrap();
    std::fs::create_dir(folder.root().join("exports")).unwrap();
    ffmpeg(photo, &folder.root().join("day 1/ünï.png"));
    ffmpeg(photo, &folder.root().join("exports/old.png"));
    std::fs::write(folder.root().join("notes.txt"), "x").unwrap();

    let mut ws = Workspace::open(folder.root()).unwrap();
    let paths = |ws: &Workspace| {
        ws.project()
            .assets
            .iter()
            .map(|a| (a.path.clone(), a.missing))
            .collect::<Vec<_>>()
    };
    assert_eq!(paths(&ws), [("day 1/ünï.png".to_string(), false)]);
    let id = ws.project().assets[0].id.clone();

    let hidden = folder.root().join("moved");
    std::fs::rename(folder.root().join("day 1/ünï.png"), &hidden).unwrap();
    ws.rescan().unwrap();
    assert_eq!(paths(&ws), [("day 1/ünï.png".to_string(), true)]);
    std::fs::rename(&hidden, folder.root().join("day 1/ünï.png")).unwrap();
    ws.rescan().unwrap();
    assert_eq!(paths(&ws), [("day 1/ünï.png".to_string(), false)]);
    assert_eq!(ws.project().assets[0].id, id);
}

/// Splitting or trimming can leave a clip shorter than its fade.
#[test]
fn a_fade_longer_than_the_clip_looks_like_in_the_preview() {
    let (_dir, folder, mut p) = project();
    let mut clip = rect(0, 400, "#ffffff", 320.0, 180.0);
    clip.fade_out_ms = 1000;
    clip.fade_in_ms = 600;
    add(&mut p, 0, clip);
    for at in [100, 200, 300] {
        let want = layers_at(&p.sequences[0], at)[0].opacity * 255.0;
        let got = rgb(&frame(&folder, &p, at), 160, 90)[0];
        assert!(
            (got as f64 - want).abs() <= 3.0,
            "{at} ms: {got}, expected {want}"
        );
    }
    assert_eq!(frame_colors(&export(&folder, &p)).len(), 12);
}

#[test]
fn odd_files_and_failed_saves_do_no_harm() {
    let (_dir, folder, _) = project();
    let photo = &["-f", "lavfi", "-i", "color=red:s=64x64", "-frames:v", "1"];
    ffmpeg(photo, &folder.root().join("good.png"));
    std::fs::write(folder.root().join("broken.mp4"), "not a video").unwrap();
    let mut ws = Workspace::open(folder.root()).unwrap();
    assert_eq!(ws.project().assets.len(), 1);

    // A folder in place of the temporary file makes saving impossible.
    let blocker = folder.root().join(".rustycut/project.rustycut.tmp");
    std::fs::create_dir(&blocker).unwrap();
    let rename = |name: &str| Command::RenameProject { name: name.into() };
    assert!(ws.apply(rename("Failed")).is_err());
    std::fs::remove_dir(&blocker).unwrap();
    let background = Command::UpdateSequence {
        sequence_id: ws.project().sequences[0].id.clone(),
        name: Some("Saved".into()),
        width: None,
        height: None,
        fps: None,
        background: None,
    };
    ws.apply(background).unwrap();
    let saved = Workspace::open(folder.root()).unwrap();
    assert_eq!(saved.project().name, "Test");
    assert_eq!(saved.project().sequences[0].name, "Saved");
}
