//! Draws the picture of a video on the graphics card.
//!
//! FFmpeg decodes the source files and compresses the result. Everything in between happens here,
//! as planned by [`crate::draw`], which the preview in the browser uses as well.
//! Not every computer can do this, so [`crate::render`] can do the same with FFmpeg's filters.
//!
//! Every clip has a thread that prepares its pictures. The clips that come next are already opened
//! while the current ones are drawn, because starting FFmpeg takes longer than drawing.

use crate::draw::{self, Area, Board, Frame, Image, Params, Pipeline, Planes, SLOT, Source};
use crate::evaluate::tail_ms;
use crate::hdr::Hdr;
use crate::look;
use crate::lut::Lut;
use crate::media::{self, Cancel, Error, Result, io_err, other};
use crate::model::*;
use crate::render::{Builder, DECODER_THREADS, Frames, frame_at, rasterise, retimed, video_start};
use crate::svg;
use resvg::tiny_skia::Pixmap;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::Scope;
use std::time::Duration;
use wgpu::{Texture, TextureFormat, TextureUsages, TextureView};

/// How many clips are opened before it is their turn.
const AHEAD: usize = 4;
/// How many pictures of a clip are waiting to be drawn.
const PREPARED: usize = 3;
/// How many frames the graphics card works on at the same time.
const IN_FLIGHT: usize = 3;
/// Masks do not need more pixels than this on their longer side, and vignettes only a few.
const MASK_SIZE: f64 = 4096.0;
const VIGNETTE_SIZE: f64 = 1024.0;
const CANVAS: TextureFormat = TextureFormat::Rgba16Float;

/// An open graphics card with everything that does not depend on the video.
pub(crate) struct Gpu {
    pub name: String,
    device: wgpu::Device,
    queue: wgpu::Queue,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    picture: wgpu::RenderPipeline,
    sharpen: wgpu::RenderPipeline,
    blur: wgpu::RenderPipeline,
    /// Puts a layer on the canvas: normally, adding light, or calculating the result itself.
    over: wgpu::RenderPipeline,
    add: wgpu::RenderPipeline,
    mix: wgpu::RenderPipeline,
    halve_plane: wgpu::RenderPipeline,
    halve_colors: wgpu::RenderPipeline,
    luma: wgpu::RenderPipeline,
    chroma: wgpu::RenderPipeline,
    show: wgpu::RenderPipeline,
    /// Stand-ins for a mask that shows everything and a vignette that darkens nothing.
    solid: TextureView,
    empty: TextureView,
    /// The first thing that went wrong. The graphics card reports it later than it happens.
    failure: Arc<Mutex<Option<String>>>,
}

impl Gpu {
    /// Opens the best graphics card. `software` also accepts a driver that only imitates one,
    /// which is slow but useful for tests.
    pub fn open(software: bool) -> Result<Gpu> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::PRIMARY,
            flags: wgpu::InstanceFlags::empty(),
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let rank = |a: &wgpu::Adapter| {
            let info = a.get_info();
            let kind = match info.device_type {
                wgpu::DeviceType::DiscreteGpu => 4,
                wgpu::DeviceType::IntegratedGpu => 3,
                wgpu::DeviceType::VirtualGpu => 2,
                wgpu::DeviceType::Other => 1,
                wgpu::DeviceType::Cpu => 0,
            };
            (kind, info.backend == wgpu::Backend::Vulkan)
        };
        let adapters =
            pollster::block_on(instance.enumerate_adapters(wgpu::Backends::PRIMARY)).into_iter();
        let adapter = adapters
            .filter(|a| software || rank(a).0 > 0)
            .max_by_key(rank)
            .ok_or_else(|| Error::Other("there is no graphics card".into()))?;
        let request = wgpu::DeviceDescriptor {
            required_limits: adapter.limits(),
            ..Default::default()
        };
        let (device, queue) = pollster::block_on(adapter.request_device(&request))
            .map_err(|e| Error::Other(format!("cannot use the graphics card: {e}")))?;
        let failure = Arc::new(Mutex::new(None));
        let first = failure.clone();
        let report = move |message: String| {
            let mut first = first.lock().unwrap_or_else(|e| e.into_inner());
            first.get_or_insert(message);
        };
        let lost = report.clone();
        device.on_uncaptured_error(Arc::new(move |e: wgpu::Error| report(e.to_string())));
        device.set_device_lost_callback(move |_, message| {
            if !message.is_empty() {
                lost(message);
            }
        });

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(draw::SHADERS.into()),
        });
        let texture = |binding, filterable| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: None,
                    },
                    count: None,
                },
                texture(1, true),
                texture(2, true),
                texture(3, true),
                texture(4, true),
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                texture(6, false),
                texture(7, false),
                texture(8, true),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = |entry, format, blend| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("everywhere"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let keep_alpha = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::Zero,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        let adding = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                ..keep_alpha
            },
            alpha: keep_alpha,
        };
        let over = wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING;
        let mut gpu = Gpu {
            name: adapter.get_info().name,
            picture: pipeline("picture", CANVAS, None),
            sharpen: pipeline("sharpen", CANVAS, None),
            blur: pipeline("blur", CANVAS, None),
            over: pipeline("compose", CANVAS, Some(over)),
            add: pipeline("compose", CANVAS, Some(adding)),
            mix: pipeline("compose", CANVAS, None),
            halve_plane: pipeline("halve", TextureFormat::R8Unorm, None),
            halve_colors: pipeline("halve", TextureFormat::Rgba8Unorm, None),
            luma: pipeline("luma", TextureFormat::R8Unorm, None),
            chroma: pipeline("chroma", TextureFormat::Rg8Unorm, None),
            show: pipeline("show", TextureFormat::Rgba8Unorm, None),
            sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            }),
            solid: device
                .create_texture(&describe(1, 1, 1, TextureFormat::Rgba8Unorm, INPUT))
                .create_view(&Default::default()),
            empty: device
                .create_texture(&describe(1, 1, 1, TextureFormat::Rgba8Unorm, INPUT))
                .create_view(&Default::default()),
            layout,
            device,
            queue,
            failure,
        };
        let pixel = |value| gpu.upload(1, 1, TextureFormat::Rgba8Unorm, &[value; 4]);
        let (solid, empty) = (pixel(255), pixel(0));
        gpu.solid = solid.create_view(&Default::default());
        gpu.empty = empty.create_view(&Default::default());
        gpu.check()?;
        Ok(gpu)
    }

    fn check(&self) -> Result<()> {
        match self
            .failure
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            Some(message) => other(format!("the graphics card reports: {message}")),
            None => Ok(()),
        }
    }

    fn texture(&self, width: u32, height: u32, format: TextureFormat) -> Texture {
        let usage = TextureUsages::RENDER_ATTACHMENT
            | TextureUsages::TEXTURE_BINDING
            | TextureUsages::COPY_SRC
            | TextureUsages::COPY_DST;
        self.device
            .create_texture(&describe(width, height, 1, format, usage))
    }

    fn write(&self, texture: &Texture, pixels: &[u8]) {
        let size = texture.size();
        let bytes = texture.format().block_copy_size(None).unwrap_or(1);
        self.queue.write_texture(
            texture.as_image_copy(),
            pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size.width * bytes),
                rows_per_image: None,
            },
            size,
        );
    }

    /// Shared memory for a frame of a video. The processor can write to it right away.
    fn stage(&self, planes: &Planes) -> wgpu::Buffer {
        self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: staged_sizes(planes).iter().sum::<usize>() as u64,
            usage: wgpu::BufferUsages::MAP_WRITE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: true,
        })
    }

    fn upload(&self, width: u32, height: u32, format: TextureFormat, pixels: &[u8]) -> Texture {
        let texture = self
            .device
            .create_texture(&describe(width, height, 1, format, INPUT));
        self.write(&texture, pixels);
        texture
    }

    /// A texture with exact numbers.
    fn numbers(&self, (width, height): (u32, u32), pixels: &[[f32; 4]]) -> TextureView {
        let bytes: Vec<u8> = pixels
            .iter()
            .flatten()
            .flat_map(|v| v.to_ne_bytes())
            .collect();
        view(&self.upload(width, height, TextureFormat::Rgba32Float, &bytes))
    }

    fn check_size(&self, width: u32, height: u32) -> Result<()> {
        let most = self.device.limits().max_texture_dimension_2d;
        if width > most || height > most {
            return other(format!(
                "{width}x{height} is too large for the graphics card"
            ));
        }
        Ok(())
    }
}

