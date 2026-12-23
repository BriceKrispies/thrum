//! A realised posture as an ordinary performance (docs/performance-graph.md section 2.2): one
//! beat that holds the control state, a plant for every touching support (resting where the posture
//! rests it) and a `rest` for every required patch, so every `motion.*` command can render and
//! diagnose it.

use crate::context::RelateContext;
use crate::realise::RealisedPosture;
use serde_json::{json, Value};
use thrum_gen_core::{OntogenError, Result};
use thrum_gen_graph::SupportState;
use thrum_gen_motion::Performance;

/// Seconds the posture is held.
pub const HOLD_SECONDS: f32 = 1.0;

fn at(t: f32) -> Value {
    json!({ "beat": "hold", "at": t })
}

/// The still performance of a realised posture.
pub fn posture_performance(ctx: &RelateContext, realised: &RealisedPosture) -> Result<Performance> {
    let art = ctx.art;
    let span = json!({ "from": at(0.0), "to": at(1.0) });
    let mut constraints: Vec<Value> = Vec::new();
    for s in &realised.supports {
        if matches!(s.state, SupportState::Planted | SupportState::Resting) {
            constraints.push(json!({
                "id": format!("plant-{}", constraints.len()),
                "spec": { "kind": "plant", "effector": s.support, "at": { "kind": "point", "point": s.position },
                          "resting": s.state == SupportState::Resting },
                "span": span, "blend_in": 0.0, "blend_out": 0.0, "weight": 1.0, "priority": 10, "tolerance": 0.01
            }));
        }
    }
    for r in realised.rests.iter().filter(|r| r.required) {
        let Some(g) = ctx.rests.get(&r.id) else { continue };
        constraints.push(json!({
            "id": format!("rest-{}", r.id),
            "spec": { "kind": "rest", "on": g.on, "offset_len": g.offset_bone_len, "radius_len": g.radius_len, "at": { "kind": "ground" } },
            "span": span, "blend_in": 0.0, "blend_out": 0.0, "weight": 1.0, "priority": 0, "tolerance": 0.01
        }));
    }
    let doc = json!({
        "id": format!("posture-{}", realised.posture),
        "name": format!("Posture {}", realised.posture),
        "intent": { "brief": format!("The creature holds the realised posture `{}`.", realised.posture), "qualities": {}, "must_read": [] },
        "timing": { "beats": [ { "id": "hold", "label": "hold", "duration": { "kind": "fixed", "seconds": HOLD_SECONDS },
                                 "purpose": "hold the realised posture" } ], "looping": false },
        "layers": [ { "id": "posture", "label": "posture", "mode": "base", "level": "primary", "mask": [], "sources": [
            { "kind": "poses", "id": "hold", "keys": [ {
                "id": "posture", "at": at(0.0), "role": "key", "pose": realised.control,
                "interp": { "kind": "ease", "ease": { "kind": "smooth" } }, "note": "the realised control state" } ] } ] } ],
        "constraints": constraints,
        "dynamics": [],
        "policies": { "limits": [], "exceptions": [] },
        "style": { "id": "default", "values": {}, "notes": "" },
        "scene": { "id": "scene", "ground": { "kind": "flat", "height": 0 }, "surfaces": [], "targets": [] },
        "start": { "position": realised.root.origin, "heading_deg": realised.root.heading_deg },
        "binding": { "signature": art.signature, "proportion_key": art.proportion_key, "reference_length": art.reference_length, "requires": [] },
        "seed": 1
    });
    thrum_gen_motion::from_value(doc).map_err(|e| {
        OntogenError::new("graph.posture_performance", format!("the performance of posture `{}` is invalid: {}", realised.posture, e.message))
            .subject(realised.posture.clone())
    })
}
