//! The validators of docs/motion-authoring.md section 3.7. Each produces episodes: one
//! violation of one validator on one subject over one interval, with the worst sample as
//! evidence and the primary responsible element. [`crate::diagnose`] merges episodes into
//! findings, applies exception coverage and recorded attribution, and orders the report.

use crate::balance::{balance, BalanceReport};
use crate::constants::*;
use crate::contact::{ContactReport, ContactStatus};
use crate::context::{channel_range, driving_channels, owning_control, parent_control, Declarations};
use crate::derivative::{derivatives, detect_events, EventKind};
use crate::finding::{Band, Evidence};
use crate::rhythm::twinning;
use crate::sample::{SampleSet, TrailFrame, Watch, Which};
use crate::util::{best_lag, diff1, runs};
use glam::{Quat, Vec3};
use std::collections::BTreeMap;
use thrum_gen_core::{Result, Severity};
use thrum_gen_motion::{ConstraintSpec, Exception, ExceptionKind, MotionOp, Space, Span, TargetRef};
use thrum_gen_perform::{BindingClass, NoteCode};
use thrum_gen_rig::ControlKind;

/// One violation of one validator on one subject over one interval.
#[derive(Clone, Debug, PartialEq)]
pub struct Episode {
    pub validator: String,
    pub severity: Severity,
    pub subject: Vec<String>,
    pub from_s: f32,
    pub to_s: f32,
    pub worst_t: f32,
    pub evidence: Vec<Evidence>,
    /// Primary responsible elements, in order.
    pub primary: Vec<String>,
    /// What happened, for the summary line.
    pub detail: String,
    pub suggest: Vec<MotionOp>,
    /// Whether recorded attribution adds the body channels that moved most.
    pub body_causes: bool,
    /// Whether exceptions may cover it.
    pub coverable: bool,
}

impl Episode {
    fn new(validator: &str, severity: Severity, subject: Vec<String>, from_s: f32, to_s: f32, worst_t: f32) -> Episode {
        Episode {
            validator: validator.to_string(),
            severity,
            subject,
            from_s,
            to_s,
            worst_t,
            evidence: Vec::new(),
            primary: Vec::new(),
            detail: String::new(),
            suggest: Vec::new(),
            body_causes: true,
            coverable: true,
        }
    }
    fn evidence(mut self, metric: &str, value: f32, expected: Band, at_s: f32) -> Episode {
        self.evidence.push(Evidence { metric: metric.to_string(), value, expected, at_s });
        self
    }
    fn primary(mut self, p: Vec<String>) -> Episode {
        for e in p {
            if !e.is_empty() && !self.primary.contains(&e) {
                self.primary.push(e);
            }
        }
        self
    }
    fn detail(mut self, d: String) -> Episode {
        self.detail = d;
        self
    }
    fn suggest(mut self, ops: Vec<MotionOp>) -> Episode {
        self.suggest.extend(ops);
        self
    }
}

/// The pose keys on either side of `t` among those naming one of `channels`, then the key
/// sources writing them.
pub(crate) fn keys_either_side(decl: &Declarations, channels: &[String], t: f32) -> Vec<String> {
    let mut out = Vec::new();
    let (b, a) = decl.keys_around(t, channels);
    for k in [b, a].into_iter().flatten() {
        if !out.contains(&k.id) {
            out.push(k.id.clone());
        }
    }
    for s in &decl.sources {
        if s.kind == "keys" && s.channels.iter().any(|c| channels.contains(c)) && t >= s.from_s - 1e-6 && t <= s.to_s + 1e-6 && !out.contains(&s.id) {
            out.push(s.id.clone());
        }
    }
    out
}

/// Primary suspects for a measure on a subject: the keys either side of the worst sample on
/// the channels that drive it.
fn subject_keys(set: &SampleSet, subject: &str, t: f32) -> Vec<String> {
    let c = set.compiled();
    let channels = driving_channels(c.articulation(), c.rig(), subject);
    keys_either_side(set.declarations(), &channels, t)
}

fn time_ref(set: &SampleSet, t: f32) -> Option<thrum_gen_motion::TimeRef> {
    set.compiled().timeline().to_time_ref(t).ok()
}

fn slug(s: &str) -> String {
    let mut out: String = s.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
    while out.contains("--") {
        out = out.replace("--", "-");
    }
    let out = out.trim_matches('-').to_string();
    if out.chars().next().is_some_and(|c| c.is_ascii_lowercase()) {
        out
    } else {
        format!("x{out}")
    }
}

/// An exception op declaring a span as intended.
pub(crate) fn exception_op(set: &SampleSet, kind: ExceptionKind, subject: &[String], from: f32, to: f32, validator: &str) -> Vec<MotionOp> {
    let (Some(a), Some(b)) = (time_ref(set, from), time_ref(set, to)) else { return Vec::new() };
    let kind_name = serde_json::to_value(kind).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
    let id = slug(&format!("{kind_name}-{}", subject.join("-")));
    vec![MotionOp::AddException {
        exception: Exception {
            id,
            span: Span::new(a, b),
            kind,
            subjects: subject.to_vec(),
            reason: format!("declares the {validator} measured here as intended"),
        },
    }]
}

/// `set_pose_values` setting `channel` back to its neutral on the pose key at or before `t`.
fn neutralise_op(set: &SampleSet, channel: &str, t: f32) -> Vec<MotionOp> {
    let decl = set.declarations();
    let (b, _) = decl.keys_around(t, &[channel.to_string()]);
    let Some(k) = b else { return Vec::new() };
    let neutral = set.compiled().channel_id(channel).map_or(0.0, |id| set.compiled().channel_neutral(id));
    vec![MotionOp::SetPoseValues { source: k.source.clone(), pose: k.id.clone(), values: BTreeMap::from([(channel.to_string(), neutral)]), remove: Vec::new() }]
}

fn constraint_with(set: &SampleSet, id: &str, f: impl FnOnce(&mut thrum_gen_motion::Constraint)) -> Vec<MotionOp> {
    match set.performance().constraints.iter().find(|c| c.id == id) {
        Some(c) => {
            let mut c = c.clone();
            f(&mut c);
            vec![MotionOp::SetConstraint { constraint: c }]
        }
        None => Vec::new(),
    }
}

// ------------------------------------------------------------------ contacts