const INPUT: TextureUsages = TextureUsages::TEXTURE_BINDING.union(TextureUsages::COPY_DST);

fn describe(
    width: u32,
    height: u32,
    levels: u32,
    format: TextureFormat,
    usage: TextureUsages,
) -> wgpu::TextureDescriptor<'static> {
    wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: levels,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
        texture_binding_view_dimension: None,
    }
}

fn view(texture: &Texture) -> TextureView {
    texture.create_view(&Default::default())
}

fn level_view(texture: &Texture, level: u32) -> TextureView {
    texture.create_view(&wgpu::TextureViewDescriptor {
        base_mip_level: level,
        mip_level_count: Some(1),
        ..Default::default()
    })
}

/// Rows in shared memory start at multiples of 256 bytes.
fn stride(row: usize) -> usize {
    row.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize)
}

fn row_layout(offset: usize, row: usize) -> wgpu::TexelCopyBufferLayout {
    wgpu::TexelCopyBufferLayout {
        offset: offset as u64,
        bytes_per_row: Some(stride(row) as u32),
        rows_per_image: None,
    }
}

/// Something the graphics card has to do for a frame, in this order.
enum Step<'a> {
    Draw {
        pipeline: &'a wgpu::RenderPipeline,
        target: TextureView,
        textures: [TextureView; 7],
        params: Box<Params>,
        area: Option<Area>,
        clear: Option<wgpu::Color>,
    },
    Copy {
        from: Texture,
        to: Texture,
        area: Area,
    },
    /// Takes a plane of a video out of shared memory.
    Load {
        from: wgpu::Buffer,
        offset: usize,
        to: Texture,
    },
}

/// Reads the first line of the simple format in which FFmpeg passes on raw video.
fn parse_planes(header: &str) -> Result<Planes> {
    let tag = |name: char| {
        header
            .split_ascii_whitespace()
            .find_map(|t| t.strip_prefix(name))
    };
    let number = |name| tag(name).and_then(|v| v.parse::<u32>().ok());
    let (Some(width), Some(height)) = (number('W'), number('H')) else {
        return other(format!("FFmpeg sent unexpected video: {header}"));
    };
    let half = |v: u32| v.div_ceil(2);
    let (chroma_width, chroma_height) = match tag('C').map_or("420", |c| &c[..c.len().min(3)]) {
        "420" => (half(width), half(height)),
        "422" => (half(width), height),
        "444" => (width, height),
        kind => return other(format!("FFmpeg sent unexpected colours: {kind}")),
    };
    Ok(Planes {
        width,
        height,
        chroma_width,
        chroma_height,
        full_range: header.contains("XCOLORRANGE=FULL"),
    })
}

/// Width and height of the brightness and the two colours.
fn sizes(p: &Planes) -> [(u32, u32); 3] {
    let chroma = (p.chroma_width, p.chroma_height);
    [(p.width, p.height), chroma, chroma]
}

/// Bytes in shared memory for each of them.
fn staged_sizes(p: &Planes) -> [usize; 3] {
    sizes(p).map(|(w, h)| stride(w as usize) * h as usize)
}

/// What the thread of a clip sends. There is one picture for every frame until nothing changes any
/// more.
enum Message {
    Mask(Pixmap),
    LookArea(Pixmap),
    Vignette(Pixmap),
    /// See [`look::tables`].
    Tables(Vec<[f32; 4]>),
    Lut(Lut),
    Same,
    Colors(Pixmap),
    /// The planes are in shared memory.
    Video(Planes, wgpu::Buffer),
}

type Send = SyncSender<Result<Message>>;

