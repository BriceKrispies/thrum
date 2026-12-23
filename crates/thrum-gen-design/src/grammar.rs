//! Shape-language grammar (docs/design-ir.md, section 6): resolving shape targets from a profile,
//! measuring shape proxies on realized forms, and checking them against the profile.

use crate::critique::{Category, Evidence, Finding};
use crate::id::{PartId, RelationId, Subject};
use crate::ir::{Band, Binding, CreatureDesign, Part, RegionClass, RelationKind, ShapeAspect, ShapeTarget, Source};
use crate::profile::{Aspect, Effect, LoadedProfile};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thrum_gen_core::{FormSection, Severity};

/// Form controls that carry the section exponent.
const EXPONENT_CONTROLS: [&str; 2] = ["round_top", "round_bottom"];
const PLANE_CONTROL: &str = "plane";

/// Resolve every part's shape targets and every parameter's value under `profile`.
///
/// Parameters restart from their declared base; shape targets restart from the profile's
/// curvature distribution for the part's level and class, the archetype's form controls (clamped
/// into the profile band), the intent detail budget and the taper/proportion relations. Then the
/// profile's exaggeration rules (full weight, source `Profile`) and its intent rules (weighted by
/// the design's impressions, source `Intent`) are applied in profile order. Values a revision
/// set are kept as they are. The result records the profile it was resolved under.
pub fn resolve_shape(design: &CreatureDesign, profile: &LoadedProfile) -> CreatureDesign {
    let mut out = design.clone();
    out.profile = profile.reference();
    let taper_ratios: BTreeMap<PartId, f32> = design
        .plan
        .relations
        .iter()
        .filter_map(|r| match r.kind {
            RelationKind::TapersToward { ratio } => Some((r.a.clone(), ratio)),
            _ => None,
        })
        .collect();
    for part in out.plan.parts.values_mut() {
        for p in part.params.values_mut().filter(|p| !p.source.is_revision()) {
            p.value = p.base;
            p.source = p.base_source.clone();
        }
        let detail = design.intent.detail.get(&part.class).or_else(|| profile.detail.budgets.get(&part.class)).copied();
        let mut targets = base_targets(part, profile, detail, taper_ratios.get(&part.id).copied());
        for (aspect, kept) in part.shape.iter().filter(|(_, t)| t.source.is_revision()) {
            targets.insert(*aspect, kept.clone());
        }
        part.shape = targets;
    }
    for rule in &profile.exaggeration {
        for effect in &rule.effects {
            apply_effect(&mut out, effect, 1.0, &Source::Profile);
        }
    }
    for rule in &profile.intent_rules {
        let weight = design.intent.impressions.get(&rule.impression).copied().unwrap_or(0.0);
        if weight == 0.0 {
            continue;
        }
        let source = Source::Intent(rule.impression.clone());
        for effect in &rule.effects {
            apply_effect(&mut out, effect, weight, &source);
        }
    }
    out
}

fn mean_form_control(part: &Part, controls: &[&str]) -> Option<f32> {
    let values: Vec<f32> = part
        .params
        .values()
        .filter(|p| p.base_source == Source::Archetype)
        .filter_map(|p| match &p.binding {
            Binding::Form { control, .. } if controls.contains(&control.as_str()) => Some(p.base),
            _ => None,
        })
        .collect();
    (!values.is_empty()).then(|| values.iter().sum::<f32>() / values.len() as f32)
}

