//! Structural differences between two resolved performances (docs/motion-ir.md section 10.6).
//!
//! Every element is addressed by id or by its stable tuple (section 2), never by array
//! position: `beat:<id>`, `pose:<source>/<id>`, `key:<source>/<channel>@<time ref>`,
//! `style:<key>` and so on. Orders that are themselves data (beats, layers) are the elements
//! `beat_order` and `layer_order`.

use crate::canonical::{canonical_string, canonical_value};
use crate::ir::{Performance, Source};
use crate::time::TimeRef;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use thrum_gen_core::Result;

/// An added or removed element.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct ElementRef {
    pub element: String,
    pub group: String,
}

/// A changed element and the fields that differ.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ElementChange {
    pub element: String,
    pub group: String,
    pub fields: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize)]
pub struct MotionDiff {
    pub added: Vec<ElementRef>,
    pub removed: Vec<ElementRef>,
    pub changed: Vec<ElementChange>,
    /// Group -> number of added, removed and changed elements.
    pub summary: BTreeMap<String, usize>,
}

impl MotionDiff {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.changed.is_empty()
    }
    /// Every element address the diff mentions.
    pub fn touched(&self) -> BTreeSet<String> {
        self.added.iter().chain(self.removed.iter()).map(|e| e.element.clone()).chain(self.changed.iter().map(|c| c.element.clone())).collect()
    }
    pub fn change(&self, element: &str) -> Option<&ElementChange> {
        self.changed.iter().find(|c| c.element == element)
    }
}

/// The address of a key of a key source.
pub fn key_address(source: &str, channel: &str, at: &TimeRef) -> Result<String> {
    Ok(format!("key:{source}/{channel}@{}", canonical_string(at)?))
}

fn without(mut v: Value, fields: &[&str]) -> Value {
    if let Value::Object(m) = &mut v {
        for f in fields {
            m.remove(*f);
        }
    }
    v
}

fn source_group(s: &Source) -> &'static str {
    match s {
        Source::Poses(_) => "poses",
        Source::Keys(_) => "keys",
        Source::Locomotion(_) => "locomotion",
        Source::Steps(_) | Source::Leap(_) => "steps and leaps",
        Source::Cycle(_) | Source::Gesture(_) | Source::Legacy(_) => "sources",
    }
}

/// Every element of a performance by address, with its group and canonical value.
pub fn elements(perf: &Performance) -> Result<BTreeMap<String, (&'static str, Value)>> {
    let mut out: BTreeMap<String, (&'static str, Value)> = BTreeMap::new();
    let mut put = |addr: String, group: &'static str, v: Value| {
        out.insert(addr, (group, v));
    };
    put("performance".into(), "other", serde_json::json!({ "id": perf.id, "name": perf.name, "seed": perf.seed }));
    put("intent".into(), "intent", without(canonical_value(&perf.intent)?, &["must_read", "arcs"]));
    for r in &perf.intent.must_read {
        put(format!("read_target:{}", r.id), "intent", canonical_value(r)?);
    }
    for a in &perf.intent.arcs {
        put(format!("arc:{}", a.id), "intent", canonical_value(a)?);
    }
    put("timing".into(), "timing", without(canonical_value(&perf.timing)?, &["beats"]));
    put("beat_order".into(), "timing", Value::from(perf.timing.beats.iter().map(|b| b.id.clone()).collect::<Vec<_>>()));
    for b in &perf.timing.beats {
        put(format!("beat:{}", b.id), "timing", canonical_value(b)?);
    }
    put("layer_order".into(), "layers", Value::from(perf.layers.iter().map(|l| l.id.clone()).collect::<Vec<_>>()));
    for l in &perf.layers {
        put(format!("layer:{}", l.id), "layers", without(canonical_value(l)?, &["sources"]));
        for s in &l.sources {
            let group = source_group(s);
            let v = canonical_value(s)?;
            match s {
                Source::Poses(p) => {
                    put(format!("source:{}", p.id), group, without(v, &["keys"]));
                    for k in &p.keys {
                        put(format!("pose:{}/{}", p.id, k.id), "poses", canonical_value(k)?);
                    }
                }
                Source::Keys(k) => {
                    put(format!("source:{}", k.id), group, without(v, &["tracks"]));
                    for (channel, t) in &k.tracks {
                        put(format!("track:{}/{channel}", k.id), "keys", without(canonical_value(t)?, &["keys"]));
                        for key in &t.keys {
                            put(key_address(&k.id, channel, &key.at)?, "keys", canonical_value(key)?);
                        }
                    }
                }
                Source::Steps(st) => {
                    put(format!("source:{}", st.id), group, without(v, &["steps"]));
                    for step in &st.steps {
                        put(format!("step:{}", step.id), group, canonical_value(step)?);
                    }
                }
                other => put(format!("source:{}", other.id()), group, v),
            }
        }
    }
    for c in &perf.constraints {
        put(format!("constraint:{}", c.id), "constraints", canonical_value(c)?);
    }
    for d in &perf.dynamics {
        put(format!("dynamic:{}", d.id), "dynamics", canonical_value(d)?);
    }
    put("style".into(), "style", without(canonical_value(&perf.style)?, &["values"]));
    for (k, v) in &perf.style.values {
        put(format!("style:{k}"), "style", canonical_value(v)?);
    }
    for p in &perf.policies.limits {
        put(format!("limit:{}", p.id), "policies", canonical_value(p)?);
    }
    for e in &perf.policies.exceptions {
        put(format!("exception:{}", e.id), "policies", canonical_value(e)?);
    }
    put("scene".into(), "scene", without(canonical_value(&perf.scene)?, &["surfaces", "targets"]));
    for s in &perf.scene.surfaces {
        put(format!("surface:{}", s.id), "scene", canonical_value(s)?);
    }
    for t in &perf.scene.targets {
        put(format!("target:{}", t.id), "scene", canonical_value(t)?);
    }
    put("start".into(), "other", canonical_value(&perf.start)?);
    if let Some(s) = &perf.start_state {
        put("start_state".into(), "other", canonical_value(s)?);
    }
    put("binding".into(), "binding", canonical_value(&perf.binding)?);
    Ok(out)
}

fn changed_fields(a: &Value, b: &Value) -> Vec<String> {
    match (a, b) {
        (Value::Object(ma), Value::Object(mb)) => {
            let keys: BTreeSet<&String> = ma.keys().chain(mb.keys()).collect();
            keys.into_iter().filter(|k| ma.get(*k) != mb.get(*k)).cloned().collect()
        }
        _ => vec!["value".to_string()],
    }
}

/// Added, removed and changed elements from `a` to `b`, by address.
pub fn diff(a: &Performance, b: &Performance) -> Result<MotionDiff> {
    let ea = elements(a)?;
    let eb = elements(b)?;
    let mut d = MotionDiff::default();
    for (addr, (group, va)) in &ea {
        match eb.get(addr) {
            None => d.removed.push(ElementRef { element: addr.clone(), group: group.to_string() }),
            Some((_, vb)) if vb != va => d.changed.push(ElementChange { element: addr.clone(), group: group.to_string(), fields: changed_fields(va, vb) }),
            Some(_) => {}
        }
    }
    for (addr, (group, _)) in &eb {
        if !ea.contains_key(addr) {
            d.added.push(ElementRef { element: addr.clone(), group: group.to_string() });
        }
    }
    for g in d.added.iter().chain(d.removed.iter()).map(|e| e.group.clone()).chain(d.changed.iter().map(|c| c.group.clone())) {
        *d.summary.entry(g).or_insert(0) += 1;
    }
    Ok(d)
}
