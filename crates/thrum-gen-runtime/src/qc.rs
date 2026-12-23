//! Quality control of one creature in five groups: structural, functional, visual, developmental
//! and expressive (docs/organism.md, section 9; docs/verification.md).
//!
//! Each group has *hard constraints* (a check passes or fails; a failure is a defect) and
//! *heuristics* (numbers with an acceptable range, flagged `warn` outside it and never used to
//! reject anything). QC never regenerates, repairs or rerolls a creature: it measures what the
//! pipeline produced and names the node, animation or emotion at fault in `subjects`.
//!
//! Only the visual group needs a renderer. Without one it reports `skipped: no renderer: ...`;
//! the other four groups run on the CPU.

use crate::creature;
use crate::eval;
use crate::session::{ArtInfo, Session};
use crate::silhouette::{self, Mask, SilhouetteStats};
use crate::synth::{Artifacts, SynthOptions, Synthesizer};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use thrum_gen_anatomy::{body_metrics, CONTACT_PRESSURE_LIMIT, LIMB_STRESS_LIMIT, NECK_STRESS_LIMIT};
use thrum_gen_core::{
    has_errors, AnatomyGraph, AnimationRequest, CreatureDocument, Diagnostic, Emotion, JointKind, MeshQuality, Result, Severity, StructureKind, Transform,
};
use thrum_gen_render::{id_color, Overlays, RenderPassKind, ViewPreset};

/// Smallest total rotation (degrees, summed over the face control bones) an emotion must add to the
/// face before it counts as visible.
pub const FACE_DISPLACEMENT_MIN: f32 = 1.0;
/// The same for the body-language bones.
pub const BODY_DISPLACEMENT_MIN: f32 = 1.0;
/// Smallest pose-space distance (degrees, root-sum-square over all bones) between two emotions.
pub const EMOTION_DISTANCE_MIN: f32 = 1.5;
/// Smallest relative change of the head/trunk or limb/trunk length ratio between infancy and
/// adulthood for the change to count as more than uniform scaling.
pub const PROPORTION_CHANGE_MIN: f32 = 0.05;
/// Mass may shrink by at most this share between consecutive stages before the elder years.
pub const MASS_SLACK: f32 = 0.01;
/// Time (seconds) at which emotions are compared; idle breathing is in the same phase for both poses.
pub const EXPRESSION_TIME: f32 = 0.7;

/// One hard constraint.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Check {
    pub id: String,
    pub passed: bool,
    pub detail: String,
    /// Nodes, bones, animations, emotions or stages at fault (empty when it passed).
    pub subjects: Vec<String>,
}

/// One measured number with its acceptable range.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Heuristic {
    pub id: String,
    pub value: f64,
    /// Inclusive acceptable range `[lo, hi]`.
    pub range: [f64; 2],
    /// `pass` inside the range, `warn` outside it.
    pub status: &'static str,
    pub detail: String,
    pub subject: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Group {
    pub name: &'static str,
    /// `pass`, `fail` (a hard constraint failed) or `skipped`.
    pub status: &'static str,
    pub skipped: Option<String>,
    pub hard: Vec<Check>,
    pub heuristics: Vec<Heuristic>,
    pub notes: Vec<String>,
    /// Raw measurements behind the checks.
    pub data: Value,
}

#[derive(Clone, Debug, Serialize)]
pub struct QcReport {
    /// True when no hard constraint of any group that ran failed.
    pub passed: bool,
    pub groups: Vec<Group>,
    /// `<group>.<check>` of every failed hard constraint.
    pub hard_failures: Vec<String>,
    /// `<group>.<heuristic>` of every heuristic outside its range.
    pub warnings: Vec<String>,
    /// `<group>` names that did not run, with the reason in the group.
    pub skipped: Vec<String>,
    pub art: ArtInfo,
}

#[derive(Clone, Debug)]
pub struct QcOptions {
    pub quality: MeshQuality,
    /// Side of the square renders the visual group measures.
    pub size: u32,
    /// Whether the visual group may use the renderer.
    pub render: bool,
}

impl Default for QcOptions {
    fn default() -> Self {
        QcOptions { quality: MeshQuality::Medium, size: 256, render: true }
    }
}

fn check(id: &str, passed: bool, detail: impl Into<String>, subjects: Vec<String>) -> Check {
    Check { id: id.to_string(), passed, detail: detail.into(), subjects: if passed { Vec::new() } else { subjects } }
}

fn heuristic(id: &str, value: f64, range: [f64; 2], detail: impl Into<String>, subject: Option<&str>) -> Heuristic {
    let inside = value.is_finite() && value >= range[0] && value <= range[1];
    Heuristic { id: id.to_string(), value, range, status: if inside { "pass" } else { "warn" }, detail: detail.into(), subject: subject.map(str::to_string) }
}

fn group(name: &'static str, hard: Vec<Check>, heuristics: Vec<Heuristic>, notes: Vec<String>, data: Value) -> Group {
    let status = if hard.iter().all(|c| c.passed) { "pass" } else { "fail" };
    Group { name, status, skipped: None, hard, heuristics, notes, data }
}

fn skipped(name: &'static str, reason: impl Into<String>) -> Group {
    Group { name, status: "skipped", skipped: Some(reason.into()), hard: Vec::new(), heuristics: Vec::new(), notes: Vec::new(), data: Value::Null }
}

fn join(list: &[String]) -> String {
    list.join(", ")
}

fn error_text(diags: &[Diagnostic]) -> String {
    diags.iter().filter(|d| d.severity == Severity::Error).map(|d| format!("{}: {}", d.code, d.message)).collect::<Vec<_>>().join("; ")
}

