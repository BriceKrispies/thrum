//! Archetype character sheets: the design solve (docs/organism.md, section 12.1).
//!
//! After the phenotype has been evaluated and before constraint repair, the archetype of the
//! individual's shape family fixes the ratios between parts. Phenotype expressions still supply
//! the overall size (trunk length), growth and adaptation; `design.<target>` phenotype
//! parameters shift targets, so development moves the design instead of bypassing it.

use crate::art::{Art, Shape};
use crate::build::build_graph;
use crate::library::skull_muzzle;
use crate::library::vertebrate_limb::{is_support, limb_height};
use crate::library::{ear, fin, horn, juvenile_proportions, tail, ModulePlan};
use crate::metrics::section_area;
use crate::overrides::Applied;
use crate::piece::Ctx;
use crate::spec::Params;
use glam::Vec3;
use std::collections::{BTreeMap, BTreeSet};
use thrum_gen_core::species::Archetype;
use thrum_gen_core::{AnatomyGraph, AnatomyNode, DevelopmentState, Fx, OntogenError, Result, SpeciesDefinition, StructureKind};

/// Arc position (trunk lengths from the tail root) where the pelvis begins on the line of action.
pub(crate) const PELVIS_ARC: f32 = 0.04;
/// Size factor of the archetype's signature feature.
pub const MOTIF_GAIN: f32 = 1.8;
/// Size factor of the other signature-capable features (`ears`, `horns`, `crest`, `tail_plume`, `ruff`).
pub const MOTIF_REST: f32 = 0.75;
/// Smallest visible horn, in head lengths (design space), however far the archetype holds horns back.
pub const MIN_VISIBLE_HORN: f32 = 0.2;
/// Smallest visible head crest, in head lengths.
pub const MIN_VISIBLE_CREST: f32 = 0.12;
/// The ruff design of soft layered fur lobes.
pub(crate) const RUFF_LOBES: &str = "lobes";
/// Smallest ruff of the lobed design.
pub(crate) const RUFF_LOBES_MIN: f32 = 0.85;
/// Fraction of a band's width the solver keeps clear of its edges, so a clamped value stays inside.
const FAMILY_MARGIN: f32 = 0.01;
/// Degrees the muzzle is held below the family's highest allowed nose pitch.
const NOSE_MARGIN: f32 = 2.0;

/// Prefix of the species-level family bands in an archetype's `targets` (docs/organism.md, 12.1):
/// `family.<ratio>` is `value ± band` and must be identical in every archetype of the species.
pub const FAMILY_PREFIX: &str = "family.";
/// Prefix of the juvenile offsets: `juvenile.<target>` is added to the target scaled by `1 - growth`.
pub const JUVENILE_PREFIX: &str = "juvenile.";

/// The shared character of a species: bands every archetype stays inside, and how the young differ.
#[derive(Clone, Debug, Default)]
pub(crate) struct Family {
    /// `(low, high)` by ratio name.
    pub bands: BTreeMap<String, (f32, f32)>,
    /// Offset at growth 0 by target name.
    pub juvenile: BTreeMap<String, f32>,
}

impl Family {
    pub fn band(&self, name: &str) -> Option<(f32, f32)> {
        self.bands.get(name).copied()
    }
    pub fn young(&self, name: &str) -> f32 {
        self.juvenile.get(name).copied().unwrap_or(0.0)
    }
}

/// Read the family bands and juvenile offsets from the archetypes. Every archetype must declare
/// the same ones, and every archetype target that has a band must lie inside it (`value ± band`).
pub(crate) fn family_of(species: &SpeciesDefinition) -> Result<Family> {
    let mut fam = Family::default();
    let Some(first) = species.archetypes.first() else { return Ok(fam) };
    let shared = |a: &Archetype| -> BTreeMap<String, (f32, f32)> {
        a.targets
            .iter()
            .filter(|(k, _)| k.starts_with(FAMILY_PREFIX) || k.starts_with(JUVENILE_PREFIX))
            .map(|(k, t)| (k.clone(), (t.value.to_f32(), t.band.to_f32())))
            .collect()
    };
    let reference = shared(first);
    for a in &species.archetypes[1..] {
        if shared(a) != reference {
            return Err(OntogenError::new(
                "anatomy.family",
                format!("archetype `{}` declares different family bands or juvenile offsets than `{}`", a.id, first.id),
            )
            .subject(a.id.clone()));
        }
    }
    for (k, (value, band)) in &reference {
        if let Some(name) = k.strip_prefix(FAMILY_PREFIX) {
            fam.bands.insert(name.to_string(), (value - band, value + band));
        } else if let Some(name) = k.strip_prefix(JUVENILE_PREFIX) {
            fam.juvenile.insert(name.to_string(), *value);
        }
    }
    for a in &species.archetypes {
        for (name, (lo, hi)) in &fam.bands {
            let Some(t) = a.targets.get(name) else { continue };
            let (v, b) = (t.value.to_f32(), t.band.to_f32().abs());
            if v - b < lo - 1e-4 || v + b > hi + 1e-4 {
                return Err(OntogenError::new(
                    "anatomy.family",
                    format!("archetype `{}` target `{name}` ({} ± {}) lies outside the family band {lo}..{hi}", a.id, v, b),
                )
                .subject(a.id.clone()));
            }
        }
    }
    Ok(fam)
}

/// The line of action: a cubic Bezier in side view, `[forward, up]` in trunk lengths, tail root
/// to nose, walked by arc length (extended along its end tangents beyond either end).
#[derive(Clone, Debug)]
pub(crate) struct Gesture {
    p: [[f32; 2]; 4],
    /// `(arc length, curve parameter)` samples.
    table: Vec<(f32, f32)>,
    /// Highest elevation (degrees) the muzzle axis may take at rest (the family's carriage rule).
    nose_up: f32,
    /// Lowest and highest elevation (degrees) of the neck bones.
    neck: (f32, f32),
}

