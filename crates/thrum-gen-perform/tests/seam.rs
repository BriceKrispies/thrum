//! The evaluation seam: control snapshots and document start states.

use serde_json::{json, Value};
use thrum_gen_core::fixtures::quadruped_graph;
use thrum_gen_core::{AnatomyGraph, RigData};
use thrum_gen_motion::Performance;
use thrum_gen_perform::*;
use thrum_gen_rig::{articulate, build_rig, Articulation};

struct Creature {
    graph: AnatomyGraph,
    rig: RigData,
    art: Articulation,
}

impl Creature {
    fn subject(&self) -> Subject<'_> {
        Subject { graph: &self.graph, rig: &self.rig, articulation: &self.art }
    }
    fn compile(&self, perf: &Performance) -> CompiledPerformance {
        compile(perf, &self.subject(), &CompileOptions::default()).expect("compile")
    }
}

fn quad() -> Creature {
    let graph = quadruped_graph(1.0);
    let rig = build_rig(&graph).expect("rig");
    let art = articulate(&graph, &rig, None).expect("articulation");
    Creature { graph, rig, art }
}

/// A performance of one beat `a` of `seconds`, with the top-level keys of `extra`.
fn perf(seconds: f32, extra: Value) -> Performance {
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

fn layer(id: &str, mode: &str, sources: Value) -> Value {
    json!({ "id": id, "label": id, "mode": mode, "level": "primary", "mask": [], "sources": sources })
}

fn linear() -> Value {
    json!({ "kind": "linear" })
}

fn pose_key(id: &str, f: f32, pose: Value, interp: Value) -> Value {
    json!({ "id": id, "at": { "beat": "a", "at": f }, "role": "key", "pose": pose, "interp": interp, "note": "" })
}

fn poses(id: &str, keys: Value) -> Value {
    json!({ "kind": "poses", "id": id, "span": null, "keys": keys })
}

fn value(cp: &CompiledPerformance, values: &[f32], channel: &str) -> f32 {
    cp.value_of(values, channel).expect("channel")
}

fn source_performance() -> thrum_gen_motion::Performance {
    perf(
        2.0,
        json!({
            "layers": [
                layer("body", "base", json!([poses("block", json!([
                    pose_key("a0", 0.0, json!({"head:yaw": 0, "tail:bend": 0.1, "attitude:posture": 0.0}), json!({"kind": "spline", "tension": 0})),
                    pose_key("a1", 0.5, json!({"head:yaw": 30, "tail:bend": -0.3, "attitude:posture": 0.3}), json!({"kind": "spline", "tension": 0})),
                    pose_key("a2", 1.0, json!({"head:yaw": -10, "tail:bend": 0.2, "attitude:posture": -0.2}), linear())
                ]))])),
                layer("life", "add", json!([{ "kind": "cycle", "id": "br", "span": null, "cycle": "breathe",
                                              "params": { "rate": { "kind": "value", "value": 0.7 } } }]))
            ]
        }),
    )
}

#[test]
fn a_performance_started_from_a_snapshot_opens_exactly_on_it() {
    let c = quad();
    let a = c.compile(&source_performance());
    let t = 1.3;
    let snap = snapshot_at(&a, t);
    assert!(snap.rates.values().any(|r| r.abs() > 1e-3));
    let mut b =
        perf(2.0, json!({ "layers": [layer("body", "base", json!([poses("next", json!([pose_key("n1", 0.25, json!({"head:yaw": 10}), linear())]))]))] }));
    b.start_state = Some(snap.to_start_state(Vec::new(), None));
    assert!(thrum_gen_motion::validate(&b).iter().all(|d| d.severity != thrum_gen_core::Severity::Error));
    let b = c.compile(&b);
    let at0 = sample_channels(&b, 0.0);
    for (name, v) in &snap.channels {
        let got = value(&b, &at0.values, name);
        assert!((got - v).abs() < 1e-5, "{name}: {got} vs {v}");
    }
    let (pa, pb) = (sample(&a, t), sample(&b, 0.0));
    for (bone, _) in c.rig.bones.iter().enumerate() {
        let qa = glam::Quat::from_array(pa.pose.locals[bone].rotation);
        let qb = glam::Quat::from_array(pb.pose.locals[bone].rotation);
        // 0.1 degrees: an f32 quaternion cannot resolve the angle between near-equal rotations more finely.
        assert!(qa.angle_between(qb).to_degrees() < 0.1, "bone {}", c.rig.bones[bone].id);
    }
    assert!((glam::Vec3::from_array(pa.root.translation) - glam::Vec3::from_array(pb.root.translation)).length() < 1e-5);
    // The opening leaves the snapshot at the snapshot's rates.
    let dt = 1e-3;
    let next = sample_channels(&b, dt);
    for (name, r) in &snap.rates {
        if name.starts_with("root:") {
            continue;
        }
        let measured = (value(&b, &next.values, name) - value(&b, &at0.values, name)) / dt;
        assert!((measured - r).abs() <= 0.03 * r.abs() + 0.5, "{name}: rate {measured} vs {r}");
    }
    // Later, the document's key takes over.
    assert!((value(&b, &sample_channels(&b, 1.0).values, "head:yaw") - 10.0).abs() < 1e-4);
}

#[test]
fn a_start_state_survives_a_document_round_trip_and_a_revision_clears_it() {
    let c = quad();
    let a = c.compile(&source_performance());
    let doc = start_state_doc_at(&a, 0.8);
    let mut p = perf(1.0, json!({}));
    p.start_state = Some(doc.clone());
    let text = serde_json::to_string(&p).unwrap();
    let back: thrum_gen_motion::Performance = serde_json::from_str(&text).unwrap();
    assert_eq!(back.start_state.as_ref(), Some(&doc));
    assert_eq!(doc.supports.len(), c.art.supports.len());
    let mut cleared = back.clone();
    thrum_gen_motion::apply_primitive(&mut cleared, &thrum_gen_motion::MotionOp::SetStartState { start_state: None }).unwrap();
    assert!(cleared.start_state.is_none());
}
