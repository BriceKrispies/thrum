//! Design invariants (docs/design-ir.md, section 3), checked by [`CreatureDesign::validate`].

use crate::id::{Impression, ModuleId, PartId, RelationId, Subject};
use crate::ir::{Band, CreatureDesign, RegionClass, RelationKind, ShapeAspect, Unit, DESIGN_SCHEMA};
use crate::module::ModuleRegistry;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use thrum_gen_core::{Diagnostic, OntogenError};

/// One violated invariant. Every variant names the parts, relations or constraints involved.
#[derive(Clone, Debug, PartialEq)]
pub enum ValidationError {
    Schema {
        found: String,
    },
    EmptyPlan,
    PartKeyMismatch {
        key: PartId,
        id: PartId,
    },
    UnknownModule {
        part: PartId,
        module: ModuleId,
    },
    ModuleContext {
        part: PartId,
        module: ModuleId,
        class: RegionClass,
    },
    UnknownParam {
        part: PartId,
        module: ModuleId,
        param: String,
    },
    MissingParam {
        part: PartId,
        module: ModuleId,
        param: String,
    },
    ParamUnit {
        part: PartId,
        param: String,
        expected: Unit,
        found: Unit,
    },
    /// The part's declared range is invalid or wider than the module allows.
    ParamRange {
        part: PartId,
        param: String,
        range: Band,
        allowed: Band,
    },
    /// The value is non-finite or outside the part's range.
    ParamValue {
        part: PartId,
        param: String,
        value: f32,
        range: Band,
    },
    RelationIdMismatch {
        relation: RelationId,
        expected: RelationId,
    },
    DuplicateRelation {
        relation: RelationId,
    },
    SelfRelation {
        relation: RelationId,
    },
    RelationEnd {
        relation: RelationId,
        part: PartId,
    },
    RelationField {
        relation: RelationId,
        field: &'static str,
        value: f32,
        allowed: Band,
    },
    MultipleParents {
        part: PartId,
        relations: Vec<RelationId>,
    },
    /// No part is without a structural parent, so the structural graph cannot be a tree.
    NoRoot,
    MultipleRoots {
        parts: Vec<PartId>,
    },
    Cycle {
        parts: Vec<PartId>,
    },
    MirrorSchema {
        relation: RelationId,
        reason: String,
    },
    MirrorCounterpart {
        relation: RelationId,
    },
    UnknownReference {
        context: String,
        part: PartId,
    },
    ImpressionWeight {
        impression: Impression,
        weight: f32,
    },
    ShapeTarget {
        part: PartId,
        target: ShapeAspect,
        value: f32,
        band: Band,
    },
    NonFinite {
        context: String,
        value: f32,
    },
}

