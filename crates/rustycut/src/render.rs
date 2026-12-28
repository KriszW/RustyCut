//! Turns a sequence into a video file, or a single picture, with FFmpeg.
//!
//! Any time range can be rendered on its own. Long edits are rendered in pieces so that only a
//! few source files are open at once, and the pieces are joined without re-encoding.

use crate::evaluate::{
    self, effective_exit, effective_transition, movement, natural_size, played, tail_ms,
};
use crate::folder::Folder;
use crate::gpu::{self, Gpu};
use crate::hdr::{Hdr, escaped};
use crate::look::{self, KeyPlan};
use crate::media::{self, Cancel, Error, Result, io_err, other};
use crate::model::*;
use crate::{stretch, svg};
use resvg::{tiny_skia, usvg};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt::Write;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Mutex, OnceLock};
use std::thread::ScopedJoinHandle;

/// Every open video needs about 150 MB.
const MAX_CLIPS_PER_PIECE: usize = 4;
const AUDIO_RATE: u32 = stretch::RATE;
/// Every thread keeps some pictures in memory.
pub(crate) const DECODER_THREADS: &str = "4";
/// The filters for colour tables round down, so they get values that are half a step higher.
const HALF: f64 = 0.5 / 255.0;
/// Steps per colour in the tables for colours that change over time. It has to be a square number,
/// because the tables are square pictures.
const TABLE_STEPS: u32 = 36;
/// How many of these tables a clip gets.
const MOST_TABLES: i64 = 600;
/// Turns transparency into a grey picture.
const ALPHA: &str = "format=rgba,alphaextract,format=gray";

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
    /// The graphics card if it can do it, otherwise the processor.
    #[default]
    Auto,
    /// The processor. Works everywhere.
    X264,
    /// The graphics card, or the processor if there is none that can do it.
    #[serde(alias = "nvenc")]
    Hardware,
}

/// What draws the picture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Renderer {
    /// The graphics card if there is one and it works, otherwise the processor.
    #[default]
    Auto,
    /// Only the graphics card. Also accepts a driver that imitates one.
    Gpu,
    /// Only the processor.
    Cpu,
}

impl Renderer {
    /// The environment variable `RUSTYCUT_RENDERER` replaces `auto`, for tests and for servers with
    /// a graphics card that should not be used.
    fn chosen(self) -> Renderer {
        let wanted = std::env::var("RUSTYCUT_RENDERER").unwrap_or_default();
        match (self, wanted.as_str()) {
            (Renderer::Auto, "gpu") => Renderer::Gpu,
            (Renderer::Auto, "cpu") => Renderer::Cpu,
            _ => self,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    /// H.264 video. Plays everywhere.
    #[default]
    Mp4,
    /// VP9 video. Smaller, but takes much longer.
    Webm,
    /// A picture that moves, without sound. Only for a few seconds.
    Gif,
    /// Only the sound.
    Mp3,
    /// Only the sound, without any loss.
    Wav,
}

impl Format {
    pub fn extension(self) -> &'static str {
        match self {
            Format::Mp4 => "mp4",
            Format::Webm => "webm",
            Format::Gif => "gif",
            Format::Mp3 => "mp3",
            Format::Wav => "wav",
        }
    }

    fn has_video(self) -> bool {
        !matches!(self, Format::Mp3 | Format::Wav)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct ExportOptions {
    pub quality: Quality,
    pub encoder: Encoder,
    pub renderer: Renderer,
    pub format: Format,
    /// Length of the shorter side in pixels, for example 720. Leave out to keep the size of the
    /// sequence.
    pub size: Option<u32>,
    /// Frames per second. Leave out to keep those of the sequence.
    pub fps: Option<u32>,
}

impl ExportOptions {
    /// The type of the files that contain only a part of the video.
    fn piece_extension(&self) -> &'static str {
        if self.format == Format::Webm {
            "webm"
        } else {
            "mp4"
        }
    }

    /// Decides which encoder is used on this computer for pictures of this size.
    fn with_working_encoder(&self, size: (u32, u32)) -> ExportOptions {
        let mut options = self.clone();
        let on_processor = self.encoder == Encoder::X264 || self.format == Format::Webm;
        options.encoder = if on_processor || hardware_encoder(size).is_none() {
            Encoder::X264
        } else {
            Encoder::Hardware
        };
        options
    }

    /// The sequence with the wanted frame rate, and output pixels per canvas pixel.
    fn prepare(&self, seq: &Sequence) -> Result<(Sequence, f64)> {
        let gif = self.format == Format::Gif;
        let size = self.size.or(gif.then_some(480));
        let fps = self.fps.or(gif.then_some(15));
        if size.is_some_and(|s| !(64..=4320).contains(&s)) {
            return other("the size must be between 64 and 4320");
        }
        if fps.is_some_and(|f| !(1..=120).contains(&f)) {
            return other("fps must be between 1 and 120");
        }
        let mut seq = seq.clone();
        seq.fps = fps.unwrap_or(seq.fps);
        let scale = match size {
            Some(size) => size as f64 / seq.width.min(seq.height) as f64,
            None if self.quality == Quality::Draft => 0.5,
            None => 1.0,
        };
        Ok((seq, scale))
    }
}

/// A half-open range of output frames.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Frames {
    pub from: i64,
    pub to: i64,
}

pub(crate) fn frame_at(ms: Ms, fps: u32) -> i64 {
    (ms as f64 * fps as f64 / 1000.0).round() as i64
}

struct Graph {
    inputs: Vec<Vec<String>>,
    filter: String,
}

/// The filters of one layer. Simple ones are collected in a chain; the others need several streams
/// and are written directly.
struct Layer<'a> {
    graph: &'a mut Graph,
    index: usize,
    /// Label of the stream that the chain starts from.
    from: String,
    chain: Vec<String>,
    labels: usize,
}

impl Layer<'_> {
    fn push(&mut self, filter: impl Into<String>) {
        self.chain.push(filter.into());
    }

    fn label(&mut self) -> String {
        self.labels += 1;
        format!("[l{}n{}]", self.index, self.labels)
    }

    /// Ends the chain and returns the label of its result.
    fn end(&mut self) -> String {
        if !self.chain.is_empty() {
            let to = self.label();
            let chain = std::mem::take(&mut self.chain).join(",");
            let _ = writeln!(self.graph.filter, "{}{chain}{to};", self.from);
            self.from = to;
        }
        self.from.clone()
    }

    fn split<const N: usize>(&mut self) -> [String; N] {
        self.push(format!("split={N}"));
        let chain = std::mem::take(&mut self.chain).join(",");
        let to: [String; N] = std::array::from_fn(|_| self.label());
        let _ = writeln!(self.graph.filter, "{}{chain}{};", self.from, to.concat());
        to
    }

    /// Writes one step with any number of inputs. Its result becomes the current stream.
    fn step(&mut self, inputs: &[&str], filter: &str) -> String {
        let to = self.label();
        let _ = writeln!(self.graph.filter, "{}{filter}{to};", inputs.concat());
        self.from = to.clone();
        to
    }

    /// Makes the layer more transparent where a grey stream of the same size is dark.
    fn multiply_alpha(&mut self, mask: &str) {
        let [picture, copy] = self.split();
        let alpha = self.step(&[&copy], ALPHA);
        let alpha = self.step(&[&alpha, mask], "blend=all_mode=multiply:shortest=1");
        self.step(&[&picture, &alpha], "alphamerge");
    }
}

/// An input for FFmpeg and what has to be done with it.
struct Tables {
    arguments: Vec<String>,
    filter: String,
}

#[derive(Clone, Copy)]
pub(crate) struct Builder<'a> {
    pub folder: &'a Folder,
    pub project: &'a Project,
    pub seq: &'a Sequence,
    pub temp: &'a Path,
    /// Output pixels per canvas pixel.
    pub scale: f64,
}

/// Where to begin reading a video, in seconds of the file.
pub(crate) struct VideoStart {
    /// The position that belongs to the first picture.
    pub source: f64,
    /// How much earlier to begin, because the picture that is visible at that moment can have
    /// started before it.
    pub early: f64,
    pub length: f64,
}

/// `local` is the time since the beginning of the clip in seconds.
pub(crate) fn video_start(clip: &Clip, media: &MediaProps, local: f64, fps: f64) -> VideoStart {
    let clip_end = clip.duration_ms as f64 / 1000.0;
    // Under a transition only the last frame is needed.
    let from = local.min(clip_end - 1.0 / fps).max(0.0);
    let position = |local: f64| played(clip, local * 1000.0) / 1000.0;
    let source = media.source_in_ms as f64 / 1000.0 + position(from);
    VideoStart {
        source,
        early: source.min(0.5),
        length: position(clip_end + 1.0 / fps) - position(from),
    }
}