/// Nobody is waiting for the pictures any more.
fn send(to: &Send, message: Message) -> Result<()> {
    to.send(Ok(message)).map_err(|_| Error::Cancelled)
}

/// Everything a thread needs to prepare the pictures of a clip.
struct Preparation<'a> {
    gpu: &'a Gpu,
    clip: Clip,
    /// Path and asset, for media clips.
    file: Option<(PathBuf, Asset)>,
    lut: Option<PathBuf>,
    first: i64,
    shown: Frames,
    fps: u32,
    /// Size of the visible part of the picture in canvas pixels.
    size: (f64, f64),
    /// Largest number of output pixels per canvas pixel.
    scale: f64,
}

impl Preparation<'_> {
    fn run(&self, to: &Send, used: &Receiver<wgpu::Buffer>, cancel: &Cancel) -> Result<()> {
        let (width, height) = self.size;
        let within = |most: f64| self.scale.min(most / width.max(height).max(1.0));
        if let Some(mask) = &self.clip.mask {
            let drawing = svg::Drawing {
                markup: svg::mask(mask, width, height),
                width,
                height,
            };
            send(to, Message::Mask(rasterise(&drawing, within(MASK_SIZE))?))?;
        }
        if let Some(area) = &self.clip.look_area {
            let drawing = svg::Drawing {
                markup: svg::mask(area, width, height),
                width,
                height,
            };
            send(
                to,
                Message::LookArea(rasterise(&drawing, within(MASK_SIZE))?),
            )?;
        }
        let strength = self.clip.effects.vignette;
        if strength > 0.0 {
            let drawing = svg::Drawing {
                markup: svg::vignette(strength, width, height),
                width,
                height,
            };
            let vignette = rasterise(&drawing, within(VIGNETTE_SIZE))?;
            send(to, Message::Vignette(vignette))?;
        }
        if let Some([r, g, b]) = look::tables(&self.clip.effects) {
            let pixel = |i: usize| [r[i] as f32, g[i] as f32, b[i] as f32, 1.0];
            send(to, Message::Tables((0..look::TABLE).map(pixel).collect()))?;
        }
        if let Some(path) = &self.lut {
            send(to, Message::Lut(media::read_lut(path)?))?;
        }
        match (&self.clip.content, &self.file) {
            (ClipContent::Media(m), Some((path, asset))) => {
                if asset.kind == AssetKind::Image {
                    send(to, Message::Colors(read_image(path)?))
                } else {
                    self.decode(m, path, asset, to, used, cancel)
                }
            }
            (ClipContent::Media(_), None) => Ok(()),
            (ClipContent::Text(text), _) if text.is_animated() => self.animate(text, to),
            (ClipContent::Text(text), _) => self.draw_once(svg::text(text), to),
            (ClipContent::Shape(shape), _) => self.draw_once(svg::shape(shape), to),
            (ClipContent::Adjustment, _) => Ok(()),
        }
    }

    fn draw_once(&self, drawing: svg::Drawing, to: &Send) -> Result<()> {
        send(to, Message::Colors(rasterise(&drawing, self.scale)?))
    }

    fn animate(&self, text: &TextProps, to: &Send) -> Result<()> {
        let mut last = String::new();
        for n in self.shown.from..self.shown.to {
            let at = ((n - self.first) as f64 * 1000.0 / self.fps as f64).round() as Ms;
            let drawing = svg::text_at(text, at, self.clip.duration_ms);
            if drawing.markup == last {
                send(to, Message::Same)?;
                continue;
            }
            send(to, Message::Colors(rasterise(&drawing, self.scale)?))?;
            last = drawing.markup;
        }
        Ok(())
    }

    fn decode(
        &self,
        media: &MediaProps,
        path: &Path,
        asset: &Asset,
        to: &Send,
        used: &Receiver<wgpu::Buffer>,
        cancel: &Cancel,
    ) -> Result<()> {
        let fps = self.fps as f64;
        let start = video_start(
            &self.clip,
            media,
            (self.shown.from - self.first) as f64 / fps,
            fps,
        );
        // Afterwards the last picture stays.
        let end = frame_at(self.clip.duration_ms, self.fps) + self.first;
        let count = (end.min(self.shown.to) - self.shown.from).max(1);
        // Under a transition only the last picture is needed.
        let last = self.clip.duration_ms as f64 / 1000.0 - 1.0 / fps;
        let local = ((self.shown.from - self.first) as f64 / fps)
            .min(last)
            .max(0.0);
        let mut filter = format!(
            "setpts={},fps={}:start_time=0,trim=end_frame={count}",
            retimed(&self.clip, local, start.early),
            self.fps
        );
        if let Some(hdr) = Hdr::of(asset) {
            let colors = hdr.filters("")?;
            filter += &format!(",{colors},scale=out_color_matrix=bt709:out_range=tv");
        } else if matches!(asset.color_space.as_str(), "" | "unknown" | "gbr") {
            // Also says how to convert video that is stored as red, green and blue.
            let matrix = if media::is_untagged_hd(asset) {
                "bt709"
            } else {
                "bt601"
            };
            filter += &format!(",scale=in_color_matrix={matrix}:out_color_matrix={matrix}");
        }
        filter += ",format=yuv420p|yuv422p|yuv444p";
        let mut c = media::ffmpeg();
        c.args(["-threads", DECODER_THREADS])
            .args(["-ss", &format!("{:.6}", start.source - start.early)])
            .args(["-t", &format!("{:.6}", start.early + start.length)])
            .args(media::input(path))
            .args(["-map", "0:v:0", "-vf", &filter, "-fps_mode", "passthrough"])
            .args(["-f", "yuv4mpegpipe", "-strict", "-1", "pipe:1"]);
        media::read_from(&mut c, |output| {
            let mut output = BufReader::with_capacity(1 << 18, output);
            let mut line = String::new();
            output
                .read_line(&mut line)
                .map_err(io_err("reading video"))?;
            if line.is_empty() {
                // There is no picture at this place, or FFmpeg failed and will say why.
                return Ok(());
            }
            let planes = parse_planes(&line)?;
            loop {
                cancel.check()?;
                line.clear();
                let found = output.read_line(&mut line);
                if found.map_err(io_err("reading video"))? == 0 {
                    return Ok(());
                }
                let buffer = used.try_recv().unwrap_or_else(|_| self.gpu.stage(&planes));
                if !fill(&buffer, &planes, &mut output)? {
                    return Ok(());
                }
                send(to, Message::Video(planes, buffer))?;
            }
        })
    }
}

