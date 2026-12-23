//! Measuring a physical state (docs/performance-graph.md section 2.1, docs/motion-relationships.md
//! section 2.2): which supports touch and bear load, which rest patches touch the ground, where the
//! body is and how it moves, and whether the centre of mass is over the loaded contacts. Pure
//! functions of one observed frame (and, for rates, the frame before it).

use crate::classify::ClassifyMemory;
use crate::context::RelateContext;
use glam::{EulerRot, Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thrum_gen_core::Transform;
use thrum_gen_graph::SupportState;
use thrum_gen_motion::Placement;
use thrum_gen_perform::measure::{com_margin, contact_loads, support_polygon};
use thrum_gen_perform::Observed;

/// A support touches the ground when its contact point is at most this far above it, in `L`.
pub const SUPPORT_TOUCH_LEN: f32 = 0.03;
/// Load at which a touching support becomes `planted`, and at which it returns to `resting`.
pub const PLANT_LOAD: f32 = 0.04;
pub const UNPLANT_LOAD: f32 = 0.02;

/// Where the root is: its world position and heading about +Y.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct RootFrame {
    pub origin: [f32; 3],
    pub heading_deg: f32,
}

impl RootFrame {
    pub fn identity() -> RootFrame {
        RootFrame { origin: [0.0; 3], heading_deg: 0.0 }
    }
    pub fn of(p: &Placement) -> RootFrame {
        RootFrame { origin: p.position, heading_deg: p.heading_deg }
    }
    pub fn rotation(&self) -> Quat {
        Quat::from_rotation_y(self.heading_deg.to_radians())
    }
    pub fn to_world(&self, p: Vec3) -> Vec3 {
        self.rotation() * p + Vec3::from_array(self.origin)
    }
    pub fn to_model(&self, p: Vec3) -> Vec3 {
        self.rotation().inverse() * (p - Vec3::from_array(self.origin))
    }
    /// The root as a rig transform, for `observe_pose`.
    pub fn transform(&self) -> Transform {
        Transform { translation: self.origin, rotation: self.rotation().to_array(), scale: [1.0; 3] }
    }
}

/// The frame before the one measured, for rates.
#[derive(Clone, Copy)]
pub struct Previous<'a> {
    pub observed: &'a Observed,
    pub root: RootFrame,
    pub dt: f32,
}

/// What a measurement reads: an observed frame, where the root was, optionally the control state
/// (for pose distances) and the frame before (for speed, yaw rate and settling).
#[derive(Clone, Copy)]
pub struct StateView<'a> {
    pub observed: &'a Observed,
    pub root: RootFrame,
    pub control: Option<&'a BTreeMap<String, f32>>,
    pub previous: Option<Previous<'a>>,
}

/// One support as measured.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SupportReading {
    pub support: String,
    pub state: SupportState,
    pub touching: bool,
    /// Not folded below `defaults.fold_ratio`: able to bear load.
    pub capacity: bool,
    pub reach_ratio: f32,
    /// Share of the body weight.
    pub load: f32,
    pub clearance_len: f32,
    /// Where the contact point is from the support's rest place, in the root frame, in `L`.
    pub fore_aft_len: f32,
    pub lateral_len: f32,
}

/// One rest patch of the graph as measured.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RestReading {
    pub id: String,
    /// Patch centre, world.
    pub centre: [f32; 3],
    /// Height of the patch's lowest point over the ground, in `L`.
    pub clearance_len: f32,
    pub touching: bool,
    pub load: f32,
}

/// The measured state (docs/performance-graph.md section 2.1).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Measured {
    /// The `body` landmark over the ground, as a fraction of its bind height.
    pub body_height: f32,
    /// The same height in reference lengths.
    pub body_height_len: f32,
    pub fore_aft_len: f32,
    pub lateral_len: f32,
    /// Positive lowers the front.
    pub pitch_deg: f32,
    pub roll_deg: f32,
    pub supports: Vec<SupportReading>,
    pub rests: Vec<RestReading>,
    /// Root speed, L/s.
    pub speed: f32,
    pub yaw_rate_deg: f32,
    /// The largest landmark speed, L/s.
    pub settling: f32,
    /// Signed distance of the centre of mass inside the polygon of loaded contacts, in `L`.
    pub balance_margin_len: f32,
    /// The control state the measurement was given (non-neutral channels), for pose distances.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub control: BTreeMap<String, f32>,
}

