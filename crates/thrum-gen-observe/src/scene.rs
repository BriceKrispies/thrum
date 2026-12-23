//! Scene context as a static mesh (docs/observatory.md section 4.3): the terrain from
//! `Scene::height` and `Scene::normal`, the same functions the contact measures use, plus the
//! walkable boxes and discs as closed solids.

use glam::Vec3;
use serde::{Deserialize, Serialize};
use thrum_gen_motion::{Scene, Shape};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SceneMesh {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    /// World `x` and `z` in metres; the runtime scales them to its checker squares.
    pub uvs: Vec<[f32; 2]>,
    pub indices: Vec<u32>,
}

/// The signed corners of one box face and its outward normal.
type Face = ([(f32, f32, f32); 4], Vec3);

/// The cell size for a footprint `[x0, z0, x1, z1]`: the largest of `L / 8` and the size that
/// keeps the grid at or below 512 x 512 vertices.
pub fn scene_cell(footprint: [f32; 4], reference_length: f32) -> f32 {
    let w = (footprint[2] - footprint[0]).abs().max((footprint[3] - footprint[1]).abs());
    (reference_length / 8.0).max(w / 511.0).max(1e-4)
}

impl SceneMesh {
    fn vertex(&mut self, p: Vec3, n: Vec3) -> u32 {
        self.positions.push(p.to_array());
        self.normals.push(n.to_array());
        self.uvs.push([p.x, p.z]);
        (self.positions.len() - 1) as u32
    }
    fn quad(&mut self, corners: [Vec3; 4], n: Vec3) {
        let i: Vec<u32> = corners.iter().map(|c| self.vertex(*c, n)).collect();
        self.indices.extend([i[0], i[1], i[2], i[0], i[2], i[3]]);
    }
}

/// The terrain over `footprint` at `cell` spacing, and every walkable surface as a solid.
pub fn scene_mesh(scene: &Scene, footprint: [f32; 4], cell: f32) -> SceneMesh {
    let mut m = SceneMesh::default();
    let (x0, z0) = (footprint[0].min(footprint[2]), footprint[1].min(footprint[3]));
    let (x1, z1) = (footprint[0].max(footprint[2]), footprint[1].max(footprint[3]));
    let cell = if cell.is_finite() && cell > 0.0 { cell } else { 0.1 };
    let nx = (((x1 - x0) / cell).ceil() as usize).clamp(1, 511);
    let nz = (((z1 - z0) / cell).ceil() as usize).clamp(1, 511);
    for j in 0..=nz {
        for i in 0..=nx {
            let x = x0 + (x1 - x0) * i as f32 / nx as f32;
            let z = z0 + (z1 - z0) * j as f32 / nz as f32;
            let p = Vec3::new(x, scene.height(x, z), z);
            m.vertex(p, Vec3::from_array(scene.normal(x, z)));
        }
    }
    let row = (nx + 1) as u32;
    for j in 0..nz as u32 {
        for i in 0..nx as u32 {
            let a = j * row + i;
            m.indices.extend([a, a + row, a + 1, a + 1, a + row, a + row + 1]);
        }
    }
    for s in scene.surfaces.iter().filter(|s| s.walkable) {
        match &s.shape {
            Shape::Box { center, size, yaw_deg } => {
                let c = Vec3::from_array(*center);
                let h = Vec3::from_array(*size) * 0.5;
                let (sin, cos) = yaw_deg.to_radians().sin_cos();
                let turn = |v: Vec3| Vec3::new(v.x * cos + v.z * sin, v.y, -v.x * sin + v.z * cos);
                let corner = |sx: f32, sy: f32, sz: f32| c + turn(Vec3::new(sx * h.x, sy * h.y, sz * h.z));
                let faces: [Face; 6] = [
                    ([(-1.0, 1.0, -1.0), (-1.0, 1.0, 1.0), (1.0, 1.0, 1.0), (1.0, 1.0, -1.0)], Vec3::Y),
                    ([(-1.0, -1.0, -1.0), (1.0, -1.0, -1.0), (1.0, -1.0, 1.0), (-1.0, -1.0, 1.0)], -Vec3::Y),
                    ([(1.0, -1.0, -1.0), (1.0, 1.0, -1.0), (1.0, 1.0, 1.0), (1.0, -1.0, 1.0)], Vec3::X),
                    ([(-1.0, -1.0, -1.0), (-1.0, -1.0, 1.0), (-1.0, 1.0, 1.0), (-1.0, 1.0, -1.0)], -Vec3::X),
                    ([(-1.0, -1.0, 1.0), (1.0, -1.0, 1.0), (1.0, 1.0, 1.0), (-1.0, 1.0, 1.0)], Vec3::Z),
                    ([(-1.0, -1.0, -1.0), (-1.0, 1.0, -1.0), (1.0, 1.0, -1.0), (1.0, -1.0, -1.0)], -Vec3::Z),
                ];
                for (cs, n) in faces {
                    m.quad(cs.map(|(a, b, d)| corner(a, b, d)), turn(n));
                }
            }
            Shape::Disc { center, radius, height } => {
                let c = Vec3::from_array(*center);
                let (top, bottom) = (c.y + height * 0.5, c.y - height * 0.5);
                let k = 24usize;
                let ring = |a: usize, y: f32| {
                    let ang = std::f32::consts::TAU * a as f32 / k as f32;
                    Vec3::new(c.x + radius * ang.cos(), y, c.z + radius * ang.sin())
                };
                for a in 0..k {
                    let b = (a + 1) % k;
                    let (p0, p1) = (ring(a, top), ring(b, top));
                    let (q0, q1) = (ring(a, bottom), ring(b, bottom));
                    let out = ((p0 + p1) * 0.5 - Vec3::new(c.x, top, c.z)).normalize_or_zero();
                    m.quad([q0, q1, p1, p0], out);
                    let ct = m.vertex(Vec3::new(c.x, top, c.z), Vec3::Y);
                    let (t0, t1) = (m.vertex(p0, Vec3::Y), m.vertex(p1, Vec3::Y));
                    m.indices.extend([ct, t1, t0]);
                    let cb = m.vertex(Vec3::new(c.x, bottom, c.z), -Vec3::Y);
                    let (b0, b1) = (m.vertex(q0, -Vec3::Y), m.vertex(q1, -Vec3::Y));
                    m.indices.extend([cb, b0, b1]);
                }
            }
        }
    }
    m
}
