//! The surface shading function: a pure, deterministic map from a bind-pose surface
//! sample to colour, roughness and a tangent-space normal perturbation.

use crate::marking::{disc_lattice, evaluate, seg_dist, shape, streak_d, Body, Cover, MarkingF, NodeGeom, Program, Pt};
use crate::noise::{cellular, cellular2, fbm, lattice, unit, value_noise};
use crate::parts::{PartField, Region};
use crate::scheme::{highlight_disc, iris_highlights, look_for, Look};
use crate::vmath::*;
use thrum_gen_core::species::{PatternKind, SurfaceTreatment};
use thrum_gen_core::{AnatomyGraph, AnatomyNode, FeatureAnchor, MaterialDescriptor, PartKind, StructureKind, Tissue};

/// One point on the creature's surface, in bind-pose model space.
pub struct SurfaceSample<'a> {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub node: &'a AnatomyNode,
    /// Position along the node's chain, `0` root to `1` tip.
    pub node_t: f32,
    /// Tissue of the surface here.
    pub tissue: Tissue,
    /// Material zone tag (`belly`, `iris`, `horn`, ...); empty when the mesh carries none.
    pub zone: &'a str,
    /// Unit tangent of the body's surface flow (fur direction, marking alignment).
    pub flow: [f32; 3],
}

/// Shaded result: sRGB colour, the metallic-roughness channels and the normal perturbation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Texel {
    pub rgb: [f32; 3],
    pub roughness: f32,
    pub metallic: f32,
    /// Unit perturbation of the surface normal, `+Z` up. Its tangent is the sample's flow
    /// projected onto the tangent plane and its bitangent is `normal x tangent`; the baker
    /// re-expresses it in the mesh's own tangent frame.
    pub normal: [f32; 3],
}

#[derive(Clone, Debug)]
struct RuleF {
    nodes: Vec<NodeGeom>,
    color: V3,
    from_t: f32,
    strength: f32,
    roughness: Option<f32>,
    /// A rule for the ears, the tail or the limb ends: an authored look colours those itself, so
    /// the rule gives way to it.
    look_skips: bool,
}

#[derive(Clone, Debug)]
struct EyeBallF {
    centre: V3,
    radius: f32,
    axis: V3,
    iris: f32,
    pupil: f32,
}

#[derive(Clone, Debug)]
struct SpotF {
    node: String,
    pos: V3,
    radius: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MarkKind {
    Scar,
    Truncation,
    Disc,
    Band,
}

#[derive(Clone, Debug)]
struct MarkF {
    kind: MarkKind,
    node: String,
    pos: V3,
    size: f32,
    strength: f32,
    color: V3,
    axis: V3,
    chain_len: f32,
    t: f32,
}

/// Art-direction values the shader reads, with defaults for absent keys.
#[derive(Clone, Debug)]
struct ArtF {
    belly_lift: f32,
    normal_strength: f32,
    fur_clump: f32,
    irregularity: f32,
    density: f32,
    sat_min: Option<f32>,
    sat_max: Option<f32>,
    val_min: Option<f32>,
    val_max: Option<f32>,
    accent_contrast: Option<f32>,
    coat_rough: Option<f32>,
    /// `paint.coat_roughness` when the art direction names it (no default: a look may supply one).
    paint_coat_rough_set: Option<f32>,
    keratin_rough: Option<f32>,
    pad_rough: Option<f32>,
    membrane_rough: Option<f32>,
    cartilage_rough: Option<f32>,
    paint_occlusion: f32,
    paint_toplight: f32,
    paint_fur_breaks: f32,
    paint_keratin_rough: f32,
    paint_pad_rough: f32,
    paint_rim: f32,
}

impl ArtF {
    fn read(graph: &AnatomyGraph) -> ArtF {
        let opt = |k: &str| graph.art.get(k).copied().filter(|v| v.is_finite());
        ArtF {
            belly_lift: clampf(graph.art_value("color.belly_lift", 0.15), 0.0, 1.0),
            normal_strength: clampf(graph.art_value("detail.normal_strength", 0.5), 0.0, 2.0),
            fur_clump: clampf(graph.art_value("detail.fur_clump", 0.6), 0.0, 1.0),
            irregularity: clampf(graph.art_value("detail.pattern_irregularity", 0.5), 0.0, 1.0),
            density: clampf(graph.art_value("detail.density", 1.0), 0.5, 2.0),
            sat_min: opt("color.saturation_min"),
            sat_max: opt("color.saturation_max"),
            val_min: opt("color.value_min"),
            val_max: opt("color.value_max"),
            accent_contrast: opt("color.accent_contrast"),
            coat_rough: opt("material.coat_roughness"),
            paint_coat_rough_set: opt("paint.coat_roughness").map(|v| clampf(v, 0.05, 1.0)),
            keratin_rough: opt("material.keratin_roughness"),
            pad_rough: opt("material.pad_roughness"),
            membrane_rough: opt("material.membrane_roughness"),
            cartilage_rough: opt("material.cartilage_roughness"),
            paint_occlusion: clampf(graph.art_value("paint.occlusion", 0.35), 0.0, 1.0),
            paint_toplight: clampf(graph.art_value("paint.toplight", 1.0), 0.0, 2.0),
            paint_fur_breaks: clampf(graph.art_value("paint.fur_breaks", 1.0), 0.0, 1.0),
            paint_keratin_rough: clampf(graph.art_value("paint.keratin_roughness", 0.45), 0.05, 1.0),
            paint_pad_rough: clampf(graph.art_value("paint.pad_roughness", 0.6), 0.05, 1.0),
            paint_rim: clampf(graph.art_value("paint.marking_rim", 0.12), 0.0, 0.4),
        }
    }
    fn has_palette_limits(&self) -> bool {
        self.sat_min.is_some() || self.sat_max.is_some() || self.val_min.is_some() || self.val_max.is_some()
    }
}

/// The designed colour scheme of one individual, derived from its palette: a base, a cooler
/// darker shade, a light, the accent, and a saturated small-area spark colour used only for small
/// features (eyes, inner ear, nose, tail tip).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaletteScheme {
    pub base: [f32; 3],
    pub shade: [f32; 3],
    pub light: [f32; 3],
    pub accent: [f32; 3],
    pub spark: [f32; 3],
}

/// Derive the colour scheme of a descriptor. Deterministic; the spark hue follows
/// `color.harmony` (`>= 0.5` complementary, below that analogous; complementary when absent) and
/// stays inside the art direction's saturation and value limits.
pub fn palette_scheme(desc: &MaterialDescriptor, graph: &AnatomyGraph) -> PaletteScheme {
    let art = ArtF::read(graph);
    let base = rgb_f32(&desc.base);
    let hsv = rgb_to_hsv(base);
    let jitter = (unit(crate::noise::mix64(coat_seed(desc) ^ 0x5A7C)) - 0.5) * 0.04;
    let comp = graph.art.get("color.harmony").is_none_or(|h| *h >= 0.5);
    let target = (hsv[0] + if comp { 0.5 } else { 0.12 }).rem_euclid(1.0);
    // The iris takes its hue from the palette's eye colour, harmonised with the coat: pulled a
    // third of the way toward the harmony target. A colourless eye takes the target itself.
    let eye_hsv = rgb_to_hsv(rgb_f32(&desc.eye));
    let hue = if eye_hsv[1] >= 0.18 && eye_hsv[2] >= 0.05 {
        let d = ((target - eye_hsv[0] + 1.5).rem_euclid(1.0)) - 0.5;
        (eye_hsv[0] + 0.35 * d + jitter).rem_euclid(1.0)
    } else {
        (target + jitter).rem_euclid(1.0)
    };
    let mut s_: f32 = 0.72;
    let mut v_: f32 = 0.78;
    if let Some(lo) = art.sat_min {
        s_ = s_.max(lo);
    }
    if let Some(hi) = art.sat_max {
        s_ = s_.min(hi);
    }
    if let Some(lo) = art.val_min {
        v_ = v_.max(lo);
    }
    if let Some(hi) = art.val_max {
        v_ = v_.min(hi);
    }
    let spark = hsv_to_rgb([hue, s_, v_]);
    // The shade is the base a little darker and cooler (hue nudged toward blue).
    let toward = ((0.62 - hsv[0] + 1.5).rem_euclid(1.0) - 0.5).clamp(-0.05, 0.05);
    let shade = hsv_to_rgb([(hsv[0] + toward).rem_euclid(1.0), (hsv[1] * 1.05).min(1.0), hsv[2] * 0.8]);
    PaletteScheme { base, shade, light: rgb_f32(&desc.belly), accent: rgb_f32(&desc.accent), spark }
}

/// Everything `shade` needs, precomputed from a descriptor and an anatomy graph.
#[derive(Clone, Debug)]
pub struct MaterialContext {
    surface: SurfaceTreatment,
    base: V3,
    belly: V3,
    accent: V3,
    feature: V3,
    eye: V3,
    pad_color: V3,
    pattern_kind: PatternKind,
    pattern_scale: f32,
    pattern_contrast: f32,
    pattern_seed: u64,
    /// Seed of the coat's own noise (grain, regional variation, rings, iris), independent of the pattern.
    coat_seed: u64,
    pattern_regions: Vec<String>,
    rules: Vec<RuleF>,
    markings: Vec<MarkingF>,
    countershade: f32,
    coat: f32,
    greying: f32,
    sheen: f32,
    bounds_min: V3,
    bounds_max: V3,
    eyes: Vec<SpotF>,
    marks: Vec<MarkF>,
    body: Body,
    scheme: PaletteScheme,
    eyeballs: Vec<EyeBallF>,
    /// True when the anatomy carries analytic eyeballs, so no eye disc is painted on the head.
    eye_parts: bool,
    /// False once the bake paints the mouth line from the head cage's vertex groups, so the
    /// landmark-based line is not painted on top.
    legacy_face_lines: bool,
    /// The same for the lid rims.
    legacy_lid_rims: bool,
    /// HSV saturation of the base colour: the coat never goes more saturated than this.
    base_sat: f32,
    /// Spheres `(centre, radius)` that contain everything `paint_lines` draws.
    feature_spheres: Vec<(V3, f32)>,
    art: ArtF,
    /// The authored look of the archetype (palette relationships, elements), when it has one.
    look: Option<Look>,
    /// Strength of the painterly strand groups in the base colour (`detail.strand_groups`); on by
    /// default only for an authored look.
    strands: f32,
    /// World size of one texel of the bake in metres, `0` when not baking (no band limit).
    texel: f32,
}

