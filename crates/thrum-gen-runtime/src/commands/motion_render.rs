//! Drawing a performance: frames to matrices, the creature at a time, cameras fitted over an
//! interval, terrain as a static mesh, ghosts composed on the CPU, labelled tiles, grids and the
//! evidence manifest (docs/observatory.md sections 4, 6 and 2). The commands that use them are in
//! `motion_frame_cmds`.

pub(crate) use super::motion_compose::*;
use super::pose_support::{nearest, DeformDraw, Prepared};
use crate::session::Session;
use serde_json::json;
use thrum_gen_core::{BakedTextures, MeshData, OntogenError, Result, RigData, TextureImage, Transform};
use thrum_gen_deform::helper_pose;
use thrum_gen_motion::{Ground, Performance, Scene, Shape, ShotCamera};
use thrum_gen_perform::{CompiledPerformance, Frame};
use thrum_gen_render::{
    transform_bounds, union_bounds, Background, CameraSpec, CreatureHandle, LightingPreset, Overlays, Projection, RenderPassKind, SceneCreature, SceneRequest,
    ViewPreset, FRAME_MARGIN, IDENTITY_MATRIX,
};
use thrum_gen_rig::{landmark_positions, skin_matrices, world_matrices, ControlState};

/// An axis-aligned box in world space.
pub(crate) type Bounds = ([f32; 3], [f32; 3]);

/// The margin the fitted bounds are expanded by, in reference lengths.
const FIT_MARGIN_L: f32 = 0.15;
/// Samples a fit looks at over its interval.
const FIT_SAMPLES: usize = 40;

// ------------------------------------------------------------------ matrices

/// The column-major matrix of a transform (scale, then rotation, then translation).
pub(crate) fn matrix_of(t: &Transform) -> [f32; 16] {
    let [mut x, mut y, mut z, mut w] = t.rotation;
    let n = (x * x + y * y + z * z + w * w).sqrt();
    if n > 1e-9 {
        (x, y, z, w) = (x / n, y / n, z / n, w / n);
    } else {
        (x, y, z, w) = (0.0, 0.0, 0.0, 1.0);
    }
    let [sx, sy, sz] = t.scale;
    let [tx, ty, tz] = t.translation;
    [
        (1.0 - 2.0 * (y * y + z * z)) * sx,
        2.0 * (x * y + w * z) * sx,
        2.0 * (x * z - w * y) * sx,
        0.0,
        2.0 * (x * y - w * z) * sy,
        (1.0 - 2.0 * (x * x + z * z)) * sy,
        2.0 * (y * z + w * x) * sy,
        0.0,
        2.0 * (x * z + w * y) * sz,
        2.0 * (y * z - w * x) * sz,
        (1.0 - 2.0 * (x * x + y * y)) * sz,
        0.0,
        tx,
        ty,
        tz,
        1.0,
    ]
}

/// A point carried by a column-major affine matrix.
pub(crate) fn transform_point(m: &[f32; 16], p: [f32; 3]) -> [f32; 3] {
    [m[0] * p[0] + m[4] * p[1] + m[8] * p[2] + m[12], m[1] * p[0] + m[5] * p[1] + m[9] * p[2] + m[13], m[2] * p[0] + m[6] * p[1] + m[10] * p[2] + m[14]]
}

/// The heading of a root transform in degrees (0 along +Z, turning toward +X).
pub(crate) fn heading_deg(t: &Transform) -> f32 {
    let m = matrix_of(t);
    m[8].atan2(m[10]).to_degrees()
}

/// The frame's non-neutral channels as a control state (what correctives are driven by).
pub(crate) fn control_state(c: &CompiledPerformance, frame: &Frame) -> ControlState {
    let mut state = ControlState::new();
    for (name, v) in c.channels_named(&frame.channels) {
        state.set(name, v);
    }
    state
}

// ------------------------------------------------------------------ fitting

fn union_point(b: &mut Bounds, p: [f32; 3]) {
    for (a, v) in p.iter().enumerate() {
        b.0[a] = b.0[a].min(*v);
        b.1[a] = b.1[a].max(*v);
    }
}

pub(crate) fn expand(b: Bounds, by: f32) -> Bounds {
    ([b.0[0] - by, b.0[1] - by, b.0[2] - by], [b.1[0] + by, b.1[1] + by, b.1[2] + by])
}

fn shifted(b: Bounds, d: [f32; 3]) -> Bounds {
    ([b.0[0] + d[0], b.0[1] + d[1], b.0[2] + d[2]], [b.1[0] + d[0], b.1[1] + d[1], b.1[2] + d[2]])
}

