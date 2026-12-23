//! Junction quality between named regions: is the skin continuous where two volumes meet, or is
//! there the deep narrow valley of primitives pushed into each other?
//!
//! A junction is a pair of regions from a small table ([`JunctionSpec`]; [`default_junctions`] for
//! the head cages' groups). Each side names alternatives, each a list of groups; pairs of present
//! alternatives are tried in order and the first whose junction can be read is used, so one table
//! serves several cages. `{side}` expands
//! to `left` and `right`. A pair whose regions are missing is reported as not present.
//!
//! **Junction points.** Region cores are the vertices of weight at least 0.5. Where the two cores
//! share vertices, those are the junction; else, for each vertex of A the nearest of B, keeping
//! those within 0.03 head widths of the closest pair (and no farther than 0.15), the junction being
//! the midpoints. Up to [`POINTS`] are kept by farthest-point sampling.
//!
//! **Profile across a point.** The crossing direction `t` runs from the local centroid of A's core
//! to B's (within 0.2 head widths), in the tangent plane of the averaged skin normal `n`. The skin's
//! height `h(s)` above the point, for `s` in `[-L, L]` (`L` = [`HALF_WIDTH`]), is read by casting rays
//! along `-n` from 0.3 head widths out (the outer envelope: a volume pushed inside another is not
//! followed inside it). On the profile:
//!
//! * `valley_depth_hw`: largest depth of the profile below its upper convex hull;
//! * `valley_width_hw`: extent round the deepest point where the depth exceeds half of it;
//! * `valley_radius_hw`: radius of the tightest concave turn within the valley (`delta / turn`,
//!   the turn measured between chords `delta` long either side, `delta` = max(0.015, 2 median skin
//!   edges)); infinite when the profile has no valley deeper than [`VALLEY_MIN`];
//! * `crease_deg` (gated): the concentrated concave turn at the valley,
//!   `1.5 (turn(delta) - turn(3 delta) / 3)`: a corner of angle `a` reads `a`, a smooth blend 0, so a
//!   seam between volumes is told from an anatomical valley of any depth;
//! * `max_turn_deg_per_hw`: the largest turn of the profile (either sign) per head width;
//! * `curvature_jump_per_hw`: the largest change of curvature across `2 delta`.
//!
//! Band measures of docs/sculptural-anatomy.md 8.3 ([`band_measures`]): band width, normal jump
//! (gated), valley at the seam (gated for the orbit). Crease seams ([`crease_seams`]): the dihedral
//! along declared creases inside named regions.
//!
//! Per junction the medians over points of depth, width and turn, the minimum valley radius and the
//! largest crease angle (gated) are reported, with the worst point's place.

use super::{add, dot, norm, r4, scale, sub, unit, Ctx, Mark, PointGrid, Row};
use thrum_gen_mesh::analysis::Topology;

/// The face unit of docs/sculptural-anatomy.md, head widths.
pub const FACE_UNIT: f64 = 0.1365;
/// Half-width of a junction band read round its seam, until the form exports bands, head widths
/// (half a face unit).
pub const BAND_RADIUS: f64 = 0.5 * FACE_UNIT;

/// The welded measured skin, shared by the band measures.
pub(crate) struct Bands {
    pub topo: Topology,
    /// Welded vertex of each input vertex (`u32::MAX` when not on the measured skin).
    pub weld: Vec<u32>,
    /// Welded vertices on declared creases.
    pub crease: BTreeSet<u32>,
    /// One input vertex per welded vertex.
    pub rep: Vec<u32>,
    /// Shell (connected component) of each welded vertex.
    pub shell: Vec<Option<u32>>,
}

impl Bands {
    pub fn new(ctx: &Ctx) -> Bands {
        let topo = Topology::new(&ctx.local, &ctx.skin);
        let weld = topo.weld.clone();
        let crease = ctx.input.crease.iter().filter_map(|&v| weld.get(v as usize).copied().filter(|w| *w != u32::MAX)).collect();
        let mut rep = vec![0u32; topo.points.len()];
        for (v, &w) in weld.iter().enumerate().rev() {
            if w != u32::MAX {
                rep[w as usize] = v as u32;
            }
        }
        let (comp, _) = topo.components();
        let mut shell = vec![None; topo.points.len()];
        for (f, face) in topo.faces.iter().enumerate() {
            for &v in face {
                shell[v as usize] = Some(comp[f]);
            }
        }
        Bands { topo, weld, crease, rep, shell }
    }
    fn welded(&self, ids: impl Iterator<Item = u32>) -> BTreeSet<u32> {
        ids.filter_map(|v| self.weld.get(v as usize).copied().filter(|w| *w != u32::MAX)).collect()
    }
}
use serde_json::{json, Value};
use std::collections::BTreeSet;

