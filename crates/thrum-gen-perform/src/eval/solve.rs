//! The pose solve (docs/motion-evaluation.md section 6): the kinematic pose of the control
//! state, then goals in fixed phases (body, limbs, aims), followers, limits and contacts.

use crate::compiled::CompiledPerformance;
use crate::eval::constraints::partial_dir;
use crate::eval::contacts;
use crate::eval::style::{limit_bone, LimitsAt};
use crate::eval::EvalCtx;
use crate::types::{
    ActiveGoal, BoneId, ControlFrame, EffectorId, Frame, GoalKind, GoalParams, GoalSubject, LeadPart, NoteCode, OriginId, SolveNote, SolvePhase,
};
use crate::util::{fk, v3, Rigid};
use glam::{Quat, Vec3};
use thrum_gen_core::Pose;
use thrum_gen_rig::{center_of_mass, DenseState, Goal, LimitMode, SolveNote as RigNote, SolveOptions};

fn note(code: NoteCode, origin: Option<OriginId>, bone: Option<BoneId>, effector: Option<EffectorId>, wanted: f32, got: f32) -> SolveNote {
    SolveNote { code, origin, bone, other: None, effector, wanted, got }
}

/// Model-space position of an effector's contact point, or a chain's tip.
pub(crate) fn effector_model(cp: &CompiledPerformance, pose: &Pose, eff: usize) -> Option<Vec3> {
    let name = cp.effectors.get(eff)?;
    let lm = if cp.art.landmarks.contains_key(name) { name.clone() } else { format!("{name}.tip") };
    thrum_gen_rig::landmark_position(&cp.art, &cp.rig, pose, &lm).map(Vec3::from_array)
}

fn channel(cp: &CompiledPerformance, name: &str) -> Option<usize> {
    cp.table.index(name).map(|i| i as usize)
}

/// Solve a control frame with the given evaluation context.
pub(crate) fn solve_ctx(cp: &CompiledPerformance, cf: &ControlFrame, extra: &[ActiveGoal], ctx: &EvalCtx) -> Frame {
    let mut out = Frame::default();
    solve_ctx_into(&mut out, cp, cf, extra, ctx);
    out
}

