// Thrum post pass: tonemap the resolved HDR scene into the output target.
// The output target is sRGB, so this writes linear values and the GPU encodes them.

struct PostU {
    params: vec4f,   // x exposure, y mode (silhouette etc. bypass tonemapping), z vignette, w seconds
};

@group(0) @binding(0) var hdr: texture_2d<f32>;
@group(0) @binding(1) var smp: sampler;
@group(0) @binding(2) var<uniform> pu: PostU;

struct VOut {
    @builtin(position) clip: vec4f,
    @location(0) uv: vec2f,
};

@vertex
fn vs_post(@builtin(vertex_index) vi: u32) -> VOut {
    var o: VOut;
    let p = vec2f(f32((vi << 1u) & 2u), f32(vi & 2u));
    o.clip = vec4f(p * 2.0 - 1.0, 0.0, 1.0);
    o.uv = vec2f(p.x, 1.0 - p.y);
    return o;
}

// ACES filmic fit (Narkowicz).
fn aces(x: vec3f) -> vec3f {
    return clamp((x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14), vec3f(0.0), vec3f(1.0));
}

// ---------------------------------------------------------------- looks (see scene.wgsl)

override LOOK: f32 = 0.0;

fn at(uv: vec2f) -> vec4f {
    return textureSampleLevel(hdr, smp, uv, 0.0);
}

fn grey(c: vec3f) -> f32 {
    return dot(c, vec3f(0.3, 0.59, 0.11));
}

// Kuwahara: each point takes the mean of whichever quarter around it varies least, so detail
// gathers into dabs of colour with firm edges. Four taps to a quarter, each between pixels so that
// the sampler averages four for it. `reach` is how far a quarter goes, in UV.
fn dabs(uv: vec2f, reach: vec2f) -> vec3f {
    var best = vec3f(0.0);
    var least = 1e9;
    for (var q = 0; q < 4; q++) {
        let way = vec2f(f32((q & 1) * 2 - 1), f32((q >> 1) * 2 - 1)) * reach;
        let a = min(at(uv + way * vec2f(0.17, 0.17)).rgb, vec3f(4.0));
        let b = min(at(uv + way * vec2f(0.83, 0.17)).rgb, vec3f(4.0));
        let c = min(at(uv + way * vec2f(0.17, 0.83)).rgb, vec3f(4.0));
        let d = min(at(uv + way * vec2f(0.83, 0.83)).rgb, vec3f(4.0));
        let e = vec4f(grey(a), grey(b), grey(c), grey(d));
        let mean = dot(e, vec4f(0.25));
        let spread = (dot(e, e) * 0.25 - mean * mean) / (mean * mean + 0.01);
        if (spread < least) {
            least = spread;
            best = (a + b + c + d) * 0.25;
        }
    }
    return best;
}

// Where the distance bends sharply: the outline of things, but not a floor running away.
fn ink(uv: vec2f, step: vec2f) -> f32 {
    let c = at(uv).a;
    let x = at(uv + vec2f(step.x, 0.0)).a + at(uv - vec2f(step.x, 0.0)).a - 2.0 * c;
    let y = at(uv + vec2f(0.0, step.y)).a + at(uv - vec2f(0.0, step.y)).a - 2.0 * c;
    let line = smoothstep(0.018, 0.05, max(x, y) / c);
    return line * (1.0 - smoothstep(14.0, 34.0, c));
}

fn hash2(p: vec2f) -> f32 {
    return fract(sin(dot(p, vec2f(12.9898, 78.233))) * 43758.547);
}

fn paper(p: vec2f) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    return mix(mix(hash2(i), hash2(i + vec2f(1.0, 0.0)), u.x), mix(hash2(i + vec2f(0.0, 1.0)), hash2(i + vec2f(1.0, 1.0)), u.x), u.y);
}

