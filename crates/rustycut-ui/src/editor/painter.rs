//! Draws the preview with WebGL when it needs more than the browser can do with filters, such as
//! looks from files and adjustment layers.
//!
//! What has to be drawn comes from [`rustycut::draw`] and the shaders are those of the export, so
//! both make the same picture. Videos and pictures are taken from the elements on the page.

use js_sys::{Array, Uint8Array};
use leptos::prelude::window;
use rustycut::draw::{self, Area, Board, Frame, Image, Pipeline, Source, Step};
use rustycut::evaluate::Layer;
use rustycut::lut::Lut;
use rustycut::{Clip, ClipContent, Font, Ms, Project, Sequence, look, svg};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use wasm_bindgen::prelude::*;
use web_sys::{
    HtmlCanvasElement, HtmlImageElement, HtmlVideoElement, WebGl2RenderingContext as Gl,
    WebGlFramebuffer, WebGlProgram, WebGlTexture,
};

include!(concat!(env!("OUT_DIR"), "/shaders.rs"));

/// Drawings that were not used for this many frames are forgotten.
const KEEP: u32 = 90;

struct Texture {
    id: WebGlTexture,
    size: (u32, u32),
    levels: u32,
}

/// Where a clip gets its picture from.
pub enum Shown {
    Video(HtmlVideoElement),
    Image(HtmlImageElement),
}

/// What is on the graphics card for a clip.
#[derive(Default)]
struct Loaded {
    picture: Option<(Texture, Source)>,
    mask: Option<Texture>,
    look_area: Option<Texture>,
    vignette: Option<Texture>,
    tables: Option<Texture>,
    /// What each of them shows, to notice changes.
    names: HashMap<&'static str, String>,
    last_used: u32,
}

/// Text, masks and vignettes, which the browser turns into pictures in its own time.
#[derive(Default)]
struct Drawings {
    pictures: HashMap<String, Drawing>,
    fonts: HashMap<&'static str, String>,
}

struct Drawing {
    element: HtmlImageElement,
    ready: Rc<RefCell<bool>>,
    last_used: u32,
}

enum Look {
    Loading,
    Ready(Texture, (usize, usize)),
    Failed,
}

/// The id of a file and its content, unless that is damaged.
type Arrived = (String, Option<Lut>);

pub struct Painter {
    canvas: HtmlCanvasElement,
    gl: Gl,
    programs: HashMap<&'static str, WebGlProgram>,
    framebuffer: WebGlFramebuffer,
    /// Exact colours if the graphics card can draw them.
    precise: bool,
    empty: Texture,
    solid: Texture,
    board: Option<Texture>,
    below: Option<Texture>,
    scratch: Option<[Texture; 3]>,
    clips: HashMap<String, Loaded>,
    drawings: Drawings,
    looks: Rc<RefCell<HashMap<String, Look>>>,
    /// Looks that were loaded and still have to go to the graphics card.
    arrived: Rc<RefCell<Vec<Arrived>>>,
    frame: u32,
    /// Called when something was loaded and the picture has to be drawn again.
    again: Rc<dyn Fn()>,
}

fn text(e: JsValue) -> String {
    e.as_string().unwrap_or_else(|| format!("{e:?}"))
}

