//! The face vocabulary in construction (`ontogen.face/1`, docs/face-vocabulary.md).
//!
//! The vocabulary itself (part kinds, parameters, units, ranges, stages) is
//! [`thrum_gen_design::face`]. This module is the one place where its head-relative units meet the
//! construction quantities:
//!
//! - [`FaceSpec`]: the values an archetype's `face` table and a revision's `face.<kind>` part
//!   overrides set, resolved against each parameter's **legacy** value (what construction builds
//!   without the vocabulary). Builders ask [`FaceSpec::target`] for a parameter with the legacy
//!   value they measured on their own construction; it answers `Some(value)` only when the value
//!   was set and differs, so a creature whose archetype sets nothing is built exactly as before.
//!   Every resolved value is recorded and lands in the anatomy graph's `face` map; values that
//!   were set also go to the art map as `face.<kind>.<param>` for the mesh and material stages.
//! - The declarations of the face parts (by kind, from the recorded values), the `muzzle`, `mouth`
//!   and `cheek` modules, the contract landmarks and the derived face measures
//!   ([`face_measures`]).
//!
//! Conversions (units in `thrum_gen_design::face`): `hw` is the head builder's skull width `wh`,
//! `hh` its skull height, `er` the eyeball radius after art direction, `ml` the muzzle bone
//! (stop to the end of the muzzle segment) for the nose's own parameters and the stop-to-nose-tip
//! landmark distance for `muzzle.length`, `hl` the occiput-to-nose-tip landmark distance.

use crate::geom::*;
use crate::library::{
    measured, module_finding, node_index, pid, Built, ConstructionModule, DeclareCtx, Declared, DeformationSpec, PartGeom, Stage, ValidateCtx,
};
use crate::overrides::{Adjust, Applied};
use glam::Vec3;
use std::cell::RefCell;
use std::collections::BTreeMap;
use thrum_gen_core::{AnatomyGraph, AnatomyNode, Landmark, OntogenError, Result, StructureKind};
use thrum_gen_design::face::{self as vocab, FaceKind, Stage as FaceStage};
use thrum_gen_design::{
    Band, Category, Finding, ModuleContext, ModuleId, ParamDeclaration, ParamSpec, Part, PartDeclaration, PartSchema, RegionClass, Relation, RelationKind,
    Source,
};

// ------------------------------------------------------------------ resolved values

/// The face values of one compile: the archetype's table, the revision adjustments, and a record
/// of every value construction resolved.
#[derive(Clone, Debug, Default)]
pub(crate) struct FaceSpec {
    set: BTreeMap<String, f32>,
    adjust: BTreeMap<String, Adjust>,
    /// Factors from revised relations (`ProportionalTo` of the eye to the skull).
    scale: BTreeMap<String, f32>,
    rec: RefCell<BTreeMap<String, f32>>,
    /// The head form's junction edits (docs/sculptural-anatomy.md section 2.5): the archetype's,
    /// with the revisions' fields over them, by junction id.
    junctions: BTreeMap<String, thrum_gen_core::sculpt::JunctionEdit>,
}

impl FaceSpec {
    /// No face values: every builder keeps its own.
    pub fn none() -> FaceSpec {
        FaceSpec::default()
    }

    /// The face of `table` (an archetype's `face` map) with the `face.<kind>` part overrides of
    /// `applied`. Fails on a key the vocabulary does not name.
    pub fn new(
        table: &BTreeMap<String, thrum_gen_core::Fx>,
        junctions: &BTreeMap<String, thrum_gen_core::sculpt::JunctionEdit>,
        applied: &Applied,
    ) -> Result<FaceSpec> {
        let mut set = BTreeMap::new();
        for (key, v) in table {
            let Some((p, _)) = vocab::parse_key(key) else {
                return Err(OntogenError::new("species.face", format!("archetype face value `{key}` is not in the face vocabulary"))
                    .subject(key.clone())
                    .hint("keys are `<kind>.<param>` of docs/face-vocabulary.md, e.g. `eye.spacing`"));
            };
            let v = v.to_f32();
            if !(p.range.0..=p.range.1).contains(&v) {
                return Err(OntogenError::new("species.face", format!("archetype face value `{key}` = {v} lies outside {:?}", p.range)).subject(key.clone()));
            }
            set.insert(key.clone(), v);
        }
        let mut adjust = BTreeMap::new();
        if let Some(parts) = applied.part.get("head") {
            for (part, fields) in parts {
                let Some(kind) = part.strip_prefix("face.") else { continue };
                for (field, a) in fields {
                    adjust.insert(format!("{kind}.{field}"), *a);
                }
            }
        }
        // A revised `ProportionalTo` of the eye to the skull scales the eye's diameter.
        let mut scale = BTreeMap::new();
        if let Some(k) = applied.targets.get(EYE_PROPORTION) {
            scale.insert("eye.diameter".to_string(), *k);
        }
        // Junction edits by junction id: the archetype's (keyed by junction or relation id), then
        // the revisions' fields over them; each checked against the head form's table.
        let table_j = thrum_gen_design::junction::default_table();
        let mut edits: BTreeMap<String, thrum_gen_core::sculpt::JunctionEdit> = BTreeMap::new();
        for (key, e) in junctions.iter().chain(applied.junctions.iter()) {
            let Some(j) = thrum_gen_design::junction::junction_named(&table_j, key) else {
                return Err(OntogenError::new("species.junctions", format!("`{key}` names no junction of the head form"))
                    .subject(key.clone())
                    .hint("junction ids are listed by `mesh sculpt` and docs/sculptural-anatomy.md section 2.3, e.g. `face.muzzle`"));
            };
            let merged = edits.get(&j.id).map_or_else(|| e.clone(), |old| old.merged(e));
            edits.insert(j.id.clone(), merged);
        }
        thrum_gen_design::junction::table_with(&edits).map_err(|m| OntogenError::new("species.junctions", m))?;
        Ok(FaceSpec { set, adjust, scale, rec: RefCell::new(BTreeMap::new()), junctions: edits })
    }