impl MaterialContext {
    /// Set the world size of one texel of the bake, so fine detail can be band-limited to it.
    pub(crate) fn set_texel(&mut self, metres: f32) {
        self.texel = if metres.is_finite() { metres.max(0.0) } else { 0.0 };
    }
    /// Whether the surface treatment is fur (the only one that grows render-time fur).
    pub(crate) fn is_furred(&self) -> bool {
        self.surface == SurfaceTreatment::Fur
    }
    /// Base coat colour as sRGB `0..1`.
    pub(crate) fn base_color(&self) -> V3 {
        self.base
    }
    /// Roughness of the coat: the art direction's (`material.coat_roughness`, then
    /// `paint.coat_roughness`), else the authored look's matte value, else fully matte.
    pub(crate) fn coat_roughness(&self) -> f32 {
        self.art.coat_rough.or(self.art.paint_coat_rough_set).or(self.look.as_ref().map(|l| l.coat_roughness)).unwrap_or(1.0)
    }
    /// The effective colour a marking paints over the base coat (after the accent-contrast limit).
    pub(crate) fn marking_colour_over_base(&self, k: usize) -> V3 {
        limit_accent(self, self.base, self.markings[k].color)
    }
    /// The marking elements, in draw order.
    pub(crate) fn markings(&self) -> &[MarkingF] {
        &self.markings
    }
    /// The body measures the markings are placed by.
    pub(crate) fn body(&self) -> &Body {
        &self.body
    }
    /// Coverage `0..1` of marking `k` at a surface point, placed by `pf` when given.
    pub(crate) fn marking_cover(&self, k: usize, p: V3, n: V3, pf: Option<&PartField>) -> f32 {
        let pt = Pt { p, n, hh: self.body.height_t(p) };
        evaluate(&self.markings[k], &self.body, self.art.irregularity, &pt, pf).mask
    }
    /// `0..1`: how close `p` is to an eye, for easing baked occlusion and cavity around it.
    pub(crate) fn eye_relax(&self, p: V3) -> f32 {
        if self.eyeballs.is_empty() {
            return self.body.eyes.iter().map(|e| 1.0 - smooth(0.02, 0.045, dist(p, *e))).fold(0.0, f32::max);
        }
        self.eyeballs.iter().map(|e| 1.0 - smooth(1.6, 2.4, dist(p, e.centre) / e.radius.max(1e-4))).fold(0.0, f32::max)
    }
    /// `0..1` weight of the faint warm fade around an eye: full up to the eyeball's radius, gone
    /// a fifth of a radius further out.
    pub(crate) fn eye_shadow(&self, p: V3) -> f32 {
        self.eyeballs.iter().map(|e| 1.0 - smooth(1.0, 1.2, dist(p, e.centre) / e.radius.max(1e-4))).fold(0.0, f32::max)
    }
    /// `0..1`: how much `p` lies in the lighter fur around an eye, full beside the lid and gone at
    /// about two eye radii.
    pub(crate) fn eye_halo(&self, p: V3) -> f32 {
        self.eyeballs.iter().map(|e| 1.0 - smooth(1.2, 2.2, dist(p, e.centre) / e.radius.max(1e-4))).fold(0.0, f32::max)
    }
    /// `0..1`: the fur ring of the face vocabulary around an eye, full beside the lid and gone
    /// `width` eye radii further out.
    pub(crate) fn eye_ring(&self, p: V3, width: f32) -> f32 {
        let w = width.max(0.05);
        self.eyeballs.iter().map(|e| 1.0 - smooth(1.2, 1.2 + w, dist(p, e.centre) / e.radius.max(1e-4))).fold(0.0, f32::max)
    }
    /// `0..1`: the light muzzle patch at `p`: the muzzle's lower front and sides, rising up the
    /// bridge toward the stop by `reach` (`0` the mouth line .. `1` the stop) and back over the
    /// cheeks by `cheek`.
    pub(crate) fn muzzle_patch(&self, p: V3, n: V3, reach: f32, cheek: f32) -> f32 {
        let b = &self.body;
        let (Some(nose), Some(stop)) = (b.nose, b.face.stop) else { return 0.0 };
        let hl = b.head_len.max(1e-3);
        // Along the head: from the stop (0) to the nose (1).
        let ax = sub3(nose, stop);
        let len = length(ax).max(1e-4);
        let ax = scale3(ax, 1.0 / len);
        let t = dot(sub3(p, stop), ax) / len;
        // Height above the mouth line, relative to the stop's height above it.
        let base = b.lip_front.map_or(nose[1] - 0.3 * len, |l| l[1]);
        let h = (p[1] - base) / (stop[1] - base).max(1e-4);
        let along = smooth(-0.6 - 1.2 * cheek, -0.1 - 0.6 * cheek, t);
        // The patch line rises toward the nose: high at the front, low at the back.
        let line = reach * (0.45 + 0.55 * sat(t));
        let below = 1.0 - smooth(line - 0.08, line + 0.08, h);
        let front = smooth(-0.9, -0.2, n[2] + 0.4 * t);
        let near = 1.0 - smooth(0.5 * hl, 0.8 * hl, dist(p, nose));
        sat(along * below * near * (0.6 + 0.4 * front))
    }
    /// Whether a surface point with normal `n` faces outward from the eye nearest to it (the outside
    /// of the lid), as opposed to the lining behind the lid edge.
    pub(crate) fn faces_out_of_eye(&self, p: V3, n: V3) -> bool {
        let best = self.eyeballs.iter().map(|e| (dist(p, e.centre), e.centre)).min_by(|a, b| a.0.total_cmp(&b.0));
        match best {
            Some((_, c)) => dot(normalize_or(n, [0.0, 0.0, 1.0]), normalize_or(sub3(p, c), [0.0, 0.0, 1.0])) > 0.2,
            None => true,
        }
    }
    /// Radius of the (first) eyeball, or a nominal 12 mm.
    pub(crate) fn eye_radius(&self) -> f32 {
        self.eyeballs.first().map(|e| e.radius).unwrap_or(0.012)
    }
    /// The marking elements this individual is drawn with, in draw order, and the side each is
    /// restricted to (`0` both). For tests and tools.
    #[doc(hidden)]
    pub fn marking_names(&self) -> Vec<(&'static str, i8)> {
        self.markings.iter().map(|m| (m.program.name(), m.side)).collect()
    }
    /// Length of the head from poll to nose.
    pub(crate) fn head_len(&self) -> f32 {
        self.body.head_len
    }
    /// Switch off the landmark-based mouth line and lid rims (the bake paints them from the cage).
    pub(crate) fn use_cage_face_lines(&mut self, mouth: bool, lids: bool) {
        self.legacy_face_lines &= !mouth;
        self.legacy_lid_rims &= !lids;
    }
    /// The lip line: a darker, more saturated tint of the coat (`mouth.line.darkness`).
    pub(crate) fn lip_line_color(&self) -> V3 {
        let k = self.body.face.get("mouth.line", "darkness").map_or(0.3, |d| 1.0 - d.clamp(0.0, 1.0));
        let dark = scale3(self.base, k);
        let g = luma(dark);
        let c = add3([g; 3], scale3(sub3(dark, [g; 3]), 1.5));
        [sat(c[0]), sat(c[1]), sat(c[2])]
    }
    /// The lid rim: a dark, slightly warm tint of the coat; `upper` picks the lid's own
    /// `margin_darkness`.
    pub(crate) fn lid_line_color(&self, upper: bool) -> V3 {
        let key = if upper { "lid.upper" } else { "lid.lower" };
        scale3(self.base, self.body.face.get(key, "margin_darkness").map_or(0.2, |d| 1.0 - d.clamp(0.0, 1.0)))
    }
    /// The lip line's half width (metres) at position `s` along it (`mouth.line.thickness`).
    pub(crate) fn lip_line_half(&self, s: f32) -> f32 {
        let taper = (std::f32::consts::PI * s).sin().max(0.0).sqrt();
        let w = self.body.face.get("mouth.line", "thickness").unwrap_or(0.012);
        0.5 * w * self.head_len() * (0.55 + 0.45 * taper)
    }
    /// Whether `p` lies above the centre of the eye nearest to it (on the upper lid).
    pub(crate) fn above_eye(&self, p: V3) -> bool {
        let best = self.eyeballs.iter().map(|e| (dist(p, e.centre), e.centre)).min_by(|a, b| a.0.total_cmp(&b.0));
        best.is_none_or(|(_, c)| p[1] >= c[1])
    }
    /// Base roughness (the coat's).
    pub(crate) fn base_roughness(&self) -> f32 {
        self.coat_roughness()
    }
    /// Per-channel ratio of the scheme's shade colour to its base, for shading mixes.
    ///
    /// Only the amount of darkening comes from the palette's shade colour; its hue does not. The
    /// shade colour's hue is nudged toward blue along the shortest arc, which for an orange coat is
    /// the way through red and magenta, and multiplied onto cream areas that gave shadowed belly
    /// and chest a pink or lilac cast. Shadow is a slightly warm neutral instead.
    pub(crate) fn shade_ratio(&self) -> V3 {
        let (sh, ba) = (self.scheme.shade, self.scheme.base);
        let r: [f32; 3] = [0, 1, 2].map(|k| clampf(sh[k] / ba[k].max(1e-3), 0.4, 1.1));
        let m = (r[0] + r[1] + r[2]) / 3.0;
        // An authored look shades warm: cream goes to a tan (about `#c29d7f` from `#f0dcc0`), orange
        // to a deeper red-orange, never grey or lilac.
        let warm = if self.look.is_some() { [1.08, 0.98, 0.86] } else { [1.03, 1.0, 0.94] };
        [clampf(m * warm[0], 0.4, 1.1), clampf(m * warm[1], 0.4, 1.1), clampf(m * warm[2], 0.4, 1.1)]
    }
    /// The baked occlusion tint: cooler and darker than the base by the scheme's shade, pulled
    /// further down so that occlusion reads.
    pub(crate) fn occlusion_tint(&self) -> V3 {
        scale3(self.shade_ratio(), 0.6)
    }
    /// The multiplier baked occlusion applies at full strength. For tests and tools.
    #[doc(hidden)]
    pub fn shadow_tint(&self) -> [f32; 3] {
        self.occlusion_tint()
    }
    /// `paint.occlusion`.
    pub(crate) fn paint_occlusion(&self) -> f32 {
        self.art.paint_occlusion
    }
    /// `paint.toplight`.
    pub(crate) fn paint_toplight(&self) -> f32 {
        self.art.paint_toplight
    }
}

const SALT_SPOT: u64 = 0x51;
const SALT_WOBBLE: u64 = 0x52;
const SALT_STRIPE: u64 = 0x53;
const SALT_PATCH: u64 = 0x54;
const SALT_FUR: u64 = 0x55;
const SALT_SCALE: u64 = 0x56;
const SALT_SKIN: u64 = 0x57;
const SALT_RING: u64 = 0x58;
const SALT_PEBBLE: u64 = 0x59;
const SALT_IRIS: u64 = 0x5A;
const SALT_STRAND: u64 = 0x5B;

/// Share of the coat's roughness a fur coat keeps under sheen, so wet fur stays matte.
const FUR_SHEEN_KEEP: f32 = 0.8;
const RING_PERIOD: f32 = 0.009;
const DETAIL_EPS: f32 = 0.0008;

/// A seed for the coat's fine noise, from the palette identity and base colour: stable per
/// individual, and independent of which pattern it carries.
fn coat_seed(desc: &MaterialDescriptor) -> u64 {
    let mut h = 0xC0A7_5EEDu64;
    for b in desc.palette.bytes() {
        h = crate::noise::mix64(h ^ b as u64);
    }
    for c in desc.base {
        h = crate::noise::mix64(h ^ c.raw() as u32 as u64);
    }
    h
}

fn kind_name(k: StructureKind) -> &'static str {
    match k {
        StructureKind::Torso => "torso",
        StructureKind::Neck => "neck",
        StructureKind::Head => "head",
        StructureKind::Limb => "limb",
        StructureKind::Tail => "tail",
        StructureKind::Ear => "ear",
        StructureKind::Horn => "horn",
        StructureKind::Fin => "fin",
        StructureKind::Jaw => "jaw",
        StructureKind::Eye => "eye",
        StructureKind::Eyelid => "eyelid",
        StructureKind::Brow => "brow",
        StructureKind::Digit => "digit",
    }
}

