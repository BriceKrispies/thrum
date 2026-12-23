//! Construction-module schemas (docs/design-ir.md, section 8).
//!
//! `thrum-gen-anatomy::library` implements the modules; this crate only needs their schemas to
//! validate a design and to apply `SetModule` revisions.

use crate::id::ModuleId;
use crate::ir::{Band, Binding, RegionClass, Unit};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use thrum_gen_core::StructureKind;

/// One declared input of a module.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParamSpec {
    pub name: String,
    pub unit: Unit,
    /// Widest range a part may declare for this parameter.
    pub range: Band,
    pub default: f32,
    /// Binding template (placeholders `{node}`, `{leaf}`, `{part}`), used when a revision swaps a
    /// part onto this module and the parameter has to be created.
    pub binding: Binding,
}

/// Where a module applies.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ModuleContext {
    /// Region classes of the parts it may realize; empty means any.
    pub classes: Vec<RegionClass>,
    /// Structure kinds body plans pick it for (read by the anatomy crate).
    pub structures: Vec<StructureKind>,
}

impl ModuleContext {
    pub fn admits(&self, class: RegionClass) -> bool {
        self.classes.is_empty() || self.classes.contains(&class)
    }
}

/// The parameters of one kind of part a module realizes, when its parts do not all share the
/// module's own list (the face modules realize eyeballs, irises, lids and canthi, each with its own
/// vocabulary).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartSchema {
    /// Part kind ([`crate::PartId::kind`]): `iris`, `lid.upper`, `nostril`.
    pub kind: String,
    pub params: Vec<ParamSpec>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModuleSchema {
    pub id: ModuleId,
    pub context: ModuleContext,
    /// Parameters of every part whose kind has no entry in `parts`.
    pub params: Vec<ParamSpec>,
    /// Parameters by part kind.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<PartSchema>,
}

impl ModuleSchema {
    /// A schema whose parts all share `params`.
    pub fn new(id: ModuleId, context: ModuleContext, params: Vec<ParamSpec>) -> ModuleSchema {
        ModuleSchema { id, context, params, parts: Vec::new() }
    }
    /// A parameter of the module's own list.
    pub fn param(&self, name: &str) -> Option<&ParamSpec> {
        self.params.iter().find(|p| p.name == name)
    }
    /// The parameters a part of this module carries: its kind's list, else the module's own.
    pub fn params_for(&self, part: &crate::PartId) -> &[ParamSpec] {
        self.parts.iter().find(|k| k.kind == part.kind()).map_or(&self.params[..], |k| &k.params[..])
    }
    /// One parameter of `part`.
    pub fn param_for(&self, part: &crate::PartId, name: &str) -> Option<&ParamSpec> {
        self.params_for(part).iter().find(|p| p.name == name)
    }
    /// Every parameter list of the module: its own, then each part kind's.
    pub fn all_params(&self) -> impl Iterator<Item = &ParamSpec> {
        self.params.iter().chain(self.parts.iter().flat_map(|k| k.params.iter()))
    }
}

/// A module schema that cannot be registered.
#[derive(Clone, Debug, PartialEq)]
pub enum RegistryError {
    Duplicate { module: ModuleId },
    DuplicateParam { module: ModuleId, param: String },
    DuplicateKind { module: ModuleId, kind: String },
    BadRange { module: ModuleId, param: String, range: Band },
    BadDefault { module: ModuleId, param: String, default: f32, range: Band },
}

impl fmt::Display for RegistryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RegistryError::Duplicate { module } => write!(f, "module `{module}` is registered twice"),
            RegistryError::DuplicateParam { module, param } => write!(f, "module `{module}` declares parameter `{param}` twice"),
            RegistryError::DuplicateKind { module, kind } => write!(f, "module `{module}` lists part kind `{kind}` twice"),
            RegistryError::BadRange { module, param, range } => {
                write!(f, "module `{module}` parameter `{param}` has an invalid range {range}")
            }
            RegistryError::BadDefault { module, param, default, range } => {
                write!(f, "module `{module}` parameter `{param}` default {default} lies outside its range {range}")
            }
        }
    }
}
impl std::error::Error for RegistryError {}

/// The construction modules a design may use, by id.
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModuleRegistry {
    modules: BTreeMap<ModuleId, ModuleSchema>,
}

impl ModuleRegistry {
    pub fn new() -> ModuleRegistry {
        ModuleRegistry::default()
    }

    pub fn register(&mut self, schema: ModuleSchema) -> Result<(), RegistryError> {
        if self.modules.contains_key(&schema.id) {
            return Err(RegistryError::Duplicate { module: schema.id });
        }
        let mut kinds = BTreeSet::new();
        for k in &schema.parts {
            if !kinds.insert(k.kind.as_str()) {
                return Err(RegistryError::DuplicateKind { module: schema.id.clone(), kind: k.kind.clone() });
            }
        }
        let lists = std::iter::once(&schema.params).chain(schema.parts.iter().map(|k| &k.params));
        for list in lists {
            Self::check_list(&schema.id, list)?;
        }
        self.modules.insert(schema.id.clone(), schema);
        Ok(())
    }

    fn check_list(module: &ModuleId, list: &[ParamSpec]) -> Result<(), RegistryError> {
        let schema_id = module;
        let mut seen = BTreeSet::new();
        for p in list {
            if !seen.insert(p.name.as_str()) {
                return Err(RegistryError::DuplicateParam { module: schema_id.clone(), param: p.name.clone() });
            }
            if !p.range.is_valid() {
                return Err(RegistryError::BadRange { module: schema_id.clone(), param: p.name.clone(), range: p.range });
            }
            if !p.default.is_finite() || !p.range.contains(p.default) {
                return Err(RegistryError::BadDefault { module: schema_id.clone(), param: p.name.clone(), default: p.default, range: p.range });
            }
        }
        Ok(())
    }

    pub fn get(&self, id: &ModuleId) -> Option<&ModuleSchema> {
        self.modules.get(id)
    }

    pub fn iter(&self) -> impl Iterator<Item = &ModuleSchema> {
        self.modules.values()
    }
}
