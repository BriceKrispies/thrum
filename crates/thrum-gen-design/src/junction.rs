//! Regions and junctions of the head form (docs/sculptural-anatomy.md, sections 2 to 4).
//!
//! A **region** is one signed-distance term of the head form with an id, a scale and a side
//! (sided regions are evaluated at the point mirrored onto the left). A **junction** is a named,
//! typed record joining two operands (regions or earlier junctions) by one of the operators of
//! section 2.2, with a declared width, transition profile, signed valley, continuity, strength and
//! scale. The head form is the last junction of its table, evaluated in table order: the table is
//! the composition, there is no other nesting.
//!
//! An operand that is absent (a region switched off by data, such as a head without whisker pads,
//! or masked out by a query that reads part of the form) passes the other operand through, so one
//! table serves every head and every partial query ([`Composition::eval`] with a mask).
//!
//! The default table ([`default_table`]) reproduces the head form as it was before junctions were
//! named, bit for bit (the polynomial smooth minimum of `head_form.rs` is the `quadratic` profile).

use crate::head_form::{Egg, Orbit, Snout};
use glam::Vec3;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// The geometric operator of a junction (docs/sculptural-anatomy.md, section 2.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    /// `a` and `b` meet in a smooth union of the junction's width and profile.
    Blend,
    /// `a` grows out of `b`: a blend whose width may decay along `a`'s axis from its root
    /// (`reach`, a share of `a`'s length; unset keeps the width constant).
    Emerge,
    /// `b` is a cavity cut into `a` (`smax(a, -b)`).
    Recess,
    /// `b` is the clearance in front of an enclosed object: what of `a` stands there is cut down
    /// to it.
    Enclose,
    /// `b` follows `a`: its shape is measured on `a`'s surface (an anchor, a join) and the junction's
    /// fields parametrise it in the sector of `b`'s object the junction is `about`; the composition
    /// passes `a` through and exports the junction's band where `b` meets `a` (docs/sculptural-
    /// anatomy.md 2.2; the ocular unit's dome round the eye, section 5).
    Follow,
}

impl Op {
    pub fn name(self) -> &'static str {
        match self {
            Op::Blend => "blend",
            Op::Emerge => "emerge",
            Op::Recess => "recess",
            Op::Enclose => "enclose",
            Op::Follow => "follow",
        }
    }
    /// True when `b` is cut out of `a` rather than joined to it.
    pub fn cuts(self) -> bool {
        matches!(self, Op::Recess | Op::Enclose)
    }
}

/// How a junction's band rolls from one operand into the other.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Profile {
    /// The polynomial smooth minimum: `min − w h²/4`, `h = (w − |a − b|)₊ / w`.
    #[default]
    Quadratic,
    /// `min − w h³/6`: a tighter corner for the same width.
    Cubic,
    /// A circular fillet of radius `w` between the two surfaces.
    Circular,
}

impl Profile {
    pub fn name(self) -> &'static str {
        match self {
            Profile::Quadratic => "quadratic",
            Profile::Cubic => "cubic",
            Profile::Circular => "circular",
        }
    }
    /// The profile named `s` (`quadratic`, `cubic`, `circular`).
    pub fn parse(s: &str) -> Option<Profile> {
        match s {
            "quadratic" => Some(Profile::Quadratic),
            "cubic" => Some(Profile::Cubic),
            "circular" => Some(Profile::Circular),
            _ => None,
        }
    }
    /// The profile's index (0, 1, 2), for a numeric field.
    pub fn index(self) -> u8 {
        match self {
            Profile::Quadratic => 0,
            Profile::Cubic => 1,
            Profile::Circular => 2,
        }
    }
    pub fn from_index(i: u8) -> Option<Profile> {
        [Profile::Quadratic, Profile::Cubic, Profile::Circular].get(i as usize).copied()
    }
}

/// What the surface does across a junction's seam (docs/sculptural-anatomy.md, section 4).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Continuity {
    /// Tangent across the band: its largest dihedral at most `max_deg`.
    Smooth { max_deg: f32 },
    /// A declared crease along the seam: dihedral at least `min_deg`.
    Crease { min_deg: f32 },
    /// A crease with a roll of height `roll` (in the junction's unit) on one side.
    Lip { min_deg: f32, roll: f32 },
}

