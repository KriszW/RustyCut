//! Translates the shaders of the shared library into the language of WebGL, so that the preview
//! draws with the same ones as the export.

use naga::back::glsl;
use std::fmt::Write;
use std::path::Path;

const SOURCE: &str = "../rustycut/src/gpu.wgsl";
const STEPS: [&str; 7] = [
    "picture", "sharpen", "blur", "compose", "halve", "show", "present",
];

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed={SOURCE}");
    let source = std::fs::read_to_string(SOURCE).expect("the shaders are part of the library");
    let module = naga::front::wgsl::parse_str(&source).unwrap_or_else(|e| {
        panic!("{}", e.emit_to_string_with_path(&source, SOURCE));
    });
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .expect("the shaders are valid");
    let options = glsl::Options {
        version: glsl::Version::Embedded {
            version: 300,
            is_webgl: true,
        },
        writer_flags: glsl::WriterFlags::empty(),
        ..Default::default()
    };
    let translate = |stage, name: &str| {
        let pipeline = glsl::PipelineOptions {
            shader_stage: stage,
            entry_point: name.into(),
            multiview: None,
        };
        let mut text = String::new();
        let policies = naga::proc::BoundsCheckPolicies::default();
        let writer = glsl::Writer::new(&mut text, &module, &info, &options, &pipeline, policies);
        let names = writer
            .and_then(|mut w| w.write())
            .unwrap_or_else(|e| panic!("{name} cannot be translated: {e}"));
        (text, names)
    };
    let binding = |variable: naga::Handle<naga::GlobalVariable>| {
        let binding = module.global_variables[variable].binding.as_ref();
        binding.expect("every image has a place").binding
    };

    let (vertex, _) = translate(naga::ShaderStage::Vertex, "everywhere");
    let mut out = format!("const VERTEX: &str = {vertex:?};\n");
    out += "/// Name, source, block of parameters, and names of the images with their places.\n";
    out += "type Shader = (&'static str, &'static str, &'static str, &'static [(&'static str, u32)]);\n";
    let _ = writeln!(out, "const SHADERS: [Shader; {}] = [", STEPS.len());
    for name in STEPS {
        let (text, names) = translate(naga::ShaderStage::Fragment, name);
        let mut images: Vec<(&String, u32)> = names
            .texture_mapping
            .iter()
            .map(|(name, image)| (name, binding(image.texture)))
            .collect();
        images.sort_by_key(|i| i.1);
        let block = names.uniforms.values().next().cloned().unwrap_or_default();
        let _ = writeln!(out, "    ({name:?}, {text:?}, {block:?}, &{images:?}),");
    }
    out += "];\n";
    let target = std::env::var("OUT_DIR").expect("set by Cargo");
    std::fs::write(Path::new(&target).join("shaders.rs"), out).expect("the folder can be written");
}