/// When a picture of a video is shown, in units of its time base, as an expression of `PTS`.
/// `start` is the time in the stream that belongs to `local`, both in seconds.
pub(crate) fn retimed(clip: &Clip, local: f64, start: f64) -> String {
    let keys = clip.keyframes.iter();
    let keys: Vec<f64> = keys
        .filter(|k| k.property == KeyframeProperty::Speed)
        .map(|k| k.at_ms as f64)
        .collect();
    if keys.is_empty() {
        let speed = evaluate::speed_at(clip, 0.0);
        return format!("(PTS-{}/TB)/{}", num(start), num(speed));
    }
    // Short straight lines are close enough to any curve.
    let steps = (300 / keys.len()).clamp(1, 24);
    let mut moments = vec![0.0, clip.duration_ms as f64];
    for pair in keys.windows(2) {
        let part = (pair[1] - pair[0]) / steps as f64;
        moments.extend((0..=steps).map(|i| pair[0] + part * i as f64));
    }
    moments.sort_by(f64::total_cmp);
    moments.dedup_by(|a, b| (*a - *b).abs() < 0.01);
    let first = played(clip, local * 1000.0);
    let place = |ms: f64| {
        let source = (played(clip, ms) - first) / 1000.0;
        (source, ms / 1000.0 - local)
    };
    let mut parts: Vec<(f64, String)> = moments
        .windows(2)
        .map(|pair| {
            let ((from, a), (to, b)) = (place(pair[0]), place(pair[1]));
            let slope = (b - a) / (to - from);
            (
                to,
                format!("{}+(ld(0)-{})*{}", num(a), num(from), num(slope)),
            )
        })
        .collect();
    if let Some(last) = parts.last_mut() {
        last.0 = f64::MAX;
    }
    let line = choose(&parts, "ld(0)");
    format!("'(st(0,PTS*TB-{})*0+{line})/TB'", num(start))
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

/// [`Easing::at`] as an FFmpeg expression.
fn ease_expr(easing: Easing, p: &str) -> String {
    let p = format!("st(0,clip({p},0,1))");
    match easing {
        Easing::Linear => format!("({p})"),
        Easing::EaseInOut => format!("({p}*ld(0)*(3-2*ld(0)))"),
        Easing::EaseIn => format!("({p}*ld(0))"),
        Easing::EaseOut => format!("({p}*(2-ld(0)))"),
        Easing::Back => format!("({p}*0+1+2.7*pow(ld(0)-1,3)+1.7*pow(ld(0)-1,2))"),
        Easing::Hold => "0".into(),
    }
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
    if keys.len() == 1 {
        return (num(last.value), false);
    }
    // Each part ends at the given second.
    let seconds = |k: &Keyframe| k.at_ms as f64 / 1000.0;
    let mut parts = vec![(seconds(keys[0]), num(keys[0].value))];
    for pair in keys.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let (from, to) = (seconds(a), seconds(b));
        if to <= from {
            continue;
        }
        let p = format!("({t}-{})/{}", num(from), num(to - from));
        let p = ease_expr(a.easing, &p);
        let value = format!("{}+{}*{p}", num(a.value), num(b.value - a.value));
        parts.push((to, value));
    }
    parts.push((f64::MAX, num(last.value)));
    (choose(&parts, t), true)
}

/// Picks the part that contains `t`. FFmpeg only accepts about 90 conditions inside each other, so
/// they form a balanced tree.
fn choose(parts: &[(f64, String)], t: &str) -> String {
    if let [(_, value)] = parts {
        return value.clone();
    }
    let (left, right) = parts.split_at(parts.len() / 2);
    let border = num(left[left.len() - 1].0);
    format!(
        "if(lt({t},{border}),{},{})",
        choose(left, t),
        choose(right, t)
    )
}