fn base_targets(part: &Part, profile: &LoadedProfile, detail: Option<f32>, taper: Option<f32>) -> BTreeMap<ShapeAspect, ShapeTarget> {
    let mut t = BTreeMap::new();
    if let Some(rule) = profile.curvature_for(part.level, part.class) {
        let from_archetype = |controls: &[&str], band: Band| match mean_form_control(part, controls) {
            Some(v) => ShapeTarget { value: band.clamp(v), band, source: Source::Archetype },
            None => ShapeTarget { value: band.mid(), band, source: Source::Profile },
        };
        t.insert(ShapeAspect::Exponent, from_archetype(&EXPONENT_CONTROLS, rule.exponent));
        t.insert(ShapeAspect::Plane, from_archetype(&[PLANE_CONTROL], rule.plane));
    }
    if let Some(d) = detail {
        t.insert(ShapeAspect::Detail, ShapeTarget { value: d, band: Band(0.0, 1.0), source: Source::Profile });
    }
    let pb = profile.proportion_band;
    t.insert(ShapeAspect::Mass, ShapeTarget { value: 1.0, band: pb, source: Source::Profile });
    if let Some(ratio) = taper {
        let band = Band(ratio * pb.lo(), ratio * pb.hi());
        t.insert(ShapeAspect::Taper, ShapeTarget { value: ratio, band, source: Source::Species });
    }
    t
}

fn apply_effect(design: &mut CreatureDesign, effect: &Effect, weight: f32, source: &Source) {
    let amount = effect.amount_per_unit_impression;
    for part in design.plan.parts.values_mut().filter(|p| effect.target.select.selects(&p.id, p.class)) {
        match &effect.target.aspect {
            Aspect::Param(name) => {
                if let Some(p) = part.params.get_mut(name).filter(|p| !p.source.is_revision()) {
                    let v = p.range.clamp(effect.op.apply(p.value, amount, weight));
                    if v != p.value {
                        p.value = v;
                        p.source = source.clone();
                    }
                }
            }
            Aspect::Shape(aspect) => {
                if let Some(t) = part.shape.get_mut(aspect).filter(|t| !t.source.is_revision()) {
                    let v = t.band.clamp(effect.op.apply(t.value, amount, weight));
                    if v != t.value {
                        t.value = v;
                        t.source = source.clone();
                    }
                }
            }
        }
    }
}

/// One realized cross-section, as the mesh or the anatomy form produced it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RealizedSection {
    pub half_width: f32,
    pub top: f32,
    pub bottom: f32,
    pub round_top: f32,
    pub round_bottom: f32,
    pub plane: f32,
}

impl From<&FormSection> for RealizedSection {
    fn from(s: &FormSection) -> Self {
        RealizedSection { half_width: s.half_width, top: s.top, bottom: s.bottom, round_top: s.round_top, round_bottom: s.round_bottom, plane: s.plane }
    }
}

impl RealizedSection {
    /// Equivalent radius: the geometric mean of the half-width and the mean half-height.
    pub fn size(&self) -> f32 {
        (self.half_width.max(0.0) * 0.5 * (self.top + self.bottom).max(0.0)).sqrt()
    }
}

/// What realization produced for one part, root to tip. Supplied by the caller, so this crate
/// does not depend on the mesh.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct RealizedPart {
    pub sections: Vec<RealizedSection>,
    /// Enclosed volume (m^3).
    pub volume: f32,
    /// Surface area (m^2).
    pub surface_area: f32,
    /// Distinct tertiary features realized on the part (lids, nostrils, toe splits, folds).
    pub feature_count: u32,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RealizedForm {
    pub parts: BTreeMap<PartId, RealizedPart>,
}

/// Measured shape proxies of one part.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PartMeasure {
    pub mean_exponent: Option<f32>,
    pub plane_sharpness: Option<f32>,
    /// Size of the tip section over size of the root section.
    pub taper: Option<f32>,
    /// Features per square metre.
    pub detail_density: Option<f32>,
    pub volume: f32,
}

/// Measured ratio along a `ProportionalTo { quantity: "mass" }` relation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RhythmMeasure {
    pub relation: RelationId,
    pub ratio: f32,
    pub target: f32,
    pub band: f32,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct ShapeMeasures {
    pub parts: BTreeMap<PartId, PartMeasure>,
    pub rhythm: Vec<RhythmMeasure>,
}

fn mean(values: impl Iterator<Item = f32>) -> Option<f32> {
    let (sum, n) = values.fold((0.0f32, 0u32), |(s, n), v| (s + v, n + 1));
    (n > 0).then(|| sum / n as f32)
}

