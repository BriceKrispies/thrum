//! Category F, deformation: the skinned mesh over a fixed pose set, against the bind pose.
//!
//! The poses are a walk cycle in four phases, `sit`, `rest` and the emotions `happiness` and
//! `anger` on `idle` (the capture command's deformation set); a pose the species does not support
//! is skipped and reported. The mesh is skinned the way the renderer does it: the pose from
//! `Synthesizer::pose`, clamped to the joint limits, then `skin_matrices` and `deform_positions`.
//!
//! * `deformation.area_change`: the part's surface area in the pose over its bind area, a proxy
//!   for volume loss or blow-up. Band: [`bands::AREA_RATIO`] (default); an error below half.
//! * `deformation.new_intersections`: crossing face pairs the pose adds to a part, counting only
//!   pairs the body plan does not explain (see [`unexpected_crossings`]). Band: at most
//!   [`bands::NEW_INTERSECTIONS`] more than in the bind pose (default).
//! * `deformation.separation`: a child part's distance to its parent's surface in the pose over
//!   the bind distance. Band: at most the attachment tolerance more than in the bind pose.
//!
//! One finding per part and validator, naming the worst pose.

use super::validators::{attachment_pairs_to_options, bands, unexpected_crossings, AttachPair, Inputs};
use crate::synth::{Artifacts, Synthesizer};
use serde::Serialize;
use std::collections::BTreeMap;
use thrum_gen_core::{AnimationRequest, Emotion, MeshData, Result, Severity};
use thrum_gen_design::{Band, Category, Evidence, Finding};
use thrum_gen_mesh::analysis::{analyse, AnalysisOptions, MeshAnalysis};

/// Measurements of the mesh in one pose.
pub struct PoseResult {
    pub name: String,
    pub analysis: MeshAnalysis,
}

/// What one pose did, for the command's output.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PoseSummary {
    pub pose: String,
    pub crossing_pairs: u32,
    pub smallest_area_ratio: f32,
    pub largest_area_ratio: f32,
}

/// The pose set, as requests, and the names of the poses the species cannot do.
pub fn pose_set(art: &Artifacts) -> (Vec<(String, AnimationRequest)>, Vec<String>) {
    let at = |animation: &str, time: f32| AnimationRequest { animation: animation.to_string(), time, ..AnimationRequest::default() };
    let supported = |a: &str| art.animations.iter().any(|x| x == a);
    let mut poses = Vec::new();
    let mut skipped = Vec::new();
    if supported("walk") {
        let cycle = thrum_gen_animation::clip_duration(&art.geometry.rig, &art.geometry.graph, &art.anim_params, "walk").unwrap_or(1.0);
        for k in 0..4 {
            poses.push((format!("walk-{k}"), at("walk", cycle * k as f32 / 4.0)));
        }
    } else {
        skipped.push("walk".to_string());
    }
    for animation in ["sit", "rest"] {
        if supported(animation) {
            poses.push((animation.to_string(), at(animation, 3.0)));
        } else {
            skipped.push(animation.to_string());
        }
    }
    for emotion in ["happiness", "anger"] {
        if supported("idle") {
            let mut r = at("idle", 1.0);
            r.emotion = Some(Emotion { name: emotion.to_string(), intensity: 1.0 });
            poses.push((format!("emotion-{emotion}"), r));
        } else {
            skipped.push(format!("emotion-{emotion}"));
        }
    }
    (poses, skipped)
}

/// Skin the mesh in each pose and measure it (without the thickness rays).
pub fn measure_poses(art: &Artifacts, pairs: &[AttachPair]) -> Result<(Vec<PoseResult>, Vec<String>)> {
    let (poses, skipped) = pose_set(art);
    let mesh = &art.geometry.mesh;
    let options = AnalysisOptions { thickness_samples: 0, attachments: attachment_pairs_to_options(pairs), ..AnalysisOptions::default() };
    let mut out = Vec::new();
    for (name, request) in poses {
        let mut pose = Synthesizer::pose(art, &request)?;
        thrum_gen_rig::clamp_pose(&art.geometry.rig, &mut pose);
        let skin = thrum_gen_rig::skin_matrices(&art.geometry.rig, &pose);
        let posed = MeshData {
            positions: thrum_gen_rig::deform_positions(mesh, &skin),
            indices: mesh.indices.clone(),
            part_ids: mesh.part_ids.clone(),
            vertex_part: mesh.vertex_part.clone(),
            parts: mesh.parts.clone(),
            ..MeshData::default()
        };
        out.push(PoseResult { name, analysis: analyse(&posed, &options) });
    }
    Ok((out, skipped))
}

