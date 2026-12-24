//! Turns a sequence into a video file, or a single picture, with FFmpeg.
//!
//! Any time range can be rendered on its own. Long edits are rendered in pieces so that only a
//! few source files are open at once, and the pieces are joined without re-encoding.

use crate::evaluate::{effective_transition, natural_size, tail_ms};
use crate::folder::Folder;
use crate::media::{self, Cancel, Error, Result, io_err, other};
use crate::model::*;
use crate::svg;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// More clips than this in one piece means too many open decoders.
const MAX_CLIPS_PER_PIECE: usize = 16;
const AUDIO_RATE: u32 = 48_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Quality {
    /// Half size and fast, for checking an edit.
    Draft,
    #[default]
    Standard,
    High,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Encoder {
    /// Runs on the processor and works everywhere.
    #[default]
    X264,
    /// Runs on an NVIDIA graphics card.
    Nvenc,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct ExportOptions {
    pub quality: Quality,
    pub encoder: Encoder,
}

/// A half-open range of output frames.
#[derive(Clone, Copy, Debug)]
struct Frames {
    from: i64,
    to: i64,
}

fn frame_at(ms: Ms, fps: u32) -> i64 {
    (ms as f64 * fps as f64 / 1000.0).round() as i64
}

struct Graph {
    inputs: Vec<Vec<String>>,
    filter: String,
}

struct Builder<'a> {
    folder: &'a Folder,
    project: &'a Project,
    seq: &'a Sequence,
    temp: &'a Path,
    /// Output pixels per canvas pixel.
    scale: f64,
}

/// Writes a number without exponent notation, which FFmpeg expressions do not accept.
fn num(v: f64) -> String {
    let s = format!("{v:.6}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() || s == "-0" {
        "0".into()
    } else {
        s.into()
    }
}

fn hex(color: &str) -> String {
    format!("0x{}", color.trim_start_matches('#'))
}

/// `smoothstep` as an FFmpeg expression.
fn smooth_expr(p: &str) -> String {
    format!("(st(0,clip({p},0,1))*ld(0)*(3-2*ld(0)))")
}

/// The value of a property as an expression of `t`, the seconds since the clip started.
fn property_expr(clip: &Clip, property: KeyframeProperty, t: &str) -> (String, bool) {
    let keys: Vec<&Keyframe> = clip
        .keyframes
        .iter()
        .filter(|k| k.property == property)
        .collect();
    let Some(last) = keys.last() else {
        let v = crate::evaluate::animated(clip, property, 0.0);
        return (num(v), false);
    };
    let mut expr = num(last.value);
    for pair in keys.windows(2).rev() {
        let (a, b) = (pair[0], pair[1]);
        let (ta, tb) = (a.at_ms as f64 / 1000.0, b.at_ms as f64 / 1000.0);
        if tb <= ta {
            continue;
        }
        let p = format!("({t}-{})/{}", num(ta), num(tb - ta));
        let p = match a.easing {
            Easing::Linear => p,
            Easing::EaseInOut => smooth_expr(&p),
            Easing::Hold => "0".into(),
        };
        expr = format!(
            "if(lt({t},{}),{}+{}*{p},{expr})",
            num(tb),
            num(a.value),
            num(b.value - a.value)
        );
    }
    let first = keys[0];
    (
        format!(
            "if(lt({t},{}),{},{expr})",
            num(first.at_ms as f64 / 1000.0),
            num(first.value)
        ),
        keys.len() > 1,
    )
}

impl Builder<'_> {
    fn output_size(&self) -> (u32, u32) {
        let even = |v: u32| (((v as f64 * self.scale) / 2.0).round() as u32 * 2).max(2);
        (even(self.seq.width), even(self.seq.height))
    }

    fn video(&self, range: Frames) -> Result<Graph> {
        let fps = self.seq.fps;
        let (w, h) = self.output_size();
        let mut g = Graph {
            inputs: Vec::new(),
            filter: format!(
                "color=c={}:s={w}x{h}:r={fps},format=rgba,trim=end_frame={},setpts=N[base0];\n",
                hex(&self.seq.background),
                range.to - range.from
            ),
        };
        let mut layer = 0;
        for track in &self.seq.tracks {
            if track.hidden || track.kind == TrackKind::Audio {
                continue;
            }
            for (i, clip) in track.clips.iter().enumerate() {
                let tail = tail_ms(track, i);
                let first = frame_at(clip.start_ms, fps);
                let end = frame_at(clip.end_ms() + tail, fps);
                let shown = Frames {
                    from: first.max(range.from),
                    to: end.min(range.to),
                };
                if shown.from >= shown.to {
                    continue;
                }
                self.layer(&mut g, clip, shown, range, layer)?;
                layer += 1;
            }
        }
        let _ = write!(
            g.filter,
            "[base{layer}]scale=out_color_matrix=bt709:out_range=tv,format=yuv420p[video]"
        );
        Ok(g)
    }

    fn layer(
        &self,
        g: &mut Graph,
        clip: &Clip,
        shown: Frames,
        range: Frames,
        index: usize,
    ) -> Result<()> {
        let fps = self.seq.fps as f64;
        let first = frame_at(clip.start_ms, self.seq.fps);
        let count = shown.to - shown.from;
        let local_start = (shown.from - first) as f64 / fps;
        let input = g.inputs.len();
        let (nw, nh) = natural_size(self.project, self.seq, clip);
        let t = &clip.transform;

        let max_scale = clip
            .keyframes
            .iter()
            .filter(|k| k.property == KeyframeProperty::Scale)
            .map(|k| k.value)
            .fold(None, |m: Option<f64>, v| Some(m.map_or(v, |m| m.max(v))))
            .unwrap_or(t.scale);
        let k = self.scale * max_scale;

        let mut chain: Vec<String> = Vec::new();
        match &clip.content {
            ClipContent::Media(m) => {
                let asset = self
                    .project
                    .asset(&m.asset_id)
                    .ok_or_else(|| Error::Other(format!("clip {} has no media", clip.id)))?;
                let path = self
                    .folder
                    .asset_path(asset)?
                    .to_string_lossy()
                    .into_owned();
                if asset.kind == AssetKind::Image {
                    g.inputs.push(still_input(path, fps));
                } else {
                    let clip_end = clip.duration_ms as f64 / 1000.0;
                    // Under a transition only the last frame is needed.
                    let from = local_start.min(clip_end - 1.0 / fps).max(0.0);
                    let source = m.source_in_ms as f64 / 1000.0 + from * m.speed;
                    let length = (clip_end - from + 1.0 / fps) * m.speed;
                    g.inputs.push(vec![
                        "-ss".into(),
                        num(source),
                        "-t".into(),
                        num(length),
                        "-format_whitelist".into(),
                        media::FORMATS.into(),
                        "-i".into(),
                        path,
                    ]);
                    chain.push(format!("setpts=(PTS-STARTPTS)/{}", num(m.speed)));
                    // Untagged HD video is BT.709 in practice, but FFmpeg would assume BT.601.
                    if matches!(asset.color_space.as_str(), "" | "unknown") && asset.height >= 720 {
                        chain.push("setparams=colorspace=bt709".into());
                    }
                }
            }
            ClipContent::Text(_) | ClipContent::Shape(_) => {
                let drawing = match &clip.content {
                    ClipContent::Text(text) => svg::text(text),
                    ClipContent::Shape(shape) => svg::shape(shape),
                    ClipContent::Media(_) => unreachable!(),
                };
                let path = self.temp.join(format!("{}.png", clip.id));
                if !path.exists() {
                    rasterise(&drawing, k, &path)?;
                }
                g.inputs
                    .push(still_input(path.to_string_lossy().into_owned(), fps));
            }
        }
        chain.push(format!("fps={fps}"));
        // Hold the last frame so rounding or a transition never leaves a hole.
        chain.push("tpad=stop=-1:stop_mode=clone".into());
        chain.push(format!("trim=end_frame={count}"));
        // From here on `t` is the time since the clip started.
        chain.push(format!("setpts=N+{}", shown.from - first));
        chain.push("format=rgba".into());

        let (cw, ch) = (
            1.0 - t.crop_left - t.crop_right,
            1.0 - t.crop_top - t.crop_bottom,
        );
        if cw < 1.0 || ch < 1.0 {
            chain.push(format!(
                "crop=w='max(1,iw*{})':h='max(1,ih*{})':x='iw*{}':y='ih*{}'",
                num(cw),
                num(ch),
                num(t.crop_left),
                num(t.crop_top)
            ));
        }
        let size = |v: f64| (v * k).round().clamp(1.0, 16_000.0);
        chain.push(format!(
            "scale={}:{}:flags=bicubic,setsar=1",
            size(nw * cw),
            size(nh * ch)
        ));
        if t.flip_h {
            chain.push("hflip".into());
        }
        if t.flip_v {
            chain.push("vflip".into());
        }
        self.effects(clip, max_scale, &mut chain);

        let transition = effective_transition(clip);
        if t.opacity < 1.0 {
            chain.push(format!("colorchannelmixer=aa={}", num(t.opacity)));
        }
        if let Some((TransitionKind::Fade | TransitionKind::Zoom, d)) = transition {
            chain.push(fade("in", 0, d));
        }
        if clip.fade_in_ms > 0 {
            chain.push(fade("in", 0, clip.fade_in_ms));
        }
        if clip.fade_out_ms > 0 {
            let start = clip.duration_ms - clip.fade_out_ms;
            if start < 0 {
                // The fade is longer than the clip, so it is already partly transparent at the
                // beginning. FFmpeg cannot start in the middle of a fade.
                let first = clip.duration_ms as f64 / clip.fade_out_ms as f64;
                chain.push(format!("colorchannelmixer=aa={}", num(first)));
            }
            chain.push(fade(
                "out",
                start.max(0),
                clip.fade_out_ms.min(clip.duration_ms),
            ));
        }

        let (rotation, spinning) = property_expr(clip, KeyframeProperty::Rotation, "t");
        if spinning {
            chain.push(format!(
                "rotate=a='({rotation})*PI/180':ow='hypot(iw,ih)':oh=ow:c=none"
            ));
        } else if rotation != "0" {
            let a = format!("({rotation})*PI/180");
            chain.push(format!(
                "rotate=a='{a}':ow='rotw({a})':oh='roth({a})':c=none"
            ));
        }

        // A changing size has to come last because later filters expect a fixed size.
        let (scale, zooming) = property_expr(clip, KeyframeProperty::Scale, "t");
        let entering = match transition {
            Some((TransitionKind::Zoom, d)) => {
                let p = format!("t/{}", num(d as f64 / 1000.0));
                Some(format!("(0.6+0.4*{})", smooth_expr(&p)))
            }
            _ => None,
        };
        if zooming || entering.is_some() {
            let factor = format!(
                "({scale})/{}*{}",
                num(max_scale),
                entering.unwrap_or_else(|| "1".into())
            );
            chain.push(format!(
                "scale=w='max(1,round(iw*{factor}))':h='max(1,round(ih*{factor}))':eval=frame:flags=bilinear"
            ));
        }
        chain.push(format!("setpts=PTS+{}", first - range.from));

        let clock = format!("(t-{})", num((first - range.from) as f64 / fps));
        let (mut x, _) = property_expr(clip, KeyframeProperty::X, &clock);
        let (mut y, _) = property_expr(clip, KeyframeProperty::Y, &clock);
        if let Some((kind, d)) = transition {
            let p = format!("{clock}/{}", num(d as f64 / 1000.0));
            let left = format!("(1-{})", smooth_expr(&p));
            match kind {
                TransitionKind::SlideLeft => x = format!("({x})+{left}"),
                TransitionKind::SlideRight => x = format!("({x})-{left}"),
                TransitionKind::SlideUp => y = format!("({y})+{left}"),
                TransitionKind::SlideDown => y = format!("({y})-{left}"),
                TransitionKind::Fade | TransitionKind::Zoom => {}
            }
        }
        let _ = write!(
            g.filter,
            "[{input}:v:0]{}[layer{index}];\n[base{index}][layer{index}]overlay=x='W*(0.5+({x}))-w/2':y='H*(0.5+({y}))-h/2':eof_action=pass:format=rgb[base{}];\n",
            chain.join(","),
            index + 1
        );
        Ok(())
    }

    /// The same arithmetic as the CSS filter functions.
    fn effects(&self, clip: &Clip, max_scale: f64, chain: &mut Vec<String>) {
        let e = &clip.effects;
        if e.brightness != 1.0 || e.contrast != 1.0 {
            let f = format!(
                "'clip((clip(val*{},0,255)-127.5)*{}+127.5,0,255)'",
                num(e.brightness),
                num(e.contrast)
            );
            chain.push(format!("lutrgb=r={f}:g={f}:b={f}"));
        }
        if e.saturation != 1.0 {
            let s = e.saturation;
            chain.push(matrix([
                [0.213 + 0.787 * s, 0.715 - 0.715 * s, 0.072 - 0.072 * s],
                [0.213 - 0.213 * s, 0.715 + 0.285 * s, 0.072 - 0.072 * s],
                [0.213 - 0.213 * s, 0.715 - 0.715 * s, 0.072 + 0.928 * s],
            ]));
        }
        if e.hue != 0.0 {
            let (s, c) = e.hue.to_radians().sin_cos();
            chain.push(matrix([
                [
                    0.213 + c * 0.787 - s * 0.213,
                    0.715 - c * 0.715 - s * 0.715,
                    0.072 - c * 0.072 + s * 0.928,
                ],
                [
                    0.213 - c * 0.213 + s * 0.143,
                    0.715 + c * 0.285 + s * 0.140,
                    0.072 - c * 0.072 - s * 0.283,
                ],
                [
                    0.213 - c * 0.213 - s * 0.787,
                    0.715 - c * 0.715 + s * 0.715,
                    0.072 + c * 0.928 + s * 0.072,
                ],
            ]));
        }
        if e.blur > 0.0 {
            chain.push(format!(
                "gblur=sigma={}",
                num(e.blur * self.scale * max_scale)
            ));
        }
    }

    fn audio(&self, range: Frames) -> Result<Graph> {
        let fps = self.seq.fps as f64;
        let (from, to) = (range.from as f64 / fps, range.to as f64 / fps);
        let mut g = Graph {
            inputs: Vec::new(),
            filter: String::new(),
        };
        let mut labels = String::new();
        for track in self.seq.tracks.iter().filter(|t| !t.muted) {
            for clip in &track.clips {
                let Some(m) = clip.media() else { continue };
                if clip.audio.muted || clip.audio.volume <= 0.0 {
                    continue;
                }
                let Some(asset) = self.project.asset(&m.asset_id).filter(|a| a.has_audio) else {
                    continue;
                };
                let (start, end) = (clip.start_ms as f64 / 1000.0, clip.end_ms() as f64 / 1000.0);
                let (a, b) = (start.max(from), end.min(to));
                if b - a < 0.001 {
                    continue;
                }
                let local = a - start;
                let input = g.inputs.len();
                g.inputs.push(vec![
                    "-ss".into(),
                    num(m.source_in_ms as f64 / 1000.0 + local * m.speed),
                    "-t".into(),
                    num((b - a) * m.speed + 0.1),
                    "-format_whitelist".into(),
                    media::FORMATS.into(),
                    "-i".into(),
                    self.folder
                        .asset_path(asset)?
                        .to_string_lossy()
                        .into_owned(),
                ]);
                let mut chain = vec![
                    format!("aresample={AUDIO_RATE}:first_pts=0"),
                    "aformat=sample_fmts=fltp:channel_layouts=stereo".to_string(),
                ];
                let mut speed = m.speed;
                while speed < 0.5 {
                    chain.push("atempo=0.5".into());
                    speed /= 0.5;
                }
                if speed != 1.0 {
                    chain.push(format!("atempo={}", num(speed)));
                }
                chain.push(format!("atrim=end={}", num(b - a)));
                chain.push(volume(clip, local));
                chain.push(format!(
                    "adelay=delays={}S:all=1",
                    ((a - from) * AUDIO_RATE as f64).round()
                ));
                let _ = writeln!(g.filter, "[{input}:a:0]{}[a{input}];", chain.join(","));
                let _ = write!(labels, "[a{input}]");
            }
        }
        let samples = ((to - from) * AUDIO_RATE as f64).round();
        let finish = format!("apad=whole_len={samples},atrim=end_sample={samples}[audio]");
        if g.inputs.is_empty() {
            let _ = write!(
                g.filter,
                "anullsrc=r={AUDIO_RATE}:cl=stereo,atrim=end_sample={samples}[audio]"
            );
        } else {
            let _ = write!(
                g.filter,
                "{labels}amix=inputs={}:normalize=0:dropout_transition=0,{finish}",
                g.inputs.len()
            );
        }
        Ok(g)
    }

    /// Splits the timeline so that each piece needs only a few source files.
    fn pieces(&self, total: i64) -> Vec<Frames> {
        let fps = self.seq.fps;
        let spans: Vec<(i64, i64)> = self
            .seq
            .tracks
            .iter()
            .flat_map(|t| &t.clips)
            .map(|c| (frame_at(c.start_ms, fps), frame_at(c.end_ms(), fps)))
            .collect();
        let mut cuts: Vec<i64> = spans.iter().map(|s| s.0).filter(|&f| f > 0).collect();
        cuts.sort_unstable();
        cuts.dedup();
        let used = |from: i64, to: i64| spans.iter().filter(|s| s.0 < to && s.1 > from).count();
        let mut pieces = Vec::new();
        let (mut from, mut last) = (0, 0);
        for cut in cuts.into_iter().chain([total]) {
            if used(from, cut) > MAX_CLIPS_PER_PIECE && last > from {
                pieces.push(Frames { from, to: last });
                from = last;
            }
            last = cut;
        }
        pieces.push(Frames { from, to: total });
        pieces
    }
}