pub(crate) fn contact_episodes(set: &SampleSet, report: &ContactReport, th: &Thresholds) -> Vec<Episode> {
    let decl = set.declarations();
    let l = set.reference_length();
    let min = th.samples(CONTACT_MIN_SAMPLES);
    let all_t = set.times_of(Which::All);
    let data = set.data(Which::All);
    let mut out = Vec::new();
    for s in &report.supports {
        let eff = &s.effector;
        let subj = vec![eff.clone()];
        let limit_vs_plant = |a: f32, b: f32| {
            data.iter()
                .filter(|d| d.t >= a - 1e-6 && d.t <= b + 1e-6)
                .any(|d| d.frame.notes.iter().any(|n| n.code == NoteCode::LimitVsPlant && n.effector.is_some_and(|e| set.compiled().effector_name(e) == eff)))
        };
        for span in &s.spans {
            let primary = span.intended_by.clone();
            for v in &span.violations {
                match v.kind {
                    ContactStatus::Slides => {
                        let (a, b) = (all_t.partition_point(|&x| x < v.from_s - 1e-6), all_t.partition_point(|&x| x <= v.to_s + 1e-6));
                        let slip_lim = th.get(SLIP_SPEED_MAX);
                        let mut e = Episode::new("contact.slide", Severity::Warning, subj.clone(), v.from_s, v.to_s, v.at_s).primary(primary.clone());
                        let drift_lim = (th.get(SLIP_DRIFT_MAX) * l).max(span.tolerance_m);
                        if v.metric == "drift" {
                            e = e.evidence("slip_drift_l", v.peak / l, Band::max(drift_lim / l), v.at_s);
                        }
                        if let Some(k) = (a..b.max(a + 1).min(all_t.len())).max_by(|&i, &j| s.series.slip[i].total_cmp(&s.series.slip[j])) {
                            if s.series.slip[k] / l > slip_lim {
                                e = e.evidence("slip_speed_l_s", s.series.slip[k] / l, Band::max(slip_lim), all_t[k]);
                            }
                        }
                        if e.evidence.is_empty() {
                            e = e.evidence("slip_drift_l", v.peak / l, Band::max(drift_lim / l), v.at_s);
                        }
                        let mut ops = Vec::new();
                        for id in &primary {
                            if let Some(ci) = decl.constraint(id) {
                                if ci.weight < 1.0 {
                                    ops.extend(constraint_with(set, id, |c| c.weight = 1.0));
                                }
                            }
                        }
                        if let Some(m) = crate::attribution::moved_channels(set, &subj, v.from_s, v.to_s, v.at_s, 1).first() {
                            ops.extend(neutralise_op(set, &m.channel, v.at_s));
                        }
                        let detail = match primary.first().and_then(|id| decl.constraint(id)) {
                            Some(ci) => format!("slides {:.3} L ({} holds at weight {})", v.peak / l, ci.id, ci.weight),
                            None => format!("slides {:.3} L", v.peak / l),
                        };
                        out.push(e.detail(detail).suggest(ops));
                    }
                    ContactStatus::Floats => {
                        let e = Episode::new("contact.float", Severity::Warning, subj.clone(), v.from_s, v.to_s, v.at_s)
                            .primary(primary.clone())
                            .evidence("clearance_l", v.peak / l, Band::max(v.limit / l), v.at_s)
                            .detail(format!("floats {:.3} L above the ground", v.peak / l));
                        let ops = exception_op(set, ExceptionKind::HangTime, &subj, v.from_s, v.to_s, "contact.float");
                        out.push(e.suggest(ops));
                    }
                    ContactStatus::Penetrates => {
                        let mut ops = Vec::new();
                        for id in &primary {
                            if let Some(ci) = decl.constraint(id) {
                                if let ConstraintSpec::Plant { at: thrum_gen_motion::PlantAt::Point { point }, .. } = &ci.spec {
                                    let (x, z) = (point[0], point[2]);
                                    ops.extend(constraint_with(set, id, |c| {
                                        if let ConstraintSpec::Plant { at, .. } = &mut c.spec {
                                            *at = thrum_gen_motion::PlantAt::Ground { x, z };
                                        }
                                    }));
                                }
                            }
                        }
                        ops.extend(exception_op(set, ExceptionKind::Penetrate, &subj, v.from_s, v.to_s, "contact.penetration"));
                        let e = Episode::new("contact.penetration", Severity::Error, subj.clone(), v.from_s, v.to_s, v.at_s)
                            .primary(primary.clone())
                            .primary(subject_keys(set, eff, v.at_s))
                            .evidence("penetration_l", v.peak / l, Band::max(v.limit / l), v.at_s)
                            .detail(format!("is {:.3} L below the ground", v.peak / l));
                        out.push(e.suggest(ops));
                    }
                    ContactStatus::FailsConstraint => {
                        let Some(ci) = primary.iter().find_map(|id| decl.constraint(id)) else { continue };
                        let settle = ci.from_s + ci.blend_in + th.get(CONTACT_SETTLE);
                        let from = v.from_s.max(settle);
                        let n = all_t.iter().filter(|&&x| x >= from - 1e-6 && x <= v.to_s + 1e-6).count();
                        if n < min || ci.effective(v.at_s) < th.get(STANCE_WEIGHT_MIN) {
                            continue;
                        }
                        if limit_vs_plant(from, v.to_s) {
                            continue;
                        }
                        let ops = constraint_with(set, &ci.id, |c| c.blend_in = (c.blend_in + 0.1).min(1.0));
                        let e = Episode::new("contact.lost", Severity::Error, subj.clone(), from, v.to_s, v.at_s)
                            .primary(primary.clone())
                            .evidence("plant_error_l", v.peak / l, Band::max(v.limit / l), v.at_s)
                            .detail(format!("is {:.3} L from the plant of {}", v.peak / l, ci.id));
                        out.push(e.suggest(ops));
                    }
                    ContactStatus::Holds => {}
                }
            }
        }
        // Penetration outside declared stances is reported in the contact report only.
    }
    out
}

// ------------------------------------------------------------------ solver notes

/// Per sample, the worst note value and its origin element.
type NoteTrack = Vec<Option<(f32, String)>>;

