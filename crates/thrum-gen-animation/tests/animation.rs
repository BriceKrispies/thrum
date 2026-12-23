use glam::{Mat4, Quat, Vec3};
use thrum_gen_animation::{bake_clip, default_params, evaluate, gait_info, supported_animations, AnimParams};
use thrum_gen_core::fixtures::{biped_graph, quadruped_graph};
use thrum_gen_core::{AnatomyGraph, AnatomyNode, AnimationRequest, Emotion, Pose, RigData};
use thrum_gen_rig::{build_rig, clamp_pose, world_matrices};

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
    fn req(&self, animation: &str, time: f32) -> AnimationRequest {
        AnimationRequest { animation: animation.to_string(), time, ..AnimationRequest::default() }
    }
    fn pose(&self, animation: &str, time: f32) -> Pose {
        self.pose_req(&self.req(animation, time))
    }
    fn pose_req(&self, r: &AnimationRequest) -> Pose {
        evaluate(&self.rig, &self.graph, &self.params, r).unwrap()
    }
    fn world(&self, pose: &Pose) -> Vec<Mat4> {
        world_matrices(&self.rig, pose).iter().map(Mat4::from_cols_array).collect()
    }
    fn bone(&self, id: &str) -> usize {
        self.rig.bone_index(id).unwrap()
    }
    fn legs(&self) -> Vec<&AnatomyNode> {
        self.graph.nodes.iter().filter(|n| n.role.starts_with("locomotion.")).collect()
    }
    /// Posed foot anchor: the anchor's bind position carried by the foot bone.
    fn anchor(&self, w: &[Mat4], leg: &AnatomyNode) -> Vec3 {
        let i = self.bone(&format!("{}/foot", leg.id));
        let local = Mat4::from_cols_array(&self.rig.bones[i].inverse_bind).transform_point3(Vec3::from_array(leg.anchors["foot"].position));
        w[i].transform_point3(local)
    }
    fn origin(&self, w: &[Mat4], id: &str) -> Vec3 {
        w[self.bone(id)].transform_point3(Vec3::ZERO)
    }
    fn leg_length(&self, leg: &AnatomyNode) -> f32 {
        Vec3::from_array(leg.segments[0].start).distance(Vec3::from_array(leg.anchors["foot"].position))
    }
}

fn fixtures() -> Vec<Body> {
    vec![Body::new(quadruped_graph(1.0)), Body::new(biped_graph())]
}

fn frac(x: f32) -> f32 {
    x - x.floor()
}

fn angle_deg(a: [f32; 4], b: [f32; 4]) -> f32 {
    let d: f32 = a.iter().zip(&b).map(|(x, y)| x * y).sum();
    2.0 * d.abs().min(1.0).acos().to_degrees()
}

#[test]
fn every_animation_yields_valid_poses_inside_limits() {
    for b in fixtures() {
        let mut names = supported_animations(&b.graph.family);
        names.push("bind");
        for name in names {
            for s in 0..16 {
                let t = s as f32 * 0.29;
                let mut requests = vec![b.req(name, t)];
                if name == "express" {
                    for e in ["alert", "happy", "shy", "shake"] {
                        let mut r = b.req(name, t);
                        r.expression = Some(e.to_string());
                        requests.push(r);
                    }
                }
                for r in requests {
                    let pose = b.pose_req(&r);
                    let ctx = format!("{} {} t={t} {:?}", b.graph.family, name, r.expression);
                    assert_eq!(pose.locals.len(), b.rig.bones.len(), "{ctx}");
                    for tr in &pose.locals {
                        let all = tr.translation.iter().chain(&tr.rotation).chain(&tr.scale);
                        assert!(all.into_iter().all(|v| v.is_finite()), "{ctx}");
                        let n: f32 = tr.rotation.iter().map(|v| v * v).sum::<f32>().sqrt();
                        assert!((n - 1.0).abs() < 1e-4, "{ctx}");
                        assert!(tr.scale.iter().all(|v| (0.94..=1.06).contains(v)), "{ctx}: scale {:?}", tr.scale);
                        assert!((tr.scale.iter().product::<f32>() - 1.0).abs() < 0.02, "{ctx}: volume {:?}", tr.scale);
                    }
                    assert_eq!(pose.locals[0].translation, [0.0; 3], "{ctx}");
                    assert_eq!(pose.locals[0].rotation, [0.0, 0.0, 0.0, 1.0], "{ctx}");
                    let w = b.world(&pose);
                    for (i, m) in w.iter().enumerate() {
                        let y = m.transform_point3(Vec3::ZERO).y;
                        assert!(y > -0.001, "{ctx}: bone {} origin y={y}", b.rig.bones[i].id);
                    }
                    for leg in b.legs() {
                        let y = b.anchor(&w, leg).y;
                        assert!(y > -0.001, "{ctx}: anchor of {} y={y}", leg.id);
                    }
                    let mut limited = pose.clone();
                    assert_eq!(clamp_pose(&b.rig, &mut limited), 0, "{ctx}");
                }
            }
        }
    }
}