impl Builder<'_> {
    pub fn output_size(&self) -> (u32, u32) {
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
                let asset = clip.media().and_then(|m| self.project.asset(&m.asset_id));
                let only_sound = asset.is_some_and(|a| a.kind == AssetKind::Audio);
                if shown.from >= shown.to || only_sound {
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
        let (nw, nh) = natural_size(self.project, self.seq, clip);
        let t = &clip.transform;

        let max_scale = evaluate::largest_scale(clip);
        let k = self.scale * max_scale;

        let mut l = Layer {
            from: format!("[{}:v:0]", g.inputs.len()),
            graph: g,
            index,
            chain: Vec::new(),
            labels: 0,
        };
        let mut untagged_hd = false;
        let mut hdr = None;
        // Videos are always solid.
        let mut can_be_transparent = true;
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
                    l.graph.inputs.push(still_input(path, fps));
                } else {
                    let VideoStart {
                        source,
                        early,
                        length,
                    } = video_start(clip, m, local_start, fps);
                    // Without an offset, FFmpeg decodes all clips at once and keeps the pictures
                    // until it is their turn.
                    let offset = (shown.from - range.from) as f64 / fps;
                    l.graph.inputs.push(vec![
                        "-threads".into(),
                        DECODER_THREADS.into(),
                        "-itsoffset".into(),
                        num(offset),
                        "-ss".into(),
                        num(source - early),
                        "-t".into(),
                        num(offset + early + length),
                        "-format_whitelist".into(),
                        media::FORMATS.into(),
                        "-i".into(),
                        path,
                    ]);
                    // Under a transition only the last picture is needed.
                    let last = clip.duration_ms as f64 / 1000.0 - 1.0 / fps;
                    let local = local_start.min(last).max(0.0);
                    l.push(format!("setpts={}", retimed(clip, local, offset + early)));
                    untagged_hd = media::is_untagged_hd(asset);
                    hdr = Hdr::of(asset);
                    can_be_transparent = false;
                }
            }
            ClipContent::Text(text) if text.is_animated() => {
                let list = self.animated_text(clip, text, first, shown, k)?;
                l.graph.inputs.push(vec![
                    "-f".into(),
                    "concat".into(),
                    "-safe".into(),
                    "0".into(),
                    "-i".into(),
                    list.to_string_lossy().into_owned(),
                ]);
            }
            ClipContent::Adjustment => {
                // Only says where the picture underneath changes.
                let white = format!("color=c=white:s=2x2:r={fps}:d={}", num(1.0 / fps));
                let input = ["-f", "lavfi", "-i", &white].map(String::from);
                l.graph.inputs.push(input.to_vec());
            }
            ClipContent::Text(_) | ClipContent::Shape(_) => {
                let drawing = match &clip.content {
                    ClipContent::Text(text) => svg::text(text),
                    ClipContent::Shape(shape) => svg::shape(shape),
                    ClipContent::Media(_) | ClipContent::Adjustment => unreachable!(),
                };
                let path = self.temp.join(format!("{}.png", clip.id));
                if !path.exists() {
                    save(&rasterise(&drawing, k)?, &path)?;
                }
                l.graph
                    .inputs
                    .push(still_input(path.to_string_lossy().into_owned(), fps));
            }
        }
        l.push(format!("fps={fps}:start_time=0"));
        // Hold the last frame so rounding or a transition never leaves a hole.
        l.push("tpad=stop=-1:stop_mode=clone");
        l.push(format!("trim=end_frame={count}"));
        // From here on `t` is the time since the clip started.
        l.push(format!("setpts=N+{}", shown.from - first));

        let (cw, ch) = (
            1.0 - t.crop_left - t.crop_right,
            1.0 - t.crop_top - t.crop_bottom,
        );
        let size = |v: f64| (v * k).round().clamp(1.0, 16_000.0);
        let (width, height) = (size(nw * cw), size(nh * ch));
        let cropped = cw < 1.0 || ch < 1.0;
        // Newer versions of FFmpeg ignore `setparams` for conversions that they add themselves.
        let matrix = if untagged_hd {
            ":in_color_matrix=bt709"
        } else {
            ""
        };
        // Exact borders and clean edges need the colours of every single pixel before scaling.
        let asset = clip.media().and_then(|m| self.project.asset(&m.asset_id));
        let hiding = asset.filter(|a| !a.hidden_areas.is_empty());
        let colors_first = cropped || clip.key.is_some() || hiding.is_some();
        let mut scale = format!("scale={width}:{height}:flags=bicubic");
        if colors_first {
            if let Some(hdr) = hdr {
                l.push(hdr.filters("")?);
            } else if untagged_hd {
                l.push(format!("scale={}", &matrix[1..]));
            }
            l.push("format=rgba");
        }
        if let Some(asset) = hiding {
            self.hide(&mut l, asset, clip, shown, range)?;
        }
        if cropped {
            l.push(format!(
                "crop=w='max(1,iw*{})':h='max(1,ih*{})':x='iw*{}':y='ih*{}'",
                num(cw),
                num(ch),
                num(t.crop_left),
                num(t.crop_top)
            ));
        }
        let mut visible = (width, height);
        if let Some(asset) = asset.filter(|_| !cropped) {
            let part = self.visible_part(clip, shown, first, (nw, nh));
            let column = trim(asset.width, width, part.0);
            let row = trim(asset.height, height, part.1);
            if column.is_some() || row.is_some() {
                // If the file is not what it was, for example because it was replaced, all of it is
                // used.
                let same = format!("eq(iw,{})*eq(ih,{})", asset.width, asset.height);
                let part = |cut: Option<(u32, f64)>, name: &str, full: f64| match cut {
                    None => (name.to_string(), num(full)),
                    Some((kept, size)) => (
                        format!("if({same},{kept},{name})"),
                        format!("if(eq({name},{kept}),{size},{full})"),
                    ),
                };
                let (columns, new_width) = part(column, "iw", width);
                let (rows, new_height) = part(row, "ih", height);
                l.push(format!("crop=w='{columns}':h='{rows}'"));
                scale = format!("scale=w='{new_width}':h='{new_height}':flags=bicubic");
                visible = (column.map_or(width, |c| c.1), row.map_or(height, |r| r.1));
            }
        }
        match hdr.filter(|_| !colors_first) {
            Some(hdr) => scale = hdr.filters(&scale["scale=".len()..])?,
            None if !colors_first => scale += matrix,
            None => {}
        }
        l.push(scale);
        // Keying is more exact in whatever format the scaled picture has.
        if !colors_first {
            l.push("format=rgba");
        }
        l.push("setsar=1");
        if let Some(plan) = clip.key.as_ref().and_then(KeyPlan::new) {
            if can_be_transparent {
                let [picture, copy] = l.split();
                let alpha = l.step(&[&copy], ALPHA);
                l.from = picture;
                l.push("format=rgb24,format=rgba");
                chroma_key(&mut l, &plan);
                l.multiply_alpha(&alpha);
            } else {
                chroma_key(&mut l, &plan);
            }
        }
        // Pictures that belong to this layer repeat like every other still.
        let clock = format!("trim=end_frame={count},setpts=N+{}", shown.from - first);
        let still = |l: &mut Layer, name: &str, markup: String| -> Result<String> {
            let path = self.temp.join(format!("{}-{name}.png", clip.id));
            if !path.exists() {
                let drawing = svg::Drawing {
                    markup,
                    width: nw * cw,
                    height: nh * ch,
                };
                save(&rasterise(&drawing, k)?, &path)?;
            }
            let input = format!("[{}:v:0]", l.graph.inputs.len());
            let path = path.to_string_lossy().into_owned();
            l.graph.inputs.push(still_input(path, fps));
            Ok(input)
        };
        let hold = format!(
            "format=rgba,scale={width}:{height},fps={fps},tpad=stop=-1:stop_mode=clone,{clock}"
        );
        if let Some(area) = &clip.look_area {
            l.push("format=gbrap");
            let [plain, changed] = l.split();
            l.from = changed;
            self.effects(clip, max_scale, &mut l, first, shown)?;
            l.push("format=gbrap");
            let changed = l.end();
            let input = still(&mut l, "look-area", svg::mask(area, nw * cw, nh * ch))?;
            let (w, h) = visible;
            let share = l.step(
                &[&input],
                &format!("{hold},crop={w}:{h},{ALPHA},format=gbrap"),
            );
            l.step(&[&plain, &changed, &share], "maskedmerge,format=rgba");
        } else if !clip.is_adjustment() {
            self.effects(clip, max_scale, &mut l, first, shown)?;
        }
        if clip.effects.vignette > 0.0 {
            let picture = l.end();
            let markup = svg::vignette(clip.effects.vignette, nw * cw, nh * ch);
            let input = still(&mut l, "vignette", markup)?;
            let (w, h) = visible;
            let dark = l.step(&[&input], &format!("{hold},crop={w}:{h}"));
            let centered = "overlay=x=(W-w)/2:y=(H-h)/2:format=rgb,format=rgba";
            l.step(&[&picture, &dark], centered);
        }
        if let Some(mask) = &clip.mask {
            let picture = l.end();
            let input = still(&mut l, "mask", svg::mask(mask, nw * cw, nh * ch))?;
            let mask = l.step(&[&input], &format!("{hold},{ALPHA}"));
            l.from = picture;
            l.multiply_alpha(&mask);
        }
        if t.flip_h {
            l.push("hflip");
        }
        if t.flip_v {
            l.push("vflip");
        }

        // Movements, each with its progress as an expression of the time since the clip started.
        let entering = effective_transition(clip).map(|(kind, d)| (kind, d, false));
        let leaving = effective_exit(clip).map(|(kind, d)| (kind, d, true));
        let moves: Vec<_> = entering
            .into_iter()
            .chain(leaving)
            .map(|(kind, d, leaving)| {
                let seconds = num(d as f64 / 1000.0);
                let end = num(clip.duration_ms as f64 / 1000.0);
                let progress = move |t: &str| {
                    if leaving {
                        format!("({end}-{t})/{seconds}")
                    } else {
                        format!("{t}/{seconds}")
                    }
                };
                (movement(kind, leaving), d, leaving, progress)
            })
            .collect();

        for (m, d, leaving, progress) in &moves {
            if m.fade {
                l.push(if *leaving {
                    fade("out", clip.duration_ms - d, *d)
                } else {
                    fade("in", 0, *d)
                });
            }
            let done = ease_expr(Easing::EaseInOut, &progress("T"));
            // One row or column is enough for a straight edge.
            let (w, h, visible) = match m.cover {
                Some(side) => {
                    let (w, h) = if side % 2 == 1 {
                        (width, 2.0)
                    } else {
                        (2.0, height)
                    };
                    let (at, size) = if side % 2 == 1 {
                        ("X", width)
                    } else {
                        ("Y", height)
                    };
                    let visible = if side == 0 || side == 3 {
                        format!("gte({at}+0.5,{size}*(1-{done}))")
                    } else {
                        format!("lt({at}+0.5,{size}*{done})")
                    };
                    (w, h, visible)
                }
                None if m.circle => {
                    let (x, y) = (width / 2.0, height / 2.0);
                    let radius = num(x.hypot(y));
                    let visible = format!("lte(hypot(X+0.5-{x},Y+0.5-{y}),{radius}*{done})");
                    (width, height, visible)
                }
                None => continue,
            };
            let picture = l.end();
            let when = if *leaving {
                format!("gte(t,{})", num((clip.duration_ms - d) as f64 / 1000.0))
            } else {
                format!("lt(t,{})", num(*d as f64 / 1000.0))
            };
            let mask = l.step(
                &[],
                &format!(
                    "color=s={w}x{h}:r={fps},format=gray,{clock},lut=y=255,geq=lum='255*{visible}':enable='{when}',scale={width}:{height}:flags=neighbor"
                ),
            );
            l.from = picture;
            l.multiply_alpha(&mask);
        }

        let (opacity, blinking) = property_expr(clip, KeyframeProperty::Opacity, "T");
        if blinking {
            let picture = l.end();
            let mask = l.step(
                &[],
                &format!(
                    "color=s=2x2:r={fps},format=gray,{clock},geq=lum='255*clip({opacity},0,1)',scale={width}:{height}:flags=neighbor"
                ),
            );
            l.from = picture;
            l.multiply_alpha(&mask);
        } else if opacity != "1" {
            l.push(format!("colorchannelmixer=aa='{opacity}'"));
        }
        if clip.fade_in_ms > 0 {
            l.push(fade("in", 0, clip.fade_in_ms));
        }
        if clip.fade_out_ms > 0 {
            let start = clip.duration_ms - clip.fade_out_ms;
            if start < 0 {
                // The fade is longer than the clip, so it is already partly transparent at the
                // beginning. FFmpeg cannot start in the middle of a fade.
                let first = clip.duration_ms as f64 / clip.fade_out_ms as f64;
                l.push(format!("colorchannelmixer=aa={}", num(first)));
            }
            l.push(fade(
                "out",
                start.max(0),
                clip.fade_out_ms.min(clip.duration_ms),
            ));
        }

        let left = |progress: &str| format!("(1-{})", ease_expr(Easing::EaseInOut, progress));
        let (mut rotation, mut spinning) = property_expr(clip, KeyframeProperty::Rotation, "t");
        for (m, _, _, progress) in moves.iter().filter(|(m, ..)| m.rotation != 0.0) {
            spinning = true;
            rotation = format!("({rotation})+{}*{}", num(m.rotation), left(&progress("t")));
        }
        if spinning {
            l.push(format!(
                "rotate=a='({rotation})*PI/180':ow='hypot(iw,ih)':oh=ow:c=none"
            ));
        } else if rotation != "0" {
            let a = format!("({rotation})*PI/180");
            l.push(format!(
                "rotate=a='{a}':ow='rotw({a})':oh='roth({a})':c=none"
            ));
        }

        // A changing size has to come last because later filters expect a fixed size.
        let (scale, mut zooming) = property_expr(clip, KeyframeProperty::Scale, "t");
        let mut factor = format!("({scale})/{}", num(max_scale));
        for (m, _, _, progress) in moves.iter().filter(|(m, ..)| m.scale != 1.0) {
            zooming = true;
            let easing = if m.overshoot {
                Easing::Back
            } else {
                Easing::EaseInOut
            };
            let grown = ease_expr(easing, &progress("t"));
            let _ = write!(factor, "*({}+{}*{grown})", num(m.scale), num(1.0 - m.scale));
        }
        if zooming {
            l.push(format!(
                "scale=w='max(1,round(iw*{factor}))':h='max(1,round(ih*{factor}))':eval=frame:flags=bilinear"
            ));
        }
        l.push(format!("setpts=PTS+{}", first - range.from));

        let now = format!("(t-{})", num((first - range.from) as f64 / fps));
        let (mut x, _) = property_expr(clip, KeyframeProperty::X, &now);
        let (mut y, _) = property_expr(clip, KeyframeProperty::Y, &now);
        for (m, _, _, progress) in &moves {
            for (value, distance) in [(&mut x, m.x), (&mut y, m.y)] {
                if distance != 0.0 {
                    *value = format!("({value})+{}*{}", num(distance), left(&progress(&now)));
                }
            }
        }
        let layer = l.end();
        let place = format!(
            "overlay=x='W*(0.5+({x}))-w/2':y='H*(0.5+({y}))-h/2':eof_action=pass:format=rgb"
        );
        let (base, next) = (format!("[base{index}]"), format!("[base{}]", index + 1));
        let mode = blend_mode(clip.effects.blend);
        if clip.is_adjustment() {
            let (w, h) = self.output_size();
            let empty = l.step(
                &[],
                &format!(
                    "color=c=black@0:s={w}x{h}:r={fps},format=rgba,trim=end_frame={},setpts=N",
                    range.to - range.from
                ),
            );
            // The same moments of both, first counted from the start of the clip.
            let (from, to) = (shown.from - range.from, shown.to - range.from);
            let part = format!("trim=start_frame={from}:end_frame={to},setpts=N");
            l.step(&[&empty, &layer], &place);
            l.push(&*part);
            let [colors, shape] = l.split();
            let alpha = l.step(&[&shape], ALPHA);
            l.from = base;
            let [under, below] = l.split();
            l.from = below;
            l.push(format!("{part}+{}", shown.from - first));
            let blend = |mode: &str| format!("blend=all_mode={mode},format=rgba");
            let unchanged = mode.map(|_| {
                let [unchanged, changed] = l.split();
                l.from = unchanged;
                l.push("setpts=N");
                let unchanged = l.end();
                l.from = changed;
                unchanged
            });
            self.effects(clip, max_scale, &mut l, first, shown)?;
            l.push("setpts=N,format=rgba");
            let changed = l.end();
            // The vignette made the white picture darker.
            let mut mixed = l.step(&[&changed, &colors], &blend("multiply"));
            if let (Some(mode), Some(unchanged)) = (mode, unchanged) {
                mixed = l.step(&[&unchanged, &mixed], &blend(mode));
            }
            l.step(&[&mixed, &alpha], "alphamerge");
            l.push(format!("setpts=N+{from}"));
            let changed = l.end();
            let _ = writeln!(
                l.graph.filter,
                "{under}{changed}overlay=eof_action=pass:format=rgb{next};"
            );
            return Ok(());
        }
        let Some(mode) = mode else {
            let _ = writeln!(g.filter, "{base}{layer}{place}{next};");
            return Ok(());
        };
        // The colours are mixed on the whole canvas first. Then the result covers the picture
        // underneath where the layer is visible.
        let (w, h) = self.output_size();
        // Added light gets weaker with the opacity, so black stands for nothing there.
        let adding = clip.effects.blend == BlendMode::Add;
        let nothing = if adding { "black" } else { "black@0" };
        let empty = l.step(
            &[],
            &format!(
                "color=c={nothing}:s={w}x{h}:r={fps},format=rgba,trim=end_frame={},setpts=N",
                range.to - range.from
            ),
        );
        let colors = l.step(&[&empty, &layer], &place);
        if adding {
            let _ = writeln!(
                g.filter,
                "{base}{colors}blend=all_mode={mode},format=rgba{next};"
            );
            return Ok(());
        }
        let [colors, shape] = l.split();
        let alpha = l.step(&[&shape], ALPHA);
        l.from = base;
        let [under, below] = l.split();
        let mixed = l.step(
            &[&below, &colors],
            &format!("blend=all_mode={mode},format=rgba"),
        );
        let mixed = l.step(&[&mixed, &alpha], "alphamerge");
        let _ = writeln!(g.filter, "{under}{mixed}overlay=format=rgb{next};");
        Ok(())
    }

    /// How much of a picture is ever on the canvas, as a share of its width and height around its
    /// centre. A wide video that fills a vertical canvas is three times as wide as the canvas, and
    /// enlarging all of it would take most of the time of an export.
    fn visible_part(
        &self,
        clip: &Clip,
        shown: Frames,
        first: i64,
        (width, height): (f64, f64),
    ) -> (f64, f64) {
        let covers = [
            effective_transition(clip).map(|(kind, _)| movement(kind, false)),
            effective_exit(clip).map(|(kind, _)| movement(kind, true)),
        ]
        .iter()
        .flatten()
        .any(|m| m.cover.is_some() || m.circle);
        // These depend on where the edges of the picture are.
        if covers || clip.mask.is_some() {
            return (1.0, 1.0);
        }
        let (w, h) = (self.seq.width as f64, self.seq.height as f64);
        let mut half = (0.0f64, 0.0f64);
        for n in shown.from..shown.to {
            let local = (n - first) as f64 * 1000.0 / self.seq.fps as f64;
            let l = evaluate::layer("", clip, local);
            let (sin, cos) = l.rotation.to_radians().sin_cos();
            // The canvas as seen from the centre of the picture.
            let (x, y) = (-l.x * w, -l.y * h);
            let (x, y) = (x * cos + y * sin, y * cos - x * sin);
            let (sin, cos) = (sin.abs(), cos.abs());
            half.0 = half.0.max((x.abs() + (w * cos + h * sin) / 2.0) / l.scale);
            half.1 = half.1.max((y.abs() + (w * sin + h * cos) / 2.0) / l.scale);
        }
        // Blurring also uses what is around a pixel.
        let around = 8.0 + 4.0 * evaluate::largest_blur(clip);
        let share = |half: f64, size: f64| (2.0 * (half + around) / size).min(1.0);
        (share(half.0, width), share(half.1, height))
    }

    /// Blurs the hidden areas of a file before anything else happens to its picture. Where they are
    /// comes from a small video with one grey picture for every picture of the result.
    fn hide(
        &self,
        l: &mut Layer,
        asset: &Asset,
        clip: &Clip,
        shown: Frames,
        range: Frames,
    ) -> Result<()> {
        const LONGEST: f64 = 480.0;
        let fps = self.seq.fps as f64;
        let first = frame_at(clip.start_ms, self.seq.fps);
        let areas = |n: i64| {
            let layer = evaluate::layer("", clip, (n - first) as f64 * 1000.0 / fps);
            asset.hidden_at(layer.source_ms as f64)
        };
        let (width, height) = (asset.width.max(1), asset.height.max(1));
        let radius = (shown.from..shown.to)
            .flat_map(areas)
            .map(|[_, _, w, h]| (w * width as f64).max(h * height as f64) / 2.0)
            .fold(0.0, f64::max);
        if radius <= 0.0 {
            return Ok(());
        }

        let small = (LONGEST / width.max(height) as f64).min(1.0);
        let size = |v: u32| ((v as f64 * small).round() as usize).max(2);
        let (w, h) = (size(width), size(height));
        let path = self
            .temp
            .join(format!("{}-{}-hidden.mkv", clip.id, shown.from));
        let mut c = media::ffmpeg();
        c.args(["-f", "rawvideo", "-pix_fmt", "gray"])
            .args(["-s", &format!("{w}x{h}"), "-r", &num(fps), "-i", "pipe:0"])
            .args(["-c:v", "ffv1"])
            .arg(&path);
        media::write_to(&mut c, |to| {
            for n in shown.from..shown.to {
                let picture = hidden_picture(w, h, areas(n));
                to.write_all(&picture).map_err(io_err(path.display()))?;
            }
            Ok(())
        })?;

        let offset = num((shown.from - range.from) as f64 / fps);
        let input = format!("[{}:v:0]", l.graph.inputs.len());
        let arguments = ["-itsoffset", &offset, "-i", &path.to_string_lossy()];
        l.graph.inputs.push(arguments.map(String::from).to_vec());
        // Both need the same size, even if the file is not what it was.
        l.push(format!("scale={width}:{height},setsar=1,format=gbrap"));
        let [picture, copy] = l.split();
        let sigma = num(0.35 * radius);
        let blurred = l.step(&[&copy], &format!("gblur=sigma={sigma}:steps=3"));
        let count = shown.to - shown.from;
        let share = l.step(
            &[&input],
            &format!(
                "setpts=PTS-{offset}/TB,fps={fps}:start_time=0,tpad=stop=-1:stop_mode=clone,\
                 trim=end_frame={count},setpts=N+{},format=gray,\
                 scale={width}:{height}:flags=bilinear,setsar=1,format=gbrap",
                shown.from - first
            ),
        );
        l.step(&[&picture, &blurred, &share], "maskedmerge,format=rgba");
        Ok(())
    }

    /// Draws a picture for every change of a text and lists them with their durations.
    fn animated_text(
        &self,
        clip: &Clip,
        text: &TextProps,
        first: i64,
        shown: Frames,
        scale: f64,
    ) -> Result<PathBuf> {
        let fps = self.seq.fps as f64;
        let mut pictures: Vec<(String, i64)> = Vec::new();
        let mut last = String::new();
        for n in shown.from..shown.to {
            let at = ((n - first) as f64 * 1000.0 / fps).round() as Ms;
            let drawing = svg::text_at(text, at, clip.duration_ms);
            if drawing.markup != last {
                let name = format!("{}-{n}.png", clip.id);
                save(&rasterise(&drawing, scale)?, &self.temp.join(&name))?;
                pictures.push((name, 0));
                last = drawing.markup;
            }
            if let Some(picture) = pictures.last_mut() {
                picture.1 += 1;
            }
        }
        let mut list = String::from("ffconcat version 1.0\n");
        for (name, frames) in pictures {
            let _ = write!(
                list,
                "file '{name}'\noption framerate {fps}\nduration {}\n",
                num(frames as f64 / fps)
            );
        }
        let path = self
            .temp
            .join(format!("{}-{}.ffconcat", clip.id, shown.from));
        std::fs::write(&path, list).map_err(io_err(path.display()))?;
        Ok(path)
    }

    /// The file with a look from the project.
    pub fn lut_path(&self, asset_id: &str) -> Result<PathBuf> {
        match self.project.asset(asset_id) {
            Some(asset) => self.folder.asset_path(asset),
            None => other("the file with the look is not part of the project"),
        }
    }

    /// The same arithmetic as `Grade` in look.rs and the CSS filter functions.
    fn effects(
        &self,
        clip: &Clip,
        max_scale: f64,
        chain: &mut Layer,
        first: i64,
        shown: Frames,
    ) -> Result<()> {
        let e = &clip.effects;
        if e.sharpen > 0.0 {
            // The matrix only takes whole numbers.
            let (middle, side) = look::sharpen_kernel(e.sharpen);
            let (m, n) = ((middle * 1000.0).round(), (side * 1000.0).round());
            let planes =
                |name: &str, value: &str| [0, 1, 2].map(|p| format!("{p}{name}={value}")).join(":");
            chain.push(format!(
                "format=gbrap,convolution={}:{},format=rgba",
                planes("m", &format!("'0 {n} 0 {n} {m} {n} 0 {n} 0'")),
                planes("rdiv", "0.001")
            ));
        }
        // Frames at which the colours have a certain value.
        let mut unused = Effects::default();
        let keys = clip.keyframes.iter().filter(|k| {
            k.property != KeyframeProperty::Blur && k.property.effect(&mut unused).is_some()
        });
        let keys: Vec<i64> = keys
            .map(|k| first + frame_at(k.at_ms, self.seq.fps))
            .collect();
        if let (Some(from), Some(to)) = (keys.iter().min(), keys.iter().max()) {
            let picture = chain.end();
            let input = self.moving_colors(clip, first, shown, (*from, *to))?;
            let label = format!("[{}:v:0]", chain.graph.inputs.len());
            chain.graph.inputs.push(input.arguments);
            let tables = chain.step(&[&label], &input.filter);
            chain.step(
                &[&picture, &tables],
                "haldclut=interp=trilinear,format=rgba",
            );
        } else {
            self.still_colors(clip, chain)?;
        }
        // It grows with a picture, but not with an area in which something else is blurred.
        let grown = if clip.is_adjustment() { 1.0 } else { max_scale };
        let sigma = |blur: f64| num(blur * self.scale * grown);
        let blurs = |k: &Keyframe| k.property == KeyframeProperty::Blur;
        if clip.keyframes.iter().any(blurs) {
            let name = format!("blur{}", chain.index);
            let path = self.temp.join(format!("{}-{}.txt", clip.id, shown.from));
            let mut text = String::new();
            let fps = self.seq.fps as f64;
            for n in shown.from - first..shown.to - first {
                let at = n as f64 / fps;
                let blur = evaluate::animated(clip, KeyframeProperty::Blur, at * 1000.0);
                // The filter cannot do nothing.
                let blur = sigma(blur.max(0.02));
                // A little early, or rounding could make it a frame late.
                let _ = writeln!(
                    text,
                    "{:.5} gblur@{name} sigma {blur};",
                    (at - 0.2 / fps).max(0.0)
                );
            }
            std::fs::write(&path, text).map_err(io_err(path.display()))?;
            chain.push(format!("sendcmd=f={}", escaped(&path)));
            chain.push(format!("gblur@{name}=sigma=0.02"));
        } else if e.blur > 0.0 {
            chain.push(format!("gblur=sigma={}", sigma(e.blur)));
        }
        Ok(())
    }

    /// Colours that change over time, as pictures with a table for every frame.
    fn moving_colors(
        &self,
        clip: &Clip,
        first: i64,
        shown: Frames,
        (from, to): (i64, i64),
    ) -> Result<Tables> {
        let within = |n: i64| n.clamp(shown.from, shown.to - 1);
        let (from, to) = (within(from), within(to));
        // Slow changes do not need a table for every frame.
        let every = (to - from) / MOST_TABLES + 1;
        let e = &clip.effects;
        let lut = (!e.lut.is_empty())
            .then(|| media::read_lut(&self.lut_path(&e.lut)?))
            .transpose()?;
        let steps = TABLE_STEPS as usize;
        let mut pixels = Vec::new();
        let mut n = from;
        while n <= to {
            let local = (n - first) as f64 * 1000.0 / self.seq.fps as f64;
            let now = evaluate::effects_at(clip, local);
            let grade = look::Grade::new(&now);
            for i in 0..steps.pow(3) {
                let place = [i % steps, i / steps % steps, i / steps / steps];
                let mut color = grade.at(place.map(|v| v as f64 / (steps - 1) as f64));
                if let Some(lut) = &lut {
                    let full = lut.at(color.map(|v| v as f32));
                    for (own, full) in color.iter_mut().zip(full) {
                        *own += (full as f64 - *own) * now.lut_strength;
                    }
                }
                pixels.extend(color.map(|v| (v * 255.0).round() as u8));
            }
            n += every;
        }
        let path = self.temp.join(format!("{}-{}.rgb", clip.id, shown.from));
        std::fs::write(&path, pixels).map_err(io_err(path.display()))?;
        let side = (steps.pow(3) as f64).sqrt().round() as i64;
        let fps = self.seq.fps;
        let arguments = [
            "-f",
            "rawvideo",
            "-pixel_format",
            "rgb24",
            "-video_size",
            &format!("{side}x{side}"),
            "-framerate",
            &fps.to_string(),
            "-i",
            &path.to_string_lossy(),
        ];
        Ok(Tables {
            arguments: arguments.map(String::from).to_vec(),
            filter: format!(
                "setpts=N*{every},fps={fps}:start_time=0,tpad=start={}:start_mode=clone,setpts=N+{}",
                from - shown.from,
                shown.from - first
            ),
        })
    }

    fn still_colors(&self, clip: &Clip, chain: &mut Layer) -> Result<()> {
        let e = &clip.effects;
        if let Some(curves) = look::curves(e) {
            let channel = |c: &look::Curve| {
                format!(
                    "'maxval*({f}+(1-{f})*(st(0,clip(val/maxval*{g},0,1))+{s}*ld(0)*pow(1-ld(0),2)+{h}*pow(ld(0),2)*(1-ld(0))))'",
                    f = num(c.floor),
                    g = num(c.gain),
                    s = num(c.shadows),
                    h = num(c.highlights)
                )
            };
            let [r, g, b] = [0, 1, 2].map(|i| channel(&curves[i]));
            chain.push(format!("lutrgb=r={r}:g={g}:b={b}"));
        }
        if e.brightness != 1.0 || e.contrast != 1.0 {
            let f = format!(
                "'clip((clip(val*{},0,255)-127.5)*{}+127.5,0,255)'",
                num(e.brightness),
                num(e.contrast)
            );
            chain.push(format!("lutrgb=r={f}:g={f}:b={f}"));
        }
        if e.saturation != 1.0 {
            chain.push(matrix(look::saturation(e.saturation)));
        }
        if e.hue != 0.0 {
            chain.push(matrix(look::hue(e.hue)));
        }
        let table = |name: &str, text: &dyn Fn() -> Result<String>| -> Result<String> {
            let path = self.temp.join(format!("{}-{name}.cube", clip.id));
            if !path.exists() {
                std::fs::write(&path, text()?).map_err(io_err(path.display()))?;
            }
            Ok(escaped(&path))
        };
        if let Some([r, g, b]) = look::tables(e) {
            let file = table("tables", &|| {
                let mut text = format!("LUT_1D_SIZE {}\n", look::TABLE);
                for ((r, g), b) in r.iter().zip(&g).zip(&b) {
                    let [r, g, b] = [r, g, b].map(|v| v + HALF);
                    let _ = writeln!(text, "{r:.6} {g:.6} {b:.6}");
                }
                Ok(text)
            })?;
            chain.push(format!("lut1d=file={file}:interp=linear"));
        }
        if !e.lut.is_empty() && e.lut_strength > 0.0 {
            let file = table("lut", &|| {
                let mut lut = media::read_lut(&self.lut_path(&e.lut)?)?.weaker(e.lut_strength);
                for value in lut.colors.iter_mut().flatten() {
                    *value += HALF as f32;
                }
                Ok(lut.text())
            })?;
            chain.push(format!("lut3d=file={file}:interp=trilinear"));
        }
        Ok(())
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
                let animated = clip
                    .keyframes
                    .iter()
                    .any(|k| k.property == KeyframeProperty::Volume);
                if clip.audio.muted || clip.audio.volume <= 0.0 && !animated {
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
                let path = self.folder.asset_path(asset)?;
                let changes = |k: &Keyframe| k.property == KeyframeProperty::Speed;
                let changes = clip.keyframes.iter().any(changes);
                g.inputs.push(if changes {
                    let sound = self.stretched(clip, &path, local, b - start)?;
                    let rate = AUDIO_RATE.to_string();
                    let format = ["-f", "f32le", "-ar", &rate, "-ac", "2", "-i"];
                    let mut input = format.map(String::from).to_vec();
                    input.push(sound.to_string_lossy().into_owned());
                    input
                } else {
                    vec![
                        "-ss".into(),
                        num(m.source_in_ms as f64 / 1000.0 + local * m.speed),
                        "-t".into(),
                        num((b - a) * m.speed + 0.1),
                        "-format_whitelist".into(),
                        media::FORMATS.into(),
                        "-i".into(),
                        path.to_string_lossy().into_owned(),
                    ]
                });
                let mut chain = vec![
                    format!("aresample={AUDIO_RATE}:first_pts=0"),
                    "aformat=sample_fmts=fltp:channel_layouts=stereo".to_string(),
                ];
                let mut speed = if changes { 1.0 } else { m.speed };
                while speed < 0.5 {
                    chain.push("atempo=0.5".into());
                    speed /= 0.5;
                }
                if speed != 1.0 {
                    chain.push(format!("atempo={}", num(speed)));
                }
                chain.push(format!("atrim=end={}", num(b - a)));
                // The volume changes once per block, so blocks have to be short.
                chain.push("asetnsamples=n=240".into());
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

    /// The sound of a clip whose speed changes, written to a file. Both times are in seconds from the
    /// start of the clip.
    fn stretched(&self, clip: &Clip, source: &Path, from: f64, to: f64) -> Result<PathBuf> {
        let position = |t: f64| played(clip, t * 1000.0) / 1000.0;
        let in_file = clip.media().map_or(0.0, |m| m.source_in_ms as f64 / 1000.0);
        let start = in_file + position(from);
        // A little of what comes before and after it is needed as well.
        let early = start.min(0.1);
        let path = self
            .temp
            .join(format!("{}-{:.0}.pcm", clip.id, from * 1000.0));
        let mut c = media::ffmpeg();
        c.args(["-ss", &num(start - early)])
            .args(["-t", &num(position(to) - position(from) + early + 0.1)])
            .args(media::input(source))
            .args(["-map", "0:a:0", "-ar", &AUDIO_RATE.to_string(), "-ac", "2"])
            .args(["-f", "f32le", "pipe:1"]);
        media::read_from(&mut c, |mut sound| {
            let file = std::fs::File::create(&path).map_err(io_err(path.display()))?;
            let length = ((to - from) * AUDIO_RATE as f64).round() as usize;
            let source_at = |t: f64| position(from + t) - position(from) + early;
            let result = stretch::stretch(&mut sound, length, source_at, file);
            result.map_err(io_err(path.display()))?;
            // FFmpeg would complain if nobody took the rest.
            let rest = std::io::copy(&mut sound, &mut std::io::sink());
            rest.map(|_| ()).map_err(io_err("reading sound"))
        })?;
        Ok(path)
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

/// Cuts off the same amount at both ends of `source` pixels that would become `size` pixels, if
/// less than `part` of them is needed. Returns how many are kept and what size they get.
fn trim(source: u32, size: f64, part: f64) -> Option<(u32, f64)> {
    if part > 0.9 {
        return None;
    }
    let least = (source as f64 * part).ceil() as u32;
    // Colours are often stored for pairs of pixels, so each end loses an even number.
    let most = source.saturating_sub(least) / 4;
    (most.saturating_sub(31).max(1)..=most)
        .map(|n| {
            let cut = 4.0 * n as f64 * size / source as f64;
            // The centre only stays exactly where it is if an even number is missing.
            let rounded = (cut / 2.0).round() * 2.0;
            ((cut - rounded).abs(), source - 4 * n, size - rounded)
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, kept, size)| (kept, size))
}

/// The name of a blend mode in FFmpeg, which takes the lower picture first.
fn blend_mode(mode: BlendMode) -> Option<&'static str> {
    Some(match mode {
        BlendMode::Normal => return None,
        BlendMode::Multiply => "multiply",
        BlendMode::Screen => "screen",
        BlendMode::Overlay => "overlay",
        BlendMode::HardLight => "hardlight",
        BlendMode::Darken => "darken",
        BlendMode::Lighten => "lighten",
        BlendMode::Add => "addition",
        BlendMode::Difference => "difference",
    })
}

/// See [`KeyPlan`]. 16 bits per channel keep the edge smooth, because it covers a small range.
fn chroma_key(l: &mut Layer, plan: &KeyPlan) {
    const HALF: f64 = 0.25;
    let [picture, copy, original] = l.split();
    let mut limit =
        [("rr", "ra"), ("gg", "ga"), ("bb", "ba")].map(|(own, all)| format!("{own}=0:{all}=1"));
    let mix = plan.limit().map(num);
    let row = ["r", "g", "b"][plan.dominant];
    limit[plan.dominant] = format!("{row}r={}:{row}g={}:{row}b={}", mix[0], mix[1], mix[2]);
    let limit = l.step(&[&copy], &format!("colorchannelmixer={}", limit.join(":")));
    let clean = l.step(&[&picture, &limit], "blend=all_mode=darken,format=rgba");
    let w = plan.weights.map(|w| num(-w * HALF));
    let alpha = l.step(
        &[&original],
        &format!(
            "format=rgba64le,colorchannelmixer=ar={}:ag={}:ab={}:aa=0.5,lutrgb=a='maxval*clip(({}-(0.5-val/maxval)/{HALF})/{},0,1)',alphaextract,format=gray",
            w[0],
            w[1],
            w[2],
            num(plan.clear),
            num(plan.soft)
        ),
    );
    l.step(&[&clean, &alpha], "alphamerge");
}

/// White where something is hidden, with the soft edge that `source` in gpu.wgsl has.
fn hidden_picture(w: usize, h: usize, areas: impl Iterator<Item = [f64; 4]>) -> Vec<u8> {
    let mut picture = vec![0u8; w * h];
    for [x, y, width, height] in areas {
        let part = |middle: f64, size: f64, all: usize| {
            let edge = |v: f64| (v * all as f64).clamp(0.0, all as f64);
            let (from, to) = (middle - size / 2.0, middle + size / 2.0);
            edge(from).floor() as usize..edge(to).ceil() as usize
        };
        for row in part(y, height, h) {
            for column in part(x, width, w) {
                let from_middle = |at: usize, all: usize, middle: f64, size: f64| {
                    ((at as f64 + 0.5) / all as f64 - middle) / (size / 2.0)
                };
                let distance =
                    from_middle(column, w, x, width).hypot(from_middle(row, h, y, height));
                let t = ((distance - 0.85) / 0.15).clamp(0.0, 1.0);
                let share = 1.0 - t * t * (3.0 - 2.0 * t);
                let pixel = &mut picture[row * w + column];
                *pixel = (*pixel).max((share * 255.0).round() as u8);
            }
        }
    }
    picture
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
    let now = format!("(t+{})", num(local));
    let (mut expr, _) = property_expr(clip, KeyframeProperty::Volume, &now);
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
/// Draws a picture. `scale` is the number of pixels per canvas pixel.
pub(crate) fn rasterise(drawing: &svg::Drawing, scale: f64) -> Result<tiny_skia::Pixmap> {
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
    Ok(pixels)
}

fn save(pixels: &tiny_skia::Pixmap, target: &Path) -> Result<()> {
    let saved = pixels.save_png(target);
    saved.map_err(|e| Error::Other(format!("cannot write {}: {e}", target.display())))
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
    // Starting the graphics card takes longer than drawing one picture without it.
    if Renderer::Auto.chosen() == Renderer::Gpu {
        return save(&gpu::picture(&Gpu::open(true)?, &builder, from)?, target);
    }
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

/// Neither the encoder of a graphics card nor x264 gets faster with more than this.
const GPU_PARTS: i64 = 2;
/// Parts of a video that are shorter are not worth the time it takes to start FFmpeg.
const SHORTEST_PART_MS: i64 = 4000;

/// One FFmpeg can only keep about five cores busy.
fn pieces_at_once() -> usize {
    std::thread::available_parallelism().map_or(1, |n| (n.get() / 5).clamp(1, 4))
}

/// Runs `work` for all pieces, several at once. `progress` receives the number of finished frames.
fn for_all_pieces(
    pieces: &[Frames],
    at_once: usize,
    cancel: &Cancel,
    work: impl Fn(usize, Frames, &Cancel, &mut dyn FnMut(f64)) -> Result<PathBuf> + Sync,
    mut progress: impl FnMut(f64),
) -> Result<Vec<PathBuf>> {
    let next = AtomicUsize::new(0);
    // Also stops the others when one fails.
    let stop = cancel.part();
    let (sender, reports) = mpsc::channel();
    let work = |sender: mpsc::Sender<(usize, f64)>| -> Result<Vec<(usize, PathBuf)>> {
        let mut finished = Vec::new();
        loop {
            let i = next.fetch_add(1, Ordering::Relaxed);
            let Some(piece) = pieces.get(i) else {
                return Ok(finished);
            };
            let mut report = |frames| {
                let _ = sender.send((i, frames));
            };
            match work(i, *piece, &stop, &mut report) {
                Ok(file) => finished.push((i, file)),
                Err(e) => {
                    stop.cancel();
                    return Err(e);
                }
            }
        }
    };
    let results: Vec<_> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..at_once.min(pieces.len()))
            .map(|_| {
                let sender = sender.clone();
                scope.spawn(|| work(sender))
            })
            .collect();
        drop(sender);
        let mut done = vec![0.0; pieces.len()];
        for (i, frames) in reports {
            done[i] = f64::max(done[i], frames);
            progress(done.iter().sum());
        }
        let join = |w: ScopedJoinHandle<_>| w.join().unwrap_or_else(|e| resume_unwind(e));
        workers.into_iter().map(join).collect()
    });
    cancel.check()?;
    let mut files = Vec::new();
    let mut stopped = None;
    for result in results {
        match result {
            Ok(finished) => files.extend(finished),
            Err(Error::Cancelled) => stopped = Some(Error::Cancelled),
            Err(reason) => return Err(reason),
        }
    }
    if let Some(e) = stopped {
        return Err(e);
    }
    files.sort_by_key(|(i, _)| *i);
    Ok(files.into_iter().map(|(_, file)| file).collect())
}

fn render_sound(
    builder: &Builder,
    number: usize,
    piece: Frames,
    cancel: &Cancel,
    progress: &mut dyn FnMut(f64),
) -> Result<PathBuf> {
    let sound = builder.temp.join(format!("{number}.wav"));
    let script = builder.temp.join(format!("{number}-audio.txt"));
    let mut c = ffmpeg_with_graph(&builder.audio(piece)?, &script)?;
    c.args(["-map", "[audio]", "-c:a", "pcm_f32le"]).arg(&sound);
    media::run(&mut c, cancel)?;
    progress((piece.to - piece.from) as f64);
    Ok(sound)
}

/// Mixes all sounds into one file that is ready for the video, or is the result itself.
fn render_sounds(
    builder: &Builder,
    options: &ExportOptions,
    pieces: &[Frames],
    cancel: &Cancel,
    progress: &mut dyn FnMut(f64),
) -> Result<PathBuf> {
    let work = |i, piece, stop: &Cancel, progress: &mut dyn FnMut(f64)| {
        render_sound(builder, i, piece, stop, progress)
    };
    let files = for_all_pieces(pieces, pieces_at_once(), cancel, work, progress)?;
    let list = builder.temp.join("sounds.txt");
    write_concat_list(&list, &files, pieces, builder.seq.fps)?;
    let sound = builder.temp.join(match options.format {
        Format::Mp4 | Format::Gif => "sound.m4a",
        Format::Webm => "sound.webm",
        Format::Mp3 => "sound.mp3",
        Format::Wav => "sound.wav",
    });
    let mut c = media::ffmpeg();
    c.args(["-f", "concat", "-safe", "0", "-i"])
        .arg(list)
        .args(["-af", "alimiter=limit=0.97:level=false:latency=true"])
        .args(match options.format {
            Format::Mp4 | Format::Gif => &["-c:a", "aac", "-b:a", "192k"][..],
            Format::Webm => &["-c:a", "libopus", "-b:a", "160k"],
            Format::Mp3 => &["-c:a", "libmp3lame", "-q:a", "2"],
            Format::Wav => &["-c:a", "pcm_s16le"],
        })
        .arg(&sound);
    media::run(&mut c, cancel)?;
    Ok(sound)
}

/// Draws the picture of a piece with the filters of FFmpeg.
fn render_picture(
    builder: &Builder,
    options: &ExportOptions,
    number: usize,
    piece: Frames,
    cancel: &Cancel,
    progress: &mut dyn FnMut(f64),
) -> Result<PathBuf> {
    cancel.check()?;
    // Pieces can contain the same clip, so each one draws its pictures into its own folder.
    let temp = builder.temp.join(number.to_string());
    std::fs::create_dir(&temp).map_err(io_err(temp.display()))?;
    let builder = Builder {
        temp: &temp,
        ..*builder
    };
    let video = temp.with_extension(options.piece_extension());
    let mut c = ffmpeg_with_graph(&builder.video(piece)?, &temp.join("video.txt"))?;
    c.args(["-map", "[video]"]);
    encoder_args(
        &mut c,
        options,
        builder.output_size(),
        builder.seq.fps,
        "yuv420p",
    );
    c.arg(&video);
    let frames = (piece.to - piece.from) as f64;
    media::run_with_progress(&mut c, cancel, |seconds| {
        progress((seconds * builder.seq.fps as f64).clamp(0.0, frames));
    })?;
    // The drawn pictures are no longer needed, and there can be many.
    let _ = std::fs::remove_dir_all(&temp);
    Ok(video)
}

/// Draws the picture of a part with the graphics card.
fn render_on_gpu(
    gpu: &Gpu,
    builder: &Builder,
    options: &ExportOptions,
    number: usize,
    part: Frames,
    cancel: &Cancel,
    progress: &mut dyn FnMut(f64),
) -> Result<PathBuf> {
    let name = format!("gpu-{number}.{}", options.piece_extension());
    let video = builder.temp.join(name);
    let (width, height) = builder.output_size();
    let mut c = media::ffmpeg();
    c.args(["-f", "rawvideo", "-pix_fmt", "nv12"])
        .args(["-video_size", &format!("{width}x{height}")])
        .args(["-framerate", &builder.seq.fps.to_string()])
        .args(["-color_range", "tv", "-colorspace", "bt709"])
        .args(["-i", "pipe:0"]);
    // The usual encoders take these pictures as they are.
    let pixels = if options.format == Format::Webm {
        "yuv420p"
    } else {
        "nv12"
    };
    encoder_args(&mut c, options, (width, height), builder.seq.fps, pixels);
    c.arg(&video);
    // Drivers can fail in many ways, and none of them should stop an export.
    let draw = || gpu::render(gpu, builder, part, &mut c, cancel, progress);
    catch_unwind(AssertUnwindSafe(draw))
        .unwrap_or_else(|_| other("the graphics card failed"))
        .map(|()| video)
}

/// See [`Rendered`].
pub const PROCESSOR: &str = "processor";

/// How a video was made.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Rendered {
    /// Name of the graphics card, or [`PROCESSOR`].
    pub renderer: String,
    /// Why the graphics card was not used although there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu_error: Option<String>,
}