impl Measured {
    pub fn support(&self, id: &str) -> Option<&SupportReading> {
        self.supports.iter().find(|s| s.support == id)
    }
    pub fn rest(&self, id: &str) -> Option<&RestReading> {
        self.rests.iter().find(|r| r.id == id)
    }
}

/// The matrix of a bone in an observation (rotation and origin; bone scale does not enter).
pub fn bone_matrix(observed: &Observed, bone: usize) -> Mat4 {
    match observed.bones.get(bone) {
        Some(b) => Mat4::from_rotation_translation(Quat::from_array(b.rotation).normalize(), Vec3::from_array(b.position)),
        None => Mat4::IDENTITY,
    }
}

/// The centre of a rest patch in an observation, world.
pub fn rest_centre(ctx: &RelateContext, observed: &Observed, rest: &str) -> Option<Vec3> {
    let g = ctx.rests.get(rest)?;
    Some(bone_matrix(observed, g.bone).transform_point3(g.local))
}

/// Body pitch and roll of an observation relative to its bind orientation, degrees (positive pitch
/// lowers the front), in the root frame.
pub fn body_attitude(ctx: &RelateContext, observed: &Observed, root: &RootFrame) -> (f32, f32) {
    let Some(b) = observed.bones.get(ctx.body_bone) else { return (0.0, 0.0) };
    let world = Quat::from_array(b.rotation).normalize();
    let delta = root.rotation().inverse() * world * ctx.body_bind_rot.inverse();
    // R_body = R_z(roll) * R_x(pitch) * R_y(yaw) (docs/articulation.md section 4.2).
    let (roll, pitch, _yaw) = delta.to_euler(EulerRot::ZXY);
    (pitch.to_degrees(), roll.to_degrees())
}

fn wrap_deg(a: f32) -> f32 {
    let mut d = a % 360.0;
    if d > 180.0 {
        d -= 360.0;
    } else if d < -180.0 {
        d += 360.0;
    }
    d
}

