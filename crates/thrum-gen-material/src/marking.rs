//! Marking programs: landmark-placed, flow-aligned coat markings.
//!
//! Every program is a function of a bind-pose surface point and the creature's landmarks. It
//! returns a mask `0..1`; the shader multiplies it by the marking's strength and blends toward
//! the marking colour. Edges are made irregular by adding low-frequency noise to a normalised
//! distance, so the centre of a marking is always fully inside it however irregular its edge.

use crate::noise::{cellular2, fbm, lattice, mix64, unit, value_noise};
use crate::parts::PartField;
use crate::vmath::*;
use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};
use thrum_gen_core::{AnatomyGraph, StructureKind};

static NEXT_BODY_ID: AtomicU64 = AtomicU64::new(1);

/// One remembered answer of a body field at the last point it was asked about.
#[derive(Clone, Copy)]
struct Memo {
    id: u64,
    key: [u32; 3],
    a: f32,
    b: f32,
}

thread_local! {
    /// The last answer of `head_w`, `tail_w`, `limb_w` and `ear_w`. Shading one point asks each of
    /// them several times at the same point (markings, value structure, relief); the point is the
    /// key, together with the id of the body, so a hit is always the same answer.
    static MEMO: RefCell<[Memo; 4]> = const { RefCell::new([Memo { id: 0, key: [0; 3], a: 0.0, b: 0.0 }; 4]) };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Program {
    DorsalStripe,
    Saddle,
    Mask,
    Blaze,
    Socks,
    TailRings,
    Rosettes,
    Brindle,
    Points,
    Belly,
    Cap,
    Bib,
    TailTip,
    EarTips,
    FlankSpots,
    Gloves,
    /// A lighter underside: belly, throat, underside of the muzzle and of the tail.
    Underside,
    /// The ears take their own colour, fading in from the root.
    Ears,
    /// Round spots on the cheeks and the forehead.
    CheekSpots,
}

/// How the edge of an authored marking is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Edge {
    /// Crisp and antialiased.
    Clean,
    /// A gentle regular scallop along the edge (wavelength a few centimetres).
    Scalloped,
    /// A wider soft edge, like brushed colour.
    Feathered,
}

impl Program {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Program::DorsalStripe => "dorsal_stripe",
            Program::Saddle => "saddle",
            Program::Mask => "mask",
            Program::Blaze => "blaze",
            Program::Socks => "socks",
            Program::TailRings => "tail_rings",
            Program::Rosettes => "rosettes",
            Program::Brindle => "brindle",
            Program::Points => "points",
            Program::Belly => "belly",
            Program::Cap => "cap",
            Program::Bib => "bib",
            Program::TailTip => "tail_tip",
            Program::EarTips => "ear_tips",
            Program::FlankSpots => "flank_spots",
            Program::Gloves => "gloves",
            Program::Underside => "underside",
            Program::Ears => "ears",
            Program::CheekSpots => "cheek_spots",
        }
    }

    pub(crate) fn parse(name: &str) -> Option<Program> {
        Some(match name {
            "dorsal_stripe" => Program::DorsalStripe,
            "saddle" => Program::Saddle,
            "mask" => Program::Mask,
            "blaze" => Program::Blaze,
            "socks" => Program::Socks,
            "tail_rings" => Program::TailRings,
            "rosettes" => Program::Rosettes,
            "brindle" => Program::Brindle,
            "points" => Program::Points,
            "belly" => Program::Belly,
            "cap" => Program::Cap,
            "bib" => Program::Bib,
            "tail_tip" => Program::TailTip,
            "ear_tips" => Program::EarTips,
            "flank_spots" => Program::FlankSpots,
            "gloves" => Program::Gloves,
            "underside" => Program::Underside,
            "ears" => Program::Ears,
            "cheek_spots" => Program::CheekSpots,
            _ => return None,
        })
    }
}

/// One resolved marking of one individual.
#[derive(Clone, Debug)]
pub(crate) struct MarkingF {
    pub program: Program,
    pub color: V3,
    pub strength: f32,
    /// Per-individual variation `0..1` drawn from the marking's own stream.
    pub var: f32,
    pub seed: u64,
    /// Scales how much of the shape shows, around 1 (`0.85..1.15`).
    pub extent: f32,
    pub edge: Edge,
    /// Variant of the shape (mask: 0 bandit, 1 spectacles, 2 blaze-split).
    pub variant: u8,
    /// `0` both sides, `1` or `-1` only the side at `x >= axis` or `x < axis` (a deliberate asymmetry).
    pub side: i8,
    /// Element-specific extent as a fraction of the limb's own arc (socks: the height of the sock
    /// as a share of the limb's length); `0` takes the program's default.
    pub reach: f32,
    /// Ears: share of the ear's length over which the colour fades in from the root; `0` is a
    /// hard cut at the part boundary.
    pub fade: f32,
    /// Saddle: number of blotches; `0` is one blanket.
    pub patches: u8,
    /// Whether the element is meant to read as several shapes (spots, blotches, rings).
    pub multi: bool,
}

impl MarkingF {
    pub(crate) fn new(program: Program, name: &str, color: V3, strength: f32, var_raw: i32) -> MarkingF {
        let mut h = 0x4D41_524Bu64;
        for b in name.bytes() {
            h = mix64(h ^ b as u64);
        }
        MarkingF {
            program,
            color,
            strength: sat(strength),
            var: sat(var_raw as f32 / 65536.0),
            seed: mix64(h ^ (var_raw as u32 as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)),
            extent: 1.0,
            edge: Edge::Clean,
            variant: 0,
            side: 0,
            reach: 0.0,
            fade: 0.0,
            patches: 0,
            multi: matches!(program, Program::FlankSpots | Program::Rosettes | Program::Brindle | Program::TailRings | Program::Points | Program::CheekSpots),
        }
    }
}

/// Landmarks and body measures the programs are placed by.
#[derive(Clone, Debug, Default)]
pub(crate) struct Body {
    pub croup: Option<V3>,
    pub poll: Option<V3>,
    pub nose: Option<V3>,
    pub tail_root: Option<V3>,
    pub tail_tip: Option<V3>,
    pub eyes: Vec<V3>,
    pub feet: Vec<V3>,
    pub lip_front: Option<V3>,
    pub mouth_corners: Vec<V3>,
    pub nostrils: Vec<V3>,
    pub elbows: Vec<V3>,
    pub ear_bases: Vec<V3>,
    /// Toe landmarks grouped per limb, each group ordered by toe index.
    pub toes: Vec<Vec<V3>>,
    /// Limb ends that are held up off the ground (a biped's hands): the tip and the unit
    /// direction from the tip back up the limb.
    pub hands: Vec<(V3, V3)>,
    /// Length of the longest ear chain, metres.
    pub ear_len: f32,
    pub belly_y: f32,
    pub back_y: f32,
    /// Distance from croup to withers.
    pub length: f32,
    pub spine_dir: V3,
    /// Distance from poll to nose.
    pub head_len: f32,
    /// A point on the body's central axis and the frame around it (see [`Body::cyl`]).
    pub axis_origin: V3,
    pub axis_e1: V3,
    pub axis_e2: V3,
    /// Swept volumes of the ear nodes.
    pub ears: Vec<NodeGeom>,
    /// Identity of this body (clones share it); `0` for a default body, which is never memoised.
    id: u64,
    /// Poll, withers, croup and tail root (those that exist): the line of the dorsal stripe.
    dorsal_pts: Vec<V3>,
    /// Poll, the midpoint of the eyes and the nose: the line of the blaze.
    blaze_pts: Vec<V3>,
    /// Whether the spine runs up and down (a biped), so back and belly face horizontally.
    pub upright: bool,
    /// Unit direction from the belly toward the back: world up for a horizontal spine, away
    /// from the facing direction for an upright one.
    pub dorsal: V3,
    /// The face vocabulary's painted values and the face measures they are in.
    pub face: FacePaint,
}

