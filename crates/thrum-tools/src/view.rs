//! Turning the simulated world into something to render: GPU mesh sync, draw lists
//! and diagnostic overlays. Shared by the studio and the headless tools.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thrum_core::camera::Camera;
use thrum_core::mesh::srgb_to_linear;
use thrum_core::skeleton::{BoneRole, EyePose};
use thrum_core::world::ObjectKind;
use thrum_core::{Mat4, Quat, Vec3};
use thrum_render::{CreatureDraw, CreatureLook, Lighting, LineBatch, PropDraw, PropShape, RenderMode, Renderer, Scene};
use thrum_sim::{Creature, World};

/// Which diagnostic overlays to draw.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct Overlays {
    /// Bones, coloured by role.
    pub skeleton: bool,
    /// Local axes at every joint.
    pub joint_axes: bool,
    /// Capsule collision / contact proxies.
    pub collision: bool,
    /// Eye gaze rays and the line to the attended point.
    pub gaze: bool,
    /// Foot contacts (green planted, orange swinging) and the support centre.
    pub contacts: bool,
    /// Body velocity vector.
    pub velocity: bool,
    /// Perceived and remembered things, plus the field of view.
    pub percepts: bool,
    /// Movement target and standoff circle of the current intention.
    pub intent: bool,
    /// Estimated centre of mass against the support centre.
    pub balance: bool,
}

impl Overlays {
    pub fn all() -> Self {
        Self { skeleton: true, joint_axes: true, collision: true, gaze: true, contacts: true, velocity: true, percepts: true, intent: true, balance: true }
    }
    pub fn any(&self) -> bool {
        self.skeleton || self.joint_axes || self.collision || self.gaze || self.contacts || self.velocity || self.percepts || self.intent || self.balance
    }
}

pub fn look_of(c: &Creature) -> CreatureLook {
    let e = &c.def.materials.eye;
    CreatureLook {
        sclera: srgb_to_linear(e.sclera),
        iris: srgb_to_linear(e.iris),
        pupil: srgb_to_linear(e.pupil),
        lid_color: c.assets.lid_color,
        eyes: c.assets.skeleton.eyes.iter().map(|e| [e.iris, e.pupil]).collect(),
        decals: c.assets.decals.iter().map(|d| (d.a.to_array(), d.b.to_array(), d.radius, d.color)).collect(),
        style: c.def.materials.style.as_deref().and_then(thrum_render::RenderMode::parse),
    }
}

/// The baked textures of a generated creature in the renderer's form, or `None` for part-based ones.
pub fn textures_of(assets: &thrum_sim::CreatureAssets) -> Option<thrum_render::CreatureTextures> {
    let b = assets.textures.as_ref()?;
    let tex = |t: &thrum_gen_core::TextureImage| thrum_render::TextureData { width: t.width, height: t.height, rgba: t.rgba.clone() };
    Some(thrum_render::CreatureTextures {
        base_color: tex(&b.base_color),
        metallic_roughness: tex(&b.metallic_roughness),
        normal: tex(&b.normal),
        fur: tex(&b.fur),
        fur_max_length: b.fur_params.max_length,
        fur_strand_spacing: b.fur_params.strand_spacing,
        fur_uv_metres: b.fur_params.uv_metres,
        fur_tip_lighten: b.fur_params.tip_lighten,
    })
}

/// Upload any creature mesh or look that changed since the last sync. Returns the
/// ids that were (re)uploaded.
pub fn sync_gpu(renderer: &mut Renderer, world: &World, uploaded: &mut BTreeMap<String, (u64, u64)>) -> Vec<String> {
    let mut changed = Vec::new();
    for c in &world.creatures {
        let have = uploaded.get(&c.id).copied();
        if have.map(|h| h.0) != Some(c.mesh_version) {
            renderer.upload_creature(&c.id, &c.assets.mesh, look_of(c));
            changed.push(c.id.clone());
        } else if have.map(|h| h.1) != Some(c.look_version) {
            renderer.set_look(&c.id, look_of(c));
            changed.push(c.id.clone());
        }
        if have != Some((c.mesh_version, c.look_version)) {
            renderer.set_textures(&c.id, textures_of(&c.assets).as_ref());
        }
        uploaded.insert(c.id.clone(), (c.mesh_version, c.look_version));
    }
    let gone: Vec<String> = uploaded.keys().filter(|k| world.creature(k).is_none()).cloned().collect();
    for k in gone {
        renderer.remove_creature(&k);
        uploaded.remove(&k);
    }
    renderer.set_terrain(&world.env.terrain);
    changed
}

/// Owned per-frame data that a [`Scene`] borrows.
#[derive(Default)]
pub struct SceneData {
    pub ids: Vec<String>,
    pub joints: Vec<Vec<Mat4>>,
    pub eyes: Vec<Vec<EyePose>>,
    pub props: Vec<PropDraw>,
    pub lines: LineBatch,
    pub focus: Vec3,
}