/// Shape proxies from realized form data: mean exponents, plane sharpness, taper ratios,
/// detail density per part, and the mass-ratio rhythm along `ProportionalTo` mass relations.
pub fn measure_shape(design: &CreatureDesign, realized: &RealizedForm) -> ShapeMeasures {
    let mut out = ShapeMeasures::default();
    for (id, r) in realized.parts.iter().filter(|(id, _)| design.plan.parts.contains_key(*id)) {
        let s = &r.sections;
        let taper = match (s.first(), s.last()) {
            (Some(first), Some(last)) if s.len() >= 2 && first.size() > 0.0 => Some(last.size() / first.size()),
            _ => None,
        };
        out.parts.insert(
            id.clone(),
            PartMeasure {
                mean_exponent: mean(s.iter().map(|x| 0.5 * (x.round_top + x.round_bottom))),
                plane_sharpness: mean(s.iter().map(|x| x.plane)),
                taper,
                detail_density: (r.surface_area > 0.0).then(|| r.feature_count as f32 / r.surface_area),
                volume: r.volume,
            },
        );
    }
    for rel in &design.plan.relations {
        let RelationKind::ProportionalTo { quantity, ratio, band } = &rel.kind else { continue };
        if quantity != "mass" {
            continue;
        }
        let (Some(a), Some(b)) = (out.parts.get(&rel.a), out.parts.get(&rel.b)) else { continue };
        if b.volume > 0.0 {
            out.rhythm.push(RhythmMeasure { relation: rel.id.clone(), ratio: a.volume / b.volume, target: *ratio, band: *band });
        }
    }
    out
}

