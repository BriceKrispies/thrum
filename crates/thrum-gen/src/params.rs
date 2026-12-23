//! Tunable parameters of a creature: their paths, bounds and how overrides apply.
//!
//! Two groups are exposed. `genome.<trait>` takes the bounds the species declares for the trait.
//! `material.<name>` and `material.<colour>.r|g|b` take the material descriptor's values in 0..1.

use crate::generator::Generator;
use crate::spec::{GenError, GenSpec};
use serde::Serialize;
use std::collections::BTreeMap;
use thrum_gen_core::{ArtDirection, CreatureDocument, Fx, MaterialDescriptor, SpeciesDefinition};
use thrum_gen_development as dev;

type Result<T, E = GenError> = std::result::Result<T, E>;

/// What a parameter changes, which decides which stages a change re-runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Affects {
    /// Anatomy, mesh, rig, skin, and (through the material) textures.
    Geometry,
    /// Material and textures only.
    Material,
}

/// One tunable parameter of a resolved creature.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct GenParam {
    pub path: String,
    pub value: f64,
    pub min: f64,
    pub max: f64,
    /// `genome` or `material`.
    pub group: String,
    pub doc: String,
    pub affects: Affects,
}

const MATERIAL_SCALARS: [&str; 6] = ["countershade", "roughness", "metallic", "coat", "greying", "sheen"];
const MATERIAL_COLOURS: [&str; 5] = ["base", "belly", "accent", "feature", "eye"];
const CHANNELS: [&str; 3] = ["r", "g", "b"];

#[derive(Clone, Copy)]
enum MaterialParam {
    Scalar(&'static str),
    Channel(&'static str, usize),
}

fn material_param(path: &str) -> Option<MaterialParam> {
    let rest = path.strip_prefix("material.")?;
    if let Some((colour, channel)) = rest.split_once('.') {
        let colour = MATERIAL_COLOURS.iter().find(|c| **c == colour)?;
        let index = CHANNELS.iter().position(|c| *c == channel)?;
        return Some(MaterialParam::Channel(colour, index));
    }
    MATERIAL_SCALARS.iter().find(|s| **s == rest).map(|s| MaterialParam::Scalar(s))
}

/// Bounds and effect of a path, or `UnknownParam`.
fn bounds_for(species: &SpeciesDefinition, path: &str) -> Result<(f64, f64, Affects), GenError> {
    if let Some(name) = path.strip_prefix("genome.") {
        let def = species.traits.get(name).ok_or_else(|| GenError::UnknownParam(path.to_string()))?;
        return Ok((f64::from(def.min.to_f32()), f64::from(def.max.to_f32()), Affects::Geometry));
    }
    if material_param(path).is_some() {
        return Ok((0.0, 1.0, Affects::Material));
    }
    Err(GenError::UnknownParam(path.to_string()))
}

fn check_range(path: &str, value: f64, min: f64, max: f64) -> Result<(), GenError> {
    if value.is_finite() && value >= min && value <= max {
        Ok(())
    } else {
        Err(GenError::OutOfBounds { path: path.to_string(), value, min, max })
    }
}

fn set_material(m: &mut MaterialDescriptor, param: MaterialParam, value: f64) {
    let f = Fx::from_f32(value as f32);
    match param {
        MaterialParam::Scalar(name) => match name {
            "countershade" => m.countershade = f,
            "roughness" => m.roughness = f,
            "metallic" => m.metallic = f,
            "coat" => m.coat = f,
            "greying" => m.greying = f,
            _ => m.sheen = f,
        },
        MaterialParam::Channel(colour, index) => {
            let slot = match colour {
                "base" => &mut m.base,
                "belly" => &mut m.belly,
                "accent" => &mut m.accent,
                "feature" => &mut m.feature,
                _ => &mut m.eye,
            };
            slot[index] = f;
        }
    }
}

/// Apply overrides to a document. Genome traits change the genome, so development is replayed and
/// the document refreshed; material values are set last, because a refresh re-resolves the
/// material from the species. Every path is checked before anything changes.
pub(crate) fn apply_overrides(doc: &mut CreatureDocument, overrides: &BTreeMap<String, f64>, art: &ArtDirection) -> Result<(), GenError> {
    if overrides.is_empty() {
        return Ok(());
    }
    let species = doc.inline_species()?.clone();
    for (path, value) in overrides {
        let (min, max, _) = bounds_for(&species, path)?;
        check_range(path, *value, min, max)?;
    }
    let mut genome_changed = false;
    for (path, value) in overrides {
        if let Some(name) = path.strip_prefix("genome.") {
            doc.genome.traits.insert(name.to_string(), Fx::from_f32(*value as f32));
            genome_changed = true;
        }
    }
    if genome_changed {
        let events = doc.inline_events()?.to_vec();
        doc.development = dev::replay(&species, &doc.genome, &events, None)?;
        crate::creature::refresh(doc, art)?;
    }
    for (path, value) in overrides {
        if let Some(param) = material_param(path) {
            set_material(&mut doc.material, param, *value);
        }
    }
    Ok(())
}

/// A material value in 0..1. The stored value is clamped into those bounds, so the reported value
/// always lies inside them.
fn push_material(out: &mut Vec<GenParam>, path: String, value: f32, doc: &str) {
    out.push(GenParam {
        path,
        value: f64::from(value).max(0.0).min(1.0),
        min: 0.0,
        max: 1.0,
        group: "material".to_string(),
        doc: doc.to_string(),
        affects: Affects::Material,
    });
}

/// Every tunable parameter of a resolved document, with its bounds.
pub(crate) fn list(doc: &CreatureDocument) -> Result<Vec<GenParam>, GenError> {
    let species = doc.inline_species()?;
    let mut out = Vec::new();
    for (name, def) in &species.traits {
        let Some(value) = doc.genome.traits.get(name) else { continue };
        let (min, max) = (f64::from(def.min.to_f32()), f64::from(def.max.to_f32()));
        out.push(GenParam {
            path: format!("genome.{name}"),
            value: f64::from(value.to_f32()).max(min).min(max),
            min,
            max,
            group: "genome".to_string(),
            doc: def.description.clone(),
            affects: Affects::Geometry,
        });
    }
    let m = &doc.material;
    let scalars =
        [("countershade", m.countershade), ("roughness", m.roughness), ("metallic", m.metallic), ("coat", m.coat), ("greying", m.greying), ("sheen", m.sheen)];
    for (name, v) in scalars {
        push_material(&mut out, format!("material.{name}"), v.to_f32(), "material scalar");
    }
    let colours = [("base", m.base), ("belly", m.belly), ("accent", m.accent), ("feature", m.feature), ("eye", m.eye)];
    for (name, rgb) in colours {
        for (i, channel) in CHANNELS.iter().enumerate() {
            push_material(&mut out, format!("material.{name}.{channel}"), rgb[i].to_f32(), "colour channel");
        }
    }
    Ok(out)
}

/// Return a copy of the spec with one parameter overridden. The input is left untouched. Errors on
/// unknown paths and out-of-range values.
pub fn set_param(gen: &mut Generator, spec: &GenSpec, path: &str, value: f64) -> Result<GenSpec, GenError> {
    let doc = gen.document(spec)?;
    let species = doc.inline_species()?;
    let (min, max, _) = bounds_for(species, path)?;
    check_range(path, value, min, max)?;
    let mut out = spec.clone();
    out.overrides.insert(path.to_string(), value);
    Ok(out)
}
