//! Rig synthesis: skeleton, skin weights, collision proxies, IK and joint limits, all
//! derived from the anatomical [`Blueprint`] rather than assigned ad hoc.
use thrum_core::blueprint::{Blueprint, Layer, Shape};
use thrum_core::math::{rot_between, two_bone_mid, Xf};
use thrum_core::mesh::{SkinnedMesh, KIND_BODY};
use thrum_core::skeleton::*;
use thrum_core::{Quat, Vec3};

/// Rotation whose +Y points along `y`, with +Z as close to `z_hint` as possible.
fn bone_basis(y: Vec3, z_hint: Vec3) -> Quat {
    let y = y.normalize_or(Vec3::Y);
    let mut x = y.cross(z_hint);
    if x.length_squared() < 1e-8 {
        x = y.cross(Vec3::X);
    }
    let x = x.normalize();
    let z = x.cross(y);
    Quat::from_mat3(&thrum_core::glam::Mat3::from_cols(x, y, z)).normalize()
}

/// Build the skeleton described by a blueprint's bone plan.
pub fn build_skeleton(bp: &Blueprint) -> Skeleton {
    let mut world: Vec<Xf> = Vec::with_capacity(bp.bones.len());
    let mut bones = Vec::with_capacity(bp.bones.len());
    for plan in &bp.bones {
        let dir = plan.tail - plan.head;
        let w = Xf::new(plan.head, bone_basis(dir, Vec3::Z));
        let rest = match plan.parent {
            Some(p) => world[p as usize].inverse().mul(&w),
            None => w,
        };
        world.push(w);
        bones.push(Bone {
            name: plan.name.clone(),
            parent: plan.parent,
            rest,
            length: dir.length(),
            role: plan.role,
            side: plan.side,
            limit: plan.limit,
            part: bp.parts[plan.part as usize].name.clone(),
        });
    }
    let chains = bp
        .chains
        .iter()
        .map(|c| Chain { id: c.id.clone(), kind: c.kind, side: c.side, bones: c.bones.clone(), contact: c.contact, end_radius: c.end_radius, bend: c.bend })
        .collect();
    let eyes = bp
        .eyes
        .iter()
        .map(|e| EyeSocket {
            name: e.name.clone(),
            bone: e.bone,
            side: e.side,
            center: e.center,
            forward: e.forward,
            up: e.up,
            radius: e.radius,
            iris: e.iris,
            pupil: e.pupil,
            lid: e.lid,
        })
        .collect();
    let attachments =
        bp.attachments.iter().map(|a| Attachment { name: a.name.clone(), bone: a.bone, offset: world[a.bone as usize].inverse().point(a.pos) }).collect();
    let mut proxies = Vec::new();
    for prim in &bp.prims {
        if prim.layer != Layer::Body {
            continue;
        }
        let inv = world[prim.bone as usize].inverse();
        match prim.shape {
            Shape::RoundCone { a, b, ra, rb } => proxies.push(Proxy { bone: prim.bone, a: inv.point(a), b: inv.point(b), radius: ra.max(rb) }),
            Shape::Ellipsoid { center, rot, radii } => {
                // Capsule along the longest axis.
                let (axis, long) = if radii.x >= radii.y && radii.x >= radii.z {
                    (Vec3::X, radii.x)
                } else if radii.y >= radii.z {
                    (Vec3::Y, radii.y)
                } else {
                    (Vec3::Z, radii.z)
                };
                let r = (radii.x + radii.y + radii.z - long) * 0.5;
                let half = rot * axis * (long - r).max(0.0);
                proxies.push(Proxy { bone: prim.bone, a: inv.point(center - half), b: inv.point(center + half), radius: r });
            }
        }
    }
    let mut skel = Skeleton { bones, chains, eyes, attachments, proxies, rest_world: Vec::new() };
    skel.refresh_rest_world();
    skel
}