impl Painter {
    pub fn new(canvas: HtmlCanvasElement, again: Rc<dyn Fn()>) -> Result<Painter, String> {
        let options = js_sys::Object::new();
        for (name, value) in [
            ("alpha", false),
            ("antialias", false),
            ("depth", false),
            ("preserveDrawingBuffer", true),
        ] {
            let _ = js_sys::Reflect::set(&options, &name.into(), &value.into());
        }
        let gl: Gl = canvas
            .get_context_with_context_options("webgl2", &options)
            .map_err(text)?
            .ok_or("this browser cannot draw with the graphics card")?
            .unchecked_into();
        let precise = ["EXT_color_buffer_float", "EXT_color_buffer_half_float"]
            .iter()
            .any(|name| gl.get_extension(name).is_ok_and(|e| e.is_some()));
        let mut programs = HashMap::new();
        for (name, source, block, images) in SHADERS {
            programs.insert(name, build(&gl, source, block, images)?);
        }
        // All parameters go through the same small piece of memory.
        let buffer = gl.create_buffer();
        gl.bind_buffer_base(Gl::UNIFORM_BUFFER, 0, buffer.as_ref());
        gl.buffer_data_with_i32(Gl::UNIFORM_BUFFER, draw::SLOT as i32, Gl::STREAM_DRAW);
        gl.bind_vertex_array(gl.create_vertex_array().as_ref());
        gl.pixel_storei(Gl::UNPACK_ALIGNMENT, 1);
        let framebuffer = gl.create_framebuffer().ok_or("the graphics card is lost")?;
        let pixel = |value: u8| -> Result<Texture, String> {
            let t = texture(&gl, (1, 1), 1, Gl::RGBA8)?;
            gl.tex_sub_image_2d_with_i32_and_i32_and_u32_and_type_and_opt_u8_array(
                Gl::TEXTURE_2D,
                0,
                0,
                0,
                1,
                1,
                Gl::RGBA,
                Gl::UNSIGNED_BYTE,
                Some(&[value; 4]),
            )
            .map_err(text)?;
            Ok(t)
        };
        Ok(Painter {
            empty: pixel(0)?,
            solid: pixel(255)?,
            canvas,
            gl,
            programs,
            framebuffer,
            precise,
            board: None,
            below: None,
            scratch: None,
            clips: HashMap::new(),
            drawings: Drawings::default(),
            looks: Rc::default(),
            arrived: Rc::default(),
            frame: 0,
            again,
        })
    }

    /// Whether the browser took the graphics card away, for example while the computer slept.
    pub fn is_lost(&self) -> bool {
        self.gl.is_context_lost()
    }

