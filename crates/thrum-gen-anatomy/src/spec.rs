//! Per-kind tables from docs/geometry.md: parameters with defaults, anchors,
//! allowed parent kinds, node categories and stiffness; and parameter evaluation.

use std::collections::BTreeMap;
use thrum_gen_core::expr::eval_str;
use thrum_gen_core::species::StructureDef;
use thrum_gen_core::{Diagnostic, Fx, NodeCategory, Result, StructureKind, Tissue};

/// How an evaluated parameter is checked and normalised.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Class {
    /// Metres; must be finite and at least 5 mm.
    Length,
    /// Degrees; any finite value.
    Angle,
    /// Degrees, or unset (`NaN`, the default): the construction's own value applies.
    OptAngle,
    /// `0..1` strength; clamped.
    Unit,
    /// Signed fraction (spine arch); clamped to `-0.5..0.5`.
    Fraction,
    /// Integer count; rounded and clamped to the inclusive range.
    Count(u32, u32),
    /// Continuous value clamped to the inclusive range.
    Range(f32, f32),
}

pub(crate) struct ParamSpec {
    pub name: &'static str,
    pub default: f32,
    pub class: Class,
}

const fn ps(name: &'static str, default: f32, class: Class) -> ParamSpec {
    ParamSpec { name, default, class }
}

use Class::{Angle, Count, Fraction, Length, OptAngle, Range, Unit};

static TORSO: [ParamSpec; 20] = [
    ps("length", 0.5, Length),
    ps("chest_width", 0.24, Length),
    ps("chest_depth", 0.28, Length),
    ps("belly_width", 0.23, Length),
    ps("belly_depth", 0.25, Length),
    ps("hip_width", 0.22, Length),
    ps("hip_depth", 0.24, Length),
    ps("pitch", 0.0, Angle),
    ps("arch", 0.03, Fraction),
    ps("segments", 5.0, Count(2, 24)),
    ps("withers", 0.4, Unit),
    ps("croup", 0.4, Unit),
    ps("rib_spring", 0.5, Unit),
    ps("tuck", 0.3, Unit),
    ps("keel", 0.4, Unit),
    ps("fat", 0.3, Unit),
    ps("muscle", 0.5, Unit),
    ps("sag", 0.0, Unit),
    // Scale of the muscle and fat masses laid over the trunk: 1 as usual, 0 a plain tube.
    ps("masses", 1.0, Unit),
    // Degrees above the spine line at which the tail anchor leaves the rump (0 continues the spine).
    ps("tail_lift", 20.0, Angle),
];

static NECK: [ParamSpec; 12] = [
    ps("length", 0.12, Length),
    ps("width", 0.12, Length),
    ps("depth", 0.14, Length),
    ps("pitch", 45.0, Angle),
    ps("segments", 2.0, Count(1, 6)),
    ps("muscle", 0.5, Unit),
    ps("crest", 0.3, Unit),
    ps("mane", 0.0, Unit),
    ps("ruff", 0.0, Unit),
    ps("fusion", 0.0, Unit),
    // 1: the ruff is soft layered fur lobes on a ruff volume instead of clumps (a design choice).
    ps("ruff_lobes", 0.0, Unit),
    // The neck's width where it meets the skull (the poll) over its own width; the design solve
    // sets it from an archetype's `neck_taper` target. 0.75 is the plain neck's taper.
    ps("poll", 0.75, Unit),
];

static HEAD: [ParamSpec; 23] = [
    ps("length", 0.18, Length),
    ps("width", 0.15, Length),
    ps("height", 0.15, Length),
    ps("muzzle_length", 0.09, Length),
    ps("muzzle_width", 0.08, Length),
    ps("muzzle_height", 0.07, Length),
    ps("muzzle_drop", 12.0, Angle),
    ps("pitch", 0.0, Angle),
    ps("eye_size", 0.028, Length),
    ps("cheek", 0.5, Unit),
    ps("brow", 0.4, Unit),
    ps("eye_spacing", 0.5, Unit),
    ps("eye_forward", 0.5, Unit),
    ps("stop", 0.5, Unit),
    ps("cranium", 0.5, Unit),
    ps("zygomatic", 0.5, Unit),
    ps("nose", 0.5, Unit),
    ps("nostril_rise", 0.0, Unit),
    ps("ear_set", 0.0, Unit),
    ps("tufts", 0.0, Unit),
    // Rest-pose lip line: 0 straight, 1 a closed smile with upturned corners.
    ps("smile", 0.0, Unit),
    // Extra size of the nose pad over the muzzle tip (a large rounded pad standing proud).
    ps("nose_pad", 0.0, Unit),
    // 1: a button muzzle (barely past the eyes): its ridge and pads are sized for it.
    ps("button", 0.0, Unit),
];

