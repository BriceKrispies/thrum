//! Tool family: onion skinning. Capture a creature's motion over a window of simulated ticks,
//! then show it as ghosts: past poses tinted cool and future poses tinted warm around a fully
//! drawn current pose (`render.onion`), as a clip in which every frame carries its ghosts
//! (`render.onion_video`, also a frame sequence to scrub), or as a filmstrip of keyframes, tiled
//! or composited into one chronophotograph (`render.filmstrip`). Any motion the simulation
//! plays works: gaits, the authored backflip, a physics skill. `show` picks the body, its rig
//! (bones only) or both.
//!
//! Ghosts are composited on the CPU from separate renders against a background-only render of
//! the same camera, so they work alike for every render mode and for the rig.
use crate::session::{Session, ToolError, ToolResult, ToolSpec};
use crate::tool;
use crate::tools_render::{parse_mode, resolve_camera};
use crate::view::{role_color, sync_gpu};
use image::RgbaImage;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};
use std::io::Write;
use thrum_core::camera::Camera;
use thrum_core::math::Xf;
use thrum_core::skeleton::{EyePose, Pose};
use thrum_core::{Mat4, Vec3};
use thrum_render::{CreatureDraw, LineBatch, RenderMode, Scene};

/// One captured tick of a creature.
#[derive(Clone)]
struct Captured {
    tick: u64,
    root: Xf,
    pose: Pose,
    eyes: Vec<EyePose>,
    events: Vec<String>,
    gait: String,
    speed: f32,
    /// Per leg: id and whether its foot is planted.
    planted: Vec<(String, bool)>,
    /// Per leg: solved sole height above the ground (m).
    clearance: Vec<f32>,
    /// Centre-of-mass height above the ground under it (m).
    com_h: f32,
    /// Centre of mass in the world.
    com: Vec3,
    /// Per leg: world sole position.
    feet: Vec<Vec3>,
    /// Per leg: distance the planted foot moved this tick (m).
    slide: Vec<f32>,
    /// Ground height under the root (m).
    ground: f32,
    /// The dynamic trunk's record, while it is dynamic (WG-4834).
    trunk: Option<thrum_motor::TrunkDiag>,
    /// Leg extension ratio per leg (hip to ankle over leg length).
    extension: Vec<f32>,
    /// The physics' check of an animated tick (WG-4964).
    plausibility: Option<thrum_motor::Plausibility>,
}

/// What of the creature to draw.
#[derive(Clone, Copy, PartialEq)]
enum Show {
    Mesh,
    Rig,
    Both,
}

fn parse_show(s: &Option<String>) -> Result<Show, ToolError> {
    match s.as_deref().unwrap_or("mesh") {
        "mesh" | "body" => Ok(Show::Mesh),
        "rig" | "skeleton" => Ok(Show::Rig),
        "both" => Ok(Show::Both),
        other => Err(ToolError::invalid(format!("show `{other}`: use mesh, rig or both"))),
    }
}

/// Advance the simulation `ticks` ticks, capturing creature `id` at every tick (the current
/// state first).
fn capture(s: &mut Session, id: &str, ticks: u64) -> Result<Vec<Captured>, ToolError> {
    let mut out = Vec::with_capacity(ticks as usize + 1);
    for t in 0..=ticks {
        let c = s.world.creature(id).ok_or_else(|| ToolError::invalid(format!("no creature `{id}`")))?;
        out.push(Captured {
            tick: s.world.tick,
            root: c.frame.root,
            pose: c.frame.pose.clone(),
            eyes: c.frame.eyes.clone(),
            events: c.frame.diag.events.clone(),
            gait: c.frame.diag.gait.clone(),
            speed: c.frame.diag.speed,
            planted: c.frame.diag.contacts.iter().map(|k| (k.leg.clone(), k.planted)).collect(),
            clearance: c.frame.diag.contacts.iter().map(|k| k.clearance).collect(),
            com_h: c.frame.diag.com.y - s.world.env.terrain.height(c.frame.diag.com.x, c.frame.diag.com.z),
            com: c.frame.diag.com,
            feet: c.frame.diag.contacts.iter().map(|k| k.pos).collect(),
            slide: c.frame.diag.contacts.iter().map(|k| k.slide).collect(),
            ground: s.world.env.terrain.height(c.frame.root.t.x, c.frame.root.t.z),
            trunk: c.frame.diag.trunk.clone(),
            extension: c.frame.diag.contacts.iter().map(|k| k.extension).collect(),
            plausibility: c.frame.diag.plausibility.clone(),
        });
        if t < ticks {
            s.step();
        }
    }
    Ok(out)
}

/// The bones of a captured pose as screen-width lines, coloured by role, with a dot per joint.
fn rig_lines(s: &Session, id: &str, f: &Captured, lines: &mut LineBatch) {
    let Some(c) = s.world.creature(id) else { return };
    let skel = &c.assets.skeleton;
    let world = f.pose.world(skel);
    for (i, b) in skel.bones.iter().enumerate() {
        let x = f.root.mul(&world[i]);
        let head = x.point(Vec3::ZERO);
        let tail = x.point(Vec3::Y * b.length);
        lines.line(head, tail, role_color(b.role), 5.0);
        lines.cross(head, 0.008, [0.1, 0.1, 0.12, 1.0], 3.0);
    }
}

/// Render one captured pose (or none: the background) with the session's renderer.
#[allow(clippy::too_many_arguments)]
fn render_pose(s: &mut Session, id: &str, f: Option<&Captured>, show: Show, camera: Camera, mode: RenderMode, w: u32, h: u32) -> Result<RgbaImage, ToolError> {
    sync_gpu(&mut s.renderer, &s.world, &mut s.uploaded);
    let c = s.world.creature(id).ok_or_else(|| ToolError::invalid(format!("no creature `{id}`")))?;
    let skel = c.assets.skeleton.clone();
    let mut lines = LineBatch::default();
    let mut joints: Vec<Mat4> = Vec::new();
    let mut eyes: Vec<EyePose> = Vec::new();
    let mut focus = c.frame.root.t + Vec3::Y * 0.15;
    if let Some(f) = f {
        joints = f.pose.skin_matrices(&skel, &f.root.to_mat4());
        eyes = f.eyes.clone();
        focus = f.root.t + Vec3::Y * 0.15;
        if show != Show::Mesh {
            rig_lines(s, id, f, &mut lines);
        }
    }
    let creatures = if f.is_some() && show != Show::Rig { vec![CreatureDraw { key: id, joints: &joints, eyes: &eyes }] } else { vec![] };
    let scene = Scene {
        camera,
        lighting: &s.lighting,
        mode,
        creatures,
        props: vec![],
        lines: if lines.verts.is_empty() { None } else { Some(&lines) },
        time: s.world.time(),
        show_ground: mode != RenderMode::Silhouette,
        reach: 1.0,
        focus,
    };
    s.renderer.render_image(&scene, w.clamp(16, 4096), h.clamp(16, 4096)).map_err(|e| ToolError::failed(e.to_string()))
}

/// How much pixel `p` differs from the background `b`, 0..1.
fn coverage(p: &image::Rgba<u8>, b: &image::Rgba<u8>) -> f32 {
    let d = (0..3).map(|k| (p.0[k] as i32 - b.0[k] as i32).unsigned_abs()).max().unwrap_or(0) as f32 / 255.0;
    ((d - 0.02) / 0.08).clamp(0.0, 1.0)
}

/// Lay `layer` over `out` where it differs from `bg`, with opacity `alpha` and a tint mixed in
/// by `tint_k` (0 keeps the layer's colours).
fn composite(out: &mut RgbaImage, layer: &RgbaImage, bg: &RgbaImage, alpha: f32, tint: [f32; 3], tint_k: f32) {
    for ((o, p), b) in out.pixels_mut().zip(layer.pixels()).zip(bg.pixels()) {
        let a = coverage(p, b) * alpha;
        if a <= 0.0 {
            continue;
        }
        let luma = (0.3 * p.0[0] as f32 + 0.59 * p.0[1] as f32 + 0.11 * p.0[2] as f32) / 255.0;
        for (k, t) in tint.iter().enumerate() {
            let src = p.0[k] as f32 / 255.0;
            let tinted = src + (t * (0.35 + 0.75 * luma) - src) * tint_k;
            let v = o.0[k] as f32 / 255.0 * (1.0 - a) + tinted.clamp(0.0, 1.0) * a;
            o.0[k] = (v * 255.0).round() as u8;
        }
    }
}

const PAST: [f32; 3] = [0.35, 0.6, 1.0];
const FUTURE: [f32; 3] = [1.0, 0.62, 0.25];

/// A frame at `centre` with `ghosts` poses each side, `spacing` ticks apart.
#[allow(clippy::too_many_arguments)]
fn onion_frame(
    s: &mut Session,
    id: &str,
    frames: &[Captured],
    centre: usize,
    ghosts: usize,
    spacing: usize,
    show: Show,
    camera: Camera,
    mode: RenderMode,
    w: u32,
    h: u32,
) -> Result<RgbaImage, ToolError> {
    let bg = render_pose(s, id, None, show, camera, mode, w, h)?;
    let mut out = bg.clone();
    // Farthest ghosts first, so nearer ones lie on top.
    for k in (1..=ghosts).rev() {
        let alpha = 0.6 * (1.0 - (k as f32 - 1.0) / ghosts as f32).max(0.15);
        for (sign, tint) in [(-1i64, PAST), (1i64, FUTURE)] {
            let i = centre as i64 + sign * (k * spacing) as i64;
            if i < 0 || i as usize >= frames.len() {
                continue;
            }
            let img = render_pose(s, id, Some(&frames[i as usize]), show, camera, mode, w, h)?;
            composite(&mut out, &img, &bg, alpha, tint, 0.55);
        }
    }
    let cur = render_pose(s, id, Some(&frames[centre]), show, camera, mode, w, h)?;
    composite(&mut out, &cur, &bg, 1.0, [1.0; 3], 0.0);
    Ok(out)
}

/// A camera framing the creature over the given frames: the named view (default `side`) over
/// the union of its body box at each root, or an explicit camera object.
fn framing(s: &Session, id: &str, frames: &[&Captured], camera: &Option<Value>, aspect: f32) -> Result<Camera, ToolError> {
    if let Some(Value::Object(_)) = camera {
        return resolve_camera(s, camera, Some(id), false);
    }
    let name = match camera {
        Some(Value::String(n)) => n.clone(),
        _ => "side".into(),
    };
    // The body's corners at every shown root: the camera fits them to the image's aspect.
    let pts = body_corners(s, id, frames.iter().map(|f| f.root), Vec3::ZERO)?;
    let (mut a, mut b) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
    for p in &pts {
        a = a.min(*p);
        b = b.max(*p);
    }
    let mut cam = Camera::named(&name, a, b).ok_or_else(|| ToolError::invalid(format!("unknown view `{name}`")))?;
    fit(&mut cam, &pts, aspect);
    Ok(cam)
}

/// The corners of the creature's rest-pose body box at each root, each moved by `shift`.
fn body_corners(s: &Session, id: &str, roots: impl Iterator<Item = Xf>, shift: Vec3) -> Result<Vec<Vec3>, ToolError> {
    let c = s.world.creature(id).ok_or_else(|| ToolError::invalid(format!("no creature `{id}`")))?;
    let (lo, hi) = c.assets.mesh.bounds();
    let mut pts = Vec::new();
    for root in roots {
        for k in 0..8 {
            let c = Vec3::new(if k & 1 == 0 { lo.x } else { hi.x }, if k & 2 == 0 { lo.y } else { hi.y }, if k & 4 == 0 { lo.z } else { hi.z });
            pts.push(root.point(c) + shift);
        }
    }
    Ok(pts)
}

/// Move `cam` along its view so the points fill an image of `aspect`, with a small margin.
fn fit(cam: &mut Camera, pts: &[Vec3], aspect: f32) {
    let (mut a, mut b) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
    for p in pts {
        a = a.min(*p);
        b = b.max(*p);
    }
    cam.target = (a + b) * 0.5;
    // Half extents across and up the view, and the depth half, then the distance that fits.
    let fwd = (cam.target - cam.eye()).normalize_or_zero();
    let right = fwd.cross(Vec3::Y).normalize_or(Vec3::X);
    let up = right.cross(fwd).normalize_or(Vec3::Y);
    let (mut hx, mut hy, mut hz) = (0.0f32, 0.0f32, 0.0f32);
    for p in pts {
        let d = *p - cam.target;
        hx = hx.max(d.dot(right).abs());
        hy = hy.max(d.dot(up).abs());
        hz = hz.max(d.dot(fwd).abs());
    }
    let t = (cam.fov_y * 0.5).tan();
    cam.distance = (hx / (t * aspect.max(0.1))).max(hy / t) * 1.12 + hz;
    cam.near = (cam.distance * 0.02).clamp(0.005, 0.05);
}

fn save(img: &RgbaImage, path: &std::path::Path) -> Result<(), ToolError> {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    img.save(path).map_err(|e| ToolError::failed(format!("cannot write {}: {e}", path.display())))
}

#[derive(Deserialize, JsonSchema)]
struct Onion {
    creature: Option<String>,
    /// Simulated seconds to capture from now (the simulation is advanced). Default 1.
    seconds: Option<f32>,
    /// Where the fully drawn pose sits in the window, 0 (start) .. 1 (end). Default 0.5.
    at: Option<f32>,
    /// Ghosts on each side of the current pose. Default 4.
    ghosts: Option<usize>,
    /// Ticks between ghosts. Default 6 (a tenth of a second).
    spacing_ticks: Option<usize>,
    /// `mesh` (the body), `rig` (bones only) or `both`. Default mesh.
    show: Option<String>,
    /// A named view (side, front, rear, three_quarter, top) framing the whole window, or a
    /// camera object. Default side.
    camera: Option<Value>,
    mode: Option<String>,
    path: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
}

