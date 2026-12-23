//! Design overrides as the second compile pass applies them (docs/design-ir.md, section 1).
//!
//! [`thrum_gen_design::resolve_overrides`] lists what a revised design changes relative to the
//! default design, grouped by binding. [`Applied`] turns that into adjustments at the points of the
//! compile where each binding has its construction meaning:
//!
//! - `Binding::Structure` adjusts structure parameters right after the archetype solve (a value set
//!   before the solve would be re-solved away: the solve sets lengths from ratio targets), and the
//!   pseudo-structure `design` adjusts the solve itself (`youth`).
//! - `Binding::Form` adjusts the form-profile controls of one chain and region.
//! - `Binding::Part` adjusts named fields of masses, lofts, foot cages, claws and clumps where the
//!   construction modules build them.
//! - Relation data: `ProportionalTo` scales its solve target, `AttachedTo` moves a root to its new
//!   sink, `TapersToward` rescales the tail tip, `Overlaps` raises the overlap a bridge mass is
//!   embedded by.
//! - Module swaps: an ear module swap changes the ear design; a paw/hoof swap changes the foot form.
//! - Shape targets of parts with form regions become form controls (`exponent`, `plane`, `mass`).
//! - `Surface` and `Motion` bindings and mesh corrections are not anatomy; they pass through to the
//!   caller untouched.
//!
//! Ratio and length parameters adjust by `value / default`, so a revision keeps its meaning while
//! the default (development-sourced) value changes with growth; other units shift by
//! `value - default`. Form shape controls (exponents, plane) are set to the revised value.

use crate::form::Forms;
use std::collections::BTreeMap;
use thrum_gen_core::{OntogenError, Result};
use thrum_gen_design::{Binding, CreatureDesign, DesignOverrides, LevelMask, ModuleRegistry, Override, RelationId, RelationKind, ShapeAspect, Unit};

/// One adjustment of a construction quantity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Adjust {
    Scale(f32),
    Shift(f32),
    Set(f32),
}

impl Adjust {
    pub fn apply(self, v: f32) -> f32 {
        match self {
            Adjust::Scale(k) => v * k,
            Adjust::Shift(d) => v + d,
            Adjust::Set(x) => x,
        }
    }

    /// As a multiplier on a quantity whose design value is `1`.
    pub fn factor(self) -> f32 {
        self.apply(1.0)
    }

    fn of(o: &Override, unit: Unit) -> Adjust {
        match (unit, o.default) {
            (Unit::Ratio | Unit::Metres, Some(d)) if d != 0.0 => Adjust::Scale(o.value / d),
            (_, Some(d)) => Adjust::Shift(o.value - d),
            (_, None) => Adjust::Set(o.value),
        }
    }
}

/// Form controls that multiply the solved extents; the others replace a shape value.
pub(crate) const SCALING_CONTROLS: [&str; 5] = ["width", "top", "bottom", "depth", "volume"];
/// Every form control a construction module reads.
const FORM_CONTROLS: [&str; 10] = ["width", "top", "bottom", "depth", "volume", "round_top", "round_bottom", "taper_top", "taper_bottom", "plane"];

/// Overrides ready for the construction modules. `Applied::none()` changes nothing.
#[derive(Clone, Debug)]
pub(crate) struct Applied {
    /// Structure id, then parameter (or parameter group) name.
    pub structure: BTreeMap<String, BTreeMap<String, Adjust>>,
    /// Factors on archetype solve targets.
    pub targets: BTreeMap<String, f32>,
    /// The solve's youth (`1 - growth`).
    pub youth: Option<Adjust>,
    /// Part designs by part kind (`ear`).
    pub designs: BTreeMap<String, String>,
    /// Chain, then region (`*` for every region of the chain), then control.
    pub form: BTreeMap<String, BTreeMap<String, BTreeMap<String, Adjust>>>,
    /// Anatomy node, then part, then field.
    pub part: BTreeMap<String, BTreeMap<String, BTreeMap<String, Adjust>>>,
    /// Relations whose data changed: `(default, revised)`.
    pub relations: BTreeMap<RelationId, (RelationKind, RelationKind)>,
    /// The head form's junction edits of the revisions, by junction id.
    pub junctions: BTreeMap<String, thrum_gen_core::sculpt::JunctionEdit>,
    pub mask: LevelMask,
}

impl Default for Applied {
    fn default() -> Self {
        Applied::none()
    }
}

fn unbound(what: String, subject: &str) -> OntogenError {
    OntogenError::new("design.override_unbound", what)
        .subject(subject.to_string())
        .hint("the construction modules apply this binding nowhere; check the part's module schema")
}

impl Applied {
    pub fn none() -> Applied {
        Applied {
            structure: BTreeMap::new(),
            targets: BTreeMap::new(),
            youth: None,
            designs: BTreeMap::new(),
            form: BTreeMap::new(),
            part: BTreeMap::new(),
            relations: BTreeMap::new(),
            junctions: BTreeMap::new(),
            mask: LevelMask::ALL,
        }
    }

