//! Test helper: evaluates a species phenotype directly (no genetics or
//! development crates) and exposes the expression environment.

#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use thrum_gen_anatomy::compile_anatomy;
use thrum_gen_core::expr::eval_str;
use thrum_gen_core::{fx, AnatomyGraph, ArtDirection, DevelopmentState, FeatureActivation, Fx, Phenotype, Result, SpeciesDefinition};

pub fn quadruped() -> SpeciesDefinition {
    serde_json::from_str(include_str!("../../../../assets/gen/species/quadruped.json")).expect("quadruped species parses")
}

/// Shape axes of an individual whose archetype really carries horns in the species file, for
/// tests that need horns: empty (the compiler's default individual) when no archetype of the
/// species is hornless, else the first shape family whose archetype has a horn design. The
/// quadruped's default individual is soft, which has none; its keen family has swept horns.
pub fn horned_shape(sp: &SpeciesDefinition) -> BTreeMap<String, f64> {
    if !sp.archetypes.iter().any(|a| hornless(sp, &a.id)) {
        return BTreeMap::new();
    }
    families(sp).into_iter().find(|(id, _)| !hornless(sp, id)).map(|(_, shape)| shape).expect("a horned archetype")
}

/// Whether the archetype `id` of the species leaves horns out (horn design `none`).
pub fn hornless(sp: &SpeciesDefinition, id: &str) -> bool {
    sp.archetypes.iter().any(|a| a.id == id && a.designs.get("horn").map(String::as_str) == Some("none"))
}

pub fn biped() -> SpeciesDefinition {
    serde_json::from_str(include_str!("../../../../assets/gen/species/biped.json")).expect("biped species parses")
}

/// The built-in art direction (`storybook`).
pub fn storybook() -> ArtDirection {
    serde_json::from_str(include_str!("../../../../assets/gen/art/default.json")).expect("art direction parses")
}

/// An art direction with no values: every field takes its neutral default.
pub fn neutral_art() -> ArtDirection {
    ArtDirection {
        schema: thrum_gen_core::ART_SCHEMA.to_string(),
        id: "neutral".to_string(),
        name: "Neutral".to_string(),
        description: String::new(),
        values: BTreeMap::new(),
    }
}

/// Expression environment for one creature.
pub struct Env {
    traits: BTreeMap<String, Fx>,
    adapt: BTreeMap<String, Fx>,
    shape: BTreeMap<String, Fx>,
    growth: Fx,
    /// Active features: the milestones implied by `growth` plus the ones asked for.
    pub features: BTreeSet<String>,
    pub phenotype: Phenotype,
}

impl Env {
    pub fn lookup(&self, name: &str) -> Option<Fx> {
        if let Some(axis) = name.strip_prefix("trait.shape.").or_else(|| name.strip_prefix("shape.")) {
            return self.shape.get(axis).copied();
        }
        if let Some(t) = name.strip_prefix("trait.") {
            return self.traits.get(t).copied();
        }
        if let Some(p) = name.strip_prefix("p.") {
            return self.phenotype.get(p).copied();
        }
        if let Some(a) = name.strip_prefix("adapt.") {
            return Some(self.adapt.get(a).copied().unwrap_or(Fx::ZERO));
        }
        if let Some(f) = name.strip_prefix("feature.") {
            return Some(if self.features.contains(f) { Fx::ONE } else { Fx::ZERO });
        }
        if ["cond.", "temp.", "injury.", "stage.", "social.", "skill."].iter().any(|p| name.starts_with(p)) {
            return Some(Fx::ZERO);
        }
        match name {
            "growth" | "age" => Some(self.growth),
            "elder" => Some(Fx::ZERO),
            "nutrition" => Some(Fx::ONE),
            _ => None,
        }
    }

