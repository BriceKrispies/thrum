//! Animals modelled and animated by an artist, each made one of a kind by code: its proportions, its
//! coat and what it feels like doing.
//!
//! * [`Beast`] is an animal as the artist made it, from the files `scripts/characters/animals.py` writes.
//! * [`Beast::body`] gives it other proportions ([`Shape`]): bones grow about their joints, the feet
//!   stay on the ground, and every clip still fits.
//! * [`Beast::paint`] gives it a coat ([`Coat`]), facet by facet, so that markings have edges.
//! * [`Mover`] plays its clips at the pace it goes; [`Mind`] decides where to and why.
mod body;
pub mod clip;
mod coat;
mod mind;
mod mover;

pub use body::{Body, Shape};
pub use coat::{Coat, Marking, Role};
pub use mind::{Ball, Leader, Mind, Nature, Wish};
pub use mover::Mover;

use serde::Deserialize;
use std::collections::BTreeMap;
use thrum_core::mesh::{SkinnedMesh, Vertex};
use thrum_core::skeleton::Skeleton;
use thrum_core::Vec3;
use thrum_gltf::Clip;

/// What the list of animals says about one.
#[derive(Clone, Debug, Deserialize)]
pub struct About {
    pub height: f32,
    /// Speed over the ground of each clip that covers any (m/s).
    pub moves: BTreeMap<String, f32>,
    /// The artist's colours by role, linear.
    pub colors: BTreeMap<String, [f32; 3]>,
}

/// An animal as it came.
pub struct Beast {
    pub about: About,
    /// Every facet has corners of its own, three in a row, so that it can have a colour of its own.
    mesh: SkinnedMesh,
    roles: Vec<Role>,
    middles: Vec<Vec3>,
    skel: Skeleton,
    clips: BTreeMap<String, Clip>,
}

impl Beast {
    pub fn read(glb: &[u8], about: About) -> Result<Beast, String> {
        let asset = thrum_gltf::import_glb(glb).map_err(|e| e.to_string())?;
        let skel = asset.skeleton.ok_or("the animal has no skeleton")?;
        let clips: BTreeMap<String, Clip> = asset.clips.into_iter().filter(|c| !c.poses.is_empty()).map(|c| (c.name.clone(), c)).collect();
        for needed in ["stand", "walk", "run"] {
            if !clips.contains_key(needed) {
                return Err(format!("the animal has no `{needed}`"));
            }
        }
        // The file keeps the number of each part's role where its colour would be.
        let from = &asset.mesh.vertices;
        let vertices: Vec<Vertex> = asset.mesh.indices.iter().map(|i| from[*i as usize]).collect();
        let roles: Vec<Role> = vertices.chunks_exact(3).map(|t| Role::numbered((t[0].color[0] * 16.0).round() as usize)).collect();
        let n = vertices.len();
        let mesh = SkinnedMesh { indices: (0..n as u32).collect(), vertices, parts: vec!["animal".into()], vertex_part: vec![0; n], vertex_u: vec![0.0; n] };
        let middles = middles(&mesh, &roles);
        Ok(Beast { about, mesh, roles, middles, skel, clips })
    }

    /// The middle of every facet as the artist has it, with its role. The two halves of a four-sided
    /// facet have the same middle, so that no marking runs along the line between them.
    fn facets(&self) -> impl Iterator<Item = (Vec3, Role)> + '_ {
        self.middles.iter().copied().zip(self.roles.iter().copied())
    }
}

/// Triangles that have their longest side in common were one facet before they were cut for the file.
fn middles(mesh: &SkinnedMesh, roles: &[Role]) -> Vec<Vec3> {
    let corners = |t: usize| [0, 1, 2].map(|k| Vec3::from(mesh.vertices[t * 3 + k].pos));
    let mut halves: BTreeMap<[[i32; 3]; 2], usize> = BTreeMap::new();
    let mut out: Vec<Vec3> = (0..roles.len()).map(|t| corners(t).iter().sum::<Vec3>() / 3.0).collect();
    for t in 0..roles.len() {
        let c = corners(t);
        let k = (0..3).max_by(|a, b| c[*a].distance(c[(a + 1) % 3]).total_cmp(&c[*b].distance(c[(b + 1) % 3]))).unwrap_or(0);
        let mut side = [c[k], c[(k + 1) % 3]].map(|p| (p * 5000.0).round().to_array().map(|x| x as i32));
        side.sort();
        if let Some(other) = halves.remove(&side).filter(|o| roles[*o] == roles[t]) {
            let middle = (c[k] + c[(k + 1) % 3]) / 2.0;
            (out[t], out[other]) = (middle, middle);
        } else {
            halves.insert(side, t);
        }
    }
    out
}