/// What the material reads of the face vocabulary (`ontogen.face/1`): the `face.*` art values the
/// archetype or a revision set (absent keys keep the material's own painting), the skull's width
/// and height (`hw`, `hh`, metres), the nose pad's width, and the landmarks the painted face
/// features are placed by.
#[derive(Clone, Debug, Default)]
pub(crate) struct FacePaint {
    pub art: std::collections::BTreeMap<String, f32>,
    pub hw: f32,
    pub hh: f32,
    pub pad_width: f32,
    pub nose_bottom: Option<V3>,
    pub stop: Option<V3>,
    /// Widest width of an ear (metres).
    pub ear_width: f32,
}

impl FacePaint {
    fn new(graph: &AnatomyGraph) -> FacePaint {
        let art = graph.art.iter().filter(|(k, _)| k.starts_with("face.") && k.matches('.').count() >= 2).map(|(k, v)| (k.clone(), *v)).collect();
        let head = graph.nodes.iter().find(|n| n.kind == StructureKind::Head);
        let hw = graph.face.get("skull.width").copied().or_else(|| head.and_then(|h| h.segments.first()).map(|s| 2.0 * s.radii_start[0]));
        let hw = hw.unwrap_or(0.1);
        let hh = graph.face.get("skull.height").map_or(hw, |r| r * hw);
        let pad_width = head.and_then(|h| h.blobs.iter().find(|b| b.name == "nose")).map_or(0.2 * hw, |b| 2.0 * b.radii[0]);
        let lm = |n: &str| graph.landmarks.get(n).map(|l| finite3(l.position));
        let ear_width = graph
            .nodes
            .iter()
            .filter(|n| n.kind == StructureKind::Ear)
            .flat_map(|n| n.segments.iter())
            .map(|s| 2.0 * s.radii_start[0].max(s.radii_end[0]))
            .fold(0.0f32, f32::max);
        FacePaint { art, hw, hh, pad_width, nose_bottom: lm("nose.bottom"), stop: lm("stop"), ear_width }
    }

    /// The value `face.<key>.<name>` when it was set.
    pub(crate) fn get(&self, key: &str, name: &str) -> Option<f32> {
        self.art.get(&format!("face.{key}.{name}")).copied().filter(|v| v.is_finite())
    }

    /// The sided value `face.<key>.<side>.<name>` when it was set.
    pub(crate) fn sided(&self, key: &str, side: &str, name: &str) -> Option<f32> {
        self.art.get(&format!("face.{key}.{side}.{name}")).copied().filter(|v| v.is_finite())
    }

    /// True when any of the face spot values is set (they replace the scheme's own spots).
    fn spots_set(&self) -> bool {
        self.art.keys().any(|k| k.contains("spot_"))
    }
}

impl Body {
    pub(crate) fn new(graph: &AnatomyGraph) -> Body {
        let lm = |n: &str| graph.landmarks.get(n).map(|l| finite3(l.position));
        let kind = |k: StructureKind| graph.nodes.iter().find(|n| n.kind == k);
        let torso = kind(StructureKind::Torso);
        let head = kind(StructureKind::Head);
        let tail = kind(StructureKind::Tail);

        let croup = lm("croup").or_else(|| torso.and_then(|t| t.segments.first()).map(|s| [s.start[0], s.start[1] + s.radii_start[1], s.start[2]]));
        let withers = lm("withers").or_else(|| torso.and_then(|t| t.segments.last()).map(|s| [s.end[0], s.end[1] + s.radii_end[1], s.end[2]]));
        let poll = lm("poll").or_else(|| head.and_then(|h| h.anchors.get("crown")).map(|a| a.position));
        let nose = lm("nose").or_else(|| head.and_then(|h| h.anchors.get("nose")).map(|a| a.position));
        let tail_root = lm("tail_root").or_else(|| tail.and_then(|t| t.segments.first()).map(|s| s.start));
        let tail_tip = lm("tail_tip").or_else(|| tail.and_then(|t| t.segments.last()).map(|s| s.end));

        // The eye centres `eye.left` / `eye.right` (not the face vocabulary's `eye.<side>.<point>`).
        let mut eyes: Vec<V3> =
            graph.landmarks.iter().filter(|(k, _)| k.starts_with("eye.") && k.matches('.').count() == 1).map(|(_, l)| finite3(l.position)).collect();
        if eyes.is_empty() {
            if let Some(h) = head {
                eyes = h.anchors.iter().filter(|(k, _)| k.starts_with("eye.")).map(|(_, a)| a.position).collect();
            }
        }
        let mut feet: Vec<V3> = graph.landmarks.iter().filter(|(k, _)| k.starts_with("foot.")).map(|(_, l)| finite3(l.position)).collect();
        if feet.is_empty() {
            feet = graph.nodes.iter().filter(|n| n.kind == StructureKind::Limb).filter_map(|n| n.anchors.get("foot").map(|a| a.position)).collect();
        }

        let with_prefix =
            |prefix: &str| -> Vec<V3> { graph.landmarks.iter().filter(|(k, _)| k.starts_with(prefix)).map(|(_, l)| finite3(l.position)).collect() };
        let mut toe_groups: std::collections::BTreeMap<String, Vec<(u32, V3)>> = std::collections::BTreeMap::new();
        for (k, l) in graph.landmarks.iter().filter(|(k, _)| k.starts_with("toe.")) {
            if let Some((limb, i)) = k["toe.".len()..].rsplit_once('.') {
                toe_groups.entry(limb.to_string()).or_default().push((i.parse().unwrap_or(0), finite3(l.position)));
            }
        }
        let toes: Vec<Vec<V3>> = toe_groups
            .into_values()
            .map(|mut g| {
                g.sort_by_key(|t| t.0);
                g.into_iter().map(|t| t.1).collect()
            })
            .collect();

        let (spine_dir, length_) = match (croup, withers) {
            (Some(a), Some(b)) => {
                let d = sub3(b, a);
                let l = length(d);
                if l > 1e-4 {
                    (scale3(d, 1.0 / l), l)
                } else {
                    ([0.0, 0.0, 1.0], 0.4)
                }
            }
            _ => ([0.0, 0.0, 1.0], 0.4),
        };

        let span = (graph.bounds_max[1] - graph.bounds_min[1]).max(0.05);
        let torso_low = torso.map(|t| t.segments.iter().flat_map(|s| [s.start[1] - s.radii_start[1], s.end[1] - s.radii_end[1]]).fold(f32::MAX, f32::min));
        let mut belly_y = lm("navel").map(|p| p[1]).or(torso_low).unwrap_or(graph.bounds_min[1] + 0.35 * span);
        let back_y = withers.map(|p| p[1]).unwrap_or(graph.bounds_min[1] + 0.8 * span);
        if back_y - belly_y < 0.05 {
            belly_y = back_y - 0.05;
        }
        let head_len = match (poll, nose) {
            (Some(a), Some(b)) => dist(a, b).max(0.02),
            _ => 0.2,
        };
        let up_half = 0.5 * (back_y - belly_y);
        let axis_origin = match croup {
            Some(c) => [c[0], c[1] - up_half, c[2]],
            None => [0.0, belly_y + up_half, 0.0],
        };
        let axis_e1 = frame_up(spine_dir);
        let axis_e2 = cross(spine_dir, axis_e1);
        let ears: Vec<NodeGeom> = graph.nodes.iter().filter(|n| n.kind == StructureKind::Ear).map(NodeGeom::new).collect();
        let ear_len = ears.iter().map(|e| e.total).fold(0.0f32, f32::max).max(0.02);
        let hands: Vec<(V3, V3)> = graph
            .nodes
            .iter()
            .filter(|n| n.kind == StructureKind::Limb)
            .filter_map(|n| {
                let (first, last) = (n.segments.first()?, n.segments.last()?);
                let tip = last.end;
                let h = (tip[1] - belly_y) / (back_y - belly_y).max(0.05);
                if h < 0.3 {
                    return None;
                }
                Some((tip, normalize_or(sub3(first.start, tip), [0.0, 1.0, 0.0])))
            })
            .collect();
        // The shared definition of an upright trunk (`thrum_gen_core::body_plan`).
        let upright = thrum_gen_core::body_plan::stands_upright(graph);
        let dorsal = if upright {
            let fwd = match (poll, nose) {
                (Some(p), Some(n)) => {
                    let d = sub3(n, p);
                    normalize_or([d[0], 0.0, d[2]], [0.0, 0.0, 1.0])
                }
                _ => [0.0, 0.0, 1.0],
            };
            scale3(fwd, -1.0)
        } else {
            [0.0, 1.0, 0.0]
        };
        let dorsal_pts: Vec<V3> = [poll, withers, croup, tail_root].into_iter().flatten().collect();
        let blaze_pts: Vec<V3> = match (poll, nose) {
            (Some(p), Some(n)) => {
                let mut pts = vec![p];
                if !eyes.is_empty() {
                    let sum = eyes.iter().fold([0.0; 3], |acc, e| add3(acc, *e));
                    pts.push(scale3(sum, 1.0 / eyes.len() as f32));
                }
                pts.push(n);
                pts
            }
            _ => Vec::new(),
        };
        Body {
            dorsal_pts,
            blaze_pts,
            id: NEXT_BODY_ID.fetch_add(1, Ordering::Relaxed),
            ears,
            upright,
            dorsal,
            axis_origin,
            axis_e1,
            axis_e2,
            croup,
            poll,
            nose,
            tail_root,
            tail_tip,
            eyes,
            feet,
            lip_front: lm("lip_front"),
            mouth_corners: with_prefix("mouth_corner."),
            nostrils: with_prefix("nostril."),
            elbows: with_prefix("elbow."),
            ear_bases: with_prefix("ear_base."),
            toes,
            hands,
            ear_len,
            belly_y,
            back_y,
            length: length_,
            spine_dir,
            head_len,
            face: FacePaint::new(graph),
        }
    }

