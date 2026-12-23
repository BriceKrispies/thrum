//! Constraint repair (docs/organism.md, section 3.7).
//!
//! Violations that have a single responsible parameter are repaired by moving
//! that parameter within a bound fixed relative to its evaluated value, in at
//! most three passes. Only the responsible structure's parameters change, so
//! unrelated structures are untouched. What cannot be repaired within the
//! bound is left for validation to report.

use crate::build::{build_graph, BuildInfo};
use crate::metrics::{body_metrics, CONTACT_PRESSURE_LIMIT, LIMB_STRESS_LIMIT, NECK_STRESS_LIMIT};
use crate::piece::Ctx;
use crate::spec::Params;
use crate::validate::{clearance, thickness_floor};
use thrum_gen_core::{AnatomyGraph, DevelopmentState, Repair, Result, SpeciesDefinition, StructureKind};

const PASSES: usize = 3;
const BISECTIONS: usize = 10;

/// How far each repairable parameter may move from its evaluated value.
#[derive(Clone, Copy, Debug)]
enum Bound {
    /// Additive limit (degrees).
    Add(f32),
    /// Multiplicative limit.
    Mul(f32),
}

impl Bound {
    fn limit(self, original: f32) -> f32 {
        match self {
            Bound::Add(d) => original + d,
            Bound::Mul(k) => original * k,
        }
    }
}

#[derive(Clone, Debug)]
enum Violation {
    /// Two rigid nodes interpenetrate; `structure` is the one to adjust.
    /// `other` is the second structure to adjust when the first cannot clear it alone.
    Clearance { a: String, b: String, structure: usize, other: Option<usize> },
    /// A limb is too slender (`ratio` = stress / limit).
    Limb { structure: usize, ratio: f32 },
    /// A foot is too small (`ratio` = pressure / limit).
    Foot { structure: usize, ratio: f32 },
    /// The neck cannot carry the head.
    Neck { structure: usize, ratio: f32 },
    /// The tail had to be laid along the ground.
    Tail { structure: usize },
}

struct Repairer<'a> {
    species: &'a SpeciesDefinition,
    state: &'a DevelopmentState,
    ctx: &'a Ctx<'a>,
    original: Vec<Option<Params>>,
    /// `(structure index, parameter, constraint)` in the order repairs were first made.
    touched: Vec<(usize, &'static str, &'static str)>,
}

fn structure_index(species: &SpeciesDefinition, graph: &AnatomyGraph, node: &str) -> Option<usize> {
    let n = graph.node(node)?;
    species.body_plan.structures.iter().position(|s| s.id == n.structure)
}

