// Studio background: a full-screen vertical gradient drawn before anything else.
//
// Bindings: group 0 binding 0 is the per-frame uniform (shared layout with the other shaders).
// Colours in `bg_top` / `bg_bottom` are linear.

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
}

@group(0) @binding(0) var<uniform> frame: Frame;

struct BgOut {
    @builtin(position) clip: vec4<f32>,
}

fn linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
    let lo: vec3<f32> = c * 12.92;
    let hi: vec3<f32> = 1.055 * pow(max(c, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.4)) - vec3<f32>(0.055);
    return select(hi, lo, c <= vec3<f32>(0.0031308));
}

// mode.w is 1 when the render target is an sRGB format (the hardware encodes on write).
fn to_target_linear(c: vec3<f32>) -> vec3<f32> {
    if (frame.mode.w == 1u) {
        return c;
    }
    return linear_to_srgb(c);
}

@vertex
fn vs_bg(@builtin(vertex_index) vi: u32) -> BgOut {
    var out: BgOut;
    let p: vec2<f32> = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u));
    out.clip = vec4<f32>(p * 2.0 - vec2<f32>(1.0), 0.0, 1.0);
    return out;
}

@fragment
fn fs_bg(in: BgOut) -> @location(0) vec4<f32> {
    let t: f32 = clamp(in.clip.y / max(frame.viewport.y, 1.0), 0.0, 1.0);
    let c: vec3<f32> = mix(frame.bg_top.rgb, frame.bg_bottom.rgb, t);
    return vec4<f32>(to_target_linear(c), 1.0);
}
