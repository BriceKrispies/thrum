//! Skeleton, pose and rig metadata.
use crate::math::Xf;
use glam::{Mat4, Vec3};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Center,
    Left,
    Right,
}

impl Side {
    /// +1 for left (+X), -1 for right, 0 for centre.
    pub fn sign(self) -> f32 {
        match self {
            Side::Center => 0.0,
            Side::Left => 1.0,
            Side::Right => -1.0,
        }
    }
    pub fn suffix(self) -> &'static str {
        match self {
            Side::Center => "",
            Side::Left => ".l",
            Side::Right => ".r",
        }
    }
}

/// What a bone is for. Motor control addresses bones by role, never by index.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoneRole {
    Root,
    Hips,
    Spine,
    Chest,
    Neck,
    Head,
    Jaw,
    Ear,
    UpperLeg,
    LowerLeg,
    Foot,
    UpperArm,
    LowerArm,
    Hand,
    Tail,
    /// Bones found on generated rigs with articulated faces.
    Eye,
    Lid,
    Brow,
    Muzzle,
    Other,
}

/// Joint limit relative to the rest pose: a swing cone and a twist range, in radians.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct JointLimit {
    pub swing: f32,
    pub twist: f32,
}

impl JointLimit {
    pub const FREE: JointLimit = JointLimit { swing: std::f32::consts::PI, twist: std::f32::consts::PI };
    pub fn deg(swing: f32, twist: f32) -> Self {
        Self { swing: swing.to_radians(), twist: twist.to_radians() }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Bone {
    /// Stable name, e.g. `leg_front.l.upper`.
    pub name: String,
    pub parent: Option<u16>,
    /// Rest transform relative to the parent bone. Bones point along their local +Y.
    pub rest: Xf,
    pub length: f32,
    pub role: BoneRole,
    pub side: Side,
    pub limit: JointLimit,
    /// Part instance this bone was generated from.
    pub part: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChainKind {
    Spine,
    Neck,
    Leg,
    Arm,
    Tail,
    Ear,
}

/// An ordered run of bones with a shared function (root first).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Chain {
    pub id: String,
    pub kind: ChainKind,
    pub side: Side,
    pub bones: Vec<u16>,
    /// Legs: rest position of the sole contact point in model space.
    pub contact: Vec3,
    /// Legs: sole offset below the ankle (m); arms: hand radius.
    pub end_radius: f32,
    /// Legs: preferred bend direction, +1 forward, -1 backward.
    pub bend: f32,
}

/// An eyeball: rigid to `bone`, shaded procedurally.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EyeSocket {
    pub name: String,
    pub bone: u16,
    pub side: Side,
    /// Centre in model space at rest.
    pub center: Vec3,
    /// Outward-facing resting gaze axis in model space.
    pub forward: Vec3,
    /// Socket up axis in model space.
    pub up: Vec3,
    pub radius: f32,
    pub iris: f32,
    pub pupil: f32,
    pub lid: f32,
}

/// A named point rigid to a bone (nose tip, crown, tail tip, ...).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Attachment {
    pub name: String,
    pub bone: u16,
    /// Offset in the bone's local frame.
    pub offset: Vec3,
}

/// Capsule collision/contact proxy rigid to a bone.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Proxy {
    pub bone: u16,
    pub a: Vec3,
    pub b: Vec3,
    pub radius: f32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Skeleton {
    pub bones: Vec<Bone>,
    pub chains: Vec<Chain>,
    pub eyes: Vec<EyeSocket>,
    pub attachments: Vec<Attachment>,
    pub proxies: Vec<Proxy>,
    /// Rest model-space transform of each bone (derived, cached).
    pub rest_world: Vec<Xf>,
}