    /// Added to a signed distance of a marking that lies along the back line: on an upright body
    /// that line runs through the middle of the torso, so the marking is kept to surface that
    /// faces the back (otherwise it would show wherever the body is thin, such as the neck or
    /// the base of the tail). Zero for a body with a horizontal spine.
    pub(crate) fn back_gate(&self, n: V3) -> f32 {
        if self.upright {
            0.2 * (1.0 - smooth(0.0, 0.5, dot(n, self.dorsal)))
        } else {
            0.0
        }
    }

    /// `0` at the croup, `1` at the withers along the spine.
    pub(crate) fn spine_s(&self, p: V3) -> f32 {
        match self.croup {
            Some(c) => dot(sub3(p, c), self.spine_dir) / self.length.max(1e-4),
            None => 0.5,
        }
    }

    /// `1` over the hindquarters, fading to `0` toward the shoulders.
    pub(crate) fn haunch(&self, p: V3) -> f32 {
        smooth(0.75, 0.15, self.spine_s(p))
    }

    /// Normalised height: `0` at the belly line, `1` at the withers.
    pub(crate) fn height_t(&self, p: V3) -> f32 {
        (p[1] - self.belly_y) / (self.back_y - self.belly_y).max(0.05)
    }

    /// The answer of field `kind` at `p`, from the memo when it was just asked.
    fn memo(&self, kind: usize, p: V3, f: impl FnOnce() -> (f32, f32)) -> (f32, f32) {
        if self.id == 0 {
            return f();
        }
        let key = [p[0].to_bits(), p[1].to_bits(), p[2].to_bits()];
        let hit = MEMO.with(|m| {
            let e = m.borrow()[kind];
            (e.id == self.id && e.key == key).then_some((e.a, e.b))
        });
        if let Some(v) = hit {
            return v;
        }
        let v = f();
        MEMO.with(|m| m.borrow_mut()[kind] = Memo { id: self.id, key, a: v.0, b: v.1 });
        v
    }

    /// Continuous "head-ness": `0` on the neck and body, `1` from just behind the poll forward.
    pub(crate) fn head_w(&self, p: V3) -> f32 {
        self.memo(0, p, || (self.head_w_raw(p), 0.0)).0
    }

    fn head_w_raw(&self, p: V3) -> f32 {
        match (self.poll, self.nose) {
            (Some(poll), Some(nose)) => {
                let a = normalize_or(sub3(nose, poll), [0.0, 0.0, 1.0]);
                let v = sub3(p, poll);
                let along = dot(v, a);
                let perp = length(sub3(v, scale3(a, along)));
                smooth(-0.6, -0.3, along / self.head_len) * (1.0 - smooth(0.5 * self.head_len, 0.9 * self.head_len, perp))
            }
            _ => 0.0,
        }
    }

    /// Continuous "tail-ness": near the tail axis between root and tip.
    pub(crate) fn tail_w(&self, p: V3) -> f32 {
        self.memo(1, p, || (self.tail_w_raw(p), 0.0)).0
    }

    fn tail_w_raw(&self, p: V3) -> f32 {
        match (self.tail_root, self.tail_tip) {
            (Some(r), Some(t)) => {
                let (d, _, _) = seg_dist(p, r, t);
                let along = self.tail_u(p).unwrap_or(0.0);
                (1.0 - smooth(0.055, 0.09, d)) * smooth(-0.08, 0.0, along) * smooth(1.12, 1.04, along)
            }
            _ => 0.0,
        }
    }

    /// Continuous "leg-ness": close to a foot in the ground plane and below the body.
    pub(crate) fn limb_w(&self, p: V3) -> f32 {
        self.memo(2, p, || (self.limb_w_raw(p), 0.0)).0
    }

    fn limb_w_raw(&self, p: V3) -> f32 {
        match self.nearest_foot(p) {
            Some((_, f)) => {
                let d = ((f[0] - p[0]).powi(2) + (f[2] - p[2]).powi(2)).sqrt();
                (1.0 - smooth(0.07, 0.1, d)) * smooth(0.5, 0.25, self.height_t(p))
            }
            None => 0.0,
        }
    }

    /// Continuous ear membership and the share along the ear (`0` base, `1` tip).
    pub(crate) fn ear_w(&self, p: V3) -> (f32, f32) {
        self.memo(3, p, || self.ear_w_raw(p))
    }

    fn ear_w_raw(&self, p: V3) -> (f32, f32) {
        self.ears.iter().map(|e| e.weight(p)).fold((0.0, 0.0), |a, b| if b.0 > a.0 { b } else { a })
    }

    /// Position along the head from the poll (`0`) to the nose (`1`), in head lengths.
    pub(crate) fn head_s(&self, p: V3) -> f32 {
        match (self.poll, self.nose) {
            (Some(poll), Some(nose)) => dot(sub3(p, poll), normalize_or(sub3(nose, poll), [0.0, 0.0, 1.0])) / self.head_len,
            _ => 0.0,
        }
    }

    /// Body-frame coordinates around the spine axis: distance along it, angle around it
    /// (`0` on top, `pi` underneath) and radius. One frame for the whole body, so everything
    /// built from it is continuous across node boundaries.
    pub(crate) fn cyl(&self, p: V3) -> (f32, f32, f32) {
        let rel = sub3(p, self.axis_origin);
        let s = dot(rel, self.spine_dir);
        let radial = sub3(rel, scale3(self.spine_dir, s));
        let phi = dot(radial, self.axis_e2).atan2(dot(radial, self.axis_e1));
        (s, phi, clampf(length(radial), 0.03, 0.25))
    }

