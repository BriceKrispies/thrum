// Thrum scene shader: skinned creatures, props, ground, background and shell fur.
// Hot-reloadable: edit and save; an invalid edit is rejected and the previous
// pipeline keeps running.
//
// Bind groups
//   group 0  frame: globals (0), shadow map (1) and its comparison sampler (2)
//   group 1  per draw: joints (0), creature uniform (1), base colour (2, sRGB), metallic-roughness
//            (3, G roughness, B metallic), tangent-space normal (4), fur map (5, R length share,
//            G density, B droop, A clumping; read in the vertex and fragment stages), material
//            sampler (6, repeat, trilinear, anisotropic; read in the vertex and fragment stages)
//
// Textured creatures (cu.tex.x = 1) take albedo, roughness and metallic from the textures and,
// with a normal map (cu.tex.y = 1), shade with the mapped normal through the skinned tangent frame.
// Untextured creatures are shaded exactly as before. Fur (cu.tex.z = 1) draws shells: fur shells
// are drawn in the Lit and Silhouette modes, and a few alpha-tested shells go into the shadow map.

struct Globals {
    view_proj: mat4x4f,
    light_vp: mat4x4f,
    inv_view_proj: mat4x4f,
    camera_pos: vec4f,
    light_dir: vec4f,      // xyz: direction towards the light
    light_color: vec4f,    // rgb * intensity
    sky: vec4f,            // ambient from above
    ground_amb: vec4f,     // ambient from below
    bg_top: vec4f,
    bg_bottom: vec4f,
    ground_color: vec4f,
    params: vec4f,         // x time, y mode, z exposure, w shadow strength
    viewport: vec4f,       // w, h, 1/w, 1/h
};

struct CreatureU {
    eye_gaze: array<vec4f, 4>,   // xyz gaze in socket frame, w pupil scale
    eye_lids: array<vec4f, 4>,   // x upper closure, y lower closure, z iris angle, w pupil fraction
    sclera: vec4f,
    iris: vec4f,
    pupil: vec4f,
    lid_color: vec4f,
    counts: vec4f,               // x decal count, y flat tint amount
    decal_a: array<vec4f, 24>,   // xyz start, w radius
    decal_b: array<vec4f, 24>,   // xyz end
    decal_color: array<vec4f, 24>,
    tex: vec4f,                  // x textured, y normal map present, z fur present
    fur: vec4f,                  // x max length (m), y strand cells per UV unit, z tip lightening, w shells
};

@group(0) @binding(0) var<uniform> g: Globals;
@group(0) @binding(1) var shadow_tex: texture_depth_2d;
@group(0) @binding(2) var shadow_smp: sampler_comparison;
@group(1) @binding(0) var<uniform> joints: array<mat4x4f, 128>;
@group(1) @binding(1) var<uniform> cu: CreatureU;
@group(1) @binding(2) var base_tex: texture_2d<f32>;
@group(1) @binding(3) var mr_tex: texture_2d<f32>;
@group(1) @binding(4) var normal_tex: texture_2d<f32>;
@group(1) @binding(5) var fur_tex: texture_2d<f32>;
@group(1) @binding(6) var mat_smp: sampler;

// Fur sample count of the colour target (the scene pass is 4x MSAA; see renderer.rs SAMPLES).
const FUR_SAMPLES: u32 = 4u;

const MODE_LIT: f32 = 0.0;
const MODE_ALBEDO: f32 = 1.0;
const MODE_NORMALS: f32 = 2.0;
const MODE_PARTS: f32 = 3.0;
const MODE_WEIGHTS: f32 = 4.0;
const MODE_SILHOUETTE: f32 = 5.0;
const MODE_CLAY: f32 = 6.0;
const MODE_FUR_HEIGHT: f32 = 7.0;
const MODE_FUR_MAP: f32 = 8.0;
// Artistic styles (>= MODE_STYLE_FIRST): the coat is one smooth sculpted hull instead of strands.
const MODE_PLUSH: f32 = 9.0;
const MODE_TOON: f32 = 10.0;
const MODE_PAINTERLY: f32 = 11.0;
const MODE_STYLE_FIRST: f32 = 9.0;
// The mode a creature is drawn in: the scene mode, or in the lit view the creature's own style
// (cu.tex.w, set per creature).
fn eff_mode() -> f32 {
    if (g.params.y == MODE_LIT && cu.tex.w >= MODE_STYLE_FIRST) {
        return cu.tex.w;
    }
    return g.params.y;
}

// Height of the sculpted coat hull, as a share of the local fur length.
const COAT_HULL: f32 = 0.7;

struct VIn {
    @location(0) pos: vec3f,
    @location(1) normal: vec3f,
    @location(2) color: vec4f,
    @location(3) weights: vec4f,
    @location(4) aux: vec4f,
    @location(5) joints: vec4u,
    @location(6) kind: u32,
    @location(7) uv: vec2f,
    @location(8) tangent: vec4f,
};

struct VOut {
    @builtin(position) clip: vec4f,
    @location(0) world: vec3f,
    @location(1) normal: vec3f,
    @location(2) color: vec4f,
    @location(3) rest: vec3f,
    @location(4) aux: vec4f,
    @location(5) @interpolate(flat) kind: u32,
    @location(6) debug: vec3f,
    @location(7) tangent: vec4f,   // world tangent xyz, handedness w
    @location(8) uv: vec2f,
};

fn hash3(n: u32) -> vec3f {
    var x = n * 747796405u + 2891336453u;
    x = ((x >> ((x >> 28u) + 4u)) ^ x) * 277803737u;
    x = (x >> 22u) ^ x;
    return vec3f(f32(x & 255u), f32((x >> 8u) & 255u), f32((x >> 16u) & 255u)) / 255.0 * 0.75 + 0.2;
}

fn safe_normalize(v: vec3f) -> vec3f {
    let l = length(v);
    if (l < 0.00000001) {
        return vec3f(0.0, 1.0, 0.0);
    }
    return v / l;
}

// Scales colour saturation about its luminance (k = 1 leaves it unchanged).
fn saturate_colour(c: vec3f, k: f32) -> vec3f {
    let l = dot(c, vec3f(0.2126, 0.7152, 0.0722));
    return max(mix(vec3f(l), c, k), vec3f(0.0));
}

fn skin(v: VIn) -> mat4x4f {
    return joints[v.joints.x] * v.weights.x + joints[v.joints.y] * v.weights.y
         + joints[v.joints.z] * v.weights.z + joints[v.joints.w] * v.weights.w;
}

@vertex
fn vs_main(v: VIn) -> VOut {
    let m = skin(v);
    var pos = v.pos;
    let ps1 = g.params.y == MODE_LIT && look() == LOOK_PS1;
    if (ps1) {
        // Fewer corners: those close together fall onto one, and the triangles between them vanish.
        pos = round(pos / PS1_CORNER) * PS1_CORNER;
    }
    if (g.params.y == MODE_LIT && look() == LOOK_CLAY) {
        // Handled afresh for every picture, so never quite the same twice.
        let j = hash22(v.pos.xy * 71.0 + v.pos.zz * 37.0 + floor(g.params.x * 8.0) * 1.7) - 0.5;
        pos += v.normal * j.x * 0.004;
    }
    let world = m * vec4f(pos, 1.0);
    var o: VOut;
    o.clip = g.view_proj * world;
    if (ps1) {
        o.clip = ps1_snap(o.clip);
    }
    o.world = world.xyz;
    o.normal = (m * vec4f(v.normal, 0.0)).xyz;
    o.color = v.color;
    o.rest = v.pos;
    o.aux = v.aux;
    o.kind = v.kind;
    o.tangent = vec4f((m * vec4f(v.tangent.xyz, 0.0)).xyz, v.tangent.w);
    o.uv = v.uv;
    if (g.params.y == MODE_WEIGHTS) {
        o.debug = hash3(v.joints.x) * v.weights.x + hash3(v.joints.y) * v.weights.y
                + hash3(v.joints.z) * v.weights.z + hash3(v.joints.w) * v.weights.w;
    } else {
        o.debug = hash3(v.kind >> 8u);
    }
    if (ps1) {
        // These two are free in this look: texture coordinates times w (and w), and the light.
        o.tangent = vec4f(vec3f(v.uv, 1.0) * o.clip.w, 0.0);
        o.debug = ps1_light(normalize(o.normal));
    }
    return o;
}

@vertex
fn vs_shadow(v: VIn) -> @builtin(position) vec4f {
    return g.light_vp * (skin(v) * vec4f(v.pos, 1.0));
}

fn shadow(world: vec3f, n: vec3f) -> f32 {
    let p = g.light_vp * vec4f(world + n * 0.004, 1.0);
    let uv = vec2f(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0 || p.z > 1.0) {
        return 1.0;
    }
    let texel = 1.0 / 2048.0;
    var s = 0.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            s += textureSampleCompareLevel(shadow_tex, shadow_smp, uv + vec2f(f32(x), f32(y)) * texel * 1.5, p.z - 0.0015 / max(g.ground_color.w, 1.0));
        }
    }
    return mix(1.0, s / 9.0, g.params.w);
}

fn seg_dist(p: vec3f, a: vec3f, b: vec3f) -> f32 {
    let ab = b - a;
    let t = clamp(dot(p - a, ab) / max(dot(ab, ab), 1e-9), 0.0, 1.0);
    return length(p - a - ab * t);
}

struct Surface {
    albedo: vec3f,
    rough: f32,
    spec: f32,
    sheen: f32,
    extra: vec3f,   // emissive-like additive term (eye catchlight)
    metal: f32,     // 0 dielectric, 1 metal: tints the specular and removes the diffuse
};

fn eye_surface(aux: vec4f, n: vec3f) -> Surface {
    let i = u32(aux.w + 0.5);
    let dir = normalize(aux.xyz);
    let gaze = normalize(cu.eye_gaze[i].xyz);
    let lids = cu.eye_lids[i];
    let ang = acos(clamp(dot(dir, gaze), -1.0, 1.0));
    let iris_r = lids.z;
    let pupil_r = iris_r * lids.w * cu.eye_gaze[i].w;
    var s: Surface;
    s.rough = 0.08;
    s.spec = 1.0;
    s.sheen = 0.0;
    s.extra = vec3f(0.0);
    s.metal = 0.0;
    // Sclera with a soft shade towards the rim.
    var col = cu.sclera.rgb * mix(1.0, 0.72, smoothstep(0.5, 1.5, ang));
    // Iris: radial gradient, darker limbal ring.
    let t = ang / max(iris_r, 1e-4);
    let iris_col = cu.iris.rgb * mix(1.25, 0.55, smoothstep(0.35, 1.0, t)) ;
    col = mix(col, iris_col, 1.0 - smoothstep(iris_r * 0.94, iris_r * 1.03, ang));
    col = mix(col, cu.iris.rgb * 0.18, (1.0 - smoothstep(0.0, iris_r * 0.09, abs(ang - iris_r))) * 0.8);
    col = mix(col, cu.pupil.rgb, 1.0 - smoothstep(pupil_r * 0.92, pupil_r * 1.06, ang));
    // Fixed catchlights keep the eye reading as wet and alive at any light angle.
    let c1 = normalize(gaze + vec3f(-0.28, 0.34, 0.0));
    let c2 = normalize(gaze + vec3f(0.2, -0.2, 0.0));
    let h1 = 1.0 - smoothstep(0.10, 0.135, acos(clamp(dot(dir, c1), -1.0, 1.0)));
    let h2 = 1.0 - smoothstep(0.04, 0.06, acos(clamp(dot(dir, c2), -1.0, 1.0)));
    s.extra = vec3f(1.0) * (h1 * 0.95 + h2 * 0.5);
    // Eyelids: elevation of the point above / below the socket's forward axis.
    let elev = atan2(dir.y, max(dir.z, 1e-4) + 0.0001);
    let upper = mix(1.45, -0.35, lids.x);
    let lower = mix(-1.45, 0.1, lids.y);
    let lid_edge = 0.05;
    let covered = max(smoothstep(upper - lid_edge, upper, elev), 1.0 - smoothstep(lower, lower + lid_edge, elev));
    let rim = max(1.0 - smoothstep(0.0, 0.11, abs(elev - upper + lid_edge)), 0.0) * 0.55;
    col = mix(col, cu.lid_color.rgb * 0.35, rim * (1.0 - covered));
    if (dir.z < 0.02) {
        // Back of the eyeball is always lid-coloured.
        col = cu.lid_color.rgb;
    }
    s.albedo = mix(col, cu.lid_color.rgb, covered);
    s.rough = mix(0.08, cu.lid_color.a, covered);
    s.spec = mix(1.0, 0.25, covered);
    s.extra = s.extra * (1.0 - covered);
    s.sheen = covered;
    return s;
}

