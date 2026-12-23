//! Structural and expression checks for species definitions, and genome checks.
//!
//! Each problem becomes an error [`Diagnostic`] whose code is `species.<what>` or
//! `genome.<what>`, with the offending id as its subject. Every expression must parse,
//! and every variable it reads must be in a namespace it may use.

use std::collections::{BTreeMap, BTreeSet};
use thrum_gen_core::expr::Expr;
use thrum_gen_core::species::{ArtDirection, TraitDef};
use thrum_gen_core::{parse_hex_color, Diagnostic, Fx, Genome, SpeciesDefinition, ART_SCHEMA, SPECIES_SCHEMA};

/// Namespaces that are always allowed in a full expression.
const FREE_PREFIXES: [&str; 8] = ["adapt.", "temp.", "cond.", "feature.", "stage.", "injury.", "social.", "skill."];
/// Bare scalars that are always allowed in a full expression.
const SCALARS: [&str; 5] = ["growth", "age", "elder", "nutrition", "stage_t"];
/// Marking programs a material may name (docs/organism.md, section 7).
const MARKING_PROGRAMS: [&str; 10] = ["dorsal_stripe", "saddle", "mask", "blaze", "socks", "tail_rings", "rosettes", "brindle", "points", "belly"];
/// Prefix of the genome traits that carry the shape language.
const SHAPE_PREFIX: &str = "shape.";
/// Response rules may name only events that add exposure.
const EVENTS: [&str; 2] = ["environment", "activity"];
/// Palette roles a region rule may name instead of a literal colour.
const COLOR_ROLES: [&str; 4] = ["base", "belly", "accent", "feature"];

/// The names one expression may read.
struct Scope<'a> {
    traits: &'a BTreeMap<String, TraitDef>,
    /// Phenotype parameters readable as `p.*`.
    params: &'a [String],
    /// Declared shape axes, readable as `shape.<axis>` and `trait.shape.<axis>`.
    axes: &'a [String],
    /// Trait constraints and response sensitivities may read only `trait.*`.
    trait_only: bool,
    /// `art.<group>.<field>` is resolved by the runtime, which wraps the environment.
    art: bool,
    /// `personality.<axis>` exists only after personality is expressed.
    personality: bool,
}

impl<'a> Scope<'a> {
    /// Scope for an expression that may read every phenotype parameter in `params`.
    fn full(sp: &'a SpeciesDefinition, params: &'a [String]) -> Self {
        Scope { traits: &sp.traits, params, axes: axes_of(sp), trait_only: false, art: false, personality: false }
    }

    /// Scope for expressions the runtime evaluates with art direction and personality available.
    fn styled(sp: &'a SpeciesDefinition, params: &'a [String]) -> Self {
        Scope { art: true, personality: true, ..Scope::full(sp, params) }
    }

    /// Scope for constraints and sensitivities: `trait.<id>` of declared traits only.
    fn only_traits(sp: &'a SpeciesDefinition) -> Self {
        Scope { trait_only: true, ..Scope::full(sp, &[]) }
    }

    fn has_axis(&self, axis: &str) -> bool {
        self.axes.iter().any(|a| a == axis)
    }

    fn knows(&self, name: &str) -> bool {
        if let Some(id) = name.strip_prefix("trait.") {
            return match id.strip_prefix(SHAPE_PREFIX) {
                Some(axis) => !self.trait_only && self.has_axis(axis),
                None => self.traits.contains_key(id),
            };
        }
        if self.trait_only {
            return false;
        }
        if let Some(axis) = name.strip_prefix(SHAPE_PREFIX) {
            return self.has_axis(axis);
        }
        if let Some(id) = name.strip_prefix("p.") {
            return self.params.iter().any(|p| p.as_str() == id);
        }
        if self.art && name.strip_prefix("art.").is_some_and(|rest| !rest.is_empty()) {
            return true;
        }
        if self.personality && name.strip_prefix("personality.").is_some_and(|rest| !rest.is_empty()) {
            return true;
        }
        FREE_PREFIXES.iter().any(|prefix| name.starts_with(*prefix)) || SCALARS.contains(&name)
    }
}

fn axes_of(sp: &SpeciesDefinition) -> &[String] {
    sp.shape_language.as_ref().map_or(&[], |l| l.axes.as_slice())
}

