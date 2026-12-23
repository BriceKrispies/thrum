// Creature surface, shadow map, ground plane, debug volumes and mesh debug lines.
//
// Bind groups
//   group 0  frame uniform (binding 0); the full layout also has the shadow map (1) and its
//            comparison sampler (2). The shadow-pass and debug layouts only bind (0).
//   group 1  material: base colour (0, sRGB), metallic-roughness (1, G = roughness, B = metallic),
//            trilinear + anisotropic sampler (2, also read in the vertex stage), tangent-space normal
//            map (3, linear, glTF +Y up), fur map (4, linear: R length share, G density, B droop,
//            A clump; read in the vertex and fragment stages)
//   group 2  per-instance: draw uniform (0), skin matrices (1, read-only storage)
//
// Vertex inputs (100-byte vertex): 0 position, 1 normal, 2 tangent (w = handedness), 3 uv,
// 4 joints (u16 x 4), 5 weights, 6 region (bit 16 marks the far end of a normal debug line),
// 7 tissue index, 8 zone index, 9 surface flow direction, 10 semantic part colour (0xRRGGBB).
//
// Debug volume inputs (vs_volume, buffer 0 per vertex, buffer 1 per instance): 0 unit sphere
// position; 1 centre; 2..4 columns of the ellipsoid matrix; 5..7 columns of its normal matrix;
// 8 colour.
//
// Frame uniform extras: kicker_dir (xyz direction towards the back rim light, w intensity) and
// kicker_color; style (x velvet fuzz, y translucency, z eye catch-light, w cavity darkening);
// style2 (x toon ramp blend, z ambient colour saturation boost); pool.x radius of the pool of light
// on the floor; occ_a (centre x, centre z, radius x, radius z) and occ_b (x strength) hold
// frame.mode.z soft ground occluders (body blobs and feet); fur.x is the colour target's sample count.
// overlay.wgsl and background.wgsl declare only a prefix of this struct.
//
// Draw uniform: fur = (metres of a fur-map length of 1, strand cells per UV unit, tip lightening,
// shell count); all zero for a creature without fur.
//
// Ramp model (StyleParams): ramp = (shadow_edge, light_edge, softness, rim strength);
// ramp_values = (shadow, mid, light band values, terminator strength); shadow_tint and term_tint
// are rgb colours; outline = (width in px at 1080p, darken, enabled, soft edge darkening weight).
//
// Pass modes (frame.mode.x): 0 beauty, 1 albedo, 2 normals, 3 depth, 4 id, 5 skeleton,
// 6 weights, 7 silhouette, 8 tissue, 9 zones, 10 masses (the creature as a faint ghost), 11 semantic (flat part colour),
// 12 curvature (mean curvature, convex warm and concave cool; the scale length is pool.y), 13 reflection (zebra
// lines of the reflected view ray), 14 planes (one normal per triangle), 15 heat (a colour the CPU
// wrote into the vertex: uv.x, uv.y and tangent.w hold r, g, b, lit lightly).
//
// Entry points
//   vs_main / fs_main            skinned surface, every pass kind (selected by frame.mode.x)
//   vs_shadow                    depth-only skinned surface from the key light
//   vs_ground / fs_ground        ground quad with grid and shadows
//   vs_volume / fs_volume        instanced debug ellipsoids and points
//   vs_outline / fs_outline      inverted-hull outline (back faces pushed out along the normal)
//   vs_wire / fs_wire            mesh edges (line list over the skinned vertices)
//   vs_normal_line / fs_normal_line  vertex normal lines
//   vs_fur / fs_fur              shell fur (instance i is shell i + 1), strand coverage as a sample mask
//   vs_fur_shadow / fs_fur_shadow    a few alpha-tested fur shells into the shadow map

const PI: f32 = 3.14159265;

struct Frame {
    view_proj: mat4x4<f32>,
    light_view_proj: mat4x4<f32>,
    camera_pos: vec4<f32>,
    camera_fwd: vec4<f32>,
    key_dir: vec4<f32>,
    key_color: vec4<f32>,
    fill_dir: vec4<f32>,
    fill_color: vec4<f32>,
    ambient_sky: vec4<f32>,
    ambient_ground: vec4<f32>,
    rim: vec4<f32>,
    bg_top: vec4<f32>,
    bg_bottom: vec4<f32>,
    mode: vec4<u32>,
    depth_range: vec4<f32>,
    ground: vec4<f32>,
    viewport: vec4<f32>,
    shadow_params: vec4<f32>,
    style: vec4<f32>,
    kicker_dir: vec4<f32>,
    kicker_color: vec4<f32>,
    style2: vec4<f32>,
    pool: vec4<f32>,
    ramp: vec4<f32>,
    ramp_values: vec4<f32>,
    shadow_tint: vec4<f32>,
    term_tint: vec4<f32>,
    outline: vec4<f32>,
    occ_a: array<vec4<f32>, 24>,
    occ_b: array<vec4<f32>, 24>,
    fur: vec4<f32>,
}

struct Draw {
    model: mat4x4<f32>,
    normal_mat: mat4x4<f32>,
    ids: vec4<u32>,
    misc: vec4<f32>,
    fur: vec4<f32>,
}

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var shadow_map: texture_depth_2d;
@group(0) @binding(2) var shadow_sampler: sampler_comparison;

@group(1) @binding(0) var base_tex: texture_2d<f32>;
@group(1) @binding(1) var mr_tex: texture_2d<f32>;
@group(1) @binding(2) var mat_sampler: sampler;
@group(1) @binding(3) var normal_tex: texture_2d<f32>;
@group(1) @binding(4) var fur_tex: texture_2d<f32>;

@group(2) @binding(0) var<uniform> draw: Draw;
@group(2) @binding(1) var<storage, read> skin: array<mat4x4<f32>>;

struct VIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) tangent: vec4<f32>,
    @location(3) uv: vec2<f32>,
    @location(4) joints: vec4<u32>,
    @location(5) weights: vec4<f32>,
    @location(6) region: u32,
    @location(7) tissue: u32,
    @location(8) zone: u32,
    @location(9) flow: vec3<f32>,
    @location(10) part: u32,
}

struct VOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) world_normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) weight_color: vec3<f32>,
    @location(4) @interpolate(flat) region: u32,
    @location(5) world_tangent: vec4<f32>,
    @location(6) @interpolate(flat) tissue: u32,
    @location(7) @interpolate(flat) zone: u32,
    @location(8) world_flow: vec3<f32>,
    @location(9) @interpolate(flat) part: u32,
}

struct PosOut {
    @builtin(position) clip: vec4<f32>,
}

struct GroundOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
}

struct VolIn {
    @location(0) unit: vec3<f32>,
    @location(1) center: vec4<f32>,
    @location(2) m0: vec4<f32>,
    @location(3) m1: vec4<f32>,
    @location(4) m2: vec4<f32>,
    @location(5) n0: vec4<f32>,
    @location(6) n1: vec4<f32>,
    @location(7) n2: vec4<f32>,
    @location(8) color: vec4<f32>,
}

struct VolOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) world_normal: vec3<f32>,
    @location(2) color: vec4<f32>,
}

