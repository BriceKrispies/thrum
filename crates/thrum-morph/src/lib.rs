//! Procedural creature morphology: anatomy resolution, implicit-surface meshing and
//! procedural coloration.
//!
//! Stages, each depending only on the ones before it:
//!
//! 1. [`resolve`]: definition -> [`Blueprint`] (placed parts, primitives, bone plan,
//!    constraint issues). Depends on `def.morphology`.
//! 2. [`build_surface`]: blueprint -> unpainted, unweighted mesh with part labels.
//! 3. [`paint`]: fills vertex colours from `def.materials`. Cheap; geometry untouched.
pub mod paint;
pub mod resolve;
pub mod surface;

pub use paint::{paint, resolve_decals, Decal};
pub use resolve::resolve;
pub use surface::{mesh_body, mesh_features, Field, MeshStats};

use thrum_core::blueprint::Blueprint;
use thrum_core::mesh::SkinnedMesh;

/// Body surface followed by the explicit eye and nose meshes.
pub fn build_surface(bp: &Blueprint, cell: f32) -> (SkinnedMesh, MeshStats) {
    let (mut mesh, mut stats) = mesh_body(bp, cell);
    mesh.append(&mesh_features(bp));
    stats.vertices = mesh.vertices.len() as u32;
    stats.triangles = (mesh.indices.len() / 3) as u32;
    (mesh, stats)
}

/// Geometry invariants of a meshed surface, for tests and validation tools.
#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct MeshCheck {
    pub degenerate_triangles: usize,
    pub non_finite_vertices: usize,
    pub open_edges: usize,
    pub non_manifold_edges: usize,
    pub inward_normals: usize,
}

impl MeshCheck {
    pub fn ok(&self) -> bool {
        self.non_finite_vertices == 0 && self.open_edges == 0 && self.inward_normals == 0
    }
}

/// Check the body portion of a mesh (vertices of kind body) for watertightness and
/// consistent orientation.
pub fn check_mesh(mesh: &SkinnedMesh) -> MeshCheck {
    use std::collections::HashMap;
    use thrum_core::Vec3;
    let mut out = MeshCheck::default();
    for v in &mesh.vertices {
        if !Vec3::from(v.pos).is_finite() || !Vec3::from(v.normal).is_finite() {
            out.non_finite_vertices += 1;
        }
    }
    let mut edges: HashMap<(u32, u32), (u32, u32)> = HashMap::new();
    for t in mesh.indices.chunks_exact(3) {
        if mesh.vertices[t[0] as usize].kind != thrum_core::mesh::KIND_BODY {
            continue;
        }
        let p: Vec<Vec3> = t.iter().map(|i| Vec3::from(mesh.vertices[*i as usize].pos)).collect();
        let face = (p[1] - p[0]).cross(p[2] - p[0]);
        if face.length() < 1e-12 {
            out.degenerate_triangles += 1;
        } else {
            let n: Vec3 = t.iter().map(|i| Vec3::from(mesh.vertices[*i as usize].normal)).sum();
            if face.dot(n) < 0.0 {
                out.inward_normals += 1;
            }
        }
        for e in 0..3 {
            let (a, b) = (t[e], t[(e + 1) % 3]);
            let entry = edges.entry((a.min(b), a.max(b))).or_insert((0, 0));
            if a < b {
                entry.0 += 1;
            } else {
                entry.1 += 1;
            }
        }
    }
    for (fwd, back) in edges.values() {
        match (fwd, back) {
            (1, 1) => {}
            (1, 0) | (0, 1) => out.open_edges += 1,
            _ => out.non_manifold_edges += 1,
        }
    }
    out
}
