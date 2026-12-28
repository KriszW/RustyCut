// The steps that draw one frame, see draw.rs. Colours are the usual gamma-encoded values, because
// browsers and FFmpeg calculate with them as well. Between the steps they are premultiplied.
//
// "Canvas" coordinates are pixels of the finished video. The clip that is being drawn is first
// put into a scratch texture that covers the canvas and, for blurring, a margin around it.

struct Params {
    // Canvas to pixels of the source. w: how many source pixels one pixel of the result covers.
    source_x: vec4f,
    source_y: vec4f,
    // The part of the source that is used: left, top, right, bottom.
    bounds: vec4f,
    // x: 1 for YUV. y, z: size of the colour planes compared with the brightness. w: their shift.
    planes: vec4f,
    // Mip level of brightness and colour. z, w: like source_x.w and source_y.w for the colour.
    levels: vec4f,
    red: vec4f,
    green: vec4f,
    blue: vec4f,
    // Green screen: weights and where it gets transparent.
    key: vec4f,
    // The most that the key colour may have, as a mix of all colours. w: softness, 0 without a key.
    limit: vec4f,
    dominant: vec4f,
    // w: what black turns into.
    gain: vec4f,
    // Shadows, highlights, brightness, contrast.
    tone: vec4f,
    // Centre and side of the sharpening matrix. z: 1 if sharpening is a separate step.
    sharpen: vec4f,
    saturation: mat3x4f,
    hue: mat3x4f,
    // Canvas to 0..1 inside the picture, before it is mirrored.
    picture_x: vec4f,
    picture_y: vec4f,
    // Canvas to pixels from the centre of the picture. w: half of its size.
    centered_x: vec4f,
    centered_y: vec4f,
    // Covered from the top, right, bottom and left.
    covered: vec4f,
    // Radius of the visible circle or -1, opacity, blend mode, 1 if only a part has new colours.
    shape: vec4f,
    // Margin, canvas pixels per scratch pixel, 1 / size of the scratch texture.
    scratch: vec4f,
    // Direction, standard deviation, number of pixels to each side.
    blur: vec4f,
    // x: 1 for curves and wheels. y: strength of the look from a file. z: its steps per colour.
    // w: its slices per row.
    grade: vec4f,
    // How many areas are hidden, and the smallest versions of brightness and colour that exist.
    hidden: vec4f,
    // Centre and half of the size in pixels of the source.
    areas: array<vec4f, 128>,
}

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var t0: texture_2d<f32>;
@group(0) @binding(2) var t1: texture_2d<f32>;
@group(0) @binding(3) var t2: texture_2d<f32>;
@group(0) @binding(4) var t3: texture_2d<f32>;
@group(0) @binding(5) var smooth_sampler: sampler;
@group(0) @binding(6) var tables: texture_2d<f32>;
@group(0) @binding(7) var lut: texture_2d<f32>;
@group(0) @binding(8) var look_area: texture_2d<f32>;

@vertex
fn everywhere(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    return vec4f(f32(i & 1u) * 4.0 - 1.0, f32(i >> 1u) * 4.0 - 1.0, 0.0, 1.0);
}

fn affine(x: vec4f, y: vec4f, at: vec2f) -> vec2f {
    return vec2f(dot(x.xyz, vec3f(at, 1.0)), dot(y.xyz, vec3f(at, 1.0)));
}

fn unmultiplied(c: vec4f) -> vec3f {
    if c.a <= 0.0 {
        return vec3f(0.0);
    }
    return clamp(c.rgb / c.a, vec3f(0.0), vec3f(1.0));
}

// The same curve that FFmpeg uses for "bicubic".
fn cubic(distance: f32) -> f32 {
    let x = abs(distance);
    if x < 1.0 {
        return (1.4 * x - 2.4) * x * x + 1.0;
    }
    if x < 2.0 {
        return ((3.0 - 0.6 * x) * x - 4.8) * x + 2.4;
    }
    return 0.0;
}

