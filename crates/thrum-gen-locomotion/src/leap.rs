//! Leaps (docs/motion-ir.md section 6.6, docs/motion-evaluation.md section 4.3): a push-off that
//! matches the take-off velocity, a world-space ballistic root with `hang`, per-support release
//! and landing offsets, the tuck in flight, landing places under the landing root on the ground
//! and the landing compression.

use crate::root::resolve_target;
use crate::steps::start_point;
use crate::swing::{effector_tracks, swing_between, Piece, SwingEnd, ToeShape, SWING_PITCH, TOE_AMP};
use crate::types::{
    linear_track, root_to_world, sample_times, smooth, Footfall, GaitSummary, MotionPlan, RootSample, StartState, SupportStart, SupportStartState, G,
};
use std::collections::BTreeMap;
use std::f32::consts::PI;
use thrum_gen_core::{OntogenError, Result, RigData};
use thrum_gen_motion::{Ease, Landing, LeapSource, Placement, Scene, Style, Timeline};
use thrum_gen_rig::{match_controls, Articulation};

/// The shortest push-off, seconds.
pub const MIN_PUSH: f32 = 0.15;
/// Share of each support's airborne span over which the tuck folds in and out.
pub const TUCK_SHARE: f32 = 0.3;
/// Swing height of a staggered release or landing, in `L`.
pub const AIR_LIFT: f32 = 0.05;

/// The inputs of [`plan_leap`]: the same start state, articulation, scene and style as a
/// locomotion request. The start state is the world state at [`leap_start`].
pub struct LeapRequest<'a> {
    pub articulation: &'a Articulation,
    pub rig: &'a RigData,
    pub scene: &'a Scene,
    pub timeline: &'a Timeline,
    pub source: &'a LeapSource,
    pub style: &'a Style,
    pub start: StartState,
}

/// A leap's plan with its derived times.
#[derive(Clone, Debug, PartialEq)]
pub struct LeapPlan {
    pub plan: MotionPlan,
    /// The start of the push-off, seconds.
    pub push_start: f32,
    pub takeoff: f32,
    /// The derived landing time `takeoff + flight`.
    pub landing: f32,
    pub flight: f32,
    /// The span of the automatic `hang_time` exception when `hang != 1`.
    pub hang_exception: Option<(f32, f32)>,
}

fn leap_error(id: &str, message: String) -> OntogenError {
    OntogenError::new("motion.leap", message).subject(id.to_string()).hint("a leap needs apex > 0, hang > 0 and a landing below its apex")
}

/// Per-support values of a `push` or `land` map: the most specific matching pattern wins (most
/// non-wildcard characters, then the lexicographically smaller pattern).
fn per_support(art: &Articulation, map: &BTreeMap<String, f32>) -> BTreeMap<String, f32> {
    let mut entries: Vec<(&String, f32)> = map.iter().map(|(k, v)| (k, if v.is_finite() { v.max(0.0) } else { 0.0 })).collect();
    let spec = |p: &str| p.chars().filter(|c| *c != '*').count();
    entries.sort_by(|a, b| spec(a.0).cmp(&spec(b.0)).then(b.0.cmp(a.0)));
    let mut out = BTreeMap::new();
    for (pattern, v) in entries {
        for id in match_controls(art, pattern) {
            if art.support(&id).is_some() {
                out.insert(id, v);
            }
        }
    }
    out
}

/// The start of a leap's world event: the beginning of its push-off, `takeoff - max(0.15 s,
/// max(push))`.
pub fn leap_start(source: &LeapSource, timeline: &Timeline) -> Result<f32> {
    let t = timeline.seconds(&source.takeoff)?;
    let push = source.push.values().copied().filter(|v| v.is_finite()).fold(0.0f32, f32::max);
    Ok(t - MIN_PUSH.max(push))
}

fn hermite(p0: f32, v0: f32, p1: f32, v1: f32, dur: f32, u: f32) -> f32 {
    let u2 = u * u;
    let u3 = u2 * u;
    (2.0 * u3 - 3.0 * u2 + 1.0) * p0 + (u3 - 2.0 * u2 + u) * dur * v0 + (-2.0 * u3 + 3.0 * u2) * p1 + (u3 - u2) * dur * v1
}