impl Gesture {
    pub fn new(p: [[f32; 2]; 4]) -> Gesture {
        let mut g = Gesture { p, table: Vec::with_capacity(129), nose_up: 90.0, neck: (-180.0, 180.0) };
        let mut arc = 0.0f32;
        let mut prev = g.point(0.0);
        g.table.push((0.0, 0.0));
        for i in 1..=128 {
            let t = i as f32 / 128.0;
            let q = g.point(t);
            arc += ((q[0] - prev[0]).powi(2) + (q[1] - prev[1]).powi(2)).sqrt();
            g.table.push((arc, t));
            prev = q;
        }
        g
    }

    /// The same line with the family's head and neck carriage limits.
    pub fn limited(mut self, nose_up: f32, neck: (f32, f32)) -> Gesture {
        self.nose_up = nose_up;
        self.neck = neck;
        self
    }

    pub fn nose_up(&self) -> f32 {
        self.nose_up
    }

    pub fn neck_range(&self) -> (f32, f32) {
        self.neck
    }

    fn point(&self, t: f32) -> [f32; 2] {
        let u = 1.0 - t;
        let w = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
        let mut out = [0.0; 2];
        for (k, pk) in self.p.iter().enumerate() {
            out[0] += w[k] * pk[0];
            out[1] += w[k] * pk[1];
        }
        out
    }

    fn tangent(&self, t: f32) -> [f32; 2] {
        let u = 1.0 - t;
        let p = &self.p;
        let d = |i: usize, k: usize| p[i + 1][k] - p[i][k];
        let v = [3.0 * u * u * d(0, 0) + 6.0 * u * t * d(1, 0) + 3.0 * t * t * d(2, 0), 3.0 * u * u * d(0, 1) + 6.0 * u * t * d(1, 1) + 3.0 * t * t * d(2, 1)];
        let l = (v[0] * v[0] + v[1] * v[1]).sqrt();
        if l > 1e-9 {
            [v[0] / l, v[1] / l]
        } else {
            [1.0, 0.0]
        }
    }

    pub fn length(&self) -> f32 {
        self.table.last().map_or(0.0, |e| e.0)
    }

    /// Position and unit tangent at arc length `s`.
    pub fn at(&self, s: f32) -> ([f32; 2], [f32; 2]) {
        let total = self.length();
        if s <= 0.0 {
            let (q, t) = (self.point(0.0), self.tangent(0.0));
            return ([q[0] + t[0] * s, q[1] + t[1] * s], t);
        }
        if s >= total {
            let (q, t) = (self.point(1.0), self.tangent(1.0));
            return ([q[0] + t[0] * (s - total), q[1] + t[1] * (s - total)], t);
        }
        let i = self.table.iter().position(|e| e.0 >= s).unwrap_or(self.table.len() - 1).max(1);
        let (a, b) = (self.table[i - 1], self.table[i]);
        let f = if b.0 > a.0 { (s - a.0) / (b.0 - a.0) } else { 0.0 };
        let t = a.1 + (b.1 - a.1) * f;
        (self.point(t), self.tangent(t))
    }

    /// Elevation in degrees of the tangent at arc length `s`.
    pub fn tangent_deg(&self, s: f32) -> f32 {
        let (_, t) = self.at(s);
        t[1].atan2(t[0]).to_degrees()
    }

    pub fn control(&self) -> [[f32; 2]; 4] {
        self.p
    }
}

/// What the solve decided for one individual.
#[derive(Clone, Debug)]
pub(crate) struct Plan {
    pub archetype: String,
    pub motif: String,
    pub designs: BTreeMap<String, String>,
    pub gesture: Gesture,
    /// The construction modules of the body plan under these designs.
    pub modules: ModulePlan,
    /// The archetype's face vocabulary values with the revisions' (`ontogen.face/1`).
    pub face: crate::library::face::FaceSpec,
}

/// The archetype of the shape family nearest to the individual's shape axes (ties go to the
/// first declared).
fn choose<'a>(species: &'a SpeciesDefinition, shape: &Shape) -> Option<&'a Archetype> {
    let lang = species.shape_language.as_ref();
    let axis = |name: &str| match name {
        "round" => shape.round,
        "taper" => shape.taper,
        "angular" => shape.angular,
        "heft" => shape.heft,
        "flow" => shape.flow,
        _ => 0.5,
    };
    let mut best: Option<(&Archetype, f32)> = None;
    for a in &species.archetypes {
        let fam = lang.and_then(|l| l.families.iter().find(|f| f.id == a.id));
        let axes: Vec<String> = lang.map(|l| l.axes.clone()).unwrap_or_default();
        let d: f32 = axes
            .iter()
            .map(|ax| {
                let v = fam.and_then(|f| f.values.get(ax)).map_or(0.5, |v| v.to_f32());
                (v - axis(ax)).powi(2)
            })
            .sum();
        if best.is_none_or(|(_, bd)| d < bd) {
            best = Some((a, d));
        }
    }
    best.map(|b| b.0)
}

/// How strongly `silhouette.gesture` exaggerates the line of action.
pub const GESTURE_GAIN: f32 = 0.5;

/// The art direction exaggerates posture: every control point's height above the tail root is
/// multiplied by `1 + GESTURE_GAIN × silhouette.gesture` (0 leaves the archetype's line as drawn).
pub fn amplified(p: [[f32; 2]; 4], gesture: f32) -> [[f32; 2]; 4] {
    let k = (1.0 + GESTURE_GAIN * gesture).clamp(0.25, 3.0);
    let y0 = p[0][1];
    p.map(|q| [q[0], y0 + (q[1] - y0) * k])
}