    /// Draws `layers` from bottom to top. `scale` is the number of pixels per canvas pixel. `shown`
    /// finds the element of a clip, and `address` where a file of the project can be loaded.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        project: &Project,
        seq: &Sequence,
        layers: &[Layer],
        at: Ms,
        scale: f64,
        shown: &dyn Fn(&str) -> Option<Shown>,
        address: &dyn Fn(&str) -> Option<String>,
    ) -> Result<(), String> {
        self.frame += 1;
        self.receive_looks()?;
        let whole = |v: u32| ((v as f64 * scale).round() as u32).max(2);
        let size = (whole(seq.width), whole(seq.height));
        if self.board.as_ref().is_none_or(|b| b.size != size) {
            let kind = self.exact();
            let old = [self.board.take(), self.below.take()];
            self.remove(old);
            self.board = Some(texture(&self.gl, size, 1, kind)?);
            self.below = Some(texture(&self.gl, size, 1, kind)?);
        }
        let mut board = Board {
            size,
            scale,
            scratch: self.scratch.as_ref().map_or((0, 0), |s| s[0].size),
        };
        let [r, g, b] = look::rgb(&seq.background).unwrap_or_default();
        self.aim(self.board.as_ref(), 0);
        self.gl.disable(Gl::SCISSOR_TEST);
        self.gl.clear_color(r as f32, g as f32, b as f32, 1.0);
        self.gl.clear(Gl::COLOR_BUFFER_BIT);
        for l in layers {
            let mut clips = seq.tracks.iter().flat_map(|t| &t.clips);
            let Some(clip) = clips.find(|c| c.id == l.clip_id) else {
                continue;
            };
            let frame = Frame::of(project, seq, clip);
            let mut loaded = self.clips.remove(&clip.id).unwrap_or_default();
            let result = self.clip(
                &mut loaded,
                &mut board,
                seq,
                clip,
                &frame,
                at,
                shown,
                address,
            );
            loaded.last_used = self.frame;
            self.clips.insert(clip.id.clone(), loaded);
            result?;
        }
        self.forget();
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn clip(
        &mut self,
        loaded: &mut Loaded,
        board: &mut Board,
        seq: &Sequence,
        clip: &Clip,
        frame: &Frame,
        at: Ms,
        shown: &dyn Fn(&str) -> Option<Shown>,
        address: &dyn Fn(&str) -> Option<String>,
    ) -> Result<(), String> {
        let local = at - clip.start_ms;
        self.load_picture(loaded, board, seq, clip, frame, local, shown)?;
        let (w, h) = frame.size;
        let most = |limit: f64| (board.scale * frame.largest).min(limit / w.max(h).max(1.0));
        for (place, mask) in [("mask", &clip.mask), ("look area", &clip.look_area)] {
            if let Some(mask) = mask {
                let drawing = svg::Drawing {
                    markup: svg::mask(mask, w, h),
                    width: w,
                    height: h,
                };
                self.load_drawing(loaded, place, &drawing, most(2048.0), None)?;
            }
        }
        if clip.effects.vignette > 0.0 {
            let drawing = svg::Drawing {
                markup: svg::vignette(clip.effects.vignette, w, h),
                width: w,
                height: h,
            };
            self.load_drawing(loaded, "vignette", &drawing, most(1024.0), None)?;
        }
        if let Some([r, g, b]) = look::tables(&clip.effects) {
            let name = format!("{:?} {:?}", clip.effects.curves, clip.effects.wheels);
            if loaded.names.get("tables") != Some(&name) {
                let pixel = |i: usize| [r[i] as f32, g[i] as f32, b[i] as f32, 1.0];
                let pixels: Vec<[f32; 4]> = (0..look::TABLE).map(pixel).collect();
                self.remove([loaded.tables.take()]);
                loaded.tables = Some(numbers(&self.gl, (look::TABLE as u32, 1), &pixels)?);
                loaded.names.insert("tables", name);
            }
        }
        let wanted = &clip.effects.lut;
        if !wanted.is_empty() {
            self.request_look(wanted, address);
        }
        let mut nothing = Source {
            width: 1,
            height: 1,
            planes: None,
            weights: (0.0, 0.0),
            levels: [0; 3],
        };
        let (picture, source) = match &mut loaded.picture {
            Some((picture, source)) => (&*picture, source),
            None if clip.is_adjustment() => (&self.empty, &mut nothing),
            None => return Ok(()),
        };
        let looks = self.looks.clone();
        let looks = looks.borrow();
        let lut = match looks.get(wanted) {
            Some(Look::Ready(texture, layout)) => Some((texture, *layout)),
            _ => None,
        };
        let layout = lut.as_ref().map(|l| l.1);
        let steps = draw::layer(board, clip, frame, local as f64, source, layout);
        if board.scratch.0 > 0
            && self
                .scratch
                .as_ref()
                .is_none_or(|s| s[0].size != board.scratch)
        {
            let kind = self.exact();
            if let Some(old) = self.scratch.take() {
                self.remove(old.map(Some));
            }
            let new = || texture(&self.gl, board.scratch, 1, kind);
            self.scratch = Some([new()?, new()?, new()?]);
        }
        let find = |image: Image| -> &Texture {
            let found = match image {
                Image::Empty => None,
                Image::Solid => Some(&self.solid),
                Image::Canvas => self.board.as_ref(),
                Image::Below => self.below.as_ref(),
                Image::Scratch(i) => self.scratch.as_ref().map(|s| &s[i]),
                Image::Picture(_) | Image::Level(..) => Some(&*picture),
                // Until it is ready, the clip is shown without it.
                Image::Mask => Some(loaded.mask.as_ref().unwrap_or(&self.solid)),
                Image::LookArea => loaded.look_area.as_ref(),
                Image::Vignette => loaded.vignette.as_ref(),
                Image::Tables => loaded.tables.as_ref(),
                Image::Lut => lut.as_ref().map(|l| l.0),
            };
            found.unwrap_or(&self.empty)
        };
        for step in &steps {
            match step {
                Step::Copy([x, y, w, h]) => {
                    self.aim(self.board.as_ref(), 0);
                    self.bind(0, find(Image::Below));
                    let [x, y, w, h] = [x, y, w, h].map(|v| *v as i32);
                    self.gl
                        .copy_tex_sub_image_2d(Gl::TEXTURE_2D, 0, x, y, x, y, w, h);
                }
                Step::Draw {
                    pipeline,
                    target,
                    inputs,
                    params,
                    area,
                } => {
                    let name = match pipeline {
                        Pipeline::Picture => "picture",
                        Pipeline::Sharpen => "sharpen",
                        Pipeline::Blur => "blur",
                        Pipeline::Over | Pipeline::Add | Pipeline::Mix => "compose",
                        Pipeline::Halve => "halve",
                    };
                    let level = match target {
                        Image::Level(_, level) => *level,
                        _ => 0,
                    };
                    self.gl.buffer_sub_data_with_i32_and_u8_array(
                        Gl::UNIFORM_BUFFER,
                        0,
                        &params.bytes(),
                    );
                    for (i, input) in inputs.iter().enumerate() {
                        let place = if i < 4 { i + 1 } else { i + 2 };
                        self.bind(place as u32, find(*input));
                        if let Image::Level(_, level) = input {
                            // Reading one version while the next one is made is only allowed if
                            // nothing else can be read.
                            for name in [Gl::TEXTURE_BASE_LEVEL, Gl::TEXTURE_MAX_LEVEL] {
                                self.gl.tex_parameteri(Gl::TEXTURE_2D, name, *level as i32);
                            }
                        }
                    }
                    self.aim(Some(find(*target)), level);
                    self.run(name, *pipeline, *area);
                    if level > 0 {
                        self.bind(1, picture);
                        let last = picture.levels as i32 - 1;
                        self.gl
                            .tex_parameteri(Gl::TEXTURE_2D, Gl::TEXTURE_BASE_LEVEL, 0);
                        self.gl
                            .tex_parameteri(Gl::TEXTURE_2D, Gl::TEXTURE_MAX_LEVEL, last);
                    }
                }
            }
        }
        Ok(())
    }

    /// Shows what was drawn on the element.
    pub fn present(&self) {
        let Some(board) = &self.board else { return };
        let (w, h) = board.size;
        if (self.canvas.width(), self.canvas.height()) != (w, h) {
            self.canvas.set_width(w);
            self.canvas.set_height(h);
        }
        self.gl.bind_framebuffer(Gl::FRAMEBUFFER, None);
        self.gl.viewport(0, 0, w as i32, h as i32);
        self.bind(1, board);
        self.run("present", Pipeline::Picture, None);
    }

    fn exact(&self) -> u32 {
        if self.precise { Gl::RGBA16F } else { Gl::RGBA8 }
    }

    fn bind(&self, place: u32, texture: &Texture) {
        self.gl.active_texture(Gl::TEXTURE0 + place);
        self.gl.bind_texture(Gl::TEXTURE_2D, Some(&texture.id));
    }

    /// Chooses what is drawn on.
    fn aim(&self, target: Option<&Texture>, level: u32) {
        let Some(target) = target else { return };
        let gl = &self.gl;
        gl.bind_framebuffer(Gl::FRAMEBUFFER, Some(&self.framebuffer));
        gl.framebuffer_texture_2d(
            Gl::FRAMEBUFFER,
            Gl::COLOR_ATTACHMENT0,
            Gl::TEXTURE_2D,
            Some(&target.id),
            level as i32,
        );
        let part = |v: u32| (v >> level).max(1) as i32;
        gl.viewport(0, 0, part(target.size.0), part(target.size.1));
    }

    fn run(&self, name: &str, mode: Pipeline, area: Option<Area>) {
        let gl = &self.gl;
        gl.use_program(self.programs.get(name));
        match mode {
            Pipeline::Over => {
                gl.enable(Gl::BLEND);
                gl.blend_func(Gl::ONE, Gl::ONE_MINUS_SRC_ALPHA);
            }
            Pipeline::Add => {
                gl.enable(Gl::BLEND);
                gl.blend_func_separate(Gl::ONE, Gl::ONE, Gl::ZERO, Gl::ONE);
            }
            _ => gl.disable(Gl::BLEND),
        }
        match area {
            Some([x, y, w, h]) => {
                gl.enable(Gl::SCISSOR_TEST);
                gl.scissor(x as i32, y as i32, w as i32, h as i32);
            }
            None => gl.disable(Gl::SCISSOR_TEST),
        }
        gl.draw_arrays(Gl::TRIANGLES, 0, 3);
    }

    #[allow(clippy::too_many_arguments)]
    fn load_picture(
        &mut self,
        loaded: &mut Loaded,
        board: &Board,
        seq: &Sequence,
        clip: &Clip,
        frame: &Frame,
        local: Ms,
        shown: &dyn Fn(&str) -> Option<Shown>,
    ) -> Result<(), String> {
        let drawing = match &clip.content {
            ClipContent::Media(_) => {
                match shown(&clip.id) {
                    Some(Shown::Video(v)) if v.ready_state() >= 2 && v.video_width() > 0 => {
                        let size = (v.video_width(), v.video_height());
                        self.fit_picture(loaded, size)?;
                        self.gl
                            .tex_sub_image_2d_with_u32_and_u32_and_html_video_element(
                                Gl::TEXTURE_2D,
                                0,
                                0,
                                0,
                                Gl::RGBA,
                                Gl::UNSIGNED_BYTE,
                                &v,
                            )
                            .map_err(text)?;
                    }
                    Some(Shown::Image(i)) if i.complete() && i.natural_width() > 0 => {
                        let name = i.src();
                        if loaded.names.get("picture") != Some(&name) {
                            let size = (i.natural_width(), i.natural_height());
                            self.fit_picture(loaded, size)?;
                            self.copy_image(&i)?;
                            loaded.names.insert("picture", name);
                        }
                    }
                    // The previous picture stays until there is a new one.
                    _ => {}
                }
                return Ok(());
            }
            ClipContent::Text(t) if t.is_animated() => {
                // On the same frames as in the exported video.
                let fps = seq.fps.max(1) as f64;
                let n = (local.max(0) as f64 * fps / 1000.0 + 0.01).floor();
                svg::text_at(t, (n * 1000.0 / fps).round() as Ms, clip.duration_ms)
            }
            ClipContent::Text(t) => svg::text(t),
            ClipContent::Shape(s) => svg::shape(s),
            ClipContent::Adjustment => return Ok(()),
        };
        let font = match &clip.content {
            ClipContent::Text(t) => Some(t.font),
            _ => None,
        };
        let scale = board.scale * frame.largest;
        self.load_drawing(loaded, "picture", &drawing, scale, font)
    }

    /// Prepares the texture for the picture of a clip and selects it.
    fn fit_picture(&self, loaded: &mut Loaded, size: (u32, u32)) -> Result<(), String> {
        match &mut loaded.picture {
            Some((old, source)) if old.size == size => {
                source.levels = [0; 3];
                self.bind(0, old);
            }
            old => {
                self.remove([old.take().map(|o| o.0)]);
                let levels = draw::level_count(size.0, size.1);
                let new = texture(&self.gl, size, levels, Gl::RGBA8)?;
                let source = Source {
                    width: size.0,
                    height: size.1,
                    planes: None,
                    weights: (0.0, 0.0),
                    levels: [0; 3],
                };
                loaded.picture = Some((new, source));
            }
        }
        Ok(())
    }

    /// Copies a picture into the selected texture.
    fn copy_image(&self, image: &HtmlImageElement) -> Result<(), String> {
        let gl = &self.gl;
        gl.pixel_storei(Gl::UNPACK_PREMULTIPLY_ALPHA_WEBGL, 1);
        let result = gl.tex_sub_image_2d_with_u32_and_u32_and_html_image_element(
            Gl::TEXTURE_2D,
            0,
            0,
            0,
            Gl::RGBA,
            Gl::UNSIGNED_BYTE,
            image,
        );
        gl.pixel_storei(Gl::UNPACK_PREMULTIPLY_ALPHA_WEBGL, 0);
        result.map_err(text)
    }

    fn load_drawing(
        &mut self,
        loaded: &mut Loaded,
        place: &'static str,
        drawing: &svg::Drawing,
        scale: f64,
        font: Option<Font>,
    ) -> Result<(), String> {
        let pixels = |v: f64| (v * scale).ceil().clamp(1.0, 4096.0) as u32;
        let size = (pixels(drawing.width), pixels(drawing.height));
        let name = format!("{}x{} {}", size.0, size.1, drawing.markup);
        if loaded.names.get(place) == Some(&name) {
            self.drawings.touch(&name, self.frame);
            return Ok(());
        }
        let found = self
            .drawings
            .find(&name, drawing, size, font, self.frame, &self.again);
        let Some(image) = found else {
            return Ok(());
        };
        if place == "picture" {
            self.fit_picture(loaded, size)?;
        } else {
            let slot = match place {
                "mask" => &mut loaded.mask,
                "look area" => &mut loaded.look_area,
                _ => &mut loaded.vignette,
            };
            self.remove([slot.take()]);
            *slot = Some(texture(&self.gl, size, 1, Gl::RGBA8)?);
        }
        self.copy_image(&image)?;
        loaded.names.insert(place, name);
        Ok(())
    }

    fn request_look(&self, id: &str, address: &dyn Fn(&str) -> Option<String>) {
        if self.looks.borrow().contains_key(id) {
            return;
        }
        let Some(address) = address(id) else { return };
        self.looks.borrow_mut().insert(id.into(), Look::Loading);
        let (id, arrived, again) = (id.to_string(), self.arrived.clone(), self.again.clone());
        leptos::task::spawn_local(async move {
            let lut = match gloo_net::http::Request::get(&address).send().await {
                Ok(answer) if answer.ok() => answer.text().await.ok(),
                _ => None,
            };
            let lut = lut.and_then(|text| Lut::parse(&text).ok());
            arrived.borrow_mut().push((id, lut));
            again();
        });
    }

    fn receive_looks(&self) -> Result<(), String> {
        for (id, lut) in self.arrived.borrow_mut().drain(..) {
            let look = match lut {
                Some(lut) => {
                    let (columns, size, pixels) = lut.picture();
                    Look::Ready(numbers(&self.gl, size, &pixels)?, (lut.size, columns))
                }
                None => Look::Failed,
            };
            self.looks.borrow_mut().insert(id, look);
        }
        Ok(())
    }

    fn remove<const N: usize>(&self, textures: [Option<Texture>; N]) {
        for texture in textures.into_iter().flatten() {
            self.gl.delete_texture(Some(&texture.id));
        }
    }

    /// Frees what was not needed for a while.
    fn forget(&mut self) {
        let now = self.frame;
        let old: Vec<String> = self
            .clips
            .iter()
            .filter(|(_, c)| now - c.last_used > KEEP)
            .map(|(id, _)| id.clone())
            .collect();
        for id in old {
            if let Some(c) = self.clips.remove(&id) {
                let picture = c.picture.map(|p| p.0);
                self.remove([picture, c.mask, c.look_area, c.vignette, c.tables]);
            }
        }
        self.drawings
            .pictures
            .retain(|_, d| now - d.last_used <= KEEP);
    }
}

