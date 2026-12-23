//! Retarget proposals (docs/motion-authoring.md section 9, step 2): from a binding report to the
//! ops that repair each issue where the repair is mechanical. Nothing is applied.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thrum_gen_motion::{Binding, ConstraintSpec, Key, MotionOp, Performance, PlantAt, Source, TargetRef};
use thrum_gen_perform::{BindingIssue, BindingReport, IssueKind};
use thrum_gen_rig::Articulation;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RetargetProposal {
    pub issue: BindingIssue,
    /// Applied together, in order, they repair the issue.
    pub ops: Vec<MotionOp>,
    pub note: String,
}

/// The pose key an issue element `<source>/<key>` names.
fn pose_key<'a>(perf: &'a Performance, element: &str) -> Option<(&'a str, &'a thrum_gen_motion::PoseKey)> {
    let (source, key) = element.split_once('/')?;
    let src = perf.pose_source(source)?;
    Some((src.id.as_str(), src.key(key)?))
}

fn key_source<'a>(perf: &'a Performance, element: &str) -> Option<&'a thrum_gen_motion::KeySource> {
    match perf.source(element) {
        Some((_, Source::Keys(k))) => Some(k),
        _ => None,
    }
}

fn scale_about(p: [f32; 3], about: [f32; 3], r: f32) -> [f32; 3] {
    [about[0] + (p[0] - about[0]) * r, p[1] * r, about[2] + (p[2] - about[2]) * r]
}

/// Proposals for every issue with a mechanical repair, against the new articulation.
pub fn propose(perf: &Performance, report: &BindingReport, art: &Articulation) -> Vec<RetargetProposal> {
    let ratio = perf.binding.reference_length.filter(|l| l.is_finite() && *l > 0.0).map(|l| art.reference_length / l);
    let mut out = Vec::new();
    let others = report.issues.iter().any(|i| i.kind != IssueKind::SignatureChanged);
    for issue in &report.issues {
        let (ops, note): (Vec<MotionOp>, String) = match issue.kind {
            IssueKind::AbsoluteUnits => match ratio {
                None => (Vec::new(), "the performance does not record the reference length it was authored at".into()),
                Some(r) => {
                    if let Some((source, key)) = pose_key(perf, &issue.element) {
                        match key.pose.get(&issue.name) {
                            Some(v) => (
                                vec![MotionOp::SetPoseValues {
                                    source: source.to_string(),
                                    pose: key.id.clone(),
                                    values: BTreeMap::from([(issue.name.clone(), v * r)]),
                                    remove: Vec::new(),
                                }],
                                format!("rescales {} by the reference length ratio {r}", issue.name),
                            ),
                            None => (Vec::new(), "the key does not hold the channel".into()),
                        }
                    } else if let Some(ks) = key_source(perf, &issue.element) {
                        let ops = ks
                            .tracks
                            .get(&issue.name)
                            .map(|t| {
                                t.keys
                                    .iter()
                                    .map(|k| MotionOp::SetKey {
                                        source: ks.id.clone(),
                                        channel: issue.name.clone(),
                                        key: Key { at: k.at.clone(), value: k.value * r, interp: k.interp.clone() },
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        (ops, format!("rescales the keys of {} by {r}", issue.name))
                    } else if let Some(c) = perf.constraints.iter().find(|c| c.id == issue.element) {
                        let mut c = c.clone();
                        c.tolerance *= r;
                        match &mut c.spec {
                            ConstraintSpec::Reach { offset, target, .. } => {
                                *offset = offset.map(|x| x * r);
                                if let TargetRef::Point { point } = target {
                                    *point = scale_about(*point, perf.start.position, r);
                                }
                            }
                            ConstraintSpec::Plant { at: PlantAt::Point { point }, .. } => *point = scale_about(*point, perf.start.position, r),
                            ConstraintSpec::Plant { at: PlantAt::Ground { x, z }, .. } => {
                                *x = perf.start.position[0] + (*x - perf.start.position[0]) * r;
                                *z = perf.start.position[2] + (*z - perf.start.position[2]) * r;
                            }
                            _ => {}
                        }
                        (vec![MotionOp::SetConstraint { constraint: c }], format!("rescales the constraint's metre values by {r}"))
                    } else {
                        (Vec::new(), "the element is not a pose key, key source or constraint".into())
                    }
                }
            },
            IssueKind::MissingControl | IssueKind::MissingComponent => {
                if let Some((source, key)) = pose_key(perf, &issue.element) {
                    if key.pose.contains_key(&issue.name) {
                        (
                            vec![MotionOp::SetPoseValues {
                                source: source.to_string(),
                                pose: key.id.clone(),
                                values: BTreeMap::new(),
                                remove: vec![issue.name.clone()],
                            }],
                            format!("removes {} from pose {}", issue.name, key.id),
                        )
                    } else {
                        (Vec::new(), "the key does not hold the channel".into())
                    }
                } else if let Some(ks) = key_source(perf, &issue.element) {
                    let ops = ks
                        .tracks
                        .get(&issue.name)
                        .map(|t| t.keys.iter().map(|k| MotionOp::RemoveKey { source: ks.id.clone(), channel: issue.name.clone(), at: k.at.clone() }).collect())
                        .unwrap_or_default();
                    (ops, format!("removes the keys of {}", issue.name))
                } else {
                    (Vec::new(), "only keys are removed mechanically".into())
                }
            }
            IssueKind::RangeExceeded => match (pose_key(perf, &issue.element), art.channel(&issue.name)) {
                (Some((source, key)), Some((_, comp))) => match key.pose.get(&issue.name) {
                    Some(&v) if v != 0.0 => {
                        let bound = if v > comp.max { comp.max } else { comp.min };
                        (
                            vec![MotionOp::ScalePose {
                                source: source.to_string(),
                                pose: key.id.clone(),
                                channels: vec![issue.name.clone()],
                                factor: bound / v,
                                about: None,
                            }],
                            format!("scales {} into its range", issue.name),
                        )
                    }
                    _ => (Vec::new(), "the value cannot be scaled into range".into()),
                },
                _ => (Vec::new(), "only pose values are scaled mechanically".into()),
            },
            IssueKind::UnreachableTarget => match (ratio, perf.constraints.iter().find(|c| c.id == issue.element)) {
                (Some(r), Some(c)) => {
                    let mut c = c.clone();
                    if let ConstraintSpec::Reach { target: TargetRef::Point { point }, offset, .. } = &mut c.spec {
                        *point = scale_about(*point, perf.start.position, r);
                        *offset = offset.map(|x| x * r);
                        (vec![MotionOp::SetConstraint { constraint: c }], format!("scales the target by the reference length ratio {r}"))
                    } else {
                        (Vec::new(), "re-express the target relative to a landmark".into())
                    }
                }
                _ => (Vec::new(), "re-express the target relative to a landmark".into()),
            },
            IssueKind::SignatureChanged => {
                if others {
                    (Vec::new(), "review the other binding issues before recording the new signature".into())
                } else {
                    (
                        vec![MotionOp::SetBinding {
                            binding: Binding {
                                signature: Some(art.signature.clone()),
                                proportion_key: Some(art.proportion_key.clone()),
                                reference_length: Some(art.reference_length),
                                requires: perf.binding.requires.clone(),
                            },
                        }],
                        "records the new signature".into(),
                    )
                }
            }
            IssueKind::MirrorLost | IssueKind::SupportCountChanged | IssueKind::MissingLandmark => (Vec::new(), "needs a decision".into()),
        };
        if !ops.is_empty() {
            out.push(RetargetProposal { issue: issue.clone(), ops, note });
        }
    }
    out
}