/// Copies a frame into shared memory. Returns false if the video ends before the frame does.
fn fill(buffer: &wgpu::Buffer, planes: &Planes, from: &mut impl BufRead) -> Result<bool> {
    let mapped = buffer.get_mapped_range_mut(..);
    let mut mapped = mapped.map_err(|e| Error::Other(format!("cannot reach the memory: {e}")))?;
    let mut offset = 0;
    for (width, height) in sizes(planes) {
        for _ in 0..height {
            let (mut at, end) = (offset, offset + width as usize);
            while at < end {
                let found = from.fill_buf().map_err(io_err("reading video"))?;
                if found.is_empty() {
                    return Ok(false);
                }
                let n = found.len().min(end - at);
                mapped.slice(at..at + n).copy_from_slice(&found[..n]);
                from.consume(n);
                at += n;
            }
            offset += stride(width as usize);
        }
    }
    drop(mapped);
    buffer.unmap();
    Ok(true)
}

/// Reads a picture file with transparency.
fn read_image(path: &Path) -> Result<Pixmap> {
    let mut c = media::ffmpeg();
    c.args(media::input(path))
        .args(["-map", "0:v:0", "-frames:v", "1", "-pix_fmt", "rgba"])
        .args(["-c:v", "pam", "-f", "image2pipe", "pipe:1"]);
    let mut picture = None;
    media::read_from(&mut c, |output| {
        let mut output = BufReader::new(output);
        let (mut width, mut height) = (0, 0);
        loop {
            let mut line = String::new();
            let found = output.read_line(&mut line);
            if found.map_err(io_err("reading a picture"))? == 0 {
                return Ok(());
            }
            let number = |name| line.trim().strip_prefix(name).and_then(|v| v.parse().ok());
            width = number("WIDTH ").unwrap_or(width);
            height = number("HEIGHT ").unwrap_or(height);
            if line.trim() == "ENDHDR" {
                break;
            }
        }
        let Some(mut pixmap) = Pixmap::new(width, height) else {
            return other("the picture has no size");
        };
        output
            .read_exact(pixmap.data_mut())
            .map_err(io_err("reading a picture"))?;
        for pixel in pixmap.data_mut().as_chunks_mut::<4>().0 {
            let alpha = pixel[3] as u32;
            for value in &mut pixel[..3] {
                *value = ((*value as u32 * alpha + 127) / 255) as u8;
            }
        }
        picture = Some(pixmap);
        Ok(())
    })?;
    picture.ok_or_else(|| Error::Other(format!("{} is not a picture", path.display())))
}

/// The current picture of a clip on the graphics card.
struct Picture {
    /// One with all colours, or brightness and two for the colour.
    textures: Vec<Texture>,
    views: Vec<TextureView>,
    source: Source,
}

impl Picture {
    fn new(
        gpu: &Gpu,
        sizes: &[(u32, u32)],
        planes: Option<Planes>,
        weights: (f64, f64),
    ) -> Result<Picture> {
        let format = if planes.is_some() {
            TextureFormat::R8Unorm
        } else {
            TextureFormat::Rgba8Unorm
        };
        let usage = INPUT | TextureUsages::RENDER_ATTACHMENT;
        let mut textures = Vec::new();
        for &(w, h) in sizes {
            gpu.check_size(w, h)?;
            let description = describe(w, h, draw::level_count(w, h), format, usage);
            textures.push(gpu.device.create_texture(&description));
        }
        Ok(Picture {
            views: textures.iter().map(view).collect(),
            source: Source {
                width: sizes[0].0,
                height: sizes[0].1,
                planes,
                weights,
                levels: [0; 3],
            },
            textures,
        })
    }
}

/// The thread of a clip and what it has sent so far.
struct Stream {
    messages: Receiver<Result<Message>>,
    used: Sender<wgpu::Buffer>,
    ended: bool,
    picture: Option<Picture>,
    mask: Option<TextureView>,
    look_area: Option<TextureView>,
    vignette: Option<TextureView>,
    tables: Option<TextureView>,
    /// With the steps per colour and the slices per row.
    lut: Option<(TextureView, (usize, usize))>,
    /// How the colours of a video are stored.
    weights: (f64, f64),
}