/// Most junction points per junction.
pub const POINTS: usize = 12;
/// Half-width of the crossing profile, head widths.
pub const HALF_WIDTH: f64 = 0.12;
const STEPS: usize = 48;
/// Valley depth (head widths) below which a junction has no valley to judge.
pub const VALLEY_MIN: f64 = 0.004;

/// One region pair.
#[derive(Clone, Debug, PartialEq)]
pub struct JunctionSpec {
    pub name: String,
    /// Alternatives for each side, each a list of group names (`{side}` expands).
    pub a: Vec<Vec<String>>,
    pub b: Vec<Vec<String>>,
    /// Measured on each side separately (the groups carry `{side}`).
    pub sided: bool,
    /// The design makes this junction a crease: reported, not gated.
    pub crease: bool,
}

fn alts(list: &[&[&str]]) -> Vec<Vec<String>> {
    list.iter().map(|a| a.iter().map(|s| s.to_string()).collect()).collect()
}

fn spec(name: &str, a: &[&[&str]], b: &[&[&str]], sided: bool, crease: bool) -> JunctionSpec {
    JunctionSpec { name: name.into(), a: alts(a), b: alts(b), sided, crease }
}

/// The default table, over the head cages' groups (`face.round.v2` and `head.v1`), the material
/// zones (`zone:<name>`) and part ids (`part:<id>`) the command adds as groups.
pub fn default_junctions() -> Vec<JunctionSpec> {
    vec![
        spec("cheek_muzzle", &[&["muzzle_side.{side}"], &["whisker_pad.{side}"], &["zone:muzzle"]], &[&["cheek.{side}"]], true, false),
        spec(
            "orbit_face",
            &[&["socket.{side}"], &["lid.upper.{side}", "lid.lower.{side}"]],
            &[&["brow.{side}", "cheek.{side}", "temple.{side}", "under_orbit.{side}"], &["brow.{side}", "cheek.{side}"]],
            true,
            false,
        ),
        spec("lid_lower_cheek", &[&["lid.lower.{side}"]], &[&["under_orbit.{side}"], &["cheek.{side}"]], true, false),
        spec("muzzle_cranium", &[&["bridge"]], &[&["stop", "forehead"], &["forehead"]], false, false),
        spec("orbit_brow", &[&["socket.{side}", "lid.upper.{side}"], &["lid.upper.{side}"]], &[&["brow.{side}"]], true, false),
        spec("orbit_cheek", &[&["socket.{side}", "lid.lower.{side}"], &["lid.lower.{side}"]], &[&["cheek.{side}"]], true, false),
        spec(
            "orbit_bridge",
            &[&["socket.{side}", "lid.upper.{side}", "lid.lower.{side}"], &["lid.upper.{side}", "lid.lower.{side}"]],
            &[&["bridge"]],
            true,
            false,
        ),
        spec("nose_muzzle", &[&["nose"]], &[&["whisker_pad.left", "whisker_pad.right", "bridge"], &["bridge"]], false, true),
        spec("jaw_throat", &[&["jaw"], &["chin"]], &[&["throat"], &["zone:neck"]], false, false),
        spec("head_neck", &[&["zone:neck"]], &[&["occiput", "throat"], &["crown", "throat"], &["zone:crown", "zone:face"]], false, false),
        spec("ear_head", &[&["part:head/ear.{side}"]], &[&["ear_base.{side}", "temple.{side}"], &["ear_base.{side}"]], true, false),
    ]
}

fn expand(list: &[String], side: &str) -> Vec<String> {
    list.iter().map(|g| g.replace("{side}", side)).collect()
}

/// The first alternative with any group present: its core vertices and the groups used.
fn region(ctx: &Ctx, alt: &[String], side: &str) -> Option<(BTreeSet<u32>, Vec<String>)> {
    let names = expand(alt, side);
    let mut core = BTreeSet::new();
    let mut used = Vec::new();
    for n in &names {
        if let Some(c) = ctx.core(n) {
            core.extend(c);
            used.push(n.clone());
        }
    }
    (core.len() >= 3).then_some((core, used))
}

/// Farthest-point sampling, starting from the first point.
fn spread(points: &[[f64; 3]], n: usize) -> Vec<usize> {
    if points.is_empty() {
        return Vec::new();
    }
    let mut chosen = vec![0usize];
    let mut d: Vec<f64> = points.iter().map(|p| norm(sub(*p, points[0]))).collect();
    while chosen.len() < n.min(points.len()) {
        let (i, best) = d.iter().enumerate().fold((0, -1.0), |m, (i, v)| if *v > m.1 { (i, *v) } else { m });
        if best <= 1e-9 {
            break;
        }
        chosen.push(i);
        for (k, p) in points.iter().enumerate() {
            d[k] = d[k].min(norm(sub(*p, points[i])));
        }
    }
    chosen
}