fn bicubic(t: texture_2d<f32>, at: vec2f, bounds: vec4f, level: i32, covers: vec2f) -> vec4f {
    let ratio = vec2f(textureDimensions(t, level)) / vec2f(textureDimensions(t, 0));
    let first = vec2i(ceil(bounds.xy * ratio - 0.5));
    let last = max(vec2i(floor(bounds.zw * ratio - 0.5)), first);
    let center = at * ratio - 0.5;
    let nearest = round(center);
    if all(covers <= vec2f(1.0)) && all(abs(center - nearest) < vec2f(0.002)) {
        return textureLoad(t, clamp(vec2i(nearest), first, last), level);
    }
    let width = max(covers, vec2f(1.0));
    let start = vec2i(floor(center - 2.0 * width)) + 1;
    let end = vec2i(floor(center + 2.0 * width));
    var sum = vec4f(0.0);
    var weights = 0.0;
    for (var y = start.y; y <= end.y; y++) {
        let weight_y = cubic((f32(y) - center.y) / width.y);
        for (var x = start.x; x <= end.x; x++) {
            let weight = weight_y * cubic((f32(x) - center.x) / width.x);
            sum += weight * textureLoad(t, clamp(vec2i(x, y), first, last), level);
            weights += weight;
        }
    }
    return clamp(sum / weights, vec4f(0.0), vec4f(1.0));
}

fn source(canvas: vec2f) -> vec4f {
    let at = affine(p.source_x, p.source_y, canvas);
    let covers = vec2f(p.source_x.w, p.source_y.w);
    let color = read(at, p.levels.x, covers, p.levels.y, p.levels.zw);
    // Outside of the picture its edges are repeated, and what is hidden in them stays hidden.
    let place = clamp(at, p.bounds.xy, p.bounds.zw);
    var amount = 0.0;
    var size = 0.0;
    for (var i = 0; i < i32(p.hidden.x); i++) {
        let area = p.areas[i];
        let share = 1.0 - smoothstep(0.85, 1.0, length((place - area.xy) / area.zw));
        amount = max(amount, share);
        size = max(size, share * max(area.z, area.w));
    }
    if amount <= 0.0 {
        return color;
    }
    // About four pixels remain of the whole area.
    let level = clamp(log2(0.5 * size / amount), p.levels.x, p.hidden.y);
    let low = floor(level);
    return mix(color, mix(smaller(at, low), smaller(at, low + 1.0), level - low), amount);
}

fn smaller(at: vec2f, level: f32) -> vec4f {
    // The colour planes can be half as large.
    let color_level = level + log2(max(p.planes.y, 0.5));
    let one = vec2f(1.0);
    return read(at, min(level, p.hidden.y), one, clamp(color_level, p.levels.y, p.hidden.z), one);
}

fn read(at: vec2f, main_level: f32, covers: vec2f, color_level: f32, color_covers: vec2f) -> vec4f {
    let main = bicubic(t0, at, p.bounds, i32(main_level), covers);
    if p.planes.x == 0.0 {
        return vec4f(min(main.rgb, main.aaa), main.a);
    }
    let size = p.planes.yz;
    let color_at = at * size + vec2f(p.planes.w, 0.0);
    let bounds = p.bounds * size.xyxy;
    let level = i32(color_level);
    let u = bicubic(t1, color_at, bounds, level, color_covers).r;
    let v = bicubic(t2, color_at, bounds, level, color_covers).r;
    let yuv = vec4f(main.r, u, v, 1.0);
    let rgb = vec3f(dot(p.red, yuv), dot(p.green, yuv), dot(p.blue, yuv));
    return vec4f(clamp(rgb, vec3f(0.0), vec3f(1.0)), 1.0);
}

fn keyed(c: vec4f) -> vec4f {
    var rgb = unmultiplied(c);
    var alpha = c.a;
    if p.limit.w > 0.0 {
        alpha *= clamp((p.key.w - dot(p.key.xyz, rgb)) / p.limit.w, 0.0, 1.0);
        rgb = mix(rgb, min(rgb, vec3f(dot(p.limit.xyz, rgb))), p.dominant.xyz);
    }
    return vec4f(rgb * alpha, alpha);
}

// Curves and wheels: every colour has a table of its own.
fn tabled(rgb: vec3f) -> vec3f {
    let at = rgb * f32(textureDimensions(tables).x - 1u);
    let low = min(vec3i(at), vec3i(i32(textureDimensions(tables).x) - 2));
    let part = at - vec3f(low);
    let r = mix(textureLoad(tables, vec2i(low.r, 0), 0).r, textureLoad(tables, vec2i(low.r + 1, 0), 0).r, part.r);
    let g = mix(textureLoad(tables, vec2i(low.g, 0), 0).g, textureLoad(tables, vec2i(low.g + 1, 0), 0).g, part.g);
    let b = mix(textureLoad(tables, vec2i(low.b, 0), 0).b, textureLoad(tables, vec2i(low.b + 1, 0), 0).b, part.b);
    return vec3f(r, g, b);
}

