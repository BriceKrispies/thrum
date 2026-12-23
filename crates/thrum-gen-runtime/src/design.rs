//! The Creature Design IR as synthesis drives it (docs/design-ir.md, sections 1, 9, 12-14).
//!
//! ```text
//! document (species, seed, events, design.profile, design.revisions)
//!   -> compile_designed pass 1 (default design)            thrum-gen-anatomy
//!   -> apply(default, log)                                  thrum-gen-design::revise
//!   -> resolve_overrides(default, revised)                  thrum-gen-design::resolve
//!   -> compile_designed pass 2 (overrides, level mask)     thrum-gen-anatomy
//!   -> geometry, surface (Surface bindings), motion (Motion bindings)   synth.rs
//! ```
//!
//! This module holds what that flow needs besides the compile itself: the art-direction profiles
//! (built in, plus `*.json` files from the profile directories), the revision log as the creature
//! document stores it, the plain-data identity and surface inputs, realized measurements of
//! design parts and the mapping of design errors to `OntogenError`s that name parts, relations
//! and constraints.

use crate::creature;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use thrum_gen_anatomy::DesignInputs;
use thrum_gen_core::{
    content_hash, hash_bytes, AnatomyGraph, ArtDirection, CreatureDocument, DesignLogRecord, DesignRecord, Diagnostic, MeshData, OntogenError, Result,
    Severity, SpeciesDefinition,
};
use thrum_gen_design::{
    apply, resolve_overrides, AcquiredTrait, ArtProfile, CreatureDesign, DesignContext, DesignOverrides, Finding, FindingSource, IdentityInput, LevelMask,
    LoadedProfile, ModuleRegistry, PartId, ProfileSet, Rejection, ResolveError, RevisionError, RevisionLog, Subject, SurfaceDesign,
};
use thrum_gen_development as dev;

/// Profiles compiled into the binary; a built-in id always resolves to the built-in profile.
pub const BUILTIN_PROFILES: &[(&str, &str)] = &[("storybook", crate::critique::design::STORYBOOK)];

/// The construction-module schemas of the anatomy's library (built once).
pub fn modules() -> &'static ModuleRegistry {
    static REGISTRY: OnceLock<ModuleRegistry> = OnceLock::new();
    REGISTRY.get_or_init(thrum_gen_anatomy::registry)
}

// ------------------------------------------------------------------ profiles

/// Directories searched for `*.json` art-direction profiles when nothing else is configured:
/// `ONTOGEN_PROFILE_DIR` (when set), then `examples/profiles`.
pub fn default_profile_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(dir) = std::env::var("ONTOGEN_PROFILE_DIR") {
        dirs.push(PathBuf::from(dir));
    }
    dirs.push(PathBuf::from("assets/gen/profiles"));
    dirs
}

/// One loaded profile and where it came from.
#[derive(Clone, Debug, Serialize)]
pub struct ProfileInfo {
    pub id: String,
    pub version: u32,
    pub name: String,
    pub description: String,
    pub hash: thrum_gen_core::ContentHash,
    /// `builtin:<id>` or the file it was read from.
    pub source: String,
}

/// A profile file that does not load.
#[derive(Clone, Debug, Serialize)]
pub struct ProfileProblem {
    pub source: String,
    pub errors: Vec<String>,
}

/// Every profile that can be referred to by id.
#[derive(Clone, Debug, Default)]
pub struct Profiles {
    pub set: ProfileSet,
    /// Sorted by id.
    pub info: Vec<ProfileInfo>,
    pub problems: Vec<ProfileProblem>,
}

impl Profiles {
    pub fn ids(&self) -> Vec<String> {
        self.info.iter().map(|i| i.id.clone()).collect()
    }

    /// The profile `id`, or `design.profile_unknown` naming it.
    pub fn get(&self, id: &str) -> Result<&LoadedProfile> {
        self.set.get(id).ok_or_else(|| {
            let mut hint = format!("known profiles: {}", self.ids().join(", "));
            for p in &self.problems {
                hint.push_str(&format!("; `{}` does not load: {}", p.source, p.errors.join(", ")));
            }
            OntogenError::new("design.profile_unknown", format!("no art-direction profile `{id}` is loaded")).subject(id.to_string()).hint(hint)
        })
    }
}