impl ValidationError {
    /// Stable dotted code.
    pub fn code(&self) -> &'static str {
        match self {
            ValidationError::Schema { .. } => "design.schema",
            ValidationError::EmptyPlan => "design.empty",
            ValidationError::PartKeyMismatch { .. } => "design.part_key",
            ValidationError::UnknownModule { .. } => "design.module_unknown",
            ValidationError::ModuleContext { .. } => "design.module_context",
            ValidationError::UnknownParam { .. } => "design.param_unknown",
            ValidationError::MissingParam { .. } => "design.param_missing",
            ValidationError::ParamUnit { .. } => "design.param_unit",
            ValidationError::ParamRange { .. } => "design.param_range",
            ValidationError::ParamValue { .. } => "design.param_value",
            ValidationError::RelationIdMismatch { .. } => "design.relation_id",
            ValidationError::DuplicateRelation { .. } => "design.relation_duplicate",
            ValidationError::SelfRelation { .. } => "design.relation_self",
            ValidationError::RelationEnd { .. } => "design.relation_end",
            ValidationError::RelationField { .. } => "design.relation_field",
            ValidationError::MultipleParents { .. } => "design.parents",
            ValidationError::NoRoot => "design.no_root",
            ValidationError::MultipleRoots { .. } => "design.roots",
            ValidationError::Cycle { .. } => "design.cycle",
            ValidationError::MirrorSchema { .. } => "design.mirror_schema",
            ValidationError::MirrorCounterpart { .. } => "design.mirror_counterpart",
            ValidationError::UnknownReference { .. } => "design.reference",
            ValidationError::ImpressionWeight { .. } => "design.impression",
            ValidationError::ShapeTarget { .. } => "design.shape_target",
            ValidationError::NonFinite { .. } => "design.non_finite",
        }
    }

    /// The parts and relations involved, as strings.
    pub fn subjects(&self) -> Vec<String> {
        match self {
            ValidationError::PartKeyMismatch { key, id } => vec![key.to_string(), id.to_string()],
            ValidationError::UnknownModule { part, .. }
            | ValidationError::ModuleContext { part, .. }
            | ValidationError::UnknownParam { part, .. }
            | ValidationError::MissingParam { part, .. }
            | ValidationError::ParamUnit { part, .. }
            | ValidationError::ParamRange { part, .. }
            | ValidationError::ParamValue { part, .. }
            | ValidationError::UnknownReference { part, .. }
            | ValidationError::ShapeTarget { part, .. } => vec![part.to_string()],
            ValidationError::RelationIdMismatch { relation, .. }
            | ValidationError::DuplicateRelation { relation }
            | ValidationError::SelfRelation { relation }
            | ValidationError::RelationField { relation, .. }
            | ValidationError::MirrorSchema { relation, .. }
            | ValidationError::MirrorCounterpart { relation } => vec![relation.to_string()],
            ValidationError::RelationEnd { relation, part } => vec![relation.to_string(), part.to_string()],
            ValidationError::MultipleParents { part, relations } => {
                std::iter::once(part.to_string()).chain(relations.iter().map(ToString::to_string)).collect()
            }
            ValidationError::MultipleRoots { parts } | ValidationError::Cycle { parts } => parts.iter().map(ToString::to_string).collect(),
            ValidationError::ImpressionWeight { impression, .. } => vec![impression.to_string()],
            ValidationError::Schema { .. } | ValidationError::EmptyPlan | ValidationError::NoRoot | ValidationError::NonFinite { .. } => Vec::new(),
        }
    }

    /// The main subject, for findings: the first part or relation named, else the design.
    pub fn subject(&self) -> Subject {
        match self {
            ValidationError::PartKeyMismatch { key: part, .. }
            | ValidationError::UnknownModule { part, .. }
            | ValidationError::ModuleContext { part, .. }
            | ValidationError::UnknownParam { part, .. }
            | ValidationError::MissingParam { part, .. }
            | ValidationError::ParamUnit { part, .. }
            | ValidationError::ParamRange { part, .. }
            | ValidationError::ParamValue { part, .. }
            | ValidationError::UnknownReference { part, .. }
            | ValidationError::ShapeTarget { part, .. }
            | ValidationError::MultipleParents { part, .. } => Subject::Part(part.clone()),
            ValidationError::RelationIdMismatch { relation, .. }
            | ValidationError::DuplicateRelation { relation }
            | ValidationError::SelfRelation { relation }
            | ValidationError::RelationEnd { relation, .. }
            | ValidationError::RelationField { relation, .. }
            | ValidationError::MirrorSchema { relation, .. }
            | ValidationError::MirrorCounterpart { relation } => Subject::Relation(relation.clone()),
            ValidationError::Cycle { parts } | ValidationError::MultipleRoots { parts } => parts.first().cloned().map_or(Subject::Design, Subject::Part),
            _ => Subject::Design,
        }
    }

    pub fn to_diagnostic(&self) -> Diagnostic {
        let mut d = Diagnostic::error(self.code(), self.to_string());
        for s in self.subjects() {
            d = d.subject(s);
        }
        d
    }
}

fn list<T: fmt::Display>(items: &[T]) -> String {
    items.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ")
}

