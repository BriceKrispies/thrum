//! Shared fixtures: creatures built from the core fixture graphs and performances from JSON.
#![allow(dead_code)]

use glam::{Quat, Vec3};
use thrum_gen_core::fixtures::quadruped_graph;
use thrum_gen_core::{AnatomyGraph, JointDef, JointKind, NodeCategory, Pose, RigData, Segment, Side, StructureKind, Transform};
use thrum_gen_motion::Performance;
use thrum_gen_perform::{compile, CompileOptions, CompiledPerformance, Subject};
use thrum_gen_rig::{articulate, build_rig, Articulation};
use serde_json::{json, Value};

pub struct Creature {
    pub graph: AnatomyGraph,
    pub rig: RigData,
    pub art: Articulation,
}

impl Creature {
    pub fn subject(&self) -> Subject<'_> {
        Subject { graph: &self.graph, rig: &self.rig, articulation: &self.art }
    }
    pub fn compile(&self, perf: &Performance) -> CompiledPerformance {
        compile(perf, &self.subject(), &CompileOptions::default()).expect("compile")
    }
    pub fn bone(&self, id: &str) -> usize {
        self.rig.bone_index(id).expect("bone")
    }
}

fn creature(graph: AnatomyGraph) -> Creature {
    let rig = build_rig(&graph).expect("rig");
    let art = articulate(&graph, &rig, None).expect("articulation");
    Creature { graph, rig, art }
}

/// Bend every locomotion leg at its mid joint (hind knees forward, front elbows back), keeping
/// hip and foot in place, so stances have reach to spare (as the locomotion tests do).
pub fn bend_legs(graph: &mut AnatomyGraph, amount: f32) {
    for node in graph.nodes.iter_mut().filter(|n| n.role.starts_with("locomotion.")) {
        let dz = if node.role.contains("front") { -amount } else { amount };
        node.segments[0].end[2] += dz;
        node.segments[1].start[2] += dz;
        if let Some(a) = node.anchors.get_mut("knee") {
            a.position[2] += dz;
        }
    }
}

/// The fixture quadruped with bent legs.
pub fn bent() -> Creature {
    let mut g = quadruped_graph(1.0);
    bend_legs(&mut g, 0.07);
    creature(g)
}

/// The fixture quadruped without legs: neck, trunk and tail.
pub fn snake() -> Creature {
    let mut g = quadruped_graph(1.0);
    g.nodes.retain(|n| n.category != NodeCategory::Limb);
    creature(g)
}

/// A locomotion source starting at `from` (no span) along `(x, z)` points at the natural
/// speed, ending in a squared stop.
pub fn locomotion(id: &str, mode: &str, from: Value, points: &[[f32; 2]]) -> Value {
    let pts: Vec<Value> = points.iter().map(|p| json!({ "at": { "kind": "point", "point": [p[0], 0, p[1]] } })).collect();
    json!({ "kind": "locomotion", "id": id, "from": from, "mode": mode, "path": { "points": pts, "smooth": 0 },
            "speed": { "cruise": 0, "accel": 0, "decel": 0, "start": 0 }, "gait": {}, "pins": [],
            "end": { "kind": "stop", "square": true } })
}

/// A beat with a derived duration.
pub fn derived_beat(id: &str, source: &str, pad: f32) -> Value {
    json!({ "id": id, "label": id, "duration": { "kind": "derived", "source": source, "pad": pad }, "purpose": "" })
}

pub fn fixed_beat(id: &str, seconds: f32) -> Value {
    json!({ "id": id, "label": id, "duration": { "kind": "fixed", "seconds": seconds }, "purpose": "" })
}

/// A time in any beat.
pub fn at_in(beat: &str, f: f32) -> Value {
    json!({ "beat": beat, "at": f })
}

/// The contact of an effector in a frame.
pub fn contact_of<'a>(cp: &CompiledPerformance, frame: &'a thrum_gen_perform::Frame, effector: &str) -> &'a thrum_gen_perform::ContactState {
    let id = cp.effector_id(effector).expect("effector");
    frame.contacts.iter().find(|c| c.effector == id).expect("contact")
}

/// The fixture quadruped (no eyes, no face).
pub fn quad() -> Creature {
    creature(quadruped_graph(1.0))
}

/// The fixture quadruped with two eye bones on the skull, so it has a `gaze` control.
pub fn eyed() -> Creature {
    let mut g = quadruped_graph(1.0);
    let template = g.nodes.iter().find(|n| n.id == "ear.left").expect("ear").clone();
    let h = 0.30f32;
    for (side, sx, name, other) in [(Side::Left, 1.0f32, "left", "right"), (Side::Right, -1.0f32, "right", "left")] {
        let mut n = template.clone();
        n.id = format!("eye.{name}");
        n.structure = "eye".into();
        n.kind = StructureKind::Eye;
        n.role = format!("sensory.eye.{name}");
        n.category = NodeCategory::Sensory;
        n.parent = Some("head".into());
        n.attach_anchor = Some(format!("eye.{name}"));
        n.parent_segment = Some("head/skull".into());
        n.side = side;
        n.mirror_of = Some(format!("eye.{other}"));
        n.anchors = Default::default();
        n.segments = vec![Segment {
            id: format!("eye.{name}/eye"),
            start: [0.06 * sx, h + 0.245, 0.43],
            end: [0.06 * sx, h + 0.245, 0.45],
            up: [0.0, 1.0, 0.0],
            radii_start: [0.01, 0.01],
            radii_end: [0.01, 0.01],
            joint: JointDef { role: "eye".into(), kind: JointKind::Ball, min_deg: [-30.0; 3], max_deg: [30.0; 3] },
            shape_start: Default::default(),
            shape_end: Default::default(),
        }];
        g.nodes.push(n);
    }
    creature(g)
}

