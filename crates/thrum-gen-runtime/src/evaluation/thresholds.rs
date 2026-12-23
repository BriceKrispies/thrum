//! The one table of bands the evaluation gates on, and the classification derived from it
//! (docs/sculptural-anatomy.md section 8.10).
//!
//! A row's key is matched against each entry's pattern (`*` one dot-separated segment, `**` any
//! number of segments, `x_*` any segment starting `x_`); the first matching entry applies. A row no
//! entry matches, or one marked `ungated` by its measure (a junction designed as a crease, say), is
//! reported without a verdict. Each entry names the check it feeds: `V` valid, `A` attached, `I`
//! integrated, `M` matching, or informative (a band to read against, not gated). Its `tol` is how
//! far outside the band a value may lie before it scores 0 in the coherence score.

use super::{r4, Row};
use serde_json::{json, Value};

/// Which check an entry feeds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gate {
    /// V: the geometry is valid.
    Validity,
    /// A: every junction and enclosure is within band (the parts are attached, not placed).
    Attached,
    /// I: the surface is integrated (tangent continuity, outline structure).
    Integrated,
    /// M: the head matches the reference.
    Match,
    /// Reported against the band, not gated.
    Informative,
}

impl Gate {
    pub fn name(self) -> &'static str {
        match self {
            Gate::Validity => "validity",
            Gate::Attached => "attached",
            Gate::Integrated => "integrated",
            Gate::Match => "match",
            Gate::Informative => "informative",
        }
    }
    pub fn is_coherence(self) -> bool {
        matches!(self, Gate::Attached | Gate::Integrated)
    }
}

/// One band: the value must lie in `[low, high]`.
#[derive(Clone, Copy, Debug)]
pub struct Threshold {
    pub pattern: &'static str,
    pub gate: Gate,
    pub low: f64,
    pub high: f64,
    /// Distance outside the band at which the coherence score of the row reaches 0.
    pub tol: f64,
    pub unit: &'static str,
    pub why: &'static str,
}

const INF: f64 = f64::INFINITY;
use Gate::{Attached as A, Informative as N, Integrated as I, Match as M, Validity as V};