fn error_subjects(diags: &[Diagnostic]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for s in diags.iter().filter(|d| d.severity == Severity::Error).flat_map(|d| d.subjects.iter()) {
        if !out.contains(s) {
            out.push(s.clone());
        }
    }
    out
}

/// Evaluate all five groups for a creature.
pub fn run(session: &mut Session, doc: &CreatureDocument, opts: &QcOptions) -> Result<QcReport> {
    let art = session.synth.synthesize(doc, SynthOptions::new(opts.quality, session.eval_texture_size))?;
    let groups =
        vec![structural(session, doc, &art, opts)?, functional(&art), visual(session, doc, &art, opts)?, developmental(session, doc)?, expressive(doc, &art)];
    let mut hard_failures = Vec::new();
    let mut warnings = Vec::new();
    let mut skipped_groups = Vec::new();
    for g in &groups {
        if g.skipped.is_some() {
            skipped_groups.push(g.name.to_string());
        }
        for c in g.hard.iter().filter(|c| !c.passed) {
            hard_failures.push(format!("{}.{}", g.name, c.id));
        }
        for h in g.heuristics.iter().filter(|h| h.status == "warn") {
            warnings.push(format!("{}.{}", g.name, h.id));
        }
    }
    Ok(QcReport { passed: hard_failures.is_empty(), groups, hard_failures, warnings, skipped: skipped_groups, art: session.art_info() })
}

// ---------------------------------------------------------------- structural

fn structural(session: &mut Session, doc: &CreatureDocument, art: &Artifacts, opts: &QcOptions) -> Result<Group> {
    let g = &art.geometry;
    let mut hard = Vec::new();

    let errors = error_text(&g.report.diagnostics);
    hard.push(check(
        "mesh.validation",
        errors.is_empty(),
        if errors.is_empty() { format!("{} vertices, {} triangles, no errors", g.report.vertices, g.report.triangles) } else { errors },
        error_subjects(&g.report.diagnostics),
    ));
    let expected = 1 + g.mesh.parts.len();
    let actual = g.report.connected_components as usize;
    hard.push(check(
        "mesh.components",
        actual == expected,
        format!("{actual} connected components; {expected} expected (the body plus {} parts)", g.mesh.parts.len()),
        g.mesh.parts.iter().map(|p| p.name.clone()).collect(),
    ));
    for (id, what, diags) in [("rig.validation", "rig", &g.rig_diagnostics), ("skin.validation", "skin", &g.skin_diagnostics)] {
        let failed = has_errors(diags);
        hard.push(check(id, !failed, if failed { error_text(diags) } else { format!("{what} valid ({} bones)", g.rig.bones.len()) }, error_subjects(diags)));
    }

    let mut outside = Vec::new();
    for bone in g.rig.bones.iter().filter(|b| b.parent.is_some()) {
        let axes: &[usize] = match bone.joint.kind {
            JointKind::Fixed => &[],
            JointKind::Hinge => &[0],
            JointKind::Ball => &[0, 1, 2],
        };
        if axes.iter().any(|&k| bone.joint.min_deg[k] > 1e-3 || bone.joint.max_deg[k] < -1e-3) {
            outside.push(bone.id.clone());
        }
    }
    let mut bind = thrum_gen_rig::bind_pose(&g.rig);
    let clamps = thrum_gen_rig::clamp_pose(&g.rig, &mut bind);
    hard.push(check(
        "rig.joint_limits_contain_bind",
        outside.is_empty() && clamps == 0,
        if outside.is_empty() && clamps == 0 {
            "every joint's limits contain its bind rotation".to_string()
        } else {
            format!("bind pose excluded by the limits of: {}; {clamps} bones clamped in the bind pose", join(&outside))
        },
        outside,
    ));

    let tex = session.eval_texture_size;
    let names: Vec<String> = art.animations.iter().filter(|a| a.as_str() == "idle").cloned().collect();
    let built = crate::commands::render_cmds::build_glb(session, doc, SynthOptions::new(opts.quality, tex), Some(names.as_slice()), 8.0)?;
    let report = thrum_gen_export::validate_glb(&built.bytes);
    hard.push(check(
        "glb.structure",
        report.valid,
        if report.valid { format!("{} bytes, structurally valid", built.bytes.len()) } else { error_text(&report.errors) },
        error_subjects(&report.errors),
    ));
    let metadata: Vec<&Diagnostic> = report.errors.iter().chain(report.warnings.iter()).filter(|d| d.code.starts_with("glb.metadata")).collect();
    hard.push(check(
        "glb.metadata",
        metadata.is_empty(),
        if metadata.is_empty() {
            "the GLB metadata follows ontogen.glb-metadata/1".to_string()
        } else {
            metadata.iter().map(|d| format!("{}: {}", d.code, d.message)).collect::<Vec<_>>().join("; ")
        },
        metadata.iter().flat_map(|d| d.subjects.clone()).collect(),
    ));

    let data = json!({ "vertices": g.report.vertices, "triangles": g.report.triangles, "components": actual, "parts": g.mesh.parts.len(),
        "bones": g.rig.bones.len(), "glb_bytes": built.bytes.len() });
    Ok(group("structural", hard, Vec::new(), Vec::new(), data))
}

// ---------------------------------------------------------------- functional