// Borders between flat colours, for the looks that have them: 1 on a border.
fn borders(uv: vec2f, step: vec2f, least: f32) -> f32 {
    let x = at(uv + vec2f(step.x, 0.0)).rgb - at(uv - vec2f(step.x, 0.0)).rgb;
    let y = at(uv + vec2f(0.0, step.y)).rgb - at(uv - vec2f(0.0, step.y)).rgb;
    return smoothstep(least, least * 2.2, length(x) + length(y));
}

// Outlines at any distance, by what share of it the depth jumps.
fn outline(uv: vec2f, step: vec2f) -> f32 {
    let c = at(uv).a;
    let x = at(uv + vec2f(step.x, 0.0)).a + at(uv - vec2f(step.x, 0.0)).a - 2.0 * c;
    let y = at(uv + vec2f(0.0, step.y)).a + at(uv - vec2f(0.0, step.y)).a - 2.0 * c;
    return smoothstep(0.025, 0.07, max(x, y) / c);
}

fn bayer4(cell: vec2f) -> f32 {
    let m = vec2i(cell) & vec2i(3);
    var b = array<f32, 16>(0.0, 8.0, 2.0, 10.0, 12.0, 4.0, 14.0, 6.0, 3.0, 11.0, 1.0, 9.0, 15.0, 7.0, 13.0, 5.0);
    return (b[m.y * 4 + m.x] + 0.5) / 16.0;
}

// Slanting streaks: how much rain there is at a place, for one layer of it.
fn rain(p: vec2f, time: f32, seed: f32) -> f32 {
    let q = vec2f(p.x + p.y * 0.16, p.y);
    let column = floor(q.x / 7.0);
    let h = hash2(vec2f(column, seed));
    let fall = q.y / (150.0 + 120.0 * h) - time * (2.6 + 1.4 * h) + h * 17.0;
    let on = step(0.62, hash2(vec2f(column, floor(fall) + seed)));
    let along = fract(fall);
    let thin = 1.0 - smoothstep(0.0, 0.11, abs(fract(q.x / 7.0) - 0.2 - 0.6 * h));
    return on * thin * smoothstep(0.55, 0.98, along) * (1.0 - smoothstep(0.98, 1.0, along));
}