pub(crate) fn note_episodes(set: &SampleSet, th: &Thresholds) -> Vec<Episode> {
    let c = set.compiled();
    let art = c.articulation();
    let rig = c.rig();
    let decl = set.declarations();
    let l = set.reference_length();
    let min = th.samples(CONTACT_MIN_SAMPLES);
    let data = set.data(Which::All);
    let t: Vec<f32> = data.iter().map(|d| d.t).collect();
    let n = t.len();
    // (code, key) -> per sample (value, origin element)
    let mut tracks: BTreeMap<(String, String), NoteTrack> = BTreeMap::new();
    for (i, d) in data.iter().enumerate() {
        for note in &d.frame.notes {
            let origin = note.origin.map(|o| c.origin(o).element.clone()).unwrap_or_default();
            let (key, value) = match note.code {
                NoteCode::LimitClamp => {
                    let Some(b) = note.bone else { continue };
                    let bone = &rig.bones[b.index().min(rig.bones.len().saturating_sub(1))];
                    let j = &bone.joint;
                    let range = (0..3).map(|a| j.max_deg[a] - j.min_deg[a]).fold(0.0f32, f32::max).max(1e-6);
                    let rx = j.max_deg[0] - j.min_deg[0];
                    let range = if rx > 1e-6 { rx } else { range };
                    (c.bone_name(b).to_string(), (note.wanted - note.got).abs() / range)
                }
                NoteCode::ReachUnreachable | NoteCode::LimitVsPlant => {
                    let Some(e) = note.effector else { continue };
                    (c.effector_name(e).to_string(), note.got.abs())
                }
                NoteCode::ConstraintConflict => {
                    let Some(e) = note.effector else { continue };
                    (c.effector_name(e).to_string(), note.got)
                }
                // Reported by `contact.self_penetration` (`selfpen.rs`).
                NoteCode::SelfPenetration => continue,
            };
            let slot = tracks.entry((note.code.as_str().to_string(), key)).or_insert_with(|| vec![None; n]);
            if slot[i].as_ref().is_none_or(|(v, _)| value > *v) {
                slot[i] = Some((value, origin));
            }
        }
    }
    let mut out = Vec::new();
    for ((code, key), vals) in &tracks {
        let present: Vec<bool> = vals.iter().map(Option::is_some).collect();
        for (a, b) in runs(&present).into_iter().filter(|(a, b)| b - a + 1 >= min) {
            let k = (a..=b).max_by(|&i, &j| vals[i].as_ref().map_or(0.0, |x| x.0).total_cmp(&vals[j].as_ref().map_or(0.0, |x| x.0))).unwrap_or(a);
            let (value, origin) = vals[k].clone().unwrap_or((0.0, String::new()));
            match code.as_str() {
                "limit.clamp" => {
                    let owner = owning_control(art, key).map(|c| c.id.clone()).unwrap_or_else(|| format!("joint:{key}"));
                    let channels: Vec<String> =
                        art.controls.iter().filter(|c| c.bones.iter().any(|b| b == key)).flat_map(|c| crate::context::control_channels(art, &c.id)).collect();
                    let mode = channels
                        .iter()
                        .map(|ch| decl.limit_mode(ch, t[k]))
                        .find(|m| !matches!(m, thrum_gen_motion::LimitMode::Clamp {}))
                        .unwrap_or(thrum_gen_motion::LimitMode::Clamp {});
                    let (severity, report) = match mode {
                        thrum_gen_motion::LimitMode::Clamp {} => (Severity::Warning, value > th.get(LIMIT_COMPRESSION_MAX)),
                        thrum_gen_motion::LimitMode::Allow { .. } => (Severity::Info, value > 0.0),
                        thrum_gen_motion::LimitMode::Free {} => (Severity::Info, false),
                    };
                    if !report {
                        continue;
                    }
                    let primary = keys_either_side(decl, &channels, t[k]);
                    let mut ops = Vec::new();
                    if let Some(kid) = primary.first().and_then(|id| decl.pose_key(id)) {
                        let ch: Vec<String> = kid.values.keys().filter(|c| channels.contains(c)).cloned().collect();
                        if !ch.is_empty() {
                            ops.push(MotionOp::ScalePose { source: kid.source.clone(), pose: kid.id.clone(), channels: ch, factor: 0.8, about: None });
                        }
                    }
                    ops.extend(exception_op(set, ExceptionKind::BreakLimit, std::slice::from_ref(&owner), t[a], t[b], "limit.exceeded"));
                    out.push(
                        Episode::new("limit.exceeded", severity, vec![owner.clone()], t[a], t[b], t[k])
                            .primary(primary)
                            .evidence("limit_compression", value, Band::max(th.get(LIMIT_COMPRESSION_MAX)), t[k])
                            .detail(format!("is held back by its limit on `{key}` by {:.0}% of its range", value * 100.0))
                            .suggest(ops),
                    );
                }
                "reach.unreachable" => {
                    if value / l <= th.get(UNREACHABLE_SHORTFALL_MIN) {
                        continue;
                    }
                    let weight = decl.constraint(&origin).map_or(1.0, |ci| ci.effective(t[k]));
                    let severity = if weight >= th.get(STANCE_WEIGHT_MIN) { Severity::Error } else { Severity::Warning };
                    let ops = exception_op(set, ExceptionKind::BreakLimit, std::slice::from_ref(key), t[a], t[b], "reach.unreachable");
                    out.push(
                        Episode::new("reach.unreachable", severity, vec![key.clone()], t[a], t[b], t[k])
                            .primary(vec![origin.clone()])
                            .evidence("shortfall_l", value / l, Band::max(th.get(UNREACHABLE_SHORTFALL_MIN)), t[k])
                            .detail(format!("falls {:.3} L short of its goal", value / l))
                            .suggest(ops),
                    );
                }
                "solve.limit_vs_plant" => {
                    let channels: Vec<String> = crate::context::control_channels(art, key);
                    let mut primary = vec![origin.clone()];
                    primary.extend(keys_either_side(decl, &channels, t[k]));
                    out.push(
                        Episode::new("solve.limit_vs_plant", Severity::Warning, vec![key.clone()], t[a], t[b], t[k])
                            .primary(primary)
                            .evidence("plant_error_m", value, Band::max(0.0), t[k])
                            .detail("keeps an error because a joint limit stopped the solve".to_string()),
                    );
                }
                "constraint.conflict" => {
                    let mut e = Episode::new("constraint.conflict", Severity::Warning, vec![key.clone()], t[a], t[b], t[k])
                        .primary(vec![origin.clone()])
                        .evidence("goal_weight", value, Band::max(1.0), t[k])
                        .detail("has goals whose weights sum above 1".to_string());
                    e.body_causes = false;
                    out.push(e);
                }
                _ => {}
            }
        }
    }
    // Overlapping plants or reaches on one effector with targets too far apart.
    let cons: Vec<&crate::context::ConstraintInfo> = decl.constraints.iter().filter(|c| matches!(c.kind.as_str(), "plant" | "reach")).collect();
    for i in 0..cons.len() {
        for j in i + 1..cons.len() {
            let (x, y) = (cons[i], cons[j]);
            let shared: Vec<&String> = x.effectors.iter().filter(|e| y.effectors.contains(e)).collect();
            let (a, b) = (x.from_s.max(y.from_s), x.to_s.min(y.to_s));
            if shared.is_empty() || b < a {
                continue;
            }
            let wmin = th.get(CONFLICT_WEIGHT_MIN);
            for eff in shared {
                let mut worst: Option<(f32, f32)> = None;
                for d in data.iter().filter(|d| d.t >= a && d.t <= b) {
                    if x.effective(d.t) <= wmin || y.effective(d.t) <= wmin {
                        continue;
                    }
                    let tx = constraint_target(set, d, x, eff);
                    let ty = constraint_target(set, d, y, eff);
                    if let (Some(p), Some(q)) = (tx, ty) {
                        let gap = (p - q).length();
                        let tol = x.tolerance.max(1e-6) + y.tolerance.max(1e-6);
                        if gap > tol && worst.is_none_or(|(g, _)| gap > g) {
                            worst = Some((gap, d.t));
                        }
                    }
                }
                if let Some((gap, wt)) = worst {
                    let mut e = Episode::new("constraint.conflict", Severity::Warning, vec![eff.clone()], a, b, wt)
                        .primary(vec![x.id.clone(), y.id.clone()])
                        .evidence("target_gap_m", gap, Band::max(x.tolerance + y.tolerance), wt)
                        .detail(format!("is pulled by {} and {} toward targets {:.3} m apart", x.id, y.id, gap));
                    e.body_causes = false;
                    out.push(e);
                }
            }
        }
    }
    out
}

/// The world target of a plant or reach on `eff` at a sample (plant targets from the frame's
/// contact state).
fn constraint_target(set: &SampleSet, d: &crate::sample::SampleData, ci: &crate::context::ConstraintInfo, eff: &str) -> Option<Vec3> {
    match &ci.spec {
        ConstraintSpec::Plant { .. } => {
            let id = set.compiled().effector_id(eff)?;
            let oid = set.compiled().origin_id(&ci.id);
            d.frame.contacts.iter().find(|k| k.effector == id && (oid.is_none() || k.constraint == oid)).and_then(|k| k.target).map(Vec3::from_array)
        }
        ConstraintSpec::Reach { target, offset, .. } => target_world(set, d, target).map(|p| p + Vec3::from_array(*offset)),
        _ => None,
    }
}