/// A performance: defaults merged with the top-level keys of `extra`. The default timing is one
/// beat `a` of `seconds`.
pub fn perf(seconds: f32, extra: Value) -> Performance {
    let mut base = json!({
        "id": "test", "name": "test",
        "intent": { "brief": "", "qualities": {}, "must_read": [] },
        "timing": { "beats": [ { "id": "a", "label": "a", "duration": { "kind": "fixed", "seconds": seconds }, "purpose": "" } ],
                    "looping": false },
        "layers": [], "constraints": [], "dynamics": [],
        "style": { "id": "s", "values": {}, "notes": "" },
        "policies": { "limits": [], "exceptions": [] },
        "scene": { "id": "sc", "ground": { "kind": "flat", "height": 0 }, "surfaces": [], "targets": [] },
        "start": { "position": [0, 0, 0], "heading_deg": 0 },
        "binding": { "requires": [] },
        "seed": 7
    });
    if let (Some(b), Some(e)) = (base.as_object_mut(), extra.as_object()) {
        for (k, v) in e {
            b.insert(k.clone(), v.clone());
        }
    }
    serde_json::from_value(base).expect("performance json")
}

/// A time in beat `a`.
pub fn at(f: f32) -> Value {
    json!({ "beat": "a", "at": f })
}

pub fn span(from: f32, to: f32) -> Value {
    json!({ "from": at(from), "to": at(to) })
}

pub fn layer(id: &str, mode: &str, sources: Value) -> Value {
    json!({ "id": id, "label": id, "mode": mode, "level": "primary", "mask": [], "sources": sources })
}

pub fn linear() -> Value {
    json!({ "kind": "linear" })
}

pub fn step() -> Value {
    json!({ "kind": "step" })
}

/// A pose key of role `key`.
pub fn pose_key(id: &str, f: f32, pose: Value, interp: Value) -> Value {
    json!({ "id": id, "at": at(f), "role": "key", "pose": pose, "interp": interp, "note": "" })
}

pub fn poses(id: &str, keys: Value) -> Value {
    json!({ "kind": "poses", "id": id, "span": null, "keys": keys })
}

/// A key source with one track of keys `(at, value)` and the given interpolation.
pub fn keys(id: &str, channel: &str, ks: &[(f32, f32)], interp: Value) -> Value {
    let list: Vec<Value> = ks.iter().map(|(f, v)| json!({ "at": at(*f), "value": v, "interp": interp })).collect();
    json!({ "kind": "keys", "id": id, "span": null, "tracks": { channel: { "keys": list } } })
}

pub fn constant_weight(w: f32) -> Value {
    json!({ "keys": [ { "at": at(0.0), "value": w, "interp": step() } ] })
}

/// Local rotation of a bone relative to bind.
pub fn rel(c: &Creature, pose: &Pose, bone: &str) -> Quat {
    let b = c.bone(bone);
    let bind = Quat::from_array(c.rig.bones[b].bind_local.rotation).normalize();
    (bind.inverse() * Quat::from_array(pose.locals[b].rotation).normalize()).normalize()
}

/// World matrices of a pose under a root transform.
pub fn world(c: &Creature, pose: &Pose, root: &Transform) -> Vec<glam::Mat4> {
    let r = glam::Mat4::from_scale_rotation_translation(
        Vec3::from_array(root.scale),
        Quat::from_array(root.rotation),
        Vec3::from_array(root.translation),
    );
    thrum_gen_rig::world_matrices(&c.rig, pose).iter().map(|m| r * glam::Mat4::from_cols_array(m)).collect()
}

/// World position of a landmark.
pub fn landmark(c: &Creature, pose: &Pose, root: &Transform, name: &str) -> Vec3 {
    let p = thrum_gen_rig::landmark_position(&c.art, &c.rig, pose, name).expect("landmark");
    let r = glam::Mat4::from_rotation_translation(Quat::from_array(root.rotation), Vec3::from_array(root.translation));
    r.transform_point3(Vec3::from_array(p))
}

/// World direction of a bone's +Y axis.
pub fn bone_dir(c: &Creature, pose: &Pose, root: &Transform, bone: &str) -> Vec3 {
    let m = world(c, pose, root)[c.bone(bone)];
    m.transform_vector3(Vec3::Y).normalize()
}

pub fn angle_deg(a: Vec3, b: Vec3) -> f32 {
    a.normalize().dot(b.normalize()).clamp(-1.0, 1.0).acos().to_degrees()
}

pub fn value(cp: &CompiledPerformance, values: &[f32], channel: &str) -> f32 {
    cp.value_of(values, channel).expect("channel")
}
