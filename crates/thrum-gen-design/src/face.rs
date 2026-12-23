//! The face vocabulary (`ontogen.face/1`, docs/face-vocabulary.md): every named face part, its
//! parameters in head-relative units, which stage realizes each one, and the shared shape rules
//! (the eye outline) that more than one stage evaluates.
//!
//! Units (the one place they are defined; `thrum-gen-anatomy::library::face` converts them to and
//! from construction quantities): `hw` skull width, `hh` skull height, `hl` head length (occiput to
//! nose tip), `er` eyeball radius, `ml` muzzle length (stop to nose tip). Angles in degrees.
//!
//! Every parameter belongs to one part kind ([`FaceKind`]) and is realized by one stage:
//!
//! - [`Stage::Anatomy`]: the construction modules read it while they build the head, jaw, brows,
//!   eyes, lids and ears (masses, landmarks, part parameters, lofts). Bound as
//!   `Binding::Part { node: "head", part: "face.<key>", field: <name> }`.
//! - [`Stage::Mesh`]: the head cage (`head.v1`) and the loft builder read it from the anatomy
//!   graph's art map under `face.<key>.<name>` (written by the anatomy compile when the value is
//!   set by the archetype or a revision). Bound like anatomy parameters, since a revision has to
//!   recompile for the cage to see it.
//! - [`Stage::Material`]: painted features (iris, pupil, highlights, lid margins, lip line, eye
//!   ring, nose gloss, nostrils, face spots). Bound as `Binding::Surface { key: "face.<key>.<name>" }`
//!   so a revision reaches the material without recompiling the anatomy.
//!
//! A key the art map does not carry means "the stage's own behaviour" (the parameter's legacy
//! value): nothing changes for creatures whose archetype sets no face values. The anatomy graph's
//! `face` map records the resolved value of every parameter (set or legacy), which the design
//! declares and the face measures read.

use crate::ir::{Binding, FormLevel, RegionClass, Unit};
use crate::module::ParamSpec;
use crate::Band;
use std::collections::BTreeMap;

/// Schema id of the face vocabulary.
pub const FACE_SCHEMA: &str = "ontogen.face/1";

/// The stage that realizes a face parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Anatomy,
    Mesh,
    Material,
}

/// One face parameter.
#[derive(Clone, Copy, Debug)]
pub struct FaceParam {
    /// Part kind key ([`FaceKind::key`]).
    pub key: &'static str,
    pub name: &'static str,
    pub unit: Unit,
    pub range: (f32, f32),
    /// Schema default; for mesh and material parameters also the legacy value (what the stage
    /// does when the art map carries no key).
    pub default: f32,
    pub stage: Stage,
    /// Set per side (the art key carries `.left`/`.right`): a deliberate asymmetry.
    pub sided: bool,
    /// Recorded in the anatomy graph's resolved `face` map at its default when nothing sets it.
    /// The open-mouth parameters are not (they are recorded only when set), so creatures that
    /// set none of them compile to the same graph as before the parameters existed.
    pub recorded: bool,
    pub doc: &'static str,
}

/// One kind of face part.
#[derive(Clone, Copy, Debug)]
pub struct FaceKind {
    /// Key of the kind in art keys and archetype tables (`eye`, `lid.upper`, `ear.root`).
    pub key: &'static str,
    /// Part kind as [`crate::PartId::kind`] reads it (`eye`, `lid.upper`, `root`).
    pub kind: &'static str,
    /// Part id template; `{s}` is `.left` / `.right` for paired parts.
    pub path: &'static str,
    /// Construction module that declares and realizes it.
    pub module: &'static str,
    /// Structural parent (path template) and the region the part emerges from it at.
    pub parent: &'static str,
    pub region: &'static str,
    pub level: FormLevel,
    pub class: RegionClass,
}

impl FaceKind {
    pub fn paired(&self) -> bool {
        self.path.contains("{s}")
    }
    /// The part id on `side` (`""`, `"left"` or `"right"`).
    pub fn path_on(&self, side: &str) -> String {
        sided(self.path, side)
    }
    pub fn parent_on(&self, side: &str) -> String {
        sided(self.parent, side)
    }
    /// Parameters of the kind, in table order.
    pub fn params(&self) -> impl Iterator<Item = &'static FaceParam> {
        let key = self.key;
        PARAMS.iter().filter(move |p| p.key == key)
    }
}

fn sided(t: &str, side: &str) -> String {
    if side.is_empty() {
        t.replace("{s}", "")
    } else {
        t.replace("{s}", &format!(".{side}"))
    }
}

impl FaceParam {
    /// `face.<key>.<name>` (`face.<key>.<side>.<name>` for sided parameters).
    pub fn art_key(&self, side: &str) -> String {
        if self.sided && !side.is_empty() {
            format!("face.{}.{side}.{}", self.key, self.name)
        } else {
            format!("face.{}.{}", self.key, self.name)
        }
    }
    /// Key in the anatomy graph's resolved face map and in archetype tables: `<key>.<name>`
    /// (`<key>.<side>.<name>` for sided parameters).
    pub fn face_key(&self, side: &str) -> String {
        if self.sided && !side.is_empty() {
            format!("{}.{side}.{}", self.key, self.name)
        } else {
            format!("{}.{}", self.key, self.name)
        }
    }
    pub fn binding(&self, side: &str) -> Binding {
        match self.stage {
            Stage::Material => Binding::Surface { key: self.art_key(side) },
            _ => Binding::Part { node: "head".into(), part: format!("face.{}", self.key), field: self.name.into() },
        }
    }
    pub fn spec(&self) -> ParamSpec {
        let side = if self.sided { "left" } else { "" };
        ParamSpec { name: self.name.to_string(), unit: self.unit, range: Band(self.range.0, self.range.1), default: self.default, binding: self.binding(side) }
    }
}

/// The face parameter `<key>.<name>`.
pub fn param(key: &str, name: &str) -> Option<&'static FaceParam> {
    PARAMS.iter().find(|p| p.key == key && p.name == name)
}

/// The kind with key `key`.
pub fn kind(key: &str) -> Option<&'static FaceKind> {
    KINDS.iter().find(|k| k.key == key)
}

/// The parameter a face-map key (`eye.spacing`, `cheek.left.spot_size`) names, and its side.
pub fn parse_key(face_key: &str) -> Option<(&'static FaceParam, &'static str)> {
    for p in PARAMS {
        if face_key == p.face_key("") {
            return Some((p, ""));
        }
        if p.sided {
            for side in ["left", "right"] {
                if face_key == p.face_key(side) {
                    return Some((p, side));
                }
            }
        }
    }
    None
}