/// World position of a target reference at a sample.
pub(crate) fn target_world(set: &SampleSet, d: &crate::sample::SampleData, target: &TargetRef) -> Option<Vec3> {
    match target {
        TargetRef::Scene { id } => {
            let target = set.performance().scene.target(id)?;
            target.position_at(set.compiled().timeline(), d.t).ok().map(Vec3::from_array)
        }
        TargetRef::Point { point } => Some(Vec3::from_array(*point)),
        TargetRef::Landmark { id } => {
            let li = set.landmark_index(id)?;
            Some(d.root.transform_point3(d.model[li]))
        }
        TargetRef::Relative { anchor, offset_len } => {
            let li = set.landmark_index(anchor)?;
            let base = d.root.transform_point3(d.model[li]);
            Some(base + d.root.transform_vector3(Vec3::from_array(*offset_len) * set.reference_length()))
        }
    }
}

// ------------------------------------------------------------------ non-plant constraints

pub(crate) fn constraint_episodes(set: &SampleSet, th: &Thresholds, bal: &BalanceReport) -> Vec<Episode> {
    let c = set.compiled();
    let decl = set.declarations();
    let l = set.reference_length();
    let min = th.samples(CONTACT_MIN_SAMPLES);
    let data = set.data(Which::All);
    let mut out = Vec::new();
    for ci in decl.constraints.iter().filter(|c| c.kind != "plant") {
        let settle = ci.from_s + ci.blend_in + th.get(CONTACT_SETTLE);
        let (tol, unit, scale) = match ci.kind.as_str() {
            "reach" | "keep" => (if ci.tolerance > 0.0 { ci.tolerance } else { th.get(REACH_TOLERANCE_DEFAULT) * l }, "m", 1.0),
            "look_at" | "aim" | "level" => (if ci.tolerance > 0.0 { ci.tolerance } else { th.get(AIM_TOLERANCE_DEFAULT) }, "deg", 1.0),
            _ => (if ci.tolerance > 0.0 { ci.tolerance } else { th.get(BALANCE_TOLERANCE_DEFAULT) }, "l", 1.0),
        };
        let idx: Vec<usize> = (0..data.len()).filter(|&i| data[i].t >= settle - 1e-6 && data[i].t <= ci.to_s + 1e-6 && ci.effective(data[i].t) > 0.0).collect();
        if idx.is_empty() {
            continue;
        }
        let start = data.iter().position(|d| d.t >= ci.from_s - 1e-6).unwrap_or(0);
        let residual: Vec<(usize, f32)> = idx.iter().filter_map(|&i| constraint_residual(set, ci, start, i, bal).map(|r| (i, r * scale))).collect();
        let over: Vec<bool> = residual.iter().map(|(_, r)| *r > tol).collect();
        for (a, b) in runs(&over).into_iter().filter(|(a, b)| b - a + 1 >= min) {
            let (k, r) = residual[a..=b].iter().copied().max_by(|x, y| x.1.total_cmp(&y.1)).unwrap_or(residual[a]);
            let t = data[k].t;
            let severity =
                if r > th.get(CONSTRAINT_ERROR_FACTOR) * tol && ci.effective(t) >= th.get(STANCE_WEIGHT_MIN) { Severity::Error } else { Severity::Warning };
            let subject = match &ci.spec {
                ConstraintSpec::Reach { effector, .. } => effector.clone(),
                ConstraintSpec::Keep { landmark, .. } => landmark.clone(),
                ConstraintSpec::Aim { control, .. } | ConstraintSpec::Level { control, .. } => control.clone(),
                ConstraintSpec::LookAt { .. } => c.articulation().head().map(|h| h.id.clone()).unwrap_or_else(|| "head".into()),
                _ => "com".into(),
            };
            let ops = constraint_with(set, &ci.id, |x| x.priority += 10);
            out.push(
                Episode::new("constraint.error", severity, vec![subject], data[residual[a].0].t, data[residual[b].0].t, t)
                    .primary(vec![ci.id.clone()])
                    .evidence(&format!("residual_{unit}"), r, Band::max(tol), t)
                    .detail(format!("misses {} by {:.3} {unit}", ci.id, r))
                    .suggest(ops),
            );
        }
    }
    out
}

fn quat_of(m: &glam::Mat4) -> Quat {
    let (_, r, _) = m.to_scale_rotation_translation();
    r.normalize()
}

/// The residual of a non-plant constraint at sample `i` (span start sample `start`): metres for
/// reach and keep, degrees for look_at, aim and level, reference lengths for balance.
fn constraint_residual(set: &SampleSet, ci: &crate::context::ConstraintInfo, start: usize, i: usize, bal: &BalanceReport) -> Option<f32> {
    let c = set.compiled();
    let data = set.data(Which::All);
    let d = &data[i];
    let l = set.reference_length();
    match &ci.spec {
        ConstraintSpec::Reach { effector, target, offset } => {
            let li = set.landmark_index(effector).or_else(|| set.landmark_index(&format!("{effector}.tip")))?;
            let p = d.root.transform_point3(d.model[li]);
            let goal = target_world(set, d, target)? + Vec3::from_array(*offset);
            Some((p - goal).length())
        }
        ConstraintSpec::Keep { landmark, space } => {
            let li = set.landmark_index(landmark)?;
            let s0 = &data[start];
            let in_space = |s: &crate::sample::SampleData| -> Option<Vec3> {
                let world = s.root.transform_point3(s.model[li]);
                Some(match space {
                    Space::World {} => world,
                    Space::Root {} => s.model[li],
                    Space::Body {} => {
                        let b = c.rig().bones.iter().position(|x| x.id == c.articulation().body.bone)?;
                        s.mats[b].inverse().transform_point3(s.model[li])
                    }
                    Space::Landmark { id } => {
                        let lj = set.landmark_index(id)?;
                        world - s.root.transform_point3(s.model[lj])
                    }
                })
            };
            Some((in_space(d)? - in_space(s0)?).length())
        }
        ConstraintSpec::LookAt { target, .. } => {
            let (o, dir) = thrum_gen_perform::gaze(c, &d.frame)?;
            let goal = target_world(set, d, target)?;
            let want = (goal - Vec3::from_array(o)).try_normalize()?;
            Some(Vec3::from_array(dir).normalize().dot(want).clamp(-1.0, 1.0).acos().to_degrees())
        }
        ConstraintSpec::Aim { control, target, axis } => {
            let b = c.articulation().control(control)?.bones.last()?;
            let bi = c.rig().bones.iter().position(|x| x.id == *b)?;
            let world = d.root * d.mats[bi];
            let origin = world.w_axis.truncate();
            let dir = world.transform_vector3(Vec3::from_array(*axis)).try_normalize()?;
            let want = (target_world(set, d, target)? - origin).try_normalize()?;
            Some(dir.dot(want).clamp(-1.0, 1.0).acos().to_degrees())
        }
        ConstraintSpec::Level { control, axes } => {
            let b = c.articulation().control(control)?.bones.last()?;
            let bi = c.rig().bones.iter().position(|x| x.id == *b)?;
            let q0 = quat_of(&(data[start].root * data[start].mats[bi]));
            let q1 = quat_of(&(d.root * d.mats[bi]));
            let delta = (q1 * q0.inverse()).normalize();
            let mut worst = 0.0f32;
            for (k, on) in axes.iter().enumerate() {
                if !on {
                    continue;
                }
                let axis = [Vec3::X, Vec3::Y, Vec3::Z][k];
                let v = Vec3::new(delta.x, delta.y, delta.z);
                let p = axis * v.dot(axis);
                let twist = Quat::from_xyzw(p.x, p.y, p.z, delta.w);
                let ang = if twist.length_squared() > 1e-12 { 2.0 * twist.normalize().w.abs().clamp(0.0, 1.0).acos() } else { 0.0 };
                worst = worst.max(ang.to_degrees());
            }
            Some(worst)
        }
        ConstraintSpec::Balance { margin } => {
            let k = bal.t.iter().position(|&x| (x - d.t).abs() < 0.5 * set.step)?;
            let out = bal.outside_m[k] / l;
            Some(if out > 0.0 { out + margin } else { 0.0 })
        }
        ConstraintSpec::Plant { .. } | ConstraintSpec::Rest { .. } => None,
    }
}

