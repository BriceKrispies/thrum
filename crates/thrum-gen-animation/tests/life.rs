//! The life layer: attention and gaze, internal state, and the face it drives.

use glam::{Mat4, Quat, Vec3};
use std::collections::BTreeMap;
use thrum_gen_animation::{bake_clip, default_params, evaluate, AnimParams};
use thrum_gen_core::fixtures::{biped_graph, quadruped_graph};
use thrum_gen_core::{
    AnatomyGraph, AnatomyNode, AnimationRequest, JointDef, JointKind, NodeCategory, Pose, RigData, SectionShape, Segment, Side, StructureKind, Tissue,
};
use thrum_gen_rig::{build_rig, world_matrices};

struct Body {
    graph: AnatomyGraph,
    rig: RigData,
    params: AnimParams,
}

impl Body {
    fn new(graph: AnatomyGraph) -> Body {
        let rig = build_rig(&graph).unwrap();
        let params = default_params(&graph.family);
        Body { graph, rig, params }
    }
    fn with(mut self, pairs: &[(&str, f32)]) -> Body {
        for (k, v) in pairs {
            self.params.insert(k.to_string(), *v);
        }
        self
    }
    fn req(&self, animation: &str, time: f32) -> AnimationRequest {
        AnimationRequest { animation: animation.to_string(), time, ..AnimationRequest::default() }
    }
    fn pose(&self, r: &AnimationRequest) -> Pose {
        evaluate(&self.rig, &self.graph, &self.params, r).unwrap()
    }
    fn world(&self, pose: &Pose) -> Vec<Mat4> {
        world_matrices(&self.rig, pose).iter().map(Mat4::from_cols_array).collect()
    }
    fn bone(&self, id: &str) -> usize {
        self.rig.bone_index(id).unwrap()
    }
    /// Gaze ray (origin, direction) of an eye control.
    fn gaze(&self, w: &[Mat4], id: &str) -> (Vec3, Vec3) {
        let i = self.bone(id);
        (w[i].transform_point3(Vec3::ZERO), w[i].transform_vector3(Vec3::Y).normalize())
    }
}

fn pose_diff(a: &Pose, b: &Pose) -> f32 {
    let mut worst = 0.0f32;
    for (x, y) in a.locals.iter().zip(&b.locals) {
        for k in 0..3 {
            worst = worst.max((x.translation[k] - y.translation[k]).abs());
        }
        for k in 0..4 {
            worst = worst.max((x.rotation[k] - y.rotation[k]).abs());
        }
    }
    worst
}

#[allow(clippy::too_many_arguments)]
fn control_node(
    id: &str,
    segment: &str,
    kind: StructureKind,
    side: Side,
    start: [f32; 3],
    dir: [f32; 3],
    joint: (JointKind, [f32; 3], [f32; 3]),
    anchor: &str,
) -> AnatomyNode {
    let end = [start[0] + dir[0], start[1] + dir[1], start[2] + dir[2]];
    AnatomyNode {
        id: id.to_string(),
        structure: id.to_string(),
        kind,
        role: format!("control.{id}"),
        category: NodeCategory::Core,
        parent: Some("head".to_string()),
        attach_anchor: Some(anchor.to_string()),
        parent_segment: Some("head/skull".to_string()),
        side,
        mirror_of: None,
        segments: vec![Segment {
            id: format!("{id}/{segment}"),
            start,
            end,
            up: [0.0, 1.0, 0.0],
            radii_start: [0.01, 0.01],
            radii_end: [0.008, 0.008],
            joint: JointDef { role: segment.to_string(), kind: joint.0, min_deg: joint.1, max_deg: joint.2 },
            shape_start: SectionShape::default(),
            shape_end: SectionShape::default(),
        }],
        blobs: Vec::new(),
        anchors: BTreeMap::new(),
        blend: 0.01,
        stiffness: 0.5,
        growth: 1.0,
        truncation: 1.0,
        collision_radius: 0.01,
        tissue: Tissue::default(),
        zone: String::new(),
        parts: Vec::new(),
    }
}

