//! Identity of an articulation: the structural signature, the proportion key and the diff
//! (`docs/articulation.md` section 10).

use crate::articulate::{Articulation, ControlKind};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use thrum_gen_core::canonical::hash_bytes;

/// Quantise to `1e-4` for hashing.
fn q4(v: f32) -> i64 {
    (f64::from(v) * 1e4).round() as i64
}

/// Semantic hash: ids, kinds and component names of every control that is not a raw `joint:`
/// control, plus the support and girdle structure.
pub fn signature(art: &Articulation) -> String {
    let mut text = String::from(
        "ontogen.articulation.signature/2
",
    );
    for c in art.controls.iter().filter(|c| c.kind != ControlKind::Joint) {
        let names: Vec<&str> = c.components.iter().map(|k| k.name.as_str()).collect();
        text.push_str(&format!(
            "c {} {} {}
",
            c.id,
            c.kind.name(),
            names.join(",")
        ));
    }
    for s in &art.supports {
        text.push_str(&format!(
            "s {} {}
",
            s.effector, s.girdle
        ));
    }
    for g in &art.girdles {
        text.push_str(&format!(
            "g {} {}
",
            g.index,
            g.supports.join(",")
        ));
    }
    format!("s-{}", hash_bytes(text.as_bytes()).short(16))
}

/// Bone-level and proportion hash: the `joint:` controls, chain bone counts, component ranges,
/// chain lengths and the reference length, numbers quantised to `1e-4`.
pub fn proportion_key(art: &Articulation) -> String {
    let mut text = format!(
        "ontogen.articulation.proportion/2
L {}
",
        q4(art.reference_length)
    );
    for c in art.controls.iter().filter(|c| c.kind == ControlKind::Joint) {
        let names: Vec<&str> = c.components.iter().map(|k| k.name.as_str()).collect();
        text.push_str(&format!(
            "j {} {}
",
            c.id,
            names.join(",")
        ));
    }
    for c in &art.controls {
        for k in &c.components {
            text.push_str(&format!(
                "r {}:{} {} {}
",
                c.id,
                k.name,
                q4(k.min),
                q4(k.max)
            ));
        }
    }
    for ch in &art.chains {
        text.push_str(&format!(
            "l {} {} {}
",
            ch.control,
            ch.joints.len(),
            q4(ch.length)
        ));
    }
    format!("p-{}", hash_bytes(text.as_bytes()).short(16))
}

/// What changed between two articulations (section 10).
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArticulationDiff {
    pub signature_changed: bool,
    pub proportion_changed: bool,
    /// Control ids only in the second articulation.
    pub added: Vec<String>,
    /// Control ids only in the first.
    pub removed: Vec<String>,
    /// Control ids in both whose kind, bones or component set differ.
    pub changed: Vec<String>,
    /// Components added, removed or with a changed range, in controls present in both.
    pub components: Vec<ComponentChange>,
    pub supports: Vec<SupportChange>,
    pub girdles_changed: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComponentChange {
    pub channel: String,
    /// `added`, `removed` or `range`.
    pub change: String,
    pub from: Option<[f32; 2]>,
    pub to: Option<[f32; 2]>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SupportChange {
    pub effector: String,
    /// `added`, `removed`, `girdle` or `reach`.
    pub change: String,
}

/// Compare two articulations.
pub fn diff_articulation(a: &Articulation, b: &Articulation) -> ArticulationDiff {
    let mut d =
        ArticulationDiff { signature_changed: a.signature != b.signature, proportion_changed: a.proportion_key != b.proportion_key, ..Default::default() };
    let ids_a: BTreeSet<&str> = a.controls.iter().map(|c| c.id.as_str()).collect();
    let ids_b: BTreeSet<&str> = b.controls.iter().map(|c| c.id.as_str()).collect();
    d.added = ids_b.difference(&ids_a).map(|s| s.to_string()).collect();
    d.removed = ids_a.difference(&ids_b).map(|s| s.to_string()).collect();
    for id in ids_a.intersection(&ids_b) {
        let (Some(ca), Some(cb)) = (a.control(id), b.control(id)) else {
            continue;
        };
        let names_a: Vec<&str> = ca.components.iter().map(|k| k.name.as_str()).collect();
        let names_b: Vec<&str> = cb.components.iter().map(|k| k.name.as_str()).collect();
        if ca.kind != cb.kind || ca.bones != cb.bones || names_a != names_b {
            d.changed.push(id.to_string());
        }
        for ka in &ca.components {
            let channel = format!("{id}:{}", ka.name);
            match cb.component(&ka.name) {
                None => d.components.push(ComponentChange { channel, change: "removed".into(), from: Some([ka.min, ka.max]), to: None }),
                Some(kb) if q4(ka.min) != q4(kb.min) || q4(ka.max) != q4(kb.max) => {
                    d.components.push(ComponentChange { channel, change: "range".into(), from: Some([ka.min, ka.max]), to: Some([kb.min, kb.max]) })
                }
                Some(_) => {}
            }
        }
        for kb in cb.components.iter().filter(|kb| ca.component(&kb.name).is_none()) {
            d.components.push(ComponentChange { channel: format!("{id}:{}", kb.name), change: "added".into(), from: None, to: Some([kb.min, kb.max]) });
        }
    }
    for sa in &a.supports {
        match b.support(&sa.effector) {
            None => d.supports.push(SupportChange { effector: sa.effector.clone(), change: "removed".into() }),
            Some(sb) if sb.girdle != sa.girdle => d.supports.push(SupportChange { effector: sa.effector.clone(), change: "girdle".into() }),
            Some(sb) if q4(sb.reach_min) != q4(sa.reach_min) || q4(sb.reach_max) != q4(sa.reach_max) => {
                d.supports.push(SupportChange { effector: sa.effector.clone(), change: "reach".into() })
            }
            Some(_) => {}
        }
    }
    for sb in b.supports.iter().filter(|s| a.support(&s.effector).is_none()) {
        d.supports.push(SupportChange { effector: sb.effector.clone(), change: "added".into() });
    }
    let girdle_shape = |x: &Articulation| x.girdles.iter().map(|g| (g.index, g.supports.clone())).collect::<Vec<_>>();
    d.girdles_changed = girdle_shape(a) != girdle_shape(b);
    d
}
