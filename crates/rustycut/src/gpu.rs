//! Draws the picture of a video on the graphics card.
//!
//! FFmpeg decodes the source files and compresses the result. Everything in between happens here,
//! with the same placement as in the preview ([`evaluate::layer`]) and the shaders in `gpu.wgsl`.
//! Not every computer can do this, so [`crate::render`] can do the same with FFmpeg's filters.
//!
//! Every clip has a thread that prepares its pictures. The clips that come next are already opened
//! while the current ones are drawn, because starting FFmpeg takes longer than drawing.

use crate::evaluate::{self, natural_size, tail_ms};
use crate::hdr::Hdr;
use crate::look::{self, KeyPlan};
use crate::media::{self, Cancel, Error, Result, io_err, other};
use crate::model::*;
use crate::render::{Builder, DECODER_THREADS, Frames, frame_at, rasterise, video_start};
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
/// Bytes per set of parameters. Offsets have to be multiples of 256.
const SLOT: usize = 512;
/// Blurs are calculated with a smaller picture if they would need more pixels than this.
const MAX_SIGMA: f64 = 8.0;
/// Masks do not need more pixels than this on their longer side, and vignettes only a few.
const MASK_SIZE: f64 = 4096.0;
const VIGNETTE_SIZE: f64 = 1024.0;
const CANVAS: TextureFormat = TextureFormat::Rgba16Float;

type Row = [f32; 4];

/// See `Params` in `gpu.wgsl`. The order has to be the same.
#[derive(Clone, Default)]
struct Params {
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
}

impl Params {
    fn bytes(&self) -> Vec<u8> {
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
            ],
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