fn push(d: &mut Vec<Diagnostic>, code: &str, subject: &str, message: impl Into<String>) {
    d.push(Diagnostic::error(code, message).subject(subject));
}

fn param_ids(sp: &SpeciesDefinition) -> Vec<String> {
    sp.phenotype.iter().map(|p| p.id.clone()).collect()
}

/// Parse `src` and report unknown variables. `subject` names the owning item.
fn check_expr(d: &mut Vec<Diagnostic>, src: &str, subject: &str, scope: &Scope) {
    check_expr_hint(d, src, subject, scope, None);
}

/// Like [`check_expr`], attaching `hint` to every unknown-variable diagnostic.
fn check_expr_hint(d: &mut Vec<Diagnostic>, src: &str, subject: &str, scope: &Scope, hint: Option<&str>) {
    match Expr::parse(src) {
        Err(e) => push(d, "species.expression", subject, format!("`{src}` does not parse: {}", e.message)),
        Ok(expr) => {
            for name in expr.variables() {
                if !scope.knows(&name) {
                    let mut diag = Diagnostic::error("species.unknown_variable", format!("`{subject}` reads unknown variable `{name}`")).subject(&name);
                    if let Some(h) = hint {
                        diag = diag.hint(h);
                    }
                    d.push(diag);
                }
            }
        }
    }
}

/// Structural and expression checks on a species definition.
///
/// Returns an empty list when the species is valid. Warnings are never produced.
pub fn validate_species(sp: &SpeciesDefinition) -> Vec<Diagnostic> {
    let mut d = Vec::new();
    check_header(sp, &mut d);
    check_traits(sp, &mut d);
    check_life_and_growth(sp, &mut d);
    check_responses(sp, &mut d);
    check_features(sp, &mut d);
    check_phenotype(sp, &mut d);
    check_body_plan(sp, &mut d);
    check_material(sp, &mut d);
    check_animation(sp, &mut d);
    check_shape_language(sp, &mut d);
    check_personality(sp, &mut d);
    d
}

fn check_header(sp: &SpeciesDefinition, d: &mut Vec<Diagnostic>) {
    if sp.schema != SPECIES_SCHEMA {
        let msg = format!("schema must be `{SPECIES_SCHEMA}`, found `{}`", sp.schema);
        push(d, "species.schema", &sp.id, msg);
    }
    if sp.id.trim().is_empty() {
        push(d, "species.id", "id", "species id is empty");
    }
    if sp.name.trim().is_empty() {
        push(d, "species.name", "name", "species name is empty");
    }
    // The family is a label: no stage of the pipeline reads it. The body plan is the structures.
    if sp.family.trim().is_empty() {
        push(d, "species.family", "family", "species family is empty");
    }
    if sp.traits.is_empty() {
        push(d, "species.no_traits", "traits", "a species needs at least one trait");
    }
}

fn check_traits(sp: &SpeciesDefinition, d: &mut Vec<Diagnostic>) {
    for (id, t) in &sp.traits {
        if t.min > t.max {
            push(d, "species.trait_range", id, format!("trait `{id}` has min above max"));
        }
        if t.heritability < Fx::ZERO || t.heritability > Fx::ONE {
            push(d, "species.heritability", id, format!("trait `{id}` heritability must be in 0..=1"));
        }
    }
    for c in &sp.correlations {
        for end in [&c.from, &c.to] {
            if !sp.traits.contains_key(end) {
                push(d, "species.correlation_trait", end, format!("correlation names unknown trait `{end}`"));
            }
        }
        if c.strength < -Fx::ONE || c.strength > Fx::ONE {
            push(d, "species.correlation_strength", &c.to, format!("correlation `{}` -> `{}` strength must be in -1..=1", c.from, c.to));
        }
    }
    let only_traits = Scope::only_traits(sp);
    for tc in &sp.trait_constraints {
        if !sp.traits.contains_key(&tc.trait_id) {
            push(d, "species.constraint_trait", &tc.trait_id, format!("constraint names unknown trait `{}`", tc.trait_id));
        }
        for src in [&tc.min, &tc.max].into_iter().flatten() {
            check_expr(d, src, &tc.trait_id, &only_traits);
        }
    }
}