impl Default for Continuity {
    fn default() -> Self {
        Continuity::Smooth { max_deg: 15.0 }
    }
}

impl Continuity {
    pub fn name(self) -> &'static str {
        match self {
            Continuity::Smooth { .. } => "smooth",
            Continuity::Crease { .. } => "crease",
            Continuity::Lip { .. } => "lip",
        }
    }
    /// The continuity's index (0 smooth, 1 crease, 2 lip), for a numeric field.
    pub fn index(self) -> u8 {
        match self {
            Continuity::Smooth { .. } => 0,
            Continuity::Crease { .. } => 1,
            Continuity::Lip { .. } => 2,
        }
    }
    /// The continuity of kind `i` keeping this one's angle (and roll) where it has them.
    pub fn with_index(self, i: u8) -> Option<Continuity> {
        let (deg, roll) = match self {
            Continuity::Smooth { max_deg } => (max_deg, 0.0),
            Continuity::Crease { min_deg } => (min_deg, 0.0),
            Continuity::Lip { min_deg, roll } => (min_deg, roll),
        };
        match (self.index(), i) {
            (a, b) if a == b => Some(self),
            (_, 0) => Some(Continuity::Smooth { max_deg: 15.0 }),
            (0, 1) => Some(Continuity::Crease { min_deg: 25.0 }),
            (_, 1) => Some(Continuity::Crease { min_deg: deg }),
            (0, 2) => Some(Continuity::Lip { min_deg: 40.0, roll: 0.0 }),
            (_, 2) => Some(Continuity::Lip { min_deg: deg, roll }),
            _ => None,
        }
    }
    /// The bound angle: the largest smooth dihedral, or the least crease dihedral.
    pub fn degrees(self) -> f32 {
        match self {
            Continuity::Smooth { max_deg } => max_deg,
            Continuity::Crease { min_deg } | Continuity::Lip { min_deg, .. } => min_deg,
        }
    }
    pub fn with_degrees(self, d: f32) -> Continuity {
        match self {
            Continuity::Smooth { .. } => Continuity::Smooth { max_deg: d },
            Continuity::Crease { .. } => Continuity::Crease { min_deg: d },
            Continuity::Lip { roll, .. } => Continuity::Lip { min_deg: d, roll },
        }
    }
}

/// The scale of a region or junction (docs/sculptural-anatomy.md, section 3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scale {
    Primary,
    #[default]
    Secondary,
    Tertiary,
}

impl Scale {
    pub fn name(self) -> &'static str {
        match self {
            Scale::Primary => "primary",
            Scale::Secondary => "secondary",
            Scale::Tertiary => "tertiary",
        }
    }
    pub fn parse(s: &str) -> Option<Scale> {
        match s {
            "primary" => Some(Scale::Primary),
            "secondary" => Some(Scale::Secondary),
            "tertiary" => Some(Scale::Tertiary),
            _ => None,
        }
    }
}

/// The unit a junction's width (and valley, roll) is written in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unit {
    /// Face units (`FACE_UNIT` head widths).
    Fu,
    /// Eyeball radii.
    Re,
}

/// One junction record: the data of docs/sculptural-anatomy.md section 2.3.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JunctionSpec {
    /// The junction's name (`<a>.<b>`, the regions it joins).
    pub id: String,
    pub op: Op,
    /// Operands: region ids or ids of earlier junctions. For `emerge` `a` grows out of `b`; for
    /// `recess` and `enclose` `b` is cut out of `a`.
    pub a: String,
    pub b: String,
    /// Band width, in `unit`.
    pub width: f32,
    pub unit: Unit,
    #[serde(default)]
    pub profile: Profile,
    /// Signed valley at the seam, in `unit` (positive sinks a fold line between the masses,
    /// negative fills).
    #[serde(default)]
    pub valley: f32,
    /// For `emerge`: how far along `a` (share of its length from its root) the band reaches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reach: Option<f32>,
    #[serde(default)]
    pub continuity: Continuity,
    /// How much of the junction's effect applies (1 the declared junction; 0 a hard union).
    #[serde(default = "one")]
    pub strength: f32,
    #[serde(default)]
    pub scale: Scale,
    /// For a junction round an object (the dome round the eye): the meridian its sector is centred
    /// on, degrees round the object's axis (0 towards the nose, 90 up); the sector falls off as
    /// `cos²` of the angle from it, so four sectors a quarter turn apart share the round.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<f32>,
}