/// Signed distance from `p` to the nearest edge of a convex polygon, positive inside.
pub fn polygon_margin(poly: &[[f32; 2]], p: [f32; 2]) -> f32 {
    let n = poly.len();
    let mut area = 0.0f32;
    for i in 0..n {
        let (a, b) = (poly[i], poly[(i + 1) % n]);
        area += a[0] * b[1] - b[0] * a[1];
    }
    let orientation = if area < 0.0 { -1.0 } else { 1.0 };
    let mut margin = f32::MAX;
    for i in 0..n {
        let (a, b) = (poly[i], poly[(i + 1) % n]);
        let e = [b[0] - a[0], b[1] - a[1]];
        let len = (e[0] * e[0] + e[1] * e[1]).sqrt().max(1e-9);
        margin = margin.min(orientation * (e[0] * (p[1] - a[1]) - e[1] * (p[0] - a[0])) / len);
    }
    margin
}

fn functional(art: &Artifacts) -> Group {
    let g = &art.geometry;
    let m = body_metrics(&g.graph);
    let mut hard = Vec::new();
    let mut heuristics = Vec::new();
    let mut notes = Vec::new();

    let com = [m.center_of_mass[0], m.center_of_mass[2]];
    if m.support_polygon.len() >= 3 {
        let margin = polygon_margin(&m.support_polygon, com);
        let (lo, hi) = m
            .support_polygon
            .iter()
            .fold(([f32::MAX; 2], [f32::MIN; 2]), |(lo, hi), p| ([lo[0].min(p[0]), lo[1].min(p[1])], [hi[0].max(p[0]), hi[1].max(p[1])]));
        let extent = (hi[0] - lo[0]).max(hi[1] - lo[1]).max(1e-6);
        hard.push(check(
            "balance",
            margin >= 0.0,
            format!("centre of mass is {:.3} m {} the support polygon", margin.abs(), if margin >= 0.0 { "inside" } else { "outside" }),
            vec!["center_of_mass".to_string()],
        ));
        heuristics.push(heuristic(
            "stability_margin",
            f64::from(margin / extent),
            [0.02, 1.0],
            "distance of the centre of mass to the nearest edge of the support polygon, relative to the polygon's extent",
            None,
        ));
    } else {
        notes.push(format!("the support polygon has {} points: balance cannot be judged", m.support_polygon.len()));
    }

    let over = |map: &BTreeMap<String, f32>, limit: f32| -> Vec<String> { map.iter().filter(|(_, v)| **v > limit).map(|(k, _)| k.clone()).collect() };
    let (stress_over, pressure_over) = (over(&m.limb_stress, LIMB_STRESS_LIMIT), over(&m.contact_pressure, CONTACT_PRESSURE_LIMIT));
    hard.push(check(
        "limb_load",
        stress_over.is_empty(),
        format!("limb stress is within {:.0} kPa in every supporting limb", LIMB_STRESS_LIMIT / 1000.0),
        stress_over,
    ));
    hard.push(check(
        "contact_pressure",
        pressure_over.is_empty(),
        format!("ground pressure under every foot is within {:.0} kPa", CONTACT_PRESSURE_LIMIT / 1000.0),
        pressure_over,
    ));
    let neck_ok = m.neck_stress.is_none_or(|s| s <= NECK_STRESS_LIMIT);
    hard.push(check(
        "neck_load",
        neck_ok,
        match m.neck_stress {
            Some(s) => format!("bending stress at the neck root is {:.0} kPa (limit {:.0} kPa)", s / 1000.0, NECK_STRESS_LIMIT / 1000.0),
            None => "no neck".to_string(),
        },
        vec!["neck".to_string()],
    ));
    let top = |map: &BTreeMap<String, f32>, limit: f32| {
        map.iter().map(|(k, v)| (k.clone(), v / limit)).fold(None, |best: Option<(String, f32)>, c| match best {
            Some(b) if b.1 >= c.1 => Some(b),
            _ => Some(c),
        })
    };
    if let Some((node, u)) = top(&m.limb_stress, LIMB_STRESS_LIMIT) {
        heuristics.push(heuristic("limb_stress_utilisation", f64::from(u), [0.0, 1.0], "largest limb stress over its limit", Some(&node)));
    }
    if let Some((node, u)) = top(&m.contact_pressure, CONTACT_PRESSURE_LIMIT) {
        heuristics.push(heuristic("contact_pressure_utilisation", f64::from(u), [0.0, 1.0], "largest ground pressure over its limit", Some(&node)));
    }
    if let Some(s) = m.neck_stress {
        heuristics.push(heuristic("neck_stress_utilisation", f64::from(s / NECK_STRESS_LIMIT), [0.0, 1.0], "neck bending stress over its limit", Some("neck")));
    }
    heuristics.push(heuristic("mass_kg", f64::from(m.mass_kg), [0.05, 2000.0], "estimated mass from volume and tissue density", None));

    let walk = art.animations.iter().any(|a| a == "walk");
    let mut motion = Value::Null;
    if walk {
        match thrum_gen_animation::motion_report(&g.rig, &g.graph, &art.anim_params, "walk") {
            Ok(r) => {
                hard.push(check(
                    "walk",
                    r.issues.is_empty(),
                    if r.issues.is_empty() {
                        format!(
                            "walk: rms foot slide {:.4} m/s, deepest penetration {:.4} m, {} joint clamps",
                            r.rms_foot_slide,
                            r.feet.iter().map(|f| f.max_penetration).fold(0.0, f32::max),
                            r.joint_limit_clamps
                        )
                    } else {
                        format!("walk problems: {}", join(&r.issues))
                    },
                    {
                        let mut s = vec!["walk".to_string()];
                        s.extend(r.feet.iter().filter(|f| f.max_stance_slide > 0.0 && r.issues.iter().any(|i| i == "foot_slide")).map(|f| f.leg.clone()));
                        s
                    },
                ));
                heuristics.push(heuristic(
                    "walk_rms_foot_slide",
                    f64::from(r.rms_foot_slide),
                    [0.0, 0.01],
                    "root-mean-square speed of planted feet (m/s)",
                    Some("walk"),
                ));
                motion = serde_json::to_value(&r).unwrap_or(Value::Null);
            }
            Err(e) => hard.push(check("walk", false, format!("{}: {}", e.code, e.message), vec!["walk".to_string()])),
        }
    } else {
        notes.push("the species has no `walk` animation: the motion check was not run".to_string());
    }

    let data = json!({
        "mass_kg": m.mass_kg, "center_of_mass": m.center_of_mass, "support_polygon": m.support_polygon, "load_share": m.load_share,
        "contact_pressure": m.contact_pressure, "limb_stress": m.limb_stress, "head_mass_kg": m.head_mass_kg, "neck_stress": m.neck_stress,
        "walk_motion": motion,
    });
    group("functional", hard, heuristics, notes, data)
}