impl Stream {
    /// Takes the picture for the next frame. `loaded` collects the shared memory that can be used
    /// again after the frame was drawn.
    fn advance(
        &mut self,
        gpu: &Gpu,
        steps: &mut Vec<Step>,
        loaded: &mut Vec<(wgpu::Buffer, Sender<wgpu::Buffer>)>,
    ) -> Result<()> {
        while !self.ended {
            let load = |p: &Pixmap| -> Result<TextureView> {
                gpu.check_size(p.width(), p.height())?;
                let format = TextureFormat::Rgba8Unorm;
                Ok(view(&gpu.upload(p.width(), p.height(), format, p.data())))
            };
            match self.messages.recv() {
                Err(_) => self.ended = true,
                Ok(Err(e)) => return Err(e),
                Ok(Ok(Message::Mask(p))) => self.mask = Some(load(&p)?),
                Ok(Ok(Message::LookArea(p))) => self.look_area = Some(load(&p)?),
                Ok(Ok(Message::Vignette(p))) => self.vignette = Some(load(&p)?),
                Ok(Ok(Message::Tables(pixels))) => {
                    self.tables = Some(gpu.numbers((look::TABLE as u32, 1), &pixels));
                }
                Ok(Ok(Message::Lut(lut))) => {
                    let (columns, size, pixels) = lut.picture();
                    gpu.check_size(size.0, size.1)?;
                    self.lut = Some((gpu.numbers(size, &pixels), (lut.size, columns)));
                }
                Ok(Ok(Message::Same)) => return Ok(()),
                Ok(Ok(Message::Colors(p))) => {
                    let size = (p.width(), p.height());
                    let picture = self.reuse(gpu, &[size], None)?;
                    gpu.write(&picture.textures[0], p.data());
                    return Ok(());
                }
                Ok(Ok(Message::Video(planes, buffer))) => {
                    let picture = self.reuse(gpu, &sizes(&planes), Some(planes))?;
                    let mut offset = 0;
                    for (texture, size) in picture.textures.iter().zip(staged_sizes(&planes)) {
                        steps.push(Step::Load {
                            from: buffer.clone(),
                            offset,
                            to: texture.clone(),
                        });
                        offset += size;
                    }
                    loaded.push((buffer, self.used.clone()));
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    fn reuse(
        &mut self,
        gpu: &Gpu,
        sizes: &[(u32, u32)],
        video: Option<Planes>,
    ) -> Result<&mut Picture> {
        let fits = |p: &Picture| {
            let current = p.textures.iter().map(|t| (t.width(), t.height()));
            p.source.planes == video && current.eq(sizes.iter().copied())
        };
        let old = self.picture.take().filter(fits);
        let picture = match old {
            Some(picture) => picture,
            None => Picture::new(gpu, sizes, video, self.weights)?,
        };
        let picture = self.picture.insert(picture);
        picture.source.levels = [0; 3];
        Ok(picture)
    }
}

/// A clip that is visible at some point.
struct Item<'a> {
    clip: &'a Clip,
    /// Position from bottom to top.
    order: usize,
    /// Frame at which the clip starts. The part that is rendered can begin later.
    first: i64,
    shown: Frames,
    frame: Frame<'a>,
    stream: Option<Stream>,
}

struct Scene<'scope, 'env> {
    gpu: &'env Gpu,
    builder: &'env Builder<'env>,
    scope: &'scope Scope<'scope, 'env>,
    cancel: Cancel,
    /// In the order in which they appear.
    items: Vec<Item<'env>>,
    opened: usize,
    /// Indices of the visible items from bottom to top.
    visible: Vec<usize>,
    size: (u32, u32),
    board: Board,
    canvas: Texture,
    /// A copy of the canvas for blend modes that need to know what is underneath.
    below: Option<Texture>,
    scratch: Option<[Texture; 3]>,
    params: wgpu::Buffer,
    /// Shared memory that the current frame uses, and who wants it back.
    loaded: Vec<(wgpu::Buffer, Sender<wgpu::Buffer>)>,
}

impl<'scope, 'env> Scene<'scope, 'env> {
    fn new(
        gpu: &'env Gpu,
        builder: &'env Builder<'env>,
        scope: &'scope Scope<'scope, 'env>,
        range: Frames,
        cancel: &Cancel,
    ) -> Result<Self> {
        let fps = builder.seq.fps;
        let mut items = Vec::new();
        for track in &builder.seq.tracks {
            if track.hidden || track.kind == TrackKind::Audio {
                continue;
            }
            for (i, clip) in track.clips.iter().enumerate() {
                let first = frame_at(clip.start_ms, fps);
                let shown = Frames {
                    from: first.max(range.from),
                    to: frame_at(clip.end_ms() + tail_ms(track, i), fps).min(range.to),
                };
                let asset = clip
                    .media()
                    .and_then(|m| builder.project.asset(&m.asset_id));
                let only_sound = asset.is_some_and(|a| a.kind == AssetKind::Audio);
                if shown.from >= shown.to || only_sound {
                    continue;
                }
                items.push(Item {
                    clip,
                    order: items.len(),
                    first,
                    shown,
                    frame: Frame::of(builder.project, builder.seq, clip),
                    stream: None,
                });
            }
        }
        items.sort_by_key(|i| i.shown.from);
        let size = builder.output_size();
        gpu.check_size(size.0, size.1)?;
        Ok(Scene {
            canvas: gpu.texture(size.0, size.1, CANVAS),
            params: new_params(gpu, 64),
            board: Board {
                size,
                scale: builder.scale,
                scratch: (0, 0),
            },
            below: None,
            scratch: None,
            opened: 0,
            visible: Vec::new(),
            loaded: Vec::new(),
            cancel: cancel.clone(),
            gpu,
            builder,
            scope,
            items,
            size,
        })
    }

    /// Starts the threads of the clips that are visible now or soon.
    fn open_clips(&mut self, n: i64) -> Result<()> {
        let mut waiting = self.items[..self.opened]
            .iter()
            .filter(|i| i.shown.from > n)
            .count();
        while let Some(item) = self.items.get_mut(self.opened) {
            if item.shown.from > n {
                if waiting >= AHEAD {
                    break;
                }
                waiting += 1;
            }
            let builder = self.builder;
            let media = item.clip.media();
            let file = match media.map(|m| builder.project.asset(&m.asset_id)) {
                Some(Some(asset)) => Some((builder.folder.asset_path(asset)?, asset.clone())),
                Some(None) => return other(format!("clip {} has no media", item.clip.id)),
                None => None,
            };
            let e = &item.clip.effects;
            let lut = (!e.lut.is_empty() && e.lut_strength > 0.0)
                .then(|| builder.lut_path(&e.lut))
                .transpose()?;
            let weights = file
                .as_ref()
                .map_or(BT709, |(_, asset)| color_weights(asset));
            let preparation = Preparation {
                lut,
                gpu: self.gpu,
                clip: item.clip.clone(),
                file,
                first: item.first,
                shown: item.shown,
                fps: builder.seq.fps,
                size: item.frame.size,
                scale: builder.scale * item.frame.largest,
            };
            let (to, messages) = mpsc::sync_channel(PREPARED);
            let (used, reusable) = mpsc::channel();
            let cancel = self.cancel.clone();
            self.scope.spawn(move || {
                if let Err(e) = preparation.run(&to, &reusable, &cancel) {
                    let _ = to.send(Err(e));
                }
            });
            item.stream = Some(Stream {
                messages,
                used,
                ended: false,
                picture: None,
                mask: None,
                look_area: None,
                vignette: None,
                tables: None,
                lut: None,
                weights,
            });
            if item.shown.from <= n {
                self.visible.push(self.opened);
            }
            self.opened += 1;
        }
        Ok(())
    }

    /// Lists what has to be done to draw frame `n` on the canvas.
    fn draw(&mut self, n: i64) -> Result<Vec<Step<'env>>> {
        for (i, item) in self.items[..self.opened].iter().enumerate() {
            if item.shown.from == n && !self.visible.contains(&i) {
                self.visible.push(i);
            }
        }
        self.open_clips(n)?;
        let items = &mut self.items;
        self.visible.retain(|&i| {
            let stays = n < items[i].shown.to;
            if !stays {
                items[i].stream = None;
            }
            stays
        });
        self.visible.sort_by_key(|&i| items[i].order);

        let [red, green, blue] = look::rgb(&self.builder.seq.background).unwrap_or_default();
        // Only sets the background.
        let mut steps = vec![Step::Draw {
            pipeline: &self.gpu.picture,
            target: view(&self.canvas),
            textures: [(); 7].map(|()| self.gpu.empty.clone()),
            params: Box::default(),
            area: Some([0; 4]),
            clear: Some(wgpu::Color {
                r: red,
                g: green,
                b: blue,
                a: 1.0,
            }),
        }];
        for i in self.visible.clone() {
            self.layer(i, n, &mut steps)?;
        }
        Ok(steps)
    }

    fn layer(&mut self, index: usize, n: i64, steps: &mut Vec<Step<'env>>) -> Result<()> {
        let gpu = self.gpu;
        let item = &mut self.items[index];
        let Some(stream) = &mut item.stream else {
            return Ok(());
        };
        stream.advance(gpu, steps, &mut self.loaded)?;
        let clip = item.clip;
        let mut nothing = Source {
            width: 1,
            height: 1,
            planes: None,
            weights: BT709,
            levels: [0; 3],
        };
        let picture = match &mut stream.picture {
            None if !clip.is_adjustment() => return Ok(()),
            picture => picture,
        };
        let local = (n - item.first) as f64 * 1000.0 / self.builder.seq.fps as f64;
        let lut = stream.lut.as_ref().map(|(_, layout)| *layout);
        let source = match picture {
            Some(picture) => &mut picture.source,
            None => &mut nothing,
        };
        let plan = draw::layer(&mut self.board, clip, &item.frame, local, source, lut);
        let (w, h) = self.board.scratch;
        if !self
            .scratch
            .as_ref()
            .is_some_and(|s| (s[0].width(), s[0].height()) == (w, h))
            && w > 0
        {
            gpu.check_size(w, h)?;
            self.scratch = Some([(); 3].map(|()| gpu.texture(w, h, CANVAS)));
        }
        let from_video = picture.as_ref().is_some_and(|p| p.source.planes.is_some());
        for step in plan {
            let (pipeline, target, inputs, params, area) = match step {
                draw::Step::Draw {
                    pipeline,
                    target,
                    inputs,
                    params,
                    area,
                } => (pipeline, target, inputs, params, area),
                draw::Step::Copy(area) => {
                    let to = self
                        .below
                        .get_or_insert_with(|| gpu.texture(self.size.0, self.size.1, CANVAS));
                    steps.push(Step::Copy {
                        from: self.canvas.clone(),
                        to: to.clone(),
                        area,
                    });
                    continue;
                }
            };
            let find = |image: Image| match image {
                Image::Empty => Some(gpu.empty.clone()),
                Image::Solid => Some(gpu.solid.clone()),
                Image::Canvas => Some(view(&self.canvas)),
                Image::Below => self.below.as_ref().map(view),
                Image::Scratch(i) => self.scratch.as_ref().map(|s| view(&s[i])),
                Image::Picture(i) => picture.as_ref()?.views.get(i).cloned(),
                Image::Level(i, level) => {
                    let texture = picture.as_ref()?.textures.get(i);
                    texture.map(|t| level_view(t, level))
                }
                Image::Mask => stream.mask.clone(),
                Image::LookArea => stream.look_area.clone(),
                Image::Vignette => stream.vignette.clone(),
                Image::Tables => stream.tables.clone(),
                Image::Lut => stream.lut.as_ref().map(|(view, _)| view.clone()),
            };
            let find = |image| find(image).unwrap_or_else(|| gpu.empty.clone());
            steps.push(Step::Draw {
                pipeline: match pipeline {
                    Pipeline::Picture => &gpu.picture,
                    Pipeline::Sharpen => &gpu.sharpen,
                    Pipeline::Blur => &gpu.blur,
                    Pipeline::Over => &gpu.over,
                    Pipeline::Add => &gpu.add,
                    Pipeline::Mix => &gpu.mix,
                    Pipeline::Halve if from_video => &gpu.halve_plane,
                    Pipeline::Halve => &gpu.halve_colors,
                },
                target: find(target),
                textures: inputs.map(find),
                params,
                area,
                clear: None,
            });
        }
        Ok(())
    }

    /// Tells the graphics card what to do. It starts when the commands are submitted.
    fn encode(&mut self, steps: &[Step], commands: &mut wgpu::CommandEncoder) {
        let gpu = self.gpu;
        if self.params.size() < (steps.len() * SLOT) as u64 {
            self.params = new_params(gpu, steps.len() * 2);
        }
        let mut bytes = Vec::with_capacity(steps.len() * SLOT);
        for step in steps {
            if let Step::Draw { params, .. } = step {
                bytes.extend(params.bytes());
            }
        }
        gpu.queue.write_buffer(&self.params, 0, &bytes);
        let mut slot = 0;
        for step in steps {
            let (pipeline, target, textures, area, clear) = match step {
                Step::Load { from, offset, to } => {
                    let bytes = to.format().block_copy_size(None).unwrap_or(1);
                    let layout = row_layout(*offset, (to.width() * bytes) as usize);
                    let source = wgpu::TexelCopyBufferInfo {
                        buffer: from,
                        layout,
                    };
                    commands.copy_buffer_to_texture(source, to.as_image_copy(), to.size());
                    continue;
                }
                Step::Copy { from, to, area } => {
                    let [x, y, width, height] = *area;
                    let place = |texture| wgpu::TexelCopyTextureInfo {
                        origin: wgpu::Origin3d { x, y, z: 0 },
                        ..Texture::as_image_copy(texture)
                    };
                    let size = wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    };
                    commands.copy_texture_to_texture(place(from), place(to), size);
                    continue;
                }
                Step::Draw {
                    pipeline,
                    target,
                    textures,
                    area,
                    clear,
                    ..
                } => (pipeline, target, textures, area, clear),
            };
            let texture = |i: usize, binding: u32| wgpu::BindGroupEntry {
                binding,
                resource: wgpu::BindingResource::TextureView(&textures[i]),
            };
            let group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &gpu.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: &self.params,
                            offset: 0,
                            size: wgpu::BufferSize::new(SLOT as u64),
                        }),
                    },
                    texture(0, 1),
                    texture(1, 2),
                    texture(2, 3),
                    texture(3, 4),
                    texture(4, 6),
                    texture(5, 7),
                    texture(6, 8),
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: wgpu::BindingResource::Sampler(&gpu.sampler),
                    },
                ],
            });
            let mut pass = commands.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: clear.map_or(wgpu::LoadOp::Load, wgpu::LoadOp::Clear),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[(slot * SLOT) as u32]);
            slot += 1;
            if let Some([x, y, width, height]) = *area {
                if width == 0 || height == 0 {
                    continue;
                }
                pass.set_scissor_rect(x, y, width, height);
            }
            pass.draw(0..3, 0..1);
        }
    }
}