// ---------------------------------------------------------------- colour helpers

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo: vec3<f32> = c / 12.92;
    let hi: vec3<f32> = pow((c + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

fn linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
    let lo: vec3<f32> = c * 12.92;
    let hi: vec3<f32> = 1.055 * pow(max(c, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.4)) - vec3<f32>(0.055);
    return select(hi, lo, c <= vec3<f32>(0.0031308));
}

// frame.mode.w is 1 when the render target is an sRGB format (the hardware encodes on write).
// Linear-referred values (lit colours) must be encoded manually otherwise.
fn to_target_linear(c: vec3<f32>) -> vec3<f32> {
    if (frame.mode.w == 1u) {
        return c;
    }
    return linear_to_srgb(c);
}

// Display-referred values (ids, normals, depth, weights, overlay colours) must reach the
// framebuffer unchanged: an sRGB target would encode them again, so linearise first.
fn to_target_display(c: vec3<f32>) -> vec3<f32> {
    if (frame.mode.w == 1u) {
        return srgb_to_linear(c);
    }
    return c;
}

fn aces(x: vec3<f32>) -> vec3<f32> {
    let a: f32 = 2.51;
    let b: f32 = 0.03;
    let c: f32 = 2.43;
    let d: f32 = 0.59;
    let e: f32 = 0.14;
    return clamp((x * (a * x + vec3<f32>(b))) / (x * (c * x + vec3<f32>(d)) + vec3<f32>(e)), vec3<f32>(0.0), vec3<f32>(1.0));
}

// Filmic tone mapping: ACES with a little more midtone contrast and saturation.
fn filmic(x: vec3<f32>) -> vec3<f32> {
    let a: vec3<f32> = aces(x);
    let c: vec3<f32> = mix(a, a * a * (vec3<f32>(3.0) - 2.0 * a), 0.2);
    let l: f32 = dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
    return clamp(mix(vec3<f32>(l), c, 1.12), vec3<f32>(0.0), vec3<f32>(1.0));
}

// Rolls values above 0.6 off towards `cap`, so lit light coats do not blow out.
fn soft_cap(c: vec3<f32>, cap: f32) -> vec3<f32> {
    let knee: f32 = 0.6;
    let room: f32 = cap - knee;
    let over: vec3<f32> = max(c - vec3<f32>(knee), vec3<f32>(0.0));
    let shaped: vec3<f32> = vec3<f32>(knee) + room * (vec3<f32>(1.0) - exp(-over / room));
    return select(shaped, c, c <= vec3<f32>(knee));
}

fn saturate_colour(c: vec3<f32>, k: f32) -> vec3<f32> {
    let l: f32 = dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
    return max(mix(vec3<f32>(l), c, k), vec3<f32>(0.0));
}

fn hsv_to_rgb(h: f32, s: f32, v: f32) -> vec3<f32> {
    let k: vec3<f32> = vec3<f32>(1.0, 2.0 / 3.0, 1.0 / 3.0);
    let p: vec3<f32> = abs(fract(vec3<f32>(h) + k) * 6.0 - vec3<f32>(3.0));
    return v * mix(vec3<f32>(1.0), clamp(p - vec3<f32>(1.0), vec3<f32>(0.0), vec3<f32>(1.0)), s);
}

fn palette(i: u32) -> vec3<f32> {
    let h: f32 = fract(f32(i) * 0.61803398875 + 0.1);
    return hsv_to_rgb(h, 0.65, 0.95);
}

// Must match `id_color` in passes.rs exactly (integer arithmetic only).
fn id_color(creature: u32, region: u32) -> vec3<f32> {
    let key: u32 = ((min(creature, 255u) << 16u) | (region & 65535u)) + 1u;
    let c: u32 = (key * 0x9E3779u) & 0xFFFFFFu;
    return vec3<f32>(f32((c >> 16u) & 255u), f32((c >> 8u) & 255u), f32(c & 255u)) / 255.0;
}

fn unpack_rgb(c: u32) -> vec3<f32> {
    return vec3<f32>(f32((c >> 16u) & 255u), f32((c >> 8u) & 255u), f32(c & 255u)) / 255.0;
}

// Must match `tissue_color` in passes.rs; a unit test compares the two tables.
fn tissue_color(t: u32) -> vec3<f32> {
    // BEGIN TISSUE PALETTE
    var table = array<u32, 9>(
        0xE6C8AAu, 0xC82828u, 0xFADC50u, 0xF0F0DCu, 0x5A3C96u, 0xF078A0u, 0x3CAAC8u, 0x50C878u, 0x1E3CFFu
    );
    // END TISSUE PALETTE
    if (t >= 9u) {
        return unpack_rgb(0xFF00FFu);
    }
    return unpack_rgb(table[t]);
}

// Must match `zone_color` in passes.rs; a unit test compares the two tables.
fn zone_color(z: u32) -> vec3<f32> {
    // BEGIN ZONE PALETTE
    var table = array<u32, 32>(
        0xE6194Bu, 0x3CB44Bu, 0xFFE119u, 0x4363D8u, 0xF58231u, 0x911EB4u, 0x46F0F0u, 0xF032E6u,
        0xBCF60Cu, 0xFABEBEu, 0x008080u, 0xE6BEFFu, 0x9A6324u, 0xFFFAC8u, 0x800000u, 0xAAFFC3u,
        0x808000u, 0xFFD8B1u, 0x000075u, 0x808080u, 0x6464FFu, 0xFF8CAAu, 0x5A3C1Eu, 0x00AA6Eu,
        0xB478DCu, 0xC8A03Cu, 0x3C3C3Cu, 0xC8C8C8u, 0x00C8FFu, 0xFF6400u, 0x78AA3Cu, 0x960064u
    );
    // END ZONE PALETTE
    if (z < 32u) {
        return unpack_rgb(table[z]);
    }
    return unpack_rgb(((z + 1u) * 0x9E3779u) & 0xFFFFFFu);
}

fn heat(t: f32) -> vec3<f32> {
    return vec3<f32>(t, 0.15 * (1.0 - abs(2.0 * t - 1.0)), 1.0 - t);
}

// Mean curvature of the surface seen at this pixel, in 1 / metre, positive where it is convex (outward
// normal `n`). The shape operator is read from the screen-space change of the position and of the
// normal: dn = S dp over the two screen directions, expressed in the tangent plane. Needs uniform
// control flow (derivatives).
fn mean_curvature(wp: vec3<f32>, n_in: vec3<f32>) -> f32 {
    let n: vec3<f32> = normalize(n_in);
    let a: vec3<f32> = dpdx(wp);
    let b: vec3<f32> = dpdy(wp);
    let dnx: vec3<f32> = dpdx(n);
    let dny: vec3<f32> = dpdy(n);
    let e1: vec3<f32> = normalize(a - n * dot(a, n) + vec3<f32>(0.0, 0.0, 1.0e-12));
    let e2: vec3<f32> = cross(n, e1);
    let p11: f32 = dot(a, e1);
    let p12: f32 = dot(b, e1);
    let p21: f32 = dot(a, e2);
    let p22: f32 = dot(b, e2);
    let det: f32 = p11 * p22 - p12 * p21;
    if (abs(det) < 1.0e-20) {
        return 0.0;
    }
    let s11: f32 = (dot(dnx, e1) * p22 - dot(dny, e1) * p21) / det;
    let s22: f32 = (dot(dny, e2) * p11 - dot(dnx, e2) * p12) / det;
    return 0.5 * (s11 + s22);
}

// Concave blue, flat pale grey, convex orange; `t` in -1..1.
fn diverging(t: f32) -> vec3<f32> {
    let flat_c: vec3<f32> = vec3<f32>(0.93, 0.93, 0.91);
    let cold: vec3<f32> = vec3<f32>(0.12, 0.30, 0.78);
    let warm: vec3<f32> = vec3<f32>(0.86, 0.22, 0.10);
    return select(mix(flat_c, cold, -t), mix(flat_c, warm, t), t >= 0.0);
}

fn safe_normalize(v: vec3<f32>) -> vec3<f32> {
    let l: f32 = length(v);
    if (l < 0.00000001) {
        return vec3<f32>(0.0, 1.0, 0.0);
    }
    return v / l;
}

// ---------------------------------------------------------------- skinning

fn skin_matrix(joints: vec4<u32>, weights: vec4<f32>) -> mat4x4<f32> {
    let last: u32 = max(arrayLength(&skin), 1u) - 1u;
    return skin[min(joints.x, last)] * weights.x
        + skin[min(joints.y, last)] * weights.y
        + skin[min(joints.z, last)] * weights.z
        + skin[min(joints.w, last)] * weights.w;
}

// Weights pass colour: palette colours of the four joints blended by weight, or a blue to red
// heat map of one bone's weight when draw.misc.x holds a bone index (negative means none).
fn weight_color(joints: vec4<u32>, weights: vec4<f32>) -> vec3<f32> {
    let hb: f32 = draw.misc.x;
    if (hb >= 0.0) {
        var t: f32 = 0.0;
        if (f32(joints.x) == hb) { t = t + weights.x; }
        if (f32(joints.y) == hb) { t = t + weights.y; }
        if (f32(joints.z) == hb) { t = t + weights.z; }
        if (f32(joints.w) == hb) { t = t + weights.w; }
        return heat(clamp(t, 0.0, 1.0));
    }
    return palette(joints.x) * weights.x
        + palette(joints.y) * weights.y
        + palette(joints.z) * weights.z
        + palette(joints.w) * weights.w;
}

// ---------------------------------------------------------------- texture filtering

// Cubic B-spline filtered base colour built from four bilinear taps at mip 0. Hard-edged markings
// baked into a low-resolution texture would otherwise show their texel staircase when magnified;
// the B-spline kernel turns the steps into smooth curves. Needs uniform control flow (derivatives).
fn base_smooth(uv: vec2<f32>) -> vec4<f32> {
    let dim: vec2<f32> = vec2<f32>(textureDimensions(base_tex, 0));
    let st: vec2<f32> = uv * dim;
    let texels_per_pixel: f32 = max(length(dpdx(st)), length(dpdy(st)));
    let plain: vec4<f32> = textureSample(base_tex, mat_sampler, uv);
    let coord: vec2<f32> = st - vec2<f32>(0.5);
    let i: vec2<f32> = floor(coord);
    let f: vec2<f32> = coord - i;
    let f2: vec2<f32> = f * f;
    let f3: vec2<f32> = f2 * f;
    let omf: vec2<f32> = vec2<f32>(1.0) - f;
    let w0: vec2<f32> = omf * omf * omf / 6.0;
    let w1: vec2<f32> = (3.0 * f3 - 6.0 * f2 + vec2<f32>(4.0)) / 6.0;
    let w2: vec2<f32> = (-3.0 * f3 + 3.0 * f2 + 3.0 * f + vec2<f32>(1.0)) / 6.0;
    let w3: vec2<f32> = f3 / 6.0;
    let g0: vec2<f32> = w0 + w1;
    let g1: vec2<f32> = w2 + w3;
    let p0: vec2<f32> = (i - vec2<f32>(1.0) + w1 / g0 + vec2<f32>(0.5)) / dim;
    let p1: vec2<f32> = (i + vec2<f32>(1.0) + w3 / g1 + vec2<f32>(0.5)) / dim;
    let s00: vec4<f32> = textureSampleLevel(base_tex, mat_sampler, vec2<f32>(p0.x, p0.y), 0.0);
    let s10: vec4<f32> = textureSampleLevel(base_tex, mat_sampler, vec2<f32>(p1.x, p0.y), 0.0);
    let s01: vec4<f32> = textureSampleLevel(base_tex, mat_sampler, vec2<f32>(p0.x, p1.y), 0.0);
    let s11: vec4<f32> = textureSampleLevel(base_tex, mat_sampler, vec2<f32>(p1.x, p1.y), 0.0);
    let smooth_s: vec4<f32> = (s00 * g0.x + s10 * g1.x) * g0.y + (s01 * g0.x + s11 * g1.x) * g1.y;
    // Only while the texture is magnified; minified texels are already averaged by the mip chain.
    let magnified: f32 = 1.0 - smoothstep(0.6, 1.2, texels_per_pixel);
    return mix(plain, smooth_s, magnified);
}

// ---------------------------------------------------------------- lighting

// Percentage-closer filtered key shadow: a 5x5 kernel whose spacing is `spread` shadow-map texels
// (about 0.75 for creatures, a wide one for the soft shadows on the floor).
fn shadow_factor(world_pos: vec3<f32>, n: vec3<f32>, spread: f32) -> f32 {
    if (frame.mode.y == 0u) {
        return 1.0;
    }
    let offset_pos: vec3<f32> = world_pos + n * frame.shadow_params.y;
    let lp: vec4<f32> = frame.light_view_proj * vec4<f32>(offset_pos, 1.0);
    let ndc: vec3<f32> = lp.xyz / lp.w;
    let uv: vec2<f32> = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0 || ndc.z > 1.0 || ndc.z < 0.0) {
        return 1.0;
    }
    let texel: f32 = spread / max(frame.shadow_params.x, 1.0);
    var sum: f32 = 0.0;
    for (var j: i32 = -2; j <= 2; j = j + 1) {
        for (var i: i32 = -2; i <= 2; i = i + 1) {
            let o: vec2<f32> = vec2<f32>(f32(i), f32(j)) * texel;
            sum = sum + textureSampleCompareLevel(shadow_map, shadow_sampler, uv + o, ndc.z);
        }
    }
    return sum / 25.0;
}