fn onion(s: &mut Session, p: Onion) -> ToolResult {
    let id = s.pick(&p.creature)?;
    let show = parse_show(&p.show)?;
    let mode = parse_mode(&p.mode, RenderMode::Lit)?;
    let ticks = (p.seconds.unwrap_or(1.0).clamp(0.05, 60.0) * thrum_sim::TICKS_PER_SECOND as f32).round() as u64;
    let frames = capture(s, &id, ticks)?;
    let centre = ((frames.len() - 1) as f32 * p.at.unwrap_or(0.5).clamp(0.0, 1.0)).round() as usize;
    let ghosts = p.ghosts.unwrap_or(4).min(30);
    let spacing = p.spacing_ticks.unwrap_or(6).max(1);
    let lo = centre.saturating_sub(ghosts * spacing);
    let hi = (centre + ghosts * spacing).min(frames.len() - 1);
    let shown: Vec<&Captured> = frames[lo..=hi].iter().collect();
    let (w, h) = (p.width.unwrap_or(1200), p.height.unwrap_or(700));
    let camera = framing(s, &id, &shown, &p.camera, w as f32 / h as f32)?;
    let img = onion_frame(s, &id, &frames, centre, ghosts, spacing, show, camera, mode, w, h)?;
    let path = s.out_path(&p.path.unwrap_or_else(|| "onion.png".into()))?;
    save(&img, &path)?;
    Ok(json!({"path": path, "centre_tick": frames[centre].tick, "ghosts": ghosts, "spacing_ticks": spacing, "camera": camera, "end_tick": s.world.tick}))
}

#[derive(Deserialize, JsonSchema)]
struct OnionVideo {
    creature: Option<String>,
    /// Simulated seconds of motion to show (the simulation is advanced, plus the look-ahead
    /// the future ghosts need).
    seconds: f32,
    /// Ghosts on each side. Default 3.
    ghosts: Option<usize>,
    /// Ticks between ghosts. Default 5.
    spacing_ticks: Option<usize>,
    show: Option<String>,
    /// A named view or a camera object. The camera follows the creature unless `follow` is false.
    camera: Option<Value>,
    /// Keep the camera on the creature (default true); false frames the whole window statically.
    follow: Option<bool>,
    mode: Option<String>,
    /// Output MP4 (relative paths go under the session output directory).
    path: String,
    /// Also write every frame as PNG into this directory, to scrub through.
    frames_dir: Option<String>,
    /// Frames per second: 60, 30, 20, 15, 12 or 10 (default 30). Playback is real time.
    fps: Option<u32>,
    width: Option<u32>,
    height: Option<u32>,
    ffmpeg: Option<String>,
}

fn onion_video(s: &mut Session, p: OnionVideo) -> ToolResult {
    let id = s.pick(&p.creature)?;
    let show = parse_show(&p.show)?;
    let mode = parse_mode(&p.mode, RenderMode::Lit)?;
    let fps = p.fps.unwrap_or(30);
    if fps == 0 || !(thrum_sim::TICKS_PER_SECOND as u32).is_multiple_of(fps) {
        return Err(ToolError::invalid("fps must divide 60: 60, 30, 20, 15, 12 or 10"));
    }
    let every = (thrum_sim::TICKS_PER_SECOND as u32 / fps) as usize;
    let ghosts = p.ghosts.unwrap_or(3).min(12);
    let spacing = p.spacing_ticks.unwrap_or(5).max(1);
    let shown_ticks = (p.seconds.clamp(0.1, 60.0) * thrum_sim::TICKS_PER_SECOND as f32).round() as usize;
    let lead = ghosts * spacing;
    let frames = capture(s, &id, (shown_ticks + 2 * lead) as u64)?;
    let (w, h) = (p.width.unwrap_or(960) & !1, p.height.unwrap_or(540) & !1);
    let follow = p.follow.unwrap_or(true);
    let all: Vec<&Captured> = frames.iter().collect();
    let still = framing(s, &id, &all, &p.camera, w as f32 / h as f32)?;
    let path = s.out_path(&p.path)?;
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let exe = p.ffmpeg.or_else(|| std::env::var("THRUM_FFMPEG").ok()).unwrap_or_else(|| "ffmpeg".into());
    let mut child = std::process::Command::new(&exe)
        .args(["-y", "-loglevel", "error", "-f", "rawvideo", "-pix_fmt", "rgba"])
        .args(["-s", &format!("{w}x{h}"), "-r", &fps.to_string(), "-i", "-"])
        .args(["-c:v", "libx264", "-preset", "medium", "-crf", "18", "-pix_fmt", "yuv420p", "-movflags", "+faststart"])
        .arg(&path)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| ToolError::failed(format!("cannot start ffmpeg (`{exe}`): {e}")))?;
    let mut stdin = child.stdin.take().ok_or_else(|| ToolError::failed("ffmpeg stdin unavailable"))?;
    let frames_dir = match &p.frames_dir {
        Some(d) => Some(s.out_path(d)?),
        None => None,
    };
    let mut written = 0usize;
    let mut i = lead;
    while i < lead + shown_ticks && i < frames.len() {
        let camera = if follow {
            // Frame the ghosts around this pose, so the camera travels with the creature.
            let lo = i.saturating_sub(lead);
            let hi = (i + lead).min(frames.len() - 1);
            let near: Vec<&Captured> = frames[lo..=hi].iter().collect();
            framing(s, &id, &near, &p.camera, w as f32 / h as f32)?
        } else {
            still
        };
        let img = onion_frame(s, &id, &frames, i, ghosts, spacing, show, camera, mode, w, h)?;
        if let Some(d) = &frames_dir {
            save(&img, &d.join(format!("onion_{written:05}.png")))?;
        }
        stdin.write_all(img.as_raw()).map_err(|e| ToolError::failed(format!("writing to ffmpeg: {e}")))?;
        written += 1;
        i += every;
    }
    drop(stdin);
    let status = child.wait().map_err(|e| ToolError::failed(format!("ffmpeg: {e}")))?;
    if !status.success() {
        return Err(ToolError::failed(format!("ffmpeg exited with {status}")));
    }
    Ok(json!({"path": path, "frames": written, "fps": fps, "ghosts": ghosts, "spacing_ticks": spacing, "frames_dir": frames_dir, "end_tick": s.world.tick}))
}

#[derive(Deserialize, JsonSchema)]
struct Filmstrip {
    creature: Option<String>,
    /// Simulated seconds to capture (the simulation is advanced). Default 2.
    seconds: Option<f32>,
    /// Keyframes every N ticks (default 6), unless `events` is given.
    every_ticks: Option<usize>,
    /// Keyframes at motor events instead: prefixes such as `plant`, `step`, `backflip`, or
    /// `gait` for each gait change.
    events: Option<Vec<String>>,
    /// `tiles` (one labelled tile per keyframe, the camera on the creature) or `chrono` (one
    /// image from a fixed camera with every keyframe in it, the latest fully drawn).
    layout: Option<String>,
    /// Ghosts each side of every tile (tiles layout only). Default 0.
    ghosts: Option<usize>,
    spacing_ticks: Option<usize>,
    show: Option<String>,
    camera: Option<Value>,
    mode: Option<String>,
    /// Tile size in pixels (tiles) or image width (chrono). Default 320 / 1800.
    size: Option<u32>,
    /// Tiles per row. Default: all in one row up to 12.
    cols: Option<u32>,
    /// At most this many keyframes (evenly thinned). Default 24.
    max_frames: Option<usize>,
    path: Option<String>,
}

fn filmstrip(s: &mut Session, p: Filmstrip) -> ToolResult {
    let id = s.pick(&p.creature)?;
    let show = parse_show(&p.show)?;
    let mode = parse_mode(&p.mode, RenderMode::Lit)?;
    let ticks = (p.seconds.unwrap_or(2.0).clamp(0.05, 60.0) * thrum_sim::TICKS_PER_SECOND as f32).round() as u64;
    let frames = capture(s, &id, ticks)?;
    let mut keys: Vec<usize> = match &p.events {
        Some(prefixes) => {
            let mut v = Vec::new();
            for (i, f) in frames.iter().enumerate() {
                let gait_change = i > 0 && f.gait != frames[i - 1].gait;
                let hit = prefixes.iter().any(|pre| (pre == "gait" && gait_change) || f.events.iter().any(|e| e.starts_with(pre.as_str())));
                if hit {
                    v.push(i);
                }
            }
            v
        }
        None => (0..frames.len()).step_by(p.every_ticks.unwrap_or(6).max(1)).collect(),
    };
    if keys.is_empty() {
        return Err(ToolError::invalid("no keyframes: no matching events in the window").with(json!({"ticks": ticks})));
    }
    let max = p.max_frames.unwrap_or(24).clamp(1, 200);
    if keys.len() > max {
        let step = keys.len() as f32 / max as f32;
        keys = (0..max).map(|k| keys[(k as f32 * step) as usize]).collect();
    }
    let label = |f: &Captured| format!("{:.2}S {} {:.1}", f.tick as f32 / thrum_sim::TICKS_PER_SECOND as f32, f.gait.to_uppercase(), f.speed);
    let layout = p.layout.as_deref().unwrap_or("tiles");
    let path = s.out_path(&p.path.unwrap_or_else(|| "filmstrip.png".into()))?;
    let result = match layout {
        "tiles" => {
            let size = p.size.unwrap_or(320);
            let ghosts = p.ghosts.unwrap_or(0).min(8);
            let spacing = p.spacing_ticks.unwrap_or(4).max(1);
            let mut tiles = Vec::new();
            for &k in &keys {
                let lo = k.saturating_sub(ghosts * spacing);
                let hi = (k + ghosts * spacing).min(frames.len() - 1);
                let shown: Vec<&Captured> = frames[lo..=hi].iter().collect();
                let camera = framing(s, &id, &shown, &p.camera, 1.0)?;
                let img = onion_frame(s, &id, &frames, k, ghosts, spacing, show, camera, mode, size, size)?;
                tiles.push((label(&frames[k]), img));
            }
            let cols = p.cols.unwrap_or((tiles.len() as u32).min(12)).max(1);
            let sheet = thrum_reference::contact_sheet(&tiles, cols);
            save(&sheet, &path)?;
            json!({"path": path, "layout": "tiles", "keyframes": keys.iter().map(|k| frames[*k].tick).collect::<Vec<_>>(), "width": sheet.width(), "height": sheet.height()})
        }
        "chrono" => {
            let shown: Vec<&Captured> = keys.iter().map(|k| &frames[*k]).collect();
            let w = p.size.unwrap_or(1800);
            let h = (w as f32 * 0.4).round() as u32;
            let camera = framing(s, &id, &shown, &p.camera, w as f32 / h as f32)?;
            let bg = render_pose(s, &id, None, show, camera, mode, w, h)?;
            let mut out = bg.clone();
            let n = keys.len();
            for (j, &k) in keys.iter().enumerate() {
                let img = render_pose(s, &id, Some(&frames[k]), show, camera, mode, w, h)?;
                let last = j + 1 == n;
                let alpha = if last { 1.0 } else { 0.35 + 0.45 * j as f32 / n.max(1) as f32 };
                composite(&mut out, &img, &bg, alpha, PAST, if last { 0.0 } else { 0.25 });
            }
            save(&out, &path)?;
            json!({"path": path, "layout": "chrono", "keyframes": keys.iter().map(|k| frames[*k].tick).collect::<Vec<_>>(), "width": w, "height": h, "camera": camera})
        }
        other => return Err(ToolError::invalid(format!("layout `{other}`: use tiles or chrono"))),
    };
    Ok(result)
}

#[derive(Deserialize, JsonSchema)]
struct GaitDiagram {
    creature: Option<String>,
    /// Simulated seconds to capture (the simulation is advanced). Default 4.
    seconds: Option<f32>,
    /// Image width in pixels. Default 1800.
    width: Option<u32>,
    path: Option<String>,
}

fn fill_rect(img: &mut RgbaImage, x0: u32, y0: u32, x1: u32, y1: u32, c: [u8; 3]) {
    let (w, h) = (img.width(), img.height());
    for y in y0..y1.min(h) {
        for x in x0..x1.min(w) {
            img.put_pixel(x, y, image::Rgba([c[0], c[1], c[2], 255]));
        }
    }
}

/// One trace panel: `vals` per frame between `lo` and `hi`, with an optional dashed reference.
#[allow(clippy::too_many_arguments)]
fn trace_panel(img: &mut RgbaImage, xs: &[u32], left: u32, plot_w: u32, y0: u32, ph: u32, vals: &[f32], lo: f32, hi: f32, refv: Option<f32>, col: [u8; 3]) {
    fill_rect(img, left, y0, left + plot_w, y0 + 1, [180, 180, 178]);
    fill_rect(img, left, y0 + ph - 1, left + plot_w, y0 + ph, [180, 180, 178]);
    let y_of = |v: f32| y0 + ph - 1 - (((v - lo) / (hi - lo).max(1e-6)).clamp(0.0, 1.0) * (ph - 2) as f32) as u32;
    if let Some(r) = refv {
        let y = y_of(r);
        for x in (left..left + plot_w).step_by(8) {
            fill_rect(img, x, y, x + 4, y + 1, [110, 110, 110]);
        }
    }
    let mut prev: Option<(u32, u32)> = None;
    for (i, v) in vals.iter().enumerate() {
        let (x, y) = (xs[i], y_of(*v));
        if let Some((px, py)) = prev {
            let (a, b) = (py.min(y), py.max(y));
            fill_rect(img, px, a, x.max(px + 1), b + 2, col);
        }
        prev = Some((x, y));
    }
}