// The look from a file: a mix of the eight closest entries.
fn looked_up(rgb: vec3f) -> vec3f {
    let steps = i32(p.grade.z);
    let columns = i32(p.grade.w);
    let at = rgb * f32(steps - 1);
    let low = min(vec3i(at), vec3i(steps - 2));
    let part = at - vec3f(low);
    var sum = vec3f(0.0);
    for (var i = 0; i < 8; i++) {
        let up = vec3i(i & 1, (i >> 1u) & 1, i >> 2u);
        let share = mix(1.0 - part, part, vec3f(up));
        let entry = low + up;
        let place = vec2i(entry.b % columns, entry.b / columns) * steps + entry.rg;
        sum += share.r * share.g * share.b * textureLoad(lut, place, 0).rgb;
    }
    return clamp(sum, vec3f(0.0), vec3f(1.0));
}

// Everything that changes colours. `Grade` in look.rs calculates the same.
fn colored(c: vec4f) -> vec4f {
    let x = clamp(unmultiplied(c) * p.gain.rgb, vec3f(0.0), vec3f(1.0));
    let rest = 1.0 - x;
    var rgb = x + p.tone.x * x * rest * rest + p.tone.y * x * x * rest;
    rgb = clamp(p.gain.w + rgb * (1.0 - p.gain.w), vec3f(0.0), vec3f(1.0));
    rgb = clamp(rgb * p.tone.z, vec3f(0.0), vec3f(1.0));
    rgb = clamp((rgb - 0.5) * p.tone.w + 0.5, vec3f(0.0), vec3f(1.0));
    rgb = clamp(rgb * mat3x3f(p.saturation[0].xyz, p.saturation[1].xyz, p.saturation[2].xyz), vec3f(0.0), vec3f(1.0));
    rgb = clamp(rgb * mat3x3f(p.hue[0].xyz, p.hue[1].xyz, p.hue[2].xyz), vec3f(0.0), vec3f(1.0));
    if p.grade.x > 0.0 {
        rgb = tabled(rgb);
    }
    if p.grade.y > 0.0 {
        rgb = mix(rgb, looked_up(rgb), p.grade.y);
    }
    return vec4f(rgb * c.a, c.a);
}

// Puts the source where it belongs. Outside of the picture its edges are repeated.
@fragment
fn picture(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let color = keyed(source(position.xy * p.scratch.y - p.scratch.x));
    if p.sharpen.z > 0.0 {
        return color;
    }
    return colored(color);
}

@fragment
fn sharpen(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let at = vec2i(position.xy);
    let last = vec2i(textureDimensions(t0)) - 1;
    let middle = textureLoad(t0, at, 0);
    var sum = p.sharpen.x * unmultiplied(middle);
    for (var i = 0; i < 4; i++) {
        let step = array(vec2i(1, 0), vec2i(-1, 0), vec2i(0, 1), vec2i(0, -1))[i];
        sum += p.sharpen.y * unmultiplied(textureLoad(t0, clamp(at + step, vec2i(0), last), 0));
    }
    return colored(vec4f(clamp(sum, vec3f(0.0), vec3f(1.0)) * middle.a, middle.a));
}

@fragment
fn blur(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let at = vec2i(position.xy);
    let last = vec2i(textureDimensions(t0)) - 1;
    let count = i32(p.blur.w);
    var sum = vec4f(0.0);
    var weights = 0.0;
    for (var i = -count; i <= count; i++) {
        let weight = exp(-0.5 * f32(i * i) / (p.blur.z * p.blur.z));
        sum += weight * textureLoad(t0, clamp(at + i * vec2i(p.blur.xy), vec2i(0), last), 0);
        weights += weight;
    }
    return sum / weights;
}

fn blended(below: vec3f, above: vec3f) -> vec3f {
    switch i32(p.shape.z) {
        case 1: { return below * above; }
        case 2: { return below + above - below * above; }
        case 3: { return select(1.0 - 2.0 * (1.0 - below) * (1.0 - above), 2.0 * below * above, below <= vec3f(0.5)); }
        case 4: { return select(1.0 - 2.0 * (1.0 - below) * (1.0 - above), 2.0 * below * above, above <= vec3f(0.5)); }
        case 5: { return min(below, above); }
        case 6: { return max(below, above); }
        case 7: { return abs(below - above); }
        default: { return above; }
    }
}

