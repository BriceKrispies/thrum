//! Head sculpt stacks (`ontogen.sculpt/1`, docs/head-sculpt.md): ordered, named, local surface
//! operators applied to a face cage at subdivision levels 0, 1 and 2.
//!
//! This module holds the data only: what an operator is, where it acts and how far its effect
//! reaches, and how a design edits a stack. `thrum-gen-mesh` builds the default stack of a head
//! archetype and applies it; `thrum-gen-design` records edits as revisions.
//!
//! Units: lengths are in head widths (`hw`, the realized skull width), so a stack keeps its meaning
//! on heads of any size. Directions are in the head frame: +X towards the creature's left, +Y
//! forward along the skull, +Z up.

use serde::{Deserialize, Serialize};

/// Schema id of a sculpt stack.
pub const SCULPT_SCHEMA: &str = "ontogen.sculpt/1";

/// Highest subdivision level an operator can act at (the final mesh).
pub const SCULPT_MAX_LEVEL: u8 = 2;

fn yes() -> bool {
    true
}

fn is_true(b: &bool) -> bool {
    *b
}

/// What an operator does. Amounts are in head widths unless stated.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SculptKind {
    /// Push the surface out along its normal by `amount` (negative pulls it in): a mass swells.
    Inflate { amount: f32 },
    /// Move the surface towards a plane by `amount` (`0..1` of the way). The plane passes through
    /// the region's weighted centroid; its normal is `normal` (head frame) or else the region's
    /// average normal. Facial planes: the cheek plane, the muzzle's side and top.
    Flatten {
        amount: f32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        normal: Option<[f32; 3]>,
    },
    /// A plane change along the region's core: the core sinks by `depth` and the band beside it
    /// is drawn towards the core by `sharpness` (`0..1`), so the surface turns over a tight edge.
    Crease { depth: f32, sharpness: f32 },
    /// A soft channel: the surface sinks by `depth` along its normal with a smooth profile.
    Groove { depth: f32 },
    /// Draw the band around the core towards it by `amount` (`0..1`), tightening the surface
    /// without moving it in or out.
    Pinch { amount: f32 },
    /// Roll an edge (lip, lid): the band next to the core bulges out by `amount` while the core
    /// itself turns in by half of it, so the edge reads as a rounded roll into the opening.
    Roll { amount: f32 },
    /// Translate by `offset` (head frame, head widths), mirrored on the right side.
    Move { offset: [f32; 3] },
}

impl SculptKind {
    pub fn name(&self) -> &'static str {
        match self {
            SculptKind::Inflate { .. } => "inflate",
            SculptKind::Flatten { .. } => "flatten",
            SculptKind::Crease { .. } => "crease",
            SculptKind::Groove { .. } => "groove",
            SculptKind::Pinch { .. } => "pinch",
            SculptKind::Roll { .. } => "roll",
            SculptKind::Move { .. } => "move",
        }
    }
}

/// Where an operator acts: the union of named cage groups (weights as the cage defines them) and
/// spheres of `radius` around named landmarks. Group names follow the head's sides: `cheek` means
/// `cheek.left` and `cheek.right` for a mirrored operator.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SculptRegion {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub landmarks: Vec<String>,
    /// Radius of the landmark spheres, head widths.
    #[serde(default)]
    pub radius: f32,
}

/// How the effect fades away from the region's core (vertices whose region weight is at least
/// one half). Beyond `radius` nothing moves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FalloffKind {
    /// Shortest path over the mesh's edges: the effect never jumps across a gap (lip to lip,
    /// lid to cheek).
    #[default]
    Geodesic,
    /// Straight-line distance.
    Smooth,
    /// Only the region's own weights.
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Falloff {
    #[serde(default)]
    pub kind: FalloffKind,
    /// Head widths.
    pub radius: f32,
}

impl Default for Falloff {
    fn default() -> Self {
        Falloff { kind: FalloffKind::Geodesic, radius: 0.08 }
    }
}

/// Which side of the face an operator acts on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SculptSide {
    /// Both sides, the right as the mirror image of the left (and the midline).
    #[default]
    Both,
    Left,
    Right,
}

/// One named operator of a stack.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SculptOp {
    /// Unique within the stack: how revisions and agents address it (`stop.groove`).
    pub name: String,
    /// Subdivision level `0..=2` it acts at: 0 on the cage (primary and secondary forms), 1 and 2
    /// on the finer meshes (secondary and tertiary forms).
    pub level: u8,
    /// What it does, with its parameters.
    #[serde(rename = "op")]
    pub kind: SculptKind,
    pub region: SculptRegion,
    #[serde(default)]
    pub falloff: Falloff,
    #[serde(default, skip_serializing_if = "is_both")]
    pub side: SculptSide,
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub enabled: bool,
}

fn is_both(s: &SculptSide) -> bool {
    *s == SculptSide::Both
}

/// An ordered stack of operators for one head archetype. Operators of a level apply in stack order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SculptStack {
    /// [`SCULPT_SCHEMA`].
    pub schema: String,
    /// Head representation the stack belongs to (`face.round.v2`).
    pub archetype: String,
    pub ops: Vec<SculptOp>,
}