/// Plan a leap (docs/motion-evaluation.md section 4.3).
pub fn plan_leap(req: &LeapRequest) -> Result<LeapPlan> {
    let art = req.articulation;
    let scene = req.scene;
    let src = req.source;
    let l = art.reference_length.max(1e-3);
    if !(src.apex.is_finite() && src.apex > 0.0) {
        return Err(leap_error(&src.id, format!("leap `{}` has apex {}, not above 0", src.id, src.apex)));
    }
    if !(src.hang.is_finite() && src.hang > 0.0) {
        return Err(leap_error(&src.id, format!("leap `{}` has hang {}, not above 0", src.id, src.hang)));
    }
    let t_take = req.timeline.seconds(&src.takeoff)?;
    let push = per_support(art, &src.push);
    let land = per_support(art, &src.land);
    let p_dur = MIN_PUSH.max(push.values().copied().fold(0.0, f32::max));
    let t_start = t_take - p_dur;
    let s = req.start.root.position;
    let h0 = req.start.root.heading_deg.to_radians();
    let vs = req.start.velocity;

    let hang = src.hang;
    let gp = G / (hang * hang);
    let h_up = src.apex * l;
    let t_up = hang * (2.0 * h_up / G).sqrt();
    let v0y = gp * t_up;
    // Take-off and landing points are at root height: the push-off advances the root
    // horizontally by `v0 * P / 2`, and the take-off height is the start's root height.
    let p0y = s[1];
    let (turn, p1xz_of): (f32, Box<dyn Fn(f32) -> [f32; 2]>) = match &src.landing {
        Landing::Displacement { dx, dz, turn_deg } => {
            let d = root_to_world(0.0, 0.0, h0, dx * l, dz * l);
            (turn_deg.to_radians(), Box::new(move |_t| d))
        }
        Landing::Target { target } => {
            let p = resolve_target(target, scene, req.timeline, t_take, art, req.rig, (s, h0))?;
            (0.0, Box::new(move |_t| [p[0], p[2]]))
        }
    };
    // The landing height and the flight time; the horizontal take-off point and velocity.
    let displacement = matches!(src.landing, Landing::Displacement { .. });
    let solve = |t_flight: f32| -> ([f32; 2], [f32; 2], [f32; 2]) {
        if displacement {
            let d = p1xz_of(0.0);
            let v = [d[0] / t_flight, d[1] / t_flight];
            let p0 = [s[0] + v[0] * p_dur / 2.0, s[2] + v[1] * p_dur / 2.0];
            (p0, [p0[0] + d[0], p0[1] + d[1]], v)
        } else {
            let p1 = p1xz_of(0.0);
            let k = p_dur / (2.0 * t_flight);
            let p0 = [(s[0] + k * p1[0]) / (1.0 + k), (s[2] + k * p1[1]) / (1.0 + k)];
            (p0, p1, [(p1[0] - p0[0]) / t_flight, (p1[1] - p0[1]) / t_flight])
        }
    };
    // The landing point depends on the flight time only through the take-off point of a
    // displacement, which does not change its height relation; iterate for the ground height.
    let mut t_flight = 2.0 * t_up;
    let mut geo = solve(t_flight);
    for _ in 0..4 {
        let p1y = scene.height(geo.1[0], geo.1[1]);
        let h_down = h_up + (p0y - p1y);
        if h_down.is_nan() || h_down <= 0.0 {
            return Err(leap_error(&src.id, format!("leap `{}` lands {:.3} m above its apex", src.id, -h_down)));
        }
        t_flight = t_up + hang * (2.0 * h_down / G).sqrt();
        geo = solve(t_flight);
    }
    let (p0xz, p1xz, v0xz) = geo;
    let p1y = scene.height(p1xz[0], p1xz[1]);
    let h_down = h_up + (p0y - p1y);
    if h_down <= 0.0 {
        return Err(leap_error(&src.id, format!("leap `{}` lands above its apex", src.id)));
    }
    let t_flight = t_up + hang * (2.0 * h_down / G).sqrt();
    let t_land = t_take + t_flight;
    let h1 = h0 + turn;

    let weight = req.style.value("weight");
    let depth = src.settle.filter(|v| v.is_finite()).unwrap_or(0.1 * (1.0 + 0.5 * weight)) * l;
    let tc = 0.12 * (1.0 + 0.5 * weight).max(0.1);
    let land_max = land.values().copied().fold(0.0f32, f32::max);
    let end = t_land + land_max.max(3.0 * tc);

    // Root.
    let root_at = |t: f32| -> ([f32; 3], f32) {
        if t <= t_take {
            let u = ((t - t_start) / p_dur).clamp(0.0, 1.0);
            let x = hermite(s[0], vs[0], p0xz[0], v0xz[0], p_dur, u);
            let y = hermite(s[1], 0.0, p0y, v0y, p_dur, u);
            let z = hermite(s[2], vs[1], p0xz[1], v0xz[1], p_dur, u);
            ([x, y, z], h0)
        } else if t <= t_land {
            let tau = t - t_take;
            let p = [p0xz[0] + v0xz[0] * tau, p0y + v0y * tau - 0.5 * gp * tau * tau, p0xz[1] + v0xz[1] * tau];
            (p, h0 + turn * smooth(tau / t_flight))
        } else {
            let tau = t - t_land;
            let comp = if tau <= tc { depth * (PI * tau / (2.0 * tc)).sin() } else { depth * (1.0 - smooth((tau - tc) / (2.0 * tc))) };
            ([p1xz[0], p1y - comp, p1xz[1]], h1)
        }
    };
    let times = sample_times(t_start, end - t_start);
    let mut root: Vec<RootSample> = Vec::with_capacity(times.len());
    let mut arc = 0.0f32;
    for &t in &times {
        let (p, h) = root_at(t);
        let (speed, yaw_rate) = match root.last() {
            Some(q) if t - q.t > 1e-6 => {
                let d = (p[0] - q.position[0]).hypot(p[2] - q.position[2]);
                arc += d;
                (d / (t - q.t), (h - q.heading) / (t - q.t))
            }
            _ => (vs[0].hypot(vs[1]), req.start.yaw_rate),
        };
        root.push(RootSample { t, position: p, heading: h, speed, yaw_rate, arc });
    }

    // Supports: release, flight with the tuck, landing at the rest place under the landing root.
    let mut footfalls = Vec::new();
    let mut tracks = BTreeMap::new();
    let mut end_supports = Vec::new();
    let toe = ToeShape { heel: TOE_AMP, swing: SWING_PITCH };
    for sup in &art.supports {
        let start = start_point(art, scene, &req.start, &sup.effector);
        let release = (t_take - push.get(&sup.effector).copied().unwrap_or(0.0)).max(t_start);
        let touch = t_land + land.get(&sup.effector).copied().unwrap_or(0.0);
        let xz = root_to_world(p1xz[0], p1xz[1], h1, sup.rest[0], sup.rest[2]);
        let place = [xz[0], scene.height(xz[0], xz[1]), xz[1]];
        let n0 = scene.normal(start[0], start[2]);
        let n1 = scene.normal(xz[0], xz[1]);
        footfalls.push(Footfall {
            support: sup.effector.clone(),
            index: 0,
            touch_down: t_start,
            lift_off: release,
            position: start,
            normal: n0,
            pinned: false,
            adjusted: None,
            bearing: true,
        });
        footfalls.push(Footfall {
            support: sup.effector.clone(),
            index: 1,
            touch_down: touch,
            lift_off: end,
            position: place,
            normal: n1,
            pinned: false,
            adjusted: None,
            bearing: true,
        });
        let rest_d = ((sup.rest[0] - sup.attach[0]).powi(2) + (sup.rest[1] - sup.attach[1]).powi(2) + (sup.rest[2] - sup.attach[2]).powi(2)).sqrt();
        let fold = src.tuck.clamp(0.0, 1.0) * (rest_d - sup.reach_min).max(0.0);
        let dir = if rest_d > 1e-6 {
            [(sup.attach[0] - sup.rest[0]) / rest_d, (sup.attach[1] - sup.rest[1]) / rest_d, (sup.attach[2] - sup.rest[2]) / rest_d]
        } else {
            [0.0, 1.0, 0.0]
        };
        // In the air the foot is carried with the root, folded over its own airborne span. A
        // support released before take-off rises from its plant on a swing to where the carried
        // foot is at take-off; one that lands after the root follows a swing from where the
        // carried foot is at landing down to its landing place. Neither goes below the ground.
        let fold_spec = (fold, TUCK_SHARE, dir, release, touch);
        let carried_world = |t: f32| -> [f32; 3] {
            let (p, h) = root_at(t);
            let span = (touch - release).max(1e-6);
            let u = ((t - release) / span).clamp(0.0, 1.0);
            let k = fold * smooth(u / TUCK_SHARE).min(smooth((1.0 - u) / TUCK_SHARE));
            let local = [sup.rest[0] + dir[0] * k, sup.rest[1] + dir[1] * k, sup.rest[2] + dir[2] * k];
            let w = root_to_world(p[0], p[2], h, local[0], local[2]);
            let y = (p[1] + local[1]).max(scene.height(w[0], w[1]));
            [w[0], y, w[1]]
        };
        let lift = AIR_LIFT * l;
        let mut pieces = vec![Piece::Stance { td: t_start, lo: release, position: start, normal: n0, heel: false }];
        if release < t_take - 1e-6 {
            let arc = swing_between(
                SwingEnd { position: start, normal: n0, time: release },
                SwingEnd { position: carried_world(t_take), normal: [0.0, 1.0, 0.0], time: t_take },
                lift,
                &Ease::Smooth {},
                scene,
                l,
            );
            pieces.push(Piece::Swing { arc, pitch: false });
        }
        pieces.push(Piece::Carried { t0: t_take, t1: t_land, offset: [0.0; 3], fold: Some(fold_spec) });
        if touch > t_land + 1e-6 {
            let arc = swing_between(
                SwingEnd { position: carried_world(t_land), normal: [0.0, 1.0, 0.0], time: t_land },
                SwingEnd { position: place, normal: n1, time: touch },
                lift,
                &Ease::Smooth {},
                scene,
                l,
            );
            pieces.push(Piece::Swing { arc, pitch: false });
        }
        pieces.push(Piece::Stance { td: touch, lo: f32::INFINITY, position: place, normal: n1, heel: false });
        tracks.extend(effector_tracks(art, &sup.effector, &pieces, &root, toe, Some(scene)));
        end_supports.push(SupportStart { support: sup.effector.clone(), state: SupportStartState::Planted { position: place } });
    }
    let ts: Vec<f32> = root.iter().map(|r| r.t).collect();
    let col = |f: &dyn Fn(&RootSample) -> f32| root.iter().map(f).collect::<Vec<f32>>();
    tracks.insert("root:x".into(), linear_track(&ts, &col(&|r| r.position[0])));
    tracks.insert("root:y".into(), linear_track(&ts, &col(&|r| r.position[1])));
    tracks.insert("root:z".into(), linear_track(&ts, &col(&|r| r.position[2])));
    tracks.insert("root:heading".into(), linear_track(&ts, &col(&|r| r.heading.to_degrees())));

    let last = root.last().cloned().unwrap_or(RootSample { t: t_start, position: s, heading: h0, speed: 0.0, yaw_rate: 0.0, arc: 0.0 });
    let plan = MotionPlan {
        source: src.id.clone(),
        mechanism: "leap".into(),
        mode: "leap".into(),
        gait: GaitSummary::default(),
        duration: end - t_start,
        distance: last.arc,
        end: last.clone(),
        root,
        footfalls,
        tracks,
        issues: Vec::new(),
        slides: Vec::new(),
        end_state: StartState {
            root: Placement { position: [p1xz[0], p1y, p1xz[1]], heading_deg: h1.to_degrees() },
            velocity: [0.0; 2],
            yaw_rate: 0.0,
            supports: end_supports,
            gait: None,
        },
    };
    Ok(LeapPlan { plan, push_start: t_start, takeoff: t_take, landing: t_land, flight: t_flight, hang_exception: (hang != 1.0).then_some((t_take, t_land)) })
}