/// The times a fit looks at over `from..=to`: a uniform grid and the `extra` times.
pub(crate) fn fit_times(from: f32, to: f32, extra: &[f32]) -> Vec<f32> {
    let mut v: Vec<f32> = (0..=FIT_SAMPLES).map(|i| from + (to - from) * i as f32 / FIT_SAMPLES as f32).collect();
    v.extend_from_slice(extra);
    v
}

/// The bounds of one frame: the bind-pose box carried by the root, and every landmark.
pub(crate) fn frame_world_bounds(prep: &Prepared, frame: &Frame) -> Bounds {
    let model = matrix_of(&frame.root);
    let bind = (prep.art.geometry.graph.bounds_min, prep.art.geometry.graph.bounds_max);
    let mut b = transform_bounds(bind, &model);
    for p in landmark_positions(&prep.articulation, &prep.art.geometry.rig, &frame.pose).values() {
        union_point(&mut b, transform_point(&model, *p));
    }
    b
}

/// The union of the creature's bounds over `times`, in the world and relative to the root, each
/// expanded by `0.15 L`, with the lowest `y` at most the scene's lowest ground under the root.
pub(crate) fn bounds_over(prep: &Prepared, c: &CompiledPerformance, scene: &Scene, times: &[f32]) -> (Bounds, Bounds) {
    let mut world: Option<Bounds> = None;
    let mut rel: Option<Bounds> = None;
    let mut ground = f32::MAX;
    for &t in times {
        let frame = thrum_gen_perform::sample(c, t);
        let b = frame_world_bounds(prep, &frame);
        let at = frame.root.translation;
        ground = ground.min(scene.height(at[0], at[2]));
        world = Some(world.map_or(b, |w| union_bounds(w, b)));
        let r = shifted(b, [-at[0], -at[1], -at[2]]);
        rel = Some(rel.map_or(r, |w| union_bounds(w, r)));
    }
    let l = prep.articulation.reference_length;
    let mut world = expand(world.unwrap_or(([0.0; 3], [0.0; 3])), FIT_MARGIN_L * l);
    let rel = expand(rel.unwrap_or(([0.0; 3], [0.0; 3])), FIT_MARGIN_L * l);
    // Targets near the creature are part of the picture: a target within 2 L of the box is framed with it.
    for t in &scene.targets {
        let p = t.position;
        let near = (0..3).all(|a| p[a] >= world.0[a] - 2.0 * l && p[a] <= world.1[a] + 2.0 * l);
        if near {
            union_point(&mut world, [p[0] - t.radius, p[1] - t.radius, p[2] - t.radius]);
            union_point(&mut world, [p[0] + t.radius, p[1] + t.radius, p[2] + t.radius]);
        }
    }
    if ground.is_finite() {
        world.0[1] = world.0[1].min(ground);
    }
    (world, rel)
}

// ------------------------------------------------------------------ views and cameras

/// A view as a command parameter names it.
#[derive(Clone, Debug)]
pub(crate) enum ViewKind {
    Preset(ViewPreset),
    Shot,
    /// A shot camera given as its fields `{yaw_deg, pitch_deg, distance_heights}`.
    ShotCam(ShotCamera),
    Custom(CameraSpec),
    /// The view turns with the creature's heading and travels with its root.
    Follow(Box<ViewKind>),
    /// The view keeps the world orientation and travels with the root.
    FollowWorld(Box<ViewKind>),
}

#[derive(Clone, Debug)]
pub(crate) struct ViewSpec {
    pub name: String,
    pub kind: ViewKind,
}

const PRESETS: &[&str] = &["front", "side", "rear", "three-quarter", "rear-three-quarter", "top"];

fn parse_view_kind(text: &str) -> Result<ViewKind> {
    let t = text.trim();
    if let Some(rest) = t.strip_prefix("follow_world:") {
        return Ok(ViewKind::FollowWorld(Box::new(parse_view_kind(rest)?)));
    }
    if let Some(rest) = t.strip_prefix("follow:") {
        return Ok(ViewKind::Follow(Box::new(parse_view_kind(rest)?)));
    }
    if t == "shot" {
        return Ok(ViewKind::Shot);
    }
    if t.starts_with('{') {
        if let Ok(shot) = serde_json::from_str::<ShotCamera>(t) {
            return Ok(ViewKind::ShotCam(shot));
        }
        return serde_json::from_str::<CameraSpec>(t).map(ViewKind::Custom).map_err(|e| {
            OntogenError::new("observe.view", format!("`{t}` is not a camera: {e}"))
                .subject("views")
                .hint("a camera object of the renderer, e.g. {\"orbit\": {...}}")
        });
    }
    ViewPreset::parse(t).map(ViewKind::Preset).ok_or_else(|| {
        OntogenError::new("observe.view", format!("unknown view `{t}`")).subject(t).hint(format!(
            "views: {}, shot, follow:<view>, or a camera object; nearest: {}",
            PRESETS.join(", "),
            nearest(PRESETS.iter().map(|s| (*s).to_string()), t, 3).join(", ")
        ))
    })
}

