//! Findings (section 9): per-pose validators that name the part, the pose and the responsible
//! element or its absence, with suggested revision ops. At extreme poses (a channel at the end
//! of its range) a finding beyond the normal bands is a warning and only one beyond the harder
//! `extreme_*` bands is an error; both bands travel with the finding.

use crate::deformer::Deformer;
use crate::linalg::rel_rotation;
use crate::metrics::{DeformMetrics, MeasureContext, PartDriver, Place};
use crate::poseset::NamedPose;
use crate::revise::DeformOp;
use crate::spec::*;
use crate::suggest::Suggest;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thrum_gen_core::{Pose, Result, Severity};
use thrum_gen_rig::solve_pose;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DriverJoint {
    pub bone: String,
    pub angle_deg: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegionRef {
    pub node: String,
    pub t: [f32; 2],
}

/// A declared exception from a performance, passed as plain data.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoveredSpan {
    pub kind: String,
    pub subjects: Vec<String>,
    pub from_s: f32,
    pub to_s: f32,
    pub id: String,
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeformFinding {
    /// `<code>@<part or region>@<pose>`.
    pub id: String,
    pub code: String,
    pub severity: Severity,
    pub part: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<RegionRef>,
    pub pose: String,
    #[serde(default)]
    pub also_at: Vec<String>,
    #[serde(default)]
    pub drivers: Vec<DriverJoint>,
    pub value: f32,
    /// The warning band.
    pub band: [f32; 2],
    /// The error band at intermediate poses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_band: Option<[f32; 2]>,
    /// The error band at extreme poses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hard_band: Option<[f32; 2]>,
    /// The pose holds a channel at the end of its range.
    #[serde(default, skip_serializing_if = "is_false")]
    pub extreme: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub element: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub covered_by: Option<String>,
    #[serde(default)]
    pub suggest: Vec<DeformOp>,
}

/// Element kinds that can address a validator (section 9.1).
fn addressing(code: &str) -> &'static [&'static str] {
    match code {
        "deform.volume_loss" | "deform.volume_gain" => &["volume", "relax", "skin", "corrective"],
        "deform.area_compress" | "deform.area_stretch" => &["blend", "relax", "skin", "helper", "corrective"],
        "deform.inverted" | "deform.collapsed" => &["relax", "blend", "skin", "corrective"],
        "deform.new_intersections" => &["corrective"],
        "deform.separation" => &["volume", "corrective"],
        "deform.shape_deviation" => &["preserve"],
        "deform.fit_gap" => &["corrective", "skin", "helper"],
        "deform.fit_degenerate" => &["helper"],
        _ => &[],
    }
}

fn responsible(spec: &DeformSpec, code: &str, place: Option<&Place>) -> Option<String> {
    let kinds = addressing(code);
    place?.elements.iter().rev().find(|id| spec.element(id).is_some_and(|e| kinds.contains(&e.spec.kind()))).cloned()
}

/// Warning, intermediate error and extreme error bands of one measure.
#[derive(Clone, Copy)]
struct Bands {
    warn: [f32; 2],
    error: [f32; 2],
    hard: [f32; 2],
}

fn outside(v: f32, b: [f32; 2]) -> bool {
    v < b[0] || v > b[1]
}

impl Bands {
    fn severity(&self, v: f32, extreme: bool) -> Option<Severity> {
        if outside(v, self.hard) || (!extreme && outside(v, self.error)) {
            Some(Severity::Error)
        } else if outside(v, self.warn) {
            Some(Severity::Warning)
        } else {
            None
        }
    }
}

struct Ctx<'a> {
    m: &'a DeformMetrics,
    pose: &'a NamedPose,
    spec: &'a DeformSpec,
    covered: &'a [CoveredSpan],
    fallback: Vec<PartDriver>,
    out: Vec<DeformFinding>,
}