fn rgb_f32(c: &[thrum_gen_core::Fx; 3]) -> V3 {
    [c[0].to_f32(), c[1].to_f32(), c[2].to_f32()]
}

// ---------------------------------------------------------------- prepare

/// Precompute bounds, landmarks, face anchors, mark positions, resolved markings and f32 colours.
pub fn prepare(desc: &MaterialDescriptor, graph: &AnatomyGraph, marks: &[(FeatureAnchor, [f32; 3])]) -> MaterialContext {
    let mut eyes = Vec::new();
    for node in graph.nodes.iter().filter(|n| n.kind == StructureKind::Head) {
        let head_r = node.segments.first().map(|s| s.radii_start[0].max(s.radii_start[1])).unwrap_or(0.05);
        let eye_r = node.blobs.iter().find(|b| b.name == "eye").map(|b| b.radii[0].max(b.radii[1]).max(b.radii[2]) * 1.1).unwrap_or(0.2 * head_r).max(0.006);
        for (name, a) in &node.anchors {
            if name.starts_with("eye.") {
                eyes.push(SpotF { node: node.id.clone(), pos: a.position, radius: eye_r });
            }
        }
    }

    let mut mark_list = Vec::new();
    for (m, pos) in marks {
        let Some(node) = graph.node(&m.node) else {
            continue;
        };
        let (kind, color) = match m.kind.as_str() {
            "scar" => (MarkKind::Scar, [0.0; 3]),
            "truncation" => (MarkKind::Truncation, [0.0; 3]),
            "marking" | "dye" | "tag" | "band" => {
                let Ok(c) = thrum_gen_core::parse_hex_color(&m.color) else {
                    continue;
                };
                (if m.kind == "band" { MarkKind::Band } else { MarkKind::Disc }, rgb_f32(&c))
            }
            _ => continue,
        };
        mark_list.push(MarkF {
            kind,
            node: m.node.clone(),
            pos: finite3(*pos),
            size: m.size.to_f32().max(0.002),
            strength: sat(m.strength.to_f32()),
            color,
            axis: chain_axis(node),
            chain_len: node.chain_length().max(1e-4),
            t: sat(m.coord.t.to_f32()),
        });
    }

    let mut rules = Vec::new();
    let mut legacy_markings = Vec::new();
    for r in &desc.region_rules {
        if let Some(name) = r.select.strip_prefix("marking:") {
            if let Some(program) = Program::parse(name) {
                legacy_markings.push(MarkingF::new(program, name, rgb_f32(&r.color), r.strength.to_f32(), r.from_t.raw()));
            }
            continue;
        }
        let nodes: Vec<NodeGeom> =
            graph.nodes.iter().filter(|n| r.select == kind_name(n.kind) || r.select == n.structure || r.select == n.id).map(NodeGeom::new).collect();
        rules.push(RuleF {
            nodes,
            color: rgb_f32(&r.color),
            from_t: r.from_t.to_f32(),
            strength: sat(r.strength.to_f32()),
            roughness: r.roughness.map(|x| x.to_f32()),
            look_skips: matches!(r.select.as_str(), "ear" | "tail" | "limb"),
        });
    }

    let base = rgb_f32(&desc.base);
    let body = Body::new(graph);
    let design = graph.design.as_ref();
    let look = design.and_then(|d| look_for(&d.archetype, body.upright, base, rgb_f32(&desc.eye), &|k| graph.art.get(k).copied().filter(|v| v.is_finite())));
    if look.is_some() {
        rules.retain(|r| !r.look_skips);
    }
    let mut roles = crate::scheme::Roles::new(base, rgb_f32(&desc.belly), rgb_f32(&desc.accent));
    if let Some(l) = &look {
        roles = roles.with_look(l);
    }
    let (markings, pattern_replaced) = crate::scheme::compose(
        design.is_some(),
        design.map(|d| d.archetype.as_str()).unwrap_or(""),
        desc.pattern.kind,
        &desc.palette,
        desc.pattern.seed,
        &body,
        &roles,
        &legacy_markings,
        look.as_ref(),
    );
    let scheme = palette_scheme(desc, graph);
    let eye_parts = graph.nodes.iter().any(|n| n.parts.iter().any(|p| p.kind == PartKind::Eyeball));

    let mut ctx = MaterialContext {
        surface: desc.surface,
        base,
        belly: rgb_f32(&desc.belly),
        accent: rgb_f32(&desc.accent),
        feature: rgb_f32(&desc.feature),
        eye: rgb_f32(&desc.eye),
        pad_color: match &look {
            Some(l) => l.nose,
            None => lerp3(lerp3(scale3(base, 0.28), [0.12, 0.08, 0.08], 0.5), scale3(scheme.spark, 0.4), 0.12),
        },
        pattern_kind: if pattern_replaced { PatternKind::None } else { desc.pattern.kind },
        pattern_scale: desc.pattern.scale.to_f32(),
        pattern_contrast: sat(desc.pattern.contrast.to_f32()),
        pattern_seed: desc.pattern.seed,
        coat_seed: coat_seed(desc),
        pattern_regions: desc.pattern.regions.clone(),
        rules,
        markings,
        countershade: sat(desc.countershade.to_f32()),
        coat: sat(desc.coat.to_f32()),
        greying: sat(desc.greying.to_f32()),
        sheen: sat(desc.sheen.to_f32()),
        bounds_min: graph.bounds_min,
        bounds_max: graph.bounds_max,
        eyes,
        marks: mark_list,
        body,
        scheme,
        eyeballs: graph
            .nodes
            .iter()
            .flat_map(|n| n.parts.iter())
            .filter(|p| p.kind == PartKind::Eyeball)
            .map(|p| EyeBallF {
                centre: finite3(p.center),
                radius: p.size[0].max(p.size[1]).max(p.size[2]),
                axis: normalize_or(p.axes[1], [0.0, 0.0, 1.0]),
                iris: clampf(p.params[0], 0.05, 1.0),
                pupil: clampf(p.params[1], 0.0, 1.0),
            })
            .collect(),
        eye_parts,
        legacy_face_lines: true,
        legacy_lid_rims: true,
        base_sat: rgb_to_hsv(base)[1],
        feature_spheres: Vec::new(),
        art: ArtF::read(graph),
        strands: clampf(graph.art_value("detail.strand_groups", if look.is_some() { 1.0 } else { 0.0 }), 0.0, 2.0),
        look,
        texel: 0.0,
    };
    ctx.feature_spheres = feature_spheres(&ctx);
    ctx
}

/// Spheres that contain everything the painted details (mouth line, nostrils, eye rims, toe
/// creases, ear canal) draw, each with a margin over the widest of its lines.
fn feature_spheres(ctx: &MaterialContext) -> Vec<(V3, f32)> {
    let b = &ctx.body;
    let mut v: Vec<(V3, f32)> = Vec::new();
    if let Some(lf) = b.lip_front {
        for c in &b.mouth_corners {
            v.push((scale3(add3(*c, lf), 0.5), 0.5 * dist(*c, lf) + 0.012));
        }
    }
    for nz in &b.nostrils {
        v.push((*nz, 0.02));
    }
    if ctx.eyeballs.is_empty() {
        v.extend(b.eyes.iter().map(|e| (*e, 0.016 + 0.004)));
    } else {
        v.extend(ctx.eyeballs.iter().map(|e| (e.centre, 1.12 * e.radius + 0.004)));
    }
    for group in b.toes.iter().filter(|g| g.len() >= 2) {
        for pair in group.windows(2) {
            v.push((scale3(add3(pair[0], pair[1]), 0.5), 0.02));
        }
    }
    v.extend(b.ear_bases.iter().map(|e| (*e, 0.035)));
    v
}

// ---------------------------------------------------------------- patterns

/// Coverage of the legacy pattern at `p`: crisp-edged shapes from signed distances in the body
/// frame, gated by continuous fields (head-ness, height), never by node or zone membership.
fn pattern_coverage(ctx: &MaterialContext, p: V3, hh: f32) -> Cover {
    let b = &ctx.body;
    let hw = b.head_w(p);
    let lw = b.limb_w(p);
    let tw = b.tail_w(p);
    let under = smooth(0.42, 0.3, hh);
    let allowed = match ctx.pattern_kind {
        PatternKind::Patches => 1.0,
        _ => (1.0 - hw) * (1.0 - under),
    };
    let shift = 0.08 * (1.0 - allowed);
    let scale = ctx.pattern_scale;
    let d = match ctx.pattern_kind {
        PatternKind::Spots => {
            let size = (1.0 + 0.35 * b.haunch(p)) * (1.0 - 0.4 * lw) * (1.0 - 0.45 * tw);
            let d = disc_lattice(ctx.pattern_seed ^ SALT_SPOT, b, p, scale * 1.9 * size, 0.2, 0.0, 0.88);
            if d.present {
                d.dist - d.radius
            } else {
                1.0
            }
        }
        PatternKind::Stripes => streak_d(ctx.pattern_seed ^ SALT_STRIPE, b, p, 2.0 * scale, 0.5, 0.7, 0.34) + 0.02 * lw,
        PatternKind::Patches => {
            // A few large rounded islands with smooth outlines.
            let cell = scale * 3.0;
            let island = disc_lattice(ctx.pattern_seed ^ SALT_PATCH, b, p, cell, 0.23, 0.0, 0.55);
            let sd = if island.present { island.dist - island.radius } else { 1.0 };
            let wobble = 2.0 * fbm(ctx.pattern_seed ^ SALT_WOBBLE, scale3(p, 1.0 / (cell * 0.5))) - 1.0;
            sd + 0.08 * sat(ctx.art.irregularity * 2.0) * cell * 0.23 * wobble
        }
        PatternKind::None => 1.0,
    };
    // Contrast is coverage here too: a faint pattern is a smaller one, never a see-through one.
    let cov = (0.3 + 1.3 * ctx.pattern_contrast).min(1.0);
    let size = match ctx.pattern_kind {
        PatternKind::Spots => 0.02,
        PatternKind::Stripes => 0.006,
        _ => scale * 0.3,
    };
    shape(d + shift + (1.0 - cov) * 1.1 * size)
}

/// Organised scales: larger plates along the back and the top of the tail, smaller on the flanks,
/// none on the belly, face or feet; rows follow the body's flow. Returns `(border, dome, visible,
/// tone)`.
fn scale_field(ctx: &MaterialContext, q: V3, n: V3) -> (f32, f32, f32, f32) {
    let b = &ctx.body;
    let hh = b.height_t(q);
    let dors = smooth(0.55, 0.9, hh) * smooth(0.3, 0.9, n[1]);
    let tail_top = b.tail_w(q) * smooth(0.3, 0.9, n[1]);
    let size = lerpf(0.014, 0.024, dors.max(tail_top));
    let (s, phi, rad) = b.cyl(q);
    // Rows are offset by half a row so the spine runs through the middle of a row, not a gap.
    let row = (phi * rad / size + 0.5).floor();
    let mut a = s / size + 0.5 * ((row as i32) & 1) as f32;
    let fb = phi * rad / size + 0.5 - row;
    let cell = a.floor();
    a -= cell;
    let e = a.min(1.0 - a).min(fb.min(1.0 - fb));
    let belly = smooth(0.35, 0.15, hh) * smooth(0.3, -0.3, n[1]);
    let hands = b.limb_w(q) * smooth(0.25, 0.1, hh);
    let vis = (1.0 - b.head_w(q)) * (1.0 - belly) * (1.0 - hands);
    let tone = unit(lattice(ctx.coat_seed ^ SALT_SCALE, cell as i32, row as i32, 0)) - 0.5;
    (1.0 - smooth(0.0, 0.12, e), smooth(0.0, 0.5, e), vis, tone)
}

