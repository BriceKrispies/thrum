//! Tool family `gen`, interchange: GLB and full packages of generated creatures, written and read
//! by the vendored `thrum-gen-export`.
//!
//! The sim keeps the generator state of a creature private, so the generator output is obtained
//! by generating again from the creature's generator section. Generation is deterministic, so
//! the output matches the cached one. The conversion from a definition's generator section to a
//! `GenSpec` mirrors `thrum_sim::generated::to_spec`, which is crate-private.
use crate::session::{Session, ToolError, ToolResult, ToolSpec};
use crate::tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;
use thrum_core::def::{CreatureDef, GeneratorDef};
use thrum_core::Vec3;
use thrum_gen::{CreatureDocument, GenSpec, Generated, Generator};
use thrum_gen_core::{has_errors, Diagnostic, Severity};
use thrum_gen_export::{PackageContents, PackageManifest};

fn failed(e: impl std::fmt::Display) -> ToolError {
    ToolError::failed(e.to_string())
}

/// The `created_by` text written into packages.
fn created_by() -> String {
    format!("thrum-tools {}", env!("CARGO_PKG_VERSION"))
}

/// A generator section as a `GenSpec`, read the way `thrum_sim` reads it: `document` is loaded
/// from `root`, and absent or null fields take the spec defaults.
pub fn gen_spec(def: &GeneratorDef, root: &Path) -> Result<GenSpec, ToolError> {
    let mut value = serde_json::to_value(def).map_err(failed)?;
    if let Some(obj) = value.as_object_mut() {
        obj.retain(|k, v| k != "document" && !v.is_null());
    }
    let mut spec: GenSpec = serde_json::from_value(value).map_err(failed)?;
    if let Some(path) = &def.document {
        let full = root.join(path);
        let text = std::fs::read_to_string(&full).map_err(|e| ToolError::failed(format!("cannot read `{}`: {e}", full.display())))?;
        let doc: CreatureDocument =
            serde_json::from_str(&text).map_err(|e| ToolError::failed(format!("`{}` is not a creature document: {e}", full.display())))?;
        spec.document = Some(Box::new(doc));
    }
    Ok(spec)
}

/// Generate the creature a generator section describes.
pub fn generate(def: &GeneratorDef, root: &Path) -> Result<Generated, ToolError> {
    let spec = gen_spec(def, root)?;
    Generator::new(root.to_path_buf()).generate(&spec).map_err(failed)
}

/// The `ontogen.glb-metadata/1` block of a generated creature's GLB, from its document and
/// generated hashes. The `art` section is not written: the document does not expose an art
/// direction hash here, so `validate_glb` reports that section as missing (a warning only).
fn glb_extras(generated: &Generated) -> Value {
    let doc = &generated.document;
    json!({
        "schema": thrum_gen_export::GLB_METADATA_SCHEMA,
        "contract": doc.contract,
        "generator": doc.generator.version,
        "creature_id": doc.creature_id,
        "seed": doc.seed.to_string(),
        "lineage": {
            "species_id": doc.species.id, "species_revision": doc.species.revision, "species_hash": doc.species.content_hash,
            "shape_families": doc.genome.shape_families,
        },
        "genotype": { "hash": doc.hashes.genome, "traits": doc.genome.traits },
        "development": {
            "tick": doc.development.tick, "stage": doc.development.stage, "events_hash": doc.events.hash,
            "event_count": doc.events.count, "adaptations": doc.development.adaptations,
        },
        "phenotype": { "params": doc.morphology.params },
        "personality": { "axes": doc.personality },
        "geometry": {
            "quality": generated.spec.quality, "texture_size": generated.spec.texture_size,
            "geometry_hash": generated.hashes.geometry, "rig_hash": doc.hashes.rig, "topology_hash": doc.morphology.topology_hash,
        },
        "nodes": doc.morphology.nodes.iter().map(|n| json!({ "id": n.id, "kind": n.kind, "role": n.role, "parent": n.parent })).collect::<Vec<_>>(),
        "features": doc.features.active,
        "anchors": doc.development.anchors.iter().map(|a| json!({ "id": a.id, "kind": a.kind, "node": a.node })).collect::<Vec<_>>(),
    })
}

