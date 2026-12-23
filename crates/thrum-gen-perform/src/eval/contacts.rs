//! Contacts (docs/motion-evaluation.md section 6.2): planted at an effective plant weight of
//! at least `STANCE_WEIGHT_MIN`, slip by central difference over `±SIM_DT / 2`, clearance
//! above the scene ground.

use crate::compiled::CompiledPerformance;
use crate::eval::solve::effector_model;
use crate::eval::EvalCtx;
use crate::types::{ActiveGoal, ContactPhase, ContactState, ControlFrame, EffectorId, GoalKind, GoalSubject};
use crate::util::{v3, Rigid, SIM_DT, STANCE_WEIGHT_MIN};
use glam::Vec3;
use thrum_gen_core::Pose;

pub(crate) fn contacts(
    cp: &CompiledPerformance,
    cf: &ControlFrame,
    pose: &Pose,
    goals: &[&ActiveGoal],
    aimed: &[(u32, Vec3)],
    _ctx: &EvalCtx,
) -> Vec<ContactState> {
    let r = Rigid::of(&cf.root);
    let mut effs: Vec<u32> = cp.supports.clone();
    for g in goals {
        if let (GoalKind::Plant | GoalKind::Stance, GoalSubject::Effector { id }) = (g.kind, &g.subject) {
            if !effs.contains(&id.0) {
                effs.push(id.0);
            }
        }
    }
    let mut out = Vec::with_capacity(effs.len());
    let h = 0.5 * SIM_DT;
    let mut around: Option<Option<(Vec<Vec3>, Vec<Vec3>)>> = None;
    for e in effs {
        let Some(model) = effector_model(cp, pose, e as usize) else { continue };
        let pos = r.point(model);
        let plants: Vec<&&ActiveGoal> =
            goals.iter().filter(|g| matches!(g.kind, GoalKind::Plant | GoalKind::Stance) && g.subject == GoalSubject::Effector { id: EffectorId(e) }).collect();
        let total: f32 = plants.iter().map(|g| g.weight).sum();
        let best = plants.iter().max_by(|a, b| a.weight.total_cmp(&b.weight));
        let planted = total >= STANCE_WEIGHT_MIN;
        let target = best.map(|g| v3(g.target));
        let error = target.map_or(0.0, |p| (pos - p).length());
        let slip = if planted {
            let table = around.get_or_insert_with(|| Some((cp.contact_positions(cf.time - h)?, cp.contact_positions(cf.time + h)?)));
            match (table, cp.contact_effs.iter().position(|&x| x == e)) {
                (Some((a, b)), Some(i)) => (b[i] - a[i]).length() / SIM_DT,
                _ => 0.0,
            }
        } else {
            0.0
        };
        let resting = planted && best.is_some_and(|g| matches!(g.params, crate::types::GoalParams::Resting { .. }));
        let sliding = !planted && cp.slides.iter().any(|s| s.eff == e && s.from < cf.time && cf.time < s.to);
        let state = if planted || sliding {
            ContactPhase::Planted
        } else {
            cp.airborne.iter().find(|a| a.eff == e && a.from < cf.time && cf.time < a.to).map_or(ContactPhase::Free, |a| a.phase)
        };
        out.push(ContactState {
            effector: EffectorId(e),
            state,
            constraint: best.map(|g| g.origin),
            target: target.map(|p| p.to_array()),
            position: pos.to_array(),
            error,
            resting,
            sliding,
            target_error: aimed.iter().find(|(x, _)| *x == e).map_or(0.0, |(_, p)| (pos - *p).length()),
            slip,
            clearance: pos.y - cp.scene.height(pos.x, pos.z),
        });
    }
    out
}
