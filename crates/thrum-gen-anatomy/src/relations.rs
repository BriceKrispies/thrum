//! Relation validators (docs/design-ir.md, section 4): every relation of a design checked against
//! the realized anatomy graph. Each relation kind measures what its construction produces:
//!
//! | Kind | Measured |
//! |---|---|
//! | `AttachedTo { depth }` | sink of `a`'s root into `b`, in root sizes, against `depth` |
//! | `EmergesFrom` | `a`'s root inside (or within one root size of) `b`'s volume |
//! | `ContinuesFrom` | the join: `a`'s root at `b`'s volume |
//! | `FlowsInto { continuity }` | the gap at the seam; for G1/G2 the section-size jump across it |
//! | `ArticulatesWith` | the joint centre inside both masses; the joint range ordered around rest |
//! | `Overlaps { amount }` | the bridge mass's overlap with what carries it, against `amount` |
//! | `Encloses` | `b`'s centre in `a`'s opening: neither floating off nor buried |
//! | `Supports` | `a`'s lowest point on the ground |
//! | `Mirrors` | `a` is `b` mirrored in the sagittal plane |
//! | `TapersToward { ratio }` | tip size over widest size along `a`'s sections |
//! | `ProportionalTo { quantity, ratio, band }` | the solve's measured ratio |
//! | `AlignsWith { axis }` | angle between `a`'s and `b`'s directions |
//! | `DeformsWith { weight }` | `a`'s bridge weight to `b`'s bone |
//!
//! Findings name the relation (subject and violated rule), carry the measurement against its band
//! and, where a revision fixes it, the recommended operation.

use crate::geom::mirror_v;
use crate::library::{node_index, realize, section_size};
use thrum_gen_core::{AnatomyGraph, Severity};
use thrum_gen_design::{Band, Category, Continuity, CreatureDesign, Evidence, Finding, Relation, RelationKind, RevisionOp, Subject};

fn finding(r: &Relation, category: Category, summary: String, evidence: Evidence) -> Finding {
    Finding::deterministic(&format!("relation.{}", r.kind.name()), Subject::Relation(r.id.clone()), category, Severity::Warning)
        .summary(summary)
        .evidence(evidence)
        .violating(&r.id.to_string())
        .scope_parts([r.a.clone(), r.b.clone()])
}

fn ev(metric: &str, value: f32, lo: f32, hi: f32) -> Evidence {
    Evidence::measured(metric, value, Band(lo, hi))
}

/// Evaluate every relation of `design` against `graph`.
pub fn validate_relations(design: &CreatureDesign, graph: &AnatomyGraph) -> Vec<Finding> {
    let mut out = Vec::new();
    for r in &design.plan.relations {
        out.extend(check(design, graph, r));
    }
    out
}