/// One edit of a design's sculpt stack, applied by name on top of the archetype's default stack.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum SculptEdit {
    /// Add an operator, or replace the one of the same name in place. A new operator goes after
    /// `after` when given, else at the end of the stack.
    Add {
        op: SculptOp,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<String>,
    },
    /// Change one numeric parameter of an operator (see [`SculptOp::set_param`]).
    Set { name: String, param: String, value: f32 },
    /// Switch an operator off (or back on) without losing it.
    Enable { name: String, enabled: bool },
    /// Take an operator out of the stack.
    Remove { name: String },
}

impl SculptEdit {
    /// The operator the edit addresses.
    pub fn target(&self) -> &str {
        match self {
            SculptEdit::Add { op, .. } => &op.name,
            SculptEdit::Set { name, .. } | SculptEdit::Enable { name, .. } | SculptEdit::Remove { name } => name,
        }
    }

    /// Why the edit is malformed, if it is.
    pub fn problem(&self) -> Option<String> {
        if self.target().trim().is_empty() {
            return Some("a sculpt edit needs an operator name".into());
        }
        match self {
            SculptEdit::Add { op, .. } => op.problem(),
            SculptEdit::Set { param, value, .. } => {
                if !value.is_finite() {
                    Some(format!("the value of `{param}` is not finite"))
                } else if !SculptOp::PARAMS.contains(&param.as_str()) {
                    Some(format!("`{param}` is not a sculpt parameter (one of {})", SculptOp::PARAMS.join(", ")))
                } else {
                    None
                }
            }
            _ => None,
        }
    }
}

impl SculptOp {
    /// Numeric parameters [`SculptOp::set_param`] knows. Not every kind has every one.
    pub const PARAMS: &'static [&'static str] =
        &["level", "amount", "depth", "sharpness", "falloff.radius", "region.radius", "offset.x", "offset.y", "offset.z", "normal.x", "normal.y", "normal.z"];

    /// Why the operator is malformed, if it is.
    pub fn problem(&self) -> Option<String> {
        if self.name.trim().is_empty() {
            return Some("a sculpt operator needs a name".into());
        }
        if self.level > SCULPT_MAX_LEVEL {
            return Some(format!("operator `{}` acts at level {}, beyond {}", self.name, self.level, SCULPT_MAX_LEVEL));
        }
        if self.region.groups.is_empty() && self.region.landmarks.is_empty() {
            return Some(format!("operator `{}` has an empty region", self.name));
        }
        let mut nums = vec![self.falloff.radius, self.region.radius];
        match &self.kind {
            SculptKind::Inflate { amount } | SculptKind::Pinch { amount } | SculptKind::Roll { amount } => nums.push(*amount),
            SculptKind::Flatten { amount, normal } => {
                nums.push(*amount);
                nums.extend(normal.iter().flatten());
            }
            SculptKind::Crease { depth, sharpness } => nums.extend([*depth, *sharpness]),
            SculptKind::Groove { depth } => nums.push(*depth),
            SculptKind::Move { offset } => nums.extend(offset),
        }
        if nums.iter().any(|v| !v.is_finite()) {
            return Some(format!("operator `{}` has a non-finite value", self.name));
        }
        if self.falloff.radius < 0.0 || self.region.radius < 0.0 {
            return Some(format!("operator `{}` has a negative radius", self.name));
        }
        None
    }

    /// Read a numeric parameter by name.
    pub fn param(&self, param: &str) -> Option<f32> {
        let axis = |v: &[f32; 3], a: &str| match a {
            "x" => Some(v[0]),
            "y" => Some(v[1]),
            "z" => Some(v[2]),
            _ => None,
        };
        match (param, &self.kind) {
            ("level", _) => Some(self.level as f32),
            ("falloff.radius", _) => Some(self.falloff.radius),
            ("region.radius", _) => Some(self.region.radius),
            ("amount", SculptKind::Inflate { amount })
            | ("amount", SculptKind::Pinch { amount })
            | ("amount", SculptKind::Roll { amount })
            | ("amount", SculptKind::Flatten { amount, .. }) => Some(*amount),
            ("depth", SculptKind::Crease { depth, .. }) | ("depth", SculptKind::Groove { depth }) => Some(*depth),
            ("sharpness", SculptKind::Crease { sharpness, .. }) => Some(*sharpness),
            (p, SculptKind::Move { offset }) if p.starts_with("offset.") => axis(offset, &p[7..]),
            (p, SculptKind::Flatten { normal: Some(n), .. }) if p.starts_with("normal.") => axis(n, &p[7..]),
            _ => None,
        }
    }

    /// Set a numeric parameter by name. `Err` names the parameters this operator has.
    pub fn set_param(&mut self, param: &str, value: f32) -> Result<(), String> {
        if !value.is_finite() {
            return Err(format!("the value of `{param}` is not finite"));
        }
        let set_axis = |v: &mut [f32; 3], a: &str| -> bool {
            let i = match a {
                "x" => 0,
                "y" => 1,
                "z" => 2,
                _ => return false,
            };
            v[i] = value;
            true
        };
        let ok = match (param, &mut self.kind) {
            ("level", _) => {
                if !(0.0..=SCULPT_MAX_LEVEL as f32).contains(&value) || value.fract() != 0.0 {
                    return Err(format!("level must be 0, 1 or 2, not {value}"));
                }
                self.level = value as u8;
                true
            }
            ("falloff.radius", _) => {
                self.falloff.radius = value.max(0.0);
                true
            }
            ("region.radius", _) => {
                self.region.radius = value.max(0.0);
                true
            }
            ("amount", SculptKind::Inflate { amount })
            | ("amount", SculptKind::Pinch { amount })
            | ("amount", SculptKind::Roll { amount })
            | ("amount", SculptKind::Flatten { amount, .. }) => {
                *amount = value;
                true
            }
            ("depth", SculptKind::Crease { depth, .. }) | ("depth", SculptKind::Groove { depth }) => {
                *depth = value;
                true
            }
            ("sharpness", SculptKind::Crease { sharpness, .. }) => {
                *sharpness = value;
                true
            }
            (p, SculptKind::Move { offset }) if p.starts_with("offset.") => set_axis(offset, &p[7..]),
            (p, SculptKind::Flatten { normal, .. }) if p.starts_with("normal.") => {
                let n = normal.get_or_insert([0.0, 0.0, 0.0]);
                set_axis(n, &p[7..])
            }
            _ => false,
        };
        if ok {
            Ok(())
        } else {
            let have: Vec<&str> = Self::PARAMS.iter().copied().filter(|p| self.param(p).is_some()).collect();
            Err(format!("operator `{}` ({}) has no parameter `{param}`; it has {}", self.name, self.kind.name(), have.join(", ")))
        }
    }
}