// ------------------------------------------------------------------ continuity and loops

/// Events of one cycle and validator: count, interval start and end, worst measure, its limit and time.
type CycleGroup = (usize, f32, f32, f32, f32, f32);

pub(crate) fn continuity_episodes(set: &SampleSet, th: &Thresholds) -> Result<(Vec<Episode>, usize)> {
    let c = set.compiled();
    let art = c.articulation();
    let decl = set.declarations();
    let landmarks = crate::context::semantic_landmarks(art);
    let channels: Vec<String> = art.controls.iter().flat_map(|c| crate::context::control_channels(art, &c.id)).collect();
    let watch = Watch { landmarks, controls: channels, region: None };
    let series = derivatives(set, &watch, &TrailFrame::World {})?;
    let events = detect_events(set, &series, th);
    let mut out = Vec::new();
    // Cycle-driven events: one info finding per cycle source and validator, with a count.
    let mut by_cycle: BTreeMap<(String, String), CycleGroup> = BTreeMap::new();
    for e in &events {
        if e.contact.is_some() || (e.kind == EventKind::ValueSnap && e.at_step) {
            continue;
        }
        if let Some(cy) = &e.cycle {
            let g = by_cycle.entry((cy.clone(), e.validator.clone())).or_insert((0, e.interval[0], e.interval[1], 0.0, e.limit, e.t));
            g.0 += 1;
            g.1 = g.1.min(e.interval[0]);
            g.2 = g.2.max(e.interval[1]);
            if e.measure > g.3 {
                g.3 = e.measure;
                g.4 = e.limit;
                g.5 = e.t;
            }
            continue;
        }
        let channels = driving_channels(art, c.rig(), &e.subject);
        let mut primary = keys_either_side(decl, &channels, e.t);
        let (severity, metric) = match e.kind {
            EventKind::ValueSnap => {
                if e.at_step {
                    continue;
                }
                (Severity::Warning, if e.unit == "L" { "snap_l" } else { "snap_range" })
            }
            EventKind::VelocityJump => (Severity::Warning, "velocity_jump_l_s"),
            EventKind::AccelerationSpike => (Severity::Info, "acceleration_jump_l_s2"),
            EventKind::LoopMismatchValue => (Severity::Error, if e.unit == "L" { "loop_value_l" } else { "loop_value_range" }),
            EventKind::LoopMismatchVelocity => (Severity::Error, "loop_velocity_l_s"),
        };
        let mut ops = Vec::new();
        if matches!(e.kind, EventKind::LoopMismatchValue | EventKind::LoopMismatchVelocity) {
            let first = decl.pose_keys.iter().find(|k| k.values.keys().any(|ch| channels.contains(ch)));
            let last = decl.pose_keys.iter().rev().find(|k| k.values.keys().any(|ch| channels.contains(ch)));
            primary = [first, last].iter().flatten().map(|k| k.id.clone()).collect();
            primary.dedup();
            if let (Some(f), Some(la)) = (first, last) {
                if let Some(v) = f.values.get(&e.subject) {
                    ops.push(MotionOp::SetPoseValues {
                        source: la.source.clone(),
                        pose: la.id.clone(),
                        values: BTreeMap::from([(e.subject.clone(), *v)]),
                        remove: Vec::new(),
                    });
                }
            }
        } else {
            if let Some(k) = decl.keys_around(e.t, &channels).0 {
                ops.push(MotionOp::SetPoseInterp {
                    source: k.source.clone(),
                    pose: k.id.clone(),
                    interp: Some(thrum_gen_motion::Interp::Ease { ease: thrum_gen_motion::Ease::Smooth {} }),
                    channel_interp: None,
                    clear: Vec::new(),
                });
            }
            ops.extend(exception_op(set, ExceptionKind::Snap, std::slice::from_ref(&e.subject), e.interval[0], e.interval[1], e.validator.as_str()));
        }
        let group = crate::context::group_control(art, c.rig(), &e.subject);
        let mut ep = Episode::new(&e.validator, severity, vec![group], e.interval[0], e.interval[1], e.t)
            .primary(primary)
            .evidence(&format!("{metric}@{}", e.subject), e.measure, Band::max(e.limit), e.t)
            .detail(format!("{} of {:.3} {} against {:.3} at {}", e.validator, e.measure, e.unit, e.limit, e.subject))
            .suggest(ops);
        ep.coverable = !matches!(e.kind, EventKind::LoopMismatchValue | EventKind::LoopMismatchVelocity);
        out.push(ep);
    }
    for ((cy, validator), (count, from, to, worst, limit, at)) in by_cycle {
        let mut ep = Episode::new(&validator, Severity::Info, vec![cy.clone()], from, to, at)
            .primary(vec![cy.clone()])
            .evidence("events", count as f32, Band::none(), at)
            .evidence("worst", worst, Band::max(limit), at)
            .detail(format!("has {count} {validator} events driven by cycle {cy}"));
        ep.body_causes = false;
        out.push(ep);
    }
    let stepped = decl.step_boundaries.iter().filter(|(t, _)| *t >= set.from - 1e-6 && *t <= set.to + 1e-6).count();
    Ok((out, stepped))
}

// ------------------------------------------------------------------ balance, flight, root