// Product of the soft ground occluders (body blobs, feet): 1 means open floor.
fn contact_occlusion(p: vec3<f32>) -> f32 {
    var keep: f32 = 1.0;
    let count: u32 = min(frame.mode.z, 24u);
    for (var i: u32 = 0u; i < count; i = i + 1u) {
        let a: vec4<f32> = frame.occ_a[i];
        let d: vec2<f32> = vec2<f32>((p.x - a.x) / max(a.z, 0.0001), (p.z - a.y) / max(a.w, 0.0001));
        let dn: f32 = length(d);
        keep = keep * (1.0 - frame.occ_b[i].x * (1.0 - smoothstep(0.0, 1.0, dn)));
    }
    return keep;
}

fn view_vec(world_pos: vec3<f32>) -> vec3<f32> {
    if (frame.camera_pos.w > 0.5) {
        return -frame.camera_fwd.xyz;
    }
    return safe_normalize(frame.camera_pos.xyz - world_pos);
}

// One directional light: wrapped Lambert diffuse (soft terminator for fur) plus GGX specular.
// The part of the diffuse that the wrap adds beyond plain Lambert is tinted by `warm`, which is
// how thin tissue scatters a little red light into its shadowed side. `radiance` is irradiance at
// normal incidence.
fn light_term(l: vec3<f32>, radiance: vec3<f32>, n: vec3<f32>, v: vec3<f32>, nv: f32,
              diffuse_col: vec3<f32>, f0: vec3<f32>, roughness: f32, wrap: f32, warm: vec3<f32>) -> vec3<f32> {
    let nl_raw: f32 = dot(n, l);
    let wrapped: f32 = max((nl_raw + wrap) / (1.0 + wrap), 0.0);
    let nl: f32 = max(nl_raw, 0.0);
    // Stylised ramp: a smooth two-band response blended with the wrapped Lambert ramp, so forms read
    // as painted planes with a clear terminator instead of an airbrushed gradient.
    let toon: f32 = 0.30 * smoothstep(-0.05, 0.10, nl_raw) + 0.70 * smoothstep(0.30, 0.60, nl_raw);
    let ramp: f32 = mix(wrapped, toon, frame.style2.x);
    let soft: f32 = max(ramp - nl, 0.0);
    let h: vec3<f32> = safe_normalize(l + v);
    let nh: f32 = max(dot(n, h), 0.0);
    let vh: f32 = max(dot(v, h), 0.0);
    let alpha: f32 = max(roughness * roughness, 0.02);
    let a2: f32 = alpha * alpha;
    let dd: f32 = nh * nh * (a2 - 1.0) + 1.0;
    let ndf: f32 = a2 / (PI * dd * dd);
    let k: f32 = alpha * 0.5;
    let g: f32 = (nl / (nl * (1.0 - k) + k)) * (nv / (nv * (1.0 - k) + k));
    let fres: vec3<f32> = f0 + (vec3<f32>(1.0) - f0) * pow(1.0 - vh, 5.0);
    // D * G * F / (4 nl nv) * nl, with the nl cancelled.
    let spec: vec3<f32> = fres * (ndf * g / max(4.0 * nv, 0.001));
    let diffuse: vec3<f32> = diffuse_col * (vec3<f32>(min(nl, ramp)) + warm * soft) / PI;
    return (diffuse + spec) * radiance;
}