fn check_life_and_growth(sp: &SpeciesDefinition, d: &mut Vec<Diagnostic>) {
    match sp.life_stages.first() {
        None => push(d, "species.life_stages", "life_stages", "at least one life stage is required"),
        Some(first) if first.from_tick != 0 => push(d, "species.life_stages", &first.id, "the first life stage must start at tick 0"),
        Some(_) => {}
    }
    for w in sp.life_stages.windows(2) {
        if w[1].from_tick <= w[0].from_tick {
            push(d, "species.life_stages", &w[1].id, "life stages must be strictly increasing by from_tick");
        }
    }
    let mut seen = BTreeSet::new();
    for s in &sp.life_stages {
        if !seen.insert(s.id.as_str()) {
            push(d, "species.life_stages", &s.id, format!("duplicate life stage `{}`", s.id));
        }
    }
    if sp.growth.maturity_tick == 0 {
        push(d, "species.growth", "growth.maturity_tick", "maturity_tick must be greater than 0");
    }
    if sp.growth.elder_span == 0 {
        push(d, "species.growth", "growth.elder_span", "elder_span must be greater than 0");
    }
}

fn check_responses(sp: &SpeciesDefinition, d: &mut Vec<Diagnostic>) {
    let only_traits = Scope::only_traits(sp);
    let mut seen = BTreeSet::new();
    for r in &sp.responses {
        if !seen.insert(r.id.as_str()) {
            push(d, "species.response_id", &r.id, format!("duplicate response rule `{}`", r.id));
        }
        if !EVENTS.contains(&r.event.as_str()) {
            push(d, "species.response_event", &r.id, format!("unknown event `{}`", r.event));
        }
        if r.rate < Fx::ZERO {
            push(d, "species.response_rate", &r.id, format!("response `{}` rate must be >= 0", r.id));
        }
        if r.decay < Fx::ZERO || r.decay > Fx::ONE {
            push(d, "species.response_decay", &r.id, format!("response `{}` decay must be in 0..=1", r.id));
        }
        if r.saturation <= Fx::ZERO {
            push(d, "species.response_saturation", &r.id, format!("response `{}` saturation must be > 0", r.id));
        }
        if let Some(s) = &r.sensitivity {
            check_expr(d, s, &r.id, &only_traits);
        }
    }
}

fn check_features(sp: &SpeciesDefinition, d: &mut Vec<Diagnostic>) {
    let stages: BTreeSet<&str> = sp.life_stages.iter().map(|s| s.id.as_str()).collect();
    // Feature conditions are evaluated during the tick, before any phenotype exists: no `p.*`.
    let scope = Scope::full(sp, &[]);
    let mut seen = BTreeSet::new();
    for f in &sp.features {
        if !seen.insert(f.id.as_str()) {
            push(d, "species.feature_id", &f.id, format!("duplicate feature `{}`", f.id));
        }
        if let Some(s) = &f.min_stage {
            if !stages.contains(s.as_str()) {
                push(d, "species.feature_stage", &f.id, format!("feature `{}` names unknown stage `{s}`", f.id));
            }
        }
        if let Some(c) = &f.condition {
            check_expr_hint(
                d,
                c,
                &f.id,
                &scope,
                Some("feature conditions may use trait.*, shape.*, adapt.*, cond.*, social.*, skill.*, growth, age, elder, stage_t, nutrition"),
            );
        }
        if f.milestone {
            if f.rare {
                push(d, "species.milestone", &f.id, format!("milestone `{}` must activate automatically, so it cannot be rare", f.id));
            }
            if f.min_stage.is_none() && f.condition.is_none() {
                let msg = format!("milestone `{}` needs a min_stage or a condition, otherwise it activates on the first tick", f.id);
                push(d, "species.milestone", &f.id, msg);
            }
        }
    }
}

/// Phenotype parameters are evaluated in order; each may read only the parameters before it.
fn check_phenotype(sp: &SpeciesDefinition, d: &mut Vec<Diagnostic>) {
    let ids = param_ids(sp);
    let mut seen = BTreeSet::new();
    for (i, p) in sp.phenotype.iter().enumerate() {
        if !seen.insert(p.id.as_str()) {
            push(d, "species.phenotype_id", &p.id, format!("duplicate phenotype parameter `{}`", p.id));
        }
        if p.min > p.max {
            push(d, "species.phenotype_range", &p.id, format!("phenotype `{}` has min above max", p.id));
        }
        let scope = Scope { art: true, ..Scope::full(sp, &ids[..i]) };
        check_expr(d, &p.expr, &p.id, &scope);
    }
}

