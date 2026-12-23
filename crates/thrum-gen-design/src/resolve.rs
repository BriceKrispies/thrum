//! Construction overrides (docs/design-ir.md, section 1: RESOLVE).
//!
//! The anatomy compiles twice: once to derive the default design, once with the overrides that
//! turn it into the revised design. Overrides hold only what differs from the default design,
//! grouped by what the value drives in construction.

use crate::id::{ModuleId, PartId, RelationId};
use crate::ir::{Binding, CreatureDesign, FormLevel, MeshCorrection, Param, RelationKind, ShapeAspect, Source};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

/// A parameter value to use instead of the default compile's.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Override {
    pub value: f32,
    /// The default design's value; `None` when the parameter only exists after a module swap.
    pub default: Option<f32>,
    pub part: PartId,
    pub param: String,
    pub source: Source,
}

/// Overrides grouped by binding.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct DesignOverrides {
    /// Structure id, then anatomy parameter.
    pub structure: BTreeMap<String, BTreeMap<String, Override>>,
    /// Form chain, then region, then control.
    pub form: BTreeMap<String, BTreeMap<String, BTreeMap<String, Override>>>,
    /// Anatomy node, then part, then field.
    pub part: BTreeMap<String, BTreeMap<String, BTreeMap<String, Override>>>,
    /// Surface keys (material descriptor, marking scheme, `palette`).
    pub surface: BTreeMap<String, serde_json::Value>,
    /// Motion keys (animation params, springs, morph gains).
    pub motion: BTreeMap<String, Override>,
    /// Changed shape-language targets.
    pub shapes: BTreeMap<PartId, BTreeMap<ShapeAspect, f32>>,
    /// Parts realized by a different module.
    pub modules: BTreeMap<PartId, ModuleId>,
    /// Relations with changed data.
    pub relations: BTreeMap<RelationId, RelationKind>,
    pub corrections: BTreeMap<PartId, Vec<MeshCorrection>>,
    /// The design's sculpt edits, when they differ from the default design's.
    #[serde(default)]
    pub sculpt: Vec<thrum_gen_core::sculpt::SculptEdit>,
    /// The design's junction edits, when they differ from the default design's.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub junctions: BTreeMap<String, thrum_gen_core::sculpt::JunctionEdit>,
}

impl DesignOverrides {
    pub fn is_empty(&self) -> bool {
        *self == DesignOverrides::default()
    }
}

/// Two parts drive one binding with different values.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolveError {
    /// The binding, as [`Binding`]'s display form.
    pub binding: String,
    pub parts: [PartId; 2],
    pub values: [f32; 2],
}

impl fmt::Display for ResolveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} is driven by part `{}` = {} and by part `{}` = {}", self.binding, self.parts[0], self.values[0], self.parts[1], self.values[1])
    }
}
impl std::error::Error for ResolveError {}

fn put(slot: &mut BTreeMap<String, Override>, key: &str, o: Override, binding: &Binding) -> Result<(), ResolveError> {
    match slot.get(key) {
        Some(existing) if existing.value != o.value => {
            Err(ResolveError { binding: binding.to_string(), parts: [existing.part.clone(), o.part], values: [existing.value, o.value] })
        }
        Some(_) => Ok(()),
        None => {
            slot.insert(key.to_string(), o);
            Ok(())
        }
    }
}

/// What `revised` changes relative to `default`, by binding. Values equal to the default
/// design's are left out, so a design without revisions under its default profile and intent
/// resolves to no overrides.
pub fn resolve_overrides(default: &CreatureDesign, revised: &CreatureDesign) -> Result<DesignOverrides, ResolveError> {
    let mut out = DesignOverrides::default();
    for (id, part) in &revised.plan.parts {
        let before = default.plan.parts.get(id);
        if before.is_none_or(|b| b.module != part.module) {
            out.modules.insert(id.clone(), part.module.clone());
        }
        for (name, p) in &part.params {
            let old: Option<&Param> = before.and_then(|b| b.params.get(name));
            if old.is_some_and(|o| o.value == p.value) {
                continue;
            }
            let o = Override { value: p.value, default: old.map(|o| o.value), part: id.clone(), param: name.clone(), source: p.source.clone() };
            match &p.binding {
                Binding::Structure { structure, param } => put(out.structure.entry(structure.clone()).or_default(), param, o, &p.binding)?,
                Binding::Form { chain, region, control } => {
                    put(out.form.entry(chain.clone()).or_default().entry(region.clone()).or_default(), control, o, &p.binding)?
                }
                Binding::Part { node, part, field } => put(out.part.entry(node.clone()).or_default().entry(part.clone()).or_default(), field, o, &p.binding)?,
                Binding::Motion { key } => put(&mut out.motion, key, o, &p.binding)?,
                Binding::Surface { key } => {
                    out.surface.insert(key.clone(), serde_json::Value::from(f64::from(p.value)));
                }
            }
        }
        for (aspect, t) in &part.shape {
            let old = before.and_then(|b| b.shape.get(aspect)).map(|t| t.value);
            if old != Some(t.value) {
                out.shapes.entry(id.clone()).or_default().insert(*aspect, t.value);
            }
        }
        if before.map_or(!part.corrections.is_empty(), |b| b.corrections != part.corrections) {
            out.corrections.insert(id.clone(), part.corrections.clone());
        }
    }
    if revised.sculpt != default.sculpt {
        out.sculpt = revised.sculpt.clone();
    }
    if revised.junctions != default.junctions {
        out.junctions = revised.junctions.clone();
    }
    for r in &revised.plan.relations {
        if default.relation(&r.id).map(|d| &d.kind) != Some(&r.kind) {
            out.relations.insert(r.id.clone(), r.kind.clone());
        }
    }
    if revised.surface.palette != default.surface.palette {
        out.surface.insert("palette".into(), serde_json::Value::String(revised.surface.palette.clone()));
    }
    for (key, v) in &revised.surface.values {
        if default.surface.values.get(key) != Some(v) {
            out.surface.insert(key.clone(), v.clone());
        }
    }
    for key in default.surface.values.keys().filter(|k| !revised.surface.values.contains_key(*k)) {
        out.surface.insert(key.clone(), serde_json::Value::Null);
    }
    Ok(out)
}