fn still_input(path: String, fps: f64) -> Vec<String> {
    // One decoded picture is enough; `tpad` repeats it.
    vec![
        "-framerate".into(),
        num(fps),
        "-format_whitelist".into(),
        media::FORMATS.into(),
        "-i".into(),
        path,
    ]
}

fn fade(direction: &str, start: Ms, duration: Ms) -> String {
    format!(
        "fade=t={direction}:st={}:d={}:alpha=1",
        num(start as f64 / 1000.0),
        num(duration as f64 / 1000.0)
    )
}

fn volume(clip: &Clip, local: f64) -> String {
    let a = &clip.audio;
    let mut expr = num(a.volume);
    if a.fade_in_ms > 0 {
        let _ = write!(
            expr,
            "*clip((t+{})/{},0,1)",
            num(local),
            num(a.fade_in_ms as f64 / 1000.0)
        );
    }
    if a.fade_out_ms > 0 {
        let _ = write!(
            expr,
            "*clip(({}-t)/{},0,1)",
            num(clip.duration_ms as f64 / 1000.0 - local),
            num(a.fade_out_ms as f64 / 1000.0)
        );
    }
    format!("volume='{expr}':eval=frame")
}

fn matrix(m: [[f64; 3]; 3]) -> String {
    let c = |v: f64| num(v.clamp(-2.0, 2.0));
    format!(
        "colorchannelmixer=rr={}:rg={}:rb={}:gr={}:gg={}:gb={}:br={}:bg={}:bb={}",
        c(m[0][0]),
        c(m[0][1]),
        c(m[0][2]),
        c(m[1][0]),
        c(m[1][1]),
        c(m[1][2]),
        c(m[2][0]),
        c(m[2][1]),
        c(m[2][2]),
    )
}