/// Body plan, integrity constraints and topology transitions share one parameter set.
fn check_body_plan(sp: &SpeciesDefinition, d: &mut Vec<Diagnostic>) {
    let params = param_ids(sp);
    let scope = Scope { art: true, ..Scope::full(sp, &params) };
    let features: BTreeSet<&str> = sp.features.iter().map(|f| f.id.as_str()).collect();
    let structures = &sp.body_plan.structures;

    let roots = structures.iter().filter(|s| s.parent.is_none()).count();
    if roots != 1 || structures.first().is_none_or(|s| s.parent.is_some()) {
        let msg = "exactly one structure without a parent is required, and it must come first";
        push(d, "species.structure_root", "body_plan", msg);
    }
    let mut declared: BTreeSet<&str> = BTreeSet::new();
    for s in structures {
        if let Some(p) = &s.parent {
            if !declared.contains(p.as_str()) {
                push(d, "species.structure_parent", &s.id, format!("parent `{p}` of `{}` must be declared earlier", s.id));
            }
        }
        if let Some(f) = &s.requires_feature {
            if !features.contains(f.as_str()) {
                push(d, "species.unknown_feature", &s.id, format!("`{}` requires unknown feature `{f}`", s.id));
            }
        }
        if !declared.insert(s.id.as_str()) {
            push(d, "species.structure_id", &s.id, format!("duplicate structure `{}`", s.id));
        }
        for (key, expr) in &s.params {
            check_expr(d, expr, &format!("{}.{key}", s.id), &scope);
        }
    }
    for t in &sp.topology_transitions {
        if !declared.contains(t.structure.as_str()) {
            push(d, "species.topology_structure", &t.structure, format!("transition names unknown structure `{}`", t.structure));
        }
    }
    for c in &sp.integrity {
        check_expr(d, &c.expr, &c.id, &scope);
    }
}

fn check_material(sp: &SpeciesDefinition, d: &mut Vec<Diagnostic>) {
    let m = &sp.material;
    if m.palettes.is_empty() {
        push(d, "species.palette", "material.palettes", "at least one palette is required");
    }
    for p in &m.palettes {
        if p.weight <= Fx::ZERO {
            push(d, "species.palette_weight", &p.id, format!("palette `{}` weight must be > 0", p.id));
        }
        for range in [&p.base, &p.belly, &p.accent, &p.feature, &p.eye] {
            for c in [&range.from, &range.to] {
                if parse_hex_color(c).is_err() {
                    push(d, "species.color", c, format!("`{c}` is not a #rrggbb colour"));
                }
            }
        }
    }
    for r in &m.regions {
        let is_role = COLOR_ROLES.contains(&r.color.as_str());
        if !is_role && parse_hex_color(&r.color).is_err() {
            let msg = format!("region colour `{}` is neither a palette role nor #rrggbb", r.color);
            push(d, "species.color", &r.color, msg);
        }
    }
    let params = param_ids(sp);
    let scope = Scope::styled(sp, &params);
    for (name, expr) in [("coat", &m.coat), ("greying", &m.greying), ("sheen", &m.sheen)] {
        if let Some(e) = expr {
            check_expr(d, e, &format!("material.{name}"), &scope);
        }
    }
    let declared: BTreeSet<&str> = m.markings.iter().map(|k| k.program.as_str()).collect();
    for k in &m.markings {
        let subject = format!("material.markings.{}", k.program);
        if !MARKING_PROGRAMS.contains(&k.program.as_str()) {
            let msg = format!("`{}` is not a marking program (known: {})", k.program, MARKING_PROGRAMS.join(", "));
            push(d, "species.marking_program", &k.program, msg);
        }
        check_expr(d, &k.chance, &format!("{subject}.chance"), &scope);
        check_expr(d, &k.strength, &format!("{subject}.strength"), &scope);
        if !k.color.is_empty() && !COLOR_ROLES.contains(&k.color.as_str()) && parse_hex_color(&k.color).is_err() {
            let msg = format!("marking colour `{}` is neither a palette role nor #rrggbb", k.color);
            push(d, "species.color", &k.color, msg);
        }
        for other in &k.excludes {
            if !declared.contains(other.as_str()) {
                let msg = format!("marking `{}` excludes `{other}`, which is not a declared program", k.program);
                push(d, "species.marking_exclude", other, msg);
            }
        }
    }
}