// GGX base shading. `ao_direct` scales the two lights, `ao_ambient` the hemisphere term (both 1 for
// no occlusion) and `rim_scale` the silhouette rim.
fn shade_full(albedo: vec3<f32>, roughness: f32, metallic: f32, n: vec3<f32>, world_pos: vec3<f32>, shadow: f32,
              wrap: f32, warm: vec3<f32>, ao_direct: f32, ao_ambient: f32, rim_scale: f32) -> vec3<f32> {
    let v: vec3<f32> = view_vec(world_pos);
    let nv: f32 = max(dot(n, v), 0.0001);
    let f0: vec3<f32> = mix(vec3<f32>(0.04), albedo, metallic);
    let diffuse_col: vec3<f32> = albedo * (1.0 - metallic);

    var col: vec3<f32> = vec3<f32>(0.0);
    col = col + light_term(frame.key_dir.xyz, frame.key_color.rgb * frame.key_dir.w, n, v, nv, diffuse_col, f0, roughness, wrap, warm) * (shadow * ao_direct);
    col = col + light_term(frame.fill_dir.xyz, frame.fill_color.rgb * frame.fill_dir.w, n, v, nv, diffuse_col, f0, roughness, wrap, warm) * ao_direct;

    let up: f32 = clamp(n.y * 0.5 + 0.5, 0.0, 1.0);
    let hemi: vec3<f32> = mix(frame.ambient_ground.rgb, frame.ambient_sky.rgb, up);
    // Shadow sides keep the albedo's hue, a little more saturated than the lit side.
    let ambient_albedo: vec3<f32> = saturate_colour(diffuse_col, 1.0 + frame.style2.z);
    col = col + (ambient_albedo * hemi + f0 * hemi * (0.5 * (1.0 - roughness * 0.7))) * ao_ambient;

    let rim_amount: f32 = pow(1.0 - nv, 3.0) * frame.rim.w * rim_scale;
    col = col + frame.rim.rgb * (rim_amount * (0.4 + 0.6 * up));

    // Back rim (kicker) light from behind: a bright edge along the silhouette on the surfaces that
    // face it. Not shadow mapped; the floor does not take it.
    let kick_gate: f32 = smoothstep(-0.1, 0.5, dot(n, frame.kicker_dir.xyz));
    let kick_edge: f32 = pow(1.0 - nv, 4.0);
    col = col + frame.kicker_color.rgb * mix(vec3<f32>(1.0), albedo, 0.35) * (frame.kicker_dir.w * kick_edge * kick_gate * rim_scale);
    return col;
}

fn shade(albedo: vec3<f32>, roughness: f32, metallic: f32, n: vec3<f32>, world_pos: vec3<f32>, shadow: f32) -> vec3<f32> {
    return shade_full(albedo, roughness, metallic, n, world_pos, shadow, 0.25, vec3<f32>(1.0), 1.0, 1.0, 1.0);
}

// Creature shading: a ramp (painted light) model. The diffuse term is albedo * ramp(t) with t the
// key light's wrapped n.l times the key shadow. The ramp has three bands (shadow, mid, light) with
// narrow soft edges; the shadow band is multiplied by a cool tint and a warm saturated tint sits in
// a narrow band at the shadow edge. The ambient light is just the shadow band's value: the material
// bakes occlusion and top light into the albedo, so nothing darkens the coat further. Specular:
// none on coat tissues (0 soft, 1 muscle, 2 fat, 3 bone, 6 cartilage, 7 membrane); one soft-edged
// thresholded Blinn band on keratin and pad (4, 5); on eyes (8) a hard disc from the key plus a soft
// sky reflection in the upper half, with a darker lower half. A thin crisp rim band lit by the kicker
// adds to every tissue. Thin tissue keeps a warm back-lit glow.
fn shade_creature(albedo: vec3<f32>, tex_rough: f32, n: vec3<f32>, n_smooth: vec3<f32>, world_pos: vec3<f32>, shadow: f32,
                  tissue: u32, nl_width: f32, nv_width: f32) -> vec3<f32> {
    let v: vec3<f32> = view_vec(world_pos);
    let nv: f32 = max(dot(n_smooth, v), 0.0001);
    let kl: vec3<f32> = frame.key_dir.xyz;
    let key_rad: vec3<f32> = frame.key_color.rgb * frame.key_dir.w;

    // The ramp reads the smooth interpolated normal, never the normal map, so band edges are clean
    // shapes; their softness never drops below about a pixel (fwidth of the ramp input).
    var t: f32 = clamp((dot(n_smooth, kl) + 0.25) / 1.25, 0.0, 1.0);
    if (frame.key_dir.w <= 0.0) {
        // No direct light (the flat preset): everything sits in the light band.
        t = 1.0;
    }
    t = t * shadow;

    let w: f32 = max(frame.ramp.z, 0.001) + 0.5 * nl_width / 1.25;
    let shadow_edge: f32 = frame.ramp.x;
    let light_edge: f32 = frame.ramp.y;
    let to_mid: f32 = smoothstep(shadow_edge - w, shadow_edge + w, t);
    let to_light: f32 = smoothstep(light_edge - w, light_edge + w, t);
    let level: f32 = frame.ramp_values.x
        + (frame.ramp_values.y - frame.ramp_values.x) * to_mid
        + (frame.ramp_values.z - frame.ramp_values.y) * to_light;
    // Cool tint in the shadow band; a narrow warm band right at the shadow edge.
    var tint: vec3<f32> = mix(frame.shadow_tint.rgb, vec3<f32>(1.0), to_mid);
    let terminator: f32 = smoothstep(shadow_edge - 2.0 * w, shadow_edge, t) * (1.0 - smoothstep(shadow_edge, shadow_edge + 2.0 * w, t));
    tint = tint * mix(vec3<f32>(1.0), frame.term_tint.rgb, frame.ramp_values.w * terminator);
    let light_colour: vec3<f32> = mix(vec3<f32>(1.0), frame.key_color.rgb, 0.6 * to_mid);
    var col: vec3<f32> = albedo * (level * tint * light_colour);
    // Nothing in the base term may exceed the brightest band: only the rim, the keratin and pad
    // highlight and the eye's catch-light are brighter than the light band.
    col = min(col, albedo * max(max(frame.ramp_values.x, frame.ramp_values.y), frame.ramp_values.z));

    // Relief from the normal map: it never moves a band edge, it only modulates the shading inside
    // the bands by how much the mapped normal faces the key more or less than the smooth one does.
    let relief: f32 = clamp(dot(n, kl) - dot(n_smooth, kl), -1.0, 1.0);
    col = col * (1.0 + clamp(0.35 * relief, -0.25, 0.25) * step(0.0001, frame.key_dir.w));

    let is_hard: bool = tissue == 4u || tissue == 5u;
    let is_thin: bool = tissue == 6u || tissue == 7u;
    let is_eye: bool = tissue == 8u;

    if (is_hard) {
        // One soft-edged highlight band: a thresholded Blinn term, tighter where the texture is smoother.
        let nh: f32 = max(dot(n, safe_normalize(kl + v)), 0.0);
        let sharp: f32 = mix(20.0, 90.0, 1.0 - clamp(tex_rough, 0.0, 1.0));
        let band: f32 = smoothstep(0.45, 0.60, pow(nh, sharp));
        col = col + frame.key_color.rgb * (band * 0.5 * shadow * step(0.0001, frame.key_dir.w));
    }

    if (is_thin) {
        let back_key: f32 = pow(max(dot(-n, kl), 0.0), 1.5);
        let glow: vec3<f32> = mix(albedo, vec3<f32>(1.0, 0.45, 0.3), 0.5);
        col = col + glow * (key_rad * back_key) * (frame.style.y / PI);
    }

    if (is_eye) {
        // Deep and wet: darker lower half, a sky reflection in the upper half, and one hard
        // catch-light disc from the key.
        col = col * mix(0.5, 1.0, smoothstep(-0.55, 0.25, n.y));
        let nhk: f32 = max(dot(n, safe_normalize(kl + v)), 0.0);
        let disc: f32 = smoothstep(0.990, 0.994, nhk);
        col = col + key_rad * (disc * 2.0 * frame.style.z);
        let upper: f32 = smoothstep(-0.1, 0.7, n.y);
        let wet: f32 = 0.25 + 0.75 * pow(1.0 - nv, 2.0);
        col = col + mix(albedo, vec3<f32>(1.0), 0.3) * (upper * wet * 0.08);
    }

    // Rim band: a smooth narrow fresnel band that fades out again at extreme grazing angles (thin
    // parts and creases), on the side facing the kicker only, masked by the baked occlusion (dark
    // albedo) and tinted toward the rim light at a limited brightness: it never reaches white.
    let rim_x: f32 = 1.0 - nv;
    let rim_band: f32 = smoothstep(0.68, 0.90, rim_x) * (1.0 - smoothstep(0.94, 0.995, rim_x));
    let rim_gate: f32 = smoothstep(0.05, 0.5, dot(n_smooth, frame.kicker_dir.xyz));
    // Only truly dark albedo (baked crease occlusion) removes the rim.
    let rim_occ: f32 = smoothstep(0.01, 0.06, dot(albedo, vec3<f32>(0.2126, 0.7152, 0.0722)));
    let rim_amount: f32 = rim_band * rim_gate * rim_occ * clamp(frame.ramp.w * 1.5, 0.0, 1.0) * clamp(frame.kicker_dir.w, 0.0, 1.0);
    // Warm light tint of the local colour; 0.75 linear is about 0.88 in display space, never white.
    let rim_target: vec3<f32> = min(mix(albedo, frame.kicker_color.rgb, 0.5) * 1.5 + vec3<f32>(0.08), vec3<f32>(0.75));
    col = mix(col, max(col, rim_target), rim_amount);

    // A very soft, thin, coloured darkening of the form's edge (frame.outline.w): a warm shade of
    // the local colour, never a line. Off when the weight is zero.
    let edge_x: f32 = smoothstep(0.70, 0.98, 1.0 - nv) * clamp(frame.outline.w, 0.0, 1.0);
    col = col * (vec3<f32>(1.0) - edge_x * vec3<f32>(0.10, 0.18, 0.24));
    return col;
}