fn fonts() -> &'static resvg::usvg::FontdbResolver {
    static FONTS: OnceLock<resvg::usvg::FontdbResolver> = OnceLock::new();
    FONTS.get_or_init(|| {
        resvg::usvg::FontdbResolver::new(|| {
            let mut db = resvg::usvg::fontdb::Database::new();
            for font in Font::ALL {
                db.load_font_data(font.data().to_vec());
            }
            // For characters the bundled fonts lack.
            db.load_system_fonts();
            db
        })
    })
}
fn rasterise(drawing: &svg::Drawing, scale: f64, target: &Path) -> Result<()> {
    use resvg::{tiny_skia, usvg};
    let resolvers = usvg::Resolvers {
        font: fonts(),
        ..Default::default()
    };
    let tree = usvg::Tree::from_str(&drawing.markup, &usvg::Options::default(), &resolvers)
        .map_err(|e| Error::Other(format!("cannot draw text: {e}")))?;
    let size = |v: f64| (v * scale).ceil().clamp(1.0, 16_000.0) as u32;
    let mut pixels = tiny_skia::Pixmap::new(size(drawing.width), size(drawing.height))
        .ok_or_else(|| Error::Other("the text is too large to draw".into()))?;
    let transform = tiny_skia::Transform::from_scale(
        pixels.width() as f32 / drawing.width as f32,
        pixels.height() as f32 / drawing.height as f32,
    );
    resvg::render(&tree, transform, &mut pixels.as_mut());
    pixels
        .save_png(target)
        .map_err(|e| Error::Other(format!("cannot write {}: {e}", target.display())))
}