fn shade(surf: Surface, world: vec3f, n_in: vec3f) -> vec3f {
    let n = normalize(n_in);
    let v = normalize(g.camera_pos.xyz - world);
    let l = normalize(g.light_dir.xyz);
    let h = normalize(l + v);
    let ndl_raw = dot(n, l);
    // Wrapped diffuse keeps the terminator soft, like light scattering in fur.
    let wrap = 0.35;
    let ndl = clamp((ndl_raw + wrap) / (1.0 + wrap), 0.0, 1.0);
    let sh = shadow(world, n);
    let amb = mix(g.ground_amb.rgb, g.sky.rgb, n.y * 0.5 + 0.5);
    // Cheap ambient occlusion from below: undersides near the ground get darker.
    let ao = mix(0.55, 1.0, clamp(n.y * 0.5 + 0.5 + world.y * 2.0, 0.0, 1.0));
    // Metals have no diffuse term; for dielectrics (metal == 0) this is the albedo itself.
    let diffuse = surf.albedo * (1.0 - surf.metal);
    var col = diffuse * (amb * ao + g.light_color.rgb * ndl * sh);
    // Warm terminator tint.
    let term = clamp(1.0 - abs(ndl_raw) * 3.0, 0.0, 1.0) * sh;
    col += diffuse * vec3f(0.10, 0.035, 0.02) * term * g.light_color.rgb * 0.35;
    // Specular (GGX-like lobe).
    let a = max(surf.rough * surf.rough, 0.003);
    let ndh = max(dot(n, h), 0.0);
    let d = a * a / (3.14159 * pow(ndh * ndh * (a * a - 1.0) + 1.0, 2.0));
    let fres_p = pow(1.0 - max(dot(h, v), 0.0), 5.0);
    var f = vec3f(0.04 + 0.96 * fres_p);
    if (surf.metal > 0.0) {
        let f0 = mix(vec3f(0.04), surf.albedo, surf.metal);
        f = f0 + (vec3f(1.0) - f0) * fres_p;
    }
    col += g.light_color.rgb * min(d, 40.0) * f * max(ndl_raw, 0.0) * sh * surf.spec;
    // Sheen / rim for a soft fuzzy read.
    let rim = pow(1.0 - max(dot(n, v), 0.0), 3.0);
    col += (g.sky.rgb * 0.9 + g.light_color.rgb * 0.12) * rim * 0.42 * surf.sheen * mix(0.5, 1.0, sh);
    return col + surf.extra * (g.light_color.rgb * 0.5 + g.sky.rgb);
}

// Shading normal from the tangent-space normal map, through the skinned tangent frame
// (glTF convention: bitangent = cross(n, t) * handedness).
fn tangent_normal(i: VOut, tn: vec4f) -> vec3f {
    let n = safe_normalize(i.normal);
    var t = i.tangent.xyz;
    t = t - n * dot(n, t);
    if (dot(t, t) < 0.000001) {
        t = cross(n, select(vec3f(1.0, 0.0, 0.0), vec3f(0.0, 1.0, 0.0), abs(n.x) > 0.9));
    }
    t = safe_normalize(t);
    let handed = select(-1.0, 1.0, i.tangent.w >= 0.0);
    let b = cross(n, t) * handed;
    let nm = tn.xyz * 2.0 - vec3f(1.0);
    return safe_normalize(t * nm.x + b * nm.y + n * max(nm.z, 0.05));
}

@fragment
fn fs_main(i: VOut) -> @location(0) vec4f {
    // Texture reads first: they need uniform control flow.
    let tex_base = textureSampleBias(base_tex, mat_smp, i.uv, look_bias());
    let tex_mr = textureSample(mr_tex, mat_smp, i.uv);
    let tex_nrm = textureSample(normal_tex, mat_smp, i.uv);
    let mode = eff_mode();
    if (mode == MODE_SILHOUETTE) {
        return vec4f(1.0, 1.0, 1.0, 1.0);
    }
    let textured = cu.tex.x > 0.5;
    var n_in = i.normal;
    if (cu.tex.y > 0.5) {
        n_in = tangent_normal(i, tex_nrm);
    }
    let kind = i.kind & 255u;
    var surf: Surface;
    surf.albedo = i.color.rgb;
    surf.rough = i.color.a;
    surf.spec = 0.35;
    surf.sheen = 1.0;
    surf.extra = vec3f(0.0);
    surf.metal = 0.0;
    if (textured) {
        // Textured surfaces: no decals and no procedural eyes.
        surf.albedo = tex_base.rgb;
        surf.rough = clamp(tex_mr.g, 0.04, 1.0);
        surf.metal = clamp(tex_mr.b, 0.0, 1.0);
        surf.spec = 1.0;
    } else if (kind == 0u) {
        let n = u32(cu.counts.x);
        for (var k = 0u; k < n; k++) {
            let d = seg_dist(i.rest, cu.decal_a[k].xyz, cu.decal_b[k].xyz);
            let r = cu.decal_a[k].w;
            let w = 1.0 - smoothstep(r * 0.72, r, d);
            surf.albedo = mix(surf.albedo, cu.decal_color[k].rgb, w * cu.decal_color[k].a);
        }
    } else if (kind == 1u) {
        surf = eye_surface(i.aux, i.normal);
    } else if (kind == 2u) {
        surf.spec = 1.0;
        surf.sheen = 0.2;
    } else if (kind == 3u) {
        // Props: plain matte, tinted per draw.
        surf.albedo = cu.lid_color.rgb;
        surf.rough = cu.lid_color.a;
        surf.spec = 0.2;
        surf.sheen = 0.25;
    }
    if (mode == MODE_ALBEDO) {
        return vec4f(surf.albedo, 1.0);
    }
    if (mode == MODE_NORMALS) {
        return vec4f(pow(normalize(n_in) * 0.5 + 0.5, vec3f(2.2)), 1.0);
    }
    if (mode == MODE_PARTS || mode == MODE_WEIGHTS) {
        let shade_f = 0.55 + 0.45 * max(dot(normalize(i.normal), normalize(g.light_dir.xyz)), 0.0);
        return vec4f(pow(i.debug, vec3f(2.2)) * shade_f, 1.0);
    }
    if (mode == MODE_LIT && look() == LOOK_PS1) {
        var albedo = surf.albedo;
        if (textured) {
            albedo = ps1_texel(i.tangent.xy / i.tangent.z) * mix(1.0, 0.5, clamp(surf.metal * 3.0, 0.0, 1.0));
        }
        let sh = mix(0.45, 1.0, step(0.5, shadow(i.world, normalize(i.normal))));
        return vec4f(ps1_fog(albedo * i.debug * sh, i.world), 1.0);
    }
    if (mode == MODE_LIT && look() == LOOK_VOXEL) {
        return vec4f(voxel_shade(surf, textured, i), length(g.camera_pos.xyz - i.world));
    }
    if (mode == MODE_LIT && look() >= LOOK_INK) {
        return vec4f(other_shade(surf, i.world, normalize(i.normal), normalize(n_in), i.rest, i.clip), length(g.camera_pos.xyz - i.world));
    }
    if (mode == MODE_LIT && look() > 0.0) {
        let towards = g.camera_pos.xyz - i.world;
        // The distance goes along in alpha, for the post pass to draw outlines by.
        return vec4f(look_shade(surf, i.world, normalize(i.normal), normalize(n_in), i.rest), length(towards));
    }
    if (mode >= MODE_STYLE_FIRST && kind != 1u) {
        return vec4f(style_shade(surf.albedo, i.world, n_in, i.rest, surf.rough), 1.0);
    }
    if (mode == MODE_FUR_HEIGHT || mode == MODE_FUR_MAP) {
        // Fur debug views: the bare skin is dark so every shell fragment stands out.
        return vec4f(vec3f(0.02) + 0.04 * max(dot(normalize(i.normal), normalize(g.light_dir.xyz)), 0.0), 1.0);
    }
    if (mode == MODE_CLAY) {
        // Clay ignores the textures but keeps the normal map (n_in).
        surf.albedo = vec3f(0.55, 0.53, 0.5);
        surf.rough = 0.8;
        surf.spec = 0.3;
        surf.extra = vec3f(0.0);
        surf.metal = 0.0;
    }
    return vec4f(shade(surf, i.world, n_in), 1.0);
}

// ---------------------------------------------------------------- ground

struct GOut {
    @builtin(position) clip: vec4f,
    @location(0) world: vec3f,
    @location(1) normal: vec3f,
    @location(2) tint: vec3f,
};

@vertex
fn vs_ground(@location(0) pos: vec3f, @location(1) normal: vec3f, @location(2) tint: vec3f) -> GOut {
    var o: GOut;
    o.clip = g.view_proj * vec4f(pos, 1.0);
    if (g.params.y == MODE_LIT && look() == LOOK_PS1) {
        o.clip = ps1_snap(o.clip);
    }
    o.world = pos;
    o.normal = normal;
    o.tint = tint;
    return o;
}

fn bg_color(dir: vec3f) -> vec3f {
    let t = smoothstep(-0.15, 0.6, dir.y);
    return mix(g.bg_bottom.rgb, g.bg_top.rgb, t);
}

@fragment
fn fs_ground(i: GOut) -> @location(0) vec4f {
    if (g.params.y == MODE_SILHOUETTE) {
        discard;
    }
    let n = normalize(i.normal);
    let l = normalize(g.light_dir.xyz);
    let sh = shadow(i.world, n);
    let amb = mix(g.ground_amb.rgb, g.sky.rgb, n.y * 0.5 + 0.5);
    var base = g.ground_color.rgb * i.tint;
    let reach = g.ground_color.w;
    // Soft metre grid with tenth-metre ticks, antialiased by derivatives.
    let p = i.world.xz;
    let fw = fwidth(p) * 1.2;
    let cell = abs(fract(p * 4.0 - 0.5) - 0.5) / (fw * 4.0);
    let line = 1.0 - min(min(cell.x, cell.y), 1.0);
    // The grid and the ground fade with distance from the camera, so the floor stays under a
    // creature that has travelled far from the origin.
    let fade = 1.0 - smoothstep(2.5, 6.0, length(p - g.camera_pos.xz));
    if (reach > 1.5) {
        // Out of doors: no grid, but patches and grain so the ground can be seen to pass by.
        base = base * (0.72 + 0.34 * noise(p * 1.7) + 0.26 * noise_one(p * 23.0) * (1.0 - smoothstep(4.0, 14.0, length(p - g.camera_pos.xz))));
    } else {
        base = mix(base, base * 0.78, line * 0.5 * fade);
    }
    var col = base * (amb + g.light_color.rgb * max(dot(n, l), 0.0) * sh);
    // Dissolve into the backdrop with distance so there is no visible horizon edge.
    let view_dir = normalize(i.world - g.camera_pos.xyz);
    let dist = length(i.world.xz - g.camera_pos.xz);
    let k = smoothstep(3.2 * reach, 7.0 * reach, dist);
    col = mix(col, bg_color(vec3f(view_dir.x, 0.0, view_dir.z)) , k);
    if (g.params.y == MODE_LIT && look() == LOOK_PS1) {
        // Its texture, in texels as big as the rest.
        let texel = floor(p * 14.0);
        let speck = 0.72 + 0.3 * textureSampleLevel(noise_tex, noise_smp, texel * 0.21 / 32.0, 0.0).g + 0.34 * (textureSampleLevel(noise_tex, noise_smp, texel * 0.77 / 32.0, 0.0).g - 0.3);
        let hard = mix(0.42, 1.0, step(0.5, sh));
        return vec4f(ps1_fog(look_ground(i.tint, p) * speck * ps1_light(n) * hard, i.world), 1.0);
    }
    if (g.params.y == MODE_LIT && look() == LOOK_VOXEL) {
        return vec4f(voxel_ground(i.world, n, i.tint, sh), length(i.world - g.camera_pos.xyz));
    }
    if (g.params.y == MODE_LIT && look() >= LOOK_INK) {
        let there = other_ground(i.world, n, i.tint, sh, i.clip);
        return vec4f(there, length(i.world - g.camera_pos.xyz));
    }
    if (g.params.y == MODE_LIT && look() > 0.0) {
        let ground = look_ground(i.tint, p);
        var lit = max(dot(n, l), 0.0) * sh;
        if (look() == LOOK_CARTOON) {
            lit = 0.86 * smoothstep(0.4, 0.6, sh);
        }
        // Shadows on the ground lean blue, as they do under an open sky.
        let shade_tint = select(vec3f(0.92, 0.95, 1.25), vec3f(1.0), look() == LOOK_GRIM);
        col = ground * (amb * mix(shade_tint, vec3f(1.0), lit) + g.light_color.rgb * lit);
        col = mix(into_distance(col, i.world, 0.7), bg_color(vec3f(view_dir.x, 0.0, view_dir.z)), k);
        return vec4f(col, length(i.world - g.camera_pos.xyz));
    }
    return vec4f(col, 1.0);
}