    /// The development state matching this environment's features.
    pub fn state(&self) -> DevelopmentState {
        let mut s = DevelopmentState::default();
        for f in &self.features {
            s.features.insert(f.clone(), FeatureActivation { tick: 0, event_id: format!("ev-{f}") });
        }
        s
    }
}

/// Everything that describes one test creature.
#[derive(Clone, Debug, Default)]
pub struct Spec {
    pub traits: BTreeMap<String, f64>,
    pub growth: f64,
    pub adapt: Vec<(String, f64)>,
    pub features: Vec<String>,
    pub shape: BTreeMap<String, f64>,
}

impl Spec {
    pub fn adult() -> Spec {
        Spec { growth: 1.0, ..Spec::default() }
    }
    pub fn growth(mut self, g: f64) -> Spec {
        self.growth = g;
        self
    }
    pub fn t(mut self, k: &str, v: f64) -> Spec {
        self.traits.insert(k.to_string(), v);
        self
    }
    pub fn a(mut self, k: &str, v: f64) -> Spec {
        self.adapt.push((k.to_string(), v));
        self
    }
    pub fn f(mut self, k: &str) -> Spec {
        self.features.push(k.to_string());
        self
    }
    pub fn shape(mut self, values: &BTreeMap<String, f64>) -> Spec {
        self.shape = values.clone();
        self
    }
}

/// Traits default to the middle of their range, adaptations to 0, shape axes are
/// left to the compiler's default unless given. Milestones follow growth. The
/// phenotype is evaluated in declaration order with clamping.
pub fn make_env(sp: &SpeciesDefinition, spec: &Spec) -> Env {
    let mut t: BTreeMap<String, Fx> = sp.traits.iter().map(|(k, d)| (k.clone(), Fx::lerp(d.min, d.max, Fx::HALF))).collect();
    for (k, v) in &spec.traits {
        assert!(t.contains_key(k), "unknown trait `{k}`");
        t.insert(k.clone(), fx(*v));
    }
    let mut features: BTreeSet<String> = spec.features.iter().cloned().collect();
    for (id, from) in [("weaning", 0.15), ("puberty", 0.6), ("maturity", 0.95)] {
        if spec.growth >= from && sp.features.iter().any(|f| f.id == id) {
            features.insert(id.to_string());
        }
    }
    let mut e = Env {
        traits: t,
        adapt: spec.adapt.iter().map(|(k, v)| (k.clone(), fx(*v))).collect(),
        shape: spec.shape.iter().map(|(k, v)| (k.clone(), fx(*v))).collect(),
        growth: fx(spec.growth),
        features,
        phenotype: Phenotype::new(),
    };
    for p in &sp.phenotype {
        let v = eval_str(&p.expr, &|n| e.lookup(n)).unwrap_or_else(|err| panic!("phenotype `{}`: {err}", p.id));
        e.phenotype.insert(p.id.clone(), v.clamp(p.min, p.max));
    }
    e
}

/// Compatibility helper: traits as given, `growth`, adaptations, no extra features.
pub fn env_with(sp: &SpeciesDefinition, traits: &BTreeMap<String, f64>, growth: f64, adapt: &[(&str, f64)]) -> Env {
    let spec = Spec { traits: traits.clone(), growth, adapt: adapt.iter().map(|(k, v)| (k.to_string(), *v)).collect(), ..Spec::default() };
    make_env(sp, &spec)
}

pub fn env(sp: &SpeciesDefinition, traits: &[(&str, f64)], growth: f64, adapt: &[(&str, f64)]) -> Env {
    let map = traits.iter().map(|(k, v)| (k.to_string(), *v)).collect();
    env_with(sp, &map, growth, adapt)
}