/// Art-direction violations of the measured shape against `profile`, each naming the violated rule.
pub fn check_profile(design: &CreatureDesign, measured: &ShapeMeasures, profile: &LoadedProfile) -> Vec<Finding> {
    let mut out = Vec::new();
    let mut angular = 0usize;
    let mut counted = 0usize;
    for (id, m) in &measured.parts {
        let Some(part) = design.plan.parts.get(id) else { continue };
        let subject = Subject::Part(id.clone());
        if let Some(rule) = profile.curvature_for(part.level, part.class) {
            for (validator, metric, value, band) in [
                ("profile.curvature.exponent", "mean_exponent", m.mean_exponent, rule.exponent),
                ("profile.curvature.plane", "plane_sharpness", m.plane_sharpness, rule.plane),
            ] {
                if let Some(v) = value.filter(|v| !band.contains(*v)) {
                    out.push(
                        Finding::deterministic(validator, subject.clone(), Category::ArtDirection, Severity::Warning)
                            .summary(format!("{metric} of {} {} part `{id}` is {v:.2}, outside the profile's {band}", part.level, part.class))
                            .evidence(Evidence::measured(metric, v, band))
                            .violating(&rule.id)
                            .scope_part(id),
                    );
                }
            }
        }
        if let Some(plane) = m.plane_sharpness {
            counted += 1;
            if plane > profile.angularity.threshold {
                angular += 1;
                if !profile.angularity.regions.contains(&part.class) {
                    out.push(
                        Finding::deterministic("profile.angularity.region", subject.clone(), Category::ArtDirection, Severity::Warning)
                            .summary(format!(
                                "`{id}` reads angular (plane {plane:.2}) but the profile spends angularity only on {}",
                                class_list(&profile.angularity.regions)
                            ))
                            .evidence(Evidence::measured("plane_sharpness", plane, Band(0.0, profile.angularity.threshold)))
                            .violating(&profile.angularity.id)
                            .scope_part(id),
                    );
                }
            }
        }
        if let (Some(v), Some(target)) = (m.taper, part.shape.get(&ShapeAspect::Taper)) {
            if !target.band.contains(v) {
                out.push(
                    Finding::deterministic("shape.taper", subject.clone(), Category::Form, Severity::Warning)
                        .summary(format!("`{id}` tapers by {v:.2}, outside its target band {}", target.band))
                        .evidence(Evidence::measured("taper", v, target.band))
                        .violating(&format!("shape.taper:{id}"))
                        .scope_part(id),
                );
            }
        }
    }
    if counted > 0 {
        let share = angular as f32 / counted as f32;
        if share > profile.angularity.max_share {
            out.push(
                Finding::deterministic("profile.angularity.total", Subject::Design, Category::ArtDirection, Severity::Warning)
                    .summary(format!("{angular} of {counted} parts read angular, more than the profile's share {}", profile.angularity.max_share))
                    .evidence(Evidence::measured("angular_share", share, Band(0.0, profile.angularity.max_share)))
                    .violating(&profile.angularity.id),
            );
        }
    }
    // Detail hierarchy: a class with a larger budget must not read less detailed than one with a smaller.
    let mut density: BTreeMap<RegionClass, Vec<f32>> = BTreeMap::new();
    for (id, m) in &measured.parts {
        if let (Some(part), Some(d)) = (design.plan.parts.get(id), m.detail_density) {
            density.entry(part.class).or_default().push(d);
        }
    }
    let density: BTreeMap<RegionClass, f32> = density.into_iter().filter_map(|(c, v)| mean(v.into_iter()).map(|m| (c, m))).collect();
    for (hi, hi_budget) in &profile.detail.budgets {
        for (lo, lo_budget) in &profile.detail.budgets {
            let (Some(dh), Some(dl)) = (density.get(hi), density.get(lo)) else { continue };
            if hi_budget > lo_budget && dh < dl {
                out.push(
                    Finding::deterministic(&format!("profile.detail_hierarchy:{hi}>{lo}"), Subject::Design, Category::Detail, Severity::Warning)
                        .summary(format!("{hi} parts carry less detail ({dh:.1}/m²) than {lo} parts ({dl:.1}/m²), against the detail hierarchy"))
                        .evidence(Evidence::note(format!("{hi} budget {hi_budget}, {lo} budget {lo_budget}")))
                        .violating(&profile.detail.id),
                );
            }
        }
    }
    for r in &measured.rhythm {
        let band = Band(r.target - r.band, r.target + r.band);
        if !band.contains(r.ratio) {
            out.push(
                Finding::deterministic("shape.rhythm", Subject::Relation(r.relation.clone()), Category::Form, Severity::Warning)
                    .summary(format!("mass ratio along `{}` is {:.2}, outside {band}", r.relation, r.ratio))
                    .evidence(Evidence::measured("mass_ratio", r.ratio, band))
                    .violating(&r.relation.to_string())
                    .scope_parts([r.relation.a().clone(), r.relation.b().clone()]),
            );
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

fn class_list(classes: &[RegionClass]) -> String {
    classes.iter().map(|c| c.name()).collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{design, part, storybook};
    use crate::id::Impression;

    fn with_impression(imp: &str, weight: f32) -> CreatureDesign {
        let mut d = design();
        d.intent.impressions.clear();
        d.intent.impressions.insert(Impression::new(imp).unwrap(), weight);
        resolve_shape(&d, &storybook())
    }

    #[test]
    fn targets_come_from_the_profile_with_sources() {
        let d = design();
        let p = storybook();
        let head = d.part(&part("head")).unwrap();
        let rule = p.curvature_for(head.level, head.class).unwrap();
        let exp = &head.shape[&ShapeAspect::Exponent];
        assert_eq!(exp.band, rule.exponent);
        assert!(rule.exponent.contains(exp.value));
        assert_eq!(head.shape[&ShapeAspect::Mass].band, p.proportion_band);
        // The trunk carries archetype form controls: its exponent comes from the archetype, clamped into the band.
        let trunk = d.part(&part("body/trunk")).unwrap();
        assert_eq!(trunk.shape[&ShapeAspect::Exponent].source, Source::Archetype);
        assert_eq!(d.profile, p.reference());
        // Taper targets come from TapersToward relations.
        assert!(d.part(&part("tail")).unwrap().shape.contains_key(&ShapeAspect::Taper));
    }

    #[test]
    fn juvenile_raises_head_mass_and_shortens_the_muzzle() {
        let none = with_impression("juvenile", 0.0);
        let young = with_impression("juvenile", 1.0);
        let head = |d: &CreatureDesign| d.part(&part("head")).unwrap().shape[&ShapeAspect::Mass].clone();
        let muzzle = |d: &CreatureDesign| d.part(&part("head/muzzle")).unwrap().params["length"].clone();
        assert!(head(&young).value > head(&none).value, "juvenile raises the head/body target");
        assert_eq!(head(&young).source, Source::Intent(Impression::new("juvenile").unwrap()));
        assert!(muzzle(&young).value < muzzle(&none).value, "juvenile shortens the muzzle");
        assert_eq!(muzzle(&young).source, Source::Intent(Impression::new("juvenile").unwrap()));
        assert_eq!(muzzle(&none).source, Source::Species, "without the impression the declared source stays");
        let half = with_impression("juvenile", 0.5);
        assert!(muzzle(&half).value < muzzle(&none).value && muzzle(&half).value > muzzle(&young).value, "effects scale with weight");
    }

    #[test]
    fn heavy_thickens_limbs() {
        let none = with_impression("heavy", 0.0);
        let heavy = with_impression("heavy", 1.0);
        let girth = |d: &CreatureDesign| d.part(&part("limb.fore.left")).unwrap().params["girth"].value;
        assert!(girth(&heavy) > girth(&none));
    }

    #[test]
    fn resolving_twice_does_not_compound() {
        let once = design();
        let twice = resolve_shape(&once, &storybook());
        assert_eq!(once, twice);
    }

    fn section(round: f32, plane: f32, size: f32) -> RealizedSection {
        RealizedSection { half_width: size, top: size, bottom: size, round_top: round, round_bottom: round, plane }
    }

    #[test]
    fn measures_and_profile_findings_name_the_rule() {
        let d = design();
        let p = storybook();
        let mut realized = RealizedForm::default();
        // A boxy, sharp trunk: outside the storybook's rounded primary band.
        realized.parts.insert(
            part("body/trunk"),
            RealizedPart { sections: vec![section(6.0, 0.9, 0.2), section(6.0, 0.9, 0.2)], volume: 0.05, surface_area: 1.0, feature_count: 5 },
        );
        realized.parts.insert(
            part("head"),
            RealizedPart { sections: vec![section(2.2, 0.1, 0.08), section(2.2, 0.1, 0.06)], volume: 0.002, surface_area: 0.1, feature_count: 0 },
        );
        realized.parts.insert(
            part("head/muzzle"),
            RealizedPart { sections: vec![section(2.6, 0.4, 0.03), section(2.6, 0.4, 0.02)], volume: 0.0004, surface_area: 0.02, feature_count: 0 },
        );
        let m = measure_shape(&d, &realized);
        let trunk = &m.parts[&part("body/trunk")];
        assert_eq!(trunk.mean_exponent, Some(6.0));
        assert_eq!(trunk.taper, Some(1.0));
        let head = &m.parts[&part("head")];
        assert!((head.taper.unwrap() - 0.75).abs() < 1e-6);
        assert!(m.rhythm.iter().any(|r| r.relation.a() == &part("head")), "head:trunk mass rhythm is measured");

        let findings = check_profile(&d, &m, &p);
        let trunk_rule = p.curvature_for(crate::ir::FormLevel::Primary, RegionClass::Trunk).unwrap();
        let exp = findings
            .iter()
            .find(|f| f.subject == Subject::Part(part("body/trunk")) && f.violated.contains(&trunk_rule.id))
            .expect("the boxy trunk violates the trunk curvature rule");
        assert_eq!(exp.category, Category::ArtDirection);
        assert!(findings.iter().any(|f| f.violated.contains(&p.angularity.id)), "a sharp trunk spends angularity outside the allowed regions");
        assert!(findings.iter().any(|f| f.violated.contains(&p.detail.id)), "a featureless head below a detailed trunk breaks the detail hierarchy");
        // Same input, same findings in the same order.
        assert_eq!(findings, check_profile(&d, &m, &p));
    }
}