impl Ctx<'_> {
    fn drivers<'b>(&'b self, part: &str) -> &'b [PartDriver] {
        match self.m.parts.get(part) {
            Some(pm) if !pm.drivers.is_empty() => &pm.drivers,
            _ => &self.fallback,
        }
    }

    fn suggest<'b>(&'b self, part: &'b str, place: Option<&'b Place>, element: Option<&'b str>) -> Suggest<'b> {
        Suggest { spec: self.spec, part, place, pose: self.pose, drivers: self.drivers(part), element }
    }

    #[allow(clippy::too_many_arguments)]
    fn push(
        &mut self,
        code: &str,
        severity: Severity,
        part: &str,
        place: Option<&Place>,
        value: f32,
        bands: Bands,
        element: Option<String>,
        suggest: Vec<DeformOp>,
    ) {
        let region = place.filter(|p| !p.node.is_empty()).map(|p| RegionRef { node: p.node.clone(), t: p.t });
        let span_kind = match code {
            "deform.area_compress" | "deform.volume_loss" => Some("over_compress"),
            "deform.area_stretch" | "deform.volume_gain" => Some("stretch"),
            _ => None,
        };
        let covered_by = match (span_kind, self.pose.time_s) {
            (Some(kind), Some(t)) => self
                .covered
                .iter()
                .find(|s| {
                    s.kind == kind && s.from_s <= t && t <= s.to_s && s.subjects.iter().any(|x| x == part || region.as_ref().is_some_and(|r| *x == r.node))
                })
                .map(|s| s.id.clone()),
            _ => None,
        };
        let severity = if covered_by.is_some() { Severity::Info } else { severity };
        let drivers = self.drivers(part).iter().map(|d| DriverJoint { bone: d.bone.clone(), angle_deg: d.angle_deg }).collect();
        self.out.push(DeformFinding {
            id: format!("{code}@{part}@{}", self.pose.name),
            code: code.to_string(),
            severity,
            part: part.to_string(),
            region,
            pose: self.pose.name.clone(),
            also_at: Vec::new(),
            drivers,
            value,
            band: bands.warn,
            error_band: Some(bands.error),
            hard_band: Some(bands.hard),
            extreme: self.m.extreme,
            element,
            covered_by,
            suggest,
        });
    }
}

/// Findings of one pose's metrics (section 9). Severity follows `m.extreme`. Fit degeneracy and
/// the budget are reported by [`Deformer::fit_findings`], which has the fit.
pub fn findings(m: &DeformMetrics, pose: &NamedPose, pose_data: &Pose, spec: &DeformSpec, ctx: &MeasureContext, covered: &[CoveredSpan]) -> Vec<DeformFinding> {
    findings_with(m, pose, pose_data, spec, ctx, covered, &[])
}