    /// The foot landmark nearest to `p` in the ground plane.
    pub(crate) fn nearest_foot(&self, p: V3) -> Option<(usize, V3)> {
        let mut best: Option<(usize, V3, f32)> = None;
        for (i, f) in self.feet.iter().enumerate() {
            let d = (f[0] - p[0]).powi(2) + (f[2] - p[2]).powi(2);
            if best.is_none_or(|b| d < b.2) {
                best = Some((i, *f, d));
            }
        }
        best.map(|b| (b.0, b.1))
    }

    /// Position along the tail from root (`0`) to tip (`1`).
    pub(crate) fn tail_u(&self, p: V3) -> Option<f32> {
        let (r, t) = (self.tail_root?, self.tail_tip?);
        let axis = sub3(t, r);
        let l2 = dot(axis, axis);
        if l2 < 1e-10 {
            return None;
        }
        Some(dot(sub3(p, r), axis) / l2)
    }
}

/// A node's swept volume (its chain with the larger of the two radii), for continuous
/// membership: a smooth function of position instead of a per-triangle node id.
#[derive(Clone, Debug, Default)]
pub(crate) struct NodeGeom {
    segs: Vec<(V3, V3, f32, f32)>,
    /// Total chain length.
    total: f32,
}

impl NodeGeom {
    pub(crate) fn new(node: &thrum_gen_core::AnatomyNode) -> NodeGeom {
        let segs: Vec<(V3, V3, f32, f32)> =
            node.segments.iter().map(|s| (s.start, s.end, s.radii_start[0].max(s.radii_start[1]), s.radii_end[0].max(s.radii_end[1]))).collect();
        let total = segs.iter().map(|s| dist(s.0, s.1)).sum::<f32>().max(1e-6);
        NodeGeom { segs, total }
    }

    /// Signed distance to the swept volume and the share along the chain at the nearest point.
    pub(crate) fn sd(&self, p: V3) -> (f32, f32) {
        let total = self.total;
        let (mut best, mut best_t, mut acc) = (f32::MAX, 0.0, 0.0);
        for (a, b, ra, rb) in &self.segs {
            let (d, t, _) = seg_dist(p, *a, *b);
            let sd = d - lerpf(*ra, *rb, t);
            let l = dist(*a, *b);
            if sd < best {
                best = sd;
                best_t = (acc + t * l) / total;
            }
            acc += l;
        }
        (best, best_t)
    }

    /// Membership `0..1`: full inside and up to 4 mm outside, fading out over the next 26 mm.
    pub(crate) fn weight(&self, p: V3) -> (f32, f32) {
        let (sd, t) = self.sd(p);
        (1.0 - smooth(0.004, 0.03, sd), t)
    }
}

/// A surface point the programs are evaluated at.
pub(crate) struct Pt {
    pub p: V3,
    pub n: V3,
    /// [`Body::height_t`] of `p`.
    pub hh: f32,
}

/// Half-width of the soft edge of every authored shape: the colour goes from 2 % to 98 % over
/// about 2 mm.
const HW: f32 = 0.0012;

/// Crisp-but-soft coverage from a signed distance in metres (negative inside).
pub(crate) fn crisp(d: f32) -> f32 {
    1.0 - smooth(-HW, HW, d)
}

fn noise_pm(seed: u64, p: V3, ls: f32) -> f32 {
    // Mirrored about the body's midline, so an authored shape is the same on both sides.
    let p = [p[0].abs(), p[1], p[2]];
    2.0 * fbm(seed, scale3(p, 1.0 / ls.max(1e-4))) - 1.0
}

/// A gentle low-frequency warp of a signed distance: at most 8 % of the shape's `size`.
pub(crate) fn warp(seed: u64, p: V3, size: f32, irr: f32) -> f32 {
    0.08 * sat(irr * 2.0) * size * noise_pm(seed, p, (size * 3.0).max(0.08))
}

/// Smooth minimum (union of two signed distances).
fn smin(a: f32, b: f32, k: f32) -> f32 {
    let h = sat(0.5 + 0.5 * (b - a) / k);
    lerpf(b, a, h) - k * h * (1.0 - h)
}

pub(crate) fn seg_dist(p: V3, a: V3, b: V3) -> (f32, f32, V3) {
    let ab = sub3(b, a);
    let l2 = dot(ab, ab).max(1e-12);
    let t = clampf(dot(sub3(p, a), ab) / l2, 0.0, 1.0);
    let q = add3(a, scale3(ab, t));
    (dist(p, q), t, q)
}

/// Distance to a polyline, the share of its length at the nearest point, and that point.
fn poly_dist(p: V3, pts: &[V3]) -> (f32, f32, V3) {
    let total: f32 = pts.windows(2).map(|w| dist(w[0], w[1])).sum::<f32>().max(1e-6);
    let mut acc = 0.0;
    let mut best = (f32::MAX, 0.0, [0.0; 3]);
    for w in pts.windows(2) {
        let (d, t, q) = seg_dist(p, w[0], w[1]);
        let sl = dist(w[0], w[1]);
        if d < best.0 {
            best = (d, (acc + t * sl) / total, q);
        }
        acc += sl;
    }
    best
}

/// Effective distance to a landmark line for markings on the dorsal midline. On up-facing
/// surface the lateral offset is used, so a chord that cuts under the skin does not thin the
/// marking; points far from the line along it are still excluded.
fn line_d(p: V3, n: V3, pts: &[V3]) -> (f32, f32) {
    let (d3, u, q) = poly_dist(p, pts);
    if n[1] > 0.3 {
        ((p[0] - q[0]).abs().max(0.35 * d3), u)
    } else {
        (d3, u)
    }
}

pub(crate) fn frame_up(ax: V3) -> V3 {
    let mut v = sub3([0.0, 1.0, 0.0], scale3(ax, ax[1]));
    if length(v) < 0.3 {
        v = sub3([0.0, 0.0, 1.0], scale3(ax, ax[2]));
    }
    normalize_or(v, [1.0, 0.0, 0.0])
}

/// Signed distance in metres to a broken, tapered streak that runs obliquely to the body's flow,
/// in the body frame (`+1` far outside when the cell holds none).
///
/// Streaks are the lines of constant `(arc + s * tan_tilt) / period`, so they slant against the
/// flow; every cell of that coordinate holds at most one streak with its own width, centre,
/// breaks and taper, and a low-frequency warp keeps the spacing irregular.
pub(crate) fn streak_d(seed: u64, b: &Body, p: V3, period: f32, tan_tilt: f32, density: f32, brk: f32) -> f32 {
    let (s, phi, rad) = b.cyl(p);
    let period = period.max(1e-4);
    let wp = 0.4 * (2.0 * fbm(seed ^ 0x5750, scale3(p, 1.0 / (period * 8.0))) - 1.0);
    let a = (phi * rad + s * tan_tilt) / period + wp;
    let k = a.floor();
    let f = a - k;
    let ki = k as i32;
    let h = lattice(seed ^ 0x5151, ki, 0, 0);
    if unit(h) >= density {
        return 1.0;
    }
    let w = 0.12 + 0.26 * unit(mix64(h ^ 1));
    // The stroke keeps 0.12 of a cell clear on each side, so it never reaches a cell border.
    let span = (1.0 - 2.0 * w - 0.24).max(0.0);
    let c = w + 0.12 + span * unit(mix64(h ^ 2));
    let bn = value_noise(seed ^ 0x5252, [ki as f32 * 7.3 + 0.5, s / (period * 5.0), 3.7]);
    let taper = smooth(brk, brk + 0.17, bn);
    let thin = 1.0 - 0.85 * smooth(1.3, 2.8, phi.abs());
    let ww = w * taper * thin;
    // A stroke tapers to nothing: its width runs out smoothly instead of being cut.
    ((f - c).abs() - ww) * period * 0.894 + 0.004 * (1.0 - smooth(0.0, 0.05, ww))
}