fn ffmpeg_with_graph(g: &Graph, script: &Path) -> Result<std::process::Command> {
    std::fs::write(script, &g.filter).map_err(io_err(script.display()))?;
    let mut c = media::ffmpeg();
    for input in &g.inputs {
        c.args(input);
    }
    c.arg("-/filter_complex").arg(script);
    Ok(c)
}

/// Renders the picture at one moment as a PNG. `max_side` limits the longer side in pixels.
pub fn frame(
    folder: &Folder,
    project: &Project,
    seq: &Sequence,
    at_ms: Ms,
    max_side: u32,
    target: &Path,
) -> Result<()> {
    let temp = folder.temp_dir()?;
    let longest = seq.width.max(seq.height) as f64;
    let builder = Builder {
        folder,
        project,
        seq,
        temp: temp.path(),
        scale: (max_side as f64 / longest).min(1.0),
    };
    let from = (at_ms.max(0) as f64 * seq.fps as f64 / 1000.0).floor() as i64;
    let graph = builder.video(Frames { from, to: from + 1 })?;
    let mut c = ffmpeg_with_graph(&graph, &temp.path().join("frame.txt"))?;
    c.args([
        "-map",
        "[video]",
        "-frames:v",
        "1",
        "-f",
        "image2",
        "-c:v",
        "png",
        "-update",
        "1",
    ])
    .arg(target);
    media::run(&mut c, &Cancel::default())
}