/// The views named by a `views` parameter (at most 16).
pub(crate) fn parse_views(names: &[String]) -> Result<Vec<ViewSpec>> {
    if names.is_empty() || names.len() > 16 {
        return Err(OntogenError::new("observe.view", "`views` needs between 1 and 16 views").subject("views"));
    }
    names.iter().map(|n| Ok(ViewSpec { name: n.clone(), kind: parse_view_kind(n)? })).collect()
}

impl ViewKind {
    pub fn is_follow(&self) -> bool {
        matches!(self, ViewKind::Follow(_) | ViewKind::FollowWorld(_))
    }
    /// True for `follow:` views, whose camera turns with the creature's heading.
    pub fn turns_with_creature(&self) -> bool {
        matches!(self, ViewKind::Follow(_))
    }
    fn inner(&self) -> &ViewKind {
        match self {
            ViewKind::Follow(k) | ViewKind::FollowWorld(k) => k.inner(),
            other => other,
        }
    }
}

fn rotate_y(v: [f32; 3], deg: f32) -> [f32; 3] {
    let (s, c) = deg.to_radians().sin_cos();
    [v[0] * c + v[2] * s, v[1], -v[0] * s + v[2] * c]
}

fn unit(v: [f32; 3]) -> [f32; 3] {
    let n = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-9);
    [v[0] / n, v[1] / n, v[2] / n]
}

fn orbit_dir(yaw: f32, pitch: f32) -> [f32; 3] {
    let (y, p) = (yaw.to_radians(), pitch.clamp(-89.5, 89.5).to_radians());
    [y.sin() * p.cos(), p.sin(), y.cos() * p.cos()]
}

/// Direction from the bounds centre to the camera, image-up, and field of view of a preset.
fn preset_geometry(view: ViewPreset) -> ([f32; 3], [f32; 3], f32) {
    let up = [0.0, 1.0, 0.0];
    match view {
        ViewPreset::Front => ([0.0, 0.0, 1.0], up, 35.0),
        ViewPreset::Side => ([1.0, 0.0, 0.0], up, 35.0),
        ViewPreset::Rear => ([0.0, 0.0, -1.0], up, 35.0),
        ViewPreset::ThreeQuarter => (orbit_dir(32.0, 8.0), up, 28.0),
        ViewPreset::RearThreeQuarter => (orbit_dir(145.0, 15.0), up, 35.0),
        ViewPreset::Top => ([0.0, 1.0, 0.0], [0.0, 0.0, 1.0], 35.0),
    }
}

/// The camera of a view over `bounds`: a preset turned by `heading` about +Y and fitted so the
/// bounds fill the frame, the performance's shot, or a camera as given. The same bounds always give
/// the same camera.
pub(crate) fn camera_for(kind: &ViewKind, shot: Option<&ShotCamera>, height_m: f32, bounds: Bounds, aspect: f32, heading: f32) -> CameraSpec {
    let centre = [(bounds.0[0] + bounds.1[0]) * 0.5, (bounds.0[1] + bounds.1[1]) * 0.5, (bounds.0[2] + bounds.1[2]) * 0.5];
    let radius = (((bounds.1[0] - bounds.0[0]).powi(2) + (bounds.1[1] - bounds.0[1]).powi(2) + (bounds.1[2] - bounds.0[2]).powi(2)).sqrt() * 0.5).max(0.01);
    match kind.inner() {
        ViewKind::Custom(spec) => *spec,
        ViewKind::ShotCam(cam) => shot_camera(Some(cam), height_m, bounds, aspect, heading, centre),
        ViewKind::Shot => match shot {
            Some(_) => shot_camera(shot, height_m, bounds, aspect, heading, centre),
            None => camera_for(&ViewKind::Preset(ViewPreset::ThreeQuarter), None, height_m, bounds, aspect, heading),
        },
        ViewKind::Preset(view) => {
            let (dir, up, fov) = preset_geometry(*view);
            let (dir, up) = (rotate_y(dir, heading), rotate_y(up, heading));
            let distance = fit_distance(bounds, dir, up, fov, aspect).max(radius * 0.5);
            let position = [centre[0] + dir[0] * distance, centre[1] + dir[1] * distance, centre[2] + dir[2] * distance];
            CameraSpec::Explicit { position, target: centre, up: unit(up), projection: Projection::Perspective { fov_y_deg: fov } }
        }
        ViewKind::Follow(_) | ViewKind::FollowWorld(_) => unreachable_follow(),
    }
}

