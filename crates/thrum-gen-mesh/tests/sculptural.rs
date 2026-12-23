//! Acceptance tests for sculptural anatomy (docs/sculptural-anatomy.md, section 10).
//!
//! A test that cannot pass yet is ignored with the reason; the implementation un-ignores them one
//! by one as the vertical slice lands (docs/sculptural-anatomy.md, section 9). The measures the
//! tests call (`enclosure`, `junction`, `silhouette`, ...) are those of section 8 of that document,
//! read from the evaluation harness (`thrum_gen_runtime::evaluation`, the `eval form` command) on the
//! mesh; the harness reads the head form's junction bands from the mesh groups `junction.<id>`.
//!
//! Units: `re` eyeball radius, `fu` the face unit (0.1365 head widths, `head_form::FACE_UNIT`),
//! `hw` head width. Displacements are measured on the final Medium mesh with vertex
//! correspondence (the face cage's topology is fixed).

use glam::Vec3;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use thrum_gen_anatomy::compile_anatomy;
use thrum_gen_core::expr::eval_str;
use thrum_gen_core::{fx, AnatomyGraph, ArtDirection, DevelopmentState, FeatureActivation, Fx, MeshData, MeshQuality, Phenotype, SpeciesDefinition};
use thrum_gen_design::head_form::{HeadForm, FACE_UNIT};
use thrum_gen_design::junction::Scale;
use thrum_gen_mesh::synthesize_mesh;
use thrum_gen_runtime::evaluation::{self, EvalOptions, Evaluation};

// ------------------------------------------------------------------ the soft dog

fn species() -> SpeciesDefinition {
    serde_json::from_str(include_str!("../../../assets/gen/species/quadruped.json")).expect("species parses")
}

fn storybook() -> ArtDirection {
    serde_json::from_str(include_str!("../../../assets/gen/art/default.json")).expect("art direction parses")
}

struct Env {
    traits: BTreeMap<String, Fx>,
    shape: BTreeMap<String, Fx>,
    features: BTreeSet<String>,
    phenotype: Phenotype,
}

impl Env {
    fn lookup(&self, name: &str) -> Option<Fx> {
        if let Some(axis) = name.strip_prefix("trait.shape.").or_else(|| name.strip_prefix("shape.")) {
            return self.shape.get(axis).copied();
        }
        if let Some(t) = name.strip_prefix("trait.") {
            return self.traits.get(t).copied();
        }
        if let Some(p) = name.strip_prefix("p.") {
            return self.phenotype.get(p).copied();
        }
        if let Some(f) = name.strip_prefix("feature.") {
            return Some(if self.features.contains(f) { Fx::ONE } else { Fx::ZERO });
        }
        if ["adapt.", "cond.", "temp.", "injury.", "stage.", "social.", "skill."].iter().any(|p| name.starts_with(p)) {
            return Some(Fx::ZERO);
        }
        match name {
            "growth" | "age" => Some(Fx::ONE),
            "elder" => Some(Fx::ZERO),
            "nutrition" => Some(Fx::ONE),
            _ => None,
        }
    }
}