/// Renders a sequence to an MP4 file. `progress` receives values from 0 to 1.
pub fn export(
    folder: &Folder,
    project: &Project,
    seq: &Sequence,
    options: &ExportOptions,
    target: &Path,
    cancel: &Cancel,
    mut progress: impl FnMut(f64),
) -> Result<()> {
    let total = frame_at(seq.duration_ms(), seq.fps);
    if total == 0 {
        return other("the sequence is empty");
    }
    let temp = folder.temp_dir()?;
    let builder = Builder {
        folder,
        project,
        seq,
        temp: temp.path(),
        scale: if options.quality == Quality::Draft {
            0.5
        } else {
            1.0
        },
    };
    let pieces = builder.pieces(total);
    let (mut videos, mut sounds) = (Vec::new(), Vec::new());
    for (i, piece) in pieces.iter().enumerate() {
        cancel.check()?;
        let sound = temp.path().join(format!("{i}.wav"));
        let graph = builder.audio(*piece)?;
        let mut c = ffmpeg_with_graph(&graph, &temp.path().join(format!("{i}-audio.txt")))?;
        c.args(["-map", "[audio]", "-c:a", "pcm_f32le"]).arg(&sound);
        media::run(&mut c, cancel)?;
        sounds.push(sound);

        let video = temp.path().join(format!("{i}.mp4"));
        let graph = builder.video(*piece)?;
        let mut c = ffmpeg_with_graph(&graph, &temp.path().join(format!("{i}-video.txt")))?;
        c.args(["-map", "[video]"]);
        encoder_args(&mut c, options, seq.fps);
        c.arg(&video);
        let done = piece.from as f64;
        media::run_with_progress(&mut c, cancel, |seconds| {
            let frames = done + seconds * seq.fps as f64;
            progress((frames / total as f64 * 0.97).clamp(0.0, 0.97));
        })?;
        videos.push(video);
    }

    let partial = temp.path().join("final.mp4");
    let mut c = media::ffmpeg();
    for (name, files) in [("videos.txt", &videos), ("sounds.txt", &sounds)] {
        let list = temp.path().join(name);
        write_concat_list(&list, files)?;
        c.args(["-f", "concat", "-safe", "0", "-i"]).arg(list);
    }
    c.args(["-map", "0:v", "-map", "1:a", "-c:v", "copy"])
        .args(["-af", "alimiter=limit=0.97:level=false:latency=true"])
        .args(["-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart"])
        .arg(&partial);
    media::run(&mut c, cancel)?;
    if std::fs::rename(&partial, target).is_err() {
        // The target may be on another disk.
        std::fs::copy(&partial, target).map_err(io_err(target.display()))?;
    }
    progress(1.0);
    Ok(())
}