/// An orbit camera of the shot's angles that backs off until the bounds fit: the distance is at least
/// the shot's own, so a travelling creature never leaves the frame.
fn shot_camera(cam: Option<&ShotCamera>, height_m: f32, bounds: Bounds, aspect: f32, heading: f32, centre: [f32; 3]) -> CameraSpec {
    let s = cam.cloned().unwrap_or(ShotCamera { yaw_deg: 35.0, pitch_deg: 10.0, distance_heights: 3.0 });
    let dir = orbit_dir(heading + s.yaw_deg, s.pitch_deg);
    let fit = fit_distance(bounds, dir, [0.0, 1.0, 0.0], 35.0, aspect);
    CameraSpec::Orbit {
        target: centre,
        yaw_deg: heading + s.yaw_deg,
        pitch_deg: s.pitch_deg,
        distance: (s.distance_heights * height_m).max(fit).max(0.05),
        projection: Projection::Perspective { fov_y_deg: 35.0 },
    }
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// The distance from the centre of `bounds`, along `dir`, at which a camera looking at the centre with
/// image-up `up` and vertical field of view `fov` sees every corner of the box with a margin.
fn fit_distance(bounds: Bounds, dir: [f32; 3], up: [f32; 3], fov: f32, aspect: f32) -> f32 {
    let centre = [(bounds.0[0] + bounds.1[0]) * 0.5, (bounds.0[1] + bounds.1[1]) * 0.5, (bounds.0[2] + bounds.1[2]) * 0.5];
    let forward = [-dir[0], -dir[1], -dir[2]];
    let right = unit(cross(forward, unit(up)));
    let cam_up = cross(right, forward);
    let tan_y = (fov * 0.5).to_radians().tan();
    let tan_x = tan_y * aspect.max(1e-3);
    let mut distance = 0.0f32;
    for corner in thrum_gen_render::bounds_corners(bounds) {
        let v = [corner[0] - centre[0], corner[1] - centre[1], corner[2] - centre[2]];
        let d = dot(v, dir);
        distance = distance.max(d + dot(v, right).abs() / tan_x).max(d + dot(v, cam_up).abs() / tan_y);
    }
    distance * FRAME_MARGIN
}

fn unreachable_follow() -> CameraSpec {
    CameraSpec::default()
}

/// How the bounds of a fit apply to a tile: one box for the whole sheet, a box per frame, or a
/// root-relative box that moves with the root.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fit {
    Performance,
    Interval,
    Instant,
}

impl Fit {
    pub fn name(self) -> &'static str {
        match self {
            Fit::Performance => "performance",
            Fit::Interval => "interval",
            Fit::Instant => "instant",
        }
    }
    pub fn parse(text: &str) -> Result<Fit> {
        match text {
            "performance" => Ok(Fit::Performance),
            "interval" => Ok(Fit::Interval),
            "instant" => Ok(Fit::Instant),
            other => {
                Err(OntogenError::new("command.invalid_param", format!("unknown fit `{other}`")).subject("fit").hint("fits: performance, interval, instant"))
            }
        }
    }
}

/// The bounds a tile is drawn in: `fixed` for every tile of a fit, the frame's own for `instant`, and
/// the root-relative box moved to the frame's root for a follow view.
pub(crate) struct Framing {
    pub fixed: Bounds,
    pub relative: Bounds,
    pub fit: Fit,
    /// Landmarks of a `focus` region: the camera frames their bounds instead of the whole creature.
    pub focus: Vec<String>,
}

/// World positions of the focus landmarks in one frame.
fn focus_points(prep: &Prepared, frame: &Frame, names: &[String]) -> Vec<[f32; 3]> {
    let model = matrix_of(&frame.root);
    let lm = landmark_positions(&prep.articulation, &prep.art.geometry.rig, &frame.pose);
    names.iter().filter_map(|n| lm.get(n)).map(|q| transform_point(&model, *q)).collect()
}

/// The bounds of `points` with a margin, at least half a reference length across so a single point
/// (a head landmark) still frames the region around it.
pub(crate) fn focus_box(points: &[[f32; 3]], l: f32) -> Option<Bounds> {
    let first = *points.first()?;
    let mut b: Bounds = (first, first);
    for p in points {
        union_point(&mut b, *p);
    }
    let ext = [b.1[0] - b.0[0], b.1[1] - b.0[1], b.1[2] - b.0[2]];
    let big = ext[0].max(ext[1]).max(ext[2]);
    let half = (0.5 * big * 1.25).max(0.3 * l);
    let c = [(b.0[0] + b.1[0]) * 0.5, (b.0[1] + b.1[1]) * 0.5, (b.0[2] + b.1[2]) * 0.5];
    Some(([c[0] - half, c[1] - half, c[2] - half], [c[0] + half, c[1] + half, c[2] + half]))
}

