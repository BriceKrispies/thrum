#![allow(dead_code)]

use glam::{Quat, Vec3};
use thrum_gen_core::{AnatomyGraph, MeshData, RigData};

/// A point-cloud "mesh" sampled on the tube surface of every segment.
pub struct Cloud {
    pub mesh: MeshData,
}

const STATIONS: [f32; 5] = [0.0, 0.25, 0.5, 0.75, 1.0];
const RING: usize = 8;

/// Rings of points on the elliptical tube of each segment, in the rig's bind frames.
pub fn cloud(graph: &AnatomyGraph, rig: &RigData) -> Cloud {
    let mut mesh = MeshData { region_names: graph.nodes.iter().map(|n| n.id.clone()).collect(), ..MeshData::default() };
    for (ni, node) in graph.nodes.iter().enumerate() {
        let chain = node.chain_length();
        let mut done = 0.0f32;
        for seg in &node.segments {
            let bone = &rig.bones[rig.bone_index(&seg.id).expect("bone for segment")];
            let m = bone.bind_world;
            let x = Vec3::new(m[0], m[1], m[2]);
            let z = Vec3::new(m[8], m[9], m[10]);
            let start = Vec3::from_array(seg.start);
            let end = Vec3::from_array(seg.end);
            for &t in &STATIONS {
                let centre = start.lerp(end, t);
                let rx = seg.radii_start[0] + (seg.radii_end[0] - seg.radii_start[0]) * t;
                let rz = seg.radii_start[1] + (seg.radii_end[1] - seg.radii_start[1]) * t;
                for k in 0..RING {
                    let phi = std::f32::consts::TAU * k as f32 / RING as f32;
                    let p = centre + x * (rx * phi.cos()) + z * (rz * phi.sin());
                    mesh.positions.push(p.to_array());
                    mesh.regions.push(ni as u16);
                    mesh.region_t.push((done + t * bone.length) / chain);
                }
            }
            done += bone.length;
        }
    }
    Cloud { mesh }
}

pub fn quat_close(a: [f32; 4], b: Quat) -> bool {
    let qa = Quat::from_xyzw(a[0], a[1], a[2], a[3]);
    qa.dot(b).abs() > 1.0 - 1e-5
}

pub fn quat(a: [f32; 4]) -> Quat {
    Quat::from_xyzw(a[0], a[1], a[2], a[3])
}