fn check(design: &CreatureDesign, graph: &AnatomyGraph, r: &Relation) -> Option<Finding> {
    let geom = |p| realize(design, graph, p);
    match &r.kind {
        RelationKind::AttachedTo { depth, .. } => {
            let (a, b) = (geom(&r.a)?, geom(&r.b)?);
            let sink = -b.distance(graph, a.root) / a.size.max(1e-6);
            let tol = 0.25 * depth + 0.1;
            let ok = (sink.min(1.0) - depth).abs() <= tol;
            (!ok).then(|| {
                let fix = (depth + (depth - sink.min(1.0))).clamp(0.0, 1.0);
                finding(
                    r,
                    Category::Anatomy,
                    if sink < 0.0 {
                        format!("the root of `{}` stands off `{}`", r.a, r.b)
                    } else {
                        format!("the root of `{}` is not sunk into `{}` by its attachment depth", r.a, r.b)
                    },
                    ev("root sink / root size", sink, (depth - tol).max(0.0), depth + tol),
                )
                .recommend(vec![RevisionOp::SetRelation { relation: r.id.clone(), field: "depth".into(), value: fix }])
            })
        }
        RelationKind::EmergesFrom { .. } => {
            let (a, b) = (geom(&r.a)?, geom(&r.b)?);
            if b.node.is_none() && b.sections.is_empty() {
                // The whole body: everything emerges from it.
                return None;
            }
            let d = b.distance(graph, a.root);
            let tol = a.size.max(0.25 * b.size).max(1e-4);
            (d > tol).then(|| {
                finding(
                    r,
                    Category::Anatomy,
                    format!("`{}` does not start inside `{}`", r.a, r.b),
                    ev("root distance outside the parent (m)", d, f32::MIN, tol),
                )
            })
        }
        RelationKind::ContinuesFrom => {
            let (a, b) = (geom(&r.a)?, geom(&r.b)?);
            let d = b.distance(graph, a.root);
            let tol = a.size.max(b.size).max(1e-4);
            (d > tol).then(|| {
                finding(
                    r,
                    Category::Form,
                    format!("`{}` does not continue from `{}`: there is a gap at the join", r.a, r.b),
                    ev("join gap (m)", d, f32::MIN, tol),
                )
            })
        }
        RelationKind::FlowsInto { continuity } => {
            let (a, b) = (geom(&r.a)?, geom(&r.b)?);
            let tol = 2.0 * a.size.max(b.size).max(1e-4);
            let d = b.distance(graph, a.tip);
            if d > tol {
                return Some(finding(r, Category::Form, format!("`{}` does not meet `{}`", r.a, r.b), ev("seam gap (m)", d, f32::MIN, tol)));
            }
            let (Some(last), Some(first)) = (a.sections.last(), b.sections.first()) else { return None };
            let band = match continuity {
                Continuity::G0 => return None,
                Continuity::G1 => (0.6, 1.0 / 0.6),
                Continuity::G2 => (0.75, 1.0 / 0.75),
            };
            let jump = section_size(first) / section_size(last).max(1e-6);
            (!(band.0..=band.1).contains(&jump)).then(|| {
                finding(
                    r,
                    Category::Form,
                    format!("the sections jump in size from `{}` into `{}`", r.a, r.b),
                    ev("section size ratio across the seam", jump, band.0, band.1),
                )
            })
        }
        RelationKind::ArticulatesWith { .. } => {
            let (a, b) = (geom(&r.a)?, geom(&r.b)?);
            let tol = 0.25 * a.size.max(b.size).max(1e-4);
            let d = a.distance(graph, a.root).max(b.distance(graph, a.root));
            (d > tol).then(|| {
                finding(
                    r,
                    Category::Deformation,
                    format!("the joint of `{}` and `{}` is not inside both", r.a, r.b),
                    ev("joint centre outside a mass (m)", d, f32::MIN, tol),
                )
            })
        }
        RelationKind::Overlaps { amount } => {
            let (ni, k) = crate::library::soft_tissue_overlap::bridges(&graph.nodes)
                .into_iter()
                .find(|(_, _, a, b)| a == &r.a && b == &r.b)
                .map(|(ni, k, _, _)| (ni, k))?;
            let measured = crate::library::soft_tissue_overlap::overlap_amount(&graph.nodes, ni, k);
            let need = 0.8 * amount - 1.0e-3;
            (measured < need).then(|| {
                finding(
                    r,
                    Category::Anatomy,
                    format!("`{}` overlaps `{}` less than its soft-tissue overlap", r.a, r.b),
                    ev("overlap / smallest radius", measured, need, 1.0),
                )
                .recommend(vec![RevisionOp::SetRelation { relation: r.id.clone(), field: "amount".into(), value: amount.max(0.1) }])
            })
        }
        RelationKind::Encloses => {
            let (a, b) = (geom(&r.a)?, geom(&r.b)?);
            let d = a.distance(graph, b.root) / b.size.max(1e-6);
            let band = (-2.0, 1.0);
            (!(band.0..=band.1).contains(&d)).then(|| {
                finding(
                    r,
                    Category::Form,
                    format!("`{}` is not held in the opening of `{}`", r.b, r.a),
                    ev("centre depth in the opening / radius", d, band.0, band.1),
                )
            })
        }
        RelationKind::Supports => {
            let node = design.part(&r.a)?.anatomy.first().and_then(|n| node_index(graph, n))?;
            let low = crate::library::paw::foot_low(&graph.nodes[node]);
            let band = (-1.0e-4, 5.0e-3);
            (!(band.0..=band.1).contains(&low)).then(|| {
                finding(r, Category::Anatomy, format!("`{}` does not reach the ground under `{}`", r.a, r.b), ev("lowest point (m)", low, band.0, band.1))
            })
        }
        RelationKind::Mirrors { .. } => {
            let (a, b) = (geom(&r.a)?, geom(&r.b)?);
            let scale = a.size.max(b.size).max(1e-3);
            let tol = 1.0e-4 + 1.0e-3 * scale;
            let off = (a.root - mirror_v(b.root)).length().max((a.tip - mirror_v(b.tip)).length());
            (off > tol).then(|| finding(r, Category::Form, format!("`{}` is not the mirror image of `{}`", r.a, r.b), ev("mirror offset (m)", off, 0.0, tol)))
        }
        RelationKind::TapersToward { ratio } => {
            let a = geom(&r.a)?;
            let widest = a.sections.iter().map(section_size).fold(0.0f32, f32::max);
            let tip = a.sections.last().map(section_size)?;
            let measured = tip / widest.max(1e-9);
            let tol = 0.2 * ratio + 0.02;
            ((measured - ratio).abs() > tol).then(|| {
                finding(
                    r,
                    Category::Form,
                    format!("`{}` does not taper toward `{}` as designed", r.a, r.b),
                    ev("tip size / widest size", measured, ratio - tol, ratio + tol),
                )
                .recommend(vec![RevisionOp::SetRelation { relation: r.id.clone(), field: "ratio".into(), value: *ratio }])
            })
        }
        RelationKind::ProportionalTo { quantity, ratio, band } => {
            let measured = *crate::design::measure(graph).get(quantity)?;
            ((measured - ratio).abs() > *band).then(|| {
                finding(
                    r,
                    Category::Silhouette,
                    format!("`{quantity}` of `{}` to `{}` is off its proportion", r.a, r.b),
                    ev(quantity, measured, ratio - band, ratio + band),
                )
            })
        }
        RelationKind::AlignsWith { .. } => {
            let (a, b) = (geom(&r.a)?, geom(&r.b)?);
            let angle = a.dir.dot(b.dir).clamp(-1.0, 1.0).acos().to_degrees();
            (angle > 45.0).then(|| finding(r, Category::Form, format!("`{}` is not aligned with `{}`", r.a, r.b), ev("angle (deg)", angle, 0.0, 45.0)))
        }
        RelationKind::DeformsWith { weight } => {
            let a = design.part(&r.a)?.anatomy.first().and_then(|n| node_index(graph, n))?;
            let b = design.part(&r.b)?.anatomy.first()?;
            let w = graph.nodes[a].blobs.iter().filter_map(|m| m.bind2.as_ref()).filter(|m| &m.node == b).map(|m| m.weight).fold(0.0f32, f32::max);
            ((w - weight).abs() > 0.25).then(|| {
                finding(r, Category::Deformation, format!("`{}` does not follow `{}`'s bones", r.a, r.b), ev("bridge weight", w, weight - 0.25, weight + 0.25))
            })
        }
    }
}