/// Gives shared memory back as soon as the graphics card no longer needs it.
fn give_back(loaded: &mut Vec<(wgpu::Buffer, Sender<wgpu::Buffer>)>) {
    for (buffer, owner) in loaded.drain(..) {
        let again = buffer.clone();
        buffer.map_async(wgpu::MapMode::Write, .., move |result| {
            if result.is_ok() {
                let _ = owner.send(again);
            }
        });
    }
}

/// Turns the finished canvas into something else.
fn finish<'a>(
    gpu: &Gpu,
    pipeline: &'a wgpu::RenderPipeline,
    canvas: &TextureView,
    target: &TextureView,
) -> Step<'a> {
    let mut textures = [(); 7].map(|()| gpu.empty.clone());
    textures[0] = canvas.clone();
    Step::Draw {
        pipeline,
        target: target.clone(),
        textures,
        params: Box::default(),
        area: None,
        clear: None,
    }
}

fn new_params(gpu: &Gpu, count: usize) -> wgpu::Buffer {
    gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: (count * SLOT) as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

/// Share of red and blue in the brightness.
const BT709: (f64, f64) = (0.2126, 0.0722);

fn color_weights(asset: &Asset) -> (f64, f64) {
    match asset.color_space.as_str() {
        // It is converted while it is read.
        _ if Hdr::of(asset).is_some() => BT709,
        "bt709" => BT709,
        "bt2020nc" | "bt2020c" => (0.2627, 0.0593),
        "smpte240m" => (0.212, 0.087),
        "fcc" => (0.30, 0.11),
        _ if media::is_untagged_hd(asset) => BT709,
        _ => (0.299, 0.114),
    }
}

/// A finished frame on its way back from the graphics card.
struct Readback {
    buffer: wgpu::Buffer,
    submission: Option<wgpu::SubmissionIndex>,
    done: Receiver<std::result::Result<(), wgpu::BufferAsyncError>>,
}

/// Copies textures into shared memory, one below the other.
struct Reader<'a> {
    gpu: &'a Gpu,
    textures: Vec<Texture>,
    /// Used bytes per row and number of rows of each texture.
    parts: Vec<(usize, usize)>,
}

