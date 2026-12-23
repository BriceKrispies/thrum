//! Art-direction profiles (`ontogen.artprofile/1`, docs/design-ir.md section 7).
//!
//! A profile is species-independent data: which shapes each region class prefers, how curvature
//! is distributed over form levels, where angularity may be spent, the detail hierarchy,
//! material and marking conventions, asymmetry, feature integration, silhouette principles, how
//! impressions are derived from the creature, and the intent rules that turn impressions into
//! constraint deltas. Every rule carries an id; findings name the rule they violate.

use crate::id::{Impression, PartId, PartPattern};
use crate::ir::{Band, FormLevel, ProfileRef, RegionClass, ShapeAspect};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::ops::Deref;
use thrum_gen_core::{content_hash, ContentHash, Tissue};

pub const ARTPROFILE_SCHEMA: &str = "ontogen.artprofile/1";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtProfile {
    /// Must equal [`ARTPROFILE_SCHEMA`].
    pub schema: String,
    pub id: String,
    /// Monotonic; bump on any change of meaning.
    pub version: u32,
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// The `ontogen.art/1` direction (rendering and material side) this profile pairs with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub art: Option<String>,
    /// Preferred shape families (species shape-language family ids) per region class, strongest first.
    pub shape_families: BTreeMap<RegionClass, Vec<String>>,
    /// Curvature distribution by form level and region class; the most specific rule applies.
    pub curvature: Vec<CurvatureRule>,
    pub angularity: AngularityBudget,
    /// How far proportion (`mass`, `taper`) targets may be pushed, as multipliers.
    pub proportion_band: Band,
    /// Exaggeration rules, applied at full weight before the intent rules.
    #[serde(default)]
    pub exaggeration: Vec<ExaggerationRule>,
    pub detail: DetailHierarchy,
    pub materials: MaterialConventions,
    pub markings: MarkingConventions,
    pub asymmetry: AsymmetryPolicy,
    /// Surface treatment id (`painted_fur`, `smooth_hide`, ...).
    pub surface_treatment: String,
    pub integration: Vec<IntegrationRule>,
    pub silhouette: SilhouettePrinciples,
    /// How each impression's weight is derived from the creature (see [`ImpressionMapping`]).
    pub impressions: BTreeMap<Impression, ImpressionMapping>,
    pub intent_rules: Vec<IntentRule>,
    pub identity: IdentityPolicy,
}

/// Exponent and plane ranges for parts of one form level (and optionally one region class).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CurvatureRule {
    pub id: String,
    pub level: FormLevel,
    /// `None` applies to every class of the level not covered by a class-specific rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class: Option<RegionClass>,
    /// Allowed mean superellipse exponent.
    pub exponent: Band,
    /// Allowed plane-break sharpness.
    pub plane: Band,
    #[serde(default)]
    pub explanation: String,
}

/// Where hard forms may appear.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AngularityBudget {
    pub id: String,
    /// A part whose plane sharpness exceeds this reads angular.
    pub threshold: f32,
    /// Largest share of parts that may read angular.
    pub max_share: f32,
    /// Region classes angularity may be spent in.
    pub regions: Vec<RegionClass>,
    #[serde(default)]
    pub explanation: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExaggerationRule {
    pub id: String,
    pub effects: Vec<Effect>,
    pub explanation: String,
}