/// One disc of a 2D lattice over the body surface (distance along the spine and arc around it).
pub(crate) struct Disc {
    /// Distance from the surface point to the disc centre, metres.
    pub dist: f32,
    /// Radius in metres.
    pub radius: f32,
    pub id: u64,
    /// World position of the disc centre. It depends only on the lattice cell, never on the
    /// surface point asked about, so a decision made at the centre is the same all over the disc.
    pub centre: V3,
    /// Whether the cell holds a disc at all.
    pub present: bool,
}

/// The lattice disc nearest `p`: radius `radius * cell` jittered by a quarter, at least
/// `min_radius` metres (and at most `0.28` of a cell, so discs never meet).
pub(crate) fn disc_lattice(seed: u64, b: &Body, p: V3, cell: f32, radius: f32, min_radius: f32, presence: f32) -> Disc {
    let (s, phi, rad) = b.cyl(p);
    let c = cellular2(seed, [s / cell, phi * rad / cell]);
    // The centre in the body frame, mapped back with a fixed reference radius.
    let rc = (0.5 * (b.back_y - b.belly_y)).max(0.03);
    let phic = c.pos[1] * cell / rc;
    let radial = add3(scale3(b.axis_e1, phic.cos()), scale3(b.axis_e2, phic.sin()));
    let centre = add3(add3(b.axis_origin, scale3(b.spine_dir, c.pos[0] * cell)), scale3(radial, rc));
    let present = unit(c.id.rotate_left(17) ^ 0x9E37_79B9) <= presence;
    let r = (radius * (0.75 + 0.5 * unit(c.id)) * cell).max(min_radius).min(0.28 * cell);
    Disc { dist: c.f1 * cell, radius: r, id: c.id, centre, present }
}

/// What a marking covers at a point: an opaque `mask` and a thin darker `rim` line just inside
/// its edge, like an inked shape.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Cover {
    pub mask: f32,
    pub rim: f32,
}

/// An inked shape from a signed distance in metres (negative inside): crisp-but-soft edge and a
/// rim band about 1 mm wide centred 1.7 mm inside the edge.
pub(crate) fn shape(d: f32) -> Cover {
    Cover { mask: crisp(d), rim: smooth(-0.0030, -0.0020, d) * (1.0 - smooth(-0.0014, -0.0004, d)) }
}

/// Strength is coverage: the shape grows from nothing at coverage 0 to its full size at 1.
/// `size` is the half-thickness the shape must lose to vanish.
pub(crate) fn shrink(cov: f32, size: f32) -> f32 {
    (1.0 - cov) * 1.1 * size
}

/// Cover of marking `m` at `s`. Strength sets how much of the shape shows, never its opacity.
pub(crate) fn evaluate(m: &MarkingF, b: &Body, irr: f32, s: &Pt, pf: Option<&PartField>) -> Cover {
    let cov = sat(1.3 * m.strength * m.extent);
    if cov <= 0.0 {
        return Cover::default();
    }
    // A deliberately one-sided marking is absent on the other side of the body.
    if m.side != 0 && (s.p[0] >= b.axis_origin[0]) != (m.side > 0) {
        return Cover::default();
    }
    // With a part channel the element is placed by the parts; a mesh without one, or a part the
    // mesh does not have, falls back to the analytic placement below.
    if let Some(pf) = pf {
        if let Some(c) = crate::placement::part_cover(m, b, irr, s, cov, pf) {
            return c;
        }
    }
    match m.program {
        Program::DorsalStripe => dorsal_stripe(m, b, irr, s, cov),
        Program::Saddle => saddle(m, b, irr, s, cov),
        Program::Mask => face_mask(m, b, irr, s, cov),
        Program::Blaze => blaze(m, b, irr, s, cov),
        Program::Socks => socks(m, b, irr, s, cov),
        Program::TailRings => tail_rings(m, b, irr, s, cov),
        Program::Rosettes => rosettes(m, b, irr, s, cov),
        Program::Brindle => brindle(m, b, s, cov),
        Program::Points => points(m, b, s, cov),
        Program::Belly => belly(m, b, irr, s, cov),
        Program::Cap => cap(m, b, irr, s, cov),
        Program::Bib => bib(m, b, irr, s, cov),
        Program::TailTip => tail_tip(m, b, irr, s, cov),
        Program::EarTips => ear_tips(m, b, irr, s, cov),
        Program::FlankSpots => flank_spots(m, b, irr, s, cov),
        Program::Gloves => gloves(m, b, irr, s, cov),
        Program::Underside => underside_analytic(m, b, irr, s, cov),
        Program::Ears => ears_analytic(m, b, s),
        Program::CheekSpots => cheek_spots_analytic(m, b, irr, s, cov),
    }
}

/// An inked shape in the marking's own edge style: clean (crisp and antialiased), scalloped
/// (a regular wave a few centimetres long along the edge) or feathered (a wide soft edge).
pub(crate) fn styled(m: &MarkingF, s: &Pt, d: f32) -> Cover {
    match m.edge {
        Edge::Clean => shape(d),
        Edge::Scalloped => {
            let t = (0.5 * s.p[0].abs() + s.p[1] + 0.7 * s.p[2]) / 0.03;
            let phase = (m.seed & 0xff) as f32 / 255.0;
            shape(d + 0.003 * (std::f32::consts::TAU * (t + phase)).sin())
        }
        Edge::Feathered => Cover { mask: 1.0 - smooth(-4.0 * HW, 4.0 * HW, d), rim: 0.0 },
    }
}

/// A tapering band down the back from the poll to the tail root, with soft shoulders.
fn dorsal_stripe(m: &MarkingF, b: &Body, irr: f32, s: &Pt, cov: f32) -> Cover {
    let pts = &b.dorsal_pts;
    if pts.len() < 2 {
        return Cover::default();
    }
    let (dl, u) = line_d(s.p, s.n, pts);
    let wn = fbm(m.seed ^ 0x11, [u * 5.0 + 3.1 * m.var, 0.5, 0.5]);
    let rmax = b.length * 0.05 * (0.7 + 0.6 * wn) * (0.75 + 0.5 * m.var);
    let profile = smooth(0.0, 0.14, u) * (1.0 - 0.75 * smooth(0.55, 1.0, u));
    let r = (rmax * (0.25 + 0.75 * profile)).max(0.002);
    styled(m, s, dl - r + warp(m.seed ^ 0x12, s.p, 2.0 * rmax, irr) + shrink(cov, r) + b.back_gate(s.n))
}

/// A rounded blanket over the back between withers and croup, with a scalloped lower edge.
fn saddle(m: &MarkingF, b: &Body, irr: f32, s: &Pt, cov: f32) -> Cover {
    let Some(croup) = b.croup else {
        return Cover::default();
    };
    let along = dot(sub3(s.p, croup), b.spine_dir);
    let drop = b.back_y - s.p[1];
    let height = (b.back_y - b.belly_y).max(0.05);
    let depth0 = height * (0.4 + 0.25 * m.var);
    let scallop = 1.0 + 0.1 * (std::f32::consts::TAU * (2.5 * along / b.length + m.var)).cos();
    let depth = depth0 * scallop;
    let centre = b.length * (0.5 + (m.var - 0.5) * 0.05);
    let half = b.length * (0.38 - 0.03 * m.var);
    let r = 0.025;
    let (qx, qy) = ((along - centre).abs() - half + r, drop - depth + r);
    let d = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r;
    styled(m, s, d + warp(m.seed ^ 0x22, s.p, depth0, irr) + shrink(cov, depth0) + b.back_gate(s.n))
}

