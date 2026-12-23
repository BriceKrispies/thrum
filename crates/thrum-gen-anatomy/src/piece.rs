//! The geometry of one node before it is named and attached, and the build
//! context every structure builder reads.

use crate::art::{Art, Shape};
use crate::geom::{closest_on_segment, mirror, mirror_v, normalize_or, radii_at, section_radius, segment_frame, shape_at, v3};
use glam::Vec3;
use std::collections::{BTreeMap, BTreeSet};
use thrum_gen_core::{Anchor, Blob, JointDef, JointKind, MassBinding, Part, PartKind, SectionShape, Segment, StructureKind, Tissue};

/// Placeholder node of a binding to the node's own bones.
pub(crate) const BIND_SELF: &str = "@self";
/// Placeholder node of a binding to the parent bone the node hangs from.
pub(crate) const BIND_PARENT: &str = "@parent";

/// Everything structure builders read besides their own parameters.
pub(crate) struct Ctx<'a> {
    pub art: &'a Art,
    pub shape: Shape,
    pub growth: f32,
    /// Contact-breadth factor per limb structure id, from the limb's load share.
    pub load: &'a BTreeMap<String, f32>,
    /// Kinds of the active child structures of each structure id.
    pub children: &'a BTreeMap<String, BTreeSet<StructureKind>>,
    /// The archetype's line of action, when the species declares archetypes.
    pub gesture: Option<&'a crate::design::Gesture>,
    /// Part designs of the archetype (`ear`, `horn`, `tail`, `muzzle`, `crest`).
    pub designs: Option<&'a BTreeMap<String, String>>,
    /// Elevation (degrees) of the placed torso's forward axis and its trunk length, set by
    /// the torso builder so that neck, head and tail can follow the line of action.
    pub frame: std::cell::Cell<(f32, f32)>,
    /// The archetype's motif (`ears`, `crest`, `tail_plume`, `horns`, `ruff`), or empty.
    pub motif: &'a str,
    /// The construction module of every structure.
    pub plan: &'a crate::library::ModulePlan,
    /// Design overrides of the second compile pass (none in the first).
    pub applied: &'a crate::overrides::Applied,
    /// The face vocabulary values (`ontogen.face/1`) of the archetype and the revisions.
    pub face: &'a crate::library::face::FaceSpec,
}

impl Ctx<'_> {
    pub fn has_child(&self, structure: &str, kind: StructureKind) -> bool {
        self.children.get(structure).is_some_and(|k| k.contains(&kind))
    }
    pub fn soft(&self, blend: f32) -> f32 {
        blend * self.art.soft_blend()
    }
    pub fn hard(&self, blend: f32) -> f32 {
        blend * self.art.hard_blend()
    }
}

pub(crate) fn ball(role: &str, lim: [f32; 3]) -> JointDef {
    JointDef { role: role.to_string(), kind: JointKind::Ball, min_deg: [-lim[0], -lim[1], -lim[2]], max_deg: lim }
}

pub(crate) fn hinge(role: &str, lo: f32, hi: f32) -> JointDef {
    JointDef { role: role.to_string(), kind: JointKind::Hinge, min_deg: [lo, 0.0, 0.0], max_deg: [hi, 0.0, 0.0] }
}

pub(crate) fn fixed(role: &str) -> JointDef {
    JointDef { role: role.to_string(), kind: JointKind::Fixed, min_deg: [0.0; 3], max_deg: [0.0; 3] }
}