// ---------------------------------------------------------------- background

struct BOut {
    @builtin(position) clip: vec4f,
    @location(0) ndc: vec2f,
};

@vertex
fn vs_bg(@builtin(vertex_index) vi: u32) -> BOut {
    var o: BOut;
    let p = vec2f(f32((vi << 1u) & 2u), f32(vi & 2u)) * 2.0 - 1.0;
    o.clip = vec4f(p, 1.0, 1.0);
    o.ndc = p;
    return o;
}

@fragment
fn fs_bg(i: BOut) -> @location(0) vec4f {
    if (g.params.y == MODE_SILHOUETTE) {
        return vec4f(0.0, 0.0, 0.0, 1.0);
    }
    let far = g.inv_view_proj * vec4f(i.ndc, 1.0, 1.0);
    let near = g.inv_view_proj * vec4f(i.ndc, 0.0, 1.0);
    let dir = normalize(far.xyz / far.w - near.xyz / near.w);
    if (g.params.y == MODE_LIT && look() == LOOK_VOXEL) {
        return vec4f(voxel_sky(dir), 400.0);
    }
    if (g.params.y == MODE_LIT && look() >= LOOK_INK) {
        return vec4f(other_sky(dir, i.clip), 400.0);
    }
    if (g.params.y == MODE_LIT && look() > 0.0) {
        return vec4f(look_sky(dir), 400.0);
    }
    return vec4f(bg_color(dir), 1.0);
}

// ---------------------------------------------------------------- looks of a whole scene
// A look covers everything in the picture: how much of the textures is kept, how light falls, the
// ground, the sky and (in the post pass) brushwork and ink. The lighting names it; 0 is none.

const LOOK_PAINTED: f32 = 1.0;
const LOOK_STORYBOOK: f32 = 2.0;
const LOOK_CARTOON: f32 = 3.0;
const LOOK_GRIM: f32 = 4.0;
const LOOK_PS1: f32 = 5.0;

// Set when the pipeline is made: each look has its own, without the others in it.
override LOOK: f32 = 0.0;

fn look() -> f32 {
    return LOOK;
}

@group(0) @binding(3) var noise_tex: texture_2d<f32>;
@group(0) @binding(4) var noise_smp: sampler;

// What fbm3 and vnoise3 give on a plane, looked up (renderer.rs, noise_image). Repeats after 32.
fn noise(p: vec2f) -> f32 {
    return textureSample(noise_tex, noise_smp, p / 32.0).r;
}

fn noise_one(p: vec2f) -> f32 {
    return textureSample(noise_tex, noise_smp, p / 32.0).g;
}

// A place on a body or a thing, laid out flat at a slant so that no side of it is all streaks.
fn laid(p: vec3f) -> vec2f {
    return vec2f(p.x + 0.71 * p.z, p.y - 0.43 * p.z + 0.31 * p.x);
}

// Mip levels to skip: fine grain is what gives a texture away, broad colour is what a painter keeps.
fn look_bias() -> f32 {
    let k = look();
    if (k == LOOK_PAINTED) { return 1.6; }
    if (k == LOOK_STORYBOOK) { return 2.6; }
    if (k == LOOK_CARTOON) { return 3.0; }
    if (k == LOOK_PAPER) { return 3.4; }
    if (k == LOOK_MOEBIUS || k == LOOK_GLASS || k == LOOK_CLAY) { return 2.5; }
    if (k >= LOOK_INK && k != LOOK_NOIR) { return 1.7; }
    return 0.0;
}

fn luma(c: vec3f) -> f32 {
    return dot(c, vec3f(0.3, 0.59, 0.11));
}

fn saturated(c: vec3f, k: f32) -> vec3f {
    return max(mix(vec3f(luma(c)), c, k), vec3f(0.0));
}

// The scene fades into the sky with distance, which no material does by itself.
fn into_distance(col: vec3f, world: vec3f, k: f32) -> vec3f {
    let to = world - g.camera_pos.xyz;
    let d = length(to);
    return mix(col, bg_color(vec3f(to.x, 0.0, to.z) / max(d, 1e-3)), k * smoothstep(9.0, 46.0, d));
}

// `smooth_n` is the mesh's normal, `n_map` the same with the normal map.
fn look_shade(surf: Surface, world: vec3f, smooth_n: vec3f, n_map: vec3f, rest: vec3f) -> vec3f {
    let k = look();
    let v = normalize(g.camera_pos.xyz - world);
    let l = normalize(g.light_dir.xyz);
    let h = normalize(l + v);
    let light = g.light_color.rgb;
    if (k == LOOK_GRIM) {
        var s = surf;
        s.albedo = saturated(surf.albedo, 0.5) * 0.8;
        s.sheen = surf.sheen * 0.25;
        return into_distance(shade(s, world, n_map), world, 0.85);
    }
    let n = normalize(mix(smooth_n, n_map, select(0.12, 0.45, k == LOOK_PAINTED)));
    let sh = shadow(world, smooth_n);
    let ndl = dot(n, l);
    let ndv = max(dot(n, v), 0.0);
    let amb = mix(g.ground_amb.rgb, g.sky.rgb, n.y * 0.5 + 0.5);
    // Bare metal is dark but for its highlights.
    let dull = mix(1.0, 0.42, clamp(surf.metal * 3.0, 0.0, 1.0));
    if (k == LOOK_PAINTED) {
        // Light painted into the figure: darker at the feet, brightest at the head and shoulders,
        // violet shadows, broad warm lights, and highlights as a few firm strokes.
        let stroke = noise(laid(rest) * vec2f(9.0, 5.0)) - 0.5;
        let up = smoothstep(-0.1, 1.75, rest.y);
        let base = saturated(surf.albedo, 1.3) * dull * (0.93 + 0.3 * stroke) * mix(0.72, 1.18, up);
        let b = smoothstep(0.18, 0.82, clamp((ndl * 0.5 + 0.5) * mix(0.42, 1.0, sh) + stroke * 0.12, 0.0, 1.0));
        let cool = base * (amb * 0.95 + vec3f(0.05, 0.03, 0.12));
        let warm = base * (amb * 0.55 + light * vec3f(1.05, 1.0, 0.88) * 0.82);
        var col = mix(cool, warm, b);
        let shine = mix(0.12, 0.8, surf.metal) * (1.0 - surf.rough * 0.6);
        col += light * mix(vec3f(0.5), surf.albedo * 2.2, surf.metal) * smoothstep(0.86, 0.95, dot(n, h) + stroke * 0.06) * shine * sh;
        let edge = smoothstep(0.62, 0.86, 1.0 - ndv) * clamp(n.y * 0.6 + 0.5, 0.0, 1.0);
        col += saturated(base, 1.2) * (g.sky.rgb * 0.7 + light * 0.18 * sh) * edge;
        return into_distance(col, world, 0.4);
    }
    if (k == LOOK_STORYBOOK) {
        // Watercolour: pale washes that pool at their edges, and shadows that are a colour, not black.
        let wash = noise(laid(rest) * 3.1);
        let grain = noise(laid(rest) * 21.0) - 0.5;
        let base = mix(saturated(surf.albedo, 1.45), vec3f(0.95, 0.86, 0.7), 0.05) * dull * (0.62 + 0.6 * wash);
        let b = clamp((ndl * 0.5 + 0.5) * mix(0.55, 1.0, sh) + grain * 0.3, 0.0, 1.0);
        let bands = (floor(b * 3.0) + smoothstep(0.35, 0.65, fract(b * 3.0))) / 3.0;
        let cool = mix(base, vec3f(0.42, 0.4, 0.66) * (luma(base) * 1.7 + 0.03), 0.5) * (amb * 1.0 + 0.1);
        let warm = base * (amb * 0.7 + light * 0.72);
        var col = mix(cool, warm, bands);
        col *= 1.0 - 0.25 * smoothstep(0.5, 0.9, 1.0 - ndv);
        return into_distance(col, world, 0.6);
    }
    // Cartoon: two flat tones and a hard highlight; the ink is drawn in the post pass.
    let lit = smoothstep(-0.02, 0.03, ndl) * smoothstep(0.4, 0.6, sh);
    let base = saturated(surf.albedo, 1.45) * dull * 1.1;
    var col = base * mix(amb * 1.1 + vec3f(0.06, 0.05, 0.14), amb * 0.5 + light * 0.8, lit);
    col += light * step(0.975, dot(n, h)) * lit * mix(0.0, 0.5, max(surf.metal, step(surf.rough, 0.4)));
    col += base * light * 0.4 * smoothstep(0.7, 0.74, 1.0 - ndv) * lit;
    return into_distance(col, world, 0.4);
}

// The colour of the ground under a look, before light.
fn look_ground(tint: vec3f, p: vec2f) -> vec3f {
    let k = look();
    // Bare earth keeps a colour of its own, however green the grass is.
    let bare = smoothstep(1.0, 1.32, tint.r / max(tint.g, 1e-3));
    let base = mix(g.ground_color.rgb * tint, vec3f(1.45, 0.95, 0.56) * luma(g.ground_color.rgb) * 1.05, bare);
    if (k == LOOK_PAINTED) {
        // Broad dabs, longer than they are wide, with a few light ones on top.
        let dab = noise(p * vec2f(2.6, 1.5));
        let fleck = smoothstep(0.6, 0.72, noise_one(p * vec2f(9.0, 4.0)));
        return saturated(base, 1.25) * (0.66 + 0.62 * dab + 0.22 * fleck);
    }
    if (k == LOOK_STORYBOOK) {
        let wash = noise(p * 0.55);
        return saturated(base, 1.15) * (0.6 + 0.8 * wash);
    }
    if (k == LOOK_CARTOON) {
        return saturated(base, 1.15) * (0.94 + 0.2 * step(0.52, noise(p * 0.8)));
    }
    if (k == LOOK_PS1) {
        return base;
    }
    return saturated(base, 0.55) * (0.6 + 0.4 * noise(p * 1.7) + 0.3 * noise_one(p * 19.0));
}

// ---- PS1: what that machine could not do. Corners snap to its few pixels, textures are stretched
// without regard to depth, light is worked out at the corners, and fog hides how little is drawn.

// Spacing the corners of a model are gathered to (m).
const PS1_CORNER: f32 = 0.032;