// ---------------------------------------------------------------- surface

@vertex
fn vs_main(v: VIn) -> VOut {
    let sm: mat4x4<f32> = skin_matrix(v.joints, v.weights);
    let p_model: vec4<f32> = sm * vec4<f32>(v.position, 1.0);
    let n_model: vec3<f32> = (sm * vec4<f32>(v.normal, 0.0)).xyz;
    let t_model: vec3<f32> = (sm * vec4<f32>(v.tangent.xyz, 0.0)).xyz;
    let f_model: vec3<f32> = (sm * vec4<f32>(v.flow, 0.0)).xyz;
    let wp: vec4<f32> = draw.model * p_model;
    let wn: vec3<f32> = safe_normalize((draw.normal_mat * vec4<f32>(n_model, 0.0)).xyz);
    let wt: vec3<f32> = safe_normalize((draw.model * vec4<f32>(t_model, 0.0)).xyz);
    let wf_raw: vec3<f32> = (draw.model * vec4<f32>(f_model, 0.0)).xyz;
    var wf: vec3<f32> = vec3<f32>(0.0);
    let wf_len: f32 = length(wf_raw);
    if (wf_len > 0.000001) {
        wf = wf_raw / wf_len;
    }
    var out: VOut;
    out.clip = frame.view_proj * wp;
    out.world_pos = wp.xyz;
    out.world_normal = wn;
    out.uv = v.uv;
    out.weight_color = weight_color(v.joints, v.weights);
    out.region = v.region & 65535u;
    out.world_tangent = vec4<f32>(wt, v.tangent.w);
    out.tissue = v.tissue;
    out.zone = v.zone;
    out.part = v.part;
    out.world_flow = wf;
    return out;
}

@fragment
fn fs_main(in: VOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    // Texture reads and derivatives first: they need uniform control flow.
    let base_s: vec4<f32> = textureSample(base_tex, mat_sampler, in.uv);
    let base_f: vec4<f32> = base_smooth(in.uv);
    let mr_s: vec4<f32> = textureSample(mr_tex, mat_sampler, in.uv);
    let nrm_s: vec4<f32> = textureSample(normal_tex, mat_sampler, in.uv);
    let mode: u32 = frame.mode.x;
    let n_raw: vec3<f32> = safe_normalize(in.world_normal);
    // Back faces (thin parts and open edges are drawn double sided) shade with the normal turned
    // towards the viewer; otherwise they would sit at a grazing angle everywhere.
    // Decided from the view direction, not the winding, so it holds for any front-face convention.
    let facing: bool = front || dot(n_raw, view_vec(in.world_pos)) >= 0.0;
    let n_geom: vec3<f32> = n_raw * select(-1.0, 1.0, facing);
    let nl_width: f32 = fwidth(dot(n_geom, frame.key_dir.xyz));
    let nv_width: f32 = fwidth(dot(n_geom, view_vec(in.world_pos)));

    if (mode == 2u) {
        return vec4<f32>(to_target_display(n_raw * 0.5 + vec3<f32>(0.5)), 1.0);
    }
    if (mode == 3u) {
        let d: f32 = dot(in.world_pos - frame.camera_pos.xyz, frame.camera_fwd.xyz);
        let span: f32 = max(frame.depth_range.y - frame.depth_range.x, 0.0001);
        let t: f32 = 1.0 - clamp((d - frame.depth_range.x) / span, 0.0, 1.0);
        return vec4<f32>(to_target_display(vec3<f32>(t)), 1.0);
    }
    if (mode == 4u) {
        return vec4<f32>(to_target_display(id_color(draw.ids.x, in.region)), 1.0);
    }
    if (mode == 6u) {
        return vec4<f32>(to_target_display(in.weight_color), 1.0);
    }
    if (mode == 7u) {
        return vec4<f32>(to_target_display(vec3<f32>(0.0)), 1.0);
    }
    if (mode == 8u) {
        return vec4<f32>(to_target_display(tissue_color(in.tissue)), 1.0);
    }
    if (mode == 9u) {
        return vec4<f32>(to_target_display(zone_color(in.zone)), 1.0);
    }
    if (mode == 11u) {
        return vec4<f32>(to_target_display(unpack_rgb(in.part)), 1.0);
    }
    if (mode == 12u) {
        // Linear: |t| = 1 at a radius of curvature of pool.y (a few centimetres on a creature), so broad
        // forms read pale and tight bends and creases saturate.
        let k: f32 = clamp(mean_curvature(in.world_pos, n_geom) * frame.pool.y, -1.0, 1.0);
        return vec4<f32>(to_target_display(diverging(k)), 1.0);
    }
    if (mode == 13u) {
        // Zebra lines: stripes of the height of the reflected view ray (six periods over its range).
        let r: vec3<f32> = reflect(-view_vec(in.world_pos), n_geom);
        let phase: f32 = r.y * 6.0;
        let w: f32 = max(fwidth(phase), 0.0001);
        let stripe: f32 = smoothstep(0.5 - w, 0.5 + w, abs(fract(phase) - 0.5) * 2.0);
        return vec4<f32>(to_target_display(mix(vec3<f32>(0.04), vec3<f32>(0.96), stripe)), 1.0);
    }
    if (mode == 14u) {
        // One normal per triangle from the screen-space position derivatives, lit by two fixed lights.
        let nf: vec3<f32> = normalize(cross(dpdx(in.world_pos), dpdy(in.world_pos)) + vec3<f32>(0.0, 1.0e-12, 0.0));
        let nv: vec3<f32> = select(-nf, nf, dot(nf, view_vec(in.world_pos)) >= 0.0);
        let l1: vec3<f32> = normalize(vec3<f32>(0.5, 0.8, 0.6));
        let l2: vec3<f32> = normalize(vec3<f32>(-0.6, 0.2, -0.5));
        let c: f32 = 0.18 + 0.62 * max(dot(nv, l1), 0.0) + 0.20 * max(dot(nv, l2), 0.0);
        return vec4<f32>(to_target_display(vec3<f32>(c)), 1.0);
    }
    if (mode == 15u) {
        // The vertex carries its ramp colour in uv.x, uv.y and tangent.w (interpolated smoothly); light it
        // lightly with the two fixed lights of the planes pass so the form stays readable.
        let l1: vec3<f32> = normalize(vec3<f32>(0.5, 0.8, 0.6));
        let l2: vec3<f32> = normalize(vec3<f32>(-0.6, 0.2, -0.5));
        let shade: f32 = 0.62 + 0.30 * max(dot(n_geom, l1), 0.0) + 0.14 * max(dot(n_geom, l2), 0.0);
        let rgb: vec3<f32> = vec3<f32>(in.uv.x, in.uv.y, in.world_tangent.w);
        return vec4<f32>(to_target_display(clamp(rgb * shade, vec3<f32>(0.0), vec3<f32>(1.0))), 1.0);
    }
    if (mode == 10u) {
        return vec4<f32>(to_target_linear(vec3<f32>(0.35, 0.40, 0.50)), 0.12);
    }
    if (mode == 1u) {
        return vec4<f32>(to_target_linear(base_s.rgb), 1.0);
    }

    // Beauty (0) and Skeleton (5). Tangent frame from the skinned normal and tangent; the
    // bitangent follows the glTF convention cross(n, t) * w.
    var t: vec3<f32> = in.world_tangent.xyz;
    t = t - n_geom * dot(n_geom, t);
    if (dot(t, t) < 0.000001) {
        t = cross(n_geom, select(vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(0.0, 1.0, 0.0), abs(n_geom.x) > 0.9));
    }
    t = safe_normalize(t);
    let handed: f32 = select(-1.0, 1.0, in.world_tangent.w >= 0.0);
    let b: vec3<f32> = cross(n_geom, t) * handed;
    let nm: vec3<f32> = nrm_s.xyz * 2.0 - vec3<f32>(1.0);
    var n: vec3<f32> = safe_normalize(t * nm.x + b * nm.y + n_geom * max(nm.z, 0.05));
    if (in.tissue == 8u) {
        // Eyes are smooth and wet: the normal map does not apply.
        n = n_geom;
    }

    let roughness: f32 = clamp(mr_s.g, 0.04, 1.0);
    let sh: f32 = shadow_factor(in.world_pos, n_geom, 0.75);
    var col: vec3<f32> = shade_creature(base_f.rgb, roughness, n, n_geom, in.world_pos, sh, in.tissue, nl_width, nv_width);
    col = filmic(col);
    if (in.tissue != 8u) {
        // Light coats land around 85 to 92 percent luminance instead of clipping; eyes may flare.
        col = soft_cap(col, 0.86);
    }
    let luma: f32 = dot(col, vec3<f32>(0.2126, 0.7152, 0.0722));
    col = mix(col, vec3<f32>(luma), frame.viewport.w);
    return vec4<f32>(to_target_linear(col), frame.viewport.z);
}