impl Repairer<'_> {
    fn build(&self, params: &[Option<Params>]) -> Result<(AnatomyGraph, BuildInfo)> {
        let (mut graph, info) = build_graph(self.species, params, self.state, self.ctx)?;
        // A head with a face cage: the ears and horns grow out of the head form the cage lies on,
        // so the clearances below are checked where they will be.
        if thrum_gen_design::head_form::design_in(self.ctx.designs).is_some() {
            crate::library::head_form::seat_on_skull(&mut graph, &self.ctx.face.resolved());
        }
        Ok((graph, info))
    }

    fn detect(&self, graph: &AnatomyGraph, info: &BuildInfo) -> Vec<Violation> {
        let structures = &self.species.body_plan.structures;
        let mut out = Vec::new();
        // Ears and horns that cross: horns give way to ears; ears to each other.
        let floor = thickness_floor(graph);
        let rigid: Vec<_> = graph.nodes.iter().filter(|n| matches!(n.kind, StructureKind::Ear | StructureKind::Horn)).collect();
        for (i, a) in rigid.iter().enumerate() {
            for b in &rigid[i + 1..] {
                if a.parent.as_deref() == Some(b.id.as_str()) || b.parent.as_deref() == Some(a.id.as_str()) {
                    continue;
                }
                if clearance(a, b, floor) > 0.0 && clearance(b, a, floor) > 0.0 {
                    continue;
                }
                let (responsible, second) = if a.kind == StructureKind::Horn { (&a.id, &b.id) } else { (&b.id, &a.id) };
                if let Some(structure) = structure_index(self.species, graph, responsible) {
                    let other = structure_index(self.species, graph, second).filter(|o| *o != structure);
                    out.push(Violation::Clearance { a: a.id.clone(), b: b.id.clone(), structure, other });
                }
            }
        }
        let m = body_metrics(graph);
        let worst = |map: &std::collections::BTreeMap<String, f32>, limit: f32, foot: bool, out: &mut Vec<Violation>| {
            let mut per: Vec<(usize, f32)> = Vec::new();
            for (id, v) in map {
                if *v > limit {
                    if let Some(si) = structure_index(self.species, graph, id) {
                        match per.iter_mut().find(|(s, _)| *s == si) {
                            Some(e) => e.1 = e.1.max(v / limit),
                            None => per.push((si, v / limit)),
                        }
                    }
                }
            }
            for (structure, ratio) in per {
                out.push(if foot { Violation::Foot { structure, ratio } } else { Violation::Limb { structure, ratio } });
            }
        };
        worst(&m.limb_stress, LIMB_STRESS_LIMIT, false, &mut out);
        worst(&m.contact_pressure, CONTACT_PRESSURE_LIMIT, true, &mut out);
        if let Some(s) = m.neck_stress.filter(|s| *s > NECK_STRESS_LIMIT) {
            let neck = graph.nodes.iter().find(|n| n.kind == StructureKind::Neck);
            if let Some(si) = neck.and_then(|n| structure_index(self.species, graph, &n.id)) {
                out.push(Violation::Neck { structure: si, ratio: s / NECK_STRESS_LIMIT });
            }
        }
        for id in &info.draped {
            // A tail that rests on the ground with the feet is draped by design, not lifted.
            if let Some(si) =
                structures.iter().position(|s| &s.id == id && s.kind == StructureKind::Tail && !crate::library::vertebrate_limb::is_resting_support(&s.role))
            {
                out.push(Violation::Tail { structure: si });
            }
        }
        out
    }

    fn original(&self, si: usize, param: &str) -> f32 {
        self.original[si].as_ref().map_or(0.0, |p| p.get(param))
    }

    fn set(&mut self, params: &mut [Option<Params>], si: usize, param: &'static str, value: f32, constraint: &'static str) -> bool {
        let Some(p) = params[si].as_mut() else { return false };
        if p.get(param) == value {
            return false;
        }
        p.set(param, value);
        if !self.touched.iter().any(|(s, n, _)| *s == si && *n == param) {
            self.touched.push((si, param, constraint));
        }
        true
    }

    /// Move `param` from its current value toward `bound` until `ok` holds; the
    /// smallest such value found by bisection. Returns `(changed, satisfied)`.
    fn search(
        &mut self,
        params: &mut [Option<Params>],
        si: usize,
        param: &'static str,
        bound: f32,
        constraint: &'static str,
        ok: &dyn Fn(&AnatomyGraph, &BuildInfo) -> bool,
    ) -> Result<(bool, bool)> {
        let Some(cur) = params[si].as_ref().map(|p| p.get(param)) else { return Ok((false, false)) };
        if cur == bound {
            return Ok((false, false));
        }
        let mut trial = params.to_vec();
        let mut test = |v: f32| -> Result<bool> {
            if let Some(p) = trial[si].as_mut() {
                p.set(param, v);
            }
            let (g, info) = self.build(&trial)?;
            Ok(ok(&g, &info))
        };
        if !test(bound)? {
            if self.species.body_plan.structures[si].kind == StructureKind::Tail {
                // A tail that cannot be lifted clear simply lies along the ground.
                return Ok((false, false));
            }
            let changed = self.set(params, si, param, bound, constraint);
            return Ok((changed, false));
        }
        let (mut lo, mut hi) = (cur, bound);
        for _ in 0..BISECTIONS {
            let mid = 0.5 * (lo + hi);
            if test(mid)? {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        Ok((self.set(params, si, param, hi, constraint), true))
    }

    /// Like `search`, for a signed `margin` that must become positive. When even `bound` does
    /// not clear it, the parameter goes to `bound` only if that improves the margin (so steps
    /// that cannot help are not taken). Returns `(changed, satisfied)`.
    fn search_scored(
        &mut self,
        params: &mut [Option<Params>],
        si: usize,
        param: &'static str,
        bound: f32,
        constraint: &'static str,
        margin: &dyn Fn(&AnatomyGraph) -> f32,
    ) -> Result<(bool, bool)> {
        let Some(cur) = params[si].as_ref().map(|p| p.get(param)) else { return Ok((false, false)) };
        if cur == bound {
            return Ok((false, false));
        }
        let mut trial = params.to_vec();
        let mut at = |v: f32| -> Result<f32> {
            if let Some(p) = trial[si].as_mut() {
                p.set(param, v);
            }
            let (g, _) = self.build(&trial)?;
            Ok(margin(&g))
        };
        let now = at(cur)?;
        let end = at(bound)?;
        if end <= 0.0 {
            let changed = end > now + 1e-6 && self.set(params, si, param, bound, constraint);
            return Ok((changed, false));
        }
        let (mut lo, mut hi) = (cur, bound);
        for _ in 0..BISECTIONS {
            let mid = 0.5 * (lo + hi);
            if at(mid)? > 0.0 {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        Ok((self.set(params, si, param, hi, constraint), true))
    }

    fn fix(&mut self, params: &mut [Option<Params>], v: &Violation) -> Result<bool> {
        match v {
            Violation::Clearance { a, b, structure, other } => {
                let (a, b) = (a.clone(), b.clone());
                // Signed clearance between the two (positive: clear).
                let margin = move |g: &AnatomyGraph| match (g.node(&a), g.node(&b)) {
                    (Some(na), Some(nb)) => {
                        let f = thickness_floor(g);
                        clearance(na, nb, f).min(clearance(nb, na, f))
                    }
                    _ => f32::MAX,
                };
                // A monotone sequence that always ends clear for decorative structures: splay
                // outward, tilt back, straighten the sweep, shorten (to 40 % of the solved length),
                // and finally move the roots apart around the skull. Each step goes only as far as
                // it must, is kept at its bound only when that helps, and the next starts from
                // where the last stopped.
                let options = |kind: StructureKind| -> &'static [(&'static str, Bound)] {
                    match kind {
                        StructureKind::Horn => &[
                            ("splay", Bound::Add(30.0)),
                            ("tilt", Bound::Add(30.0)),
                            ("curve", Bound::Mul(0.4)),
                            ("length", Bound::Mul(0.4)),
                            ("root_shift", Bound::Add(60.0)),
                            // Last resorts, so the repair always ends clear: splay further out, then
                            // shorten past the usual bound (the visible minimum is a design floor).
                            ("splay", Bound::Add(60.0)),
                            ("length", Bound::Mul(0.1)),
                            // Stout horns on a small crown can still meet at their roots.
                            ("base_width", Bound::Mul(0.35)),
                        ],
                        _ => &[("splay", Bound::Add(30.0)), ("tilt", Bound::Add(30.0)), ("length", Bound::Mul(0.4)), ("root_shift", Bound::Add(60.0))],
                    }
                };
                // The responsible structure first (a horn before an ear), then the other one.
                let mut changed = false;
                for si in std::iter::once(*structure).chain(*other) {
                    let kind = self.species.body_plan.structures[si].kind;
                    for &(param, bound) in options(kind) {
                        let limit = bound.limit(self.original(si, param));
                        let (c, done) = self.search_scored(params, si, param, limit, "anatomy.intersection", &margin)?;
                        changed |= c;
                        if done {
                            return Ok(changed);
                        }
                    }
                }
                Ok(changed)
            }
            Violation::Limb { structure, ratio } => Ok(self.scale(params, *structure, "lower_width", ratio.sqrt() * 1.02, Bound::Mul(1.5), "anatomy.load")),
            Violation::Foot { structure, ratio } => Ok(self.scale(params, *structure, "foot_width", ratio.sqrt() * 1.02, Bound::Mul(1.6), "anatomy.load")),
            Violation::Neck { structure, ratio } => {
                // Bending stress falls with width and with the square of depth, but the neck
                // root also widens into the chest, so each only gives part of its factor:
                // thicken both (bounded), then shrink the head when the neck is at its bound.
                let mut changed = self.scale(params, *structure, "width", ratio.sqrt() * 1.04, Bound::Mul(1.6), "anatomy.neck_load");
                changed |= self.scale(params, *structure, "depth", ratio.sqrt() * 1.04, Bound::Mul(1.6), "anatomy.neck_load");
                if !changed {
                    if let Some(head) = (0..params.len()).find(|&i| params[i].is_some() && self.species.body_plan.structures[i].kind == StructureKind::Head) {
                        // Stress goes with the fourth power of the head's size.
                        let k = (1.0 / (ratio.sqrt().sqrt() * 1.02)).max(0.75);
                        for name in ["length", "width", "height", "muzzle_length", "muzzle_width", "muzzle_height", "eye_size"] {
                            let Some(cur) = params[head].as_ref().map(|p| p.get(name)) else { continue };
                            let limit = self.original(head, name) * 0.7;
                            let next = (cur * k).max(limit);
                            if next < cur {
                                changed |= self.set(params, head, name, next, "anatomy.neck_load");
                            }
                        }
                    }
                }
                Ok(changed)
            }
            Violation::Tail { structure } => {
                let si = *structure;
                let id = self.species.body_plan.structures[si].id.clone();
                let ok = move |_: &AnatomyGraph, info: &BuildInfo| !info.draped.contains(&id);
                let limit = Bound::Add(-35.0).limit(self.original(si, "droop"));
                Ok(self.search(params, si, "droop", limit, "anatomy.tail_ground", &ok)?.0)
            }
        }
    }

    fn scale(&mut self, params: &mut [Option<Params>], si: usize, param: &'static str, k: f32, bound: Bound, constraint: &'static str) -> bool {
        let Some(cur) = params[si].as_ref().map(|p| p.get(param)) else { return false };
        let limit = bound.limit(self.original(si, param));
        let next = (cur * k).min(limit);
        next > cur && self.set(params, si, param, next, constraint)
    }
}

/// Build the graph, repairing what can be repaired. Returns the final graph,
/// its build information and the repairs made.
pub(crate) fn build_repaired(
    species: &SpeciesDefinition,
    params: &mut [Option<Params>],
    state: &DevelopmentState,
    ctx: &Ctx,
) -> Result<(AnatomyGraph, BuildInfo, Vec<Repair>)> {
    let mut r = Repairer { species, state, ctx, original: params.to_vec(), touched: Vec::new() };
    let (mut graph, mut info) = r.build(params)?;
    for _ in 0..PASSES {
        let violations = r.detect(&graph, &info);
        if violations.is_empty() {
            break;
        }
        let mut changed = false;
        for v in &violations {
            changed |= r.fix(params, v)?;
        }
        if !changed {
            break;
        }
        (graph, info) = r.build(params)?;
    }
    let repairs = r
        .touched
        .iter()
        .filter_map(|(si, param, constraint)| {
            let to = params[*si].as_ref()?.get(param);
            let from = r.original(*si, param);
            (to != from).then(|| Repair {
                constraint: constraint.to_string(),
                structure: species.body_plan.structures[*si].id.clone(),
                parameter: param.to_string(),
                from,
                to,
            })
        })
        .collect();
    Ok((graph, info, repairs))
}