// The picture in its big pixels; 240 across the short side, as post.wgsl has it.
fn ps1_grid() -> vec2f {
    let size = g.viewport.xy;
    return round(size * 240.0 / min(size.x, size.y));
}

fn ps1_snap(clip: vec4f) -> vec4f {
    if (clip.w <= 0.0) {
        return clip;
    }
    let half_grid = ps1_grid() * 0.5;
    return vec4f(round(clip.xy / clip.w * half_grid) / half_grid * clip.w, clip.zw);
}

fn ps1_light(n: vec3f) -> vec3f {
    let amb = mix(g.ground_amb.rgb, g.sky.rgb, n.y * 0.5 + 0.5);
    return amb + g.light_color.rgb * max(dot(n, normalize(g.light_dir.xyz)), 0.0);
}

// A texture of 192 texels a side, unfiltered.
fn ps1_texel(uv: vec2f) -> vec3f {
    let side = 192.0;
    let level = max(log2(f32(textureDimensions(base_tex).x) / side), 0.0);
    return textureSampleLevel(base_tex, mat_smp, (floor(uv * side) + 0.5) / side, level).rgb;
}

fn ps1_fog(col: vec3f, world: vec3f) -> vec3f {
    let d = length(world - g.camera_pos.xyz);
    return mix(col, g.bg_bottom.rgb, clamp((d - 8.0) / 24.0, 0.0, 1.0));
}

// Clouds, for the looks that have a painted sky.
fn look_sky(dir: vec3f) -> vec3f {
    let k = look();
    var col = bg_color(dir);
    if (k == LOOK_PS1) {
        // Fog all the way, only a little lighter overhead.
        return mix(g.bg_bottom.rgb, g.bg_top.rgb, smoothstep(0.02, 0.5, dir.y));
    }
    if (dir.y < 0.0) {
        return col;
    }
    let p = dir.xz / (dir.y + 0.28) * 1.6 + vec2f(g.params.x * 0.006, 0.0);
    let f = textureSampleLevel(noise_tex, noise_smp, p / 32.0, 0.0).r;
    let fade = smoothstep(0.02, 0.22, dir.y);
    if (k == LOOK_CARTOON) {
        return mix(col, vec3f(0.93, 0.96, 1.0), step(0.56, f) * fade);
    }
    if (k == LOOK_GRIM) {
        return mix(col, col * 0.55, smoothstep(0.35, 0.7, f) * fade);
    }
    return mix(col, vec3f(1.0, 0.95, 0.88), smoothstep(0.46, 0.7, f) * fade * 0.8);
}

// ---------------------------------------------------------------- looks after other arts
// These leave how things really look behind: each works from what is there (colour, light, distance)
// to a picture in its own medium. Their finish, with outlines, is in post.wgsl.

const LOOK_INK: f32 = 6.0;
const LOOK_MOEBIUS: f32 = 7.0;
const LOOK_PAPER: f32 = 8.0;
const LOOK_GLASS: f32 = 9.0;
const LOOK_WOODCUT: f32 = 10.0;
const LOOK_CLAY: f32 = 11.0;
const LOOK_TAPESTRY: f32 = 12.0;
const LOOK_GAME_BOY: f32 = 13.0;
const LOOK_NOIR: f32 = 14.0;

const PAPER: vec3f = vec3f(0.8, 0.73, 0.59);
const SUMI: vec3f = vec3f(0.018, 0.02, 0.028);
const VERMILION: vec3f = vec3f(0.62, 0.035, 0.015);
const TAU: f32 = 6.2831853;

// A pixel's place on the screen, in units of which a picture's long side has 900 on any screen.
fn on_screen(clip: vec4f) -> vec2f {
    return clip.xy * 900.0 / max(g.viewport.x, g.viewport.y);
}

fn hash22(p: vec2f) -> vec2f {
    let q = vec3f(dot(p, vec2f(127.1, 311.7)), dot(p, vec2f(269.5, 183.3)), 0.0);
    return fract(sin(q.xy) * 43758.5453);
}

// Irregular panes: how far from the middle of the nearest (x), from its border (y), and its number (z).
fn panes(p: vec2f) -> vec3f {
    let i = floor(p);
    let f = fract(p);
    var a = 9.0;
    var b = 9.0;
    var id = 0.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let o = vec2f(f32(x), f32(y));
            let h = hash22(i + o);
            let d = length(o + 0.12 + 0.76 * h - f);
            if (d < a) {
                b = a;
                a = d;
                id = h.x + h.y * 0.37;
            } else if (d < b) {
                b = d;
            }
        }
    }
    return vec3f(a, b - a, fract(id * 7.13));
}

// The brightest a colour can be with its hue and strength.
fn pure(c: vec3f) -> vec3f {
    return c / max(max(c.r, max(c.g, c.b)), 0.02);
}

// Lines of a hatching: 1 on a line. `at` counts lines, `w` is their share of the gap.
fn stripes(at: f32, w: f32) -> f32 {
    let d = abs(fract(at) - 0.5) * 2.0;
    return 1.0 - smoothstep(w - 0.22, w + 0.22, d);
}

// Lines as wide as the dark is deep, as a carver leaves them. 1 is bare wood, 0 ink.
fn carved(at: f32, tone: f32) -> f32 {
    let d = abs(fract(at) * 2.0 - 1.0);
    let soft = clamp(fwidth(at) * 2.0, 0.02, 0.6);
    return smoothstep(d - soft, d + soft, tone * 1.16 - 0.08);
}

// Twice as many lines for every halving of the distance, so they stay about as close on the screen.
fn line_scale(d: f32) -> f32 {
    return exp2(-floor(log2(max(d, 0.7) / 3.0)));
}

// Height of a far ridge in a direction, going once round without a seam.
fn ridge(dir: vec3f, turns: f32, row: f32) -> f32 {
    let az = atan2(dir.x, dir.z) / TAU;
    return textureSampleLevel(noise_tex, noise_smp, vec2f(az * turns, row), 0.0).r;
}

fn sun_at() -> vec3f {
    return normalize(vec3f(-0.32, 0.3, -1.0));
}

fn other_shade(surf: Surface, world: vec3f, smooth_n: vec3f, n_map: vec3f, rest: vec3f, clip: vec4f) -> vec3f {
    let k = look();
    let l = normalize(g.light_dir.xyz);
    let to = g.camera_pos.xyz - world;
    let d = length(to);
    let v = to / max(d, 1e-3);
    let sh = shadow(world, smooth_n);
    let u = on_screen(clip);
    let lit = clamp(dot(smooth_n, l) * 0.5 + 0.5, 0.0, 1.0) * mix(0.42, 1.0, sh);
    let amb = mix(g.ground_amb.rgb, g.sky.rgb, smooth_n.y * 0.5 + 0.5);
    let light = g.light_color.rgb;
    let dull = mix(1.0, 0.45, clamp(surf.metal * 3.0, 0.0, 1.0));
    let albedo = surf.albedo * dull;
    if (k == LOOK_INK) {
        // Few washes of one ink: dark things and dark sides take more of it, far ones hardly any.
        let blot = noise(laid(rest) * 7.0) - 0.5;
        let dark = 1.0 - pow(luma(albedo), 0.4);
        let b = clamp(lit + blot * 0.4, 0.0, 1.0);
        let wash = clamp(pow(dark, 0.8) * 1.12 + 0.55 * (1.0 - smoothstep(0.3, 0.62, b)) - 0.38 * smoothstep(0.62, 0.78, b), 0.02, 0.985);
        let mist = 1.0 - 0.9 * smoothstep(6.0, 30.0, d);
        let red = clamp((albedo.r - 1.9 * max(albedo.g, albedo.b)) * 7.0, 0.0, 1.0);
        return mix(PAPER, mix(SUMI, VERMILION, red * 0.85), wash * mist);
    }
    if (k == LOOK_MOEBIUS) {
        // Flat, milky colour; shade is a hatching in the line's own ink.
        var col = mix(pure(saturated(albedo, 1.15)), vec3f(1.0), 0.28) * (0.3 + 0.62 * pow(luma(albedo), 0.42));
        col = mix(col, vec3f(0.93, 0.68, 0.5), 0.1);
        let shade_k = 1.0 - smoothstep(0.4, 0.46, lit);
        let deep = 1.0 - smoothstep(0.2, 0.26, lit);
        let lines = max(stripes((u.x + u.y) / 5.0, 0.3) * shade_k, stripes((u.x - u.y) / 5.0, 0.3) * deep);
        col = mix(col * mix(1.0, 0.8, shade_k), vec3f(0.07, 0.06, 0.16), lines * 0.75);
        return mix(col, vec3f(0.9, 0.66, 0.5), 0.55 * smoothstep(12.0, 46.0, d));
    }
    if (k == LOOK_PAPER) {
        // Coloured card: a handful of tones, one step of shade, and paler with every layer back.
        let flat_c = pow(floor(pow(saturated(albedo, 1.3) * 1.25, vec3f(0.4545)) * 5.0 + 0.6) / 5.0, vec3f(2.2));
        let step_ = mix(0.72, 1.0, smoothstep(0.42, 0.47, lit));
        let layer = clamp(floor(d / 4.5) * 0.105, 0.0, 0.74);
        return mix(flat_c * step_ + 0.012, vec3f(0.62, 0.7, 0.82), layer);
    }
    if (k == LOOK_GLASS) {
        // Light comes through it, not off it.
        let c = panes(laid(rest) * 11.0 * min(line_scale(d * 0.6), 1.0));
        let tone = pow(luma(albedo), 0.55);
        var col = pow(pure(saturated(albedo, 1.8)), vec3f(1.7)) * (0.08 + 1.15 * tone);
        col *= (0.6 + 0.85 * c.z) * (1.2 - 0.7 * c.x) * (0.5 + 0.85 * lit);
        return mix(vec3f(0.006), col, smoothstep(0.035, 0.085, c.y));
    }
    if (k == LOOK_WOODCUT) {
        let even = pow(luma(albedo), 0.42) * (0.2 + 1.05 * lit);
        let tone = clamp(mix(even, smoothstep(0.12, 0.72, even), 0.7) + 0.22 * smoothstep(12.0, 40.0, d), 0.0, 1.0);
        let q = laid(rest);
        let at = (rest.y + 0.4 * q.x + 0.05 * noise(q * 7.0) + 0.05 * smooth_n.y) * 52.0 * line_scale(d);
        return vec3f(carved(at, tone));
    }
    if (k == LOOK_CLAY) {
        // Pressed by hand: lumps, and here and there the ridges of a finger.
        let q = laid(rest);
        let press_ = smoothstep(0.5, 0.62, noise_one(q * 6.0));
        let high = noise(q * 10.0) * 0.03 + noise(q * 27.0) * 0.006 + sin(noise_one(q * 5.0) * 170.0) * 0.0011 * press_;
        let n = bumped(world, smooth_n, high);
        let wrap = clamp((dot(n, l) + 0.35) / 1.35, 0.0, 1.0);
        let base = saturated(pow(albedo, vec3f(0.9)), 1.2) * (0.92 + 0.16 * noise(q * 3.0));
        var col = base * (amb + light * wrap * mix(0.3, 1.0, sh));
        // A little light goes in and comes out warmer.
        col += base * vec3f(0.9, 0.3, 0.16) * light * 0.16 * (1.0 - abs(dot(n, l))) * mix(0.4, 1.0, sh);
        col += light * 0.13 * pow(max(dot(n, normalize(l + v)), 0.0), 18.0) * sh;
        return col;
    }
    if (k == LOOK_TAPESTRY) {
        let tone = mix(0.55, 1.1, smoothstep(0.38, 0.5, lit));
        let wool = mix(saturated(albedo, 1.25), vec3f(luma(albedo)) * vec3f(1.2, 0.95, 0.66), 0.25);
        return pow(wool, vec3f(0.72)) * tone * mix(1.15, 0.8, smoothstep(8.0, 22.0, d)) + 0.015;
    }
    if (k == LOOK_GAME_BOY) {
        return vec3f(pow(luma(albedo), 0.5) * (0.32 + 1.0 * smoothstep(0.25, 0.75, lit)) + 0.2 * smoothstep(9.0, 30.0, d));
    }
    // Noir: wet, and lit from one side.
    var s = surf;
    s.albedo = vec3f(pow(luma(surf.albedo), 1.05)) * 0.9;
    s.rough = surf.rough * 0.55;
    s.sheen = 0.5;
    let e = luma(shade(s, world, n_map));
    return mix(vec3f(e), g.bg_bottom.rgb, 0.85 * smoothstep(5.0, 34.0, d));
}

