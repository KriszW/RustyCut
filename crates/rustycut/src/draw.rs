//! Decides what a graphics card has to do to draw a clip: where it goes, and in which steps.
//!
//! Nothing in here knows a graphics library. The export carries the steps out with wgpu (`gpu.rs`)
//! and the preview in the browser with WebGL. Both use the shaders in `gpu.wgsl`, so they show the
//! same picture.

use crate::command::MAX_HIDDEN;
use crate::evaluate::{self, natural_size};
use crate::look::{self, KeyPlan};
use crate::model::*;

/// The shaders. They get one [`Params`] and up to six images.
pub const SHADERS: &str = include_str!("gpu.wgsl");
/// Bytes per set of parameters. Offsets have to be multiples of 256.
pub const SLOT: usize = 2560;
/// Blurs are calculated with a smaller picture if they would need more pixels than this.
const MAX_SIGMA: f64 = 8.0;

type Row = [f32; 4];

/// See `Params` in `gpu.wgsl`. The order has to be the same.
#[derive(Clone, Default)]
pub struct Params {
    source_x: Row,
    source_y: Row,
    bounds: Row,
    planes: Row,
    levels: Row,
    red: Row,
    green: Row,
    blue: Row,
    key: Row,
    limit: Row,
    dominant: Row,
    gain: Row,
    tone: Row,
    sharpen: Row,
    saturation: [Row; 3],
    hue: [Row; 3],
    picture_x: Row,
    picture_y: Row,
    centered_x: Row,
    centered_y: Row,
    covered: Row,
    shape: Row,
    scratch: Row,
    blur: Row,
    grade: Row,
    hidden: Row,
    /// Up to [`MAX_HIDDEN`].
    areas: Vec<Row>,
}

impl Params {
    pub fn bytes(&self) -> Vec<u8> {
        let rows = [
            &[
                self.source_x,
                self.source_y,
                self.bounds,
                self.planes,
                self.levels,
                self.red,
                self.green,
                self.blue,
                self.key,
                self.limit,
                self.dominant,
                self.gain,
                self.tone,
                self.sharpen,
            ][..],
            &self.saturation,
            &self.hue,
            &[
                self.picture_x,
                self.picture_y,
                self.centered_x,
                self.centered_y,
                self.covered,
                self.shape,
                self.scratch,
                self.blur,
                self.grade,
                self.hidden,
            ],
            &self.areas,
        ];
        let values = rows.concat().concat();
        let mut bytes: Vec<u8> = values.iter().flat_map(|v| v.to_ne_bytes()).collect();
        assert!(bytes.len() <= SLOT);
        bytes.resize(SLOT, 0);
        bytes
    }
}

fn row(v: [f64; 4]) -> Row {
    v.map(|v| v as f32)
}

/// The colour planes of a video.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Planes {
    pub width: u32,
    pub height: u32,
    pub chroma_width: u32,
    pub chroma_height: u32,
    pub full_range: bool,
}

/// Left, top, width and height.
pub type Area = [u32; 4];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pipeline {
    Picture,
    Sharpen,
    Blur,
    /// Puts a layer on the canvas: normally, adding light, or calculating the result itself.
    Over,
    Add,
    Mix,
    /// Makes the next smaller version of a picture.
    Halve,
}

/// An image that a step reads or draws on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Image {
    /// One transparent pixel, or one that shows everything.
    Empty,
    Solid,
    Canvas,
    /// A copy of the canvas.
    Below,
    /// Two for the steps of a layer, and one for its picture without colour changes.
    Scratch(usize),
    /// What the clip shows: one image, or brightness and two for the colour.
    Picture(usize),
    /// Only one of its smaller versions.
    Level(usize, u32),
    Mask,
    /// Where the colour changes are visible, see [`Clip::look_area`].
    LookArea,
    Vignette,
    /// See [`look::tables`]: one row with [`look::TABLE`] pixels.
    Tables,
    /// See [`crate::lut::Lut::picture`].
    Lut,
}