#[test]
fn walking_feet_are_planted_during_stance_and_lift_during_swing() {
    for b in fixtures() {
        let info = gait_info(&b.rig, &b.graph, &b.params, "walk").unwrap();
        let n = 120usize;
        let dt = info.cycle_seconds / n as f32;
        for (li, leg) in b.legs().into_iter().enumerate() {
            let phase = info.foot_phases.iter().find(|(id, _)| *id == leg.id).unwrap().1;
            let anchors: Vec<Vec3> = (0..=n)
                .map(|k| {
                    let pose = b.pose("walk", k as f32 * dt);
                    b.anchor(&b.world(&pose), leg)
                })
                .collect();
            let mut checked = 0;
            for k in 0..n {
                let u = frac(k as f32 * dt / info.cycle_seconds - phase);
                if u > 0.03 && u + 1.0 / (n as f32) < info.leg_duty[li] - 0.03 {
                    checked += 1;
                    assert!(anchors[k].y.abs() < 0.006, "{} {} y={}", b.graph.family, leg.id, anchors[k].y);
                    let vz = (anchors[k + 1].z - anchors[k].z) / dt;
                    assert!((vz + info.speed).abs() <= 0.12 * info.speed, "{} {} vz={vz} speed={}", b.graph.family, leg.id, info.speed);
                }
            }
            assert!(checked > 20);
            let peak = anchors.iter().map(|a| a.y).fold(0.0f32, f32::max);
            assert!(peak >= 0.4 * 0.2 * b.leg_length(leg), "{} {} peak={peak}", b.graph.family, leg.id);
        }
    }
}

#[test]
fn legs_never_overextend_and_idle_feet_stay_on_their_marks() {
    for b in fixtures() {
        for anim in ["walk", "run", "turn"] {
            let cycle = gait_info(&b.rig, &b.graph, &b.params, "walk").unwrap().cycle_seconds;
            for k in 0..40 {
                let w = b.world(&b.pose(anim, cycle * k as f32 / 40.0));
                for leg in b.legs() {
                    let hip = b.origin(&w, &format!("{}/upper", leg.id));
                    let ankle = b.origin(&w, &format!("{}/foot", leg.id));
                    let reach = b.rig.bones[b.bone(&format!("{}/upper", leg.id))].length + b.rig.bones[b.bone(&format!("{}/lower", leg.id))].length;
                    assert!(hip.distance(ankle) <= reach + 1e-4, "{anim} {}", leg.id);
                }
            }
        }
        for k in 0..8 {
            let w = b.world(&b.pose("idle", k as f32 * 0.5));
            for leg in b.legs() {
                let want = Vec3::from_array(leg.anchors["foot"].position);
                let got = b.anchor(&w, leg);
                // The standing shape puts one hind foot slightly back, so the marks are close, not exact.
                assert!(got.y.abs() < 0.002 && got.distance(want) < 0.02, "{} {} {:?} vs {:?}", b.graph.family, leg.id, got, want);
            }
        }
    }
}

#[test]
fn overrides_and_errors() {
    let b = Body::new(quadruped_graph(1.0));
    let plain = b.req("walk", 0.3);
    let base = b.pose_req(&plain);
    let mut over = plain.clone();
    over.overrides.insert("tail/0".into(), [10.0, 20.0, 30.0]);
    let moved = b.pose_req(&over);
    let tail = b.bone("tail/0");
    for i in 0..base.locals.len() {
        if i != tail {
            assert_eq!(base.locals[i], moved.locals[i], "bone {i} must not change");
        }
    }
    let r = Quat::from_rotation_x(10f32.to_radians()) * Quat::from_rotation_y(20f32.to_radians()) * Quat::from_rotation_z(30f32.to_radians());
    let want = (Quat::from_array(base.locals[tail].rotation) * r).to_array();
    assert!(angle_deg(moved.locals[tail].rotation, want) < 0.1);

    let mut bad = plain.clone();
    bad.overrides.insert("tail/99".into(), [1.0, 0.0, 0.0]);
    assert_eq!(evaluate(&b.rig, &b.graph, &b.params, &bad).unwrap_err().code, "animation.unknown_bone");
    let err = evaluate(&b.rig, &b.graph, &b.params, &b.req("moonwalk", 0.0)).unwrap_err();
    assert_eq!(err.code, "animation.unknown");
    assert!(err.hint.unwrap().contains("walk"));
    assert_eq!(bake_clip(&b.rig, &b.graph, &b.params, "walk", 0.0).unwrap_err().code, "animation.invalid_fps");
    let mut earless = b.graph.clone();
    earless.nodes.retain(|n| !n.id.starts_with("ear."));
    let rig = build_rig(&earless).unwrap();
    let err = evaluate(&rig, &b.graph, &b.params, &b.req("idle", 0.0)).unwrap_err();
    assert_eq!(err.code, "animation.rig_mismatch");
}

impl Body {
    fn emo_req(&self, animation: &str, time: f32, name: &str, intensity: f32) -> AnimationRequest {
        let mut r = self.req(animation, time);
        r.emotion = Some(Emotion { name: name.to_string(), intensity });
        r
    }
}

#[test]
fn unknown_emotions_are_refused_even_at_zero_intensity() {
    let b = Body::new(quadruped_graph(1.0));
    for intensity in [0.0, 1.0] {
        let err = evaluate(&b.rig, &b.graph, &b.params, &b.emo_req("idle", 0.0, "ecstasy", intensity)).unwrap_err();
        assert_eq!(err.code, "animation.unknown_emotion");
        assert!(err.hint.unwrap().contains("curiosity"));
    }
}