fn other_post(uv: vec2f) -> vec3f {
    let k = LOOK;
    let size = vec2f(textureDimensions(hdr));
    let unit = max(size.x, size.y) / 900.0;
    let px = unit / size;
    let p = uv * size / unit;
    let time = pu.params.w;
    if (k == 6.0) {
        // Ink: the brush wavers, its line swells and thins, and the wash creeps into the paper.
        let waver = vec2f(paper(p * 0.07), paper(p * 0.07 + 31.0)) - 0.5;
        let q = uv + waver * px * 5.0;
        var c = dabs(q, px * 3.6);
        let press_ = paper(p * 0.045 + 9.0);
        let near = 1.0 - smoothstep(12.0, 30.0, at(q).a);
        let line = max(outline(q, px * (0.8 + 3.0 * press_)) * (0.5 + 0.5 * smoothstep(0.2, 0.5, press_)), borders(q, px * 1.1, 0.3) * 0.75 * smoothstep(0.35, 0.6, press_)) * near;
        c = mix(c, vec3f(0.014, 0.015, 0.022), line * 0.93);
        let fibre = paper(p * vec2f(0.5, 1.4)) * 0.5 + paper(p * 1.3 + 5.0) * 0.5;
        return c * (0.93 + 0.12 * fibre);
    }
    if (k == 7.0) {
        let c = at(uv).rgb;
        let line = max(outline(uv, px * 0.8), borders(uv, px * 0.65, 0.2) * (1.0 - smoothstep(5.0, 16.0, at(uv).a)) * 0.8);
        return mix(c, vec3f(0.05, 0.045, 0.12), line * 0.92);
    }
    if (k == 8.0) {
        // Paper theatre: what is cut out throws a shadow on what is behind, and shows its white edge.
        let here = at(uv);
        var c = here.rgb;
        var under = 0.0;
        for (var i = 1; i <= 3; i++) {
            let o = at(uv + vec2f(-1.7, -2.0) * f32(i) * px * 1.5).a;
            under += smoothstep(0.9, 0.8, o / here.a) * (1.0 - 0.22 * f32(i));
        }
        c *= 1.0 - 0.5 * clamp(under * 0.6, 0.0, 1.0);
        let behind = max(at(uv + vec2f(-1.3, -1.3) * px).a, at(uv + vec2f(1.3, -1.3) * px).a);
        c = mix(c, vec3f(0.95, 0.93, 0.88), 0.6 * smoothstep(1.1, 1.2, behind / here.a));
        let grain = paper(p * 1.1) - paper(p * 1.1 + vec2f(0.6, 0.6));
        c *= 1.0 + 0.16 * grain;
        // One warm lamp, and the curtains.
        let q = (uv - vec2f(0.5, 0.52)) * vec2f(size.x / size.y, 1.0) / max(size.x / size.y, 0.62);
        c *= mix(vec3f(1.18, 1.08, 0.92), vec3f(0.2, 0.19, 0.27), smoothstep(0.22, 0.95, length(q)));
        let wide = min(size.x, size.y) / unit * 0.075;
        let drape = wide * (1.0 + 0.5 * pow(uv.y, 3.0) - 0.45 * sin(uv.y * 3.1416)) + 3.0 * sin(p.y * 0.012);
        let side = min(p.x, size.x / unit - p.x);
        let fold = 0.55 + 0.45 * sin(side * 0.62 + 0.6 * sin(p.y * 0.01));
        c *= 1.0 - 0.45 * smoothstep(drape + 12.0, drape, side);
        return mix(c, vec3f(0.36, 0.02, 0.025) * (0.35 + 0.9 * fold), step(side, drape));
    }
    if (k == 9.0) {
        // Stained glass: thick leads round every shape, and light spilling from the panes.
        let c = at(uv).rgb;
        var glow = vec3f(0.0);
        for (var i = 0; i < 8; i++) {
            let a = f32(i) * 0.785;
            glow += at(uv + vec2f(cos(a), sin(a)) * px * (5.0 + 6.0 * f32(i & 1))).rgb;
        }
        let lead = outline(uv, px * 2.0) * (1.0 - smoothstep(16.0, 34.0, at(uv).a));
        let d = uv - 0.5;
        let lit = mix(c, vec3f(0.006), lead) * 1.1 + glow * 0.04;
        return aces(lit * (1.15 - 0.9 * dot(d, d)));
    }
    if (k == 10.0) {
        // Woodcut: one ink, printed a little unevenly.
        let waver = vec2f(paper(p * 0.12), paper(p * 0.12 + 17.0)) - 0.5;
        let q = uv + waver * px * 2.4;
        let far = at(q).a;
        let line = outline(q, px * 1.6) * (1.0 - smoothstep(20.0, 40.0, far));
        var bare = smoothstep(0.36, 0.64, at(q).r) * (1.0 - line);
        // Dark against dark, a carver leaves a white line round the nearer thing.
        let rim = smoothstep(1.12, 1.25, max(at(q + vec2f(2.4, 0.0) * px).a, max(at(q - vec2f(2.4, 0.0) * px).a, at(q - vec2f(0.0, 2.4) * px).a)) / far);
        bare = max(bare, rim * (1.0 - line) * (1.0 - smoothstep(14.0, 26.0, far)));
        let worn = smoothstep(0.8, 0.95, paper(p * 0.9) * 0.6 + paper(p * 0.23) * 0.5);
        return mix(mix(vec3f(0.018, 0.016, 0.015), vec3f(0.8, 0.72, 0.56), 0.25 * worn), vec3f(0.8, 0.72, 0.56) * (0.94 + 0.08 * paper(p * 1.2)), bare);
    }
    if (k == 11.0) {
        // Clay: filmed from close by, so only the middle distance is sharp.
        let blur = smoothstep(0.16, 0.5, abs(uv.y - 0.56)) * 5.5;
        var c = at(uv).rgb * 2.0;
        for (var i = 0; i < 8; i++) {
            let a = f32(i) * 0.785 + 0.4;
            c += at(uv + vec2f(cos(a), sin(a)) * px * blur * (0.6 + 0.4 * f32(i & 1))).rgb;
        }
        let d = uv - 0.5;
        return aces(c * 0.1 * pu.params.x * (1.0 - 0.8 * dot(d, d)));
    }
    if (k == 12.0) {
        // Tapestry: every colour a dyed wool, over and under.
        let grid = round(size * 170.0 / min(size.x, size.y));
        let cell = floor(uv * grid);
        let f = fract(uv * grid);
        var c = textureLoad(hdr, vec2i((cell + 0.5) / grid * size), 0).rgb;
        // A woven border, diamonds between two stripes.
        let rim = min(min(cell.x, grid.x - 1.0 - cell.x), min(cell.y, grid.y - 1.0 - cell.y));
        let run = select(cell.x, cell.y, min(cell.x, grid.x - 1.0 - cell.x) < min(cell.y, grid.y - 1.0 - cell.y));
        let diamond = step(abs(rim - 3.0) + abs((run + 0.5) % 8.0 - 4.0), 2.6);
        c = select(c, mix(vec3f(0.05, 0.08, 0.2), vec3f(0.62, 0.42, 0.12), diamond), rim < 7.0);
        c = select(c, vec3f(0.62, 0.42, 0.12), rim == 7.0 || rim == 0.0);
        // As many strengths of a dye as a dyer would bother with.
        let e = max(grey(c), 0.0008);
        let level = floor(pow(min(e, 1.0), 0.4545) * 9.0 + 0.5 + (hash2(cell) - 0.5) * 0.3) / 9.0;
        c *= pow(max(level, 0.06), 2.2) / e;
        let over = (i32(cell.x) + i32(cell.y)) % 2 == 0;
        let across = select(f.x, f.y, over);
        let along = select(f.y, f.x, over);
        let thread = 0.45 + 0.75 * sin(across * 3.1416) * (0.75 + 0.25 * sin(along * 3.1416));
        return (c + 0.006) * thread * (0.88 + 0.24 * hash2(cell + 3.0));
    }
    if (k == 13.0) {
        // Four greens at 160 across.
        let grid = round(size * 160.0 / min(size.x, size.y));
        let cell = floor(uv * grid);
        let mid = (cell + 0.5) / grid;
        let here = textureLoad(hdr, vec2i(mid * size), 0);
        let line = outline(mid, 1.0 / grid) * (1.0 - smoothstep(11.0, 20.0, here.a));
        let e = clamp(here.r, 0.0, 0.999) * (1.0 - line);
        let level = clamp(floor(e * 3.0 + bayer4(cell) * 0.96), 0.0, 3.0);
        var greens = array<vec3f, 4>(vec3f(0.0048, 0.0395, 0.0048), vec3f(0.0296, 0.1221, 0.0296), vec3f(0.2582, 0.4125, 0.0048), vec3f(0.3278, 0.5029, 0.0048));
        let f = abs(fract(uv * grid) - 0.5);
        let gap = 1.0 - 0.16 * smoothstep(0.36, 0.5, max(f.x, f.y));
        return greens[i32(level)] * gap;
    }
    if (k == 15.0) {
        let d = uv - 0.5;
        return aces(at(uv).rgb * pu.params.x * (1.0 - 0.5 * dot(d, d)));
    }
    // Noir: silver, grain and rain.
    let d = uv - 0.5;
    var e = grey(at(uv).rgb) * pu.params.x;
    e *= 1.0 - 1.15 * dot(d, d);
    e = aces(vec3f(e)).r;
    e = smoothstep(0.012, 0.8, e);
    e += rain(p, time, 1.0) * 0.16 + rain(p * 1.7 + 40.0, time * 0.8, 2.0) * 0.09;
    e += (hash2(p + fract(time) * 91.0) - 0.5) * 0.05;
    return max(e, 0.0) * vec3f(0.95, 0.98, 1.04);
}