pub enum Step {
    Draw {
        pipeline: Pipeline,
        target: Image,
        inputs: [Image; 7],
        params: Box<Params>,
        area: Option<Area>,
    },
    /// Copies a part of the canvas to [`Image::Below`].
    Copy(Area),
}

/// What is drawn on.
pub struct Board {
    /// In pixels.
    pub size: (u32, u32),
    /// Output pixels per canvas pixel.
    pub scale: f64,
    /// Size of the scratch images. They have to be made again if it is different afterwards.
    pub scratch: (u32, u32),
}

/// The picture of a clip on the graphics card.
pub struct Source {
    pub width: u32,
    pub height: u32,
    /// Without them it is one premultiplied image.
    pub planes: Option<Planes>,
    /// Share of red and blue in the brightness of a video.
    pub weights: (f64, f64),
    /// Smaller versions of each image that belong to the current picture.
    pub levels: [u32; 3],
}

impl Source {
    /// Makes sure that an image has the smaller version `level`.
    fn shrink(&mut self, index: usize, level: u32, steps: &mut Vec<Step>) {
        let (width, height) = self.plane(index);
        for next in self.levels[index] + 1..=level {
            let mut inputs = [Image::Empty; 7];
            inputs[0] = Image::Level(index, next - 1);
            let part = |size: u32| 1.0 / (size >> next).max(1) as f64;
            let params = Params {
                scratch: row([0.0, 0.0, part(width), part(height)]),
                ..Default::default()
            };
            steps.push(Step::Draw {
                pipeline: Pipeline::Halve,
                target: Image::Level(index, next),
                inputs,
                params: Box::new(params),
                area: None,
            });
        }
        self.levels[index] = self.levels[index].max(level);
    }

    fn plane(&self, index: usize) -> (u32, u32) {
        match self.planes.filter(|_| index > 0) {
            Some(p) => (p.chroma_width, p.chroma_height),
            None => (self.width, self.height),
        }
    }
}

/// How many smaller versions an image has, including itself.
pub fn level_count(width: u32, height: u32) -> u32 {
    width.max(height).ilog2() + 1
}

/// Measures of a clip that never change while it is shown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame<'a> {
    /// Size of the visible part of the picture in canvas pixels at scale 1.
    pub size: (f64, f64),
    /// Largest scale the clip ever has.
    pub largest: f64,
    /// The file that it shows, if any.
    pub asset: Option<&'a Asset>,
}

