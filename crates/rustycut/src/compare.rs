//! The Rust side of the comparison with the port to Blood in the folder `blood`. Both programs read
//! the same files, do the same work and can write down their results.
//!
//! ```text
//! cargo run --release -p rustycut --features compare --example compare -- inputs DIR
//! cargo run --release -p rustycut --features compare --example compare -- check DIR RESULTS
//! cargo run --release -p rustycut --features compare --example compare -- bench DIR REPEATS
//! ```

mod edits;

use crate::analysis::{Analysis, Segment, beats, captions};
use crate::hdr::Hdr;
use crate::look::Grade;
use crate::lut::Lut;
use crate::media::Cancel;
use crate::model::Effects;
use crate::scopes::{Picture, Scope, draw};
use crate::stretch::{RATE, stretch};
use crate::sync::{Sound, offset};
use crate::track::{Frames, follow};
use std::f64::consts::TAU;
use std::hint::black_box;
use std::path::Path;
use std::time::Instant;

const WIDTH: usize = 1920;
const HEIGHT: usize = 1080;
const SMALL: (usize, usize) = (240, 136);
const SOUND_SECONDS: usize = 60;

const COMPUTE: [&str; 12] = [
    "colour a picture",
    "read a colour table",
    "use a colour table",
    "write a colour table",
    "make the HDR table",
    "draw four scopes",
    "stretch a minute of sound",
    "listen to two recordings",
    "find the offset",
    "find beats",
    "find speech and captions",
    "follow an object",
];

/// What a piece of work results in.
pub enum Output {
    Bytes(Vec<u8>),
    Text(String),
    Floats(Vec<f64>),
}

impl Output {
    fn bytes(self) -> Vec<u8> {
        match self {
            Output::Bytes(b) => b,
            Output::Text(t) => t.into_bytes(),
            Output::Floats(f) => f.iter().flat_map(|v| v.to_le_bytes()).collect(),
        }
    }

    fn extension(&self) -> &'static str {
        match self {
            Output::Bytes(_) => "bytes",
            Output::Text(_) => "txt",
            Output::Floats(_) => "f64",
        }
    }
}

struct Inputs {
    picture: Picture,
    cube: String,
    effects: Effects,
    sound: Vec<u8>,
    near: Vec<i16>,
    far: Vec<i16>,
    heard: (Sound, Sound),
    bass: Vec<f32>,
    speech: Analysis,
    frames: Frames,
}

