//! Conversion of sampled generator creatures into Thrum's skeleton and skinned mesh.

mod common;

use common::*;
use glam::{Mat4, Vec3};
use thrum_core::skeleton::{BoneRole, ChainKind, Side, Skeleton};
use thrum_gen_bridge::{bridge, Bridged};
use thrum_motor::MotorRig;

const SEED: u64 = 7;

fn quadruped() -> Bridged {
    let b = build(&species(QUADRUPED), SEED);
    bridge(&b.graph, &b.mesh, &b.rig).expect("quadruped converts")
}

fn lowest_mesh_y(b: &Bridged) -> f32 {
    b.mesh.vertices.iter().map(|v| v.pos[1]).fold(f32::INFINITY, f32::min)
}

fn leg_chains(skel: &Skeleton) -> Vec<&thrum_core::skeleton::Chain> {
    skel.chains_of(ChainKind::Leg).collect()
}

#[test]
fn quadruped_skeleton_checks_and_rest_skin_is_identity() {
    let b = quadruped();
    b.skeleton.check().expect("skeleton is valid");
    thrum_rig::check_binding(&b.skeleton, &b.mesh).expect("binding is valid");
    for m in b.skeleton.rest_pose().skin_matrices(&b.skeleton, &Mat4::IDENTITY) {
        let identity = Mat4::IDENTITY.to_cols_array();
        for (got, want) in m.to_cols_array().iter().zip(identity.iter()) {
            assert!((got - want).abs() < 1e-4, "skin matrix is not identity: {m:?}");
        }
    }
}

#[test]
fn motor_accepts_quadruped_and_biped() {
    let q = quadruped();
    let rig = MotorRig::new(&q.skeleton).expect("motor accepts the quadruped");
    assert_eq!(rig.legs.len(), 4);
    assert_eq!(rig.ears.len(), 2);
    assert!(!rig.tail.is_empty());
    assert_eq!(rig.eyes.len(), 2);

    let b = build(&species(BIPED), SEED);
    let biped = bridge(&b.graph, &b.mesh, &b.rig).expect("biped converts");
    let rig = MotorRig::new(&biped.skeleton).expect("motor accepts the biped");
    assert_eq!(rig.legs.len(), 2);
}

#[test]
fn leg_chains_are_three_bone_runs_on_the_ground() {
    let b = quadruped();
    let legs = leg_chains(&b.skeleton);
    assert!(!legs.is_empty());
    let ground = lowest_mesh_y(&b);
    for c in legs {
        assert_eq!(c.bones.len(), 3, "leg `{}` must have three bones", c.id);
        for w in c.bones.windows(2) {
            assert_eq!(b.skeleton.bones[w[1] as usize].parent, Some(w[0]), "leg `{}` is not a parent-child run", c.id);
        }
        assert!((c.contact.y - ground).abs() < 1e-3, "leg `{}` contact y {} vs ground {}", c.id, c.contact.y, ground);
        assert!(c.end_radius > 0.0, "leg `{}` has end_radius {}", c.id, c.end_radius);
    }
}

#[test]
fn bone_axes_point_from_joint_to_tip() {
    let b = quadruped();
    let cos5 = 5.0f32.to_radians().cos();
    for (i, bone) in b.skeleton.bones.iter().enumerate() {
        if bone.length <= 0.0 {
            // The root has no tip; it is the identity frame at the origin.
            continue;
        }
        let w = b.skeleton.rest_world[i];
        let axis = (w.r * Vec3::Y).normalize();
        let tip = w.point(Vec3::Y * bone.length);
        let to_tip = (tip - w.t).normalize();
        assert!(axis.dot(to_tip) >= cos5, "bone `{}` axis is off its tip direction", bone.name);
    }
}

#[test]
fn mesh_carries_positions_uvs_tangents_and_skinning() {
    let built = build(&species(QUADRUPED), SEED);
    let b = bridge(&built.graph, &built.mesh, &built.rig).expect("converts");
    assert_eq!(b.mesh.vertices.len(), built.mesh.positions.len());
    assert_eq!(b.mesh.indices, built.mesh.indices);
    for (i, v) in b.mesh.vertices.iter().enumerate() {
        assert_eq!(v.uv, built.mesh.uvs[i]);
        assert_eq!(v.tangent, built.mesh.tangents[i]);
        let sum: f32 = v.weights.iter().sum();
        assert!((sum - 1.0).abs() < 1e-3, "vertex {i} weights sum to {sum}");
        for (j, w) in v.joints.iter().zip(v.weights.iter()) {
            if *w > 0.0 {
                assert!((*j as usize) < b.skeleton.bones.len(), "vertex {i} joint {j} out of range");
            }
        }
    }
}

#[test]
fn quadruped_face_has_lidded_eyes_facing_forward() {
    let b = quadruped();
    assert_eq!(b.face.eyes.len(), 2);
    let sides: Vec<Side> = b.face.eyes.iter().map(|e| e.side).collect();
    assert!(sides.contains(&Side::Left) && sides.contains(&Side::Right), "eyes must sit on opposite sides: {sides:?}");
    for e in &b.face.eyes {
        assert!(e.upper_lid.is_some() && e.lower_lid.is_some(), "eye {:?} lacks a lid", e.side);
        assert!(e.forward.z > 0.0, "eye {:?} faces {:?}", e.side, e.forward);
    }
}

#[test]
fn hind_leg_contacts_mirror_across_the_sagittal_plane() {
    let b = quadruped();
    let hind = |side: Side| leg_chains(&b.skeleton).into_iter().find(|c| c.side == side && c.id.starts_with("leg.hind"));
    let (Some(l), Some(r)) = (hind(Side::Left), hind(Side::Right)) else {
        panic!("quadruped has no hind leg chains");
    };
    assert!((l.contact.x + r.contact.x).abs() < 1e-3, "x {} vs {}", l.contact.x, r.contact.x);
    assert!((l.contact.y - r.contact.y).abs() < 1e-3);
    assert!((l.contact.z - r.contact.z).abs() < 1e-3);
}

#[test]
fn every_species_converts_deterministically() {
    for (name, text) in SPECIES {
        let built = build(&species(text), SEED);
        let a = bridge(&built.graph, &built.mesh, &built.rig).unwrap_or_else(|e| panic!("{name}: {e}"));
        let b = bridge(&built.graph, &built.mesh, &built.rig).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(a, b, "{name} converts differently on a second run");
        a.skeleton.check().unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(a.skeleton.bones.iter().any(|b| b.role == BoneRole::Root), "{name} has no root");
    }
}