// ---------------------------------------------------------------- classes

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Class {
    Coat,
    Keratin,
    Pad,
    Cartilage,
    Membrane,
    Eye,
}

fn classify(tissue: Tissue, zone: &str) -> Class {
    if matches!(zone, "eye" | "iris" | "pupil") {
        return Class::Eye;
    }
    // Zone decides for these, whatever tissue the part carries: a furred foot is coat (its colour
    // continues the lower leg), a pad is a pad, an ear is cartilage under coat (never a pale
    // membrane).
    match zone {
        "foot" if tissue != Tissue::Eye => return Class::Coat,
        "pad" if matches!(tissue, Tissue::Keratin | Tissue::Soft | Tissue::Fur | Tissue::Pad) => return Class::Pad,
        "ear_outer" | "ear_inner" if matches!(tissue, Tissue::Membrane | Tissue::Cartilage | Tissue::Soft | Tissue::Fur) => return Class::Cartilage,
        _ => {}
    }
    match tissue {
        Tissue::Eye => Class::Eye,
        Tissue::Keratin => Class::Keratin,
        Tissue::Pad => Class::Pad,
        Tissue::Cartilage => Class::Cartilage,
        Tissue::Membrane => Class::Membrane,
        _ => match zone {
            "horn" | "claw" | "hoof" => Class::Keratin,
            "pad" => Class::Pad,
            _ => Class::Coat,
        },
    }
}

/// Tangent frame used for the normal perturbation: tangent along the flow, bitangent
/// `normal x tangent`.
pub(crate) fn detail_frame(n: V3, flow: V3) -> (V3, V3, V3) {
    let n = normalize_or(n, [0.0, 1.0, 0.0]);
    let f = sub3(flow, scale3(n, dot(flow, n)));
    let t = if length(f) < 1e-4 {
        let a = if n[1].abs() < 0.9 { [0.0, 1.0, 0.0] } else { [1.0, 0.0, 0.0] };
        normalize_or(cross(a, n), [1.0, 0.0, 0.0])
    } else {
        scale3(f, 1.0 / length(f))
    };
    (t, cross(n, t), n)
}

// ---------------------------------------------------------------- relief

fn scar_w(m: &MarkF, p: V3) -> f32 {
    let d = sub3(p, m.pos);
    let a = dot(d, m.axis);
    let perp = length(sub3(d, scale3(m.axis, a)));
    let e = ((a / (1.25 * m.size)).powi(2) + (perp / (0.25 * m.size)).powi(2)).sqrt();
    (1.0 - smooth(0.6, 1.0, e)) * m.strength
}

/// Share of the surface at `p` left bare by scars on `node`.
fn bare_at(ctx: &MaterialContext, node: &AnatomyNode, p: V3) -> f32 {
    ctx.marks.iter().filter(|m| m.kind == MarkKind::Scar && m.node == node.id).fold(0.0f32, |acc, m| acc.max(scar_w(m, p)))
}

/// How much the fur breaks the silhouette at `p`, `0..1`: high on the ears, the ruff, the tail and
/// the legs, middling on the trunk, low on the face. From the mesh's parts when it has them, else
/// from the continuous fields of the body.
fn silhouette_weight(ctx: &MaterialContext, p: V3, pf: Option<&PartField>) -> f32 {
    if let Some(pf) = pf {
        return sat(pf.blend(|c, _| match c.region {
            Region::Ear | Region::Tail => 1.0,
            Region::Neck => 0.9,
            Region::Limb => 0.8,
            Region::Ribcage => 0.7,
            Region::Pelvis | Region::Waist | Region::Trunk => 0.5,
            Region::Horn => 0.3,
            Region::Cheek => 0.3,
            Region::Skull | Region::Brow => 0.2,
            Region::Muzzle | Region::Jaw => 0.15,
            Region::Nose | Region::Eye | Region::Mouth => 0.0,
            Region::Other => 0.5,
        }));
    }
    let b = &ctx.body;
    let (ew, _) = b.ear_w(p);
    let hw = b.head_w(p);
    let body = lerpf(0.5, 0.2, hw);
    sat(body.max(ew).max(b.tail_w(p)).max(0.8 * b.limb_w(p)))
}

/// Painterly strand groups: a soft value pattern of strand clumps and single strands, stretched
/// along `flow` (so its anisotropy follows the mesh's flow channel). `-1..1`.
fn strand_groups(ctx: &MaterialContext, p: V3, flow: V3) -> f32 {
    // Mirrored about the midline, so the texture is the same on both sides.
    let (p, flow) = if p[0] < 0.0 { ([-p[0], p[1], p[2]], [-flow[0], flow[1], flow[2]]) } else { (p, flow) };
    let seed = ctx.coat_seed ^ SALT_STRAND;
    let along = dot(p, flow);
    // Coordinates stretched `k` times along the flow, at feature width `w`.
    let q = |w: f32, k: f32| scale3(sub3(p, scale3(flow, along * (1.0 - 1.0 / k))), 1.0 / w);
    // Band-limited to the bake's texel footprint: detail finer than about two texels would alias
    // (shimmer, and a colour jump across UV seams), so it fades out as its width nears a texel.
    let (keep_clumps, keep_single) = if ctx.texel > 0.0 { (smooth(1.2, 2.5, 0.007 / ctx.texel), smooth(1.0, 3.0, 0.0025 / ctx.texel)) } else { (1.0, 1.0) };
    let clumps = (2.0 * smooth(0.38, 0.62, value_noise(seed ^ 1, q(0.007, 4.0))) - 1.0) * keep_clumps;
    let single = (2.0 * value_noise(seed ^ 2, q(0.0025, 5.0)) - 1.0) * keep_single;
    clampf(0.7 * clumps + 0.3 * single, -1.0, 1.0)
}

fn fur_breaks(ctx: &MaterialContext, p: V3, n: V3) -> f32 {
    let b = &ctx.body;
    let hh = b.height_t(p);
    let hw = b.head_w(p);
    // Where the form turns: chest ruff, cheeks, the back edge of the haunch, tail, elbows.
    let chest = smooth(0.3, 0.9, n[2]) * smooth(0.7, 0.2, hh) * (1.0 - hw);
    let cheek = hw * smooth(0.5, 0.9, n[0].abs()) * smooth(0.0, 0.4, b.head_s(p)) * (1.0 - smooth(0.6, 0.9, b.head_s(p)));
    let haunch = b.haunch(p) * smooth(-0.2, -0.7, n[2]);
    let elbow = b.elbows.iter().map(|e| near(dist(p, *e), 0.02, 0.06)).fold(0.0f32, f32::max);
    let region = chest.max(cheek).max(haunch).max(b.tail_w(p)).max(elbow);
    if region <= 0.0 {
        return 0.0;
    }
    // Short tapered strokes along the flow, mirrored left and right so they form chevrons.
    let (sc, phi, rad) = b.cyl(p);
    let (cs, ca) = (0.016, 0.008);
    let c = cellular2(ctx.coat_seed ^ SALT_FUR, [sc / cs, phi * rad / ca]);
    if unit(c.id) >= region * 0.9 {
        return 0.0;
    }
    let dsv = sc - c.pos[0] * cs;
    let dav = phi * rad - c.pos[1] * ca;
    let side = if p[0] >= b.axis_origin[0] { 1.0 } else { -1.0 };
    let theta: f32 = side * 0.5;
    let dir = [theta.cos(), theta.sin()];
    let half = 0.007;
    let along = (dsv * dir[0] + dav * dir[1]).clamp(-half, half);
    let perp = ((dsv - dir[0] * along).powi(2) + (dav - dir[1] * along).powi(2)).sqrt();
    let radius = lerpf(0.0018, 0.0003, (along / half + 1.0) * 0.5);
    let mask = 1.0 - smooth(-0.0006, 0.0006, perp - radius);
    // Mostly darker breaks, a few lighter ones.
    mask * if unit(mix64_local(c.id)) > 0.75 { 0.6 } else { -1.0 }
}

fn mix64_local(h: u64) -> u64 {
    crate::noise::mix64(h ^ 0xBEEF)
}

/// Fur relief for the normal map: denser and stronger than the colour grain, so highlights
/// break up into a soft velvet. Three scales, elongated along the chain axis.
fn fur_relief(ctx: &MaterialContext, ax: V3, q: V3) -> f32 {
    let along = dot(q, ax);
    let perp = sub3(q, scale3(ax, along));
    let d = ctx.art.density;
    let c1 = add3(scale3(perp, d / 0.0025), scale3(ax, along * d / 0.010));
    let c2 = add3(scale3(perp, d / 0.0012), scale3(ax, along * d / 0.004));
    let c3 = add3(scale3(perp, d / 0.010), scale3(ax, along * d / 0.035));
    let seed = ctx.coat_seed ^ SALT_FUR;
    0.45 * (2.0 * value_noise(seed ^ 0x31, c1) - 1.0) + 0.35 * (2.0 * value_noise(seed ^ 0x32, c2) - 1.0) + 0.2 * (2.0 * value_noise(seed ^ 0x33, c3) - 1.0)
}

/// Painted tertiary details drawn from landmarks. Each is absent when its landmarks are.
#[derive(Clone, Copy, Debug, Default)]
struct Lines {
    /// Darkening `0..1`.
    dark: f32,
    /// Lightening `0..1` (upper lip edge).
    light: f32,
    /// Crease depth for the normal map.
    depth: f32,
}

fn line_w(d: f32, half_width: f32) -> f32 {
    1.0 - smooth(0.5 * half_width, 1.5 * half_width, d)
}