impl Drawings {
    fn touch(&mut self, name: &str, now: u32) {
        if let Some(d) = self.pictures.get_mut(name) {
            d.last_used = now;
        }
    }

    /// The picture, if the browser has finished it. Otherwise `again` is called when it has.
    fn find(
        &mut self,
        name: &str,
        drawing: &svg::Drawing,
        (width, height): (u32, u32),
        font: Option<Font>,
        now: u32,
        again: &Rc<dyn Fn()>,
    ) -> Option<HtmlImageElement> {
        if let Some(d) = self.pictures.get_mut(name) {
            d.last_used = now;
            return d.ready.borrow().then(|| d.element.clone());
        }
        // Pictures cannot use the fonts of the page, so they get their own copy.
        let font = font.map_or("", |f| {
            self.fonts
                .entry(f.family())
                .or_insert_with(|| font_style(f))
        });
        let inside = drawing.markup.find('>')? + 1;
        let markup = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox="0 0 {} {}" preserveAspectRatio="none">{font}{}"#,
            drawing.width,
            drawing.height,
            &drawing.markup[inside..]
        );
        let kind = web_sys::BlobPropertyBag::new();
        kind.set_type("image/svg+xml");
        let parts = Array::of1(&markup.into());
        let blob = web_sys::Blob::new_with_str_sequence_and_options(&parts, &kind).ok()?;
        let address = web_sys::Url::create_object_url_with_blob(&blob).ok()?;
        let element = HtmlImageElement::new().ok()?;
        let ready = Rc::new(RefCell::new(false));
        let loaded = {
            let (ready, again, address) = (ready.clone(), again.clone(), address.clone());
            Closure::once_into_js(move || {
                *ready.borrow_mut() = true;
                let _ = web_sys::Url::revoke_object_url(&address);
                again();
            })
        };
        element.set_onload(Some(loaded.unchecked_ref()));
        element.set_src(&address);
        self.pictures.insert(
            name.into(),
            Drawing {
                element,
                ready,
                last_used: now,
            },
        );
        None
    }
}