/// Profile analysis results.
#[derive(Clone, Debug)]
pub struct ProfileStats {
    pub depth: f64,
    pub width: f64,
    pub radius: f64,
    pub max_turn: f64,
    pub jump: f64,
    pub deepest_s: f64,
    /// Concentrated concave turn at the valley, degrees (see [`concentrated_turn`]).
    pub crease_deg: f64,
}

/// The part of a concave turn that is concentrated at a point rather than spread over a blend:
/// `1.5 (turn(delta) - turn(3 delta) / 3)` with the turns measured between chords `delta` and
/// `3 delta` long either side. A corner of angle `a` reads `a` (its whole turn lies within any
/// chord); a circular arc reads 0 (its turn grows with the chord).
pub fn concentrated_turn(t1: f64, t3: f64) -> f64 {
    (1.5 * (t1 - t3 / 3.0)).max(0.0)
}

/// Analyses a height profile `h` sampled every `step` (NaN gaps not allowed) at scale `delta`.
pub fn analyse_profile(h: &[f64], step: f64, delta: f64) -> ProfileStats {
    let n = h.len();
    let s = |i: usize| i as f64 * step;
    // Upper convex hull (monotone chain over increasing s).
    let mut hull: Vec<usize> = Vec::new();
    for i in 0..n {
        while hull.len() >= 2 {
            let (a, b) = (hull[hull.len() - 2], hull[hull.len() - 1]);
            let crossz = (s(b) - s(a)) * (h[i] - h[a]) - (h[b] - h[a]) * (s(i) - s(a));
            if crossz >= 0.0 {
                hull.pop();
            } else {
                break;
            }
        }
        hull.push(i);
    }
    let mut depth = vec![0.0; n];
    for w in hull.windows(2) {
        let (a, b) = (w[0], w[1]);
        for i in a..=b {
            let t = if b > a { (i - a) as f64 / (b - a) as f64 } else { 0.0 };
            depth[i] = (h[a] + t * (h[b] - h[a]) - h[i]).max(0.0);
        }
    }
    let (di, dmax) = depth.iter().enumerate().fold((0, 0.0), |m, (i, v)| if *v > m.1 { (i, *v) } else { m });
    let (mut lo, mut hi) = (di, di);
    while lo > 0 && depth[lo - 1] >= dmax / 2.0 {
        lo -= 1;
    }
    while hi + 1 < n && depth[hi + 1] >= dmax / 2.0 {
        hi += 1;
    }
    let width = if dmax > 0.0 { (hi - lo) as f64 * step } else { 0.0 };
    // Turn between chords `k` samples long either side.
    let k = ((delta / step).round() as usize).max(1);
    let mut turn = vec![0.0f64; n];
    for i in k..n.saturating_sub(k) {
        let a1 = (h[i] - h[i - k]).atan2(k as f64 * step);
        let a2 = (h[i + k] - h[i]).atan2(k as f64 * step);
        turn[i] = a2 - a1; // positive: concave (turning up)
    }
    let turn_at = |kk: usize| -> Vec<f64> {
        let mut t = vec![0.0f64; n];
        for i in kk..n.saturating_sub(kk) {
            let a1 = (h[i] - h[i - kk]).atan2(kk as f64 * step);
            let a2 = (h[i + kk] - h[i]).atan2(kk as f64 * step);
            t[i] = a2 - a1;
        }
        t
    };
    let turn3 = turn_at(3 * k);
    let span = k as f64 * step;
    let max_turn = turn.iter().fold(0.0f64, |m, t| m.max(t.abs())).to_degrees() / span;
    let mut jump = 0.0f64;
    for i in 2 * k..n.saturating_sub(2 * k) {
        jump = jump.max(((turn[i + k] - turn[i - k]) / span).abs());
    }
    // The valley's tightest concave turn: within the half-depth extent, widened by k.
    let radius = if dmax >= VALLEY_MIN {
        let (a, b) = (lo.saturating_sub(k).max(k), (hi + k).min(n.saturating_sub(k + 1)));
        let worst = (a..=b).map(|i| turn[i]).fold(0.0f64, f64::max);
        if worst > 1e-9 {
            span / worst
        } else {
            f64::INFINITY
        }
    } else {
        f64::INFINITY
    };
    let crease_deg = if dmax >= VALLEY_MIN {
        let (a, b) = (lo.saturating_sub(k).max(3 * k), (hi + k).min(n.saturating_sub(3 * k + 1)));
        (a..=b).map(|i| concentrated_turn(turn[i], turn3[i])).fold(0.0f64, f64::max).to_degrees()
    } else {
        0.0
    };
    ProfileStats { depth: dmax, width, radius, max_turn, jump, deepest_s: s(di), crease_deg }
}