pub(crate) fn balance_episodes(set: &SampleSet, th: &Thresholds, bal: &BalanceReport) -> Vec<Episode> {
    let decl = set.declarations();
    let l = set.reference_length();
    let min = th.samples(CONTACT_MIN_SAMPLES);
    let t = &bal.t;
    let mut out = Vec::new();
    let limit = th.get(BALANCE_OUTSIDE_MAX) * l;
    let outside: Vec<f32> = t
        .iter()
        .enumerate()
        .map(|(i, &ti)| {
            let margin: f32 = decl
                .constraints
                .iter()
                .filter(|c| c.kind == "balance" && c.effective(ti) > 0.0)
                .map(|c| match c.spec {
                    ConstraintSpec::Balance { margin } => margin * l,
                    _ => 0.0,
                })
                .fold(0.0, f32::max);
            (bal.outside_m[i] - margin).max(0.0)
        })
        .collect();
    let over: Vec<bool> = outside.iter().map(|o| *o > limit).collect();
    for (a, b) in runs(&over) {
        if b - a + 1 < min || t[b] - t[a] <= th.get(BALANCE_MIN_DURATION) {
            continue;
        }
        let k = (a..=b).max_by(|&i, &j| outside[i].total_cmp(&outside[j])).unwrap_or(a);
        let body: Vec<String> = crate::context::control_channels(set.compiled().articulation(), "body");
        let mut primary = keys_either_side(decl, &body, t[k]);
        primary.extend(decl.constraints.iter().filter(|c| c.kind == "balance").map(|c| c.id.clone()));
        let mut ops = Vec::new();
        if let (Some(fa), Some(fb)) = (time_ref(set, t[a]), time_ref(set, t[b])) {
            if !decl.constraints.iter().any(|c| c.kind == "balance") {
                ops.push(MotionOp::AddConstraint {
                    constraint: thrum_gen_motion::Constraint {
                        id: "balance".into(),
                        spec: ConstraintSpec::Balance { margin: 0.0 },
                        span: Span::new(fa, fb),
                        blend_in: 0.1,
                        blend_out: 0.1,
                        weight: 1.0,
                        priority: 0,
                        tolerance: 0.0,
                    },
                });
            }
        }
        ops.extend(exception_op(set, ExceptionKind::Imbalance, &["com".to_string()], t[a], t[b], "balance.unsupported"));
        out.push(
            Episode::new("balance.unsupported", Severity::Warning, vec!["com".into()], t[a], t[b], t[k])
                .primary(primary)
                .evidence("com_outside_l", outside[k] / l, Band::max(th.get(BALANCE_OUTSIDE_MAX)), t[k])
                .detail(format!("has its centre of mass {:.3} L outside the supports", outside[k] / l))
                .suggest(ops),
        );
    }
    for f in &bal.flight_checks {
        if f.deviation <= th.get(FLIGHT_DEVIATION_WARN) {
            continue;
        }
        let severity = if f.deviation > th.get(FLIGHT_DEVIATION_ERROR) { Severity::Error } else { Severity::Warning };
        let channels = vec!["root:y".to_string(), "body:move.y".to_string()];
        let mut primary: Vec<String> = f.leap.iter().cloned().collect();
        primary.extend(keys_either_side(decl, &channels, f.worst_t));
        let ops = exception_op(set, ExceptionKind::HangTime, &["com".to_string()], f.from_s, f.to_s, "flight.ballistic");
        out.push(
            Episode::new("flight.ballistic", severity, vec!["com".into()], f.from_s, f.to_s, f.worst_t)
                .primary(primary)
                .evidence("flight_deviation", f.deviation, Band::max(th.get(FLIGHT_DEVIATION_WARN)), f.worst_t)
                .detail(format!("flies with vertical acceleration {:.0}% off ballistic", f.deviation * 100.0))
                .suggest(ops),
        );
    }
    out
}

pub(crate) fn root_episodes(set: &SampleSet, th: &Thresholds, _bal: &BalanceReport) -> Result<Vec<Episode>> {
    let decl = set.declarations();
    let art = set.compiled().articulation();
    let l = set.reference_length();
    let t = set.times_of(Which::Grid);
    let n = t.len();
    let min = th.samples(CONTACT_MIN_SAMPLES);
    let mut out = Vec::new();
    if n < 2 {
        return Ok(out);
    }
    let root_w = set.positions(Which::Grid, "root", &TrailFrame::World {})?;
    let data = set.data(Which::Grid);
    let stance_min = th.get(STANCE_WEIGHT_MIN);
    let ids: Vec<(String, Option<thrum_gen_perform::EffectorId>)> =
        art.supports.iter().map(|s| (s.effector.clone(), set.compiled().effector_id(&s.effector))).collect();
    // Unsupported: no support planted (by a declared plant or a planned stance) and outside every
    // leap's take-off-to-landing window.
    let unsupported: Vec<bool> = (0..n)
        .map(|i| {
            let ti = t[i];
            let planted = ids.iter().any(|(eff, id)| {
                let declared: f32 = decl.constraints.iter().filter(|c| c.kind == "plant" && c.effectors.contains(eff)).map(|c| c.effective(ti)).sum();
                declared >= stance_min
                    || id.is_some_and(|id| data[i].frame.contacts.iter().any(|k| k.effector == id && k.state == thrum_gen_perform::ContactPhase::Planted))
            });
            let leaping = decl.leaps.iter().any(|lp| ti >= lp.takeoff_phase[0] - 1e-6 && ti <= lp.landing_phase[1] + 1e-6);
            !planted && !leaping
        })
        .collect();
    let root_channels = vec!["root:x".to_string(), "root:z".to_string()];
    for (a, b) in runs(&unsupported).into_iter().filter(|(a, b)| b - a + 1 >= min) {
        let travel: f32 = (a..b)
            .map(|i| {
                let d = root_w[i + 1] - root_w[i];
                Vec3::new(d.x, 0.0, d.z).length()
            })
            .sum::<f32>()
            / l;
        if travel <= th.get(ROOT_UNSUPPORTED_TRAVEL_MAX) {
            continue;
        }
        out.push(
            Episode::new("root.disagrees", Severity::Warning, vec!["root".into()], t[a], t[b], t[b])
                .primary(keys_either_side(decl, &root_channels, t[a]))
                .evidence("root_unsupported_travel_l", travel, Band::max(th.get(ROOT_UNSUPPORTED_TRAVEL_MAX)), t[b])
                .detail(format!("travels {travel:.3} L with no planted support and no leap")),
        );
    }
    Ok(out)
}

// ------------------------------------------------------------------ compile warnings, numbers, binding

fn number_before(message: &str, suffix: &str) -> Option<f32> {
    let i = message.rfind(suffix)?;
    let head = &message[..i];
    let start = head.rfind(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == 'e' || c == '+')).map_or(0, |p| p + 1);
    head[start..].trim().parse().ok()
}