@vertex
fn vs_shadow(v: VIn) -> PosOut {
    let sm: mat4x4<f32> = skin_matrix(v.joints, v.weights);
    let wp: vec4<f32> = draw.model * (sm * vec4<f32>(v.position, 1.0));
    var out: PosOut;
    out.clip = frame.light_view_proj * wp;
    return out;
}

// ---------------------------------------------------------------- ground

fn grid_lines(p: vec2<f32>, spacing: f32) -> f32 {
    let c: vec2<f32> = p / spacing;
    let w: vec2<f32> = max(fwidth(c), vec2<f32>(0.00001));
    let g: vec2<f32> = abs(fract(c - vec2<f32>(0.5)) - vec2<f32>(0.5)) / w;
    let nearest: f32 = min(g.x, g.y);
    let amount: f32 = 1.0 - clamp(nearest, 0.0, 1.0);
    let fade: f32 = 1.0 - clamp((max(w.x, w.y) - 0.15) / 0.25, 0.0, 1.0);
    return amount * fade;
}

@vertex
fn vs_ground(@builtin(vertex_index) vi: u32) -> GroundOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(1.0, -1.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(-1.0, 1.0)
    );
    let c: vec2<f32> = corners[vi];
    let wp: vec3<f32> = vec3<f32>(frame.ground.x + c.x * frame.ground.z, 0.0, frame.ground.y + c.y * frame.ground.z);
    var out: GroundOut;
    out.clip = frame.view_proj * vec4<f32>(wp, 1.0);
    out.world_pos = wp;
    return out;
}

@fragment
fn fs_ground(in: GroundOut) -> @location(0) vec4<f32> {
    // Derivative-based grid first: it needs uniform control flow.
    let p: vec2<f32> = in.world_pos.xz;
    let fine: f32 = grid_lines(p, 0.1);
    let heavy: f32 = grid_lines(p, 1.0);
    let n: vec3<f32> = vec3<f32>(0.0, 1.0, 0.0);
    // Soft shadows: a wide kernel over the key shadow map.
    let sh: f32 = shadow_factor(in.world_pos, n, 2.2);

    // The floor is a shadow catcher: it is the background gradient itself (so it melts into it
    // without a horizon), darkened by a soft cast shadow and the contact shadows under the body and
    // the feet. The shadow is a cool, slightly purple grey, as in a painted backdrop.
    let t: f32 = clamp(in.clip.y / max(frame.viewport.y, 1.0), 0.0, 1.0);
    let bg: vec3<f32> = mix(frame.bg_top.rgb, frame.bg_bottom.rgb, t);
    let cast_shadow: f32 = mix(1.0, sh, 0.65);
    let lit_amount: f32 = clamp(cast_shadow * contact_occlusion(in.world_pos), 0.0, 1.0);
    var col: vec3<f32> = bg * mix(vec3<f32>(0.50, 0.50, 0.60), vec3<f32>(1.0), lit_amount);
    let line_amount: f32 = clamp(max(fine * 0.35, heavy * 0.85), 0.0, 1.0) * frame.ground.w;
    col = mix(col, col * 0.45, line_amount);
    return vec4<f32>(to_target_linear(col), 1.0);
}

// ---------------------------------------------------------------- debug volumes

@vertex
fn vs_volume(v: VolIn) -> VolOut {
    let wp: vec3<f32> = v.center.xyz + v.m0.xyz * v.unit.x + v.m1.xyz * v.unit.y + v.m2.xyz * v.unit.z;
    let wn: vec3<f32> = v.n0.xyz * v.unit.x + v.n1.xyz * v.unit.y + v.n2.xyz * v.unit.z;
    var out: VolOut;
    out.clip = frame.view_proj * vec4<f32>(wp, 1.0);
    out.world_pos = wp;
    out.world_normal = wn;
    out.color = v.color;
    return out;
}

// Only the side facing the camera contributes (back faces get zero alpha), so a translucent
// volume is one lit layer and the CPU's back-to-front order decides what lies over what.
@fragment
fn fs_volume(in: VolOut) -> @location(0) vec4<f32> {
    let n: vec3<f32> = safe_normalize(in.world_normal);
    let v: vec3<f32> = view_vec(in.world_pos);
    let facing: f32 = select(0.0, 1.0, dot(n, v) > 0.0);
    let albedo: vec3<f32> = srgb_to_linear(clamp(in.color.rgb, vec3<f32>(0.0), vec3<f32>(1.0)));
    var col: vec3<f32> = shade(albedo, 0.5, 0.0, n, in.world_pos, 1.0) + albedo * 0.12;
    col = aces(col);
    return vec4<f32>(to_target_linear(col), in.color.a * facing);
}

// ---------------------------------------------------------------- outline

struct OutlineOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