impl Framing {
    /// The fit of `fit` over `from..=to` and the `times` drawn.
    pub fn new(prep: &Prepared, c: &CompiledPerformance, scene: &Scene, fit: Fit, duration: f32, interval: (f32, f32), times: &[f32]) -> Framing {
        let (from, to) = if fit == Fit::Performance { (0.0, duration) } else { interval };
        let (fixed, relative) = bounds_over(prep, c, scene, &fit_times(from, to, times));
        Framing { fixed, relative, fit, focus: Vec::new() }
    }

    /// Frame the landmarks `names` (a `focus` region) over the same times instead of the creature.
    #[allow(clippy::too_many_arguments)]
    pub fn with_focus(mut self, prep: &Prepared, c: &CompiledPerformance, names: Vec<String>, duration: f32, interval: (f32, f32), times: &[f32]) -> Framing {
        // A focus region is framed over the interval asked for, not the whole performance.
        let _ = duration;
        let (from, to) = interval;
        let mut pts = Vec::new();
        for t in fit_times(from, to, times) {
            pts.extend(focus_points(prep, &thrum_gen_perform::sample(c, t), &names));
        }
        if let Some(b) = focus_box(&pts, prep.articulation.reference_length) {
            self.fixed = b;
        }
        self.focus = names;
        self
    }

    /// The world bounds and the camera for one tile.
    #[allow(clippy::too_many_arguments)]
    pub fn tile(&self, prep: &Prepared, scene: &Scene, view: &ViewSpec, frame: &Frame, perf: &Performance, aspect: f32, heading: f32) -> (Bounds, CameraSpec) {
        let height_m = prep.art.geometry.graph.bounds_max[1] - prep.art.geometry.graph.bounds_min[1];
        // A follow view turns with the creature's heading (`follow_world:` keeps the world's); its box is
        // made square on the ground so it fits at any heading.
        let heading = if view.kind.turns_with_creature() { heading_deg(&frame.root) } else { heading };
        let bounds = if view.kind.is_follow() {
            let at = frame.root.translation;
            let mut b = shifted(self.relative, at);
            let half = (0.5 * (b.1[0] - b.0[0])).max(0.5 * (b.1[2] - b.0[2]));
            let (cx, cz) = (0.5 * (b.0[0] + b.1[0]), 0.5 * (b.0[2] + b.1[2]));
            b.0[0] = cx - half;
            b.1[0] = cx + half;
            b.0[2] = cz - half;
            b.1[2] = cz + half;
            b.0[1] = b.0[1].min(scene.height(at[0], at[2]));
            b
        } else if self.fit == Fit::Instant && !self.focus.is_empty() {
            focus_box(&focus_points(prep, frame, &self.focus), prep.articulation.reference_length).unwrap_or(self.fixed)
        } else if self.fit == Fit::Instant {
            let l = prep.articulation.reference_length;
            let mut b = expand(frame_world_bounds(prep, frame), FIT_MARGIN_L * l);
            let at = frame.root.translation;
            b.0[1] = b.0[1].min(scene.height(at[0], at[2]));
            b
        } else {
            self.fixed
        };
        (bounds, camera_for(&view.kind, perf.intent.camera.as_ref(), height_m, bounds, aspect, heading))
    }
}

// ------------------------------------------------------------------ scenery

/// What a performance's scene draws as a static mesh.
pub(crate) struct SceneGeom {
    pub handle: CreatureHandle,
}

/// True when the scene is drawn as a mesh: anything but a flat ground at height 0 without surfaces.
pub(crate) fn scene_needs_mesh(scene: &Scene) -> bool {
    !(matches!(scene.ground, Ground::Flat { height } if height == 0.0) && scene.surfaces.is_empty())
}

fn push_quad(m: &mut MeshData, corners: [[f32; 3]; 4], normal: [f32; 3]) {
    let base = m.positions.len() as u32;
    for (i, c) in corners.iter().enumerate() {
        m.positions.push(*c);
        m.normals.push(normal);
        m.uvs.push([c[0] * 0.5, c[2] * 0.5 + 0.01 * i as f32]);
    }
    m.indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
}