fn encoder_args(c: &mut std::process::Command, options: &ExportOptions, fps: u32) {
    let (preset, quality) = match options.quality {
        Quality::Draft => ("veryfast", "28"),
        Quality::Standard => ("medium", "20"),
        Quality::High => ("slow", "16"),
    };
    match options.encoder {
        Encoder::X264 => c.args(["-c:v", "libx264", "-preset", preset, "-crf", quality]),
        Encoder::Nvenc => c.args([
            "-c:v",
            "h264_nvenc",
            "-preset",
            "p5",
            "-rc",
            "vbr",
            "-cq",
            quality,
            "-b:v",
            "0",
        ]),
    };
    c.args([
        "-g",
        &(fps * 2).to_string(),
        "-bf",
        "2",
        "-pix_fmt",
        "yuv420p",
    ])
    .args([
        "-colorspace",
        "bt709",
        "-color_primaries",
        "bt709",
        "-color_trc",
        "bt709",
    ])
    .args(["-video_track_timescale", &(fps * 1000).to_string()]);
}

fn write_concat_list(list: &Path, files: &[PathBuf]) -> Result<()> {
    let text: String = files
        .iter()
        .map(|f| {
            let name = f.file_name().unwrap_or_default().to_string_lossy();
            format!("file '{name}'\n")
        })
        .collect();
    std::fs::write(list, text).map_err(io_err(list.display()))
}
