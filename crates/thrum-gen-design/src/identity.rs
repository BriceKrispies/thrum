//! The identity signature and the identity guard (docs/design-ir.md, sections 9 and 12).

use crate::ir::{CreatureDesign, IdentitySignature, SignatureValue};
use std::collections::BTreeMap;

pub const KEY_ARCHETYPE: &str = "archetype";
pub const KEY_PALETTE: &str = "palette";
pub const KEY_MARKINGS: &str = "markings";
pub const KEY_PROTECTED: &str = "protected";

/// Signature key of a protected part's parameter.
pub fn param_key(part: &str, param: &str) -> String {
    format!("param:{part}#{param}")
}

/// Measure the signature of `design`: archetype, palette, marking layout, the protected parts and
/// every parameter of each protected part, with tolerance `tolerance × range span`.
pub fn measure_signature(design: &CreatureDesign, tolerance: f32) -> IdentitySignature {
    let mut values = BTreeMap::new();
    let mut protected = Vec::new();
    for part in design.plan.parts.values().filter(|p| p.protected) {
        protected.push(part.id.clone());
        for (name, p) in &part.params {
            values.insert(param_key(part.id.as_str(), name), SignatureValue { value: p.value, tolerance: tolerance * p.range.span() });
        }
    }
    let mut markings: Vec<String> = design.surface.markings.iter().map(|m| format!("{}@{}", m.kind, m.anchor)).collect();
    markings.sort();
    IdentitySignature { archetype: design.identity.archetype.clone(), palette: design.surface.palette.clone(), markings, protected, values, tolerance }
}

/// A signature value that moved beyond its tolerance.
#[derive(Clone, Debug, PartialEq)]
pub struct SignatureDrift {
    pub key: String,
    pub reference: String,
    pub measured: String,
}

/// Every key of `measured` that differs from `reference` beyond the reference tolerance.
pub fn signature_drift(reference: &IdentitySignature, measured: &IdentitySignature) -> Vec<SignatureDrift> {
    let mut out = Vec::new();
    let mut exact = |key: &str, r: String, m: String| {
        if r != m {
            out.push(SignatureDrift { key: key.to_string(), reference: r, measured: m });
        }
    };
    exact(KEY_ARCHETYPE, reference.archetype.clone(), measured.archetype.clone());
    exact(KEY_PALETTE, reference.palette.clone(), measured.palette.clone());
    exact(KEY_MARKINGS, reference.markings.join(", "), measured.markings.join(", "));
    let ids = |v: &[crate::id::PartId]| v.iter().map(|p| p.as_str()).collect::<Vec<_>>().join(", ");
    exact(KEY_PROTECTED, ids(&reference.protected), ids(&measured.protected));
    for (key, r) in &reference.values {
        match measured.values.get(key) {
            Some(m) if (m.value - r.value).abs() <= r.tolerance => {}
            Some(m) => out.push(SignatureDrift { key: key.clone(), reference: format!("{} ± {}", r.value, r.tolerance), measured: m.value.to_string() }),
            None => out.push(SignatureDrift { key: key.clone(), reference: r.value.to_string(), measured: "missing".into() }),
        }
    }
    for (key, m) in measured.values.iter().filter(|(k, _)| !reference.values.contains_key(*k)) {
        out.push(SignatureDrift { key: key.clone(), reference: "missing".into(), measured: m.value.to_string() });
    }
    out
}

/// True when `allowed` names `key` exactly, or names the part whose parameter `key` is.
pub fn allows(allowed: &[String], key: &str) -> bool {
    allowed.iter().any(|a| a == key || key.strip_prefix("param:").and_then(|rest| rest.strip_prefix(a.as_str())).is_some_and(|r| r.starts_with('#')))
}

/// Accept the allowed drifts of `measured` into `reference`.
pub fn accept_changes(reference: &mut IdentitySignature, measured: &IdentitySignature, allowed: &[String]) {
    for d in signature_drift(reference, measured) {
        if !allows(allowed, &d.key) {
            continue;
        }
        match d.key.as_str() {
            KEY_ARCHETYPE => reference.archetype = measured.archetype.clone(),
            KEY_PALETTE => reference.palette = measured.palette.clone(),
            KEY_MARKINGS => reference.markings = measured.markings.clone(),
            KEY_PROTECTED => reference.protected = measured.protected.clone(),
            key => match measured.values.get(key) {
                Some(m) => {
                    let tolerance = reference.values.get(key).map_or(m.tolerance, |r| r.tolerance);
                    reference.values.insert(key.to_string(), SignatureValue { value: m.value, tolerance });
                }
                None => {
                    reference.values.remove(key);
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_id_allows_all_its_parameters_and_nothing_else() {
        let allowed = vec!["head/eye.left".to_string()];
        assert!(allows(&allowed, "param:head/eye.left#size"));
        assert!(!allows(&allowed, "param:head/eye.left/lid.upper#size"));
        assert!(!allows(&allowed, "param:head/eye.right#size"));
        assert!(allows(&["palette".to_string()], "palette"));
    }
}