/// Which form levels realization includes (docs/design-ir.md, section 5). Levels are cumulative:
/// `primary`, `primary+secondary`, `all`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct LevelMask {
    highest: FormLevel,
}

impl LevelMask {
    pub const PRIMARY: LevelMask = LevelMask { highest: FormLevel::Primary };
    pub const PRIMARY_SECONDARY: LevelMask = LevelMask { highest: FormLevel::Secondary };
    pub const ALL: LevelMask = LevelMask { highest: FormLevel::Tertiary };

    pub fn includes(self, level: FormLevel) -> bool {
        level <= self.highest
    }
    pub fn highest(self) -> FormLevel {
        self.highest
    }
    pub fn parse(s: &str) -> Option<LevelMask> {
        match s {
            "primary" => Some(LevelMask::PRIMARY),
            "primary+secondary" => Some(LevelMask::PRIMARY_SECONDARY),
            "all" => Some(LevelMask::ALL),
            _ => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self.highest {
            FormLevel::Primary => "primary",
            FormLevel::Secondary => "primary+secondary",
            FormLevel::Tertiary => "all",
        }
    }
}

impl Default for LevelMask {
    fn default() -> Self {
        LevelMask::ALL
    }
}

impl TryFrom<String> for LevelMask {
    type Error = String;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        LevelMask::parse(&s).ok_or_else(|| format!("`{s}` is not a level mask (primary, primary+secondary, all)"))
    }
}
impl From<LevelMask> for String {
    fn from(m: LevelMask) -> String {
        m.as_str().to_string()
    }
}
impl fmt::Display for LevelMask {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{design, part, profiles, registry};
    use crate::id::Impression;
    use crate::revise::{apply_transaction, Author, AuthorKind, DesignContext, ProposedRevision, RevisionLog, RevisionOp};

    fn revise(ops: Vec<RevisionOp>) -> CreatureDesign {
        let (m, p) = (registry(), profiles());
        let proposal = ProposedRevision {
            ops,
            reason: "test".into(),
            author: Author { kind: AuthorKind::Human, name: "t".into() },
            resolves: Vec::new(),
            allow_identity_change: Vec::new(),
        };
        apply_transaction(&design(), &RevisionLog::default(), proposal, DesignContext { modules: &m, profiles: &p }).unwrap().1
    }

    #[test]
    fn unrevised_design_has_no_overrides() {
        assert!(resolve_overrides(&design(), &design()).unwrap().is_empty());
    }

    #[test]
    fn overrides_contain_only_changed_bindings() {
        let revised = revise(vec![RevisionOp::SetParam { part: part("tail"), param: "length".into(), value: 1.2 }]);
        let o = resolve_overrides(&design(), &revised).unwrap();
        assert_eq!(o.structure.len(), 1, "{o:?}");
        let tail = &o.structure["tail"]["length"];
        assert_eq!(tail.value, 1.2);
        assert_eq!(tail.part, part("tail"));
        assert!(o.form.is_empty() && o.part.is_empty() && o.motion.is_empty() && o.shapes.is_empty() && o.surface.is_empty());
    }

    #[test]
    fn mirrored_edits_share_one_binding_and_intent_changes_show_up() {
        let revised = revise(vec![RevisionOp::SetParam { part: part("head/ear.left"), param: "droop".into(), value: 0.9 }]);
        let o = resolve_overrides(&design(), &revised).unwrap();
        let ears = &o.part;
        assert_eq!(ears["ear.left"]["ear"]["droop"].value, 0.9);
        assert_eq!(ears["ear.right"]["ear"]["droop"].value, 0.9);

        let heavy = revise(vec![RevisionOp::SetIntent { impression: Impression::new("heavy").unwrap(), weight: 1.0 }]);
        let o = resolve_overrides(&design(), &heavy).unwrap();
        assert!(o.structure.get("leg.front").is_some_and(|m| m.contains_key("girth")), "{o:?}");
    }

    #[test]
    fn level_masks_are_cumulative() {
        let m = LevelMask::parse("primary+secondary").unwrap();
        assert!(m.includes(FormLevel::Primary) && m.includes(FormLevel::Secondary) && !m.includes(FormLevel::Tertiary));
        assert!(!LevelMask::PRIMARY.includes(FormLevel::Secondary));
        assert_eq!(serde_json::to_value(LevelMask::ALL).unwrap(), serde_json::json!("all"));
        assert!(serde_json::from_value::<LevelMask>(serde_json::json!("secondary")).is_err());
    }
}