impl SceneData {
    pub fn capture(world: &World, overlays: &Overlays, only: Option<&str>, show_props: bool) -> SceneData {
        let mut d = SceneData::default();
        for c in world.creatures.iter().filter(|c| only.map(|o| o == c.id).unwrap_or(true)) {
            d.ids.push(c.id.clone());
            d.joints.push(c.skin_matrices());
            d.eyes.push(c.frame.eyes.clone());
        }
        if show_props {
            for o in &world.objects {
                let (shape, scale) = match o.kind {
                    ObjectKind::Box => (PropShape::Cube, Vec3::splat(o.radius * 0.8)),
                    ObjectKind::Food => (PropShape::Sphere, Vec3::new(o.radius, o.radius * 0.7, o.radius)),
                    ObjectKind::Critter => (PropShape::Sphere, Vec3::new(o.radius * 0.8, o.radius, o.radius * 1.2)),
                    ObjectKind::Ball => (PropShape::Sphere, Vec3::splat(o.radius)),
                };
                d.props.push(PropDraw { shape, model: Mat4::from_scale_rotation_translation(scale, Quat::IDENTITY, o.pos), color: srgb_to_linear(o.color) });
            }
        }
        if overlays.any() {
            overlay_lines(world, overlays, only, &mut d.lines);
        }
        d.focus = world
            .creatures
            .iter()
            .find(|c| only.map(|o| o == c.id).unwrap_or(true))
            .map(|c| c.frame.root.t + Vec3::Y * 0.15)
            .unwrap_or(Vec3::new(0.0, 0.15, 0.0));
        d
    }

    pub fn scene<'a>(&'a self, camera: Camera, lighting: &'a Lighting, mode: RenderMode, time: f32, show_ground: bool) -> Scene<'a> {
        Scene {
            camera,
            lighting,
            mode,
            creatures: self.ids.iter().enumerate().map(|(i, id)| CreatureDraw { key: id, joints: &self.joints[i], eyes: &self.eyes[i] }).collect(),
            props: self.props.clone(),
            lines: if self.lines.verts.is_empty() { None } else { Some(&self.lines) },
            time,
            show_ground,
            reach: 1.0,
            focus: self.focus,
        }
    }
}

pub fn role_color(role: BoneRole) -> [f32; 4] {
    match role {
        BoneRole::Root | BoneRole::Hips | BoneRole::Spine | BoneRole::Chest => [1.0, 0.85, 0.2, 1.0],
        BoneRole::Neck | BoneRole::Head | BoneRole::Jaw | BoneRole::Muzzle | BoneRole::Eye | BoneRole::Lid | BoneRole::Brow => [0.3, 0.9, 1.0, 1.0],
        BoneRole::UpperLeg | BoneRole::LowerLeg | BoneRole::Foot => [0.4, 1.0, 0.4, 1.0],
        BoneRole::UpperArm | BoneRole::LowerArm | BoneRole::Hand => [1.0, 0.5, 0.9, 1.0],
        BoneRole::Tail => [1.0, 0.55, 0.2, 1.0],
        BoneRole::Ear | BoneRole::Other => [0.8, 0.8, 1.0, 1.0],
    }
}

