//! The Creature Design IR as generation drives it (Ontogen's `ontogen-runtime::design`, the parts
//! that the anatomy stage needs): profile parsing, the document's revision log, the two-pass
//! designed compile and the surface overrides that reach the material stage.

use std::collections::BTreeMap;
use thrum_gen_anatomy::DesignInputs;
use thrum_gen_core::{AnatomyGraph, ArtDirection, CreatureDocument, Diagnostic, Fx, OntogenError, Result, Severity, SpeciesDefinition};
use thrum_gen_design::{
    apply, resolve_overrides, AcquiredTrait, ArtProfile, DesignContext, DesignOverrides, Finding, FindingSource, IdentityInput, LevelMask, LoadedProfile,
    ModuleRegistry, ProfileSet, ResolveError, RevisionError, RevisionLog, RevisionOp, Subject, SurfaceDesign,
};
use thrum_gen_development as dev;

/// Parse one art-profile document (`ontogen.artprofile/1`).
pub(crate) fn parse_profile(text: &str, source: &str) -> Result<LoadedProfile> {
    ArtProfile::from_json(text).map_err(|errors| {
        let lines: Vec<String> = errors.iter().map(ToString::to_string).collect();
        OntogenError::new("profile.invalid", format!("`{source}` is not a valid ontogen.artprofile/1 profile: {}", lines.join("; ")))
            .subject(source.to_string())
    })
}

/// The revision log a creature document records (empty when it has no design section).
pub(crate) fn revision_log(doc: &CreatureDocument) -> Result<RevisionLog> {
    let Some(record) = &doc.design else { return Ok(RevisionLog::default()) };
    let value = serde_json::to_value(&record.revisions)?;
    serde_json::from_value(value)
        .map_err(|e| OntogenError::new("design.log_invalid", format!("the creature's design revisions do not parse: {e}")).subject("design.revisions"))
}

/// Surface values the effective revisions set, in key order.
fn surface_values(log: &RevisionLog) -> Result<BTreeMap<String, serde_json::Value>> {
    let mut out = BTreeMap::new();
    for i in thrum_gen_design::revise::effective_chain(log).map_err(revision_error)? {
        for op in &log.revisions[i].ops {
            if let RevisionOp::SetSurface { key, value } = op {
                out.insert(key.clone(), value.clone());
            }
        }
    }
    Ok(out)
}

/// The numeric art values a creature's revisions set, as the material resolution reads them (`art.<key>`).
pub(crate) fn revised_art(doc: &CreatureDocument) -> Result<BTreeMap<String, Fx>> {
    if doc.design.is_none() {
        return Ok(BTreeMap::new());
    }
    Ok(surface_values(&revision_log(doc)?)?
        .into_iter()
        .filter_map(|(k, v)| v.as_f64().filter(|x| x.is_finite()).map(|x| (k, Fx::from_f32(x as f32))))
        .collect())
}

/// A creature compiled with its design: the realized graph and the surface overrides its revisions set.
pub(crate) struct DesignedAnatomy {
    pub graph: AnatomyGraph,
    pub overrides: DesignOverrides,
}

fn identity_input(doc: &CreatureDocument, species: &SpeciesDefinition) -> IdentityInput {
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

fn revision_error(e: RevisionError) -> OntogenError {
    OntogenError::new(e.code(), e.to_string())
}

fn resolve_error(e: ResolveError) -> OntogenError {
    OntogenError::new("design.resolve_conflict", e.to_string())
}

/// True when the overrides change construction (structure, form, part, shape, module or relation).
fn shapes_anatomy(o: &DesignOverrides) -> bool {
    !(o.structure.is_empty()
        && o.form.is_empty()
        && o.part.is_empty()
        && o.shapes.is_empty()
        && o.modules.is_empty()
        && o.relations.is_empty()
        && o.junctions.is_empty())
}

/// Compile `doc` under `art` with its design, at every form level: pass one derives the default
/// design, the revisions are applied to it, the overrides resolved, and pass two compiles them
/// when they change construction.
pub(crate) fn compile(doc: &CreatureDocument, art: &ArtDirection, profiles: &ProfileSet, modules: &ModuleRegistry) -> Result<DesignedAnatomy> {
    let species = doc.inline_species()?;
    let phenotype = dev::express_phenotype(species, &doc.genome, &doc.development)?;
    let base_env = dev::expression_env(&doc.genome, &doc.development, species, &phenotype);
    let personality = dev::express_personality(species, &doc.genome, &doc.development, &phenotype)?;
    let env = crate::creature::derived_env(&base_env, &personality, art);
    let profile = profiles
        .get(doc.design_profile())
        .ok_or_else(|| OntogenError::new("design.profile_unknown", format!("no art-direction profile `{}` is loaded", doc.design_profile())))?;
    let identity = identity_input(doc, species);
    let personality_f32: BTreeMap<String, f32> = personality.iter().map(|(k, v)| (k.clone(), v.to_f32())).collect();
    let surface = SurfaceDesign { palette: doc.material.palette.clone(), ..SurfaceDesign::default() };
    let none = DesignOverrides::default();
    let first = DesignInputs { profile, identity: &identity, personality: &personality_f32, surface: &surface, overrides: &none, mask: LevelMask::ALL };
    let (graph, default) = thrum_gen_anatomy::compile_designed(species, &phenotype, &env, &doc.development, art, &first)?;
    let log = revision_log(doc)?;
    let ctx = DesignContext { modules, profiles };
    let design = apply(&default, &log, ctx).map_err(revision_error)?;
    let overrides = resolve_overrides(&default, &design).map_err(resolve_error)?;
    let mut graph = if !shapes_anatomy(&overrides) {
        graph
    } else {
        let second = DesignInputs { overrides: &overrides, mask: LevelMask::ALL, ..first };
        thrum_gen_anatomy::compile_designed(species, &phenotype, &env, &doc.development, art, &second)?.0
    };
    graph.sculpt = overrides.sculpt.clone();
    Ok(DesignedAnatomy { graph, overrides })
}

/// The anatomy graph the material stage reads: `graph` with the numeric surface overrides set in
/// its art map. `None` when no surface key changes the art map.
pub(crate) fn surfaced_graph(graph: &AnatomyGraph, surface: &BTreeMap<String, serde_json::Value>) -> Option<AnatomyGraph> {
    let mut changed = false;
    let mut art = graph.art.clone();
    for (key, value) in surface {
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
            _ => {}
        }
    }
    changed.then(|| AnatomyGraph { art, ..graph.clone() })
}

fn subject_string(s: &Subject) -> String {
    match s {
        Subject::Part(p) => p.to_string(),
        Subject::Relation(r) => r.to_string(),
        Subject::Design => "design".to_string(),
    }
}

/// A design finding as a diagnostic: its validator as the code, its subject and violated constraints as subjects.
pub(crate) fn finding_diagnostic(f: &Finding) -> Diagnostic {
    let code = match &f.source {
        FindingSource::Deterministic { validator } => validator.clone(),
        FindingSource::Observation { observer } => format!("observation:{observer}"),
    };
    let severity: Severity = f.severity;
    let mut d = Diagnostic::new(severity, &code, f.summary.clone()).subject(subject_string(&f.subject));
    for v in &f.violated {
        d = d.subject(v.clone());
    }
    d
}