fn flip_if_inward(corners: &mut [[f32; 3]; 4], normal: [f32; 3]) {
    let e1 = [corners[1][0] - corners[0][0], corners[1][1] - corners[0][1], corners[1][2] - corners[0][2]];
    let e2 = [corners[2][0] - corners[0][0], corners[2][1] - corners[0][1], corners[2][2] - corners[0][2]];
    let n = [e1[1] * e2[2] - e1[2] * e2[1], e1[2] * e2[0] - e1[0] * e2[2], e1[0] * e2[1] - e1[1] * e2[0]];
    if n[0] * normal[0] + n[1] * normal[1] + n[2] * normal[2] < 0.0 {
        corners.reverse();
    }
}

fn push_box(m: &mut MeshData, centre: [f32; 3], size: [f32; 3], yaw_deg: f32) {
    let (hx, hy, hz) = (size[0] * 0.5, size[1] * 0.5, size[2] * 0.5);
    let corner = |sx: f32, sy: f32, sz: f32| -> [f32; 3] {
        let r = rotate_y([sx * hx, sy * hy, sz * hz], yaw_deg);
        [centre[0] + r[0], centre[1] + r[1], centre[2] + r[2]]
    };
    let faces: [([f32; 3], [[f32; 3]; 4]); 6] = [
        ([0.0, 1.0, 0.0], [corner(-1.0, 1.0, -1.0), corner(1.0, 1.0, -1.0), corner(1.0, 1.0, 1.0), corner(-1.0, 1.0, 1.0)]),
        ([0.0, -1.0, 0.0], [corner(-1.0, -1.0, -1.0), corner(1.0, -1.0, -1.0), corner(1.0, -1.0, 1.0), corner(-1.0, -1.0, 1.0)]),
        ([1.0, 0.0, 0.0], [corner(1.0, -1.0, -1.0), corner(1.0, 1.0, -1.0), corner(1.0, 1.0, 1.0), corner(1.0, -1.0, 1.0)]),
        ([-1.0, 0.0, 0.0], [corner(-1.0, -1.0, -1.0), corner(-1.0, 1.0, -1.0), corner(-1.0, 1.0, 1.0), corner(-1.0, -1.0, 1.0)]),
        ([0.0, 0.0, 1.0], [corner(-1.0, -1.0, 1.0), corner(1.0, -1.0, 1.0), corner(1.0, 1.0, 1.0), corner(-1.0, 1.0, 1.0)]),
        ([0.0, 0.0, -1.0], [corner(-1.0, -1.0, -1.0), corner(1.0, -1.0, -1.0), corner(1.0, 1.0, -1.0), corner(-1.0, 1.0, -1.0)]),
    ];
    for (n, mut c) in faces {
        let n = rotate_y(n, yaw_deg);
        flip_if_inward(&mut c, n);
        push_quad(m, c, n);
    }
}

fn push_disc(m: &mut MeshData, centre: [f32; 3], radius: f32, height: f32) {
    const SIDES: usize = 24;
    let (top, bottom) = (centre[1] + height * 0.5, centre[1] - height * 0.5);
    let ring = |i: usize| {
        let a = std::f32::consts::TAU * i as f32 / SIDES as f32;
        (a.sin(), a.cos())
    };
    let top_centre = m.positions.len() as u32;
    m.positions.push([centre[0], top, centre[2]]);
    m.normals.push([0.0, 1.0, 0.0]);
    m.uvs.push([centre[0] * 0.5, centre[2] * 0.5]);
    for i in 0..=SIDES {
        let (s, c) = ring(i);
        m.positions.push([centre[0] + radius * s, top, centre[2] + radius * c]);
        m.normals.push([0.0, 1.0, 0.0]);
        m.uvs.push([(centre[0] + radius * s) * 0.5, (centre[2] + radius * c) * 0.5]);
    }
    for i in 0..SIDES as u32 {
        m.indices.extend_from_slice(&[top_centre, top_centre + 2 + i, top_centre + 1 + i]);
    }
    for i in 0..SIDES {
        let (s0, c0) = ring(i);
        let (s1, c1) = ring(i + 1);
        let n = unit([s0 + s1, 0.0, c0 + c1]);
        let mut quad = [
            [centre[0] + radius * s0, bottom, centre[2] + radius * c0],
            [centre[0] + radius * s1, bottom, centre[2] + radius * c1],
            [centre[0] + radius * s1, top, centre[2] + radius * c1],
            [centre[0] + radius * s0, top, centre[2] + radius * c0],
        ];
        flip_if_inward(&mut quad, n);
        push_quad(m, quad, n);
    }
}