/// Compute skin weights for the body vertices of `mesh` from the blueprint.
///
/// Each implicit primitive is rigid to one bone; a vertex is influenced by the
/// primitives close to it, restricted to its own part, that part's parent and its
/// children, so neighbouring but unrelated structures (two paws side by side) never
/// drag each other.
pub fn bind(bp: &Blueprint, mesh: &mut SkinnedMesh, cell: f32) {
    let related =
        |owner: u16, other: u16| -> bool { owner == other || bp.parts[owner as usize].parent == Some(other) || bp.parts[other as usize].parent == Some(owner) };
    let nb = bp.bones.len();
    let mut acc = vec![0.0f32; nb];
    for i in 0..mesh.vertices.len() {
        if mesh.vertices[i].kind != KIND_BODY {
            continue;
        }
        let p = Vec3::from(mesh.vertices[i].pos);
        let owner = mesh.vertex_part[i];
        acc.iter_mut().for_each(|a| *a = 0.0);
        for prim in &bp.prims {
            if prim.layer != Layer::Body || !related(owner, prim.part) {
                continue;
            }
            let d = prim.shape.dist(p).0.max(0.0);
            let sigma = (prim.blend * 0.45).max(cell * 1.5);
            let w = (-(d / sigma) * (d / sigma)).exp();
            acc[prim.bone as usize] += w;
        }
        let mut top = [(0u16, 0.0f32); 4];
        for (b, w) in acc.iter().enumerate() {
            if *w <= top[3].1 {
                continue;
            }
            top[3] = (b as u16, *w);
            top.sort_by(|x, y| y.1.partial_cmp(&x.1).unwrap_or(std::cmp::Ordering::Equal));
        }
        let sum: f32 = top.iter().map(|t| t.1).sum();
        let v = &mut mesh.vertices[i];
        if sum < 1e-12 {
            v.joints = [bp.parts[owner as usize].bone, 0, 0, 0];
            v.weights = [1.0, 0.0, 0.0, 0.0];
        } else {
            for k in 0..4 {
                v.joints[k] = top[k].0;
                v.weights[k] = top[k].1 / sum;
            }
        }
    }
}

/// Rig integrity over a bound mesh: weights normalized, joints in range.
pub fn check_binding(skel: &Skeleton, mesh: &SkinnedMesh) -> Result<(), String> {
    skel.check()?;
    for (i, v) in mesh.vertices.iter().enumerate() {
        let sum: f32 = v.weights.iter().sum();
        if (sum - 1.0).abs() > 1e-3 {
            return Err(format!("vertex {i} weights sum to {sum}"));
        }
        if v.joints.iter().zip(&v.weights).any(|(j, w)| *w > 0.0 && *j as usize >= skel.bones.len()) {
            return Err(format!("vertex {i} references a missing joint"));
        }
    }
    Ok(())
}

// ------------------------------------------------------------------ pose tools

/// Set a bone's local rotation so that it points along `dir` (model space), keeping the
/// twist it has at rest. `parent_world` is the current model-space transform of the
/// bone's parent.
pub fn aim_bone(skel: &Skeleton, pose: &mut Pose, bone: usize, parent_world: &Xf, dir: Vec3) -> Xf {
    let rest = skel.bones[bone].rest;
    let unposed = parent_world.r * rest.r;
    let cur = unposed * Vec3::Y;
    let world_r = (rot_between(cur, dir) * unposed).normalize();
    pose.local[bone].r = (parent_world.r.inverse() * world_r).normalize();
    pose.local[bone].t = rest.t;
    parent_world.mul(&pose.local[bone])
}

/// Result of a limb solve.
#[derive(Clone, Copy, Debug)]
pub struct LimbSolve {
    /// Model-space transform of the end bone (foot / hand).
    pub end: Xf,
    /// False when the target was out of reach and the limb is fully extended.
    pub reached: bool,
    /// Extension ratio in [0, 1] of the two long bones.
    pub extension: f32,
}