fn one() -> f32 {
    1.0
}

impl JunctionSpec {
    fn new(id: &str, op: Op, a: &str, b: &str, width: f32, unit: Unit, scale: Scale) -> JunctionSpec {
        JunctionSpec {
            id: id.into(),
            op,
            a: a.into(),
            b: b.into(),
            width,
            unit,
            profile: Profile::Quadratic,
            valley: 0.0,
            reach: None,
            continuity: Continuity::default(),
            strength: 1.0,
            scale,
            about: None,
        }
    }

    /// The numeric fields an agent edits (`set_relation`), with their values: `width`, `valley`,
    /// `strength`, `reach` (0 when unset), `profile` (0 quadratic, 1 cubic, 2 circular),
    /// `continuity` (0 smooth, 1 crease, 2 lip) and `continuity_deg` (its bound angle).
    pub fn numeric_fields(&self) -> Vec<(&'static str, f32)> {
        vec![
            ("width", self.width),
            ("valley", self.valley),
            ("strength", self.strength),
            ("reach", self.reach.unwrap_or(0.0)),
            ("profile", self.profile.index() as f32),
            ("continuity", self.continuity.index() as f32),
            ("continuity_deg", self.continuity.degrees()),
        ]
    }

    /// Sets one numeric field; an error names the field and why.
    pub fn set_field(&mut self, field: &str, value: f32) -> Result<(), String> {
        if !value.is_finite() {
            return Err(format!("junction {}: `{field}` must be finite", self.id));
        }
        let index = |v: f32| -> Result<u8, String> {
            if v.fract() == 0.0 && (0.0..=2.0).contains(&v) {
                Ok(v as u8)
            } else {
                Err(format!("junction {}: `{field}` takes 0, 1 or 2", self.id))
            }
        };
        match field {
            "width" if value >= 0.0 => self.width = value,
            "width" => return Err(format!("junction {}: `width` must be at least 0", self.id)),
            "valley" => self.valley = value,
            "strength" if (0.0..=1.0).contains(&value) => self.strength = value,
            "strength" => return Err(format!("junction {}: `strength` lies in 0..1", self.id)),
            "reach" if value > 0.0 => self.reach = Some(value),
            "reach" if value == 0.0 => self.reach = None,
            "reach" => return Err(format!("junction {}: `reach` must be at least 0 (0 unsets it)", self.id)),
            "profile" => self.profile = Profile::from_index(index(value)?).expect("0..=2"),
            "continuity" => self.continuity = self.continuity.with_index(index(value)?).expect("0..=2"),
            "continuity_deg" if (0.0..=180.0).contains(&value) => self.continuity = self.continuity.with_degrees(value),
            "continuity_deg" => return Err(format!("junction {}: `continuity_deg` lies in 0..180", self.id)),
            _ => return Err(format!("junction {}: no numeric field `{field}`", self.id)),
        }
        Ok(())
    }
}