/// Like [`trace_panel`], for series with gaps: only ticks with a value are joined.
#[allow(clippy::too_many_arguments)]
fn trace_gaps(img: &mut RgbaImage, xs: &[u32], left: u32, plot_w: u32, y0: u32, ph: u32, vals: &[Option<f32>], lo: f32, hi: f32, zero: bool, col: [u8; 3]) {
    fill_rect(img, left, y0, left + plot_w, y0 + 1, [180, 180, 178]);
    fill_rect(img, left, y0 + ph - 1, left + plot_w, y0 + ph, [180, 180, 178]);
    let y_of = |v: f32| y0 + ph - 1 - (((v - lo) / (hi - lo).max(1e-6)).clamp(0.0, 1.0) * (ph - 2) as f32) as u32;
    if zero && lo < 0.0 && hi > 0.0 {
        let y = y_of(0.0);
        for x in (left..left + plot_w).step_by(8) {
            fill_rect(img, x, y, x + 4, y + 1, [110, 110, 110]);
        }
    }
    let mut prev: Option<(u32, u32)> = None;
    for (i, v) in vals.iter().enumerate() {
        match v {
            Some(v) => {
                let (x, y) = (xs[i], y_of(*v));
                if let Some((px, py)) = prev {
                    let (a, b) = (py.min(y), py.max(y));
                    fill_rect(img, px, a, x.max(px + 1), b + 2, col);
                }
                prev = Some((x, y));
            }
            None => prev = None,
        }
    }
}

/// A footfall (Hildebrand) diagram of the captured window: one row per leg, filled while the
/// foot is planted, above traces of body height (centre of mass, in leg lengths, with the
/// standing height dashed), speed (leg lengths per second) and the gait. Shows timing faults
/// that onion skins hide: sinking bodies, twitch steps, lost rhythm, dithering gaits.
/// A planted sole more than this many leg lengths above the ground counts as hanging.
const HANG_L: f32 = 0.03;

/// One colour per leg, in rig order, shared by the footfall rows and the foot markers.
const LEG_COLORS: [[u8; 3]; 6] = [[60, 110, 200], [90, 160, 230], [200, 110, 50], [235, 160, 80], [120, 170, 90], [160, 120, 190]];

fn gait_diagram(s: &mut Session, p: GaitDiagram) -> ToolResult {
    let id = s.pick(&p.creature)?;
    let leg = s.world.creature(&id).map(|c| c.motor.rig.leg_length).unwrap_or(0.2).max(1e-3);
    let standing = s.world.creature(&id).map(|c| c.frame.diag.com.y).unwrap_or(0.0) / leg;
    let ticks = (p.seconds.unwrap_or(4.0).clamp(0.1, 60.0) * thrum_sim::TICKS_PER_SECOND as f32).round() as u64;
    let frames = capture(s, &id, ticks)?;
    let n = frames.len();
    let legs: Vec<String> = frames.first().map(|f| f.planted.iter().map(|(l, _)| l.clone()).collect()).unwrap_or_default();
    let w = p.width.unwrap_or(1800).clamp(400, 8000);
    let (left, top) = (170u32, 20u32);
    let plot_w = w - left - 20;
    let row = 26u32;
    let legs_h = row * legs.len() as u32;
    let ph = 150u32;
    let gait_h = 24u32;
    let gap = 26u32;
    let h = top + legs_h + gap + ph + gap + ph + gap + gait_h + 40;
    let mut img = RgbaImage::from_pixel(w, h, image::Rgba([250, 250, 248, 255]));
    let xs: Vec<u32> = (0..n).map(|i| left + ((i as f32 / (n.max(2) - 1) as f32) * (plot_w - 1) as f32) as u32).collect();
    let half = (thrum_sim::TICKS_PER_SECOND / 2).max(1) as usize;
    for i in (0..n).step_by(half) {
        fill_rect(&mut img, xs[i], top, xs[i] + 1, h - 30, [225, 225, 222]);
    }
    let leg_colors = LEG_COLORS;
    let planted_of = |f: &Captured, name: &str| f.planted.iter().any(|(l, p)| l == name && *p);
    for (li, name) in legs.iter().enumerate() {
        let y0 = top + li as u32 * row;
        let col = leg_colors[li % leg_colors.len()];
        for i in 0..n {
            if planted_of(&frames[i], name) {
                let x1 = if i + 1 < n { xs[i + 1] } else { xs[i] + 1 };
                fill_rect(&mut img, xs[i], y0 + 4, x1.max(xs[i] + 1), y0 + row - 4, col);
                // A planted foot whose solved sole is off the ground is hanging: marked red.
                if frames[i].clearance.get(li).copied().unwrap_or(0.0) > HANG_L * leg {
                    fill_rect(&mut img, xs[i], y0 + 4, x1.max(xs[i] + 1), y0 + 12, [220, 30, 30]);
                }
            }
        }
        thrum_reference::draw_label(&mut img, 6, y0 + 3, name);
    }
    let y_h = top + legs_h + gap;
    let heights: Vec<f32> = frames.iter().map(|f| f.com_h / leg).collect();
    let hmax = heights.iter().cloned().fold(standing, f32::max) * 1.1;
    let hmin = heights.iter().cloned().fold(standing, f32::min) * 0.9;
    trace_panel(&mut img, &xs, left, plot_w, y_h, ph, &heights, hmin, hmax, Some(standing), [200, 60, 60]);
    thrum_reference::draw_label(&mut img, 6, y_h + 4, "BODY HEIGHT");
    thrum_reference::draw_label(&mut img, 6, y_h + 26, &format!("{hmin:.2}-{hmax:.2} L"));
    let y_v = y_h + ph + gap;
    let speeds: Vec<f32> = frames.iter().map(|f| f.speed / leg).collect();
    let vmax = speeds.iter().cloned().fold(1.0, f32::max) * 1.1;
    trace_panel(&mut img, &xs, left, plot_w, y_v, ph, &speeds, 0.0, vmax, None, [50, 120, 60]);
    thrum_reference::draw_label(&mut img, 6, y_v + 4, "SPEED L/S");
    thrum_reference::draw_label(&mut img, 6, y_v + 26, &format!("0-{vmax:.1}"));
    let y_g = y_v + ph + gap;
    let gait_col = |g: &str| match g {
        "walk" => [150u8, 200, 150],
        "trot" => [140, 180, 230],
        "canter" => [240, 200, 120],
        "gallop" | "run" => [235, 130, 110],
        _ => [200, 200, 200],
    };
    let mut start = 0usize;
    for i in 1..=n {
        if i == n || frames[i].gait != frames[start].gait {
            fill_rect(&mut img, xs[start], y_g, xs[i - 1] + 1, y_g + gait_h, gait_col(&frames[start].gait));
            if xs[i - 1] - xs[start] > 70 {
                thrum_reference::draw_label(&mut img, xs[start] + 3, y_g + 3, &frames[start].gait);
            }
            start = i;
        }
    }
    thrum_reference::draw_label(&mut img, 6, y_g + 3, "GAIT");
    for i in (0..n).step_by(half) {
        thrum_reference::draw_label(&mut img, xs[i].saturating_sub(10), h - 26, &format!("{:.1}", i as f32 / thrum_sim::TICKS_PER_SECOND as f32));
    }
    let path = s.out_path(&p.path.unwrap_or_else(|| "gait_diagram.png".into()))?;
    save(&img, &path)?;
    // Summary numbers for agents: the lowest body height and one- or two-tick phases.
    let min_h = heights.iter().cloned().fold(f32::MAX, f32::min);
    let (mut short_stances, mut short_swings) = (0usize, 0usize);
    for name in &legs {
        let states: Vec<bool> = frames.iter().map(|f| planted_of(f, name)).collect();
        let mut run = 1usize;
        let mut seen_change = false;
        for i in 1..states.len() {
            if states[i] == states[i - 1] {
                run += 1;
            } else {
                if seen_change && run <= 2 {
                    if states[i - 1] {
                        short_stances += 1;
                    } else {
                        short_swings += 1;
                    }
                }
                seen_change = true;
                run = 1;
            }
        }
    }
    // Per leg: ticks planted but hanging, and the worst planted gap (leg lengths).
    let mut hanging = serde_json::Map::new();
    for (li, name) in legs.iter().enumerate() {
        let gaps: Vec<f32> = frames.iter().filter(|f| planted_of(f, name)).map(|f| f.clearance.get(li).copied().unwrap_or(0.0) / leg).collect();
        let ticks = gaps.iter().filter(|g| **g > HANG_L).count();
        let worst = gaps.iter().cloned().fold(0.0f32, f32::max);
        hanging.insert(name.clone(), json!({"ticks": ticks, "worst_gap_l": worst}));
    }
    Ok(
        json!({"path": path, "hanging": hanging, "ticks": n, "leg_length_m": leg, "standing_height_l": standing, "min_height_l": min_h, "short_stances": short_stances, "short_swings": short_swings, "end_tick": s.world.tick}),
    )
}

#[derive(Deserialize, JsonSchema)]
struct ReviewSheet {
    creature: Option<String>,
    /// Simulated seconds to capture from now (the simulation is advanced). Default 2.
    seconds: Option<f32>,
    /// What the motion is meant to be, in plain words. It is printed at the top, so a reviewer
    /// (a person or a model) can judge the motion against it.
    intent: Option<String>,
    /// Keyframe tiles. Default 12.
    tiles: Option<usize>,
    /// Tiles per row. Default 4.
    cols: Option<u32>,
    mode: Option<String>,
    /// Image width in pixels. Default 2000.
    width: Option<u32>,
    path: Option<String>,
    /// Also write every captured tick as JSON here (events, centre of mass, contacts, and the
    /// dynamic trunk's forces, impulses, velocities, energy and balance).
    data_path: Option<String>,
}

const INK: [u8; 3] = [28, 28, 32];
const PAPER: [u8; 3] = [250, 250, 248];
const OK_FOOT: [u8; 3] = [30, 170, 60];
const HANG_FOOT: [u8; 3] = [225, 30, 30];
const FORCE: [u8; 3] = [235, 120, 20];

fn px(img: &mut RgbaImage, x: i64, y: i64, c: [u8; 3]) {
    if x >= 0 && y >= 0 && (x as u32) < img.width() && (y as u32) < img.height() {
        img.put_pixel(x as u32, y as u32, image::Rgba([c[0], c[1], c[2], 255]));
    }
}

/// Pixels within `r0..=r1` of (cx, cy): a disc when `r0` is 0, a ring otherwise.
fn annulus(img: &mut RgbaImage, cx: f32, cy: f32, r0: f32, r1: f32, c: [u8; 3]) {
    let n = r1.ceil() as i64 + 1;
    for dy in -n..=n {
        for dx in -n..=n {
            let d = ((dx * dx + dy * dy) as f32).sqrt();
            if d >= r0 && d <= r1 {
                px(img, cx.round() as i64 + dx, cy.round() as i64 + dy, c);
            }
        }
    }
}

fn seg(img: &mut RgbaImage, a: thrum_core::Vec2, b: thrum_core::Vec2, w: f32, c: [u8; 3]) {
    let steps = (b - a).length().ceil().clamp(1.0, 20000.0) as usize;
    for i in 0..=steps {
        let p = a + (b - a) * (i as f32 / steps as f32);
        annulus(img, p.x, p.y, 0.0, w * 0.5, c);
    }
}

fn text(img: &mut RgbaImage, x: u32, y: u32, s: &str, scale: i64, c: [u8; 3]) {
    thrum_reference::draw_text_scaled(img, x as i64, y as i64, s, scale, image::Rgba([c[0], c[1], c[2], 255]));
}