/// Deformation findings from the pose measurements against the bind measurements in `inp`.
pub fn deformation_findings(inp: &Inputs, pairs: &[AttachPair], poses: &[PoseResult]) -> (Vec<Finding>, Vec<PoseSummary>) {
    let mut out = Vec::new();
    let bind = inp.analysis;
    let bind_crossings = unexpected_crossings(bind, inp, pairs);
    let tol = (bands::ATTACH_GAP_FRACTION * bind.diagonal).max(1.0e-4);
    // Worst pose per part: (value, pose).
    let mut area: BTreeMap<&str, (f32, &str)> = BTreeMap::new();
    let mut crossings: BTreeMap<String, (u32, &str)> = BTreeMap::new();
    let mut separation: BTreeMap<&str, (f32, &str)> = BTreeMap::new();
    let mut summaries = Vec::new();
    for pose in poses {
        let crossing = unexpected_crossings(&pose.analysis, inp, pairs);
        let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
        for p in &bind.parts {
            let Some(q) = pose.analysis.part(&p.id) else { continue };
            if p.faces < bands::MIN_FACES || p.area <= 0.0 {
                continue;
            }
            let ratio = q.area / p.area;
            lo = lo.min(ratio);
            hi = hi.max(ratio);
            let distance = |r: f32| (r - 1.0).abs();
            if area.get(p.id.as_str()).is_none_or(|(w, _)| distance(ratio) > distance(*w)) {
                area.insert(p.id.as_str(), (ratio, pose.name.as_str()));
            }
        }
        for (id, &n) in &crossing {
            let gained = n.saturating_sub(bind_crossings.get(id).copied().unwrap_or(0));
            if crossings.get(id).is_none_or(|(w, _)| gained > *w) {
                crossings.insert(id.clone(), (gained, pose.name.as_str()));
            }
        }
        for a in &pose.analysis.attachments {
            let before = bind.attachment(&a.child, &a.parent).map_or(0.0, |b| b.gap);
            let grown = a.gap - before;
            if separation.get(a.child.as_str()).is_none_or(|(w, _)| grown > *w) {
                separation.insert(a.child.as_str(), (grown, pose.name.as_str()));
            }
        }
        summaries.push(PoseSummary {
            pose: pose.name.clone(),
            crossing_pairs: crossing.values().sum(),
            smallest_area_ratio: if lo.is_finite() { lo } else { 1.0 },
            largest_area_ratio: if hi.is_finite() { hi } else { 1.0 },
        });
    }

    let (lo_band, hi_band) = bands::AREA_RATIO;
    for (id, (ratio, pose)) in &area {
        if *ratio >= lo_band && *ratio <= hi_band {
            continue;
        }
        let severity = if *ratio < 0.5 { Severity::Error } else { Severity::Warning };
        let summary = format!(
            "in the `{pose}` pose the surface area of `{id}` is {:.0}% of its bind area (volume {})",
            100.0 * ratio,
            if *ratio < 1.0 { "loss" } else { "blow-up" }
        );
        if let Some(mut f) = inp.finding("deformation.area_change", id, Category::Deformation, severity, 0.75, summary) {
            f = f.evidence(Evidence::measured("area_ratio", *ratio, Band(lo_band, hi_band))).evidence(Evidence::note(format!("worst pose: {pose}")));
            f.verification.note = format!("rerun and compare the `{pose}` pose");
            out.push(f);
        }
    }
    for (id, (gained, pose)) in &crossings {
        if *gained <= bands::NEW_INTERSECTIONS {
            continue;
        }
        let summary = format!("in the `{pose}` pose `{id}` crosses {gained} more face pairs than in the bind pose");
        if let Some(mut f) = inp.finding("deformation.new_intersections", id, Category::Deformation, Severity::Warning, 0.75, summary) {
            f = f
                .evidence(Evidence::measured("new_crossing_pairs", *gained as f32, Band(0.0, bands::NEW_INTERSECTIONS as f32)))
                .evidence(Evidence::note(format!("worst pose: {pose}")));
            f.verification.note = format!("rerun and compare the `{pose}` pose");
            out.push(f);
        }
    }
    for (id, (grown, pose)) in &separation {
        if *grown <= tol {
            continue;
        }
        let summary = format!("in the `{pose}` pose `{id}` moves {grown:.4} m further from its parent than in the bind pose");
        if let Some(mut f) = inp.finding("deformation.separation", id, Category::Deformation, Severity::Error, 0.8, summary) {
            f = f.evidence(Evidence::measured("gap_growth_m", *grown, Band(0.0, tol))).evidence(Evidence::note(format!("worst pose: {pose}")));
            f.verification.note = format!("rerun and compare the `{pose}` pose");
            out.push(f);
        }
    }
    (out, summaries)
}