fn profile_info(p: &LoadedProfile, source: String) -> ProfileInfo {
    ProfileInfo { id: p.id.clone(), version: p.version, name: p.name.clone(), description: p.description.clone(), hash: p.hash().clone(), source }
}

/// Parse one profile document.
pub fn parse_profile(text: &str, source: &str) -> Result<LoadedProfile> {
    ArtProfile::from_json(text).map_err(|errors| {
        let lines: Vec<String> = errors.iter().map(ToString::to_string).collect();
        OntogenError::new("profile.invalid", format!("`{source}` is not a valid ontogen.artprofile/1 profile: {}", lines.join("; ")))
            .subject(source.to_string())
            .hint("see schemas/artprofile.schema.json and examples/profiles/storybook.json")
    })
}

/// Built-in profiles first (a built-in id cannot be shadowed), then the `*.json` files of `dirs`
/// in directory order and file-name order within a directory; the first profile with an id wins.
/// Files that do not load are reported in `problems`, not skipped silently.
pub fn load_profiles(dirs: &[PathBuf]) -> Profiles {
    let mut out = Profiles::default();
    for (id, text) in BUILTIN_PROFILES {
        if let Ok(p) = parse_profile(text, &format!("builtin:{id}")) {
            out.info.push(profile_info(&p, format!("builtin:{id}")));
            out.set.insert(p);
        }
    }
    for dir in dirs {
        let Ok(rd) = std::fs::read_dir(dir) else { continue };
        let mut files: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.extension().and_then(|e| e.to_str()) == Some("json")).collect();
        files.sort();
        for path in files {
            let source = path.display().to_string();
            let loaded = std::fs::read_to_string(&path)
                .map_err(|e| OntogenError::new("io.read_failed", format!("cannot read `{source}`: {e}")))
                .and_then(|text| parse_profile(&text, &source));
            match loaded {
                Ok(p) if out.set.get(&p.id).is_none() => {
                    out.info.push(profile_info(&p, source));
                    out.set.insert(p);
                }
                Ok(_) => {}
                Err(e) => out.problems.push(ProfileProblem { source, errors: vec![e.message] }),
            }
        }
    }
    out.info.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// Load a profile by id from `profiles`, or from a file when `name_or_path` ends in `.json` or
/// contains a path separator.
pub fn resolve_profile(profiles: &Profiles, name_or_path: &str) -> Result<(LoadedProfile, String)> {
    if name_or_path.ends_with(".json") || name_or_path.contains('/') || name_or_path.contains('\\') {
        let text = std::fs::read_to_string(name_or_path)
            .map_err(|e| OntogenError::new("io.read_failed", format!("cannot read `{name_or_path}`: {e}")).subject(name_or_path.to_string()))?;
        return Ok((parse_profile(&text, name_or_path)?, name_or_path.to_string()));
    }
    let p = profiles.get(name_or_path)?;
    let source = profiles.info.iter().find(|i| i.id == name_or_path).map(|i| i.source.clone()).unwrap_or_default();
    Ok((p.clone(), source))
}

/// The profiles of the default directories, loaded once per process (for callers without a
/// session, such as [`crate::synth::Synthesizer::anatomy`]).
pub fn default_profiles() -> Arc<Profiles> {
    static DEFAULT: OnceLock<Arc<Profiles>> = OnceLock::new();
    DEFAULT.get_or_init(|| Arc::new(load_profiles(&default_profile_dirs()))).clone()
}

// ------------------------------------------------------------------ the document's log

/// The revision log a creature document records (empty when it has no design section).
pub fn revision_log(doc: &CreatureDocument) -> Result<RevisionLog> {
    let Some(record) = &doc.design else { return Ok(RevisionLog::default()) };
    let value = serde_json::to_value(&record.revisions)?;
    serde_json::from_value(value).map_err(|e| {
        OntogenError::new("design.log_invalid", format!("the creature's design revisions do not parse: {e}"))
            .subject("design.revisions")
            .hint("the log follows schemas/revision.schema.json; write it only through `revise apply` and `revise rollback`")
    })
}

/// Record `profile` and `log` in the document and recompute its hashes. A default profile with
/// an empty log removes the design section, so the document hashes as if it never had one.
pub fn record_design(doc: &mut CreatureDocument, profile: &str, log: &RevisionLog) -> Result<()> {
    let revisions: DesignLogRecord = serde_json::from_value(serde_json::to_value(log)?)?;
    let record = DesignRecord { profile: profile.to_string(), revisions };
    doc.design = if record.is_default() { None } else { Some(record) };
    creature::refresh(doc)
}