/// An edit of the soft archetype: face vocabulary values and archetype targets.
#[derive(Clone, Default)]
struct Edit {
    face: Vec<(&'static str, f64)>,
    targets: Vec<(&'static str, f64)>,
}

impl Edit {
    fn face(key: &'static str, value: f64) -> Edit {
        Edit { face: vec![(key, value)], ..Default::default() }
    }
    fn target(key: &'static str, value: f64) -> Edit {
        Edit { targets: vec![(key, value)], ..Default::default() }
    }
}

/// The soft adult (the dog's archetype at its traits' midpoints) with `edit` applied.
fn soft(edit: &Edit) -> AnatomyGraph {
    let mut sp = species();
    let arch = sp.archetypes.iter_mut().find(|a| a.id == "soft").expect("a soft archetype");
    for (k, v) in &edit.face {
        arch.face.insert(k.to_string(), fx(*v));
    }
    for (k, v) in &edit.targets {
        arch.targets.get_mut(*k).unwrap_or_else(|| panic!("a `{k}` target")).value = fx(*v);
    }
    adult(&sp, "soft")
}

/// The theropod's adult: its first archetype, which selects the face cage's head (the long jaw of
/// docs/head-sculpt.md section 9), at its traits' midpoints.
fn theropod() -> AnatomyGraph {
    let sp: SpeciesDefinition = serde_json::from_str(include_str!("../../../assets/gen/species/theropod.json")).expect("the theropod parses");
    let family = sp.archetypes[0].id.clone();
    adult(&sp, &family)
}

/// The adult of `family` at its traits' midpoints.
fn adult(sp: &SpeciesDefinition, family: &str) -> AnatomyGraph {
    let lang = sp.shape_language.as_ref().expect("a shape language");
    let fam = lang.families.iter().find(|f| f.id == family).expect("the family");
    let shape: BTreeMap<String, Fx> = lang.axes.iter().map(|a| (a.clone(), fam.values.get(a).copied().unwrap_or(Fx::HALF))).collect();
    let traits: BTreeMap<String, Fx> = sp.traits.iter().map(|(k, d)| (k.clone(), Fx::lerp(d.min, d.max, Fx::HALF))).collect();
    let features: BTreeSet<String> =
        ["weaning", "puberty", "maturity"].iter().filter(|id| sp.features.iter().any(|f| &f.id == *id)).map(|s| s.to_string()).collect();
    let mut e = Env { traits, shape, features, phenotype: Phenotype::new() };
    for p in &sp.phenotype {
        let v = eval_str(&p.expr, &|n| e.lookup(n)).unwrap_or_else(|err| panic!("phenotype `{}`: {err}", p.id));
        e.phenotype.insert(p.id.clone(), v.clamp(p.min, p.max));
    }
    let mut state = DevelopmentState::default();
    for f in &e.features {
        state.features.insert(f.clone(), FeatureActivation { tick: 0, event_id: format!("ev-{f}") });
    }
    compile_anatomy(sp, &e.phenotype, &|n| e.lookup(n), &state, &storybook()).unwrap_or_else(|err| panic!("{err} {:?}", err.diagnostics))
}

fn mesh(g: &AnatomyGraph) -> MeshData {
    synthesize_mesh(g, MeshQuality::Medium).expect("the soft dog meshes")
}

fn form(g: &AnatomyGraph) -> HeadForm {
    HeadForm::from_graph(g).expect("the soft dog has a head form")
}

/// Units of one head: eyeball radius and face unit (metres).
fn units(g: &AnatomyGraph) -> (f32, f32) {
    let f = form(g);
    (f.re, FACE_UNIT * f.hw)
}

// ------------------------------------------------------------------ probes and measures
//
// Probes are named points or loops on the final mesh, found through the mesh's cage groups
// (`MeshData::groups`) and the head frame. Measures are docs/sculptural-anatomy.md section 8.

/// Head-frame direction of a probe's displacement that the tests read.
#[derive(Clone, Copy, Debug)]
enum Axis {
    /// Away from the left eye's gaze axis, in the plane square to the gaze.
    RadialFromGaze,
    /// Head-frame up.
    Up,
    /// Head-frame out (away from the midline).
    Out,
    /// Along the probe's own mean surface normal.
    Normal,
}

/// Signed displacement of a probe between two meshes of the same topology, along `axis`
/// (section 8.8, response probes): `orbit_boundary`, `lid.upper.rim`, `lid.lower.rim`,
/// `lid.upper.crease`, `brow.underside`, `cheek.upper`, `cheek.peak`, `junction.cheek_muzzle`,
/// `mouth.corner`, `nose.tip`, `crown`, `occiput`, `chin`.
///
/// Each probe is a set of vertices chosen on `a` (vertex correspondence carries it to `b`): a mesh
/// group (weight at least 0.5 unless stated), the lowest (highest) vertex of a group above (below)
/// the gaze axis, or the head vertex nearest a landmark of `g`. Directions are read in `g`'s head
/// frame (`x` the creature's left, `z` up). `RadialFromGaze` is the change of the probe vertices'
/// mean distance from the left eye's gaze axis.
fn probe_shift(a: &MeshData, b: &MeshData, g: &AnatomyGraph, probe: &str, axis: Axis) -> f32 {
    let f = form(g);
    let fr = f.frame;
    let ha = |v: u32| fr.to_head(Vec3::from_array(a.positions[v as usize]));
    let hb = |v: u32| fr.to_head(Vec3::from_array(b.positions[v as usize]));
    let group = |name: &str, lo: f32| -> Vec<u32> {
        a.groups.get(name).unwrap_or_else(|| panic!("mesh group `{name}`")).iter().filter(|x| x.1 >= lo).map(|x| x.0).collect()
    };
    let (c, gz) = (f.eye, f.gaze);
    let up_of = |p: Vec3| (p - c).z;
    let nearest = |p: Vec3| -> u32 {
        let lp = fr.to_head(p);
        let cage = group("cage", 0.5);
        *cage.iter().min_by(|x, y| (ha(**x) - lp).length().total_cmp(&(ha(**y) - lp).length())).expect("a head vertex")
    };
    let lm = |n: &str| Vec3::from_array(g.landmarks.get(n).unwrap_or_else(|| panic!("landmark `{n}`")).position);
    let verts: Vec<u32> = match probe {
        "orbit_boundary" => group("orbit_rim.left", 0.5),
        "lid.upper.rim" => group("lid.upper.rim.left", 0.5),
        "lid.lower.rim" => group("lid.lower.rim.left", 0.5),
        "lid.upper.crease" => group("lid.upper.crease.left", 0.5),
        "brow.underside" => {
            let v = group("brow.left", 0.5).into_iter().filter(|v| up_of(ha(*v)) > 0.0).min_by(|x, y| up_of(ha(*x)).total_cmp(&up_of(ha(*y))));
            vec![v.expect("a brow vertex above the gaze axis")]
        }
        "cheek.upper" => {
            let v = group("cheek.left", 0.5).into_iter().filter(|v| up_of(ha(*v)) < 0.0).max_by(|x, y| up_of(ha(*x)).total_cmp(&up_of(ha(*y))));
            vec![v.expect("a cheek vertex below the gaze axis")]
        }
        "cheek.peak" => vec![nearest(lm("cheek.left.peak"))],
        "junction.cheek_muzzle" => group("junction.cheek_muzzle.left", 0.5),
        "muzzle.root.side" => group("muzzle_side.left", 0.5),
        "mouth.corner" => group("mouth_corner.left", 1.0),
        "nose.tip" | "crown" | "occiput" | "chin" => vec![nearest(lm(probe))],
        _ => panic!("no probe `{probe}`"),
    };
    assert!(!verts.is_empty(), "probe `{probe}` has vertices");
    let n = verts.len() as f32;
    let mean = |h: &dyn Fn(u32) -> Vec3| verts.iter().fold(Vec3::ZERO, |m, v| m + h(*v)) / n;
    let radial = |p: Vec3| {
        let d = p - c;
        (d - gz * d.dot(gz)).length()
    };
    match axis {
        Axis::RadialFromGaze => verts.iter().map(|v| radial(hb(*v)) - radial(ha(*v))).sum::<f32>() / n,
        Axis::Up => (mean(&hb) - mean(&ha)).z,
        Axis::Out => (mean(&hb) - mean(&ha)).x,
        Axis::Normal => {
            // The probe's mean surface normal on `a`.
            let nrm = verts.iter().fold(Vec3::ZERO, |m, v| m + fr.dir_head(Vec3::from_array(a.normals[*v as usize]))).normalize_or_zero();
            (mean(&hb) - mean(&ha)).dot(nrm)
        }
    }
}

/// Mean distance of a probe group's vertices (weight at least 0.5) from the left eye's gaze axis.
fn probe_radial(m: &MeshData, g: &AnatomyGraph, group: &str) -> f32 {
    let f = form(g);
    let (c, gz) = (f.eye, f.gaze);
    let verts: Vec<u32> = m.groups.get(&format!("{group}.left")).expect("probe group").iter().filter(|x| x.1 >= 0.5).map(|x| x.0).collect();
    verts
        .iter()
        .map(|v| {
            let d = f.frame.to_head(Vec3::from_array(m.positions[*v as usize])) - c;
            (d - gz * d.dot(gz)).length()
        })
        .sum::<f32>()
        / verts.len().max(1) as f32
}

/// The evaluation harness on a mesh of `g` (docs/sculptural-anatomy.md section 8; `eval form`).
fn evaluate_with(m: &MeshData, g: &AnatomyGraph, opts: &EvalOptions) -> Evaluation {
    evaluation::evaluate(&evaluation::input_of_mesh(m, g, MeshQuality::Medium, "soft"), opts)
}

fn evaluate(m: &MeshData, g: &AnatomyGraph) -> Evaluation {
    evaluate_with(m, g, &EvalOptions { silhouette_px: 512, ..Default::default() })
}

fn row(e: &Evaluation, key: &str) -> Option<f32> {
    e.rows.iter().find(|c| c.row.key == key).and_then(|c| c.row.value).map(|v| v as f32)
}

/// Enclosure of the left eyeball (section 8.1).
struct Enclosure {
    /// Covered share of the ball's front hemisphere, 0..1.
    fraction: f32,
    /// Opening's height and width (eye radii) as seen along the gaze.
    opening_height: f32,
    /// Most proud direction round the gaze (eye radii past the surrounding surface; reported, not
    /// gated since step 4).
    #[allow(dead_code)]
    max_proud: f32,
    /// The lid margin's largest gap to the ball round the eye (eye radii).
    margin_gap: f32,
    /// The largest collar (ring) and hollow (trench) in the skin round the lids (eye radii).
    ring: f32,
    trench: f32,
}

fn enclosure_of(e: &Evaluation) -> Enclosure {
    let eye: &Value = e.json["coherence"]["enclosure"]["eyes"].as_array().and_then(|a| a.iter().find(|x| x["side"] == "left")).expect("the left eye");
    Enclosure {
        fraction: row(e, "eye.left.enclosure").expect("enclosure"),
        opening_height: eye["opening_height_re"].as_f64().expect("opening height") as f32,
        max_proud: row(e, "eye.left.proud_max").expect("proud"),
        margin_gap: row(e, "eye.left.margin_gap_max").unwrap_or(f32::INFINITY),
        ring: row(e, "eye.left.ring_max").expect("ring"),
        trench: row(e, "eye.left.trench_max").expect("trench"),
    }
}

fn enclosure(m: &MeshData, g: &AnatomyGraph) -> Enclosure {
    enclosure_of(&evaluate(m, g))
}

/// Whether an eye is enclosed (docs/sculptural-anatomy.md 8.1 and 10.1c as corrected in step 4):
/// the lids cover 30-70 % of the ball's front, the margin sits on the ball (gap at most 0.06 eye
/// radii) and the skin round the lids rises into no collar and sinks into no hollow (at most 0.08).
fn enclosed(e: &Enclosure) -> Result<(), String> {
    let mut why = Vec::new();
    if !(0.30..=0.70).contains(&e.fraction) {
        why.push(format!("enclosure fraction {}", e.fraction));
    }
    if e.margin_gap > 0.06 {
        why.push(format!("margin gap {} re", e.margin_gap));
    }
    if e.ring > 0.08 {
        why.push(format!("collar {} re", e.ring));
    }
    if e.trench > 0.08 {
        why.push(format!("hollow {} re", e.trench));
    }
    if why.is_empty() {
        Ok(())
    } else {
        Err(why.join(", "))
    }
}

/// A declared junction's measures (section 8.3).
struct Junction {
    /// Band area over seam length (face units).
    width: f32,
    /// Largest dihedral inside the band, degrees (crease edges of the junction excluded).
    normal_jump_deg: f32,
    /// Concave depth at the seam (face units, positive concave).
    valley: f32,
    /// Mean dihedral along the seam, degrees (for crease junctions).
    seam_dihedral_deg: f32,
}

/// The harness's measures of a junction on the left side (or the midline). `id` names the junction
/// as the specification does; the harness's label for it (its `junction.<label>` rows, or its crease
/// seam rows for a declared crease) is looked up here.
fn junction(m: &MeshData, g: &AnatomyGraph, id: &str) -> Junction {
    let e = evaluate(m, g);
    let (band, crease) = match id {
        "orbit.face" => ("orbit_face.left", None),
        "lid.upper.crease" => ("", Some("lid_upper.left")),
        "lid.lower.cheek" => ("lid_lower_cheek.left", None),
        "cheek.muzzle" => ("cheek_muzzle.left", None),
        "nose.pad" => ("", Some("nose_pad")),
        "nose.muzzle" => ("nose_muzzle", None),
        _ => panic!("no junction `{id}` in the harness"),
    };
    let r = |k: &str| row(&e, k).unwrap_or(f32::NAN);
    Junction {
        width: r(&format!("junction.{band}.band_width_fu")),
        normal_jump_deg: r(&format!("junction.{band}.normal_jump_deg")),
        valley: r(&format!("junction.{band}.valley_fu")),
        seam_dihedral_deg: crease.map_or(f32::NAN, |c| r(&format!("crease.{c}.seam_dihedral_mean_deg"))),
    }
}

/// Share of interior head edges outside declared creases (and their one-ring) whose dihedral is
/// at most `max_deg` (section 8.4), and the largest such dihedral.
fn tangent_continuity(m: &MeshData, g: &AnatomyGraph, max_deg: f32) -> (f32, f32) {
    assert_eq!(max_deg, 20.0, "the harness reads tangent continuity at 20 degrees");
    let e = evaluate(m, g);
    (row(&e, "continuity.tangent_share").expect("share"), row(&e, "validity.skin.max_undeclared_fold_deg").expect("largest fold"))
}

/// Fixed orthographic views of the head (section 8.9).
#[derive(Clone, Copy, Debug)]
enum View {
    Front,
    Side,
    Top,
}

/// Symmetric Hausdorff distance between the head's outer silhouettes of two meshes in `view`,
/// in head widths (section 8.5), outside the masks of declared tertiary features.
fn silhouette_distance(a: &MeshData, b: &MeshData, g: &AnatomyGraph, view: View) -> f32 {
    let name = match view {
        View::Front => "front",
        View::Side => "side",
        View::Top => "top",
    };
    let base = evaluate(a, g);
    let mut opts = EvalOptions { silhouette_px: 512, ..Default::default() };
    for (n, c) in &base.cameras {
        opts.cameras.insert(n.clone(), *c);
    }
    for v in base.json["coherence"]["silhouettes"]["views"].as_array().into_iter().flatten() {
        let pts: Vec<[f64; 2]> =
            v["orthographic"]["outline_hw"].as_array().into_iter().flatten().filter_map(|q| Some([q.get(0)?.as_f64()?, q.get(1)?.as_f64()?])).collect();
        if let (Some(n), false) = (v["view"].as_str(), pts.is_empty()) {
            opts.baseline_outlines.insert(n.to_string(), pts);
        }
    }
    row(&evaluate_with(b, g, &opts), &format!("silhouette.{name}.hausdorff_to_baseline_hw")).expect("silhouette distance")
}

/// Largest |F_full - F_upto(scale)| over surface samples of the head form, in face units
/// (section 8.7).
fn scale_excess(f: &HeadForm, scale: &str) -> f32 {
    let k = Scale::parse(scale).expect("a scale");
    let comp = f.prim.composition();
    let c = f.prim.cranium.c;
    let n = 4096;
    let golden = std::f32::consts::PI * (3.0 - 5f32.sqrt());
    (0..n)
        .filter_map(|i| {
            let y = 1.0 - 2.0 * (i as f32 + 0.5) / n as f32;
            let r = (1.0 - y * y).sqrt();
            let a = golden * i as f32;
            let d = Vec3::new(r * a.cos(), r * a.sin(), y);
            let t = f.prim.ray(c, d, f.reach())?;
            Some(comp.sdf_upto(c + d * t, k).abs() / f.fu)
        })
        .fold(0.0, f32::max)
}

/// The four-way classification and the coherence score (section 8.10).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[allow(dead_code)] // the classifier constructs every class (section 8.10)
enum Class {
    Invalid,
    Disconnected,
    Incoherent,
    CoherentDifferent,
    CoherentMatching,
}

fn classify(m: &MeshData, g: &AnatomyGraph) -> (Class, f32) {
    let e = evaluate(m, g);
    let s = &e.json["summary"];
    let class = match s["class"].as_str().expect("a class") {
        "invalid" => Class::Invalid,
        "disconnected" => Class::Disconnected,
        "incoherent" => Class::Incoherent,
        "coherent_different" => Class::CoherentDifferent,
        _ => Class::CoherentMatching,
    };
    (class, s["coherence"]["score"].as_f64().expect("a score") as f32)
}

/// The soft dog's head form with every junction made a hard union and the orbit reduced to a
/// spherical socket: eyes as balls pressed into a skull, muzzle as a separate box (section 8.10).
fn disconnected_head(_g: &AnatomyGraph) -> MeshData {
    todo!("section 9 step 2: junction widths are data, so a test can zero them")
}

/// Recorded head form samples: per head (`dog`, `theropod`), a head-frame point and the form's
/// surface, solid (sockets filled), face mass and muzzle mass there, as f32 bits.
const SAMPLES: &str = include_str!("data/head_form_samples.txt");

/// One recorded sample.
struct Sample {
    head: String,
    p: [f32; 3],
    sdf: f32,
    solid: f32,
    face: f32,
    muzzle: f32,
}

fn samples() -> Vec<Sample> {
    SAMPLES
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .map(|l| {
            let w: Vec<&str> = l.split_whitespace().collect();
            let b = |i: usize| f32::from_bits(u32::from_str_radix(w[i], 16).expect("hex bits"));
            Sample { head: w[0].to_string(), p: [b(1), b(2), b(3)], sdf: b(4), solid: b(5), face: b(6), muzzle: b(7) }
        })
        .collect()
}

/// Samples `(point, HeadForm::sdf)` of the soft dog, recorded at slice step 4 (slice steps 2 and 3
/// reproduced the form recorded before them bit for bit; step 4 changed it deliberately).
fn golden_samples() -> Vec<([f32; 3], f32)> {
    samples().into_iter().filter(|s| s.head == "dog").map(|s| (s.p, s.sdf)).collect()
}

/// Sample points round a head form: a grid over its box and points on its surface along rays
/// from the cranium's centre and from the muzzle's axis.
fn sample_points(f: &HeadForm) -> Vec<Vec3> {
    let c = f.prim.cranium.c;
    let hw = f.hw;
    let (y0, y1) = (c.y - 0.8 * hw, f.m_b.y + 0.3 * hw);
    let mut out = Vec::new();
    for i in 0..10 {
        for j in 0..14 {
            for k in 0..10 {
                let t = |n: usize, d: usize| n as f32 / (d - 1) as f32;
                out.push(Vec3::new(-0.7 * hw + 1.4 * hw * t(i, 10), y0 + (y1 - y0) * t(j, 14), c.z - 0.8 * hw + 1.4 * hw * t(k, 10)));
            }
        }
    }
    let golden = std::f32::consts::PI * (3.0 - 5f32.sqrt());
    for (o, n) in [(c, 400usize), (f.axis_at(0.5), 200)] {
        for i in 0..n {
            let y = 1.0 - 2.0 * (i as f32 + 0.5) / n as f32;
            let r = (1.0 - y * y).sqrt();
            let a = golden * i as f32;
            let d = Vec3::new(r * a.cos(), r * a.sin(), y);
            if let Some(t) = f.prim.ray(o, d, f.reach()) {
                out.push(o + d * t);
            }
        }
    }
    out
}

/// Prints the sample table for `tests/data/head_form_samples.txt` (run when the head form changes
/// deliberately; last recorded at slice step 4).
#[test]
#[ignore = "records tests/data/head_form_samples.txt"]
fn record_head_form_samples() {
    let hex = |v: f32| format!("{:08x}", v.to_bits());
    println!("# head x y z sdf solid face muzzle (f32 bits), recorded at docs/sculptural-anatomy.md slice step 4 (the ocular unit)");
    for (name, g) in [("dog", soft(&Edit::default())), ("theropod", theropod())] {
        let f = form(&g);
        for p in sample_points(&f) {
            let (face, muzzle) = f.prim.masses(p);
            println!("{name} {} {} {} {} {} {} {}", hex(p.x), hex(p.y), hex(p.z), hex(f.sdf(p)), hex(f.prim.sdf_solid(p)), hex(face), hex(muzzle));
        }
    }
}

/// Geometry hashes of the soft dog's and the theropod's Medium meshes, recorded at slice step 4
/// (`<head> <hash>` per line).
const MESH_HASHES: &str = include_str!("data/head_mesh_hashes.txt");

fn pinned_mesh_hash(head: &str) -> String {
    MESH_HASHES
        .lines()
        .filter(|l| !l.starts_with('#'))
        .find_map(|l| l.strip_prefix(head).map(|h| h.trim().to_string()))
        .unwrap_or_else(|| panic!("a pinned hash for `{head}`"))
}

// ------------------------------------------------------------------ 10.1 ocular region

#[test]
#[ignore = "step 4 (dome) measured: the socket boundary and the lid rim follow the ball, but the brow underside rises 0.28 per eye radius (band 0.3 - 1.2): the brow is not anchored to the orbit (step 5)"]
fn eye_growth_carries_socket_lids_brow_and_upper_cheek() {
    let base = soft(&Edit::default());
    let grown = soft(&Edit::target("eye_head", 0.528));
    let (ma, mb) = (mesh(&base), mesh(&grown));
    let (re, fu) = units(&base);
    let d_re = units(&grown).0 - re;
    assert!(d_re > 0.05 * re, "the edit grows the eye");
    let r = |p: &str, a: Axis| probe_shift(&ma, &mb, &base, p, a) / d_re;
    let socket = r("orbit_boundary", Axis::RadialFromGaze);
    assert!((0.6..=1.4).contains(&socket), "socket boundary follows the ball: {socket}");
    // The rim lies on the ball at its outline's polar angle, so its distance from the gaze axis is
    // that of a point of the ball: it grows by its own distance per eye radius (`r_rim sin(alpha)`,
    // about 0.87 eye radii on the upper lid), not by a whole eye radius.
    let on_ball = probe_radial(&ma, &base, "lid.upper.rim") / re;
    let rim = r("lid.upper.rim", Axis::RadialFromGaze);
    assert!((rim - on_ball).abs() <= 0.1, "lid rim stays on the ball: {rim} against {on_ball}");
    let brow = r("brow.underside", Axis::Up);
    assert!((0.3..=1.2).contains(&brow), "brow underside rises with the ball: {brow}");
    let cheek = -r("cheek.upper", Axis::Up);
    assert!((0.2..=1.0).contains(&cheek), "upper cheek gives way below the ball: {cheek}");
    for far in ["nose.tip", "crown", "occiput", "chin"] {
        let d = probe_shift(&ma, &mb, &base, far, Axis::Normal).abs();
        assert!(d <= 0.02 * fu, "`{far}` is outside the ocular relations and moved {d}");
    }
    let (ea, eb) = (enclosure(&ma, &base), enclosure(&mb, &grown));
    assert!((ea.fraction - eb.fraction).abs() <= 0.03, "enclosure is kept: {} -> {}", ea.fraction, eb.fraction);
}

#[test]
#[ignore = "the cheek has no press relation on the lower lid; lid loops are offsets of a primary pass (slice step 5)"]
fn cheek_fullness_lifts_the_lower_lid_and_narrows_the_opening() {
    let base = soft(&Edit::default());
    let full = soft(&Edit::face("cheek.fullness", 0.58));
    let (ma, mb) = (mesh(&base), mesh(&full));
    let (re, _) = units(&base);
    let lift = probe_shift(&ma, &mb, &base, "lid.lower.rim", Axis::Up) / re;
    assert!((0.03..=0.15).contains(&lift), "the lower lid rises: {lift} re");
    let upper = probe_shift(&ma, &mb, &base, "lid.upper.rim", Axis::Up).abs() / re;
    assert!(upper <= 0.01, "the upper lid stays: {upper} re");
    let (ea, eb) = (enclosure(&ma, &base), enclosure(&mb, &full));
    let narrower = ea.opening_height - eb.opening_height;
    assert!((0.03..=0.15).contains(&narrower), "the opening narrows: {narrower} re");
    assert!(eb.fraction > ea.fraction, "more of the ball is enclosed");
}

#[test]
#[ignore = "step 4 (dome) measured: the dog is covered 0.54, no collar (0.07) or hollow (0.01), but below its inner corner the cheek and muzzle stand over the ball off the margin (gap 0.22 re over 50 degrees round the eye, bound 0.06); the theropod 0.15 there"]
fn the_eyeball_is_enclosed_on_every_side() {
    // Both heads of the one table: the soft dog and the long jaw.
    for (name, g) in [("the soft dog", soft(&Edit::default())), ("the theropod", theropod())] {
        let e = enclosure(&mesh(&g), &g);
        assert!(enclosed(&e).is_ok(), "{name}: {}", enclosed(&e).unwrap_err());
    }
    // The measure tells the ball on a skull apart: half sunk in a socket pressed into the skull, no
    // lids, it is bare (enclosure fraction near 0).
    let bare = evaluation::evaluate(&evaluation::fixture::disconnected_head(), &EvalOptions { silhouette_px: 512, ..Default::default() });
    assert!(enclosed(&enclosure_of(&bare)).is_err(), "a bare ball in a socket reads as enclosed");
}

#[test]
#[ignore = "the brow is a level-0 inflate after the fit, not a region pressed against the orbit (slice step 5)"]
fn brow_prominence_bulges_around_the_upper_orbit_and_keeps_the_lid() {
    let base = soft(&Edit::default());
    let strong = soft(&Edit::face("brow.prominence", 0.5));
    let (ma, mb) = (mesh(&base), mesh(&strong));
    let (re, _) = units(&base);
    let fwd = probe_shift(&ma, &mb, &base, "brow.underside", Axis::Normal) / re;
    assert!(fwd >= 0.05, "the brow stands further over the eye: {fwd} re");
    let crease = probe_shift(&ma, &mb, &base, "lid.upper.crease", Axis::Normal) / re;
    assert!(crease > 0.0 && crease <= fwd, "the lid crease follows the brow, less than it: {crease}");
    let rim = probe_shift(&ma, &mb, &base, "lid.upper.rim", Axis::Normal).abs() / re;
    assert!(rim <= 0.01, "the lid rim stays on the ball: {rim}");
}

#[test]
#[ignore = "step 4 (dome) measured: no collar or hollow and no trench at the seam (valley -0.03 fu dog, -0.07 theropod), but the dome's band holds a 25 degree edge below the dog's inner corner (28 at the theropod's upper inner corner under the brow ridge)"]
fn no_ring_ridge_round_the_eye_outside_declared_creases() {
    for (name, g) in [("the soft dog", soft(&Edit::default())), ("the theropod", theropod())] {
        let m = mesh(&g);
        let j = junction(&m, &g, "orbit.face");
        assert!(j.normal_jump_deg <= 15.0, "{name}: the orbit runs into the face without an edge: {}", j.normal_jump_deg);
        // The dome round the eye is convex, so its seam reads a negative valley (its own
        // convexity at radius W); a trench would read positive. A collar is read on the radial
        // profile, against both sides (section 8.1).
        assert!(j.valley <= 0.05, "{name}: no trench round the orbit: {} fu", j.valley);
        let e = enclosure(&m, &g);
        assert!(e.ring <= 0.08 && e.trench <= 0.08, "{name}: no collar ({}) nor hollow ({}) round the lids", e.ring, e.trench);
    }
}

#[test]
#[ignore = "step 4 (dome) measured: the declared upper crease holds at 28.6 degrees (want 25), but the lower lid meets the cheek with a 35.6 degree edge at the outer canthus (want 12)"]
fn declared_lid_creases_hold_and_the_lower_lid_runs_into_the_cheek() {
    let g = soft(&Edit::default());
    let m = mesh(&g);
    let upper = junction(&m, &g, "lid.upper.crease");
    assert!(upper.seam_dihedral_deg >= 25.0, "upper lid crease dihedral {}", upper.seam_dihedral_deg);
    let lower = junction(&m, &g, "lid.lower.cheek");
    assert!(lower.normal_jump_deg <= 12.0, "lower lid blends into the cheek: {}", lower.normal_jump_deg);
}

// ------------------------------------------------------------------ 10.2 muzzle interface

#[test]
#[ignore = "the muzzle joins the face by a smooth union of fixed width (k_muzzle) that no measure sees (slice steps 1 and 6)"]
fn muzzle_length_keeps_the_cheek_muzzle_transition() {
    let base = soft(&Edit::default());
    let long = soft(&Edit::face("muzzle.length", 0.40));
    let (ga, gb) = (&base, &long);
    let (ja, jb) = (junction(&mesh(ga), ga, "cheek.muzzle"), junction(&mesh(gb), gb, "cheek.muzzle"));
    assert!((jb.width / ja.width - 1.0).abs() <= 0.15, "transition width {} -> {}", ja.width, jb.width);
    assert!(ja.normal_jump_deg <= 15.0 && jb.normal_jump_deg <= 15.0, "tangent across the transition");
    assert!((jb.valley - ja.valley).abs() <= 0.02, "valley depth {} -> {}", ja.valley, jb.valley);
}

#[test]
#[ignore = "the cheek run (bridge) is placed from the pad; its junction is not declared or measured (slice step 6)"]
fn muzzle_width_moves_the_cheek_transition_and_the_corners_not_the_eye() {
    let base = soft(&Edit::default());
    let wide = soft(&Edit::face("muzzle.width_root", 0.6));
    let (ma, mb) = (mesh(&base), mesh(&wide));
    let half = probe_shift(&ma, &mb, &base, "muzzle.root.side", Axis::Out);
    assert!(half > 0.0, "the muzzle widens");
    let seam = probe_shift(&ma, &mb, &base, "junction.cheek_muzzle", Axis::Out) / half;
    assert!((0.5..=1.2).contains(&seam), "the transition moves out with the muzzle: {seam}");
    let corner = probe_shift(&ma, &mb, &base, "mouth.corner", Axis::Out) / half;
    assert!((0.3..=1.0).contains(&corner), "the mouth corner follows: {corner}");
    let (re, _) = units(&base);
    let eye = probe_shift(&ma, &mb, &base, "lid.upper.rim", Axis::Normal).abs() / re;
    assert!(eye <= 0.01, "the eye is outside the muzzle's relations: {eye}");
}

#[test]
#[ignore = "the nose pad is cage loops on top of the form, not a recess in it (slice step 6)"]
fn the_nose_pad_is_set_into_the_muzzle() {
    let g = soft(&Edit::default());
    let m = mesh(&g);
    let edge = junction(&m, &g, "nose.pad");
    assert!(edge.seam_dihedral_deg >= 30.0, "the pad's edge is a crisp crease: {}", edge.seam_dihedral_deg);
    let skin = junction(&m, &g, "nose.muzzle");
    assert!(skin.normal_jump_deg <= 15.0, "the skin round the pad runs into the muzzle: {}", skin.normal_jump_deg);
}

// ------------------------------------------------------------------ 10.3 scales

#[test]
#[ignore = "sculpt operators have no scale and no displacement bound (slice step 7)"]
fn tertiary_edits_leave_the_primary_silhouette() {
    let base = soft(&Edit::default());
    let busy = soft(&Edit {
        face: vec![("lid.upper.thickness", 0.45), ("philtrum.depth", 0.9), ("mouth.corner.tuck", 0.8), ("lid.lower.thickness", 0.2)],
        ..Default::default()
    });
    let (ma, mb) = (mesh(&base), mesh(&busy));
    for view in [View::Front, View::Side, View::Top] {
        let d = silhouette_distance(&ma, &mb, &base, view);
        assert!(d <= 0.01, "{view:?}: the primary silhouette moved {d} hw under tertiary edits");
    }
}

#[test]
#[ignore = "head form volumes carry no scale tag and are composed without a displacement bound (slice step 7)"]
fn secondary_and_tertiary_forms_stay_within_their_bounds() {
    let g = soft(&Edit::default());
    let f = form(&g);
    assert!(scale_excess(&f, "primary") <= 1.25 + 0.15, "secondary and tertiary together within 1.4 fu");
    assert!(scale_excess(&f, "secondary") <= 0.15, "tertiary within 0.15 fu");
}

#[test]
#[ignore = "needs the scale tags of slice step 7 to name which landmarks are primary"]
fn a_tertiary_change_never_moves_a_primary_anchor() {
    let base = soft(&Edit::default());
    let edited = soft(&Edit::face("lid.upper.thickness", 0.45));
    let (fa, fb) = (form(&base), form(&edited));
    for (name, a, b) in [("crown", fa.crown(), fb.crown()), ("occiput", fa.occiput(), fb.occiput()), ("chin", fa.chin, fb.chin)] {
        assert_eq!(a, b, "primary anchor `{name}` moved under a tertiary edit");
    }
}

// ------------------------------------------------------------------ 10.4 continuity

#[test]
#[ignore = "creases are a fixed list of cage edges; the fold detector's exemption is that list, not the declarations (slice step 8)"]
fn undeclared_junctions_are_tangent_continuous() {
    let g = soft(&Edit::default());
    let (share, max) = tangent_continuity(&mesh(&g), &g, 20.0);
    assert!(share >= 0.995, "{share} of edges outside declared creases are within 20 degrees");
    assert!(max <= 35.0, "largest dihedral outside declared creases {max}");
}

// ------------------------------------------------------------------ 10.5 classification

#[test]
#[ignore = "junction widths are code constants, so a disconnected head cannot be built from data (slice step 2); no classifier (step 1)"]
fn a_disconnected_head_scores_below_coherent() {
    let g = soft(&Edit::default());
    let bad = disconnected_head(&g);
    let (class, score) = classify(&bad, &g);
    assert_eq!(class, Class::Disconnected, "balls on a skull and a box muzzle read as disconnected parts");
    assert!(score < 0.5, "coherence score {score}");
}

#[test]
#[ignore = "no classifier yet (slice step 1); the soft dog is expected to reach coherent after steps 4 to 6"]
fn the_soft_dog_is_coherent() {
    let g = soft(&Edit::default());
    let (class, score) = classify(&mesh(&g), &g);
    assert!(class >= Class::CoherentDifferent, "class {class:?}");
    assert!(score >= 0.8, "coherence score {score}");
}

// ------------------------------------------------------------------ 10.6 defaults

#[test]
fn default_junctions_reproduce_the_current_head_form() {
    let g = soft(&Edit::default());
    let f = form(&g);
    for (p, d) in golden_samples() {
        assert_eq!(f.sdf(glam::Vec3::from_array(p)).to_bits(), d.to_bits(), "head form changed at {p:?}");
    }
}

/// Both heads built by the one table: the surface, the solid (sockets filled) and the two masses
/// (face, muzzle) the cage reads are what they were when recorded, at every sample, and the
/// composition's own evaluation agrees with the head form's.
#[test]
fn the_junction_table_reproduces_both_heads_bit_for_bit() {
    let all = samples();
    for (name, g) in [("dog", soft(&Edit::default())), ("theropod", theropod())] {
        let f = form(&g);
        let comp = f.prim.composition();
        let mine: Vec<&Sample> = all.iter().filter(|s| s.head == name).collect();
        assert!(mine.len() > 1000, "{name}: samples recorded");
        for s in mine {
            let p = Vec3::from_array(s.p);
            let (face, muzzle) = f.prim.masses(p);
            assert_eq!(f.sdf(p).to_bits(), s.sdf.to_bits(), "{name}: surface at {p:?}");
            assert_eq!(comp.sdf(p).to_bits(), s.sdf.to_bits(), "{name}: composition at {p:?}");
            assert_eq!(f.prim.sdf_solid(p).to_bits(), s.solid.to_bits(), "{name}: solid at {p:?}");
            assert_eq!(face.to_bits(), s.face.to_bits(), "{name}: face mass at {p:?}");
            assert_eq!(muzzle.to_bits(), s.muzzle.to_bits(), "{name}: muzzle mass at {p:?}");
        }
    }
}

/// The soft dog's and the theropod's head meshes hash as recorded.
#[test]
fn the_head_meshes_are_what_they_were_before_the_junction_table() {
    for (name, g) in [("dog", soft(&Edit::default())), ("theropod", theropod())] {
        assert_eq!(mesh(&g).geometry_hash().to_string(), pinned_mesh_hash(name), "{name}: the head mesh changed");
    }
}

/// Prints `tests/data/head_mesh_hashes.txt`.
#[test]
#[ignore = "records tests/data/head_mesh_hashes.txt"]
fn record_head_mesh_hashes() {
    println!("# Medium mesh geometry hashes, recorded at docs/sculptural-anatomy.md slice step 4 (the ocular unit)");
    for (name, g) in [("dog", soft(&Edit::default())), ("theropod", theropod())] {
        println!("{name} {}", mesh(&g).geometry_hash());
    }
}

/// The head form's regions and junction bands reach the mesh as groups (slice step 1), on both
/// heads, and the harness reads its junctions from them.
#[test]
fn regions_and_junction_bands_are_mesh_groups() {
    for (name, g) in [("dog", soft(&Edit::default())), ("theropod", theropod())] {
        let m = synthesize_mesh(&g, MeshQuality::Low).expect("the head meshes");
        for group in ["region.cranium", "region.muzzle", "region.lid.left", "junction.face.muzzle", "junction.orbit.brow.left", "junction.orbit_face.left"] {
            let list = m.groups.get(group).unwrap_or_else(|| panic!("{name}: mesh group `{group}`"));
            assert!(list.len() > 4, "{name}: `{group}` has vertices");
            assert!(list.iter().all(|x| x.1 > 0.0 && x.1 <= 1.0), "{name}: `{group}` weights in (0, 1]");
        }
    }
}

#[test]
#[ignore = "the reference evidence file is proposed in docs/sculptural-anatomy.md section 6 and not written yet"]
fn the_reference_evidence_file_classifies_painted_features() {
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/gen/reference/dog-target.evidence.json")).expect("evidence file");
    let v: serde_json::Value = serde_json::from_str(&text).expect("evidence parses");
    let items = v["items"].as_array().expect("items");
    for it in items {
        let c = it["confidence"].as_f64().expect("confidence");
        assert!((0.0..=1.0).contains(&c), "confidence in 0..1: {it}");
    }
    let lash = items.iter().find(|it| it["id"] == "eye.left.lash_line").expect("the lash line is classified");
    assert_eq!(lash["sculpt"], "none", "the painted lash line is not sculpted");
}