    /// Resolve `overrides` (made against `default`) into construction adjustments.
    pub fn new(default: &CreatureDesign, overrides: &DesignOverrides, modules: &ModuleRegistry, mask: LevelMask) -> Result<Applied> {
        let mut out = Applied { mask, junctions: overrides.junctions.clone(), ..Applied::none() };
        let unit_of = |o: &Override| -> Result<Unit> {
            if let Some(p) = default.part(&o.part).and_then(|p| p.params.get(&o.param)) {
                return Ok(p.unit);
            }
            let module = overrides.modules.get(&o.part).ok_or_else(|| unbound(format!("part `{}` has no parameter `{}`", o.part, o.param), o.part.as_str()))?;
            let spec = modules
                .get(module)
                .and_then(|s| s.param_for(&o.part, &o.param))
                .ok_or_else(|| unbound(format!("module `{module}` has no parameter `{}`", o.param), o.part.as_str()))?;
            Ok(spec.unit)
        };
        for (structure, params) in &overrides.structure {
            for (param, o) in params {
                let unit = unit_of(o)?;
                if structure == crate::library::DESIGN_STRUCTURE {
                    match param.as_str() {
                        "youth" => out.youth = Some(Adjust::of(o, unit)),
                        _ => return Err(unbound(format!("the design solve has no input `{param}`"), o.part.as_str())),
                    }
                    continue;
                }
                out.structure.entry(structure.clone()).or_default().insert(param.clone(), Adjust::of(o, unit));
            }
        }
        for (chain, regions) in &overrides.form {
            for (region, controls) in regions {
                for (control, o) in controls {
                    if !FORM_CONTROLS.contains(&control.as_str()) {
                        return Err(unbound(format!("form control `{control}` of `{chain}/{region}` is not read by any module"), o.part.as_str()));
                    }
                    let adjust = if SCALING_CONTROLS.contains(&control.as_str()) { Adjust::of(o, unit_of(o)?) } else { Adjust::Set(o.value) };
                    out.form.entry(chain.clone()).or_default().entry(region.clone()).or_default().insert(control.clone(), adjust);
                }
            }
        }
        for (node, parts) in &overrides.part {
            for (part, fields) in parts {
                for (field, o) in fields {
                    let adjust = Adjust::of(o, unit_of(o)?);
                    out.part.entry(node.clone()).or_default().entry(part.clone()).or_default().insert(field.clone(), adjust);
                }
            }
        }
        for (id, revised) in &overrides.relations {
            let Some(before) = default.relation(id) else {
                return Err(unbound(format!("relation `{id}` is not in the default design"), &id.to_string()));
            };
            match (&before.kind, revised) {
                (RelationKind::ProportionalTo { quantity, ratio: r0, .. }, RelationKind::ProportionalTo { ratio: r1, .. }) if *r0 > 0.0 && r1 != r0 => {
                    *out.targets.entry(quantity.clone()).or_insert(1.0) = r1 / r0;
                }
                (RelationKind::TapersToward { ratio: r0 }, RelationKind::TapersToward { ratio: r1 }) if *r0 > 0.0 && r1 != r0 => {
                    let structure = default
                        .part(&before.a)
                        .and_then(|p| p.anatomy.first())
                        .map(|n| crate::library::structure_of_node(n))
                        .ok_or_else(|| unbound(format!("no construction tapers `{}`", before.a), before.a.as_str()))?;
                    let slot = out.structure.entry(structure).or_default();
                    let k = slot.get("tip_width").map_or(1.0, |a| a.factor());
                    slot.insert("tip_width".into(), Adjust::Scale(k * r1 / r0));
                }
                _ => {}
            }
            out.relations.insert(id.clone(), (before.kind.clone(), revised.clone()));
        }
        for (part, module) in &overrides.modules {
            let Some(before) = default.part(part) else {
                return Err(unbound(format!("part `{part}` is not in the default design"), part.as_str()));
            };
            crate::library::swap_module(&mut out, before, module)?;
        }
        for (part, aspects) in &overrides.shapes {
            let Some(p) = default.part(part) else { continue };
            // A part shapes the region its form-bound parameters name; parts without one (heads,
            // ears) have no form controls, so their shape targets have no construction here.
            let Some((chain, region)) = p.params.values().find_map(|x| match &x.binding {
                Binding::Form { chain, region, .. } => Some((chain.clone(), region.clone())),
                _ => None,
            }) else {
                continue;
            };
            let slot = out.form.entry(chain).or_default().entry(region).or_default();
            for (aspect, value) in aspects {
                match aspect {
                    ShapeAspect::Exponent => {
                        slot.insert("round_top".into(), Adjust::Set(*value));
                        slot.insert("round_bottom".into(), Adjust::Set(*value));
                    }
                    ShapeAspect::Plane => {
                        slot.insert("plane".into(), Adjust::Set(*value));
                    }
                    ShapeAspect::Mass => {
                        let base = p.shape.get(aspect).map_or(1.0, |t| t.value);
                        if base > 0.0 {
                            let k = slot.get("volume").map_or(1.0, |a| a.factor());
                            slot.insert("volume".into(), Adjust::Scale(k * value / base));
                        }
                    }
                    ShapeAspect::Taper | ShapeAspect::Detail => {}
                }
            }
        }
        Ok(out)
    }

    /// Adjustment of a part field (`node`, `part`, `field`).
    pub fn part(&self, node: &str, part: &str, field: &str) -> Option<Adjust> {
        self.part.get(node)?.get(part)?.get(field).copied()
    }

    /// The form controls of `chain` for the regions it lays out: the archetype's, then the
    /// overrides for every region (`*`), then the region's own.
    pub fn forms_for(&self, chain: &str, base: &Forms, regions: &[&str]) -> Forms {
        let Some(over) = self.form.get(chain) else { return base.clone() };
        let mut out = base.clone();
        for region in regions.iter().filter(|r| !r.is_empty()) {
            for key in ["*", region] {
                let Some(controls) = over.get(key) else { continue };
                let slot = out.entry(region.to_string()).or_default();
                for (control, a) in controls {
                    let v = match (slot.get(control), SCALING_CONTROLS.contains(&control.as_str())) {
                        (Some(v), true) => a.apply(*v),
                        (None, true) => a.factor(),
                        (_, false) => a.apply(0.0),
                    };
                    slot.insert(control.clone(), v);
                }
            }
        }
        out
    }
}