/// The picture of a video in one or more files.
struct Videos {
    files: Vec<PathBuf>,
    /// The part that each file contains.
    parts: Vec<Frames>,
    rendered: Rendered,
}

/// Tries the graphics card first. If there is none or something goes wrong, FFmpeg does everything.
fn render_videos(
    builder: &Builder,
    options: &ExportOptions,
    pieces: &[Frames],
    cancel: &Cancel,
    progress: &mut dyn FnMut(f64),
) -> Result<Videos> {
    let wanted = options.renderer.chosen();
    // Both take a moment.
    let (gpu, mut options) = std::thread::scope(|scope| {
        let options = scope.spawn(|| options.with_working_encoder(builder.output_size()));
        let gpu = (wanted != Renderer::Cpu).then(|| Gpu::open(wanted == Renderer::Gpu));
        let options = options.join().unwrap_or_else(|e| resume_unwind(e));
        (gpu, options)
    });
    let mut gpu_error = None;
    match gpu {
        Some(Ok(gpu)) => {
            let total = pieces.last().map_or(0, |p| p.to);
            let shortest = frame_at(SHORTEST_PART_MS, builder.seq.fps);
            let count = (total / shortest).clamp(1, GPU_PARTS);
            let border = |i| total * i / count;
            let part = |i| Frames {
                from: border(i),
                to: border(i + 1),
            };
            let parts: Vec<Frames> = (0..count).map(part).collect();
            let work = |i, part, stop: &Cancel, progress: &mut dyn FnMut(f64)| {
                render_on_gpu(&gpu, builder, &options, i, part, stop, progress)
            };
            match for_all_pieces(&parts, parts.len(), cancel, work, &mut *progress) {
                Ok(files) => {
                    return Ok(Videos {
                        files,
                        parts,
                        rendered: Rendered {
                            renderer: gpu.name,
                            gpu_error: None,
                        },
                    });
                }
                Err(e) if wanted == Renderer::Gpu || matches!(e, Error::Cancelled) => {
                    return Err(e);
                }
                Err(e) => {
                    // It may have been the encoder.
                    options.encoder = Encoder::X264;
                    gpu_error = Some(e.to_string());
                }
            }
        }
        Some(Err(e)) if wanted == Renderer::Gpu => return Err(e),
        _ => {}
    }
    let work = |i, piece, stop: &Cancel, progress: &mut dyn FnMut(f64)| {
        render_picture(builder, &options, i, piece, stop, progress)
    };
    Ok(Videos {
        files: for_all_pieces(pieces, pieces_at_once(), cancel, work, progress)?,
        parts: pieces.to_vec(),
        rendered: Rendered {
            renderer: PROCESSOR.into(),
            gpu_error,
        },
    })
}