/// The default junction table of the head form, in evaluation order (docs/sculptural-anatomy.md
/// section 2.3). The face's volumes are composed first; then the ocular unit (section 5): the dome
/// round each eye declared per sector (each with its own width, height and profile, the skin
/// following the face it joins), the lids' clearance (the aperture in front of the ball and the
/// ceiling over the ocular skin) cut, the ocular skin joined and the socket recessed.
pub fn default_table() -> Vec<JunctionSpec> {
    use Op::*;
    use Scale::*;
    use Unit::*;
    let j = JunctionSpec::new;
    let about = |mut s: JunctionSpec, deg: f32, width: f32| {
        s.about = Some(deg);
        s.width = width;
        s
    };
    let cont = |mut s: JunctionSpec, c: Continuity| {
        s.continuity = c;
        s
    };
    vec![
        j("muzzle.whisker_pad", Blend, "muzzle", "whisker_pad", 0.8, Fu, Secondary),
        j("cheek.cheek_run", Blend, "cheek", "cheek_run", 0.9, Fu, Secondary),
        j("cheek.temple", Blend, "cheek.cheek_run", "temple", 0.9, Fu, Secondary),
        // The brow ridge stands over the eye.
        j("cheek.brow", Blend, "cheek.temple", "brow", 0.9, Fu, Secondary),
        j("face.muzzle", Emerge, "muzzle.whisker_pad", "cranium", 1.1, Fu, Primary),
        j("muzzle.jaw", Blend, "face.muzzle", "jaw", 0.8, Fu, Primary),
        j("face.cheek", Blend, "muzzle.jaw", "cheek.brow", 1.2, Fu, Secondary),
        j("head.neck", Blend, "face.cheek", "neck", 1.2, Fu, Primary),
        j("neck.throat", Blend, "head.neck", "throat", 0.3, Fu, Primary),
        // The ocular unit. The dome of skin round the eye, sector by sector round the gaze (0 the
        // nose side, 90 the brow, 180 the temple, 270 the cheek), follows the face it comes down
        // to: the width is how far beyond the lid's crease the skin joins the face (eye radii), the
        // strength the dome's height (the share of the lid band's height over the face the crease
        // keeps), the profile the dome's cross-section.
        about(j("orbit.bridge", Follow, "neck.throat", "lid", 0.0, Re, Secondary), 0.0, 0.45),
        about(j("orbit.brow", Follow, "orbit.bridge", "lid", 0.0, Re, Secondary), 90.0, 0.55),
        about(j("orbit.temple", Follow, "orbit.brow", "lid", 0.0, Re, Secondary), 180.0, 0.6),
        about(j("orbit.cheek", Follow, "orbit.temple", "lid", 0.0, Re, Secondary), 270.0, 0.6),
        // The lids' clearance cut: the aperture (the opening in front of the ball) and the ceiling
        // over the lid band; the margin is a lip.
        cont(j("lid.eye", Enclose, "orbit.cheek", "clearance", 0.03, Re, Tertiary), Continuity::Lip { min_deg: 40.0, roll: 0.0 }),
        // The face over the lid band cut down to it (the ceiling), and the lid sheet joined to the
        // face: where the brow stands over the band their meeting is the upper lid's crease (the
        // lid data's crease turn); elsewhere the band runs into the face.
        j("face.lid", Enclose, "lid.eye", "ceiling", 0.15, Re, Tertiary),
        cont(j("lid.face", Blend, "face.lid", "lid", 0.05, Re, Tertiary), Continuity::Crease { min_deg: 25.0 }),
        j("socket.face", Recess, "lid.face", "socket", 0.12, Re, Secondary),
    ]
}

/// The relation id an agent edits a junction by (docs/sculptural-anatomy.md section 2.5):
/// `<op>:head/<a>->head/<b>` with `<a>.<b>` the junction's id (`face.muzzle` emerges:
/// `emerge:head/face->head/muzzle`).
pub fn relation_id(spec: &JunctionSpec) -> String {
    let (a, b) = spec.id.split_once('.').unwrap_or((spec.id.as_str(), spec.id.as_str()));
    format!("{}:head/{a}->head/{b}", spec.op.name())
}

/// The id of the junction of `table` named by `key`: its own id or its relation id.
pub fn junction_named<'a>(table: &'a [JunctionSpec], key: &str) -> Option<&'a JunctionSpec> {
    table.iter().find(|j| j.id == key || relation_id(j) == key)
}

/// Applies an edit's set fields to a junction record; an error names the field and why.
pub fn apply_edit(spec: &mut JunctionSpec, edit: &thrum_gen_core::sculpt::JunctionEdit) -> Result<(), String> {
    for (field, v) in [("width", edit.width), ("valley", edit.valley), ("strength", edit.strength), ("reach", edit.reach)] {
        if let Some(v) = v {
            spec.set_field(field, v)?;
        }
    }
    if let Some(p) = &edit.profile {
        spec.profile = Profile::parse(p).ok_or_else(|| format!("junction {}: no profile `{p}` (quadratic, cubic, circular)", spec.id))?;
    }
    if let Some(c) = &edit.continuity {
        let i = ["smooth", "crease", "lip"]
            .iter()
            .position(|n| n == c)
            .ok_or_else(|| format!("junction {}: no continuity `{c}` (smooth, crease, lip)", spec.id))?;
        spec.set_field("continuity", i as f32)?;
    }
    if let Some(d) = edit.continuity_deg {
        spec.set_field("continuity_deg", d)?;
    }
    Ok(())
}

