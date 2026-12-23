//! `motion.collide`: the self-collision correction and the penetration left in, per sampled
//! time (docs/motion-evaluation.md section 6.7), the proxies in world space at a time for an
//! overlay, and the cost of a solve.

use super::motion_frame_cmds::load;
use super::motion_obs::{analysis_base, num, sample_for, thresholds_of, thresholds_param};
use super::motion_support::{header, tidy};
use super::{def, opt, with_call_art, CommandSpec, Params, Ty};
use crate::session::Session;
use serde_json::{json, Value};
use thrum_gen_core::Result;
use thrum_gen_observe::constants::STEP_S;
use thrum_gen_perform::{sample_channels, solve_into, Frame};

fn median(v: &mut [f32]) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f32::total_cmp);
    v[v.len() / 2]
}

fn motion_collide(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let l = load(s, p, false)?;
        let th = thresholds_of(p)?;
        let step = match p.f32("rate") {
            Some(r) if r > 0.0 => 1.0 / r,
            _ => th.get(STEP_S),
        };
        let c = l.compiled.compiled.clone();
        let set = sample_for(s, &l.compiled.key, &l.sel.perf, &l.compiled.compiled, 0.0, c.duration(), step)?;
        let art = c.articulation();
        let reference = art.reference_length.max(1e-6);
        let mut samples = Vec::new();
        let mut worst: (f32, String, f32) = (0.0, String::new(), 0.0);
        let mut pair_max: std::collections::BTreeMap<String, (f32, f32)> = std::collections::BTreeMap::new();
        let mut corr_max: std::collections::BTreeMap<String, f32> = std::collections::BTreeMap::new();
        for (i, frame) in set.frames.iter().enumerate() {
            let t = set.times[i].t;
            let pens = c.self_penetrations(frame, 0.0);
            let corr = c.collide_correction(t);
            for (name, v) in &corr {
                let e = corr_max.entry(name.clone()).or_insert(0.0);
                *e = e.max(v.abs());
            }
            let max_over = pens.first().map_or(0.0, |x| x.over);
            let total: f32 = pens.iter().map(|x| x.over.max(0.0)).sum();
            for x in &pens {
                let e = pair_max.entry(format!("{}|{}", x.a, x.b)).or_insert((0.0, t));
                if x.over > e.0 {
                    *e = (x.over, t);
                }
            }
            if max_over > worst.0 {
                worst = (max_over, pens.first().map(|x| format!("{}|{}", x.a, x.b)).unwrap_or_default(), t);
            }
            samples.push(json!({
                "t": num(t),
                "max_over_l": num(max_over / reference),
                "sum_over_l": num(total / reference),
                "pairs": pens.iter().take(4).map(|x| json!({ "a": x.a, "b": x.b, "over_l": num(x.over / reference), "depth_l": num(x.depth / reference) })).collect::<Vec<_>>(),
                "correction": corr.iter().filter(|(_, v)| v.abs() > 1e-6).map(|(n, v)| (n.clone(), num(*v))).collect::<serde_json::Map<_, _>>(),
            }));
        }
        let mut result = header(&l.path, &l.sel, p.str("creature"), Some(&l.compiled), false);
        result.insert("collide".into(), json!(c.collide_options()));
        result.insert("reference_length".into(), json!(reference));
        result.insert("samples".into(), json!(samples));
        let mut pairs: Vec<_> = pair_max.into_iter().collect();
        pairs.sort_by(|a, b| b.1 .0.total_cmp(&a.1 .0));
        result.insert(
            "summary".into(),
            json!({
                "max_over_l": num(worst.0 / reference), "worst_pair": worst.1, "worst_t": num(worst.2),
                "correction_max": corr_max.iter().map(|(k, v)| (k.clone(), num(*v))).collect::<serde_json::Map<_, _>>(),
                "pairs": pairs.iter().take(12).map(|(k, (o, t))| json!({ "pair": k, "max_over_l": num(o / reference), "at_s": num(*t) })).collect::<Vec<_>>(),
            }),
        );
        if let Some(t) = p.f32("proxies_at") {
            let cf = sample_channels(&c, t);
            let mut frame = Frame::default();
            solve_into(&mut frame, &c, &cf, &[]);
            result.insert("proxies".into(), json!(c.proxies_world(&frame)));
            result.insert("root".into(), json!({ "translation": frame.root.translation, "rotation": frame.root.rotation }));
        }
        if p.bool_or("bench", false) {
            let reps = 5usize;
            let mut per_frame = Vec::new();
            let mut frame = Frame::default();
            for (i, _) in set.frames.iter().enumerate() {
                let cf = sample_channels(&c, set.times[i].t);
                solve_into(&mut frame, &c, &cf, &[]);
                let mut best = f32::MAX;
                for _ in 0..reps {
                    let t0 = std::time::Instant::now();
                    solve_into(&mut frame, &c, &cf, &[]);
                    best = best.min(t0.elapsed().as_secs_f32() * 1000.0);
                }
                per_frame.push(best);
            }
            let worst_ms = per_frame.iter().copied().fold(0.0f32, f32::max);
            let mean = per_frame.iter().sum::<f32>() / per_frame.len().max(1) as f32;
            let mut sorted = per_frame.clone();
            result
                .insert("solve_ms".into(), json!({ "median": num(median(&mut sorted)), "worst": num(worst_ms), "mean": num(mean), "frames": per_frame.len() }));
        }
        Ok(tidy(Value::Object(result)))
    })
}

pub fn specs() -> Vec<CommandSpec> {
    let mut d = analysis_base();
    d.push(thresholds_param());
    d.extend([
        def("rate", Ty::F64, "60", "Sampling rate in Hz."),
        opt("proxies_at", Ty::F64, "A time: also returns the collision proxies in world space at it, as an overlay input."),
        def("bench", Ty::Bool, "false", "Also time the pose solve per sampled frame (median and worst, milliseconds)."),
    ]);
    vec![CommandSpec::new(
        "motion.collide",
        "The self-collision correction and what penetration is left: per sampled time the correction deltas, the pairs of collision proxies still overlapping beyond their allowance, and with `bench` the cost of a solve. Compile with `layers: \"all;collide=1\"` to turn the correction on.",
        d,
        "`{...header}`, `collide`, `samples`, `summary`, `proxies`, `solve_ms`.",
        motion_collide,
    )]
}