/// A standard GLB of a generated creature: skin, mesh with UVs, and the baked base colour,
/// metallic-roughness and (when baked) normal textures embedded as PNG. No animation clips.
pub fn textured_glb(generated: &Generated, name: &str) -> Result<Vec<u8>, ToolError> {
    thrum_gen_export::write_glb(&thrum_gen_export::GlbInput {
        name,
        mesh: &generated.mesh,
        rig: &generated.rig,
        clips: &[],
        textures: &generated.textures,
        material: &generated.document.material,
        extras: glb_extras(generated),
    })
    .map_err(failed)
}

/// The full interchange package of a generated creature: creature document, species, events,
/// the textured GLB, and no screenshots, stage GLBs, schemas or design file.
pub fn package_contents(generated: &Generated) -> Result<PackageContents, ToolError> {
    let doc = &generated.document;
    Ok(PackageContents {
        creature: doc.clone(),
        species: doc.inline_species().map_err(failed)?.clone(),
        events: doc.inline_events().map_err(failed)?.to_vec(),
        current_glb: textured_glb(generated, &doc.creature_id)?,
        stages: Vec::new(),
        screenshots: Vec::new(),
        schemas: Vec::new(),
        created_by: created_by(),
        design: None,
    })
}

/// Write the package of a generated creature as a directory, or as one ZIP file.
pub fn write_package(generated: &Generated, path: &Path, zip: bool) -> Result<PackageManifest, ToolError> {
    let contents = package_contents(generated)?;
    if zip {
        thrum_gen_export::write_package_zip(&contents, path).map_err(failed)
    } else {
        thrum_gen_export::write_package_dir(&contents, path).map_err(failed)
    }
}

/// The exporter's own package check: structure, manifest, every file hash, creature, species and
/// event consistency, and every GLB inside. An empty result, or one without errors, is valid.
pub fn verify_package(path: &Path) -> Vec<Diagnostic> {
    thrum_gen_export::validate_package(path)
}

fn generator_of(def: &CreatureDef) -> Result<&GeneratorDef, ToolError> {
    def.generator.as_ref().ok_or_else(|| ToolError::invalid(format!("creature `{}` is part-based; packages need a generated creature", def.id)))
}

/// A path as the definition stores it: relative to the asset root when it lies under it.
fn asset_path(root: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(root).unwrap_or(path);
    rel.to_string_lossy().replace('\\', "/")
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), ToolError> {
    let text = serde_json::to_string_pretty(value).map_err(failed)?;
    std::fs::write(path, format!("{text}\n")).map_err(|e| ToolError::failed(format!("cannot write {}: {e}", path.display())))
}

// ------------------------------------------------------------------ parameters

#[derive(Deserialize, JsonSchema)]
struct ExportPackage {
    /// Creature id. Optional when exactly one creature is loaded.
    creature: Option<String>,
    /// Output directory, or a `.zip` file when `zip` is true (relative paths go under the session output directory).
    path: String,
    /// Write one ZIP file instead of a directory (default false).
    #[serde(default)]
    zip: bool,
}

#[derive(Deserialize, JsonSchema)]
struct VerifyPackage {
    /// Package directory or `.zip` (relative paths resolve against the repository root).
    path: String,
}

#[derive(Deserialize, JsonSchema)]
struct ImportPackage {
    /// Package directory or `.zip` (relative paths resolve against the repository root).
    path: String,
    /// Id of the new creature. Default: the creature id recorded in the package.
    id: Option<String>,
}

// ------------------------------------------------------------------ tools

fn export_package_tool(s: &mut Session, p: ExportPackage) -> ToolResult {
    let id = s.pick(&p.creature)?;
    let def = s.creature(&id)?.def.clone();
    let generator = generator_of(&def)?;
    let path = s.out_path(&p.path)?;
    let generated = generate(generator, &s.root_dir)?;
    let manifest = write_package(&generated, &path, p.zip)?;
    Ok(json!({
        "package": path.display().to_string(), "zip": p.zip, "creature": id,
        "state_hash": manifest.state_hash, "artifacts": manifest.artifacts.len(), "manifest": manifest,
    }))
}