/// The art value `face.<key>.<name>` a stage reads, when the anatomy set one.
pub fn art_value(art: &BTreeMap<String, f32>, key: &str, name: &str) -> Option<f32> {
    art.get(&format!("face.{key}.{name}")).copied().filter(|v| v.is_finite())
}

/// The art value, or the parameter's legacy value.
pub fn art_or_default(art: &BTreeMap<String, f32>, key: &str, name: &str) -> f32 {
    art_value(art, key, name).or_else(|| param(key, name).map(|p| p.default)).unwrap_or(0.0)
}

// ------------------------------------------------------------------ the eye outline

/// The lid margin of one eye as the lid, canthus and eye parameters shape it, around the gaze:
/// for each loop angle `psi` (from the inner corner `0` toward the top `π/2`, the outer corner at
/// `π`), the polar angle `alpha` of the rim from the gaze and the angle the vertex is moved to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EyeShape {
    /// Rest polar angles of the upper and lower lid rims and of the corners (radians).
    pub alpha_up: f32,
    pub alpha_lo: f32,
    pub alpha_h: f32,
    pub arc_up: f32,
    pub arc_lo: f32,
    pub peak: f32,
    pub sag: f32,
    pub inner_height: f32,
    pub outer_height: f32,
    pub inner_sharp: f32,
    pub outer_sharp: f32,
    pub tear_duct: f32,
    /// How much further round the ball the outer and the inner corner reach (radians).
    pub outer_reach: f32,
    pub inner_reach: f32,
    pub tilt_deg: f32,
}

/// Legacy values of the outline parameters (the cage before the vocabulary).
pub const LEGACY_ARC: f32 = 0.7;
pub const LEGACY_PEAK: f32 = 0.5;
pub const LEGACY_SHARP: f32 = 0.3;

impl EyeShape {
    /// The outline of the art map's face values on rest rim angles `alpha_up`, `alpha_lo`,
    /// `alpha_h`.
    pub fn from_art(art: &BTreeMap<String, f32>, alpha_up: f32, alpha_lo: f32, alpha_h: f32) -> EyeShape {
        let v = |k: &str, n: &str| art_or_default(art, k, n);
        EyeShape {
            alpha_up,
            alpha_lo,
            alpha_h,
            arc_up: v("lid.upper", "arc"),
            arc_lo: v("lid.lower", "arc"),
            peak: v("lid.upper", "peak"),
            sag: v("lid.lower", "sag"),
            inner_height: v("canthus.inner", "height"),
            outer_height: v("canthus.outer", "height"),
            inner_sharp: v("canthus.inner", "sharpness"),
            outer_sharp: v("canthus.outer", "sharpness"),
            tear_duct: v("canthus.inner", "tear_duct"),
            outer_reach: v("canthus.outer", "reach"),
            inner_reach: v("canthus.inner", "reach"),
            tilt_deg: v("eye", "tilt"),
        }
    }

    fn legacy_shape(&self) -> bool {
        self.arc_up == LEGACY_ARC && self.arc_lo == LEGACY_ARC && self.inner_sharp == LEGACY_SHARP && self.outer_sharp == LEGACY_SHARP
    }

    /// True when the outline is the legacy almond.
    pub fn is_legacy(&self) -> bool {
        self.legacy_shape()
            && self.peak == LEGACY_PEAK
            && self.sag == 0.0
            && self.inner_height == 0.0
            && self.outer_height == 0.0
            && self.tear_duct == 0.0
            && self.outer_reach == 0.0
            && self.inner_reach == 0.0
            && self.tilt_deg == 0.0
    }

    /// The legacy aperture: polar angle of the rim at loop angle `psi`.
    pub fn legacy(&self, psi: f32) -> f32 {
        let s = psi.sin();
        let v = if s >= 0.0 { self.alpha_up } else { self.alpha_lo };
        self.alpha_h * psi.cos() * psi.cos() + v * s * s
    }

    /// `(alpha, psi)` of the rim vertex at loop angle `psi`.
    pub fn rim(&self, psi: f32) -> (f32, f32) {
        let a0 = self.legacy(psi);
        if self.is_legacy() {
            return (a0, psi);
        }
        use std::f32::consts::{FRAC_PI_2, PI};
        let s = psi.sin();
        // Where along the upper lid its arc is highest: the top is moved toward the inner (0) or
        // outer (1) corner by remapping the upper half's loop angles.
        let mut q = psi.rem_euclid(2.0 * PI);
        if s > 0.0 && self.peak != LEGACY_PEAK {
            let top = FRAC_PI_2 + (self.peak - LEGACY_PEAK).clamp(-0.45, 0.45) * PI * 0.8;
            q = if q <= top { q * FRAC_PI_2 / top } else { FRAC_PI_2 + (q - top) * FRAC_PI_2 / (PI - top) };
        }
        let mut a = if q == psi.rem_euclid(2.0 * PI) { a0 } else { self.legacy(q) };
        if !self.legacy_shape() {
            a *= superellipse(q, self.exponent(q, false)) / superellipse(q, self.exponent(q, true));
        }
        if s < 0.0 {
            a += self.sag * s * s;
        }
        // Corners and tilt in the disc around the gaze: u toward the inner corner, v up.
        let (mut u, mut v) = (a * psi.cos(), a * psi.sin());
        let wi = psi.cos().max(0.0).powi(4);
        let wo = (-psi.cos()).max(0.0).powi(4);
        v += self.inner_height * wi + self.outer_height * wo;
        u += self.tear_duct * psi.cos().max(0.0).powi(8);
        // The corners reach further round the ball (or back from it): the outer half of the opening
        // follows its corner, and the inner half its own (a corner moved alone turned away round the
        // ball and hardly showed).
        u -= self.outer_reach * (-psi.cos()).max(0.0).powi(2);
        u += self.inner_reach * psi.cos().max(0.0).powi(2);
        if self.tilt_deg != 0.0 {
            let t = self.tilt_deg.to_radians();
            // Outer corner (u < 0) up for a positive tilt.
            let (c, sn) = (t.cos(), t.sin());
            (u, v) = (u * c + v * sn, -u * sn + v * c);
        }
        ((u * u + v * v).sqrt(), v.atan2(u))
    }

    /// Superellipse exponent at loop angle `q`: the lid's own over the top (`arc`: round 2 ..
    /// straight 7), the corner's toward the corners (`sharpness`: round 2.6 .. pointed 1).
    fn exponent(&self, q: f32, legacy: bool) -> f32 {
        let s = q.sin();
        let arc = if legacy {
            LEGACY_ARC
        } else if s >= 0.0 {
            self.arc_up
        } else {
            self.arc_lo
        };
        let sharp = if legacy {
            LEGACY_SHARP
        } else if q.cos() >= 0.0 {
            self.inner_sharp
        } else {
            self.outer_sharp
        };
        let top = 2.0 + 5.0 * (1.0 - arc.clamp(0.0, 1.0));
        let corner = 2.6 - 1.6 * sharp.clamp(0.0, 1.0);
        corner + (top - corner) * s * s
    }
}