fn check_animation(sp: &SpeciesDefinition, d: &mut Vec<Diagnostic>) {
    let loco = sp.animation.locomotion.as_str();
    // The gait plan follows from the body plan: the number of weight-bearing limb structures
    // (kind `limb`, role `locomotion.*`; a pair and a single unpaired limb each count once), the
    // shared rule of `thrum_gen_core::body_plan`.
    let structures = thrum_gen_core::body_plan::weight_bearing_structures(sp);
    let expected = thrum_gen_core::body_plan::locomotion_plan(structures);
    if !thrum_gen_core::body_plan::LOCOMOTION_PLANS.contains(&loco) {
        let msg = format!("locomotion must be one of {}, found `{loco}`", thrum_gen_core::body_plan::LOCOMOTION_PLANS.map(|p| format!("`{p}`")).join(", "));
        push(d, "species.locomotion", "animation.locomotion", msg);
    } else if expected != loco {
        let msg = format!(
            "locomotion `{loco}` does not match the body plan: it has {structures} weight-bearing limb structure(s) (a pair counts once), which is `{expected}`"
        );
        push(d, "species.locomotion", "animation.locomotion", msg);
    }
    // Three or more weight-bearing structures stand, idle, rest, look and express, but no gait is
    // implemented for them: locomotion capabilities are refused here rather than faked later.
    if expected == "multiped" {
        for cap in sp.animation.capabilities.iter().filter(|c| matches!(c.as_str(), "walk" | "trot" | "run" | "turn" | "sit" | "stance")) {
            let msg = format!(
                "capability `{cap}` is not available: no gait is implemented for {structures} weight-bearing limb structures (a `multiped` idles, rests, looks and expresses)"
            );
            push(d, "species.capability", "animation.capabilities", msg);
        }
    }
    let params = param_ids(sp);
    let scope = Scope::styled(sp, &params);
    for (key, expr) in &sp.animation.params {
        check_expr(d, expr, &format!("animation.{key}"), &scope);
    }
}

/// The shape vocabulary: unique axes and families, positive weights, values and jitter in range.
fn check_shape_language(sp: &SpeciesDefinition, d: &mut Vec<Diagnostic>) {
    for id in sp.traits.keys().filter(|id| id.starts_with(SHAPE_PREFIX)) {
        let msg = format!("trait `{id}` uses the reserved `shape.` prefix, which belongs to the shape language");
        push(d, "species.shape_axis", id, msg);
    }
    let Some(lang) = &sp.shape_language else { return };
    if lang.axes.is_empty() {
        push(d, "species.shape_axis", "shape_language.axes", "a shape language needs at least one axis");
    }
    let mut axes = BTreeSet::new();
    for axis in &lang.axes {
        let plain = !axis.is_empty() && axis.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !plain {
            let msg = format!("axis `{axis}` must be non-empty and use only letters, digits and `_`");
            push(d, "species.shape_axis", axis, msg);
        }
        if !axes.insert(axis.as_str()) {
            push(d, "species.shape_axis", axis, format!("duplicate shape axis `{axis}`"));
        }
    }
    if lang.families.is_empty() {
        push(d, "species.shape_family", "shape_language.families", "a shape language needs at least one family");
    }
    if lang.jitter < Fx::ZERO || lang.jitter > Fx::HALF {
        push(d, "species.shape_jitter", "shape_language.jitter", format!("jitter is {}, outside 0..=0.5", lang.jitter));
    }
    let mut seen = BTreeSet::new();
    for f in &lang.families {
        if f.id.is_empty() || !seen.insert(f.id.as_str()) {
            push(d, "species.shape_family", &f.id, format!("shape family id `{}` is empty or duplicated", f.id));
        }
        if f.weight <= Fx::ZERO {
            push(d, "species.shape_weight", &f.id, format!("shape family `{}` weight must be > 0", f.id));
        }
        for (axis, v) in &f.values {
            if !axes.contains(axis.as_str()) {
                push(d, "species.shape_value", axis, format!("family `{}` sets undeclared axis `{axis}`", f.id));
            } else if *v < Fx::ZERO || *v > Fx::ONE {
                push(d, "species.shape_value", axis, format!("family `{}` axis `{axis}` = {v} is outside 0..=1", f.id));
            }
        }
    }
}