impl Skeleton {
    pub fn bone_index(&self, name: &str) -> Option<usize> {
        self.bones.iter().position(|b| b.name == name)
    }
    pub fn find_role(&self, role: BoneRole) -> Option<usize> {
        self.bones.iter().position(|b| b.role == role)
    }
    pub fn chains_of(&self, kind: ChainKind) -> impl Iterator<Item = &Chain> {
        self.chains.iter().filter(move |c| c.kind == kind)
    }
    pub fn chain(&self, id: &str) -> Option<&Chain> {
        self.chains.iter().find(|c| c.id == id)
    }
    pub fn attachment(&self, name: &str) -> Option<&Attachment> {
        self.attachments.iter().find(|a| a.name == name)
    }
    pub fn rest_pose(&self) -> Pose {
        Pose { local: self.bones.iter().map(|b| b.rest).collect() }
    }
    /// Recompute `rest_world` from the local rest transforms.
    pub fn refresh_rest_world(&mut self) {
        self.rest_world = self.rest_pose().world(self);
    }
    /// Inverse bind matrices, one per bone.
    pub fn inverse_bind(&self) -> Vec<Mat4> {
        self.rest_world.iter().map(|x| x.inverse().to_mat4()).collect()
    }
    /// Integrity check: parents precede children, lengths finite, chains valid.
    pub fn check(&self) -> Result<(), String> {
        for (i, b) in self.bones.iter().enumerate() {
            match b.parent {
                Some(p) if p as usize >= i => return Err(format!("bone `{}` has parent index {} >= own index {}", b.name, p, i)),
                None if i != 0 => return Err(format!("bone `{}` has no parent but is not the root", b.name)),
                _ => {}
            }
            if !b.length.is_finite() || !b.rest.t.is_finite() || !b.rest.r.is_finite() {
                return Err(format!("bone `{}` has non-finite rest data", b.name));
            }
        }
        for c in &self.chains {
            if c.bones.is_empty() || c.bones.iter().any(|b| *b as usize >= self.bones.len()) {
                return Err(format!("chain `{}` references missing bones", c.id));
            }
            for w in c.bones.windows(2) {
                if self.bones[w[1] as usize].parent != Some(w[0]) {
                    return Err(format!("chain `{}` is not a parent-child run", c.id));
                }
            }
        }
        let mut names = std::collections::BTreeSet::new();
        for b in &self.bones {
            if !names.insert(&b.name) {
                return Err(format!("duplicate bone name `{}`", b.name));
            }
        }
        Ok(())
    }
}

/// Local bone transforms for one instant.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Pose {
    pub local: Vec<Xf>,
}

impl Pose {
    /// Forward kinematics: model-space transform of every bone.
    pub fn world(&self, skel: &Skeleton) -> Vec<Xf> {
        let mut out: Vec<Xf> = Vec::with_capacity(self.local.len());
        for (i, b) in skel.bones.iter().enumerate() {
            let w = match b.parent {
                Some(p) => out[p as usize].mul(&self.local[i]),
                None => self.local[i],
            };
            out.push(w);
        }
        out
    }

    /// Skinning matrices (`world * inverse_bind`) pre-multiplied by `root`.
    pub fn skin_matrices(&self, skel: &Skeleton, root: &Mat4) -> Vec<Mat4> {
        let world = self.world(skel);
        world.iter().zip(&skel.rest_world).map(|(w, rest)| *root * w.to_mat4() * rest.inverse().to_mat4()).collect()
    }
}

/// Per-tick state of one eye, produced by motor control and consumed by rendering.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct EyePose {
    /// Gaze direction in the socket frame (+Z is the resting gaze, +Y up).
    pub gaze: Vec3,
    /// Pupil size multiplier (1 = authored size).
    pub pupil: f32,
    /// Upper and lower lid closure in [0, 1].
    pub upper_lid: f32,
    pub lower_lid: f32,
}

impl Default for EyePose {
    fn default() -> Self {
        Self { gaze: Vec3::Z, pupil: 1.0, upper_lid: 0.1, lower_lid: 0.0 }
    }
}