/// Gain of a signature-capable feature for this motif.
pub fn feature_gain(motif: &str, feature: &str) -> f32 {
    if motif == feature {
        MOTIF_GAIN
    } else {
        MOTIF_REST
    }
}

struct Solver<'a> {
    species: &'a SpeciesDefinition,
    state: &'a DevelopmentState,
    art: &'a Art,
    shape: Shape,
    growth: f32,
    children: &'a BTreeMap<String, BTreeSet<StructureKind>>,
    gesture: Gesture,
    motif: &'a str,
    plan: &'a ModulePlan,
    applied: &'a Applied,
    face: crate::library::face::FaceSpec,
}

impl Solver<'_> {
    fn probe(&self, params: &[Option<Params>]) -> Result<AnatomyGraph> {
        let load = BTreeMap::new();
        let ctx = Ctx {
            art: self.art,
            shape: self.shape,
            growth: self.growth,
            load: &load,
            children: self.children,
            gesture: Some(&self.gesture),
            designs: None,
            frame: Default::default(),
            motif: self.motif,
            plan: self.plan,
            applied: self.applied,
            face: &self.face,
        };
        Ok(build_graph(self.species, params, self.state, &ctx)?.0)
    }

    fn ctx<'b>(&'b self, load: &'b BTreeMap<String, f32>) -> Ctx<'b> {
        Ctx {
            art: self.art,
            shape: self.shape,
            growth: self.growth,
            load,
            children: self.children,
            gesture: Some(&self.gesture),
            designs: None,
            frame: Default::default(),
            motif: self.motif,
            plan: self.plan,
            applied: self.applied,
            face: &self.face,
        }
    }
}

fn indices(species: &SpeciesDefinition, active: &[bool], pick: &dyn Fn(&thrum_gen_core::species::StructureDef) -> bool) -> Vec<usize> {
    species.body_plan.structures.iter().enumerate().filter(|(i, s)| active[*i] && pick(s)).map(|(i, _)| i).collect()
}

pub(crate) fn scale(params: &mut [Option<Params>], i: usize, names: &[&str], k: f32) {
    if let Some(p) = params[i].as_mut() {
        for n in names {
            let v = p.get(n);
            p.set(n, v * k);
        }
    }
}

pub(crate) fn set(params: &mut [Option<Params>], i: usize, name: &str, f: &dyn Fn(f32) -> f32) {
    if let Some(p) = params[i].as_mut() {
        let v = p.get(name);
        p.set(name, f(v));
    }
}

const LENS: [&str; 3] = ["upper_length", "lower_length", "foot_length"];

fn fore(role: &str) -> bool {
    role.starts_with("locomotion.front") || role.starts_with("manipulation.")
}

fn hind(role: &str) -> bool {
    role.starts_with("locomotion.hind") || role.starts_with("locomotion.leg")
}