fn median(mut v: Vec<f64>) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(f64::total_cmp);
    Some(v[v.len() / 2])
}

#[allow(clippy::too_many_arguments)]
fn one(
    ctx: &Ctx,
    j: &JunctionSpec,
    label: &str,
    (a, ga): (BTreeSet<u32>, Vec<String>),
    (b, gb): (BTreeSet<u32>, Vec<String>),
    rows: &mut Vec<Row>,
    marks: &mut Vec<Mark>,
    grid: &PointGrid,
    caster: &thrum_gen_mesh::analysis::RayCaster,
    bands: &Bands,
) -> Result<Value, String> {
    let label = label.to_string();
    let l = &ctx.local;
    let shared: BTreeSet<u32> = a.intersection(&b).copied().collect();
    let (candidates, rule): (Vec<[f64; 3]>, &str) = if !shared.is_empty() {
        (shared.iter().map(|&v| l[v as usize]).collect(), "shared core vertices")
    } else {
        let bl: Vec<[f64; 3]> = b.iter().map(|&v| l[v as usize]).collect();
        let near: Vec<([f64; 3], f64)> = a
            .iter()
            .map(|&v| {
                let p = l[v as usize];
                let (q, d) = bl.iter().map(|q| (*q, norm(sub(*q, p)))).fold(([0.0; 3], f64::MAX), |m, x| if x.1 < m.1 { x } else { m });
                (scale(add(p, q), 0.5), d)
            })
            .collect();
        let dmin = near.iter().map(|x| x.1).fold(f64::MAX, f64::min);
        if dmin > 0.15 {
            return Err(format!("junction {label}: the regions are {:.3} head widths apart (not adjacent)", dmin));
        }
        (near.iter().filter(|x| x.1 <= dmin + 0.03).map(|x| x.0).collect(), "midpoints of the closest vertex pairs")
    };
    let a_only: Vec<u32> = a.difference(&shared).copied().collect();
    let b_only: Vec<u32> = b.difference(&shared).copied().collect();
    let centroid = |ids: &[u32], p: [f64; 3]| -> Option<[f64; 3]> {
        let near: Vec<[f64; 3]> = ids.iter().map(|&v| l[v as usize]).filter(|q| norm(sub(*q, p)) <= 0.2).collect();
        (!near.is_empty()).then(|| scale(near.iter().fold([0.0; 3], |m, q| add(m, *q)), 1.0 / near.len() as f64))
    };
    let delta = (2.0 * ctx.edge).max(0.015);
    let step = 2.0 * HALF_WIDTH / STEPS as f64;
    let mut pts = Vec::new();
    for i in spread(&candidates, POINTS) {
        let p = candidates[i];
        let (Some(ca), Some(cb)) = (centroid(&a_only, p), centroid(&b_only, p)) else { continue };
        let near = grid.within(l, p, 0.04);
        let n = near.iter().fold([0.0; 3], |m, &v| add(m, ctx.normals[v as usize]));
        let Some(n) = unit(n) else { continue };
        let d = sub(cb, ca);
        let Some(t) = unit(sub(d, scale(n, dot(d, n)))) else { continue };
        let h: Vec<f64> = (0..=STEPS)
            .map(|k| {
                let s = -HALF_WIDTH + k as f64 * step;
                let o = add(add(p, scale(t, s)), scale(n, 0.3));
                caster.first_hit(o, scale(n, -1.0), 0.6).map_or(f64::NAN, |(hit, _)| 0.3 - hit)
            })
            .collect();
        let valid = h.iter().filter(|v| !v.is_nan()).count();
        if valid * 10 < h.len() * 9 {
            continue;
        }
        // Fill short gaps linearly so the profile is continuous.
        let mut hf = h.clone();
        #[allow(clippy::needless_range_loop)]
        for k in 0..hf.len() {
            if hf[k].is_nan() {
                let prev = (0..k).rev().find(|&i| !h[i].is_nan());
                let next = (k + 1..h.len()).find(|&i| !h[i].is_nan());
                hf[k] = match (prev, next) {
                    (Some(a), Some(b)) => h[a] + (h[b] - h[a]) * (k - a) as f64 / (b - a) as f64,
                    (Some(a), None) => h[a],
                    (None, Some(b)) => h[b],
                    _ => 0.0,
                };
            }
        }
        let st = analyse_profile(&hf, step, delta);
        let deepest = add(add(p, scale(t, st.deepest_s - HALF_WIDTH)), scale(n, hf[(st.deepest_s / step).round() as usize]));
        pts.push((p, st, deepest));
    }
    if pts.is_empty() {
        return Err(format!("junction {label}: no profile across it could be read"));
    }
    let worst = pts.iter().min_by(|x, y| x.1.radius.total_cmp(&y.1.radius).then(y.1.depth.total_cmp(&x.1.depth))).unwrap();
    let min_radius = worst.1.radius;
    let depth_med = median(pts.iter().map(|x| x.1.depth).collect());
    let band = band_measures(ctx, bands, &label, (&a, &b), &candidates, grid);
    rows.push(Row::new(format!("junction.{label}.band_width_fu"), Some(band.width_fu)));
    rows.push(Row::new(format!("junction.{label}.normal_jump_deg"), Some(band.normal_jump)));
    rows.push(Row::new(format!("junction.{label}.valley_fu"), band.valley));
    if let Some(c) = band.curvature_jump {
        rows.push(Row::new(format!("junction.{label}.curvature_jump_fu"), Some(c)));
    }
    if band.normal_jump > 25.0 {
        if let Some(p) = band.jump_point {
            marks.push(Mark {
                kind: "junction",
                label: format!("{} {:.0}", label.replace("_", " "), band.normal_jump),
                point: super::model_point(&ctx.frame, p),
            });
        }
    }
    let ungated = j.crease.then_some("the design declares this junction a crease");
    let radius_val = if min_radius.is_finite() { min_radius } else { 1.0 };
    let crease = pts.iter().map(|x| x.1.crease_deg).fold(0.0, f64::max);
    rows.push(Row { key: format!("junction.{label}.crease_deg"), value: Some(crease), ungated });
    rows.push(Row { key: format!("junction.{label}.valley_radius_hw"), value: Some(radius_val), ungated: None });
    rows.push(Row { key: format!("junction.{label}.valley_depth_hw"), value: depth_med, ungated: None });
    let worst = pts.iter().max_by(|x, y| x.1.crease_deg.total_cmp(&y.1.crease_deg).then(x.1.depth.total_cmp(&y.1.depth))).unwrap();
    if crease > 6.0 {
        marks.push(Mark {
            kind: "junction",
            label: format!("{label} {:.0}deg d{:.3}", worst.1.crease_deg, worst.1.depth),
            point: super::model_point(&ctx.frame, worst.2),
        });
    }
    Ok(json!({
        "junction": label,
        "a": ga, "b": gb, "points_rule": rule, "points": pts.len(), "crease_by_design": j.crease,
        "valley_depth_hw": { "median": depth_med.map(r4), "max": r4(pts.iter().map(|x| x.1.depth).fold(0.0, f64::max)) },
        "valley_width_hw": { "median": median(pts.iter().map(|x| x.1.width).collect()).map(r4) },
        "valley_radius_hw": { "min": if min_radius.is_finite() { json!(r4(min_radius)) } else { json!("none (no valley)") },
                              "median": median(pts.iter().map(|x| x.1.radius.min(1.0)).collect()).map(r4) },
        "max_turn_deg_per_hw": { "median": median(pts.iter().map(|x| x.1.max_turn).collect()).map(|v| v.round()), "max": pts.iter().map(|x| x.1.max_turn).fold(0.0, f64::max).round() },
        "crease_deg": { "max": r4(crease), "median": median(pts.iter().map(|x| x.1.crease_deg).collect()).map(r4) },
        "curvature_jump_per_hw": { "max": r4(pts.iter().map(|x| x.1.jump).fold(0.0, f64::max)) },
        "worst_at": ctx.place(worst.2),
        "delta_hw": r4(delta),
        "band": band.json,
    }))
}

