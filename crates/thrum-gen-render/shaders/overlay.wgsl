// Overlay geometry built on the CPU every frame in world space: skeleton lines, joint axes and
// joint dots. Vertices carry their own display-referred colour.
//
// Bindings: group 0 binding 0 is the per-frame uniform (shared layout with the other shaders).
// Vertex inputs: location 0 = position (vec3), location 1 = colour (vec4).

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

struct OverlayIn {
    @location(0) position: vec3<f32>,
    @location(1) color: vec4<f32>,
}

struct OverlayOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) color: vec4<f32>,
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo: vec3<f32> = c / 12.92;
    let hi: vec3<f32> = pow((c + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

// Overlay colours are display-referred; an sRGB target encodes on write, so linearise first.
fn to_target_display(c: vec3<f32>) -> vec3<f32> {
    if (frame.mode.w == 1u) {
        return srgb_to_linear(c);
    }
    return c;
}

@vertex
fn vs_overlay(v: OverlayIn) -> OverlayOut {
    var out: OverlayOut;
    out.clip = frame.view_proj * vec4<f32>(v.position, 1.0);
    out.color = v.color;
    return out;
}

@fragment
fn fs_overlay(in: OverlayOut) -> @location(0) vec4<f32> {
    return vec4<f32>(to_target_display(in.color.rgb), in.color.a);
}