/// Detail budget per region class and the focal hierarchy.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DetailHierarchy {
    pub id: String,
    /// `0..1` per class; a class with a larger budget must not read less detailed than one with a smaller.
    pub budgets: BTreeMap<RegionClass, f32>,
    pub focal: Vec<FocalRule>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FocalRule {
    pub pattern: PartPattern,
    pub weight: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MaterialConventions {
    pub id: String,
    /// Allowed roughness by tissue.
    pub roughness: BTreeMap<Tissue, Band>,
    /// Tissues allowed to show gloss.
    pub gloss: Vec<Tissue>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MarkingConventions {
    pub id: String,
    /// Marking scheme elements this profile uses.
    pub elements: Vec<String>,
    /// Allowed value contrast between marking and base coat.
    pub contrast: Band,
    /// True when marking edges should follow part boundaries; false when they follow body flow.
    pub follow_part_boundaries: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AsymmetryPolicy {
    pub id: String,
    /// Largest left/right difference of mirrored parameters, as a fraction of their range.
    pub max: f32,
    /// Sources allowed to introduce asymmetry (`acquired`, `revision`).
    pub sources: Vec<String>,
}

/// How features join what they grow from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IntegrationRule {
    pub id: String,
    /// Relation kind name (`attached_to`, `emerges_from`, ...).
    pub relation: String,
    /// Smallest root sink, as a fraction of the feature's root size.
    pub min_sink: f32,
    /// Smallest junction fillet radius, as a fraction of the feature's root size.
    pub min_fillet: f32,
    #[serde(default)]
    pub explanation: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SilhouettePrinciples {
    pub id: String,
    pub must_read: Vec<PartPattern>,
    pub negative_spaces: Vec<NegativeSpaceRule>,
    pub max_lobes: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NegativeSpaceRule {
    pub id: String,
    pub a: PartPattern,
    pub b: PartPattern,
    pub min_fraction: f32,
}

/// `weight = clamp(base + Σ terms[input] * input, 0, 1)`. Inputs: `growth`, `maturation`,
/// `elder`, `personality.<axis>`, `archetype.<id>` (1 when the creature follows that archetype),
/// `motif.<id>` (1 when it is the archetype's motif), `shape.<axis>`, `trait.<id>`, `adapt.<id>`.
/// An input the creature does not have reads 0.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImpressionMapping {
    pub base: f32,
    pub terms: BTreeMap<String, f32>,
    pub explanation: String,
}

/// Input names [`ImpressionMapping::terms`] may use, exact or as `<prefix>.<name>`.
pub const IMPRESSION_INPUTS: [&str; 3] = ["growth", "maturation", "elder"];
pub const IMPRESSION_INPUT_PREFIXES: [&str; 6] = ["personality", "archetype", "motif", "shape", "trait", "adapt"];

/// An editable convention mapping one impression to constraint deltas.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IntentRule {
    pub impression: Impression,
    pub effects: Vec<Effect>,
    pub explanation: String,
}

impl IntentRule {
    /// Rule id findings refer to: `intent.<impression>`.
    pub fn id(&self) -> String {
        format!("intent.{}", self.impression)
    }
}

/// One delta: `op` applied to the target with `amount_per_unit_impression × weight`.
/// `add`: `v + a·w`; `mul`: `v · (1 + a·w)`; `set`: `v + (a − v)·w` (moves toward `a`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Effect {
    pub target: TargetRef,
    pub op: Op,
    pub amount_per_unit_impression: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    Add,
    Mul,
    Set,
}

impl Op {
    pub fn apply(self, value: f32, amount: f32, weight: f32) -> f32 {
        match self {
            Op::Add => value + amount * weight,
            Op::Mul => value * (1.0 + amount * weight),
            Op::Set => value + (amount - value) * weight.clamp(0.0, 1.0),
        }
    }
}

/// Which parts and which of their values an effect changes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetRef {
    pub select: Selector,
    pub aspect: Aspect,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Selector {
    Class(RegionClass),
    Part(PartPattern),
}

impl Selector {
    pub fn selects(&self, id: &PartId, class: RegionClass) -> bool {
        match self {
            Selector::Class(c) => *c == class,
            Selector::Part(p) => p.matches(id),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Aspect {
    /// A module parameter by name.
    Param(String),
    Shape(ShapeAspect),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IdentityPolicy {
    /// Identity-guard tolerance as a fraction of each protected parameter's range span.
    pub tolerance: f32,
}

/// A profile that breaks a rule of the format.
#[derive(Clone, Debug, PartialEq)]
pub struct ProfileError {
    /// The rule or field at fault.
    pub subject: String,
    pub message: String,
}

impl fmt::Display for ProfileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "profile {}: {}", self.subject, self.message)
    }
}
impl std::error::Error for ProfileError {}

fn err(subject: impl Into<String>, message: impl Into<String>) -> ProfileError {
    ProfileError { subject: subject.into(), message: message.into() }
}

impl ArtProfile {
    pub fn from_json(text: &str) -> Result<LoadedProfile, Vec<ProfileError>> {
        let profile: ArtProfile = serde_json::from_str(text).map_err(|e| vec![err("json", e.to_string())])?;
        profile.load()
    }

    /// Check the profile and fix its content hash.
    pub fn load(self) -> Result<LoadedProfile, Vec<ProfileError>> {
        let errors = self.check();
        if !errors.is_empty() {
            return Err(errors);
        }
        let hash = content_hash(&self).map_err(|e| vec![err("hash", e.message)])?;
        Ok(LoadedProfile { profile: self, hash })
    }

    fn check(&self) -> Vec<ProfileError> {
        let mut out = Vec::new();
        if self.schema != ARTPROFILE_SCHEMA {
            out.push(err("schema", format!("is `{}`, expected `{ARTPROFILE_SCHEMA}`", self.schema)));
        }
        if self.id.is_empty() {
            out.push(err("id", "must not be empty"));
        }
        let mut ids = BTreeSet::new();
        let mut rule_id = |id: &str, out: &mut Vec<ProfileError>| {
            if id.is_empty() {
                out.push(err("rule", "has an empty id"));
            } else if !ids.insert(id.to_string()) {
                out.push(err(id, "rule id is used twice"));
            }
        };
        let band = |name: &str, b: Band, limits: Band, out: &mut Vec<ProfileError>| {
            if !b.is_valid() || !b.within(limits) {
                out.push(err(name, format!("band {b} must be ordered and inside {limits}")));
            }
        };
        let unit = |name: &str, v: f32, out: &mut Vec<ProfileError>| {
            if !v.is_finite() || !(0.0..=1.0).contains(&v) {
                out.push(err(name, format!("is {v}, expected a value in [0, 1]")));
            }
        };
        let mut levels = BTreeSet::new();
        for r in &self.curvature {
            rule_id(&r.id, &mut out);
            band(&format!("{} exponent", r.id), r.exponent, Band(0.5, 12.0), &mut out);
            band(&format!("{} plane", r.id), r.plane, Band(0.0, 1.0), &mut out);
            if !levels.insert((r.level, r.class)) {
                out.push(err(&r.id, "another curvature rule covers the same level and class"));
            }
        }
        rule_id(&self.angularity.id, &mut out);
        unit(&format!("{} threshold", self.angularity.id), self.angularity.threshold, &mut out);
        unit(&format!("{} max_share", self.angularity.id), self.angularity.max_share, &mut out);
        band("proportion_band", self.proportion_band, Band(0.05, 20.0), &mut out);
        let effects = |id: &str, effects: &[Effect], out: &mut Vec<ProfileError>| {
            for e in effects {
                if !e.amount_per_unit_impression.is_finite() {
                    out.push(err(id, "an effect amount is not finite"));
                }
            }
        };
        for r in &self.exaggeration {
            rule_id(&r.id, &mut out);
            effects(&r.id, &r.effects, &mut out);
        }
        rule_id(&self.detail.id, &mut out);
        for (c, v) in &self.detail.budgets {
            unit(&format!("{} budget for {c}", self.detail.id), *v, &mut out);
        }
        for f in &self.detail.focal {
            unit(&format!("{} focal weight of {}", self.detail.id, f.pattern), f.weight, &mut out);
        }
        rule_id(&self.materials.id, &mut out);
        for (t, b) in &self.materials.roughness {
            band(&format!("{} roughness of {t:?}", self.materials.id), *b, Band(0.0, 1.0), &mut out);
        }
        rule_id(&self.markings.id, &mut out);
        band(&format!("{} contrast", self.markings.id), self.markings.contrast, Band(0.0, 1.0), &mut out);
        rule_id(&self.asymmetry.id, &mut out);
        unit(&format!("{} max", self.asymmetry.id), self.asymmetry.max, &mut out);
        for r in &self.integration {
            rule_id(&r.id, &mut out);
            unit(&format!("{} min_sink", r.id), r.min_sink, &mut out);
            unit(&format!("{} min_fillet", r.id), r.min_fillet, &mut out);
        }
        rule_id(&self.silhouette.id, &mut out);
        for n in &self.silhouette.negative_spaces {
            rule_id(&n.id, &mut out);
            unit(&format!("{} min_fraction", n.id), n.min_fraction, &mut out);
        }
        for (imp, m) in &self.impressions {
            let subject = format!("impression mapping `{imp}`");
            if !m.base.is_finite() {
                out.push(err(&subject, "base is not finite"));
            }
            for (input, w) in &m.terms {
                let known = IMPRESSION_INPUTS.contains(&input.as_str())
                    || input.split_once('.').is_some_and(|(p, rest)| IMPRESSION_INPUT_PREFIXES.contains(&p) && !rest.is_empty());
                if !known {
                    out.push(err(
                        &subject,
                        format!("input `{input}` is not one of growth, maturation, elder or {}.<name>", IMPRESSION_INPUT_PREFIXES.join("|")),
                    ));
                }
                if !w.is_finite() {
                    out.push(err(&subject, format!("weight of `{input}` is not finite")));
                }
            }
        }
        let mut seen = BTreeSet::new();
        for r in &self.intent_rules {
            let id = r.id();
            if !seen.insert(r.impression.clone()) {
                out.push(err(&id, "two intent rules for one impression"));
            }
            rule_id(&id, &mut out);
            effects(&id, &r.effects, &mut out);
            if r.explanation.trim().is_empty() {
                out.push(err(&id, "an intent rule must explain itself"));
            }
        }
        unit("identity tolerance", self.identity.tolerance, &mut out);
        out
    }

    /// The curvature rule for a level and class: the class-specific rule, else the level's general one.
    pub fn curvature_for(&self, level: FormLevel, class: RegionClass) -> Option<&CurvatureRule> {
        self.curvature
            .iter()
            .find(|r| r.level == level && r.class == Some(class))
            .or_else(|| self.curvature.iter().find(|r| r.level == level && r.class.is_none()))
    }
}

/// A checked profile with its content hash. Only [`ArtProfile::load`] makes one.
#[derive(Clone, Debug, PartialEq)]
pub struct LoadedProfile {
    profile: ArtProfile,
    hash: ContentHash,
}

impl LoadedProfile {
    pub fn hash(&self) -> &ContentHash {
        &self.hash
    }
    pub fn reference(&self) -> ProfileRef {
        ProfileRef { id: self.profile.id.clone(), version: self.profile.version, hash: self.hash.clone() }
    }
    pub fn profile(&self) -> &ArtProfile {
        &self.profile
    }
}

impl Deref for LoadedProfile {
    type Target = ArtProfile;
    fn deref(&self) -> &ArtProfile {
        &self.profile
    }
}

impl Serialize for LoadedProfile {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.profile.serialize(s)
    }
}

/// Loaded profiles by id, for revisions that switch profile or re-resolve intent.
#[derive(Clone, Debug, Default)]
pub struct ProfileSet {
    profiles: BTreeMap<String, LoadedProfile>,
}

impl ProfileSet {
    pub fn new() -> ProfileSet {
        ProfileSet::default()
    }
    /// Add a profile, replacing one with the same id.
    pub fn insert(&mut self, profile: LoadedProfile) {
        self.profiles.insert(profile.id.clone(), profile);
    }
    pub fn get(&self, id: &str) -> Option<&LoadedProfile> {
        self.profiles.get(id)
    }
    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.profiles.keys().map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{storybook, STORYBOOK};

    #[test]
    fn storybook_loads_with_a_stable_hash_and_reference() {
        let p = storybook();
        assert_eq!(p.id, "storybook");
        let again = ArtProfile::from_json(STORYBOOK).unwrap();
        assert_eq!(p.hash(), again.hash());
        assert!(p.hash().as_str().starts_with("sha256:"));
        assert_eq!(p.reference().version, p.version);
        for imp in ["juvenile", "heavy", "athletic", "curious", "elegant", "playful"] {
            let rule = p.intent_rules.iter().find(|r| r.impression.as_str() == imp).unwrap_or_else(|| panic!("storybook has a {imp} rule"));
            assert!(!rule.explanation.is_empty() && !rule.effects.is_empty());
        }
    }

    #[test]
    fn curvature_lookup_prefers_the_class_specific_rule() {
        let p = storybook();
        let face = p.curvature_for(FormLevel::Tertiary, RegionClass::Face).unwrap();
        assert_eq!(face.class, Some(RegionClass::Face));
        let generic = p.curvature_for(FormLevel::Tertiary, RegionClass::Neck).unwrap();
        assert_eq!(generic.class, None);
    }

    #[test]
    fn malformed_profiles_are_rejected_naming_the_rule() {
        let mut v: serde_json::Value = serde_json::from_str(STORYBOOK).unwrap();
        v["curvature"][0]["exponent"] = serde_json::json!([3.0, 2.0]);
        v["intent_rules"][0]["explanation"] = serde_json::json!("");
        v["impressions"]["juvenile"]["terms"]["mood"] = serde_json::json!(1.0);
        let errors = ArtProfile::from_json(&v.to_string()).unwrap_err();
        let text: Vec<String> = errors.iter().map(ToString::to_string).collect();
        let first = v["curvature"][0]["id"].as_str().unwrap();
        assert!(text.iter().any(|t| t.contains(first) && t.contains("exponent")), "{text:?}");
        assert!(text.iter().any(|t| t.contains("must explain")), "{text:?}");
        assert!(text.iter().any(|t| t.contains("`mood`")), "{text:?}");

        let mut unknown = serde_json::from_str::<serde_json::Value>(STORYBOOK).unwrap();
        unknown["palette"] = serde_json::json!({});
        assert!(ArtProfile::from_json(&unknown.to_string()).is_err(), "unknown fields are rejected");
    }

    #[test]
    fn ops_move_values_in_the_documented_direction() {
        assert_eq!(Op::Add.apply(1.0, 0.5, 0.5), 1.25);
        assert_eq!(Op::Mul.apply(2.0, -0.25, 1.0), 1.5);
        assert_eq!(Op::Set.apply(3.0, 2.0, 0.5), 2.5);
        assert_eq!(Op::Set.apply(3.0, 2.0, 7.0), 2.0, "set never overshoots");
    }
}
