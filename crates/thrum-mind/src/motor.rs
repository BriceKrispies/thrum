//! Construction of the [`MotorIntent`] for the active intent.
use crate::state::{MindState, Percept};
use crate::MindCtx;
use thrum_core::def::{IntentKind, Personality};
use thrum_core::intent::MotorIntent;
use thrum_core::trace::{Stage, TraceEvent};
use thrum_core::Vec3;

/// Parameter overrides read from the active intent's `params` through the graph.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Overrides {
    pub speed: Option<f32>,
    pub standoff: Option<f32>,
    pub crouch: Option<f32>,
    pub lean: Option<f32>,
    pub head_height: Option<f32>,
    pub ears: Option<f32>,
    pub tail: Option<f32>,
    pub tail_wag: Option<f32>,
    pub attention: Option<f32>,
    pub distance: Option<f32>,
    pub radius: Option<f32>,
}

pub(crate) struct BuildIn<'a> {
    pub ctx: &'a MindCtx<'a>,
    pub pers: &'a Personality,
    pub focus: Option<&'a Percept>,
    pub kind: IntentKind,
    pub intent_id: &'a str,
    pub ov: Overrides,
    pub startle: f32,
}

/// Per-kind posture defaults: crouch, lean, head, ears, tail.
fn base_posture(kind: IntentKind) -> (f32, f32, f32, f32, f32) {
    match kind {
        IntentKind::Idle => (0.0, 0.0, 0.0, 0.2, 0.2),
        IntentKind::Observe => (0.0, 0.1, 0.25, 0.6, 0.1),
        IntentKind::Approach => (0.1, 0.3, -0.1, 0.4, 0.3),
        IntentKind::Investigate => (0.1, 0.6, -0.5, 0.4, 0.2),
        IntentKind::Retreat => (0.25, -0.6, -0.1, -0.5, -0.6),
        IntentKind::Flee => (0.3, 0.1, -0.2, -0.7, -0.5),
        IntentKind::Rest => (0.8, 0.0, -0.7, -0.1, -0.1),
        IntentKind::Wander => (0.0, 0.1, 0.0, 0.2, 0.3),
        IntentKind::Backflip => (0.0, 0.0, 0.2, 0.7, 0.8),
        IntentKind::Travel => (0.0, 0.1, 0.1, 0.4, 0.3),
    }
}

fn horizontal(v: Vec3) -> Vec3 {
    Vec3::new(v.x, 0.0, v.z)
}

fn away_dir(body_pos: Vec3, focus: Option<Vec3>, head_dir: Vec3) -> Vec3 {
    let raw = match focus {
        Some(f) => body_pos - f,
        None => -head_dir,
    };
    let h = horizontal(raw).normalize_or_zero();
    if h == Vec3::ZERO {
        Vec3::NEG_Z
    } else {
        h
    }
}

/// Idle gaze drift: every few seconds pick a glance point (or none), seeded.
fn drift_gaze(st: &mut MindState, ctx: &MindCtx, out: &mut Vec<TraceEvent>) -> Option<Vec3> {
    st.glance_timer -= ctx.dt;
    if st.glance_timer <= 0.0 {
        st.glance_timer = st.rng.range(1.5, 6.0);
        if st.rng.f32() < 0.3 {
            if st.glance.take().is_some() {
                out.push(
                    TraceEvent::new(ctx.tick, ctx.creature_id, Stage::Intent, "attention.shift", "gaze settled")
                        .cause("glance")
                        .data(serde_json::json!({ "to": null })),
                );
            }
        } else {
            let angle = st.rng.range(0.0, std::f32::consts::TAU);
            let r = st.rng.range(1.0, 2.5);
            let h = st.rng.range(0.05, 0.35);
            let p = ctx.body.pos + Vec3::new(angle.sin() * r, h, angle.cos() * r);
            st.glance = Some(p);
            out.push(
                TraceEvent::new(ctx.tick, ctx.creature_id, Stage::Intent, "attention.shift", "gaze drifted to a new point")
                    .cause("glance")
                    .data(serde_json::json!({ "to": "glance", "pos": [p.x, p.y, p.z] })),
            );
        }
    }
    st.glance
}