/// [`findings`] with the relative rotations of `m.drivers` (from [`Deformer::driver_rotations`]),
/// used for suggestions on parts whose own driver list is empty.
#[allow(clippy::too_many_arguments)]
pub fn findings_with(
    m: &DeformMetrics,
    pose: &NamedPose,
    _pose_data: &Pose,
    spec: &DeformSpec,
    ctx: &MeasureContext,
    covered: &[CoveredSpan],
    driver_rel: &[[f32; 4]],
) -> Vec<DeformFinding> {
    let o = &ctx.options;
    let ex = m.extreme;
    let fallback: Vec<PartDriver> = m
        .drivers
        .iter()
        .enumerate()
        .map(|(k, d)| PartDriver {
            bone: d.bone.clone(),
            angle_deg: d.angle_deg,
            twist_deg: m.driver_twist_deg.get(k).copied().unwrap_or(0.0),
            rotation: driver_rel.get(k).copied().unwrap_or([0.0, 0.0, 0.0, 1.0]),
            parent: None,
        })
        .collect();
    let mut c = Ctx { m, pose, spec, covered, fallback, out: Vec::new() };
    for (part, pm) in &m.parts {
        // Area.
        let part_bands = Bands { warn: o.part_area_warn, error: o.part_area_error, hard: o.extreme_area };
        let vertex_bands = Bands { warn: o.vertex_area_warn, error: o.vertex_area_error, hard: o.extreme_area };
        let part_sev = part_bands.severity(pm.area_ratio, ex);
        if part_sev.is_some() || pm.bad_area_share > o.bad_area_share {
            let lo = pm.worst_low.as_ref().map_or(1.0, |p| p.value);
            let hi = pm.worst_high.as_ref().map_or(1.0, |p| p.value);
            let (value, bands) = if part_sev.is_some() {
                (pm.area_ratio, part_bands)
            } else if (1.0 - lo) >= (hi - 1.0) {
                (lo, vertex_bands)
            } else {
                (hi, vertex_bands)
            };
            let compress = value < 1.0;
            let place = if compress { pm.worst_low.as_ref() } else { pm.worst_high.as_ref() };
            let extreme_vertex = place.and_then(|p| vertex_bands.severity(p.value, ex));
            let severity = [part_sev, extreme_vertex].into_iter().flatten().max().unwrap_or(Severity::Warning);
            let code = if compress { "deform.area_compress" } else { "deform.area_stretch" };
            let element = responsible(spec, code, place);
            let mut ops = Vec::new();
            let s = c.suggest(part, place, element.as_deref());
            s.skin(&mut ops);
            if compress {
                s.volume(&mut ops, 0.75);
            }
            s.helper(&mut ops);
            s.corrective(&mut ops, true);
            c.push(code, severity, part, place, value, bands, element, ops);
        }
        // Volume.
        if let Some(r) = pm.volume_ratio {
            let bands = Bands { warn: o.volume_warn, error: o.volume_error, hard: o.extreme_volume };
            if let Some(severity) = bands.severity(r, ex) {
                let loss = r < 1.0;
                let code = if loss { "deform.volume_loss" } else { "deform.volume_gain" };
                let place = pm.worst_low.as_ref();
                let element = responsible(spec, code, place);
                let mut ops = Vec::new();
                let s = c.suggest(part, place, element.as_deref());
                s.skin(&mut ops);
                if loss {
                    s.volume(&mut ops, ((1.0 - r) / 0.25).clamp(0.25, 1.0));
                }
                s.helper(&mut ops);
                s.corrective(&mut ops, true);
                c.push(code, severity, part, place, r, bands, element, ops);
            }
        }
        // Inverted and collapsed triangles, as shares of the part's triangles.
        let tris = pm.triangles.max(1) as f32;
        if pm.inverted > 0 {
            let share = pm.inverted as f32 / tris;
            let bands = Bands { warn: [0.0, 0.0], error: [0.0, o.inverted_error_share], hard: [0.0, o.extreme_inverted_share] };
            let severity = bands.severity(share, ex).unwrap_or(Severity::Warning);
            let place = pm.worst_inverted.as_ref();
            let element = responsible(spec, "deform.inverted", place);
            let mut ops = Vec::new();
            let s = c.suggest(part, place, element.as_deref());
            s.skin(&mut ops);
            s.corrective(&mut ops, true);
            c.push("deform.inverted", severity, part, place, share, bands, element, ops);
        }
        let collapsed_share = pm.collapsed as f32 / tris;
        if collapsed_share > o.collapsed_warn_share {
            let bands = Bands { warn: [0.0, o.collapsed_warn_share], error: [0.0, f32::MAX], hard: [0.0, f32::MAX] };
            let place = pm.worst_collapsed.as_ref();
            let element = responsible(spec, "deform.collapsed", place);
            let mut ops = Vec::new();
            let s = c.suggest(part, place, element.as_deref());
            s.skin(&mut ops);
            s.corrective(&mut ops, true);
            c.push("deform.collapsed", Severity::Warning, part, place, collapsed_share, bands, element, ops);
        }
        // Runtime against reference.
        if let Some(g) = pm.fit_gap {
            let bands = Bands { warn: [0.0, o.fit_gap_warn], error: [0.0, o.fit_gap_error], hard: [0.0, o.extreme_fit_gap] };
            if let Some(severity) = bands.severity(g, ex) {
                let place = pm.worst_gap.as_ref();
                let element = responsible(spec, "deform.fit_gap", place);
                let mut ops = Vec::new();
                c.suggest(part, place, element.as_deref()).fit_samples(&mut ops);
                c.push("deform.fit_gap", severity, part, place, g, bands, element, ops);
            }
        }
    }
    // Shape deviation: the preserve element shapes the reference, a fit corrective carries it.
    for r in m.regions.values() {
        if r.degenerate {
            continue;
        }
        let bands = Bands { warn: [0.0, r.max_deviation], error: [0.0, 3.0 * r.max_deviation], hard: [0.0, o.extreme_factor * r.max_deviation] };
        let Some(severity) = bands.severity(r.dev_rms, ex) else {
            continue;
        };
        let place = Place { vertex: 0, node: r.node.clone(), t: r.t, value: r.dev_rms, elements: vec![r.element.clone()] };
        let part = r.part.clone();
        let mut ops = Vec::new();
        let s = c.suggest(&part, Some(&place), Some(&r.element));
        s.preserve(&mut ops);
        s.corrective(&mut ops, false);
        c.push("deform.shape_deviation", severity, &part, Some(&place), r.dev_rms, bands, Some(r.element.clone()), ops);
    }
    // New crossings.
    let total: u32 = m.pairs.iter().map(|p| p.new).sum();
    let bands =
        Bands { warn: [0.0, o.new_intersections_warn as f32], error: [0.0, o.new_intersections_error as f32], hard: [0.0, o.extreme_new_intersections as f32] };
    if let Some(severity) = bands.severity(total as f32, ex) {
        if let Some(worst) = m.pairs.iter().max_by(|a, b| a.new.cmp(&b.new).then(b.a.cmp(&a.a))) {
            let part = worst.a.clone();
            let mut ops = Vec::new();
            c.suggest(&part, None, None).deflate(&mut ops, &worst.a, &worst.b);
            c.push("deform.new_intersections", severity, &part, None, total as f32, bands, None, ops);
        }
    }
    // Separation.
    for a in &m.attachments {
        let bands = Bands { warn: [f32::MIN, a.band], error: [f32::MIN, 3.0 * a.band], hard: [f32::MIN, o.extreme_factor * a.band] };
        if let Some(severity) = bands.severity(a.growth, ex) {
            let mut ops = Vec::new();
            c.suggest(&a.child, None, None).corrective(&mut ops, false);
            c.push("deform.separation", severity, &a.child.clone(), None, a.growth, bands, None, ops);
        }
    }
    c.out
}