/// The bands. Keep each one's reason next to it. `sa` cites docs/sculptural-anatomy.md.
pub const THRESHOLDS: &[Threshold] = &[
    // ---------------------------------------------------------------- V: validity of the head's skin
    Threshold { pattern: "validity.skin.degenerate_faces", gate: V, low: 0.0, high: 0.0, tol: 1.0, unit: "faces", why: "a face with no area has no normal: shading and every surface measure break on it" },
    Threshold { pattern: "validity.skin.non_manifold_edges", gate: V, low: 0.0, high: 0.0, tol: 1.0, unit: "edges", why: "an edge of three or more faces is not a surface" },
    Threshold { pattern: "validity.skin.non_manifold_vertices", gate: V, low: 0.0, high: 0.0, tol: 1.0, unit: "vertices", why: "two fans touching at a vertex pinch the surface to a point" },
    Threshold { pattern: "validity.skin.inconsistent_winding", gate: V, low: 0.0, high: 0.0, tol: 1.0, unit: "edges", why: "a face wound against its neighbours has its normal flipped" },
    Threshold { pattern: "validity.skin.unexpected_boundary_edges", gate: V, low: 0.0, high: 0.0, tol: 1.0, unit: "edges", why: "the skin is closed except where it continues into the neck; any other open edge is a hole" },
    Threshold { pattern: "validity.skin.sliver_fraction", gate: V, low: 0.0, high: 0.02, tol: 0.02, unit: "share of faces", why: "a few slivers at poles are harmless; more than 2 % means a collapsed or badly placed region" },
    Threshold { pattern: "validity.skin.self_crossings", gate: V, low: 0.0, high: 0.0, tol: 1.0, unit: "triangle pairs", why: "sa 8.10 V: no self-intersections on the head (crossings within one shell; between shells is assembly)" },
    Threshold { pattern: "validity.skin.max_undeclared_fold_deg", gate: V, low: 0.0, high: 35.0, tol: 35.0, unit: "degrees", why: "sa 8.10 V: no fold over 35 degrees outside declared seams and their one-ring" },
    Threshold { pattern: "validity.skin.inside_eye_vertices", gate: V, low: 0.0, high: 0.0, tol: 1.0, unit: "vertices", why: "sa 8.10 V: no skin vertex inside 1.01 eye radii of an eye centre (the skin passes through the ball)" },
    Threshold { pattern: "validity.figure.**", gate: N, low: 0.0, high: 0.0, tol: 1.0, unit: "count", why: "the whole figure is reported for context; its quality is `qc`'s, not this head evaluation's" },
    // ---------------------------------------------------------------- A: attached
    Threshold { pattern: "assembly.skin_shells", gate: A, low: 0.0, high: 1.0, tol: 1.0, unit: "shells", why: "an integrated head is one continuous skin; separate closed shells are parts placed on each other" },
    Threshold { pattern: "assembly.shell_crossings", gate: A, low: 0.0, high: 0.0, tol: 20.0, unit: "triangle pairs", why: "shells passing through each other are primitives pushed together, meeting at an intersection crease" },
    Threshold { pattern: "eye.*.enclosure", gate: A, low: 0.30, high: 0.70, tol: 0.2, unit: "fraction", why: "sa 10.1c: lids and orbit cover 30-70 % of the front hemisphere's cosine-weighted area; 0 is a bare ball, 1 a shut eye" },
    Threshold { pattern: "eye.*.margin_gap_max", gate: A, low: 0.0, high: 0.06, tol: 0.06, unit: "eye radii", why: "sa 8.1, 10.1c: the lid margin sits on the ball all round (outside the inner canthus); a larger gap is lid lining, or face standing over the ball off the margin, seen between the ball and the skin covering it" },
    Threshold { pattern: "eye.*.canthus_gap_max", gate: N, low: 0.0, high: INF, tol: 1.0, unit: "eye radii", why: "sa 8.1: the margin's gap within 30 degrees of the inner canthus, reported: the corner is a recess on every eye (the dog reference's tear-duct notch)" },
    Threshold { pattern: "eye.*.ring_max", gate: A, low: 0.0, high: 0.08, tol: 0.08, unit: "eye radii", why: "sa 8.1, 10.1c: no collar round the lids (skin rising out of the dome and falling again within 1.6 radii of the gaze axis): a disc's edge, or a face built up round a sunk eye" },
    Threshold { pattern: "eye.*.trench_max", gate: A, low: 0.0, high: 0.08, tol: 0.08, unit: "eye radii", why: "sa 8.1, 10.1c: no hollow round the lids within 1.6 radii of the gaze axis: the socket is behind the lid sheet, not a visible trench" },
    Threshold { pattern: "eye.*.dome_rise", gate: N, low: 0.0, high: INF, tol: 0.5, unit: "eye radii", why: "sa 8.2: positive when the eye region stands proud of the face round it, as on the dog reference; a deep-set eye under a brow by design reads negative" },
    Threshold { pattern: "eye.*.collar_fraction", gate: N, low: 0.0, high: 0.5, tol: 0.25, unit: "share of meridians", why: "this harness: a ring or trench in the profile out to 2 radii (the face's own forms count); ring_max and trench_max are gated" },
    Threshold { pattern: "eye.*.proud_*", gate: N, low: -INF, high: INF, tol: 0.5, unit: "eye radii", why: "sa 8.2 proud depth by sector; not gated since step 4: an eye wrapped by its lids under a low dome stands proud of the skin 1.05-1.4 radii out (the dog reference reads 0.4-0.7), a sunk eye reads low" },
    Threshold { pattern: "eye.*.rim_coverage", gate: N, low: 0.75, high: 1.0, tol: 0.25, unit: "share of meridians", why: "skin hugging the ball round its rim; the enclosure fraction is what is gated" },
    Threshold { pattern: "eye.*.visible_*", gate: N, low: 0.0, high: 0.3, tol: 0.3, unit: "share of the sphere", why: "how much of the ball a view sees; depends on the design's eye size and opening" },
    Threshold { pattern: "junction.**.band_width_fu", gate: A, low: 0.25, high: INF, tol: 0.25, unit: "face units", why: "sa 8.10 A: a junction's band is at least half its declared width (defaults 0.5-1.1 face units, so at least 0.25); regions on separate shells have no band at all (width 0)" },
    Threshold { pattern: "junction.lid_lower_cheek.*.normal_jump_deg", gate: A, low: 0.0, high: 12.0, tol: 15.0, unit: "degrees", why: "sa 10.1f: the lower lid runs into the cheek with no edge over 12 degrees inside the band" },
    Threshold { pattern: "junction.**.normal_jump_deg", gate: A, low: 0.0, high: 15.0, tol: 15.0, unit: "degrees", why: "sa 10.1e, 10.2a, 10.2c: no edge inside a junction's band turns more than 15 degrees (declared crease edges excluded)" },
    Threshold { pattern: "junction.orbit_face.*.valley_fu", gate: A, low: -INF, high: 0.05, tol: 0.1, unit: "face units", why: "sa 10.1e: no trench round the eye: the seam sinks by at most 0.05 face units (the dome's seam is convex and reads its own convexity, about -W^2/4R, negative; a collar is read on the radial profile, eye.*.ring_max)" },
    Threshold { pattern: "junction.**.valley_fu", gate: N, low: -0.05, high: 0.05, tol: 0.1, unit: "face units", why: "sa 8.3 valley at the seam; its sign is the junction's declaration, which the form does not export yet" },
    Threshold { pattern: "junction.**.curvature_jump_fu", gate: N, low: 0.0, high: INF, tol: 1.0, unit: "per face unit", why: "sa 8.3 curvature jump across an exported band (mean curvature times the face unit); reported, not gated" },
    Threshold { pattern: "junction.**.crease_deg", gate: A, low: 0.0, high: 12.0, tol: 30.0, unit: "degrees", why: "this harness: across a junction the outer envelope may form a valley but its turn should be spread over a blend; a corner concentrating more than 12 degrees at one line is the intersection crease of two volumes (it sees primitives pushed into each other, which the edge dihedral cannot)" },
    Threshold { pattern: "junction.**.valley_depth_hw", gate: N, low: 0.0, high: 0.03, tol: 0.03, unit: "head widths", why: "depth of the outer envelope below its upper hull across the junction" },
    Threshold { pattern: "junction.**.valley_radius_hw", gate: N, low: 0.02, high: INF, tol: 0.02, unit: "head widths", why: "tightest concave turn radius at the valley; scale dependent" },
    Threshold { pattern: "crease.lid_upper.*.seam_dihedral_mean_deg", gate: A, low: 25.0, high: INF, tol: 25.0, unit: "degrees", why: "sa 10.1f: the declared upper lid crease holds: its seam turns at least 25 degrees" },
    Threshold { pattern: "crease.nose_pad.seam_dihedral_mean_deg", gate: A, low: 30.0, high: INF, tol: 30.0, unit: "degrees", why: "sa 10.2c: the pad edge is a crease of at least 30 degrees" },
    Threshold { pattern: "crease.**", gate: N, low: 0.0, high: INF, tol: 1.0, unit: "degrees", why: "sa 8.3 seam dihedral percentiles" },
    // ---------------------------------------------------------------- I: integrated
    Threshold { pattern: "continuity.tangent_share", gate: I, low: 0.995, high: 1.0, tol: 0.02, unit: "share of edges", why: "sa 10.4: at least 99.5 % of the edges outside declared seams and their one-ring turn by 20 degrees or less" },
    Threshold { pattern: "sharpness.undeclared_length_hw", gate: N, low: 0.0, high: 0.25, tol: 0.25, unit: "head widths", why: "total length of undeclared edges over 35 degrees (fold-backs over 150 excluded), with clusters on the sheet" },
    Threshold { pattern: "sharpness.undeclared_p99_deg", gate: N, low: 0.0, high: 20.0, tol: 20.0, unit: "degrees", why: "99th percentile of the undeclared dihedrals; resolution dependent" },
    Threshold { pattern: "silhouette.*.notch_radius_hw", gate: I, low: 0.02, high: INF, tol: 0.015, unit: "head widths", why: "this harness: the tightest concave turn of the head's outline at a notch deeper than 0.02 head widths (not at a declared crease, nor at the skin's cut above the neck); tighter is two outlines meeting" },
    Threshold { pattern: "silhouette.*.inflections", gate: N, low: 0.0, high: INF, tol: 1.0, unit: "count", why: "sa 8.5 inflection count; the excess over the primary form needs the form's primary-only surface, which it does not export yet" },
    Threshold { pattern: "silhouette.*.negative_space_hw2", gate: N, low: 0.0, high: INF, tol: 1.0, unit: "head widths squared", why: "sa 8.6 area between the outline and its convex hull" },
    Threshold { pattern: "silhouette.top.muzzle_waist_hw", gate: N, low: 0.0, high: 0.03, tol: 0.03, unit: "head widths", why: "sa 8.6 / headform top_view.muzzle_waist band" },
    Threshold { pattern: "silhouette.*.convexity", gate: N, low: 0.85, high: 1.0, tol: 0.15, unit: "area over hull area", why: "design dependent (a long muzzle lowers it)" },
    // ---------------------------------------------------------------- M: match (only with a reference)
    Threshold { pattern: "match.landmark_rms_frac", gate: M, low: 0.0, high: 0.02, tol: 0.02, unit: "image heights", why: "face landmarks (ears excluded) within 2 % of the image height of the reference's (25 px on a 1254 px target)" },
    Threshold { pattern: "match.head_iou", gate: M, low: 0.8, high: 1.0, tol: 0.2, unit: "IoU", why: "the clay head's mask covers the reference head region with IoU 0.8 (a fur-free model against a furred image cannot reach 1)" },
    Threshold { pattern: "match.contour_mean_frac", gate: M, low: 0.0, high: 0.012, tol: 0.012, unit: "image heights", why: "mean distance of the reference head outline to the model's within 1.2 % of the image height (15 px on the target)" },
];