// A normal leaning with the slope of a height (m) laid over the surface.
fn bumped(world: vec3f, n: vec3f, high: f32) -> vec3f {
    let px = dpdx(world);
    let py = dpdy(world);
    let a = cross(py, n);
    let b = cross(n, px);
    let det = dot(px, a);
    let slope = sign(det) * (dpdx(high) * a + dpdy(high) * b);
    return safe_normalize(abs(det) * n - slope);
}

// A small flower somewhere in each square of the ground or the sky: petals (x), its heart (y), its number (z).
fn flower(p: vec2f) -> vec3f {
    let i = floor(p);
    let h = hash22(i);
    let q = fract(p) - 0.25 - 0.5 * h;
    let r = length(q);
    let petal = 0.13 + 0.06 * cos(atan2(q.y, q.x) * 5.0 + h.x * 6.0);
    return vec3f(1.0 - step(petal, r), 1.0 - step(0.055, r), fract(h.x * 5.7 + h.y * 3.1));
}

fn other_ground(world: vec3f, n: vec3f, tint: vec3f, sh: f32, clip: vec4f) -> vec3f {
    let k = look();
    let p = world.xz;
    let d = length(world - g.camera_pos.xyz);
    let u = on_screen(clip);
    let bare = smoothstep(1.0, 1.32, tint.r / max(tint.g, 1e-3));
    let l = normalize(g.light_dir.xyz);
    let slope = max(dot(n, l), 0.0);
    if (k == LOOK_INK) {
        // Mostly paper: a shadow, a few dry strokes for grass, a pale wash over the hills.
        let stroke = smoothstep(0.6, 0.78, noise(p * vec2f(0.8, 4.2))) * (1.0 - bare) * 0.5;
        let wash = 0.1 * noise(p * 0.3) + 0.09 * (1.0 - bare) + stroke + 0.5 * (1.0 - smoothstep(0.3, 0.7, sh));
        return mix(PAPER, SUMI, wash * (1.0 - 0.95 * smoothstep(5.0, 30.0, d)));
    }
    if (k == LOOK_MOEBIUS) {
        var col = mix(vec3f(0.5, 0.72, 0.52), vec3f(0.9, 0.67, 0.47), bare);
        let h = noise(p * 0.32) * 7.0;
        let ring = 1.0 - smoothstep(0.8, 1.6, abs(fract(h) - 0.5) / max(fwidth(h), 1e-4));
        let dark = 1.0 - smoothstep(0.35, 0.65, sh);
        col = mix(col * mix(1.0, 0.8, dark), vec3f(0.07, 0.06, 0.16), max(ring * 0.5 * (1.0 - smoothstep(10.0, 26.0, d)), stripes(u.y / 4.5 + u.x / 60.0, 0.3) * dark * 0.7));
        return mix(col, vec3f(0.9, 0.66, 0.5), 0.75 * smoothstep(12.0, 44.0, d));
    }
    if (k == LOOK_PAPER) {
        // Sheets laid over one another, each with a cut edge and its shadow on the one below.
        let h = noise(p * 0.4) * 7.0;
        let above = floor(noise((p + vec2f(0.13, -0.12)) * 0.4) * 7.0);
        let sheet = floor(h);
        var col = mix(vec3f(0.2, 0.42, 0.14), vec3f(0.6, 0.37, 0.2), bare) * (0.72 + 0.09 * sheet);
        col *= 1.0 - 0.32 * step(sheet + 0.5, above);
        col *= mix(0.55, 1.0, smoothstep(0.42, 0.58, sh));
        return mix(col, vec3f(0.62, 0.7, 0.82), clamp(floor(d / 4.5) * 0.105, 0.0, 0.8));
    }
    if (k == LOOK_GLASS) {
        let c = panes(p * 1.15);
        let hue = mix(mix(vec3f(0.02, 0.32, 0.08), vec3f(0.16, 0.5, 0.04), c.z), mix(vec3f(0.42, 0.1, 0.012), vec3f(0.62, 0.27, 0.03), c.z), bare);
        let col = hue * (1.1 - 0.7 * c.x) * mix(0.2, 0.9, sh);
        let lead = smoothstep(0.02, 0.06, c.y);
        return mix(mix(vec3f(0.006), col, lead), vec3f(0.05, 0.13, 0.4), 0.7 * smoothstep(12.0, 44.0, d));
    }
    if (k == LOOK_WOODCUT) {
        let tone = mix(0.62, 0.92, bare) * mix(0.12, 1.0, smoothstep(0.3, 0.7, sh)) + 0.3 * smoothstep(10.0, 34.0, d);
        let at = (p.y * 0.8 + p.x * 0.22 + 1.1 * noise(p * 0.7)) * 9.0 * line_scale(d);
        return vec3f(carved(at, clamp(tone, 0.0, 1.0)));
    }
    if (k == LOOK_CLAY) {
        let high = noise(p * 2.4) * 0.09 + noise(p * 9.0) * 0.012;
        let m = bumped(world, n, high);
        let base = mix(vec3f(0.17, 0.34, 0.09), vec3f(0.42, 0.24, 0.13), bare) * (0.9 + 0.2 * noise(p * 1.1));
        let amb = mix(g.ground_amb.rgb, g.sky.rgb, m.y * 0.5 + 0.5);
        let wrap = clamp((dot(m, l) + 0.3) / 1.3, 0.0, 1.0);
        return mix(base * (amb + g.light_color.rgb * wrap * mix(0.25, 1.0, sh)), g.bg_bottom.rgb, 0.8 * smoothstep(16.0, 44.0, d));
    }
    if (k == LOOK_TAPESTRY) {
        // A thousand flowers on dark green.
        let f = flower(p * 1.5);
        let petal = mix(vec3f(0.62, 0.12, 0.09), mix(vec3f(0.75, 0.6, 0.34), vec3f(0.28, 0.4, 0.58), step(0.66, f.z)), step(0.33, f.z));
        var col = mix(vec3f(0.03, 0.075, 0.05), vec3f(0.2, 0.105, 0.05), bare);
        col = mix(col, petal, f.x * (1.0 - bare * 0.85));
        col = mix(col, vec3f(0.8, 0.55, 0.12), f.y * (1.0 - bare * 0.85));
        return mix(col * mix(0.5, 1.0, sh), vec3f(0.035, 0.07, 0.06), 0.7 * smoothstep(12.0, 34.0, d));
    }
    if (k == LOOK_GAME_BOY) {
        let t = hash22(floor(p * 5.0));
        let tuft = step(0.86, t.x) * (1.0 - bare) + step(0.95, t.x) * bare;
        return vec3f(mix(0.6, 0.86, bare) * mix(0.35, 1.0, step(0.5, sh)) - 0.3 * tuft + 0.2 * smoothstep(9.0, 28.0, d));
    }
    // Noir: rain on the ground, and the moon in the puddles.
    let pool = smoothstep(0.47, 0.56, noise(p * 0.55));
    let rip = noise(p * 11.0 + vec2f(0.0, g.params.x * 2.4)) - 0.5 + 0.7 * (noise(p * 17.0 - vec2f(g.params.x * 3.1, 0.0)) - 0.5);
    let m = normalize(n + vec3f(rip, 0.0, rip * 0.7) * mix(0.34, 0.1, pool));
    let v = normalize(g.camera_pos.xyz - world);
    let r = reflect(-v, m);
    let gleam = pow(max(dot(r, normalize(vec3f(sun_at().x, 0.34, sun_at().z))), 0.0), mix(9.0, 42.0, pool)) * mix(0.35, 1.5, pool);
    let base = luma(tint) * 0.075 * (0.7 + 0.6 * noise(p * 1.9)) * (1.0 - 0.6 * pool);
    let e = base * (0.4 + 2.2 * slope * sh) + gleam * 0.34 * mix(0.45, 1.0, sh) + pool * 0.02;
    return mix(vec3f(e), g.bg_bottom.rgb, 0.9 * smoothstep(7.0, 34.0, d));
}