// Cuts the picture out of the scratch texture and puts it on the canvas.
// t1: mask, t2: vignette, t3: the canvas so far, only for blend modes that need it.
// tables: the picture without colour changes, if they are limited to a part of it.
@fragment
fn compose(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let canvas = position.xy;
    var color: vec4f;
    let scratch_at = (canvas + p.scratch.x) / p.scratch.y;
    if p.scratch.y == 1.0 {
        color = textureLoad(t0, vec2i(scratch_at), 0);
    } else {
        color = textureSampleLevel(t0, smooth_sampler, scratch_at * p.scratch.zw, 0.0);
    }
    let inside = affine(p.picture_x, p.picture_y, canvas);
    if p.shape.w > 0.0 {
        let plain = textureLoad(tables, vec2i(canvas), 0);
        color = mix(plain, color, textureSampleLevel(look_area, smooth_sampler, inside, 0.0).a);
    }
    let dark = textureSampleLevel(t2, smooth_sampler, inside, 0.0).a;
    color = vec4f(color.rgb * (1.0 - dark), color.a + dark * (1.0 - color.a));

    // Every edge is at most one pixel wide.
    let from_center = affine(p.centered_x, p.centered_y, canvas);
    let half_size = vec2f(p.centered_x.w, p.centered_y.w);
    let to_edge = clamp(half_size - abs(from_center) + 0.5, vec2f(0.0), vec2f(1.0));
    var visible = to_edge.x * to_edge.y * p.shape.y;
    visible *= textureSampleLevel(t1, smooth_sampler, inside, 0.0).a;
    if p.shape.x >= 0.0 {
        visible *= clamp(p.shape.x - length(from_center) + 0.5, 0.0, 1.0);
    }
    let sides = vec4f(inside.y, 1.0 - inside.x, 1.0 - inside.y, inside.x);
    let uncovered = (sides - p.covered) * 2.0 * half_size.yxyx + 0.5;
    let open = select(clamp(uncovered, vec4f(0.0), vec4f(1.0)), vec4f(1.0), p.covered <= vec4f(0.0));
    visible *= open.x * open.y * open.z * open.w;

    color *= visible;
    if p.shape.z < 1.0 {
        return color;
    }
    let below = textureLoad(t3, vec2i(canvas), 0).rgb;
    let result = mix(below, blended(below, unmultiplied(color)), color.a);
    return vec4f(clamp(result, vec3f(0.0), vec3f(1.0)), 1.0);
}

// The next smaller version of a texture. Its size is a parameter, because browsers only tell the size
// of the largest version.
@fragment
fn halve(@builtin(position) position: vec4f) -> @location(0) vec4f {
    return textureSampleLevel(t0, smooth_sampler, position.xy * p.scratch.zw, 0.0);
}

fn brightness(c: vec3f) -> f32 {
    return dot(c, vec3f(0.2126, 0.7152, 0.0722));
}

fn canvas_at(at: vec2i) -> vec3f {
    let last = vec2i(textureDimensions(t0)) - 1;
    return clamp(textureLoad(t0, clamp(at, vec2i(0), last), 0).rgb, vec3f(0.0), vec3f(1.0));
}

// BT.709 with the usual limited range.
@fragment
fn luma(@builtin(position) position: vec4f) -> @location(0) vec4f {
    return vec4f((16.0 + 219.0 * brightness(canvas_at(vec2i(position.xy)))) / 255.0);
}

// One colour for four pixels. It belongs to the left ones.
@fragment
fn chroma(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let at = vec2i(position.xy) * 2;
    var c = vec3f(0.0);
    for (var y = 0; y < 2; y++) {
        c += canvas_at(at + vec2i(-1, y)) + 2.0 * canvas_at(at + vec2i(0, y)) + canvas_at(at + vec2i(1, y));
    }
    c /= 8.0;
    let y = brightness(c);
    let uv = vec2f((c.b - y) / 1.8556, (c.r - y) / 1.5748);
    return vec4f((128.0 + 224.0 * uv) / 255.0, 0.0, 0.0);
}

@fragment
fn show(@builtin(position) position: vec4f) -> @location(0) vec4f {
    return vec4f(canvas_at(vec2i(position.xy)), 1.0);
}

// The same for the page in the browser, where the first row is at the bottom.
@fragment
fn present(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let last = i32(textureDimensions(t0).y) - 1;
    return vec4f(canvas_at(vec2i(i32(position.x), last - i32(position.y))), 1.0);
}