    /// The head form's junction edits by junction id.
    pub fn junctions(&self) -> &BTreeMap<String, thrum_gen_core::sculpt::JunctionEdit> {
        &self.junctions
    }

    /// True when the archetype or a revision gave `key` a value.
    pub fn is_set(&self, key: &str) -> bool {
        self.set.contains_key(key) || self.adjust.contains_key(key) || self.scale.contains_key(key)
    }

    /// The resolved value of `key` given the construction's own `legacy` value; recorded.
    pub fn value(&self, key: &str, legacy: f32) -> f32 {
        let base = self.set.get(key).copied().unwrap_or(legacy);
        let mut v = match self.adjust.get(key) {
            Some(a) => a.apply(base),
            None => base,
        };
        if let Some(k) = self.scale.get(key) {
            v *= k;
        }
        let v = if v.is_finite() { v } else { legacy };
        self.rec.borrow_mut().insert(key.to_string(), v);
        v
    }

    /// The value `key` was set to when it differs from `legacy` (recorded either way): what a
    /// builder corrects its construction toward.
    pub fn target(&self, key: &str, legacy: f32) -> Option<f32> {
        let v = self.value(key, legacy);
        (self.is_set(key) && v != legacy).then_some(v)
    }

    /// Every recorded value, plus each mesh and material parameter at its set or legacy value.
    pub fn resolved(&self) -> BTreeMap<String, f32> {
        let mut out = self.rec.borrow().clone();
        for p in vocab::PARAMS.iter().filter(|p| p.stage != FaceStage::Anatomy) {
            let sides: &[&str] = if p.sided { &["left", "right"] } else { &[""] };
            for side in sides {
                let key = p.face_key(side);
                // A parameter that is not recorded at its default (the open mouth's) appears
                // only when the archetype or a revision sets it.
                if !p.recorded && !self.is_set(&key) {
                    continue;
                }
                let base = self.set.get(&key).copied().unwrap_or(p.default);
                let v = self.adjust.get(&key).map_or(base, |a| a.apply(base));
                out.entry(key).or_insert(v);
            }
        }
        out
    }

    /// The art keys of the values that were set: `face.<kind>.<param>` for the mesh and material.
    pub fn art(&self) -> BTreeMap<String, f32> {
        let resolved = self.resolved();
        let mut out = BTreeMap::new();
        for key in self.set.keys().chain(self.adjust.keys()).chain(self.scale.keys()) {
            if let (Some(v), Some((p, side))) = (resolved.get(key), vocab::parse_key(key)) {
                out.insert(p.art_key(side), *v);
            }
        }
        out
    }
}

/// The soft tissue the head field lays over the skull bone, as a share of the bone's width on each
/// side: the realized cranium is about twice the bone's width (measured on the quadruped: 0.24 to
/// 0.27 m across the cranium above the eye line over a 0.124 m bone) and the bone's height plus
/// the same margin above and below.
pub(crate) const SKULL_SOFT_TISSUE: f32 = 0.5;

/// The realized skull's width and height (`hw`, `hh` of the vocabulary) of a skull bone `wh` wide
/// and `hh` tall.
pub(crate) fn realized_skull(wh: f32, hh: f32) -> (f32, f32) {
    let m = 2.0 * SKULL_SOFT_TISSUE * wh;
    (wh + m, hh + m)
}

/// The skull bone of a realized skull `hw` wide and `hh` tall (the inverse of [`realized_skull`]).
pub(crate) fn bone_skull(hw: f32, hh: f32) -> (f32, f32) {
    let wh = hw / (1.0 + 2.0 * SKULL_SOFT_TISSUE);
    (wh, (hh - 2.0 * SKULL_SOFT_TISSUE * wh).max(0.2 * wh))
}

/// The solve quantity of the eye's `ProportionalTo` relation to the skull (`design::measure`).
pub(crate) const EYE_PROPORTION: &str = "eye_diameter";

// ------------------------------------------------------------------ schemas and declarations

/// The parameter specs of the face kinds `module` declares (`ear` for every ear design), each with
/// the module's own extra parameters of that kind.
pub(crate) fn part_schemas(module: &str, extra: &dyn Fn(&str) -> Vec<ParamSpec>) -> Vec<PartSchema> {
    vocab::KINDS
        .iter()
        .filter(|k| k.module == module)
        .map(|k| {
            let mut params: Vec<ParamSpec> = k.params().map(|p| p.spec()).collect();
            params.extend(extra(k.kind));
            PartSchema { kind: k.kind.to_string(), params }
        })
        .collect()
}