/// The scene as a static mesh over `footprint = [x0, z0, x1, z1]`: the ground from `Ground::sample`
/// on a grid of `cells` by `cells`, and every surface as a closed solid. UVs are in half metres so
/// the checker texture reads as squares of one metre.
pub(crate) fn scene_mesh(scene: &Scene, footprint: [f32; 4], cells: u32) -> MeshData {
    let mut m = MeshData::default();
    let n = cells.max(2) as usize;
    let (x0, z0, x1, z1) = (footprint[0], footprint[1], footprint[2], footprint[3]);
    for j in 0..=n {
        for i in 0..=n {
            let x = x0 + (x1 - x0) * i as f32 / n as f32;
            let z = z0 + (z1 - z0) * j as f32 / n as f32;
            let (h, dx, dz) = scene.ground.sample(x, z);
            m.positions.push([x, h, z]);
            m.normals.push(unit([-dx, 1.0, -dz]));
            m.uvs.push([x * 0.5, z * 0.5]);
        }
    }
    for j in 0..n {
        for i in 0..n {
            let a = (j * (n + 1) + i) as u32;
            let (b, c, d) = (a + 1, a + n as u32 + 1, a + n as u32 + 2);
            m.indices.extend_from_slice(&[a, c, b, b, c, d]);
        }
    }
    for s in &scene.surfaces {
        match &s.shape {
            Shape::Box { center, size, yaw_deg } => push_box(&mut m, *center, *size, *yaw_deg),
            Shape::Disc { center, radius, height } => push_disc(&mut m, *center, *radius, *height),
        }
    }
    m
}

/// A checker texture: squares of 32 pixels in two greys, two squares to the repeat.
fn checker_textures() -> BakedTextures {
    let mut base = TextureImage::new(64, 64);
    for y in 0..64u32 {
        for x in 0..64u32 {
            let dark = ((x / 32) + (y / 32)) % 2 == 0;
            let g = if dark { 84 } else { 150 };
            let i = ((y * 64 + x) * 4) as usize;
            base.rgba[i..i + 4].copy_from_slice(&[g, g + 4, g + 8, 255]);
        }
    }
    let flat = |px: [u8; 4]| TextureImage { width: 4, height: 4, rgba: px.repeat(16) };
    BakedTextures { base_color: base, metallic_roughness: flat([255, 235, 0, 255]), normal: flat([128, 128, 255, 255]), ..BakedTextures::default() }
}

/// Upload (or reuse) the scene's mesh over the ground rectangle of `bounds` expanded by one `L`.
pub(crate) fn scene_geometry(session: &mut Session, scene: &Scene, bounds: Bounds, l: f32) -> Result<Option<SceneGeom>> {
    if !scene_needs_mesh(scene) {
        return Ok(None);
    }
    let step = |v: f32| (v / l.max(1e-3)).round() * l.max(1e-3);
    let footprint = [step(bounds.0[0] - l), step(bounds.0[2] - l), step(bounds.1[0] + l), step(bounds.1[2] + l)];
    let extent = (footprint[2] - footprint[0]).max(footprint[3] - footprint[1]);
    let cells = ((extent / (l / 6.0).max(1e-3)).ceil() as u32).clamp(32, 192).div_ceil(8) * 8;
    let key = thrum_gen_core::hash_bytes(&serde_json::to_vec(
        &json!({ "scene": thrum_gen_motion::canonical_value(scene)?, "footprint": footprint, "cells": cells }),
    )?);
    let mesh = scene_mesh(scene, footprint, cells);
    let rig = RigData::default();
    let handle = session.gpu_handle_static(key.short(16), &mesh, &checker_textures(), &rig)?;
    Ok(Some(SceneGeom { handle }))
}

// ------------------------------------------------------------------ one frame

/// How a frame is drawn besides the camera.
#[derive(Clone, Debug)]
pub(crate) struct Look {
    pub pass: RenderPassKind,
    pub lighting: LightingPreset,
    pub clay: bool,
    pub fur: bool,
    pub background: Background,
    pub overlays: Overlays,
    pub part_filter: Vec<String>,
}

impl Look {
    pub fn new(pass: RenderPassKind, lighting: LightingPreset, clay: bool, fur: bool, overlays: Overlays) -> Look {
        Look { pass, lighting, clay, fur, background: Background::Studio, overlays, part_filter: Vec::new() }
    }
}

/// The camera, the bounds the renderer frames and lights by, and the image size of one tile.
pub(crate) struct Shot {
    pub camera: CameraSpec,
    pub bounds: Bounds,
    pub width: u32,
    pub height: u32,
}