static LIMB: [ParamSpec; 25] = [
    ps("upper_length", 0.14, Length),
    ps("lower_length", 0.13, Length),
    ps("foot_length", 0.05, Length),
    ps("upper_width", 0.07, Length),
    ps("lower_width", 0.045, Length),
    ps("foot_width", 0.06, Length),
    ps("muscle", 0.4, Unit),
    ps("splay", 3.0, Angle),
    ps("foot_form", 0.0, Range(0.0, 2.0)),
    ps("digits", 4.0, Count(2, 5)),
    ps("dewclaw", 0.0, Unit),
    ps("claw_length", 0.5, Range(0.0, 2.0)),
    ps("webbing", 0.0, Unit),
    ps("feather", 0.0, Unit),
    // 0 pointed claws, 1 small blunt oval nails.
    ps("nail", 0.0, Unit),
    // 1: separate rounded toe lobes on top of the paw, divided by grooves.
    ps("toe_lobes", 0.0, Unit),
    // Fur lobes on the back of the lower leg, by density 0..1.
    ps("lobes", 0.0, Unit),
    // 1: the leg stands as an upright column, the foot under its root (a stance design).
    ps("upright", 0.0, Unit),
    // Bind angles of the three bones from straight down toward the front (degrees); unset, the
    // role's own stance (a hind leg's forward femur, steep tibia and near-vertical metatarsus).
    ps("upper_angle", f32::NAN, OptAngle),
    ps("lower_angle", f32::NAN, OptAngle),
    ps("foot_angle", f32::NAN, OptAngle),
    // Wings (role `flight.*`): 0 folded against the flank ... 1 half spread; the wing's chord as a
    // fraction of its span.
    ps("fold", 0.0, Unit),
    ps("chord", 0.35, Unit),
    // A rear toe opposing the forward ones (a bird's hallux), by size; 0 none.
    ps("hallux", 0.0, Unit),
    // 1: long slender toes standing apart, each its own surface (a bird's foot).
    ps("toes_apart", 0.0, Unit),
];

static TAIL: [ParamSpec; 16] = [
    ps("length", 0.3, Length),
    ps("base_width", 0.06, Length),
    ps("tip_width", 0.02, Length),
    ps("segments", 4.0, Count(2, 8)),
    ps("droop", 30.0, Angle),
    ps("curl", 0.0, Angle),
    ps("flatten", 0.0, Unit),
    ps("tuft", 0.0, Unit),
    ps("fluke", 0.0, Unit),
    ps("root", 0.5, Unit),
    ps("plume", 0.0, Unit),
    // Rise (degrees) of the first piece above the croup line: a tail carried up from the rump.
    ps("lift", 0.0, Angle),
    // Fur lobes (soft layered leaves) at the tip instead of clumps, by density 0..1.
    ps("lobes", 0.0, Unit),
    // 1: the tail continues the trunk: no pinched root, as wide at its root as the hips, and the
    // body surface runs into it without a step.
    ps("continuation", 0.0, Unit),
    // A resting tail (role `support.*`): the fraction of its length from the root at which its
    // ground contact ends (1: it lies along the ground to the tip), and the turn (degrees per
    // piece, negative curls up) of the free end past it, which leaves the ground.
    ps("contact_end", 1.0, Unit),
    ps("end_curl", 0.0, Angle),
];

static EAR: [ParamSpec; 13] = [
    ps("length", 0.1, Length),
    ps("width", 0.05, Length),
    ps("thickness", 0.015, Length),
    ps("splay", 25.0, Angle),
    ps("tilt", 10.0, Angle),
    ps("droop", 0.0, Unit),
    ps("point", 0.5, Unit),
    ps("cup", 0.5, Unit),
    ps("tuft", 0.0, Unit),
    ps("root_shift", 0.0, Angle),
    // Pendant ears: 1 hangs the leaf with gravity from a fold at the root.
    ps("hang", 0.0, Unit),
    // Outward curve of a hanging ear toward its tip (degrees of flare at the bottom).
    ps("curve", 14.0, Angle),
    // The archetype's ear length target as shifted by the phenotype and revisions, over the target
    // as the archetype designs it (set by the design solve): a face-table `ear.length` scales with it.
    ps("length_shift", 1.0, Unit),
];

