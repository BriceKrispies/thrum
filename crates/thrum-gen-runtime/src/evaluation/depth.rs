//! Depth relationships: how far forward the face's features stand, and the relief across it.
//!
//! * `forward`: the forward coordinate (head widths from the eye centres) of the eyes' front
//!   (centre plus radius along the gaze, the foremost eye), the brow (`brow.*.peak`), the cheek
//!   (`cheek.*.peak`), `stop`, `muzzle.root`, `nose.tip`, `lip.front` and `chin`, each also as a
//!   fraction of the muzzle's lead, `(x - eye front) / (nose tip - eye front)`, and the features
//!   ordered back to front. Sided landmarks are averaged over the sides present.
//! * `relief`: from the front, the forward coordinate of the first surface (skin or eye) on lines
//!   along the forward axis at lateral offsets -0.7 to 0.7 head widths in steps of 0.01, through the
//!   eyes' height and through the muzzle root's (the `muzzle.root` landmark, else halfway from the
//!   eyes down to the nose tip); `null` where a line misses the head. Drawn on the sheet.
//!
//! None of these is gated: what order is right depends on the design. They are there to compare a
//! head with its earlier self and with the reference's reading.

use super::{r4, Ctx};
use serde_json::{json, Value};

fn avg(ctx: &Ctx, names: &[&str]) -> Option<[f64; 3]> {
    let pts: Vec<[f64; 3]> = names.iter().filter_map(|n| ctx.lm.get(*n).copied()).collect();
    (!pts.is_empty()).then(|| super::scale(pts.iter().fold([0.0; 3], |m, p| super::add(m, *p)), 1.0 / pts.len() as f64))
}

pub(crate) fn measure(ctx: &Ctx, not_present: &mut Vec<String>) -> (Value, Vec<super::ReliefLine>) {
    let eye_front =
        ctx.eyes.iter().map(|e| super::add(e.centre, super::scale(e.gaze, e.radius))[2]).fold(None, |m: Option<f64>, v| Some(m.map_or(v, |m| m.max(v))));
    let features: Vec<(&str, Option<f64>)> = vec![
        ("eye_front", eye_front),
        ("brow", avg(ctx, &["brow.left.peak", "brow.right.peak"]).map(|p| p[2])),
        ("cheek", avg(ctx, &["cheek.left.peak", "cheek.right.peak"]).map(|p| p[2])),
        ("stop", avg(ctx, &["stop"]).map(|p| p[2])),
        ("muzzle_root", avg(ctx, &["muzzle.root"]).map(|p| p[2])),
        ("nose_tip", avg(ctx, &["nose.tip"]).map(|p| p[2])),
        ("lip_front", avg(ctx, &["lip.front"]).map(|p| p[2])),
        ("chin", avg(ctx, &["chin"]).map(|p| p[2])),
    ];
    let nose = features[5].1;
    let lead = match (eye_front, nose) {
        (Some(e), Some(n)) if (n - e).abs() > 1e-6 => Some((e, n - e)),
        _ => None,
    };
    let mut present: Vec<(&str, f64)> = Vec::new();
    let mut rows = Vec::new();
    for (name, v) in &features {
        match v {
            Some(x) => {
                present.push((name, *x));
                rows.push(json!({ "feature": name, "fwd_hw": r4(*x), "fraction_of_muzzle_lead": lead.map(|(e, l)| r4((x - e) / l)) }));
            }
            None => {
                not_present.push(format!("depth feature {name}: its landmark is missing"));
                rows.push(json!({ "feature": name, "fwd_hw": null, "note": "not present" }));
            }
        }
    }
    present.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(b.0)));
    // Relief lines.
    let eye_up = if ctx.eyes.is_empty() { 0.0 } else { ctx.eyes.iter().map(|e| e.centre[1]).sum::<f64>() / ctx.eyes.len() as f64 };
    let root_up = ctx
        .lm
        .get("muzzle.root")
        .map(|p| (p[1], "muzzle.root"))
        .or_else(|| ctx.lm.get("nose.tip").map(|p| ((p[1] + eye_up) / 2.0, "halfway from the eyes to nose.tip")));
    let mut lines = vec![("eyes".to_string(), eye_up, "the eye centres' height")];
    match root_up {
        Some((u, src)) => lines.push(("muzzle_root".to_string(), u, src)),
        None => not_present.push("relief through the muzzle root: no muzzle.root or nose.tip landmark".into()),
    }
    let eye_tris: usize = ctx.input.skin.len();
    let mut relief = Vec::new();
    let mut relief_json = Vec::new();
    for (name, up, src) in &lines {
        let samples: Vec<(f64, f64, bool)> = (0..=140)
            .map(|i| {
                let lat = -0.7 + 0.01 * i as f64;
                match ctx.face_caster.first_hit([lat, *up, 3.0], [0.0, 0.0, -1.0], 6.0) {
                    Some((t, tri)) => (lat, 3.0 - t, tri >= eye_tris),
                    None => (lat, f64::NAN, false),
                }
            })
            .collect();
        relief_json.push(json!({
            "line": name, "up_hw": r4(*up), "height_from": src,
            "lat_hw": { "from": -0.7, "to": 0.7, "step": 0.01 },
            "fwd_hw": samples.iter().map(|s| if s.1.is_nan() { Value::Null } else { json!(r4(s.1)) }).collect::<Vec<_>>(),
            "on_eye": samples.iter().map(|s| s.2).collect::<Vec<_>>(),
        }));
        relief.push((name.clone(), *up, samples));
    }
    (
        json!({
            "definition": "forward coordinates (head widths from the eye centres) of the eyes' front, brow, cheek, stop, muzzle root, nose tip, lip front and chin, each also as (x - eye front)/(nose tip - eye front); relief = the first surface's forward coordinate on lines along the forward axis at lat -0.7..0.7 (step 0.01) through the eyes' height and the muzzle root's. Not gated.",
            "forward": rows,
            "order_back_to_front": present.iter().map(|p| p.0).collect::<Vec<_>>(),
            "relief": relief_json,
        }),
        relief,
    )
}