/// A row with its band and verdict.
#[derive(Clone, Debug)]
pub struct Checked {
    pub row: Row,
    pub threshold: Option<&'static Threshold>,
    /// `Some(pass)` when gated.
    pub pass: Option<bool>,
}

impl Checked {
    pub fn gate(&self) -> Gate {
        match (self.threshold, self.row.ungated) {
            (Some(t), None) => t.gate,
            _ => Gate::Informative,
        }
    }

    /// `clamp(1 - excess / tol, 0, 1)` for a row with a band and a value.
    pub fn score(&self) -> Option<f64> {
        let t = self.threshold?;
        let v = self.row.value?;
        let excess = if v < t.low {
            t.low - v
        } else if v > t.high {
            v - t.high
        } else {
            0.0
        };
        Some((1.0 - excess / t.tol.max(1e-12)).clamp(0.0, 1.0))
    }

    pub fn to_json(&self) -> Value {
        json!({
            "key": self.row.key,
            "value": self.row.value.map(r4),
            "band": self.threshold.map(|t| json!([finite(t.low), finite(t.high)])),
            "unit": self.threshold.map(|t| t.unit),
            "gate": self.gate().name(),
            "pass": self.pass,
            "score": if self.pass.is_some() { self.score().map(r4) } else { None },
            "in_band": self.in_band(),
            "ungated": self.row.ungated,
        })
    }