/// Records a numeric field (as `set_field` names it) in an edit.
pub fn edit_field(edit: &mut thrum_gen_core::sculpt::JunctionEdit, field: &str, value: f32) {
    match field {
        "width" => edit.width = Some(value),
        "valley" => edit.valley = Some(value),
        "strength" => edit.strength = Some(value),
        "reach" => edit.reach = Some(value),
        "profile" => edit.profile = Profile::from_index(value as u8).map(|p| p.name().to_string()),
        "continuity" => edit.continuity = ["smooth", "crease", "lip"].get(value as usize).map(|s| s.to_string()),
        "continuity_deg" => edit.continuity_deg = Some(value),
        _ => {}
    }
}

/// The default table with `edits` (by junction or relation id) applied. An edit naming no
/// junction of the table, or setting a field to a value it refuses, is an error.
pub fn table_with(edits: &std::collections::BTreeMap<String, thrum_gen_core::sculpt::JunctionEdit>) -> Result<Vec<JunctionSpec>, String> {
    let mut table = default_table();
    for (key, edit) in edits {
        let id = junction_named(&table, key).map(|j| j.id.clone()).ok_or_else(|| format!("no junction `{key}` in the head form's table"))?;
        let spec = table.iter_mut().find(|j| j.id == id).expect("found above");
        apply_edit(spec, edit)?;
    }
    Ok(table)
}

/// A region's signed-distance term.
#[derive(Clone, Debug)]
pub enum Shape {
    Egg(Egg),
    Snout(Snout),
    /// The ocular skin over the eyeball: the lid band from the margin to the crease and the dome
    /// from the crease to where it joins the face.
    Lid(Arc<Orbit>),
    /// The orbit's socket: a cavity.
    Socket(Arc<Orbit>),
    /// The lids' clearance in front of the eyeball: the aperture (what stands there is cut away).
    Clearance(Arc<Orbit>),
    /// The ceiling over the ocular skin: what of the face stands above the lid band is cut down.
    Ceiling(Arc<Orbit>),
}

impl Shape {
    pub fn sdf(&self, p: Vec3) -> f32 {
        match self {
            Shape::Egg(e) => e.sdf(p),
            Shape::Snout(s) => s.sdf(p),
            Shape::Lid(o) => o.lid(p),
            Shape::Socket(o) => o.socket(p),
            Shape::Clearance(o) => o.clearance(p),
            Shape::Ceiling(o) => o.ceiling(p),
        }
    }
    /// A followed region's band weight at `p` in the sector `about` (0 where it does not meet the
    /// surface it follows).
    pub fn follow_band(&self, p: Vec3, about: Option<f32>) -> f32 {
        match self {
            Shape::Lid(o) => o.dome_band(p, about),
            _ => 0.0,
        }
    }
}

/// One region of a composition.
#[derive(Clone, Debug)]
pub struct Region {
    pub id: &'static str,
    pub shape: Shape,
    /// Evaluated at the point mirrored onto the left (`x ≥ 0`); exported per side.
    pub sided: bool,
    /// False when data switches the region off (it then passes its junctions' other operand).
    pub present: bool,
    pub scale: Scale,
    /// An object's clearance rather than skin: never masked out by a partial query.
    pub object: bool,
}

/// An operand of a junction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Term {
    Region(usize),
    Junction(usize),
}

/// A junction resolved against a composition's regions and the head's units.
#[derive(Clone, Debug)]
pub struct Junction {
    pub spec: JunctionSpec,
    pub a: Term,
    pub b: Term,
    /// Width in head-frame units (metres).
    pub w: f32,
    /// Valley in head-frame units.
    pub valley: f32,
}