/// Head of the effective chain, as written in cache keys and manifests (`-` without revisions).
pub fn head_label(log: &RevisionLog) -> String {
    log.head.as_ref().map_or_else(|| "-".to_string(), |h| h.to_string())
}

/// Hash of the revision chain (the whole log and its head): the manifest's revision chain hash.
pub fn chain_hash(log: &RevisionLog) -> Result<thrum_gen_core::ContentHash> {
    content_hash(log)
}

// ------------------------------------------------------------------ compile inputs

/// Who the creature is, for the design's identity.
pub fn identity_input(doc: &CreatureDocument, species: &SpeciesDefinition) -> IdentityInput {
    let acquired = doc
        .development
        .injuries
        .iter()
        .map(|inj| AcquiredTrait {
            event: inj.id.clone(),
            kind: "injury".to_string(),
            target: inj.target.clone(),
            value: inj.severity.to_f32(),
            tick: inj.tick,
        })
        .collect();
    IdentityInput {
        species: species.id.clone(),
        species_revision: species.revision,
        creature_id: doc.creature_id.clone(),
        seed: doc.seed,
        lineage: doc.genome.shape_families.clone(),
        inherited: doc.genome.traits.iter().map(|(k, v)| (k.clone(), v.to_f32())).collect(),
        acquired,
    }
}

/// The surface design the compile starts from: the creature's palette. Material regions and the
/// marking scheme are not yet lifted from the material stage, so they start empty.
pub fn surface_input(doc: &CreatureDocument) -> SurfaceDesign {
    SurfaceDesign { palette: doc.material.palette.clone(), ..SurfaceDesign::default() }
}

/// A creature compiled with its design: the realized graph (with overrides and level mask), the
/// default design, the revised design, the overrides between them and the log they came from.
#[derive(Clone, Debug)]
pub struct DesignedAnatomy {
    pub graph: AnatomyGraph,
    pub default: CreatureDesign,
    pub design: CreatureDesign,
    pub overrides: DesignOverrides,
    pub log: RevisionLog,
    pub levels: LevelMask,
    /// The base profile (`design.profile` of the document).
    pub profile: LoadedProfile,
}

/// Compile `doc` under `art` with its design: pass 1 derives the default design, the document's
/// revisions are applied to it, the overrides resolved, and pass 2 compiles them with the level
/// mask. Without revisions and with every level, pass 1's graph is the result, so a creature
/// without revisions has exactly the geometry it had before the design layer.
pub fn compile(doc: &CreatureDocument, art: &ArtDirection, profiles: &Profiles, levels: LevelMask) -> Result<DesignedAnatomy> {
    let species = doc.inline_species()?;
    let phenotype = dev::express_phenotype(species, &doc.genome, &doc.development)?;
    let base_env = dev::expression_env(&doc.genome, &doc.development, species, &phenotype);
    let personality = dev::express_personality(species, &doc.genome, &doc.development, &phenotype)?;
    let env = creature::derived_env(&base_env, &personality, art);
    let profile = profiles.get(doc.design_profile())?.clone();
    let identity = identity_input(doc, species);
    let personality_f32: BTreeMap<String, f32> = personality.iter().map(|(k, v)| (k.clone(), v.to_f32())).collect();
    let surface = surface_input(doc);
    let none = DesignOverrides::default();
    let first =
        DesignInputs { profile: &profile, identity: &identity, personality: &personality_f32, surface: &surface, overrides: &none, mask: LevelMask::ALL };
    let (graph, default) = thrum_gen_anatomy::compile_designed(species, &phenotype, &env, &doc.development, art, &first)?;
    let log = revision_log(doc)?;
    let ctx = DesignContext { modules: modules(), profiles: &profiles.set };
    let design = apply(&default, &log, ctx).map_err(revision_error)?;
    let overrides = resolve_overrides(&default, &design).map_err(resolve_error)?;
    let mut graph = if !shapes_anatomy(&overrides) && levels == LevelMask::ALL {
        graph
    } else {
        let second = DesignInputs { overrides: &overrides, mask: levels, ..first };
        thrum_gen_anatomy::compile_designed(species, &phenotype, &env, &doc.development, art, &second)?.0
    };
    // The head's sculpt edits are not anatomy: they ride on the graph to the mesh stage.
    graph.sculpt = overrides.sculpt.clone();
    Ok(DesignedAnatomy { graph, default, design, overrides, log, levels, profile })
}