/// Radius of the unit superellipse of exponent `n` in direction `q`.
fn superellipse(q: f32, n: f32) -> f32 {
    (q.cos().abs().powf(n) + q.sin().abs().powf(n)).max(1e-9).powf(-1.0 / n)
}

// ------------------------------------------------------------------ the vocabulary

use FormLevel::{Primary, Secondary, Tertiary};
use RegionClass::{Appendage, Face, Head};
use Stage::{Anatomy as A, Material as P, Mesh as M};
use Unit::{Count, Degrees, Fraction, Metres, Ratio};

#[allow(clippy::too_many_arguments)]
const fn k(
    key: &'static str,
    kind: &'static str,
    path: &'static str,
    module: &'static str,
    parent: &'static str,
    region: &'static str,
    level: FormLevel,
    class: RegionClass,
) -> FaceKind {
    FaceKind { key, kind, path, module, parent, region, level, class }
}

/// Every face part kind the vocabulary names (docs/face-vocabulary.md sections 1-6).
pub const KINDS: &[FaceKind] = &[
    // 1. Cranium.
    k("skull", "skull", "head/skull", "cranium", "head", "cranium", Primary, Head),
    k("forehead", "forehead", "head/forehead", "cranium", "head/skull", "frontal", Secondary, Face),
    k("stop", "stop", "head/stop", "cranium", "head/skull", "stop", Secondary, Face),
    k("brow", "brow", "head/brow{s}", "cranium", "head/skull", "brow", Secondary, Face),
    k("temple", "temple", "head/temple{s}", "cranium", "head/skull", "temple", Tertiary, Face),
    // 2. Eyes.
    k("eye", "eye", "head/eye{s}", "eye_socket", "head/skull", "orbit", Secondary, Face),
    k("sclera", "sclera", "head/eye{s}/sclera", "eye_socket", "head/eye{s}", "ball", Tertiary, Face),
    k("iris", "iris", "head/eye{s}/iris", "eye_socket", "head/eye{s}", "ball", Tertiary, Face),
    k("pupil", "pupil", "head/eye{s}/pupil", "eye_socket", "head/eye{s}/iris", "iris", Tertiary, Face),
    k("highlight.primary", "highlight.primary", "head/eye{s}/highlight.primary", "eye_socket", "head/eye{s}/iris", "cornea", Tertiary, Face),
    k("highlight.secondary", "highlight.secondary", "head/eye{s}/highlight.secondary", "eye_socket", "head/eye{s}/iris", "cornea", Tertiary, Face),
    k("socket", "socket", "head/eye{s}/socket", "eye_socket", "head/eye{s}", "orbit", Secondary, Face),
    k("lid.upper", "lid.upper", "head/eye{s}/lid.upper", "eyelid", "head/eye{s}/socket", "rim", Tertiary, Face),
    k("lid.lower", "lid.lower", "head/eye{s}/lid.lower", "eyelid", "head/eye{s}/socket", "rim", Tertiary, Face),
    k("canthus.inner", "canthus.inner", "head/eye{s}/canthus.inner", "eye_socket", "head/eye{s}/socket", "corner", Tertiary, Face),
    k("canthus.outer", "canthus.outer", "head/eye{s}/canthus.outer", "eye_socket", "head/eye{s}/socket", "corner", Tertiary, Face),
    k("ring", "ring", "head/eye{s}/ring", "eye_socket", "head/eye{s}/socket", "fur", Tertiary, Face),
    // 3. Muzzle.
    k("muzzle", "muzzle", "head/muzzle", "muzzle", "head/skull", "face", Secondary, Face),
    k("bridge", "bridge", "head/muzzle/bridge", "muzzle", "head/muzzle", "dorsum", Secondary, Face),
    k("whisker_pad", "whisker_pad", "head/muzzle/whisker_pad{s}", "muzzle", "head/muzzle", "pad", Secondary, Face),
    k("nose", "nose", "head/nose", "muzzle", "head/muzzle", "muzzle_tip", Tertiary, Face),
    k("nostril", "nostril", "head/nose/nostril{s}", "muzzle", "head/nose", "pad", Tertiary, Face),
    k("philtrum", "philtrum", "head/nose/philtrum", "muzzle", "head/nose", "pad", Tertiary, Face),
    // 4. Mouth.
    k("mouth", "mouth", "head/mouth", "mouth", "head/muzzle", "lips", Tertiary, Face),
    k("mouth.line", "line", "head/mouth/line", "mouth", "head/mouth", "lips", Tertiary, Face),
    k("lip.upper", "lip.upper", "head/mouth/lip.upper", "mouth", "head/mouth", "lips", Tertiary, Face),
    k("lip.lower", "lip.lower", "head/mouth/lip.lower", "mouth", "head/mouth", "lips", Tertiary, Face),
    k("mouth.corner", "corner", "head/mouth/corner{s}", "mouth", "head/mouth", "commissure", Tertiary, Face),
    k("mouth.interior", "interior", "head/mouth/interior", "mouth", "head/mouth", "pocket", Tertiary, Face),
    k("tongue", "tongue", "head/mouth/tongue", "mouth", "head/mouth", "pocket", Tertiary, Face),
    k("teeth.upper", "tooth.upper", "head/mouth/tooth.upper", "mouth", "head/mouth", "pocket", Tertiary, Face),
    k("teeth.lower", "tooth.lower", "head/mouth/tooth.lower", "mouth", "head/mouth", "pocket", Tertiary, Face),
    k("chin", "chin", "head/chin", "mouth", "head/jaw", "chin", Secondary, Face),
    k("jaw", "jaw", "head/jaw", "mouth", "head/skull", "tmj", Secondary, Face),
    // 5. Cheeks and lower face.
    k("cheek", "cheek", "head/cheek{s}", "cheek", "head/skull", "cheek", Secondary, Face),
    k("ruff", "ruff", "head/cheek{s}/ruff", "cheek", "head/cheek{s}", "fur", Tertiary, Face),
    k("zygomatic", "zygomatic", "head/zygomatic{s}", "cheek", "head/skull", "arch", Secondary, Face),
    k("throat", "throat", "head/throat", "cheek", "head/skull", "throat", Secondary, Face),
    // 6. Ears (their module is the ear design's).
    k("ear", "ear", "head/ear{s}", "ear", "head/skull", "crown", Secondary, Appendage),
    k("ear.root", "root", "head/ear{s}/root", "ear", "head/ear{s}", "root", Secondary, Appendage),
    k("ear.base", "base", "head/ear{s}/base", "ear", "head/ear{s}", "base", Secondary, Appendage),
    k("ear.leather", "leather", "head/ear{s}/leather", "ear", "head/ear{s}", "leaf", Secondary, Appendage),
    k("ear.rim", "rim", "head/ear{s}/rim", "ear", "head/ear{s}/leather", "edge", Tertiary, Appendage),
    k("ear.tip", "tip", "head/ear{s}/tip", "ear", "head/ear{s}/leather", "tip", Tertiary, Appendage),
    k("ear.fur", "fur", "head/ear{s}/fur", "ear", "head/ear{s}/leather", "coat", Tertiary, Appendage),
];