/// Regions and the junctions composing them: one head form.
#[derive(Clone, Debug, Default)]
pub struct Composition {
    pub regions: Vec<Region>,
    pub junctions: Vec<Junction>,
}

/// Most regions and junctions a composition holds (evaluation keeps them on the stack).
pub const MAX_TERMS: usize = 32;

/// The polynomial smooth minimum (the `quadratic` profile).
pub fn smin(a: f32, b: f32, k: f32) -> f32 {
    if k <= 0.0 {
        return a.min(b);
    }
    let h = (k - (a - b).abs()).max(0.0) / k;
    a.min(b) - h * h * k * 0.25
}

/// The smooth maximum of the `quadratic` profile.
pub fn smax(a: f32, b: f32, k: f32) -> f32 {
    -smin(-a, -b, k)
}

fn smin_profile(a: f32, b: f32, k: f32, profile: Profile) -> f32 {
    match profile {
        Profile::Quadratic => smin(a, b, k),
        Profile::Cubic => {
            if k <= 0.0 {
                return a.min(b);
            }
            let h = (k - (a - b).abs()).max(0.0) / k;
            a.min(b) - h * h * h * k / 6.0
        }
        Profile::Circular => {
            if k <= 0.0 {
                return a.min(b);
            }
            let (u, v) = ((k - a).max(0.0), (k - b).max(0.0));
            k.max(a.min(b)) - (u * u + v * v).sqrt()
        }
    }
}

/// The band weight of a junction at a point: 1 on the seam, falling to 0 at the band's edge.
pub fn band(a: f32, b: f32, w: f32) -> f32 {
    if w <= 0.0 {
        return 0.0;
    }
    (w - (a - b).abs()).max(0.0) / w
}

/// A junction's band at a point: the junction, its weight and the regions dominating each side.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Band {
    pub junction: usize,
    pub h: f32,
    pub a: usize,
    pub b: usize,
}

/// What of the form makes the surface at a point: the region whose term dominates and the bands of
/// every junction the point lies in.
#[derive(Clone, Debug, PartialEq)]
pub struct Explain {
    pub value: f32,
    pub region: Option<usize>,
    pub bands: Vec<Band>,
}

impl Composition {
    /// The composition of `regions` by `table`. An operand naming neither a region nor an earlier
    /// junction is an error naming it; so is a table longer than [`MAX_TERMS`].
    pub fn new(regions: Vec<Region>, table: &[JunctionSpec], fu: f32, re: f32) -> Result<Composition, String> {
        if regions.len() > MAX_TERMS || table.len() > MAX_TERMS {
            return Err(format!("a composition holds at most {MAX_TERMS} regions and junctions"));
        }
        let mut junctions: Vec<Junction> = Vec::with_capacity(table.len());
        for spec in table {
            let term = |name: &str| -> Result<Term, String> {
                if let Some(i) = junctions.iter().position(|j| j.spec.id == name) {
                    return Ok(Term::Junction(i));
                }
                regions
                    .iter()
                    .position(|r| r.id == name)
                    .map(Term::Region)
                    .ok_or_else(|| format!("junction {}: operand `{name}` is neither a region nor an earlier junction", spec.id))
            };
            let (a, b) = (term(&spec.a)?, term(&spec.b)?);
            if junctions.iter().any(|j| j.spec.id == spec.id) {
                return Err(format!("junction {} is declared twice", spec.id));
            }
            let unit = match spec.unit {
                Unit::Fu => fu,
                Unit::Re => re,
            };
            junctions.push(Junction { spec: spec.clone(), a, b, w: spec.width * unit, valley: spec.valley * unit });
        }
        if junctions.is_empty() {
            return Err("a composition needs at least one junction".into());
        }
        Ok(Composition { regions, junctions })
    }

    /// The region named `id`.
    pub fn region(&self, id: &str) -> Option<usize> {
        self.regions.iter().position(|r| r.id == id)
    }
    /// The junction named `id`.
    pub fn junction(&self, id: &str) -> Option<usize> {
        self.junctions.iter().position(|j| j.spec.id == id)
    }