static HORN: [ParamSpec; 8] = [
    ps("length", 0.1, Length),
    ps("base_width", 0.03, Length),
    ps("curve", 40.0, Angle),
    ps("splay", 20.0, Angle),
    ps("tilt", 25.0, Angle),
    ps("twist", 0.0, Unit),
    ps("ridges", 0.3, Unit),
    ps("root_shift", 0.0, Angle),
];

static FIN: [ParamSpec; 4] = [ps("length", 0.2, Length), ps("height", 0.05, Length), ps("thickness", 0.015, Length), ps("rake", 0.5, Unit)];

static JAW: [ParamSpec; 5] = [ps("depth", 0.5, Unit), ps("width", 0.85, Unit), ps("chin", 0.5, Unit), ps("jowl", 0.3, Unit), ps("masseter", 0.5, Unit)];

static EYE: [ParamSpec; 2] = [ps("iris", 0.62, Unit), ps("pupil", 0.3, Unit)];

static EYELID: [ParamSpec; 3] = [ps("lower", 0.0, Count(0, 1)), ps("closure", 0.62, Unit), ps("coverage", 125.0, Angle)];

static BROW: [ParamSpec; 2] = [ps("strength", 0.5, Unit), ps("arch", 0.5, Unit)];

pub(crate) fn params_of(kind: StructureKind) -> &'static [ParamSpec] {
    match kind {
        StructureKind::Torso => &TORSO,
        StructureKind::Neck => &NECK,
        StructureKind::Head => &HEAD,
        StructureKind::Limb => &LIMB,
        StructureKind::Tail => &TAIL,
        StructureKind::Ear => &EAR,
        StructureKind::Horn => &HORN,
        StructureKind::Fin => &FIN,
        StructureKind::Jaw => &JAW,
        StructureKind::Eye => &EYE,
        StructureKind::Eyelid => &EYELID,
        StructureKind::Brow => &BROW,
        StructureKind::Digit => &[],
    }
}

/// Anchors a kind offers, with `true` for left/right pairs.
pub(crate) fn anchors_of(kind: StructureKind) -> &'static [(&'static str, bool)] {
    match kind {
        StructureKind::Torso => {
            &[
                ("neck", false),
                ("tail", false),
                ("back", false),
                ("belly", false),
                ("chest", false),
                ("shoulder", true),
                ("hip", true),
                // A socket on the body wall halfway between shoulder and hip, for a middle limb pair;
                // the torso places it only when a structure attaches there.
                ("flank", true),
            ]
        }
        StructureKind::Neck => &[("head", false)],
        StructureKind::Head => &[("ear", true), ("horn", true), ("eye", true), ("brow", true), ("crown", false), ("nose", false), ("jaw", false)],
        StructureKind::Limb => &[("foot", false), ("knee", false)],
        StructureKind::Tail | StructureKind::Ear | StructureKind::Horn | StructureKind::Fin => &[("tip", false)],
        StructureKind::Jaw => &[("chin", false)],
        StructureKind::Eye | StructureKind::Eyelid | StructureKind::Brow | StructureKind::Digit => &[],
    }
}

/// Kinds a structure of `kind` may attach to. Empty for the root kind and for digits.
pub(crate) fn parent_kinds(kind: StructureKind) -> &'static [StructureKind] {
    use StructureKind::*;
    match kind {
        Torso | Digit => &[],
        Neck | Limb | Tail => &[Torso],
        Head => &[Neck, Torso],
        Ear | Horn | Jaw | Eye | Eyelid | Brow => &[Head],
        Fin => &[Torso, Head, Tail],
    }
}

pub(crate) fn category(kind: StructureKind) -> NodeCategory {
    match kind {
        StructureKind::Torso | StructureKind::Neck | StructureKind::Head | StructureKind::Jaw | StructureKind::Brow => NodeCategory::Core,
        StructureKind::Limb | StructureKind::Digit => NodeCategory::Limb,
        StructureKind::Tail | StructureKind::Fin => NodeCategory::Appendage,
        StructureKind::Ear | StructureKind::Eye | StructureKind::Eyelid => NodeCategory::Sensory,
        StructureKind::Horn => NodeCategory::Ornament,
    }
}