impl SculptStack {
    pub fn new(archetype: &str, ops: Vec<SculptOp>) -> SculptStack {
        SculptStack { schema: SCULPT_SCHEMA.to_string(), archetype: archetype.to_string(), ops }
    }

    pub fn get(&self, name: &str) -> Option<&SculptOp> {
        self.ops.iter().find(|o| o.name == name)
    }

    /// Apply `edits` in order. Edits that address no operator (or are malformed) are skipped and
    /// reported, one message each, so a stale revision never breaks the mesh.
    pub fn apply_edits(&mut self, edits: &[SculptEdit]) -> Vec<String> {
        let mut notes = Vec::new();
        for e in edits {
            if let Some(p) = e.problem() {
                notes.push(p);
                continue;
            }
            let at = self.ops.iter().position(|o| o.name == e.target());
            match (e, at) {
                (SculptEdit::Add { op, .. }, Some(i)) => self.ops[i] = op.clone(),
                (SculptEdit::Add { op, after }, None) => {
                    let pos = after.as_deref().and_then(|a| self.ops.iter().position(|o| o.name == a)).map_or(self.ops.len(), |i| i + 1);
                    self.ops.insert(pos, op.clone());
                }
                (SculptEdit::Set { param, value, .. }, Some(i)) => {
                    if let Err(m) = self.ops[i].set_param(param, *value) {
                        notes.push(m);
                    }
                }
                (SculptEdit::Enable { enabled, .. }, Some(i)) => self.ops[i].enabled = *enabled,
                (SculptEdit::Remove { .. }, Some(i)) => {
                    self.ops.remove(i);
                }
                (_, None) => notes.push(format!("no sculpt operator `{}` in the `{}` stack", e.target(), self.archetype)),
            }
        }
        notes
    }
}

/// An edit of one junction of the head form (docs/sculptural-anatomy.md section 2.5): the fields
/// it sets on the junction's default record, the rest left as they are. Species archetypes write
/// them under `junctions` (keyed by junction id, `face.muzzle`), revisions through `set_relation`
/// on the junction's relation id; the resolved edits ride on the anatomy graph (`junctions`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JunctionEdit {
    /// Band width, in the junction's unit (face units, or eye radii for the ocular junctions).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<f32>,
    /// Signed valley at the seam, in the junction's unit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valley: Option<f32>,
    /// 0..1: how much of the junction's width applies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strength: Option<f32>,
    /// For `emerge`: share of the emerging region's length the band reaches (0 unsets it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reach: Option<f32>,
    /// `quadratic`, `cubic` or `circular`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// `smooth`, `crease` or `lip`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuity: Option<String>,
    /// The continuity's bound angle: the largest smooth dihedral or the least crease dihedral.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuity_deg: Option<f32>,
}

impl JunctionEdit {
    /// `other`'s fields over this edit's.
    pub fn merged(&self, other: &JunctionEdit) -> JunctionEdit {
        JunctionEdit {
            width: other.width.or(self.width),
            valley: other.valley.or(self.valley),
            strength: other.strength.or(self.strength),
            reach: other.reach.or(self.reach),
            profile: other.profile.clone().or_else(|| self.profile.clone()),
            continuity: other.continuity.clone().or_else(|| self.continuity.clone()),
            continuity_deg: other.continuity_deg.or(self.continuity_deg),
        }
    }
}