// Inverted hull: the same skinned surface, drawn as back faces only (the pipeline culls front faces),
// pushed out along the normal by a screen-space-constant width and slightly away from the camera.
// Eye vertices (tissue 8) are moved outside the clip volume: parts get no outline.
@vertex
fn vs_outline(v: VIn) -> OutlineOut {
    let sm: mat4x4<f32> = skin_matrix(v.joints, v.weights);
    let p_model: vec4<f32> = sm * vec4<f32>(v.position, 1.0);
    let n_model: vec3<f32> = (sm * vec4<f32>(v.normal, 0.0)).xyz;
    let wp: vec4<f32> = draw.model * p_model;
    let wn: vec3<f32> = safe_normalize((draw.normal_mat * vec4<f32>(n_model, 0.0)).xyz);
    let clip: vec4<f32> = frame.view_proj * wp;
    // Direction of the normal on screen, measured in pixels so it is right for any aspect ratio.
    let n_px: vec2<f32> = (frame.view_proj * vec4<f32>(wn, 0.0)).xy * frame.viewport.xy;
    var dir: vec2<f32> = vec2<f32>(0.0);
    let n_len: f32 = length(n_px);
    if (n_len > 0.00001) {
        dir = n_px / n_len;
    }
    // Extrusion is a fixed number of pixels. It fades out where the normal points at the camera
    // (no silhouette there, and the screen direction is unstable), so thin parts and creases do not
    // sprout spikes.
    let facing: f32 = dot(wn, view_vec(wp.xyz));
    let side: f32 = sqrt(max(1.0 - facing * facing, 0.0));
    let reach: f32 = smoothstep(0.1, 0.5, side);
    let px: f32 = clamp(frame.outline.x, 0.0, 12.0) * frame.viewport.y / 1080.0;
    let offset: vec2<f32> = dir * (2.0 * px * reach) / max(frame.viewport.xy, vec2<f32>(1.0));
    var out: OutlineOut;
    out.clip = vec4<f32>(clip.xy + offset * clip.w, clip.z + 0.0005 * clip.w, clip.w);
    if (v.tissue == 8u) {
        out.clip = vec4<f32>(2.0, 2.0, 2.0, 1.0);
    }
    out.uv = v.uv;
    return out;
}

// The line is the albedo texture, made a little more saturated and multiplied by outline.darken:
// a dark tint of the local colour, never black and never light.
@fragment
fn fs_outline(in: OutlineOut) -> @location(0) vec4<f32> {
    let a: vec3<f32> = textureSample(base_tex, mat_sampler, in.uv).rgb;
    let c: vec3<f32> = clamp(saturate_colour(a, 1.25) * clamp(frame.outline.y, 0.0, 1.0), vec3<f32>(0.0), vec3<f32>(0.5));
    return vec4<f32>(to_target_linear(c), frame.viewport.z);
}

// ---------------------------------------------------------------- debug lines

// Pulls lines slightly towards the camera so they sit on their own surface.
fn bias_clip(c: vec4<f32>) -> vec4<f32> {
    return vec4<f32>(c.x, c.y, c.z - 0.0004 * c.w, c.w);
}

@vertex
fn vs_wire(v: VIn) -> PosOut {
    let sm: mat4x4<f32> = skin_matrix(v.joints, v.weights);
    let wp: vec4<f32> = draw.model * (sm * vec4<f32>(v.position, 1.0));
    var out: PosOut;
    out.clip = bias_clip(frame.view_proj * wp);
    return out;
}

@fragment
fn fs_wire() -> @location(0) vec4<f32> {
    return vec4<f32>(to_target_display(vec3<f32>(0.04, 0.05, 0.07)), 0.9);
}

@vertex
fn vs_normal_line(v: VIn) -> PosOut {
    let sm: mat4x4<f32> = skin_matrix(v.joints, v.weights);
    let p_model: vec4<f32> = sm * vec4<f32>(v.position, 1.0);
    let n_model: vec3<f32> = (sm * vec4<f32>(v.normal, 0.0)).xyz;
    let wp: vec4<f32> = draw.model * p_model;
    let wn: vec3<f32> = safe_normalize((draw.normal_mat * vec4<f32>(n_model, 0.0)).xyz);
    var p: vec3<f32> = wp.xyz;
    if ((v.region >> 16u) != 0u) {
        p = p + wn * 0.02;
    }
    var out: PosOut;
    out.clip = bias_clip(frame.view_proj * vec4<f32>(p, 1.0));
    return out;
}

@fragment
fn fs_normal_line() -> @location(0) vec4<f32> {
    return vec4<f32>(to_target_display(vec3<f32>(0.1, 0.85, 0.95)), 1.0);
}

// ---------------------------------------------------------------- fur
//
// Shell fur. The furred triangles are drawn once per shell (instance i is shell i + 1 of
// draw.fur.w). Each shell vertex moves out along a strand direction that starts at the skinned
// normal and bends, more with every shell, toward the comb direction: the surface flow blended
// toward gravity by the fur map droop (B), kept in the tangent plane. So strands curve and follow
// skinning and morphs exactly like the surface. The displacement is shell height times the fur
// length at the vertex (fur map R times draw.fur.x metres).
//
// Which shell pixels are hair is decided by a strand pattern laid over the UV layout at a constant
// spacing on the surface (draw.fur.y strand cells per UV unit): two jittered grids of round
// strands, each strand with its own length (60 to 100 percent of the local fur), thinning to a
// point at its tip, so strands are continuous from shell to shell and tapered. Strands lean toward
// the centre of their clump (cells 3.5 strands across) as they rise, by the fur map clump (A).
// Strand coverage becomes MSAA sample-mask bits (frame.fur.x samples), so thin strands antialias
// without blending and every shell writes depth: the coat occludes itself. Nothing depends on time.

struct FurOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) world_normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) strand_dir: vec3<f32>,
    // x shell height (0 root, 1 tip), y fur-map length share at the vertex.
    @location(4) shell: vec2<f32>,
}

struct FurFragOut {
    @location(0) color: vec4<f32>,
    @builtin(sample_mask) mask: u32,
}

fn hash_u32(x: u32) -> u32 {
    var h: u32 = x * 747796405u + 2891336453u;
    h = ((h >> ((h >> 28u) + 4u)) ^ h) * 277803737u;
    return (h >> 22u) ^ h;
}

// Four uniform values in 0..1 for the integer cell `c`.
fn cell_hash(c: vec2<f32>, salt: u32) -> vec4<f32> {
    let ix: u32 = bitcast<u32>(i32(c.x));
    let iy: u32 = bitcast<u32>(i32(c.y));
    let a: u32 = hash_u32(ix ^ hash_u32(iy ^ salt));
    let b: u32 = hash_u32(a ^ 0x68E31DA4u);
    let d: u32 = hash_u32(b ^ 0xB5297A4Du);
    let e: u32 = hash_u32(d ^ 0x1B56C4E9u);
    return vec4<f32>(f32(a & 0xFFFFu), f32(b & 0xFFFFu), f32(d & 0xFFFFu), f32(e & 0xFFFFu)) / 65535.0;
}

// A shell vertex at height `h`. `push` moves the clip-space position away from the key light by
// that many fur lengths (the shadow pass), so the coat shadows the floor and other parts of the
// body but not the surface right under it.
fn fur_vertex(v: VIn, h: f32, to_clip: mat4x4<f32>, push: f32) -> FurOut {
    let sm: mat4x4<f32> = skin_matrix(v.joints, v.weights);
    let p_model: vec4<f32> = sm * vec4<f32>(v.position, 1.0);
    let n_model: vec3<f32> = (sm * vec4<f32>(v.normal, 0.0)).xyz;
    let f_model: vec3<f32> = (sm * vec4<f32>(v.flow, 0.0)).xyz;
    let wp: vec4<f32> = draw.model * p_model;
    let wn: vec3<f32> = safe_normalize((draw.normal_mat * vec4<f32>(n_model, 0.0)).xyz);
    let wf_raw: vec3<f32> = (draw.model * vec4<f32>(f_model, 0.0)).xyz;
    var wf: vec3<f32> = vec3<f32>(0.0);
    let wf_len: f32 = length(wf_raw);
    if (wf_len > 0.000001) {
        wf = wf_raw / wf_len;
    }
    let fur_s: vec4<f32> = textureSampleLevel(fur_tex, mat_sampler, v.uv, 0.0);
    let len: f32 = fur_s.r * draw.fur.x;
    let droop: f32 = fur_s.b;
    // Comb direction: the flow blended toward gravity by the droop, in the tangent plane.
    var comb: vec3<f32> = mix(wf, vec3<f32>(0.0, -1.0, 0.0), droop);
    comb = comb - wn * dot(comb, wn);
    let comb_len: f32 = length(comb);
    var comb_dir: vec3<f32> = vec3<f32>(0.0);
    if (comb_len > 0.0001) {
        comb_dir = comb / comb_len;
    }
    // Strands leave the skin along the normal and bend toward the comb as they rise.
    let lean: f32 = (0.5 + 1.6 * droop) * h * smoothstep(0.0, 0.15, comb_len);
    let dir: vec3<f32> = safe_normalize(wn + comb_dir * lean);
    let p: vec3<f32> = wp.xyz + dir * (len * h);
    let p_clip: vec3<f32> = p - frame.key_dir.xyz * (len * push);
    var out: FurOut;
    out.clip = to_clip * vec4<f32>(p_clip, 1.0);
    out.world_pos = p;
    out.world_normal = wn;
    out.uv = v.uv;
    out.strand_dir = dir;
    out.shell = vec2<f32>(h, fur_s.r);
    return out;
}

