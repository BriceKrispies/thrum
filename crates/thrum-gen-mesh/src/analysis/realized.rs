//! Part measurements as the shape-language proxies the profile check reads
//! (docs/design-ir.md, section 6).

use super::MeshAnalysis;
use thrum_gen_design::grammar::{PartMeasure, RhythmMeasure, ShapeMeasures};
use thrum_gen_design::{CreatureDesign, PartId, RelationKind};

/// Roundness exponent of a part with no sharp edges (an ellipse).
pub const SOFT_EXPONENT: f32 = 2.0;
/// Added to the exponent for a part whose whole edge length is sharp.
pub const SHARP_EXPONENT_SPAN: f32 = 4.0;

/// Shape proxies of every measured part the design knows:
///
/// * `mean_exponent = 2 + 4 * sharp_edge_share`: 2 for a part without sharp edges, towards 6 for
///   a part whose edges are all sharp (a box measures about 4.7);
/// * `plane_sharpness = min(1, 2 * sharp_edge_share)`;
/// * `detail_density`: edges per square metre (relative magnitudes are what the detail hierarchy
///   compares);
/// * `volume`: the part's enclosed volume (meaningful for closed parts);
/// * `taper` is not measured from a mesh and stays `None`.
///
/// Mass-ratio rhythm along `ProportionalTo { quantity: "mass" }` relations is measured from the
/// part volumes, as `measure_shape` does for realized sections.
pub fn shape_measures(analysis: &MeshAnalysis, design: &CreatureDesign) -> ShapeMeasures {
    let mut out = ShapeMeasures::default();
    for g in &analysis.parts {
        let Ok(id) = PartId::new(g.id.clone()) else { continue };
        if !design.plan.parts.contains_key(&id) || g.faces == 0 {
            continue;
        }
        out.parts.insert(
            id,
            PartMeasure {
                mean_exponent: Some(SOFT_EXPONENT + SHARP_EXPONENT_SPAN * g.sharp_edge_share),
                plane_sharpness: Some((2.0 * g.sharp_edge_share).min(1.0)),
                taper: None,
                detail_density: (g.area > 0.0).then_some(g.detail_density),
                volume: g.volume,
            },
        );
    }
    for rel in &design.plan.relations {
        let RelationKind::ProportionalTo { quantity, ratio, band } = &rel.kind else { continue };
        if quantity != "mass" {
            continue;
        }
        let (Some(a), Some(b)) = (out.parts.get(&rel.a), out.parts.get(&rel.b)) else { continue };
        if b.volume > 0.0 {
            out.rhythm.push(RhythmMeasure { relation: rel.id.clone(), ratio: a.volume / b.volume, target: *ratio, band: *band });
        }
    }
    out
}