/// Solve a control frame into `out`, reusing its channel and note buffers.
pub(crate) fn solve_ctx_into(out: &mut Frame, cp: &CompiledPerformance, cf: &ControlFrame, extra: &[ActiveGoal], ctx: &EvalCtx) {
    let t = cf.time;
    let r = Rigid::of(&cf.root);
    let limits = LimitsAt::at(cp, t);
    let lim = |ch: &str| limits.mode(cp, ch);
    let mut goals: Vec<&ActiveGoal> = cf.goals.iter().chain(extra.iter()).filter(|g| g.weight > 0.0).collect();
    goals.sort_by(|a, b| a.phase.cmp(&b.phase).then(a.priority.cmp(&b.priority)).then(a.origin.cmp(&b.origin)));
    let mut notes: Vec<SolveNote> = std::mem::take(&mut out.notes);
    notes.clear();
    let mut d = std::mem::take(&mut out.channels);
    d.clear();
    d.extend_from_slice(&cf.values);

    // (a) body.
    body_phase(cp, &r, &mut d, &goals, &lim);
    rest_phase(cp, &r, &mut d, &goals, &lim);
    fold_guard(cp, &r, &mut d, &goals, &lim, &mut notes);

    // Soft self-collision correction on free redundancy only (docs/motion-evaluation.md 6.7).
    let collide = if ctx.collide { cp.collide.as_deref() } else { None };
    if let Some(c) = collide {
        c.apply(t, &mut d);
    }

    // Kinematic pose.
    let ds = DenseState(d);
    let opts = SolveOptions { limits: &lim, goals: &[] };
    let solved0 = cp.solve_dense(&ds, &opts);

    // (b) limbs.
    let mut rig_goals: Vec<Goal> = Vec::new();
    let mut goal_origins: Vec<(String, OriginId)> = Vec::new();
    for g in goals.iter().filter(|g| g.phase == SolvePhase::Limbs) {
        let GoalSubject::Effector { id } = &g.subject else { continue };
        let Some(control) = cp.effectors.get(id.index()) else { continue };
        let world = v3(g.target);
        let mut model = r.inv_point(world);
        if let GoalParams::Release { offset } | GoalParams::Resting { release: Some(offset) } = &g.params {
            if let Some(u) = effector_model(cp, &solved0.pose, id.index()) {
                model = u + r.inv_dir(v3(*offset));
            }
        }
        rig_goals.push(Goal { effector: control.clone(), position: model.to_array(), pitch: None, weight: g.weight });
        goal_origins.push((control.clone(), g.origin));
    }
    // The targets the limb solve aims at: the unconstrained position blended with the goals
    // by their normalised weights.
    let mut aimed: Vec<(u32, Vec3)> = Vec::new();
    for g in goals.iter().filter(|g| g.phase == SolvePhase::Limbs) {
        let GoalSubject::Effector { id } = &g.subject else { continue };
        if aimed.iter().any(|(e, _)| *e == id.0) {
            continue;
        }
        let Some(u) = effector_model(cp, &solved0.pose, id.index()) else { continue };
        let control = &cp.effectors[id.index()];
        let mine: Vec<&Goal> = rig_goals.iter().filter(|rg| &rg.effector == control).collect();
        let raw: f32 = mine.iter().map(|rg| rg.weight.max(0.0)).sum();
        let norm = raw.max(1.0);
        let mut p = u * (1.0 - raw / norm);
        for rg in &mine {
            p += v3(rg.position) * (rg.weight.max(0.0) / norm);
        }
        aimed.push((id.0, r.point(p)));
    }
    let (mut pose, rig_notes) = if rig_goals.is_empty() {
        (solved0.pose, solved0.notes)
    } else {
        let opts = SolveOptions { limits: &lim, goals: &rig_goals };
        let mut s = cp.solve_dense(&ds, &opts);
        // The limb solve works on bind lengths; a scaled parent (body squash, chain stretch)
        // lengthens the limb it carries, so the contact misses its target by a nearly constant
        // offset. Shift the goals of fully constrained effectors by what they missed and solve
        // again (twice at most) so a planted foot lands on its plant point.
        for _ in 0..2 {
            let mut moved = false;
            for (e, target) in &aimed {
                let control = &cp.effectors[*e as usize];
                let raw: f32 = rig_goals.iter().filter(|g| &g.effector == control).map(|g| g.weight.max(0.0)).sum();
                if raw < 0.999 {
                    continue;
                }
                let Some(got) = effector_model(cp, &s.pose, *e as usize) else { continue };
                let miss = r.inv_point(*target) - got;
                let m = miss.length();
                if m > 5e-4 && m < 0.1 * cp.art.reference_length.max(1e-3) {
                    for g in rig_goals.iter_mut().filter(|g| &g.effector == control) {
                        g.position = (v3(g.position) + miss).to_array();
                    }
                    moved = true;
                }
            }
            if !moved {
                break;
            }
            let opts = SolveOptions { limits: &lim, goals: &rig_goals };
            s = cp.solve_dense(&ds, &opts);
        }
        (s.pose, s.notes)
    };
    let d = ds.0;
    let origin_of = |eff: &str| goal_origins.iter().find(|(c, _)| c == eff).map(|(_, o)| *o);
    for n in rig_notes {
        match n {
            RigNote::Clamp(c) => {
                let bone = match c.channel.strip_prefix("joint:") {
                    Some(rest) => cp.bone_id(rest.rsplit_once(':').map_or(rest, |(b, _)| b)),
                    None if c.channel.starts_with("body:") => cp.bone_id(&cp.art.body.bone),
                    None => None,
                };
                notes.push(note(NoteCode::LimitClamp, None, bone, None, c.wanted, c.got));
            }
            RigNote::Unreachable(u) => {
                notes.push(note(NoteCode::ReachUnreachable, origin_of(&u.effector), None, cp.effector_id(&u.effector), 0.0, u.distance_short));
            }
            RigNote::Conflict(c) => {
                notes.push(note(NoteCode::ConstraintConflict, origin_of(&c.effector), None, cp.effector_id(&c.effector), 1.0, c.weight));
            }
            RigNote::Unbound(_) => {}
        }
    }

    // (c) aims.
    let mut touched: Vec<usize> = Vec::new();
    for g in goals.iter().filter(|g| g.phase == SolvePhase::Aims) {
        let w = g.weight;
        match g.kind {
            GoalKind::LookAt => look_at(cp, &r, &mut pose, g, &mut touched),
            GoalKind::Aim => {
                if let GoalParams::Aim { bones, axis } = &g.params {
                    let bones: Vec<usize> = bones.iter().map(|b| b.index()).filter(|&b| b < cp.rig.bones.len()).collect();
                    aim_bones(cp, &mut pose, &bones, v3(*axis), r.inv_point(v3(g.target)), w);
                    touched.extend(bones);
                }
            }
            GoalKind::Level => {
                if let GoalParams::Level { bones, axes, rotation: Some(q0), .. } = &g.params {
                    if let Some(b) = bones.last().map(|b| b.index()).filter(|&b| b < cp.rig.bones.len()) {
                        level_bone(cp, &r, &mut pose, b, glam::Quat::from_array(*q0).normalize(), *axes, w);
                        touched.push(b);
                    }
                }
            }
            _ => {}
        }
    }

    // (d) followers.
    if ctx.followers && !cf.followers.is_empty() && !cp.followers.dynamics.is_empty() {
        let positions: Vec<Vec3> = cf.followers.iter().map(|f| v3(f.position)).collect();
        let mut weights = Vec::with_capacity(cp.followers.dynamics.len());
        let mut i = 0;
        for dy in &cp.followers.dynamics {
            weights.push(cf.followers.get(i).map_or(0.0, |f| f.weight));
            i += dy.bones.len();
        }
        if positions.len() == cp.followers.bone_count() && weights.iter().any(|w| *w != 0.0) {
            touched.extend(crate::dynamics::apply_followers(&cp.rig, &cp.followers, &r, &mut pose, &positions, &weights));
        }
    }
    touched.sort_unstable();
    touched.dedup();
    for b in touched {
        let mode = limits.bone(b);
        if let Some((wanted, got)) = limit_bone(cp, &mut pose, b, mode) {
            notes.push(note(NoteCode::LimitClamp, None, Some(BoneId(b as u32)), None, wanted, got));
        }
    }

    let contacts = if ctx.contacts { contacts::contacts(cp, cf, &pose, &goals, &aimed, ctx) } else { Vec::new() };
    for c in &contacts {
        if c.state != crate::types::ContactPhase::Planted {
            continue;
        }
        let tolerance = goals
            .iter()
            .filter(|g| matches!(g.kind, GoalKind::Plant | GoalKind::Stance) && g.subject == GoalSubject::Effector { id: c.effector })
            .max_by(|a, b| a.weight.total_cmp(&b.weight))
            .map_or(f32::INFINITY, |g| if g.tolerance > 0.0 { g.tolerance } else { 0.004 });
        let unreachable = notes.iter().any(|n| n.code == NoteCode::ReachUnreachable && n.effector == Some(c.effector));
        if c.error > tolerance && !unreachable {
            notes.push(note(NoteCode::LimitVsPlant, c.constraint, None, Some(c.effector), tolerance, c.error));
        }
    }
    out.time = t;
    out.root = cf.root;
    out.pose = pose;
    out.channels = d;
    out.contacts = contacts;
    out.notes = notes;
    if collide.is_some() && ctx.contacts {
        let extra = crate::collide::notes(cp, out);
        out.notes.extend(extra);
    }
}