fn look_post(uv: vec2f) -> vec3f {
    let k = LOOK;
    if (k >= 6.0) {
        return other_post(uv);
    }
    let size = vec2f(textureDimensions(hdr));
    // Strokes are the same size on any screen: a unit is about a 900th of the picture's long side.
    let unit = max(size.x, size.y) / 900.0;
    let px = unit / size;
    let d = uv - 0.5;
    let exposure = pu.params.x * (1.0 - dot(d, d) * pu.params.z);
    if (k == 1.0) {
        return aces(dabs(uv, px * 1.9) * exposure);
    }
    if (k == 2.0) {
        var c = aces(dabs(uv, px * 3.2) * exposure);
        let p = uv * size / unit;
        let tooth = paper(p * 0.9) * 0.6 + paper(p * 0.31) * 0.4;
        c *= 0.93 + 0.13 * tooth;
        // The wash stops short of the edge of the page.
        let rough = paper(p * 0.05) * 0.05 + paper(p * 0.16) * 0.02;
        let edge = min(min(uv.x, 1.0 - uv.x) * size.x / size.y * max(size.y / size.x, 1.0), min(uv.y, 1.0 - uv.y));
        return mix(vec3f(0.86, 0.8, 0.68) * (0.96 + 0.06 * tooth), c, smoothstep(0.0, 0.03, edge + rough - 0.02));
    }
    if (k == 5.0) {
        // PS1: big pixels, five bits to a colour, and a dither to hide the steps between them.
        let grid = round(size * 240.0 / min(size.x, size.y));
        let cell = floor(uv * grid);
        let raw = textureLoad(hdr, vec2i((cell + 0.5) / grid * size), 0).rgb * exposure;
        let c = pow(clamp(raw / (1.0 + 0.15 * raw), vec3f(0.0), vec3f(1.0)), vec3f(1.0 / 2.2));
        let m = vec2i(cell) & vec2i(3);
        var bayer = array<f32, 16>(0.0, 8.0, 2.0, 10.0, 12.0, 4.0, 14.0, 6.0, 3.0, 11.0, 1.0, 9.0, 15.0, 7.0, 13.0, 5.0);
        let d5 = floor(c * 31.0 + (bayer[m.y * 4 + m.x] + 0.5) / 16.0) / 31.0;
        return pow(min(d5, vec3f(1.0)), vec3f(2.2));
    }
    let c = at(uv).rgb * exposure;
    if (k == 3.0) {
        let flat_c = clamp(c / (1.0 + 0.12 * c), vec3f(0.0), vec3f(1.0));
        return mix(flat_c, vec3f(0.035, 0.02, 0.045), ink(uv, px * 1.25) * 0.95);
    }
    // Grim: crushed, cold in the shadows and a little sickly in the lights.
    let graded = aces(c * 1.3);
    let e = grey(graded);
    let toned = mix(vec3f(e), graded, 0.72) * mix(vec3f(0.8, 0.96, 1.12), vec3f(1.08, 1.02, 0.86), smoothstep(0.02, 0.5, e));
    return toned * (1.0 - dot(d, d) * 0.7) + (hash2(uv * size) - 0.5) * 0.012;
}

@fragment
fn fs_post(i: VOut) -> @location(0) vec4f {
    let c = textureSampleLevel(hdr, smp, i.uv, 0.0).rgb;
    if (pu.params.y >= 1.0 && pu.params.y != 6.0) {
        // Diagnostic modes are shown as authored.
        return vec4f(clamp(c, vec3f(0.0), vec3f(1.0)), 1.0);
    }
    if (LOOK > 0.0) {
        return vec4f(look_post(i.uv), 1.0);
    }
    let d = i.uv - 0.5;
    let vig = 1.0 - dot(d, d) * pu.params.z;
    return vec4f(aces(c * pu.params.x * vig), 1.0);
}