// -------------------------------------------------------------------- visual

/// Acceptable ranges of the silhouette heuristics for a body plan family.
struct Ranges {
    aspect_side: [f64; 2],
    protrusions_side: [f64; 2],
    leg_gap: [f64; 2],
}

fn ranges_for(upright: bool) -> Ranges {
    if upright {
        Ranges { aspect_side: [0.3, 1.4], protrusions_side: [2.0, 12.0], leg_gap: [0.05, 0.85] }
    } else {
        Ranges { aspect_side: [0.9, 3.0], protrusions_side: [3.0, 14.0], leg_gap: [0.08, 0.85] }
    }
}

/// Measure the silhouette of a creature from one view (orthographic, bind pose, shared framing).
pub fn silhouette_of(session: &mut Session, doc: &CreatureDocument, view: ViewPreset, size: u32, quality: MeshQuality) -> Result<(SilhouetteStats, Mask)> {
    let image = eval::shot(session, &eval::Shot::new(doc, eval::ortho(view), RenderPassKind::Silhouette, size, quality))?;
    let mask = Mask::from_silhouette(&image);
    let stats = silhouette::analyse(&mask)
        .ok_or_else(|| thrum_gen_core::OntogenError::new("qc.empty_silhouette", "the silhouette render shows no creature").subject(doc.creature_id.clone()))?;
    Ok((stats, mask))
}

/// Mean agreement of the structures' section shapes with the shape-language formulas of
/// docs/geometry.md. Returns the score `0..1`, the per-structure comparisons and the shape axes.
pub fn shape_language_score(doc: &CreatureDocument, graph: &AnatomyGraph) -> (Option<f32>, Vec<Value>) {
    let axis = |n: &str| doc.genome.traits.get(&format!("shape.{n}")).map(|v| v.to_f32());
    let (Some(round), Some(angular), Some(heft)) = (axis("round"), axis("angular"), axis("heft")) else {
        return (None, Vec::new());
    };
    let mut rows: Vec<(String, f32, f32, f32)> = Vec::new();
    // Muzzle: the end of the head's muzzle segment.
    if let Some(head) = graph.nodes.iter().find(|n| n.kind == StructureKind::Head) {
        if let Some(seg) = head.segments.iter().find(|s| s.id.ends_with("muzzle")) {
            rows.push((format!("{}.muzzle.square", head.id), seg.shape_end.square, (0.1 + 0.35 * heft + 0.3 * angular - 0.25 * round).clamp(0.0, 0.7), 0.15));
            rows.push((format!("{}.muzzle.pinch_top", head.id), seg.shape_end.pinch_top, 0.15 + 0.25 * angular, 0.15));
        }
    }
    // Limbs: the section squareness of the first segment.
    let limbs: Vec<f32> =
        graph.nodes.iter().filter(|n| n.kind == StructureKind::Limb).filter_map(|n| n.segments.first().map(|s| s.shape_start.square)).collect();
    if !limbs.is_empty() {
        rows.push((
            "limbs.square".to_string(),
            limbs.iter().sum::<f32>() / limbs.len() as f32,
            (0.05 + 0.3 * angular - 0.12 * round + 0.1 * heft).clamp(0.0, 0.5),
            0.15,
        ));
    }
    // Horns: ridged and square when angular. `ridges` adds up to 0.25, so the expectation is an interval.
    let horns: Vec<(f32, f32)> = graph
        .nodes
        .iter()
        .filter(|n| n.kind == StructureKind::Horn)
        .filter_map(|n| n.segments.first().map(|s| (s.shape_start.square, s.shape_start.pinch_top)))
        .collect();
    if !horns.is_empty() {
        let n = horns.len() as f32;
        let square = horns.iter().map(|h| h.0).sum::<f32>() / n;
        let low = (0.05 + 0.5 * angular - 0.2 * round).clamp(0.0, 0.7);
        let target = square.clamp(low, (low + 0.25).min(0.7));
        rows.push(("horns.square".to_string(), square, target, 0.2));
        rows.push(("horns.pinch_top".to_string(), horns.iter().map(|h| h.1).sum::<f32>() / n, (0.15 + 0.35 * angular).clamp(0.0, 0.8), 0.2));
    }
    if rows.is_empty() {
        return (None, Vec::new());
    }
    let details: Vec<Value> = rows
        .iter()
        .map(|(id, measured, expected, tol)| {
            json!({ "id": id, "measured": measured, "expected": expected, "tolerance": tol,
                "agreement": (1.0 - (measured - expected).abs() / tol).clamp(0.0, 1.0) })
        })
        .collect();
    let score = rows.iter().map(|(_, m, e, t)| (1.0 - (m - e).abs() / t).clamp(0.0, 1.0)).sum::<f32>() / rows.len() as f32;
    (Some(score), details)
}