/// Rests: each patch's lowest point is brought onto the ground under it (and, when held, its
/// centre to its held horizontal place) by translating the body, three fixed passes, several
/// rests together in the weighted least-squares sense. Runs on the composed control state, after
/// every additive layer.
fn rest_phase(cp: &CompiledPerformance, r: &Rigid, d: &mut [f32], goals: &[&ActiveGoal], lim: &dyn Fn(&str) -> LimitMode) {
    let rests: Vec<&&ActiveGoal> = goals.iter().filter(|g| g.kind == GoalKind::Rest && matches!(g.params, GoalParams::Rest { .. })).collect();
    if rests.is_empty() {
        return;
    }
    let mv = [channel(cp, "body:move.x"), channel(cp, "body:move.y"), channel(cp, "body:move.z")];
    let l = cp.art.reference_length.max(1e-6);
    for _ in 0..REST_PASSES {
        let opts = SolveOptions { limits: lim, goals: &[] };
        let pose = cp.solve_dense(&DenseState(d.to_vec()), &opts).pose;
        let mats = thrum_gen_rig::world_matrices(&cp.rig, &pose);
        let mut acc = Vec3::ZERO;
        let mut total = 0.0f32;
        for g in &rests {
            let GoalParams::Rest { bone, local, radius, hold } = &g.params else { continue };
            let Some(m) = mats.get(bone.index()) else { continue };
            let centre = r.point(glam::Mat4::from_cols_array(m).transform_point3(v3(*local)));
            let ground = cp.scene.height(centre.x, centre.z);
            let mut want = Vec3::new(0.0, ground - (centre.y - radius), 0.0);
            if let Some(h) = hold {
                want.x = h[0] - centre.x;
                want.z = h[2] - centre.z;
            }
            let w = g.weight.clamp(0.0, 1.0);
            acc += want * w;
            total += w;
        }
        if total <= 0.0 {
            return;
        }
        let delta = r.inv_dir(acc / total.max(1.0)) / l;
        for (k, c) in mv.iter().enumerate() {
            if let Some(c) = c {
                d[*c] += delta[k];
            }
        }
    }
}