fn paint_lines(ctx: &MaterialContext, p: V3, n: V3, lid_zone: bool) -> Lines {
    let b = &ctx.body;
    let mut l = Lines::default();
    // Every painted detail lies within a known distance of its landmarks.
    if !ctx.feature_spheres.iter().any(|(c, r)| dist(p, *c) <= *r) {
        return l;
    }
    {
        if let (true, Some(lf)) = (ctx.legacy_face_lines, b.lip_front) {
            let up = [0.0, 0.004, 0.0];
            for c in &b.mouth_corners {
                let w = line_w(seg_dist(p, *c, lf).0, 0.0016);
                l.dark = l.dark.max(0.5 * w);
                l.depth += 0.9 * w;
                let wu = line_w(seg_dist(p, add3(*c, up), add3(lf, up)).0, 0.0015) * (1.0 - w);
                l.light = l.light.max(0.12 * wu);
            }
        }
        let fp = &b.face;
        let r = match fp.get("nostril", "size") {
            Some(k) => 0.5 * k * fp.pad_width,
            None => clampf(0.035 * b.head_len, 0.003, 0.009),
        };
        let depth = fp.get("nostril", "depth").unwrap_or(0.75);
        let (angle, slit) = (fp.get("nostril", "angle"), fp.get("nostril", "slit"));
        for nz in &b.nostrils {
            let w = if angle.is_none() && slit.is_none() {
                1.0 - smooth(0.5 * r, r, dist(p, *nz))
            } else {
                // A comma: an ellipse tipped by `angle` (outer end up) with a slit running out of
                // its outer end.
                let out = if nz[0] >= 0.0 { 1.0 } else { -1.0 };
                let a = angle.unwrap_or(0.0).to_radians();
                let (u, v) = ((p[0] - nz[0]) * out, p[1] - nz[1]);
                let (ru, rv) = (u * a.cos() + v * a.sin(), -u * a.sin() + v * a.cos());
                let e = ((ru / (1.25 * r)).powi(2) + (rv / (0.8 * r)).powi(2)).sqrt();
                let blob = 1.0 - smooth(0.5, 1.0, e);
                let sl = slit.unwrap_or(0.0) * fp.pad_width;
                let tail = if sl > 0.0 && ru > 0.0 { (1.0 - smooth(0.12 * r, 0.25 * r, rv.abs())) * (1.0 - smooth(0.6 * sl, sl, ru)) } else { 0.0 };
                blob.max(tail) * (1.0 - smooth(0.6 * r, 1.4 * r, (p[2] - nz[2]).abs()))
            };
            l.dark = l.dark.max(depth * w);
            l.depth += w;
        }
        // A dimple at each mouth corner: a soft shadow (the surface cannot carve one this small).
        if let (Some(k), Some(er)) = (fp.get("mouth.line", "corner_depth").filter(|k| *k > 0.0), ctx.eyeballs.first().map(|e| e.radius)) {
            for c in &b.mouth_corners {
                let w = 1.0 - smooth(0.3 * k * er, k * er, dist(p, *c));
                l.dark = l.dark.max(0.45 * w);
                l.depth += 0.5 * w;
            }
        }
        // The philtrum: a painted groove down the midline from the pad to the lip line.
        if let (Some(k), Some(top), Some(lip)) = (fp.get("philtrum", "depth").filter(|k| *k > 0.0), fp.nose_bottom, b.lip_front) {
            let half = 0.5 * fp.get("philtrum", "width").unwrap_or(0.08) * fp.pad_width;
            let w = line_w(seg_dist(p, top, lip).0, half.max(0.0005));
            l.dark = l.dark.max(k * w);
            l.depth += 0.6 * w;
        }
        let rims: Vec<(V3, f32)> = if !ctx.legacy_lid_rims || lid_zone {
            Vec::new()
        } else if ctx.eyeballs.is_empty() {
            b.eyes.iter().map(|e| (*e, 0.016)).collect()
        } else {
            ctx.eyeballs.iter().map(|e| (e.centre, 1.12 * e.radius)).collect()
        };
        for (c, r) in rims {
            let w = line_w((dist(p, c) - r).abs(), 0.0013);
            l.dark = l.dark.max(0.3 * w);
            l.depth += 0.6 * w;
        }
    }
    {
        for group in b.toes.iter().filter(|g| g.len() >= 2) {
            for pair in group.windows(2) {
                let m = scale3(add3(pair[0], pair[1]), 0.5);
                // Creases run forward, perpendicular to the row of toes.
                let mut row = sub3(group[group.len() - 1], group[0]);
                row[1] = 0.0;
                let row = normalize_or(row, [1.0, 0.0, 0.0]);
                let mut dir = [-row[2], 0.0, row[0]];
                if dir[2] < 0.0 {
                    dir = scale3(dir, -1.0);
                }
                let w = line_w(seg_dist(p, sub3(m, scale3(dir, 0.012)), add3(m, scale3(dir, 0.004))).0, 0.0015);
                l.dark = l.dark.max(0.3 * w);
                l.depth += 0.5 * w;
            }
        }
    }
    {
        let d = b.ear_bases.iter().map(|e| dist(p, *e)).fold(f32::MAX, f32::min);
        let w = near(d, 0.008, 0.03) * smooth(0.1, 0.75, n[2]) * b.ear_w(p).0;
        l.dark = l.dark.max(0.3 * w);
    }
    l.dark = sat(l.dark);
    l
}

/// What the relief at a sample depends on besides position.
#[derive(Clone, Copy)]
struct Site<'a> {
    class: Class,
    node: &'a AnatomyNode,
    flow: V3,
    n: V3,
    /// Distance along the node's chain at the sample point `p0` (growth rings are phased by it).
    s0: f32,
    p0: V3,
}

/// Relief height at `q` in units of roughly a quarter-centimetre feature.
fn detail_height(ctx: &MaterialContext, site: &Site, q: V3) -> f32 {
    let Site { class, node, flow, n, s0, p0 } = *site;
    let mut h = 0.0;
    let seed = ctx.coat_seed;
    match class {
        Class::Coat | Class::Cartilage => match ctx.surface {
            SurfaceTreatment::Fur => {
                let bare = bare_at(ctx, node, q);
                if ctx.art.fur_clump > 0.0 && bare < 1.0 {
                    // An authored look uses the coat's flow-aligned strand texture for the relief
                    // too, so the ears and the body read as one soft fur, not as worms.
                    let relief = if ctx.look.is_some() { 0.8 * strand_groups(ctx, q, flow) } else { 1.2 * fur_relief(ctx, flow, q) };
                    h += ctx.art.fur_clump * (1.0 - bare) * relief;
                }
            }
            SurfaceTreatment::Scales => {
                let (_, dome, vis, _) = scale_field(ctx, q, n);
                h += 0.9 * vis * (dome - 0.5);
            }
            SurfaceTreatment::Skin => {
                h += 0.2 * (value_noise(seed ^ SALT_SKIN, scale3(q, 1.0 / 0.03)) - 0.5);
            }
        },
        Class::Membrane => {
            h += 0.2 * (value_noise(seed ^ SALT_SKIN, scale3(q, 1.0 / 0.03)) - 0.5);
        }
        Class::Keratin => {
            h += 0.5 * (std::f32::consts::TAU * ring_phase(ctx, q, s0, p0, flow)).sin();
        }
        Class::Pad => {
            let c = cellular(seed ^ SALT_PEBBLE, scale3(q, 1.0 / 0.005));
            h += 0.5 * (1.0 - smooth(0.0, 0.7, c.f1)) - 0.25;
        }
        Class::Eye => {}
    }
    if matches!(class, Class::Coat | Class::Cartilage | Class::Pad) {
        h -= paint_lines(ctx, q, [0.0; 3], false).depth;
    }
    for m in ctx.marks.iter().filter(|m| m.kind == MarkKind::Scar && m.node == node.id) {
        h += 0.8 * scar_w(m, q);
    }
    h
}

/// Growth-ring phase in cycles: distance along the keratin's chain, plus the offset of `q` from
/// the sample point along the flow, plus a low-frequency warp. Keratin only.
fn ring_phase(ctx: &MaterialContext, q: V3, s0: f32, p0: V3, flow: V3) -> f32 {
    let s = s0 + dot(sub3(q, p0), flow);
    s / RING_PERIOD + 0.35 * (fbm(ctx.coat_seed ^ SALT_RING, scale3(q, 1.0 / 0.03)) - 0.5)
}

#[allow(clippy::too_many_arguments)]
fn detail_normal(ctx: &MaterialContext, class: Class, node: &AnatomyNode, p: V3, n: V3, flow: V3, t: f32, fur_k: f32) -> V3 {
    let strength = ctx.art.normal_strength;
    if strength <= 0.0 || class == Class::Eye {
        return [0.0, 0.0, 1.0];
    }
    let site = Site { class, node, flow, n, s0: t * node.chain_length(), p0: p };
    let (tv, bv, _) = detail_frame(n, flow);
    let h0 = detail_height(ctx, &site, p);
    let hx = detail_height(ctx, &site, add3(p, scale3(tv, DETAIL_EPS)));
    let hy = detail_height(ctx, &site, add3(p, scale3(bv, DETAIL_EPS)));
    let k = 0.6 * strength * fur_k * 0.004 / DETAIL_EPS;
    normalize_or([-(hx - h0) * k, -(hy - h0) * k, 1.0], [0.0, 0.0, 1.0])
}

// ---------------------------------------------------------------- colour helpers

/// Pull a marking or pattern colour toward the surface colour so that their luminance differs
/// by at most the art direction's accent contrast.
fn limit_accent(ctx: &MaterialContext, rgb: V3, target: V3) -> V3 {
    // Without an art-direction value, accents stay within a moderate luminance step of the coat.
    let lim = ctx.art.accent_contrast.unwrap_or(0.32).max(0.0);
    let d = (luma(target) - luma(rgb)).abs();
    if d <= lim || d < 1e-6 {
        target
    } else {
        lerp3(rgb, target, lim / d)
    }
}

/// Clamp saturation and value into the art direction's ranges.
fn discipline(ctx: &MaterialContext, rgb: V3) -> V3 {
    let a = &ctx.art;
    if !a.has_palette_limits() {
        return rgb;
    }
    let mut h = rgb_to_hsv(rgb);
    if h[1] < 1e-3 || h[2] < 1e-4 {
        h[0] = rgb_to_hsv(ctx.base)[0];
    }
    if let Some(lo) = a.sat_min {
        h[1] = h[1].max(lo);
    }
    if let Some(hi) = a.sat_max {
        h[1] = h[1].min(hi);
    }
    if let Some(lo) = a.val_min {
        h[2] = h[2].max(lo);
    }
    if let Some(hi) = a.val_max {
        h[2] = h[2].min(hi);
    }
    h[1] = sat(h[1]);
    h[2] = sat(h[2]);
    let c = hsv_to_rgb(h);
    [sat(c[0]), sat(c[1]), sat(c[2])]
}

fn zone_belly_weight(ctx: &MaterialContext, zone: &str, p: V3, n: V3, hh: f32) -> f32 {
    let down = smooth(0.5, -0.3, n[1]);
    let front = smooth(0.1, 0.7, n[2]);
    let zone_f = match zone {
        "belly" => smooth(0.8, 0.3, hh) * down,
        "chest" => 0.9 * smooth(0.95, 0.4, hh) * down.max(front),
        "throat" => 0.85 * smooth(1.2, 0.5, hh) * down.max(front),
        "limb_upper" | "limb_lower" => {
            let mid = 0.5 * (ctx.bounds_min[0] + ctx.bounds_max[0]);
            let side = if p[0] >= mid { 1.0 } else { -1.0 };
            0.6 * smooth(0.15, 0.7, -n[0] * side)
        }
        _ => 0.0,
    };
    // Zone membership is a hint, not a shape: it moves the belly colour by at most a third.
    0.35 * zone_f
}

/// Soft falloff of a face-zone tint with distance from the landmark it belongs to.
fn near(d: f32, r0: f32, r1: f32) -> f32 {
    1.0 - smooth(r0, r1, d)
}

fn nearest_eye_dist(ctx: &MaterialContext, p: V3) -> f32 {
    ctx.body.eyes.iter().map(|e| dist(p, *e)).fold(f32::MAX, f32::min)
}

/// Weight of the dark pad colour: pads are dark on surfaces facing the ground (the nose pad is
/// always dark), and fade to coat over the sides of the foot.
fn pad_weight(zone: &str, n: V3) -> f32 {
    if zone == "nose" {
        1.0
    } else {
        smooth(0.15, -0.45, n[1])
    }
}