/// True when the overrides change construction: structure, form, part, shape, module or relation
/// overrides. Surface and motion bindings and mesh corrections are not anatomy, so a revision that
/// only touches them keeps the first pass's graph.
pub fn shapes_anatomy(o: &DesignOverrides) -> bool {
    !(o.structure.is_empty()
        && o.form.is_empty()
        && o.part.is_empty()
        && o.shapes.is_empty()
        && o.modules.is_empty()
        && o.relations.is_empty()
        && o.junctions.is_empty())
}

// ------------------------------------------------------------------ surface and motion

/// The anatomy graph the material stage reads: `graph` with the numeric surface overrides
/// (`look.*`, `marking.*`, `material.*`, `color.*`, ... keys of the art map) set and the keys a
/// revision removed taken out. `None` when no surface key changes the art map.
pub fn surfaced_graph(graph: &AnatomyGraph, overrides: &DesignOverrides) -> Option<AnatomyGraph> {
    let mut changed = false;
    let mut art = graph.art.clone();
    for (key, value) in &overrides.surface {
        match value {
            serde_json::Value::Number(n) => {
                if let Some(v) = n.as_f64().map(|v| v as f32).filter(|v| v.is_finite()) {
                    art.insert(key.clone(), v);
                    changed = true;
                }
            }
            serde_json::Value::Null => {
                changed |= art.remove(key).is_some();
            }
            serde_json::Value::Bool(b) => {
                art.insert(key.clone(), if *b { 1.0 } else { 0.0 });
                changed = true;
            }
            // `palette` and other string keys have no art-map form.
            _ => {}
        }
    }
    changed.then(|| AnatomyGraph { art, ..graph.clone() })
}

/// What a revision set that no stage realizes yet, reported instead of silently dropped: surface
/// keys with string values (`surface:palette`; the material descriptor is resolved from the species
/// palettes) and mesh corrections (`mesh_correction:<part>`).
pub fn unrealized(overrides: &DesignOverrides) -> Vec<String> {
    let mut out: Vec<String> =
        overrides.surface.iter().filter(|(_, v)| v.is_string() || v.is_array() || v.is_object()).map(|(k, _)| format!("surface:{k}")).collect();
    out.extend(overrides.corrections.iter().filter(|(_, c)| !c.is_empty()).map(|(p, _)| format!("mesh_correction:{p}")));
    out
}

/// Motion bindings as animation parameters (`key = value`).
pub fn motion_params(overrides: &DesignOverrides) -> BTreeMap<String, f32> {
    overrides.motion.iter().map(|(k, o)| (k.clone(), o.value)).collect()
}

// ------------------------------------------------------------------ measurements

/// A design part measured on the realized anatomy graph: its own masses (blobs named like the
/// part) when it has them, else the whole anatomy nodes it covers.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct AnatomyMeasure {
    /// `anatomy.masses` (masses named like the part) or `anatomy.nodes` (whole nodes).
    pub source: &'static str,
    pub nodes: Vec<String>,
    /// Masses or segments measured.
    pub elements: u32,
    pub volume_m3: f32,
    pub centroid: [f32; 3],
    /// Axis-aligned extent (m).
    pub extent: [f32; 3],
}

/// Name of a part's masses: its leaf without the side suffix (`limb.hind.left/haunch` -> `haunch`,
/// `head/ear.left` -> `ear`).
fn mass_name(part: &PartId) -> &str {
    let leaf = part.leaf();
    leaf.strip_suffix(".left").or_else(|| leaf.strip_suffix(".right")).unwrap_or(leaf)
}