fn read(dir: &Path, name: &str) -> Vec<u8> {
    std::fs::read(dir.join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn text(dir: &Path, name: &str) -> String {
    String::from_utf8(read(dir, name)).expect("text")
}

fn floats(bytes: &[u8]) -> Vec<f32> {
    let chunks = bytes.as_chunks::<4>().0.iter();
    chunks.map(|b| f32::from_le_bytes(*b)).collect()
}

fn shorts(bytes: &[u8]) -> Vec<i16> {
    let chunks = bytes.as_chunks::<2>().0.iter();
    chunks.map(|b| i16::from_le_bytes(*b)).collect()
}

impl Inputs {
    fn read(dir: &Path) -> Inputs {
        let near = shorts(&read(dir, "near.i16"));
        let far = shorts(&read(dir, "far.i16"));
        let transcript: Vec<Segment> =
            serde_json::from_str(&text(dir, "transcript.json")).expect("a transcript");
        Inputs {
            picture: Picture {
                width: WIDTH,
                height: HEIGHT,
                pixels: read(dir, "picture.rgba"),
            },
            cube: text(dir, "look.cube"),
            effects: serde_json::from_str(&text(dir, "effects.json")).expect("effects"),
            sound: read(dir, "sound.f32"),
            heard: (Sound::of(near.clone()), Sound::of(far.clone())),
            near,
            far,
            bass: floats(&read(dir, "bass.f32")),
            speech: Analysis {
                loudness: floats(&read(dir, "loudness.f32")),
                transcript: Some(transcript),
                ..Default::default()
            },
            frames: Frames::new(SMALL.0, SMALL.1, read(dir, "frames.rgb")),
        }
    }
}

fn byte(v: f64) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

fn segments(out: &mut String, title: &str, list: &[Segment]) {
    use std::fmt::Write;
    let _ = writeln!(out, "{title}");
    for s in list {
        let _ = writeln!(out, "{} {} {}", s.start_ms, s.end_ms, s.text);
    }
}

fn work(name: &str, i: &Inputs) -> Output {
    match name {
        "colour a picture" => {
            let grade = Grade::new(&i.effects);
            let mut out = Vec::with_capacity(i.picture.pixels.len());
            for p in i.picture.pixels.as_chunks::<4>().0 {
                let color = grade.at([p[0], p[1], p[2]].map(|v| v as f64 / 255.0));
                out.extend([byte(color[0]), byte(color[1]), byte(color[2]), p[3]]);
            }
            Output::Bytes(out)
        }
        "read a colour table" => {
            let lut = Lut::parse(&i.cube).expect("a colour table");
            Output::Floats(lut.colors.iter().flatten().map(|v| *v as f64).collect())
        }
        "use a colour table" => {
            let lut = Lut::parse(&i.cube).expect("a colour table").weaker(0.7);
            let mut out = Vec::with_capacity(i.picture.pixels.len());
            for p in i.picture.pixels.as_chunks::<4>().0 {
                let color = lut.at([p[0], p[1], p[2]].map(|v| v as f32 / 255.0));
                let [r, g, b] = color.map(|v| byte(v as f64));
                out.extend([r, g, b, p[3]]);
            }
            Output::Bytes(out)
        }
        "write a colour table" => {
            let lut = Lut::from_fn(33, |[r, g, b]| [r * r, g, 1.0 - b * 0.6]);
            Output::Text(lut.text())
        }
        "make the HDR table" => Output::Text(Hdr::Hlg.text() + &Hdr::Pq.text()),
        "draw four scopes" => {
            let drawn = Scope::ALL.map(|s| draw(s, &i.picture).pixels);
            Output::Bytes(drawn.concat())
        }
        "stretch a minute of sound" => {
            let length = SOUND_SECONDS * RATE as usize;
            let mut out = Vec::with_capacity(length * 8);
            // From half to one and a half times the speed.
            let source = |t: f64| 0.5 * t + t * t / 120.0;
            stretch(&i.sound[..], length, source, &mut out).expect("memory does not fail");
            Output::Bytes(out)
        }
        "listen to two recordings" => {
            let (a, b) = (Sound::of(i.near.clone()), Sound::of(i.far.clone()));
            let bands = a.bands.iter().chain(&b.bands).flatten();
            Output::Floats(bands.map(|v| *v as f64).collect())
        }
        "find the offset" => {
            let (near, far) = &i.heard;
            let found = [offset(near, far), offset(far, near)];
            Output::Floats(found.map(|v| v.unwrap_or(f64::MAX)).to_vec())
        }
        "find beats" => Output::Floats(beats(&i.bass).iter().map(|v| *v as f64).collect()),
        "find speech and captions" => {
            use std::fmt::Write;
            let mut out = String::new();
            let duration = i.speech.loudness.len() as i64 * 50;
            for s in i.speech.sounding(duration, 400, 100) {
                let _ = writeln!(out, "{} {}", s.start, s.end);
            }
            segments(&mut out, "sentences", &i.speech.sentences());
            let transcript = i.speech.transcript.as_deref().unwrap_or_default();
            segments(&mut out, "captions", &captions(transcript, 4));
            Output::Text(out)
        }
        "follow an object" => {
            let places = follow(
                &i.frames,
                25,
                object(25, FRAMES),
                (30.0, 30.0),
                &Cancel::default(),
                |_| {},
            );
            let places = places.expect("the object is found");
            Output::Floats(places.iter().flat_map(|p| [p.x, p.y, p.scale]).collect())
        }
        _ => panic!("unknown work {name}"),
    }
}

const FRAMES: usize = 90;
/// How many random edits are made.
const SESSION: usize = 20_000;

/// Where the object is in a picture.
fn object(n: usize, count: usize) -> (f64, f64) {
    let t = n as f64 / count as f64;
    (50.0 + 130.0 * t, 68.0 + 35.0 * (t * 5.0).sin())
}

struct Random(u64);

impl Random {
    /// From -1 to 1.
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f64 / (1u64 << 23) as f64 - 1.0
    }

    /// A whole number below `n`.
    fn below(&mut self, n: u64) -> u64 {
        self.next();
        (self.0 >> 8) % n
    }
}

/// Noises of different pitch, length and loudness, like somebody who speaks.
fn event(rate: usize, seconds: usize, seed: u64) -> Vec<f64> {
    let mut r = Random(seed);
    let mut out = Vec::new();
    while out.len() < seconds * rate {
        let length = rate / 20 + (r.next().abs() * rate as f64 / 4.0) as usize;
        let (pitch, loud) = (200.0 + r.next().abs() * 2500.0, r.next().abs().powi(2));
        for i in 0..length {
            let fade = (1.0 - i as f64 / length as f64).powi(2);
            let tone = (i as f64 * pitch * TAU / rate as f64).sin();
            out.push((tone * 0.7 + r.next() * 0.3) * fade * loud);
        }
    }
    out.truncate(seconds * rate);
    out
}

/// A pattern that looks different everywhere.
fn pattern(x: f64, y: f64, seed: f64) -> [f64; 3] {
    let (x, y) = (x / 5.0 + 1000.0, y / 5.0 + 1000.0);
    [0.0, 1.0, 2.0].map(|color| {
        let random = |i: f64, j: f64| {
            let v = (i * 12.9898 + j * 78.233 + seed + color * 37.7).sin() * 43_758.545;
            v - v.floor()
        };
        let (i, j) = (x.floor(), y.floor());
        let (u, v) = (x - i, y - j);
        let top = random(i, j) * (1.0 - u) + random(i + 1.0, j) * u;
        let bottom = random(i, j + 1.0) * (1.0 - u) + random(i + 1.0, j + 1.0) * u;
        30.0 + 200.0 * (top * (1.0 - v) + bottom * v)
    })
}

fn create(dir: &Path) {
    std::fs::create_dir_all(dir).expect("a folder for the files");
    let write = |name: &str, bytes: Vec<u8>| {
        std::fs::write(dir.join(name), bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
    };
    let as_f32 =
        |v: &[f64]| -> Vec<u8> { v.iter().flat_map(|v| (*v as f32).to_le_bytes()).collect() };
    let mut r = Random(7);

    let mut picture = Vec::with_capacity(WIDTH * HEIGHT * 4);
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let [red, green, blue] = pattern(x as f64 / 12.0, y as f64 / 12.0, 0.0);
            let noise = r.next() * 6.0;
            let light = 0.5 + 0.6 * y as f64 / HEIGHT as f64;
            picture.extend([red, green, blue].map(|v| (v * light + noise) as u8));
            picture.push(255);
        }
    }
    write("picture.rgba", picture);

    let look = Lut::from_fn(33, |[r, g, b]| {
        [r.powf(0.9), g * 0.95 + 0.02, (b * 0.9 + r * 0.05).min(1.0)]
    });
    write("look.cube", look.text().into_bytes());
    let effects = serde_json::json!({
        "brightness": 1.05, "contrast": 1.1, "saturation": 1.2, "hue": 8.0, "temperature": 0.2,
        "tint": -0.05, "shadows": 0.15, "highlights": -0.1, "fade": 0.03,
        "curves": {
            "master": [[0.0, 0.0], [0.25, 0.18], [0.75, 0.82], [1.0, 1.0]],
            "red": [[0.0, 0.02], [0.5, 0.53], [1.0, 0.98]],
        },
        "wheels": {"lift": [-0.1, 0.02, 0.1], "gamma": [0.0, 0.0, 0.0], "gain": [0.1, 0.02, -0.1]},
    });
    write("effects.json", effects.to_string().into_bytes());

    let left = event(RATE as usize, SOUND_SECONDS, 11);
    let right = event(RATE as usize, SOUND_SECONDS, 12);
    let both = left.iter().zip(&right);
    let stereo: Vec<f64> = both
        .flat_map(|(l, r)| [l * 0.8 + r * 0.2, l * 0.3 + r * 0.7])
        .collect();
    write("sound.f32", as_f32(&stereo));

    let said = event(8000, 180, 5);
    let mut recorded = |from: usize, to: usize, noise: f64, echo: usize| -> Vec<u8> {
        let range = from * 8000..to * 8000;
        let sample = |i: usize| {
            let back = if i >= echo { said[i - echo] } else { 0.0 };
            let heard = said[i] * 0.3 + back * 0.15 + r.next() * noise;
            ((heard * 32767.0) as i16).to_le_bytes()
        };
        range.flat_map(sample).collect()
    };
    write("near.i16", recorded(0, 150, 0.002, 400));
    write("far.i16", recorded(37, 180, 0.02, 900));

    // Ten minutes of music with 120 beats per minute, in steps of 10 ms.
    let bass = (0..60_000).map(|i| {
        let beat = (-((i % 50) as f64) / 6.0).exp();
        0.02 + 0.5 * beat + 0.03 * r.next().abs()
    });
    write("bass.f32", as_f32(&bass.collect::<Vec<f64>>()));

    // An hour of somebody who speaks, and what was understood.
    let words = [
        "so",
        "today",
        "we",
        "want",
        "to",
        "build",
        "something",
        "that",
        "nobody",
        "has",
        "seen",
        "before",
        "and",
        "it",
        "works",
        "really",
        "well",
        "with",
        "every",
        "camera",
    ];
    let mut loudness = Vec::new();
    let mut transcript = Vec::new();
    while loudness.len() < 72_000 {
        let steps = 40 + (r.next().abs() * 120.0) as usize;
        let start = loudness.len() as i64 * 50;
        loudness.extend((0..steps).map(|_| -18.0 + r.next() * 6.0));
        let count = steps / 7;
        let mut said: Vec<&str> = Vec::new();
        for _ in 0..count {
            said.push(words[(r.next().abs() * 19.99) as usize]);
        }
        let end = if r.next() > 0.0 { "." } else { "," };
        transcript.push(Segment {
            start_ms: start,
            end_ms: loudness.len() as i64 * 50,
            text: said.join(" ") + end,
        });
        let pause = 4 + (r.next().abs() * 30.0) as usize;
        loudness.extend((0..pause).map(|_| -58.0 + r.next() * 4.0));
    }
    write("loudness.f32", as_f32(&loudness));
    write(
        "transcript.json",
        serde_json::to_vec(&transcript).expect("a transcript"),
    );

    let mut frames = Vec::new();
    for n in 0..FRAMES {
        let (px, py) = object(n, FRAMES);
        let t = n as f64 / FRAMES as f64;
        let (scale, light) = (1.0 + 0.3 * t, 1.0 - 0.3 * t);
        for y in 0..SMALL.1 {
            for x in 0..SMALL.0 {
                let (dx, dy) = (x as f64 + 0.5 - px, y as f64 + 0.5 - py);
                // For some time it is hidden.
                let on = dx.hypot(dy) < 15.0 * scale && !(50..57).contains(&n);
                let color = if on {
                    pattern(dx / scale, dy / scale, 40.0)
                } else {
                    pattern(x as f64 + n as f64 * 0.7, y as f64, 0.0).map(|v| v * 0.8 + 20.0)
                };
                frames.extend(color.map(|v| (v * light) as u8));
            }
        }
    }
    write("frames.rgb", frames);

    for size in edits::SIZES {
        write(&format!("project_{size}.json"), edits::create(size));
    }
}