/// Renders a sequence to a file. `progress` receives values from 0 to 1.
pub fn export(
    folder: &Folder,
    project: &Project,
    seq: &Sequence,
    options: &ExportOptions,
    target: &Path,
    cancel: &Cancel,
    mut progress: impl FnMut(f64),
) -> Result<Rendered> {
    let (seq, scale) = options.prepare(seq)?;
    let seq = &seq;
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
        scale,
    };
    let pieces = builder.pieces(total);
    let mut best = 0.0;
    let mut report = |frames: f64| {
        // The processor may have to start again after the graphics card.
        best = f64::max(best, (frames / total as f64 * 0.97).clamp(0.0, 0.97));
        progress(best);
    };
    let (result, rendered) = if options.format.has_video() {
        let sound_only = cancel.part();
        let (sound, videos) = std::thread::scope(|scope| {
            let sound = (options.format != Format::Gif).then(|| {
                scope.spawn(|| render_sounds(&builder, options, &pieces, &sound_only, &mut |_| {}))
            });
            let videos = render_videos(&builder, options, &pieces, cancel, &mut report);
            if videos.is_err() {
                sound_only.cancel();
            }
            let sound = sound.map(|s| s.join().unwrap_or_else(|e| resume_unwind(e)));
            videos.and_then(|videos| Ok((sound.transpose()?, videos)))
        })?;
        let file = join(&builder, options, sound, &videos, cancel)?;
        (file, videos.rendered)
    } else {
        let sound = render_sounds(&builder, options, &pieces, cancel, &mut report)?;
        let rendered = Rendered {
            renderer: PROCESSOR.into(),
            gpu_error: None,
        };
        (sound, rendered)
    };
    if std::fs::rename(&result, target).is_err() {
        // The target may be on another disk.
        std::fs::copy(&result, target).map_err(io_err(target.display()))?;
    }
    progress(1.0);
    Ok(rendered)
}