fn font_style(font: Font) -> String {
    let letters: String = font.data().iter().map(|b| *b as char).collect();
    let data = window().btoa(&letters).unwrap_or_default();
    format!(
        "<style>@font-face{{font-family:\"{}\";font-weight:{};src:url(data:font/ttf;base64,{data})}}</style>",
        font.family(),
        font.weight()
    )
}

/// A new texture, which is also selected.
fn texture(gl: &Gl, size: (u32, u32), levels: u32, format: u32) -> Result<Texture, String> {
    let id = gl.create_texture().ok_or("the graphics card is lost")?;
    gl.active_texture(Gl::TEXTURE0);
    gl.bind_texture(Gl::TEXTURE_2D, Some(&id));
    let (width, height) = (size.0 as i32, size.1 as i32);
    gl.tex_storage_2d(Gl::TEXTURE_2D, levels as i32, format, width, height);
    // Exact numbers cannot be mixed by the graphics card, and never are.
    let (near, far) = match (format, levels) {
        (Gl::RGBA32F, _) => (Gl::NEAREST, Gl::NEAREST),
        (_, 1) => (Gl::LINEAR, Gl::LINEAR),
        _ => (Gl::LINEAR, Gl::LINEAR_MIPMAP_NEAREST),
    };
    for (name, value) in [
        (Gl::TEXTURE_MAG_FILTER, near),
        (Gl::TEXTURE_MIN_FILTER, far),
        (Gl::TEXTURE_WRAP_S, Gl::CLAMP_TO_EDGE),
        (Gl::TEXTURE_WRAP_T, Gl::CLAMP_TO_EDGE),
    ] {
        gl.tex_parameteri(Gl::TEXTURE_2D, name, value as i32);
    }
    Ok(Texture { id, size, levels })
}

