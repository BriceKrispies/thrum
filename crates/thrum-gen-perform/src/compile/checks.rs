//! Checks after the walk: loop closure, layers above plans, keys a plan could not see, derived
//! beats that went stale, and the compile key.

use super::travel;
use crate::compiled::CompiledPerformance;
use glam::Vec3;
use std::collections::BTreeMap;
use thrum_gen_core::Diagnostic;

/// Derived beats whose resolved length differs from their source's planned end by more than a
/// step: (beat, resolved, actual).
pub(crate) fn stale_beats(perf: &thrum_gen_motion::Performance, cp: &CompiledPerformance) -> Vec<(String, f32, f32)> {
    let mut out = Vec::new();
    for (b, rb) in perf.timing.beats.iter().zip(&cp.timeline.beats) {
        if let thrum_gen_motion::Duration::Derived { source, pad } = &b.duration {
            if let Some(p) = cp.plans.iter().find(|p| &p.plan.source == source) {
                let actual = p.planned_end + pad - rb.start;
                if (actual - rb.duration).abs() > crate::util::SIM_DT {
                    out.push((b.id.clone(), rb.duration, actual));
                }
            }
        }
    }
    out
}

/// `motion.loop_mismatch`: the end differs from the start on channels (root travel aside) or
/// model-space landmarks.
pub(crate) fn loop_mismatch(cp: &CompiledPerformance) -> Option<Diagnostic> {
    let a = crate::sample(cp, 0.0);
    let b = crate::sample(cp, cp.duration);
    let mut worst = (0.0f32, String::new());
    for (i, (x, y)) in a.channels.iter().zip(&b.channels).enumerate() {
        let name = cp.table.name(i as u32).unwrap_or("");
        if name.starts_with("root:") {
            continue;
        }
        let d = (x - y).abs();
        if d > worst.0 {
            worst = (d, name.to_string());
        }
    }
    let la = thrum_gen_rig::landmark_positions(&cp.art, &cp.rig, &a.pose);
    let lb = thrum_gen_rig::landmark_positions(&cp.art, &cp.rig, &b.pose);
    for (k, p) in &la {
        if let Some(q) = lb.get(k) {
            let d = (Vec3::from_array(*p) - Vec3::from_array(*q)).length();
            if d > worst.0 {
                worst = (d, k.clone());
            }
        }
    }
    (worst.0 > 1e-3).then(|| {
        Diagnostic::warning("motion.loop_mismatch", format!("the loop does not close: `{}` differs by {}", worst.1, worst.0))
            .subject(cp.id.as_str())
            .subject(worst.1.as_str())
    })
}

/// `plan.upper_layer_conflict`: a layer above a locomotion source's layer that writes `body:*`,
/// `attitude:*` or the plan's support effector channels during the plan.
pub(crate) fn upper_layer_conflicts(cp: &mut CompiledPerformance) {
    let mut out = Vec::new();
    for p in cp.plans.iter().filter(|p| p.kind == super::fold::TravelKind::Locomotion) {
        let supports: Vec<String> = p.plan.footfalls.iter().map(|f| format!("{}:", f.support)).collect();
        for layer in cp.layers.iter().skip(p.layer + 1) {
            for s in layer.sources.iter().filter(|s| !s.generated && s.window.from < p.to && s.window.to > p.from) {
                let hit = s.channels.iter().any(|&c| {
                    let n = cp.table.name(c).unwrap_or("");
                    n.starts_with("body:") || n.starts_with("attitude:") || supports.iter().any(|sp| n.starts_with(sp.as_str()))
                });
                if hit {
                    let (a, b) = (s.window.from.max(p.from), s.window.to.min(p.to));
                    out.push(
                        Diagnostic::warning(
                            "plan.upper_layer_conflict",
                            format!("layer `{}` writes the body or supports of `{}` during its stances, {a} s to {b} s", layer.id, p.plan.source),
                        )
                        .subject(layer.id.as_str())
                        .subject(p.plan.source.as_str()),
                    );
                    break;
                }
            }
        }
    }
    cp.warnings.extend(out);
}

/// The hash of the resolved performance and the selection, which identify a compile.
pub(crate) fn compile_key(perf: &thrum_gen_motion::Performance, select: &crate::types::Select) -> String {
    let mut bytes = thrum_gen_motion::canonical_bytes(perf).unwrap_or_default();
    bytes.extend_from_slice(serde_json::to_string(select).unwrap_or_default().as_bytes());
    thrum_gen_core::hash_bytes(&bytes).to_string()
}

/// `plan.unresolved_keys`: a travelling source planned while a derived beat after it was still
/// unresolved read the root as if its keys there did not exist; where that changed the root at
/// the source's start, the warning names the source and the keys.
pub(crate) fn unresolved_keys(cp: &mut CompiledPerformance, travels: &[travel::Travel], pending: &BTreeMap<String, usize>) {
    let mut out = Vec::new();
    for t in travels {
        let Some(&b) = pending.get(t.id()) else { continue };
        let Some(beat) = cp.timeline.beats.get(b) else { continue };
        let Some((t0, _)) = travel::start_of(t, &cp.timeline) else { continue };
        for r in &cp.roots {
            for w in r.writers.iter().filter(|w| !matches!(cp.origins[w.origin as usize].kind.as_str(), "locomotion" | "leap" | "steps")) {
                let keys = &w.track.keys;
                let Some(first_late) = keys.iter().position(|k| k.t >= beat.start) else { continue };
                if first_late == 0 {
                    continue;
                }
                let prev = &keys[first_late - 1];
                let late = &keys[first_late];
                if prev.t < t0 && t0 < late.t && w.track.sample(t0) != prev.v {
                    let names: Vec<String> = keys[first_late..].iter().map(|k| cp.origins[k.origin.index()].element.clone()).collect();
                    let mut d = Diagnostic::warning(
                        "plan.unresolved_keys",
                        format!("`{}` was planned before beat `{}` resolved; root keys there changed its start: {}", t.id(), beat.id, names.join(", ")),
                    )
                    .subject(t.id());
                    for n in names {
                        d = d.subject(n);
                    }
                    out.push(d);
                }
            }
        }
    }
    cp.warnings.extend(out);
}