/// The band measures of docs/sculptural-anatomy.md 8.3 for one junction.
pub(crate) struct BandResult {
    pub width_fu: f64,
    pub normal_jump: f64,
    pub jump_point: Option<[f64; 3]>,
    pub valley: Option<f64>,
    pub curvature_jump: Option<f64>,
    pub json: Value,
}

/// Band `B`: the mesh group `junction.<label>` (weight above 0) when the head exports one, else the
/// measured skin's vertices within [`BAND_RADIUS`] of the junction points. Seam `S`: band edges
/// joining A's core to B's. Width `W = area(B) / length(S)` (face units; 0 when A and B lie on
/// separate shells; `2 BAND_RADIUS` when the band has no seam edge, an estimate). Normal jump: the largest dihedral of an edge inside `B`, edges with both
/// ends on declared creases excluded. Valley: `neighbour_depths` at the seam's vertices (else at
/// the vertices nearest the junction points) with radius `W`, the value of largest magnitude, face
/// units (positive concave).
fn band_measures(ctx: &Ctx, bands: &Bands, label: &str, (a, b): (&BTreeSet<u32>, &BTreeSet<u32>), points: &[[f64; 3]], grid: &PointGrid) -> BandResult {
    let l = &ctx.local;
    let group = ctx.input.groups.get(&format!("junction.{label}"));
    let (band, source): (BTreeSet<u32>, &str) = match group {
        Some(g) => (bands.welded(g.iter().filter(|x| x.1 > 0.0).map(|x| x.0)), "mesh group junction.<id>"),
        None => {
            let mut ids = BTreeSet::new();
            for p in points {
                ids.extend(grid.within(l, *p, BAND_RADIUS));
            }
            (bands.welded(ids.into_iter()), "measured skin within half a face unit of the junction points")
        }
    };
    let (wa, wb) = (bands.welded(a.iter().copied()), bands.welded(b.iter().copied()));
    let t = &bands.topo;
    let mut jump = 0.0f64;
    let mut jump_at: Option<(u32, u32)> = None;
    let mut seam: Vec<(u32, u32)> = Vec::new();
    for e in t.edges.keys() {
        if !(band.contains(&e.0) && band.contains(&e.1)) {
            continue;
        }
        if (wa.contains(&e.0) && wb.contains(&e.1)) || (wb.contains(&e.0) && wa.contains(&e.1)) {
            seam.push(*e);
        }
        if bands.crease.contains(&e.0) && bands.crease.contains(&e.1) {
            continue;
        }
        if let Some(d) = t.dihedral(*e) {
            if d > jump {
                jump = d;
                jump_at = Some(*e);
            }
        }
    }
    let area: f64 = t.faces.iter().enumerate().filter(|(_, f)| f.iter().all(|v| band.contains(v))).map(|(i, _)| t.area(i)).sum();
    let seam_len: f64 = seam.iter().map(|e| norm(sub(t.points[e.0 as usize], t.points[e.1 as usize]))).sum();
    // Regions on separate shells have no band between them: width 0.
    let same_shell = wa.iter().any(|v| bands.shell[*v as usize].is_some_and(|c| wb.iter().any(|u| bands.shell[*u as usize] == Some(c))));
    let width = if !same_shell {
        0.0
    } else if seam_len > 1e-9 {
        area / seam_len
    } else {
        2.0 * BAND_RADIUS
    };
    let mut at: Vec<u32> = seam.iter().flat_map(|e| [e.0, e.1]).collect::<BTreeSet<u32>>().into_iter().map(|w| bands.rep[w as usize]).collect();
    if at.is_empty() {
        at = points
            .iter()
            .filter_map(|p| grid.within(l, *p, BAND_RADIUS).into_iter().min_by(|x, y| norm(sub(l[*x as usize], *p)).total_cmp(&norm(sub(l[*y as usize], *p)))))
            .collect();
        at.sort_unstable();
        at.dedup();
    }
    let surface: Vec<u32> = ctx.skin_vertices.iter().copied().collect();
    let depths = crate::headform::neighbour_depths(l, &ctx.normals, &surface, &at, width.max(2.0 * ctx.edge).max(0.25 * FACE_UNIT));
    let valley = depths.iter().flatten().copied().max_by(|x, y| x.abs().total_cmp(&y.abs())).map(|v| v / FACE_UNIT);
    let jump_point = jump_at.map(|e| scale(add(t.points[e.0 as usize], t.points[e.1 as usize]), 0.5));
    // Curvature jump (sa 8.3): only an exported band has two boundaries to compare.
    let curvature_jump = group.and_then(|_| curvature_jump(ctx, bands, &band, &wa, &wb));
    BandResult {
        width_fu: width / FACE_UNIT,
        normal_jump: jump,
        jump_point,
        valley,
        curvature_jump,
        json: json!({
            "source": source, "vertices": band.len(), "seam_edges": seam.len(),
            "width_fu": r4(width / FACE_UNIT), "width_from": if !same_shell { "regions on separate shells: no band" } else if seam_len > 1e-9 { "band area over seam length" } else { "no seam edge: twice the band radius (an estimate)" },
            "normal_jump_deg": r4(jump), "normal_jump_at": jump_point.map(|p| ctx.place(p)),
            "valley_fu": valley.map(r4),
            "curvature_jump_fu": curvature_jump.map(r4),
            "curvature_jump_note": if curvature_jump.is_some() { "|mean curvature on the band's boundary on side A - on side B| times the face unit (umbrella estimate per vertex; a boundary vertex is on the side whose core is nearer)" } else { "not computed: it needs the band's two boundaries, which only an exported band (mesh group junction.<id>) defines" },
        }),
    }
}