/// Keep one finding per (validator, part): the worst pose, every other pose in `also_at`.
pub fn merge_findings(all: Vec<DeformFinding>) -> Vec<DeformFinding> {
    let mut groups: BTreeMap<(String, String), Vec<DeformFinding>> = BTreeMap::new();
    for f in all {
        groups.entry((f.code.clone(), f.part.clone())).or_default().push(f);
    }
    groups
        .into_values()
        .filter_map(|mut g| {
            let badness = |f: &DeformFinding| {
                let (lo, hi) = (f.band[0], f.band[1]);
                if f.value < lo {
                    lo - f.value
                } else {
                    f.value - hi
                }
            };
            let best = (0..g.len()).max_by(|&a, &b| g[a].severity.cmp(&g[b].severity).then(badness(&g[a]).total_cmp(&badness(&g[b]))).then(b.cmp(&a)))?;
            let mut f = g.swap_remove(best);
            let mut others: Vec<String> = g.into_iter().map(|x| x.pose).collect();
            others.sort();
            others.dedup();
            f.also_at = others;
            Some(f)
        })
        .collect()
}

/// One validated pose: its metrics (runtime surface) and its findings before merging.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ValidatedPose {
    pub name: String,
    pub metrics: DeformMetrics,
    pub findings: Vec<DeformFinding>,
}

