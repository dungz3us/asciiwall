// Draws the whole wallpaper with one fullscreen triangle.
//
// Every screen pixel finds its cell in the grid texture (glyph index and
// color), then the matching pixel of that glyph in the atlas. The atlas holds
// the charset twice: regular glyphs, then the same glyphs in bold.
//
// Effects are computed here from the clock and the mouse position, so they
// cost no CPU beyond requesting the frame.

struct Params {
    // cols, rows, cell width, cell height (pixels)
    grid: vec4<u32>,
    // grid origin x, y (pixels, may be negative when cropped),
    // glyphs per atlas row, glyphs in the charset
    place: vec4<i32>,
    // background tint (0-1), fade (0-1), bold above this brightness (>1 = never),
    // mouse glow radius in cells (0 = off)
    style: vec4<f32>,
    // flicker, ripple, glitch (0-1 each), reveal duration in seconds (0 = off)
    fx: vec4<f32>,
    // seconds since start, mouse x, mouse y (pixels), 1 when the mouse is over us
    live: vec4<f32>,
};

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var cells: texture_2d<u32>;
@group(0) @binding(2) var atlas: texture_2d<f32>;

@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}

// PCG hash: cheap, well-distributed integer noise.
fn pcg(v: u32) -> u32 {
    let s = v * 747796405u + 2891336453u;
    let w = ((s >> ((s >> 28u) + 4u)) ^ s) * 277803737u;
    return (w >> 22u) ^ w;
}

// Random number in [0, 1] from three integers.
fn rand3(a: u32, b: u32, c: u32) -> f32 {
    return f32(pcg(a ^ pcg(b ^ pcg(c)))) / 4294967295.0;
}

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let black = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    let t = params.live.x;
    let cols = i32(params.grid.x);
    let rows = i32(params.grid.y);
    let cell_size = vec2<i32>(params.grid.zw);
    let grid_px = vec2<i32>(cols, rows) * cell_size;
    var px = vec2<i32>(floor(pos.xy)) - params.place.xy;

    // Ripple: waves running outward from the center bend the picture.
    if params.fx.y > 0.0 {
        let d = vec2<f32>(px - grid_px / 2);
        let r = length(d);
        if r > 1.0 {
            let wave = sin(r * 0.02 - t * 2.0);
            let amp = params.fx.y * f32(cell_size.x) * 1.5;
            px += vec2<i32>(round(d / r * wave * amp));
        }
    }

    // Glitch: now and then a band of rows jumps sideways.
    var glitched = false;
    if params.fx.z > 0.0 && px.y >= 0 {
        let band = u32(px.y / (cell_size.y * 3));
        let slot = u32(t * 8.0);
        if rand3(band, slot, 1u) < params.fx.z * 0.08 {
            let shift = (rand3(band, slot, 2u) - 0.5) * 24.0 * params.fx.z;
            px.x = ((px.x + i32(shift) * cell_size.x) % grid_px.x + grid_px.x) % grid_px.x;
            glitched = true;
        }
    }

    if px.x < 0 || px.y < 0 || px.x >= grid_px.x || px.y >= grid_px.y {
        return black;
    }
    let cell = px / cell_size;
    let c = textureLoad(cells, cell, 0);
    var color = vec3<f32>(f32(c.y), f32(c.z), f32(c.w)) / 255.0;
    var glyph = i32(c.x);
    let count = params.place.w;
    var force_bold = false;

    // Typing reveal: cells appear row by row behind a block cursor.
    if params.fx.w > 0.0 && t < params.fx.w {
        let index = f32(cell.y * cols + cell.x);
        let typed = t / params.fx.w * f32(cols * rows);
        if index > typed {
            return black;
        }
        if index > typed - 1.0 {
            return vec4<f32>(0.85, 1.0, 0.85, 1.0);
        }
    }

    if glitched {
        color = color.gbr;
    }

    // Flicker: every cell dims at random, a few times a second.
    if params.fx.x > 0.0 {
        let n = rand3(u32(cell.x), u32(cell.y), u32(t * 12.0));
        color *= 1.0 - params.fx.x * 0.7 * n * n;
    }

    // Mouse: cells near the pointer glow, turn bold and scramble.
    if params.live.w > 0.0 && params.style.w > 0.0 {
        let center = (vec2<f32>(cell) + 0.5) * vec2<f32>(cell_size);
        let mouse = params.live.yz - vec2<f32>(params.place.xy);
        let d = length(center - mouse) / f32(cell_size.x);
        let glow = 1.0 - smoothstep(0.0, params.style.w, d);
        if glow > 0.0 {
            color = min(color * (1.0 + glow * 1.5) + glow * 0.15, vec3<f32>(1.0));
            force_bold = true;
            let tick = u32(t * 15.0);
            if rand3(u32(cell.x), u32(cell.y), tick) < glow * 0.6 {
                glyph = i32(rand3(u32(cell.y), tick, u32(cell.x)) * f32(count - 1) + 0.5);
            }
        }
    }

    // Rec. 709 luma of the (sRGB-encoded) cell color.
    let luma = dot(color, vec3<f32>(0.2126, 0.7152, 0.0722));
    if force_bold || luma >= params.style.z {
        glyph += count; // the bold copy
    }
    let per_row = params.place.z;
    let slot = vec2<i32>(glyph % per_row, glyph / per_row) * cell_size;
    let ink = textureLoad(atlas, slot + px - cell * cell_size, 0).r;

    // Dark letters fade toward the background; bright ones stay opaque.
    let opacity = 1.0 - params.style.y * (1.0 - luma);
    let background = color * params.style.x;
    return vec4<f32>(mix(background, color, ink * opacity), 1.0);
}