/// Choose the archetype and solve its design into the structure parameters. `None` when the
/// species declares no archetypes.
#[allow(clippy::too_many_arguments)]
pub(crate) fn solve(
    species: &SpeciesDefinition,
    params: &mut [Option<Params>],
    state: &DevelopmentState,
    env: &dyn Fn(&str) -> Option<Fx>,
    art: &Art,
    shape: Shape,
    growth: f32,
    children: &BTreeMap<String, BTreeSet<StructureKind>>,
    applied: &Applied,
) -> Result<Option<Plan>> {
    let Some(arch) = choose(species, &shape) else { return Ok(None) };
    let family = family_of(species)?;
    let young = juvenile_proportions::youth(growth, applied);
    let gesture = Gesture::new(amplified(arch.gesture.map(|q| [q[0].to_f32(), q[1].to_f32()]), art.get("silhouette.gesture")))
        .limited(family.band("nose_pitch").map_or(90.0, |b| b.1 - NOSE_MARGIN), family.band("neck_pitch").unwrap_or((-180.0, 180.0)));
    // The archetype's part designs, with the ones a revision swapped in.
    let mut designs: BTreeMap<String, String> = arch.designs.clone();
    designs.extend(applied.designs.iter().map(|(k, v)| (k.clone(), v.clone())));
    let modules = ModulePlan::new(species, params, &designs);
    let face = crate::library::face::FaceSpec::new(&arch.face, &arch.junctions, applied)?;
    let solver = Solver { species, state, art, shape, growth, children, gesture: gesture.clone(), motif: &arch.motif, plan: &modules, applied, face };
    let motif = arch.motif.clone();
    let gain = |f: &str| feature_gain(&motif, f);

    // Targets: value + band (2n - 1), plus any `design.<target>` phenotype shift.
    let mut target: BTreeMap<String, f32> = BTreeMap::new();
    // Each target as the archetype designs it for this individual (its band and age, without the
    // phenotype's shift or a revision): what a face-table length set on the archetype stands for.
    let mut designed: BTreeMap<String, f32> = BTreeMap::new();
    for (name, t) in &arch.targets {
        if name.starts_with(FAMILY_PREFIX) || name.starts_with(JUVENILE_PREFIX) {
            continue;
        }
        let n = t
            .trait_id
            .as_ref()
            .and_then(|id| {
                let d = species.traits.get(id)?;
                let v = env(&format!("trait.{id}"))?.to_f32();
                let (lo, hi) = (d.min.to_f32(), d.max.to_f32());
                Some(if hi > lo { ((v - lo) / (hi - lo)).clamp(0.0, 1.0) } else { 0.5 })
            })
            .unwrap_or(0.5);
        let shift = env(&format!("p.design.{name}")).map_or(0.0, Fx::to_f32);
        // The young differ by the species' declared offset, fading out as growth reaches 1.
        let offset = juvenile_proportions::target_offset(&family, name, young);
        let base = t.value.to_f32() + t.band.to_f32() * (2.0 * n - 1.0) + offset;
        designed.insert(name.clone(), base);
        target.insert(name.clone(), base + shift);
    }
    // Revised proportions (`ProportionalTo` relations) scale their targets; the family bands still hold.
    for (name, k) in &applied.targets {
        if let Some(t) = target.get_mut(name) {
            *t *= k;
        }
    }
    // Every archetype stays inside the family's trunk depth (the young may be a little rounder).
    if let (Some(td), Some((lo, hi))) = (target.get_mut("trunk_depth"), family.band("trunk_depth")) {
        *td = td.clamp(lo, hi + juvenile_proportions::JUVENILE_DEPTH_ALLOWANCE * young);
    }
    // Adaptation and youth shift the legs, never below the family's shortest.
    if let (Some(c), Some((lo, hi))) = (target.get_mut("leg_clearance"), family.band("leg_clearance")) {
        *c = c.clamp(lo, hi);
    }
    let tg = |name: &str| target.get(name).copied();
    let design = |part: &str| designs.get(part).map(String::as_str).unwrap_or("");
    let structures = &species.body_plan.structures;
    let active: Vec<bool> = params.iter().map(Option::is_some).collect();
    let of_kind = |k: StructureKind| indices(species, &active, &|s| s.kind == k);

    // 1. Part designs and the motif.
    for i in of_kind(StructureKind::Ear) {
        ear::apply_design(params, i, design("ear"));
    }
    for i in of_kind(StructureKind::Horn) {
        horn::apply_design(params, i, design("horn"));
    }
    let plume_gain = gain("tail_plume");
    for i in of_kind(StructureKind::Tail) {
        tail::apply_design(params, i, design("tail"));
        if motif == "tail_plume" {
            set(params, i, "plume", &|v| (v * plume_gain).max(0.85));
            set(params, i, "tuft", &|v| v.max(0.6));
        } else {
            scale(params, i, &["plume"], MOTIF_REST);
        }
    }
    for i in of_kind(StructureKind::Head) {
        skull_muzzle::apply_design(params, i, design("muzzle"));
        // The young have shorter muzzles and larger eyes than their adult proportions give.
        juvenile_proportions::young_head(params, i, &family, young);
    }
    let crest_gain = gain("crest");
    for i in indices(species, &active, &|s| {
        s.kind == StructureKind::Fin && s.parent.as_deref().is_some_and(|p| structures.iter().any(|o| o.id == p && o.kind == StructureKind::Head))
    }) {
        fin::apply_design(params, i, design("crest"));
        scale(params, i, &["height"], crest_gain);
    }
    let ruff_gain = gain("ruff");
    for i in of_kind(StructureKind::Neck) {
        if motif == "crest" {
            set(params, i, "crest", &|_| 0.95);
            set(params, i, "mane", &|v| (v + 0.4).min(1.0));
        } else {
            scale(params, i, &["crest"], MOTIF_REST);
        }
        if motif == "ruff" {
            set(params, i, "ruff", &|v| (v * ruff_gain).max(0.85));
        } else {
            scale(params, i, &["ruff"], MOTIF_REST);
        }
        // A ruff of soft layered fur lobes on a ruff volume (the storybook bib), whatever the motif.
        if design("ruff") == RUFF_LOBES {
            set(params, i, "ruff_lobes", &|_| 1.0);
            // A streamlined (aquatic) neck sheds its coat: the ruff falls with the fusion.
            let fusion = params[i].as_ref().map_or(0.0, |p| p.get("fusion")).clamp(0.0, 1.0);
            set(params, i, "ruff", &|v| v.max(RUFF_LOBES_MIN * (1.0 - fusion)));
        }
    }
    // Detail designs: blunt oval nails instead of claws, toe lobes on the paws, a tail carried up
    // in a curl with a tip of fur lobes, a smiling lip line, a large nose pad, wide-set eyes.
    for i in of_kind(StructureKind::Limb) {
        if design("nail") == "oval" {
            set(params, i, "nail", &|_| 1.0);
        }
        if design("toes") == "lobed" {
            set(params, i, "toe_lobes", &|_| 1.0);
        }
        if design("stance") == "columns" {
            set(params, i, "upright", &|_| 1.0);
        }
        if design("fur") == "lobes" {
            set(params, i, "lobes", &|_| 1.0);
        }
    }
    for i in of_kind(StructureKind::Tail) {
        tail::apply_carriage(params, i, design("tail_carriage"));
        if design("fur") == "lobes" {
            set(params, i, "lobes", &|_| 1.0);
        }
    }
    for i in of_kind(StructureKind::Head) {
        skull_muzzle::apply_face(params, i, design("mouth"), design("nose"), design("eyes"));
    }

    // 2. Hind to fore limb length.
    let fores = indices(species, &active, &|s| s.kind == StructureKind::Limb && fore(&s.role));
    let hinds = indices(species, &active, &|s| s.kind == StructureKind::Limb && hind(&s.role));
    let chain = |params: &[Option<Params>], i: usize| params[i].as_ref().map_or(0.0, |p| LENS.iter().map(|n| p.get(n)).sum::<f32>());
    if let (Some(r), Some(&f), Some(&h)) = (tg("hind_fore"), fores.first(), hinds.first()) {
        let (cf, ch) = (chain(params, f), chain(params, h));
        if cf > 0.0 && ch > 0.0 {
            let k = (r * cf / ch).clamp(0.4, 2.5);
            for &i in &hinds {
                scale(params, i, &LENS, k);
            }
        }
    }

    // 3. Trunk depth, then the haunch against the chest. A closed loop on the trunk as built:
    //    the haunch is a section-area ratio that the belly sections share, so one shot cannot
    //    reach it; the hip scale is bounded and any remainder goes to the belly.
    let torso_i = of_kind(StructureKind::Torso).first().copied();
    if let Some(ti) = torso_i {
        let mut hip_total = 1.0f32;
        // The first pass is the plain one-shot solve; later passes only refine what is still
        // clearly off, so ratios that were already close are left as they were.
        for pass in 0..6 {
            let g = solver.probe(params)?;
            let Some(m) = torso_measure(&g) else { break };
            let mut settled = true;
            let slack: f32 = if pass == 0 { 0.0 } else { 0.06 };
            if let Some(td) = tg("trunk_depth") {
                let f = (td * m.length / m.chest_depth.max(1e-6)).clamp(0.5, 2.0);
                if (f - 1.0).abs() > slack.max(0.005) {
                    scale(params, ti, &["chest_depth", "belly_depth", "hip_depth"], f);
                    settled = false;
                }
            }
            if let (Some(c), Some(hm)) = (tg("chest_mass"), tg("haunch_mass")) {
                let want = hm / c.max(1e-6);
                let k = (want / (m.haunch_area / m.chest_area.max(1e-9)).max(1e-9)).max(0.0).sqrt().clamp(0.6, 1.6);
                if (k - 1.0).abs() > (slack * 0.5).max(0.005) {
                    let next = (hip_total * k).clamp(0.6, 1.6);
                    let applied = next / hip_total;
                    scale(params, ti, &["hip_width", "hip_depth"], applied);
                    hip_total = next;
                    let rest = k / applied;
                    if pass > 0 && (rest - 1.0).abs() > 0.01 {
                        scale(params, ti, &["belly_width", "belly_depth"], rest.clamp(0.8, 1.25));
                    }
                    settled = false;
                }
            }
            if settled {
                break;
            }
        }
    }

    // 4. Leg length for the clearance under the belly (two corrective passes).
    let supports = indices(species, &active, &|s| s.kind == StructureKind::Limb && is_support(&s.role));
    // Limb girth (upper limb width over trunk depth) and a floor on limb muscle, so a lean
    // archetype still shows shoulder and thigh masses tapering to fine lower limbs.
    let limbs = indices(species, &active, &|s| s.kind == StructureKind::Limb);
    if let (Some(lg), Some(&lead)) = (tg("limb_girth"), supports.first()) {
        let g = solver.probe(params)?;
        if let (Some(m), Some(p)) = (torso_measure(&g), params[lead].as_ref()) {
            let girth = (art.prop("limb_girth") * shape.girth()).max(1e-6);
            let uw = p.get("upper_width");
            if uw > 1e-6 {
                let k = (lg * m.chest_depth / girth / uw).clamp(0.6, 2.5);
                for &i in &limbs {
                    scale(params, i, &["upper_width"], k);
                    scale(params, i, &["lower_width"], k.sqrt());
                }
            }
        }
    }
    if let Some(lm) = tg("limb_muscle") {
        for &i in &limbs {
            set(params, i, "muscle", &|v| v.max(lm));
        }
    }
    let load = BTreeMap::new();
    let mut withers = 0.0;
    if let (Some(c), Some(&lead)) = (tg("leg_clearance"), supports.first()) {
        let c = c.clamp(0.1, 0.85);
        // Three passes, then more only while they are converging (a floored foot bone makes the
        // standing height non-linear in the leg scale): small steps, each smaller than the last.
        let mut last_step = f32::MAX;
        for pass in 0..10 {
            let g = solver.probe(params)?;
            let (Some(w), Some(b)) = (g.landmarks.get("withers"), g.landmarks.get("navel")) else { break };
            let (w, b) = (w.position[1], b.position[1]);
            let ctx = solver.ctx(&load);
            let role = &structures[lead].role;
            let Some(p) = params[lead].as_ref() else { break };
            let h = limb_height(p, role, &ctx);
            let mut zero = p.clone();
            for n in LENS {
                zero.set(n, 0.0);
            }
            let drop = limb_height(&zero, role, &ctx);
            let (a, under) = (w - h, h - b);
            let want = (under + c * a) / (1.0 - c);
            let k = ((want - drop) / (h - drop).max(1e-6)).clamp(0.4, 3.0);
            let step = (k - 1.0).abs();
            if pass >= 3 && (!(1e-6..=0.02).contains(&step) || step >= last_step) {
                break;
            }
            last_step = step;
            for &i in &supports {
                scale(params, i, &LENS, k);
            }
        }
    }
    // The family keeps the belly's height over the chest's depth inside its band: the legs are
    // shortened or lengthened (with a margin from the edges) until the belly stands inside it.
    if let (Some((lo, hi)), Some(&lead)) = (family.band("clearance_depth"), supports.first()) {
        for _ in 0..3 {
            let g = solver.probe(params)?;
            let (Some(navel), Some(m)) = (g.landmarks.get("navel"), torso_measure(&g)) else { break };
            let (b, depth) = (navel.position[1], m.chest_depth.max(1e-6));
            let now = b / depth;
            let want = now.clamp(lo * (1.0 + FAMILY_MARGIN), hi * (1.0 - FAMILY_MARGIN));
            if (want - now).abs() < 1e-3 * want {
                break;
            }
            let ctx = solver.ctx(&load);
            let role = &structures[lead].role;
            let Some(p) = params[lead].as_ref() else { break };
            let h = limb_height(p, role, &ctx);
            let mut zero = p.clone();
            for n in LENS {
                zero.set(n, 0.0);
            }
            let drop = limb_height(&zero, role, &ctx);
            // The belly stands `h - under` high; keep the part of the leg under the trunk.
            let under = h - b;
            let k = ((want * depth + under - drop) / (h - drop).max(1e-6)).clamp(0.4, 3.0);
            for &i in &supports {
                scale(params, i, &LENS, k);
            }
        }
    }
    // Limbs that do not support (a biped's arms) keep the hind/fore ratio against the solved legs.
    if let (Some(r), Some(&h)) = (tg("hind_fore"), hinds.first()) {
        let ch = chain(params, h);
        for &i in &fores {
            let cf = chain(params, i);
            if !is_support(&structures[i].role) && cf > 0.0 && r > 0.0 {
                scale(params, i, &LENS, (ch / r / cf).clamp(0.3, 3.0));
            }
        }
    }
    let g = solver.probe(params)?;
    if let Some(w) = g.landmarks.get("withers") {
        withers = w.position[1];
    }
    let trunk_len = torso_measure(&g).map_or(0.0, |m| m.length);

    // 5. Neck from the trunk.
    if let Some(nt) = tg("neck_trunk") {
        for i in of_kind(StructureKind::Neck) {
            set(params, i, "length", &|_| (nt * trunk_len / shape.neck_length()).max(0.01));
        }
    }

    // 6. Head length from heads-tall, then its volume from the mass rhythm (design space:
    //    art direction scales the head afterwards).
    let hs = art.head(growth).max(1e-6);
    let ctx_load = BTreeMap::new();
    let mut head_chain = 0.0;
    for i in of_kind(StructureKind::Head) {
        let ctx = solver.ctx(&ctx_load);
        let Some(p) = params[i].as_ref() else { continue };
        let cur = skull_muzzle::chain_length(p, &ctx) / hs;
        if let (Some(t), true) = (tg("heads_tall"), withers > 0.0) {
            let mut want = withers / t.max(0.5);
            // The family keeps the head in proportion to the trunk (the young may carry a bigger one).
            if let (Some((lo, hi)), true) = (family.band("head_trunk"), trunk_len > 0.0) {
                want = want.clamp(
                    lo * (1.0 + FAMILY_MARGIN) * trunk_len,
                    hi * (1.0 - FAMILY_MARGIN) * (1.0 + juvenile_proportions::JUVENILE_HEAD_ALLOWANCE * young) * trunk_len,
                );
            }
            let k = (want / cur.max(1e-6)).clamp(0.4, 2.5);
            scale(params, i, &["length", "width", "height", "muzzle_length", "muzzle_width", "muzzle_height", "eye_size"], k);
        }
        let Some(p) = params[i].as_ref() else { continue };
        head_chain = skull_muzzle::chain_length(p, &ctx) / hs;
        if let (Some(c), Some(hm), Some(m)) = (tg("chest_mass"), tg("head_mass"), torso_measure(&g)) {
            let want = hm / c.max(1e-6) * (m.chest_area * 0.5 * m.length);
            // Refine the head's volume (its floors make one shot inexact), within the same
            // overall bound as the one-shot solve: the skull is never scaled beyond 0.7..1.4.
            let mut total = 1.0f32;
            for pass in 0..4 {
                let Some(p) = params[i].as_ref() else { break };
                // The head as its proportions build it, before the `muzzle.length` correction: the
                // head's size never follows the muzzle's length.
                let piece = skull_muzzle::head_with(p, Vec3::ZERO, 1.0, false, &ctx, None);
                let root = piece.landmarks.iter().find(|l| l.0 == "muzzle.root").map(|l| l.1);
                let vol: f32 = head_volume(&piece.segments, root) / (hs * hs * hs);
                let k = (want / vol.max(1e-12)).max(0.0).sqrt();
                let next = (total * k).clamp(0.7, 1.4);
                let applied = next / total;
                if (applied - 1.0).abs() < if pass == 0 { 0.005 } else { 0.03 } {
                    break;
                }
                scale(params, i, &["width", "height", "muzzle_width", "muzzle_height"], applied);
                total = next;
            }
        }
        // Eye size from its archetype target: eyeball diameter over the skull's width in design
        // space (the art direction's eye exaggeration applies on top, as it does to every eye),
        // the young keeping their larger eyes.
        if let Some(eh) = tg("eye_head") {
            let w = params[i].as_ref().map_or(0.0, |p| p.get("width"));
            let young_k = (1.0 + family.young("eye_size") * young).max(0.3);
            let want = (eh * w * young_k).max(0.005);
            set(params, i, "eye_size", &|_| want);
        }
    }

    // 6b. The neck's taper: its width at the poll over its own width (the neck's `poll`), the
    //     archetype's shape of the neck; it scales with whatever width the neck is given.
    if let Some(nt) = tg("neck_taper") {
        for i in of_kind(StructureKind::Neck) {
            set(params, i, "poll", &|_| nt.clamp(0.3, 1.2));
        }
    }

    // 7. Tail, ears and horns. The crest keeps a visible height whatever the archetype holds back.
    for i in indices(species, &active, &|s| {
        s.kind == StructureKind::Fin && s.parent.as_deref().is_some_and(|p| structures.iter().any(|o| o.id == p && o.kind == StructureKind::Head))
    }) {
        set(params, i, "height", &|v| v.max(MIN_VISIBLE_CREST * head_chain * hs));
    }
    if let Some(tb) = tg("tail_body") {
        for i in of_kind(StructureKind::Tail) {
            set(params, i, "length", &|_| (tb * trunk_len / shape.tail_length()).max(0.01));
        }
    }
    if let Some(eh) = tg("ear_head") {
        let want = eh * gain("ears") * head_chain / (art.prop("ear") * shape.ear_length());
        // Long ears widen less than they lengthen, and open outward with their length so the
        // tips diverge instead of meeting over the crown.
        let rel = if head_chain > 0.0 { want * art.prop("ear") * shape.ear_length() / head_chain } else { 0.0 };
        let open = 25.0 * (rel - 0.7).clamp(0.0, 1.5);
        for i in of_kind(StructureKind::Ear) {
            let old = params[i].as_ref().map_or(0.0, |p| p.get("length"));
            if old > 0.0 && want > 0.0 {
                let k = want.max(1e-3) / old;
                scale(params, i, &["length"], k);
                scale(params, i, &["width"], k.sqrt());
                set(params, i, "splay", &|v| v + open);
            }
            // How far adaptation and revisions moved the archetype's ear length: a face-table
            // `ear.length` is the archetype's design and follows the same move.
            if let Some(base) = designed.get("ear_head").copied().filter(|b| *b > 1e-6) {
                set(params, i, "length_shift", &|_| (eh / base).max(0.05));
            }
        }
    }
    if let Some(hh) = tg("horn_head") {
        let maturity = ((growth - 0.5) * 2.2 + 0.3).clamp(0.15, 1.0);
        // Held back or not yet grown, a horn never falls below a visible minimum of the head.
        let designed = (hh * gain("horns") * maturity).max(MIN_VISIBLE_HORN);
        let want = (designed * head_chain / shape.horn_length()).max(0.012);
        for i in of_kind(StructureKind::Horn) {
            let old = params[i].as_ref().map_or(0.0, |p| p.get("length"));
            set(params, i, "length", &|_| want);
            if old > 0.0 {
                scale(params, i, &["base_width"], (want / old).sqrt().clamp(0.6, 1.8));
            }
        }
    }

    // 8. Re-project the hind/fore ratio on the limbs as built: whatever the earlier steps and
    //    their bounds left, the arms (limbs that do not support) are rescaled so the measured
    //    ratio meets its target. The legs keep carrying the body.
    if let Some(r) = tg("hind_fore").filter(|r| *r > 0.0) {
        let free: Vec<usize> = fores.iter().copied().filter(|&i| !is_support(&structures[i].role)).collect();
        if !free.is_empty() {
            for _ in 0..2 {
                let g = solver.probe(params)?;
                let limb = |pick: fn(&str) -> bool| crate::design::chain(&g, &|n| n.kind == StructureKind::Limb && pick(&n.role));
                let (Some(f), Some(h)) = (limb(fore), limb(hind)) else { break };
                if f <= 1e-6 || ((h / f) / r - 1.0).abs() < 0.02 {
                    break;
                }
                let k = ((h / f) / r).clamp(0.05, 20.0);
                for &i in &free {
                    scale(params, i, &LENS, k);
                }
            }
        }
    }

    let face = solver.face.clone();
    Ok(Some(Plan { archetype: arch.id.clone(), motif, designs, gesture, modules, face }))
}

