//! The `contact.self_penetration` validator (docs/motion-authoring.md section 3.7): per pair of
//! collision proxies (`docs/articulation.md` section 12), the deepest overlap beyond the pair's
//! allowance, where it is and when. It reads the solved frames, so it reports what is left after
//! any self-collision correction as well as what a plain solve leaves.

use crate::constants::Thresholds;
use crate::finding::Band;
use crate::sample::SampleSet;
use crate::util::runs;
use crate::validators::{exception_op, Episode};
use std::collections::BTreeMap;
use thrum_gen_core::{Result, Severity};
use thrum_gen_motion::ExceptionKind;

/// Overlap beyond the allowance, in metres, below which a pair is not reported.
const MIN_OVER_M: f32 = 0.004;

pub(crate) fn self_penetration_episodes(set: &SampleSet, _th: &Thresholds) -> Result<Vec<Episode>> {
    let c = set.compiled();
    let l = set.reference_length();
    // pair -> per sample (over, at)
    type Hit = Option<(f32, [f32; 3], String, String)>;
    let mut series: BTreeMap<(String, String), Vec<Hit>> = BTreeMap::new();
    let n = set.frames.len();
    for (i, frame) in set.frames.iter().enumerate() {
        for p in c.self_penetrations(frame, MIN_OVER_M) {
            let entry = series.entry((p.a.clone(), p.b.clone())).or_insert_with(|| vec![None; n]);
            entry[i] = Some((p.over, p.at, p.bone_a, p.bone_b));
        }
    }
    let node_of = |bone: &str| -> String {
        let mut b = bone.to_string();
        if let Some((x, _)) = b.split_once('#') {
            b = x.to_string();
        }
        c.rig().bone_index(&b).map_or(b.clone(), |i| c.rig().bones[i].node.clone())
    };
    let mut out = Vec::new();
    for ((a, b), samples) in &series {
        let on: Vec<bool> = samples.iter().map(Option::is_some).collect();
        for (i0, i1) in runs(&on) {
            let (mut worst, mut wi) = (0.0f32, i0);
            for (i, s) in samples.iter().enumerate().take(i1 + 1).skip(i0) {
                if let Some((over, ..)) = s {
                    if *over > worst {
                        (worst, wi) = (*over, i);
                    }
                }
            }
            let (_, at, ba, bb) = samples[wi].clone().unwrap_or((0.0, [0.0; 3], String::new(), String::new()));
            let (na, nb) = (node_of(&ba), node_of(&bb));
            let mut subject = vec![na.clone(), nb.clone()];
            subject.sort();
            subject.dedup();
            let (from, to, worst_t) = (set.times[i0].t, set.times[i1].t, set.times[wi].t);
            let mut e = Episode {
                validator: "contact.self_penetration".to_string(),
                severity: Severity::Warning,
                subject: subject.clone(),
                from_s: from,
                to_s: to,
                worst_t,
                evidence: Vec::new(),
                primary: Vec::new(),
                detail: format!("{a} and {b} overlap {:.3} L beyond their allowance at ({:.2}, {:.2}, {:.2})", worst / l, at[0], at[1], at[2]),
                suggest: exception_op(set, ExceptionKind::Penetrate, &subject, from, to, "contact.self_penetration"),
                body_causes: true,
                coverable: true,
            };
            e.evidence.push(crate::finding::Evidence {
                metric: format!("self_penetration_l[{a}|{b}]"),
                value: worst / l,
                expected: Band::max(MIN_OVER_M / l),
                at_s: worst_t,
            });
            out.push(e);
        }
    }
    Ok(out)
}