/// Measure `part` of `design` on `graph`; `None` when the part covers no node of the graph.
pub fn anatomy_measure(design: &CreatureDesign, graph: &AnatomyGraph, part: &PartId) -> Option<AnatomyMeasure> {
    let p = design.part(part)?;
    let nodes: Vec<&thrum_gen_core::AnatomyNode> = p.anatomy.iter().filter_map(|id| graph.node(id)).collect();
    if nodes.is_empty() {
        return None;
    }
    let name = mass_name(part);
    let mut volume = 0.0f32;
    let mut weighted = [0.0f32; 3];
    let mut lo = [f32::MAX; 3];
    let mut hi = [f32::MIN; 3];
    let mut elements = 0u32;
    let mut add = |c: [f32; 3], v: f32, half: [f32; 3]| {
        volume += v;
        for k in 0..3 {
            weighted[k] += c[k] * v;
            lo[k] = lo[k].min(c[k] - half[k]);
            hi[k] = hi[k].max(c[k] + half[k]);
        }
    };
    for node in &nodes {
        for b in node.blobs.iter().filter(|b| b.name == name && !b.subtract) {
            let v = 4.0 / 3.0 * std::f32::consts::PI * b.radii[0] * b.radii[1] * b.radii[2];
            let half: [f32; 3] = std::array::from_fn(|k| (0..3).map(|i| (b.radii[i] * b.axes[i][k]).powi(2)).sum::<f32>().sqrt());
            add(b.center, v, half);
            elements += 1;
        }
    }
    let source = if elements > 0 {
        "anatomy.masses"
    } else {
        for node in &nodes {
            for s in &node.segments {
                let d: [f32; 3] = std::array::from_fn(|k| s.end[k] - s.start[k]);
                let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
                let (a0, a1) = (s.radii_start[0] * s.radii_start[1], s.radii_end[0] * s.radii_end[1]);
                let v = len * std::f32::consts::PI / 3.0 * (a0 + a1 + (a0 * a1).max(0.0).sqrt());
                let r = s.radii_start[0].max(s.radii_start[1]).max(s.radii_end[0]).max(s.radii_end[1]);
                let c: [f32; 3] = std::array::from_fn(|k| 0.5 * (s.start[k] + s.end[k]));
                let half: [f32; 3] = std::array::from_fn(|k| 0.5 * d[k].abs() + r);
                add(c, v, half);
                elements += 1;
            }
        }
        "anatomy.nodes"
    };
    if elements == 0 {
        return None;
    }
    let centroid = if volume > 0.0 { weighted.map(|w| w / volume) } else { std::array::from_fn(|k| 0.5 * (lo[k] + hi[k])) };
    Some(AnatomyMeasure {
        source,
        nodes: nodes.iter().map(|n| n.id.clone()).collect(),
        elements,
        volume_m3: volume,
        centroid,
        extent: std::array::from_fn(|k| hi[k] - lo[k]),
    })
}

/// The vertices of one mesh part (`MeshData::part_ids`), measured.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct MeshPartMeasure {
    pub vertices: u32,
    pub centroid: [f32; 3],
    pub bounds_min: [f32; 3],
    pub bounds_max: [f32; 3],
    /// Hash of the part's vertex positions in mesh order: equal hashes mean bit-identical vertices.
    pub positions_hash: String,
}

/// Every mesh part, measured, by part id.
pub fn mesh_part_measures(mesh: &MeshData) -> BTreeMap<String, MeshPartMeasure> {
    let mut groups: BTreeMap<u16, Vec<usize>> = BTreeMap::new();
    for (v, &part) in mesh.vertex_part.iter().enumerate() {
        groups.entry(part).or_default().push(v);
    }
    let mut out = BTreeMap::new();
    for (part, verts) in groups {
        let Some(id) = mesh.part_ids.get(part as usize) else { continue };
        let mut lo = [f32::MAX; 3];
        let mut hi = [f32::MIN; 3];
        let mut sum = [0.0f64; 3];
        let mut bytes = Vec::with_capacity(verts.len() * 12);
        for &v in &verts {
            let p = mesh.positions[v];
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
                sum[k] += f64::from(p[k]);
                bytes.extend_from_slice(&p[k].to_le_bytes());
            }
        }
        let n = verts.len().max(1) as f64;
        out.insert(
            id.clone(),
            MeshPartMeasure {
                vertices: verts.len() as u32,
                centroid: sum.map(|s| (s / n) as f32),
                bounds_min: lo,
                bounds_max: hi,
                positions_hash: hash_bytes(&bytes).short(16).to_string(),
            },
        );
    }
    out
}

/// Positions of the vertices of mesh part `part`, in mesh order.
pub fn mesh_part_positions(mesh: &MeshData, part: &str) -> Vec<[f32; 3]> {
    // A part owns the vertices labelled with it and with any part below it (`head/ear.left/rim`).
    let below = format!("{part}/");
    let owned: Vec<bool> = mesh.part_ids.iter().map(|p| p == part || p.starts_with(&below)).collect();
    mesh.vertex_part.iter().zip(&mesh.positions).filter(|(p, _)| owned.get(**p as usize).copied().unwrap_or(false)).map(|(_, x)| *x).collect()
}