const fn p(key: &'static str, name: &'static str, unit: Unit, range: (f32, f32), default: f32, stage: Stage, doc: &'static str) -> FaceParam {
    FaceParam { key, name, unit, range, default, stage, sided: false, recorded: true, doc }
}

/// A parameter recorded in the graph's resolved face map only when it is set.
const fn q(key: &'static str, name: &'static str, unit: Unit, range: (f32, f32), default: f32, stage: Stage, doc: &'static str) -> FaceParam {
    FaceParam { key, name, unit, range, default, stage, sided: false, recorded: false, doc }
}

const fn sided_p(key: &'static str, name: &'static str, range: (f32, f32), default: f32, doc: &'static str) -> FaceParam {
    FaceParam { key, name, unit: Ratio, range, default, stage: P, sided: true, recorded: true, doc }
}

/// Every face parameter (docs/face-vocabulary.md sections 1-7), by kind.
pub const PARAMS: &[FaceParam] = &[
    // ---------------------------------------------------------------- 1. cranium
    p("skull", "width", Metres, (0.01, 2.0), 0.2, A, "skull width hw (m): the unit of every width on the face"),
    p("skull", "height", Ratio, (0.5, 1.8), 1.0, A, "skull height / hw"),
    p("skull", "length", Ratio, (0.4, 1.8), 1.0, A, "cranium length (occiput to stop) / hw"),
    p("skull", "dome", Fraction, (0.0, 1.0), 0.6, A, "0 flat .. 1 spherical brain case"),
    // The head form's shape keys (docs/head-sculpt.md section 3): recorded only when set, so a head
    // that sets none of them is built exactly as before.
    q("skull", "neck_back", Ratio, (-0.6, 1.0), 0.2, M, "neck seat behind the cranium's centre / its back half-depth (face cage)"),
    q("skull", "neck_down", Ratio, (0.0, 1.2), 0.55, M, "neck seat below the cranium's centre / its lower half-height (face cage)"),
    p("skull", "crown_peak", Fraction, (0.0, 1.0), 0.45, A, "where the crown is highest: 0 occiput .. 1 brow"),
    p("skull", "occiput", Fraction, (0.0, 1.0), 0.5, A, "rear bulge of the skull"),
    p("skull", "temple_width", Ratio, (0.5, 1.2), 0.96, A, "width at the temples / hw"),
    p("skull", "parietal_flat", Fraction, (0.0, 1.0), 0.0, A, "flattening of the top between the ears"),
    p("forehead", "slope", Degrees, (-20.0, 60.0), 20.0, A, "front plane of the skull, degrees back from vertical"),
    p("forehead", "fullness", Fraction, (0.0, 1.0), 0.5, A, "bulge of the forehead"),
    p("forehead", "height", Ratio, (0.1, 1.2), 0.55, A, "brow line to crown / hh"),
    p("stop", "depth", Ratio, (-0.2, 0.6), 0.1, A, "step from the forehead down to the muzzle bridge / hh"),
    p("stop", "softness", Fraction, (0.0, 1.0), 0.5, A, "0 crisp .. 1 blended step"),
    p("brow", "prominence", Ratio, (0.0, 1.5), 0.4, A, "how far the brow ridge stands forward / er"),
    p("brow", "arch", Fraction, (0.0, 1.0), 0.5, A, "0 flat .. 1 arched brow"),
    p("brow", "inner_height", Ratio, (-1.0, 3.0), 1.15, A, "inner end above the eye centre / er"),
    p("brow", "outer_height", Ratio, (-1.0, 3.0), 1.15, A, "outer end above the eye centre / er"),
    p("brow", "thickness", Ratio, (0.05, 1.0), 0.3, A, "vertical thickness of the brow / er"),
    p("brow", "tilt", Degrees, (-40.0, 40.0), 0.0, A, "roll of the brow about its centre, + raises the outer end"),
    q("brow", "ridge", Fraction, (0.0, 1.0), 0.0, M, "a brow ridge volume over each eye on the face cage's form: 0 none .. 1 a heavy crest"),
    p("temple", "hollow", Fraction, (0.0, 1.0), 0.0, P, "painted hollow of the plane between eye, ear root and cheek"),
    // ---------------------------------------------------------------- 2. eyes
    p("eye", "diameter", Ratio, (0.05, 0.6), 0.2, A, "eyeball diameter / hw"),
    p("eye", "spacing", Ratio, (0.1, 1.2), 0.5, A, "eye centre to eye centre / hw"),
    p("eye", "height", Ratio, (-0.5, 1.0), 0.3, A, "eye centre above the muzzle root / hh"),
    p("eye", "forward", Fraction, (0.0, 1.0), 0.5, A, "0 side-facing .. 1 front-facing gaze"),
    p("eye", "depth", Ratio, (-0.5, 1.0), 0.2, A, "how far the ball sits inside the skull surface / er"),
    p("eye", "tilt", Degrees, (-30.0, 30.0), 0.0, M, "tilt of the eye opening, + outer corner up"),
    p("eye", "bulge", Ratio, (0.0, 0.5), 0.0, A, "protrusion of the cornea past the lid plane / er"),
    p("sclera", "visible", Fraction, (0.0, 1.0), 0.0, P, "share of the eyeball outside the iris painted as white sclera"),
    p("iris", "diameter", Fraction, (0.2, 0.98), 0.65, A, "iris diameter / eyeball diameter"),
    p("iris", "limbus_width", Fraction, (0.0, 0.5), 0.14, P, "dark limbal ring width / iris radius"),
    p("iris", "limbus_darkness", Fraction, (0.0, 1.0), 0.7, P, "darkening of the limbal ring"),
    p("iris", "pattern", Fraction, (0.0, 1.0), 0.2, P, "radial streak strength"),
    p("iris", "gradient", Fraction, (0.0, 1.0), 0.15, P, "top-dark to bottom-light shading"),
    p("pupil", "diameter", Fraction, (0.05, 0.95), 0.45, A, "pupil diameter / iris diameter"),
    p("pupil", "shape", Fraction, (0.0, 1.0), 0.0, A, "0 round .. 0.5 oval .. 1 vertical slit"),
    p("pupil", "offset_yaw", Degrees, (-30.0, 30.0), 0.0, A, "gaze offset of iris and pupil, + toward the nose"),
    p("pupil", "offset_pitch", Degrees, (-30.0, 30.0), 0.0, A, "gaze offset of iris and pupil, + up"),
    p("highlight.primary", "size", Fraction, (0.0, 0.8), 0.0, P, "catch-light radius / iris radius (0: none)"),
    p("highlight.primary", "clock", Ratio, (0.0, 12.0), 10.5, P, "clock position seen from the front, 12 at the top"),
    p("highlight.primary", "radius", Fraction, (0.0, 1.0), 0.5, P, "distance from the iris centre / iris radius"),
    p("highlight.primary", "sharpness", Fraction, (0.0, 1.0), 0.65, P, "0 soft .. 1 crisp edge"),
    p("highlight.secondary", "size", Fraction, (0.0, 0.8), 0.0, P, "catch-light radius / iris radius (0: none)"),
    p("highlight.secondary", "clock", Ratio, (0.0, 12.0), 4.6, P, "clock position seen from the front"),
    p("highlight.secondary", "radius", Fraction, (0.0, 1.0), 0.45, P, "distance from the iris centre / iris radius"),
    p("highlight.secondary", "sharpness", Fraction, (0.0, 1.0), 0.65, P, "0 soft .. 1 crisp edge"),
    p("socket", "rim", Ratio, (0.0, 1.0), 0.18, M, "nearest the orbit rim lies to the eyeball surface / er"),
    p("socket", "depth", Ratio, (0.2, 1.5), 0.75, M, "how far round the eyeball the socket wraps / er"),
    p("socket", "shadow", Fraction, (0.0, 1.0), 1.0, P, "painted warm darkening right around the eyeball"),
    p("lid.upper", "closure", Fraction, (0.0, 1.0), 0.33, A, "0 open .. 1 shut at rest"),
    p("lid.upper", "arc", Fraction, (0.0, 1.0), LEGACY_ARC, M, "0 straight .. 1 round lid margin"),
    p("lid.upper", "peak", Fraction, (0.0, 1.0), LEGACY_PEAK, M, "where the arc is highest: 0 inner .. 1 outer"),
    p("lid.upper", "thickness", Ratio, (0.01, 0.45), 0.06, M, "lid thickness at the margin (the lid's front off the ball) / er"),
    p("lid.upper", "crease_height", Ratio, (0.05, 1.0), 0.3, M, "width of the lid plane from the lid's front to the crease / er"),
    p("lid.upper", "crease_depth", Ratio, (0.0, 0.2), 0.0, M, "how far the crease sinks below the lid plane / er"),
    p("lid.upper", "overhang", Ratio, (0.0, 0.5), 0.0, M, "how far the upper lid fold stands over the eyeball / er"),
    p("lid.upper", "margin_darkness", Fraction, (0.0, 1.0), 0.8, P, "darkness of the lash line"),
    p("lid.lower", "closure", Fraction, (0.0, 1.0), 0.17, A, "0 open .. 1 shut at rest"),
    p("lid.lower", "arc", Fraction, (0.0, 1.0), LEGACY_ARC, M, "0 straight .. 1 round lid margin"),
    p("lid.lower", "sag", Ratio, (-0.3, 0.5), 0.0, M, "droop of the middle of the lower lid / er"),
    p("lid.lower", "thickness", Ratio, (0.01, 0.3), 0.06, M, "lid thickness at the margin / er"),
    p("lid.lower", "plane", Ratio, (0.05, 0.6), 0.18, M, "width of the lower lid's fold from its front into the cheek / er"),
    p("lid.lower", "margin_darkness", Fraction, (0.0, 1.0), 0.8, P, "darkness of the lower lid margin"),
    p("canthus.inner", "height", Ratio, (-0.6, 0.6), 0.0, M, "inner corner above the eye centre line / er"),
    p("canthus.inner", "sharpness", Fraction, (0.0, 1.0), LEGACY_SHARP, M, "0 round .. 1 pointed corner"),
    p("canthus.inner", "thickness", Ratio, (0.0, 0.3), 0.05, M, "lid thickness where the lids meet at the inner corner / er"),
    p(
        "canthus.inner",
        "reach",
        Ratio,
        (-0.4, 0.4),
        0.0,
        M,
        "how much further round the eyeball the inner corner reaches (negative: back towards the outer corner), radians",
    ),
    p("canthus.inner", "tear_duct", Ratio, (0.0, 0.5), 0.0, M, "notch of the inner corner toward the nose / er"),
    p("canthus.outer", "height", Ratio, (-0.6, 0.6), 0.0, M, "outer corner above the eye centre line / er"),
    p("canthus.outer", "sharpness", Fraction, (0.0, 1.0), LEGACY_SHARP, M, "0 round .. 1 pointed corner"),
    p("canthus.outer", "thickness", Ratio, (0.0, 0.3), 0.05, M, "lid thickness where the lids meet at the outer corner / er"),
    p("canthus.outer", "reach", Ratio, (-0.3, 0.6), 0.0, M, "how much further round the eyeball the outer corner reaches, radians"),
    p("ring", "width", Ratio, (0.0, 2.0), 1.0, P, "width of the fur ring around the eye / er"),
    p("ring", "colour", Ratio, (-1.0, 1.0), 0.0, P, "ring tone against the coat: -1 dark .. 0 none .. 1 light"),
    // ---------------------------------------------------------------- 3. muzzle
    p("muzzle", "length", Ratio, (0.05, 0.8), 0.35, A, "muzzle length (stop to nose tip) / head length"),
    p("muzzle", "width_root", Ratio, (0.1, 1.2), 0.55, A, "muzzle width at the stop / hw"),
    p("muzzle", "width_tip", Ratio, (0.1, 1.2), 0.4, A, "muzzle width at the tip / hw"),
    p("muzzle", "depth_root", Ratio, (0.1, 1.2), 0.5, A, "muzzle depth at the stop / hh"),
    p("muzzle", "depth_tip", Ratio, (0.1, 1.2), 0.35, A, "muzzle depth at the tip / hh"),
    p("muzzle", "bridge_profile", Ratio, (-1.0, 1.0), 0.0, A, "-1 dished .. 0 straight .. 1 roman bridge"),
    p("muzzle", "bridge_width", Ratio, (0.05, 0.8), 0.25, A, "width of the nasal bridge / muzzle width"),
    p("muzzle", "pitch", Degrees, (-40.0, 40.0), -5.0, A, "muzzle axis against the skull axis, + tip up"),
    p("muzzle", "roundness", Fraction, (0.0, 1.0), 0.5, A, "cross-section: 0 boxy .. 1 round"),
    p("muzzle", "root_drop", Ratio, (-0.3, 0.8), 0.0, A, "muzzle root below the skull axis / hh: a low muzzle hangs under the eyes"),
    p("muzzle", "set_back", Ratio, (-0.3, 0.6), 0.0, A, "muzzle root behind the front of the skull / hw: the muzzle starts under the face"),
    q("muzzle", "root_floor", Fraction, (0.0, 1.0), 0.0, M, "where the face cage's muzzle root loop crosses under the jaw: 0 under the chin .. 1 under the mouth corner (a long jaw)"),
    q("muzzle", "flesh", Ratio, (0.5, 1.3), 0.8, M, "the form's visible muzzle half-width / the muzzle section's (face cage)"),
    p("bridge", "flatness", Fraction, (0.0, 1.0), 0.2, A, "flatness of the top plane of the muzzle"),
    p("whisker_pad", "fullness", Ratio, (0.0, 0.8), 0.18, A, "bulge of the upper-lip cushion / muzzle width"),
    p("whisker_pad", "height", Ratio, (-1.0, 1.0), -0.15, A, "cushion centre above the muzzle axis / muzzle half-depth"),
    p("whisker_pad", "forward", Fraction, (0.0, 1.0), 0.72, A, "cushion centre along the muzzle: 0 stop .. 1 tip"),
    q("whisker_pad", "mass", Fraction, (0.0, 1.0), 1.0, M, "size of the whisker pads' volumes on the face cage's form: 0 none .. 1 as the fullness sets"),
    p("nose", "width", Ratio, (0.2, 2.0), 1.0, A, "nose pad width / muzzle tip width"),
    p("nose", "height", Ratio, (0.2, 2.0), 0.7, A, "nose pad height / muzzle tip depth"),
    p("nose", "depth", Ratio, (0.02, 0.8), 0.15, A, "forward extent of the pad / ml"),
    p("nose", "protrusion", Ratio, (-0.2, 0.6), 0.1, A, "how far the pad stands proud of the muzzle / ml"),
    p("nose", "tilt", Degrees, (-45.0, 45.0), 0.0, A, "pad tipped up (+) or down"),
    p("nose", "shape", Fraction, (0.0, 1.0), 0.0, M, "pad outline: 0 oval .. 1 heart / triangle"),
    p("nose", "top_notch", Fraction, (0.0, 1.0), 0.0, M, "notch in the top edge of the pad"),
    p("nose", "roundness", Fraction, (0.0, 1.0), 0.5, M, "how domed the pad's face is"),
    p("nose", "gloss", Fraction, (0.0, 1.0), 0.5, P, "wet shine of the pad (1 - roughness)"),
    q("nose", "pad", Fraction, (0.0, 1.0), 1.0, M, "the nose pad: 1 a proud pad on the muzzle's front .. 0 none, flush skin on top of the snout's tip with slit nostrils"),
    p("nostril", "size", Ratio, (0.0, 0.6), 0.2, P, "nostril size / pad width"),
    p("nostril", "spacing", Ratio, (0.0, 1.2), 0.4, A, "nostril centre to centre / pad width"),
    p("nostril", "angle", Degrees, (-80.0, 80.0), 0.0, P, "comma tilt of the nostril, + outer end up"),
    p("nostril", "depth", Fraction, (0.0, 1.0), 0.75, P, "painted depth (darkness) of the nostril"),
    p("nostril", "slit", Ratio, (0.0, 0.6), 0.0, P, "lateral slit running out of the nostril / pad width"),
    p("philtrum", "depth", Fraction, (0.0, 1.0), 0.0, P, "painted depth of the groove from the pad to the lip"),
    p("philtrum", "width", Ratio, (0.01, 0.5), 0.08, P, "groove width / pad width"),
    p("philtrum", "length", Ratio, (0.0, 0.5), 0.1, A, "pad bottom to lip line / ml"),
    // ---------------------------------------------------------------- 4. mouth
    p("mouth.line", "width", Ratio, (0.1, 1.2), 0.5, A, "mouth corner to corner / hw"),
    p("mouth.line", "curve", Ratio, (-1.0, 1.0), 0.0, M, "rest curve: -1 frown .. 0 straight .. 1 smile"),
    p("mouth.line", "corner_lift", Ratio, (-0.3, 0.4), 0.0, A, "corners above the front of the lip line / hh"),
    p("mouth.line", "corner_depth", Ratio, (0.0, 0.6), 0.0, P, "painted dimple at the corner: its radius / er (0: none)"),
    p("mouth.line", "front_drop", Fraction, (0.0, 1.0), 0.0, M, "the 'w' under the nose: dip of the line either side of the philtrum"),
    p("mouth.line", "thickness", Ratio, (0.002, 0.05), 0.012, P, "drawn line width / hl"),
    p("mouth.line", "darkness", Fraction, (0.0, 1.0), 0.7, P, "darkness of the drawn line"),
    p("lip.upper", "fullness", Ratio, (0.05, 1.0), 0.32, A, "upper lip roll / muzzle half-width"),
    p("lip.upper", "overhang", Ratio, (-0.05, 0.2), 0.0, M, "upper lip hanging over the lower / hh"),
    p("lip.upper", "flew_length", Ratio, (0.1, 1.0), 0.4, A, "length of the flews / muzzle length"),
    p("lip.lower", "fullness", Fraction, (0.0, 1.0), 0.0, M, "outward roll of the lower lip: 0 none .. 1 full"),
    p("lip.lower", "visible", Fraction, (0.0, 1.0), 0.0, M, "0 hidden .. 1 the lower lip shows below the upper"),
    p("mouth.corner", "position", Fraction, (0.0, 0.9), 0.08, A, "corner along the muzzle: 0 stop .. 1 tip"),
    p("mouth.corner", "tuck", Ratio, (0.0, 1.0), 0.0, A, "how far the corner sinks back under the cheek / er"),
    q("mouth.corner", "reach", Ratio, (0.1, 1.8), 0.4, M, "how far back the corner may sit: share of the way from the lip front to the muzzle root (beyond 1: behind it, under and behind the eye); when set, the corner is primary"),
    p("mouth.interior", "depth", Fraction, (0.1, 0.9), 0.35, M, "depth of the mouth pocket (share of the way to the muzzle axis)"),
    // The open mouth (docs/head-sculpt.md, "The open mouth"): recorded only when set.
    q("mouth", "gape", Degrees, (0.0, 60.0), 0.0, M, "rest gape: the lower jaw turned open about the jaw hinge at rest"),
    q(
        "mouth.interior",
        "height",
        Fraction,
        (0.1, 1.0),
        0.55,
        M,
        "open-mouth cavity: share of the room above and below the lip line it takes",
    ),
    q("tongue", "length", Fraction, (0.0, 1.0), 0.0, M, "tongue length / cavity depth (lip front to throat); 0: no tongue"),
    q("tongue", "width", Fraction, (0.1, 1.0), 0.6, M, "tongue width / mouth width (corner to corner)"),
    q("tongue", "thickness", Ratio, (0.1, 1.0), 0.3, M, "tongue thickness / tongue width"),
    q("tongue", "tip_round", Fraction, (0.0, 1.0), 0.7, M, "0 a blunt square tip .. 1 a round tip"),
    q("tongue", "groove", Fraction, (0.0, 1.0), 0.3, M, "depth of the central groove / tongue thickness"),
    q("tongue", "lift", Degrees, (-20.0, 45.0), 0.0, M, "rest curl: the front half lifted (+) off the mouth floor"),
    q("tongue", "loll", Fraction, (0.0, 0.5), 0.0, M, "at the rest gape the tip slides out past the lower lip by this share of its length"),
    q("teeth.upper", "count", Count, (0.0, 16.0), 0.0, M, "teeth per side on the upper jaw (0: none)"),
    q("teeth.upper", "length", Ratio, (0.005, 0.3), 0.05, M, "length of the largest tooth / hw"),
    q("teeth.upper", "width", Ratio, (0.1, 1.5), 0.5, M, "base width / length"),
    q("teeth.upper", "spacing", Ratio, (0.0, 0.3), 0.0, M, "tooth pitch along the jaw line / hw (0: spread evenly from start to end)"),
    q("teeth.upper", "curve", Degrees, (-60.0, 60.0), 0.0, M, "teeth curved back toward the throat (+) over their length"),
    q("teeth.upper", "taper", Ratio, (0.3, 3.0), 1.0, M, "cone taper exponent: 1 straight cone, above 1 a thinner point"),
    q("teeth.upper", "profile", Ratio, (0.1, 3.0), 1.0, M, "size of the last tooth (toward the corner) / size of the first"),
    q("teeth.upper", "start", Fraction, (0.0, 1.0), 0.05, M, "first tooth along the jaw line: 0 front midline .. 1 mouth corner"),
    q("teeth.upper", "end", Fraction, (0.0, 1.0), 0.8, M, "last tooth along the jaw line"),
    q("teeth.upper", "outside", Fraction, (0.0, 1.0), 0.0, M, "0 rooted inside the lips, at most the closed cavity's height long .. 1 rooted at the lip margin, full length, overlapping the opposite jaw's outside when closed"),
    q("teeth.lower", "count", Count, (0.0, 16.0), 0.0, M, "teeth per side on the lower jaw (0: none)"),
    q("teeth.lower", "length", Ratio, (0.005, 0.3), 0.05, M, "length of the largest tooth / hw"),
    q("teeth.lower", "width", Ratio, (0.1, 1.5), 0.5, M, "base width / length"),
    q("teeth.lower", "spacing", Ratio, (0.0, 0.3), 0.0, M, "tooth pitch along the jaw line / hw (0: spread evenly from start to end)"),
    q("teeth.lower", "curve", Degrees, (-60.0, 60.0), 0.0, M, "teeth curved back toward the throat (+) over their length"),
    q("teeth.lower", "taper", Ratio, (0.3, 3.0), 1.0, M, "cone taper exponent: 1 straight cone, above 1 a thinner point"),
    q("teeth.lower", "profile", Ratio, (0.1, 3.0), 1.0, M, "size of the last tooth (toward the corner) / size of the first"),
    q("teeth.lower", "start", Fraction, (0.0, 1.0), 0.1, M, "first tooth along the jaw line: 0 front midline .. 1 mouth corner"),
    q("teeth.lower", "end", Fraction, (0.0, 1.0), 0.8, M, "last tooth along the jaw line"),
    q("teeth.lower", "outside", Fraction, (0.0, 1.0), 0.0, M, "0 rooted inside the lips, at most the closed cavity's height long .. 1 rooted at the lip margin, full length, overlapping the opposite jaw's outside when closed"),
    p("chin", "prominence", Ratio, (0.02, 0.6), 0.15, A, "chin depth below the lower lip / hh"),
    p("chin", "width", Ratio, (0.1, 1.5), 0.6, A, "chin width / muzzle width"),
    p("chin", "recede", Degrees, (-30.0, 45.0), 0.0, A, "chin set back (+) or forward"),
    p("jaw", "width", Ratio, (0.1, 1.2), 0.5, A, "jaw width at the angle / hw"),
    p("jaw", "depth", Ratio, (0.05, 1.0), 0.3, A, "jaw depth / hh"),
    p("jaw", "angle", Degrees, (-30.0, 30.0), 0.0, A, "jaw corner dropped (+) or raised"),
    p("jaw", "line_softness", Fraction, (0.0, 1.0), 0.5, A, "0 crisp .. 1 soft jaw line"),
    q("jaw", "open_max", Degrees, (10.0, 90.0), 35.0, A, "widest opening of the jaw hinge (the jaw bone's joint limit)"),
    q("jaw", "angle_ahead", Ratio, (-5.0, 2.0), 0.6, M, "the jaw's angle (the hinge end of the lower jaw) ahead of the eye centre / er; negative: behind the eye"),
    q("jaw", "angle_drop", Ratio, (0.0, 3.0), 0.5, M, "the jaw's angle below the cheek's centre / the cheek's lower half-height"),
    q("jaw", "ramus", Ratio, (0.3, 3.0), 1.0, M, "the lower jaw's depth at its back (the ramus) / 0.9 of its depth at the chin"),
    q("jaw", "back_width", Ratio, (0.3, 1.5), 0.6, M, "the lower jaw's half-width at its back / the mouth corner's"),
    // ---------------------------------------------------------------- 5. cheeks and lower face
    p("cheek", "fullness", Ratio, (0.0, 1.0), 0.25, A, "lateral diameter of the cheek mass / hw"),
    p("cheek", "height", Ratio, (-1.0, 0.5), -0.3, A, "cheek centre above the eye centre / hh"),
    p("cheek", "forward", Ratio, (-0.6, 0.6), 0.0, A, "cheek centre ahead of the eye centre / hw"),
    p("cheek", "width", Ratio, (0.05, 0.8), 0.25, A, "fore-aft extent of the cheek / hw"),
    p("cheek", "softness", Fraction, (0.0, 1.0), 0.5, A, "how softly the cheek blends into the face"),
    q("cheek", "mass", Fraction, (0.0, 1.0), 1.0, M, "size of the cheeks' volumes (with their run into the whisker pads) on the face cage's form: 0 none"),
    p("ruff", "length", Ratio, (0.0, 0.6), 0.1, A, "cheek fur tuft length / hw"),
    p("ruff", "lobes", Count, (0.0, 9.0), 3.0, A, "tufts on each cheek"),
    p("ruff", "direction", Degrees, (-80.0, 80.0), 22.0, A, "sweep of the tufts below horizontal-back"),
    p("zygomatic", "prominence", Ratio, (0.0, 1.0), 0.35, A, "cheekbone arch under the eye / er"),
    p("throat", "fullness", Ratio, (0.05, 1.0), 0.35, A, "under-jaw fullness / hh"),
    p("throat", "dewlap", Fraction, (0.0, 1.0), 0.0, A, "loose skin hanging under the throat"),
    // ---------------------------------------------------------------- 6. ears
    p("ear", "length", Ratio, (0.1, 4.0), 1.0, A, "ear length / hh"),
    p("ear", "width", Ratio, (0.1, 1.5), 0.5, A, "widest width / ear length"),
    p("ear", "thickness", Ratio, (0.02, 0.8), 0.2, A, "leather thickness / ear width"),
    p("ear.root", "angle", Degrees, (0.0, 120.0), 55.0, A, "root around the skull seen from the front, degrees from the crown"),
    p("ear.root", "forward", Fraction, (0.0, 1.0), 0.05, A, "root along the cranium: 0 occiput .. 1 brow"),
    p("ear.root", "width", Ratio, (0.1, 1.5), 0.34, A, "root width / ear width"),
    p("ear.root", "fold_angle", Degrees, (-30.0, 90.0), 39.0, A, "elevation of the base fold above horizontal"),
    p("ear.root", "fold_radius", Ratio, (0.0, 0.5), 0.0, A, "radius of the fold where the flap turns down / ear length: 0 a crisp corner"),
    p("ear.base", "lift", Ratio, (0.02, 0.5), 0.2, A, "how far the base stands off the skull before the fold / length"),
    p("ear.base", "burr", Fraction, (0.0, 1.0), 0.5, A, "fullness of the bulge at the base"),
    p("ear.base", "arch", Ratio, (0.0, 1.0), 0.0, A, "how far the leather arches down either side of the fold / ear width: the top's oval"),
    p("ear.leather", "hang", Degrees, (-10.0, 60.0), 14.0, A, "hang of the flap from vertical, + outward"),
    p("ear.leather", "swing", Degrees, (-40.0, 40.0), -7.0, A, "hang swung forward (+) or back"),
    p("ear.leather", "facing", Degrees, (-30.0, 90.0), 31.0, A, "the flap's broad face turned from forward (0) toward outward (90)"),
    p("ear.leather", "cup", Fraction, (0.0, 1.0), 0.16, A, "concavity of the flap toward the head"),
    p("ear.leather", "curl", Ratio, (-1.0, 1.0), 0.0, A, "roll of the flap's edges: -1 in .. 1 out"),
    p(
        "ear.leather",
        "fullness",
        Fraction,
        (0.0, 1.0),
        0.0,
        A,
        "section across the flap: 0 a lens thinning steadily to the rim .. 1 a full pillow",
    ),
    p(
        "ear.leather",
        "taper",
        Ratio,
        (0.1, 1.0),
        0.74,
        A,
        "width three quarters of the way from the widest point to the tip / widest width",
    ),
    p("ear.leather", "widest_at", Fraction, (0.2, 0.9), 0.58, A, "where the flap is widest: 0 root .. 1 tip"),
    p("ear.rim", "roundness", Fraction, (0.0, 1.0), 0.5, A, "0 thin .. 1 round, thick edge"),
    p("ear.tip", "shape", Fraction, (0.0, 1.0), 0.0, A, "0 round .. 1 pointed tip"),
    p("ear.tip", "curl", Degrees, (-60.0, 60.0), 0.0, A, "tip curled out (+) or in"),
    p("ear.fur", "length", Ratio, (0.0, 0.6), 0.0, P, "ear fur length / ear width (0: the coat's own)"),
    p("ear.fur", "feathering", Fraction, (0.0, 1.0), 0.0, P, "longer fringe toward the bottom edge"),
    // ---------------------------------------------------------------- 7. face markings
    p("forehead", "spot_size", Ratio, (0.0, 0.6), 0.0, P, "forehead spot radius / hw (0: the scheme's own)"),
    p("forehead", "spot_side", Ratio, (-1.0, 1.0), 0.0, P, "forehead spot over the right (-1) .. centre .. left (1) eye"),
    p("forehead", "spot_height", Ratio, (0.0, 1.0), 0.35, P, "forehead spot above the eye line / hh"),
    sided_p("brow", "spot_size", (0.0, 0.4), 0.0, "brow pip radius / hw (0: none)"),
    sided_p("brow", "spot_offset", (-1.0, 1.0), 0.0, "brow pip along the brow: -1 inner .. 1 outer"),
    sided_p("cheek", "spot_size", (0.0, 0.6), 0.0, "cheek spot radius / hw (0: the scheme's own)"),
    sided_p("cheek", "spot_height", (-1.0, 0.5), -0.3, "cheek spot centre above the eye centre / hh"),
    p("muzzle", "patch_reach", Fraction, (0.0, 1.0), 0.0, P, "light muzzle patch up the bridge: 0 none .. 1 to the stop"),
    p("muzzle", "patch_cheek_reach", Fraction, (0.0, 1.0), 0.0, P, "light muzzle patch back over the cheeks"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_parameter_names_a_kind_and_has_a_valid_default() {
        for q in PARAMS {
            assert!(kind(q.key).is_some(), "{}.{} has no kind", q.key, q.name);
            assert!(q.range.0 < q.range.1 && (q.range.0..=q.range.1).contains(&q.default), "{}.{}", q.key, q.name);
        }
        let mut seen = std::collections::BTreeSet::new();
        for q in PARAMS {
            assert!(seen.insert((q.key, q.name)), "{}.{} twice", q.key, q.name);
        }
    }

    #[test]
    fn the_legacy_outline_is_untouched_and_a_tilt_raises_the_outer_corner() {
        let mut e = EyeShape::from_art(&BTreeMap::new(), 0.67, 0.75, 1.1);
        assert!(e.is_legacy());
        assert_eq!(e.rim(0.3), (e.legacy(0.3), 0.3));
        e.tilt_deg = 10.0;
        let (a, q) = e.rim(std::f32::consts::PI);
        assert!((a * q.sin()) > 0.0, "the outer corner rises");
    }
}