/// Region indices of the head and everything attached to it.
fn head_regions(graph: &AnatomyGraph) -> Vec<u16> {
    let mut in_head: Vec<bool> = vec![false; graph.nodes.len()];
    for (i, node) in graph.nodes.iter().enumerate() {
        let mut cursor = Some(node);
        let mut guard = 0;
        while let Some(n) = cursor {
            if n.kind == StructureKind::Head {
                in_head[i] = true;
                break;
            }
            cursor = n.parent.as_deref().and_then(|p| graph.node(p));
            guard += 1;
            if guard > graph.nodes.len() {
                break;
            }
        }
    }
    in_head.iter().enumerate().filter(|(_, h)| **h).map(|(i, _)| i as u16).collect()
}

/// The silhouette of one view, or the finished visual group when the render shows no creature at all
/// (a defect the group reports as a failed hard constraint instead of aborting).
fn view_silhouette(
    session: &mut Session,
    doc: &CreatureDocument,
    view: ViewPreset,
    opts: &QcOptions,
) -> Result<std::result::Result<(SilhouetteStats, Mask), Group>> {
    match silhouette_of(session, doc, view, opts.size, opts.quality) {
        Ok(found) => Ok(Ok(found)),
        Err(e) if e.code == "qc.empty_silhouette" => {
            let hard = vec![check("silhouettes_visible", false, format!("the {} silhouette shows no creature", view.name()), vec![view.name().to_string()])];
            Ok(Err(group("visual", hard, Vec::new(), Vec::new(), Value::Null)))
        }
        Err(e) => Err(e),
    }
}

fn visual(session: &mut Session, doc: &CreatureDocument, art: &Artifacts, opts: &QcOptions) -> Result<Group> {
    if !opts.render {
        return Ok(skipped("visual", "no renderer: rendering was disabled for this run (`render` is false)"));
    }
    if let Err(e) = session.renderer() {
        if e.code.starts_with("gpu.") {
            return Ok(skipped("visual", format!("no renderer: {}", e.code)));
        }
        return Err(e);
    }
    let graph = &art.geometry.graph;
    let stands_upright = thrum_gen_core::body_plan::stands_upright(graph);
    let ranges = ranges_for(stands_upright);
    let (side, side_mask) = match view_silhouette(session, doc, ViewPreset::Side, opts)? {
        Ok(found) => found,
        Err(failed) => return Ok(failed),
    };
    let (front, _) = match view_silhouette(session, doc, ViewPreset::Front, opts)? {
        Ok(found) => found,
        Err(failed) => return Ok(failed),
    };
    let (top, _) = match view_silhouette(session, doc, ViewPreset::Top, opts)? {
        Ok(found) => found,
        Err(failed) => return Ok(failed),
    };

    let hard = vec![check(
        "silhouettes_visible",
        [&side, &front, &top].iter().all(|s| s.coverage >= 0.01),
        format!("coverage side {:.3}, front {:.3}, top {:.3}", side.coverage, front.coverage, top.coverage),
        vec!["side".to_string(), "front".to_string(), "top".to_string()],
    )];
    let mut heuristics = Vec::new();
    let mut h = |id: &str, v: f32, range: [f64; 2], detail: &str, subject: Option<&str>| {
        heuristics.push(heuristic(id, f64::from(v), range, detail, subject));
    };
    h("coverage_side", side.coverage, [0.05, 0.8], "share of the image covered by the side silhouette", Some("side"));
    h("aspect_side", side.aspect, ranges.aspect_side, "width over height of the side silhouette", Some("side"));
    h("compactness_side", side.hull_fill, [0.45, 0.95], "silhouette area over convex hull area, side view", Some("side"));
    h("compactness_front", front.hull_fill, [0.4, 0.98], "silhouette area over convex hull area, front view", Some("front"));
    h(
        "protrusions_side",
        side.protrusion_count as f32,
        ranges.protrusions_side,
        "lobes sticking out of the body core in the side view (limbs, head, tail, ears)",
        Some("side"),
    );
    h("protrusions_front", front.protrusion_count as f32, [1.0, 12.0], "lobes sticking out of the body core in the front view", Some("front"));
    h("protrusion_prominence_side", side.mean_prominence, [0.1, 0.6], "mean reach of the side lobes relative to the body size", Some("side"));
    // A body with no weight-bearing limbs rests on its sole: there is no gap between legs to measure.
    if thrum_gen_animation::locomotion_of(graph) != "none" {
        let gap = if stands_upright { (front.leg_gap, "front") } else { (side.leg_gap, "side") };
        h("leg_gap", gap.0, ranges.leg_gap, "empty share of the span of the lowest band of the outline", Some(gap.1));
    }
    h("waist_ratio_top", top.waist_ratio, [0.4, 1.05], "narrowest middle width over the narrower end's widest width, top view", Some("top"));

    // Head to body area ratio, from the id pass of the side view.
    let id_image = eval::shot(session, &eval::Shot::new(doc, eval::ortho(ViewPreset::Side), RenderPassKind::Id, opts.size, opts.quality))?;
    let colours: Vec<[u8; 3]> = head_regions(graph).into_iter().map(|r| id_color(0, r)).collect();
    let head_px = silhouette::count_colours(&id_image, &colours);
    let head_ratio = head_px as f32 / side.area_px.max(1) as f32;
    h("head_to_body_area", head_ratio, [0.04, 0.30], "area of the head and its attachments over the side silhouette area (id pass)", Some("head"));

    // Material hierarchy: distinct lightness bands in the albedo of the side view.
    let albedo = eval::shot(session, &eval::Shot::new(doc, eval::ortho(ViewPreset::Side), RenderPassKind::Albedo, opts.size, opts.quality))?;
    let clusters = silhouette::value_clusters(&albedo, &side_mask.eroded(2.0));
    h(
        "value_clusters",
        clusters.count as f32,
        [2.0, 6.0],
        "separate bands of lightness in the albedo (base, belly, accents, extremities, eyes)",
        Some("albedo"),
    );

    let (score, details) = shape_language_score(doc, graph);
    let mut notes = Vec::new();
    match score {
        Some(s) => h("shape_language", s, [0.6, 1.0], "agreement of muzzle, limb and horn section shapes with the genome's shape axes", None),
        None => notes.push("shape language: the genome has no shape axes or the creature no comparable structures".to_string()),
    }
    let data = json!({ "side": side, "front": front, "top": top, "head_pixels": head_px, "value_clusters": clusters, "shape_language": details,
        "size": opts.size, "projection": "orthographic" });
    Ok(group("visual", hard, heuristics, notes, data))
}