// ------------------------------------------------------------------ errors

fn subject_string(s: &Subject) -> String {
    match s {
        Subject::Part(p) => p.to_string(),
        Subject::Relation(r) => r.to_string(),
        Subject::Design => "design".to_string(),
    }
}

/// A revision log that cannot be applied, naming the revision and the part, parameter,
/// relation, module or profile it is about.
pub fn revision_error(e: RevisionError) -> OntogenError {
    let mut subjects: Vec<String> = Vec::new();
    match &e {
        RevisionError::UnknownPart { revision, part } | RevisionError::UnknownShape { revision, part, .. } => {
            subjects.extend([part.to_string(), revision.to_string()])
        }
        RevisionError::UnknownParam { revision, part, param } => subjects.extend([part.to_string(), format!("{part}#{param}"), revision.to_string()]),
        RevisionError::UnknownRelation { revision, relation } | RevisionError::RelationField { revision, relation, .. } => {
            subjects.extend([relation.to_string(), revision.to_string()])
        }
        RevisionError::UnknownModule { revision, module } => subjects.extend([module.to_string(), revision.to_string()]),
        RevisionError::ProfileUnavailable { revision, profile } => subjects.extend([profile.clone(), revision.to_string()]),
        RevisionError::IdMismatch { revision, .. }
        | RevisionError::Seq { revision, .. }
        | RevisionError::DuplicateId { revision }
        | RevisionError::Parent { revision, .. }
        | RevisionError::RollbackNotAlone { revision }
        | RevisionError::RollbackTarget { revision, .. }
        | RevisionError::Empty { revision }
        | RevisionError::Palette { revision }
        | RevisionError::NonFinite { revision, .. }
        | RevisionError::Sculpt { revision, .. } => subjects.push(revision.to_string()),
        RevisionError::UnknownHead { head } => subjects.push(head.to_string()),
        RevisionError::Hash { .. } => {}
    }
    OntogenError::new(e.code(), e.to_string())
        .subjects(subjects)
        .hint("`revise log` lists the revisions; `design part --part <id>` lists a part's parameters and `design relations` the relations")
}

/// Two parts drive one construction binding with different values.
pub fn resolve_error(e: ResolveError) -> OntogenError {
    OntogenError::new("design.resolve_conflict", e.to_string())
        .subjects([e.parts[0].to_string(), e.parts[1].to_string(), e.binding.clone()])
        .hint("give both parts the same value, or revise only one of them")
}

/// A finding as a diagnostic: its validator as the code, its subject and violated constraints as
/// subjects.
pub fn finding_diagnostic(f: &Finding) -> Diagnostic {
    let code = match &f.source {
        FindingSource::Deterministic { validator } => validator.clone(),
        FindingSource::Observation { observer } => format!("observation:{observer}"),
    };
    let mut d = Diagnostic::new(f.severity, &code, f.summary.clone()).subject(subject_string(&f.subject));
    for v in &f.violated {
        d = d.subject(v.clone());
    }
    d
}

/// The parts, relations and constraints a set of findings is about, in first-seen order.
pub fn finding_subjects(findings: &[Finding]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for f in findings {
        for s in std::iter::once(subject_string(&f.subject)).chain(f.violated.iter().cloned()) {
            if seen.insert(s.clone()) {
                out.push(s);
            }
        }
    }
    out
}

/// A rejected revision as `revise.rejected`, naming every part, relation and constraint involved.
pub fn rejection_error(r: &Rejection) -> OntogenError {
    let severity_error = r.findings.iter().any(|f| f.severity == Severity::Error);
    OntogenError::new("revise.rejected", r.to_string())
        .subjects(finding_subjects(&r.findings))
        .hint(if severity_error {
            "nothing was written; fix the named values (see `design part`), or name an identity key in `allow_identity_change`"
        } else {
            "nothing was written"
        })
        .with_diagnostics(r.findings.iter().map(finding_diagnostic).collect())
}