/// The head's volume as its bones' frusta. A muzzle hung below the skull's end (`muzzle.root`)
/// counts from its own root, so lowering it never changes the head's size.
fn head_volume(segments: &[thrum_gen_core::Segment], root: Option<Vec3>) -> f32 {
    segments
        .iter()
        .enumerate()
        .map(|(k, s)| match (k, root) {
            (1, Some(r)) => {
                let mut m = s.clone();
                m.start = r.to_array();
                frustum(&m)
            }
            _ => frustum(s),
        })
        .sum()
}

fn frustum(s: &thrum_gen_core::Segment) -> f32 {
    let l = crate::geom::segment_length(s);
    let a0 = section_area(s.radii_start, &s.shape_start);
    let a1 = section_area(s.radii_end, &s.shape_end);
    l / 3.0 * (a0 + (a0 * a1).max(0.0).sqrt() + a1)
}

pub(crate) struct TrunkMeasure {
    pub length: f32,
    pub chest_depth: f32,
    pub chest_area: f32,
    pub haunch_area: f32,
}

/// Chest (front half) and haunch (rear fifth) of the torso as built.
pub(crate) fn torso_measure(g: &AnatomyGraph) -> Option<TrunkMeasure> {
    let t = g.nodes.iter().find(|n| n.kind == StructureKind::Torso)?;
    let n = t.segments.len();
    let mut joints = Vec::with_capacity(n + 1);
    for (i, s) in t.segments.iter().enumerate() {
        joints.push((i as f32 / n as f32, s.radii_start, s.shape_start));
        if i + 1 == n {
            joints.push((1.0, s.radii_end, s.shape_end));
        }
    }
    let depth = |r: [f32; 2], sh: &thrum_gen_core::SectionShape| r[1] * (sh.dorsal + sh.ventral);
    let chest_depth = joints.iter().filter(|j| j.0 >= 0.5).map(|j| depth(j.1, &j.2)).fold(0.0f32, f32::max);
    let chest_area = joints.iter().filter(|j| j.0 >= 0.5).map(|j| section_area(j.1, &j.2)).fold(0.0f32, f32::max);
    let haunch_area = joints.iter().filter(|j| j.0 <= 0.3).map(|j| section_area(j.1, &j.2)).fold(0.0f32, f32::max);
    Some(TrunkMeasure { length: t.chain_length(), chest_depth, chest_area, haunch_area })
}