/// Passes of the rest solve.
const REST_PASSES: usize = 3;

/// A planted support cannot fold below its minimum reach, so the body may not come closer to a
/// plant point than that: the body is raised just enough (`solve.limit_vs_plant` notes it), and
/// a planted foot never goes through the ground.
fn fold_guard(cp: &CompiledPerformance, r: &Rigid, d: &mut [f32], goals: &[&ActiveGoal], lim: &dyn Fn(&str) -> LimitMode, notes: &mut Vec<SolveNote>) {
    let planted: Vec<&&ActiveGoal> =
        goals.iter().filter(|g| matches!(g.kind, GoalKind::Plant | GoalKind::Stance) && g.weight >= crate::util::STANCE_WEIGHT_MIN).collect();
    let Some(my) = channel(cp, "body:move.y") else { return };
    if planted.is_empty() {
        return;
    }
    let l = cp.art.reference_length.max(1e-6);
    let opts = SolveOptions { limits: lim, goals: &[] };
    let pose = cp.solve_dense(&DenseState(d.to_vec()), &opts).pose;
    let (origins, _) = crate::util::fk(&cp.rig, &pose);
    let mut raise = 0.0f32;
    let mut worst: Option<(EffectorId, OriginId, f32)> = None;
    for g in planted {
        let GoalSubject::Effector { id } = g.subject else { continue };
        let name = &cp.effectors[id.index()];
        let Some(sup) = cp.art.support(name) else { continue };
        let Some(hip) = cp.art.control(name).and_then(|c| c.bones.first()).and_then(|b| cp.bone_index.get(b)) else { continue };
        let hip = origins[*hip as usize];
        let p = r.inv_point(v3(g.target));
        let rmin = sup.reach_min * 1.02;
        let h = (hip.x - p.x).hypot(hip.z - p.z);
        let v = hip.y - p.y;
        if h < rmin && h * h + v * v < rmin * rmin {
            let dy = (rmin * rmin - h * h).sqrt() - v;
            if dy > raise {
                raise = dy;
                worst = Some((id, g.origin, (h * h + v * v).sqrt()));
            }
        }
    }
    if raise > 0.0 {
        d[my] += raise / l;
        if let Some((e, o, got)) = worst {
            notes.push(note(NoteCode::LimitVsPlant, Some(o), None, Some(e), got + raise, got));
        }
    }
}