impl<'a> Frame<'a> {
    pub fn of(project: &'a Project, seq: &Sequence, clip: &Clip) -> Frame<'a> {
        let (width, height) = natural_size(project, seq, clip);
        let t = &clip.transform;
        Frame {
            size: (
                width * (1.0 - t.crop_left - t.crop_right),
                height * (1.0 - t.crop_top - t.crop_bottom),
            ),
            largest: evaluate::largest_scale(clip),
            asset: clip.media().and_then(|m| project.asset(&m.asset_id)),
        }
    }
}

/// Lists the steps that put a clip on the canvas, `local` milliseconds after its start. `lut` has the
/// steps per colour and the slices per row of its [`Image::Lut`].
pub fn layer(
    board: &mut Board,
    clip: &Clip,
    frame: &Frame,
    local: f64,
    picture: &mut Source,
    lut: Option<(usize, usize)>,
) -> Vec<Step> {
    let mut steps = Vec::new();
    let l = evaluate::layer("", clip, local);
    let (t, e) = (&clip.transform, &evaluate::effects_at(clip, local));
    let adjusting = clip.is_adjustment();

    // Size of the picture on the canvas in output pixels.
    let whole = |v: f64| (v * board.scale * frame.largest).round().max(1.0);
    let (texture_width, texture_height) = (picture.width as f64, picture.height as f64);
    let (rest_width, rest_height) = if clip.media().is_some() || adjusting {
        (whole(frame.size.0), whole(frame.size.1))
    } else {
        // Text is drawn in exactly the size in which it is shown.
        (
            texture_width * (1.0 - t.crop_left - t.crop_right),
            texture_height * (1.0 - t.crop_top - t.crop_bottom),
        )
    };
    let grown = l.scale / frame.largest;
    let (width, height) = (rest_width * grown, rest_height * grown);
    if l.opacity <= 0.0 || width < 0.01 || height < 0.01 {
        return steps;
    }
    let (canvas_width, canvas_height) = (board.size.0 as f64, board.size.1 as f64);
    // At rest the edges are between two pixels, so that nothing gets blurry. The same small
    // correction applies while the clip moves, or it would jump at the end.
    let align = |canvas: f64, offset: f64, size: f64| {
        let edge = canvas * (0.5 + offset) - size / 2.0;
        if t.rotation == 0.0 {
            edge.trunc() - edge
        } else {
            0.0
        }
    };
    let center_x = canvas_width * (0.5 + l.x) + align(canvas_width, t.x, rest_width);
    let center_y = canvas_height * (0.5 + l.y) + align(canvas_height, t.y, rest_height);

    let (sin, cos) = l.rotation.to_radians().sin_cos();
    let reach_x = (cos.abs() * width + sin.abs() * height) / 2.0 + 1.0;
    let reach_y = (sin.abs() * width + cos.abs() * height) / 2.0 + 1.0;
    let left = (center_x - reach_x).floor().max(0.0);
    let top = (center_y - reach_y).floor().max(0.0);
    let right = (center_x + reach_x).ceil().min(canvas_width);
    let bottom = (center_y + reach_y).ceil().min(canvas_height);
    if left >= right || top >= bottom {
        return steps;
    }

    // From the canvas to the picture, turned back around its centre.
    let centered_x = [cos, sin, -(cos * center_x + sin * center_y)];
    let centered_y = [-sin, cos, sin * center_x - cos * center_y];
    let part = |v: [f64; 3], size: f64, flip: bool| {
        let k = if flip { -1.0 } else { 1.0 } / size;
        [v[0] * k, v[1] * k, v[2] * k + 0.5]
    };
    let picture_x = part(centered_x, width, t.flip_h);
    let picture_y = part(centered_y, height, t.flip_v);
    let source = |v: [f64; 3], from: f64, to: f64, size: f64| {
        let k = (1.0 - from - to) * size;
        [v[0] * k, v[1] * k, v[2] * k + from * size]
    };
    let (source_x, source_y, bounds) = if adjusting {
        // What is underneath stays where it is.
        let whole = [0.0, 0.0, canvas_width, canvas_height];
        ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], whole)
    } else {
        (
            source(picture_x, t.crop_left, t.crop_right, texture_width),
            source(picture_y, t.crop_top, t.crop_bottom, texture_height),
            [
                t.crop_left * texture_width,
                t.crop_top * texture_height,
                (1.0 - t.crop_right) * texture_width,
                (1.0 - t.crop_bottom) * texture_height,
            ],
        )
    };

    // A blur is calculated with a smaller picture if possible, and needs what is around it.
    // It grows with a picture, but not with an area in which something else is blurred.
    let sigma = e.blur * board.scale * if adjusting { 1.0 } else { l.scale };
    let mut coarse = 1.0;
    while sigma / coarse > MAX_SIGMA {
        coarse *= 2.0;
    }
    let margin = match (sigma > 0.0, e.sharpen > 0.0) {
        (true, _) => (3.0 * sigma / coarse).ceil() * coarse + coarse,
        (false, true) => 1.0,
        _ => 0.0,
    };
    let scratch_size = |v: f64| ((v + 2.0 * margin) / coarse).ceil() as u32 + 1;
    board.scratch.0 = board.scratch.0.max(scratch_size(canvas_width));
    board.scratch.1 = board.scratch.1.max(scratch_size(canvas_height));
    let (w, h) = (board.scratch.0 as f64, board.scratch.1 as f64);

    // How many pixels of the source are behind one pixel of the result. If there are many, a
    // smaller version of the source is used.
    let covers = (
        source_x[0].hypot(source_x[1]) * coarse,
        source_y[0].hypot(source_y[1]) * coarse,
    );
    let choose = |picture: &mut Source, i: usize, covers: (f64, f64), steps: &mut Vec<_>| {
        let (w, h) = picture.plane(i);
        let most = level_count(w, h) - 1;
        let level = (covers.0.min(covers.1).max(1.0).log2().floor() as u32).min(most);
        let ratio = |size: u32| (size >> level).max(1) as f64 / size as f64;
        let covers = (covers.0 * ratio(w), covers.1 * ratio(h));
        picture.shrink(i, level, steps);
        (level as f64, covers)
    };
    let (level, covers_main) = if adjusting {
        (0.0, covers)
    } else {
        choose(picture, 0, covers, &mut steps)
    };
    let mut params = Params {
        source_x: row([source_x[0], source_x[1], source_x[2], covers_main.0]),
        source_y: row([source_y[0], source_y[1], source_y[2], covers_main.1]),
        bounds: row(bounds),
        levels: row([level, 0.0, 1.0, 1.0]),
        picture_x: row([picture_x[0], picture_x[1], picture_x[2], 0.0]),
        picture_y: row([picture_y[0], picture_y[1], picture_y[2], 0.0]),
        centered_x: row([centered_x[0], centered_x[1], centered_x[2], width / 2.0]),
        centered_y: row([centered_y[0], centered_y[1], centered_y[2], height / 2.0]),
        covered: row(l.covered),
        scratch: row([margin, coarse, 1.0 / w, 1.0 / h]),
        ..Default::default()
    };
    if let Some(planes) = picture.planes.filter(|_| !adjusting) {
        let part = |small: u32, full: u32| if small < full { 0.5 } else { 1.0 };
        let part_x = part(planes.chroma_width, planes.width);
        let part_y = part(planes.chroma_height, planes.height);
        let covers = (covers.0 * part_x, covers.1 * part_y);
        let (color_level, covers) = choose(picture, 1, covers, &mut steps);
        picture.shrink(2, color_level as u32, &mut steps);
        // Colours belong to the left one of two pixels.
        params.planes = row([1.0, part_x, part_y, (1.0 - part_x) / 2.0]);
        params.levels = row([level, color_level, covers.0, covers.1]);
        [params.red, params.green, params.blue] = to_rgb(picture.weights, planes.full_range);
    }
    if let Some(asset) = frame.asset {
        let (w, h) = (texture_width, texture_height);
        let area = |[x, y, width, height]: [f64; 4]| {
            row([x * w, y * h, width * w / 2.0, height * h / 2.0])
        };
        let areas = asset.hidden_at(l.source_ms as f64).map(area);
        params.areas = areas.take(MAX_HIDDEN).collect();
    }
    if !params.areas.is_empty() {
        let radii = params.areas.iter().map(|a| a[2].max(a[3]) as f64);
        let smallest = (radii.fold(2.0, f64::max) / 2.0).log2().ceil() as u32;
        let has_planes = picture.planes.is_some();
        let mut shrink = |i: usize| {
            let (w, h) = picture.plane(i);
            let level = smallest.min(level_count(w, h) - 1).max(picture.levels[i]);
            picture.shrink(i, level, &mut steps);
            level as f64
        };
        let main = shrink(0);
        let color = if has_planes {
            shrink(1).min(shrink(2))
        } else {
            0.0
        };
        params.hidden = row([params.areas.len() as f64, main, color, 0.0]);
    }
    colors(clip, e, lut, &mut params);
    let radius = l
        .circle
        .map_or(-1.0, |c| c * (width / 2.0).hypot(height / 2.0));
    let (pipeline, mode) = match e.blend {
        BlendMode::Normal => (Pipeline::Over, 0.0),
        BlendMode::Add => (Pipeline::Add, 0.0),
        BlendMode::Multiply => (Pipeline::Mix, 1.0),
        BlendMode::Screen => (Pipeline::Mix, 2.0),
        BlendMode::Overlay => (Pipeline::Mix, 3.0),
        BlendMode::HardLight => (Pipeline::Mix, 4.0),
        BlendMode::Darken => (Pipeline::Mix, 5.0),
        BlendMode::Lighten => (Pipeline::Mix, 6.0),
        BlendMode::Difference => (Pipeline::Mix, 7.0),
    };
    let limited = clip.look_area.is_some();
    params.shape = row([radius, l.opacity, mode, limited as u8 as f64]);

    // The part of the scratch images that is needed.
    let within = {
        let from = |v: f64| (v / coarse).floor() as u32;
        let to = |v: f64, most: f64| ((v + 2.0 * margin) / coarse).ceil().min(most) as u32;
        let (x, y) = (from(left), from(top));
        Some([x, y, to(right, w) - x, to(bottom, h) - y])
    };
    let none = Image::Empty;
    let tables = if params.grade[0] > 0.0 {
        Image::Tables
    } else {
        none
    };
    let lut = if params.grade[1] > 0.0 {
        Image::Lut
    } else {
        none
    };
    let shown = match picture.planes {
        _ if adjusting => [Image::Below, none, none],
        Some(_) => [Image::Picture(0), Image::Picture(1), Image::Picture(2)],
        None => [Image::Picture(0), none, none],
    };
    if adjusting {
        // A blur also needs what is around it.
        let from = |v: f64| (v - margin).floor().max(0.0);
        let to = |v: f64, most: f64| (v + margin).ceil().min(most);
        let (x, y) = (from(left), from(top));
        let (w, h) = (to(right, canvas_width) - x, to(bottom, canvas_height) - y);
        steps.push(Step::Copy([x, y, w, h].map(|v| v as u32)));
    }
    if limited {
        let mut plain = params.clone();
        colors(clip, &Effects::default(), None, &mut plain);
        // Not blurred, so it is always drawn exactly.
        plain.scratch = row([0.0, 1.0, 1.0 / w, 1.0 / h]);
        plain.source_x[3] = (covers_main.0 / coarse) as f32;
        plain.source_y[3] = (covers_main.1 / coarse) as f32;
        plain.levels[2] /= coarse as f32;
        plain.levels[3] /= coarse as f32;
        steps.push(Step::Draw {
            pipeline: Pipeline::Picture,
            target: Image::Scratch(2),
            inputs: [shown[0], shown[1], shown[2], none, none, none, none],
            params: Box::new(plain),
            area: Some([left, top, right - left, bottom - top].map(|v| v as u32)),
        });
    }
    steps.push(Step::Draw {
        pipeline: Pipeline::Picture,
        target: Image::Scratch(0),
        inputs: [shown[0], shown[1], shown[2], none, tables, lut, none],
        params: Box::new(params.clone()),
        area: within,
    });
    let mut current = 0;
    let mut filter = |pipeline: Pipeline, params: Params| {
        steps.push(Step::Draw {
            pipeline,
            target: Image::Scratch(1 - current),
            inputs: [Image::Scratch(current), none, none, none, tables, lut, none],
            params: Box::new(params),
            area: within,
        });
        current = 1 - current;
    };
    if e.sharpen > 0.0 {
        filter(Pipeline::Sharpen, params.clone());
    }
    if sigma > 0.0 {
        let sigma = sigma / coarse;
        for direction in [[1.0, 0.0], [0.0, 1.0]] {
            let mut params = params.clone();
            params.blur = row([direction[0], direction[1], sigma, (3.0 * sigma).ceil()]);
            filter(Pipeline::Blur, params);
        }
    }
    let area = [left, top, right - left, bottom - top].map(|v| v as u32);
    let mut below = none;
    if mode > 0.0 {
        steps.push(Step::Copy(area));
        below = Image::Below;
    }
    let mask = if clip.mask.is_some() {
        Image::Mask
    } else {
        Image::Solid
    };
    let (plain, look_area) = if limited {
        (Image::Scratch(2), Image::LookArea)
    } else {
        (none, none)
    };
    let vignette = if e.vignette > 0.0 {
        Image::Vignette
    } else {
        none
    };
    steps.push(Step::Draw {
        pipeline,
        target: Image::Canvas,
        inputs: [
            Image::Scratch(current),
            mask,
            vignette,
            below,
            plain,
            none,
            look_area,
        ],
        params: Box::new(params),
        area: Some(area),
    });
    steps
}