/// Puts the parts of the picture one after the other and adds the sound.
fn join(
    builder: &Builder,
    options: &ExportOptions,
    sound: Option<PathBuf>,
    videos: &Videos,
    cancel: &Cancel,
) -> Result<PathBuf> {
    let list = builder.temp.join("videos.txt");
    write_concat_list(&list, &videos.files, &videos.parts, builder.seq.fps)?;
    let mut c = media::ffmpeg();
    c.args(["-f", "concat", "-safe", "0", "-i"]).arg(list);
    if let Some(sound) = sound {
        c.arg("-i").arg(sound).args(["-map", "1:a", "-map", "0:v"]);
        c.args(["-c", "copy"]);
    }
    match options.format {
        Format::Mp4 => c.args(["-movflags", "+faststart"]),
        Format::Gif => c.args(["-an", "-filter_complex"]).arg(
            "[0:v]split[a][b];[a]palettegen=stats_mode=diff[p];[b][p]paletteuse=dither=bayer:bayer_scale=4",
        ),
        _ => &mut c,
    };
    let file = format!("final.{}", options.format.extension());
    let file = builder.temp.join(file);
    c.arg(&file);
    media::run(&mut c, cancel)?;
    Ok(file)
}

/// Encoders for the hardware of NVIDIA, AMD, Intel and Apple. The first one that works is used.
const HARDWARE_ENCODERS: [&str; 4] = ["h264_nvenc", "h264_amf", "h264_qsv", "h264_videotoolbox"];