    pub fn in_band(&self) -> Option<bool> {
        let t = self.threshold?;
        self.row.value.map(|v| v >= t.low - 1e-12 && v <= t.high + 1e-12)
    }
}

fn finite(v: f64) -> Value {
    if v.is_finite() {
        json!(v)
    } else {
        Value::Null
    }
}

/// Whether `key` matches `pattern` (`*` one segment, `**` any number, `x_*` a segment starting `x_`).
pub fn matches(pattern: &str, key: &str) -> bool {
    fn seg(p: &str, k: &str) -> bool {
        p == "*" || p == k || (p.len() > 1 && p.ends_with('*') && k.starts_with(&p[..p.len() - 1]))
    }
    fn go(p: &[&str], k: &[&str]) -> bool {
        match (p.first(), k.first()) {
            (None, None) => true,
            (Some(&"**"), _) => go(&p[1..], k) || (!k.is_empty() && go(p, &k[1..])),
            (Some(a), Some(b)) => seg(a, b) && go(&p[1..], &k[1..]),
            _ => false,
        }
    }
    let p: Vec<&str> = pattern.split('.').collect();
    let k: Vec<&str> = key.split('.').collect();
    go(&p, &k)
}

pub fn lookup(key: &str) -> Option<&'static Threshold> {
    THRESHOLDS.iter().find(|t| matches(t.pattern, key))
}

/// Applies the table to rows.
pub fn check(rows: &[Row]) -> Vec<Checked> {
    rows.iter()
        .map(|r| {
            let t = lookup(&r.key);
            let gated = t.is_some_and(|t| t.gate != Gate::Informative) && r.ungated.is_none();
            let pass = match (gated, t) {
                (true, Some(t)) => r.value.map(|v| v >= t.low - 1e-12 && v <= t.high + 1e-12),
                _ => None,
            };
            Checked { row: r.clone(), threshold: t, pass }
        })
        .collect()
}