// ------------------------------------------------------------- developmental

fn trunk_ratios(graph: &AnatomyGraph) -> Option<(f32, f32)> {
    let trunk = graph.nodes.iter().find(|n| n.kind == StructureKind::Torso)?.chain_length();
    let head = graph.nodes.iter().find(|n| n.kind == StructureKind::Head)?.chain_length();
    let mut limbs: Vec<f32> = graph.nodes.iter().filter(|n| n.role.starts_with("locomotion.")).map(|n| n.chain_length()).collect();
    if limbs.is_empty() {
        limbs = graph.nodes.iter().filter(|n| n.kind == StructureKind::Limb).map(|n| n.chain_length()).collect();
    }
    if limbs.is_empty() || trunk <= 1e-6 {
        return None;
    }
    Some((head / trunk, limbs.iter().sum::<f32>() / limbs.len() as f32 / trunk))
}

fn developmental(session: &mut Session, doc: &CreatureDocument) -> Result<Group> {
    let species = doc.inline_species()?.clone();
    let style = session.active_art().clone();
    let mut states: Vec<(String, CreatureDocument)> = Vec::new();
    for stage in species.life_stages.iter().filter(|s| s.from_tick <= doc.development.tick) {
        let d = if stage.from_tick == doc.development.tick { doc.clone() } else { creature::rewind(doc, stage.from_tick)? };
        states.push((stage.id.clone(), d));
    }
    if states.last().map(|(_, d)| d.development.tick) != Some(doc.development.tick) {
        states.push(("now".to_string(), doc.clone()));
    }
    let mut graphs = Vec::new();
    for (_, d) in &states {
        graphs.push(Synthesizer::anatomy_with(d, &style)?);
    }
    let labels: Vec<String> = states.iter().map(|(l, d)| format!("{l}@{}", d.development.tick)).collect();
    let mut hard = Vec::new();
    let mut heuristics = Vec::new();
    let mut notes = Vec::new();

    let families_same = states.iter().all(|(_, d)| d.genome.shape_families == doc.genome.shape_families)
        && states.iter().all(|(_, d)| {
            d.genome.traits.iter().filter(|(k, _)| k.starts_with("shape.")).eq(doc.genome.traits.iter().filter(|(k, _)| k.starts_with("shape.")))
        });
    hard.push(check(
        "shape_families_unchanged",
        families_same,
        format!("shape families {} are the same at every stage", join(&doc.genome.shape_families)),
        labels.clone(),
    ));

    let mut vanished = Vec::new();
    for i in 1..states.len() {
        let later: Vec<&str> = graphs[i].nodes.iter().map(|n| n.id.as_str()).collect();
        for n in &graphs[i - 1].nodes {
            if !later.contains(&n.id.as_str()) && !states[i].1.development.removed.contains(&n.id) {
                vanished.push(format!("{} ({} to {})", n.id, labels[i - 1], labels[i]));
            }
        }
    }
    hard.push(check(
        "node_ids_preserved",
        vanished.is_empty(),
        if vanished.is_empty() {
            "every structure keeps its node id from stage to stage".to_string()
        } else {
            format!("node ids that disappeared: {}", join(&vanished))
        },
        vanished,
    ));

    let palette_same = states.iter().all(|(_, d)| d.material.palette == doc.material.palette && d.material.pattern.kind == doc.material.pattern.kind);
    hard.push(check(
        "palette_identity",
        palette_same,
        format!("palette `{}` and pattern {:?} are the same at every stage", doc.material.palette, doc.material.pattern.kind),
        labels.clone(),
    ));
    if let (Some((_, first)), Some((_, last))) = (states.first(), states.last()) {
        let distance = first.material.base.iter().zip(&last.material.base).map(|(a, b)| (a.to_f32() - b.to_f32()).powi(2)).sum::<f32>().sqrt();
        heuristics.push(heuristic(
            "base_colour_drift",
            f64::from(distance),
            [0.0, 0.35],
            "distance between the base colour at the first and the last stage",
            None,
        ));
    }

    // Mass grows until the elder years.
    let masses: Vec<f32> = graphs.iter().map(|g| body_metrics(g).mass_kg).collect();
    if states.len() >= 2 {
        let mut shrinking = Vec::new();
        for i in 1..states.len() {
            if states[i].1.development.elder <= thrum_gen_core::Fx::ZERO && masses[i] < masses[i - 1] * (1.0 - MASS_SLACK) {
                shrinking.push(format!("{} to {}: {:.2} kg to {:.2} kg", labels[i - 1], labels[i], masses[i - 1], masses[i]));
            }
        }
        hard.push(check(
            "mass_grows",
            shrinking.is_empty(),
            if shrinking.is_empty() {
                format!("mass by stage: {}", labels.iter().zip(&masses).map(|(l, m)| format!("{l} {m:.2} kg")).collect::<Vec<_>>().join(", "))
            } else {
                format!("mass fell: {}", join(&shrinking))
            },
            shrinking.iter().map(|s| s.split(':').next().unwrap_or(s).to_string()).collect(),
        ));
    } else {
        notes.push("only one stage reached: growth and proportion checks were not run".to_string());
    }

    // Proportions change by more than uniform scaling between infancy and adulthood.
    if let (Some(first), Some(last), true) = (graphs.first().and_then(trunk_ratios), graphs.last().and_then(trunk_ratios), states.len() >= 2) {
        let grown = states.last().map(|(_, d)| d.development.growth.to_f32()).unwrap_or(0.0);
        let head_change = (last.0 / first.0 - 1.0).abs();
        let limb_change = (last.1 / first.1 - 1.0).abs();
        if grown >= 0.8 {
            hard.push(check(
                "proportions_change",
                head_change.max(limb_change) >= PROPORTION_CHANGE_MIN,
                format!(
                    "head/trunk changes by {:.1} % and limb/trunk by {:.1} % between {} and {}",
                    head_change * 100.0,
                    limb_change * 100.0,
                    labels[0],
                    labels[labels.len() - 1]
                ),
                vec!["head".to_string(), "limbs".to_string()],
            ));
        } else {
            notes.push(format!("growth is {grown:.2}: the infant-to-adult proportion check applies from 0.80"));
        }
        heuristics.push(heuristic(
            "head_trunk_ratio_change",
            f64::from(head_change),
            [0.0, 2.0],
            "relative change of head length over trunk length from the first to the last stage",
            Some("head"),
        ));
        heuristics.push(heuristic(
            "limb_trunk_ratio_change",
            f64::from(limb_change),
            [0.0, 2.0],
            "relative change of limb length over trunk length from the first to the last stage",
            Some("limbs"),
        ));
    }

    let (_, report) = creature::replay(doc)?;
    hard.push(check(
        "replay_verified",
        report.verified,
        if report.verified { "the creature reproduces from its species, seed, parents and events".to_string() } else { join(&report.mismatches) },
        vec![doc.creature_id.clone()],
    ));

    let data = json!({ "stages": labels, "mass_kg": masses, "head_trunk_limb_trunk": graphs.iter().map(trunk_ratios).collect::<Vec<_>>() });
    Ok(group("developmental", hard, heuristics, notes, data))
}