/// The declaration of face part `kind` on `side`, its parameters at the graph's resolved values.
pub(crate) fn declare_kind(
    kind: &FaceKind,
    side: &str,
    graph: &AnatomyGraph,
    anatomy: Vec<String>,
    protected: bool,
    extra: Vec<(&str, ParamDeclaration)>,
) -> Option<PartDeclaration> {
    let id = pid(&kind.path_on(side))?;
    let mut params: BTreeMap<String, ParamDeclaration> = kind
        .params()
        .map(|p| {
            let key = p.face_key(side);
            let v = graph.face.get(&key).copied().unwrap_or(p.default).clamp(p.range.0, p.range.1);
            let source = if graph.art.contains_key(&p.art_key(side)) { Source::Archetype } else { Source::Species };
            (p.name.to_string(), ParamDeclaration { value: v, range: Band(p.range.0, p.range.1), unit: p.unit, source, binding: p.binding(side) })
        })
        .collect();
    params.extend(extra.into_iter().map(|(n, d)| (n.to_string(), d)));
    Some(PartDeclaration { id, level: kind.level, class: kind.class, anatomy, params, protected })
}

/// The structural relation of face part `kind` on `side` to its parent.
pub(crate) fn parent_relation(kind: &FaceKind, side: &str) -> Option<Relation> {
    Some(Relation::new(RelationKind::EmergesFrom { region: kind.region.to_string() }, pid(&kind.path_on(side))?, pid(&kind.parent_on(side))?))
}

