//! Spec validation (section 12).

use crate::spec::{
    Atom, DeformDocument, DeformSpec, Direction, Driver, ElementSpec, HelperSpec, Recipe, SculptKind, Selector, DEFORM_SCHEMA, NAMED_DIRECTIONS,
};
use std::collections::BTreeSet;
use thrum_gen_core::Diagnostic;

/// `[a-z][a-z0-9_.-]*`.
pub fn valid_id(id: &str) -> bool {
    let mut b = id.bytes();
    matches!(b.next(), Some(c) if c.is_ascii_lowercase()) && b.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'.' | b'-'))
}

fn err(code: &str, subject: &str, msg: String) -> Diagnostic {
    Diagnostic::error(code, msg).subject(subject.to_string())
}

fn unit(v: f32) -> bool {
    v.is_finite() && (0.0..=1.0).contains(&v)
}

fn check_atom(a: &Atom, subject: &str, out: &mut Vec<Diagnostic>) {
    if a.is_empty() {
        out.push(err("deform.selector", subject, format!("`{subject}` has an atom with no field set")));
    }
    if let Some([lo, hi]) = a.t {
        if !(unit(lo) && unit(hi) && lo <= hi) {
            out.push(err("deform.selector", subject, format!("`{subject}` has a `t` range [{lo}, {hi}] outside 0..=1 or inverted")));
        }
    }
    if let Some(al) = &a.along {
        if !(al.from_len.is_finite() && al.to_len.is_finite()) || al.from_len > al.to_len {
            out.push(err("deform.selector", subject, format!("`{subject}` has `along` from_len {} above to_len {}", al.from_len, al.to_len)));
        }
    }
}

fn check_selector(s: &Selector, subject: &str, out: &mut Vec<Diagnostic>) {
    for a in s.include.iter().chain(&s.exclude) {
        check_atom(a, subject, out);
    }
    if !unit(s.feather) {
        out.push(err("deform.selector", subject, format!("`{subject}` has feather {} outside 0..=1", s.feather)));
    }
}

fn range(v: f32, what: &str, subject: &str, out: &mut Vec<Diagnostic>) {
    if !unit(v) {
        out.push(err("deform.range", subject, format!("`{subject}` has {what} {v} outside 0..=1")));
    }
}

/// True when a driver has a centre from which a fit sample can be derived.
pub(crate) fn derivable(d: &Driver) -> bool {
    match d {
        Driver::Always(_) => false,
        Driver::JointCone(_) | Driver::Channel(_) => true,
        Driver::Rbf(r) => !r.centers.is_empty(),
        Driver::All(a) => a.of.iter().any(derivable),
    }
}

fn check_driver(d: &Driver, subject: &str, out: &mut Vec<Diagnostic>) {
    match d {
        Driver::Always(_) => {}
        Driver::JointCone(c) => {
            if !(c.radius_deg.is_finite() && c.radius_deg > 0.0) {
                out.push(err("deform.driver", subject, format!("`{subject}` has a cone radius {} that is not positive", c.radius_deg)));
            }
            if c.center_deg.iter().any(|v| !v.is_finite()) {
                out.push(err("deform.range", subject, format!("`{subject}` has a non-finite cone centre")));
            }
        }
        Driver::Rbf(r) => {
            if !(r.sigma_deg.is_finite() && r.sigma_deg > 0.0) {
                out.push(err("deform.driver", subject, format!("`{subject}` has an RBF sigma {} that is not positive", r.sigma_deg)));
            }
            if r.centers.is_empty() {
                out.push(err("deform.driver", subject, format!("`{subject}` has an RBF with no centres")));
            }
            if r.centers.iter().any(|c| c.rotations_deg.len() != r.bones.len()) {
                out.push(err("deform.driver", subject, format!("`{subject}` has RBF centres whose rotations do not match its bones")));
            }
        }
        Driver::Channel(c) => {
            let from = c.from.unwrap_or(f32::NAN);
            if !c.to.is_finite() || c.from.is_some_and(|f| !f.is_finite()) {
                out.push(err("deform.range", subject, format!("`{subject}` has a non-finite channel ramp")));
            } else if c.from.is_some() && from == c.to {
                out.push(err("deform.driver", subject, format!("`{subject}` has a channel ramp with to == from")));
            }
        }
        Driver::All(a) => {
            if a.of.is_empty() {
                out.push(err("deform.driver", subject, format!("`{subject}` has an empty `all` driver")));
            }
            for m in &a.of {
                check_driver(m, subject, out);
            }
        }
    }
}