/// Two rounded eye patches joined by a bridge band over the top of the muzzle.
fn face_mask(m: &MarkingF, b: &Body, irr: f32, s: &Pt, cov: f32) -> Cover {
    if b.eyes.is_empty() {
        return Cover::default();
    }
    let hs = b.head_len;
    let r = hs * 0.2 * (0.8 + 0.4 * m.var);
    let axis = match (b.poll, b.nose) {
        (Some(p), Some(n)) => normalize_or(sub3(n, p), [0.0, 0.0, 1.0]),
        _ => [0.0, 0.0, 1.0],
    };
    let mut d = f32::MAX;
    for e in &b.eyes {
        let v = sub3(s.p, *e);
        let al = dot(v, axis);
        let rest = length(sub3(v, scale3(axis, al)));
        let q = ((al / (1.25 * r)).powi(2) + (rest / (0.9 * r)).powi(2)).sqrt();
        let outer = (q - 1.0) * 0.9 * r;
        // Spectacles: a ring around the eye, the coat showing inside it.
        let shaped = if m.variant == 1 { outer.max(-((q / 0.55 - 1.0) * 0.9 * r * 0.55)) } else { outer };
        d = d.min(shaped);
    }
    let sum = b.eyes.iter().fold([0.0; 3], |acc, e| add3(acc, *e));
    let emid = scale3(sum, 1.0 / b.eyes.len() as f32);
    let k = 0.006;
    if let (Some(nose), true) = (b.nose, m.variant != 1) {
        let far = lerp3(emid, nose, 0.55);
        let (dl, _) = line_d(s.p, s.n, &[emid, far]);
        d = smin(d, dl - 0.1 * hs, k);
    }
    if b.eyes.len() >= 2 {
        let (dl, _) = line_d(s.p, s.n, &[b.eyes[0], b.eyes[1]]);
        d = smin(d, dl - if m.variant == 1 { 0.03 } else { 0.07 } * hs, k);
    }
    // Split by a stripe of coat down the middle of the face.
    if let (Some(nose), 2) = (b.nose, m.variant) {
        let (dl, _) = line_d(s.p, s.n, &[emid, nose]);
        d = d.max(-(dl - 0.035 * hs));
    }
    styled(m, s, d + warp(m.seed ^ 0x31, s.p, r, irr) + shrink(cov, 0.9 * r))
}

/// A stripe from the poll to the nose, tapering to a point at both ends.
fn blaze(m: &MarkingF, b: &Body, irr: f32, s: &Pt, cov: f32) -> Cover {
    if b.blaze_pts.is_empty() {
        return Cover::default();
    }
    let (dl, u) = line_d(s.p, s.n, &b.blaze_pts);
    let hs = b.head_len;
    let profile = smooth(0.0, 0.35, u) * (1.0 - smooth(0.7, 1.0, u));
    let r = hs * (0.015 + 0.06 * profile) * (0.7 + 0.6 * m.var) + 0.002;
    styled(m, s, dl - r + warp(m.seed ^ 0x42, s.p, 2.0 * r, irr) + shrink(cov, r))
}

/// Clean boots from the foot up to a per-limb height, with a slightly angled top edge.
fn socks(m: &MarkingF, b: &Body, irr: f32, s: &Pt, cov: f32) -> Cover {
    let Some((i, f)) = b.nearest_foot(s.p) else {
        return Cover::default();
    };
    let gate = 1.0 - smooth(0.07, 0.1, ((f[0] - s.p[0]).powi(2) + (f[2] - s.p[2]).powi(2)).sqrt());
    if gate <= 0.0 {
        return Cover::default();
    }
    // Both feet of a pair (fore or hind) share one height.
    let pair = if b.upright { 0 } else { (b.spine_s(f) < 0.5) as u64 };
    let _ = i;
    let r = unit(mix64(m.seed ^ pair.wrapping_mul(0x9E37)));
    let body_h = (b.back_y - f[1]).max(0.05);
    let top = if m.reach > 0.0 {
        // A share of the leg's length (the clearance under the belly), as the part placement has it.
        (b.belly_y - f[1]).max(0.05) * m.reach * (0.85 + 0.3 * m.var)
    } else {
        body_h * (0.12 + 0.2 * r) * (0.75 + 0.5 * m.var)
    };
    let tilt = 0.04 * (s.p[2] - f[2]);
    let d = s.p[1] - (f[1] + top + tilt) + warp(m.seed ^ 0x51, s.p, top, irr) + shrink(cov, top) + 0.1 * (1.0 - gate);
    styled(m, s, d)
}

/// A few clean rings between the tail root and tip, spaced unevenly and thickening toward the tip.
fn tail_rings(m: &MarkingF, b: &Body, irr: f32, s: &Pt, cov: f32) -> Cover {
    let Some(u) = b.tail_u(s.p) else {
        return Cover::default();
    };
    let gate = b.tail_w(s.p);
    if gate <= 0.0 {
        return Cover::default();
    }
    let lt = match (b.tail_root, b.tail_tip) {
        (Some(r), Some(t)) => dist(r, t),
        _ => return Cover::default(),
    };
    let count = 3 + (mix64(m.seed ^ 1) % 3) as usize;
    let gaps: Vec<f32> = (0..count).map(|j| 0.6 + 0.8 * unit(mix64(m.seed ^ (j as u64 * 17 + 5)))).collect();
    let total: f32 = gaps.iter().sum();
    let wp = warp(m.seed ^ 0x61, s.p, 0.03, irr);
    let mut acc = 0.0;
    let mut d = f32::MAX;
    for (j, g) in gaps.iter().enumerate() {
        acc += g;
        let uj = 0.15 + 0.8 * acc / total;
        let hw = (0.014 + 0.022 * uj) * (0.8 + 0.4 * unit(mix64(m.seed ^ (j as u64 * 31 + 9)))) * (0.75 + 0.5 * m.var);
        d = d.min(((u - uj).abs() - hw) * lt);
    }
    shape(d + wp + shrink(cov, 0.012) + 0.1 * (1.0 - gate))
}

/// Distinct ringed spots of varying size, in organised drifts over the flank and haunch.
fn rosettes(m: &MarkingF, b: &Body, irr: f32, s: &Pt, cov: f32) -> Cover {
    let cell = (b.length * 0.12 * (0.85 + 0.3 * m.var)).max(0.004);
    let disc = disc_lattice(m.seed ^ 0x71, b, s.p, cell, 0.22, 0.008, 1.1);
    if !disc.present {
        return Cover::default();
    }
    let (sd, id, centre) = (disc.dist - disc.radius, disc.id, disc.centre);
    // Density is decided at the spot's centre, so a spot is whole or absent, never an arc.
    let hh = b.height_t(centre);
    let sp = b.spine_s(centre);
    let flank = smooth(0.26, 0.46, hh) * smooth(1.0, 0.82, hh);
    let haunch = smooth(0.75, 0.15, sp);
    let dens = flank * (0.3 + 0.7 * haunch) * (1.0 - 0.65 * smooth(0.9, 1.1, sp)) * (1.0 - b.head_w(centre));
    let cluster = fbm(m.seed ^ 0x72, scale3(centre, 1.0 / (b.length * 0.4).max(1e-3)));
    // Coverage thins the drift: fewer spots appear as it falls.
    let dens = clampf(dens * (0.35 + 0.9 * cluster) * cov, 0.0, 0.9);
    if unit(id.rotate_left(13)) >= dens {
        return Cover::default();
    }
    // A ring: the band between the spot's outer edge and 3.5 mm inside it.
    let th = 0.0035;
    // The warp stays well under the ring's half thickness (1.75 mm), so a ring never thins
    // enough to split into arcs.
    shape(sd.max(-sd - th) + warp(m.seed ^ 0x73, s.p, 0.005, irr))
}