fn numbers(gl: &Gl, size: (u32, u32), pixels: &[[f32; 4]]) -> Result<Texture, String> {
    let texture = texture(gl, size, 1, Gl::RGBA32F)?;
    let values = js_sys::Float32Array::from(pixels.as_flattened());
    gl.tex_sub_image_2d_with_i32_and_i32_and_u32_and_type_and_opt_array_buffer_view(
        Gl::TEXTURE_2D,
        0,
        0,
        0,
        size.0 as i32,
        size.1 as i32,
        Gl::RGBA,
        Gl::FLOAT,
        Some(&values),
    )
    .map_err(text)?;
    Ok(texture)
}

fn build(
    gl: &Gl,
    source: &str,
    block: &str,
    images: &[(&str, u32)],
) -> Result<WebGlProgram, String> {
    let lost = "the graphics card is lost";
    let program = gl.create_program().ok_or(lost)?;
    for (kind, source) in [(Gl::VERTEX_SHADER, VERTEX), (Gl::FRAGMENT_SHADER, source)] {
        let shader = gl.create_shader(kind).ok_or(lost)?;
        gl.shader_source(&shader, source);
        gl.compile_shader(&shader);
        gl.attach_shader(&program, &shader);
        if let Some(problem) = gl.get_shader_info_log(&shader).filter(|p| !p.is_empty())
            && !gl
                .get_shader_parameter(&shader, Gl::COMPILE_STATUS)
                .is_truthy()
        {
            return Err(problem);
        }
    }
    gl.link_program(&program);
    if !gl
        .get_program_parameter(&program, Gl::LINK_STATUS)
        .is_truthy()
    {
        return Err(gl.get_program_info_log(&program).unwrap_or_default());
    }
    gl.use_program(Some(&program));
    let index = gl.get_uniform_block_index(&program, block);
    if index != Gl::INVALID_INDEX {
        gl.uniform_block_binding(&program, index, 0);
    }
    for (name, place) in images {
        let at = gl.get_uniform_location(&program, name);
        gl.uniform1i(at.as_ref(), *place as i32);
    }
    Ok(program)
}

/// For the scopes.
impl Painter {
    /// The picture as red, green, blue and alpha, from top to bottom.
    pub fn pixels(&self) -> Result<((u32, u32), Vec<u8>), String> {
        let board = self.board.as_ref().ok_or("nothing was drawn yet")?;
        let copy = texture(&self.gl, board.size, 1, Gl::RGBA8)?;
        self.aim(Some(&copy), 0);
        self.bind(1, board);
        self.run("show", Pipeline::Picture, None);
        let (w, h) = board.size;
        let bytes = Uint8Array::new_with_length(w * h * 4);
        let result = self
            .gl
            .read_pixels_with_opt_array_buffer_view(
                0,
                0,
                w as i32,
                h as i32,
                Gl::RGBA,
                Gl::UNSIGNED_BYTE,
                Some(&bytes),
            )
            .map_err(text);
        self.remove([Some(copy)]);
        result.map(|()| (board.size, bytes.to_vec()))
    }
}