/// Phase (a): `keep` and `level` on the body, then `balance` (two fixed iterations).
fn body_phase(cp: &CompiledPerformance, r: &Rigid, d: &mut Vec<f32>, goals: &[&ActiveGoal], lim: &dyn Fn(&str) -> LimitMode) {
    let l = cp.art.reference_length.max(1e-6);
    let body_goals: Vec<&&ActiveGoal> = goals.iter().filter(|g| g.phase == SolvePhase::Body).collect();
    if body_goals.is_empty() {
        return;
    }
    let mv = [channel(cp, "body:move.x"), channel(cp, "body:move.y"), channel(cp, "body:move.z")];
    let kin = |d: &Vec<f32>| {
        let opts = SolveOptions { limits: lim, goals: &[] };
        cp.solve_dense(&DenseState(d.clone()), &opts).pose
    };
    for g in &body_goals {
        let w = g.weight.min(1.0);
        match g.kind {
            GoalKind::Keep => {
                let pose = kin(d);
                let Some(cur) = thrum_gen_rig::landmark_position(&cp.art, &cp.rig, &pose, "body").map(Vec3::from_array) else { continue };
                let delta = (r.inv_point(v3(g.target)) - cur) * w / l;
                for (k, c) in mv.iter().enumerate() {
                    if let Some(c) = c {
                        d[*c] += delta[k];
                    }
                }
            }
            GoalKind::Level => {
                let GoalParams::Level { axes, body_angles: Some(a0), .. } = &g.params else { continue };
                let heading = cp.root_channels[2].map_or(0.0, |i| d[i as usize]);
                let names = ["body:yaw", "body:pitch", "body:roll"];
                let axis_on = [axes[1], axes[0], axes[2]];
                for k in 0..3 {
                    if !axis_on[k] {
                        continue;
                    }
                    if let Some(i) = channel(cp, names[k]) {
                        let cur = if k == 0 { heading + d[i] } else { d[i] };
                        d[i] += w * (a0[k] - cur);
                    }
                }
            }
            _ => {}
        }
    }
    let Some(balance) = body_goals.iter().find(|g| g.kind == GoalKind::Balance) else { return };
    let margin = match balance.params {
        GoalParams::Balance { margin } => margin,
        _ => 0.0,
    };
    let supports: Vec<(Vec3, f32)> = goals
        .iter()
        .filter(|g| matches!(g.kind, GoalKind::Plant | GoalKind::Stance) && !matches!(g.params, GoalParams::Resting { .. }))
        .map(|g| (v3(g.target), g.weight.clamp(0.0, 1.0)))
        .collect();
    let total: f32 = supports.iter().map(|s| s.1).sum();
    if total <= 0.0 {
        return;
    }
    let m = supports.iter().fold(Vec3::ZERO, |a, s| a + s.0 * s.1) / total;
    let pts: Vec<(f32, f32)> = supports
        .iter()
        .map(|(p, w)| {
            let q = m * (1.0 - w) + *p * *w;
            (q.x, q.z)
        })
        .collect();
    let w = balance.weight.min(1.0);
    for _ in 0..2 {
        let pose = kin(d);
        let Some(com) = center_of_mass(&cp.art, &cp.rig, &pose) else { return };
        let com = r.point(Vec3::from_array(com));
        let (cx, cz) = closest_in_region(&pts, margin * l, (com.x, com.z));
        let delta = r.inv_dir(Vec3::new(cx - com.x, 0.0, cz - com.z)) * w / l;
        if delta == Vec3::ZERO {
            break;
        }
        if let Some(c) = mv[0] {
            d[c] += delta.x;
        }
        if let Some(c) = mv[2] {
            d[c] += delta.z;
        }
    }
}

fn cross(o: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0)
}