fn other_sky(dir: vec3f, clip: vec4f) -> vec3f {
    let k = look();
    let u = on_screen(clip);
    let y = dir.y;
    let sun = dot(dir, sun_at());
    let far = 0.03 + 0.24 * max(ridge(dir, 1.0, 0.31) - 0.28, 0.0) + 0.02 * ridge(dir, 4.0, 0.77);
    let nearer = 0.01 + 0.17 * max(ridge(dir, 1.0, 0.63) - 0.25, 0.0) + 0.015 * ridge(dir, 5.0, 0.12);
    if (k == LOOK_INK) {
        // A red sun, and mountains that stand in their own mist.
        var col = mix(PAPER, SUMI, 0.13 * smoothstep(0.15, 0.9, y + 0.25 * (ridge(dir, 2.0, y * 0.5) - 0.5)));
        col = mix(col, VERMILION, smoothstep(0.9895, 0.9905, sun));
        col = mix(col, SUMI, 0.34 * smoothstep(0.0, 0.003, far - y) * smoothstep(-0.05, far, y));
        return mix(col, SUMI, 0.55 * smoothstep(0.0, 0.003, nearer - y) * smoothstep(-0.03, nearer, y));
    }
    if (k == LOOK_MOEBIUS) {
        // An empty sky with one enormous world in it.
        var col = mix(vec3f(0.95, 0.68, 0.46), vec3f(0.3, 0.68, 0.7), smoothstep(0.0, 0.34, y));
        col = mix(col, vec3f(0.06, 0.32, 0.5), smoothstep(0.3, 0.95, y));
        let world_ = normalize(vec3f(-0.55, 0.42, -1.0));
        let disc = dot(dir, world_);
        let band = sin(dot(dir - world_, vec3f(0.3, 1.0, 0.0)) * 52.0);
        let ball = mix(vec3f(0.93, 0.76, 0.6), vec3f(0.86, 0.5, 0.42), smoothstep(-0.05, 0.05, band));
        let edge = smoothstep(0.9545, 0.956, disc);
        col = mix(col, ball * mix(0.78, 1.0, step(0.965, dot(dir, normalize(world_ + vec3f(0.07, 0.07, 0.0))))), edge);
        col = mix(col, vec3f(0.07, 0.06, 0.16), (1.0 - smoothstep(0.0, 0.0012, abs(disc - 0.9552))) * 0.9);
        let mesa = 0.02 + 0.13 * smoothstep(0.5, 0.56, ridge(dir, 1.0, 0.31)) + 0.012 * ridge(dir, 5.0, 0.4);
        let line = 1.0 - smoothstep(0.0, 0.002, abs(y - mesa));
        col = mix(col, mix(vec3f(0.85, 0.5, 0.42), vec3f(0.62, 0.36, 0.42), stripes(u.x / 9.0, 0.2) * step(0.03, y)), step(y, mesa));
        return mix(col, vec3f(0.07, 0.06, 0.16), line * 0.9);
    }
    if (k == LOOK_PAPER) {
        // Sheet behind sheet, each with a shadow on the next.
        var col = vec3f(0.36, 0.55, 0.78);
        let ring = floor((1.0 - sun) * 26.0);
        col = mix(col, mix(vec3f(0.95, 0.74, 0.28), vec3f(0.55, 0.65, 0.78), clamp(ring / 5.0, 0.0, 1.0)), step(ring, 4.5));
        for (var i = 0; i < 3; i++) {
            let f = f32(i);
            let top = 0.4 - 0.11 * f + 0.07 * ridge(dir, 3.0, 0.2 + 0.23 * f) + 0.02 * abs(sin(atan2(dir.x, dir.z) * (15.0 + 4.0 * f)));
            col *= 1.0 - 0.25 * smoothstep(0.028, 0.0, y - top) * step(top, y);
            col = mix(col, mix(vec3f(0.95), vec3f(0.7, 0.78, 0.88), f / 3.0), step(y, top) * step(top - 0.075, y));
        }
        let hill = far * 1.5;
        col *= 1.0 - 0.3 * smoothstep(0.022, 0.0, y - hill) * step(hill, y);
        return mix(col, vec3f(0.42, 0.52, 0.66), step(y, hill));
    }
    if (k == LOOK_GLASS) {
        // A rose window round the sun.
        let side = normalize(cross(sun_at(), vec3f(0.0, 1.0, 0.0)));
        let q = vec2f(dot(dir, side), dot(dir, cross(side, sun_at())));
        let r = acos(clamp(sun, -1.0, 1.0));
        let ring = r * 5.2;
        let parts = 6.0 * exp2(clamp(floor(ring * 0.6), 0.0, 3.0));
        let turn = atan2(q.y, q.x) / TAU * parts + 0.5 * floor(ring);
        let id = hash22(vec2f(floor(ring), floor(turn)));
        let edge = min(min(fract(ring), 1.0 - fract(ring)) / 5.2, min(fract(turn), 1.0 - fract(turn)) * TAU * r / parts);
        var col = mix(vec3f(1.5, 0.75, 0.1), mix(vec3f(0.55, 0.06, 0.1), vec3f(0.04, 0.12, 0.7), step(0.35, id.x)), clamp(ring - 0.6, 0.0, 1.0));
        col = mix(col, vec3f(0.03, 0.4, 0.62), step(0.75, id.y) * step(1.0, ring)) * (0.55 + 0.7 * id.y);
        return mix(vec3f(0.006), col, smoothstep(0.0035, 0.0065, edge));
    }
    if (k == LOOK_WOODCUT) {
        // Rays from the sun, closing up with distance from it.
        let q = vec2f(dir.x - sun_at().x * length(dir.xz) , y - sun_at().y);
        let side = normalize(cross(sun_at(), vec3f(0.0, 1.0, 0.0)));
        let turn = atan2(dot(dir, cross(side, sun_at())), dot(dir, side)) / TAU;
        let away = 1.0 - sun;
        let rays = abs(fract(turn * 64.0 + 0.25 * ridge(dir, 2.0, 0.5) + q.x * 0.0) * 2.0 - 1.0);
        var bare = smoothstep(rays - 0.08, rays + 0.08, 1.02 - 1.15 * smoothstep(0.02, 0.8, away));
        bare = max(bare, smoothstep(0.985, 0.986, sun)) * (1.0 - (smoothstep(0.9835, 0.985, sun) - smoothstep(0.985, 0.9862, sun)));
        let hatch_ = abs(fract((y - far) * 90.0 + 2.0 * ridge(dir, 6.0, 0.9)) * 2.0 - 1.0);
        return vec3f(mix(bare, smoothstep(0.72, 0.86, hatch_), step(y, far)));
    }
    if (k == LOOK_CLAY) {
        var col = mix(g.bg_bottom.rgb, g.bg_top.rgb, smoothstep(0.0, 0.6, y));
        let f = ridge(dir, 3.0, y * 0.32 + 0.2);
        let puff = smoothstep(0.55, 0.6, f) * smoothstep(0.05, 0.16, y);
        return mix(col, vec3f(0.9, 0.88, 0.84) * (0.72 + 0.5 * smoothstep(0.55, 0.72, f)), puff);
    }
    if (k == LOOK_TAPESTRY) {
        // Madder red, sown with flowers, as if nothing were far away.
        let az = atan2(dir.x, dir.z) / TAU;
        let f = flower(vec2f(az * 72.0, y * 12.0));
        var col = mix(vec3f(0.3, 0.035, 0.03), vec3f(0.38, 0.05, 0.035), ridge(dir, 3.0, y));
        col = mix(col, mix(vec3f(0.7, 0.55, 0.3), vec3f(0.12, 0.22, 0.12), step(0.6, f.z)), f.x);
        col = mix(col, vec3f(0.75, 0.42, 0.08), f.y);
        return mix(col, vec3f(0.06, 0.12, 0.09), step(y, nearer * 1.2));
    }
    if (k == LOOK_GAME_BOY) {
        var e = 0.96;
        let f = ridge(dir, 3.0, y * 0.4 + 0.2);
        e -= 0.22 * step(0.56, f) * step(0.08, y);
        return vec3f(mix(e, 0.62, step(y, far)));
    }
    // Noir: a moon behind moving cloud.
    let cloud = textureSampleLevel(noise_tex, noise_smp, (dir.xz / (max(y, 0.0) + 0.3) * 1.7 + vec2f(g.params.x * 0.03, 0.0)) / 32.0, 0.0).r;
    var e = luma(mix(g.bg_bottom.rgb, g.bg_top.rgb, smoothstep(0.0, 0.5, y)));
    e *= 0.6 + 0.9 * cloud;
    let veil = 1.0 - 0.75 * smoothstep(0.42, 0.66, cloud);
    e += (smoothstep(0.9965, 0.9972, sun) * 1.6 + 0.4 * pow(max(sun, 0.0), 60.0) + 0.12 * pow(max(sun, 0.0), 9.0)) * veil;
    return vec3f(e);
}

// ---- microvoxels: everything built of tiny cubes. No cube is a mesh: each pixel walks along its line of
// sight through a grid laid over the surface it sees, and shows the first cell that lies under it.

const LOOK_VOXEL: f32 = 15.0;

struct Walk {
    hit: bool,
    mid: vec3f,    // the middle of the cell
    face: vec3f,   // the side it was come in by
    edge: f32,     // how near the rim of that side, 0 on it to 0.5
};

// How many of a cell's halvings to skip for it to stay visible at a distance.
fn cell_size(s: f32, d: f32) -> f32 {
    return s * exp2(max(ceil(log2(0.0031 * d / s)), 0.0));
}

// From a point `p` seen along `dir`, on a surface with normal `n`. `grow` lets some columns stand a cell higher.
fn walk(p: vec3f, dir_in: vec3f, n: vec3f, s: f32, grow: f32, most: i32) -> Walk {
    let dir = select(dir_in, vec3f(1e-5), abs(dir_in) < vec3f(1e-5));
    let lift = (0.9 + grow) * s;
    // Begin above the surface by more than any cell under it reaches up.
    let from_ = p - dir * lift / max(-dot(dir, n), 0.09);
    let way = sign(dir);
    var c = floor(from_ / s);
    var next = ((c + max(way, vec3f(0.0))) * s - from_) / dir;
    let each = s / abs(dir);
    // Straight through without branches, taking note of the first cell that will do: shader compilers
    // for some machines take a quarter of a minute over anything cleverer.
    var hit = 0.0;
    var mid = vec3f(0.0);
    var face = vec3f(0.0);
    var at_ = 0.0;
    for (var i = 0; i < most; i++) {
        let t = min(next.x, min(next.y, next.z));
        let m = step(next, vec3f(t));
        let one = vec3f(m.x, m.y * (1.0 - m.x), m.z * (1.0 - m.x) * (1.0 - m.y));
        next += one * each;
        c += one * way;
        let here = (c + 0.5) * s;
        let top = grow * s * step(0.8, hash22(c.xz).x);
        let first = (1.0 - hit) * step(dot(here - p, n), top);
        mid = mix(mid, here, first);
        face = mix(face, -way * one, first);
        at_ = mix(at_, t, first);
        hit = max(hit, first);
    }
    var w: Walk;
    w.hit = hit > 0.5;
    w.mid = mid;
    w.face = face;
    let q = abs(fract((from_ + dir * at_) / s) - 0.5) * (1.0 - abs(face));
    w.edge = 0.5 - max(q.x, max(q.y, q.z));
    return w;
}

// A vector given along two edges and the normal of a surface, moved to the same edges elsewhere.
fn carried(v: vec3f, a: vec3f, b: vec3f, to_a: vec3f, to_b: vec3f) -> vec3f {
    let c = cross(a, b);
    let area = max(length(c), 1e-12);
    let n = c / area;
    let to_n = safe_normalize(cross(to_a, to_b));
    return to_a * (dot(v, cross(b, n)) / area) + to_b * (dot(v, cross(n, a)) / area) + to_n * dot(v, n);
}

fn voxel_light(base: vec3f, face: vec3f, w: Walk, s: f32, d: f32, sh: f32) -> vec3f {
    let amb = mix(g.ground_amb.rgb, g.sky.rgb, face.y * 0.5 + 0.5);
    let one = hash22(floor(w.mid / s).xz + floor(w.mid.y / s) * 7.7).x;
    // The rims catch a little dark, as long as they are wide enough to see.
    let rim = mix(1.0, smoothstep(-0.04, 0.1, w.edge) * 0.32 + 0.68, clamp(s / d * 260.0 - 0.5, 0.0, 1.0));
    let lit = base * (0.86 + 0.28 * one) * rim * (amb + g.light_color.rgb * max(dot(face, normalize(g.light_dir.xyz)), 0.0) * sh);
    return mix(lit, g.bg_bottom.rgb, 0.65 * smoothstep(16.0, 48.0, d));
}

fn voxel_shade(surf: Surface, textured: bool, i: VOut) -> vec3f {
    let aw = dpdx(i.world);
    let bw = dpdy(i.world);
    let ar = dpdx(i.rest);
    let br = dpdy(i.rest);
    let ax = dpdx(i.uv);
    let bx = dpdy(i.uv);
    let to = i.world - g.camera_pos.xyz;
    let d = length(to);
    // What stands still is in larger cells than what moves; its rest is its place in the world.
    let still = distance(i.rest, i.world) < 0.0005;
    let s = cell_size(select(0.017, 0.032, still), d);
    let smooth_n = normalize(i.normal);
    let dir = safe_normalize(carried(to / d, aw, bw, ar, br));
    let n = safe_normalize(carried(smooth_n, aw, bw, ar, br));
    var w = walk(i.rest, dir, n, s, 0.0, 10);
    if (!w.hit) {
        // Past the rim of something round there is no cell: that makes its outline a row of cubes.
        if (!still && dot(dir, n) > -0.36) {
            discard;
        }
        w.mid = (floor(i.rest / s) + 0.5) * s;
        w.face = n;
        w.edge = 0.5;
    }
    var base = surf.albedo;
    if (textured) {
        // One colour to a cell: the texture's at its middle.
        let v = w.mid - i.rest;
        let c = cross(ar, br);
        let area = max(length(c), 1e-12);
        let m = c / area;
        let uv = i.uv + ax * (dot(v, cross(br, m)) / area) + bx * (dot(v, cross(m, ar)) / area);
        let wide = max(0.6 * s / max(max(length(ar), length(br)), 1e-6), 1.0);
        base = textureSampleGrad(base_tex, mat_smp, uv, ax * wide, bx * wide).rgb;
    }
    base = saturated(base, 1.22) * mix(1.0, 0.6, clamp(surf.metal * 3.0, 0.0, 1.0));
    let face = safe_normalize(carried(w.face, ar, br, aw, bw));
    return voxel_light(base, face, w, s, d, shadow(i.world, smooth_n));
}