/// Broad, soft value structure that follows the form, built only from continuous fields:
/// a lighter top plane on the back and head, a thin darker spine, a lighter chest and muzzle,
/// warmer extremities, and form shadow (ambient-occlusion-like) under the belly, between the legs
/// and under the jaw. Returns the value multiplier and the shadow amount `0..1`.
fn regional(ctx: &MaterialContext, p: V3, n: V3, hh: f32) -> (V3, f32) {
    let b = &ctx.body;
    let (hw, lw, tw) = (b.head_w(p), b.limb_w(p), b.tail_w(p));
    let hs = b.head_len;
    let top = smooth(0.5, 1.0, n[1]);
    // An authored look keeps the broad top highlight small: the surface stays matte.
    let hl = if ctx.look.is_some() { 0.3 } else { 1.0 };
    let mut v = hl * (0.03 * top + 0.03 * top * hw);
    v -= 0.025 * smooth(0.9, 1.0, n[1]) * smooth(0.7, 0.95, hh) * smooth(1.3, 0.9, b.spine_s(p));
    if let Some(nose) = b.nose {
        v += hl * 0.04 * near(dist(p, nose), 0.2 * hs, 0.8 * hs);
    }
    v += hl * 0.04 * smooth(0.3, 0.9, n[2]) * smooth(0.6, 0.2, hh) * (1.0 - hw);
    let foot = match b.nearest_foot(p) {
        Some((_, f)) => lw * (1.0 - smooth(0.04, 0.16, p[1] - f[1])),
        None => 0.0,
    };
    let (ew, et) = b.ear_w(p);
    let tail_tip = tw * smooth(0.5, 1.0, b.tail_u(p).unwrap_or(0.0));
    let warm = foot.max(ew * smooth(0.5, 1.0, et)).max(tail_tip);
    let broad = 0.025 * (2.0 * fbm(ctx.coat_seed ^ 0x61, scale3([p[0].abs(), p[1], p[2]], 1.0 / 0.15)) - 1.0);
    // Authored value structure in broad soft shapes: darker along the back and on the extremities
    // (ear tips, tail tip, lower legs), lighter on the cheeks and the throat. About +-12 % in all.
    let back = smooth(0.2, 0.9, dot(n, b.dorsal)) * smooth(0.45, 0.8, hh) * (1.0 - hw);
    let extremity = foot.max(ew * smooth(0.4, 1.0, et)).max(tail_tip);
    let cheek = hw * smooth(0.5, 0.9, n[0].abs()) * smooth(0.0, 0.4, b.head_s(p)) * (1.0 - smooth(0.6, 0.9, b.head_s(p)));
    let throat = smooth(0.1, -0.5, n[1]) * smooth(0.5, 0.8, hh) * (1.0 - 0.5 * hw);
    v += -0.07 * back - 0.07 * extremity + hl * (0.06 * cheek + 0.05 * throat);
    let k = clampf(1.0 + v + broad, 0.88, 1.12);
    let mid = 0.5 * (ctx.bounds_min[0] + ctx.bounds_max[0]);
    let side = if p[0] >= mid { 1.0 } else { -1.0 };
    let belly_ao = smooth(0.2, -0.8, n[1]) * smooth(0.4, 0.05, hh) * (1.0 - hw);
    let leg_ao = lw * smooth(0.2, 0.8, -n[0] * side) * smooth(0.5, 0.1, hh);
    let jaw_ao = smooth(-0.1, -0.8, n[1]) * hw;
    let ao = sat(0.5 * belly_ao + 0.4 * leg_ao + 0.4 * jaw_ao);
    ([k * (1.0 + 0.05 * warm), k * (1.0 + 0.01 * warm), k * (1.0 - 0.05 * warm)], ao)
}

// ---------------------------------------------------------------- eyes

/// Radial position in the iris: `0` at the gaze axis, `1` at the iris rim, with the pupil edge
/// as a share of it. Uses the analytic eyeball when the anatomy has one, else the eye landmark
/// and a nominal 12 mm iris.
fn iris_radial(ctx: &MaterialContext, p: V3) -> Option<(f32, f32)> {
    let best = ctx.eyeballs.iter().map(|e| (dist(p, e.centre), e)).min_by(|a, b| a.0.total_cmp(&b.0));
    if let Some((d, e)) = best {
        if d > 1e-6 {
            let c = dot(scale3(sub3(p, e.centre), 1.0 / d), e.axis);
            let sin_t = (1.0 - c * c).max(0.0).sqrt();
            return Some((sat(sin_t / e.iris), clampf(e.pupil, 0.2, 0.6)));
        }
    }
    let c = ctx.body.eyes.iter().map(|e| dist(p, *e)).fold(f32::MAX, f32::min);
    (c < 0.08).then(|| (sat(c / 0.012), 0.35))
}

/// Centre, iris radius (metres) and gaze axis of the eye nearest `p`, for painting depth.
fn iris_frame(ctx: &MaterialContext, p: V3) -> (V3, f32, V3) {
    let best = ctx.eyeballs.iter().map(|e| (dist(p, e.centre), e)).min_by(|a, b| a.0.total_cmp(&b.0));
    if let Some((_, e)) = best {
        return (e.centre, e.radius * e.iris, e.axis);
    }
    let c = ctx.body.eyes.iter().map(|e| (dist(p, *e), *e)).min_by(|a, b| a.0.total_cmp(&b.0));
    (c.map(|x| x.1).unwrap_or(p), 0.012, [0.0, 0.0, 1.0])
}

fn eye_texel(ctx: &MaterialContext, zone: &str, p: V3, n: V3, flow: V3) -> Texel {
    let rgb = match zone {
        "pupil" => [0.02, 0.02, 0.025],
        "iris" => {
            // Two tones in the individual's spark colour family: light and warm at the pupil
            // edge, deep and saturated outward, with a dark limbal ring.
            let h = rgb_to_hsv(ctx.scheme.spark);
            let (inner, outer) = match &ctx.look {
                // An authored look: the individual's own eye colour at the pupil edge, its deep
                // shade at the rim.
                Some(l) => (l.iris_inner, l.iris_rim),
                None => (hsv_to_rgb([h[0], 0.9, 0.95]), hsv_to_rgb([(h[0] + 0.04).rem_euclid(1.0), 1.0, 0.5])),
            };
            let (rho, pupil) = iris_radial(ctx, p).unwrap_or((0.6, 0.35));
            let fp = &ctx.body.face;
            let g = smooth(pupil, 1.0, rho);
            // A thin dark limbus ring right at the edge of the iris.
            let limbus = match fp.get("iris", "limbus_width") {
                Some(w) => smooth(0.98 - w.clamp(0.0, 0.9), 0.98, rho),
                None => smooth(0.86, 0.98, rho),
            };
            let limbus_dark = fp.get("iris", "limbus_darkness").unwrap_or(if ctx.look.is_some() { 0.35 } else { 0.7 });
            let mut base = scale3(lerp3(inner, outer, g), 1.0 - limbus_dark * limbus);
            // Painted depth: a soft dark upper-lid shadow over the top third of the iris and a
            // subtle lighter crescent along the bottom.
            let (cen, rad_m, axis) = iris_frame(ctx, p);
            let up = normalize_or(sub3([0.0, 1.0, 0.0], scale3(axis, axis[1])), [0.0, 1.0, 0.0]);
            let yn = dot(sub3(p, cen), up) / rad_m.max(1e-4);
            // Subtle: the renderer adds the wet highlight and the lids their own shadow.
            match fp.get("iris", "gradient") {
                Some(k) => {
                    // Dark at the top, light at the bottom, by the vocabulary's strength.
                    base = scale3(base, 1.0 - k * smooth(0.0, 0.95, yn));
                    base = add3(base, scale3(sub3([1.0; 3], base), 0.55 * k * smooth(-0.2, -0.95, yn) * smooth(0.3, 0.8, rho)));
                }
                None => {
                    base = scale3(base, 1.0 - 0.15 * smooth(0.2, 0.95, yn));
                    base = add3(base, scale3(sub3([1.0; 3], base), 0.08 * smooth(-0.5, -0.95, yn) * smooth(0.3, 0.8, rho)));
                }
            }
            let (t, b, _) = detail_frame(n, flow);
            let centre = ctx.body.eyes.iter().map(|e| (dist(p, *e), *e)).filter(|(d, _)| *d < 0.08).min_by(|a, b| a.0.total_cmp(&b.0)).map(|(_, e)| e);
            let streak = match centre {
                Some(c) => {
                    let d = sub3(p, c);
                    let a = dot(d, b).atan2(dot(d, t));
                    value_noise(ctx.coat_seed ^ SALT_IRIS, [a.cos() * 3.0, a.sin() * 3.0, 0.5])
                }
                None => value_noise(ctx.coat_seed ^ SALT_IRIS, scale3(p, 1.0 / 0.002)),
            };
            match fp.get("iris", "pattern") {
                Some(k) => scale3(base, 1.0 - 0.5 * k + k * streak),
                None => scale3(base, 0.9 + 0.2 * streak),
            }
        }
        // The rest of the visible eyeball reads as the iris edge: the deep outer iris colour,
        // never a grey band.
        _ => {
            let own = match &ctx.look {
                // No dark ring around the eyeball: the rest of it is the iris's mid tone.
                Some(l) => lerp3(l.iris_inner, l.iris_rim, 0.55),
                None => {
                    let h = rgb_to_hsv(ctx.scheme.spark);
                    scale3(hsv_to_rgb([(h[0] + 0.04).rem_euclid(1.0), 1.0, 0.5]), 0.8)
                }
            };
            // The white of the eye, as much of it as the vocabulary shows.
            match ctx.body.face.get("sclera", "visible") {
                Some(v) => lerp3(own, [0.93, 0.9, 0.85], v.clamp(0.0, 1.0)),
                None => own,
            }
        }
    };
    let mut rgb = rgb;
    let fp = &ctx.body.face;
    let painted = fp.get("highlight.primary", "size").is_some() || fp.get("highlight.secondary", "size").is_some();
    if (ctx.look.is_some() || painted) && matches!(zone, "pupil" | "iris") {
        // Two crisp painted highlights, over the pupil and the iris alike.
        let (cen, rad_m, axis) = iris_frame(ctx, p);
        let up = normalize_or(sub3([0.0, 1.0, 0.0], scale3(axis, axis[1])), [0.0, 1.0, 0.0]);
        let right = normalize_or(cross(up, axis), [1.0, 0.0, 0.0]);
        let d = sub3(p, cen);
        let (x, y) = (dot(d, right) / rad_m.max(1e-4), dot(d, up) / rad_m.max(1e-4));
        let (large, small) = if painted {
            let disc = |k: &str| {
                let v = |n: &str, d: f32| fp.get(k, n).unwrap_or(d);
                let dflt = |n: &str| thrum_gen_design::face::param(k, n).map_or(0.0, |q| q.default);
                highlight_disc(x, y, v("size", 0.0), v("clock", dflt("clock")), v("radius", dflt("radius")), v("sharpness", dflt("sharpness")))
            };
            (disc("highlight.primary"), disc("highlight.secondary"))
        } else {
            iris_highlights(x, y)
        };
        rgb = lerp3(rgb, [1.0, 1.0, 0.97], sat(large + small));
    }
    Texel { rgb: [sat(rgb[0]), sat(rgb[1]), sat(rgb[2])], roughness: 0.08, metallic: 0.0, normal: [0.0, 0.0, 1.0] }
}

// ---------------------------------------------------------------- shade