/// Read a JSON file named by a command parameter.
pub fn read_json_file(path: &Path, param: &str) -> Result<serde_json::Value> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| OntogenError::new("io.read_failed", format!("cannot read `{}`: {e}", path.display())).subject(param.to_string()))?;
    serde_json::from_str(&text)
        .map_err(|e| OntogenError::new("command.invalid_param", format!("`{}` is not JSON: {e}", path.display())).subject(param.to_string()))
}

// ------------------------------------------------------------------ revision helpers

/// `allow_identity_change` entries with their mirror counterparts added: part-level ops on a
/// mirrored part apply to its counterpart too, so allowing `head/eye.left` must allow the right
/// eye's values as well. Accepts part ids and `param:<part>#<param>` keys; others pass unchanged.
pub fn allow_with_mirrors(allow: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for key in allow {
        let mirror = if let Some(rest) = key.strip_prefix("param:") {
            rest.split_once('#').and_then(|(part, param)| PartId::new(part).ok()?.mirrored().map(|m| format!("param:{m}#{param}")))
        } else {
            PartId::new(key.as_str()).ok().and_then(|p| p.mirrored()).map(|m| m.to_string())
        };
        for k in std::iter::once(key).chain(mirror) {
            if !out.contains(&k) {
                out.push(k);
            }
        }
    }
    out
}

/// Surface values the effective revisions set (`null` for a key a revision removed), in key order.
pub fn surface_values(log: &RevisionLog) -> Result<BTreeMap<String, serde_json::Value>> {
    let mut out = BTreeMap::new();
    for i in thrum_gen_design::revise::effective_chain(log).map_err(revision_error)? {
        for op in &log.revisions[i].ops {
            if let thrum_gen_design::RevisionOp::SetSurface { key, value } = op {
                out.insert(key.clone(), value.clone());
            }
        }
    }
    Ok(out)
}

/// The art values a creature's revisions set, as the material resolution reads them
/// (`art.<key>`): numeric surface values only.
pub fn revised_art(doc: &CreatureDocument) -> Result<BTreeMap<String, thrum_gen_core::Fx>> {
    if doc.design.is_none() {
        return Ok(BTreeMap::new());
    }
    Ok(surface_values(&revision_log(doc)?)?
        .into_iter()
        .filter_map(|(k, v)| v.as_f64().filter(|x| x.is_finite()).map(|x| (k, thrum_gen_core::Fx::from_f32(x as f32))))
        .collect())
}

/// Translate the palette sugar `set_surface {key: "palette", value: "<palette id>"}` into the
/// palette pin the material stage reads (`look.palette`, the 1-based position of the palette in
/// the species' `material.palettes`). Returns the palette ids the ops pin, for the identity check.
pub fn translate_palette_ops(species: &SpeciesDefinition, ops: &mut [thrum_gen_design::RevisionOp]) -> Result<Vec<String>> {
    let mut pinned = Vec::new();
    for op in ops.iter_mut() {
        let thrum_gen_design::RevisionOp::SetSurface { key, value } = op else { continue };
        if key != "palette" {
            continue;
        }
        let Some(name) = value.as_str().map(str::to_string) else { continue };
        let ids: Vec<&str> = species.material.palettes.iter().map(|p| p.id.as_str()).collect();
        let index = ids.iter().position(|id| *id == name).ok_or_else(|| {
            OntogenError::new("design.palette_unknown", format!("species `{}` has no palette `{name}`", species.id))
                .subjects([name.clone(), "palette".to_string()])
                .hint(format!("palettes: {}", ids.join(", ")))
        })?;
        *key = "look.palette".to_string();
        *value = serde_json::Value::from(index as u64 + 1);
        pinned.push(name);
    }
    Ok(pinned)
}

/// Bounds of the mesh parts at or below `focus` (`head` covers `head/ear.left`); `None` when no
/// vertex belongs to one.
pub fn focus_bounds(mesh: &MeshData, focus: &str) -> Option<([f32; 3], [f32; 3])> {
    let mut lo = [f32::MAX; 3];
    let mut hi = [f32::MIN; 3];
    let mut any = false;
    for (id, m) in mesh_part_measures(mesh) {
        if id == focus || id.strip_prefix(focus).is_some_and(|r| r.starts_with('/')) {
            any = true;
            for k in 0..3 {
                lo[k] = lo[k].min(m.bounds_min[k]);
                hi[k] = hi[k].max(m.bounds_max[k]);
            }
        }
    }
    any.then_some((lo, hi))
}