fn voxel_ground(world: vec3f, n: vec3f, tint: vec3f, sh: f32) -> vec3f {
    let to = world - g.camera_pos.xyz;
    let d = length(to);
    let s = cell_size(0.036, d);
    let bare = smoothstep(1.0, 1.32, tint.r / max(tint.g, 1e-3));
    var w = walk(world, to / d, n, s, step(bare, 0.6), 14);
    if (!w.hit) {
        w.mid = (floor(world / s) + 0.5) * s;
        w.face = vec3f(0.0, 1.0, 0.0);
        w.edge = 0.5;
    }
    let p = w.mid.xz;
    let h = hash22(floor(p / s) + 11.0);
    let patch_ = textureSampleLevel(noise_tex, noise_smp, p * 1.3 / 32.0, 0.0).r;
    var grass = mix(vec3f(0.1, 0.2, 0.035), vec3f(0.22, 0.34, 0.06), patch_ + 0.35 * (h.x - 0.5));
    // Here and there a flower, one cell big.
    grass = mix(grass, mix(vec3f(0.85, 0.7, 0.12), vec3f(0.75, 0.3, 0.4), step(0.5, h.x)), step(0.985, h.y) * step(0.5, w.face.y));
    let earth = mix(vec3f(0.27, 0.17, 0.095), vec3f(0.4, 0.27, 0.16), patch_ + 0.4 * (h.x - 0.5));
    return voxel_light(mix(grass, earth, step(0.5, bare + 0.5 * (h.y - 0.5))), w.face, w, s, d, sh);
}

fn voxel_sky(dir: vec3f) -> vec3f {
    var col = mix(g.bg_bottom.rgb, g.bg_top.rgb, smoothstep(0.0, 0.55, dir.y));
    let l = normalize(g.light_dir.xyz);
    let side = normalize(cross(l, vec3f(0.0, 1.0, 0.0)));
    let q = abs(vec2f(dot(dir, side), dot(dir, cross(side, l))));
    if (dot(dir, l) > 0.0 && max(q.x, q.y) < 0.055) {
        col = vec3f(3.0, 2.7, 2.0);
    }
    if (dir.y > 0.02) {
        // Clouds of flat boxes: seen from below, and a little of their sides.
        for (var k = 0; k < 3; k++) {
            let p = dir.xz / dir.y * (1.0 + 0.045 * f32(k)) * 2.6 + vec2f(g.params.x * 0.012, 0.0);
            let c = floor(p * 2.2);
            let f = textureSampleLevel(noise_tex, noise_smp, c * 0.42 / 32.0, 0.0).r;
            if (f > 0.56) {
                let shade_ = mix(0.8, 1.0, f32(k) * 0.5);
                return mix(col, vec3f(0.95, 0.96, 1.0) * shade_, 0.9 * smoothstep(0.04, 0.2, dir.y));
            }
        }
    }
    return col;
}

// ---------------------------------------------------------------- artistic styles

fn hash31(p: vec3f) -> f32 {
    let q = vec3u(bitcast<u32>(i32(floor(p.x))), bitcast<u32>(i32(floor(p.y))), bitcast<u32>(i32(floor(p.z))));
    return f32(hash_u32(q.x ^ hash_u32(q.y ^ hash_u32(q.z ^ 0x9E3779B9u))) & 0xFFFFu) / 65535.0;
}

// Smooth value noise in 0..1 over rest-pose space.
fn vnoise3(p: vec3f) -> f32 {
    let i = floor(p);
    let f = p - i;
    let u = f * f * (3.0 - 2.0 * f);
    let a = mix(mix(hash31(i), hash31(i + vec3f(1.0, 0.0, 0.0)), u.x), mix(hash31(i + vec3f(0.0, 1.0, 0.0)), hash31(i + vec3f(1.0, 1.0, 0.0)), u.x), u.y);
    let b = mix(mix(hash31(i + vec3f(0.0, 0.0, 1.0)), hash31(i + vec3f(1.0, 0.0, 1.0)), u.x), mix(hash31(i + vec3f(0.0, 1.0, 1.0)), hash31(i + vec3f(1.0, 1.0, 1.0)), u.x), u.y);
    return mix(a, b, u.z);
}

fn fbm3(p: vec3f) -> f32 {
    return 0.5 * vnoise3(p) + 0.3 * vnoise3(p * 2.03 + vec3f(5.1)) + 0.2 * vnoise3(p * 4.11 + vec3f(9.7));
}

// Shading of one surface point in an artistic style. `rest` is a rest-pose position (metres),
// so noise sticks to the body as it moves.
fn style_shade(albedo: vec3f, world: vec3f, n_in: vec3f, rest: vec3f, rough: f32) -> vec3f {
    let mode = eff_mode();
    let n = normalize(n_in);
    let v = normalize(g.camera_pos.xyz - world);
    let l = normalize(g.light_dir.xyz);
    let ndl = dot(n, l);
    let ndv = max(dot(n, v), 0.0);
    let sh = shadow(world, n);
    let amb = mix(g.ground_amb.rgb, g.sky.rgb, n.y * 0.5 + 0.5);
    let light = g.light_color.rgb;
    if (mode == MODE_TOON) {
        // Two tones with a crisp terminator; shadows hue-shifted cool, a rim band, an ink line.
        let lit = smoothstep(-0.02, 0.04, ndl) * smoothstep(0.35, 0.6, sh);
        let shade_col = albedo * (amb * 1.15 + vec3f(0.08, 0.07, 0.1)) * vec3f(0.86, 0.84, 0.98);
        let lit_col = albedo * (amb * 0.6 + light * 0.95);
        var col = mix(shade_col, lit_col, lit);
        let rim = smoothstep(0.58, 0.64, 1.0 - ndv) * (0.35 + 0.65 * lit);
        col += (light * 0.25 + g.sky.rgb * 0.2) * albedo * rim;
        let h = normalize(l + v);
        let spec = smoothstep(0.985, 0.99, dot(n, h)) * step(rough, 0.45) * lit;
        col += light * spec * 0.8;
        let ink = smoothstep(0.74, 0.8, 1.0 - ndv);
        return mix(col, albedo * 0.08, ink);
    }
    if (mode == MODE_PAINTERLY) {
        // Gouache: three soft bands whose edges wobble like brush strokes, warm lights, cool
        // violet shadows, and patchy pigment.
        let brush = fbm3(rest * vec3f(30.0, 70.0, 30.0)) - 0.5;
        let b = clamp((ndl * 0.5 + 0.5) * mix(0.5, 1.0, sh) + brush * 0.4, 0.0, 1.0);
        let k = b * 3.0;
        let band = (floor(k) + smoothstep(0.42, 0.58, fract(k))) / 3.0;
        let pigment = albedo * (0.82 + 0.36 * fbm3(rest * 14.0 + vec3f(3.0)));
        let cool = mix(pigment, vec3f(0.30, 0.26, 0.55) * dot(pigment, vec3f(0.35, 0.5, 0.15)) * 2.0, 0.55);
        let warm = pigment * vec3f(1.06, 1.0, 0.9);
        var col = mix(cool * (amb * 0.8 + 0.05), warm * (amb * 0.4 + light * 1.0), band);
        // A darker pigment edge where one band meets the next, like a gouache wash drying.
        col *= 1.0 - 0.18 * (1.0 - abs(fract(k) - 0.5) * 2.0) * step(0.6, b * 0.0 + 1.0) * smoothstep(0.3, 0.5, fract(k)) * (1.0 - smoothstep(0.5, 0.7, fract(k)));
        let rim = smoothstep(0.55, 0.85, 1.0 - ndv);
        col += g.sky.rgb * pigment * rim * 0.25;
        return col;
    }
    // Plush: felted soft toy. Deep wrap-around light, a velvet sheen toward the silhouette and
    // gentle felt mottling.
    let felt = 0.9 + 0.14 * fbm3(rest * 140.0) + 0.06 * (vnoise3(rest * 900.0) - 0.5);
    let base = albedo * felt;
    let wrap = clamp((ndl + 0.6) / 1.6, 0.0, 1.0);
    var col = base * (amb * 1.05 + light * wrap * mix(0.45, 1.0, sh));
    let sheen = pow(1.0 - ndv, 2.2);
    col += min(base * 1.6 + vec3f(0.05), vec3f(1.0)) * (light * 0.25 + g.sky.rgb * 0.35) * sheen;
    return col;
}

// ---------------------------------------------------------------- shell fur
//
// Ported from Ontogen's mesh.wgsl. The furred mesh is drawn once per shell (instance i is shell
// i + 1 of cu.fur.w). A shell vertex moves out along a strand direction that starts at the
// skinned normal and bends toward gravity as it rises, by the fur map droop (B). Its height is
// shell height times the fur length at the vertex (fur map R times cu.fur.x metres). Strand
// coverage is a jittered grid of tapered strands over the UV layout (cu.fur.y cells per UV unit),
// clumped by the fur map A channel; it becomes MSAA sample-mask bits, so the coat antialiases
// without blending and every shell writes depth. Nothing here depends on time.

struct FurOut {
    @builtin(position) clip: vec4f,
    @location(0) world: vec3f,
    @location(1) normal: vec3f,
    @location(2) uv: vec2f,
    @location(3) strand: vec3f,
    // x shell height (0 root, 1 tip), y fur-map length share at the vertex.
    @location(4) shell: vec2f,
    // Surface metres per UV unit around the vertex, relative to the mesh (strand sizing).
    @location(5) uv_scale: f32,
    // Rest-pose position of the skin point (stable noise for the styles).
    @location(6) rest: vec3f,
};

struct FurFragOut {
    @location(0) color: vec4f,
    @builtin(sample_mask) mask: u32,
};

fn hash_u32(x: u32) -> u32 {
    var h: u32 = x * 747796405u + 2891336453u;
    h = ((h >> ((h >> 28u) + 4u)) ^ h) * 277803737u;
    return (h >> 22u) ^ h;
}

// Four uniform values in 0..1 for the integer cell `c`.
fn cell_hash(c: vec2f, salt: u32) -> vec4f {
    let ix: u32 = bitcast<u32>(i32(c.x));
    let iy: u32 = bitcast<u32>(i32(c.y));
    let a: u32 = hash_u32(ix ^ hash_u32(iy ^ salt));
    let b: u32 = hash_u32(a ^ 0x68E31DA4u);
    let d: u32 = hash_u32(b ^ 0xB5297A4Du);
    let e: u32 = hash_u32(d ^ 0x1B56C4E9u);
    return vec4f(f32(a & 0xFFFFu), f32(b & 0xFFFFu), f32(d & 0xFFFFu), f32(e & 0xFFFFu)) / 65535.0;
}

// A shell vertex at height `h`. `push` moves the clip position away from the key light by that
// many fur lengths (shadow pass), so the coat shadows the floor and other parts of the body but
// not the surface right under it.
fn fur_vertex(v: VIn, h: f32, to_clip: mat4x4f, push: f32) -> FurOut {
    let m = skin(v);
    let wp = (m * vec4f(v.pos, 1.0)).xyz;
    let wn = safe_normalize((m * vec4f(v.normal, 0.0)).xyz);
    let fur_s = textureSampleLevel(fur_tex, mat_smp, v.uv, 0.0);
    let len = fur_s.r * cu.fur.x;
    let droop = fur_s.b;
    // Comb direction: gravity by the droop, kept in the tangent plane (the scene has no surface
    // flow vector, so gravity is the only direction strands bend toward).
    let comb0 = vec3f(0.0, -1.0, 0.0) * droop;
    let comb1 = comb0 - wn * dot(comb0, wn);
    let comb_len = length(comb1);
    var comb_dir = vec3f(0.0);
    if (comb_len > 0.0001) {
        comb_dir = comb1 / comb_len;
    }
    // Strands leave the skin along the normal and bend toward the comb as they rise.
    let lean = (0.5 + 1.6 * droop) * h * smoothstep(0.0, 0.15, comb_len);
    let dir = safe_normalize(wn + comb_dir * lean);
    let p = wp + dir * (len * h);
    let p_clip = p - g.light_dir.xyz * (len * push);
    var out: FurOut;
    out.clip = to_clip * vec4f(p_clip, 1.0);
    out.world = p;
    out.normal = wn;
    out.uv = v.uv;
    out.strand = dir;
    out.shell = vec2f(h, fur_s.r);
    out.uv_scale = select(1.0, v.aux.z, v.aux.z > 0.0);
    out.rest = v.pos;
    return out;
}