@vertex
fn vs_fur(v: VIn, @builtin(instance_index) shell_index: u32) -> FurOut {
    let count: f32 = max(draw.fur.w, 1.0);
    return fur_vertex(v, (f32(shell_index) + 1.0) / count, frame.view_proj, 0.0);
}

// The shadow pass draws max(floor(shells / 4), 2) shells (fur_shadow_shells in resources.rs).
@vertex
fn vs_fur_shadow(v: VIn, @builtin(instance_index) shell_index: u32) -> FurOut {
    let count: f32 = max(floor(draw.fur.w / 4.0), 2.0);
    return fur_vertex(v, (f32(shell_index) + 1.0) / count, frame.light_view_proj, 1.2);
}

// Coverage 0..1 of one jittered grid of strands at root-space point `r` (in strand cells) and
// height `h`. `reach` is how far up the local fur goes (1 the full length of this shell vertices),
// `k` the clump convergence, `aa` the filter width in strand cells.
fn strand_layer(r: vec2<f32>, offset: vec2<f32>, salt: u32, h: f32, reach: f32, density: f32, aa: f32, k: f32) -> f32 {
    let q: vec2<f32> = r + offset;
    let cell: vec2<f32> = floor(q);
    let f: vec2<f32> = q - cell;
    let rnd: vec4<f32> = cell_hash(cell, salt);
    let centre: vec2<f32> = vec2<f32>(0.5) + (rnd.xy - vec2<f32>(0.5)) * 0.24;
    let d: f32 = length(f - centre);
    let strand_len: f32 = reach * mix(0.6, 1.0, rnd.z);
    let t: f32 = h / max(strand_len, 0.0001);
    // Near the skin the coat is closed (every cell grows a strand); higher up the density thins it.
    let keep: f32 = mix(1.0, density, smoothstep(0.1, 0.3, h));
    let present: f32 = step(rnd.w, keep) * step(t, 1.0);
    let root_radius: f32 = mix(0.62, 0.36, smoothstep(0.0, 0.3, h));
    let radius: f32 = root_radius * pow(max(1.0 - t, 0.0), 0.6) / max(1.0 - k, 0.2);
    let cov: f32 = 1.0 - smoothstep(radius - aa, radius + aa, d);
    return cov * present;
}

// Strand coverage of a shell point. Needs uniform control flow (derivatives).
fn strand_coverage(uv: vec2<f32>, h: f32, fur_s: vec4<f32>, len_v: f32) -> f32 {
    let q: vec2<f32> = uv * draw.fur.y;
    let clump_cells: f32 = 3.5;
    let ci: vec2<f32> = floor(q / clump_cells);
    let ch: vec4<f32> = cell_hash(ci, 7u);
    let centre: vec2<f32> = (ci + vec2<f32>(0.5) + (ch.xy - vec2<f32>(0.5)) * 0.4) * clump_cells;
    // Strands converge on the centre of their clump as they rise.
    let k: f32 = clamp(fur_s.a * 0.75 * h, 0.0, 0.7);
    let r: vec2<f32> = (q - centre * k) / (1.0 - k);
    let aa: f32 = clamp(0.6 * length(fwidth(r)), 0.02, 0.5);
    // The texel length relative to the vertex length that placed this shell: fur ends where the
    // map says so, not at the corners of the triangle.
    let reach: f32 = clamp(fur_s.r / max(len_v, 0.0001), 0.0, 1.0);
    let a: f32 = strand_layer(r, vec2<f32>(0.0, 0.0), 11u, h, reach, fur_s.g, aa, k);
    let b: f32 = strand_layer(r, vec2<f32>(0.5, 0.27), 23u, h, reach, fur_s.g, aa, k);
    let present: f32 = step(0.004, fur_s.r) * step(0.004, len_v);
    return max(a, b) * present;
}

@fragment
fn fs_fur(in: FurOut) -> FurFragOut {
    // Texture reads and the strand pattern derivatives first: they need uniform control flow.
    let base_s: vec4<f32> = textureSample(base_tex, mat_sampler, in.uv);
    let fur_s: vec4<f32> = textureSample(fur_tex, mat_sampler, in.uv);
    let h: f32 = in.shell.x;
    let cov: f32 = strand_coverage(in.uv, h, fur_s, in.shell.y);
    let samples: u32 = clamp(u32(frame.fur.x), 1u, 8u);
    let bits_on: u32 = min(u32(round(clamp(cov, 0.0, 1.0) * f32(samples))), samples);
    if (bits_on == 0u) {
        discard;
    }
    // Partial coverage takes a pixel- and shell-dependent rotation of the sample bits, so shells
    // over one another fill different samples.
    let full: u32 = (1u << samples) - 1u;
    let bits: u32 = (1u << bits_on) - 1u;
    let px: vec2<u32> = vec2<u32>(in.clip.xy);
    let rot: u32 = hash_u32(px.x * 1973u + px.y * 9277u + u32(h * 97.0)) % samples;
    var out: FurFragOut;
    out.mask = ((bits << rot) | (bits >> ((samples - rot) % samples))) & full;

    if (frame.mode.x == 7u) {
        out.color = vec4<f32>(to_target_display(vec3<f32>(0.0)), 1.0);
        return out;
    }

    // Strand colour: the albedo, darker deep in the coat (more so where it is dense), lighter and a
    // little more saturated toward the tips.
    let n_s: vec3<f32> = safe_normalize(in.world_normal);
    let depth_dark: f32 = mix(1.0 - 0.35 * fur_s.g, 1.0, smoothstep(0.0, 0.9, h));
    let tip: f32 = draw.fur.z * smoothstep(0.35, 1.0, h);
    let lighter: vec3<f32> = min(saturate_colour(base_s.rgb, 1.12) * 1.3 + vec3<f32>(0.03), vec3<f32>(1.0));
    let albedo: vec3<f32> = mix(base_s.rgb, lighter, tip) * depth_dark;
    let sh: f32 = shadow_factor(in.world_pos, n_s, 0.75);
    // The ramp reads the surface normal under the strand, so the light and shadow bands of the
    // coat follow the form exactly as on the bare surface.
    var col: vec3<f32> = shade_creature(albedo, 1.0, n_s, n_s, in.world_pos, sh, 0u, 0.0, 0.0);
    // A soft anisotropic sheen along the strands (Kajiya-Kay), kept faint: the coat stays matte.
    let t_dir: vec3<f32> = safe_normalize(in.strand_dir);
    let hk: vec3<f32> = safe_normalize(frame.key_dir.xyz + view_vec(in.world_pos));
    let th: f32 = dot(t_dir, hk);
    let sheen: f32 = pow(sqrt(max(1.0 - th * th, 0.0)), 60.0) * 0.05 * h;
    col = col + frame.key_color.rgb * (sheen * sh * step(0.0001, frame.key_dir.w));
    col = filmic(col);
    col = soft_cap(col, 0.86);
    let luma: f32 = dot(col, vec3<f32>(0.2126, 0.7152, 0.0722));
    col = mix(col, vec3<f32>(luma), frame.viewport.w);
    out.color = vec4<f32>(to_target_linear(col), 1.0);
    return out;
}

// Shadow shells keep the outer silhouette of the strands: half-covered points cast, the rest not.
@fragment
fn fs_fur_shadow(in: FurOut) {
    let fur_s: vec4<f32> = textureSample(fur_tex, mat_sampler, in.uv);
    let cov: f32 = strand_coverage(in.uv, in.shell.x, fur_s, in.shell.y);
    if (cov < 0.5) {
        discard;
    }
}