/// Mean curvature at a welded vertex (per head width, positive convex): the umbrella estimate
/// `-2 (mean(q) - p).n / mean(|q - p|^2)` over its neighbours `q`.
fn mean_curvature(ctx: &Ctx, bands: &Bands, nbrs: &[Vec<u32>], w: u32) -> Option<f64> {
    let ns = &nbrs[w as usize];
    if ns.len() < 3 {
        return None;
    }
    let p = bands.topo.points[w as usize];
    let n = ctx.normals[bands.rep[w as usize] as usize];
    let (mut c, mut e2) = ([0.0; 3], 0.0);
    for &q in ns {
        let d = sub(bands.topo.points[q as usize], p);
        c = add(c, d);
        e2 += dot(d, d);
    }
    let k = ns.len() as f64;
    (e2 > 1e-18).then(|| -2.0 * dot(scale(c, 1.0 / k), n) / (e2 / k))
}

/// |mean curvature on the band's boundary on side A - on side B| times the face unit (sa 8.3). A
/// boundary vertex is a band vertex with a neighbour outside the band; it is on the side whose core
/// vertex is nearer.
fn curvature_jump(ctx: &Ctx, bands: &Bands, band: &BTreeSet<u32>, wa: &BTreeSet<u32>, wb: &BTreeSet<u32>) -> Option<f64> {
    let t = &bands.topo;
    let mut nbrs: Vec<Vec<u32>> = vec![Vec::new(); t.points.len()];
    for e in t.edges.keys() {
        nbrs[e.0 as usize].push(e.1);
        nbrs[e.1 as usize].push(e.0);
    }
    let near = |p: [f64; 3], set: &BTreeSet<u32>| set.iter().map(|&v| norm(sub(t.points[v as usize], p))).fold(f64::MAX, f64::min);
    let (mut sa, mut na, mut sb, mut nb) = (0.0, 0usize, 0.0, 0usize);
    for &w in band {
        if !nbrs[w as usize].iter().any(|q| !band.contains(q)) {
            continue;
        }
        let Some(h) = mean_curvature(ctx, bands, &nbrs, w) else { continue };
        let p = t.points[w as usize];
        if near(p, wa) <= near(p, wb) {
            sa += h;
            na += 1;
        } else {
            sb += h;
            nb += 1;
        }
    }
    (na > 0 && nb > 0).then(|| (sa / na as f64 - sb / nb as f64).abs() * FACE_UNIT)
}