/// Convex hull, counter-clockwise (Andrew's monotone chain).
fn hull(points: &[(f32, f32)]) -> Vec<(f32, f32)> {
    let mut p = points.to_vec();
    p.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    p.dedup();
    if p.len() < 3 {
        return p;
    }
    let mut lower: Vec<(f32, f32)> = Vec::new();
    for &q in &p {
        while lower.len() >= 2 && cross(lower[lower.len() - 2], lower[lower.len() - 1], q) <= 0.0 {
            lower.pop();
        }
        lower.push(q);
    }
    let mut upper: Vec<(f32, f32)> = Vec::new();
    for &q in p.iter().rev() {
        while upper.len() >= 2 && cross(upper[upper.len() - 2], upper[upper.len() - 1], q) <= 0.0 {
            upper.pop();
        }
        upper.push(q);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}

fn closest_on_segment(a: (f32, f32), b: (f32, f32), q: (f32, f32)) -> (f32, f32) {
    let (dx, dz) = (b.0 - a.0, b.1 - a.1);
    let len2 = dx * dx + dz * dz;
    if len2 <= 0.0 {
        return a;
    }
    let s = (((q.0 - a.0) * dx + (q.1 - a.1) * dz) / len2).clamp(0.0, 1.0);
    (a.0 + dx * s, a.1 + dz * s)
}

/// The point of the support region (the hull shrunk by `margin`) closest to `q`; `q` itself
/// when it lies inside.
pub(crate) fn closest_in_region(points: &[(f32, f32)], margin: f32, q: (f32, f32)) -> (f32, f32) {
    let mut h = hull(points);
    match h.len() {
        0 => return q,
        1 => return h[0],
        2 => return closest_on_segment(h[0], h[1], q),
        _ => {}
    }
    if margin > 0.0 {
        let n = h.len();
        let lines: Vec<((f32, f32), (f32, f32))> = (0..n)
            .map(|i| {
                let (a, b) = (h[i], h[(i + 1) % n]);
                let (dx, dz) = (b.0 - a.0, b.1 - a.1);
                let len = (dx * dx + dz * dz).sqrt().max(1e-9);
                let (nx, nz) = (-dz / len * margin, dx / len * margin);
                ((a.0 + nx, a.1 + nz), (dx, dz))
            })
            .collect();
        let mut shrunk = Vec::with_capacity(n);
        for i in 0..n {
            let (p1, d1) = lines[(i + n - 1) % n];
            let (p2, d2) = lines[i];
            let den = d1.0 * d2.1 - d1.1 * d2.0;
            if den.abs() < 1e-12 {
                shrunk.push(p2);
                continue;
            }
            let s = ((p2.0 - p1.0) * d2.1 - (p2.1 - p1.1) * d2.0) / den;
            shrunk.push((p1.0 + d1.0 * s, p1.1 + d1.1 * s));
        }
        let area: f32 = (0..n).map(|i| cross((0.0, 0.0), shrunk[i], shrunk[(i + 1) % n])).sum();
        if area <= 0.0 {
            let c = h.iter().fold((0.0, 0.0), |a, p| (a.0 + p.0, a.1 + p.1));
            return (c.0 / n as f32, c.1 / n as f32);
        }
        h = shrunk;
    }
    let n = h.len();
    if (0..n).all(|i| cross(h[i], h[(i + 1) % n], q) >= 0.0) {
        return q;
    }
    let mut best = h[0];
    let mut bd = f32::INFINITY;
    for i in 0..n {
        let p = closest_on_segment(h[i], h[(i + 1) % n], q);
        let dd = (p.0 - q.0).powi(2) + (p.1 - q.1).powi(2);
        if dd < bd {
            bd = dd;
            best = p;
        }
    }
    best
}

/// Bone indices of the neck chains, the head and the eyes.
pub(crate) fn look_bones(cp: &CompiledPerformance) -> (Vec<usize>, Vec<usize>, Vec<usize>) {
    let trunk = cp.art.trunk().map(str::to_string);
    let idx = |b: &String| cp.bone_index.get(b).map(|&i| i as usize);
    let necks: Vec<usize> = cp
        .art
        .group("spine")
        .iter()
        .filter(|id| Some(id.as_str()) != trunk.as_deref())
        .filter_map(|id| cp.art.chain(id))
        .flat_map(|c| c.joints.iter().filter_map(idx))
        .collect();
    let head: Vec<usize> = cp.art.head().map(|c| c.bones.iter().filter_map(idx).collect()).unwrap_or_default();
    let eyes: Vec<usize> = cp.art.control("gaze").map(|c| c.bones.iter().filter_map(idx).collect()).unwrap_or_default();
    (necks, head, eyes)
}

/// The gaze of a pose in model space: origin and direction of the eyes (their mean) when the
/// body has eyes and `eyes` is set, else of the head bone.
pub(crate) fn gaze(cp: &CompiledPerformance, pose: &Pose, eyes: bool) -> Option<(Vec3, Vec3)> {
    let (_, head, eye) = look_bones(cp);
    let (mats, rots) = fk(&cp.rig, pose);
    let bones = if eyes && !eye.is_empty() { eye } else { head.last().map(|&b| vec![b]).unwrap_or_default() };
    if bones.is_empty() {
        return None;
    }
    let o = bones.iter().fold(Vec3::ZERO, |a, &b| a + mats[b]) / bones.len() as f32;
    let dir = bones.iter().fold(Vec3::ZERO, |a, &b| a + rots[b] * Vec3::Y).try_normalize()?;
    Some((o, dir))
}

/// Aim the axis of the last bone of a chain at a model-space point, by the weight `w`.
fn aim_toward(cp: &CompiledPerformance, pose: &mut Pose, chain: &[usize], shares: &[f32], axis: Vec3, target: Vec3, w: f32) {
    let Some(&tip) = chain.last() else { return };
    let (mats, rots) = fk(&cp.rig, pose);
    let origin = mats[tip];
    let cur = rots[tip] * axis;
    let Some(want) = (target - origin).try_normalize() else { return };
    let Some(cur) = cur.try_normalize() else { return };
    let desired = partial_dir(cur, want, w);
    let dist = (target - origin).length().max(1e-3);
    thrum_gen_rig::ik::aim(&cp.rig, pose, chain, shares, axis.to_array(), (origin + desired * dist).to_array());
}

fn aim_bones(cp: &CompiledPerformance, pose: &mut Pose, bones: &[usize], axis: Vec3, target: Vec3, w: f32) {
    if bones.is_empty() {
        return;
    }
    let shares = vec![1.0 / bones.len() as f32; bones.len()];
    aim_toward(cp, pose, bones, &shares, axis, target, w);
}

/// `look_at`: the neck by `1 - head_share` of the turn, the head the rest, then the eyes,
/// each part acting on the target and root as they were its lead time ago with the
/// constraint's fade at that time.
fn look_at(cp: &CompiledPerformance, r: &Rigid, pose: &mut Pose, g: &ActiveGoal, touched: &mut Vec<usize>) {
    let (necks, head, eyes) = look_bones(cp);
    let whole = || Some(LeadPart { target: g.target, weight_scale: 1.0 });
    let (head_share, use_eyes, neck_part, head_part, eye_part) = match &g.params {
        GoalParams::LookAt { head_share, eyes, neck, head, gaze } => (*head_share, *eyes, neck.clone(), head.clone(), gaze.clone()),
        _ => (0.6, true, whole(), whole(), whole()),
    };
    // The model-space target and weight of a part.
    let part = |p: Option<LeadPart>| p.map(|p| (r.inv_point(v3(p.target)), (g.weight * p.weight_scale).min(1.0))).filter(|(_, w)| *w > 0.0);
    let Some(&head_bone) = head.last() else { return };
    if let Some((target, w)) = part(neck_part) {
        if !necks.is_empty() && head_share < 1.0 {
            let mut chain = necks.clone();
            chain.push(head_bone);
            let k = necks.len() as f32;
            let mut shares = vec![(1.0 - head_share) / k; necks.len()];
            shares.push(0.0);
            aim_toward(cp, pose, &chain, &shares, Vec3::Y, target, w);
            touched.extend(&necks);
        }
    }
    if let Some((target, w)) = part(head_part) {
        aim_toward(cp, pose, &[head_bone], &[1.0], Vec3::Y, target, w);
        touched.push(head_bone);
    }
    if use_eyes {
        if let Some((target, w)) = part(eye_part) {
            for &e in &eyes {
                aim_toward(cp, pose, &[e], &[1.0], Vec3::Y, target, w);
                limit_bone(cp, pose, e, LimitMode::Clamp);
            }
        }
    }
}

/// `level` on a bone outside the body: its world rotation turned back toward `q0` about the
/// selected world axes (swing-twist per axis), by the weight.
fn level_bone(cp: &CompiledPerformance, r: &Rigid, pose: &mut Pose, b: usize, q0: Quat, axes: [bool; 3], w: f32) {
    let (_, rots) = fk(&cp.rig, pose);
    let cur = r.rot * rots[b];
    let delta = (q0 * cur.inverse()).normalize();
    let mut total = Quat::IDENTITY;
    for (k, on) in axes.iter().enumerate() {
        if !on {
            continue;
        }
        let axis = [Vec3::X, Vec3::Y, Vec3::Z][k];
        let p = Vec3::new(delta.x, delta.y, delta.z).dot(axis) * axis;
        let twist = Quat::from_xyzw(p.x, p.y, p.z, delta.w);
        let twist = if twist.length_squared() > 1e-12 { twist.normalize() } else { Quat::IDENTITY };
        total = twist * total;
    }
    let total = Quat::IDENTITY.slerp(total, w.min(1.0));
    let model = (r.rot.inverse() * total * r.rot).normalize();
    let world_model = (model * rots[b]).normalize();
    let parent = cp.rig.bones[b].parent.map_or(Quat::IDENTITY, |p| rots[p as usize]);
    pose.locals[b].rotation = (parent.inverse() * world_model).normalize().to_array();
}