/// `text` broken into lines of at most `max` characters, at spaces; `\n` starts a new line.
fn wrap(text: &str, max: usize) -> Vec<String> {
    let mut lines = Vec::new();
    for para in text.split('\n') {
        let mut line = String::new();
        for word in para.split_whitespace() {
            if !line.is_empty() && line.len() + 1 + word.len() > max {
                lines.push(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
        lines.push(line);
    }
    lines
}

/// Short leg labels from the rig: F (fore) or H (hind) or the girdle number, then L or R.
fn leg_labels(s: &Session, id: &str) -> Vec<String> {
    let Some(c) = s.world.creature(id) else { return vec![] };
    let legs = &c.motor.rig.legs;
    let top = legs.iter().map(|l| l.girdle).max().unwrap_or(0);
    legs.iter()
        .map(|l| {
            let end = match (l.girdle, top) {
                (0, t) if t > 0 => "H".to_string(),
                (g, t) if g == t && t > 0 => "F".to_string(),
                (g, _) => format!("G{g}"),
            };
            let side = match l.side {
                thrum_core::skeleton::Side::Left => "L",
                thrum_core::skeleton::Side::Right => "R",
                thrum_core::skeleton::Side::Center => "C",
            };
            format!("{end}{side}")
        })
        .collect()
}

/// A side camera at right angles to `dir` (travel runs left to right), raised by `pitch`.
fn side_camera(dir: Vec3, pitch: f32) -> Camera {
    let e = Vec3::new(-dir.z, 0.0, dir.x);
    Camera { yaw: e.x.atan2(e.z), pitch, ..Default::default() }
}

fn planted_count(f: &Captured) -> usize {
    f.planted.iter().filter(|(_, p)| *p).count()
}

/// Foot markers on a rendered view: a dot per planted sole (green on the ground, red when it
/// hangs above it), a ring per foot in swing, a leg-coloured outline and label, and a line
/// from every sole that is clear of the ground down to the ground under it.
fn foot_markers(img: &mut RgbaImage, cam: &Camera, f: &Captured, labels: &[String], leg: f32, terrain: &thrum_core::world::Terrain) {
    let (w, h) = (img.width() as f32, img.height() as f32);
    for (li, p) in f.feet.iter().enumerate() {
        let Some(sp) = cam.project(*p, w, h) else { continue };
        let ground = Vec3::new(p.x, terrain.height(p.x, p.z), p.z);
        let planted = f.planted.get(li).map(|x| x.1).unwrap_or(false);
        let gap = f.clearance.get(li).copied().unwrap_or(0.0);
        let col = LEG_COLORS[li % LEG_COLORS.len()];
        if gap > 0.01 {
            if let Some(gp) = cam.project(ground, w, h) {
                seg(img, sp, gp, 2.0, if planted { HANG_FOOT } else { [120, 120, 120] });
                seg(img, gp - thrum_core::Vec2::X * 6.0, gp + thrum_core::Vec2::X * 6.0, 2.0, INK);
            }
        }
        annulus(img, sp.x, sp.y, 7.0, 10.0, col);
        if planted {
            annulus(img, sp.x, sp.y, 0.0, 7.0, if gap > HANG_L * leg { HANG_FOOT } else { OK_FOOT });
        } else {
            annulus(img, sp.x, sp.y, 0.0, 6.9, [255, 255, 255]);
        }
        let name = labels.get(li).cloned().unwrap_or_default();
        thrum_reference::draw_label(img, (sp.x + 12.0).max(0.0) as u32, (sp.y + 6.0).max(0.0) as u32, &name);
    }
}

/// One image to hand to a reviewer: the stated intent and measured facts, keyframe tiles from
/// a side camera at one fixed scale with every foot marked, a chronophotograph of the whole
/// window with the centre-of-mass path, and footfall, height and speed rows on the same clock
/// with each tile's moment marked.
fn review_sheet(s: &mut Session, p: ReviewSheet) -> ToolResult {
    let id = s.pick(&p.creature)?;
    let mode = parse_mode(&p.mode, RenderMode::Lit)?;
    let leg = s.world.creature(&id).map(|c| c.motor.rig.leg_length).unwrap_or(0.2).max(1e-3);
    let labels = leg_labels(s, &id);
    let tps = thrum_sim::TICKS_PER_SECOND as f32;
    let seconds = p.seconds.unwrap_or(2.0).clamp(0.2, 20.0);
    let frames = capture(s, &id, (seconds * tps).round() as u64)?;
    let n = frames.len();
    let t0 = frames[0].tick;
    let time = |i: usize| (frames[i].tick - t0) as f32 / tps;
    let terrain = s.world.env.terrain;
    let base_h = frames[0].com_h;

    // Airborne spans, at least three ticks: while the trunk is dynamic, no foot carrying force and
    // the body not touching the ground (a planted flag is a plan, not a support); otherwise no
    // foot planted.
    let in_air = |f: &Captured| match &f.trunk {
        Some(t) => t.force.iter().all(|v| v.length() < 0.02 * t.mass * 9.81) && t.body_impulse.length() < 1e-3,
        None => planted_count(f) == 0,
    };
    let mut air: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < n {
        if in_air(&frames[i]) {
            let a = i;
            while i < n && in_air(&frames[i]) {
                i += 1;
            }
            if i - a >= 3 {
                air.push((a, i - 1));
            }
        } else {
            i += 1;
        }
    }
    let apex = |(a, b): (usize, usize)| (a..=b).max_by(|x, y| frames[*x].com_h.total_cmp(&frames[*y].com_h)).unwrap_or(a);

    // Keyframes: the ends, every phase event (not routine steps), each gait change and each
    // airborne apex; then the largest gaps are split until there are `tiles`.
    let want = p.tiles.unwrap_or(12).clamp(4, 24);
    let mut why: std::collections::BTreeMap<usize, String> = std::collections::BTreeMap::new();
    why.insert(0, "START".into());
    why.insert(n - 1, "END".into());
    for (i, f) in frames.iter().enumerate() {
        for e in &f.events {
            let routine = ["plant", "step", "settle_step", "blink", "ear_flick", "turn_to_focus"].iter().any(|r| e.split(':').next() == Some(r));
            if !routine {
                why.insert(i, e.replace(':', " "));
            }
        }
        if i > 0 && f.gait != frames[i - 1].gait {
            why.entry(i).or_insert_with(|| format!("GAIT {}", f.gait));
        }
    }
    // A flight phase (a jump, a leap), not a gallop's brief suspension.
    let flight = |(a, b): (usize, usize)| (b - a + 1) as f32 >= 0.15 * tps;
    for span in air.iter().filter(|s| flight(**s)) {
        why.entry(apex(*span)).or_insert_with(|| "APEX".into());
    }
    let mut keys: Vec<usize> = why.keys().copied().collect();
    if keys.len() > want {
        let step = (keys.len() - 1) as f32 / (want - 1) as f32;
        keys = (0..want).map(|k| keys[(k as f32 * step).round() as usize]).collect();
        keys.dedup();
    }
    while keys.len() < want {
        let Some((j, gap)) = keys.windows(2).enumerate().map(|(j, w)| (j, w[1] - w[0])).max_by_key(|(_, g)| *g) else { break };
        if gap < 2 {
            break;
        }
        keys.insert(j + 1, keys[j] + gap / 2);
    }

    // Travel direction, for a camera at right angles to it.
    let (first, last) = (&frames[0], &frames[n - 1]);
    let mut dir = last.root.t - first.root.t;
    dir.y = 0.0;
    if dir.length() < 0.05 {
        dir = first.root.r * Vec3::Z;
        dir.y = 0.0;
    }
    let dir = dir.normalize_or(Vec3::Z);
    let rise = frames.iter().map(|f| f.com_h - base_h).fold(0.0f32, f32::max);

    let w = p.width.unwrap_or(2000).clamp(1000, 4096);
    let margin = 24u32;
    let gutter = 10u32;
    let inner = w - 2 * margin;
    let cols = p.cols.unwrap_or(4).clamp(1, 8);
    let tw = (inner - (cols - 1) * gutter) / cols;
    let th = (tw as f32 * 0.62) as u32;

    // Tile camera: one framing (the body, raised by the largest rise) translated with the
    // root along the ground, so every tile has the same scale and the ground stays put.
    let mut tile_cam = side_camera(dir, 0.1);
    let mut pts = body_corners(s, &id, std::iter::once(first.root), Vec3::ZERO)?;
    pts.extend(body_corners(s, &id, std::iter::once(first.root), Vec3::Y * rise)?);
    fit(&mut tile_cam, &pts, tw as f32 / th as f32);
    let mut tiles = Vec::new();
    for (k, &i) in keys.iter().enumerate() {
        let f = &frames[i];
        let mut cam = tile_cam;
        let mut d = f.root.t - first.root.t;
        d.y = f.ground - first.ground;
        cam.target += d;
        let mut img = render_pose(s, &id, Some(f), Show::Mesh, cam, mode, tw, th)?;
        foot_markers(&mut img, &cam, f, &labels, leg, &terrain);
        // Contact forces: an arrow from each loaded foot, half a leg length per body weight.
        let mut grf = None;
        if let Some(tr) = &f.trunk {
            let wgt = tr.mass * 9.81;
            let (twf, thf) = (tw as f32, th as f32);
            for (li, fv) in tr.force.iter().enumerate() {
                if fv.length() < 1.0 {
                    continue;
                }
                let foot = f.feet.get(li).copied().unwrap_or(Vec3::ZERO);
                let tip = foot + *fv / wgt * (0.5 * leg);
                if let (Some(a), Some(b)) = (cam.project(foot, twf, thf), cam.project(tip, twf, thf)) {
                    seg(&mut img, a, b, 4.0, FORCE);
                    annulus(&mut img, b.x, b.y, 0.0, 5.0, FORCE);
                }
            }
            grf = Some(tr.force.iter().map(|v| v.y).sum::<f32>() / wgt);
        }
        let phase = f.trunk.as_ref().map(|t| format!("DYNAMIC {}", t.phase.to_uppercase())).unwrap_or_else(|| "KINEMATIC".into());
        let head = format!("#{}  T {:.2} S  {}  {}", k + 1, time(i), phase, why.get(&i).map(|x| x.as_str()).unwrap_or(""));
        thrum_reference::draw_label(&mut img, 4, 4, &head);
        let foot = match (grf, &f.trunk) {
            (Some(g), Some(tr)) => format!(
                "DOWN {}/{}  COM {:.2} L  VY {:+.2}  PITCH RATE {:+.1}  GRF {:.1} BW",
                planted_count(f),
                f.planted.len(),
                f.com_h / leg,
                tr.linvel.y,
                tr.angvel_body.x,
                g
            ),
            _ => format!("DOWN {}/{}  COM {:.2} L  {:.1} M/S", planted_count(f), f.planted.len(), f.com_h / leg, f.speed),
        };
        thrum_reference::draw_label(&mut img, 4, 26, &foot);
        tiles.push(img);
    }

    // Chronophotograph: one fixed camera over the whole window, every keyframe drawn faintly,
    // the centre-of-mass path, footprints where feet planted, and the tile numbers.
    let cw = inner;
    let ch = (cw as f32 * 0.28) as u32;
    let mut chrono_cam = side_camera(dir, 0.08);
    let mut pts = body_corners(s, &id, frames.iter().map(|f| f.root), Vec3::ZERO)?;
    pts.extend(body_corners(s, &id, std::iter::once(first.root), Vec3::Y * rise)?);
    fit(&mut chrono_cam, &pts, cw as f32 / ch as f32);
    let bg = render_pose(s, &id, None, Show::Mesh, chrono_cam, mode, cw, ch)?;
    let mut chrono = bg.clone();
    for &i in &keys {
        let img = render_pose(s, &id, Some(&frames[i]), Show::Mesh, chrono_cam, mode, cw, ch)?;
        composite(&mut chrono, &img, &bg, 0.5, [1.0; 3], 0.0);
    }
    let (cwf, chf) = (cw as f32, ch as f32);
    for (i, f) in frames.iter().enumerate() {
        for e in &f.events {
            if let Some(name) = e.strip_prefix("plant:") {
                if let Some(li) = f.planted.iter().position(|(l, _)| l == name) {
                    if let Some(q) = chrono_cam.project(f.feet[li], cwf, chf) {
                        annulus(&mut chrono, q.x, q.y, 0.0, 4.0, LEG_COLORS[li % LEG_COLORS.len()]);
                    }
                }
            }
        }
        if i > 0 {
            if let (Some(a), Some(b)) = (chrono_cam.project(frames[i - 1].com, cwf, chf), chrono_cam.project(f.com, cwf, chf)) {
                seg(&mut chrono, a, b, 3.0, [210, 40, 40]);
            }
        }
    }
    // Tile numbers above the path, dropped below it when they would crowd the previous one.
    let mut prev_x = f32::MIN;
    let mut below = false;
    for (k, &i) in keys.iter().enumerate() {
        if let Some(q) = chrono_cam.project(frames[i].com, cwf, chf) {
            annulus(&mut chrono, q.x, q.y, 0.0, 5.0, INK);
            below = q.x - prev_x < 34.0 && !below;
            let ly = if below { q.y + 14.0 } else { q.y - 34.0 };
            thrum_reference::draw_label(&mut chrono, (q.x - 10.0).max(0.0) as u32, ly.max(0.0) as u32, &format!("{}", k + 1));
            prev_x = q.x;
        }
    }
    thrum_reference::draw_label(
        &mut chrono,
        4,
        4,
        "FIXED CAMERA, WHOLE WINDOW. RED LINE: CENTRE OF MASS PATH. DOTS ON THE GROUND: WHERE EACH FOOT PLANTED (LEG COLOUR). NUMBERS: TILES.",
    );

    // Facts for the header.
    let gaits: Vec<String> = {
        let mut g: Vec<String> = Vec::new();
        for f in &frames {
            if g.last() != Some(&f.gait) {
                g.push(f.gait.clone());
            }
        }
        g
    };
    let (vmin, vmax) = frames.iter().fold((f32::MAX, 0.0f32), |(a, b), f| (a.min(f.speed), b.max(f.speed)));
    let mut facts = vec![format!(
        "LEG LENGTH L = {:.3} M. COM HEIGHT AT START {:.2} L. SPEED {:.2}-{:.2} M/S. GAIT SEQUENCE: {}.",
        leg,
        base_h / leg,
        vmin,
        vmax,
        gaits.join(" > ").to_uppercase()
    )];
    let evs: Vec<String> =
        why.iter().filter(|(i, r)| **i != 0 && **i != n - 1 && r.as_str() != "APEX").map(|(i, r)| format!("{} {:.2}S", r, time(*i))).collect();
    if !evs.is_empty() {
        facts.push(format!("EVENTS: {}.", evs.join(", ")));
    }
    let brief: Vec<String> = air.iter().filter(|s| !flight(**s)).map(|(a, b)| format!("{:.2}-{:.2}", time(*a), time(*b))).collect();
    if !brief.is_empty() {
        facts.push(format!("BRIEF SUSPENSIONS (ALL FEET UP UNDER 0.15 S, NORMAL IN A GALLOP): {} S.", brief.join(", ")));
    }
    for span in air.iter().filter(|s| flight(**s)) {
        let (a, b) = *span;
        let top = apex(*span);
        let r = frames[top].com_h - frames[a].com_h;
        let dt = (b - a + 1) as f32 / tps;
        // The rise a free flight from this take-off speed makes (v^2 / 2g); with no trunk record,
        // the symmetric-flight estimate g T^2 / 8.
        let ballistic = frames[a].trunk.as_ref().map(|t| t.linvel.y.max(0.0).powi(2) / (2.0 * 9.81)).unwrap_or(9.81 * dt * dt / 8.0);
        let mut run = frames[b].root.t - frames[a].root.t;
        run.y = 0.0;
        facts.push(format!(
            "AIRBORNE (NO FOOT PLANTED) {:.2}-{:.2} S = {:.2} S: COM RISES {:.3} M ({:.2} L), APEX AT {:.2} S, TRAVELS {:.2} M. BALLISTIC CHECK: A FREE FLIGHT FROM THAT TAKE-OFF RISES {:.3} M.",
            time(a),
            time(b),
            dt,
            r,
            r / leg,
            time(top),
            run.length(),
            ballistic
        ));
    }
    let mut hang = Vec::new();
    let mut worst_slide = 0.0f32;
    for (li, lab) in labels.iter().enumerate() {
        let ticks =
            frames.iter().filter(|f| f.planted.get(li).map(|x| x.1).unwrap_or(false) && f.clearance.get(li).copied().unwrap_or(0.0) > HANG_L * leg).count();
        hang.push(format!("{lab} {ticks}"));
        for f in &frames {
            if f.planted.get(li).map(|x| x.1).unwrap_or(false) {
                worst_slide = worst_slide.max(f.slide.get(li).copied().unwrap_or(0.0));
            }
        }
    }
    facts.push(format!(
        "TICKS A PLANTED FOOT HANGS ABOVE THE GROUND: {}. WORST PLANTED FOOT SLIDE IN ONE TICK: {:.1} MM.",
        hang.join(", "),
        worst_slide * 1000.0
    ));

    // The dynamic trunk: what it is, what the take-off and landing did, and whether momentum is
    // accounted for by gravity and the contacts alone.
    let dyn_idx: Vec<usize> = (0..n).filter(|&i| frames[i].trunk.is_some()).collect();
    if let (Some(&a), Some(&b)) = (dyn_idx.first(), dyn_idx.last()) {
        let t0r = frames[a].trunk.clone().unwrap_or_default();
        facts.push(format!(
            "DYNAMIC TRUNK {:.2}-{:.2} S: A RIGID BODY OF {:.1} KG ({}), PITCH INERTIA {:.2} KG M2, MOVED ONLY BY GRAVITY, THE FEET'S CONTACT FORCES (PUSH-ONLY, FRICTION 0.9, HIP/KNEE/ANKLE TORQUE LIMITS, LEG REACH) AND ITS OWN BODY TOUCHING THE GROUND. ANY TICK OUTSIDE THAT SPAN IS SCRIPTED (KINEMATIC).",
            time(a),
            time(b),
            t0r.mass,
            t0r.mass_source.to_uppercase(),
            t0r.inertia.x
        ));
        let m = t0r.mass;
        let (mut jf, mut jb) = (Vec3::ZERO, Vec3::ZERO);
        for &i in &dyn_idx[1..] {
            if let Some(t) = &frames[i].trunk {
                jf += t.impulse.iter().fold(Vec3::ZERO, |x, y| x + *y);
                jb += t.body_impulse;
            }
        }
        let tb = frames[b].trunk.clone().unwrap_or_default();
        let dp = (tb.linvel - t0r.linvel) * m;
        let grav = Vec3::new(0.0, -9.81 * m * (dyn_idx.len() - 1) as f32 / tps, 0.0);
        facts.push(format!(
            "MOMENTUM CHECK: CHANGE {:.1} N S = FEET {:.1} + BODY CONTACT {:.1} + GRAVITY {:.1} (RESIDUAL {:.2} N S).",
            dp.length(),
            jf.length(),
            jb.length(),
            grav.length(),
            (dp - jf - jb - grav).length()
        ));
        let take = (0..n).find(|&i| frames[i].events.iter().any(|e| e == "leap:takeoff"));
        let land = (0..n).find(|&i| frames[i].events.iter().any(|e| e == "leap:landing"));
        if let Some(i) = (0..n).find(|&i| frames[i].events.iter().any(|e| e == "leap:infeasible")) {
            let t = frames[i].trunk.clone().unwrap_or_default();
            facts.push(format!(
                "JUMP NOT ATTEMPTED AT {:.2} S: THE SUPPORTS COULD DELIVER {:.2} M/S OF THE {:.2} M/S ASKED FOR, SO THE BODY RECOVERED INTO THE RUN.",
                time(i),
                t.predicted_vy,
                t.requested_vy
            ));
        }
        let bodyhits: Vec<String> =
            (0..n).filter(|&i| frames[i].trunk.as_ref().is_some_and(|t| t.body_impulse.length() > 0.5)).map(|i| format!("{:.2}", time(i))).collect();
        facts.push(if bodyhits.is_empty() {
            "THE BODY ITSELF NEVER TOUCHED THE GROUND.".to_string()
        } else {
            format!("THE BODY ITSELF TOUCHED THE GROUND AT {} S.", bodyhits.join(", "))
        });
        if let Some(t) = take.and_then(|i| frames[i].trunk.clone()) {
            facts.push(format!(
                "TAKE-OFF: ASKED {:.2} M/S UP, PREDICTED {:.2}, REACHED {:+.2} M/S UP AND {:.2} M/S FORWARD, PITCH RATE {:+.2} RAD/S (POSITIVE RAISES THE NOSE).",
                t.requested_vy,
                t.predicted_vy,
                t.linvel.y,
                Vec3::new(t.linvel.x, 0.0, t.linvel.z).length(),
                t.angvel_body.x
            ));
        }
        if let Some(l) = land {
            let peak = frames[l..].iter().filter_map(|f| f.trunk.as_ref()).map(|t| t.force.iter().map(|v| v.y).sum::<f32>()).fold(0.0f32, f32::max);
            let body: f32 = frames[l..].iter().filter_map(|f| f.trunk.as_ref()).map(|t| t.body_impulse.length()).sum();
            facts.push(format!(
                "LANDING AT {:.2} S: PEAK GROUND FORCE {:.1} BODY WEIGHTS; IMPULSE TAKEN BY THE BODY ITSELF (NOT THE FEET) {:.1} N S.",
                time(l),
                peak / (m * 9.81),
                body
            ));
        }
    }

    // Header text.
    let big = 3i64;
    let small = 2i64;
    let line_big = 7 * big as u32 + 10;
    let line_small = 7 * small as u32 + 8;
    let max_big = (inner as i64 / (6 * big)) as usize;
    let max_small = (inner as i64 / (6 * small)) as usize;
    let title = format!("MOTION REVIEW: {}, {:.2} S OF SIMULATION FROM TICK {}", id.to_uppercase(), seconds, t0);
    let intent = wrap(&format!("INTENDED: {}", p.intent.clone().unwrap_or_else(|| "(NOT GIVEN)".into()).to_uppercase()), max_big);
    let mut fact_lines = Vec::new();
    for f in &facts {
        fact_lines.extend(wrap(f, max_small));
    }
    let legend = wrap(
        "HOW TO READ: TILES ARE FROM A SIDE CAMERA AT ONE FIXED SCALE THAT ONLY SLIDES ALONG THE GROUND, SO HEIGHT CHANGES ARE REAL. ORANGE ARROWS: CONTACT FORCE AT EACH FOOT, HALF A LEG LENGTH PER BODY WEIGHT. FOOTFALL ROWS: COLOURED BAR = FOOT PLANNED DOWN, BLACK BAND UNDER IT = FOOT ACTUALLY CARRYING FORCE. AIRBORNE SPANS (BLUE) MEAN NO FOOT CARRIES FORCE AND THE BODY DOES NOT TOUCH THE GROUND. FOOT MARKERS: GREEN DOT = PLANTED ON THE GROUND; RED DOT = PLANTED BUT ABOVE THE GROUND; WHITE DOT = IN SWING. A GREY OR RED LINE DROPS FROM A RAISED FOOT TO THE GROUND UNDER IT. RING COLOUR AND LABEL = LEG (F/H = FORE/HIND, L/R = LEFT/RIGHT). PLEASE LIST WHAT LOOKS PHYSICALLY WRONG OR UNNATURAL, CITING TILE NUMBERS.",
        max_small,
    );
    let header_h = margin + line_big + 6 + intent.len() as u32 * line_big + 8 + fact_lines.len() as u32 * line_small + 8 + legend.len() as u32 * line_small + 8;

    // Timeline: footfall rows, COM height, speed, all on one clock with the tiles marked.
    let left = 150u32;
    let plot_w = inner - left;
    let row = 24u32;
    let nl = labels.len().max(frames[0].planted.len()) as u32;
    let hh = 120u32;
    let vh = 80u32;
    let dyn_rows = if frames.iter().any(|f| f.trunk.is_some()) { 4u32 } else { 0 };
    let dh = 80u32;
    let tl_h = 28 + nl * row + 16 + hh + 16 + vh + dyn_rows * (16 + dh) + 34;

    let rows = (keys.len() as u32).div_ceil(cols);
    let tiles_h = rows * th + (rows - 1) * gutter;
    let h = header_h + tiles_h + 20 + ch + 20 + tl_h + margin;
    let mut out = RgbaImage::from_pixel(w, h, image::Rgba([PAPER[0], PAPER[1], PAPER[2], 255]));

    let mut y = margin;
    text(&mut out, margin, y, &title, big, INK);
    y += line_big + 6;
    for l in &intent {
        text(&mut out, margin, y, l, big, [20, 70, 150]);
        y += line_big;
    }
    y += 8;
    for l in &fact_lines {
        text(&mut out, margin, y, l, small, INK);
        y += line_small;
    }
    y += 8;
    for l in &legend {
        text(&mut out, margin, y, l, small, [90, 90, 96]);
        y += line_small;
    }
    let y_tiles = header_h;
    for (k, img) in tiles.iter().enumerate() {
        let (c, r) = (k as u32 % cols, k as u32 / cols);
        image::imageops::overlay(&mut out, img, (margin + c * (tw + gutter)) as i64, (y_tiles + r * (th + gutter)) as i64);
    }
    let y_chrono = y_tiles + tiles_h + 20;
    image::imageops::overlay(&mut out, &chrono, margin as i64, y_chrono as i64);

    let y0 = y_chrono + ch + 20;
    let x0 = margin + left;
    let xs: Vec<u32> = (0..n).map(|i| x0 + ((i as f32 / (n.max(2) - 1) as f32) * (plot_w - 1) as f32) as u32).collect();
    let rows_top = y0 + 28;
    let bottom = rows_top + nl * row + 16 + hh + 16 + vh + dyn_rows * (16 + dh);
    // The dynamic trunk's span shaded warm, airborne spans cool, then tick lines every 0.1 s.
    for i in 0..n {
        if frames[i].trunk.is_some() {
            let x1 = if i + 1 < n { xs[i + 1] } else { xs[i] + 1 };
            fill_rect(&mut out, xs[i], rows_top, x1.max(xs[i] + 1), bottom, [250, 238, 222]);
        }
    }
    for (a, b) in &air {
        fill_rect(&mut out, xs[*a], rows_top, xs[*b] + 1, bottom, [222, 234, 250]);
    }
    let tenth = (tps / 10.0).round().max(1.0) as usize;
    for i in (0..n).step_by(tenth) {
        fill_rect(&mut out, xs[i], rows_top, xs[i] + 1, bottom, [215, 215, 212]);
        text(&mut out, xs[i].saturating_sub(10), bottom + 8, &format!("{:.1}", time(i)), small, INK);
    }
    for (li, lab) in labels.iter().enumerate() {
        let ry = rows_top + li as u32 * row;
        let col = LEG_COLORS[li % LEG_COLORS.len()];
        for i in 0..n {
            if frames[i].planted.get(li).map(|x| x.1).unwrap_or(false) {
                let x1 = if i + 1 < n { xs[i + 1] } else { xs[i] + 1 };
                fill_rect(&mut out, xs[i], ry + 4, x1.max(xs[i] + 1), ry + row - 4, col);
                if frames[i].clearance.get(li).copied().unwrap_or(0.0) > HANG_L * leg {
                    fill_rect(&mut out, xs[i], ry + 4, x1.max(xs[i] + 1), ry + 10, HANG_FOOT);
                }
            }
            // Actual contact: a dark band where the foot carries force (dynamic trunk only).
            if let Some(t) = &frames[i].trunk {
                if t.force.get(li).is_some_and(|v| v.length() > 0.02 * t.mass * 9.81) {
                    let x1 = if i + 1 < n { xs[i + 1] } else { xs[i] + 1 };
                    fill_rect(&mut out, xs[i], ry + row - 9, x1.max(xs[i] + 1), ry + row - 4, INK);
                }
            }
        }
        text(&mut out, margin, ry + 5, &format!("{lab} DOWN"), small, col);
    }
    let yh = rows_top + nl * row + 16;
    let heights: Vec<f32> = frames.iter().map(|f| f.com_h / leg).collect();
    let hmax = heights.iter().cloned().fold(base_h / leg, f32::max) * 1.05;
    let hmin = heights.iter().cloned().fold(base_h / leg, f32::min) * 0.9;
    trace_panel(&mut out, &xs, x0, plot_w, yh, hh, &heights, hmin, hmax, Some(base_h / leg), [200, 60, 60]);
    text(&mut out, margin, yh + 4, "COM HEIGHT", small, INK);
    text(&mut out, margin, yh + 26, &format!("{hmin:.2}-{hmax:.2} L"), small, INK);
    text(&mut out, margin, yh + 48, "DASH: START", small, [110, 110, 110]);
    let yv = yh + hh + 16;
    let speeds: Vec<f32> = frames.iter().map(|f| f.speed).collect();
    let smax = vmax.max(0.5) * 1.1;
    trace_panel(&mut out, &xs, x0, plot_w, yv, vh, &speeds, 0.0, smax, None, [50, 120, 60]);
    text(&mut out, margin, yv + 4, "SPEED M/S", small, INK);
    text(&mut out, margin, yv + 26, &format!("0-{smax:.1}"), small, INK);
    if dyn_rows > 0 {
        let wgt = frames.iter().find_map(|f| f.trunk.as_ref().map(|t| t.mass * 9.81)).unwrap_or(1.0);
        // Vertical ground force per leg and in total, in body weights.
        let y1 = yv + vh + 16;
        let total: Vec<Option<f32>> = frames.iter().map(|f| f.trunk.as_ref().map(|t| t.force.iter().map(|v| v.y).sum::<f32>() / wgt)).collect();
        let fmax = total.iter().flatten().cloned().fold(1.5f32, f32::max) * 1.1;
        for li in 0..labels.len() {
            let per: Vec<Option<f32>> = frames.iter().map(|f| f.trunk.as_ref().map(|t| t.force.get(li).map(|v| v.y).unwrap_or(0.0) / wgt)).collect();
            trace_gaps(&mut out, &xs, x0, plot_w, y1, dh, &per, 0.0, fmax, false, LEG_COLORS[li % LEG_COLORS.len()]);
        }
        trace_gaps(&mut out, &xs, x0, plot_w, y1, dh, &total, 0.0, fmax, false, INK);
        for (i, f) in frames.iter().enumerate() {
            if f.trunk.as_ref().is_some_and(|t| t.body_impulse.length() > 0.5) {
                fill_rect(&mut out, xs[i], y1, xs[i] + 3, y1 + dh, HANG_FOOT);
            }
        }
        text(&mut out, margin, y1 + 4, "GROUND FORCE", small, INK);
        text(&mut out, margin, y1 + 26, &format!("0-{fmax:.1} BW"), small, INK);
        text(&mut out, margin, y1 + 48, "RED: BODY HITS", small, [110, 110, 110]);
        // Pitch rate.
        let y2 = y1 + dh + 16;
        let pr: Vec<Option<f32>> = frames.iter().map(|f| f.trunk.as_ref().map(|t| t.angvel_body.x)).collect();
        let pm = pr.iter().flatten().fold(1.0f32, |a, b| a.max(b.abs())) * 1.1;
        trace_gaps(&mut out, &xs, x0, plot_w, y2, dh, &pr, -pm, pm, true, [120, 60, 170]);
        text(&mut out, margin, y2 + 4, "PITCH RATE", small, INK);
        text(&mut out, margin, y2 + 26, &format!("+-{pm:.1} RAD/S"), small, INK);
        text(&mut out, margin, y2 + 48, "UP: NOSE UP", small, [110, 110, 110]);
        // Energy: kinetic and potential, relative to the start of the dynamic span.
        let y3 = y2 + dh + 16;
        let pe0 = frames.iter().find_map(|f| f.trunk.as_ref().map(|t| t.pe)).unwrap_or(0.0);
        let ke: Vec<Option<f32>> = frames.iter().map(|f| f.trunk.as_ref().map(|t| t.ke_lin + t.ke_rot)).collect();
        let pe: Vec<Option<f32>> = frames.iter().map(|f| f.trunk.as_ref().map(|t| t.pe - pe0)).collect();
        let tot: Vec<Option<f32>> = ke.iter().zip(&pe).map(|(a, b)| a.zip(*b).map(|(a, b)| a + b)).collect();
        let all: Vec<f32> = ke.iter().chain(&pe).chain(&tot).flatten().cloned().collect();
        let (elo, ehi) = (all.iter().cloned().fold(0.0f32, f32::min) * 1.1 - 1.0, all.iter().cloned().fold(1.0f32, f32::max) * 1.1);
        trace_gaps(&mut out, &xs, x0, plot_w, y3, dh, &ke, elo, ehi, true, [200, 60, 60]);
        trace_gaps(&mut out, &xs, x0, plot_w, y3, dh, &pe, elo, ehi, true, [50, 120, 200]);
        trace_gaps(&mut out, &xs, x0, plot_w, y3, dh, &tot, elo, ehi, true, INK);
        text(&mut out, margin, y3 + 4, "ENERGY J", small, INK);
        text(&mut out, margin, y3 + 26, "RED KE BLUE PE", small, [110, 110, 110]);
        text(&mut out, margin, y3 + 48, "BLACK: SUM", small, [110, 110, 110]);
        // Balance: the centre of mass over the support polygon (positive) or outside it.
        let y4 = y3 + dh + 16;
        let bal: Vec<Option<f32>> = frames.iter().map(|f| f.trunk.as_ref().and_then(|t| t.balance_margin.is_finite().then_some(t.balance_margin))).collect();
        let bm = bal.iter().flatten().fold(0.05f32, |a, b| a.max(b.abs())) * 1.1;
        trace_gaps(&mut out, &xs, x0, plot_w, y4, dh, &bal, -bm, bm, true, [40, 140, 120]);
        text(&mut out, margin, y4 + 4, "BALANCE M", small, INK);
        text(&mut out, margin, y4 + 26, "UP: COM OVER FEET", small, [110, 110, 110]);
        text(&mut out, margin, y4 + 48, "GAP: NO FEET", small, [110, 110, 110]);
    }
    // Tile moments.
    for (k, &i) in keys.iter().enumerate() {
        for yy in (rows_top..bottom).step_by(6) {
            fill_rect(&mut out, xs[i], yy, xs[i] + 2, yy + 3, INK);
        }
        let lab = format!("{}", k + 1);
        let lw = thrum_reference::text_width(&lab, small) as u32;
        text(&mut out, xs[i].saturating_sub(lw / 2), y0 + 4, &lab, small, INK);
    }
    text(&mut out, margin, y0 + 4, "TILE", small, INK);
    text(&mut out, margin, bottom + 8, "TIME S", small, INK);

    let path = s.out_path(&p.path.unwrap_or_else(|| "review_sheet.png".into()))?;
    save(&out, &path)?;
    if let Some(dp) = &p.data_path {
        let dp = s.out_path(dp)?;
        let ticks: Vec<Value> = frames
            .iter()
            .enumerate()
            .map(|(i, f)| {
                json!({
                    "t": time(i), "tick": f.tick, "events": f.events, "gait": f.gait, "speed": f.speed,
                    "com": f.com, "com_h": f.com_h, "planted": f.planted, "clearance": f.clearance, "extension": f.extension,
                    "slide": f.slide, "trunk": f.trunk,
                })
            })
            .collect();
        if let Some(dir) = dp.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        std::fs::write(&dp, serde_json::to_string_pretty(&ticks).unwrap_or_default())
            .map_err(|e| ToolError::failed(format!("cannot write {}: {e}", dp.display())))?;
    }
    Ok(json!({
        "path": path,
        "width": w,
        "height": h,
        "keyframes": keys.iter().map(|i| json!({"tick": frames[*i].tick, "t": time(*i), "why": why.get(i)})).collect::<Vec<_>>(),
        "airborne": air.iter().map(|(a, b)| json!({"from": time(*a), "to": time(*b)})).collect::<Vec<_>>(),
        "facts": facts,
        "end_tick": s.world.tick,
    }))
}

#[derive(Deserialize, JsonSchema)]
struct Capabilities {
    creature: Option<String>,
    /// The chart (PNG). Default `capabilities.png`.
    path: Option<String>,
    /// The full per-tick record (JSON). Default `capabilities.json`.
    data_path: Option<String>,
    /// Image width in pixels. Default 1800.
    width: Option<u32>,
}

/// What the body can physically do through its contacts, before any gait or jump: the physical
/// model's checks and the capability scenarios (stand, three-foot balance, an infeasible diagonal
/// stance, crouch, upward extension, a hind-only push, a drop landing), each run headless on the
/// dynamic trunk with the motor's own controller, charted with height, tilt, per-foot vertical
/// force and per-foot use of its strength.
fn capabilities(s: &mut Session, p: Capabilities) -> ToolResult {
    let id = s.pick(&p.creature)?;
    let c = s.world.creature(&id).ok_or_else(|| ToolError::failed(format!("no creature {id}")))?;
    let r = c.motor.capabilities();
    let leg = c.motor.rig.leg_length.max(1e-3);
    let data = s.out_path(&p.data_path.unwrap_or_else(|| "capabilities.json".into()))?;
    std::fs::write(&data, serde_json::to_string(&r).map_err(|e| ToolError::failed(e.to_string()))?)
        .map_err(|e| ToolError::failed(format!("cannot write {}: {e}", data.display())))?;
    let w = p.width.unwrap_or(1800).clamp(1000, 4000);
    let small = 2i64;
    let line_h = 18u32;
    let margin = 30u32;
    let m = &r.model;
    let mut head: Vec<String> = vec![
        format!("PHYSICAL CAPABILITIES OF {}", id.to_uppercase()),
        format!(
            "MASS {:.1} KG ({}), CENTRE OF MASS {:.3} {:.3} {:.3} M, INERTIA {:.3} {:.3} {:.3} KG M2, RADII OF GYRATION {:.3} {:.3} {:.3} M",
            m.mass, m.mass_source, m.com.x, m.com.y, m.com.z, m.inertia_diag.x, m.inertia_diag.y, m.inertia_diag.z, m.gyration.x, m.gyration.y, m.gyration.z
        ),
        format!(
            "SHOULDER/HIP JOINT HEIGHT {:.3} M, COLLIDER {:.3} x {:.3} x {:.3} M, TIMESTEP {:.4} S IN {} SUBSTEPS",
            m.shoulder_height,
            m.hull_hi.x - m.hull_lo.x,
            m.hull_hi.y - m.hull_lo.y,
            m.body_length,
            m.dt,
            m.substeps
        ),
    ];
    for l in &m.legs {
        head.push(format!(
            "{}: LENGTH {:.3} M, PEAK TORQUE HIP {:.0} KNEE {:.0} ANKLE {:.0} N M; STANDING AT {:.2} EXTENSION IT CAN PUSH {:.2} BODY WEIGHTS UP, CROUCHED {:.2}",
            l.id.to_uppercase(),
            l.length,
            l.tau[0],
            l.tau[1],
            l.tau[2],
            l.stand_extension,
            l.stand_capacity_bw,
            l.crouch_capacity_bw
        ));
    }
    for ch in &m.checks {
        head.push(format!("MODEL {} {}: {:.4} (LIMIT {:.4} {})", if ch.ok { "OK" } else { "FAIL" }, ch.name.to_uppercase(), ch.value, ch.limit, ch.unit));
    }
    let chars = ((w - 2 * margin) / 12) as usize;
    let mut blocks: Vec<Vec<String>> = Vec::new();
    for sc in &r.scenarios {
        let mut b = vec![format!("{} {}: {}", if sc.passed { "PASS" } else { "FAIL" }, sc.name.to_uppercase(), sc.purpose.to_uppercase())];
        b.extend(wrap(&sc.outcome.to_uppercase(), chars));
        for ch in sc.checks.iter().filter(|c| !c.ok) {
            b.push(format!("FAILED {}: {:.3} (LIMIT {:.3} {})", ch.name.to_uppercase(), ch.value, ch.limit, ch.unit));
        }
        blocks.push(b);
    }
    let plot_h = 120u32;
    let h = margin * 2 + head.len() as u32 * line_h + 20 + blocks.iter().map(|b| b.len() as u32 * line_h + plot_h + 50).sum::<u32>();
    let mut img = RgbaImage::from_pixel(w, h, image::Rgba([PAPER[0], PAPER[1], PAPER[2], 255]));
    let mut y = margin;
    for (k, l) in head.iter().enumerate() {
        let col = if l.starts_with("MODEL FAIL") { HANG_FOOT } else { INK };
        text(&mut img, margin, y, l, if k == 0 { 3 } else { small }, col);
        y += if k == 0 { 30 } else { line_h };
    }
    y += 20;
    let plots = 4u32;
    let gap = 40u32;
    let pw = (w - 2 * margin - (plots - 1) * gap) / plots;
    let weight = m.mass * 9.81;
    for (sc, b) in r.scenarios.iter().zip(&blocks) {
        for (k, l) in b.iter().enumerate() {
            let col = if k == 0 {
                if sc.passed {
                    OK_FOOT
                } else {
                    HANG_FOOT
                }
            } else if l.starts_with("FAILED") {
                HANG_FOOT
            } else {
                INK
            };
            text(&mut img, margin, y, l, small, col);
            y += line_h;
        }
        y += 22;
        let n = sc.ticks.len().max(2);
        let h0 = sc.ticks.first().map(|t| t.height).unwrap_or(0.0);
        let panels: [(&str, f32, f32); 4] = [
            ("HEIGHT (CM, FROM START)", -50.0 * leg, 25.0 * leg),
            ("PITCH BLUE, ROLL RED (DEG)", -10.0, 10.0),
            ("VERTICAL FORCE PER FOOT (BODY WEIGHTS)", 0.0, 3.0),
            ("STRENGTH IN USE PER FOOT", 0.0, 1.2),
        ];
        for (pi, (title, lo, hi)) in panels.iter().enumerate() {
            let x0 = margin + pi as u32 * (pw + gap);
            text(&mut img, x0, y - 20, title, small, [110, 110, 110]);
            let xs: Vec<u32> = (0..sc.ticks.len()).map(|i| x0 + (i as u32 * (pw - 1)) / (n as u32 - 1)).collect();
            let series = |f: &dyn Fn(&thrum_motor::capability::Tick) -> Option<f32>| sc.ticks.iter().map(f).collect::<Vec<_>>();
            match pi {
                0 => trace_gaps(&mut img, &xs, x0, pw, y, plot_h, &series(&|t| Some(100.0 * (t.height - h0))), *lo, *hi, true, INK),
                1 => {
                    trace_gaps(&mut img, &xs, x0, pw, y, plot_h, &series(&|t| Some(t.pitch.to_degrees())), *lo, *hi, true, [40, 90, 200]);
                    trace_gaps(&mut img, &xs, x0, pw, y, plot_h, &series(&|t| Some(t.roll.to_degrees())), *lo, *hi, true, HANG_FOOT);
                }
                _ => {
                    for li in 0..r.legs.len() {
                        let col = LEG_COLORS[li % LEG_COLORS.len()];
                        let v = if pi == 2 {
                            series(&|t| (t.contact[li] != "lifted").then(|| t.force[li].y / weight))
                        } else {
                            series(&|t| (t.contact[li] != "lifted").then_some(t.usage[li]))
                        };
                        trace_gaps(&mut img, &xs, x0, pw, y, plot_h, &v, *lo, *hi, false, col);
                    }
                }
            }
            // Body contact marks under every panel.
            for (i, t) in sc.ticks.iter().enumerate() {
                if t.body_impulse.length() > 1e-3 {
                    fill_rect(&mut img, xs[i], y + plot_h + 2, xs[i] + 2, y + plot_h + 8, HANG_FOOT);
                }
            }
        }
        y += plot_h + 28;
    }
    let mut ly = margin;
    for (li, name) in r.legs.iter().enumerate() {
        let x = w - margin - 220;
        fill_rect(&mut img, x, ly + 4, x + 24, ly + 10, LEG_COLORS[li % LEG_COLORS.len()]);
        text(&mut img, x + 32, ly, &name.to_uppercase(), small, INK);
        ly += line_h;
    }
    let path = s.out_path(&p.path.unwrap_or_else(|| "capabilities.png".into()))?;
    img.save(&path).map_err(|e| ToolError::failed(format!("cannot write {}: {e}", path.display())))?;
    let scenarios: Vec<Value> = r
        .scenarios
        .iter()
        .map(|sc| json!({"name": sc.name, "passed": sc.passed, "outcome": sc.outcome, "failed": sc.checks.iter().filter(|c| !c.ok).map(|c| json!({"check": c.name, "value": c.value, "limit": c.limit, "unit": c.unit})).collect::<Vec<_>>()}))
        .collect();
    Ok(
        json!({"path": path, "data_path": data, "passed": r.passed(), "model": {"mass": m.mass, "source": m.mass_source, "com": [m.com.x, m.com.y, m.com.z], "inertia": [m.inertia_diag.x, m.inertia_diag.y, m.inertia_diag.z], "legs": m.legs.iter().map(|l| json!({"leg": l.id, "length": l.length, "tau": l.tau, "stand_extension": l.stand_extension, "stand_capacity_bw": l.stand_capacity_bw, "crouch_capacity_bw": l.crouch_capacity_bw})).collect::<Vec<_>>(), "checks": m.checks.iter().map(|c| json!({"check": c.name, "value": c.value, "limit": c.limit, "ok": c.ok})).collect::<Vec<_>>()}, "scenarios": scenarios}),
    )
}

#[derive(Deserialize, JsonSchema)]
struct Inspect {
    creature: Option<String>,
    /// Simulated seconds to capture from now (the simulation is advanced). Default 1.5.
    seconds: Option<f32>,
    /// Ticks between rows. Default 2.
    every: Option<u32>,
    /// Rows per page. Default 8.
    rows: Option<u32>,
    /// Width of each view tile in pixels. Default 360.
    tile: Option<u32>,
    mode: Option<String>,
    /// Output directory for `page_NN.png` and `inspect.json`. Default `inspect`.
    dir: Option<String>,
}

/// What one captured tick measures, for a reader judging the motion.
#[derive(Clone, Default, serde::Serialize)]
struct Measured {
    t: f32,
    tick: u64,
    phase: String,
    gait: String,
    heading: f32,
    /// Wanted heading minus heading (rad), while the trunk is dynamic.
    heading_err: Option<f32>,
    /// Body pitch (rad, positive raises the nose) and the controller's wanted pitch.
    pitch: f32,
    want_pitch: Option<f32>,
    speed: f32,
    want_speed: Option<f32>,
    /// Centre-of-mass height above the ground and the wanted height (leg lengths).
    height_l: f32,
    want_height_l: Option<f32>,
    /// Chest bone's angle against the hips bone in the body's side plane, less the same at rest
    /// (rad): positive arches the back up, negative sags it.
    spine_bend: Option<f32>,
    /// Lowest torso joint (hips, spine, chest) above the ground (leg lengths).
    torso_low_l: Option<f32>,
    /// Trunk pitch measured on the skeleton, the line from the hind hip joints to the fore ones
    /// (rad, positive raises the nose), and the hind hip joints' height above the ground (leg
    /// lengths): the measures the motion-capture reference uses.
    trunk_pitch: Option<f32>,
    hip_height_l: Option<f32>,
    /// Animated ticks: what the planted feet could not give of the wrench the motion needs
    /// (body weights) and the first limit that held them short.
    physics_short_bw: Option<f32>,
    physics_binding: Option<String>,
    /// The force the motion needs from the feet, in body weights (vertical, and its size).
    physics_need_y_bw: Option<f32>,
    physics_need_bw: Option<f32>,
    /// The horizontal part of that force, forward and to the left, in body weights.
    physics_need_fwd_side_bw: Option<[f32; 2]>,
    /// Per leg: foot ahead (+) or behind (-) its hip along the heading, and hip-to-foot distance
    /// over leg length.
    reach_l: Vec<f32>,
    extension: Vec<f32>,
    /// Head's turn rate against the chest (rad/s).
    head_rate: Option<f32>,
    body_touch: bool,
    feet_down: Vec<bool>,
    binding: Vec<String>,
    deficit_bw: Option<f32>,
}

/// Sagittal angle (rad) of a bone's direction in the frame of `heading`: 0 along the heading,
/// positive upward.
fn sagittal(dir: Vec3, heading: f32) -> f32 {
    let fwd = Vec3::new(heading.sin(), 0.0, heading.cos());
    dir.dot(Vec3::Y).atan2(dir.dot(fwd))
}

fn wrap_pi(a: f32) -> f32 {
    let t = std::f32::consts::TAU;
    (a + std::f32::consts::PI).rem_euclid(t) - std::f32::consts::PI
}

/// Agent inspection: every few ticks a row of views from cameras locked to the body's heading
/// (side, side bones, front, top; orthographic, so sizes and heights compare across rows and a
/// turn cannot carry the body out of view), with what was asked and what happened beside it, and
/// a list of findings measured against stated limits.
fn inspect(s: &mut Session, p: Inspect) -> ToolResult {
    let id = s.pick(&p.creature)?;
    let mode = parse_mode(&p.mode, RenderMode::Lit)?;
    let tps = thrum_sim::TICKS_PER_SECOND as f32;
    let seconds = p.seconds.unwrap_or(1.5).clamp(0.1, 20.0);
    let every = p.every.unwrap_or(2).clamp(1, 60) as usize;
    let rows_pp = p.rows.unwrap_or(8).clamp(1, 24) as usize;
    let tw = p.tile.unwrap_or(360).clamp(160, 1024);
    let th = (tw as f32 / 1.5) as u32;
    let dir = s.out_path(p.dir.as_deref().unwrap_or("inspect"))?;
    let _ = std::fs::create_dir_all(&dir);

    let (skel, rig_legs, leg, lo, hi) = {
        let c = s.world.creature(&id).ok_or_else(|| ToolError::invalid(format!("no creature `{id}`")))?;
        let (lo, hi) = c.assets.mesh.bounds();
        (c.assets.skeleton.clone(), c.motor.rig.legs.clone(), c.motor.rig.leg_length.max(1e-3), lo, hi)
    };
    let weight_n = s.world.creature(&id).map(|c| c.motor.trunk_mass().mass * 9.81).unwrap_or(1.0).max(1e-3);
    let labels = leg_labels(s, &id);
    let terrain = s.world.env.terrain;
    let frames = capture(s, &id, (seconds * tps).round() as u64)?;
    let n = frames.len();
    let t0 = frames[0].tick;

    use thrum_core::skeleton::BoneRole;
    let role = |r: BoneRole| skel.bones.iter().position(|b| b.role == r);
    let (hips, chest, head) = (role(BoneRole::Hips), role(BoneRole::Chest), role(BoneRole::Head));
    let torso: Vec<usize> =
        skel.bones.iter().enumerate().filter(|(_, b)| matches!(b.role, BoneRole::Hips | BoneRole::Spine | BoneRole::Chest)).map(|(i, _)| i).collect();
    let rest_world = skel.rest_pose().world(&skel);
    let rest_bend = match (hips, chest) {
        (Some(a), Some(b)) => Some(wrap_pi(sagittal(rest_world[b].r * Vec3::Y, 0.0) - sagittal(rest_world[a].r * Vec3::Y, 0.0))),
        _ => None,
    };

    // Measure every tick.
    let mut meas: Vec<Measured> = Vec::with_capacity(n);
    let mut prev_head: Option<thrum_core::Quat> = None;
    for f in &frames {
        let world = f.pose.world(&skel);
        let wx: Vec<Xf> = world.iter().map(|x| f.root.mul(x)).collect();
        let fwd = f.root.r * Vec3::Z;
        let heading = fwd.x.atan2(fwd.z);
        let pitch = fwd.y.clamp(-1.0, 1.0).asin();
        let tr = f.trunk.as_ref();
        let spine_bend = match (hips, chest, rest_bend) {
            (Some(a), Some(b), Some(r)) => Some(wrap_pi(sagittal(wx[b].r * Vec3::Y, heading) - sagittal(wx[a].r * Vec3::Y, heading) - r)),
            _ => None,
        };
        let torso_low_l = torso.iter().map(|&i| (wx[i].t.y - terrain.height(wx[i].t.x, wx[i].t.z)) / leg).reduce(f32::min);
        let fh = Vec3::new(heading.sin(), 0.0, heading.cos());
        let reach_l = rig_legs.iter().enumerate().map(|(li, l)| (f.feet.get(li).copied().unwrap_or(Vec3::ZERO) - wx[l.bones[0]].t).dot(fh) / leg).collect();
        let rel = match (chest, head) {
            (Some(c), Some(h)) => Some((wx[c].r.inverse() * wx[h].r).normalize()),
            _ => None,
        };
        let head_rate = match (rel, prev_head) {
            (Some(q), Some(pq)) => {
                let d = (pq.inverse() * q).normalize();
                Some(2.0 * d.w.abs().clamp(0.0, 1.0).acos() * tps)
            }
            _ => None,
        };
        prev_head = rel;
        let girdle = |rear: bool| -> Option<Vec3> {
            let top = rig_legs.iter().map(|l| l.girdle).max().unwrap_or(0);
            let v: Vec<Vec3> = rig_legs.iter().filter(|l| if rear { l.girdle == 0 } else { l.girdle == top && top > 0 }).map(|l| wx[l.bones[0]].t).collect();
            (!v.is_empty()).then(|| v.iter().fold(Vec3::ZERO, |a, b| a + *b) / v.len() as f32)
        };
        let (hind_hip, fore_hip) = (girdle(true), girdle(false));
        let trunk_pitch = match (hind_hip, fore_hip) {
            (Some(a), Some(b)) => {
                let d = b - a;
                Some(d.y.atan2(d.dot(fh)))
            }
            _ => None,
        };
        let hip_height_l = hind_hip.map(|h| (h.y - terrain.height(h.x, h.z)) / leg);
        meas.push(Measured {
            t: (f.tick - t0) as f32 / tps,
            tick: f.tick,
            phase: tr.map(|t| t.phase.clone()).unwrap_or_else(|| "kinematic".into()),
            gait: f.gait.clone(),
            heading,
            heading_err: tr.map(|t| wrap_pi(t.want_yaw - heading)),
            pitch,
            want_pitch: tr.map(|t| t.want_pitch),
            speed: f.speed,
            want_speed: tr.map(|t| Vec3::new(t.want_vel.x, 0.0, t.want_vel.z).length()),
            height_l: f.com_h / leg,
            want_height_l: tr.map(|t| t.want_height / leg),
            spine_bend,
            torso_low_l,
            trunk_pitch,
            hip_height_l,
            physics_short_bw: f.plausibility.as_ref().map(|p| p.short_force_bw),
            physics_binding: f.plausibility.as_ref().and_then(|p| p.binding.first().cloned()),
            physics_need_y_bw: f.plausibility.as_ref().map(|p| p.need_force.y / weight_n),
            physics_need_bw: f.plausibility.as_ref().map(|p| p.need_force.length() / weight_n),
            physics_need_fwd_side_bw: f
                .plausibility
                .as_ref()
                .map(|p| [p.need_force.dot(fh) / weight_n, p.need_force.dot(Vec3::new(fh.z, 0.0, -fh.x)) / weight_n]),
            reach_l,
            extension: f.extension.clone(),
            head_rate,
            body_touch: tr.is_some_and(|t| t.body_impulse.length() > 1e-3),
            feet_down: f.planted.iter().map(|x| x.1).collect(),
            binding: tr.map(|t| t.binding.clone()).unwrap_or_default(),
            deficit_bw: tr.map(|t| t.deficit_force.length() / (t.mass * 9.81)),
        });
    }

    // Findings: each a measured quantity against a stated limit.
    let mut findings: Vec<Value> = Vec::new();
    let mut flag = |name: &str, worst: f32, at: f32, limit: f32, unit: &str, what: String| {
        findings.push(json!({"check": name, "worst": worst, "at_s": at, "limit": limit, "unit": unit, "failed": worst > limit, "what": what}));
    };
    let worst_by = |key: &dyn Fn(&Measured) -> Option<f32>| -> (f32, f32) {
        meas.iter().filter_map(|m| key(m).map(|v| (v, m.t))).fold((0.0f32, 0.0f32), |a, b| if b.0 > a.0 { b } else { a })
    };
    let (w, at) = worst_by(&|m| m.heading_err.map(f32::abs));
    flag("heading held", w.to_degrees(), at, 15.0, "deg", "largest gap between the heading asked for and the body's heading".into());
    let (w, at) = worst_by(&|m| m.want_pitch.map(|wp| (m.pitch - wp).abs()));
    flag("pitch tracked", w.to_degrees(), at, 20.0, "deg", "largest gap between the pitch asked for and the body's pitch".into());
    let (w, at) = worst_by(&|m| m.want_speed.map(|ws| (m.speed - ws).abs() / ws.max(0.5)));
    flag("speed tracked", 100.0 * w, at, 25.0, "%", "largest gap between the speed asked for and the body's speed, as a share of the wanted speed".into());
    let (w, at) = worst_by(&|m| m.spine_bend.map(f32::abs));
    flag("spine bend", w.to_degrees(), at, 25.0, "deg", "largest bend of the back against its rest shape (chest against hips, in the side plane)".into());
    let touches = meas.iter().filter(|m| m.body_touch).count();
    let first_touch = meas.iter().find(|m| m.body_touch).map(|m| m.t).unwrap_or(0.0);
    flag("body off the ground", touches as f32, first_touch, 0.0, "ticks", "ticks in which the body itself, not a foot, touched the ground".into());
    let (w, at) = worst_by(&|m| m.head_rate);
    flag("head steady", w, at, 8.0, "rad/s", "fastest turn of the head against the chest".into());
    // Stride reach: how far each foot travels fore and aft of its hip over the window. A gallop
    // swings each leg through roughly a leg length; a body that only shuffles keeps its feet
    // under it.
    if meas.iter().any(|m| m.gait.contains("gallop") || m.gait.contains("canter") || m.gait.contains("trot")) {
        let running: Vec<&Measured> = meas.iter().filter(|m| m.gait != "walk" && m.gait != "stand").collect();
        for (li, lab) in labels.iter().enumerate() {
            let (a, b) = running.iter().filter_map(|m| m.reach_l.get(li)).fold((f32::MAX, f32::MIN), |(a, b), v| (a.min(*v), b.max(*v)));
            if a <= b {
                let range = b - a;
                findings.push(json!({"check": format!("stride reach {lab}"), "worst": range, "limit": 0.8, "unit": "L", "failed": range < 0.8, "what": format!("{lab} foot travels {:.2} L fore and aft of its hip while running ({:+.2} to {:+.2})", range, a, b)}));
            }
        }
    }

    // Pages: a text column, then side, side bones, front and top views.
    let col_w = 470u32;
    let gap = 6u32;
    let views = 4u32;
    let page_w = col_w + views * (tw + gap);
    let head_h = 40u32;
    let row_h = th + gap;
    let len = (hi.z - lo.z).max(hi.x - lo.x);
    let height = hi.y.max(0.05);
    let width = hi.x - lo.x;
    let mid = (lo + hi) * 0.5;
    let aspect = tw as f32 / th as f32;
    let half_side = (0.5 * height + 0.35 * leg).max(0.5 * len / aspect) * 1.15;
    let half_front = (0.5 * height + 0.35 * leg).max(0.5 * width / aspect) * 1.25;
    let half_top = (0.5 * width).max(0.5 * len / aspect) * 1.2;
    let rows: Vec<usize> = (0..n).step_by(every).collect();
    let mut pages = Vec::new();
    for (pi, chunk) in rows.chunks(rows_pp).enumerate() {
        let ph = head_h + chunk.len() as u32 * row_h;
        let mut page = RgbaImage::from_pixel(page_w, ph, image::Rgba([PAPER[0], PAPER[1], PAPER[2], 255]));
        text(
            &mut page,
            8,
            10,
            &format!(
                "INSPECT {}  PAGE {}/{}  COLUMNS: SIDE (LOCKED TO HEADING), SIDE BONES, FRONT, TOP. ORTHOGRAPHIC, ONE SCALE PER COLUMN.",
                id.to_uppercase(),
                pi + 1,
                rows.len().div_ceil(rows_pp)
            ),
            2,
            INK,
        );
        for (ri, &i) in chunk.iter().enumerate() {
            let f = &frames[i];
            let m = &meas[i];
            let y0 = head_h + ri as u32 * row_h;
            let h = m.heading;
            let ground = Vec3::new(f.root.t.x, terrain.height(f.root.t.x, f.root.t.z), f.root.t.z);
            let centre = ground + thrum_core::Quat::from_rotation_y(h) * Vec3::new(mid.x, 0.0, mid.z);
            let cams = [
                (
                    Camera {
                        target: centre + Vec3::Y * (0.5 * height + 0.1 * leg),
                        yaw: h + std::f32::consts::FRAC_PI_2,
                        pitch: 0.03,
                        distance: 3.0,
                        fov_y: 0.5,
                        ortho_half_height: Some(half_side),
                        near: 0.05,
                        far: 10.0,
                    },
                    Show::Mesh,
                ),
                (
                    Camera {
                        target: centre + Vec3::Y * (0.5 * height + 0.1 * leg),
                        yaw: h + std::f32::consts::FRAC_PI_2,
                        pitch: 0.03,
                        distance: 3.0,
                        fov_y: 0.5,
                        ortho_half_height: Some(half_side),
                        near: 0.05,
                        far: 10.0,
                    },
                    Show::Rig,
                ),
                (
                    Camera {
                        target: centre + Vec3::Y * (0.5 * height + 0.1 * leg),
                        yaw: h,
                        pitch: 0.03,
                        distance: 3.0,
                        fov_y: 0.5,
                        ortho_half_height: Some(half_front),
                        near: 0.05,
                        far: 10.0,
                    },
                    Show::Mesh,
                ),
                (
                    Camera {
                        target: centre,
                        yaw: h + std::f32::consts::FRAC_PI_2,
                        pitch: 1.5,
                        distance: 3.0,
                        fov_y: 0.5,
                        ortho_half_height: Some(half_top),
                        near: 0.05,
                        far: 10.0,
                    },
                    Show::Mesh,
                ),
            ];
            for (vi, (cam, show)) in cams.iter().enumerate() {
                let mut img = render_pose(s, &id, Some(f), *show, *cam, mode, tw, th)?;
                if vi < 2 {
                    foot_markers(&mut img, cam, f, &labels, leg, &terrain);
                    if let Some(tr) = &f.trunk {
                        let wgt = tr.mass * 9.81;
                        for (li, fv) in tr.force.iter().enumerate() {
                            if fv.length() < 1.0 {
                                continue;
                            }
                            let foot = f.feet.get(li).copied().unwrap_or(Vec3::ZERO);
                            if let (Some(a), Some(b)) =
                                (cam.project(foot, tw as f32, th as f32), cam.project(foot + *fv / wgt * (0.5 * leg), tw as f32, th as f32))
                            {
                                seg(&mut img, a, b, 3.0, FORCE);
                            }
                        }
                    }
                }
                image::imageops::overlay(&mut page, &img, (col_w + vi as u32 * (tw + gap)) as i64, y0 as i64);
            }
            // The text column: what was asked against what happened, failing values in red.
            let red = HANG_FOOT;
            let deg = |v: f32| format!("{:+.0}", v.to_degrees());
            let down: String = labels.iter().zip(&m.feet_down).map(|(l, d)| if *d { l.clone() } else { "..".into() }).collect::<Vec<_>>().join(" ");
            let mut lines: Vec<(String, bool)> = vec![
                (format!("T {:.3} S  TICK {}", m.t, m.tick), false),
                (format!("{} / {}", m.phase.to_uppercase(), m.gait.to_uppercase()), false),
                (format!("DOWN {down}{}", if m.body_touch { "  BODY TOUCH" } else { "" }), m.body_touch),
            ];
            if let Some(e) = m.heading_err {
                lines.push((format!("HEADING OFF BY {} DEG", deg(e)), e.abs() > 15f32.to_radians()));
            }
            match m.want_pitch {
                Some(wp) => lines.push((format!("PITCH {} DEG (ASKED {})", deg(m.pitch), deg(wp)), (m.pitch - wp).abs() > 20f32.to_radians())),
                None => lines.push((format!("PITCH {} DEG", deg(m.pitch)), false)),
            }
            match m.want_speed {
                Some(ws) => lines.push((format!("SPEED {:.2} M/S (ASKED {:.2})", m.speed, ws), (m.speed - ws).abs() / ws.max(0.5) > 0.25)),
                None => lines.push((format!("SPEED {:.2} M/S", m.speed), false)),
            }
            match m.want_height_l {
                Some(wh) => lines.push((format!("COM {:.2} L (ASKED {:.2})", m.height_l, wh), false)),
                None => lines.push((format!("COM {:.2} L", m.height_l), false)),
            }
            if let Some(b) = m.spine_bend {
                lines.push((format!("SPINE {} DEG  TORSO LOW {:.2} L", deg(b), m.torso_low_l.unwrap_or(0.0)), b.abs() > 25f32.to_radians()));
            }
            lines.push((format!("FOOT VS HIP {}", labels.iter().zip(&m.reach_l).map(|(l, r)| format!("{l}{r:+.1}")).collect::<Vec<_>>().join(" ")), false));
            if let Some(hr) = m.head_rate {
                lines.push((format!("HEAD TURNING {:.1} RAD/S", hr), hr > 8.0));
            }
            if let Some(sh) = m.physics_short_bw {
                lines.push((format!("PHYSICS SHORT {:.2} BW {}", sh, m.physics_binding.clone().unwrap_or_default()), sh > 0.25));
            }
            if let Some(d) = m.deficit_bw.filter(|d| *d > 0.02) {
                lines.push((format!("SHORT {:.2} BW: {}", d, m.binding.first().cloned().unwrap_or_default()), false));
            }
            for (li, (l, bad)) in lines.iter().enumerate() {
                let mut l = l.clone();
                l.truncate(38);
                text(&mut page, 8, y0 + 4 + li as u32 * 18, &l, 2, if *bad { red } else { INK });
            }
        }
        let path = dir.join(format!("page_{:02}.png", pi + 1));
        save(&page, &path)?;
        pages.push(path);
    }
    let data = dir.join("inspect.json");
    std::fs::write(&data, serde_json::to_vec_pretty(&json!({"leg_length_m": leg, "findings": findings, "ticks": meas})).unwrap_or_default())
        .map_err(|e| ToolError::failed(format!("cannot write {}: {e}", data.display())))?;
    let failed: Vec<&Value> = findings.iter().filter(|f| f["failed"] == true).collect();
    Ok(json!({"pages": pages, "data_path": data, "failed": failed, "findings": findings, "start_tick": t0, "end_tick": s.world.tick}))
}

pub fn specs() -> Vec<ToolSpec> {
    vec![
        tool!(
            "render.inspect",
            "render",
            "Close inspection of a motion for a reader who must judge it from images: every few ticks a row of side, side-bones, front and top views from orthographic cameras locked to the body's heading (so a turn or a sag cannot leave the frame), with feet and contact forces marked and, beside each row, what the controller asked for against what the body did (heading, pitch, speed, height), spine bend, torso clearance, each foot's place against its hip and head turn rate. Reports findings measured against stated limits and writes the per-tick values as JSON.",
            Inspect,
            inspect
        ),
        tool!(
            "motor.capabilities",
            "motor",
            "Physical capabilities: check the body's physical model (frames, units, mass, inertia, collider, leg strength), then run headless scenarios on the dynamic trunk with the motor's controller (stand, three-foot balance, an infeasible diagonal stance, crouch, upward extension, a hind-only push, a drop landing). Writes a chart and the per-tick record (forces, limits in use, binding constraints, deficits, body contact, violations) and reports each scenario's measured outcome.",
            Capabilities,
            capabilities
        ),
        tool!(
            "render.gait_diagram",
            "render",
            "Footfall diagram: capture a window of motion and plot when each foot is planted, with body height (against standing), speed and gait over time; reports the lowest body height and counts of one- or two-tick stances and swings.",
            GaitDiagram,
            gait_diagram
        ),
        tool!(
            "render.onion",
            "render",
            "Onion skin: capture a window of motion and render one pose fully with past poses as cool ghosts and future poses as warm ones; body, rig (bones only) or both.",
            Onion,
            onion
        ),
        tool!(
            "render.onion_video",
            "render",
            "Onion-skin clip: an MP4 (and optionally a PNG sequence to scrub) in which every frame shows the creature with its past and future ghosts.",
            OnionVideo,
            onion_video
        ),
        tool!(
            "render.filmstrip",
            "render",
            "Filmstrip of keyframes, every N ticks or at motor events (plant, step, gait changes, backflip): labelled tiles, optionally onion-skinned, or one chronophotograph from a fixed camera.",
            Filmstrip,
            filmstrip
        ),
        tool!(
            "render.review_sheet",
            "render",
            "Motion review sheet: one image to hand a reviewer (a person or a model) to find what is wrong with a motion. The stated intent and measured facts (airborne spans with a ballistic check, hanging and sliding feet), keyframe tiles at motor events from a side camera at one fixed scale with every foot marked planted, hanging or in swing, a chronophotograph with the centre-of-mass path and footprints, and footfall, height and speed rows on the same clock with each tile marked.",
            ReviewSheet,
            review_sheet
        ),
    ]
}
