//! Deterministic geometry measurements over a mesh and its semantic part channel
//! (docs/design-ir.md, sections 6 and 10).
//!
//! [`analyse`] reads `MeshData.positions`, `indices`, `part_ids`, `vertex_part` (and `parts`, to
//! tell separate analytic components from the continuous surface) and returns one
//! [`PartGeometry`] per part id, the [`SeamMeasure`]s between neighbouring parts, the
//! [`Intersection`] counts between parts and the [`Attachment`] quality of the parent/child pairs
//! the caller names. Everything is pure and deterministic: fixed sample sets, stable iteration
//! orders and uniform grids for the ray casts and intersection tests; no clocks or randomness.
//!
//! Vertices are welded by position (so a part boundary without shared vertices still counts as
//! one surface) before edges, dihedral angles and angle defects are computed. A face belongs to
//! the part of its first vertex.
//!
//! | Measure | Definition |
//! |---|---|
//! | `area`, `volume` | sum of triangle areas; absolute divergence-theorem volume (meaningful for closed parts) |
//! | `bounds`, `centroid` | axis-aligned box; area-weighted centroid of the faces |
//! | `axes`, `extents` | principal axes (PCA of the area-weighted face centroids) and the vertex extent along each, largest first |
//! | `flatness` | smallest extent over largest extent |
//! | `radial_cv`, `roundness` | coefficient of variation of vertex distance to the centroid; `roundness = 1 - radial_cv` (a sphere is 1) |
//! | `axial_radius_cv`, `elongation` | area-weighted coefficient of variation of the distance to the main axis (a tube or pill is near 0); largest extent over the mean of the other two |
//! | `thickness` | distribution of the distance along the inward normal to the opposite wall of the same part, over a fixed low-discrepancy sample set |
//! | `mean_dihedral_deg`, `max_dihedral_deg` | angle between the normals of the two faces of an edge inside the part |
//! | `sharp_edge_length`, `sharp_edge_per_area`, `sharp_edge_share` | length of edges with dihedral above 45 degrees, per unit area, and as a share of the part's edge length |
//! | `curvature_hist` | share of interior vertices by absolute angle defect (degrees): below 2, 2-6, 6-12, 12-25, 25-45, 45-90, 90 and over |
//! | `sliver_faces` | faces with a radius ratio `4 sqrt(3) A / (l0^2 + l1^2 + l2^2)` below 0.08, or no area |
//! | `components` | connected components of the part's faces |
//! | `internal_intersections`, `external_intersections` | pairs of faces that cross, inside the part and against other parts (faces sharing a vertex are not tested) |
//! | `detail_density`, `detail_relative` | edges per unit area, and relative to the whole mesh |

mod grid;
mod measure;
mod realized;
mod topology;

pub use measure::analyse;
pub use realized::shape_measures;
pub use topology::{Defects, RayCaster, Topology};

use serde::Serialize;

/// Dihedral angle above which an edge counts as sharp.
pub const SHARP_DEGREES: f64 = 45.0;
/// Radius ratio below which a face is a sliver.
pub const SLIVER_QUALITY: f64 = 0.08;
/// Upper bounds (degrees) of the curvature histogram bins; the last bin is open.
pub const CURVATURE_BINS: [f64; 6] = [2.0, 6.0, 12.0, 25.0, 45.0, 90.0];

/// What to measure beyond the per-part geometry.
#[derive(Clone, Debug)]
pub struct AnalysisOptions {
    /// Thickness rays per part.
    pub thickness_samples: usize,
    /// `(child, parent)` part ids whose attachment quality is measured.
    pub attachments: Vec<(String, String)>,
    /// Most face pairs tested for crossings in total; a larger mesh is reported as truncated.
    pub intersection_budget: usize,
    /// Most child vertices queried per attachment.
    pub attachment_samples: usize,
}

impl Default for AnalysisOptions {
    fn default() -> Self {
        AnalysisOptions { thickness_samples: 192, attachments: Vec::new(), intersection_budget: 6_000_000, attachment_samples: 512 }
    }
}