/// The face kinds of `module`, with the sides each is declared on.
pub(crate) fn kinds_of(module: &str) -> impl Iterator<Item = (&'static FaceKind, &'static [&'static str])> + '_ {
    vocab::KINDS.iter().filter(move |k| k.module == module).map(|k| {
        let sides: &'static [&'static str] = if k.paired() { &["left", "right"] } else { &[""] };
        (k, sides)
    })
}

/// Declare every face kind of `module` except `skip`, anatomy node `node`, with parent relations
/// and mirrors.
pub(crate) fn declare_module_kinds(module: &str, graph: &AnatomyGraph, node: &str, skip: &[&str], out: &mut Declared) {
    for (k, sides) in kinds_of(module) {
        if skip.contains(&k.key) {
            continue;
        }
        for side in sides {
            if let Some(d) = declare_kind(k, side, graph, vec![node.to_string()], false, Vec::new()) {
                out.parts.push(d);
            }
            out.relations.extend(parent_relation(k, side));
        }
    }
}

// ------------------------------------------------------------------ the head volume

/// The outermost surface crossing of a node volume (`segments`, `blobs`) along the ray
/// `origin + dir t`, `t` in `0..len`: the last point inside, refined.
pub(crate) fn ray_exit(segments: &[thrum_gen_core::Segment], blobs: &[thrum_gen_core::Blob], origin: Vec3, dir: Vec3, len: f32) -> Vec3 {
    let inside = |p: Vec3| volume_distance(segments, blobs, None, p) < 0.0;
    const STEPS: usize = 96;
    let dt = len / STEPS as f32;
    for k in (0..STEPS).rev() {
        let t = k as f32 * dt;
        if inside(origin + dir * t) {
            let (mut lo, mut hi) = (t, t + dt);
            for _ in 0..20 {
                let mid = 0.5 * (lo + hi);
                if inside(origin + dir * mid) {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            return origin + dir * lo;
        }
    }
    origin
}

/// The head's midline profile points: occiput, crown, stop and nose tip.
pub(crate) struct ProfilePoints {
    pub occiput: Vec3,
    pub crown: Vec3,
    pub stop: Vec3,
    pub tip: Vec3,
}

/// The profile points of a head volume with skull bone `skull` and muzzle bone `muzzle`: the
/// occiput straight back from the middle of the skull bone, the crown straight up from it, the stop
/// up (a little forward) from the skull/muzzle junction, the nose tip along the muzzle from the
/// nose pad's centre (or from the muzzle's end without a pad).
pub(crate) fn profile_points(
    segments: &[thrum_gen_core::Segment],
    blobs: &[thrum_gen_core::Blob],
    skull: &thrum_gen_core::Segment,
    muzzle: &thrum_gen_core::Segment,
    root: Option<Vec3>,
) -> Option<ProfilePoints> {
    // A muzzle hung below the skull's end (`muzzle.root`) is measured from its own root: its axis
    // runs from there to its tip, and the stop is the top of its volume there.
    let mut own_muzzle = muzzle.clone();
    if let Some(r) = root {
        own_muzzle.start = r.to_array();
    }
    let muzzle = &own_muzzle;
    let f = (v3(skull.end) - v3(skull.start)).try_normalize()?;
    let up0 = v3(skull.up);
    let up = (up0 - f * up0.dot(f)).try_normalize()?;
    let fm = (v3(muzzle.end) - v3(muzzle.start)).try_normalize().unwrap_or(f);
    let span = 2.0 * (v3(muzzle.end) - v3(skull.start)).length() + 0.5;
    let vol = |o: Vec3, d: Vec3| ray_exit(segments, blobs, o, d, span);
    let c = v3(skull.start).lerp(v3(skull.end), 0.5);
    let nose = blobs.iter().find(|b| b.name == "nose").map_or(v3(muzzle.end), |b| v3(b.center));
    Some(ProfilePoints {
        occiput: vol(c, -f),
        crown: vol(c, up),
        // The stop: the top of the muzzle's own volume (its bone and masses) at its root, where the
        // bridge meets the forehead.
        stop: {
            let own: Vec<thrum_gen_core::Blob> = blobs.iter().filter(|b| b.segment == 1).cloned().collect();
            let um = normalize_or(v3(muzzle.up) - fm * v3(muzzle.up).dot(fm), up);
            ray_exit(std::slice::from_ref(muzzle), &own, v3(muzzle.start), um, span)
        },
        tip: vol(nose, fm),
    })
}

// ------------------------------------------------------------------ modules

/// The muzzle: snout mass, bridge, whisker pads, nose pad, nostrils and philtrum (built by the head
/// builder; this module owns their vocabulary, declarations and realized geometry).
pub(crate) struct Muzzle;
pub(crate) static MUZZLE: Muzzle = Muzzle;
/// The mouth: lip line, lips, corners, pocket, chin and the jaw (the jaw structure is built here).
pub(crate) struct Mouth;
pub(crate) static MOUTH: Mouth = Mouth;
/// Cheeks and lower face: cheek masses and their fur, cheekbones, throat.
pub(crate) struct Cheek;
pub(crate) static CHEEK: Cheek = Cheek;

fn head_node(graph: &AnatomyGraph) -> Option<&AnatomyNode> {
    graph.nodes.iter().find(|n| n.kind == StructureKind::Head)
}

fn blob_geom(graph: &AnatomyGraph, node: usize, names: &[String]) -> Option<PartGeom> {
    PartGeom::of_blobs(graph, node, &|b| names.iter().any(|n| n == &b.name))
}

impl ConstructionModule for Muzzle {
    fn id(&self) -> ModuleId {
        ModuleId::new("muzzle").expect("a valid id")
    }
    fn context(&self) -> ModuleContext {
        ModuleContext { classes: vec![RegionClass::Face], structures: Vec::new() }
    }
    fn schema(&self) -> Vec<ParamSpec> {
        Vec::new()
    }
    fn part_schemas(&self) -> Vec<PartSchema> {
        part_schemas("muzzle", &|_| Vec::new())
    }
    fn declare(&self, cx: &DeclareCtx<'_>) -> Declared {
        let mut out = Declared::default();
        let Some(head) = head_node(cx.graph) else { return out };
        declare_module_kinds("muzzle", cx.graph, &head.id, &[], &mut out);
        // The muzzle and the nose read first in the face: they keep the identity.
        for p in out.parts.iter_mut().filter(|p| matches!(p.id.as_str(), "head/muzzle" | "head/nose")) {
            p.protected = true;
        }
        out.relations.extend(crate::library::mirror_relations(&out.parts));
        out
    }
    fn build(&self, _stage: Stage<'_, '_>) -> Result<Built> {
        Ok(Built::none())
    }
    fn realize(&self, part: &Part, graph: &AnatomyGraph) -> Option<PartGeom> {
        let node = node_index(graph, part.anatomy.first()?)?;
        let side = part.id.as_str().rsplit_once('.').map(|(_, s)| s).filter(|s| *s == "left" || *s == "right");
        match part.id.kind() {
            "muzzle" => {
                let mut g = PartGeom::of_segment(graph, node, 1)?;
                g.blobs = Some(graph.nodes[node].blobs.iter().enumerate().filter(|(_, b)| b.segment == 1).map(|(i, _)| i).collect());
                Some(g)
            }
            "bridge" => blob_geom(graph, node, &["nasal".into()]),
            "whisker_pad" => blob_geom(graph, node, &[format!("whisker_pad.{}", side?)]),
            "nose" | "nostril" | "philtrum" => blob_geom(graph, node, &["nose".into()]),
            _ => None,
        }
    }
    fn validate(&self, cx: &ValidateCtx<'_>) -> Vec<Finding> {
        let mut out = Vec::new();
        let (Some(nose), Some(poll)) = (cx.graph.landmarks.get("nose"), cx.graph.landmarks.get("poll")) else { return out };
        // The nose stays below the top of the skull (the carriage rule of the head builder).
        let Some(muzzle) = pid("head/muzzle") else { return out };
        if nose.position[1] > poll.position[1] {
            out.push(module_finding(&cx.module, "nose_below_poll", &muzzle, Category::Anatomy, "the nose rises above the poll".into()).evidence(measured(
                "nose height above the poll (m)",
                nose.position[1] - poll.position[1],
                (f32::MIN, 0.0),
            )));
        }
        // The muzzle grows out of the front of the skull.
        let realized = cx.design.part(&muzzle).and_then(|p| self.realize(p, cx.graph));
        if let (Some(m), Some(skull)) = (realized, crate::library::ear::skull_geom(cx.graph)) {
            let d = skull.distance(cx.graph, m.root);
            if d > 0.0 {
                out.push(
                    module_finding(&cx.module, "muzzle_root", &muzzle, Category::Anatomy, "the muzzle starts outside the skull".into()).evidence(measured(
                        "muzzle root outside the skull (m)",
                        d,
                        (f32::MIN, 0.0),
                    )),
                );
            }
        }
        out
    }
    fn deformation(&self, _cx: &DeclareCtx<'_>) -> DeformationSpec {
        DeformationSpec::default()
    }
}

impl ConstructionModule for Mouth {
    fn id(&self) -> ModuleId {
        ModuleId::new("mouth").expect("a valid id")
    }
    fn context(&self) -> ModuleContext {
        ModuleContext { classes: vec![RegionClass::Face], structures: vec![StructureKind::Jaw] }
    }
    fn schema(&self) -> Vec<ParamSpec> {
        Vec::new()
    }
    fn part_schemas(&self) -> Vec<PartSchema> {
        part_schemas("mouth", &|_| Vec::new())
    }
    fn declare(&self, cx: &DeclareCtx<'_>) -> Declared {
        let mut out = Declared::default();
        let Some(head) = head_node(cx.graph) else { return out };
        let jaw = cx.graph.nodes.iter().find(|n| n.kind == StructureKind::Jaw && n.parent.as_deref() == Some(head.id.as_str()));
        let jaw_node = jaw.map_or(head.id.as_str(), |j| j.id.as_str());
        // The tongue and the tooth rows are parts only when the face sets them (the open mouth,
        // docs/head-sculpt.md section 8): a closed mouth has neither.
        let mut skip = vec!["jaw", "chin"];
        if !cx.graph.art.get("face.tongue.length").is_some_and(|l| *l > 0.0) {
            skip.push("tongue");
        }
        for (kind, key) in [("teeth.upper", "face.teeth.upper.count"), ("teeth.lower", "face.teeth.lower.count")] {
            if !cx.graph.art.get(key).is_some_and(|c| *c >= 1.0) {
                skip.push(kind);
            }
        }
        declare_module_kinds("mouth", cx.graph, &head.id, &skip, &mut out);
        for key in ["jaw", "chin"] {
            let Some(k) = vocab::kind(key) else { continue };
            out.parts.extend(declare_kind(k, "", cx.graph, vec![jaw_node.to_string()], false, Vec::new()));
        }
        // The jaw hangs from the skull at its hinge and articulates with it; the chin is the jaw's.
        let rel = |kind: RelationKind, a: &str, b: &str| Some(Relation::new(kind, pid(a)?, pid(b)?));
        out.relations.extend(rel(RelationKind::EmergesFrom { region: "tmj".into() }, "head/jaw", "head/skull"));
        out.relations.extend(rel(RelationKind::ArticulatesWith { joint: "jaw".into() }, "head/jaw", "head/skull"));
        out.relations.extend(rel(RelationKind::EmergesFrom { region: "chin".into() }, "head/chin", "head/jaw"));
        out.relations.extend(crate::library::mirror_relations(&out.parts));
        out
    }
    fn build(&self, stage: Stage<'_, '_>) -> Result<Built> {
        let Stage::Piece(st) = stage else { return Ok(Built::none()) };
        let piece = crate::library::skull_muzzle::jaw(
            st.params,
            st.anchor,
            st.parent.anchors.get("chin"),
            st.parent.anchors.get("mouth"),
            st.parent_params,
            st.pg,
            st.ctx,
        );
        let built = Built::of_piece(&piece, &|_| thrum_gen_design::FormLevel::Secondary);
        st.out = Some(piece);
        Ok(built)
    }
    fn realize(&self, part: &Part, graph: &AnatomyGraph) -> Option<PartGeom> {
        let node = node_index(graph, part.anatomy.first()?)?;
        let n = &graph.nodes[node];
        match part.id.kind() {
            "jaw" if n.kind == StructureKind::Jaw => PartGeom::of_node(graph, node),
            "jaw" => blob_geom(graph, node, &["mandible".into()]),
            "chin" if n.kind == StructureKind::Jaw => blob_geom(graph, node, &["chin".into()]),
            "corner" => {
                let side = if part.id.side() == thrum_gen_core::Side::Right { "right" } else { "left" };
                blob_geom(graph, node, &[format!("lip.{side}")])
            }
            "mouth" | "line" | "lip.upper" | "lip.lower" | "interior" => blob_geom(graph, node, &["lip.left".into(), "lip.right".into()]),
            _ => None,
        }
    }
    fn validate(&self, _cx: &ValidateCtx<'_>) -> Vec<Finding> {
        Vec::new()
    }
    fn deformation(&self, cx: &DeclareCtx<'_>) -> DeformationSpec {
        let mut out = DeformationSpec::default();
        if let (Some(j), Some(id)) = (cx.graph.nodes.iter().find(|n| n.kind == StructureKind::Jaw), pid("head/jaw")) {
            if let Some(s) = j.segments.first() {
                out.joints.insert(id, thrum_gen_design::JointRange { kind: s.joint.kind, min_deg: s.joint.min_deg, max_deg: s.joint.max_deg });
            }
        }
        out
    }
}

impl ConstructionModule for Cheek {
    fn id(&self) -> ModuleId {
        ModuleId::new("cheek").expect("a valid id")
    }
    fn context(&self) -> ModuleContext {
        ModuleContext { classes: vec![RegionClass::Face], structures: Vec::new() }
    }
    fn schema(&self) -> Vec<ParamSpec> {
        Vec::new()
    }
    fn part_schemas(&self) -> Vec<PartSchema> {
        part_schemas("cheek", &|_| Vec::new())
    }
    fn declare(&self, cx: &DeclareCtx<'_>) -> Declared {
        let mut out = Declared::default();
        let Some(head) = head_node(cx.graph) else { return out };
        // Cheeks and their fur only where the head builder made cheek masses.
        let has = |n: &str| head.blobs.iter().any(|b| b.name == n);
        let mut skip: Vec<&str> = Vec::new();
        if !has("cheek.left") {
            skip.extend(["cheek", "ruff"]);
        }
        if !has("zygomatic.left") {
            skip.push("zygomatic");
        }
        if !has("throat") {
            skip.push("throat");
        }
        declare_module_kinds("cheek", cx.graph, &head.id, &skip, &mut out);
        out.relations.extend(crate::library::mirror_relations(&out.parts));
        out
    }
    fn build(&self, _stage: Stage<'_, '_>) -> Result<Built> {
        Ok(Built::none())
    }
    fn realize(&self, part: &Part, graph: &AnatomyGraph) -> Option<PartGeom> {
        let node = node_index(graph, part.anatomy.first()?)?;
        let side = part.id.side();
        let s = match side {
            thrum_gen_core::Side::Left => "left",
            thrum_gen_core::Side::Right => "right",
            thrum_gen_core::Side::Center => "",
        };
        match part.id.kind() {
            "cheek" => blob_geom(graph, node, &[format!("cheek.{s}")]),
            "zygomatic" => blob_geom(graph, node, &[format!("zygomatic.{s}")]),
            "throat" => blob_geom(graph, node, &["throat".into()]),
            _ => None,
        }
    }
    fn validate(&self, _cx: &ValidateCtx<'_>) -> Vec<Finding> {
        Vec::new()
    }
    fn deformation(&self, _cx: &DeclareCtx<'_>) -> DeformationSpec {
        DeformationSpec::default()
    }
}

// ------------------------------------------------------------------ landmarks

/// The contract landmarks (docs/face-vocabulary.md section 9) the head, jaw, eye, lid and ear
/// builders did not place themselves, from the realized graph: the eye outline points, nose
/// tip/top/bottom, brow ends, cheek peaks, jaw angles, ear root front/back, fold and tip, and
/// the crown/occiput/stop profile points.
pub(crate) fn add_landmarks(graph: &mut AnatomyGraph) {
    let added = contract_landmarks(graph);
    graph.landmarks.extend(added);
    // A head with a face cage: the points measured on its primary form.
    let on_form = crate::library::head_form::landmarks(graph);
    graph.landmarks.extend(on_form);
}

fn contract_landmarks(graph: &AnatomyGraph) -> Vec<(String, Landmark)> {
    let mut added: Vec<(String, Landmark)> = Vec::new();
    let Some(hi) = graph.nodes.iter().position(|n| n.kind == StructureKind::Head) else { return added };
    let head = graph.nodes[hi].clone();
    let mut put = |name: String, p: Vec3, node: &str, segment: u32| {
        added.push((name, Landmark { position: p.to_array(), node: node.to_string(), segment }));
    };
    let (Some(skull), Some(muzzle)) = (head.segments.first(), head.segments.get(1)) else { return Vec::new() };
    let f = normalize_or(v3(skull.end) - v3(skull.start), Vec3::Z);
    let up0 = v3(skull.up);
    let up = normalize_or(up0 - f * up0.dot(f), Vec3::Y);
    let m_start = graph.landmarks.get("muzzle.root").map_or(v3(muzzle.start), |l| v3(l.position));
    let fm = normalize_or(v3(muzzle.end) - m_start, f);
    let span = (v3(muzzle.end) - v3(skull.start)).length() * 2.0 + 0.5;
    let vol = |o: Vec3, d: Vec3| ray_exit(&head.segments, &head.blobs, o, d, span);
    let hid = head.id.clone();
    // Profile points on the midline.
    let root = graph.landmarks.get("muzzle.root").map(|l| v3(l.position));
    if let Some(pp) = profile_points(&head.segments, &head.blobs, skull, muzzle, root) {
        put("occiput".into(), pp.occiput, &hid, 0);
        put("crown".into(), pp.crown, &hid, 0);
        put("stop".into(), pp.stop, &hid, 1);
        put("nose.tip".into(), pp.tip, &hid, 1);
    }
    if let Some(n) = head.blobs.iter().find(|b| b.name == "nose") {
        let nc = v3(n.center);
        let um = normalize_or(up - fm * up.dot(fm), up);
        // The pad's own top and bottom (the head's volume runs on above and below it).
        let pad = std::slice::from_ref(n);
        put("nose.top".into(), ray_exit(&[], pad, nc, um, span), &hid, 1);
        put("nose.bottom".into(), ray_exit(&[], pad, nc, -um, span), &hid, 1);
        if let Some(lf) = graph.landmarks.get("lip_front").map(|l| v3(l.position)) {
            put("philtrum.base".into(), lf, &hid, 1);
            put("lip.front".into(), lf, &hid, 1);
        }
    }
    for side in ["left", "right"] {
        let sx = if side == "left" { 1.0 } else { -1.0 };
        if let Some(b) = head.blobs.iter().find(|b| b.name == format!("cheek.{side}")) {
            put(format!("cheek.{side}.peak"), vol(v3(b.center), Vec3::X * sx), &hid, 0);
        }
        if let Some(l) = graph.landmarks.get(&format!("nostril.{side}")).cloned() {
            put(format!("nostril.{side}"), v3(l.position), &hid, 1);
        }
        if let Some(l) = graph.landmarks.get(&format!("mouth_corner.{side}")).cloned() {
            put(format!("mouth.corner.{side}"), v3(l.position), &hid, 1);
        }
        // Brow ends: the brow mass's long axis, inner end toward the midline.
        if let Some(bn) = graph.nodes.iter().find(|n| n.kind == StructureKind::Brow && n.id.ends_with(side)) {
            if let Some(b) = bn.blobs.first() {
                let c = v3(b.center);
                let ax = v3(b.axes[0]) * b.radii[0];
                let (a, z) = (c + ax, c - ax);
                let (inner, outer) = if a.x.abs() < z.x.abs() { (a, z) } else { (z, a) };
                let top = v3(b.axes[1]) * b.radii[1];
                let top = if top.y >= 0.0 { top } else { -top };
                put(format!("brow.{side}.inner"), inner, &bn.id, 0);
                put(format!("brow.{side}.outer"), outer, &bn.id, 0);
                put(format!("brow.{side}.peak"), c + top, &bn.id, 0);
            }
        }
        // The eye outline: the rim of the cage's lid margin at rest, from the lid closures and the
        // outline parameters.
        let eye_node = graph.nodes.iter().find(|n| n.kind == StructureKind::Eye && n.id.ends_with(side)).cloned();
        if let Some(en) = eye_node {
            if let Some(ball) = en.parts.iter().find(|p| p.kind == thrum_gen_core::PartKind::Eyeball) {
                let ce = v3(ball.center);
                let r = ball.size[0];
                let g = graph.nodes[hi].anchors.get(&format!("eye.{side}")).map_or(v3(ball.axes[1]), |a| normalize_or(v3(a.direction), f));
                put(format!("eye.{side}.centre"), ce, &en.id, 0);
                let lid = |prefix: &str| -> f32 {
                    graph.nodes.iter().find(|n| n.id == format!("{prefix}.{side}")).and_then(|n| n.parts.first()).map_or(0.25, |p| p.params[0])
                };
                let (ku, kl) = (lid("lid.upper").clamp(0.0, 1.0 / 0.55), lid("lid.lower").clamp(0.0, 2.25));
                let shape = vocab::EyeShape::from_art(&graph.art, 1.0 - 0.55 * ku, 0.9 - 0.4 * kl, 1.1);
                // Toward the nose along the head, made square to the gaze (the cage's loop frame).
                let tp = normalize_or(f - g * f.dot(g), f);
                let ue = normalize_or(up - g * up.dot(g) - tp * up.dot(tp), up);
                let at = |psi: f32| {
                    let (a, q) = shape.rim(psi);
                    let t = normalize_or(tp * q.cos() + ue * q.sin(), tp);
                    ce + (g * a.cos() + t * a.sin()) * (1.01 * r)
                };
                put(format!("eye.{side}.canthus.inner"), at(0.0), &en.id, 0);
                put(format!("eye.{side}.canthus.outer"), at(std::f32::consts::PI), &en.id, 0);
                let samples: Vec<Vec3> = (1..32).map(|k| at(std::f32::consts::PI * k as f32 / 32.0)).collect();
                let lows: Vec<Vec3> = (1..32).map(|k| at(-std::f32::consts::PI * k as f32 / 32.0)).collect();
                if let Some(pk) = samples.iter().copied().max_by(|a, b| a.dot(up).total_cmp(&b.dot(up))) {
                    put(format!("eye.{side}.lid.upper.peak"), pk, &en.id, 0);
                }
                if let Some(lo) = lows.iter().copied().min_by(|a, b| a.dot(up).total_cmp(&b.dot(up))) {
                    put(format!("eye.{side}.lid.lower.low"), lo, &en.id, 0);
                }
            }
        }
        // Jaw angle: the low back corner of the masseter over the ramus.
        if let Some(jn) = graph.nodes.iter().find(|n| n.kind == StructureKind::Jaw) {
            // By where the mass sits, not by its name: the jaw's lateral axis points to the
            // creature's right, so its `masseter.left` is on the right (audit K4).
            if let Some(b) = jn.blobs.iter().find(|b| b.name.starts_with("masseter.") && b.center[0] * sx > 0.0) {
                put(format!("jaw.angle.{side}"), v3(b.center) - up * (0.8 * b.radii[2]), &jn.id, 0);
            }
        }
        // Ears: root front and back on the skull, the fold, the tip.
        if let Some(an) = graph.nodes.iter().find(|n| n.kind == StructureKind::Ear && n.id.ends_with(side)) {
            if let (Some(s0), Some(s1)) = (an.segments.first(), an.segments.last()) {
                let root = v3(s0.start);
                let half = s0.radii_start[0];
                let leaf = normalize_or(v3(s0.up).cross(v3(s0.end) - v3(s0.start)), f);
                let leaf = if leaf.dot(f) >= 0.0 { leaf } else { -leaf };
                put(format!("ear.{side}.root.front"), root + leaf * half, &an.id, 0);
                put(format!("ear.{side}.root.back"), root - leaf * half, &an.id, 0);
                put(format!("ear.{side}.fold"), v3(s0.end), &an.id, 0);
                put(format!("ear.{side}.tip"), v3(s1.end), &an.id, (an.segments.len() - 1) as u32);
            }
        }
    }
    added
}

// ------------------------------------------------------------------ derived measures

/// The derived face measures (docs/face-vocabulary.md section 8), read-only, from the realized
/// graph's landmarks and resolved face values. Units as named; ratios are dimensionless.
///
/// `babyness` is a convention, not a fact: the mean of four normalized scores (eye size from 0.12
/// to 0.3 of the skull width, eye height low on the face, muzzle ratio from 0.45 down to 0.15, skull
/// dome), each clamped to `0..1`.
pub fn face_measures(graph: &AnatomyGraph) -> BTreeMap<String, f32> {
    let mut m = BTreeMap::new();
    let lm = |n: &str| graph.landmarks.get(n).map(|l| v3(l.position));
    let fv = |k: &str| graph.face.get(k).copied();
    let Some(head) = graph.nodes.iter().find(|n| n.kind == StructureKind::Head) else { return m };
    let Some(skull) = head.segments.first() else { return m };
    let hw = fv("skull.width").unwrap_or(2.0 * skull.radii_start[0]);
    let hh = fv("skull.height").map_or(2.0 * skull.radii_start[1], |r| r * hw);
    let f = normalize_or(v3(skull.end) - v3(skull.start), Vec3::Z);
    let up0 = v3(skull.up);
    let up = normalize_or(up0 - f * up0.dot(f), Vec3::Y);
    let (Some(occ), Some(tip)) = (lm("occiput"), lm("nose.tip")) else { return m };
    // The occiput landmark lies on the skull's bone; the realized head runs the soft tissue further
    // back (as `muzzle.length` measures it).
    // (On a head form the occiput is already the skin's back.)
    let soft = if thrum_gen_design::head_form::selected(graph) { 0.0 } else { 0.5 * (hw - 2.0 * skull.radii_start[0]) };
    let hl = (tip - occ).length() + soft;
    if let Some(stop) = lm("stop") {
        let ml = (tip - stop).length();
        m.insert("muzzle_ratio".into(), ml / hl.max(1e-6));
    }
    let eyes = (lm("eye.left.centre"), lm("eye.right.centre"));
    let eye_r = graph
        .nodes
        .iter()
        .filter(|n| n.kind == StructureKind::Eye)
        .flat_map(|n| n.parts.iter())
        .find(|p| p.kind == thrum_gen_core::PartKind::Eyeball)
        .map(|p| p.size[0]);
    if let Some(r) = eye_r {
        m.insert("eye_size_ratio".into(), 2.0 * r / hw);
    }
    if let (Some(l), Some(r)) = eyes {
        m.insert("interocular_ratio".into(), (l - r).length() / hw);
        if let Some(er) = eye_r {
            // Inner-corner gap over one eye's width.
            let gap = match (lm("eye.left.canthus.inner"), lm("eye.right.canthus.inner")) {
                (Some(a), Some(b)) => (a - b).length(),
                _ => (l - r).length() - 2.0 * er,
            };
            m.insert("interocular_eye_width".into(), gap / (2.0 * er));
        }
        let muzzle_root = head.segments.get(1).map_or(v3(skull.end), |m| v3(m.start));
        m.insert("eye_height_ratio".into(), (l - muzzle_root).dot(up) / hh);
        if let (Some(er), Some(stop)) = (eye_r, lm("stop")) {
            m.insert("eye_muzzle_gap".into(), ((l - up * er) - stop).dot(up) / hh);
        }
        // Mirror error of the paired landmarks, relative to the skull width.
        let mut err = 0.0f32;
        for (a, b) in graph.landmarks.iter().filter_map(|(k, v)| {
            let other = if k.contains(".left") { k.replace(".left", ".right") } else { return None };
            graph.landmarks.get(&other).map(|w| (v3(v.position), v3(w.position)))
        }) {
            err = err.max((a - mirror_v(b)).length());
        }
        m.insert("symmetry_error".into(), err / hw);
    }
    if let (Some(a), Some(b)) = (lm("eye.left.canthus.inner"), lm("eye.left.canthus.outer")) {
        let w = (a - b).length();
        if let (Some(t), Some(lo)) = (lm("eye.left.lid.upper.peak"), lm("eye.left.lid.lower.low")) {
            let h = (t - lo).dot(up).abs();
            m.insert("eye_aspect".into(), w / h.max(1e-6));
        }
    }
    if let Some(nose) = head.blobs.iter().find(|b| b.name == "nose") {
        m.insert("nose_size_ratio".into(), 2.0 * nose.radii[0] / hw);
    }
    if let (Some(l), Some(r)) = (lm("mouth.corner.left"), lm("mouth.corner.right")) {
        m.insert("mouth_width_ratio".into(), (l - r).length() / hw);
    }
    if let (Some(root), Some(tip)) = (lm("ear.left.fold"), lm("ear.left.tip")) {
        let base = graph.nodes.iter().find(|n| n.kind == StructureKind::Ear).and_then(|n| n.segments.first()).map(|s| v3(s.start));
        let len = base.map_or(0.0, |b| (root - b).length()) + (tip - root).length();
        m.insert("ear_length_ratio".into(), len / hh);
    }
    if let (Some(rf), Some(l)) = (lm("ear.left.root.front"), eyes.0) {
        m.insert("ear_set_height".into(), (rf - l).dot(up) / hh);
    }
    if let Some(stop) = lm("stop") {
        // Step from the forehead in front of the brows down to the bridge at the stop.
        let fore = ray_exit(&head.segments, &head.blobs, v3(skull.end) + up * (0.25 * hh), f, 2.0 * hl);
        m.insert("stop_depth".into(), (fore.dot(f) - stop.dot(f)).max(0.0) / hh);
    }
    if let Some(c) = lm("cheek.left.peak") {
        // The face's width across the cheeks' outermost points.
        m.insert("cheek_fullness".into(), 2.0 * c.x.abs() / hw);
    }
    if let (Some(top), Some(chin)) = (lm("crown"), lm("chin")) {
        m.insert("face_index".into(), (top - chin).dot(up).abs() / hw);
    }
    let dome = fv("skull.dome").unwrap_or(0.6);
    let score = |v: Option<&f32>, lo: f32, hi: f32| v.map_or(0.5, |x| ((x - lo) / (hi - lo)).clamp(0.0, 1.0));
    let b = (score(m.get("eye_size_ratio"), 0.12, 0.3)
        + (1.0 - score(m.get("eye_height_ratio"), 0.1, 0.6))
        + (1.0 - score(m.get("muzzle_ratio"), 0.15, 0.45))
        + dome.clamp(0.0, 1.0))
        / 4.0;
    m.insert("babyness".into(), b);
    m
}