impl fmt::Display for ValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ValidationError::Schema { found } => write!(f, "design schema is `{found}`, expected `{DESIGN_SCHEMA}`"),
            ValidationError::EmptyPlan => f.write_str("the body plan has no parts"),
            ValidationError::PartKeyMismatch { key, id } => write!(f, "part stored under `{key}` carries id `{id}`"),
            ValidationError::UnknownModule { part, module } => write!(f, "part `{part}` uses module `{module}`, which is not registered"),
            ValidationError::ModuleContext { part, module, class } => {
                write!(f, "module `{module}` does not realize {class} parts, but part `{part}` is one")
            }
            ValidationError::UnknownParam { part, module, param } => {
                write!(f, "part `{part}` has parameter `{param}`, which module `{module}` does not declare")
            }
            ValidationError::MissingParam { part, module, param } => {
                write!(f, "part `{part}` lacks parameter `{param}` that module `{module}` requires")
            }
            ValidationError::ParamUnit { part, param, expected, found } => {
                write!(f, "parameter `{param}` of part `{part}` is in {found:?}, the module declares {expected:?}")
            }
            ValidationError::ParamRange { part, param, range, allowed } => {
                write!(f, "parameter `{param}` of part `{part}` declares range {range}, which is not inside the module's {allowed}")
            }
            ValidationError::ParamValue { part, param, value, range } => {
                write!(f, "parameter `{param}` of part `{part}` is {value}, outside its range {range}")
            }
            ValidationError::RelationIdMismatch { relation, expected } => {
                write!(f, "relation `{relation}` must be identified as `{expected}` (kind and ends)")
            }
            ValidationError::DuplicateRelation { relation } => write!(f, "relation `{relation}` appears more than once"),
            ValidationError::SelfRelation { relation } => write!(f, "relation `{relation}` relates a part to itself"),
            ValidationError::RelationEnd { relation, part } => {
                write!(f, "relation `{relation}` refers to part `{part}`, which does not exist")
            }
            ValidationError::RelationField { relation, field, value, allowed } => {
                write!(f, "relation `{relation}` has {field} = {value}, outside {allowed}")
            }
            ValidationError::MultipleParents { part, relations } => {
                write!(f, "part `{part}` has {} structural parents ({}); it must have exactly one", relations.len(), list(relations))
            }
            ValidationError::NoRoot => f.write_str("every part has a structural parent, so the structural graph has no root"),
            ValidationError::MultipleRoots { parts } => {
                write!(f, "parts without a structural parent: {}; only the root may have none", list(parts))
            }
            ValidationError::Cycle { parts } => write!(f, "structural parents form a cycle through {}", list(parts)),
            ValidationError::MirrorSchema { relation, reason } => write!(f, "mirror pair `{relation}` does not share one schema: {reason}"),
            ValidationError::MirrorCounterpart { relation } => {
                write!(f, "mirror pair `{relation}` must join a `.left` part with its `.right` counterpart")
            }
            ValidationError::UnknownReference { context, part } => write!(f, "{context} refers to part `{part}`, which does not exist"),
            ValidationError::ImpressionWeight { impression, weight } => {
                write!(f, "impression `{impression}` has weight {weight}, outside [0, 1]")
            }
            ValidationError::ShapeTarget { part, target, value, band } => {
                write!(f, "shape target `{target}` of part `{part}` is {value} with band {band}; it must be finite with an ordered band")
            }
            ValidationError::NonFinite { context, value } => write!(f, "{context} is {value}; it must be finite"),
        }
    }
}

/// A design that violates its invariants, as one error for the command surface.
pub fn to_ontogen_error(errors: &[ValidationError]) -> OntogenError {
    let subjects: BTreeSet<String> = errors.iter().flat_map(ValidationError::subjects).collect();
    let codes: BTreeSet<&str> = errors.iter().map(ValidationError::code).collect();
    OntogenError::new("design.invalid", format!("the design violates its invariants: {}", codes.into_iter().collect::<Vec<_>>().join(", ")))
        .subjects(subjects)
        .with_diagnostics(errors.iter().map(ValidationError::to_diagnostic).collect())
}

impl CreatureDesign {
    /// Check every invariant; all violations are reported, in a deterministic order.
    pub fn validate(&self, modules: &ModuleRegistry) -> Result<(), Vec<ValidationError>> {
        let mut out = Vec::new();
        if self.schema != DESIGN_SCHEMA {
            out.push(ValidationError::Schema { found: self.schema.clone() });
        }
        self.check_parts(modules, &mut out);
        self.check_relations(&mut out);
        self.check_tree(&mut out);
        self.check_mirrors(&mut out);
        self.check_references(&mut out);
        if out.is_empty() {
            Ok(())
        } else {
            Err(out)
        }
    }