/// Analytic two-bone IK for a three-bone limb chain (upper, lower, end).
///
/// Places the end joint (ankle / wrist) at `target`, bending towards `pole`, and
/// points the end bone along `end_dir`. All inputs are in model space.
pub fn solve_limb(skel: &Skeleton, pose: &mut Pose, chain: &Chain, parent_world: &Xf, target: Vec3, pole: Vec3, end_dir: Vec3) -> LimbSolve {
    let (ub, lb, eb) = (chain.bones[0] as usize, chain.bones[1] as usize, chain.bones[2] as usize);
    let l1 = skel.bones[ub].length;
    let l2 = skel.bones[lb].length;
    let root = parent_world.point(skel.bones[ub].rest.t);
    let (mid, reached) = two_bone_mid(root, target, l1, l2, pole);
    let uw = aim_bone(skel, pose, ub, parent_world, mid - root);
    let reach_target = if reached { target } else { mid + (target - mid).normalize_or(Vec3::NEG_Y) * l2 };
    let lw = aim_bone(skel, pose, lb, &uw, reach_target - mid);
    let end = aim_bone(skel, pose, eb, &lw, end_dir);
    LimbSolve { end, reached, extension: ((target - root).length() / (l1 + l2)).min(1.0) }
}

/// Split a rotation into swing (perpendicular to `axis`) and twist (about `axis`).
pub fn swing_twist(q: Quat, axis: Vec3) -> (Quat, Quat) {
    let v = Vec3::new(q.x, q.y, q.z);
    let proj = axis * v.dot(axis);
    let twist = Quat::from_xyzw(proj.x, proj.y, proj.z, q.w);
    let twist = if twist.length_squared() < 1e-12 { Quat::IDENTITY } else { twist.normalize() };
    let swing = (q * twist.inverse()).normalize();
    (swing, twist)
}

fn angle_of(q: Quat) -> f32 {
    2.0 * q.w.abs().clamp(0.0, 1.0).acos()
}

fn limit_angle(q: Quat, max: f32) -> Quat {
    let a = angle_of(q);
    if a <= max || a < 1e-6 {
        q
    } else {
        Quat::IDENTITY.slerp(if q.w < 0.0 { -q } else { q }, max / a)
    }
}

/// How far a local rotation exceeds its joint limit, in radians (0 when inside).
pub fn limit_excess(bone: &Bone, local: Quat) -> f32 {
    let delta = bone.rest.r.inverse() * local;
    let (swing, twist) = swing_twist(delta, Vec3::Y);
    (angle_of(swing) - bone.limit.swing).max(0.0) + (angle_of(twist) - bone.limit.twist).max(0.0)
}

/// Clamp one local rotation to its bone's joint limit.
pub fn clamp_local(bone: &Bone, local: Quat) -> Quat {
    let delta = bone.rest.r.inverse() * local;
    let (swing, twist) = swing_twist(delta, Vec3::Y);
    (bone.rest.r * limit_angle(swing, bone.limit.swing) * limit_angle(twist, bone.limit.twist)).normalize()
}

/// Clamp every joint of a pose to its limits. Returns the summed excess removed.
pub fn clamp_pose(skel: &Skeleton, pose: &mut Pose) -> f32 {
    let mut total = 0.0;
    for (bone, local) in skel.bones.iter().zip(pose.local.iter_mut()) {
        let delta = bone.rest.r.inverse() * local.r;
        let (swing, twist) = swing_twist(delta, Vec3::Y);
        let excess = (angle_of(swing) - bone.limit.swing).max(0.0) + (angle_of(twist) - bone.limit.twist).max(0.0);
        if excess > 0.0 {
            total += excess;
            let clamped = limit_angle(swing, bone.limit.swing) * limit_angle(twist, bone.limit.twist);
            local.r = (bone.rest.r * clamped).normalize();
        }
    }
    total
}

/// Model-space position of a named attachment under a posed skeleton.
pub fn attachment_pos(skel: &Skeleton, world: &[Xf], name: &str) -> Option<Vec3> {
    skel.attachment(name).map(|a| world[a.bone as usize].point(a.offset))
}