/// Gated rows of a check: count, passing, failing keys.
fn block(rows: &[Checked], gate: Gate) -> (usize, usize, Vec<String>) {
    let gated: Vec<&Checked> = rows.iter().filter(|c| c.gate() == gate && c.pass.is_some()).collect();
    let failing: Vec<String> = gated.iter().filter(|c| c.pass == Some(false)).map(|c| c.row.key.clone()).collect();
    (gated.len(), gated.len() - failing.len(), failing)
}

/// Classes, worst first.
pub const CLASSES: [&str; 5] = ["invalid", "disconnected", "incoherent", "coherent_different", "coherent_matching"];

/// The summary (sa 8.10). Checks: V (every validity row passes), R (recognisable: given by the
/// caller), A and I (every attached / integrated row passes), M (every match row passes; false
/// without a reference). Class: not V `invalid`; R and not A `disconnected`; not A or not I
/// `incoherent`; not M `coherent_different`; else `coherent_matching`. Coherence score `C` = mean
/// over the A and I checks of `clamp(1 - excess / tol, 0, 1)`, a check being the gated rows of one
/// subject (an eye, a junction, the assembly, a view) and scoring its worst row.
pub fn summarize(rows: &[Checked], recognisable: (bool, Vec<String>)) -> Value {
    let (vn, vp, vf) = block(rows, Gate::Validity);
    let (an, ap, af) = block(rows, Gate::Attached);
    let (inn, ip, ifl) = block(rows, Gate::Integrated);
    let (mn, mp, mf) = block(rows, Gate::Match);
    // Checks: the gated attached and integrated rows grouped by subject (the key without its last
    // segment: one eye, one junction, the assembly, one view); a check scores its worst row.
    let mut checks: std::collections::BTreeMap<String, f64> = std::collections::BTreeMap::new();
    for c in rows.iter().filter(|c| c.gate().is_coherence() && c.pass.is_some()) {
        let Some(sc) = c.score() else { continue };
        let subject = c.row.key.rsplit_once('.').map_or(c.row.key.as_str(), |x| x.0).to_string();
        let e = checks.entry(subject).or_insert(1.0);
        *e = e.min(sc);
    }
    let c = if checks.is_empty() { 0.0 } else { checks.values().sum::<f64>() / checks.len() as f64 };
    let check_scores: serde_json::Map<String, Value> = checks.iter().map(|(k, v)| (k.clone(), json!(r4(*v)))).collect();
    let (v, a, i, m) = (vf.is_empty(), af.is_empty() && an > 0, ifl.is_empty() && inn > 0, mn > 0 && mf.is_empty());
    let r = recognisable.0;
    let class = if !v {
        "invalid"
    } else if r && !a {
        "disconnected"
    } else if !a || !i {
        "incoherent"
    } else if !m {
        "coherent_different"
    } else {
        "coherent_matching"
    };
    let mut failing: Vec<String> = af.clone();
    failing.extend(ifl.iter().cloned());
    json!({
        "class": class,
        "verdict": class.replace('_', " "),
        "checks": { "valid": v, "recognisable": r, "attached": a, "integrated": i, "matching": m },
        "recognisable_missing": recognisable.1,
        "validity": { "result": if v { "pass" } else { "fail" }, "gated": vn, "passing": vp, "failing": vf },
        "coherence": {
            "score": r4(c), "coherent": a && i, "gated": an + inn, "passing": ap + ip, "failing": failing,
            "attached": { "gated": an, "passing": ap, "failing": af },
            "integrated": { "gated": inn, "passing": ip, "failing": ifl },
            "check_scores": check_scores,
            "score_definition": "mean over the attached and integrated checks (rows grouped by subject: one eye, one junction, the assembly, one view) of the check's worst clamp(1 - excess/tol, 0, 1), excess the distance outside the band",
        },
        "match": if mn > 0 { json!({ "result": if m { "pass" } else { "fail" }, "gated": mn, "passing": mp, "failing": mf }) } else { json!({ "result": "no reference", "note": "without a reference the match check is false, so a coherent head classes as coherent_different" }) },
    })
}

pub fn table_json() -> Value {
    json!(THRESHOLDS
        .iter()
        .map(|t| json!({ "pattern": t.pattern, "gate": t.gate.name(), "band": [finite(t.low), finite(t.high)], "tol": t.tol, "unit": t.unit, "why": t.why }))
        .collect::<Vec<_>>())
}