/// Rows of the matrix from brightness and two colour differences to red, green and blue.
fn to_rgb((red, blue): (f64, f64), full_range: bool) -> [Row; 3] {
    let (black, luma, chroma) = if full_range {
        (0.0, 1.0, 1.0)
    } else {
        (16.0 / 255.0, 255.0 / 219.0, 255.0 / 224.0)
    };
    let green = 1.0 - red - blue;
    let (u, v) = (2.0 * (1.0 - blue) * chroma, 2.0 * (1.0 - red) * chroma);
    let line = |u: f64, v: f64| row([luma, u, v, -luma * black - (u + v) * 128.0 / 255.0]);
    [
        line(0.0, v),
        line(-u * blue / green, -v * red / green),
        line(u, 0.0),
    ]
}

/// Fills in the colour changes of a clip.
fn colors(clip: &Clip, e: &Effects, lut: Option<(usize, usize)>, params: &mut Params) {
    if let Some(plan) = clip.key.as_ref().and_then(KeyPlan::new) {
        let ([r, g, b], limit) = (plan.weights, plan.limit());
        params.key = row([r, g, b, plan.clear]);
        params.limit = row([limit[0], limit[1], limit[2], plan.soft]);
        params.dominant[plan.dominant] = 1.0;
    }
    params.gain = [1.0, 1.0, 1.0, 0.0];
    params.tone = row([0.0, 0.0, e.brightness, e.contrast]);
    if let Some(curves) = look::curves(e) {
        let [r, g, b] = curves.map(|c| c.gain);
        params.gain = row([r, g, b, curves[0].floor]);
        params.tone = row([
            curves[0].shadows,
            curves[0].highlights,
            e.brightness,
            e.contrast,
        ]);
    }
    if e.sharpen > 0.0 {
        let (middle, side) = look::sharpen_kernel(e.sharpen);
        params.sharpen = row([middle, side, 1.0, 0.0]);
    }
    let matrix = |m: [[f64; 3]; 3]| m.map(|[r, g, b]| row([r, g, b, 0.0]));
    params.saturation = matrix(look::saturation(e.saturation));
    params.hue = matrix(look::hue(e.hue));
    let with_tables = e.wheels != Wheels::default() || e.curves != Curves::default();
    let (steps, columns) = lut.unwrap_or_default();
    params.grade = row([
        with_tables as u8 as f64,
        if steps > 0 { e.lut_strength } else { 0.0 },
        steps as f64,
        columns as f64,
    ]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn white_black_and_grey_survive_every_conversion() {
        for weights in [(0.2126, 0.0722), (0.299, 0.114), (0.2627, 0.0593)] {
            for (full, black, white) in [(true, 0.0, 255.0), (false, 16.0, 235.0)] {
                for (luma, want) in [(black, 0.0), (white, 1.0), ((black + white) / 2.0, 0.5)] {
                    for line in to_rgb(weights, full) {
                        let yuv = [luma, 128.0, 128.0].map(|v: f32| v / 255.0);
                        let got = line[0] * yuv[0] + line[1] * yuv[1] + line[2] * yuv[2] + line[3];
                        assert!((got - want).abs() < 1e-5, "{weights:?} {full}: {got}");
                    }
                }
            }
        }
    }
}