fn verify_package_tool(s: &mut Session, p: VerifyPackage) -> ToolResult {
    let path = s.in_path(&p.path);
    let diagnostics = verify_package(&path);
    let valid = !has_errors(&diagnostics);
    let errors = diagnostics.iter().filter(|d| d.severity == Severity::Error).count();
    let manifest = if valid { thrum_gen_export::read_package(&path).ok().map(|l| l.manifest) } else { None };
    Ok(json!({ "path": path.display().to_string(), "valid": valid, "errors": errors, "diagnostics": diagnostics, "manifest": manifest }))
}

fn import_package_tool(s: &mut Session, p: ImportPackage) -> ToolResult {
    let path = s.in_path(&p.path);
    let loaded = thrum_gen_export::read_package(&path).map_err(failed)?;
    let id = p.id.unwrap_or_else(|| loaded.creature.creature_id.clone());
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err(ToolError::invalid(format!("creature id `{id}` must use only letters, digits, `-` and `_`")));
    }
    if s.world.creature(&id).is_some() {
        return Err(ToolError::invalid(format!("a creature with id `{id}` already exists; pass another `id`")));
    }

    let dir = format!("gen/imports/{id}");
    let species_file = s.out_path(&format!("{dir}/species.json"))?;
    let document_file = s.out_path(&format!("{dir}/creature.json"))?;
    let definition_file = s.out_path(&format!("{dir}/definition.json"))?;
    write_json(&species_file, &loaded.species)?;
    write_json(&document_file, &loaded.creature)?;

    // The definition's non-generator sections come from the repository's reference creature.
    // The generated geometry, surface and rig come from the imported document alone.
    let template = s.root_dir.join("creatures").join("tansy.json");
    let text =
        std::fs::read_to_string(&template).map_err(|e| ToolError::failed(format!("cannot read the definition template `{}`: {e}", template.display())))?;
    let mut def: CreatureDef = serde_json::from_str(&text).map_err(failed)?;
    def.id = id.clone();
    def.name = id.clone();
    def.description = format!("Imported from the package `{}`.", path.display());
    def.seed = loaded.creature.seed;
    def.generator = Some(GeneratorDef {
        species: asset_path(&s.root_dir, &species_file),
        seed: loaded.creature.seed,
        events: Value::Null,
        art: None,
        profile: None,
        quality: None,
        texture_size: None,
        overrides: BTreeMap::new(),
        document: Some(asset_path(&s.root_dir, &document_file)),
    });
    write_json(&definition_file, &def)?;

    let c = s
        .world
        .add_creature(def, Vec3::from([0.0, 0.0, 0.0]), 0.0)
        .map_err(|e| ToolError::failed(format!("creature rejected: {}", e.errors.join("; "))).with(json!({"errors": e.errors, "issues": e.issues})))?;
    Ok(json!({
        "creature": id, "created": true, "revision": c.revisions.head().id,
        "state_hash": loaded.manifest.state_hash, "package": path.display().to_string(),
        "files": {
            "definition": definition_file.display().to_string(),
            "document": document_file.display().to_string(),
            "species": species_file.display().to_string(),
        },
        "notes": ["quality and texture size are not recorded in the package; the generator defaults apply"],
    }))
}

pub fn specs() -> Vec<ToolSpec> {
    vec![
        tool!(
            "gen.export_package",
            "gen",
            "Write a generated creature as a full interchange package (directory or ZIP): creature document, species, events, textured GLB and a hashed manifest.",
            ExportPackage,
            export_package_tool
        ),
        tool!(
            "gen.verify_package",
            "gen",
            "Verify an interchange package with the exporter's own checks: manifest, every file hash, creature, species and event consistency, and each GLB. Changes nothing.",
            VerifyPackage,
            verify_package_tool
        ),
        tool!(
            "gen.import_package",
            "gen",
            "Read and verify an interchange package and create a generated creature from its creature document, through the same path as creature.create.",
            ImportPackage,
            import_package_tool
        ),
    ]
}