impl Deformer {
    /// `deform.fit_degenerate` and `deform.budget` findings of the fit.
    pub fn fit_findings(&self) -> Result<Vec<DeformFinding>> {
        let fit = self.fit_outcome()?;
        let mut out = Vec::new();
        for d in &fit.degenerate {
            let helper_bone =
                self.rig.bone_index(&d.bone).and_then(|b| self.rig.bones[b].parent).map_or(d.bone.clone(), |p| self.rig.bones[p as usize].id.clone());
            let id = format!("helper-{}-fit", d.node.replace(|c: char| !(c.is_ascii_alphanumeric() || "_.-".contains(c)), "-"));
            let op = DeformOp::AddElement(crate::revise::AddElement {
                element: Element {
                    id: if id.starts_with(|c: char| c.is_ascii_lowercase()) { id } else { format!("e{id}") },
                    note: String::new(),
                    select: Selector {
                        include: vec![Atom { node: Some(d.node.clone()), t: Some(d.t), ..Default::default() }],
                        exclude: Vec::new(),
                        feather: 0.04,
                    },
                    spec: ElementSpec::Helper(HelperElement { helper: HelperSpec::Twist(TwistHelper { bone: helper_bone, count: 2 }) }),
                },
            });
            out.push(DeformFinding {
                id: format!("deform.fit_degenerate@{}@{}", d.node, d.pose),
                code: "deform.fit_degenerate".to_string(),
                severity: Severity::Error,
                part: d.node.clone(),
                region: Some(RegionRef { node: d.node.clone(), t: d.t }),
                pose: d.pose.clone(),
                also_at: Vec::new(),
                drivers: Vec::new(),
                value: d.count as f32,
                band: [0.0, 0.0],
                error_band: None,
                hard_band: None,
                extreme: false,
                element: Some(d.element.clone()),
                covered_by: None,
                suggest: vec![op],
            });
        }
        if !fit.budget.dropped.is_empty() {
            let ids: Vec<String> = fit.budget.dropped.iter().map(|d| d.target.clone()).collect();
            let mut b = self.spec.budget.clone();
            b.max_targets = b.max_targets.saturating_add(ids.len() as u32);
            out.push(DeformFinding {
                id: format!("deform.budget@{}@fit", ids.join("+")),
                code: "deform.budget".to_string(),
                severity: Severity::Warning,
                part: ids.join("+"),
                region: None,
                pose: "fit".to_string(),
                also_at: Vec::new(),
                drivers: Vec::new(),
                value: fit.budget.residual_kept,
                band: [0.0, 0.01],
                error_band: None,
                hard_band: None,
                extreme: false,
                element: None,
                covered_by: None,
                suggest: vec![DeformOp::SetBudget(crate::revise::SetBudget { budget: b })],
            });
        }
        Ok(out)
    }

    /// Measure each pose on the runtime surface and keep its metrics and findings.
    pub fn validate_poses_detailed(&self, poses: &[NamedPose], ctx: &MeasureContext, covered: &[CoveredSpan]) -> Vec<ValidatedPose> {
        poses
            .iter()
            .map(|p| {
                let solved = solve_pose(&self.art, &self.base_rig, &p.state, &Default::default()).pose;
                let metrics = self.measure_pose(&solved, &p.state, ctx);
                let rel = self.driver_rotations(&metrics, &solved);
                let findings = findings_with(&metrics, p, &solved, &self.spec, ctx, covered, &rel);
                ValidatedPose { name: p.name.clone(), metrics, findings }
            })
            .collect()
    }

    /// Run the poses and return one finding per (validator, part, worst pose) plus the fit
    /// findings.
    pub fn validate_poses(&self, poses: &[NamedPose], ctx: &MeasureContext, covered: &[CoveredSpan]) -> Result<Vec<DeformFinding>> {
        let all: Vec<DeformFinding> = self.validate_poses_detailed(poses, ctx, covered).into_iter().flat_map(|v| v.findings).collect();
        let mut out = merge_findings(all);
        out.extend(self.fit_findings()?);
        Ok(out)
    }

    /// Relative rotations of the metrics' driver bones, by driver index.
    pub fn driver_rotations(&self, m: &DeformMetrics, pose: &Pose) -> Vec<[f32; 4]> {
        m.drivers
            .iter()
            .map(|d| match self.base_rig.bone_index(&d.bone) {
                Some(b) => {
                    let bind = &self.base_rig.bones[b].bind_local;
                    rel_rotation(bind, pose.locals.get(b).unwrap_or(bind)).to_array()
                }
                None => [0.0, 0.0, 0.0, 1.0],
            })
            .collect()
    }
}