pub(crate) fn build(st: &mut MindState, b: &BuildIn, out: &mut Vec<TraceEvent>) -> MotorIntent {
    let ctx = b.ctx;
    let body = ctx.body;
    let pers = b.pers;
    let (f, a, m, fa) = (st.fear, st.arousal, st.mood, st.fatigue);
    let ov = &b.ov;

    let (cr0, l0, h0, e0, t0) = base_posture(b.kind);
    let mut mi = MotorIntent {
        kind: b.kind,
        intent_id: b.intent_id.to_string(),
        crouch: (cr0 + 0.45 * f + 0.2 * fa).clamp(0.0, 1.0),
        lean: (l0 - 0.4 * f).clamp(-1.0, 1.0),
        head_height: (h0 - 0.4 * f - 0.3 * fa + 0.15 * a).clamp(-1.0, 1.0),
        ears: (e0 - 0.9 * f + 0.25 * a).clamp(-1.0, 1.0),
        tail: (t0 - 0.9 * f + 0.3 * m).clamp(-1.0, 1.0),
        tail_wag: (0.8 * m.max(0.0) * a * (1.0 - f)).clamp(0.0, 1.0),
        arousal: a,
        fear: f,
        fatigue: fa,
        mood: m,
        attention: st.attention,
        startle: b.startle,
        standoff: 0.15,
        ..MotorIntent::default()
    };
    let focus_pos = b.focus.map(|p| p.pos);
    let mut distance = 1.0;
    let mut radius = 1.0;

    match b.kind {
        IntentKind::Idle => match focus_pos {
            Some(_) => mi.attention = st.attention * 0.7,
            None => {
                mi.attention = 0.3;
                if let Some(g) = drift_gaze(st, ctx, out) {
                    mi.focus = Some(g);
                } else {
                    mi.attention = 0.0;
                }
            }
        },
        IntentKind::Observe => mi.attention = st.attention.max(0.85),
        IntentKind::Approach => {
            mi.speed = (0.45 + 0.2 * pers.energy) * (1.0 - 0.7 * f);
            mi.standoff = 0.45;
            mi.attention = st.attention.max(0.7);
        }
        IntentKind::Investigate => {
            mi.speed = 0.25 * (1.0 - 0.5 * f);
            mi.standoff = 0.22;
            mi.attention = 1.0;
        }
        IntentKind::Retreat => {
            mi.speed = 0.35 + 0.35 * f;
            mi.face_focus = true;
            mi.attention = st.attention.max(0.8);
            distance = 0.9;
        }
        IntentKind::Flee => {
            mi.speed = (0.85 + 0.15 * a).min(1.0);
            distance = 2.0;
        }
        IntentKind::Rest => mi.attention = 0.1,
        IntentKind::Backflip => {
            mi.attention = 0.0;
            mi.tail_wag = mi.tail_wag.max(0.7);
        }
        IntentKind::Wander => {
            mi.speed = 0.3 + 0.3 * pers.energy;
            mi.attention = st.attention * 0.4;
            radius = 1.0;
        }
        // Travel is only ever set by a drive, which supplies the pace and the target.
        IntentKind::Travel => mi.attention = st.attention * 0.5,
    }

    // Overrides from the policy's params.
    if let Some(v) = ov.speed {
        mi.speed = v;
    }
    if let Some(v) = ov.standoff {
        mi.standoff = v;
    }
    if let Some(v) = ov.crouch {
        mi.crouch = v;
    }
    if let Some(v) = ov.lean {
        mi.lean = v;
    }
    if let Some(v) = ov.head_height {
        mi.head_height = v;
    }
    if let Some(v) = ov.ears {
        mi.ears = v;
    }
    if let Some(v) = ov.tail {
        mi.tail = v;
    }
    if let Some(v) = ov.tail_wag {
        mi.tail_wag = v;
    }
    if let Some(v) = ov.attention {
        mi.attention = v;
    }
    if let Some(v) = ov.distance {
        distance = v.max(0.0);
    }
    if let Some(v) = ov.radius {
        radius = v.max(0.0);
    }

    // Targets.
    let ground = |p: Vec3| Vec3::new(p.x, body.pos.y, p.z);
    match b.kind {
        IntentKind::Observe | IntentKind::Approach | IntentKind::Investigate | IntentKind::Retreat | IntentKind::Flee => {
            if let Some(p) = b.focus {
                mi.focus = Some(p.pos);
                mi.focus_id = Some(p.id.clone());
            }
        }
        _ => {}
    }
    match b.kind {
        IntentKind::Approach | IntentKind::Investigate => mi.move_target = focus_pos.map(ground),
        IntentKind::Retreat | IntentKind::Flee => {
            let dir = away_dir(body.pos, focus_pos, body.head_dir);
            mi.move_target = Some(body.pos + dir * distance);
        }
        IntentKind::Wander => {
            let origin = *st.wander_origin.get_or_insert(body.pos);
            st.wander_time += ctx.dt;
            if st.wander_target.is_none() || body.arrived || st.wander_time >= 8.0 {
                let angle = st.rng.range(0.0, std::f32::consts::TAU);
                let r = radius * st.rng.f32().sqrt();
                st.wander_target = Some(Vec3::new(origin.x + angle.sin() * r, body.pos.y, origin.z + angle.cos() * r));
                st.wander_time = 0.0;
            }
            mi.move_target = st.wander_target;
        }
        _ => {}
    }
    if mi.move_target.is_none() {
        mi.speed = 0.0;
    }
    mi.speed = mi.speed.clamp(0.0, 1.0);
    mi.standoff = mi.standoff.max(0.0);
    mi.crouch = mi.crouch.clamp(0.0, 1.0);
    mi.lean = mi.lean.clamp(-1.0, 1.0);
    mi.head_height = mi.head_height.clamp(-1.0, 1.0);
    mi.ears = mi.ears.clamp(-1.0, 1.0);
    mi.tail = mi.tail.clamp(-1.0, 1.0);
    mi.tail_wag = mi.tail_wag.clamp(0.0, 1.0);
    mi.attention = mi.attention.clamp(0.0, 1.0);
    mi
}