/// Draw the creature of `frame` in the world. With `scene` the terrain is drawn too and the flat
/// ground is off. With `deform` the deformer's mesh and rig are drawn, the correctives driven by the
/// frame's control state.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_frame(
    session: &mut Session,
    prep: &Prepared,
    c: &CompiledPerformance,
    scene: Option<&SceneGeom>,
    frame: &Frame,
    state: &ControlState,
    look: &Look,
    shot: &Shot,
    deform: Option<&DeformDraw>,
) -> Result<TextureImage> {
    let contact_points = if look.overlays.contacts { planted_points(prep, c, frame) } else { Vec::new() };
    render_posed(session, prep, scene, frame, state, look, shot, deform, contact_points)
}

/// [`render_frame`] with the model-space contact points given: for frames that do not come from a
/// compiled performance (the performer's).
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_posed(
    session: &mut Session,
    prep: &Prepared,
    scene: Option<&SceneGeom>,
    frame: &Frame,
    state: &ControlState,
    look: &Look,
    shot: &Shot,
    deform: Option<&DeformDraw>,
    contact_points: Vec<[f32; 3]>,
) -> Result<TextureImage> {
    let rig = &prep.art.geometry.rig;
    let handle = match deform {
        Some(d) => session.gpu_handle_for(&prep.art, look.clay, Some((d.key, d.deformer.mesh(), d.deformer.rig())))?,
        None => session.gpu_handle(&prep.art, look.clay)?,
    };
    let mut creature = SceneCreature::new(handle);
    match deform {
        Some(d) => {
            let drawn = helper_pose(d.deformer.rig(), &frame.pose);
            creature.skin_matrices = skin_matrices(d.deformer.rig(), &drawn);
            creature.bone_world_matrices = world_matrices(d.deformer.rig(), &drawn);
            creature.morphs = frame.pose.morphs.clone();
            creature.morphs.extend(d.deformer.corrective_weights(&frame.pose, state));
        }
        None => {
            creature.skin_matrices = skin_matrices(rig, &frame.pose);
            creature.bone_world_matrices = world_matrices(rig, &frame.pose);
            creature.morphs = frame.pose.morphs.clone();
        }
    }
    creature.model = matrix_of(&frame.root);
    creature.part_filter = look.part_filter.clone();
    if look.overlays.contacts {
        creature.contact_points = contact_points;
    }
    let mut creatures = vec![creature];
    let mut overlays = look.overlays;
    if let Some(s) = scene {
        let mut terrain = SceneCreature::new(s.handle);
        terrain.skin_matrices = vec![IDENTITY_MATRIX];
        terrain.bone_world_matrices = vec![IDENTITY_MATRIX];
        creatures.insert(0, terrain);
        overlays.ground = false;
    }
    let request = SceneRequest {
        creatures,
        camera: shot.camera,
        width: shot.width,
        height: shot.height,
        pass: look.pass,
        lighting: look.lighting,
        background: look.background,
        overlays,
        frame_bounds: Some(shot.bounds),
        style: Some(thrum_gen_render::style_from_art(&prep.art.geometry.graph.art)),
        fur: look.fur && !look.clay,
        heat: Default::default(),
    };
    session.renderer()?.render(&request)
}

/// The ground and terrain with no creature: the base ghosts are composed over.
pub(crate) fn render_base(session: &mut Session, prep: &Prepared, scene: Option<&SceneGeom>, look: &Look, shot: &Shot) -> Result<TextureImage> {
    let mut creatures = Vec::new();
    let mut overlays = look.overlays;
    overlays.contacts = false;
    if let Some(s) = scene {
        let mut terrain = SceneCreature::new(s.handle);
        terrain.skin_matrices = vec![IDENTITY_MATRIX];
        terrain.bone_world_matrices = vec![IDENTITY_MATRIX];
        creatures.push(terrain);
        overlays.ground = false;
    }
    let request = SceneRequest {
        creatures,
        camera: shot.camera,
        width: shot.width,
        height: shot.height,
        pass: look.pass,
        lighting: look.lighting,
        background: look.background,
        overlays,
        frame_bounds: Some(shot.bounds),
        style: Some(thrum_gen_render::style_from_art(&prep.art.geometry.graph.art)),
        fur: false,
        heat: Default::default(),
    };
    session.renderer()?.render(&request)
}

/// Model-space contact points of the planted supports of a frame.
fn planted_points(prep: &Prepared, c: &CompiledPerformance, frame: &Frame) -> Vec<[f32; 3]> {
    let model = landmark_positions(&prep.articulation, &prep.art.geometry.rig, &frame.pose);
    frame
        .contacts
        .iter()
        .filter(|k| k.state == thrum_gen_perform::ContactPhase::Planted)
        .filter_map(|k| model.get(c.effector_name(k.effector)).copied())
        .collect()
}
