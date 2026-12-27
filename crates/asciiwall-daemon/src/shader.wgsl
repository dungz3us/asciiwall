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
    // rain, sound reaction (0-1 each), clock height (fraction of the rows, 0 = off), unused
    fx2: vec4<f32>,
    // seconds since start, mouse x, mouse y (pixels), 1 when the mouse is over us
    live: vec4<f32>,
    // sound level (0-1), how much of the picture is shown (1 = all; transitions),
    // local time in minutes since midnight, unused
    live2: vec4<f32>,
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

// A random glyph other than the first (the blank one, usually).
fn random_glyph(a: u32, b: u32, c: u32) -> i32 {
    let count = params.place.w;
    if count < 2 {
        return 0;
    }
    return 1 + i32(rand3(a, b, c) * f32(count - 2) + 0.5);
}

// Glyph coverage at `px` (pixels from the grid origin) inside `cell`.
fn ink(glyph: i32, px: vec2<i32>, cell: vec2<i32>) -> f32 {
    let cell_size = vec2<i32>(params.grid.zw);
    let per_row = params.place.z;
    let slot = vec2<i32>(glyph % per_row, glyph / per_row) * cell_size;
    return textureLoad(atlas, slot + px - cell * cell_size, 0).r;
}

// 3x5 digits, rows top to bottom, most significant bit = top left.
fn digit_on(d: u32, x: i32, y: i32) -> bool {
    var masks = array<u32, 10>(
        31599u, 11415u, 29671u, 29647u, 23497u, 31183u, 31215u, 29257u, 31727u, 31695u
    );
    let bit = 14 - (y * 3 + x);
    return ((masks[d] >> u32(bit)) & 1u) == 1u;
}

// Clock "pixel" at (x, y) of the 17x5 text "HH:MM", or false.
fn clock_on(minutes: u32, x: i32, y: i32) -> bool {
    if x < 0 || y < 0 || x >= 17 || y >= 5 {
        return false;
    }
    if x == 8 {
        return y == 1 || y == 3; // the colon
    }
    let slot = select(x / 4, (x - 2) / 4, x > 8); // 0-3: H H M M
    let dx = select(x % 4, (x - 2) % 4, x > 8);
    if dx == 3 {
        return false; // the gap after a digit
    }
    var digits = array<u32, 4>(
        minutes / 600u, (minutes / 60u) % 10u, (minutes % 60u) / 10u, minutes % 10u
    );
    return digit_on(digits[slot], dx, y);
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
    let count = params.place.w;
    let sound = params.live2.x * params.fx2.y;

    // Clock: big "pixels" of cells in the middle of the screen, over a
    // darkened box. Drawn where the picture is not bent by the effects.
    var shade = 1.0;
    if params.fx2.z > 0.0 && px.x >= 0 && px.y >= 0 {
        let ph = max(1, i32(round(params.fx2.z * f32(rows) / 5.0)));
        let size = vec2<i32>(ph * 2, ph); // square: cells are twice as tall as wide
        let corner = vec2<i32>(cols, rows) / 2 - vec2<i32>(17, 5) * size / 2;
        let cell0 = px / cell_size;
        let rel = cell0 - corner;
        let pix = vec2<i32>(floor(vec2<f32>(rel) / vec2<f32>(size)));
        if pix.x >= -1 && pix.y >= -1 && pix.x <= 17 && pix.y <= 5 {
            if clock_on(u32(params.live2.z), pix.x, pix.y) && cell0.x < cols && cell0.y < rows {
                let c = textureLoad(cells, cell0, 0);
                let base = vec3<f32>(f32(c.y), f32(c.z), f32(c.w)) / 255.0;
                let color = mix(max(base, vec3<f32>(0.35)), vec3<f32>(1.0), 0.7);
                let a = ink(count - 1 + count, px, cell0);
                return vec4<f32>(mix(color * 0.15, color, a), 1.0);
            }
            shade = 0.25;
        }
    }

    // Ripple: waves running outward from the center bend the picture.
    if params.fx.y > 0.0 {
        let d = vec2<f32>(px - grid_px / 2);
        let r = length(d);
        if r > 1.0 {
            let wave = sin(r * 0.02 - t * 2.0);
            let amp = params.fx.y * f32(cell_size.x) * 1.5 * (1.0 + sound * 2.0);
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

    // Transition: cells vanish (or appear) in random order, and the ones at
    // the edge of the change show random glyphs.
    let shown = params.live2.y;
    if shown < 1.0 {
        let r = rand3(u32(cell.x), u32(cell.y), 77u);
        if r > shown + 0.08 {
            return black;
        }
        if r > shown {
            glyph = random_glyph(u32(cell.y), u32(t * 20.0), u32(cell.x));
            color = mix(max(color, vec3<f32>(0.3)), vec3<f32>(0.8, 1.0, 0.8), 0.6);
            force_bold = true;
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

    // Rain: in every column a couple of drops fall at their own speed; the
    // picture shows in their trails and dims elsewhere.
    if params.fx2.x > 0.0 {
        let rain = params.fx2.x;
        let col = u32(cell.x);
        var lit = 0.0;
        var head = false;
        for (var k = 0u; k < 2u; k++) {
            let speed = 6.0 + 14.0 * rand3(col, k, 11u); // rows per second
            let trail = f32(rows) * (0.25 + 0.35 * rand3(col, k, 12u));
            let period = f32(rows) + trail + f32(rows) * rand3(col, k, 13u);
            let at = (t * speed + rand3(col, k, 14u) * period) % period;
            let dist = at - f32(cell.y);
            if dist >= 0.0 && dist < trail {
                lit = max(lit, 1.0 - dist / trail);
                head = head || dist < 1.0;
            }
        }
        color *= mix(1.0, 0.1 + 1.1 * lit, rain);
        let tick = u32(t * 10.0);
        if head {
            color = mix(color, vec3<f32>(0.85, 1.0, 0.85), rain * 0.8);
            glyph = random_glyph(col, u32(cell.y), tick);
            force_bold = true;
        } else if lit > 0.3 && glyph == 0 {
            // Dark parts of the picture still get a faint green trail.
            glyph = random_glyph(col, u32(cell.y), tick / 4u);
            color = max(color, vec3<f32>(0.05, 0.35, 0.12) * lit * rain);
        }
    }

    // Sound: louder = brighter and denser letters.
    if sound > 0.0 {
        color = min(color * (1.0 + sound * 1.2) + sound * 0.04, vec3<f32>(1.0));
        if glyph > 0 {
            glyph = min(glyph + i32(round(sound * 2.0)), count - 1);
        }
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
    let a = ink(glyph, px, cell);

    // Dark letters fade toward the background; bright ones stay opaque.
    let opacity = 1.0 - params.style.y * (1.0 - luma);
    let background = color * params.style.x;
    return vec4<f32>(mix(background, color, a * opacity) * shade, 1.0);
}
