//! Tool family: rendering, cameras, overlays, captures and contact sheets.
use crate::session::{NoParams, Session, ToolError, ToolResult, ToolSpec};
use crate::tool;
use crate::view::Overlays;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};
use thrum_core::camera::{Camera, VIEW_NAMES};
use thrum_core::Vec3;
use thrum_render::RenderMode;

#[derive(Deserialize, JsonSchema, Default)]
struct Frame {
    /// Output PNG path (relative paths go under the session output directory). Default `frame.png`.
    path: Option<String>,
    /// Image size in pixels (default 900 x 900).
    width: Option<u32>,
    height: Option<u32>,
    /// A named camera (front, side, rear, three_quarter, top) framed on the creature,
    /// `current` for the session camera, or a full camera object.
    camera: Option<Value>,
    /// lit, albedo, normals, parts, weights, silhouette, clay, fur_height or fur_map.
    mode: Option<String>,
    /// Diagnostic overlays to draw; `true` enables all of them.
    overlays: Option<Value>,
    /// Frame on / restrict to this creature.
    creature: Option<String>,
    /// Render only that creature, hiding others and props.
    isolate: Option<bool>,
    /// Use an orthographic projection for named cameras.
    ortho: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
struct Views {
    /// Output directory (default `views`).
    dir: Option<String>,
    creature: Option<String>,
    /// Which named views (default: all five).
    views: Option<Vec<String>>,
    mode: Option<String>,
    size: Option<u32>,
    ortho: Option<bool>,
    /// Also write a labelled contact sheet `contact.png` (default true).
    contact_sheet: Option<bool>,
    /// Render the creature alone on its current pose (default true).
    isolate: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
struct Turntable {
    dir: Option<String>,
    creature: Option<String>,
    /// Number of frames around the full circle (default 12).
    frames: Option<u32>,
    size: Option<u32>,
    mode: Option<String>,
    /// Camera elevation in radians (default 0.25).
    pitch: Option<f32>,
}

#[derive(Deserialize, JsonSchema)]
struct Sequence {
    dir: Option<String>,
    /// Simulated seconds to capture (the simulation is advanced).
    seconds: f32,
    /// Capture every Nth tick (default 6, i.e. 10 frames per second).
    every: Option<u32>,
    size: Option<u32>,
    camera: Option<Value>,
    mode: Option<String>,
    overlays: Option<Value>,
    creature: Option<String>,
    /// Keep the camera centred on the creature as it moves (default true).
    follow: Option<bool>,
    /// Write a contact sheet of up to this many evenly spaced frames (default 12; 0 for none).
    contact_frames: Option<u32>,
    /// Save every frame PNG (default true). When false only the contact sheet is written.
    save_frames: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
struct ContactSheet {
    /// PNG files to tile, in order.
    images: Vec<String>,
    /// Labels (default: file stems).
    labels: Option<Vec<String>>,
    path: String,
    cols: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
struct CameraSet {
    /// A named view framed on the creature, or omit to adjust fields.
    view: Option<String>,
    creature: Option<String>,
    target: Option<[f32; 3]>,
    yaw: Option<f32>,
    pitch: Option<f32>,
    distance: Option<f32>,
    fov_y: Option<f32>,
    /// Orthographic half height in metres; 0 switches back to perspective.
    ortho_half_height: Option<f32>,
}

#[derive(Deserialize, JsonSchema)]
struct Closeup {
    creature: Option<String>,
    /// Mesh part to look at: a substring of a part name (`creature.inspect` lists the parts).
    /// Default: the part with the most vertices.
    part: Option<String>,
    /// Where along the part, from its root (0) to its tip (1). Default 0.5.
    along: Option<f32>,
    /// Which way the chosen skin point faces: `left`, `right`, `up`, `down`, `front` or `back`
    /// in the creature's own frame, or a world direction `[x, y, z]`. Default `left`.
    facing: Option<Value>,
    /// Camera distances from the skin in metres. Several give a zoom strip and a contact sheet.
    /// Default `[0.3, 0.1, 0.04, 0.015]`. A distance shorter than the fur there puts the camera
    /// inside the coat.
    distances: Option<Vec<f32>>,
    /// Tilt of the view away from the skin normal, in degrees: 0 looks straight down into the
    /// coat, 75 to 85 grazes along it and shows the shell layering. Default 0.
    tilt_deg: Option<f32>,
    /// Vertical field of view in degrees (default 40).
    fov_deg: Option<f32>,
    /// lit, albedo, normals, parts, weights, silhouette, clay, fur_height or fur_map.
    mode: Option<String>,
    /// Output directory (default `closeup`).
    dir: Option<String>,
    /// Image size in pixels (default 640).
    size: Option<u32>,
}

/// A skin point of a creature in its current pose: the vertex of `part` nearest `along` whose
/// skinned normal faces `facing` best. Returns the world position, normal, and the part's name.
fn skin_point(c: &thrum_sim::Creature, part: Option<&str>, along: f32, facing: Vec3) -> Result<(Vec3, Vec3, String, usize), ToolError> {
    let mesh = &c.assets.mesh;
    let part_ix = match part {
        Some(name) => {
            let want = name.to_ascii_lowercase();
            mesh.parts
                .iter()
                .position(|p| p.to_ascii_lowercase().contains(&want))
                .ok_or_else(|| ToolError::invalid(format!("no part matches `{name}`; parts: {:?}", mesh.parts)))?
        }
        None => {
            let mut counts = vec![0usize; mesh.parts.len()];
            for vp in &mesh.vertex_part {
                counts[*vp as usize] += 1;
            }
            counts.iter().enumerate().max_by_key(|(_, n)| **n).map(|(i, _)| i).ok_or_else(|| ToolError::invalid("the creature has no mesh parts"))?
        }
    };
    let mats = c.skin_matrices();
    let skin = |v: &thrum_core::mesh::Vertex| -> (Vec3, Vec3) {
        let (mut p, mut n) = (Vec3::ZERO, Vec3::ZERO);
        let mut wsum = 0.0;
        for k in 0..4 {
            let w = v.weights[k];
            if w <= 0.0 {
                continue;
            }
            let m = mats.get(v.joints[k] as usize).copied().unwrap_or(thrum_core::Mat4::IDENTITY);
            p += m.transform_point3(Vec3::from(v.pos)) * w;
            n += m.transform_vector3(Vec3::from(v.normal)) * w;
            wsum += w;
        }
        if wsum <= 0.0 {
            let m = c.frame.root.to_mat4();
            return (m.transform_point3(Vec3::from(v.pos)), m.transform_vector3(Vec3::from(v.normal)).normalize_or_zero());
        }
        (p / wsum, n.normalize_or_zero())
    };
    let mut best: Option<(f32, Vec3, Vec3, usize)> = None;
    for window in [0.08f32, 0.2, 1.0] {
        for (i, v) in mesh.vertices.iter().enumerate() {
            if mesh.vertex_part.get(i).copied() != Some(part_ix as u16) || (mesh.vertex_u.get(i).copied().unwrap_or(0.5) - along).abs() > window {
                continue;
            }
            let (p, n) = skin(v);
            let score = n.dot(facing);
            if best.map(|b| score > b.0).unwrap_or(true) {
                best = Some((score, p, n, i));
            }
        }
        if best.is_some() {
            break;
        }
    }
    let (_, p, n, vi) = best.ok_or_else(|| ToolError::invalid(format!("part `{}` has no vertices", mesh.parts[part_ix])))?;
    Ok((p, n, mesh.parts[part_ix].clone(), vi))
}

/// Metres of rest-pose surface per unit of UV around vertex `vi` (square root of the ratio of the
/// surrounding triangles' world area to their UV area), or `None` without UVs.
fn uv_metres_at(mesh: &thrum_core::mesh::SkinnedMesh, vi: usize) -> Option<f32> {
    let (mut world, mut uv) = (0.0f32, 0.0f32);
    for t in mesh.indices.chunks_exact(3) {
        if !t.contains(&(vi as u32)) {
            continue;
        }
        let v = |k: usize| &mesh.vertices[t[k] as usize];
        let (a, b, c) = (Vec3::from(v(0).pos), Vec3::from(v(1).pos), Vec3::from(v(2).pos));
        world += 0.5 * (b - a).cross(c - a).length();
        let (ua, ub, uc) = (thrum_core::Vec2::from(v(0).uv), thrum_core::Vec2::from(v(1).uv), thrum_core::Vec2::from(v(2).uv));
        uv += 0.5 * (ub - ua).perp_dot(uc - ua).abs();
    }
    (uv > 1e-12).then(|| (world / uv).sqrt())
}

fn closeup(s: &mut Session, p: Closeup) -> ToolResult {
    let id = s.pick(&p.creature)?;
    let mode = parse_mode(&p.mode, RenderMode::Lit)?;
    let c = s.creature(&id)?;
    let local = |v: Vec3| c.frame.root.r * v;
    let facing = match &p.facing {
        None => local(Vec3::X),
        Some(Value::String(name)) => match name.as_str() {
            "left" => local(Vec3::X),
            "right" => local(-Vec3::X),
            "up" => Vec3::Y,
            "down" => -Vec3::Y,
            "front" => local(Vec3::Z),
            "back" => local(-Vec3::Z),
            other => return Err(ToolError::invalid(format!("facing `{other}`: use left, right, up, down, front, back or [x, y, z]"))),
        },
        Some(v) => Vec3::from(serde_json::from_value::<[f32; 3]>(v.clone()).map_err(|e| ToolError::invalid(format!("facing: {e}")))?),
    }
    .normalize_or_zero();
    let along = p.along.unwrap_or(0.5).clamp(0.0, 1.0);
    let (point, normal, part, vi) = skin_point(c, p.part.as_deref(), along, facing)?;
    let uv_metres = uv_metres_at(&c.assets.mesh, vi);
    // Tilt the view about an axis in the skin's tangent plane (horizontal where possible), so a
    // grazing view looks along the coat.
    let tilt = p.tilt_deg.unwrap_or(0.0).clamp(0.0, 89.0).to_radians();
    let axis = {
        let a = normal.cross(Vec3::Y);
        if a.length_squared() > 1e-6 {
            a.normalize()
        } else {
            normal.cross(Vec3::X).normalize()
        }
    };
    let view_dir = (thrum_core::Quat::from_axis_angle(axis, tilt) * normal).normalize();
    let distances = p.distances.unwrap_or_else(|| vec![0.3, 0.1, 0.04, 0.015]);
    if distances.is_empty() || distances.iter().any(|d| !(d.is_finite() && *d > 0.0)) {
        return Err(ToolError::invalid("distances must be positive"));
    }
    let size = p.size.unwrap_or(640);
    let dir = p.dir.unwrap_or_else(|| "closeup".into());
    let fov = p.fov_deg.unwrap_or(40.0).clamp(5.0, 120.0).to_radians();
    let mut tiles = Vec::new();
    let mut shots = Vec::new();
    for (i, d) in distances.iter().enumerate() {
        let cam = Camera {
            target: point,
            yaw: view_dir.x.atan2(view_dir.z),
            pitch: view_dir.y.clamp(-1.0, 1.0).asin(),
            distance: *d,
            fov_y: fov,
            ortho_half_height: None,
            near: (d * 0.05).clamp(0.0005, 0.02),
            far: 60.0,
        };
        let img = s.render(cam, mode, size, size, &Overlays::default(), None, true)?;
        let path = s.out_path(&format!("{dir}/closeup_{i:02}.png"))?;
        save(&img, &path)?;
        // Width of the view at the skin, so a reader can tell strand sizes.
        let span = 2.0 * d * (fov * 0.5).tan();
        shots.push(json!({"path": path, "distance": d, "view_width_m": span, "camera": cam}));
        tiles.push((format!("{:.0} MM AWAY, {:.0} MM WIDE", d * 1000.0, span * 1000.0), img));
    }
    let mut result = json!({"creature": id, "part": part, "point": point, "normal": normal, "uv_metres_here": uv_metres, "mode": mode.name(), "shots": shots});
    if tiles.len() > 1 {
        let sheet = thrum_reference::contact_sheet(&tiles, (tiles.len() as u32).min(4));
        let path = s.out_path(&format!("{dir}/contact.png"))?;
        save(&sheet, &path)?;
        result["contact_sheet"] = json!(path);
    }
    Ok(result)
}

#[derive(Deserialize, JsonSchema)]
struct OverlaySet {
    /// `true` / `false` for all overlays, or an object naming individual ones.
    overlays: Value,
}

#[derive(Deserialize, JsonSchema)]
struct ModeSet {
    mode: String,
}

pub fn parse_mode(m: &Option<String>, default: RenderMode) -> Result<RenderMode, ToolError> {
    match m {
        None => Ok(default),
        Some(m) => RenderMode::parse(m).ok_or_else(|| ToolError::invalid(format!("unknown render mode `{m}`; known: {:?}", RenderMode::ALL.map(|x| x.name())))),
    }
}

pub fn parse_overlays(v: &Option<Value>, default: Overlays) -> Result<Overlays, ToolError> {
    match v {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(true)) => Ok(Overlays::all()),
        Some(Value::Bool(false)) => Ok(Overlays::default()),
        Some(v) => serde_json::from_value(v.clone()).map_err(|e| ToolError::invalid(format!("overlays: {e}"))),
    }
}

/// Resolve a camera parameter against a creature's bounds.
pub fn resolve_camera(s: &Session, v: &Option<Value>, creature: Option<&str>, ortho: bool) -> Result<Camera, ToolError> {
    let framed = |name: &str| -> Result<Camera, ToolError> {
        let (lo, hi) = match creature {
            Some(id) => s.creature_bounds(id)?,
            None => (Vec3::new(-0.3, 0.0, -0.3), Vec3::new(0.3, 0.45, 0.3)),
        };
        let mut c = Camera::named(name, lo, hi).ok_or_else(|| ToolError::invalid(format!("unknown view `{name}`; known: {VIEW_NAMES:?} or `current`")))?;
        if ortho {
            c.ortho_half_height = Some(1.0);
            c.frame(lo, hi);
        }
        Ok(c)
    };
    match v {
        None | Some(Value::Null) => match creature {
            Some(_) => framed("three_quarter"),
            None => Ok(s.camera),
        },
        Some(Value::String(name)) if name == "current" => Ok(s.camera),
        Some(Value::String(name)) => framed(name),
        Some(obj) => serde_json::from_value(obj.clone()).map_err(|e| ToolError::invalid(format!("camera: {e}"))),
    }
}

fn save(img: &image::RgbaImage, path: &std::path::Path) -> Result<(), ToolError> {
    img.save(path).map_err(|e| ToolError::failed(format!("cannot write {}: {e}", path.display())))
}

/// Fraction of non-background pixels, a cheap sanity signal that something was drawn.
fn coverage(s: &mut Session, camera: Camera, w: u32, h: u32, only: Option<&str>) -> Result<f32, ToolError> {
    let sil = s.render(camera, RenderMode::Silhouette, w.min(256), h.min(256), &Overlays::default(), only, false)?;
    let on = sil.pixels().filter(|p| p.0[0] > 127).count();
    Ok(on as f32 / (sil.width() * sil.height()) as f32)
}

fn frame(s: &mut Session, p: Frame) -> ToolResult {
    let creature = match &p.creature {
        Some(c) => Some(s.creature(c)?.id.clone()),
        None => s.world.creatures.first().map(|c| c.id.clone()),
    };
    let camera = resolve_camera(s, &p.camera, creature.as_deref(), p.ortho.unwrap_or(false))?;
    let mode = parse_mode(&p.mode, s.mode)?;
    let overlays = parse_overlays(&p.overlays, s.overlays)?;
    let (w, h) = (p.width.unwrap_or(900), p.height.unwrap_or(p.width.unwrap_or(900)));
    let isolate = p.isolate.unwrap_or(false);
    let only = if isolate { creature.as_deref() } else { None };
    let img = s.render(camera, mode, w, h, &overlays, only, !isolate)?;
    let path = s.out_path(&p.path.unwrap_or_else(|| "frame.png".into()))?;
    save(&img, &path)?;
    let cov = coverage(s, camera, w, h, only)?;
    Ok(
        json!({"path": path, "width": img.width(), "height": img.height(), "mode": mode.name(), "camera": camera, "tick": s.world.tick, "creature_coverage": cov, "backend": s.adapter.backend}),
    )
}

#[derive(Deserialize, JsonSchema)]
struct Video {
    /// Output file, normally ending in `.mp4` (relative paths go under the session output directory).
    path: String,
    /// Simulated seconds to capture (the simulation is advanced).
    seconds: f32,
    /// Frames per second: 60, 30, 20, 15, 12 or 10 (default 30). Playback is real time.
    fps: Option<u32>,
    /// Frame size in pixels (default 960 x 720). Odd sizes are rounded down to even.
    width: Option<u32>,
    height: Option<u32>,
    /// A named camera, `current`, or a camera object. With `follow`, a camera object's target is an offset from the creature.
    camera: Option<Value>,
    mode: Option<String>,
    overlays: Option<Value>,
    creature: Option<String>,
    /// Keep the camera on the creature as it moves (default true).
    follow: Option<bool>,
    /// How quickly the camera catches up with the creature, in 1/s (default 3; 0 locks it rigidly).
    follow_rate: Option<f32>,
    /// Path of the ffmpeg executable (default: `ffmpeg` on PATH, or the THRUM_FFMPEG environment variable).
    ffmpeg: Option<String>,
    /// Encoder quality, x264 CRF: lower is better (default 18).
    crf: Option<u32>,
}

fn video(s: &mut Session, p: Video) -> ToolResult {
    use std::io::Write;
    let creature = match &p.creature {
        Some(c) => Some(s.creature(c)?.id.clone()),
        None => s.world.creatures.first().map(|c| c.id.clone()),
    };
    let fps = p.fps.unwrap_or(30);
    if fps == 0 || thrum_sim::TICKS_PER_SECOND as u32 % fps != 0 {
        return Err(ToolError::invalid("fps must divide the 60 Hz simulation rate: 60, 30, 20, 15, 12 or 10"));
    }
    let every = thrum_sim::TICKS_PER_SECOND / fps as u64;
    let (w, h) = ((p.width.unwrap_or(960) / 2 * 2).clamp(64, 3840), (p.height.unwrap_or(720) / 2 * 2).clamp(64, 2160));
    let mode = parse_mode(&p.mode, s.mode)?;
    let overlays = parse_overlays(&p.overlays, s.overlays)?;
    let follow = p.follow.unwrap_or(true);
    let rate = p.follow_rate.unwrap_or(3.0).max(0.0);
    let mut cam = resolve_camera(s, &p.camera, creature.as_deref(), false)?;
    let explicit = matches!(p.camera, Some(Value::Object(_)));
    let offset = match creature.as_ref().and_then(|c| s.world.creature(c)) {
        Some(c) if explicit && follow => {
            let o = cam.target;
            cam.target = c.frame.root.t + o;
            o
        }
        Some(c) => cam.target - c.frame.root.t,
        None => Vec3::ZERO,
    };
    let path = s.out_path(&p.path)?;
    let exe = p.ffmpeg.or_else(|| std::env::var("THRUM_FFMPEG").ok()).unwrap_or_else(|| "ffmpeg".into());
    let mut child = std::process::Command::new(&exe)
        .args(["-y", "-loglevel", "error", "-f", "rawvideo", "-pix_fmt", "rgba"])
        .args(["-s", &format!("{w}x{h}"), "-r", &fps.to_string(), "-i", "-"])
        .args(["-c:v", "libx264", "-preset", "medium", "-crf", &p.crf.unwrap_or(18).min(51).to_string(), "-pix_fmt", "yuv420p", "-movflags", "+faststart"])
        .arg(&path)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| {
            ToolError::failed(format!("cannot start ffmpeg (`{exe}`): {e}"))
                .with(json!({"hint": "install ffmpeg, or pass `ffmpeg` / set THRUM_FFMPEG; render.sequence writes PNG frames without it"}))
        })?;
    let mut stdin = child.stdin.take().ok_or_else(|| ToolError::failed("ffmpeg stdin unavailable"))?;
    let ticks = (p.seconds.clamp(0.0, 600.0) * thrum_sim::TICKS_PER_SECOND as f32).round() as u64;
    let start = s.world.tick;
    let mut frames = 0u32;
    let mut failure: Option<ToolError> = None;
    for t in 0..=ticks {
        if follow {
            if let Some(c) = creature.as_ref().and_then(|c| s.world.creature(c)) {
                // The camera follows the ground under the creature, not its root: a jump or a
                // gait's bounce then reads against the frame instead of being cancelled by it.
                let r = c.frame.root.t;
                let want = Vec3::new(r.x, s.world.env.terrain.height(r.x, r.z), r.z) + offset;
                let k = if rate <= 0.0 { 1.0 } else { 1.0 - (-rate * thrum_sim::DT).exp() };
                cam.target += (want - cam.target) * k;
            }
        }
        if t % every == 0 {
            match s.render(cam, mode, w, h, &overlays, None, true) {
                Ok(img) => {
                    if let Err(e) = stdin.write_all(img.as_raw()) {
                        failure = Some(ToolError::failed(format!("ffmpeg stopped accepting frames: {e}")));
                        break;
                    }
                    frames += 1;
                }
                Err(e) => {
                    failure = Some(e);
                    break;
                }
            }
        }
        if t < ticks {
            s.step();
        }
    }
    drop(stdin);
    let out = child.wait_with_output().map_err(|e| ToolError::failed(e.to_string()))?;
    if let Some(e) = failure {
        return Err(e.with(json!({"ffmpeg_stderr": String::from_utf8_lossy(&out.stderr)})));
    }
    if !out.status.success() {
        return Err(ToolError::failed("ffmpeg failed to encode the video").with(json!({"ffmpeg_stderr": String::from_utf8_lossy(&out.stderr)})));
    }
    let bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    Ok(
        json!({"path": path, "frames": frames, "fps": fps, "width": w, "height": h, "duration": frames as f32 / fps as f32, "bytes": bytes, "start_tick": start, "end_tick": s.world.tick, "codec": "h264 (libx264), yuv420p"}),
    )
}

pub fn specs() -> Vec<ToolSpec> {
    vec![
        tool!("render.video", "render", "Advance the simulation while encoding the frames to an H.264 MP4 through ffmpeg.", Video, video),
        tool!("render.frame", "render", "Render one frame to a PNG: any camera, render mode and diagnostic overlays.", Frame, frame),
        tool!(
            "render.closeup",
            "render",
            "Zoom onto a creature's skin: a camera outside the coat over a named part, at one or more distances and a tilt from the normal, for inspecting fur and surface detail.",
            Closeup,
            closeup
        ),
        tool!(
            "render.views",
            "render",
            "Multiview capture (front, side, rear, three-quarter, top) of a creature, plus a labelled contact sheet.",
            Views,
            |s, p| {
                let id = s.pick(&p.creature)?;
                let mode = parse_mode(&p.mode, RenderMode::Lit)?;
                let size = p.size.unwrap_or(640);
                let dir = p.dir.unwrap_or_else(|| "views".into());
                let names: Vec<String> = p.views.unwrap_or_else(|| VIEW_NAMES.iter().map(|v| v.to_string()).collect());
                let isolate = p.isolate.unwrap_or(true);
                let mut tiles = Vec::new();
                let mut out = Vec::new();
                for name in &names {
                    let cam = resolve_camera(s, &Some(Value::String(name.clone())), Some(&id), p.ortho.unwrap_or(false))?;
                    let img = s.render(cam, mode, size, size, &Overlays::default(), if isolate { Some(&id) } else { None }, !isolate)?;
                    let path = s.out_path(&format!("{dir}/{name}.png"))?;
                    save(&img, &path)?;
                    out.push(json!({"view": name, "path": path, "camera": cam}));
                    tiles.push((name.clone(), img));
                }
                let mut result = json!({"creature": id, "mode": mode.name(), "views": out});
                if p.contact_sheet.unwrap_or(true) {
                    let sheet = thrum_reference::contact_sheet(&tiles, 3.min(tiles.len() as u32).max(1));
                    let path = s.out_path(&format!("{dir}/contact.png"))?;
                    save(&sheet, &path)?;
                    result["contact_sheet"] = json!(path);
                }
                Ok(result)
            }
        ),
        tool!("render.turntable", "render", "Render a turntable: evenly spaced frames orbiting a creature.", Turntable, |s, p| {
            let id = s.pick(&p.creature)?;
            let mode = parse_mode(&p.mode, RenderMode::Lit)?;
            let size = p.size.unwrap_or(512);
            let frames = p.frames.unwrap_or(12).clamp(2, 180);
            let dir = p.dir.unwrap_or_else(|| "turntable".into());
            let (lo, hi) = s.creature_bounds(&id)?;
            let mut cam = Camera { pitch: p.pitch.unwrap_or(0.25), ..Default::default() };
            cam.frame(lo, hi);
            let mut paths = Vec::new();
            let mut tiles = Vec::new();
            for i in 0..frames {
                cam.yaw = i as f32 / frames as f32 * std::f32::consts::TAU;
                let img = s.render(cam, mode, size, size, &Overlays::default(), Some(&id), false)?;
                let path = s.out_path(&format!("{dir}/turn_{i:03}.png"))?;
                save(&img, &path)?;
                paths.push(path);
                if frames <= 16 || i % (frames / 12).max(1) == 0 {
                    tiles.push((format!("{:.0} DEG", cam.yaw.to_degrees()), img));
                }
            }
            let sheet = thrum_reference::contact_sheet(&tiles, 4);
            let sheet_path = s.out_path(&format!("{dir}/contact.png"))?;
            save(&sheet, &sheet_path)?;
            Ok(json!({"creature": id, "frames": paths, "contact_sheet": sheet_path}))
        }),
        tool!(
            "render.sequence",
            "render",
            "Advance the simulation while capturing frames: an animation frame sequence and a contact sheet of the motion.",
            Sequence,
            |s, p| {
                let creature = match &p.creature {
                    Some(c) => Some(s.creature(c)?.id.clone()),
                    None => s.world.creatures.first().map(|c| c.id.clone()),
                };
                let mode = parse_mode(&p.mode, s.mode)?;
                let overlays = parse_overlays(&p.overlays, s.overlays)?;
                let size = p.size.unwrap_or(480);
                let every = p.every.unwrap_or(6).max(1) as u64;
                let ticks = (p.seconds.clamp(0.0, 600.0) * thrum_sim::TICKS_PER_SECOND as f32).round() as u64;
                let dir = p.dir.unwrap_or_else(|| "sequence".into());
                let follow = p.follow.unwrap_or(true);
                let save_frames = p.save_frames.unwrap_or(true);
                let mut cam = resolve_camera(s, &p.camera, creature.as_deref(), false)?;
                // With `follow`, an explicit camera object's target is an offset from the creature.
                let explicit = matches!(p.camera, Some(Value::Object(_)));
                let offset = match creature.as_ref().and_then(|c| s.world.creature(c)) {
                    Some(_) if explicit && follow => cam.target,
                    Some(c) => cam.target - c.frame.root.t,
                    None => Vec3::ZERO,
                };
                let mut frames: Vec<(u64, image::RgbaImage)> = Vec::new();
                let mut paths = Vec::new();
                let start = s.world.tick;
                for t in 0..=ticks {
                    if t % every == 0 {
                        if follow {
                            if let Some(c) = creature.as_ref().and_then(|c| s.world.creature(c)) {
                                let r = c.frame.root.t;
                                cam.target = Vec3::new(r.x, s.world.env.terrain.height(r.x, r.z), r.z) + offset;
                            }
                        }
                        let img = s.render(cam, mode, size, size, &overlays, None, true)?;
                        if save_frames {
                            let path = s.out_path(&format!("{dir}/frame_{:05}.png", frames.len()))?;
                            save(&img, &path)?;
                            paths.push(path);
                        }
                        frames.push((s.world.tick, img));
                    }
                    if t < ticks {
                        s.step();
                    }
                }
                let mut result = json!({"start_tick": start, "end_tick": s.world.tick, "frames": frames.len(), "frame_paths": paths, "fps": thrum_sim::TICKS_PER_SECOND as f32 / every as f32});
                let want = p.contact_frames.unwrap_or(12) as usize;
                if want > 0 && !frames.is_empty() {
                    let step = (frames.len() as f32 / want as f32).max(1.0);
                    let mut tiles = Vec::new();
                    let mut i = 0.0;
                    while (i as usize) < frames.len() && tiles.len() < want {
                        let (tick, img) = &frames[i as usize];
                        tiles.push((format!("T {:.2}", *tick as f32 * thrum_sim::DT), img.clone()));
                        i += step;
                    }
                    let cols = (tiles.len() as f32).sqrt().ceil().max(1.0) as u32;
                    let sheet = thrum_reference::contact_sheet(&tiles, cols.max(3).min(tiles.len() as u32));
                    let path = s.out_path(&format!("{dir}/contact.png"))?;
                    save(&sheet, &path)?;
                    result["contact_sheet"] = json!(path);
                }
                Ok(result)
            }
        ),
        tool!("render.contact_sheet", "render", "Tile existing PNG files into one labelled contact sheet.", ContactSheet, |s, p| {
            let mut tiles = Vec::new();
            for (i, path) in p.images.iter().enumerate() {
                let full = {
                    let direct = std::path::PathBuf::from(path);
                    if direct.is_absolute() {
                        direct
                    } else if s.out_dir.join(path).exists() {
                        s.out_dir.join(path)
                    } else {
                        s.in_path(path)
                    }
                };
                let img = image::open(&full).map_err(|e| ToolError::failed(format!("{}: {e}", full.display())))?.to_rgba8();
                let label = p
                    .labels
                    .as_ref()
                    .and_then(|l| l.get(i).cloned())
                    .unwrap_or_else(|| full.file_stem().map(|x| x.to_string_lossy().to_string()).unwrap_or_default());
                tiles.push((label, img));
            }
            if tiles.is_empty() {
                return Err(ToolError::invalid("no images given"));
            }
            let sheet = thrum_reference::contact_sheet(&tiles, p.cols.unwrap_or(4).max(1));
            let path = s.out_path(&p.path)?;
            save(&sheet, &path)?;
            Ok(json!({"path": path, "tiles": tiles.len(), "width": sheet.width(), "height": sheet.height()}))
        }),
        tool!("camera.get", "render", "The session camera and the names of the standard views.", NoParams, |s, _| Ok(
            json!({"camera": s.camera, "eye": s.camera.eye(), "views": VIEW_NAMES})
        )),
        tool!("camera.set", "render", "Set the session camera: a named view framed on a creature, or individual orbit fields.", CameraSet, |s, p| {
            if let Some(view) = &p.view {
                let id = s.pick(&p.creature)?;
                s.camera = resolve_camera(s, &Some(Value::String(view.clone())), Some(&id), false)?;
            }
            if let Some(t) = p.target {
                s.camera.target = Vec3::from(t);
            }
            if let Some(v) = p.yaw {
                s.camera.yaw = v;
            }
            if let Some(v) = p.pitch {
                s.camera.pitch = v.clamp(-1.55, 1.57);
            }
            if let Some(v) = p.distance {
                s.camera.distance = v.clamp(0.05, 50.0);
            }
            if let Some(v) = p.fov_y {
                s.camera.fov_y = v.clamp(0.1, 2.5);
            }
            if let Some(v) = p.ortho_half_height {
                s.camera.ortho_half_height = if v > 0.0 { Some(v) } else { None };
            }
            Ok(json!({"camera": s.camera}))
        }),
        tool!("overlays.set", "render", "Choose the diagnostic overlays shown by the studio and used by default in renders.", OverlaySet, |s, p| {
            s.overlays = parse_overlays(&Some(p.overlays), s.overlays)?;
            Ok(json!({"overlays": s.overlays}))
        }),
        tool!("render.set_mode", "render", "Set the default render mode (lit, albedo, normals, parts, weights, silhouette, clay, fur_height, fur_map).", ModeSet, |s, p| {
            s.mode = parse_mode(&Some(p.mode), s.mode)?;
            Ok(json!({"mode": s.mode.name(), "modes": RenderMode::ALL.map(|m| m.name())}))
        }),
    ]
}