    fn check_parts(&self, modules: &ModuleRegistry, out: &mut Vec<ValidationError>) {
        if self.plan.parts.is_empty() {
            out.push(ValidationError::EmptyPlan);
        }
        for (key, part) in &self.plan.parts {
            if key != &part.id {
                out.push(ValidationError::PartKeyMismatch { key: key.clone(), id: part.id.clone() });
            }
            for (name, p) in &part.params {
                if !p.value.is_finite() || !p.range.is_valid() || !p.range.contains(p.value) {
                    out.push(ValidationError::ParamValue { part: key.clone(), param: name.clone(), value: p.value, range: p.range });
                }
                if !p.base.is_finite() {
                    out.push(ValidationError::NonFinite { context: format!("base of parameter `{name}` of part `{key}`"), value: p.base });
                }
            }
            for (aspect, t) in &part.shape {
                if !t.value.is_finite() || !t.band.is_valid() {
                    out.push(ValidationError::ShapeTarget { part: key.clone(), target: *aspect, value: t.value, band: t.band });
                }
            }
            let Some(schema) = modules.get(&part.module) else {
                out.push(ValidationError::UnknownModule { part: key.clone(), module: part.module.clone() });
                continue;
            };
            if !schema.context.admits(part.class) {
                out.push(ValidationError::ModuleContext { part: key.clone(), module: part.module.clone(), class: part.class });
            }
            for (name, p) in &part.params {
                let Some(spec) = schema.param_for(&part.id, name) else {
                    out.push(ValidationError::UnknownParam { part: key.clone(), module: part.module.clone(), param: name.clone() });
                    continue;
                };
                if spec.unit != p.unit {
                    out.push(ValidationError::ParamUnit { part: key.clone(), param: name.clone(), expected: spec.unit, found: p.unit });
                }
                if p.range.is_valid() && !p.range.within(spec.range) {
                    out.push(ValidationError::ParamRange { part: key.clone(), param: name.clone(), range: p.range, allowed: spec.range });
                }
            }
            for spec in schema.params_for(&part.id) {
                if !part.params.contains_key(&spec.name) {
                    out.push(ValidationError::MissingParam { part: key.clone(), module: part.module.clone(), param: spec.name.clone() });
                }
            }
        }
    }

    fn check_relations(&self, out: &mut Vec<ValidationError>) {
        let mut seen = BTreeSet::new();
        for r in &self.plan.relations {
            let expected = RelationId::new(r.kind.name(), &r.a, &r.b).expect("relation kind names are snake_case words");
            if r.id != expected {
                out.push(ValidationError::RelationIdMismatch { relation: r.id.clone(), expected });
            }
            if !seen.insert(&r.id) {
                out.push(ValidationError::DuplicateRelation { relation: r.id.clone() });
            }
            if r.a == r.b {
                out.push(ValidationError::SelfRelation { relation: r.id.clone() });
            }
            for end in [&r.a, &r.b] {
                if !self.plan.parts.contains_key(end) {
                    out.push(ValidationError::RelationEnd { relation: r.id.clone(), part: end.clone() });
                }
            }
            for (field, value) in r.kind.numeric_fields() {
                let allowed = RelationKind::field_bounds(field);
                if !value.is_finite() || !allowed.contains(value) {
                    out.push(ValidationError::RelationField { relation: r.id.clone(), field, value, allowed });
                }
            }
        }
    }

    fn check_tree(&self, out: &mut Vec<ValidationError>) {
        let mut parents: BTreeMap<&PartId, Vec<&crate::ir::Relation>> = BTreeMap::new();
        for r in self.plan.relations.iter().filter(|r| r.kind.is_structural()) {
            if self.plan.parts.contains_key(&r.a) && self.plan.parts.contains_key(&r.b) && r.a != r.b {
                parents.entry(&r.a).or_default().push(r);
            }
        }
        let roots: Vec<PartId> = self.plan.parts.keys().filter(|p| !parents.contains_key(p)).cloned().collect();
        if !self.plan.parts.is_empty() {
            match roots.len() {
                0 => out.push(ValidationError::NoRoot),
                1 => {}
                _ => out.push(ValidationError::MultipleRoots { parts: roots }),
            }
        }
        for (part, rels) in &parents {
            if rels.len() > 1 {
                out.push(ValidationError::MultipleParents { part: (*part).clone(), relations: rels.iter().map(|r| r.id.clone()).collect() });
            }
        }
        // Follow single parents upward; a walk that revisits a part has found a cycle.
        let parent_of: BTreeMap<&PartId, &PartId> = parents.iter().filter(|(_, rels)| rels.len() == 1).map(|(child, rels)| (*child, &rels[0].b)).collect();
        let mut reported: BTreeSet<Vec<PartId>> = BTreeSet::new();
        for start in parent_of.keys() {
            let mut path: Vec<&PartId> = vec![start];
            let mut at = *start;
            while let Some(next) = parent_of.get(at) {
                if let Some(pos) = path.iter().position(|p| p == next) {
                    let mut cycle: Vec<PartId> = path[pos..].iter().map(|p| (*p).clone()).collect();
                    cycle.sort();
                    if reported.insert(cycle.clone()) {
                        out.push(ValidationError::Cycle { parts: cycle });
                    }
                    break;
                }
                path.push(next);
                at = next;
            }
        }
    }