pub fn overlay_lines(world: &World, o: &Overlays, only: Option<&str>, lines: &mut LineBatch) {
    for c in world.creatures.iter().filter(|c| only.map(|x| x == c.id).unwrap_or(true)) {
        let skel = &c.assets.skeleton;
        let root = c.frame.root;
        let bones = c.frame.pose.world(skel);
        let w = |i: usize, p: Vec3| root.point(bones[i].point(p));
        if o.skeleton {
            for (i, b) in skel.bones.iter().enumerate() {
                lines.line(w(i, Vec3::ZERO), w(i, Vec3::Y * b.length), role_color(b.role), 2.5);
                if let Some(p) = b.parent {
                    let parent_tail = w(p as usize, Vec3::Y * skel.bones[p as usize].length);
                    lines.line(parent_tail, w(i, Vec3::ZERO), [0.5, 0.5, 0.5, 0.6], 1.0);
                }
            }
        }
        if o.joint_axes {
            let s = 0.014;
            for i in 0..skel.bones.len() {
                let p = w(i, Vec3::ZERO);
                lines.line(p, w(i, Vec3::X * s), [1.0, 0.2, 0.2, 1.0], 1.5);
                lines.line(p, w(i, Vec3::Y * s), [0.2, 1.0, 0.2, 1.0], 1.5);
                lines.line(p, w(i, Vec3::Z * s), [0.3, 0.4, 1.0, 1.0], 1.5);
            }
        }
        if o.collision {
            let col = [0.2, 0.9, 0.9, 0.55];
            for p in &skel.proxies {
                let (a, b) = (w(p.bone as usize, p.a), w(p.bone as usize, p.b));
                let axis = (b - a).normalize_or(Vec3::Y);
                lines.circle(a, axis, p.radius, col, 1.0);
                lines.circle(b, axis, p.radius, col, 1.0);
                let u = axis.any_orthonormal_vector() * p.radius;
                let v = axis.cross(u);
                for off in [u, -u, v, -v] {
                    lines.line(a + off, b + off, col, 1.0);
                }
            }
        }
        if o.gaze {
            for (e, pose) in skel.eyes.iter().zip(&c.frame.eyes) {
                let hw = bones[e.bone as usize];
                let dq = hw.r * skel.rest_world[e.bone as usize].r.inverse();
                let z = dq * e.forward.normalize_or(Vec3::Z);
                let x = (dq * e.up).cross(z).normalize_or(Vec3::X);
                let y = z.cross(x);
                let dir = x * pose.gaze.x + y * pose.gaze.y + z * pose.gaze.z;
                let center = root.point(hw.point(skel.rest_world[e.bone as usize].inverse().point(e.center)));
                lines.arrow(center, center + root.r * dir * 0.3, [1.0, 1.0, 0.3, 1.0], 2.0);
            }
            if let Some(f) = c.intent.focus {
                lines.line(c.feedback.eye_pos, f, [1.0, 0.9, 0.2, 0.5], 1.0);
                lines.cross(f, 0.03, [1.0, 0.9, 0.2, 1.0], 2.0);
            }
        }
        if o.contacts {
            for ct in &c.frame.diag.contacts {
                let col = if ct.planted { [0.2, 1.0, 0.3, 1.0] } else { [1.0, 0.6, 0.1, 1.0] };
                lines.circle(ct.pos + Vec3::Y * 0.002, Vec3::Y, 0.022, col, 2.0);
            }
            lines.cross(c.frame.diag.support_center + Vec3::Y * 0.003, 0.02, [0.2, 1.0, 0.3, 1.0], 2.0);
        }
        if o.balance {
            let com = c.frame.diag.com;
            let ground = Vec3::new(com.x, c.frame.root.t.y + 0.003, com.z);
            lines.line(com, ground, [1.0, 0.3, 1.0, 0.8], 1.5);
            lines.circle(ground, Vec3::Y, 0.012, [1.0, 0.3, 1.0, 1.0], 2.0);
        }
        if o.velocity {
            let from = c.frame.root.t + Vec3::Y * 0.02;
            lines.arrow(from, from + c.motor.state().vel * 0.6, [0.3, 0.6, 1.0, 1.0], 2.5);
        }
        if o.intent {
            if let Some(t) = c.intent.move_target {
                let g = Vec3::new(t.x, world.env.terrain.height(t.x, t.z) + 0.004, t.z);
                lines.arrow(c.frame.root.t + Vec3::Y * 0.01, g, [1.0, 1.0, 1.0, 0.9], 2.0);
                lines.circle(g, Vec3::Y, c.intent.standoff.max(0.02), [1.0, 1.0, 1.0, 0.5], 1.5);
            }
        }
        if o.percepts {
            let eye = c.feedback.eye_pos;
            let p = &c.def.perception;
            let yaw = c.feedback.head_dir.x.atan2(c.feedback.head_dir.z);
            let half = p.fov_deg.to_radians() * 0.5;
            let range = p.view_range * (0.35 + 0.65 * world.env.light);
            let g = Vec3::new(eye.x, c.frame.root.t.y + 0.004, eye.z);
            let mut prev = g;
            let segs = 24;
            for i in 0..=segs {
                let a = yaw - half + 2.0 * half * i as f32 / segs as f32;
                let pt = g + Vec3::new(a.sin(), 0.0, a.cos()) * range;
                lines.line(prev, pt, [0.3, 0.8, 1.0, 0.35], 1.0);
                prev = pt;
            }
            lines.line(prev, g, [0.3, 0.8, 1.0, 0.35], 1.0);
            lines.circle(g, Vec3::Y, p.near_sense, [0.3, 0.8, 1.0, 0.5], 1.0);
            for pc in c.mind.state().percepts.values() {
                let col = if pc.visible { [0.2, 1.0, 1.0, 1.0] } else { [0.6, 0.6, 0.6, 0.8] };
                lines.circle(Vec3::new(pc.pos.x, pc.pos.y.max(0.005), pc.pos.z), Vec3::Y, pc.radius.max(0.03) * 1.4, col, 2.0);
                // Threat (red) and interest (green) bars above the percept.
                let top = pc.pos + Vec3::Y * (pc.radius + 0.05);
                lines.line(top, top + Vec3::Y * 0.12 * pc.threat, [1.0, 0.2, 0.2, 1.0], 4.0);
                lines.line(top + Vec3::X * 0.012, top + Vec3::X * 0.012 + Vec3::Y * 0.12 * pc.interest, [0.3, 1.0, 0.3, 1.0], 4.0);
            }
        }
    }
}