/// Personality axes are expressions over the creature's state; they never read art or other axes.
fn check_personality(sp: &SpeciesDefinition, d: &mut Vec<Diagnostic>) {
    let params = param_ids(sp);
    let scope = Scope::full(sp, &params);
    for (axis, expr) in &sp.personality {
        let subject = format!("personality.{axis}");
        if axis.trim().is_empty() {
            push(d, "species.personality", "personality", "a personality axis has an empty name");
        }
        check_expr(d, expr, &subject, &scope);
    }
}

/// Checks an art direction document: schema string, non-empty ids and names, representable values.
///
/// Returns an empty list when the document is valid.
pub fn validate_art(art: &ArtDirection) -> Vec<Diagnostic> {
    let mut d = Vec::new();
    if art.schema != ART_SCHEMA {
        push(&mut d, "art.schema", &art.id, format!("schema must be `{ART_SCHEMA}`, found `{}`", art.schema));
    }
    if art.id.trim().is_empty() {
        push(&mut d, "art.id", "id", "art direction id is empty");
    }
    for (group, fields) in &art.values {
        if group.is_empty() {
            push(&mut d, "art.key", "values", "an art group has an empty name");
        }
        for (field, v) in fields {
            let key = format!("{group}.{field}");
            if field.is_empty() {
                push(&mut d, "art.key", &key, format!("group `{group}` has a field with an empty name"));
            }
            if *v == Fx::MAX || *v == Fx::MIN {
                push(&mut d, "art.value", &key, format!("`{key}` is not a finite value (it saturated the fixed-point range)"));
            }
        }
    }
    d
}

/// Checks a genome against its species: every trait present, none unknown, all in range, and the
/// shape traits and families present when the species declares a shape language.
///
/// Returns an empty list when the genome is valid.
pub fn validate_genome(species: &SpeciesDefinition, genome: &Genome) -> Vec<Diagnostic> {
    let mut d = Vec::new();
    for (id, t) in &species.traits {
        match genome.traits.get(id) {
            None => push(&mut d, "genome.missing_trait", id, format!("genome has no value for trait `{id}`")),
            Some(v) if *v < t.min || *v > t.max => {
                let msg = format!("trait `{id}` = {v} is outside [{}, {}]", t.min, t.max);
                push(&mut d, "genome.out_of_range", id, msg);
            }
            Some(_) => {}
        }
    }
    let axes = axes_of(species);
    for axis in axes {
        let id = format!("{SHAPE_PREFIX}{axis}");
        match genome.traits.get(&id) {
            None => push(&mut d, "genome.missing_trait", &id, format!("genome has no value for shape trait `{id}`")),
            Some(v) if *v < Fx::ZERO || *v > Fx::ONE => {
                push(&mut d, "genome.out_of_range", &id, format!("shape trait `{id}` = {v} is outside [0, 1]"));
            }
            Some(_) => {}
        }
    }
    for id in genome.traits.keys() {
        let shape_axis = id.strip_prefix(SHAPE_PREFIX).is_some_and(|axis| axes.iter().any(|a| a == axis));
        if !species.traits.contains_key(id) && !shape_axis {
            push(&mut d, "genome.unknown_trait", id, format!("genome carries unknown trait `{id}`"));
        }
    }
    match &species.shape_language {
        Some(lang) => {
            let known = |f: &String| lang.families.iter().any(|x| &x.id == f);
            if genome.shape_families.len() != 2 || !genome.shape_families.iter().all(known) {
                let msg = format!("genome must name a primary and a secondary shape family of the species, found {:?}", genome.shape_families);
                push(&mut d, "genome.shape_family", "shape_families", msg);
            }
        }
        None if !genome.shape_families.is_empty() => {
            push(&mut d, "genome.shape_family", "shape_families", "species declares no shape language, so the genome must carry no families");
        }
        None => {}
    }
    d
}