/// Broken, tapered strokes following the flow obliquely.
fn brindle(m: &MarkingF, b: &Body, s: &Pt, cov: f32) -> Cover {
    let period = b.length * 0.05 * (0.8 + 0.4 * m.var);
    let d = streak_d(m.seed, b, s.p, period, 0.5, 0.8 * cov, 0.44)
        + 0.02 * b.head_w(s.p)
        + 0.01 * b.limb_w(s.p)
        + 0.02 * b.tail_w(s.p)
        + 0.03 * smooth(0.3, 0.1, s.hh);
    shape(d)
}

/// Smooth gradients on the ear tips, muzzle, feet and tail tip. Coverage sets how far each
/// gradient reaches; its centre is always the full colour.
fn points(m: &MarkingF, b: &Body, s: &Pt, cov: f32) -> Cover {
    let hs = b.head_len;
    let mut w = 0.0f32;
    let (ew, et) = b.ear_w(s.p);
    w = w.max(ew * smooth(0.55, 1.0, et));
    if let Some(nose) = b.nose {
        w = w.max(1.0 - smooth(0.25 * hs, 0.55 * hs, dist(s.p, nose)));
    }
    if let Some((_, f)) = b.nearest_foot(s.p) {
        let h = (b.back_y - f[1]).max(0.05) * (0.8 + 0.4 * m.var);
        w = w.max(b.limb_w(s.p) * (1.0 - smooth(0.08 * h, 0.16 * h, s.p[1] - f[1])));
    }
    if let Some(u) = b.tail_u(s.p) {
        w = w.max(b.tail_w(s.p) * smooth(0.8 - 0.12 * m.var, 0.95, u));
    }
    Cover { mask: sat((w - (1.0 - cov)) / cov.max(0.05)), rim: 0.0 }
}

/// A clean lighter underside whose upper boundary is a soft wavy line following the body,
/// rising over the neck to reach the throat.
fn belly(m: &MarkingF, b: &Body, irr: f32, s: &Pt, cov: f32) -> Cover {
    let Some(croup) = b.croup else {
        return Cover::default();
    };
    if b.upright {
        // An upright body's underside is its front: the patch is the surface turned toward the
        // facing direction, so its edge follows the chest instead of a horizontal plane. The
        // head's own front (the muzzle) is not belly.
        let facing = -dot(s.n, b.dorsal);
        let d = (0.2 - facing) * 0.3 + 0.12 * b.head_w(s.p) + warp(m.seed ^ 0x24, s.p, 0.3, irr) + shrink(cov, 0.1);
        return shape(d);
    }
    let height = (b.back_y - b.belly_y).max(0.05);
    let along = dot(sub3(s.p, croup), b.spine_dir);
    let sn = along / b.length;
    let top = (0.62 + 0.1 * m.var) + 0.3 * smooth(0.9, 1.5, sn);
    let wave = 1.0 + 0.06 * (std::f32::consts::TAU * (along / (0.35 * b.length) + m.var)).sin() * sat(irr * 2.0);
    let d = s.p[1] - (b.belly_y + height * top * wave) + 0.1 * (1.0 - smooth(0.5, -0.1, s.n[1])) + 0.1 * b.head_w(s.p) + shrink(cov, 0.1);
    shape(d)
}

/// Crown and ears: a clean rounded cap over the top of the head, from behind the ears forward to
/// a rounded front edge, above the eye line.
fn cap(m: &MarkingF, b: &Body, irr: f32, s: &Pt, cov: f32) -> Cover {
    let (Some(poll), Some(nose)) = (b.poll, b.nose) else {
        return Cover::default();
    };
    let hs = b.head_len;
    let axis = normalize_or(sub3(nose, poll), [0.0, 0.0, 1.0]);
    let al = dot(sub3(s.p, poll), axis) / hs;
    let lat = (s.p[0] - poll[0]).abs() / hs;
    // The front edge runs further forward on the midline and falls back toward the sides.
    let front = 0.38 + 0.12 * m.var - 0.9 * lat * lat;
    let d_front = (al - front) * hs;
    let d_back = (-0.6 - al) * hs;
    let eye_y = if b.eyes.is_empty() { poll[1] - 0.25 * hs } else { b.eyes.iter().map(|e| dot(*e, b.dorsal)).sum::<f32>() / b.eyes.len() as f32 };
    let d_low = (eye_y + 0.1 * hs - dot(s.p, b.dorsal)) * 0.8;
    let d_face = 0.05 * (1.0 - smooth(-0.4, 0.1, dot(s.n, b.dorsal)));
    let mut d = d_front.max(d_back).max(d_low).max(d_face);
    let (ew, _) = b.ear_w(s.p);
    d = d.min((0.6 - ew) * 0.05);
    styled(m, s, d + warp(m.seed ^ 0x81, s.p, 0.5 * hs, irr) + shrink(cov, 0.3 * hs))
}

/// Throat and chest: a patch on the front of the body with a pointed or rounded lower edge.
fn bib(m: &MarkingF, b: &Body, irr: f32, s: &Pt, cov: f32) -> Cover {
    if b.croup.is_none() {
        return Cover::default();
    }
    let height = (b.back_y - b.belly_y).max(0.05);
    let lat = (s.p[0] - b.axis_origin[0]).abs();
    let sn = b.spine_s(s.p);
    let facing = if b.upright { -dot(s.n, b.dorsal) } else { dot(s.n, b.spine_dir).max(-0.7 * dot(s.n, b.dorsal)) };
    let slope = [0.0f32, 0.5, 0.9, 1.3][((m.seed >> 8) & 3) as usize];
    let v_low = 0.2 + 0.15 * m.var;
    let half_w = height * (0.3 + 0.1 * m.var);
    let d_low = b.belly_y + height * v_low + slope * lat - s.p[1];
    let d_side = lat - half_w;
    let d_front = if b.upright { 0.0 } else { (0.76 - sn) * b.length };
    let d_face = 0.06 * (1.0 - smooth(0.0, 0.5, facing));
    let d = d_low.max(d_side).max(d_front).max(d_face) + 0.08 * b.head_w(s.p);
    styled(m, s, d + warp(m.seed ^ 0x91, s.p, 0.3, irr) + shrink(cov, 0.1))
}

/// The tip of the tail, cut by a clean line across it.
fn tail_tip(m: &MarkingF, b: &Body, irr: f32, s: &Pt, cov: f32) -> Cover {
    let Some(u) = b.tail_u(s.p) else {
        return Cover::default();
    };
    let gate = b.tail_w(s.p);
    let lt = match (b.tail_root, b.tail_tip) {
        (Some(r), Some(t)) => dist(r, t),
        _ => return Cover::default(),
    };
    let start = 0.62 + 0.16 * (1.0 - m.var);
    let d = (start - u) * lt + 0.1 * (1.0 - smooth(0.3, 0.7, gate));
    styled(m, s, d + warp(m.seed ^ 0xA1, s.p, 0.03, irr) + shrink(cov, 0.15 * lt))
}

/// The tips of the ears.
fn ear_tips(m: &MarkingF, b: &Body, irr: f32, s: &Pt, cov: f32) -> Cover {
    let (ew, et) = b.ear_w(s.p);
    if ew <= 0.0 {
        return Cover::default();
    }
    let start = 0.62 + 0.14 * (1.0 - m.var);
    let d = (start - et) * b.ear_len + 0.1 * (1.0 - smooth(0.35, 0.7, ew));
    styled(m, s, d + warp(m.seed ^ 0xB1, s.p, 0.02, irr) + shrink(cov, 0.2 * b.ear_len))
}