pub(crate) fn warning_episodes(set: &SampleSet, th: &Thresholds) -> Vec<Episode> {
    let c = set.compiled();
    let decl = set.declarations();
    let duration = c.duration();
    let h = set.step;
    let mut out = Vec::new();
    for w in c.warnings() {
        if w.code == "motion.offset_clamped" {
            let key = w.subjects.get(1).cloned().unwrap_or_default();
            let channel = w.subjects.get(2).cloned().unwrap_or_else(|| key.clone());
            let t = decl.pose_key(&key).map_or(0.0, |k| k.t);
            let lost = number_before(&w.message, " s").unwrap_or(0.0);
            let mut ops = Vec::new();
            if let Some(k) = decl.pose_key(&key) {
                if let Some(src) = set.performance().pose_source(&k.source) {
                    if let Some(pk) = src.key(&key) {
                        let offsets: BTreeMap<String, f32> = pk.offsets.iter().map(|(p, v)| (p.clone(), v * 0.5)).collect();
                        ops.push(MotionOp::SetPoseOffsets { source: k.source.clone(), pose: key.clone(), offsets });
                    }
                }
            }
            let mut e = Episode::new("offset.clamped", Severity::Warning, vec![channel], t, (t + h).min(duration), t)
                .primary(vec![key.clone()])
                .evidence("seconds_lost", lost, Band::max(0.0), t)
                .detail(format!("offset at pose {key} was limited by its neighbours"))
                .suggest(ops);
            e.body_causes = false;
            out.push(e);
        } else if w.code == "motion.loop_follower_residual" {
            let residual = number_before(&w.message, " reference lengths").unwrap_or(0.0);
            if residual <= th.get(LOOP_FOLLOWER_RESIDUAL_MAX) {
                continue;
            }
            let subjects: Vec<String> = decl.dynamics.iter().map(|d| d.target.clone()).collect();
            let mut e = Episode::new(
                "loop.follower_residual",
                Severity::Warning,
                if subjects.is_empty() { vec!["root".into()] } else { subjects },
                (duration - h).max(0.0),
                duration,
                duration,
            )
            .primary(decl.dynamics.iter().map(|d| d.id.clone()).collect())
            .evidence("follower_residual_l", residual, Band::max(th.get(LOOP_FOLLOWER_RESIDUAL_MAX)), duration)
            .detail("leaves its followers short of where they started".to_string());
            e.body_causes = false;
            e.coverable = false;
            out.push(e);
        } else if w.code.starts_with("plan.") {
            let mut e = Episode::new(&w.code, w.severity, if w.subjects.is_empty() { vec!["root".into()] } else { w.subjects.clone() }, 0.0, duration, 0.0)
                .primary(w.subjects.first().cloned().into_iter().collect())
                .evidence("issue", 1.0, Band::max(0.0), 0.0)
                .detail(w.message.clone());
            e.body_causes = false;
            e.coverable = false;
            out.push(e);
        }
    }
    out
}

pub(crate) fn numeric_episodes(set: &SampleSet) -> Vec<Episode> {
    let c = set.compiled();
    let decl = set.declarations();
    let data = set.data(Which::All);
    let mut found: BTreeMap<String, (f32, f32)> = BTreeMap::new();
    let mut mark = |s: String, t: f32| {
        let e = found.entry(s).or_insert((t, t));
        e.0 = e.0.min(t);
        e.1 = e.1.max(t);
    };
    for d in data {
        for (i, v) in d.frame.channels.iter().enumerate() {
            if !v.is_finite() {
                mark(c.channel_name(thrum_gen_perform::ChannelId(i as u32)).to_string(), d.t);
            }
        }
        for (k, p) in d.model.iter().enumerate() {
            if !p.is_finite() {
                if let Some(n) = set.landmark_names().get(k) {
                    mark(n.clone(), d.t);
                }
            }
        }
        if d.frame.notes.iter().any(|n| !(n.wanted.is_finite() && n.got.is_finite())) {
            mark("solver".to_string(), d.t);
        }
    }
    found
        .into_iter()
        .map(|(subject, (a, b))| {
            let primary = keys_either_side(decl, std::slice::from_ref(&subject), a);
            let detail =
                if primary.is_empty() { "has a non-finite value whose origin could not be isolated".to_string() } else { "has a non-finite value".to_string() };
            let mut e = Episode::new("numeric.non_finite", Severity::Error, vec![subject], a, b, a)
                .primary(primary)
                .evidence("non_finite", 1.0, Band::max(0.0), a)
                .detail(detail);
            e.body_causes = false;
            e.coverable = false;
            e
        })
        .collect()
}

pub(crate) fn binding_episodes(set: &SampleSet) -> Vec<Episode> {
    let c = set.compiled();
    let report = c.binding();
    let duration = c.duration();
    let proposals = crate::retarget::propose(set.performance(), report, c.articulation());
    let mut out = Vec::new();
    for issue in &report.issues {
        let kind = serde_json::to_value(issue.kind).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
        let severity = if issue.severity == Severity::Info {
            Severity::Info
        } else {
            match report.class {
                BindingClass::Invalid => Severity::Error,
                _ => Severity::Warning,
            }
        };
        let element = issue.element.rsplit('/').next().unwrap_or(&issue.element).to_string();
        let ops: Vec<MotionOp> = proposals.iter().filter(|p| p.issue == *issue).flat_map(|p| p.ops.clone()).collect();
        let mut e = Episode::new(&format!("binding.{kind}"), severity, vec![issue.name.clone()], 0.0, duration, 0.0)
            .primary(vec![element])
            .evidence("binding_issue", 1.0, Band::max(0.0), 0.0)
            .detail(issue.reason.clone())
            .suggest(ops);
        e.body_causes = false;
        e.coverable = false;
        out.push(e);
    }
    out
}

// ------------------------------------------------------------------ twinning and overlap

/// Moves of a channel series: maximal runs with a non-zero rate whose total change is at least
/// `min_size` (in range units). (onset index, end index, size).
fn channel_moves(v: &[f32], range: f32, h: f32, min_size: f32) -> Vec<(usize, usize, f32)> {
    let rate: Vec<bool> = (0..v.len()).map(|i| i + 1 < v.len() && ((v[i + 1] - v[i]) / h / range).abs() > 1e-3).collect();
    runs(&rate).into_iter().map(|(a, b)| (a, b + 1, ((v[(b + 1).min(v.len() - 1)] - v[a]) / range).abs())).filter(|m| m.2 > min_size).collect()
}