/// Validate a spec without a creature (section 12). Build-time codes (`deform.unbound`,
/// `deform.degenerate`, `deform.morph_name`, `deform.signature`, a helper bone without a child)
/// are reported by `Deformer::new`.
pub fn validate(spec: &DeformSpec) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let mut ids = BTreeSet::new();
    let mut helper_bones = BTreeSet::new();
    let b = &spec.budget;
    if b.max_active == 0 {
        out.push(err("deform.range", &spec.id, "the budget's max_active is 0".to_string()));
    }
    for e in &spec.elements {
        let s = e.id.as_str();
        if !valid_id(s) {
            out.push(err("deform.id", s, format!("element id `{s}` is malformed")).hint("ids match [a-z][a-z0-9_.-]*"));
        }
        if !ids.insert(s) {
            out.push(err("deform.id", s, format!("element id `{s}` is used twice")));
        }
        check_selector(&e.select, s, &mut out);
        match &e.spec {
            ElementSpec::Blend(x) => range(x.factor, "factor", s, &mut out),
            ElementSpec::Relax(x) => {
                range(x.strength, "strength", s, &mut out);
                range(x.lambda, "lambda", s, &mut out);
                if !(1..=32).contains(&x.iterations) {
                    out.push(err("deform.range", s, format!("`{s}` has {} iterations, outside 1..=32", x.iterations)));
                }
            }
            ElementSpec::Volume(x) => {
                if let Some(bu) = &x.bulge {
                    range(bu.strength, "bulge strength", s, &mut out);
                    if !(bu.max_angle_deg.is_finite() && bu.max_angle_deg > 0.0 && bu.max_angle_deg < 180.0) {
                        out.push(err("deform.range", s, format!("`{s}` has max_angle_deg {} outside (0, 180)", bu.max_angle_deg)));
                    }
                }
                if let Some(c) = &x.cross_scale {
                    range(c.strength, "cross-scale strength", s, &mut out);
                }
            }
            ElementSpec::Preserve(x) => {
                range(x.strength, "strength", s, &mut out);
                if !(x.max_deviation.is_finite() && x.max_deviation > 0.0) {
                    out.push(err("deform.range", s, format!("`{s}` has max_deviation {} that is not positive", x.max_deviation)));
                }
            }
            ElementSpec::Skin(x) => {
                range(x.smooth, "smooth", s, &mut out);
                if let Some(bias) = &x.bias {
                    if !(bias.shift.is_finite() && (-1.0..=1.0).contains(&bias.shift)) {
                        out.push(err("deform.range", s, format!("`{s}` has a shift {} outside -1..=1", bias.shift)));
                    }
                    if bias.from_bone == bias.to_bone {
                        out.push(err("deform.skin", s, format!("`{s}` biases bone `{}` onto itself", bias.from_bone)));
                    }
                }
                if let Some(n) = x.max_influences {
                    if !(1..=4).contains(&n) {
                        out.push(err("deform.range", s, format!("`{s}` has max_influences {n}, outside 1..=4")));
                    }
                }
                if x.smooth == 0.0 && x.bias.is_none() && x.max_influences.is_none() {
                    out.push(err("deform.skin", s, format!("skin element `{s}` has no effect")).hint("set smooth, bias or max_influences"));
                }
            }
            ElementSpec::Helper(h) => {
                let HelperSpec::Twist(t) = &h.helper;
                if !(1..=4).contains(&t.count) {
                    out.push(err("deform.helper", s, format!("`{s}` asks for {} twist helpers, outside 1..=4", t.count)));
                }
                if !helper_bones.insert(t.bone.as_str()) {
                    out.push(err("deform.helper", s, format!("bone `{}` has two helper elements", t.bone)));
                }
            }
            ElementSpec::Corrective(c) => {
                check_driver(&c.driver, s, &mut out);
                match &c.recipe {
                    Recipe::Fit(f) => {
                        if f.samples.is_empty() && !derivable(&c.driver) {
                            out.push(err("deform.recipe", s, format!("fit corrective `{s}` has no samples and no derivable driver centre")));
                        }
                        if !(1..=8).contains(&f.sweeps) {
                            out.push(err("deform.recipe", s, format!("`{s}` has {} sweeps, outside 1..=8", f.sweeps)));
                        }
                    }
                    Recipe::Sculpt(sc) => {
                        if sc.ops.is_empty() {
                            out.push(err("deform.recipe", s, format!("sculpt corrective `{s}` has no operations")));
                        }
                        let mut op_ids = BTreeSet::new();
                        for op in &sc.ops {
                            let sub = format!("{s}/{}", op.id);
                            if !valid_id(&op.id) || !op_ids.insert(op.id.as_str()) {
                                out.push(err("deform.id", &sub, format!("sculpt operation id `{}` is malformed or used twice", op.id)));
                            }
                            check_selector(&op.region, &sub, &mut out);
                            if !(op.radius.is_finite() && op.radius > 0.0) {
                                out.push(err("deform.sculpt", &sub, format!("`{sub}` has radius {} that is not positive", op.radius)));
                            }
                            if !op.amount.is_finite() {
                                out.push(err("deform.sculpt", &sub, format!("`{sub}` has a non-finite amount")));
                            } else {
                                match op.kind {
                                    SculptKind::Inflate | SculptKind::Deflate if op.amount < 0.0 => {
                                        out.push(err("deform.sculpt", &sub, format!("`{sub}` has a negative amount {}", op.amount)))
                                    }
                                    SculptKind::Smooth => range(op.amount, "smooth amount", &sub, &mut out),
                                    _ => {}
                                }
                            }
                            if let Direction::Named(n) = &op.direction {
                                if !NAMED_DIRECTIONS.contains(&n.name.as_str()) {
                                    out.push(err("deform.sculpt", &sub, format!("`{sub}` names an unknown direction `{}`", n.name)));
                                }
                            }
                            if !(op.at.t.is_finite() && op.at.angle_deg.is_finite()) {
                                out.push(err("deform.range", &sub, format!("`{sub}` has a non-finite surface point")));
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

/// Validate a document: its schema, its log's integrity and its base spec.
pub fn validate_document(doc: &DeformDocument) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    if doc.schema != DEFORM_SCHEMA {
        out.push(Diagnostic::error("deform.schema", format!("schema `{}` is not `{DEFORM_SCHEMA}`", doc.schema)).subject(doc.schema.clone()));
    }
    if let Err(e) = thrum_gen_core::revlog::check_log(&doc.log, "deform.") {
        let mut d = Diagnostic::error(&e.code, e.message.clone());
        d.subjects = e.subjects.clone();
        d.hint = e.hint.clone();
        out.push(d);
    }
    out.extend(validate(&doc.base));
    out
}