    /// The mask of the regions named `ids` (bit `i` region `i`), for [`Self::eval_bits`].
    pub fn bits(&self, ids: &[&str]) -> u32 {
        self.regions.iter().enumerate().filter(|(_, r)| ids.contains(&r.id)).fold(0, |m, (i, _)| m | (1 << i))
    }

    fn region_values(&self, p: Vec3, mask: &dyn Fn(usize) -> bool) -> [Option<f32>; MAX_TERMS] {
        let mirrored = Vec3::new(p.x.abs(), p.y, p.z);
        let mut v = [None; MAX_TERMS];
        for (i, r) in self.regions.iter().enumerate() {
            if r.present && (r.object || mask(i)) {
                v[i] = Some(r.shape.sdf(if r.sided { mirrored } else { p }));
            }
        }
        v
    }

    /// One junction's value from its operands' (`None` absent).
    fn combine(j: &Junction, a: Option<f32>, b: Option<f32>) -> Option<f32> {
        match (a, b) {
            (Some(a), Some(b)) => Some(Self::apply(j, a, b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) if !j.spec.op.cuts() => Some(b),
            _ => None,
        }
    }

    fn apply(j: &Junction, a: f32, b: f32) -> f32 {
        let s = &j.spec;
        // (Strength below 1 narrows the band toward a hard union or cut.)
        let w = if s.strength == 1.0 { j.w } else { j.w * s.strength.clamp(0.0, 1.0) };
        match s.op {
            Op::Blend | Op::Emerge => {
                let d = smin_profile(a, b, w, s.profile);
                if j.valley != 0.0 && w > 0.0 {
                    let h = band(a, b, w);
                    d + j.valley * h * h * (3.0 - 2.0 * h)
                } else {
                    d
                }
            }
            Op::Recess | Op::Enclose => -smin_profile(-a, b, w, s.profile),
            // (`b` is measured on `a`; the surface is `a`'s.)
            Op::Follow => a,
        }
    }

    /// The form's signed distance at `p` (head frame) over the regions `mask` admits (objects'
    /// clearances always); `f32::INFINITY` when nothing is admitted.
    pub fn eval(&self, p: Vec3, mask: &dyn Fn(usize) -> bool) -> f32 {
        if self.junctions.is_empty() {
            return f32::INFINITY;
        }
        let rv = self.region_values(p, mask);
        let mut jv: [Option<f32>; MAX_TERMS] = [None; MAX_TERMS];
        let get = |t: Term, jv: &[Option<f32>; MAX_TERMS]| match t {
            Term::Region(i) => rv[i],
            Term::Junction(i) => jv[i],
        };
        for (i, j) in self.junctions.iter().enumerate() {
            jv[i] = if j.spec.op == Op::Follow { get(j.a, &jv) } else { Self::combine(j, get(j.a, &jv), get(j.b, &jv)) };
        }
        jv[self.junctions.len() - 1].unwrap_or(f32::INFINITY)
    }

    /// A follow junction's band weight at `p` from its region `r` (a sided region's at the point
    /// mirrored onto the left).
    fn follow_at(&self, r: usize, j: &Junction, p: Vec3) -> f32 {
        let reg = &self.regions[r];
        reg.shape.follow_band(if reg.sided { Vec3::new(p.x.abs(), p.y, p.z) } else { p }, j.spec.about)
    }

    /// The form's value at `p` of the junction named `id` (every region admitted): the
    /// composition up to and including it, e.g. the face before the ocular unit.
    pub fn eval_through(&self, p: Vec3, id: &str) -> f32 {
        let Some(last) = self.junction(id) else { return f32::INFINITY };
        let rv = self.region_values(p, &|_| true);
        let mut jv: [Option<f32>; MAX_TERMS] = [None; MAX_TERMS];
        let get = |t: Term, jv: &[Option<f32>; MAX_TERMS]| match t {
            Term::Region(i) => rv[i],
            Term::Junction(i) => jv[i],
        };
        for (i, j) in self.junctions.iter().enumerate().take(last + 1) {
            jv[i] = if j.spec.op == Op::Follow { get(j.a, &jv) } else { Self::combine(j, get(j.a, &jv), get(j.b, &jv)) };
        }
        jv[last].unwrap_or(f32::INFINITY)
    }

    /// The form's signed distance at `p` over every region.
    pub fn sdf(&self, p: Vec3) -> f32 {
        self.eval_bits(p, u32::MAX)
    }

    /// [`Self::eval`] over the regions whose bit is set in `mask`.
    pub fn eval_bits(&self, p: Vec3, mask: u32) -> f32 {
        self.eval(p, &|i| mask & (1 << i) != 0)
    }

    /// The form at `p` over the regions of scale at most `scale` (docs/sculptural-anatomy.md
    /// section 3, `F_{≤k}`).
    pub fn sdf_upto(&self, p: Vec3, scale: Scale) -> f32 {
        self.eval(p, &|i| self.regions[i].scale <= scale)
    }

    /// The dominant region and the junction bands at `p` (docs/sculptural-anatomy.md section 9,
    /// step 1): at each junction the side with the lower value dominates (for a cut, the cavity
    /// where it is the surface), and the band weight is `(w − |a − b|)₊ / w`.
    pub fn explain(&self, p: Vec3) -> Explain {
        if self.junctions.is_empty() {
            return Explain { value: f32::INFINITY, region: None, bands: Vec::new() };
        }
        let rv = self.region_values(p, &|_| true);
        let mut jv: [Option<(f32, usize)>; MAX_TERMS] = [None; MAX_TERMS];
        let mut bands = Vec::new();
        let get = |t: Term, jv: &[Option<(f32, usize)>; MAX_TERMS]| match t {
            Term::Region(i) => rv[i].map(|v| (v, i)),
            Term::Junction(i) => jv[i],
        };
        for (i, j) in self.junctions.iter().enumerate() {
            let (a, b) = (get(j.a, &jv), get(j.b, &jv));
            if j.spec.op == Op::Follow {
                if let (Some((_, ra)), Some(_), Term::Region(r)) = (a, b, j.b) {
                    let h = self.follow_at(r, j, p);
                    if h > 0.0 {
                        bands.push(Band { junction: i, h, a: ra, b: r });
                    }
                }
                jv[i] = a;
                continue;
            }
            jv[i] = match (a, b) {
                (Some((va, ra)), Some((vb, rb))) => {
                    let v = Self::apply(j, va, vb);
                    let (h, dom) = if j.spec.op.cuts() {
                        (band(va, -vb, j.w), if -vb > va { rb } else { ra })
                    } else {
                        (band(va, vb, j.w), if vb < va { rb } else { ra })
                    };
                    if h > 0.0 {
                        bands.push(Band { junction: i, h, a: ra, b: rb });
                    }
                    Some((v, dom))
                }
                (Some(x), None) => Some(x),
                (None, Some(x)) if !j.spec.op.cuts() => Some(x),
                _ => None,
            };
        }
        let root = jv[self.junctions.len() - 1];
        Explain { value: root.map_or(f32::INFINITY, |x| x.0), region: root.map(|x| x.1), bands }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn junction_fields_round_trip_and_reject_bad_values() {
        let mut j = default_table().into_iter().find(|j| j.id == "face.muzzle").unwrap();
        j.set_field("width", 1.4).unwrap();
        j.set_field("profile", 2.0).unwrap();
        j.set_field("continuity", 1.0).unwrap();
        j.set_field("continuity_deg", 30.0).unwrap();
        assert_eq!(j.width, 1.4);
        assert_eq!(j.profile, Profile::Circular);
        assert_eq!(j.continuity, Continuity::Crease { min_deg: 30.0 });
        assert!(j.set_field("width", -1.0).is_err());
        assert!(j.set_field("profile", 1.5).is_err());
        assert!(j.set_field("nonsense", 1.0).is_err());
        let text = serde_json::to_string(&j).unwrap();
        let back: JunctionSpec = serde_json::from_str(&text).unwrap();
        assert_eq!(back, j);
    }

    #[test]
    fn a_table_naming_an_unknown_operand_is_refused() {
        let mut t = default_table();
        t[1].a = "snout".into();
        let err = Composition::new(Vec::new(), &t, 1.0, 1.0).unwrap_err();
        assert!(err.contains("cheek.cheek_run") || err.contains("operand"), "{err}");
    }
}