/// A few spots in a row along the flank, graded from large to small, on both sides.
fn flank_spots(m: &MarkingF, b: &Body, irr: f32, s: &Pt, cov: f32) -> Cover {
    if b.croup.is_none() || b.upright {
        return Cover::default();
    }
    let height = (b.back_y - b.belly_y).max(0.05);
    let count = 3 + (m.seed >> 4) as usize % 3;
    let sn = b.spine_s(s.p);
    let mut d = f32::MAX;
    for i in 0..count {
        let fi = i as f32;
        let centre = 0.24 + 0.1 * m.var + 0.12 * fi;
        let y = b.belly_y + height * (0.5 + 0.05 * (1.3 * fi).sin());
        let r = height * (0.15 - 0.022 * fi).max(0.04);
        let dd = (((sn - centre) * b.length).powi(2) + (s.p[1] - y).powi(2)).sqrt() - r;
        d = d.min(dd);
    }
    let flank = smooth(0.3, 0.7, s.n[0].abs());
    d += 0.1 * (1.0 - flank) + 0.1 * b.head_w(s.p);
    styled(m, s, d + shrink(cov, 0.03) + warp(m.seed ^ 0xC1, s.p, 0.03, irr))
}

/// The lighter underside by how far the surface faces down, on the trunk, neck, head and tail but
/// not on the legs or the ears.
fn underside_analytic(m: &MarkingF, b: &Body, irr: f32, s: &Pt, cov: f32) -> Cover {
    let v = -dot(s.n, b.dorsal);
    let thr = 0.2 + 0.1 * (m.var - 0.5) + 0.05 * b.head_w(s.p);
    let d = (thr - v) * 0.12 + 0.12 * b.limb_w(s.p) + 0.12 * b.ear_w(s.p).0;
    styled(m, s, d + warp(m.seed ^ 0x24, s.p, 0.3, irr) + shrink(cov, 0.05))
}

/// The ears, by the swept volume of the ear nodes, fading in from the root.
fn ears_analytic(m: &MarkingF, b: &Body, s: &Pt) -> Cover {
    let (ew, et) = b.ear_w(s.p);
    if ew <= 0.0 {
        return Cover::default();
    }
    let ramp = if m.fade > 0.0 { smooth(0.4 * m.fade, 1.4 * m.fade, et) } else { 1.0 };
    Cover { mask: smooth(0.25, 0.75, ew) * ramp, rim: 0.0 }
}

/// A round spot on each cheek and one on the forehead, placed from the eye landmarks. The face
/// vocabulary's spot values, when set, place them instead: a forehead spot (size, side, height), a
/// brow pip over each eye and a cheek spot under each eye (each side its own size).
fn cheek_spots_analytic(m: &MarkingF, b: &Body, irr: f32, s: &Pt, cov: f32) -> Cover {
    if b.eyes.is_empty() {
        return Cover::default();
    }
    if b.face.spots_set() {
        return face_spots(m, b, irr, s, cov);
    }
    let hs = b.head_len;
    let axis = match (b.poll, b.nose) {
        (Some(p), Some(n)) => normalize_or(sub3(n, p), [0.0, 0.0, 1.0]),
        _ => [0.0, 0.0, 1.0],
    };
    let r = hs * 0.11 * (0.85 + 0.3 * m.var);
    let mut d = f32::MAX;
    for e in &b.eyes {
        let out = if e[0] >= b.axis_origin[0] { 1.0 } else { -1.0 };
        let lateral = [out, 0.0, 0.0];
        let cheek = add3(add3(*e, scale3(b.dorsal, -0.3 * hs)), add3(scale3(axis, -0.1 * hs), scale3(lateral, 0.06 * hs)));
        let brow = add3(add3(*e, scale3(b.dorsal, 0.32 * hs)), add3(scale3(axis, 0.05 * hs), scale3(lateral, -0.1 * hs)));
        d = d.min(dist(s.p, cheek) - r).min(dist(s.p, brow) - 0.8 * r);
    }
    styled(m, s, d + shrink(cov, 0.02) + warp(m.seed ^ 0x32, s.p, 0.02, irr))
}

/// The face vocabulary's spots (docs/face-vocabulary.md section 7), as one signed distance.
fn face_spots(m: &MarkingF, b: &Body, irr: f32, s: &Pt, cov: f32) -> Cover {
    let fp = &b.face;
    let axis = match (b.poll, b.nose) {
        (Some(p), Some(n)) => normalize_or(sub3(n, p), [0.0, 0.0, 1.0]),
        _ => [0.0, 0.0, 1.0],
    };
    let mut d = f32::MAX;
    let mid = scale3(b.eyes.iter().fold([0.0; 3], |a, e| add3(a, *e)), 1.0 / b.eyes.len() as f32);
    let half = b.eyes.iter().map(|e| (e[0] - mid[0]).abs()).fold(0.0f32, f32::max);
    // Forehead: above the eye line, from over the right eye (-1) to over the left (1).
    if let Some(r) = fp.get("forehead", "spot_size").filter(|r| *r > 0.0) {
        let side = fp.get("forehead", "spot_side").unwrap_or(0.0);
        let h = fp.get("forehead", "spot_height").unwrap_or(0.35);
        let c = add3(add3(mid, scale3(b.dorsal, h * fp.hh)), add3([side * half, 0.0, 0.0], scale3(axis, -0.05 * fp.hw)));
        d = d.min(dist(s.p, c) - r * fp.hw);
    }
    for e in &b.eyes {
        let left = e[0] >= mid[0];
        let side = if left { "left" } else { "right" };
        let out = [if left { 1.0 } else { -1.0 }, 0.0, 0.0];
        // A pip over the eye, along the brow from its inner (-1) to its outer (1) end.
        if let Some(r) = fp.sided("brow", side, "spot_size").filter(|r| *r > 0.0) {
            let off = fp.sided("brow", side, "spot_offset").unwrap_or(0.0);
            let c = add3(add3(*e, scale3(b.dorsal, 0.42 * fp.hh)), add3(scale3(out, off * 0.15 * fp.hw), scale3(axis, -0.02 * fp.hw)));
            d = d.min(dist(s.p, c) - r * fp.hw);
        }
        // A spot on the cheek, below and a little behind the eye.
        if let Some(r) = fp.sided("cheek", side, "spot_size").filter(|r| *r > 0.0) {
            let h = fp.sided("cheek", side, "spot_height").unwrap_or(-0.3);
            let c = add3(add3(*e, scale3(b.dorsal, h * fp.hh)), add3(scale3(axis, -0.12 * fp.hw), scale3(out, 0.1 * fp.hw)));
            d = d.min(dist(s.p, c) - r * fp.hw);
        }
    }
    if d == f32::MAX {
        return Cover::default();
    }
    styled(m, s, d + shrink(cov, 0.02) + warp(m.seed ^ 0x32, s.p, 0.02, irr))
}

/// Gloves on raised limb ends (a biped's hands).
fn gloves(m: &MarkingF, b: &Body, irr: f32, s: &Pt, cov: f32) -> Cover {
    if b.hands.is_empty() {
        return Cover::default();
    }
    let len = 0.07 * (0.8 + 0.4 * m.var);
    let mut d = f32::MAX;
    for (tip, dir) in &b.hands {
        let (dd, _, _) = seg_dist(s.p, *tip, add3(*tip, scale3(*dir, len)));
        d = d.min(dd - 0.045);
    }
    styled(m, s, d + warp(m.seed ^ 0xD1, s.p, 0.03, irr) + shrink(cov, 0.03))
}