/// Finds an encoder that works on this computer for pictures of this size. FFmpeg also lists those
/// that do not.
fn hardware_encoder((width, height): (u32, u32)) -> Option<&'static str> {
    type Known = HashMap<(u32, u32), Option<&'static str>>;
    static KNOWN: Mutex<Option<Known>> = Mutex::new(None);
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    let find = || {
        HARDWARE_ENCODERS.into_iter().find(|name| {
            let mut c = media::ffmpeg();
            let source = format!("color=s={width}x{height}:r=30:d=0.2");
            c.args(["-f", "lavfi", "-i", &source])
                .args(["-pix_fmt", "yuv420p", "-c:v", name, "-f", "null", "-"]);
            media::run(&mut c, &Cancel::default()).is_ok()
        })
    };
    let known = known.get_or_insert_default();
    *known.entry((width, height)).or_insert_with(find)
}

fn encoder_args(
    c: &mut std::process::Command,
    options: &ExportOptions,
    size: (u32, u32),
    fps: u32,
    pixels: &str,
) {
    let (preset, quality, apple_quality) = match options.quality {
        Quality::Draft => ("veryfast", "28", "45"),
        Quality::Standard => ("medium", "20", "65"),
        Quality::High => ("slow", "16", "80"),
    };
    // `setpts` makes FFmpeg 7.0 forget the rate, and it would then assume 25.
    c.args(["-r", &fps.to_string()]);
    if options.format == Format::Webm {
        let (speed, quality) = match options.quality {
            Quality::Draft => ("8", "40"),
            Quality::Standard => ("4", "31"),
            Quality::High => ("2", "22"),
        };
        c.args(["-c:v", "libvpx-vp9", "-crf", quality, "-b:v", "0"])
            .args(["-deadline", "good", "-cpu-used", speed, "-row-mt", "1"])
            .args(["-g", &(fps * 4).to_string(), "-pix_fmt", "yuv420p"])
            .args(["-colorspace", "bt709", "-color_primaries", "bt709"])
            .args(["-color_trc", "bt709"]);
        return;
    }
    match options.encoder {
        Encoder::Auto | Encoder::X264 => {
            c.args(["-c:v", "libx264", "-preset", preset, "-crf", quality])
        }
        Encoder::Hardware => {
            let name = hardware_encoder(size).unwrap_or("libx264");
            c.args(["-c:v", name]);
            match name {
                // Without a maximum, the driver limits the bitrate so much that it is visible. Then
                // the quality and the size are about those of x264.
                "h264_nvenc" => c
                    .args(["-preset", "p4", "-rc", "vbr", "-cq", quality, "-b:v", "0"])
                    .args(["-maxrate", "200M", "-bufsize", "400M"]),
                "h264_amf" => c
                    .args(["-quality", "quality", "-rc", "cqp", "-qp_i", quality])
                    .args(["-qp_p", quality, "-qp_b", quality]),
                "h264_qsv" => c.args(["-preset", "slow", "-global_quality", quality]),
                // From 1 to 100, where more is better.
                "h264_videotoolbox" => c.args(["-q:v", apple_quality]),
                _ => c.args(["-crf", quality]),
            }
        }
    };
    c.args(["-g", &(fps * 2).to_string(), "-bf", "2", "-pix_fmt", pixels])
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

/// The length of every piece is given as well, because FFmpeg 7 forgets the last picture when it
/// writes the length into a file. The picture would get ahead of the sound at every join.
fn write_concat_list(list: &Path, files: &[PathBuf], pieces: &[Frames], fps: u32) -> Result<()> {
    let text: String = files
        .iter()
        .zip(pieces)
        .map(|(f, piece)| {
            let name = f.file_name().unwrap_or_default().to_string_lossy();
            let length = num((piece.to - piece.from) as f64 / fps as f64);
            format!("file '{name}'\nduration {length}\n")
        })
        .collect();
    std::fs::write(list, text).map_err(io_err(list.display()))
}