/// Measure a state. `memory` supplies the hysteresis of the planted/resting threshold; without it
/// the plain thresholds apply.
pub fn measure_state(ctx: &RelateContext, view: &StateView, memory: Option<&ClassifyMemory>) -> Measured {
    let art = ctx.art;
    let l = ctx.l;
    let obs = view.observed;
    let scene = ctx.scene;
    let fold = ctx.graph.defaults.fold_ratio;

    // Body.
    let body_world = obs
        .landmarks
        .get("body")
        .map(|p| Vec3::from_array(*p))
        .unwrap_or_else(|| obs.bones.get(ctx.body_bone).map(|b| Vec3::from_array(b.position)).unwrap_or(Vec3::ZERO));
    let body_model = view.root.to_model(body_world);
    let ground_under_body = scene.height(body_world.x, body_world.z);
    let body_h = body_world.y - ground_under_body;
    let (pitch_deg, roll_deg) = body_attitude(ctx, obs, &view.root);

    // Contacts.
    let ns = art.supports.len();
    let mut touching = vec![false; ns];
    let mut capacity = vec![false; ns];
    let mut ratio = vec![0.0f32; ns];
    let mut clearance = vec![0.0f32; ns];
    let mut contact_world = vec![Vec3::ZERO; ns];
    for (i, s) in art.supports.iter().enumerate() {
        let Some(o) = obs.supports.iter().find(|o| o.effector == s.effector) else { continue };
        let c = Vec3::from_array(o.contact);
        contact_world[i] = c;
        clearance[i] = c.y - scene.height(c.x, c.z);
        touching[i] = clearance[i] <= SUPPORT_TOUCH_LEN * l;
        ratio[i] = thrum_gen_perform::measure::reach_ratio(o).ratio;
        capacity[i] = ratio[i] >= fold;
    }
    let mut rests: Vec<RestReading> = Vec::new();
    for (id, g) in &ctx.rests {
        let Some(c) = rest_centre(ctx, obs, id) else { continue };
        let clr = c.y - g.radius_len * l - scene.height(c.x, c.z);
        rests.push(RestReading { id: id.clone(), centre: c.to_array(), clearance_len: clr / l, touching: clr <= g.tolerance_len * l, load: 0.0 });
    }

    // Loads: statics over the touching contacts that can carry weight.
    #[derive(Clone, Copy)]
    enum Who {
        Support(usize),
        Rest(usize),
    }
    let mut who: Vec<Who> = Vec::new();
    let mut points: Vec<[f32; 2]> = Vec::new();
    for i in 0..ns {
        if touching[i] && capacity[i] {
            who.push(Who::Support(i));
            points.push([contact_world[i].x, contact_world[i].z]);
        }
    }
    for (j, r) in rests.iter().enumerate() {
        if r.touching {
            who.push(Who::Rest(j));
            points.push([r.centre[0], r.centre[2]]);
        }
    }
    let mut load = vec![0.0f32; ns];
    let mut balance_margin_len = -10.0;
    if let Some(com) = obs.com {
        let c = [com[0], com[2]];
        if !points.is_empty() {
            let w = contact_loads(c, &points);
            for (k, who) in who.iter().enumerate() {
                match who {
                    Who::Support(i) => load[*i] = w.get(k).copied().unwrap_or(0.0),
                    Who::Rest(j) => rests[*j].load = w.get(k).copied().unwrap_or(0.0),
                }
            }
            balance_margin_len = com_margin(c, &support_polygon(&points)) / l;
        }
    } else {
        for (k, who) in who.iter().enumerate() {
            let _ = k;
            if let Who::Support(i) = who {
                load[*i] = 1.0;
            }
        }
    }

    let mut supports = Vec::with_capacity(ns);
    for (i, s) in art.supports.iter().enumerate() {
        let was_planted = memory.is_some_and(|m| m.planted(&s.effector));
        let threshold = if was_planted { UNPLANT_LOAD } else { PLANT_LOAD };
        let state = if !touching[i] {
            SupportState::Free
        } else if capacity[i] && load[i] >= threshold {
            SupportState::Planted
        } else {
            SupportState::Resting
        };
        let m = view.root.to_model(contact_world[i]);
        supports.push(SupportReading {
            support: s.effector.clone(),
            state,
            touching: touching[i],
            capacity: capacity[i],
            reach_ratio: ratio[i],
            load: load[i],
            clearance_len: clearance[i] / l,
            fore_aft_len: (m.z - s.rest[2]) / l,
            lateral_len: (m.x - s.rest[0]) / l,
        });
    }

    // Rates.
    let (mut speed, mut yaw_rate_deg, mut settling) = (0.0, 0.0, 0.0f32);
    if let Some(p) = view.previous.filter(|p| p.dt > 0.0) {
        let before = p.observed.landmarks.get("body").map(|v| Vec3::from_array(*v)).unwrap_or(body_world);
        speed = (body_world.x - before.x).hypot(body_world.z - before.z) / p.dt / l;
        yaw_rate_deg = wrap_deg(view.root.heading_deg - p.root.heading_deg) / p.dt;
        for (name, now) in &obs.landmarks {
            if let Some(then) = p.observed.landmarks.get(name) {
                let d = Vec3::from_array(*now) - Vec3::from_array(*then);
                settling = settling.max(d.length() / p.dt / l);
            }
        }
    }

    let control = view
        .control
        .map(|c| c.iter().filter(|(k, v)| art.channel(k).is_none_or(|(_, comp)| (**v - comp.neutral).abs() > 1e-6)).map(|(k, v)| (k.clone(), *v)).collect())
        .unwrap_or_default();

    Measured {
        body_height: body_h / art.body.height.max(1e-6),
        body_height_len: body_h / l,
        fore_aft_len: (body_model.z - ctx.body_bind.z) / l,
        lateral_len: (body_model.x - ctx.body_bind.x) / l,
        pitch_deg,
        roll_deg,
        supports,
        rests,
        speed,
        yaw_rate_deg,
        settling,
        balance_margin_len,
        control,
    }
}