/// Runs the program. Only the folder comes from the user, so a mistake may end it.
pub fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        ["inputs", dir] => create(Path::new(dir)),
        ["check", dir, results] => {
            let inputs = Inputs::read(Path::new(dir));
            let results = Path::new(results);
            std::fs::create_dir_all(results).expect("a folder for the results");
            for name in COMPUTE {
                let output = work(name, &inputs);
                let file = results.join(format!("{name}.{}", output.extension()));
                std::fs::write(file, output.bytes()).expect("the result is written");
            }
            let write = |name: &str, text: String| {
                std::fs::write(results.join(name), text).expect("the result is written");
            };
            for size in edits::SIZES {
                let report = edits::Edits::read(Path::new(dir), size).report();
                write(&format!("edits of {size} clips.txt"), report);
            }
            write("a session of random edits.txt", edits::session(SESSION));
        }
        ["bench", dir, repeats, ref only @ ..] => {
            let inputs = Inputs::read(Path::new(dir));
            let repeats: usize = repeats.parse().expect("how often");
            let wanted = |name: &str| only.is_empty() || only.iter().any(|o| name.contains(o));
            for name in COMPUTE.into_iter().filter(|n| wanted(n)) {
                print!("{name}");
                for _ in 0..repeats {
                    let started = Instant::now();
                    let output = black_box(work(name, black_box(&inputs)));
                    print!("\t{}", started.elapsed().as_nanos());
                    drop(output);
                }
                println!();
            }
            for (i, size) in edits::SIZES.into_iter().enumerate() {
                let mut edits = edits::Edits::read(Path::new(dir), size);
                for (name, times) in edits::WORK {
                    let name = format!("{name}, {size} clips");
                    if !wanted(&name) {
                        continue;
                    }
                    print!("{name}");
                    for _ in 0..repeats {
                        let work = name.split(',').next().unwrap_or_default();
                        print!("\t{}", edits.time(work, times[i]) / times[i] as u128);
                    }
                    println!();
                }
            }
        }
        _ => {
            eprintln!("compare inputs DIR | check DIR RESULTS | bench DIR REPEATS [NAME...]");
            std::process::exit(2);
        }
    }
}