/// Shade one surface sample. Pure and deterministic.
///
/// Colour decisions on soft tissue never depend on per-triangle discrete membership: node and
/// zone only select which continuous field is evaluated (zone membership arrives as a blurred
/// weight from the baker); every visible boundary is a continuous function of position.
///
/// The coat is built as an albedo (base, countershading, tints, pattern, markings, region rules)
/// and a shared multiplicative shading (value structure, form shadow, eyelid shade, marking rims,
/// fur breaks) applied on top of all of it: an opaque marking is its own colour times the same
/// shading as the coat around it.
pub fn shade(ctx: &MaterialContext, s: &SurfaceSample) -> Texel {
    shade_impl(ctx, s, true, None)
}

/// [`shade`] with the soft membership of the mesh's semantic parts around the sample, which places
/// the marking elements, the ears' colour and the fur treatment by part; `want_normal` false skips
/// the tangent-space normal.
pub(crate) fn shade_in_parts(ctx: &MaterialContext, s: &SurfaceSample, want_normal: bool, pf: Option<&PartField>) -> Texel {
    shade_impl(ctx, s, want_normal, pf)
}

fn shade_impl(ctx: &MaterialContext, s: &SurfaceSample, want_normal: bool, pf: Option<&PartField>) -> Texel {
    let _zh = thrum_gen_core::zone_hot!("shade surface point");
    let p = finite3(s.position);
    let n = normalize_or(s.normal, [0.0, 1.0, 0.0]);
    let t = sat(s.node_t);
    let node = s.node;
    let kind = node.kind;
    let kname = kind_name(kind);
    let zone = s.zone;
    let flow = normalize_or(s.flow, chain_axis(node));
    let mut class = classify(s.tissue, zone);
    let mut padw = 0.0;
    if class == Class::Pad {
        padw = pad_weight(zone, n);
        if padw < 0.35 {
            class = Class::Coat;
            padw = 0.0;
        }
    }

    if class == Class::Eye {
        return eye_texel(ctx, zone, p, n, flow);
    }

    // The inside of the mouth is a dark warm red-brown, wet.
    if zone == "mouth" && class != Class::Keratin {
        return Texel { rgb: [0.27, 0.09, 0.08], roughness: 0.45, metallic: 0.0, normal: [0.0, 0.0, 1.0] };
    }

    let b = &ctx.body;
    let hh = b.height_t(p);
    let pt = Pt { p, n, hh };
    let coat_rough = ctx.coat_roughness();
    let pad_rough = ctx.art.pad_rough.unwrap_or(ctx.art.paint_pad_rough);
    let coat_like = matches!(class, Class::Coat | Class::Cartilage | Class::Membrane);
    let (ear_w, ear_t) = b.ear_w(p);
    // Lips, the mouth and the nose pad are flat painted shapes: no relief, strokes or scales.
    let flat_zone = matches!(zone, "lips" | "mouth" | "nose");
    // Eyelid faces (the lid and the lining behind its edge) take no pattern or marking colour.
    let lid_zone = matches!(zone, "eyelid" | "socket" | "lid" | "eye_socket");
    // Shared multiplicative shading, applied after the albedo is complete.
    let mut mult = [1.0f32; 3];
    // How much the fur breaks the silhouette here: high on ears, ruff, tail and legs, low on the
    // face. It scales the strand groups and the strength of the fur relief.
    let fur_coat = ctx.surface == SurfaceTreatment::Fur && matches!(class, Class::Coat | Class::Cartilage) && !flat_zone;
    let sil = if fur_coat && (ctx.strands > 0.0 || pf.is_some() || ctx.look.is_some()) { silhouette_weight(ctx, p, pf) } else { 0.5 };
    let fur_k = if fur_coat && (pf.is_some() || ctx.look.is_some()) { lerpf(0.35, 1.4, sil) } else { 1.0 };

    let mut rgb;
    let mut rough;
    let mut nose_g = 0.0f32;
    match class {
        Class::Keratin => {
            rgb = match zone {
                _ if ctx.look.is_some() && matches!(zone, "claw" | "hoof" | "") => ctx.look.as_ref().map_or(ctx.feature, |l| l.nail),
                "claw" => lerp3(ctx.feature, [0.22, 0.19, 0.17], 0.35),
                "hoof" => lerp3(ctx.feature, [0.12, 0.1, 0.09], 0.4),
                _ => ctx.feature,
            };
            rough = ctx.art.keratin_rough.unwrap_or(ctx.art.paint_keratin_rough);
        }
        _ => {
            // An authored look paints the coat a shade deeper than the palette's colour: the
            // renderer's tone mapping lifts oranges toward yellow.
            rgb = if ctx.look.is_some() { [ctx.base[0], ctx.base[1] * 0.94, ctx.base[2] * 0.86] } else { ctx.base };
            rough = match class {
                Class::Cartilage => ctx.art.cartilage_rough.unwrap_or(coat_rough),
                Class::Membrane => ctx.art.membrane_rough.unwrap_or(0.5),
                _ => coat_rough,
            };

            // 1. Countershading by orientation and by (blurred) zone weight, with a belly lift.
            // The two combine as a screen, so neither hides the other's transition.
            let span_y = (ctx.bounds_max[1] - ctx.bounds_min[1]).max(1e-4);
            let hy = sat((p[1] - ctx.bounds_min[1]) / span_y);
            // On the head only a surface that really faces down (under the chin) is countershaded,
            // and never the lips: the muzzle sides stay coat, not cream.
            let hw = b.head_w(p);
            let facing = lerpf(smooth(0.15, -0.6, n[1]), smooth(-0.35, -0.9, n[1]), hw) * if zone == "lips" { 0.0 } else { 1.0 };
            let low = smooth(0.6, 0.25, hy);
            let cs = sat(ctx.countershade * sat(0.8 * facing + 0.4 * low * (1.0 - n[1].max(0.0))));
            let zw = zone_belly_weight(ctx, zone, p, n, hh);
            let zone_cs = zw * (0.35 + 0.65 * ctx.countershade);
            rgb = lerp3(rgb, ctx.belly, cs + zone_cs - cs * zone_cs);
            let lw = zw.max(0.6 * cs);
            rgb = add3(rgb, scale3(sub3([1.0; 3], rgb), ctx.art.belly_lift * 0.4 * lw));

            // 2. Value structure, kept as shared shading: top plane, spine, chest, extremities and
            // form shadow.
            if class != Class::Membrane {
                let (m3, ao) = regional(ctx, p, n, hh);
                let ratio = ctx.shade_ratio();
                for c in 0..3 {
                    // An authored look keeps light colours near their lit value: the renderer
                    // provides the form shading, the bake only a little of it.
                    let ao_k = if ctx.look.is_some() { 0.35 } else { 1.0 };
                    mult[c] *= m3[c] * lerpf(1.0, ratio[c], ao * ao_k);
                }
                // The tail tip carries a touch of the spark colour.
                let tip = b.tail_w(p) * smooth(0.88, 1.0, b.tail_u(p).unwrap_or(0.0));
                rgb = lerp3(rgb, ctx.scheme.spark, 0.3 * tip);
            }
            if class == Class::Membrane {
                rgb = lerp3(rgb, ctx.belly, 0.3);
                let rim = smooth(0.55, 1.0, t);
                let light = add3(rgb, scale3(sub3([1.0; 3], rgb), 0.35));
                rgb = lerp3(rgb, light, 0.4 * rim);
            }

            // Eyelid faces read as eyelid: the coat darkened about 25 %, warm.
            if lid_zone {
                // An authored look has no socket ring: the lid is only a little warmer and darker.
                mult = if ctx.look.is_some() { [mult[0] * 0.95, mult[1] * 0.92, mult[2] * 0.9] } else { [mult[0] * 0.8, mult[1] * 0.73, mult[2] * 0.68] };
            }
            // The lips are the muzzle coat a little darker, never brown.
            if zone == "lips" {
                mult = scale3(mult, 0.87);
            }

            // 3. Tints that fall off smoothly with distance from their landmark. They belong to
            // the base colour, so markings paint over them.
            if let Some(nose) = b.nose {
                // An authored look keeps the nose colour to the pad itself, with a short blend.
                let reach = if ctx.look.is_some() { (0.015, 0.035) } else { (0.035, 0.08) };
                let g = near(dist(p, nose), reach.0 * b.head_len, reach.1 * b.head_len);
                rgb = lerp3(rgb, ctx.pad_color, 0.85 * g);
                nose_g = g;
                rough = lerpf(rough, 0.45, 0.85 * g);
            }
            let fp = &b.face;
            match (fp.get("ring", "colour"), fp.get("ring", "width")) {
                (None, None) => {
                    if ctx.look.is_some() && !lid_zone {
                        // Lighter, creamier fur around the eye (the markings paint over it).
                        rgb = lerp3(rgb, ctx.belly, 0.3 * ctx.eye_halo(p));
                    }
                }
                (c, w) if !lid_zone => {
                    // The vocabulary's ring: lighter (toward the cream) or darker fur around the eye.
                    let c = c.unwrap_or(if ctx.look.is_some() { 0.3 } else { 0.0 });
                    let halo = ctx.eye_ring(p, w.unwrap_or(1.0));
                    if c >= 0.0 {
                        rgb = lerp3(rgb, ctx.belly, c * halo);
                    } else {
                        rgb = scale3(rgb, 1.0 + 0.6 * c * halo);
                    }
                }
                _ => {}
            }
            // The light muzzle patch: up the bridge toward the stop and back over the cheeks, never
            // over the nose's own colour.
            if let Some(reach) = fp.get("muzzle", "patch_reach").filter(|r| *r > 0.0) {
                let w = ctx.muzzle_patch(p, n, reach, fp.get("muzzle", "patch_cheek_reach").unwrap_or(0.0));
                rgb = lerp3(rgb, ctx.belly, w * (1.0 - nose_g));
            }
            if zone == "ear_inner" {
                // The inner face: a warm pink-tan, from the zone and the position along the ear
                // only, fading in from the root so it meets the coat without a seam.
                let fade = smooth(0.0, 0.2, t) * (1.0 - 0.35 * smooth(0.75, 1.0, t));
                let skin = lerp3(ctx.base, [0.9, 0.66, 0.56], 0.65);
                rgb = lerp3(rgb, skin, 0.85 * fade);
            } else if zone == "ear_outer" {
                // The outer face is the coat of the head it grows from, unchanged.
            } else if ear_w > 0.0 {
                // The cupped front of the ear: a desaturated skin tone with a touch of the spark
                // colour, fading out before the rim and the tip.
                let front = smooth(0.3, 0.85, n[2]);
                let m = ear_w * front * (1.0 - smooth(0.45, 0.8, ear_t));
                let skin = lerp3(lerp3(ctx.base, [0.85, 0.68, 0.64], 0.5), ctx.scheme.spark, 0.2);
                let g = luma(skin);
                let skin = add3(lerp3(skin, [g; 3], 0.25), [0.05; 3]);
                let strength = if zone == "ear_inner" { 0.6 } else { 0.12 };
                rgb = lerp3(rgb, skin, strength * m);
            }
        }
    }

    // The coat never goes more saturated than the palette's own colour.
    if matches!(class, Class::Coat | Class::Cartilage) {
        let h = rgb_to_hsv(rgb);
        if h[1] > ctx.base_sat {
            rgb = hsv_to_rgb([h[0], ctx.base_sat, h[2]]);
        }
    }

    // 4. Legacy pattern: opaque inked shapes.
    let mut rim_max = 0.0f32;
    if matches!(class, Class::Coat | Class::Cartilage)
        && !lid_zone
        && ctx.pattern_kind != PatternKind::None
        && ctx.pattern_contrast > 0.0
        && ctx.pattern_scale > 1e-5
        && (ctx.pattern_regions.is_empty() || ctx.pattern_regions.iter().any(|r| r == kname))
    {
        let c = pattern_coverage(ctx, p, hh);
        if c.mask > 0.0 {
            rgb = lerp3(rgb, limit_accent(ctx, rgb, ctx.accent), c.mask);
            rim_max = rim_max.max(c.rim * c.mask);
        }
    }

    // 5. Marking programs: strength is coverage, never opacity. Inside its shape a marking
    // replaces the colour completely; where two overlap the later one wins.
    if coat_like && !lid_zone {
        for mk in &ctx.markings {
            let c = evaluate(mk, &ctx.body, ctx.art.irregularity, &pt, pf);
            if c.mask > 0.0 {
                rgb = lerp3(rgb, limit_accent(ctx, rgb, mk.color), c.mask);
                // A later shape covers the rim of an earlier one.
                rim_max = lerpf(rim_max, c.rim, c.mask);
            }
        }
    }
    mult = scale3(mult, 1.0 - ctx.art.paint_rim * rim_max);

    // 6. Region rules: each applies by the continuous membership of the nodes it selects.
    let mut covered = 0.0f32;
    for r in &ctx.rules {
        let (mw, mt) = r.nodes.iter().map(|g| g.weight(p)).fold((0.0f32, 0.0f32), |a, b| if b.0 > a.0 { b } else { a });
        if mw <= 0.0 {
            continue;
        }
        let edge = if r.from_t <= 0.0 { 1.0 } else { smooth(r.from_t - 0.04, r.from_t + 0.04, mt) };
        let w = r.strength * edge * mw;
        rgb = lerp3(rgb, r.color, w);
        if let Some(ro) = r.roughness {
            rough = lerpf(rough, ro, w);
        }
        covered = covered.max(w);
    }

    // The temple hollow: a soft shade between each eye and its ear's root (the head carries no
    // carving; the vocabulary's `temple.hollow` is painted).
    if let (true, Some(k)) = (coat_like, b.face.get("temple", "hollow").filter(|k| *k > 0.0)) {
        for (e, r) in b.eyes.iter().zip(&b.ear_bases).map(|(e, r)| (*e, *r)) {
            let (e, r) = if (e[0] >= 0.0) == (r[0] >= 0.0) { (e, r) } else { (e, [-r[0], r[1], r[2]]) };
            let c = scale3(add3(e, r), 0.5);
            let reach = 0.5 * dist(e, r);
            let g = near(dist(p, c), 0.3 * reach, reach);
            mult = scale3(mult, 1.0 - 0.25 * k * g);
        }
    }
    // The eyelid shade is shared shading too.
    if coat_like && !b.eyes.is_empty() && ctx.eyeballs.is_empty() {
        let g = near(nearest_eye_dist(ctx, p), 0.12 * b.head_len, 0.3 * b.head_len);
        mult = scale3(mult, 1.0 - 0.14 * g);
    }
    // The only darkening around an eyeball besides the lid rim: a faint warm fade (about 12 %)
    // that is gone within a fifth of an eye radius.
    if coat_like {
        let es = match b.face.get("socket", "shadow") {
            Some(k) if !lid_zone => k.clamp(0.0, 1.0) * ctx.eye_shadow(p),
            _ if lid_zone || ctx.look.is_some() => 0.0,
            _ => ctx.eye_shadow(p),
        };
        if es > 0.0 {
            for (m, k) in mult.iter_mut().zip([0.9f32, 0.86, 0.82]) {
                *m *= lerpf(1.0, k, es);
            }
        }
    }
    if coat_like {
        rgb = [rgb[0] * mult[0], rgb[1] * mult[1], rgb[2] * mult[2]];
    }

    // 7. Tissue detail.
    let mut eye_m = 0.0f32;
    let mut eye_ring = 0.0f32;
    let bare = bare_at(ctx, node, p);
    match class {
        Class::Keratin => {
            let ph = ring_phase(ctx, p, t * node.chain_length(), p, flow);
            let ring = 0.5 + 0.5 * (std::f32::consts::TAU * ph).sin();
            rgb = scale3(rgb, 1.0 - 0.09 * ring);
            if zone != "hoof" {
                let tip = smooth(0.6, 1.0, t);
                rgb = lerp3(rgb, scale3(rgb, if ctx.look.is_some() { 0.85 } else { 0.55 }), tip);
            }
        }
        Class::Pad => {
            let c = cellular(ctx.coat_seed ^ SALT_PEBBLE, scale3(p, 1.0 / 0.005));
            // The nose pad is one flat dark colour; other pads carry a little pebble tone.
            let dark = if zone == "nose" { ctx.pad_color } else { scale3(ctx.pad_color, 0.94 + 0.12 * (1.0 - smooth(0.0, 0.7, c.f1))) };
            let gloss = if zone == "nose" { b.face.get("nose", "gloss") } else { None };
            let pad_rough = match gloss {
                Some(g) => (1.0 - g).clamp(0.05, 1.0),
                None if zone == "nose" => ctx.look.as_ref().map(|l| l.nose_roughness).or(ctx.art.pad_rough).unwrap_or(0.5),
                None => pad_rough,
            };
            rgb = lerp3(rgb, dark, padw);
            rough = lerpf(rough, pad_rough, padw);
        }
        _ => {
            // Legacy anchor-based face details, for meshes without eye parts.
            if !ctx.eye_parts {
                for e in ctx.eyes.iter().filter(|e| e.node == node.id) {
                    let dn = length(sub3(p, e.pos)) / e.radius;
                    eye_ring = eye_ring.max(smooth(4.5, 1.5, dn));
                    let m = 1.0 - smooth(0.85, 1.0, dn);
                    if m > 0.0 {
                        let mut col = scale3(ctx.eye, 0.75);
                        col = lerp3(col, scale3(col, 0.45), smooth(0.7, 0.88, dn));
                        rgb = lerp3(rgb, col, m);
                        rough = lerpf(rough, 0.08, m);
                        eye_m = eye_m.max(m);
                    }
                }
            }
            if kind == StructureKind::Limb && zone.is_empty() {
                let w = smooth(0.78, 0.97, t) * (1.0 - covered);
                rgb = scale3(rgb, 1.0 - 0.28 * w);
            }

            // Surface treatment.
            let treat = if class == Class::Membrane || flat_zone { 0.0 } else { (1.0 - eye_m) * (1.0 - bare) };
            if treat > 0.0 {
                match ctx.surface {
                    SurfaceTreatment::Fur => {
                        // Designed fur breaks (short tapered strokes along the flow, in chevrons
                        // where the form turns), 3 % of value, never uniform noise.
                        let amp = 0.03 * ctx.art.paint_fur_breaks;
                        rgb = scale3(rgb, 1.0 + amp * ctx.coat * treat * fur_breaks(ctx, p, n));
                        if ctx.strands > 0.0 {
                            // Painterly strand groups in the base colour: stronger where the fur
                            // breaks the silhouette, weaker on the face.
                            let gain = if ctx.look.is_some() { 0.02 + 0.09 * sil } else { 0.012 + 0.07 * sil };
                            // Gentler on light colours (cream), where the strands would read as dirt.
                            let light = smooth(0.5, 0.85, luma(rgb));
                            let k = ctx.strands * gain * (1.0 - 0.65 * light);
                            rgb = scale3(rgb, 1.0 + k * treat * strand_groups(ctx, p, flow));
                        }
                    }
                    SurfaceTreatment::Scales => {
                        // Organised plates: darker gaps and a little per-plate tone in the albedo
                        // (6 to 8 % contrast); the dome of each plate is in the normal map.
                        let (border, _, vis, tone) = scale_field(ctx, p, n);
                        rgb = scale3(rgb, 1.0 + vis * treat * (-0.08 * border + 0.03 * tone));
                        rough -= 0.08 * vis * treat;
                    }
                    SurfaceTreatment::Skin => {
                        let m = 0.7 * value_noise(ctx.coat_seed ^ SALT_SKIN, scale3(p, 1.0 / 0.1))
                            + 0.3 * value_noise(ctx.coat_seed ^ SALT_SKIN ^ 0xFF, scale3(p, 1.0 / 0.03));
                        rgb = scale3(rgb, 1.0 + 0.06 * (m - 0.5) * treat);
                    }
                }
            }
        }
    }

    // Painted tertiary details (mouth line, nostrils, toe creases, ear canal, eyelid rim).
    if matches!(class, Class::Coat | Class::Cartilage | Class::Pad) {
        let ln = paint_lines(ctx, p, n, lid_zone);
        rgb = scale3(rgb, 1.0 - ln.dark);
        rgb = add3(rgb, scale3(sub3([1.0; 3], rgb), ln.light));
    }

    // 8. Development.
    if coat_like && ctx.greying > 0.0 {
        let muzzle = b.head_w(p) * smooth(0.2, 0.6, b.head_s(p));
        let w = sat(ctx.greying * (0.3 + 0.7 * muzzle.max(eye_ring)));
        let grey = lerpf(luma(rgb), 0.72, 0.35);
        rgb = lerp3(rgb, [grey, grey, grey], 0.85 * w * (1.0 - eye_m));
    }
    if ctx.sheen > 0.0 {
        let sh = ctx.sheen;
        let floor = if ctx.surface == SurfaceTreatment::Fur && coat_like { FUR_SHEEN_KEEP * coat_rough * (1.0 - nose_g) * (1.0 - covered) } else { 0.0 };
        rough = lerpf(rough, rough.min(0.35).max(floor), sh);
        let wet = scale3(rgb, 1.0 - 0.12 * sh);
        let l = luma(wet);
        rgb = add3([l; 3], scale3(sub3(wet, [l; 3]), 1.0 + 0.2 * sh));
    }

    // 9. Palette discipline.
    rgb = discipline(ctx, rgb);

    // 10. Marks (scars and cosmetics are deliberate and are not palette-limited).
    for m in ctx.marks.iter().filter(|m| m.node == node.id) {
        match m.kind {
            MarkKind::Band => {
                let dt = (t - m.t).abs() * m.chain_len;
                let w = (1.0 - smooth(0.5 * m.size, m.size, dt)) * m.strength;
                rgb = lerp3(rgb, m.color, w);
            }
            MarkKind::Scar => {
                let w = scar_w(m, p);
                if w > 0.0 {
                    let pink = lerp3(rgb, [0.88, 0.66, 0.64], 0.8);
                    let boost = (luma(rgb) + 0.06 - luma(pink)).max(0.0);
                    let scar = add3(pink, [boost; 3]);
                    rgb = lerp3(rgb, scar, w);
                    // Hairless skin is smoother than the matte coat.
                    rough = lerpf(rough, 0.75, w);
                }
            }
            MarkKind::Truncation | MarkKind::Disc => {
                let e = length(sub3(p, m.pos)) / m.size;
                let w = (1.0 - smooth(0.6, 1.0, e)) * m.strength;
                let col = if m.kind == MarkKind::Truncation { [0.93, 0.88, 0.78] } else { m.color };
                rgb = lerp3(rgb, col, w);
            }
        }
    }

    Texel {
        rgb: [sat(rgb[0]), sat(rgb[1]), sat(rgb[2])],
        roughness: clampf(rough, 0.05, 1.0),
        metallic: 0.0,
        normal: if flat_zone || !want_normal { [0.0, 0.0, 1.0] } else { detail_normal(ctx, class, node, p, n, flow, t, fur_k) },
    }
}