fn chain(g: &AnatomyGraph, pick: &dyn Fn(&AnatomyNode) -> bool) -> Option<f32> {
    g.nodes.iter().find(|n| pick(n)).map(|n| n.chain_length())
}

/// The solved ratios measured back from a built graph. Head-related ratios are taken in design
/// space: the art direction's head and ear multipliers are divided out.
pub(crate) fn measure(g: &AnatomyGraph) -> BTreeMap<String, f32> {
    let mut out = BTreeMap::new();
    let lm = |name: &str| g.landmarks.get(name).map(|l| Vec3::from_array(l.position));
    let art = |k: &str, d: f32| g.art.get(k).copied().unwrap_or(d);
    let growth = g.nodes.iter().find(|n| n.kind == StructureKind::Head).map_or(1.0, |n| n.growth);
    let hs = (1.0 + (art("proportion.head", 1.0) - 1.0) * (1.0 + art("proportion.juvenile_boost", 0.0) * (1.0 - growth.clamp(0.0, 1.0)))).max(0.2);
    let ear_art = art("proportion.ear", 1.0).max(0.1);
    let trunk = torso_measure(g);
    let head = g.nodes.iter().find(|n| n.kind == StructureKind::Head);
    let head_chain = head.map(|n| n.chain_length() / hs);
    let withers = lm("withers");
    if let (Some(w), Some(b)) = (withers, lm("navel")) {
        if w.y > 1e-6 {
            out.insert("leg_clearance".to_string(), b.y / w.y);
        }
    }
    if let Some(m) = &trunk {
        out.insert("trunk_depth".to_string(), m.chest_depth / m.length.max(1e-6));
        out.insert("chest_mass".to_string(), 1.0);
        out.insert("haunch_mass".to_string(), m.haunch_area / m.chest_area.max(1e-9));
        if let Some(h) = head {
            let root = g.landmarks.get("muzzle.root").map(|l| Vec3::from_array(l.position));
            let vol: f32 = head_volume(&h.segments, root) / (hs * hs * hs);
            out.insert("head_mass".to_string(), vol / (m.chest_area * 0.5 * m.length).max(1e-12));
        }
        if let Some(n) = chain(g, &|n| n.kind == StructureKind::Neck) {
            out.insert("neck_trunk".to_string(), n / m.length.max(1e-6));
        }
        if let Some(t) = chain(g, &|n| n.kind == StructureKind::Tail) {
            out.insert("tail_body".to_string(), t / m.length.max(1e-6));
        }
    }
    if let (Some(w), Some(hc)) = (withers, head_chain) {
        out.insert("heads_tall".to_string(), w.y / hc.max(1e-6));
    }
    // The eyeball's diameter over the skull width (the face vocabulary's `eye.diameter`).
    let eyeball = g.nodes.iter().flat_map(|n| n.parts.iter()).find(|p| p.kind == thrum_gen_core::PartKind::Eyeball);
    if let (Some(hw), Some(ball)) = (g.face.get("skull.width"), eyeball) {
        if *hw > 0.0 {
            out.insert("eye_diameter".to_string(), 2.0 * ball.size[0] / hw);
        }
    }
    if let Some(hc) = head_chain {
        if let Some(e) = chain(g, &|n| n.kind == StructureKind::Ear) {
            out.insert("ear_head".to_string(), e / ear_art / hc.max(1e-6));
        }
        if let Some(h) = chain(g, &|n| n.kind == StructureKind::Horn) {
            out.insert("horn_head".to_string(), h / hc.max(1e-6));
        }
    }
    let limb = |pick: fn(&str) -> bool| chain(g, &|n| n.kind == StructureKind::Limb && pick(&n.role));
    if let (Some(f), Some(h)) = (limb(fore), limb(hind)) {
        out.insert("hind_fore".to_string(), h / f.max(1e-6));
    }
    if let (Some(m), Some(n)) = (&trunk, g.nodes.iter().find(|n| n.kind == StructureKind::Limb && fore(&n.role))) {
        if let Some(s) = n.segments.first() {
            out.insert("limb_girth".to_string(), 2.0 * s.radii_start[0] / m.chest_depth.max(1e-6));
        }
    }
    if let (Some(w), Some(p)) = (withers, lm("poll")) {
        if w.y > 1e-6 {
            out.insert("head_height".to_string(), p.y / w.y);
        }
    }
    if let (Some(m), Some(hc)) = (&trunk, head_chain) {
        out.insert("head_trunk".to_string(), hc / m.length.max(1e-6));
    }
    if let (Some(m), Some(b)) = (&trunk, lm("navel")) {
        out.insert("clearance_depth".to_string(), b.y / m.chest_depth.max(1e-6));
    }
    if let (Some(m), Some(n)) = (&trunk, g.nodes.iter().find(|n| n.kind == StructureKind::Limb && is_support(&n.role))) {
        out.insert("leg_depth".to_string(), n.chain_length() / m.chest_depth.max(1e-6));
    }
    // The muzzle axis at rest, in degrees above horizontal.
    if let Some(m) = head.and_then(|h| h.segments.get(1)) {
        // From the muzzle's own root (`muzzle.root`, when it hangs below the skull's end).
        let start = lm("muzzle.root").unwrap_or(Vec3::from_array(m.start));
        let d = Vec3::from_array(m.end) - start;
        out.insert("nose_pitch".to_string(), d.y.atan2((d.x * d.x + d.z * d.z).sqrt().max(1e-9)).to_degrees());
    }
    // The neck's full width at the poll over the realized skull width.
    if let (Some(n), Some(hw)) = (g.nodes.iter().find(|n| n.kind == StructureKind::Neck), g.face.get("skull.width")) {
        if let (Some(s), true) = (n.segments.last(), *hw > 0.0) {
            out.insert("neck_head".to_string(), 2.0 * s.radii_end[0] / hw);
        }
    }
    if let Some(n) = g.nodes.iter().find(|n| n.kind == StructureKind::Neck) {
        if let (Some(a), Some(b)) = (n.segments.first(), n.segments.last()) {
            let d = Vec3::from_array(b.end) - Vec3::from_array(a.start);
            out.insert("neck_angle".to_string(), d.y.atan2(d.z.abs().max(1e-9)).to_degrees());
        }
    }
    out
}