@vertex
fn vs_fur(v: VIn, @builtin(instance_index) shell: u32) -> FurOut {
    if (eff_mode() >= MODE_STYLE_FIRST) {
        // Styles draw a single smooth hull at the coat's surface.
        return fur_vertex(v, COAT_HULL, g.view_proj, 0.0);
    }
    let count = max(cu.fur.w, 1.0);
    return fur_vertex(v, (f32(shell) + 1.0) / count, g.view_proj, 0.0);
}

// The shadow pass draws max(floor(shells / 4), 2) shells.
@vertex
fn vs_fur_shadow(v: VIn, @builtin(instance_index) shell: u32) -> FurOut {
    let count = max(floor(cu.fur.w / 4.0), 2.0);
    return fur_vertex(v, (f32(shell) + 1.0) / count, g.light_vp, 1.2);
}

// Coverage 0..1 of one jittered grid of strands at root-space point `r` (in strand cells) and
// height `h`, and the strand's own random value (for colour variation). `reach` is the local fur
// length in shell units, `k` the clump convergence and `aa` the filter width in strand cells.
fn strand_layer(r: vec2f, offset: vec2f, salt: u32, h: f32, reach: f32, density: f32, aa: f32, k: f32) -> vec2f {
    let q = r + offset;
    let cell = floor(q);
    let f = q - cell;
    let rnd = cell_hash(cell, salt);
    let centre = vec2f(0.5) + (rnd.xy - vec2f(0.5)) * 0.4;
    let d = length(f - centre);
    let strand_len = reach * mix(0.55, 1.0, rnd.z);
    let t = h / max(strand_len, 0.0001);
    let present = step(rnd.w, density) * step(t, 1.0);
    // A strand is a thin taper: about a third of its cell wide at the root, a point at the tip.
    let radius = 0.17 * pow(max(1.0 - t, 0.0), 0.7) / max(1.0 - 0.5 * k, 0.5);
    let cov = 1.0 - smoothstep(radius - aa, radius + aa, d);
    return vec2f(cov * present, fract(rnd.x * 7.31 + rnd.y * 3.17));
}

// Strands of one level of detail: three interleaved jittered grids at `r` (strand cells).
fn strand_level(r: vec2f, salt: u32, h: f32, reach: f32, density: f32, aa: f32, k: f32) -> vec2f {
    let a = strand_layer(r, vec2f(0.0, 0.0), 11u + salt, h, reach, density, aa, k);
    let b = strand_layer(r, vec2f(0.5, 0.27), 23u + salt, h, reach, density, aa, k);
    let c = strand_layer(r, vec2f(0.21, 0.63), 37u + salt, h, reach, density, aa, k);
    var best = a;
    if (b.x > best.x) { best = b; }
    if (c.x > best.x) { best = c; }
    return best;
}

// Smallest strand cell on screen, in pixels. Finer strands than this turn into speckle, so the
// strand grid coarsens by powers of two as the coat recedes (level of detail).
const FUR_MIN_CELL_PX: f32 = 3.0;

// Strand coverage of a shell point (x) and the covering strand's random value (y). The first
// shell is a closed undercoat so no bare skin shows between roots. Needs uniform control flow.
fn strand_coverage(uv: vec2f, h: f32, fur_s: vec4f, len_v: f32, uv_scale: f32) -> vec2f {
    let q = uv * cu.fur.y;
    let clump_cells = 5.0;
    let ci = floor(q / clump_cells);
    let ch = cell_hash(ci, 7u);
    let centre = (ci + vec2f(0.5) + (ch.xy - vec2f(0.5)) * 0.4) * clump_cells;
    // Strands lean a little toward the centre of their clump as they rise.
    let k = clamp(fur_s.a * 0.35 * h, 0.0, 0.35);
    let r = (q - centre * k) / (1.0 - k);
    // Level of detail, in powers of two of the strand cell: the grid is never warped, so strand
    // size changes only by blending neighbouring levels. The surface scale picks a finer level
    // where the UV layout is stretched (strands keep their size in metres), and the screen picks a
    // coarser one where cells would be under FUR_MIN_CELL_PX (no speckle).
    let cells_per_px = max(length(fwidth(r)), 1e-6);
    let lod = clamp(max(-log2(max(uv_scale, 0.01)), log2(cells_per_px * FUR_MIN_CELL_PX)), -5.0, 8.0);
    let l0 = floor(lod);
    let blend = smoothstep(0.25, 0.75, lod - l0);
    let r0 = r * exp2(-l0);
    let r1 = r0 * 0.5;
    let aa0 = clamp(0.6 * cells_per_px * exp2(-l0), 0.02, 0.5);
    let aa1 = clamp(0.3 * cells_per_px * exp2(-l0), 0.02, 0.5);
    // The texel length relative to the vertex length that placed this shell.
    let reach = clamp(fur_s.r / max(len_v, 0.0001), 0.0, 1.0);
    let s0 = strand_level(r0, u32(l0 + 8.0) * 101u, h, reach, fur_s.g, aa0, k);
    let s1 = strand_level(r1, u32(l0 + 9.0) * 101u, h, reach, fur_s.g, aa1, k);
    let cov = mix(s0.x, s1.x, blend);
    let rnd = select(s0.y, s1.y, blend > 0.5);
    let present = step(0.004, fur_s.r) * step(0.004, len_v);
    let under = 1.0 - step(1.5 / max(cu.fur.w, 1.0), h);
    return vec2f(max(cov, under) * present, rnd);
}

@fragment
fn fs_fur(i: FurOut) -> FurFragOut {
    // Texture reads and the strand pattern derivatives first: they need uniform control flow.
    let base_s = textureSample(base_tex, mat_smp, i.uv);
    let mr_s = textureSample(mr_tex, mat_smp, i.uv);
    let fur_s = textureSample(fur_tex, mat_smp, i.uv);
    let h = i.shell.x;
    let cov_r = strand_coverage(i.uv, h, fur_s, i.shell.y, i.uv_scale);
    if (eff_mode() >= MODE_STYLE_FIRST) {
        // The sculpted coat: solid wherever there is fur, shaded in the style.
        if (fur_s.r < 0.004 || i.shell.y < 0.004) {
            discard;
        }
        var so: FurFragOut;
        so.mask = (1u << FUR_SAMPLES) - 1u;
        let tip = 0.5 * cu.fur.z;
        let lighter = min(saturate_colour(base_s.rgb, 1.12) * 1.3 + vec3f(0.03), vec3f(1.0));
        so.color = vec4f(style_shade(mix(base_s.rgb, lighter, tip), i.world, i.normal, i.rest, clamp(mr_s.g, 0.04, 1.0)), 1.0);
        return so;
    }
    let cov = cov_r.x;
    let bits_on = min(u32(round(clamp(cov, 0.0, 1.0) * f32(FUR_SAMPLES))), FUR_SAMPLES);
    if (bits_on == 0u) {
        discard;
    }
    // Partial coverage takes a pixel- and shell-dependent rotation of the sample bits, so shells
    // over one another fill different samples.
    let full = (1u << FUR_SAMPLES) - 1u;
    let bits = (1u << bits_on) - 1u;
    let px = vec2u(i.clip.xy);
    let rot = hash_u32(px.x * 1973u + px.y * 9277u + u32(h * 97.0)) % FUR_SAMPLES;
    var out: FurFragOut;
    out.mask = ((bits << rot) | (bits >> ((FUR_SAMPLES - rot) % FUR_SAMPLES))) & full;

    if (g.params.y == MODE_SILHOUETTE) {
        out.color = vec4f(1.0, 1.0, 1.0, 1.0);
        return out;
    }
    if (g.params.y == MODE_FUR_HEIGHT) {
        // Root blue, middle green, tip red; alternate shells slightly brighter so the slices show.
        let band = 0.8 + 0.2 * f32(u32(round(h * cu.fur.w)) % 2u);
        let c = vec3f(smoothstep(0.4, 1.0, h), 1.0 - abs(2.0 * h - 1.0), 1.0 - smoothstep(0.0, 0.6, h));
        out.color = vec4f(pow(c * band, vec3f(2.2)), 1.0);
        return out;
    }
    if (g.params.y == MODE_FUR_MAP) {
        out.color = vec4f(pow(fur_s.rgb * (0.5 + 0.5 * fur_s.a), vec3f(2.2)), 1.0);
        return out;
    }

    // Strand colour: the albedo, darker deep in the coat (more so where it is dense), lighter and a
    // little more saturated toward the tips.
    let n = safe_normalize(i.normal);
    // Deep in the coat (and in the undercoat) it is darker, as light reaches less of it.
    let depth_dark = mix(0.55, 1.0, smoothstep(0.0, 0.85, h));
    let tip = cu.fur.z * smoothstep(0.35, 1.0, h);
    let lighter = min(saturate_colour(base_s.rgb, 1.12) * 1.3 + vec3f(0.03), vec3f(1.0));
    // Every strand differs a little in brightness and warmth.
    let sr = cov_r.y;
    let vary = (0.84 + 0.32 * sr) * vec3f(1.0 + 0.05 * (sr - 0.5), 1.0, 1.0 - 0.06 * (sr - 0.5));
    let albedo = mix(base_s.rgb, lighter, tip) * depth_dark * vary;
    var surf: Surface;
    surf.albedo = albedo;
    surf.rough = clamp(mr_s.g, 0.04, 1.0);
    surf.metal = clamp(mr_s.b, 0.0, 1.0);
    surf.spec = 0.35;
    surf.sheen = 1.0;
    surf.extra = vec3f(0.0);
    var col = shade(surf, i.world, n);
    // A soft anisotropic sheen along the strands (Kajiya-Kay), kept faint: the coat stays matte.
    let td = safe_normalize(i.strand);
    let v = normalize(g.camera_pos.xyz - i.world);
    let hk = safe_normalize(g.light_dir.xyz + v);
    let th = dot(td, hk);
    let sheen = pow(sqrt(max(1.0 - th * th, 0.0)), 60.0) * 0.05 * h;
    col = col + g.light_color.rgb * (sheen * shadow(i.world, n));
    out.color = vec4f(col, 1.0);
    return out;
}

// Shadow shells keep the outer silhouette of the strands: half-covered points cast, the rest not.
@fragment
fn fs_fur_shadow(i: FurOut) {
    let fur_s = textureSample(fur_tex, mat_smp, i.uv);
    let cov = strand_coverage(i.uv, i.shell.x, fur_s, i.shell.y, i.uv_scale).x;
    if (cov < 0.5) {
        discard;
    }
}

// ---------------------------------------------------------------- overlay lines

struct LIn {
    @location(0) a: vec3f,
    @location(1) b: vec3f,
    @location(2) corner: vec3f,   // x: 0 at a, 1 at b; y: -1 / +1 side; z: width in pixels
    @location(3) color: vec4f,
};

struct LOut {
    @builtin(position) clip: vec4f,
    @location(0) color: vec4f,
};

@vertex
fn vs_line(v: LIn) -> LOut {
    let ca = g.view_proj * vec4f(v.a, 1.0);
    let cb = g.view_proj * vec4f(v.b, 1.0);
    let sa = ca.xy / max(ca.w, 1e-5) * g.viewport.xy * 0.5;
    let sb = cb.xy / max(cb.w, 1e-5) * g.viewport.xy * 0.5;
    var dir = sb - sa;
    let len = length(dir);
    if (len < 1e-5) { dir = vec2f(1.0, 0.0); } else { dir = dir / len; }
    let nrm = vec2f(-dir.y, dir.x);
    let c = mix(ca, cb, v.corner.x);
    let offset = (nrm * v.corner.y + dir * (v.corner.x * 2.0 - 1.0) * 0.5) * v.corner.z * 0.5;
    var o: LOut;
    o.clip = vec4f(c.xy + offset * 2.0 * g.viewport.zw * c.w, c.z, c.w);
    o.color = v.color;
    return o;
}

@fragment
fn fs_line(i: LOut) -> @location(0) vec4f {
    return i.color;
}