pub(crate) fn twinning_episodes(set: &SampleSet, th: &Thresholds) -> Result<Vec<Episode>> {
    let c = set.compiled();
    let art = c.articulation();
    let decl = set.declarations();
    let t = set.times_of(Which::Grid);
    let h = set.step;
    let mut out = Vec::new();
    // timing.twinned
    for ctl in art.controls.iter().filter(|c| c.side == thrum_gen_core::Side::Left && c.kind != ControlKind::Joint) {
        let Some(partner) = ctl.mirror.as_deref() else { continue };
        let mut matched: Vec<(f32, f32)> = Vec::new();
        let mut channels = Vec::new();
        for k in &ctl.components {
            let (lc, rc) = (format!("{}:{}", ctl.id, k.name), format!("{partner}:{}", k.name));
            let (Ok(vl), Ok(vr)) = (set.channel_series(Which::Grid, &lc), set.channel_series(Which::Grid, &rc)) else { continue };
            let range = channel_range(art, &lc);
            let ml = channel_moves(&vl, range, h, th.get(TWIN_MOVE_MIN));
            let mr = channel_moves(&vr, range, h, th.get(TWIN_MOVE_MIN));
            for a in &ml {
                if mr.iter().any(|b| a.0.abs_diff(b.0) <= 1) {
                    matched.push((t[a.0], t[a.1.min(t.len() - 1)]));
                    channels.push(lc.clone());
                    channels.push(rc.clone());
                }
            }
        }
        if matched.len() as f32 >= th.get(TWIN_MIN_MOVES) {
            let from = matched.iter().map(|m| m.0).fold(f32::INFINITY, f32::min);
            let to = matched.iter().map(|m| m.1).fold(f32::NEG_INFINITY, f32::max);
            let primary: Vec<String> = channels.iter().flat_map(|ch| decl.sources_writing(ch)).collect();
            let mut e = Episode::new("timing.twinned", Severity::Info, vec![ctl.id.clone(), partner.to_string()], from, to.max(from + h), from)
                .primary(primary)
                .evidence("twinned_moves", matched.len() as f32, Band::max(th.get(TWIN_MIN_MOVES) - 1.0), from)
                .detail(format!("{} and {partner} start {} moves together", ctl.id, matched.len()));
            if let Some(src) =
                channels.first().and_then(|ch| decl.sources_writing(ch).into_iter().find(|s| decl.sources.iter().any(|x| x.id == *s && x.kind == "poses")))
            {
                e = e.suggest(vec![MotionOp::OffsetPart { source: src, channels: vec![format!("{partner}:*")], seconds: 0.05 }]);
            }
            e.body_causes = false;
            out.push(e);
        }
    }
    // pose.twinned
    let grid_frames: Vec<&thrum_gen_perform::Frame> = (0..t.len()).filter_map(|i| set.grid_frame(i)).collect();
    for k in &decl.pose_keys {
        let i = t.partition_point(|&x| x < k.t - 1e-6);
        let Some(frame) = grid_frames.get(i) else { continue };
        let mut pairs: Vec<String> = Vec::new();
        for ctl in art.controls.iter().filter(|c| c.side == thrum_gen_core::Side::Left && c.kind != ControlKind::Joint) {
            let Some(partner) = ctl.mirror.as_deref() else { continue };
            let mut counted = 0;
            let mut equal = true;
            for comp in ctl.components.iter().filter(|x| x.mirror_sign < 0.0) {
                let (lc, rc) = (format!("{}:{}", ctl.id, comp.name), format!("{partner}:{}", comp.name));
                let (Some(vl), Some(vr)) = (c.value_of(&frame.channels, &lc), c.value_of(&frame.channels, &rc)) else { continue };
                let range = channel_range(art, &lc);
                if (vl - comp.neutral).abs() <= 0.01 * range && (vr - comp.neutral).abs() <= 0.01 * range {
                    continue;
                }
                counted += 1;
                if (vl - comp.mirror_sign * vr).abs() / range > th.get(TWIN_POSE_TOLERANCE) {
                    equal = false;
                }
            }
            if counted > 0 && equal {
                pairs.push(ctl.id.clone());
                pairs.push(partner.to_string());
            }
        }
        if (pairs.len() / 2) as f32 >= th.get(TWIN_POSE_PAIRS) {
            // Held: twinning stays at the key's value for TWIN_HOLD_MIN.
            let base = twinning(c, &frame.channels).unwrap_or(0.0);
            let mut j = i;
            while j + 1 < grid_frames.len() && twinning(c, &grid_frames[j + 1].channels).is_some_and(|v| (v - base).abs() <= th.get(TWIN_POSE_TOLERANCE)) {
                j += 1;
            }
            if t[j] - t[i] >= th.get(TWIN_HOLD_MIN) - 1e-6 {
                let mut e = Episode::new("pose.twinned", Severity::Info, pairs.clone(), t[i], t[j], t[i])
                    .primary(vec![k.id.clone()])
                    .evidence("twinned_pairs", (pairs.len() / 2) as f32, Band::max(th.get(TWIN_POSE_PAIRS) - 1.0), t[i])
                    .detail(format!("pose {} is mirrored on {} limb pairs", k.id, pairs.len() / 2))
                    .suggest(vec![MotionOp::SetStyle { key: "asymmetry".into(), value: Some(0.3) }]);
                e.body_causes = false;
                out.push(e);
            }
        }
    }
    Ok(out)
}

pub(crate) fn overlap_episodes(set: &SampleSet, th: &Thresholds) -> Result<Vec<Episode>> {
    let c = set.compiled();
    let art = c.articulation();
    let rig = c.rig();
    let decl = set.declarations();
    let t = set.times_of(Which::Grid);
    let h = set.step;
    let l = set.reference_length();
    let mut out = Vec::new();
    let soft: Vec<&String> = art.group("tail").iter().chain(art.group("ears").iter()).collect();
    for id in soft {
        let Some(chain) = art.chain(id) else { continue };
        if chain.joints.len() < 2 {
            continue;
        }
        let tip = format!("{id}.tip");
        if !art.landmarks.contains_key(&tip) {
            continue;
        }
        let base = format!("bone:{}", chain.joints[0]);
        let frame = match parent_control(art, rig, id).and_then(|(d, _)| parent_control(art, rig, &d)) {
            Some((p, _)) => TrailFrame::Parent { control: p },
            None => TrailFrame::Root {},
        };
        let pb = set.positions(Which::Grid, &base, &frame)?;
        let travel: f32 = pb.windows(2).map(|w| (w[1] - w[0]).length()).sum::<f32>() / l;
        if travel < th.get(OVERLAP_TRAVEL_MIN) {
            continue;
        }
        let pt = set.positions(Which::Grid, &tip, &frame)?;
        let sb: Vec<f32> = diff1(&pb, h).iter().map(|v| v.length()).collect();
        let st: Vec<f32> = diff1(&pt, h).iter().map(|v| v.length()).collect();
        let (lag, _) = best_lag(&sb, &st, (0.5 / h).round() as usize);
        if (lag as f32) < th.get(OVERLAP_LAG_MIN) {
            let dynamic: Vec<String> = decl.dynamics.iter().filter(|d| d.target == *id).map(|d| d.id.clone()).collect();
            let primary = if dynamic.is_empty() { vec![id.clone()] } else { dynamic.clone() };
            let mut ops = Vec::new();
            if dynamic.is_empty() {
                ops.push(MotionOp::AddDynamic {
                    dynamic: thrum_gen_motion::Dynamic {
                        id: slug(&format!("{id}-follow")),
                        target: id.clone(),
                        level: thrum_gen_motion::MotionLevel::Secondary,
                        frequency_hz: 2.0,
                        damping: 0.5,
                        gain: 1.0,
                        falloff: 0.5,
                        drag: 0.5,
                        gravity: 0.0,
                        span: None,
                        blend_in: 0.0,
                        blend_out: 0.0,
                    },
                });
            }
            let mut e = Episode::new("overlap.none", Severity::Info, vec![id.clone()], t[0], *t.last().unwrap_or(&0.0), t[0])
                .primary(primary)
                .evidence("lag_samples", lag as f32, Band::min(th.get(OVERLAP_LAG_MIN)), t[0])
                .detail(format!("{id} moves with its base with no follow-through"))
                .suggest(ops);
            e.body_causes = false;
            out.push(e);
        }
    }
    Ok(out)
}

/// Every validator over a sample set (the deformation validators are added by diagnose when a
/// deformer is given). Returns the episodes and the number of stepped keys skipped.
pub fn run_validators(set: &SampleSet, th: &Thresholds) -> Result<(Vec<Episode>, usize)> {
    let report = crate::contact::contacts(set, None, th)?;
    let bal = balance(set, th)?;
    let mut out = contact_episodes(set, &report, th);
    out.extend(note_episodes(set, th));
    out.extend(constraint_episodes(set, th, &bal));
    let (cont, stepped) = continuity_episodes(set, th)?;
    out.extend(cont);
    out.extend(balance_episodes(set, th, &bal));
    out.extend(root_episodes(set, th, &bal)?);
    out.extend(warning_episodes(set, th));
    out.extend(numeric_episodes(set));
    out.extend(binding_episodes(set));
    out.extend(twinning_episodes(set, th)?);
    out.extend(overlap_episodes(set, th)?);
    out.extend(crate::selfpen::self_penetration_episodes(set, th)?);
    Ok((out, stepped))
}