    fn check_mirrors(&self, out: &mut Vec<ValidationError>) {
        for r in self.plan.relations.iter().filter(|r| matches!(r.kind, RelationKind::Mirrors { .. })) {
            if r.a.mirrored().as_ref() != Some(&r.b) {
                out.push(ValidationError::MirrorCounterpart { relation: r.id.clone() });
            }
            let (Some(a), Some(b)) = (self.plan.parts.get(&r.a), self.plan.parts.get(&r.b)) else { continue };
            let reason = if a.module != b.module {
                Some(format!("`{}` uses module `{}`, `{}` uses `{}`", a.id, a.module, b.id, b.module))
            } else {
                let sig = |p: &crate::ir::Part| p.params.iter().map(|(n, x)| (n.clone(), x.unit)).collect::<Vec<_>>();
                (sig(a) != sig(b)).then(|| format!("parameters of `{}` and `{}` differ in names or units", a.id, b.id))
            };
            if let Some(reason) = reason {
                out.push(ValidationError::MirrorSchema { relation: r.id.clone(), reason });
            }
        }
    }

    fn check_references(&self, out: &mut Vec<ValidationError>) {
        let mut missing = |context: &str, part: &PartId| {
            if !self.plan.parts.contains_key(part) {
                out.push(ValidationError::UnknownReference { context: context.to_string(), part: part.clone() });
            }
        };
        for f in &self.intent.focal {
            missing("focal hierarchy", &f.part);
        }
        for p in &self.intent.silhouette.must_read {
            missing("silhouette must-read list", p);
        }
        for n in &self.intent.silhouette.negative_spaces {
            for p in n.a.iter().chain(&n.b) {
                missing(&format!("negative space `{}`", n.id), p);
            }
        }
        for p in self.surface.regions.keys() {
            missing("surface material regions", p);
        }
        for m in &self.surface.markings {
            missing(&format!("marking `{}`", m.id), &m.anchor);
        }
        for p in self.behavior.joints.keys().chain(self.behavior.soft_tissue.keys()).chain(self.behavior.springs.keys()) {
            missing("deformation design", p);
        }
        for p in &self.identity.signature.protected {
            missing("identity signature", p);
        }
        for (imp, w) in &self.intent.impressions {
            if !w.is_finite() || !(0.0..=1.0).contains(w) {
                out.push(ValidationError::ImpressionWeight { impression: imp.clone(), weight: *w });
            }
        }
        if !self.identity.growth.is_finite() {
            out.push(ValidationError::NonFinite { context: "identity growth".into(), value: self.identity.growth });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{design, part, registry};
    use crate::ir::{Relation, RelationKind, Unit};

    fn errors(d: &CreatureDesign) -> Vec<ValidationError> {
        d.validate(&registry()).expect_err("the design must be rejected")
    }

    fn has(errors: &[ValidationError], code: &str, mention: &str) {
        assert!(
            errors.iter().any(|e| e.code() == code && e.to_string().contains(mention)),
            "expected a `{code}` error mentioning `{mention}`, got: {errors:#?}"
        );
    }

    #[test]
    fn fixture_design_is_valid() {
        design().validate(&registry()).expect("fixture design is valid");
    }

    #[test]
    fn relation_to_a_missing_part_is_rejected_naming_both() {
        let mut d = design();
        d.plan.relations.push(Relation::new(RelationKind::Supports, part("limb.fore.left"), part("head/horn.left")));
        let e = errors(&d);
        has(&e, "design.relation_end", "head/horn.left");
        has(&e, "design.relation_end", "supports:limb.fore.left->head/horn.left");
    }

    #[test]
    fn unknown_module_and_param_schema_violations_are_named() {
        let mut d = design();
        d.plan.parts.get_mut(&part("tail")).unwrap().module = crate::id::ModuleId::new("tail.prehensile").unwrap();
        has(&errors(&d), "design.module_unknown", "tail.prehensile");

        let mut d = design();
        let muzzle = d.plan.parts.get_mut(&part("head/muzzle")).unwrap();
        muzzle.params.get_mut("length").unwrap().value = 9.0;
        has(&errors(&d), "design.param_value", "`length` of part `head/muzzle`");

        let mut d = design();
        let muzzle = d.plan.parts.get_mut(&part("head/muzzle")).unwrap();
        muzzle.params.get_mut("length").unwrap().unit = Unit::Degrees;
        has(&errors(&d), "design.param_unit", "head/muzzle");

        let mut d = design();
        let muzzle = d.plan.parts.get_mut(&part("head/muzzle")).unwrap();
        let p = muzzle.params.remove("length").unwrap();
        muzzle.params.insert("snout".into(), p);
        let e = errors(&d);
        has(&e, "design.param_unknown", "snout");
        has(&e, "design.param_missing", "length");

        let mut d = design();
        d.plan.parts.get_mut(&part("head/muzzle")).unwrap().params.get_mut("length").unwrap().range = crate::ir::Band(0.1, 50.0);
        has(&errors(&d), "design.param_range", "head/muzzle");
    }

    #[test]
    fn a_second_structural_parent_is_rejected_naming_both_relations() {
        let mut d = design();
        d.plan.relations.push(Relation::new(RelationKind::EmergesFrom { region: "side".into() }, part("tail"), part("body/trunk")));
        let e = errors(&d);
        has(&e, "design.parents", "part `tail` has 2 structural parents");
        has(&e, "design.parents", "emerges_from:tail->body/trunk");
    }

    #[test]
    fn a_part_without_parent_is_a_second_root() {
        let mut d = design();
        d.plan.relations.retain(|r| !(r.a == part("tail") && r.kind.is_structural()));
        has(&errors(&d), "design.roots", "tail");
    }

    #[test]
    fn a_structural_cycle_is_rejected_naming_its_parts() {
        let mut d = design();
        // body -> body/trunk becomes a loop: the root now hangs from its own child.
        d.plan.relations.push(Relation::new(RelationKind::ContinuesFrom, part("body"), part("body/trunk")));
        let e = errors(&d);
        has(&e, "design.cycle", "body, body/trunk");
        has(&e, "design.no_root", "no root");
    }

    #[test]
    fn mirror_pairs_must_share_schema_and_be_counterparts() {
        let mut d = design();
        let right = d.plan.parts.get_mut(&part("head/eye.right")).unwrap();
        right.params.get_mut("size").unwrap().unit = Unit::Metres;
        has(&errors(&d), "design.mirror_schema", "mirrors:head/eye.right->head/eye.left");

        let mut d = design();
        d.plan.relations.push(Relation::new(RelationKind::Mirrors { plane: crate::ir::MirrorPlane::Sagittal }, part("limb.fore.right"), part("head/eye.left")));
        has(&errors(&d), "design.mirror_counterpart", "limb.fore.right");
    }

    #[test]
    fn relation_ids_must_match_kind_and_ends() {
        let mut d = design();
        let r = d.plan.relations.iter_mut().find(|r| r.a == part("tail")).unwrap();
        r.a = part("head/muzzle");
        has(&errors(&d), "design.relation_id", "head/muzzle");
    }

    #[test]
    fn references_outside_the_plan_are_rejected() {
        let mut d = design();
        d.intent.focal.push(crate::ir::Focal { part: part("head/horn.left"), weight: 0.5 });
        has(&errors(&d), "design.reference", "focal hierarchy refers to part `head/horn.left`");
    }

    #[test]
    fn errors_convert_to_one_ontogen_error_with_subjects() {
        let mut d = design();
        d.plan.relations.push(Relation::new(RelationKind::Supports, part("tail"), part("head/horn.left")));
        let err = to_ontogen_error(&errors(&d));
        assert_eq!(err.code, "design.invalid");
        assert!(err.subjects.contains(&"head/horn.left".to_string()));
        assert!(!err.diagnostics.is_empty());
    }
}