/// The fixture with jaw, eyes, lids and brows after the head. `outward` (degrees) turns each
/// eye's resting gaze away from the midline: 0 is frontal, 55 lateral.
fn with_face(mut g: AnatomyGraph, outward: f32) -> AnatomyGraph {
    let head = g.node_index("head").unwrap();
    let anchors = g.nodes[head].anchors.clone();
    let at = |name: &str| anchors[name].position;
    let add = |p: [f32; 3], d: [f32; 3]| [p[0] + d[0], p[1] + d[1], p[2] + d[2]];
    let mut nodes = vec![control_node(
        "jaw",
        "jaw",
        StructureKind::Jaw,
        Side::Center,
        add(at("jaw"), [0.0, 0.03, 0.0]),
        [0.0, -0.03, 0.07],
        (JointKind::Hinge, [0.0; 3], [35.0, 0.0, 0.0]),
        "jaw",
    )];
    for (side, name, sx) in [(Side::Left, "left", 1.0f32), (Side::Right, "right", -1.0)] {
        let eye = at(&format!("eye.{name}"));
        let anchor = format!("eye.{name}");
        let a = outward.to_radians();
        let dir = [sx * a.sin() * 0.012, 0.0, a.cos() * 0.012];
        let ball = (JointKind::Ball, [-30.0, 0.0, -30.0], [30.0, 0.0, 30.0]);
        nodes.push(control_node(&format!("eye.{name}"), "eye", StructureKind::Eye, side, eye, dir, ball, &anchor));
        let lid = |lo: f32, hi: f32| (JointKind::Hinge, [lo, 0.0, 0.0], [hi, 0.0, 0.0]);
        nodes.push(control_node(&format!("lid.upper.{name}"), "lid", StructureKind::Eyelid, side, add(eye, [0.0, 0.012, 0.0]), dir, lid(-20.0, 60.0), &anchor));
        nodes.push(control_node(
            &format!("lid.lower.{name}"),
            "lid",
            StructureKind::Eyelid,
            side,
            add(eye, [0.0, -0.012, 0.0]),
            dir,
            lid(-10.0, 40.0),
            &anchor,
        ));
        let brow = (JointKind::Ball, [-25.0, 0.0, -25.0], [25.0, 0.0, 25.0]);
        nodes.push(control_node(&format!("brow.{name}"), "brow", StructureKind::Brow, side, add(eye, [0.0, 0.03, 0.0]), [0.0, 0.0, 0.02], brow, &anchor));
    }
    for (k, n) in nodes.into_iter().enumerate() {
        g.nodes.insert(head + 1 + k, n);
    }
    g
}

fn dog() -> Body {
    Body::new(with_face(quadruped_graph(1.0), 0.0))
}

#[test]
fn evaluation_is_deterministic_and_seeded() {
    let a = dog().with(&[("stance.seed", 0.25)]);
    let b = dog().with(&[("stance.seed", 0.75)]);
    let eye = a.bone("eye.left/eye");
    let mut differs = 0.0f32;
    for k in 0..60 {
        let r = a.req("walk", 0.1 * k as f32);
        assert_eq!(a.pose(&r), a.pose(&r), "same request, same pose");
        let (pa, pb) = (a.pose(&r), b.pose(&r));
        differs = differs.max(Quat::from_array(pa.locals[eye].rotation).angle_between(Quat::from_array(pb.locals[eye].rotation)));
    }
    assert!(differs.to_degrees() > 2.0, "two individuals look at different things: {} deg", differs.to_degrees());
}

#[test]
fn baked_loops_close_exactly_with_the_life_layer_on() {
    for b in [dog(), Body::new(with_face(biped_graph(), 0.0))] {
        for anim in ["walk", "idle", "look", "run"] {
            let clip = bake_clip(&b.rig, &b.graph, &b.params, anim, 30.0).unwrap();
            let d = pose_diff(&clip.frames[0], clip.frames.last().unwrap());
            assert!(d < 1e-4, "{} {anim}: first and last frames differ by {d}", b.graph.family);
        }
    }
    // The 4 s idle loop is long enough to hold a blink: the baked face is not frozen.
    let b = dog();
    let clip = bake_clip(&b.rig, &b.graph, &b.params, "idle", 30.0).unwrap();
    let eye = b.bone("eye.left/eye");
    let spread = clip
        .frames
        .iter()
        .map(|f| Quat::from_array(f.locals[eye].rotation).angle_between(Quat::from_array(clip.frames[0].locals[eye].rotation)))
        .fold(0.0f32, f32::max);
    assert!(spread.to_degrees() > 1.0, "the eyes move within the baked loop: {}", spread.to_degrees());
}

#[test]
fn look_at_still_forces_the_target_and_the_eyes_hold_it_while_the_head_bobs() {
    let b = dog();
    let skull = b.bone("head/skull");
    let head0 = b.world(&b.pose(&b.req("walk", 0.0)))[skull].transform_point3(Vec3::ZERO);
    let target = head0 + Vec3::new(0.3, -0.1, 1.5);
    let (mut worst, mut skull_spread, mut in_head) = (0.0f32, 0.0f32, 0.0f32);
    let mut first: Option<(Vec3, Quat)> = None;
    for k in 0..48 {
        let mut r = b.req("walk", 0.025 * k as f32);
        r.look_at = Some(target.to_array());
        let pose = b.pose(&r);
        let w = b.world(&pose);
        for id in ["eye.left/eye", "eye.right/eye"] {
            let (o, d) = b.gaze(&w, id);
            worst = worst.max(d.angle_between((target - o).normalize()).to_degrees());
        }
        let fwd = w[skull].transform_vector3(Vec3::Y).normalize();
        let eye = Quat::from_array(pose.locals[b.bone("eye.left/eye")].rotation);
        match first {
            None => first = Some((fwd, eye)),
            Some((f0, e0)) => {
                skull_spread = skull_spread.max(fwd.angle_between(f0).to_degrees());
                in_head = in_head.max(eye.angle_between(e0).to_degrees());
            }
        }
    }
    assert!(worst < 1.0, "eyes off the target by {worst} deg");
    assert!(skull_spread > 0.5, "the head moves ({skull_spread} deg)");
    assert!(in_head > 0.3, "the eyes counter-rotate in the head ({in_head} deg)");
}