        let shader = device.create_shader_module(wgpu::include_wgsl!("gpu.wgsl"));
        let texture = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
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
                texture(1),
                texture(2),
                texture(3),
                texture(4),
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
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
            size: planes.staged_sizes().iter().sum::<usize>() as u64,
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

/// Left, top, width and height.
type Area = [u32; 4];

/// Something the graphics card has to do for a frame, in this order.
enum Step<'a> {
    Draw {
        pipeline: &'a wgpu::RenderPipeline,
        target: TextureView,
        textures: [TextureView; 4],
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

/// The colour planes of a video.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Planes {
    width: u32,
    height: u32,
    chroma_width: u32,
    chroma_height: u32,
    full_range: bool,
}

impl Planes {
    /// Reads the first line of the simple format in which FFmpeg passes on raw video.
    fn parse(header: &str) -> Result<Planes> {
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
    fn sizes(&self) -> [(u32, u32); 3] {
        let chroma = (self.chroma_width, self.chroma_height);
        [(self.width, self.height), chroma, chroma]
    }

    /// Bytes in shared memory for each of them.
    fn staged_sizes(&self) -> [usize; 3] {
        self.sizes().map(|(w, h)| stride(w as usize) * h as usize)
    }
}

/// What the thread of a clip sends. There is one picture for every frame until nothing changes any
/// more.
enum Message {
    Mask(Pixmap),
    Vignette(Pixmap),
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
        let mut filter = format!(
            "setpts=(PTS-{}/TB)/{},fps={}:start_time=0,trim=end_frame={count}",
            start.early, media.speed, self.fps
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
            let planes = Planes::parse(&line)?;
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
    for (width, height) in planes.sizes() {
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
    video: Option<Planes>,
    /// Smaller versions of each texture that belong to the current picture.
    levels: Vec<u32>,
}

impl Picture {
    fn new(gpu: &Gpu, sizes: &[(u32, u32)], video: Option<Planes>) -> Result<Picture> {
        let format = if video.is_some() {
            TextureFormat::R8Unorm
        } else {
            TextureFormat::Rgba8Unorm
        };
        let usage = INPUT | TextureUsages::RENDER_ATTACHMENT;
        let mut textures = Vec::new();
        for &(w, h) in sizes {
            gpu.check_size(w, h)?;
            let levels = w.max(h).ilog2() + 1;
            let description = describe(w, h, levels, format, usage);
            textures.push(gpu.device.create_texture(&description));
        }
        Ok(Picture {
            views: textures.iter().map(view).collect(),
            levels: vec![0; textures.len()],
            textures,
            video,
        })
    }

    fn size(&self) -> (f64, f64) {
        let size = self.textures[0].size();
        (size.width as f64, size.height as f64)
    }

    /// Makes sure that a texture has the smaller version `level`.
    fn shrink<'a>(&mut self, gpu: &'a Gpu, index: usize, level: u32, steps: &mut Vec<Step<'a>>) {
        let texture = &self.textures[index];
        for next in self.levels[index] + 1..=level {
            steps.push(Step::Draw {
                pipeline: if self.video.is_some() {
                    &gpu.halve_plane
                } else {
                    &gpu.halve_colors
                },
                target: level_view(texture, next),
                textures: [
                    level_view(texture, next - 1),
                    gpu.empty.clone(),
                    gpu.empty.clone(),
                    gpu.empty.clone(),
                ],
                params: Box::default(),
                area: None,
                clear: None,
            });
        }
        self.levels[index] = self.levels[index].max(level);
    }
}

/// The thread of a clip and what it has sent so far.
struct Stream {
    messages: Receiver<Result<Message>>,
    used: Sender<wgpu::Buffer>,
    ended: bool,
    picture: Option<Picture>,
    mask: Option<TextureView>,
    vignette: Option<TextureView>,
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
                Ok(Ok(Message::Vignette(p))) => self.vignette = Some(load(&p)?),
                Ok(Ok(Message::Same)) => return Ok(()),
                Ok(Ok(Message::Colors(p))) => {
                    let size = (p.width(), p.height());
                    let picture = self.reuse(gpu, &[size], None)?;
                    gpu.write(&picture.textures[0], p.data());
                    return Ok(());
                }
                Ok(Ok(Message::Video(planes, buffer))) => {
                    let picture = self.reuse(gpu, &planes.sizes(), Some(planes))?;
                    let mut offset = 0;
                    for (texture, size) in picture.textures.iter().zip(planes.staged_sizes()) {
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
            p.video == video && current.eq(sizes.iter().copied())
        };
        let old = self.picture.take().filter(fits);
        let picture = match old {
            Some(picture) => picture,
            None => Picture::new(gpu, sizes, video)?,
        };
        let picture = self.picture.insert(picture);
        picture.levels.fill(0);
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
    /// Size of the visible part of the picture in canvas pixels at scale 1.
    size: (f64, f64),
    /// Largest scale the clip ever has.
    largest: f64,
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
    canvas: Texture,
    /// A copy of the canvas for blend modes that need to know what is underneath.
    below: Option<Texture>,
    scratch: Option<[Texture; 2]>,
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
                let (width, height) = natural_size(builder.project, builder.seq, clip);
                let t = &clip.transform;
                items.push(Item {
                    clip,
                    order: items.len(),
                    first,
                    shown,
                    size: (
                        width * (1.0 - t.crop_left - t.crop_right),
                        height * (1.0 - t.crop_top - t.crop_bottom),
                    ),
                    largest: evaluate::largest_scale(clip),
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
            let preparation = Preparation {
                gpu: self.gpu,
                clip: item.clip.clone(),
                file,
                first: item.first,
                shown: item.shown,
                fps: builder.seq.fps,
                size: item.size,
                scale: builder.scale * item.largest,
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
                vignette: None,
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
            textures: [(); 4].map(|()| self.gpu.empty.clone()),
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
        let Some(picture) = &mut stream.picture else {
            return Ok(());
        };
        let clip = item.clip;
        let local = (n - item.first) as f64 * 1000.0 / self.builder.seq.fps as f64;
        let l = evaluate::layer("", clip, local);
        let t = &clip.transform;

        // Size of the picture on the canvas in output pixels.
        let whole = |v: f64| (v * self.builder.scale * item.largest).round().max(1.0);
        let (texture_width, texture_height) = picture.size();
        let is_media = clip.media().is_some();
        let (rest_width, rest_height) = if is_media {
            (whole(item.size.0), whole(item.size.1))
        } else {
            // Text is drawn in exactly the size in which it is shown.
            (
                texture_width * (1.0 - t.crop_left - t.crop_right),
                texture_height * (1.0 - t.crop_top - t.crop_bottom),
            )
        };
        let grown = l.scale / item.largest;
        let (width, height) = (rest_width * grown, rest_height * grown);
        if l.opacity <= 0.0 || width < 0.01 || height < 0.01 {
            return Ok(());
        }
        let (canvas_width, canvas_height) = (self.size.0 as f64, self.size.1 as f64);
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
            return Ok(());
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
        let source_x = source(picture_x, t.crop_left, t.crop_right, texture_width);
        let source_y = source(picture_y, t.crop_top, t.crop_bottom, texture_height);

        // A blur is calculated with a smaller picture if possible, and needs what is around it.
        let sigma = clip.effects.blur * self.builder.scale * l.scale;
        let mut coarse = 1.0;
        while sigma / coarse > MAX_SIGMA {
            coarse *= 2.0;
        }
        let margin = match (sigma > 0.0, clip.effects.sharpen > 0.0) {
            (true, _) => (3.0 * sigma / coarse).ceil() * coarse + coarse,
            (false, true) => 1.0,
            _ => 0.0,
        };
        let scratch_size = |v: f64| ((v + 2.0 * margin) / coarse).ceil() as u32 + 1;
        let needed = (scratch_size(canvas_width), scratch_size(canvas_height));
        let fits = |s: &[Texture; 2]| s[0].width() >= needed.0 && s[0].height() >= needed.1;
        if !self.scratch.as_ref().is_some_and(fits) {
            let old = self
                .scratch
                .as_ref()
                .map_or((0, 0), |s| (s[0].width(), s[0].height()));
            let (w, h) = (needed.0.max(old.0), needed.1.max(old.1));
            gpu.check_size(w, h)?;
            self.scratch = Some([gpu.texture(w, h, CANVAS), gpu.texture(w, h, CANVAS)]);
        }
        let Some(scratch) = &self.scratch else {
            unreachable!("it was just created");
        };
        let scratch_views = [view(&scratch[0]), view(&scratch[1])];
        let (w, h) = (scratch[0].width() as f64, scratch[0].height() as f64);

        // How many pixels of the source are behind one pixel of the result. If there are many, a
        // smaller version of the source is used.
        let covers = (
            source_x[0].hypot(source_x[1]) * coarse,
            source_y[0].hypot(source_y[1]) * coarse,
        );
        let choose = |picture: &mut Picture, i: usize, covers: (f64, f64), steps: &mut Vec<_>| {
            let texture = &picture.textures[i];
            let most = texture.mip_level_count() - 1;
            let level = (covers.0.min(covers.1).max(1.0).log2().floor() as u32).min(most);
            let (w, h) = (texture.width(), texture.height());
            let ratio = |size: u32| (size >> level).max(1) as f64 / size as f64;
            let covers = (covers.0 * ratio(w), covers.1 * ratio(h));
            picture.shrink(gpu, i, level, steps);
            (level as f64, covers)
        };
        let (level, covers_main) = choose(picture, 0, covers, steps);
        let mut params = Params {
            source_x: row([source_x[0], source_x[1], source_x[2], covers_main.0]),
            source_y: row([source_y[0], source_y[1], source_y[2], covers_main.1]),
            bounds: row([
                t.crop_left * texture_width,
                t.crop_top * texture_height,
                (1.0 - t.crop_right) * texture_width,
                (1.0 - t.crop_bottom) * texture_height,
            ]),
            levels: row([level, 0.0, 1.0, 1.0]),
            picture_x: row([picture_x[0], picture_x[1], picture_x[2], 0.0]),
            picture_y: row([picture_y[0], picture_y[1], picture_y[2], 0.0]),
            centered_x: row([centered_x[0], centered_x[1], centered_x[2], width / 2.0]),
            centered_y: row([centered_y[0], centered_y[1], centered_y[2], height / 2.0]),
            covered: row(l.covered),
            scratch: row([margin, coarse, 1.0 / w, 1.0 / h]),
            ..Default::default()
        };
        if let Some(planes) = picture.video {
            let part_x = if planes.chroma_width < planes.width {
                0.5
            } else {
                1.0
            };
            let part_y = if planes.chroma_height < planes.height {
                0.5
            } else {
                1.0
            };
            let covers = (covers.0 * part_x, covers.1 * part_y);
            let (color_level, covers) = choose(picture, 1, covers, steps);
            picture.shrink(gpu, 2, color_level as u32, steps);
            // Colours belong to the left one of two pixels.
            params.planes = row([1.0, part_x, part_y, (1.0 - part_x) / 2.0]);
            params.levels = row([level, color_level, covers.0, covers.1]);
            let asset = clip
                .media()
                .and_then(|m| self.builder.project.asset(&m.asset_id));
            let conversion = asset.map_or(BT709, color_weights);
            [params.red, params.green, params.blue] = to_rgb(conversion, planes.full_range);
        }
        colors(clip, &mut params);
        let radius = l
            .circle
            .map_or(-1.0, |c| c * (width / 2.0).hypot(height / 2.0));
        let (pipeline, mode) = match clip.effects.blend {
            BlendMode::Normal => (&gpu.over, 0.0),
            BlendMode::Add => (&gpu.add, 0.0),
            BlendMode::Multiply => (&gpu.mix, 1.0),
            BlendMode::Screen => (&gpu.mix, 2.0),
            BlendMode::Overlay => (&gpu.mix, 3.0),
            BlendMode::HardLight => (&gpu.mix, 4.0),
            BlendMode::Darken => (&gpu.mix, 5.0),
            BlendMode::Lighten => (&gpu.mix, 6.0),
            BlendMode::Difference => (&gpu.mix, 7.0),
        };
        params.shape = row([radius, l.opacity, mode, 0.0]);

        let views = &picture.views;
        let color_views = [views.get(1), views.get(2)].map(|v| v.unwrap_or(&gpu.empty).clone());
        let inputs = [
            views[0].clone(),
            color_views[0].clone(),
            color_views[1].clone(),
        ];
        let (mask, vignette) = (stream.mask.clone(), stream.vignette.clone());
        let area = {
            let from = |v: f64| (v / coarse).floor() as u32;
            let to = |v: f64, most: f64| ((v + 2.0 * margin) / coarse).ceil().min(most) as u32;
            let (x, y) = (from(left), from(top));
            Some([x, y, to(right, w) - x, to(bottom, h) - y])
        };
        let none = &gpu.empty;
        let first = [&inputs[0], &inputs[1], &inputs[2], none];
        steps.push(step(
            &gpu.picture,
            &scratch_views[0],
            first,
            params.clone(),
            area,
        ));
        let mut current = 0;
        let mut filter = |pipeline: &'env wgpu::RenderPipeline, params: Params| {
            let (from, to) = (&scratch_views[current], &scratch_views[1 - current]);
            steps.push(step(pipeline, to, [from, none, none, none], params, area));
            current = 1 - current;
        };
        if clip.effects.sharpen > 0.0 {
            filter(&gpu.sharpen, params.clone());
        }
        if sigma > 0.0 {
            let sigma = sigma / coarse;
            for direction in [[1.0, 0.0], [0.0, 1.0]] {
                let mut params = params.clone();
                params.blur = row([direction[0], direction[1], sigma, (3.0 * sigma).ceil()]);
                filter(&gpu.blur, params);
            }
        }
        let area = [left, top, right - left, bottom - top].map(|v| v as u32);
        let mut below = none.clone();
        if mode > 0.0 {
            let copy = self
                .below
                .get_or_insert_with(|| gpu.texture(self.size.0, self.size.1, CANVAS))
                .clone();
            below = view(&copy);
            steps.push(Step::Copy {
                from: self.canvas.clone(),
                to: copy,
                area,
            });
        }
        let textures = [
            &scratch_views[current],
            mask.as_ref().unwrap_or(&gpu.solid),
            vignette.as_ref().unwrap_or(none),
            &below,
        ];
        steps.push(step(
            pipeline,
            &view(&self.canvas),
            textures,
            params,
            Some(area),
        ));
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
            let texture = |i: usize| wgpu::BindGroupEntry {
                binding: i as u32 + 1,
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
                    texture(0),
                    texture(1),
                    texture(2),
                    texture(3),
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

fn step<'a>(
    pipeline: &'a wgpu::RenderPipeline,
    target: &TextureView,
    textures: [&TextureView; 4],
    params: Params,
    area: Option<Area>,
) -> Step<'a> {
    Step::Draw {
        pipeline,
        target: target.clone(),
        textures: textures.map(TextureView::clone),
        params: Box::new(params),
        area,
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
fn colors(clip: &Clip, params: &mut Params) {
    if let Some(plan) = clip.key.as_ref().and_then(KeyPlan::new) {
        let ([r, g, b], limit) = (plan.weights, plan.limit());
        params.key = row([r, g, b, plan.clear]);
        params.limit = row([limit[0], limit[1], limit[2], plan.soft]);
        params.dominant[plan.dominant] = 1.0;
    }
    let e = &clip.effects;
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
                let inputs = [&canvas, &gpu.empty, &gpu.empty, &gpu.empty];
                for (pipeline, target) in [&gpu.luma, &gpu.chroma].into_iter().zip(&targets) {
                    steps.push(step(pipeline, target, inputs, Params::default(), None));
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
        let inputs = [&view(&scene.canvas), &gpu.empty, &gpu.empty, &gpu.empty];
        steps.push(step(
            &gpu.show,
            &view(&result),
            inputs,
            Params::default(),
            None,
        ));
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
        let p = Planes::parse(
            "YUV4MPEG2 W853 H481 F30:1 Ip A1:1 C420mpeg2 XYSCSS=420MPEG2 XCOLORRANGE=FULL\n",
        )
        .unwrap();
        assert_eq!((p.width, p.height), (853, 481));
        assert_eq!((p.chroma_width, p.chroma_height), (427, 241));
        assert!(p.full_range);
        let p = Planes::parse("YUV4MPEG2 W640 H360 F25:1 C444 XCOLORRANGE=LIMITED").unwrap();
        assert_eq!(p.sizes(), [(640, 360); 3]);
        assert!(!p.full_range);
        assert!(Planes::parse("YUV4MPEG2 W640 H360 Cmono").is_err());
    }

    #[test]
    fn white_black_and_grey_survive_every_conversion() {
        for full in [false, true] {
            for weights in [BT709, (0.299, 0.114), (0.2627, 0.0593)] {
                for grey in [0.0, 0.5, 1.0f32] {
                    let y = if full {
                        grey
                    } else {
                        (16.0 + 219.0 * grey) / 255.0
                    };
                    let yuv = [y, 128.0 / 255.0, 128.0 / 255.0, 1.0];
                    for line in to_rgb(weights, full) {
                        let value: f32 = line.iter().zip(yuv).map(|(a, b)| a * b).sum();
                        assert!((value - grey).abs() < 1e-5, "{value} instead of {grey}");
                    }
                }
            }
        }
    }
}