/// Seam dihedrals of the declared creases inside named regions (sa 8.3: mean and 10th percentile
/// along the seam): edges with both ends on declared creases and in the region's core. The upper
/// lid's crease (`lid_upper`) is read on the crease loop's own line (`lid.upper.crease.<side>` at
/// weight 1), so the declared strips beside it (whose vertices are all crease-weighted) do not
/// dilute it; `lid_margin` is the lid margin's lip (rim and front, both lids).
pub(crate) fn crease_seams(ctx: &Ctx, rows: &mut Vec<Row>, not_present: &mut Vec<String>) -> Value {
    let bands = Bands::new(ctx);
    if bands.crease.is_empty() {
        not_present.push("crease seams: the mesh declares no creases".into());
        return json!({ "note": "not present: the mesh declares no creases" });
    }
    let mut out = Vec::new();
    // (name, groups, sided, line): a `line` region is a seam's own vertices (weight 1 in a group
    // laid on the seam's loop), so only the seam's edges are read, not the declared strip beside it.
    let table: [(&str, &[&str], bool, bool); 5] = [
        ("lid_upper", &["lid.upper.crease.{side}"], true, true),
        ("lid_margin", &["lid.upper.{side}", "lid.lower.{side}"], true, false),
        ("lid_lower", &["lid.lower.{side}"], true, false),
        ("nose_pad", &["nose"], false, false),
        ("lip", &["lip.upper", "lip.lower"], false, false),
    ];
    for (name, groups, sided, line) in table {
        let sides: &[&str] = if sided { &["left", "right"] } else { &[""] };
        for side in sides {
            let label = if sided { format!("{name}.{side}") } else { name.to_string() };
            let core: BTreeSet<u32> = groups
                .iter()
                .filter_map(|g| {
                    let name = g.replace("{side}", side);
                    if line {
                        ctx.input.groups.get(&name).map(|l| l.iter().filter(|x| x.1 >= 0.999).map(|x| x.0).collect::<BTreeSet<u32>>())
                    } else {
                        ctx.core(&name)
                    }
                })
                .flatten()
                .collect();
            let wcore = bands.welded(core.into_iter());
            let mut d: Vec<f64> = bands
                .topo
                .edges
                .keys()
                .filter(|e| bands.crease.contains(&e.0) && bands.crease.contains(&e.1) && wcore.contains(&e.0) && wcore.contains(&e.1))
                .filter_map(|e| bands.topo.dihedral(*e))
                .collect();
            if d.is_empty() {
                not_present.push(format!("crease seam {label}: no declared crease edge in its region"));
                continue;
            }
            d.sort_by(f64::total_cmp);
            let mean = d.iter().sum::<f64>() / d.len() as f64;
            let p10 = d[((d.len() - 1) as f64 * 0.1).round() as usize];
            rows.push(Row::new(format!("crease.{label}.seam_dihedral_mean_deg"), Some(mean)));
            rows.push(Row::new(format!("crease.{label}.seam_dihedral_p10_deg"), Some(p10)));
            out.push(json!({ "crease": label, "edges": d.len(), "mean_deg": r4(mean), "p10_deg": r4(p10) }));
        }
    }
    json!({ "definition": "per declared crease region: dihedral angles of the edges with both ends on declared creases and in the region's core; mean and 10th percentile", "creases": out })
}

