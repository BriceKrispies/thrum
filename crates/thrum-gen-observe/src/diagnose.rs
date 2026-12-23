//! The diagnosis report (docs/motion-authoring.md section 3.8): validator episodes merged into
//! findings with content-derived ids, exception coverage, recorded attribution, validated
//! suggestions and context, ordered so reports diff cleanly; and the delta between two reports.

use crate::attribution::recorded;
use crate::constants::Thresholds;
use crate::context::driving_channels;
use crate::deformation::{deformation, DeformationOptions};
use crate::finding::{beat_context, coverage, finding_id, severity_rank, sort_findings, Attribution, Band, Evidence, Interval, MotionFinding};
use crate::sample::SampleSet;
use crate::util::short_hash;
use crate::validators::{keys_either_side, run_validators, Episode};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thrum_gen_core::{Result, Severity};
use thrum_gen_deform::Deformer;
use thrum_gen_motion::{apply_primitive, expand, validate, MotionOp, Performance};

pub const DIAGNOSIS_SCHEMA: &str = "ontogen.motion-diagnosis/1";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counts {
    pub error: usize,
    pub warning: usize,
    pub info: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DiagnosisSummary {
    pub error: usize,
    pub warning: usize,
    pub info: usize,
    pub covered: usize,
    pub stepped_keys: usize,
    /// Findings that are neither `info` nor covered: what needs attention.
    #[serde(default)]
    pub signal: usize,
    /// The five most important findings, one line each, in report order.
    #[serde(default)]
    pub top: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DiagnosisReport {
    pub schema: String,
    pub performance: String,
    pub performance_hash: String,
    pub creature_geometry: String,
    pub rate: f32,
    pub samples: usize,
    pub reference_length_m: f32,
    /// Every constant used, by name.
    pub thresholds: BTreeMap<String, f32>,
    pub summary: DiagnosisSummary,
    pub findings: Vec<MotionFinding>,
}

/// Findings fixed, introduced and unchanged between two reports, by id.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Delta {
    pub fixed: Vec<String>,
    pub introduced: Vec<String>,
    pub unchanged: Vec<String>,
    /// The full record of each introduced finding.
    pub introduced_findings: Vec<MotionFinding>,
    pub counts_before: Counts,
    pub counts_after: Counts,
}

fn counts(r: &DiagnosisReport) -> Counts {
    Counts { error: r.summary.error, warning: r.summary.warning, info: r.summary.info }
}

/// The delta from `before` to `after`.
pub fn delta(before: &DiagnosisReport, after: &DiagnosisReport) -> Delta {
    let ids_b: Vec<&String> = before.findings.iter().map(|f| &f.id).collect();
    let ids_a: Vec<&String> = after.findings.iter().map(|f| &f.id).collect();
    let mut d = Delta { counts_before: counts(before), counts_after: counts(after), ..Default::default() };
    for id in &ids_b {
        if ids_a.contains(id) {
            if !d.unchanged.contains(id) {
                d.unchanged.push((*id).clone());
            }
        } else if !d.fixed.contains(id) {
            d.fixed.push((*id).clone());
        }
    }
    for f in &after.findings {
        if !ids_b.contains(&&f.id) && !d.introduced.contains(&f.id) {
            d.introduced.push(f.id.clone());
            d.introduced_findings.push(f.clone());
        }
    }
    d.fixed.sort();
    d.introduced.sort();
    d.unchanged.sort();
    d
}

impl DiagnosisReport {
    /// The delta of this report against an earlier one.
    pub fn delta_from(&self, before: &DiagnosisReport) -> Delta {
        delta(before, self)
    }
    pub fn finding(&self, id: &str) -> Option<&MotionFinding> {
        self.findings.iter().find(|f| f.id == id)
    }
}

/// True when the op expands and applies to the performance and the result validates.
pub fn op_applies(perf: &Performance, op: &MotionOp) -> bool {
    let mut p = perf.clone();
    let Ok(prims) = expand(&p, op, None) else { return false };
    for o in &prims {
        if apply_primitive(&mut p, o).is_err() {
            return false;
        }
    }
    !validate(&p).iter().any(|d| d.severity == Severity::Error)
}

struct Group {
    validator: String,
    subject: Vec<String>,
    beats: Vec<String>,
    from: f32,
    to: f32,
    worst_t: f32,
    worst_ratio: f32,
    severity: Severity,
    evidence: Vec<Evidence>,
    primary: Vec<String>,
    detail: String,
    suggest: Vec<MotionOp>,
    body_causes: bool,
    coverable: bool,
}

fn ratio_of(e: &Episode) -> f32 {
    e.evidence.first().map_or(0.0, |x| match (x.expected.max, x.expected.min) {
        (Some(m), _) if m > 0.0 => x.value / m,
        (_, Some(m)) if x.value > 0.0 => m / x.value,
        _ => x.value.abs(),
    })
}

/// Merge episodes into findings (section 3.3) and complete each record.
pub fn build_findings(set: &SampleSet, episodes: Vec<Episode>, th: &Thresholds) -> Vec<MotionFinding> {
    let decl = set.declarations();
    let c = set.compiled();
    let art = c.articulation();
    let duration = c.duration();
    let h = set.step;
    let mut groups: BTreeMap<String, Group> = BTreeMap::new();
    for e in episodes {
        let (mut from, mut to) = (e.from_s.min(e.to_s), e.to_s.max(e.from_s));
        if to - from < 1e-6 {
            if from + h <= duration {
                to = from + h;
            } else {
                from = (to - h).max(0.0);
            }
        }
        let mut subject = e.subject.clone();
        subject.sort();
        subject.dedup();
        let beats = decl.beats_touching(from, to);
        let id = finding_id(&e.validator, &subject, &beats);
        let r = ratio_of(&e);
        match groups.get_mut(&id) {
            Some(g) => {
                g.from = g.from.min(from);
                g.to = g.to.max(to);
                if severity_rank(e.severity) < severity_rank(g.severity) {
                    g.severity = e.severity;
                }
                if r > g.worst_ratio {
                    g.worst_ratio = r;
                    g.worst_t = e.worst_t;
                    g.detail = e.detail.clone();
                }
                g.evidence.extend(e.evidence);
                for p in e.primary {
                    if !g.primary.contains(&p) {
                        g.primary.push(p);
                    }
                }
                for op in e.suggest {
                    if !g.suggest.contains(&op) {
                        g.suggest.push(op);
                    }
                }
                g.body_causes |= e.body_causes;
                g.coverable &= e.coverable;
            }
            None => {
                groups.insert(
                    id,
                    Group {
                        validator: e.validator,
                        subject,
                        beats,
                        from,
                        to,
                        worst_t: e.worst_t,
                        worst_ratio: r,
                        severity: e.severity,
                        evidence: e.evidence,
                        primary: e.primary,
                        detail: e.detail,
                        suggest: e.suggest,
                        body_causes: e.body_causes,
                        coverable: e.coverable,
                    },
                );
            }
        }
    }
    let perf = set.performance();
    let mut out = Vec::new();
    for (id, g) in groups {
        let mut evidence = g.evidence;
        let mut severity = g.severity;
        let mut covered_by = None;
        if g.coverable {
            let cov = coverage(art, &decl.exceptions, &g.validator, &g.subject, g.from, g.to);
            if let Some(e) = cov.covered_by {
                covered_by = Some(e);
                severity = Severity::Info;
            } else if let Some((_, f)) = cov.overlap {
                evidence.push(Evidence { metric: "exception_overlap".into(), value: f, expected: Band::min(1.0), at_s: g.from });
            }
        }
        let mut responsible = g.primary.clone();
        if g.body_causes {
            let (r, ev) = recorded(set, &g.primary, &g.subject, g.from, g.to, g.worst_t, th);
            responsible = r;
            evidence.extend(ev);
        }
        if responsible.is_empty() && g.validator != "numeric.non_finite" {
            for s in &g.subject {
                let chs = driving_channels(art, c.rig(), s);
                for k in keys_either_side(decl, &chs, g.worst_t) {
                    if !responsible.contains(&k) {
                        responsible.push(k);
                    }
                }
            }
            if responsible.is_empty() {
                responsible = decl.active_layers(g.worst_t);
            }
            if responsible.is_empty() {
                responsible = decl.layers.iter().map(|l| l.id.clone()).collect();
            }
        }
        let suggest: Vec<MotionOp> = g.suggest.into_iter().filter(|op| op_applies(perf, op)).collect();
        let summary = format!("{} {} during {}", g.subject.join(", "), g.detail, g.beats.join(", "));
        out.push(MotionFinding {
            id,
            validator: g.validator,
            severity,
            summary,
            subject: g.subject,
            interval: Interval { from_s: g.from, to_s: g.to, beats: g.beats.clone() },
            evidence,
            responsible,
            attribution: Attribution::Recorded,
            covered_by,
            context: beat_context(decl, &g.beats),
            suggest,
        });
    }
    sort_findings(&mut out);
    out
}

fn report_of(set: &SampleSet, th: &Thresholds, findings: Vec<MotionFinding>, stepped: usize) -> DiagnosisReport {
    let mut summary = DiagnosisSummary { stepped_keys: stepped, ..Default::default() };
    for f in &findings {
        match f.severity {
            Severity::Error => summary.error += 1,
            Severity::Warning => summary.warning += 1,
            Severity::Info => summary.info += 1,
        }
        if f.covered_by.is_some() {
            summary.covered += 1;
        }
        if f.covered_by.is_none() && f.severity != Severity::Info {
            summary.signal += 1;
            if summary.top.len() < 5 {
                let sev = serde_json::to_value(f.severity).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
                summary.top.push(format!("{sev} {}: {}", f.validator, f.summary));
            }
        }
    }
    let art = set.compiled().articulation();
    DiagnosisReport {
        schema: DIAGNOSIS_SCHEMA.into(),
        performance: set.performance().id.clone(),
        performance_hash: short_hash(set.performance(), 16),
        creature_geometry: format!("{}:{}", art.signature, art.proportion_key),
        rate: 1.0 / set.step,
        samples: set.times.len(),
        reference_length_m: set.reference_length(),
        thresholds: th.used().clone(),
        summary,
        findings,
    }
}

/// Run every validator over the sample set.
pub fn diagnose(set: &SampleSet, th: &Thresholds) -> Result<DiagnosisReport> {
    let (episodes, stepped) = run_validators(set, th)?;
    let findings = build_findings(set, episodes, th);
    Ok(report_of(set, th, findings, stepped))
}

/// Run every validator plus the deformation validators on the performance's own poses.
pub fn diagnose_with_deform(set: &SampleSet, th: &Thresholds, deformer: &Deformer, opts: &DeformationOptions) -> Result<DiagnosisReport> {
    let (mut episodes, stepped) = run_validators(set, th)?;
    let report = deformation(set, deformer, opts)?;
    let decl = set.declarations();
    for f in &report.findings {
        let t = report.poses.iter().find(|(n, _)| *n == f.pose).map_or(0.0, |p| p.1);
        let channels: Vec<String> = set.frames[set.nearest(t)]
            .channels
            .iter()
            .enumerate()
            .filter(|(i, v)| {
                let id = thrum_gen_perform::ChannelId(*i as u32);
                **v != set.compiled().channel_neutral(id)
            })
            .map(|(i, _)| set.compiled().channel_name(thrum_gen_perform::ChannelId(i as u32)).to_string())
            .collect();
        let mut primary = keys_either_side(decl, &channels, t);
        primary.truncate(1);
        if let Some(e) = &f.element {
            primary.push(e.clone());
        }
        let metric = f.code.strip_prefix("deform.").unwrap_or(&f.code).to_string();
        let mut e = Episode {
            validator: f.code.clone(),
            severity: if f.covered_by.is_some() { Severity::Info } else { f.severity },
            subject: vec![f.part.clone()],
            from_s: t,
            to_s: t,
            worst_t: t,
            evidence: vec![Evidence { metric, value: f.value, expected: Band { min: Some(f.band[0]), max: Some(f.band[1]) }, at_s: t }],
            primary,
            detail: format!("deforms out of band at pose {}", f.pose),
            suggest: Vec::new(),
            body_causes: false,
            coverable: true,
        };
        if let Some(k) = e.primary.first().and_then(|id| decl.pose_key(id)) {
            e.suggest.push(MotionOp::ScalePose { source: k.source.clone(), pose: k.id.clone(), channels: Vec::new(), factor: 0.8, about: None });
        }
        episodes.push(e);
    }
    let findings = build_findings(set, episodes, th);
    Ok(report_of(set, th, findings, stepped))
}