pub(crate) fn stiffness(kind: StructureKind) -> f32 {
    match kind {
        StructureKind::Eye => 1.0,
        StructureKind::Horn | StructureKind::Jaw | StructureKind::Eyelid => 0.9,
        StructureKind::Head => 0.8,
        StructureKind::Brow => 0.6,
        StructureKind::Ear | StructureKind::Fin => 0.5,
        StructureKind::Limb | StructureKind::Digit => 0.3,
        StructureKind::Torso | StructureKind::Neck => 0.2,
        StructureKind::Tail => 0.1,
    }
}

/// Tissue and default material zone of a node of `kind`.
pub(crate) fn tissue_zone(kind: StructureKind, parent: Option<StructureKind>) -> (Tissue, &'static str) {
    match kind {
        StructureKind::Torso => (Tissue::Soft, "flank"),
        StructureKind::Neck => (Tissue::Soft, "neck"),
        StructureKind::Head => (Tissue::Soft, "face"),
        StructureKind::Limb | StructureKind::Digit => (Tissue::Soft, ""),
        StructureKind::Tail => (Tissue::Soft, ""),
        StructureKind::Ear => (Tissue::Cartilage, "ear_outer"),
        StructureKind::Horn => (Tissue::Keratin, "horn"),
        StructureKind::Fin => (Tissue::Membrane, if parent == Some(StructureKind::Head) { "crest" } else { "fin" }),
        StructureKind::Jaw => (Tissue::Soft, "face"),
        StructureKind::Eye => (Tissue::Eye, "eye"),
        StructureKind::Eyelid => (Tissue::Soft, "eyelid"),
        StructureKind::Brow => (Tissue::Soft, "face"),
    }
}

/// Evaluated parameters of one structure.
#[derive(Clone, Debug, Default)]
pub(crate) struct Params {
    values: BTreeMap<&'static str, f32>,
}

impl Params {
    pub fn get(&self, name: &str) -> f32 {
        self.values.get(name).copied().unwrap_or(0.0)
    }
    pub fn has(&self, name: &str) -> bool {
        self.values.contains_key(name)
    }
    pub fn count(&self, name: &str) -> usize {
        self.get(name).max(1.0) as usize
    }
    /// Replace an existing parameter value (used by constraint repair).
    pub fn set(&mut self, name: &str, value: f32) {
        if let Some(v) = self.values.iter_mut().find(|(k, _)| **k == name).map(|(_, v)| v) {
            *v = value;
        }
    }
}

/// Evaluate every parameter of `s` (expressions or defaults). Expression
/// failures are returned as errors; out-of-range dimensions as diagnostics.
pub(crate) fn evaluate(s: &StructureDef, env: &dyn Fn(&str) -> Option<Fx>) -> Result<(Params, Vec<Diagnostic>)> {
    let mut out = Params::default();
    let mut diags = Vec::new();
    for spec in params_of(s.kind) {
        let raw = match s.params.get(spec.name) {
            Some(src) => eval_str(src, env).map_err(|e| e.subject(s.id.clone()))?.to_f32(),
            None => spec.default,
        };
        let value = match spec.class {
            Class::Length => {
                if !raw.is_finite() || raw < 0.005 {
                    diags.push(
                        Diagnostic::error("anatomy.dimension", format!("`{}.{}` evaluates to {raw} m; lengths must be at least 5 mm", s.id, spec.name))
                            .subject(s.id.clone())
                            .hint("check the phenotype expression feeding this parameter"),
                    );
                }
                raw
            }
            Class::Angle => {
                if !raw.is_finite() {
                    diags.push(Diagnostic::error("anatomy.dimension", format!("`{}.{}` is not finite", s.id, spec.name)).subject(s.id.clone()));
                }
                raw
            }
            Class::OptAngle => {
                if raw.is_infinite() {
                    diags.push(Diagnostic::error("anatomy.dimension", format!("`{}.{}` is not finite", s.id, spec.name)).subject(s.id.clone()));
                }
                raw
            }
            Class::Unit => raw.clamp(0.0, 1.0),
            Class::Fraction => raw.clamp(-0.5, 0.5),
            Class::Count(lo, hi) => raw.round().clamp(lo as f32, hi as f32),
            Class::Range(lo, hi) => raw.clamp(lo, hi),
        };
        out.values.insert(spec.name, value);
    }
    Ok((out, diags))
}
