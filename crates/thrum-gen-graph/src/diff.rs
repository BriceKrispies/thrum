//! Structural differences between two graphs (docs/performance-graph.md invariant G6).
//!
//! Every element is addressed by its id or its natural key, never by array position, so an op
//! that removes the first of three claims changes one element and not three:
//!
//! | Address | Element |
//! |---|---|
//! | `graph`, `binding`, `defaults` | the graph name and id, its binding signature, its defaults |
//! | `posture:<id>`, `rest:<posture>/<rest>` | a posture without its rests; one rest |
//! | `node:<id>`, `contract:<id>` | a node without its contract; the contract without its lists |
//! | `entry:<node>/<posture selector>`, `exit:<node>/<posture selector>/<when>` | entries and exits |
//! | `claim:<node>/<resource>/<mode>`, `effect:<node>/<key>/<on>`, `sync:<node>/<with>/<beat>` | claims, effects, syncs |
//! | `relationship:<id>` | the relationship without the parts below |
//! | `mechanism:<id>`, `destination:<id>`, `constraints:<id>`, `timing:<id>`, `interrupts:<id>` | those parts |
//! | `phase:<relationship>/<phase>`, `phase_order:<relationship>` | one phase of a choreography; the order |
//! | `variant:<relationship>/<name>`, `patch:<relationship>/<id>` | a variant; a patch |
//! | `compat:<a>|<b>|<verdict>`, `style:<name>` | a compatibility rule; a style sheet |
//!
//! Two items with the same natural key are told apart by a `#2`, `#3` suffix in list order.

use crate::model::PerformanceGraph;
use crate::relationship::Mechanism;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use thrum_gen_motion::canonical_value;

/// An added or removed element.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ElementRef {
    pub element: String,
    pub group: String,
}

/// A changed element and the fields that differ.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ElementChange {
    pub element: String,
    pub group: String,
    pub fields: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct GraphDiff {
    pub added: Vec<ElementRef>,
    pub removed: Vec<ElementRef>,
    pub changed: Vec<ElementChange>,
    /// Group to the number of added, removed and changed elements.
    pub summary: BTreeMap<String, usize>,
}