/// Distribution of the wall thickness of a part. All zero when no ray found an opposite wall
/// (an open sheet has no thickness).
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Thickness {
    pub samples: u32,
    pub min: f32,
    pub mean: f32,
    pub p10: f32,
    pub median: f32,
    pub p90: f32,
    pub max: f32,
    /// Standard deviation over the mean.
    pub cv: f32,
    /// `(p75 - p25) / median`: the spread that the few long rays across a thin edge do not move.
    pub spread: f32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct PartGeometry {
    pub id: String,
    /// Most of the part's vertices belong to separate analytic components (lofts, claws, eyes).
    pub analytic: bool,
    pub vertices: u32,
    pub faces: u32,
    pub area: f32,
    pub volume: f32,
    pub bounds_min: [f32; 3],
    pub bounds_max: [f32; 3],
    pub centroid: [f32; 3],
    /// Principal axes, largest extent first.
    pub axes: [[f32; 3]; 3],
    pub extents: [f32; 3],
    pub flatness: f32,
    pub radial_cv: f32,
    pub roundness: f32,
    pub axial_radius_cv: f32,
    pub elongation: f32,
    pub thickness: Thickness,
    /// Typical thickness (the median ray, else the smallest extent) over the largest extent.
    pub thickness_ratio: f32,
    pub mean_dihedral_deg: f32,
    pub max_dihedral_deg: f32,
    pub sharp_edge_length: f32,
    pub sharp_edge_per_area: f32,
    pub sharp_edge_share: f32,
    pub curvature_hist: [f32; 7],
    pub mean_abs_defect_deg: f32,
    /// Interior vertices with negative angle defect.
    pub saddle_share: f32,
    pub sliver_faces: u32,
    pub components: u32,
    pub internal_intersections: u32,
    pub external_intersections: u32,
    pub edges: u32,
    pub detail_density: f32,
    pub detail_relative: f32,
}

/// The surface where two parts meet, over the edges whose two faces belong to different parts.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct SeamMeasure {
    pub a: String,
    pub b: String,
    pub edges: u32,
    pub length: f32,
    /// Length weighted mean of the angle between the two face normals.
    pub mean_angle_deg: f32,
    pub max_angle_deg: f32,
    /// Mean interior dihedral angle of the two parts, for comparison.
    pub interior_mean_deg: f32,
    pub analytic: bool,
}

/// Crossing face pairs between two parts (`a == b`: inside one part).
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Intersection {
    pub a: String,
    pub b: String,
    pub pairs: u32,
}

/// How a child part sits on its parent.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Attachment {
    pub child: String,
    pub parent: String,
    /// Distance from the child's nearest vertex to the parent's surface when the child is
    /// entirely outside it, else 0 (metres).
    pub gap: f32,
    /// Depth of the child's deepest vertex below the parent's surface, else 0 (metres).
    pub penetration: f32,
    /// Child vertices below the parent's surface, as a share of the vertices queried.
    pub inside_share: f32,
    pub samples: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct MeshAnalysis {
    /// Bounding box diagonal of the mesh (metres).
    pub diagonal: f32,
    pub bounds_min: [f32; 3],
    pub bounds_max: [f32; 3],
    pub total_area: f32,
    /// Unique edges per unit area over the whole mesh.
    pub edge_density: f32,
    /// In part-table order.
    pub parts: Vec<PartGeometry>,
    pub seams: Vec<SeamMeasure>,
    pub intersections: Vec<Intersection>,
    pub attachments: Vec<Attachment>,
    /// Face pairs tested; the intersection test stopped at the budget when `truncated`.
    pub pairs_tested: u64,
    pub truncated: bool,
}

impl MeshAnalysis {
    pub fn part(&self, id: &str) -> Option<&PartGeometry> {
        self.parts.iter().find(|p| p.id == id)
    }
    pub fn attachment(&self, child: &str, parent: &str) -> Option<&Attachment> {
        self.attachments.iter().find(|a| a.child == child && a.parent == parent)
    }
    pub fn seam(&self, a: &str, b: &str) -> Option<&SeamMeasure> {
        self.seams.iter().find(|s| (s.a == a && s.b == b) || (s.a == b && s.b == a))
    }
}