// ----------------------------------------------------------------- expressive

fn displacement(a: &Transform, b: &Transform) -> f32 {
    let dot: f32 = a.rotation.iter().zip(&b.rotation).map(|(x, y)| x * y).sum::<f32>().abs().min(1.0);
    let angle = 2.0 * dot.acos().to_degrees();
    let d = [a.translation[0] - b.translation[0], a.translation[1] - b.translation[1], a.translation[2] - b.translation[2]];
    angle + 100.0 * (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
}

fn is_face(kind: StructureKind) -> bool {
    matches!(kind, StructureKind::Jaw | StructureKind::Eye | StructureKind::Eyelid | StructureKind::Brow | StructureKind::Ear)
}

fn expressive(_doc: &CreatureDocument, art: &Artifacts) -> Group {
    let g = &art.geometry;
    if !art.animations.iter().any(|a| a == "idle") {
        return skipped("expressive", "the species has no `idle` animation to layer emotions on");
    }
    let pose_of = |emotion: Option<&str>| {
        Synthesizer::pose(
            art,
            &AnimationRequest {
                animation: "idle".to_string(),
                time: EXPRESSION_TIME,
                emotion: emotion.map(|n| Emotion { name: n.to_string(), intensity: 1.0 }),
                ..Default::default()
            },
        )
    };
    let neutral = match pose_of(None) {
        Ok(p) => p,
        Err(e) => {
            return group(
                "expressive",
                vec![check("neutral_pose", false, format!("{}: {}", e.code, e.message), vec!["idle".to_string()])],
                Vec::new(),
                Vec::new(),
                Value::Null,
            )
        }
    };
    let face: Vec<bool> = g.rig.bones.iter().map(|b| g.graph.node(&b.node).is_some_and(|n| is_face(n.kind))).collect();
    let has_face = face.iter().any(|f| *f);
    let mut hard = Vec::new();
    let mut heuristics = Vec::new();
    let mut notes = Vec::new();
    let mut poses: Vec<(&'static str, thrum_gen_core::Pose)> = Vec::new();
    let mut table = Vec::new();
    for name in thrum_gen_animation::EMOTIONS.iter().copied().filter(|n| *n != "neutral") {
        match pose_of(Some(name)) {
            Ok(p) => {
                let (mut face_d, mut body_d) = (0.0f32, 0.0f32);
                for (i, (a, b)) in neutral.locals.iter().zip(&p.locals).enumerate() {
                    let d = displacement(a, b);
                    if face.get(i).copied().unwrap_or(false) {
                        face_d += d;
                    } else {
                        body_d += d;
                    }
                }
                if has_face {
                    hard.push(check(
                        &format!("{name}.face"),
                        face_d >= FACE_DISPLACEMENT_MIN,
                        format!("face controls move {face_d:.1} degrees in total from neutral (at least {FACE_DISPLACEMENT_MIN})"),
                        vec![name.to_string()],
                    ));
                }
                hard.push(check(
                    &format!("{name}.body"),
                    body_d >= BODY_DISPLACEMENT_MIN,
                    format!("body language moves {body_d:.1} degrees in total from neutral (at least {BODY_DISPLACEMENT_MIN})"),
                    vec![name.to_string()],
                ));
                heuristics.push(heuristic(
                    &format!("{name}.face_displacement"),
                    f64::from(face_d),
                    [f64::from(FACE_DISPLACEMENT_MIN), 720.0],
                    "total face-control rotation from neutral (degrees)",
                    Some(name),
                ));
                heuristics.push(heuristic(
                    &format!("{name}.body_displacement"),
                    f64::from(body_d),
                    [f64::from(BODY_DISPLACEMENT_MIN), 1440.0],
                    "total body-language rotation from neutral (degrees)",
                    Some(name),
                ));
                table.push(json!({ "emotion": name, "face_degrees": face_d, "body_degrees": body_d }));
                poses.push((name, p));
            }
            Err(e) => hard.push(check(&format!("{name}.pose"), false, format!("{}: {}", e.code, e.message), vec![name.to_string()])),
        }
    }
    if !has_face {
        notes.push("the creature has no face control bones: only body language was measured".to_string());
    }
    // Pairwise distinctness in pose space.
    let mut closest: Option<(f32, String)> = None;
    let (mut sum, mut pairs) = (0.0f32, 0u32);
    for i in 0..poses.len() {
        for j in i + 1..poses.len() {
            let d = poses[i].1.locals.iter().zip(&poses[j].1.locals).map(|(a, b)| displacement(a, b).powi(2)).sum::<f32>().sqrt();
            sum += d;
            pairs += 1;
            if closest.as_ref().is_none_or(|c| d < c.0) {
                closest = Some((d, format!("{} and {}", poses[i].0, poses[j].0)));
            }
        }
    }
    if let Some((d, pair)) = &closest {
        hard.push(check(
            "distinct",
            *d >= EMOTION_DISTANCE_MIN,
            format!("the closest pair of emotions ({pair}) is {d:.1} degrees apart in pose space (at least {EMOTION_DISTANCE_MIN})"),
            pair.split(" and ").map(str::to_string).collect(),
        ));
        heuristics.push(heuristic(
            "min_pair_distance",
            f64::from(*d),
            [f64::from(EMOTION_DISTANCE_MIN), 2000.0],
            "smallest pose-space distance between two emotions (degrees, root-sum-square over bones)",
            Some(pair),
        ));
        heuristics.push(heuristic(
            "mean_pair_distance",
            f64::from(sum / pairs.max(1) as f32),
            [f64::from(EMOTION_DISTANCE_MIN), 2000.0],
            "mean pose-space distance between two emotions (degrees)",
            None,
        ));
    }
    group("expressive", hard, heuristics, notes, json!({ "time": EXPRESSION_TIME, "emotions": table, "face_bones": face.iter().filter(|f| **f).count() }))
}

// --------------------------------------------------------------- diversity

/// Diversity of a set of silhouette descriptors: pairwise distances, near-duplicates (mode
/// collapse) and outliers (incoherent individuals).
pub fn diversity(descriptors: &[Vec<f32>]) -> Value {
    let n = descriptors.len();
    let mut distances = Vec::new();
    let mut close = Vec::new();
    for i in 0..n {
        for j in i + 1..n {
            let d = silhouette::descriptor_distance(&descriptors[i], &descriptors[j]);
            if d < NEAR_DUPLICATE {
                close.push(json!([i, j]));
            }
            distances.push(d);
        }
    }
    let (min, mean) = if distances.is_empty() {
        (0.0, 0.0)
    } else {
        (distances.iter().cloned().fold(f32::MAX, f32::min), distances.iter().sum::<f32>() / distances.len() as f32)
    };
    // Each individual's mean distance to the others; an outlier is far above the typical one.
    let per: Vec<f32> = (0..n)
        .map(|i| {
            if n < 2 {
                0.0
            } else {
                (0..n).filter(|j| *j != i).map(|j| silhouette::descriptor_distance(&descriptors[i], &descriptors[j])).sum::<f32>() / (n - 1) as f32
            }
        })
        .collect();
    let m = if per.is_empty() { 0.0 } else { per.iter().sum::<f32>() / per.len() as f32 };
    let sd = if per.len() > 1 { (per.iter().map(|p| (p - m).powi(2)).sum::<f32>() / per.len() as f32).sqrt() } else { 0.0 };
    let outliers: Vec<usize> = per.iter().enumerate().filter(|(_, p)| sd > 1e-6 && (**p - m) / sd > OUTLIER_SIGMAS).map(|(i, _)| i).collect();
    json!({ "count": n, "pairs": distances.len(), "min_distance": min, "mean_distance": mean,
        "near_duplicate_threshold": NEAR_DUPLICATE, "near_duplicates": close, "outlier_sigmas": OUTLIER_SIGMAS, "outliers": outliers,
        "mean_distance_per_creature": per })
}

/// Silhouette descriptors closer than this (root-mean-square, components scaled to about 0..1) are near-duplicates.
pub const NEAR_DUPLICATE: f32 = 0.03;
/// An individual whose mean distance to the others is this many standard deviations above the mean is an outlier.
pub const OUTLIER_SIGMAS: f32 = 2.5;

/// Silhouette options that matter to callers of the eval commands.
pub fn overlays_none() -> Overlays {
    Overlays { ground: false, shadows: false, ..Overlays::default() }
}