pub(crate) fn measure(ctx: &Ctx, rows: &mut Vec<Row>, marks: &mut Vec<Mark>, not_present: &mut Vec<String>) -> Value {
    let grid = PointGrid::new(&ctx.local, ctx.skin_vertices.iter().copied(), 0.05);
    // Targets: the skin and the ears (an ear junction crosses onto the ear).
    let mut tris = ctx.input.skin.clone();
    for (_, t) in &ctx.input.ears {
        tris.extend(t.iter().copied());
    }
    let caster = thrum_gen_mesh::analysis::RayCaster::new(&ctx.local, &tris);
    let bands = Bands::new(ctx);
    let mut out = Vec::new();
    let mut absent = Vec::new();
    for j in &ctx.input.junctions {
        let sides: &[&str] = if j.sided { &["left", "right"] } else { &[""] };
        for side in sides {
            let label = if j.sided { format!("{}.{side}", j.name) } else { j.name.clone() };
            // Alternatives in order: the first pair of present regions whose junction can be read.
            let a_alts: Vec<_> = j.a.iter().filter_map(|alt| region(ctx, alt, side)).collect();
            let b_alts: Vec<_> = j.b.iter().filter_map(|alt| region(ctx, alt, side)).collect();
            let mut result: Result<Value, String> = Err(if a_alts.is_empty() {
                format!("junction {label}: region A ({}) not present", expand(&j.a[0], side).join(" + "))
            } else {
                format!("junction {label}: region B ({}) not present", expand(&j.b[0], side).join(" + "))
            });
            let mut first_err: Option<String> = None;
            'pairs: for ra in &a_alts {
                for rb in &b_alts {
                    match one(ctx, j, &label, ra.clone(), rb.clone(), rows, marks, &grid, &caster, &bands) {
                        Ok(v) => {
                            result = Ok(v);
                            break 'pairs;
                        }
                        Err(e) => {
                            first_err.get_or_insert(e);
                        }
                    }
                }
            }
            if let (Err(_), Some(e)) = (&result, first_err) {
                result = Err(e);
            }
            match result {
                Ok(v) => out.push(v),
                Err(why) => {
                    absent.push(why.clone());
                    not_present.push(why);
                }
            }
        }
    }
    json!({
        "definition": "per region pair: junction points (shared core vertices, else midpoints of the closest vertex pairs); across each, the skin's outer envelope h(s) for s in [-0.12, 0.12] head widths along the A-to-B direction, read by rays along -n; valley_depth = largest depth below the profile's upper convex hull; valley_width = extent where the depth exceeds half of it; valley_radius = delta / (largest concave turn between chords delta long) within the valley, delta = max(0.015, 2 median edges); max_turn per head width; curvature_jump = largest change of curvature across 2 delta. Per junction: medians, the minimum valley radius, crease_deg = largest concentrated concave turn 1.5 (turn(delta) - turn(3 delta)/3) at a valley (gated unless the design declares a crease) and the worst point",
        "junctions": out,
        "not_present": absent,
    })
}