/// A mass about to be added to a piece.
#[derive(Clone, Debug)]
pub(crate) struct Mass {
    pub name: String,
    pub segment: usize,
    pub center: Vec3,
    pub radii: [f32; 3],
    pub axes: [Vec3; 3],
    pub blend: f32,
    pub tissue: Tissue,
    pub zone: &'static str,
    pub subtract: bool,
    pub bind2: Option<(&'static str, u32, f32)>,
}

impl Mass {
    pub fn new(name: impl Into<String>, segment: usize, center: Vec3, radii: [f32; 3], axes: [Vec3; 3]) -> Mass {
        Mass {
            name: name.into(),
            segment,
            center,
            radii,
            axes,
            blend: 0.4 * radii[0].min(radii[1]).min(radii[2]),
            tissue: Tissue::Soft,
            zone: "",
            subtract: false,
            bind2: None,
        }
    }
    pub fn tissue(mut self, t: Tissue, zone: &'static str) -> Mass {
        self.tissue = t;
        self.zone = zone;
        self
    }
    pub fn blend(mut self, b: f32) -> Mass {
        self.blend = b;
        self
    }
    /// Bind to the node's own segment `seg` with weight `w`.
    pub fn bind_self(mut self, seg: usize, w: f32) -> Mass {
        self.bind2 = Some((BIND_SELF, seg as u32, w));
        self
    }
    /// Bind to the parent bone the node hangs from with weight `w`.
    pub fn bind_parent(mut self, w: f32) -> Mass {
        self.bind2 = Some((BIND_PARENT, 0, w));
        self
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Piece {
    pub names: Vec<String>,
    pub segments: Vec<Segment>,
    pub blobs: Vec<Blob>,
    pub parts: Vec<Part>,
    pub anchors: BTreeMap<String, Anchor>,
    pub blend: f32,
    /// Landmarks this node defines: base name (side suffix added for paired nodes;
    /// `foot` becomes `foot.<node id>`), position, segment.
    pub landmarks: Vec<(String, Vec3, u32)>,
    /// True when the chain had to be laid along the ground (tails).
    pub draped: bool,
    /// Repairs made while building this piece (recorded in the graph).
    pub repairs: Vec<thrum_gen_core::Repair>,
}

impl Piece {
    pub fn with_blend(blend: f32) -> Piece {
        Piece { blend, ..Piece::default() }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn seg(&mut self, name: &str, a: Vec3, b: Vec3, up: Vec3, ra: [f32; 2], rb: [f32; 2], joint: JointDef) {
        self.seg_shaped(name, a, b, up, ra, rb, joint, SectionShape::default(), SectionShape::default());
    }

    #[allow(clippy::too_many_arguments)]
    pub fn seg_shaped(&mut self, name: &str, a: Vec3, b: Vec3, up: Vec3, ra: [f32; 2], rb: [f32; 2], joint: JointDef, sa: SectionShape, sb: SectionShape) {
        self.names.push(name.to_string());
        self.segments.push(Segment {
            id: String::new(),
            start: a.to_array(),
            end: b.to_array(),
            up: up.to_array(),
            radii_start: ra,
            radii_end: rb,
            joint,
            shape_start: sa,
            shape_end: sb,
        });
    }

    pub fn mass(&mut self, m: Mass) {
        self.blobs.push(Blob {
            name: m.name,
            segment: m.segment as u32,
            center: m.center.to_array(),
            radii: m.radii,
            axes: [m.axes[0].to_array(), m.axes[1].to_array(), m.axes[2].to_array()],
            blend: m.blend,
            subtract: m.subtract,
            tissue: m.tissue,
            zone: m.zone.to_string(),
            bind2: m.bind2.map(|(node, segment, weight)| MassBinding { node: node.to_string(), segment, weight }),
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub fn part(
        &mut self,
        name: &str,
        kind: PartKind,
        segment: usize,
        center: Vec3,
        axes: [Vec3; 3],
        size: [f32; 3],
        tissue: Tissue,
        zone: &str,
        params: [f32; 4],
    ) {
        self.parts.push(Part {
            design: String::new(),
            path: Vec::new(),
            sections: Vec::new(),
            profile: Vec::new(),
            name: name.to_string(),
            kind,
            segment: segment as u32,
            center: center.to_array(),
            axes: [axes[0].to_array(), axes[1].to_array(), axes[2].to_array()],
            size,
            tissue,
            zone: zone.to_string(),
            params,
        });
    }

    pub fn anchor(&mut self, name: &str, position: Vec3, direction: Vec3, segment: usize) {
        self.anchors.insert(
            name.to_string(),
            Anchor { position: position.to_array(), direction: normalize_or(direction, Vec3::Y).to_array(), segment: segment as u32 },
        );
    }

    pub fn landmark(&mut self, name: &str, position: Vec3, segment: usize) {
        self.landmarks.push((name.to_string(), position, segment as u32));
    }

    pub fn translate(&mut self, off: Vec3) {
        let mv = |p: &mut [f32; 3]| *p = (v3(*p) + off).to_array();
        for s in &mut self.segments {
            mv(&mut s.start);
            mv(&mut s.end);
        }
        for b in &mut self.blobs {
            mv(&mut b.center);
        }
        for p in &mut self.parts {
            mv(&mut p.center);
            for q in &mut p.path {
                mv(q);
            }
        }
        for a in self.anchors.values_mut() {
            mv(&mut a.position);
        }
        for l in &mut self.landmarks {
            l.1 += off;
        }
    }

    pub fn mirrored(&self) -> Piece {
        let mut p = self.clone();
        for s in &mut p.segments {
            s.start = mirror(s.start);
            s.end = mirror(s.end);
            s.up = mirror(s.up);
        }
        for b in &mut p.blobs {
            b.center = mirror(b.center);
            b.axes = [mirror(b.axes[0]), mirror(b.axes[1]), mirror(b.axes[2])];
        }
        for part in &mut p.parts {
            part.center = mirror(part.center);
            part.axes = [mirror(part.axes[0]), mirror(part.axes[1]), mirror(part.axes[2])];
            for q in &mut part.path {
                *q = mirror(*q);
            }
        }
        for a in p.anchors.values_mut() {
            a.position = mirror(a.position);
            a.direction = mirror(a.direction);
        }
        for l in &mut p.landmarks {
            l.1 = mirror_v(l.1);
            if let Some(base) = l.0.strip_suffix(".left") {
                l.0 = format!("{base}.right");
            } else if let Some(base) = l.0.strip_suffix(".right") {
                l.0 = format!("{base}.left");
            }
        }
        p
    }

    pub fn max_radius(&self) -> f32 {
        self.segments.iter().flat_map(|s| s.radii_start.into_iter().chain(s.radii_end)).fold(0.0, f32::max)
    }

    /// Point on the shaped surface of segment `i` at parameter `s`, in the in-plane
    /// direction with frame components `(cx, cz)`, at `depth` (0 axis, 1 surface).
    pub fn surface(&self, i: usize, s: f32, cx: f32, cz: f32, depth: f32) -> Vec3 {
        surface_point(&self.segments[i], s, cx, cz, depth)
    }
}

pub(crate) fn surface_point(seg: &Segment, s: f32, cx: f32, cz: f32, depth: f32) -> Vec3 {
    let fr = segment_frame(seg);
    let l = (cx * cx + cz * cz).sqrt().max(1e-9);
    let (cx, cz) = (cx / l, cz / l);
    let r = section_radius(radii_at(seg, s), &shape_at(seg, s), cx, cz);
    v3(seg.start).lerp(v3(seg.end), s) + (fr.x * cx + fr.z * cz) * (r * depth)
}

/// The section of a parent node where a child attaches.
pub(crate) struct ParentGeom {
    /// Axis point closest to the attachment.
    pub c: Vec3,
    pub x: Vec3,
    pub y: Vec3,
    pub z: Vec3,
    pub r: [f32; 2],
    pub shape: SectionShape,
}

impl ParentGeom {
    pub fn at(seg: &Segment, p: Vec3) -> ParentGeom {
        let (s, c) = closest_on_segment(v3(seg.start), v3(seg.end), p);
        let fr = segment_frame(seg);
        ParentGeom { c, x: fr.x, y: fr.y, z: fr.z, r: radii_at(seg, s), shape: shape_at(seg, s) }
    }

    /// `+1` when the frame's X axis points to the creature's left (+X), else `-1`.
    pub fn left(&self) -> f32 {
        if self.x.x >= 0.0 {
            1.0
        } else {
            -1.0
        }
    }

    /// Surface point in the in-plane direction `(cx, cz)` (frame X, Z), at `depth`.
    pub fn surface(&self, cx: f32, cz: f32, depth: f32) -> Vec3 {
        let l = (cx * cx + cz * cz).sqrt().max(1e-9);
        let (cx, cz) = (cx / l, cz / l);
        self.c + (self.x * cx + self.z * cz) * (section_radius(self.r, &self.shape, cx, cz) * depth)
    }
}