impl<'a> Reader<'a> {
    fn new(gpu: &'a Gpu, textures: Vec<Texture>) -> Self {
        let part = |t: &Texture| {
            let bytes = t.format().block_copy_size(None).unwrap_or(1);
            ((t.width() * bytes) as usize, t.height() as usize)
        };
        Reader {
            gpu,
            parts: textures.iter().map(part).collect(),
            textures,
        }
    }

    /// Sends the commands to the graphics card and asks for the result.
    fn submit(&self, mut commands: wgpu::CommandEncoder, free: Option<wgpu::Buffer>) -> Readback {
        let size: usize = self.parts.iter().map(|(row, h)| stride(*row) * h).sum();
        let buffer = free.unwrap_or_else(|| {
            self.gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: size as u64,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
        let mut offset = 0;
        for ((row, height), texture) in self.parts.iter().zip(&self.textures) {
            let target = wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: row_layout(offset, *row),
            };
            commands.copy_texture_to_buffer(texture.as_image_copy(), target, texture.size());
            offset += stride(*row) * height;
        }
        let submission = self.gpu.queue.submit([commands.finish()]);
        let (sender, done) = mpsc::channel();
        buffer.map_async(wgpu::MapMode::Read, .., move |result| {
            let _ = sender.send(result);
        });
        Readback {
            buffer,
            submission,
            done,
        }
    }
}

/// Waits for a frame and writes it to `into` without the gaps between the rows. Returns the shared
/// memory.
fn collect(
    gpu: &Gpu,
    parts: &[(usize, usize)],
    readback: Readback,
    into: &mut Vec<u8>,
) -> Result<wgpu::Buffer> {
    let waited = gpu.device.poll(wgpu::PollType::Wait {
        submission_index: readback.submission,
        timeout: Some(Duration::from_secs(20)),
    });
    gpu.check()?;
    let failed = |e: String| Error::Other(format!("the graphics card does not answer: {e}"));
    waited.map_err(|e| failed(e.to_string()))?;
    match readback.done.recv_timeout(Duration::from_secs(5)) {
        Ok(result) => result.map_err(|e| failed(e.to_string()))?,
        Err(e) => return Err(failed(e.to_string())),
    }
    let mapped = readback.buffer.get_mapped_range(..);
    let mapped = mapped.map_err(|e| failed(e.to_string()))?;
    into.clear();
    let mut offset = 0;
    for (row, height) in parts {
        let size = stride(*row) * height;
        for line in mapped[offset..offset + size].chunks(stride(*row)) {
            into.extend_from_slice(&line[..*row]);
        }
        offset += size;
    }
    drop(mapped);
    readback.buffer.unmap();
    Ok(readback.buffer)
}

/// Draws frames and passes them to `encoder`, an FFmpeg command that reads raw NV12 pictures from
/// its standard input. `progress` receives the number of finished frames.
///
/// Drawing, collecting the results and compressing them happen at the same time in three threads.
pub(crate) fn render(
    gpu: &Gpu,
    builder: &Builder,
    range: Frames,
    encoder: &mut Command,
    cancel: &Cancel,
    progress: &mut dyn FnMut(f64),
) -> Result<()> {
    // Stops the threads if something fails.
    let stop = cancel.part();
    let (width, height) = builder.output_size();
    gpu.check_size(width, height)?;
    let luma = gpu.texture(width, height, TextureFormat::R8Unorm);
    let chroma = gpu.texture(width / 2, height / 2, TextureFormat::Rg8Unorm);
    let targets = [view(&luma), view(&chroma)];
    let reader = Reader::new(gpu, vec![luma, chroma]);
    let results = std::thread::scope(|scope| {
        let (finished, to_write) = mpsc::sync_channel::<Vec<u8>>(PREPARED);
        let (written, reusable) = mpsc::channel::<Vec<u8>>();
        let (submitted, to_collect) = mpsc::sync_channel::<Readback>(IN_FLIGHT);
        let (collected, free) = mpsc::channel::<wgpu::Buffer>();
        let stopped = stop.clone();
        let writer = scope.spawn(move || {
            media::write_to(encoder, |input| {
                for frame in to_write {
                    let result = input.write_all(&frame);
                    result.map_err(io_err("writing video"))?;
                    let _ = written.send(frame);
                }
                // Otherwise FFmpeg would finish a file with only a part of the frames.
                stopped.check()
            })
        });
        let parts = &reader.parts;
        let collector = scope.spawn(move || {
            for readback in to_collect {
                let mut frame = reusable.try_recv().unwrap_or_default();
                let buffer = collect(gpu, parts, readback, &mut frame)?;
                let _ = collected.send(buffer);
                // If the encoder has stopped, it says why.
                finished.send(frame).map_err(|_| Error::Cancelled)?;
            }
            Ok(())
        });
        let mut draw = || -> Result<()> {
            let mut scene = Scene::new(gpu, builder, scope, range, &stop)?;
            let canvas = view(&scene.canvas);
            for n in range.from..range.to {
                stop.check()?;
                let mut steps = scene.draw(n)?;
                for (pipeline, target) in [&gpu.luma, &gpu.chroma].into_iter().zip(&targets) {
                    steps.push(finish(gpu, pipeline, &canvas, target));
                }
                let mut commands = gpu.device.create_command_encoder(&Default::default());
                scene.encode(&steps, &mut commands);
                let readback = reader.submit(commands, free.try_recv().ok());
                give_back(&mut scene.loaded);
                submitted.send(readback).map_err(|_| Error::Cancelled)?;
                progress((n + 1 - range.from) as f64);
            }
            Ok(())
        };
        let drawn = draw();
        if drawn.is_err() {
            stop.cancel();
        }
        drop(submitted);
        let collected = collector
            .join()
            .unwrap_or_else(|e| std::panic::resume_unwind(e));
        if collected.is_err() {
            stop.cancel();
        }
        let written = writer
            .join()
            .unwrap_or_else(|e| std::panic::resume_unwind(e));
        [written, collected, drawn]
    });
    cancel.check()?;
    // If one of them fails, the others are only stopped.
    let failed = |r: &Result<()>| matches!(r, Err(e) if !matches!(e, Error::Cancelled));
    let mut results = Vec::from(results);
    match results.iter().position(failed) {
        Some(reason) => results.swap_remove(reason),
        None => results.into_iter().collect(),
    }
}

/// Draws a single frame.
pub(crate) fn picture(gpu: &Gpu, builder: &Builder, n: i64) -> Result<Pixmap> {
    let range = Frames { from: n, to: n + 1 };
    std::thread::scope(|scope| {
        let mut scene = Scene::new(gpu, builder, scope, range, &Cancel::default())?;
        let mut steps = scene.draw(n)?;
        let (width, height) = scene.size;
        let result = gpu.texture(width, height, TextureFormat::Rgba8Unorm);
        steps.push(finish(gpu, &gpu.show, &view(&scene.canvas), &view(&result)));
        let mut commands = gpu.device.create_command_encoder(&Default::default());
        scene.encode(&steps, &mut commands);
        let reader = Reader::new(gpu, vec![result]);
        let readback = reader.submit(commands, None);
        let mut pixels = Vec::new();
        collect(gpu, &reader.parts, readback, &mut pixels)?;
        let mut pixmap = Pixmap::new(width, height)
            .ok_or_else(|| Error::Other("the picture has no size".into()))?;
        pixmap.data_mut().copy_from_slice(&pixels);
        Ok(pixmap)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_video_is_described_by_its_first_line() {
        let p = parse_planes(
            "YUV4MPEG2 W853 H481 F30:1 Ip A1:1 C420mpeg2 XYSCSS=420MPEG2 XCOLORRANGE=FULL\n",
        )
        .unwrap();
        assert_eq!((p.width, p.height), (853, 481));
        assert_eq!((p.chroma_width, p.chroma_height), (427, 241));
        assert!(p.full_range);
        let p = parse_planes("YUV4MPEG2 W640 H360 F25:1 C444 XCOLORRANGE=LIMITED").unwrap();
        assert_eq!(sizes(&p), [(640, 360); 3]);
        assert!(!p.full_range);
        assert!(parse_planes("YUV4MPEG2 W640 H360 Cmono").is_err());
    }
}