impl GraphDiff {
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

type Elements = BTreeMap<String, (&'static str, Value)>;

fn value<T: Serialize>(v: &T) -> Value {
    canonical_value(v).unwrap_or(Value::Null)
}

fn without(mut v: Value, fields: &[&str]) -> Value {
    if let Value::Object(m) = &mut v {
        for f in fields {
            m.remove(*f);
        }
    }
    v
}

fn put(out: &mut Elements, group: &'static str, addr: String, v: Value) {
    let mut a = addr.clone();
    let mut n = 1;
    while out.contains_key(&a) {
        n += 1;
        a = format!("{addr}#{n}");
    }
    out.insert(a, (group, v));
}

/// Every element of a graph by address, with its group and canonical value.
fn elements(g: &PerformanceGraph) -> Elements {
    let mut out = Elements::new();
    put(&mut out, "graph", "graph".into(), serde_json::json!({ "id": g.id, "name": g.name }));
    put(&mut out, "graph", "binding".into(), value(&g.binding));
    put(&mut out, "graph", "defaults".into(), value(&g.defaults));
    for p in &g.postures {
        put(&mut out, "postures", format!("posture:{}", p.id), without(value(p), &["rests"]));
        for r in &p.rests {
            put(&mut out, "postures", format!("rest:{}/{}", p.id, r.id), value(r));
        }
    }
    for n in &g.performances {
        let id = &n.id;
        put(&mut out, "nodes", format!("node:{id}"), without(value(n), &["contract"]));
        let c = &n.contract;
        put(&mut out, "contracts", format!("contract:{id}"), without(value(c), &["entry", "claims", "exit", "effects", "sync"]));
        for e in &c.entry {
            put(&mut out, "contracts", format!("entry:{id}/{}", e.posture), value(e));
        }
        for e in &c.claims {
            put(&mut out, "contracts", format!("claim:{id}/{}/{}", e.resource, value(&e.mode).as_str().unwrap_or("")), value(e));
        }
        for e in &c.exit {
            let when = value(&e.when);
            put(&mut out, "contracts", format!("exit:{id}/{}/{}", e.posture, when.get("kind").and_then(Value::as_str).unwrap_or("")), value(e));
        }
        for e in &c.effects {
            let on = value(&e.on);
            put(&mut out, "contracts", format!("effect:{id}/{}/{}", e.key, on.get("kind").and_then(Value::as_str).unwrap_or("")), value(e));
        }
        for e in &c.sync {
            put(&mut out, "contracts", format!("sync:{id}/{}/{}", e.with, e.beat), value(e));
        }
    }
    for r in &g.relationships {
        let id = &r.id;
        put(
            &mut out,
            "relationships",
            format!("relationship:{id}"),
            without(value(r), &["mechanism", "destination", "constraints", "timing", "variants", "patches", "interrupts"]),
        );
        match &r.mechanism {
            Mechanism::Choreography { phases } => {
                put(&mut out, "relationships", format!("mechanism:{id}"), serde_json::json!({ "kind": "choreography" }));
                put(&mut out, "relationships", format!("phase_order:{id}"), Value::from(phases.iter().map(|p| p.id.clone()).collect::<Vec<_>>()));
                for p in phases {
                    put(&mut out, "phases", format!("phase:{id}/{}", p.id), value(p));
                }
            }
            m => put(&mut out, "relationships", format!("mechanism:{id}"), value(m)),
        }
        put(&mut out, "relationships", format!("destination:{id}"), value(&r.destination));
        put(&mut out, "relationships", format!("constraints:{id}"), value(&r.constraints));
        put(&mut out, "relationships", format!("timing:{id}"), value(&r.timing));
        put(&mut out, "relationships", format!("interrupts:{id}"), value(&r.interrupts));
        for (name, v) in &r.variants {
            put(&mut out, "variants", format!("variant:{id}/{name}"), value(v));
        }
        for p in &r.patches {
            put(&mut out, "patches", format!("patch:{id}/{}", p.id), value(p));
        }
    }
    for c in &g.compatibility {
        put(&mut out, "compatibility", format!("compat:{}|{}|{}", c.a, c.b, value(&c.verdict).as_str().unwrap_or("")), value(c));
    }
    for (name, s) in &g.styles {
        put(&mut out, "styles", format!("style:{name}"), value(s));
    }
    out
}

fn differing_fields(a: &Value, b: &Value) -> Vec<String> {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            let keys: BTreeSet<&String> = x.keys().chain(y.keys()).collect();
            keys.into_iter().filter(|k| x.get(*k) != y.get(*k)).cloned().collect()
        }
        _ => vec!["value".to_string()],
    }
}

/// The structural difference from `a` to `b`.
pub fn diff(a: &PerformanceGraph, b: &PerformanceGraph) -> GraphDiff {
    let (ea, eb) = (elements(a), elements(b));
    let mut d = GraphDiff::default();
    for (addr, (group, v)) in &ea {
        match eb.get(addr) {
            None => d.removed.push(ElementRef { element: addr.clone(), group: (*group).to_string() }),
            Some((_, w)) if w != v => d.changed.push(ElementChange { element: addr.clone(), group: (*group).to_string(), fields: differing_fields(v, w) }),
            _ => {}
        }
    }
    for (addr, (group, _)) in &eb {
        if !ea.contains_key(addr) {
            d.added.push(ElementRef { element: addr.clone(), group: (*group).to_string() });
        }
    }
    d.added.sort();
    d.removed.sort();
    for e in d.added.iter().chain(d.removed.iter()) {
        *d.summary.entry(e.group.clone()).or_default() += 1;
    }
    for c in &d.changed {
        *d.summary.entry(c.group.clone()).or_default() += 1;
    }
    d
}
