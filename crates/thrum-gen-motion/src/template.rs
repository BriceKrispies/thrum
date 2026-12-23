//! Templates (`ontogen.motion-template/1`, docs/motion-ir.md section 13): a performance whose
//! numbers may be parameter references and whose scene targets may be slots.

use crate::canonical::{canonical_value, from_value};
use crate::ir::Performance;
use crate::revise::rejection;
use crate::scene::Target;
use crate::validate::validate;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Number, Value};
use std::collections::{BTreeMap, BTreeSet};
use thrum_gen_core::{has_errors, OntogenError, Result};

pub const TEMPLATE_SCHEMA: &str = "ontogen.motion-template/1";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MotionTemplate {
    pub schema: String,
    pub id: String,
    pub params: BTreeMap<String, ParamDecl>,
    pub slots: Vec<TargetSlot>,
    /// The JSON of a `Performance`, with parameter references.
    pub performance: Value,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParamDecl {
    pub default: f32,
    pub min: f32,
    pub max: f32,
    pub doc: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetSlot {
    pub name: String,
    pub doc: String,
}

fn param_error(message: impl Into<String>) -> OntogenError {
    OntogenError::new("motion.param", message)
}

fn is_reference(m: &Map<String, Value>) -> bool {
    m.contains_key("$") && m.keys().all(|k| matches!(k.as_str(), "$" | "scale" | "offset"))
}

fn substitute(v: &mut Value, values: &BTreeMap<String, f32>) -> Result<()> {
    match v {
        Value::Object(m) if is_reference(m) => {
            let name = m.get("$").and_then(Value::as_str).ok_or_else(|| param_error("a parameter reference names no parameter"))?;
            let value = *values.get(name).ok_or_else(|| param_error(format!("reference to undeclared parameter `{name}`")).subject(name))?;
            let number = |key: &str, default: f32| -> Result<f32> {
                match m.get(key) {
                    None => Ok(default),
                    Some(n) => {
                        n.as_f64().map(|f| f as f32).ok_or_else(|| param_error(format!("`{key}` of the reference to `{name}` is not a number")).subject(name))
                    }
                }
            };
            let result = value * number("scale", 1.0)? + number("offset", 0.0)?;
            let n = Number::from_f64(f64::from(result)).ok_or_else(|| param_error(format!("the reference to `{name}` is not finite")).subject(name))?;
            *v = Value::Number(n);
        }
        Value::Object(m) => {
            for child in m.values_mut() {
                substitute(child, values)?;
            }
        }
        Value::Array(a) => {
            for child in a.iter_mut() {
                substitute(child, values)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// The concrete performance of `template` with `values` for its parameters (defaults for the
/// rest) and `targets` bound to its slots. It is the only function from template to performance.
pub fn instantiate(template: &MotionTemplate, values: &BTreeMap<String, f32>, targets: &BTreeMap<String, Target>) -> Result<Performance> {
    if template.schema != TEMPLATE_SCHEMA {
        return Err(OntogenError::new("motion.schema", format!("schema `{}` is not `{TEMPLATE_SCHEMA}`", template.schema)));
    }
    let mut resolved = BTreeMap::new();
    for (name, decl) in &template.params {
        if !(decl.min.is_finite() && decl.max.is_finite() && decl.min <= decl.max) {
            return Err(param_error(format!("parameter `{name}` has an empty or non-finite range")).subject(name.as_str()));
        }
        if !(decl.min..=decl.max).contains(&decl.default) {
            return Err(param_error(format!("the default of `{name}` lies outside {}..={}", decl.min, decl.max)).subject(name.as_str()));
        }
        let v = values.get(name).copied().unwrap_or(decl.default);
        if !(decl.min..=decl.max).contains(&v) {
            return Err(param_error(format!("`{name}` = {v} lies outside {}..={}", decl.min, decl.max)).subject(name.as_str()));
        }
        resolved.insert(name.clone(), v);
    }
    if let Some(name) = values.keys().find(|k| !template.params.contains_key(*k)) {
        return Err(param_error(format!("a value for undeclared parameter `{name}`")).subject(name.as_str()));
    }
    let mut slots = BTreeSet::new();
    for s in &template.slots {
        if !slots.insert(s.name.as_str()) {
            return Err(param_error(format!("slot `{}` is declared twice", s.name)).subject(s.name.as_str()));
        }
        if !targets.contains_key(&s.name) {
            return Err(param_error(format!("slot `{}` is not bound", s.name)).subject(s.name.as_str()));
        }
    }
    if let Some(name) = targets.keys().find(|k| !slots.contains(k.as_str())) {
        return Err(param_error(format!("a target for undeclared slot `{name}`")).subject(name.as_str()));
    }

    let mut json = template.performance.clone();
    substitute(&mut json, &resolved)?;
    let scene_targets = json
        .pointer_mut("/scene/targets")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| OntogenError::new("motion.schema", "the template performance has no `scene.targets` list"))?;
    for s in &template.slots {
        if scene_targets.iter().any(|t| t.get("id").and_then(Value::as_str) == Some(s.name.as_str())) {
            return Err(param_error(format!("the template scene already holds a target named like slot `{}`", s.name)).subject(s.name.as_str()));
        }
        if let Some(bound) = targets.get(&s.name) {
            let target = Target { id: s.name.clone(), ..bound.clone() };
            scene_targets.push(canonical_value(&target)?);
        }
    }
    let perf: Performance = from_value(json)?;
    let diagnostics = validate(&perf);
    if has_errors(&diagnostics) {
        return Err(rejection(&format!("template `{}` instantiates to an invalid performance", template.id), diagnostics));
    }
    Ok(perf)
}

/// Check a template by instantiating it with its defaults and stand-in targets at the origin.
pub fn check_template(template: &MotionTemplate) -> Result<Performance> {
    let targets = template
        .slots
        .iter()
        .map(|s| (s.name.clone(), Target { id: s.name.clone(), position: [0.0; 3], radius: 0.0, kind: "object".into(), track: None }))
        .collect();
    instantiate(template, &BTreeMap::new(), &targets)
}

/// The beat ids of the template's performance, in order.
pub fn template_beats(template: &MotionTemplate) -> Vec<String> {
    template
        .performance
        .pointer("/timing/beats")
        .and_then(Value::as_array)
        .map(|beats| beats.iter().filter_map(|b| b.get("id").and_then(Value::as_str).map(str::to_string)).collect())
        .unwrap_or_default()
}