/// Apply the species' trait constraints in order, as genetics does.
pub fn constrain(sp: &SpeciesDefinition, traits: &mut BTreeMap<String, f64>) {
    for c in &sp.trait_constraints {
        let lookup = |n: &str| n.strip_prefix("trait.").and_then(|k| traits.get(k)).map(|v| fx(*v));
        let lo = c.min.as_deref().map(|e| eval_str(e, &lookup).expect("constraint evaluates").to_f64());
        let hi = c.max.as_deref().map(|e| eval_str(e, &lookup).expect("constraint evaluates").to_f64());
        if let Some(v) = traits.get_mut(&c.trait_id) {
            if let Some(lo) = lo {
                *v = v.max(lo);
            }
            if let Some(hi) = hi {
                *v = v.min(hi);
            }
        }
    }
}

/// Trait corner cases over each trait's own range: all minimum, all maximum,
/// alternating, and the inverse alternation (in trait-id order), each passed
/// through the species' trait constraints.
pub fn corners(sp: &SpeciesDefinition) -> Vec<BTreeMap<String, f64>> {
    let pick = |f: &dyn Fn(usize) -> f64| {
        let mut m = sp
            .traits
            .iter()
            .enumerate()
            .map(|(i, (k, d))| {
                let (lo, hi) = (d.min.to_f64(), d.max.to_f64());
                (k.clone(), lo + (hi - lo) * f(i))
            })
            .collect::<BTreeMap<_, _>>();
        constrain(sp, &mut m);
        m
    };
    vec![pick(&|_| 0.0), pick(&|_| 1.0), pick(&|i| (i % 2) as f64), pick(&|i| ((i + 1) % 2) as f64)]
}

/// Shape-language values of every family of the species.
pub fn families(sp: &SpeciesDefinition) -> Vec<(String, BTreeMap<String, f64>)> {
    let lang = sp.shape_language.as_ref().expect("species declares a shape language");
    lang.families.iter().map(|f| (f.id.clone(), lang.axes.iter().map(|a| (a.clone(), f.values.get(a).map_or(0.5, |v| v.to_f64()))).collect())).collect()
}

pub fn compile_art(sp: &SpeciesDefinition, e: &Env, state: &DevelopmentState, art: &ArtDirection) -> Result<AnatomyGraph> {
    compile_anatomy(sp, &e.phenotype, &|n| e.lookup(n), state, art)
}

/// Compile with the built-in storybook art direction.
pub fn compile(sp: &SpeciesDefinition, e: &Env, state: &DevelopmentState) -> Result<AnatomyGraph> {
    compile_art(sp, e, state, &storybook())
}

/// Compile a creature described by `spec`, with the state its features imply.
pub fn build(sp: &SpeciesDefinition, spec: &Spec) -> AnatomyGraph {
    let e = make_env(sp, spec);
    compile(sp, &e, &e.state()).unwrap_or_else(|err| panic!("{} {spec:?}: {err} {:?}", sp.id, err.diagnostics))
}

pub fn state_with(features: &[&str]) -> DevelopmentState {
    let mut s = DevelopmentState::default();
    for f in features {
        s.features.insert(f.to_string(), FeatureActivation { tick: 0, event_id: format!("ev-{f}") });
    }
    s
}

/// Default traits, adult, no structural features.
pub fn adult(sp: &SpeciesDefinition) -> AnatomyGraph {
    compile(sp, &env(sp, &[], 1.0, &[]), &DevelopmentState::default()).unwrap_or_else(|e| panic!("{}: {e} {:?}", sp.id, e.diagnostics))
}

/// Compile must fail with `anatomy.invalid` carrying a diagnostic `code` that names `subject`.
pub fn expect_diagnostic(sp: &SpeciesDefinition, state: &DevelopmentState, code: &str, subject: &str) {
    let err = compile(sp, &env(sp, &[], 1.0, &[]), state).expect_err("compile must fail");
    assert_eq!(err.code, "anatomy.invalid", "{err}");
    assert!(
        err.diagnostics.iter().any(|d| d.code == code && d.subjects.iter().any(|s| s == subject)),
        "expected {code} naming {subject}, got {:?}",
        err.diagnostics
    );
}
